//! Exercises `install.sh` with a stub binary: no network, no root needed.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh")
}

const STUB: &str = "#!/bin/sh\necho \"stub memex $*\"\n";

fn stub(dir: &Path) -> PathBuf {
    let path = dir.join("stub-memex");
    std::fs::write(&path, STUB).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// Runs the installer with a clean environment plus `env`.
fn run(env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new("sh");
    cmd.arg(script()).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("LANG", "C");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::null()).output().unwrap()
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn syntax_is_valid_posix_sh() {
    for shell in ["sh", "dash", "bash"] {
        let Ok(out) = Command::new(shell).arg("-n").arg(script()).output() else { continue };
        assert!(out.status.success(), "{shell} -n: {}", text(&out));
    }
    let source = std::fs::read_to_string(script()).unwrap();
    assert!(source.starts_with("#!/bin/sh\n"));
    assert!(source.contains("set -eu"));
    assert!(source.trim_end().ends_with("main \"$@\""), "the script must run from a function called last");
    for bashism in ["[[ ", "function ", "echo -e", "&>", "<<<", "pipefail"] {
        assert!(!source.contains(bashism), "bashism in install.sh: {bashism}");
    }
    assert!(!source.lines().any(|l| l.trim_start().starts_with("local ")), "`local` is not POSIX");
}

#[test]
fn installs_a_local_binary_into_a_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("prefix");
    let binary = stub(dir.path());
    let env = [
        ("MEMEX_BINARY", binary.to_str().unwrap()),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ];
    let out = run(&env);
    assert!(out.status.success(), "{}", text(&out));
    let installed = prefix.join("bin/memex");
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), STUB);
    assert_eq!(std::fs::metadata(&installed).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(text(&out).contains(&format!("Memex is installed: {}", installed.display())), "{}", text(&out));
    assert!(!text(&out).contains("stub memex"), "MEMEX_NO_RUN must not start the assistant");
    // No temporary file left next to the binary.
    assert_eq!(std::fs::read_dir(prefix.join("bin")).unwrap().count(), 1);

    // In French.
    let mut french = env.to_vec();
    french.push(("LANG", "fr_FR.UTF-8"));
    let out = run(&french);
    assert!(text(&out).contains("Memex est installé"), "{}", text(&out));

    // A missing local binary is an error.
    let out = run(&[
        ("MEMEX_BINARY", "/no/such/file"),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ]);
    assert!(!out.status.success());
    assert!(text(&out).contains("File not found: /no/such/file"), "{}", text(&out));
}

#[test]
fn replaces_the_target_of_an_existing_symlink() {
    // Layout after `memex install`: <prefix>/bin/memex -> <data>/bin/memex.
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("prefix");
    let real = dir.path().join("data/bin/memex");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::create_dir_all(prefix.join("bin")).unwrap();
    std::fs::write(&real, "old version").unwrap();
    std::os::unix::fs::symlink(&real, prefix.join("bin/memex")).unwrap();
    let binary = stub(dir.path());
    let out = run(&[
        ("MEMEX_BINARY", binary.to_str().unwrap()),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(prefix.join("bin/memex").symlink_metadata().unwrap().file_type().is_symlink(), "still a link");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), STUB);
}

fn release_dir(dir: &Path, version: &str, good_checksum: bool) -> PathBuf {
    use sha2::Digest;
    let releases = dir.join("releases");
    std::fs::create_dir_all(&releases).unwrap();
    let target = format!("{}-unknown-linux-musl", std::env::consts::ARCH);
    let name = format!("memex-{version}-{target}.tar.gz");
    let mut builder =
        tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(STUB.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, format!("memex-{version}-{target}/memex"), STUB.as_bytes()).unwrap();
    let archive = builder.into_inner().unwrap().finish().unwrap();
    let digest = if good_checksum { hex::encode(sha2::Sha256::digest(&archive)) } else { "0".repeat(64) };
    std::fs::write(releases.join(format!("{name}.sha256")), format!("{digest}  {name}\n")).unwrap();
    std::fs::write(releases.join(name), archive).unwrap();
    releases
}

