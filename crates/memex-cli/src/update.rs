//! Self-update: release feed, signature verification, atomic replacement of
//! the binary, rollback, and the background loop.
//!
//! Trust model: an update is installed only if its archive carries a valid
//! minisign signature made with the private key matching
//! [`UPDATE_PUBLIC_KEY`]. The release feed and the download servers are not
//! trusted.

use crate::util::{self, with_suffix};
use anyhow::{anyhow, bail, Context, Result};
use memex_api::hooks::{UpdateController, UpdateStatus};
use memex_store::Store;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Minisign public key releases are verified against.
///
/// **PLACEHOLDER — replace before the first release.** The maintainer
/// generates the real key pair once (`minisign -G`, see `docs/release.md`),
/// keeps the secret key in the release pipeline, and pastes the public key
/// (the second line of `minisign.pub`, 56 base64 characters starting with
/// `RW`) here. While the placeholder is in place this build refuses every
/// update, which is the safe default.
pub const UPDATE_PUBLIC_KEY: &str = "REPLACE-WITH-THE-MINISIGN-PUBLIC-KEY-SEE-DOCS-RELEASE-MD";

/// Default release feed: the latest GitHub release.
pub const DEFAULT_FEED_URL: &str = "https://api.github.com/repos/mapoto40/memex/releases/latest";

/// Database setting holding the update mode (`auto`, `notify`, `manual`).
pub const MODE_SETTING: &str = "update_mode";
/// Database setting where the last known feed state is cached (JSON).
pub const STATUS_SETTING: &str = "update_status";
/// Database setting remembering the last version administrators were told about.
const NOTIFIED_SETTING: &str = "update_notified_version";
/// File in the data directory marking an update whose first boot is not confirmed yet.
pub const PENDING_FILE: &str = "update-pending.json";
/// Failed boots tolerated before the previous binary is restored.
const MAX_BOOT_ATTEMPTS: u32 = 2;
/// Number of automatic pre-update backups kept.
const KEPT_PRE_UPDATE_BACKUPS: usize = 3;
/// Upper bound for a release archive.
const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;

/// How the updater is wired to the rest of the program.
#[derive(Clone)]
pub struct UpdateOptions {
    /// Release feed (GitHub "latest release" JSON). Overridable with the
    /// `MEMEX_UPDATE_URL` environment variable.
    pub feed_url: String,
    /// Minisign public key (base64, or the content of a `.pub` file).
    pub public_key: String,
    /// The binary to replace. Defaults to the running executable.
    pub binary_path: PathBuf,
    /// Called once per new version in `notify` mode.
    pub on_available: Arc<dyn Fn(String) + Send + Sync>,
    /// Called after a new binary is in place. The default exits the process
    /// with a success code after a short delay, so that systemd
    /// (`Restart=always`) starts the new binary.
    pub restart: Arc<dyn Fn() + Send + Sync>,
    /// Data directory: enables the automatic pre-update backup and the
    /// boot-confirmation marker. `None` disables both.
    pub data_dir: Option<PathBuf>,
    /// Configuration file to include in the pre-update backup. Defaults to
    /// the file `memex serve` was started with.
    pub config_path: Option<PathBuf>,
    /// Version considered installed. Defaults to this binary's version.
    pub current_version: String,
    /// Target triple of the release asset to install.
    pub target: String,
    /// Delay before the first background check.
    pub initial_delay: Duration,
    /// Delay between background checks.
    pub interval: Duration,
}

impl Default for UpdateOptions {
    fn default() -> Self {
        UpdateOptions {
            feed_url: std::env::var("MEMEX_UPDATE_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_FEED_URL.to_string()),
            public_key: UPDATE_PUBLIC_KEY.to_string(),
            binary_path: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("memex")),
            on_available: Arc::new(|_| {}),
            restart: Arc::new(exit_soon),
            data_dir: None,
            config_path: crate::config::active_path(),
            current_version: crate::VERSION.to_string(),
            target: default_target(),
            initial_delay: Duration::from_secs(60),
            interval: Duration::from_secs(6 * 3600),
        }
    }
}

/// Target triple of the published build for this machine.
pub fn default_target() -> String {
    format!("{}-unknown-linux-musl", std::env::consts::ARCH)
}

/// Name of the release archive for a version and target.
pub fn asset_name(version: &str, target: &str) -> String {
    format!("memex-{version}-{target}.tar.gz")
}

fn exit_soon() {
    std::thread::spawn(|| {
        // Leave time for the HTTP response that triggered the update to be sent.
        std::thread::sleep(Duration::from_secs(1));
        std::process::exit(0);
    });
}

