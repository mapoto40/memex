//! Every side effect the setup assistant has on the machine goes through the
//! [`System`] trait, so that tests can assert exactly which files and
//! commands a scenario produces without root, systemd, nginx or network.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Result of a finished command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CmdOutput {
    /// Exit code; 127 when the program could not be started.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CmdOutput {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// The machine, as seen by the assistant.
pub trait System: Send + Sync {
    /// Running with root privileges?
    fn is_root(&self) -> bool;
    /// Runs a command to completion, capturing its output. `env` is added to
    /// the environment (used to keep secrets out of argv).
    fn run_env(&self, argv: &[&str], env: &[(&str, &str)]) -> CmdOutput;
    /// Path of `program` if it is installed.
    fn which(&self, program: &str) -> Option<PathBuf>;
    fn exists(&self, path: &Path) -> bool;
    fn is_dir(&self, path: &Path) -> bool;
    fn read(&self, path: &Path) -> Result<Vec<u8>>;
    /// Writes a file atomically with the given permissions.
    fn write(&self, path: &Path, contents: &[u8], mode: u32) -> Result<()>;
    /// Creates a directory (and its parents) with the given permissions.
    /// An existing directory is left untouched.
    fn mkdir(&self, path: &Path, mode: u32) -> Result<()>;
    /// Removes a file or symlink; missing files are not an error.
    fn remove(&self, path: &Path) -> Result<()>;
    fn remove_dir_all(&self, path: &Path) -> Result<()>;
    fn copy(&self, from: &Path, to: &Path, mode: u32) -> Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> Result<()>;
    /// Creates (or replaces) the symlink `link` pointing at `target`.
    fn symlink(&self, target: &Path, link: &Path) -> Result<()>;
    /// Downloads `url` to `dest` (mode 0755: only used for executables).
    fn download(&self, url: &str, dest: &Path) -> Result<()>;
    /// True when `GET url` answers with a success status.
    fn http_ok(&self, url: &str) -> bool;
    fn sleep(&self, duration: Duration);

    /// Runs a command without extra environment.
    fn run(&self, argv: &[&str]) -> CmdOutput {
        self.run_env(argv, &[])
    }

    /// Runs a command and fails with its error output when it does not succeed.
    fn run_checked(&self, argv: &[&str]) -> Result<CmdOutput> {
        let out = self.run(argv);
        if !out.ok() {
            let detail = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            bail!("`{}` failed (exit code {}): {detail}", argv.join(" "), out.code);
        }
        Ok(out)
    }
}

/// The real machine.
pub struct RealSystem {
    runtime: tokio::runtime::Runtime,
}

impl RealSystem {
    pub fn new() -> Result<RealSystem> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("cannot start the async runtime")?;
        Ok(RealSystem { runtime })
    }
}

fn set_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("cannot set permissions on {}", path.display()))
}

fn temp_sibling(path: &Path) -> PathBuf {
    crate::util::with_suffix(path, &format!(".memex-tmp-{}", std::process::id()))
}

impl System for RealSystem {
    fn is_root(&self) -> bool {
        crate::util::is_root()
    }

