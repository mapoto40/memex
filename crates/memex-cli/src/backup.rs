//! `memex backup` and `memex restore`.
//!
//! A backup is a single `.tar.gz` holding a consistent snapshot of the
//! database, the brains (plain files), their git history, the configuration
//! file and a `manifest.json`. The search index is not included: it is
//! rebuilt on restore.

use crate::system::System;
use crate::util;
use anyhow::{anyhow, bail, Context, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use memex_service::{ReconcileReport, Service};
use memex_store::Store;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Version of the archive layout written by this binary.
pub const FORMAT_VERSION: u32 = 1;

const MANIFEST: &str = "manifest.json";
const DATABASE: &str = "memex.db";
const CONFIG: &str = "config.toml";
/// Directories copied as they are.
const TREES: [&str; 2] = ["brains", "history"];
/// Everything a restore replaces in the data directory.
const DATA_ITEMS: [&str; 7] =
    ["memex.db", "memex.db-wal", "memex.db-shm", "brains", "history", "index", "trash"];

/// Describes the content of a backup archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub format_version: u32,
    /// Version of Memex that wrote the archive.
    pub memex_version: String,
    /// Database schema version of the snapshot.
    pub schema_version: i64,
    /// UNIX time of creation.
    pub created_at: i64,
    /// Number of regular files in the archive (manifest excluded).
    pub file_count: u64,
}

/// A finished backup.
#[derive(Debug, Clone)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub manifest: Manifest,
    /// Size of the archive in bytes.
    pub size: u64,
}

/// Default archive location: `<data_dir>/backups/memex-<UTC timestamp>.tar.gz`.
pub fn default_output(data_dir: &Path) -> PathBuf {
    data_dir.join("backups").join(format!("memex-{}.tar.gz", util::timestamp()))
}

/// Highest database schema version this binary can open.
pub fn supported_schema() -> Result<i64> {
    Ok(Store::memory()?.schema_version()?)
}

/// Yields exactly `remaining` bytes from `inner`, padding with zeros if the
/// file shrank while it was being archived (the server keeps running during
/// a backup), so that a concurrent write can never corrupt the archive.
struct ExactReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for ExactReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        let mut n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            buf[..want].fill(0);
            n = want;
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

struct ArchiveWriter {
    builder: tar::Builder<GzEncoder<File>>,
    files: u64,
}

impl ArchiveWriter {
    fn header(kind: tar::EntryType, size: u64, mode: u32, mtime: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(mode & 0o777);
        header.set_mtime(mtime);
        header.set_uid(0);
        header.set_gid(0);
        header
    }

    fn add_bytes(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut header =
            Self::header(tar::EntryType::Regular, bytes.len() as u64, 0o600, util::unix_now() as u64);
        self.builder.append_data(&mut header, name, bytes)?;
        Ok(())
    }

    /// Adds a regular file; one that vanished in the meantime is skipped.
    fn add_file(&mut self, source: &Path, name: &Path) -> Result<()> {
        let file = match File::open(source) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", source.display())),
        };
        let meta = file.metadata()?;
        let mtime = u64::try_from(meta.mtime()).unwrap_or(0);
        let mut header = Self::header(tar::EntryType::Regular, meta.len(), meta.mode(), mtime);
        let reader = ExactReader { inner: file, remaining: meta.len() };
        self.builder
            .append_data(&mut header, name, reader)
            .with_context(|| format!("cannot archive {}", source.display()))?;
        self.files += 1;
        Ok(())
    }

    /// Adds a directory and everything below it. Symlinks and special files
    /// are skipped: Memex never creates any.
    fn add_tree(&mut self, source: &Path, name: &Path) -> Result<()> {
        let meta = match source.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", source.display())),
        };
        if meta.is_file() {
            return self.add_file(source, name);
        }
        if !meta.is_dir() {
            return Ok(());
        }
        let mtime = u64::try_from(meta.mtime()).unwrap_or(0);
        let mut header = Self::header(tar::EntryType::Directory, 0, meta.mode(), mtime);
        self.builder.append_data(&mut header, name, io::empty())?;
        let mut children: Vec<_> = match std::fs::read_dir(source) {
            Ok(entries) => entries.flatten().map(|e| e.file_name()).collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("cannot list {}", source.display())),
        };
        children.sort();
        for child in children {
            self.add_tree(&source.join(&child), &name.join(&child))?;
        }
        Ok(())
    }
}