/// The update mode stored in the database (`notify` when unset or invalid).
pub fn read_mode(store: &Store) -> String {
    match store.get_setting(MODE_SETTING) {
        Ok(Some(mode)) if ["auto", "notify", "manual"].contains(&mode.as_str()) => mode,
        _ => "notify".to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct Feed {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<FeedAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct FeedAsset {
    name: String,
    browser_download_url: String,
}

/// A published release.
#[derive(Debug, Clone)]
struct Release {
    version: semver::Version,
    notes_url: Option<String>,
    assets: Vec<FeedAsset>,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&FeedAsset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// What is known about the feed; cached in the database between runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FeedState {
    latest: Option<String>,
    last_checked: Option<i64>,
    notes_url: Option<String>,
    error: Option<String>,
}

/// Checks for, downloads, verifies and installs new versions.
pub struct Updater {
    store: Arc<Store>,
    opts: UpdateOptions,
    state: Mutex<FeedState>,
    /// Serialises installations.
    installing: tokio::sync::Mutex<()>,
    /// A new binary is in place and the restart has been requested.
    installed: AtomicBool,
}

impl Updater {
    pub fn new(store: Arc<Store>, opts: UpdateOptions) -> Arc<Updater> {
        let state = store
            .get_setting(STATUS_SETTING)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<FeedState>(&json).ok())
            .unwrap_or_default();
        Arc::new(Updater {
            store,
            opts,
            state: Mutex::new(state),
            installing: tokio::sync::Mutex::new(()),
            installed: AtomicBool::new(false),
        })
    }

    /// Background loop: checks every 6 h (first check about a minute after
    /// start). In mode `auto` it installs and restarts, in mode `notify` it
    /// calls `on_available(version)` once per new version, in `manual` it
    /// only records the status. The mode is read at each cycle.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(this.opts.initial_delay).await;
            loop {
                this.cycle().await;
                tokio::time::sleep(this.opts.interval).await;
            }
        })
    }

    /// One iteration of the background loop.
    pub async fn cycle(&self) {
        if self.installed.load(Ordering::SeqCst) {
            return;
        }
        let status = match self.check_now().await {
            Ok(status) => status,
            Err(e) => {
                tracing::warn!("update check failed: {e:#}");
                return;
            }
        };
        let Some(latest) = status.latest.filter(|_| status.available) else { return };
        match status.mode.as_str() {
            "manual" => {}
            "auto" if status.can_self_update => {
                tracing::info!("installing Memex {latest} (automatic updates are on)");
                if let Err(e) = self.install_latest().await {
                    tracing::error!("automatic update to {latest} failed: {e:#}");
                }
            }
            // `notify`, and `auto` when the binary cannot replace itself.
            _ => self.notify_once(&latest),
        }
    }

    fn notify_once(&self, version: &str) {
        let already = self.store.get_setting(NOTIFIED_SETTING).ok().flatten();
        if already.as_deref() == Some(version) {
            return;
        }
        if let Err(e) = self.store.set_setting(NOTIFIED_SETTING, version) {
            tracing::warn!("cannot record the update notification: {e}");
        }
        (self.opts.on_available)(version.to_string());
    }

    fn current(&self) -> Option<semver::Version> {
        semver::Version::parse(&self.opts.current_version).ok()
    }

    fn is_newer(&self, latest: &str) -> bool {
        match (semver::Version::parse(latest), self.current()) {
            (Ok(latest), Some(current)) => latest > current,
            _ => false,
        }
    }

    /// Why this binary cannot replace itself, if it cannot.
    pub fn self_update_obstacle(&self) -> Option<String> {
        if parse_public_key(&self.opts.public_key).is_err() {
            return Some(
                "this build has no release signing key embedded, so updates cannot be verified; install a released build"
                    .to_string(),
            );
        }
        let dir = self.opts.binary_path.parent().unwrap_or(Path::new("/"));
        if !util::dir_writable(dir) {
            return Some(format!(
                "the directory of the Memex binary ({}) is not writable by the current user; run `memex update` as root or reinstall with the installer",
                dir.display()
            ));
        }
        None
    }

    fn snapshot(&self) -> UpdateStatus {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let available = state.latest.as_deref().map(|l| self.is_newer(l)).unwrap_or(false);
        UpdateStatus {
            current: self.opts.current_version.clone(),
            latest: state.latest,
            available,
            mode: read_mode(&self.store),
            last_checked: state.last_checked,
            notes_url: state.notes_url,
            can_self_update: self.self_update_obstacle().is_none(),
            error: state.error,
        }
    }

    fn update_state(&self, change: impl FnOnce(&mut FeedState)) {
        let json = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            change(&mut state);
            serde_json::to_string(&*state).unwrap_or_default()
        };
        if let Err(e) = self.store.set_setting(STATUS_SETTING, &json) {
            tracing::debug!("cannot cache the update status: {e}");
        }
    }

    async fn fetch_release(&self) -> Result<Release> {
        let client = crate::system::http_client(Duration::from_secs(30))?;
        let res = client
            .get(&self.opts.feed_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .context("cannot reach the release feed")?;
        if !res.status().is_success() {
            bail!("the release feed answered HTTP {}", res.status());
        }
        let feed: Feed = res.json().await.context("the release feed is not valid JSON")?;
        let tag = feed.tag_name.trim().trim_start_matches('v');
        let version = semver::Version::parse(tag)
            .with_context(|| format!("the release feed has an invalid version: {}", feed.tag_name))?;
        Ok(Release { version, notes_url: feed.html_url, assets: feed.assets })
    }

    async fn refresh(&self) -> Result<Release> {
        match self.fetch_release().await {
            Ok(release) => {
                self.update_state(|s| {
                    s.latest = Some(release.version.to_string());
                    s.notes_url = release.notes_url.clone();
                    s.last_checked = Some(util::unix_now());
                    s.error = None;
                });
                Ok(release)
            }
            Err(e) => {
                self.update_state(|s| s.error = Some(format!("{e:#}")));
                Err(e)
            }
        }
    }

    /// Queries the release feed and returns the refreshed status.
    pub async fn check_now(&self) -> Result<UpdateStatus> {
        self.refresh().await?;
        Ok(self.snapshot())
    }

    /// Downloads, verifies and installs the latest version, then calls the
    /// restart hook. Returns the installed version.
    pub async fn install_latest(&self) -> Result<String> {
        let _guard = self.installing.lock().await;
        let result = self.install_inner().await;
        if let Err(e) = &result {
            self.update_state(|s| s.error = Some(format!("{e:#}")));
        }
        result
    }

    async fn install_inner(&self) -> Result<String> {
        if self.installed.load(Ordering::SeqCst) {
            bail!("an update was just installed; Memex is restarting");
        }
        if let Some(obstacle) = self.self_update_obstacle() {
            bail!("cannot update automatically: {obstacle}");
        }
        let public_key = parse_public_key(&self.opts.public_key)?;
        let release = self.refresh().await?;
        let current =
            self.current().ok_or_else(|| anyhow!("invalid current version {}", self.opts.current_version))?;
        if release.version <= current {
            bail!("Memex {current} is already the latest version");
        }
        let version = release.version.to_string();
        let name = asset_name(&version, &self.opts.target);
        let archive_asset = release.asset(&name).ok_or_else(|| {
            anyhow!(
                "release {version} has no build for this machine ({}): {name} is missing",
                self.opts.target
            )
        })?;
        let signature_name = format!("{name}.minisig");
        let signature_asset = release
            .asset(&signature_name)
            .ok_or_else(|| anyhow!("release {version} is not signed: {signature_name} is missing"))?;

        let client = crate::system::http_client(Duration::from_secs(600))?;
        let signature = download(&client, &signature_asset.browser_download_url, 64 * 1024).await?;
        let archive = download(&client, &archive_asset.browser_download_url, MAX_ARCHIVE_BYTES).await?;
        verify_signature(&public_key, &archive, &signature).with_context(|| {
            format!("refusing {name}: the signature does not match the Memex release key")
        })?;

        let store = self.store.clone();
        let opts = self.opts.clone();
        let new_version = version.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            if let Some(data_dir) = &opts.data_dir {
                let backups = data_dir.join("backups");
                let output = backups.join(format!("pre-update-{}.tar.gz", opts.current_version));
                crate::backup::create(&store, data_dir, opts.config_path.as_deref(), &output)
                    .context("cannot take the pre-update backup; the update was not installed")?;
                crate::backup::prune(&backups, "pre-update-", KEPT_PRE_UPDATE_BACKUPS);
            }
            install_archive(&archive, &opts.binary_path, &new_version)?;
            if let Some(data_dir) = &opts.data_dir {
                let pending = PendingUpdate {
                    previous_version: opts.current_version.clone(),
                    new_version: new_version.clone(),
                    attempts: 0,
                    created_at: util::unix_now(),
                };
                if let Err(e) = pending.save(data_dir) {
                    tracing::warn!("cannot write the update marker: {e:#}");
                }
            }
            Ok(())
        })
        .await
        .context("the installation task failed")??;

        self.installed.store(true, Ordering::SeqCst);
        self.update_state(|s| s.error = None);
        tracing::info!("Memex {version} installed; restarting");
        (self.opts.restart)();
        Ok(version)
    }
}