    fn run_env(&self, argv: &[&str], env: &[(&str, &str)]) -> CmdOutput {
        let Some((program, args)) = argv.split_first() else {
            return CmdOutput { code: 127, stderr: "empty command".into(), ..Default::default() };
        };
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).stdin(std::process::Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        match cmd.output() {
            Ok(out) => CmdOutput {
                // Killed by a signal: report a generic failure.
                code: out.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(e) => CmdOutput { code: 127, stdout: String::new(), stderr: format!("{program}: {e}") },
        }
    }

    fn which(&self, program: &str) -> Option<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let extra = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];
        std::env::split_paths(&path)
            .chain(extra.iter().map(PathBuf::from))
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
    }

    fn exists(&self, path: &Path) -> bool {
        path.symlink_metadata().is_ok()
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))
    }

    fn write(&self, path: &Path, contents: &[u8], mode: u32) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = temp_sibling(path);
        let _ = std::fs::remove_file(&tmp);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        set_mode(&tmp, mode)?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
    }

    fn mkdir(&self, path: &Path, mode: u32) -> Result<()> {
        // An existing directory keeps its permissions: it may be someone's
        // home or a mount point.
        if path.is_dir() {
            return Ok(());
        }
        std::fs::create_dir_all(path).with_context(|| format!("cannot create {}", path.display()))?;
        set_mode(path, mode)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("cannot remove {}", path.display())),
        }
    }

    fn remove_dir_all(&self, path: &Path) -> Result<()> {
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("cannot remove {}", path.display())),
        }
    }

    fn copy(&self, from: &Path, to: &Path, mode: u32) -> Result<()> {
        // Copy to a temporary name then rename: `to` may be a running binary.
        let tmp = temp_sibling(to);
        std::fs::copy(from, &tmp)
            .with_context(|| format!("cannot copy {} to {}", from.display(), tmp.display()))?;
        set_mode(&tmp, mode)?;
        std::fs::rename(&tmp, to).with_context(|| format!("cannot write {}", to.display()))
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        std::fs::rename(from, to)
            .with_context(|| format!("cannot rename {} to {}", from.display(), to.display()))
    }

    fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        let tmp = temp_sibling(link);
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(target, &tmp)
            .with_context(|| format!("cannot create the link {}", link.display()))?;
        std::fs::rename(&tmp, link).with_context(|| format!("cannot create the link {}", link.display()))
    }

    fn download(&self, url: &str, dest: &Path) -> Result<()> {
        let bytes = self.runtime.block_on(async {
            let client = http_client(Duration::from_secs(300))?;
            let res = client.get(url).send().await.with_context(|| format!("cannot download {url}"))?;
            if !res.status().is_success() {
                bail!("cannot download {url}: HTTP {}", res.status());
            }
            res.bytes().await.with_context(|| format!("cannot download {url}"))
        })?;
        self.write(dest, &bytes, 0o755)
    }

    fn http_ok(&self, url: &str) -> bool {
        self.runtime.block_on(async {
            let Ok(client) = http_client(Duration::from_secs(4)) else { return false };
            matches!(client.get(url).send().await, Ok(res) if res.status().is_success())
        })
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// HTTP client used by the command-line tools and the updater.
pub fn http_client(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("memex/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(15))
        .build()
        .context("cannot create the HTTP client")
}

#[cfg(test)]
pub mod fake {
    //! A recording [`System`] for tests: an in-memory file system, scripted
    //! command results, and a log of everything that was asked.

    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeSystem {
        pub root: bool,
        /// Programs found by `which`.
        pub programs: BTreeSet<String>,
        /// `(argv prefix, result)`: the first matching prefix wins; commands
        /// without a match succeed with empty output.
        pub responses: Mutex<Vec<(String, CmdOutput)>>,
        /// `(argv prefix, calls to let through, result)`: like `responses`
        /// but only from the n-th matching call on. Checked first.
        pub later_responses: Mutex<Vec<(String, usize, CmdOutput)>>,
        pub files: Mutex<BTreeMap<PathBuf, Vec<u8>>>,
        pub dirs: Mutex<BTreeSet<PathBuf>>,
        pub modes: Mutex<BTreeMap<PathBuf, u32>>,
        pub links: Mutex<BTreeMap<PathBuf, PathBuf>>,
        /// URLs answering successfully to `http_ok`.
        pub healthy: Mutex<BTreeSet<String>>,
        /// Everything that happened, in order.
        pub log: Mutex<Vec<String>>,
        /// Called at every `sleep` (lets a test play the part of the server).
        pub on_sleep: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }

    impl FakeSystem {
        pub fn new(root: bool) -> FakeSystem {
            FakeSystem { root, ..Default::default() }
        }

        pub fn with_programs(mut self, programs: &[&str]) -> FakeSystem {
            self.programs.extend(programs.iter().map(|p| p.to_string()));
            self
        }

        pub fn respond(&self, prefix: &str, code: i32, stdout: &str) {
            let out = CmdOutput { code, stdout: stdout.to_string(), stderr: String::new() };
            self.responses.lock().unwrap().push((prefix.to_string(), out));
        }

        /// Like [`respond`](Self::respond), after `skip` matching calls answered normally.
        pub fn respond_after(&self, prefix: &str, skip: usize, code: i32, stdout: &str) {
            let out = CmdOutput { code, stdout: stdout.to_string(), stderr: String::new() };
            self.later_responses.lock().unwrap().push((prefix.to_string(), skip, out));
        }

        pub fn put_file(&self, path: &str, contents: &str) {
            self.files.lock().unwrap().insert(PathBuf::from(path), contents.as_bytes().to_vec());
        }

        pub fn put_dir(&self, path: &str) {
            self.dirs.lock().unwrap().insert(PathBuf::from(path));
        }

        pub fn file(&self, path: &str) -> Option<String> {
            self.files.lock().unwrap().get(Path::new(path)).map(|b| String::from_utf8_lossy(b).into_owned())
        }

        pub fn mode(&self, path: &str) -> Option<u32> {
            self.modes.lock().unwrap().get(Path::new(path)).copied()
        }

        pub fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        /// Only the commands that were run.
        pub fn commands(&self) -> Vec<String> {
            self.log().into_iter().filter_map(|l| l.strip_prefix("run ").map(str::to_string)).collect()
        }

        fn record(&self, line: String) {
            self.log.lock().unwrap().push(line);
        }
    }

    impl System for FakeSystem {
        fn is_root(&self) -> bool {
            self.root
        }

        fn run_env(&self, argv: &[&str], env: &[(&str, &str)]) -> CmdOutput {
            let line = argv.join(" ");
            let names: Vec<&str> = env.iter().map(|(k, _)| *k).collect();
            if names.is_empty() {
                self.record(format!("run {line}"));
            } else {
                self.record(format!("run {line} [env {}]", names.join(",")));
            }
            for (prefix, skip, out) in self.later_responses.lock().unwrap().iter_mut() {
                if line.starts_with(prefix.as_str()) {
                    if *skip == 0 {
                        return out.clone();
                    }
                    *skip -= 1;
                }
            }
            let responses = self.responses.lock().unwrap();
            responses
                .iter()
                .find(|(prefix, _)| line.starts_with(prefix))
                .map(|(_, o)| o.clone())
                .unwrap_or_default()
        }

        fn which(&self, program: &str) -> Option<PathBuf> {
            self.programs.contains(program).then(|| PathBuf::from("/usr/bin").join(program))
        }

        fn exists(&self, path: &Path) -> bool {
            self.files.lock().unwrap().contains_key(path)
                || self.dirs.lock().unwrap().contains(path)
                || self.links.lock().unwrap().contains_key(path)
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.lock().unwrap().contains(path)
        }

        fn read(&self, path: &Path) -> Result<Vec<u8>> {
            self.files
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .with_context(|| format!("no file {}", path.display()))
        }

        fn write(&self, path: &Path, contents: &[u8], mode: u32) -> Result<()> {
            self.record(format!("write {} {mode:04o}", path.display()));
            self.files.lock().unwrap().insert(path.to_path_buf(), contents.to_vec());
            self.modes.lock().unwrap().insert(path.to_path_buf(), mode);
            Ok(())
        }

        fn mkdir(&self, path: &Path, mode: u32) -> Result<()> {
            self.record(format!("mkdir {} {mode:04o}", path.display()));
            self.dirs.lock().unwrap().insert(path.to_path_buf());
            Ok(())
        }

        fn remove(&self, path: &Path) -> Result<()> {
            self.record(format!("remove {}", path.display()));
            self.files.lock().unwrap().remove(path);
            self.links.lock().unwrap().remove(path);
            Ok(())
        }

        fn remove_dir_all(&self, path: &Path) -> Result<()> {
            self.record(format!("remove-dir {}", path.display()));
            self.dirs.lock().unwrap().retain(|d| !d.starts_with(path));
            self.files.lock().unwrap().retain(|f, _| !f.starts_with(path));
            Ok(())
        }

        fn copy(&self, from: &Path, to: &Path, mode: u32) -> Result<()> {
            self.record(format!("copy {} {} {mode:04o}", from.display(), to.display()));
            self.files.lock().unwrap().insert(to.to_path_buf(), b"<binary>".to_vec());
            Ok(())
        }

        fn rename(&self, from: &Path, to: &Path) -> Result<()> {
            self.record(format!("rename {} {}", from.display(), to.display()));
            let mut files = self.files.lock().unwrap();
            let data = files.remove(from).with_context(|| format!("no file {}", from.display()))?;
            files.insert(to.to_path_buf(), data);
            Ok(())
        }

        fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
            self.record(format!("symlink {} -> {}", link.display(), target.display()));
            self.files.lock().unwrap().remove(link);
            self.links.lock().unwrap().insert(link.to_path_buf(), target.to_path_buf());
            Ok(())
        }

        fn download(&self, url: &str, dest: &Path) -> Result<()> {
            self.record(format!("download {url} {}", dest.display()));
            self.files.lock().unwrap().insert(dest.to_path_buf(), b"<download>".to_vec());
            Ok(())
        }

        fn http_ok(&self, url: &str) -> bool {
            self.record(format!("probe {url}"));
            self.healthy.lock().unwrap().contains(url)
        }

        fn sleep(&self, _duration: Duration) {
            if let Some(hook) = self.on_sleep.lock().unwrap().as_ref() {
                hook();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_system_file_operations() {
        use std::os::unix::fs::PermissionsExt;
        let sys = RealSystem::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/a.conf");
        sys.mkdir(&dir.path().join("sub"), 0o750).unwrap();
        sys.mkdir(&dir.path().join("sub"), 0o777).unwrap();
        assert_eq!(std::fs::metadata(dir.path().join("sub")).unwrap().permissions().mode() & 0o777, 0o750);
        sys.write(&file, b"one", 0o640).unwrap();
        sys.write(&file, b"two", 0o640).unwrap();
        assert_eq!(sys.read(&file).unwrap(), b"two");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
        let link = dir.path().join("link");
        sys.symlink(&file, &link).unwrap();
        sys.symlink(&file, &link).unwrap();
        assert!(sys.exists(&link));
        sys.copy(&file, &dir.path().join("b"), 0o755).unwrap();
        sys.remove(&link).unwrap();
        sys.remove(&link).unwrap();
        assert!(!sys.exists(&link));
        assert!(sys.which("sh").is_some());
        assert!(sys.which("no-such-program-memex").is_none());
        let out = sys.run_env(&["sh", "-c", "printf %s \"$X\"; exit 3"], &[("X", "hello")]);
        assert_eq!((out.code, out.stdout.as_str()), (3, "hello"));
        assert_eq!(sys.run(&["/no/such/program"]).code, 127);
        assert!(sys.run_checked(&["false"]).is_err());
    }
}
