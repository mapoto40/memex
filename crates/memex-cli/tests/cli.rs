//! Drives the real `memex` binary through its scriptable subcommands, in a
//! temporary directory. Nothing here needs root, systemd or the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Instance {
    dir: tempfile::TempDir,
}

impl Instance {
    fn new() -> Instance {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::write(
            dir.path().join("config.toml"),
            format!("data_dir = \"{}\"\npublic_url = \"https://brain.example.com\"\n", data.display()),
        )
        .unwrap();
        Instance { dir }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn config(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    fn memex(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_memex"))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("MEMEX_CONFIG", self.config())
            // Never reach the Internet from tests.
            .env("MEMEX_UPDATE_URL", "http://127.0.0.1:1/feed")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.memex(args);
        assert!(out.status.success(), "memex {args:?} failed: {}", text(&out));
        text(&out)
    }

    fn fails(&self, args: &[&str]) -> String {
        let out = self.memex(args);
        assert!(!out.status.success(), "memex {args:?} should fail: {}", text(&out));
        text(&out)
    }
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn value_after<'a>(text: &'a str, marker: &str) -> &'a str {
    text.split(marker)
        .nth(1)
        .unwrap_or_else(|| panic!("no `{marker}` in {text}"))
        .split_whitespace()
        .next()
        .unwrap()
}

fn add_admin(data: &Path, email: &str) {
    let store = memex_store::Store::open(&data.join("memex.db")).unwrap();
    let user = memex_core::User {
        id: memex_core::new_id(),
        email: email.into(),
        name: "Ada".into(),
        role: memex_core::Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    store.create_user(&user, "hash").unwrap();
}

#[test]
fn version_and_help() {
    let i = Instance::new();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(i.ok(&["version"]).trim(), format!("memex {version}"));
    // `--version` is what the updater runs on a freshly downloaded binary.
    assert_eq!(i.ok(&["--version"]).trim(), format!("memex {version}"));
    assert_eq!(memex_cli::update::binary_version(Path::new(env!("CARGO_BIN_EXE_memex"))).unwrap(), version);
    // Without a terminal, `memex` alone shows the help instead of the assistant.
    let help = i.ok(&[]);
    for sub in [
        "serve",
        "setup",
        "install",
        "update",
        "status",
        "backup",
        "restore",
        "reset",
        "uninstall",
        "reindex",
        "admin-key",
        "version",
    ] {
        assert!(help.contains(sub), "{sub} missing from help:\n{help}");
    }
    let help = i.ok(&["install", "--help"]);
    for flag in [
        "--mode",
        "--domain",
        "--port",
        "--email",
        "--proxy",
        "--https",
        "--tunnel-token",
        "--data-dir",
        "--no-systemd",
        "--no-start",
        "--yes",
        "--lang",
    ] {
        assert!(help.contains(flag), "{flag} missing from install help:\n{help}");
    }
    for mode in ["ip", "domain", "tunnel-quick", "tunnel-named"] {
        assert!(help.contains(mode), "{mode}");
    }
}

#[test]
fn commands_explain_what_is_missing_without_a_terminal() {
    let i = Instance::new();
    assert!(i.fails(&["setup"]).contains("needs a terminal"));
    assert!(i.fails(&["install"]).contains("--mode"));
    assert!(i.fails(&["--lang", "fr", "install"]).contains("Pas de terminal"));
    assert!(i.fails(&["status", "--nope"]).contains("--nope"));
    // Nothing installed yet.
    assert!(i.fails(&["backup"]).contains("No Memex data was found"));
    assert!(i.fails(&["admin-key"]).contains("No Memex data was found"));
    assert!(i.ok(&["status"]).contains("No data yet"));
    assert!(!i.data().exists(), "read-only commands must not create the data directory");
}

#[test]
fn maintenance_commands_round_trip() {
    let i = Instance::new();
    drop(memex_service::Service::open(&i.data()).unwrap());

    // No account yet: a setup key and its link.
    let out = i.ok(&["admin-key"]);
    let key = value_after(&out, "(single use): ");
    assert!(out.contains(&format!("https://brain.example.com/setup?key={key}")), "{out}");
    let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
    assert!(memex_auth::accounts::admin_key_is_valid(&store, key).unwrap());
    drop(store);
    // `reset --password-link` does the same while nobody has signed up.
    assert!(i.ok(&["reset", "--password-link"]).contains("/setup?key="));

    add_admin(&i.data(), "ada@example.test");
    assert!(i.ok(&["admin-key"]).contains("memex reset"));
    let out = i.ok(&["reset", "--password-link"]);
    assert!(out.contains("ada@example.test"), "{out}");
    let token = value_after(&out, "/reset-password?token=");
    let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
    assert_eq!(memex_auth::accounts::peek_password_reset(&store, token).unwrap().email, "ada@example.test");
    drop(store);
    assert!(i
        .fails(&["reset", "--password-link", "--email", "nobody@example.test"])
        .contains("nobody@example.test"));
    assert!(i.fails(&["reset"]).contains("--password-link or --erase"));

    // Status, in both languages.
    let status = i.ok(&["status"]);
    assert!(
        status.contains("Users: 1, brains: 0") && status.contains("https://brain.example.com"),
        "{status}"
    );
    assert!(status.contains("no answer"), "{status}");
    assert!(i.ok(&["--lang", "fr", "status"]).contains("Utilisateurs : 1"));

    // Backup, to the default location and to a chosen file.
    let out = i.ok(&["backup"]);
    let default = PathBuf::from(value_after(&out, "Backup written to "));
    assert!(default.starts_with(i.data().join("backups")) && default.exists(), "{out}");
    let archive = i.dir.path().join("b.tar.gz");
    i.ok(&["backup", "--output", archive.to_str().unwrap()]);

    // Restore needs --yes without a terminal, then brings the admin back.
    add_admin(&i.data(), "later@example.test");
    assert!(i.fails(&["restore", archive.to_str().unwrap()]).contains("--yes"));
    let out = i.ok(&["restore", archive.to_str().unwrap(), "--yes"]);
    assert!(out.contains("The backup was restored") && out.contains(".before-restore-"), "{out}");
    assert!(i.ok(&["status"]).contains("Users: 1,"));
    assert!(i.fails(&["restore", "/no/such/backup.tar.gz", "--yes"]).contains("/no/such/backup.tar.gz"));

    i.ok(&["reindex"]);

    // Update: mode switch, unreachable feed, nothing to roll back to.
    assert!(i.ok(&["update", "--mode", "auto"]).contains("auto"));
    assert!(i.ok(&["status"]).contains("Updates: auto"));
    assert!(i.fails(&["update", "--mode", "sometimes"]).contains("sometimes"));
    assert!(i.fails(&["update", "--check"]).contains("Could not check for updates"));
    assert!(i.fails(&["update", "--rollback", "--yes"]).contains("no previous version"));

    // Erase: both confirmations are required; a backup is taken first.
    assert!(i.fails(&["reset", "--erase"]).contains("--yes"));
    assert!(i.fails(&["reset", "--erase", "--yes"]).contains("--confirm ERASE"));
    assert!(i.ok(&["reset", "--erase", "--yes", "--confirm", "nope"]).contains("Cancelled"));
    assert!(i.ok(&["status"]).contains("Users: 1,"));
    let out = i.ok(&["reset", "--erase", "--yes", "--confirm", "ERASE"]);
    assert!(out.contains("pre-erase-") && out.contains("/setup?key="), "{out}");
    assert!(i.ok(&["status"]).contains("Users: 0,"));
}