#[async_trait::async_trait]
impl UpdateController for Updater {
    fn status(&self) -> UpdateStatus {
        self.snapshot()
    }

    async fn check(&self) -> Result<UpdateStatus, String> {
        self.check_now().await.map_err(|e| format!("{e:#}"))
    }

    async fn apply(&self) -> Result<(), String> {
        self.install_latest().await.map(|_| ()).map_err(|e| format!("{e:#}"))
    }
}

async fn download(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut res = client.get(url).send().await.with_context(|| format!("cannot download {url}"))?;
    if !res.status().is_success() {
        bail!("cannot download {url}: HTTP {}", res.status());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.with_context(|| format!("cannot download {url}"))? {
        if bytes.len() + chunk.len() > limit {
            bail!("cannot download {url}: larger than expected");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn parse_public_key(key: &str) -> Result<minisign_verify::PublicKey> {
    let key = key.trim();
    let parsed = if key.contains('\n') {
        minisign_verify::PublicKey::decode(key)
    } else {
        minisign_verify::PublicKey::from_base64(key)
    };
    parsed.map_err(|e| anyhow!("invalid minisign public key: {e}"))
}

fn verify_signature(key: &minisign_verify::PublicKey, data: &[u8], signature: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(signature).context("the signature file is not text")?;
    let signature =
        minisign_verify::Signature::decode(text).map_err(|e| anyhow!("unreadable signature file: {e}"))?;
    key.verify(data, &signature, false).map_err(|e| anyhow!("{e}"))
}

/// Removes its file when dropped unless disarmed.
struct TempFile(Option<PathBuf>);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Unpacks the `memex` binary of a verified release archive next to
/// `binary`, checks it, keeps the current binary as `<binary>.previous` and
/// atomically renames the new one over it.
fn install_archive(archive: &[u8], binary: &Path, version: &str) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let dir = binary.parent().ok_or_else(|| anyhow!("invalid binary path {}", binary.display()))?;
    let name = binary.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "memex".into());
    let staged = dir.join(format!(".{name}.update-{}", std::process::id()));
    let _ = std::fs::remove_file(&staged);
    let cleanup = TempFile(Some(staged.clone()));

    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let mut found = false;
    for entry in tar.entries().context("the release archive is not a valid tar.gz")? {
        let mut entry = entry.context("the release archive is damaged")?;
        let is_binary = entry.header().entry_type().is_file()
            && entry.path().ok().and_then(|p| p.file_name().map(|n| n == "memex")).unwrap_or(false);
        if !is_binary {
            continue;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&staged)
            .with_context(|| format!("cannot write {}", staged.display()))?;
        std::io::copy(&mut entry, &mut out)?;
        out.sync_all()?;
        found = true;
        break;
    }
    if !found {
        bail!("the release archive does not contain a `memex` binary");
    }
    // Keep the owner of the current binary (matters when root runs
    // `memex update` on a binary owned by the service user).
    if util::is_root() {
        if let Ok(meta) = std::fs::metadata(binary) {
            let _ = std::os::unix::fs::chown(&staged, Some(meta.uid()), Some(meta.gid()));
        }
    }

    let reported = binary_version(&staged)?;
    if reported != version {
        bail!("the downloaded binary reports version {reported}, expected {version}; nothing was changed");
    }

    if binary.exists() {
        let previous = with_suffix(binary, ".previous");
        let _ = std::fs::remove_file(&previous);
        if std::fs::hard_link(binary, &previous).is_err() {
            std::fs::copy(binary, &previous)
                .with_context(|| format!("cannot keep the current binary as {}", previous.display()))?;
        }
    }
    std::fs::rename(&staged, binary).with_context(|| format!("cannot replace {}", binary.display()))?;
    let mut cleanup = cleanup;
    cleanup.0 = None;
    Ok(())
}

/// Runs `<binary> --version` and returns the version it prints.
pub fn binary_version(binary: &Path) -> Result<String> {
    let mut attempts = 0;
    let mut child = loop {
        let spawned = std::process::Command::new(binary)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => break child,
            // Another thread forked while the file was still open for
            // writing: the kernel refuses to execute it for an instant.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e).with_context(|| format!("cannot run {}", binary.display())),
        }
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} --version did not finish", binary.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut output = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.by_ref().take(4096).read_to_string(&mut output);
    }
    if !status.success() {
        bail!("{} --version failed ({status})", binary.display());
    }
    // `memex 1.2.3`
    output
        .split_whitespace()
        .find(|word| semver::Version::parse(word.trim_start_matches('v')).is_ok())
        .map(|word| word.trim_start_matches('v').to_string())
        .ok_or_else(|| anyhow!("{} --version printed no version", binary.display()))
}