#[test]
fn downloads_verifies_and_unpacks_a_release() {
    if Command::new("curl").arg("--version").output().is_err() {
        eprintln!("curl not available: skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("prefix");
    let releases = release_dir(dir.path(), "9.9.9", true);
    let url = format!("file://{}", releases.display());
    let env = [
        ("MEMEX_VERSION", "v9.9.9"),
        ("MEMEX_DOWNLOAD_URL", url.as_str()),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ];
    let out = run(&env);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("Downloading Memex 9.9.9") && text(&out).contains("Checksum verified"),
        "{}",
        text(&out)
    );
    let installed = prefix.join("bin/memex");
    let run_installed = Command::new(&installed).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run_installed.stdout).trim(), "stub memex --version");

    // A wrong checksum aborts before anything is installed.
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("prefix");
    let releases = release_dir(dir.path(), "9.9.9", false);
    let url = format!("file://{}", releases.display());
    let out = run(&[
        ("MEMEX_VERSION", "9.9.9"),
        ("MEMEX_DOWNLOAD_URL", url.as_str()),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ]);
    assert!(!out.status.success());
    assert!(text(&out).contains("checksum mismatch"), "{}", text(&out));
    assert!(!prefix.join("bin/memex").exists());

    // A version that does not exist: clear failure.
    let out = run(&[
        ("MEMEX_VERSION", "1.2.3"),
        ("MEMEX_DOWNLOAD_URL", url.as_str()),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ]);
    assert!(!out.status.success());
    assert!(text(&out).contains("Download failed"), "{}", text(&out));
}

#[test]
fn without_a_terminal_it_tells_how_to_continue() {
    // `setsid` detaches from any controlling terminal, like `curl | sh` in a
    // script or a provisioning tool.
    if Command::new("setsid").arg("--version").output().is_err() {
        eprintln!("setsid not available: skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("prefix");
    let binary = stub(dir.path());
    let out = Command::new("setsid")
        .arg("--wait")
        .arg("sh")
        .arg(script())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("MEMEX_BINARY", &binary)
        .env("MEMEX_PREFIX", &prefix)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let installed = prefix.join("bin/memex");
    assert!(text(&out).contains("To continue, run:"), "{}", text(&out));
    assert!(text(&out).contains(&format!("{} setup", installed.display())), "{}", text(&out));
    assert!(!text(&out).contains("stub memex"));
}

#[test]
fn installs_what_the_release_packaging_produces() {
    if Command::new("curl").arg("--version").output().is_err() {
        eprintln!("curl not available: skipping");
        return;
    }
    // packaging/package.sh is what the release workflow runs: its output must
    // be accepted by install.sh (name, layout, checksum format).
    let dir = tempfile::tempdir().unwrap();
    let binary = stub(dir.path());
    let releases = dir.path().join("dist");
    let target = format!("{}-unknown-linux-musl", std::env::consts::ARCH);
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/package.sh");
    let out = Command::new("sh")
        .arg(&package)
        .args([binary.to_str().unwrap(), "v4.5.6", &target, releases.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let archive = releases.join(format!("memex-4.5.6-{target}.tar.gz"));
    assert!(archive.exists() && releases.join(format!("memex-4.5.6-{target}.tar.gz.sha256")).exists());
    // Same naming as the self-updater expects.
    assert_eq!(
        archive.file_name().unwrap().to_str().unwrap(),
        memex_cli::update::asset_name("4.5.6", &target)
    );

    let prefix = dir.path().join("prefix");
    let url = format!("file://{}", releases.display());
    let out = run(&[
        ("MEMEX_VERSION", "4.5.6"),
        ("MEMEX_DOWNLOAD_URL", url.as_str()),
        ("MEMEX_PREFIX", prefix.to_str().unwrap()),
        ("MEMEX_NO_RUN", "1"),
    ]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(std::fs::read_to_string(prefix.join("bin/memex")).unwrap(), STUB);
}