/// Writes a backup of `data_dir` to `output`. Safe while the server runs:
/// the database is snapshotted first (`VACUUM INTO`), then files are copied;
/// anything written in between is picked up by the reconciliation that
/// follows a restore.
pub fn create(
    store: &Store,
    data_dir: &Path,
    config_path: Option<&Path>,
    output: &Path,
) -> Result<BackupInfo> {
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".memex-backup-")
        .tempdir_in(parent)
        .with_context(|| format!("cannot write in {}", parent.display()))?;

    // From the copy of the database to the copy of the histories it refers
    // to, no history is compacted.
    let _histories = memex_service::HistoriesLock::shared(data_dir)
        .with_context(|| format!("cannot lock the histories in {}", data_dir.display()))?;
    let snapshot = staging.path().join(DATABASE);
    store.backup_to(&snapshot).context("cannot snapshot the database")?;
    let schema_version = store.schema_version()?;

    let partial = staging.path().join("archive.tar.gz");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)
        .with_context(|| format!("cannot write {}", partial.display()))?;
    let mut writer = ArchiveWriter {
        builder: tar::Builder::new(GzEncoder::new(file, flate2::Compression::default())),
        files: 0,
    };
    writer.add_file(&snapshot, Path::new(DATABASE))?;
    if let Some(config) = config_path {
        writer.add_file(config, Path::new(CONFIG))?;
    }
    for tree in TREES {
        writer.add_tree(&data_dir.join(tree), Path::new(tree))?;
    }
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        memex_version: crate::VERSION.to_string(),
        schema_version,
        created_at: util::unix_now(),
        file_count: writer.files,
    };
    writer.add_bytes(MANIFEST, serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    let file = writer.builder.into_inner()?.finish()?;
    file.sync_all()?;
    drop(file);

    std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&partial, output).with_context(|| format!("cannot write {}", output.display()))?;
    let size = std::fs::metadata(output)?.len();
    Ok(BackupInfo { path: output.to_path_buf(), manifest, size })
}

/// Checks that an archive member path is relative, stays inside the archive
/// root and belongs to the known layout.
fn checked_path(path: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => bail!("unsafe path in the archive: {}", path.display()),
        }
    }
    let Some(Component::Normal(top)) = clean.components().next() else {
        bail!("unsafe path in the archive: {}", path.display());
    };
    let top = top.to_string_lossy();
    let single = clean.components().count() == 1;
    let known =
        TREES.contains(&top.as_ref()) || (single && [MANIFEST, DATABASE, CONFIG].contains(&top.as_ref()));
    if !known {
        bail!("unexpected entry in the archive: {}", path.display());
    }
    Ok(clean)
}

fn open_archive(archive: &Path) -> Result<tar::Archive<GzDecoder<File>>> {
    let file = File::open(archive).with_context(|| format!("cannot open {}", archive.display()))?;
    Ok(tar::Archive::new(GzDecoder::new(file)))
}

/// Reads and validates a whole archive without extracting anything: every
/// path must be safe, every entry a regular file or a directory, and the
/// manifest must describe a backup this binary can restore.
pub fn inspect(archive: &Path) -> Result<Manifest> {
    let mut tar = open_archive(archive)?;
    let mut manifest: Option<Manifest> = None;
    let mut has_database = false;
    for entry in tar.entries().context("not a valid backup archive")? {
        let mut entry = entry.context("not a valid backup archive")?;
        let path = entry.path().context("invalid path in the archive")?.into_owned();
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            bail!("refusing the archive: {} is a link or a special file", path.display());
        }
        let clean = checked_path(&path)?;
        if kind.is_file() && clean == Path::new(MANIFEST) {
            let mut text = String::new();
            entry.by_ref().take(1 << 20).read_to_string(&mut text)?;
            manifest = Some(serde_json::from_str(&text).context("invalid manifest.json in the archive")?);
        } else if kind.is_file() && clean == Path::new(DATABASE) {
            has_database = true;
        }
    }
    let manifest = manifest.ok_or_else(|| anyhow!("not a Memex backup: manifest.json is missing"))?;
    if !has_database {
        bail!("not a Memex backup: memex.db is missing");
    }
    if manifest.format_version > FORMAT_VERSION {
        bail!(
            "this backup uses archive format {} but this version of Memex only knows format {}; update Memex first",
            manifest.format_version,
            FORMAT_VERSION
        );
    }
    let supported = supported_schema()?;
    if manifest.schema_version > supported {
        bail!(
            "this backup was made by a newer Memex ({}, database schema {}) than this binary supports (schema {}); update Memex first",
            manifest.memex_version,
            manifest.schema_version,
            supported
        );
    }
    Ok(manifest)
}

fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let mut tar = open_archive(archive)?;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let kind = entry.header().entry_type();
        let target = dest.join(checked_path(&path)?);
        if kind.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if kind.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode | 0o600)
                .open(&target)
                .with_context(|| format!("cannot write {}", target.display()))?;
            io::copy(&mut entry, &mut out)?;
        } else {
            bail!("refusing the archive: {} is a link or a special file", path.display());
        }
    }
    Ok(())
}

/// What a restore did.
#[derive(Debug)]
pub struct RestoreReport {
    pub manifest: Manifest,
    /// Where the data that was in place before the restore now lives.
    pub previous_data: Option<PathBuf>,
    /// Where the archived configuration was written, when it was not
    /// installed as the active one.
    pub config_copy: Option<PathBuf>,
    /// True when the archived configuration became the active one.
    pub config_installed: bool,
    pub reconciled: Vec<(String, ReconcileReport)>,
    /// The service was stopped and started again.
    pub service_restarted: bool,
}

/// Picks the directory the current data is moved to. A sibling of the data
/// directory is preferred; when that is impossible (the data directory is a
/// mount point, or its parent is read-only) a hidden directory inside it is
/// used instead.
fn aside_dir(data_dir: &Path, stamp: &str) -> Result<PathBuf> {
    let sibling = util::with_suffix(data_dir, &format!(".before-restore-{stamp}"));
    let probe = data_dir.join(format!(".restore-probe-{stamp}"));
    if std::fs::create_dir(&sibling).is_ok() {
        let same_fs =
            std::fs::write(&probe, b"").is_ok() && std::fs::rename(&probe, sibling.join(".probe")).is_ok();
        let _ = std::fs::remove_file(&probe);
        let _ = std::fs::remove_file(sibling.join(".probe"));
        if same_fs {
            return Ok(sibling);
        }
        let _ = std::fs::remove_dir(&sibling);
    }
    let inside = data_dir.join(format!(".before-restore-{stamp}"));
    std::fs::create_dir(&inside).with_context(|| format!("cannot create {}", inside.display()))?;
    Ok(inside)
}

/// Replaces the content of `data_dir` with the content of `archive`.
///
/// The archive is fully validated before anything is touched. The service is
/// stopped when it runs under systemd with this configuration file, the current data is moved aside (never
/// deleted), the archive is extracted, migrations run, search indexes are
/// rebuilt, and the service is started again.
///
/// The active configuration file is kept when there is one; the archived one
/// is then saved as `<data_dir>/config.restored.toml` for reference. On a
/// machine without configuration, the archived one is installed with its
/// `data_dir` pointing at `data_dir`.
pub fn restore(
    archive: &Path,
    data_dir: &Path,
    config_path: Option<&Path>,
    sys: &dyn System,
) -> Result<RestoreReport> {
    let manifest = inspect(archive)?;
    let stamp = util::timestamp();

    let was_active = config_path.is_some_and(|c| crate::setup::systemd::is_active_for(sys, c));
    if was_active {
        crate::setup::systemd::systemctl(sys, "stop")?;
    }

    std::fs::create_dir_all(data_dir).with_context(|| format!("cannot create {}", data_dir.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".memex-restore-")
        .tempdir_in(data_dir)
        .with_context(|| format!("cannot write in {}", data_dir.display()))?;
    extract(archive, staging.path()).context("cannot extract the archive; nothing was changed")?;

    // Move the current data aside, then the extracted data in place.
    let existing: Vec<&str> =
        DATA_ITEMS.into_iter().filter(|i| data_dir.join(i).symlink_metadata().is_ok()).collect();
    let previous_data = if existing.is_empty() {
        None
    } else {
        let aside = aside_dir(data_dir, &stamp)?;
        for item in existing {
            std::fs::rename(data_dir.join(item), aside.join(item))
                .with_context(|| format!("cannot move {item} to {}", aside.display()))?;
        }
        Some(aside)
    };
    for item in [DATABASE, "brains", "history"] {
        let source = staging.path().join(item);
        if source.exists() {
            std::fs::rename(&source, data_dir.join(item))
                .with_context(|| format!("cannot put {item} in place"))?;
        }
    }

    // Configuration.
    let mut config_copy = None;
    let mut config_installed = false;
    let archived_config = staging.path().join(CONFIG);
    if archived_config.exists() {
        match config_path {
            Some(active) if !active.exists() => {
                let mut config = crate::config::Config::load(&archived_config)?;
                config.data_dir = data_dir.to_path_buf();
                config.save(active)?;
                std::fs::set_permissions(active, std::fs::Permissions::from_mode(0o640))?;
                config_installed = true;
            }
            _ => {
                let copy = data_dir.join("config.restored.toml");
                std::fs::copy(&archived_config, &copy)?;
                std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600))?;
                config_copy = Some(copy);
            }
        }
    }
    drop(staging);

    // Opening the store runs the migrations; reconciling rebuilds the search
    // indexes (they are not part of the archive) and records files that were
    // written between the database snapshot and the file copy.
    let reconciled = {
        let service = Service::open(data_dir).context("cannot open the restored data")?;
        service.reconcile_all().context("cannot rebuild the indexes")?
    };
    for item in DATA_ITEMS.into_iter().chain(["config.restored.toml"]) {
        util::chown_tree_like(&data_dir.join(item), data_dir)?;
    }

    if was_active {
        crate::setup::systemd::systemctl(sys, "start")?;
    }
    Ok(RestoreReport {
        manifest,
        previous_data,
        config_copy,
        config_installed,
        reconciled,
        service_restarted: was_active,
    })
}

