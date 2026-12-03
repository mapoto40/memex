use super::*;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicUsize;

/// A local stand-in for the GitHub release API and its download server.
#[derive(Default)]
struct MockRelease {
    tag: String,
    files: HashMap<String, Vec<u8>>,
    feed_hits: usize,
}

type Shared = Arc<Mutex<MockRelease>>;

async fn feed(State((state, base)): State<(Shared, String)>) -> Json<serde_json::Value> {
    let mut state = state.lock().unwrap();
    state.feed_hits += 1;
    let assets: Vec<_> = state
        .files
        .keys()
        .map(|name| serde_json::json!({ "name": name, "browser_download_url": format!("{base}/dl/{name}") }))
        .collect();
    Json(serde_json::json!({
        "tag_name": state.tag,
        "html_url": format!("{base}/notes/{}", state.tag),
        "assets": assets,
    }))
}

async fn file(
    State((state, _)): State<(Shared, String)>,
    UrlPath(name): UrlPath<String>,
) -> Result<Vec<u8>, StatusCode> {
    state.lock().unwrap().files.get(&name).cloned().ok_or(StatusCode::NOT_FOUND)
}

async fn serve_mock(state: Shared) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/feed", get(feed))
        .route("/dl/{name}", get(file))
        .with_state((state, base.clone()));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// A fake `memex` binary: a script printing its version.
fn script(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho \"memex {version}\"\n").into_bytes()
}

fn tarball(binary: &[u8]) -> Vec<u8> {
    let mut builder =
        tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(binary.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, "memex-test/memex", binary).unwrap();
    let mut readme = tar::Header::new_gnu();
    readme.set_size(2);
    readme.set_mode(0o644);
    readme.set_cksum();
    builder.append_data(&mut readme, "memex-test/README.md", &b"hi"[..]).unwrap();
    builder.into_inner().unwrap().finish().unwrap()
}

fn sign(key: &minisign::KeyPair, data: &[u8]) -> Vec<u8> {
    minisign::sign(None, &key.sk, std::io::Cursor::new(data), None, None).unwrap().into_string().into_bytes()
}

const TARGET: &str = "x86_64-unknown-linux-musl";

struct Env {
    dir: tempfile::TempDir,
    key: minisign::KeyPair,
    mock: Shared,
    base: String,
    store: Arc<Store>,
    restarts: Arc<AtomicUsize>,
    notified: Arc<Mutex<Vec<String>>>,
}

impl Env {
    /// Version 1.0.0 is installed; the feed publishes `published`, correctly signed.
    async fn new(published: &str) -> Env {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        let binary = dir.path().join("bin/memex");
        std::fs::write(&binary, script("1.0.0")).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = Arc::new(Store::open(&dir.path().join("data/memex.db")).unwrap());
        let key = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let mock = Shared::default();
        let base = serve_mock(mock.clone()).await;
        let env =
            Env { dir, key, mock, base, store, restarts: Default::default(), notified: Default::default() };
        env.publish(published, TARGET, &script(published));
        env
    }

    fn publish(&self, version: &str, target: &str, binary: &[u8]) {
        let archive = tarball(binary);
        let name = asset_name(version, target);
        let mut mock = self.mock.lock().unwrap();
        mock.tag = format!("v{version}");
        mock.files.clear();
        mock.files.insert(format!("{name}.minisig"), sign(&self.key, &archive));
        mock.files.insert(name, archive);
    }