/// `memex update --rollback`: swaps the binary with `<binary>.previous`, so
/// that a second rollback returns to the newer version.
pub fn rollback(binary: &Path) -> Result<()> {
    let previous = with_suffix(binary, ".previous");
    if !previous.exists() {
        bail!("there is no previous version to return to ({} does not exist)", previous.display());
    }
    let parked = with_suffix(binary, ".rollback-tmp");
    let _ = std::fs::remove_file(&parked);
    let had_current = std::fs::hard_link(binary, &parked).is_ok();
    std::fs::rename(&previous, binary).with_context(|| format!("cannot restore {}", previous.display()))?;
    if had_current {
        std::fs::rename(&parked, &previous)?;
    }
    Ok(())
}

/// Marker written before restarting into a freshly installed version.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingUpdate {
    pub previous_version: String,
    pub new_version: String,
    /// Number of boots attempted with the new version so far.
    pub attempts: u32,
    pub created_at: i64,
}

impl PendingUpdate {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(PENDING_FILE)
    }

    /// Reads the marker; `None` when there is none.
    pub fn load(data_dir: &Path) -> Option<PendingUpdate> {
        let text = std::fs::read_to_string(Self::path(data_dir)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn save(&self, data_dir: &Path) -> Result<()> {
        let path = Self::path(data_dir);
        let tmp = with_suffix(&path, ".tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))
    }
}

/// To be called once the server is listening: the new version works, so the
/// pending-update marker is removed.
pub fn confirm_boot(data_dir: &Path) {
    let path = PendingUpdate::path(data_dir);
    if let Some(pending) = PendingUpdate::load(data_dir) {
        tracing::info!("update from {} to {} confirmed", pending.previous_version, pending.new_version);
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("cannot remove {}: {e}", path.display()),
    }
}

/// To be called at the very start of `memex serve`, before anything else.
///
/// When an update is pending confirmation and the new version already failed
/// to boot twice, the previous binary is restored and the process re-executes
/// itself with it; this function then does not return. If the re-execution
/// fails it returns `true`: the caller should exit with an error so that the
/// service manager starts the restored binary. Otherwise the boot counter is
/// incremented (when a marker exists) and `false` is returned.
///
/// The database is not downgraded: if the failed version had already
/// migrated it, restore the automatic `pre-update-<version>.tar.gz` backup.
pub fn rollback_if_boot_failed(data_dir: &Path, binary_path: &Path) -> bool {
    boot_check(data_dir, binary_path, |binary| {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(binary).args(std::env::args_os().skip(1)).exec();
        tracing::error!("cannot re-execute {}: {err}", binary.display());
    })
}

fn boot_check(data_dir: &Path, binary_path: &Path, reexec: impl FnOnce(&Path)) -> bool {
    let path = PendingUpdate::path(data_dir);
    if !path.exists() {
        return false;
    }
    let Some(mut pending) = PendingUpdate::load(data_dir) else {
        // Unreadable marker: drop it rather than loop on it.
        let _ = std::fs::remove_file(&path);
        return false;
    };
    if pending.attempts < MAX_BOOT_ATTEMPTS {
        pending.attempts += 1;
        if let Err(e) = pending.save(data_dir) {
            tracing::warn!("cannot update the update marker: {e:#}");
        }
        return false;
    }
    let previous = with_suffix(binary_path, ".previous");
    let _ = std::fs::remove_file(&path);
    if !previous.exists() {
        tracing::error!(
            "Memex {} failed to start {} times but {} is missing; cannot roll back",
            pending.new_version,
            pending.attempts,
            previous.display()
        );
        return false;
    }
    if let Err(e) = std::fs::rename(&previous, binary_path) {
        tracing::error!("cannot restore {}: {e}", previous.display());
        return false;
    }
    tracing::error!(
        "Memex {} failed to start {} times; version {} was restored",
        pending.new_version,
        pending.attempts,
        pending.previous_version
    );
    reexec(binary_path);
    true
}

#[cfg(test)]
mod tests;