/// Deletes all but the `keep` most recent archives named `<prefix>*.tar.gz`
/// in `dir` (used for the automatic pre-update backups).
pub fn prune(dir: &Path, prefix: &str, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(prefix) && name.ends_with(".tar.gz")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    found.sort();
    let excess = found.len().saturating_sub(keep);
    for (_, path) in found.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::fake::FakeSystem;
    use memex_core::{Principal, Role, User, Via};
    use memex_service::WriteMode;

    fn admin(service: &Service) -> Principal {
        let user = User {
            id: memex_core::new_id(),
            email: "ada@example.test".into(),
            name: "Ada".into(),
            role: Role::Admin,
            locale: "en".into(),
            disabled: false,
            created_at: memex_core::now(),
        };
        service.store.create_user(&user, "hash").unwrap();
        Principal {
            user_id: user.id,
            user_name: user.name,
            role: Role::Admin,
            via: Via::Web,
            client: None,
            restrictions: None,
            authorization: None,
            can_write: true,
            keys: None,
        }
    }

    fn write(service: &Service, p: &Principal, brain: &str, path: &str, text: &str) {
        service.write(p, brain, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap();
    }

    #[test]
    fn round_trip() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let config_path = root.path().join("etc/config.toml");
        let config = crate::config::Config {
            data_dir: data.clone(),
            public_url: "https://brain.example".into(),
            ..Default::default()
        };
        config.save(&config_path).unwrap();

        let archive = root.path().join("out/backup.tar.gz");
        let (brain_id, who) = {
            let service = Service::open(&data).unwrap();
            let who = admin(&service);
            let brain = service.create_brain(&who, "Agency").unwrap();
            write(&service, &who, &brain.id, "notes/plan.md", "# Plan v1\n");
            write(&service, &who, &brain.id, "notes/plan.md", "# Plan v2\nSee [[clients/acme]].\n");
            write(&service, &who, &brain.id, "clients/acme.md", "Acme likes zeppelins.\n");
            service.store.set_setting("update_mode", "auto").unwrap();
            let info = create(&service.store, &data, Some(&config_path), &archive).unwrap();
            assert_eq!(info.manifest.format_version, FORMAT_VERSION);
            assert_eq!(info.manifest.memex_version, crate::VERSION);
            assert_eq!(info.manifest.schema_version, supported_schema().unwrap());
            assert!(info.manifest.file_count >= 4, "{:?}", info.manifest);
            assert_eq!(std::fs::metadata(&archive).unwrap().permissions().mode() & 0o777, 0o600);
            // Written after the backup: must be gone after the restore.
            write(&service, &who, &brain.id, "later.md", "too late\n");
            (brain.id, who)
        };
        // No staging leftovers next to the archive.
        assert_eq!(std::fs::read_dir(archive.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(inspect(&archive).unwrap().schema_version, supported_schema().unwrap());

        // Wipe everything, then restore on a "new machine" without configuration.
        std::fs::remove_dir_all(&data).unwrap();
        std::fs::remove_file(&config_path).unwrap();
        let sys = FakeSystem::new(false);
        let report = restore(&archive, &data, Some(&config_path), &sys).unwrap();
        assert!(report.previous_data.is_none());
        assert!(report.config_installed && !report.service_restarted);
        assert_eq!(crate::config::Config::load(&config_path).unwrap(), config);
        assert_eq!(report.reconciled.len(), 1);
        assert_eq!(report.reconciled[0].0, "agency");
        assert!(report.reconciled[0].1.indexed >= 2, "{:?}", report.reconciled);

        let service = Service::open(&data).unwrap();
        assert_eq!(service.store.count_users().unwrap(), 1);
        assert_eq!(service.store.get_user_by_email("ada@example.test").unwrap().unwrap().0.name, "Ada");
        assert_eq!(service.store.get_setting("update_mode").unwrap().as_deref(), Some("auto"));
        let plan = service.read(&who, &brain_id, "notes/plan.md").unwrap();
        assert_eq!(plan.bytes, b"# Plan v2\nSee [[clients/acme]].\n");
        assert!(service.read(&who, &brain_id, "later.md").is_err());
        let history = service.history(&who, &brain_id, "notes/plan.md", 10).unwrap();
        assert_eq!(history.len(), 2, "both versions are in the history");
        let first =
            service.read_version(&who, &brain_id, "notes/plan.md", history.last().unwrap().seq).unwrap();
        assert_eq!(first, b"# Plan v1\n");
        let hits = service.search(&who, &brain_id, "zeppelins", 10).unwrap();
        assert_eq!(
            hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
            ["clients/acme.md"],
            "index rebuilt"
        );
        drop(service);

        // Restore over existing data: it is moved aside, the service is
        // stopped and restarted, and the active configuration is kept.
        std::fs::write(data.join("brains/agency/extra.md"), "local edit").unwrap();
        let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
        let unit = format!("[Service]\nExecStart=/x/memex serve --config {}\n", config_path.display());
        sys.put_file(crate::setup::systemd::UNIT_PATH, &unit);
        let report = restore(&archive, &data, Some(&config_path), &sys).unwrap();
        let aside = report.previous_data.unwrap();
        assert!(aside.to_string_lossy().contains(".before-restore-"));
        assert_eq!(std::fs::read_to_string(aside.join("brains/agency/extra.md")).unwrap(), "local edit");
        assert!(aside.join("memex.db").exists());
        assert!(!data.join("brains/agency/extra.md").exists());
        assert!(!report.config_installed);
        assert_eq!(report.config_copy, Some(data.join("config.restored.toml")));
        assert_eq!(
            sys.commands(),
            [
                "systemctl is-active --quiet memex.service",
                "systemctl stop memex.service",
                "systemctl start memex.service"
            ]
        );
    }

    fn archive_with(dir: &Path, build: impl FnOnce(&mut tar::Builder<GzEncoder<File>>)) -> PathBuf {
        let path = dir.join("evil.tar.gz");
        let mut builder =
            tar::Builder::new(GzEncoder::new(File::create(&path).unwrap(), flate2::Compression::fast()));
        build(&mut builder);
        builder.into_inner().unwrap().finish().unwrap();
        path
    }

    fn raw_entry(
        builder: &mut tar::Builder<GzEncoder<File>>,
        name: &[u8],
        kind: tar::EntryType,
        body: &[u8],
    ) {
        // Write the name bytes directly: the safe API refuses `..` itself.
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_entry_type(kind);
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        if kind == tar::EntryType::Symlink {
            header.set_link_name("/etc/passwd").unwrap();
        }
        header.set_cksum();
        builder.append(&header, body).unwrap();
    }

    fn good_manifest() -> Vec<u8> {
        serde_json::to_vec(&Manifest {
            format_version: FORMAT_VERSION,
            memex_version: "0.1.0".into(),
            schema_version: 1,
            created_at: 0,
            file_count: 1,
        })
        .unwrap()
    }

    #[test]
    fn malicious_archives_are_rejected_before_anything_changes() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir_all(data.join("brains/keep")).unwrap();
        std::fs::write(data.join("brains/keep/a.md"), "precious").unwrap();
        let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
        let config_path = Path::new("/etc/memex/config.toml");
        sys.put_file(
            crate::setup::systemd::UNIT_PATH,
            "ExecStart=/x/memex serve --config /etc/memex/config.toml\n",
        );
        let file = tar::EntryType::Regular;

        type Case = (&'static str, Box<dyn Fn(&mut tar::Builder<GzEncoder<File>>)>);
        let cases: Vec<Case> = vec![
            ("unsafe path", Box::new(move |b| raw_entry(b, b"brains/../../escape.md", file, b"x"))),
            ("unsafe path", Box::new(move |b| raw_entry(b, b"/etc/cron.d/evil", file, b"x"))),
            ("unsafe path", Box::new(move |b| raw_entry(b, b"../outside", file, b"x"))),
            (
                "link or a special file",
                Box::new(|b| raw_entry(b, b"brains/link", tar::EntryType::Symlink, b"")),
            ),
            ("link or a special file", Box::new(|b| raw_entry(b, b"brains/hard", tar::EntryType::Link, b""))),
            ("unexpected entry", Box::new(move |b| raw_entry(b, b"bin/memex", file, b"x"))),
            ("unexpected entry", Box::new(move |b| raw_entry(b, b"memex.db/nested", file, b"x"))),
            ("manifest.json is missing", Box::new(move |b| raw_entry(b, b"memex.db", file, b"x"))),
        ];
        for (expected, build) in cases {
            let archive = archive_with(root.path(), |b| {
                build(b);
            });
            let err = format!("{:#}", restore(&archive, &data, Some(config_path), &sys).unwrap_err());
            assert!(err.contains(expected), "expected `{expected}` in `{err}`");
        }

        // A dangerous entry after a valid beginning is caught too.
        let archive = archive_with(root.path(), |b| {
            raw_entry(b, b"manifest.json", file, &good_manifest());
            raw_entry(b, b"memex.db", file, b"x");
            raw_entry(b, b"history/../../../etc/x", file, b"x");
        });
        assert!(restore(&archive, &data, Some(config_path), &sys).is_err());

        // A backup from the future is refused with an explanation.
        let mut future: Manifest = serde_json::from_slice(&good_manifest()).unwrap();
        future.schema_version = supported_schema().unwrap() + 1;
        future.memex_version = "99.0.0".into();
        let archive = archive_with(root.path(), |b| {
            raw_entry(b, b"manifest.json", file, &serde_json::to_vec(&future).unwrap());
            raw_entry(b, b"memex.db", file, b"x");
        });
        let err = restore(&archive, &data, Some(config_path), &sys).unwrap_err().to_string();
        assert!(err.contains("newer Memex (99.0.0"), "{err}");

        // Not even an archive.
        let garbage = root.path().join("garbage.tar.gz");
        std::fs::write(&garbage, b"this is not gzip").unwrap();
        assert!(restore(&garbage, &data, Some(config_path), &sys).is_err());

        // Nothing was touched and the service was never stopped.
        assert_eq!(std::fs::read_to_string(data.join("brains/keep/a.md")).unwrap(), "precious");
        assert!(sys.commands().is_empty(), "{:?}", sys.commands());
        assert_eq!(
            std::fs::read_dir(root.path())
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("before-restore"))
                .count(),
            0
        );
        assert!(!root.path().join("escape.md").exists());
    }

    #[test]
    fn shrinking_files_are_padded_and_old_backups_pruned() {
        let mut reader = ExactReader { inner: &b"abc"[..], remaining: 5 };
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abc\0\0");
        let mut reader = ExactReader { inner: &b"abcdef"[..], remaining: 2 };
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"ab");

        let dir = tempfile::tempdir().unwrap();
        for (i, name) in
            ["pre-update-1.tar.gz", "pre-update-2.tar.gz", "pre-update-3.tar.gz", "memex-x.tar.gz"]
                .iter()
                .enumerate()
        {
            let path = dir.path().join(name);
            std::fs::write(&path, b"x").unwrap();
            let when =
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + i as u64);
            File::options().write(true).open(&path).unwrap().set_modified(when).unwrap();
        }
        prune(dir.path(), "pre-update-", 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["memex-x.tar.gz", "pre-update-2.tar.gz", "pre-update-3.tar.gz"]);
    }
}