    fn binary(&self) -> PathBuf {
        self.dir.path().join("bin/memex")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn options(&self) -> UpdateOptions {
        let restarts = self.restarts.clone();
        let notified = self.notified.clone();
        UpdateOptions {
            feed_url: format!("{}/feed", self.base),
            public_key: self.key.pk.to_base64(),
            binary_path: self.binary(),
            on_available: Arc::new(move |v| notified.lock().unwrap().push(v)),
            restart: Arc::new(move || {
                restarts.fetch_add(1, Ordering::SeqCst);
            }),
            data_dir: Some(self.data()),
            config_path: None,
            current_version: "1.0.0".into(),
            target: TARGET.into(),
            initial_delay: Duration::from_millis(5),
            interval: Duration::from_millis(40),
        }
    }

    fn updater(&self) -> Arc<Updater> {
        Updater::new(self.store.clone(), self.options())
    }

    fn installed_version(&self) -> String {
        binary_version(&self.binary()).unwrap()
    }

    fn restarts(&self) -> usize {
        self.restarts.load(Ordering::SeqCst)
    }

    /// Nothing changed on disk and no restart was requested.
    fn assert_untouched(&self) {
        assert_eq!(self.installed_version(), "1.0.0");
        assert_eq!(self.restarts(), 0);
        let names: Vec<String> = std::fs::read_dir(self.dir.path().join("bin"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["memex"], "no leftovers next to the binary");
        assert!(PendingUpdate::load(&self.data()).is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn happy_path_replaces_the_binary_and_keeps_the_previous_one() {
    let env = Env::new("1.2.0").await;
    let updater = env.updater();
    assert_eq!(updater.status().latest, None);
    assert!(updater.status().can_self_update);

    let status = updater.check().await.unwrap();
    assert_eq!(status.current, "1.0.0");
    assert_eq!(status.latest.as_deref(), Some("1.2.0"));
    assert!(status.available);
    assert_eq!(status.mode, "notify");
    assert!(status.last_checked.is_some());
    assert_eq!(status.notes_url, Some(format!("{}/notes/v1.2.0", env.base)));
    assert_eq!(env.installed_version(), "1.0.0", "checking installs nothing");

    updater.apply().await.unwrap();
    assert_eq!(env.installed_version(), "1.2.0");
    assert_eq!(binary_version(&with_suffix(&env.binary(), ".previous")).unwrap(), "1.0.0");
    assert_eq!(std::fs::metadata(env.binary()).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(env.restarts(), 1);
    // The marker for the boot check and the automatic backup are in place.
    let pending = PendingUpdate::load(&env.data()).unwrap();
    assert_eq!(
        (pending.previous_version.as_str(), pending.new_version.as_str(), pending.attempts),
        ("1.0.0", "1.2.0", 0)
    );
    let backup = env.data().join("backups/pre-update-1.0.0.tar.gz");
    assert!(crate::backup::inspect(&backup).is_ok());
    // A second request while the restart is pending is refused.
    assert!(updater.apply().await.unwrap_err().contains("restarting"));
    assert_eq!(env.restarts(), 1);

    // The cached status is visible to a new process (`memex status`).
    let again = Updater::new(env.store.clone(), env.options());
    assert_eq!(again.status().latest.as_deref(), Some("1.2.0"));

    // Rollback swaps the two binaries, twice.
    rollback(&env.binary()).unwrap();
    assert_eq!(env.installed_version(), "1.0.0");
    assert_eq!(binary_version(&with_suffix(&env.binary(), ".previous")).unwrap(), "1.2.0");
    rollback(&env.binary()).unwrap();
    assert_eq!(env.installed_version(), "1.2.0");
    std::fs::remove_file(with_suffix(&env.binary(), ".previous")).unwrap();
    assert!(rollback(&env.binary()).unwrap_err().to_string().contains("no previous version"));
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_signatures_are_rejected_and_nothing_is_replaced() {
    let env = Env::new("1.2.0").await;
    let name = asset_name("1.2.0", TARGET);

    // Signed by someone else.
    let other = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let archive = env.mock.lock().unwrap().files[&name].clone();
    env.mock.lock().unwrap().files.insert(format!("{name}.minisig"), sign(&other, &archive));
    let err = env.updater().apply().await.unwrap_err();
    assert!(err.contains("signature does not match"), "{err}");
    env.assert_untouched();

    // Archive swapped after signing.
    env.publish("1.2.0", TARGET, &script("1.2.0"));
    env.mock
        .lock()
        .unwrap()
        .files
        .insert(name.clone(), tarball(b"#!/bin/sh\necho 'memex 1.2.0'; echo pwned\n"));
    let err = env.updater().apply().await.unwrap_err();
    assert!(err.contains("signature does not match"), "{err}");
    env.assert_untouched();

    // Garbage signature, then no signature at all.
    env.mock.lock().unwrap().files.insert(format!("{name}.minisig"), b"not a signature".to_vec());
    assert!(env.updater().apply().await.unwrap_err().contains("signature"));
    env.mock.lock().unwrap().files.remove(&format!("{name}.minisig"));
    let updater = env.updater();
    let err = updater.apply().await.unwrap_err();
    assert!(err.contains("is not signed"), "{err}");
    assert_eq!(updater.status().error.as_deref(), Some(err.as_str()), "the error is shown in the status");
    env.assert_untouched();

    // A correctly signed archive of another version published under a newer
    // tag (replay of an old release) is caught by the version check.
    env.publish("1.2.0", TARGET, &script("0.9.0"));
    let err = env.updater().apply().await.unwrap_err();
    assert!(err.contains("reports version 0.9.0, expected 1.2.0"), "{err}");
    // (the pre-update backup was taken, the binary is intact)
    assert_eq!(env.installed_version(), "1.0.0");
    assert_eq!(env.restarts(), 0);
    assert!(!with_suffix(&env.binary(), ".previous").exists());

    // A build without a usable key refuses everything.
    env.publish("1.2.0", TARGET, &script("1.2.0"));
    let dev = Updater::new(
        env.store.clone(),
        UpdateOptions { public_key: "not-a-minisign-key".into(), ..env.options() },
    );
    assert!(!dev.status().can_self_update);
    assert!(dev.apply().await.unwrap_err().contains("no release signing key"));
    assert_eq!(env.installed_version(), "1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_update_for_older_or_equal_versions() {
    let env = Env::new("1.0.0").await;
    let updater = env.updater();
    let status = updater.check().await.unwrap();
    assert!(!status.available);
    assert_eq!(status.latest.as_deref(), Some("1.0.0"));
    assert!(updater.apply().await.unwrap_err().contains("already the latest"));

    env.publish("0.9.9", TARGET, &script("0.9.9"));
    assert!(!updater.check().await.unwrap().available);
    assert!(updater.apply().await.unwrap_err().contains("already the latest"));
    // An unparsable tag is an error, not an update.
    env.mock.lock().unwrap().tag = "nightly".into();
    assert!(updater.check().await.unwrap_err().contains("invalid version"));
    updater.cycle().await;
    env.assert_untouched();
    assert!(env.notified.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_build_for_this_architecture_and_unwritable_location() {
    let env = Env::new("1.2.0").await;
    env.publish("1.2.0", "aarch64-unknown-linux-musl", &script("1.2.0"));
    let updater = env.updater();
    assert!(updater.check().await.unwrap().available);
    let err = updater.apply().await.unwrap_err();
    assert!(err.contains("no build for this machine (x86_64-unknown-linux-musl)"), "{err}");
    env.assert_untouched();

    // A binary in a directory that cannot be written to (here: missing).
    let elsewhere =
        UpdateOptions { binary_path: PathBuf::from("/nonexistent-memex/bin/memex"), ..env.options() };
    let updater = Updater::new(env.store.clone(), elsewhere);
    assert!(!updater.status().can_self_update);
    let err = updater.apply().await.unwrap_err();
    assert!(err.contains("is not writable"), "{err}");

    // Feed down: the error is reported and remembered.
    let down = UpdateOptions { feed_url: "http://127.0.0.1:1/feed".into(), ..env.options() };
    let updater = Updater::new(env.store.clone(), down);
    assert!(updater.check().await.is_err());
    assert!(updater.status().error.unwrap().contains("cannot reach the release feed"));
}

async fn wait_for(mut cond: impl FnMut() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not reached in time");
}

#[tokio::test(flavor = "multi_thread")]
async fn background_loop_follows_the_mode() {
    let env = Env::new("1.2.0").await;
    let hits = |env: &Env| env.mock.lock().unwrap().feed_hits;

    // manual: the status is recorded, nobody is told, nothing is installed.
    env.store.set_setting(MODE_SETTING, "manual").unwrap();
    let updater = env.updater();
    let task = updater.spawn();
    wait_for(|| hits(&env) >= 3).await;
    assert!(updater.status().available);
    assert_eq!(updater.status().mode, "manual");
    assert!(env.notified.lock().unwrap().is_empty());
    env.assert_untouched();

    // notify (also the default): told exactly once per version, even across
    // many cycles; the mode is re-read at each cycle.
    env.store.delete_setting(MODE_SETTING).unwrap();
    let before = hits(&env);
    wait_for(|| hits(&env) >= before + 3).await;
    assert_eq!(*env.notified.lock().unwrap(), ["1.2.0"]);
    env.publish("1.3.0", TARGET, &script("1.3.0"));
    wait_for(|| env.notified.lock().unwrap().len() == 2).await;
    let before = hits(&env);
    wait_for(|| hits(&env) >= before + 2).await;
    assert_eq!(*env.notified.lock().unwrap(), ["1.2.0", "1.3.0"]);
    env.assert_untouched();

    // auto: installed and restarted, once.
    env.store.set_setting(MODE_SETTING, "auto").unwrap();
    wait_for(|| env.restarts() == 1).await;
    assert_eq!(env.installed_version(), "1.3.0");
    let before = hits(&env);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(env.restarts(), 1);
    assert_eq!(hits(&env), before, "the loop idles while the restart is pending");
    assert_eq!(env.notified.lock().unwrap().len(), 2);
    task.abort();

    // auto without the right to replace the binary falls back to notifying.
    let env = Env::new("2.0.0").await;
    env.store.set_setting(MODE_SETTING, "auto").unwrap();
    let stuck = UpdateOptions { binary_path: PathBuf::from("/nonexistent-memex/bin/memex"), ..env.options() };
    Updater::new(env.store.clone(), stuck).cycle().await;
    assert_eq!(*env.notified.lock().unwrap(), ["2.0.0"]);
    assert_eq!(env.restarts(), 0);
}

#[test]
fn boot_failure_marker_logic() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let binary = dir.path().join("memex");
    let previous = with_suffix(&binary, ".previous");
    let reexecs = std::cell::Cell::new(0);
    let check = || boot_check(&data, &binary, |_| reexecs.set(reexecs.get() + 1));

    // No marker: a normal boot.
    assert!(!check());
    confirm_boot(&data);

    let pending = PendingUpdate {
        previous_version: "1.0.0".into(),
        new_version: "1.2.0".into(),
        attempts: 0,
        created_at: 1,
    };
    let install = || {
        std::fs::write(&binary, "new").unwrap();
        std::fs::write(&previous, "old").unwrap();
        pending.save(&data).unwrap();
    };

    // The new version boots and confirms: the marker disappears.
    install();
    assert!(!check());
    assert_eq!(PendingUpdate::load(&data).unwrap().attempts, 1);
    confirm_boot(&data);
    assert!(PendingUpdate::load(&data).is_none());
    assert!(!check());
    assert_eq!(std::fs::read_to_string(&binary).unwrap(), "new");

    // The new version crashes before confirming: two attempts, then rollback.
    install();
    assert!(!check());
    assert!(!check());
    assert_eq!(PendingUpdate::load(&data).unwrap().attempts, 2);
    assert_eq!(reexecs.get(), 0);
    assert!(check(), "third start restores the previous binary");
    assert_eq!(reexecs.get(), 1);
    assert_eq!(std::fs::read_to_string(&binary).unwrap(), "old");
    assert!(!previous.exists());
    assert!(PendingUpdate::load(&data).is_none());
    // The restored version then boots normally.
    assert!(!check());

    // Without a previous binary there is nothing to restore.
    PendingUpdate { attempts: 2, ..pending.clone() }.save(&data).unwrap();
    assert!(!check());
    assert!(PendingUpdate::load(&data).is_none());

    // A corrupt marker is dropped.
    std::fs::write(data.join(PENDING_FILE), "{not json").unwrap();
    assert!(!check());
    assert!(!data.join(PENDING_FILE).exists());
}

#[test]
fn names_and_modes() {
    assert_eq!(
        asset_name("1.2.3", "aarch64-unknown-linux-musl"),
        "memex-1.2.3-aarch64-unknown-linux-musl.tar.gz"
    );
    assert!(default_target().ends_with("-unknown-linux-musl"));
    let store = Store::memory().unwrap();
    assert_eq!(read_mode(&store), "notify");
    store.set_setting(MODE_SETTING, "auto").unwrap();
    assert_eq!(read_mode(&store), "auto");
    store.set_setting(MODE_SETTING, "whatever").unwrap();
    assert_eq!(read_mode(&store), "notify");
    assert!(
        parse_public_key(UPDATE_PUBLIC_KEY).is_ok(),
        "the embedded release key must be a valid minisign key"
    );
    // The release workflow extracts the key from the source with `sed`: the
    // constant must stay on one line, in this exact form.
    let source = include_str!("../update.rs");
    let line = format!("pub const UPDATE_PUBLIC_KEY: &str = \"{UPDATE_PUBLIC_KEY}\";");
    assert!(source.lines().any(|l| l == line), "keep `{line}` on a single line");
}
