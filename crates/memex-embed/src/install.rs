//! Installing a model into `<data_dir>/models/<id>/`.
//!
//! The source is a model directory or a `.tar.gz` of one. Either way the
//! files are staged in a temporary directory, verified against the manifest,
//! and only then moved into place with a rename, so a model directory is
//! always either absent or complete.

use crate::manifest::{sha256_file, Manifest, MANIFEST_FILE};
use crate::{Error, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Upper bound on the unpacked size of a model archive.
const MAX_UNPACKED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// A model has a handful of files; more means this is not a model archive.
const MAX_FILES: usize = 32;

/// Directory of the model `id` under `models_dir`.
pub fn model_dir(models_dir: &Path, id: &str) -> PathBuf {
    models_dir.join(id)
}

/// The manifest of the installed model `id`, if there is one. Cheap: the
/// model files themselves are not read.
pub fn installed(models_dir: &Path, id: &str) -> Option<Manifest> {
    Manifest::read(&model_dir(models_dir, id)).ok().filter(|m| m.id == id)
}

/// Removes the staging directory when dropped, unless it was moved away.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn staging_dir(models_dir: &Path) -> Result<Staging> {
    std::fs::create_dir_all(models_dir)
        .map_err(|e| Error::io(format!("cannot create {}", models_dir.display()), e))?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    // The leading dot keeps staging directories from ever being taken for a
    // model: ids cannot start with one.
    let dir = models_dir.join(format!(".staging-{}-{unique}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| Error::io(format!("cannot create {}", dir.display()), e))?;
    Ok(Staging(dir))
}

/// Installs the model found at `source` (a directory, or a gzip-compressed
/// tar archive) under `models_dir` and returns its manifest. An installed
/// model with the same id is replaced.
///
/// With `pinned`, the model must be exactly that one: same id and the same
/// file hashes. This is how a download is tied to the hashes compiled into
/// the binary rather than to what the downloaded manifest claims.
pub fn install(source: &Path, models_dir: &Path, pinned: Option<&Manifest>) -> Result<Manifest> {
    let staging = staging_dir(models_dir)?;
    if source.is_dir() {
        copy_model_dir(source, &staging.0)?;
    } else {
        unpack_archive(source, &staging.0)?;
    }
    let manifest = Manifest::read(&staging.0)?;
    if let Some(pinned) = pinned {
        manifest.matches_pinned(pinned)?;
    }
    manifest.verify_files(&staging.0)?;
    // Whatever else came along is not part of the model.
    let keep: Vec<&str> = manifest.files.iter().map(|f| f.name.as_str()).chain([MANIFEST_FILE]).collect();
    let listing = std::fs::read_dir(&staging.0)
        .map_err(|e| Error::io(format!("cannot list {}", staging.0.display()), e))?;
    for entry in listing.flatten() {
        if !keep.iter().any(|name| entry.file_name() == *name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }

    let target = model_dir(models_dir, &manifest.id);
    let retired = staging.0.with_extension("old");
    let had_previous = std::fs::rename(&target, &retired).is_ok();
    if let Err(e) = std::fs::rename(&staging.0, &target) {
        if had_previous {
            let _ = std::fs::rename(&retired, &target);
        }
        return Err(Error::io(format!("cannot move the model to {}", target.display()), e));
    }
    if had_previous {
        let _ = std::fs::remove_dir_all(&retired);
    }
    Ok(manifest)
}

/// Deletes the installed model `id`. Returns false when it was not installed.
pub fn remove(models_dir: &Path, id: &str) -> Result<bool> {
    // The id becomes a path component: refuse anything that is not one.
    if id.is_empty() || id.starts_with('.') || id.contains(['/', '\\']) {
        return Ok(false);
    }
    let dir = model_dir(models_dir, id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::io(format!("cannot remove {}", dir.display()), e)),
    }
}

/// Checks a downloaded file against the content of its `.sha256` companion
/// (`<hex digest>  <name>`, as written by `sha256sum`).
pub fn verify_checksum(file: &Path, checksum_file_content: &str) -> Result<()> {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let expected = checksum_file_content.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if expected.len() != 64 {
        return Err(Error::Integrity {
            file: name,
            reason: "the checksum file is not a SHA-256 sum".to_string(),
        });
    }
    let actual = sha256_file(file)?;
    if actual != expected {
        return Err(Error::Integrity {
            file: name,
            reason: format!("SHA-256 {actual} instead of {expected}"),
        });
    }
    Ok(())
}

/// Copies the manifest and the files it lists from `source` into `staging`.
fn copy_model_dir(source: &Path, staging: &Path) -> Result<()> {
    let manifest = Manifest::read(source)?;
    for name in manifest.files.iter().map(|f| f.name.as_str()).chain([MANIFEST_FILE]) {
        let (from, to) = (source.join(name), staging.join(name));
        std::fs::copy(&from, &to).map_err(|e| Error::io(format!("cannot copy {}", from.display()), e))?;
    }
    Ok(())
}

/// Unpacks the regular files of a model archive into `staging`, flat.
///
/// Entry paths are reduced to their file name: an archive cannot write
/// outside the staging directory, whatever it contains.
fn unpack_archive(archive: &Path, staging: &Path) -> Result<()> {
    let context = || format!("cannot read {}", archive.display());
    let file = std::fs::File::open(archive).map_err(|e| Error::io(context(), e))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let (mut total, mut count) = (0u64, 0usize);
    for entry in tar.entries().map_err(|e| Error::io(context(), e))? {
        let mut entry = entry.map_err(|e| Error::io(context(), e))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = entry
            .path()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|n| !n.starts_with('.'));
        let Some(name) = name else { continue };
        count += 1;
        if count > MAX_FILES {
            return Err(Error::Manifest("the archive holds too many files to be a model".to_string()));
        }
        let path = staging.join(&name);
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| Error::io(format!("cannot write {}", path.display()), e))?;
        // The size in a tar header is a claim; count what is really written.
        let written = std::io::copy(&mut entry.by_ref().take(MAX_UNPACKED_BYTES - total + 1), &mut out)
            .map_err(|e| Error::io(context(), e))?;
        total += written;
        if total > MAX_UNPACKED_BYTES {
            return Err(Error::Manifest("the archive is too large to be a model".to_string()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use crate::{Embedder, StaticModel};

    #[test]
    fn installs_from_a_directory_and_from_an_archive() {
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("source");
        let manifest = testing::write_tiny_model(&source, "tiny-a");
        // Stray files next to the model are not installed.
        std::fs::write(source.join("notes.txt"), "scratch").unwrap();
        let models = work.path().join("data/models");

        assert!(installed(&models, "tiny-a").is_none());
        assert_eq!(install(&source, &models, None).unwrap(), manifest);
        assert_eq!(installed(&models, "tiny-a").unwrap(), manifest);
        assert!(!model_dir(&models, "tiny-a").join("notes.txt").exists());
        assert_eq!(StaticModel::load(&model_dir(&models, "tiny-a")).unwrap().id(), "tiny-a");

        // Same thing from an archive, replacing the installed copy.
        let archive = testing::pack_archive(&source, work.path());
        let checksum = std::fs::read_to_string(work.path().join("memex-model-tiny-a.tar.gz.sha256")).unwrap();
        verify_checksum(&archive, &checksum).unwrap();
        assert_eq!(install(&archive, &models, Some(&manifest)).unwrap(), manifest);
        assert!(StaticModel::load(&model_dir(&models, "tiny-a")).is_ok());
        // Nothing is left behind in the models directory.
        let left: Vec<_> = std::fs::read_dir(&models).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["tiny-a"]);

        assert!(remove(&models, "tiny-a").unwrap());
        assert!(!remove(&models, "tiny-a").unwrap());
        assert!(!remove(&models, "../data").unwrap() && models.exists());
        assert!(installed(&models, "tiny-a").is_none());
    }

    #[test]
    fn tampered_sources_are_rejected_and_leave_nothing_behind() {
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("source");
        let manifest = testing::write_tiny_model(&source, "tiny-a");
        let models = work.path().join("models");
        install(&source, &models, None).unwrap();
        let good_archive = testing::pack_archive(&source, work.path());
        let checksum = std::fs::read_to_string(work.path().join("memex-model-tiny-a.tar.gz.sha256")).unwrap();

        // A modified file in the directory.
        let mut bytes = std::fs::read(source.join("model.safetensors")).unwrap();
        bytes[40] ^= 0x55;
        std::fs::write(source.join("model.safetensors"), &bytes).unwrap();
        let err = install(&source, &models, None).unwrap_err();
        assert!(matches!(&err, Error::Integrity { file, .. } if file == "model.safetensors"), "{err}");
        // The same inside an archive: its own checksum is fine, the content is not.
        let bad_dir = work.path().join("bad");
        std::fs::create_dir(&bad_dir).unwrap();
        let bad_archive = testing::pack_archive(&source, &bad_dir);
        assert!(matches!(install(&bad_archive, &models, None).unwrap_err(), Error::Integrity { .. }));
        // An archive that does not match its published checksum.
        assert!(matches!(verify_checksum(&bad_archive, &checksum).unwrap_err(), Error::Integrity { .. }));
        assert!(verify_checksum(&good_archive, "not a sum").is_err());
        // A corrupted archive.
        let mut raw = std::fs::read(&good_archive).unwrap();
        let middle = raw.len() / 2;
        raw[middle] ^= 0xff;
        let corrupt = work.path().join("corrupt.tar.gz");
        std::fs::write(&corrupt, &raw).unwrap();
        assert!(install(&corrupt, &models, None).is_err());
        // A valid model that is not the pinned one.
        let other = work.path().join("other");
        let mut other_manifest = testing::write_tiny_model(&other, "tiny-a");
        std::fs::write(other.join("LICENSE"), "Different content.\n").unwrap();
        other_manifest.files.retain(|f| f.name != "LICENSE");
        other_manifest.files.push(crate::ManifestFile {
            name: "LICENSE".into(),
            sha256: sha256_file(&other.join("LICENSE")).unwrap(),
            size: 19,
            upstream: false,
        });
        other_manifest.write(&other).unwrap();
        install(&other, &work.path().join("elsewhere"), None).unwrap();
        assert!(matches!(install(&other, &models, Some(&manifest)).unwrap_err(), Error::Manifest(_)));
        // Not a model at all.
        assert!(install(work.path(), &models, None).is_err());
        assert!(install(&work.path().join("missing.tar.gz"), &models, None).is_err());

        // After all these failures the first installation is intact and no
        // staging directory remains.
        assert_eq!(installed(&models, "tiny-a").unwrap(), manifest);
        assert!(StaticModel::load(&model_dir(&models, "tiny-a")).is_ok());
        let left: Vec<_> = std::fs::read_dir(&models).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["tiny-a"]);
    }

    #[test]
    fn archives_cannot_write_outside_the_staging_directory() {
        let work = tempfile::tempdir().unwrap();
        let archive = work.path().join("evil.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut add = |path: &str, data: &[u8]| {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            // `set_path` refuses `..`; write the raw name like a hostile archive would.
            header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            tar.append(&header, data).unwrap();
        };
        add("../../escaped.txt", b"x");
        add("/tmp/memex-absolute-escape.txt", b"x");
        add("sub/dir/manifest.json", b"{}");
        tar.into_inner().unwrap().finish().unwrap();

        let models = work.path().join("a/b/models");
        assert!(install(&archive, &models, None).is_err());
        assert!(!work.path().join("a/escaped.txt").exists() && !work.path().join("a/b/escaped.txt").exists());
        assert!(!Path::new("/tmp/memex-absolute-escape.txt").exists());
        assert_eq!(std::fs::read_dir(&models).unwrap().count(), 0);
    }
}
