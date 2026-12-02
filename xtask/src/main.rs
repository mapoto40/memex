//! Build tasks: `cargo xtask <task>`.
//!
//! - `ui [--release]`: builds the web UI (`crates/memex-ui`) into
//!   `crates/memex-ui/dist`, which the server embeds.
//! - `i18n-check`: checks that every language defines the same keys.
//! - `dev [-- <memex serve args>]`: builds the UI (debug) then runs the server.
//!
//! No Trunk, no Node: only `cargo`, the `wasm32-unknown-unknown` target and
//! the `wasm-bindgen` CLI (same version as the `wasm-bindgen` crate).

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{env, fs};

type Result<T> = std::result::Result<T, String>;

/// Version of the `wasm-bindgen` crate pinned in `crates/memex-ui/Cargo.toml`.
const WASM_BINDGEN_VERSION: &str = "0.2.130";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("ui") => ui(args.iter().any(|a| a == "--release")),
        Some("i18n-check") => i18n_check(),
        Some("dev") => dev(&args[1..]),
        _ => {
            eprintln!("usage: cargo xtask <ui [--release] | i18n-check | dev [-- <serve args>]>");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cmd: &mut Command) -> Result<()> {
    let shown = format!("{cmd:?}");
    let status = cmd.status().map_err(|e| format!("cannot run {shown}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{shown} failed ({status})"))
    }
}

fn cargo() -> Command {
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    // The UI crate has its own workspace: do not leak this build's settings.
    for var in ["CARGO_TARGET_DIR", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WORKSPACE_WRAPPER"] {
        cmd.env_remove(var);
    }
    cmd
}

fn i18n_check() -> Result<()> {
    run(cargo().current_dir(root()).args(["test", "--quiet", "-p", "memex-i18n"]))?;
    println!("i18n: catalogues are in sync");
    Ok(())
}

fn dev(args: &[String]) -> Result<()> {
    ui(false)?;
    let extra: Vec<&String> = args.iter().skip_while(|a| *a != "--").skip(1).collect();
    run(cargo().current_dir(root()).args(["run", "-p", "memex-cli", "--", "serve"]).args(extra))
}

fn ui(release: bool) -> Result<()> {
    let crate_dir = root().join("crates/memex-ui");
    let dist = crate_dir.join("dist");
    let statics = crate_dir.join("static");

    let version = Command::new("wasm-bindgen").arg("--version").output().map_err(|_| {
        format!("the wasm-bindgen CLI is missing: cargo install wasm-bindgen-cli --version {WASM_BINDGEN_VERSION} --locked")
    })?;
    let version = String::from_utf8_lossy(&version.stdout).trim().to_string();
    if !version.ends_with(WASM_BINDGEN_VERSION) {
        return Err(format!(
            "wasm-bindgen CLI {WASM_BINDGEN_VERSION} is required (found `{version}`): \
             cargo install wasm-bindgen-cli --version {WASM_BINDGEN_VERSION} --locked"
        ));
    }

    let mut build = cargo();
    build.current_dir(&crate_dir).args(["build", "--lib", "--target", "wasm32-unknown-unknown"]);
    if release {
        build.arg("--release");
    }
    run(&mut build)?;

    let profile = if release { "release" } else { "debug" };
    let wasm = crate_dir.join("target/wasm32-unknown-unknown").join(profile).join("memex_ui.wasm");

    // Build into a fresh directory, then swap, so a running debug server
    // never serves a half-written bundle for long.
    let staging = crate_dir.join("target/dist-staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("cannot create {}: {e}", staging.display()))?;
    let mut bindgen = Command::new("wasm-bindgen");
    bindgen.args(["--target", "web", "--no-typescript", "--out-name", "memex_ui", "--out-dir"]).arg(&staging);
    if release {
        bindgen.arg("--remove-name-section").arg("--remove-producers-section");
    }
    run(bindgen.arg(&wasm))?;
    copy_dir(&statics, &staging)?;

    // Cache busting: every reference carries a hash of the file it points to.
    let mut versions = Vec::new();
    for name in ["memex_ui_bg.wasm", "memex_ui.js", "editor.js", "app.css", "theme.js", "favicon.svg"] {
        versions.push((name, hash_file(&staging.join(name))?));
    }
    stamp(&staging.join("boot.js"), &versions)?;
    versions.push(("boot.js", hash_file(&staging.join("boot.js"))?));
    stamp(&staging.join("index.html"), &versions)?;

    fs::create_dir_all(&dist).map_err(|e| format!("cannot create {}: {e}", dist.display()))?;
    clear_dir(&dist)?;
    copy_dir(&staging, &dist)?;
    let _ = fs::remove_dir_all(&staging);

    let size = fs::metadata(dist.join("memex_ui_bg.wasm")).map(|m| m.len()).unwrap_or(0);
    println!("ui: built {} ({profile}, wasm {} KiB)", dist.display(), size / 1024);
    Ok(())
}

fn clear_dir(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let res = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        res.map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            fs::copy(&src, &dst).map_err(|e| format!("cannot copy {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// FNV-1a, 64 bits: enough to tell two builds apart, and dependency-free.
fn hash_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Ok(format!("{:012x}", h & 0xffff_ffff_ffff))
}

/// Appends `?v=<hash>` to every quoted reference to one of `versions` in `file`.
fn stamp(file: &Path, versions: &[(&str, String)]) -> Result<()> {
    let mut text = fs::read_to_string(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    for (name, hash) in versions {
        for quote in ['"', '\''] {
            text = text.replace(&format!("/{name}{quote}"), &format!("/{name}?v={hash}{quote}"));
        }
    }
    fs::write(file, text).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_references() {
        let dir = env::temp_dir().join(format!("memex-xtask-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("index.html");
        fs::write(&file, r#"<link href="/app.css"><script src="/boot.js"></script> './app.css'"#).unwrap();
        stamp(&file, &[("app.css", "abc".into()), ("boot.js", "def".into())]).unwrap();
        let out = fs::read_to_string(&file).unwrap();
        assert_eq!(
            out,
            r#"<link href="/app.css?v=abc"><script src="/boot.js?v=def"></script> './app.css?v=abc'"#
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
