//! Supervises `cloudflared` while the user keeps the tunnel on.
//!
//! The counterpart of the server's own supervisor (`memex-cli`), for an
//! app that also runs on Windows: the child is a direct one, killed when
//! the tunnel is dropped. `cloudflared` is never downloaded here; it must
//! be installed on the device.

use memex_core::tunnel::parse_quick_url;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// What the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A temporary address, different at every start.
    Quick,
    /// The user's own Cloudflare tunnel, with a fixed address.
    Named { token: String },
}

/// What the supervisor reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// Quick tunnel: the address it got.
    Url(String),
    /// A connection to Cloudflare is established.
    Up,
    /// `cloudflared` stopped or could not be started; it is tried again.
    Down,
}

pub(crate) type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

/// A running tunnel. Dropping it stops `cloudflared`.
pub(crate) struct Tunnel {
    task: tokio::task::JoinHandle<()>,
}

impl Tunnel {
    /// Stops `cloudflared` and waits until it is gone.
    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // The child belongs to the task and is killed with it.
        self.task.abort();
    }
}

fn file_name() -> &'static str {
    if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    }
}

/// Where `cloudflared` is usually installed, besides the `PATH` (which a
/// graphical app often gets without the user's additions).
fn usual_places() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(base) = std::env::var_os(var) {
                dirs.push(PathBuf::from(base).join("cloudflared"));
            }
        }
    } else {
        dirs.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", "/snap/bin"].map(PathBuf::from));
    }
    dirs
}

fn find_in(dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.into_iter().map(|dir| dir.join(file_name())).find(|path| path.is_file())
}

/// The `cloudflared` to run, if there is one: the program the app was
/// told to use and no other, else the one installed on this device.
pub(crate) fn find_program(named: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = named {
        return path.is_file().then(|| path.to_path_buf());
    }
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>());
    find_in(on_path.unwrap_or_default()).or_else(|| find_in(usual_places()))
}

/// Arguments and environment of `cloudflared` for a tunnel towards the
/// local port. The token of a named tunnel travels in the environment,
/// never on the command line where other users of the machine could read
/// it.
pub(crate) fn command_line(kind: &Kind, port: u16) -> (Vec<String>, Vec<(String, String)>) {
    let mut args: Vec<String> = ["tunnel", "--no-autoupdate"].map(String::from).to_vec();
    match kind {
        Kind::Quick => {
            args.extend(["--url".to_string(), format!("http://127.0.0.1:{port}")]);
            (args, Vec::new())
        }
        Kind::Named { token } => {
            args.push("run".to_string());
            (args, vec![("TUNNEL_TOKEN".to_string(), token.clone())])
        }
    }
}

/// The host name of a named tunnel as the user may have typed or pasted
/// it: a bare DNS name, lower case. `None` when it is not one.
pub(crate) fn normalize_hostname(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let host = text.split('/').next().unwrap_or_default().trim_end_matches('.').to_ascii_lowercase();
    let label_ok = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let is_name = host.len() <= 253 && host.contains('.') && host.split('.').all(label_ok);
    // An address made of numbers only is not a public host name.
    let numeric = host.split('.').all(|label| label.bytes().all(|b| b.is_ascii_digit()));
    (is_name && !numeric).then_some(host)
}

/// Delays between restarts of the child.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    /// A run at least this long resets the delay to `initial`.
    pub stable_after: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(60),
            stable_after: Duration::from_secs(60),
        }
    }
}

/// Starts `cloudflared` and keeps it running until the tunnel is dropped.
/// Must be called inside a Tokio runtime.
pub(crate) fn start(program: &Path, kind: Kind, port: u16, on_event: OnEvent, backoff: Backoff) -> Tunnel {
    let program = program.to_path_buf();
    let task = tokio::spawn(async move {
        let mut delay = backoff.initial;
        loop {
            let started = Instant::now();
            match run_once(&program, &kind, port, &on_event).await {
                Ok(status) => tracing::warn!("cloudflared exited ({status}); restarting in {delay:?}"),
                Err(e) => tracing::error!("cannot run {}: {e}; retrying in {delay:?}", program.display()),
            }
            on_event(Event::Down);
            if started.elapsed() >= backoff.stable_after {
                delay = backoff.initial;
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(backoff.max);
        }
    });
    Tunnel { task }
}

async fn run_once(
    program: &Path,
    kind: &Kind,
    port: u16,
    on_event: &OnEvent,
) -> std::io::Result<std::process::ExitStatus> {
    let (args, env) = command_line(kind, port);
    let mut child = Command::new(program)
        .args(&args)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    // cloudflared logs to stderr; both streams are read to be safe.
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    if let Some(out) = child.stdout.take() {
        tokio::spawn(forward_lines(out, tx.clone()));
    }
    if let Some(err) = child.stderr.take() {
        tokio::spawn(forward_lines(err, tx.clone()));
    }
    drop(tx);

    let quick = *kind == Kind::Quick;
    let mut last_url: Option<String> = None;
    let mut up = false;
    let mut read = |line: String| {
        tracing::debug!(target: "cloudflared", "{line}");
        if quick {
            if let Some(url) = parse_quick_url(&line).filter(|u| last_url.as_ref() != Some(u)) {
                last_url = Some(url.clone());
                on_event(Event::Url(url));
            }
        }
        if !up && line.contains("Registered tunnel connection") {
            up = true;
            on_event(Event::Up);
        }
    };
    let status = loop {
        tokio::select! {
            line = rx.recv() => match line {
                Some(line) => read(line),
                // Both streams closed: only the exit status is left.
                None => break child.wait().await?,
            },
            status = child.wait() => break status?,
        }
    };
    // Lines written just before the exit may still be in the pipe.
    while let Ok(Some(line)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
        read(line);
    }
    Ok(status)
}

async fn forward_lines(stream: impl AsyncRead + Unpin, tx: mpsc::UnboundedSender<String>) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if tx.send(line).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let (args, env) = command_line(&Kind::Quick, 47821);
        assert_eq!(args, ["tunnel", "--no-autoupdate", "--url", "http://127.0.0.1:47821"]);
        assert!(env.is_empty());
        let (args, env) = command_line(&Kind::Named { token: "secret-token".into() }, 47821);
        assert_eq!(args, ["tunnel", "--no-autoupdate", "run"]);
        // The token never appears in argv.
        assert_eq!(env, [("TUNNEL_TOKEN".to_string(), "secret-token".to_string())]);
    }

    #[test]
    fn host_names_of_named_tunnels() {
        for (typed, host) in [
            ("brain.example.org", "brain.example.org"),
            (" https://Brain.Example.org/mcp ", "brain.example.org"),
            ("http://brain.example.org/", "brain.example.org"),
            ("a-b.example.org.", "a-b.example.org"),
        ] {
            assert_eq!(normalize_hostname(typed).as_deref(), Some(host), "{typed}");
        }
        for bad in [
            "",
            "localhost",
            "127.0.0.1",
            "brain.example.org:8443",
            "user@brain.example.org",
            "-a.example.org",
            "a..example.org",
            "exa mple.org",
            "[::1]",
        ] {
            assert_eq!(normalize_hostname(bad), None, "{bad:?}");
        }
    }

    #[cfg(unix)]
    mod with_a_fake_cloudflared {
        use super::super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Mutex;

        /// Each start prints a banner with another address, then stays up
        /// from the given run on (earlier runs exit at once).
        fn fake(dir: &Path, stays_from_run: u32) -> PathBuf {
            let script = dir.join("cloudflared");
            let body = format!(
                r#"#!/bin/sh
n=$(cat "{dir}/runs" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "{dir}/runs"
echo "$*" > "{dir}/args"
echo "${{TUNNEL_TOKEN:-none}}" > "{dir}/token"
echo "INF Requesting new quick Tunnel on trycloudflare.com..." >&2
echo "INF |  https://fake-tunnel-$n.trycloudflare.com  |" >&2
echo "INF |  https://fake-tunnel-$n.trycloudflare.com  |" >&2
echo "INF Registered tunnel connection connIndex=0" >&2
if [ "$n" -ge {stays_from_run} ]; then
  echo "$$" > "{dir}/pid"
  exec sleep 600
fi
exit 1
"#,
                dir = dir.display()
            );
            std::fs::write(&script, body).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            script
        }

        fn alive(pid: i32) -> bool {
            // A killed but not yet reaped process is a zombie.
            match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                Ok(stat) => !stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'),
                Err(_) => false,
            }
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

        fn fast() -> Backoff {
            Backoff {
                initial: Duration::from_millis(20),
                max: Duration::from_millis(50),
                stable_after: Duration::from_secs(60),
            }
        }

        fn recorder() -> (Arc<Mutex<Vec<Event>>>, OnEvent) {
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            (events, Arc::new(move |e| sink.lock().unwrap().push(e)))
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_quick_tunnel_changes_address_at_each_start_and_dies_with_its_handle() {
            let dir = tempfile::tempdir().unwrap();
            let script = fake(dir.path(), 2);
            let (events, on_event) = recorder();
            let tunnel = start(&script, Kind::Quick, 4321, on_event, fast());
            let pid_file = dir.path().join("pid");
            let read_pid =
                || std::fs::read_to_string(&pid_file).ok().and_then(|s| s.trim().parse::<i32>().ok());
            wait_for(|| read_pid().is_some() && events.lock().unwrap().len() >= 5).await;
            assert_eq!(
                *events.lock().unwrap(),
                [
                    Event::Url("https://fake-tunnel-1.trycloudflare.com".into()),
                    Event::Up,
                    Event::Down,
                    Event::Url("https://fake-tunnel-2.trycloudflare.com".into()),
                    Event::Up,
                ],
                "one address per run, though the banner repeats it"
            );
            let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
            assert_eq!(args.trim(), "tunnel --no-autoupdate --url http://127.0.0.1:4321");
            let pid = read_pid().unwrap();
            assert!(alive(pid));

            tunnel.stop().await;
            wait_for(|| !alive(pid)).await;
            // Not restarted afterwards.
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(std::fs::read_to_string(dir.path().join("runs")).unwrap().trim(), "2");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_named_tunnel_gets_its_token_from_the_environment() {
            let dir = tempfile::tempdir().unwrap();
            let script = fake(dir.path(), 1);
            let (events, on_event) = recorder();
            let tunnel = start(&script, Kind::Named { token: "secret-token".into() }, 4321, on_event, fast());
            wait_for(|| events.lock().unwrap().contains(&Event::Up)).await;
            assert_eq!(std::fs::read_to_string(dir.path().join("token")).unwrap().trim(), "secret-token");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("args")).unwrap().trim(),
                "tunnel --no-autoupdate run"
            );
            // A named tunnel has a fixed address: none is read from the output.
            assert_eq!(*events.lock().unwrap(), [Event::Up]);
            drop(tunnel);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_missing_program_is_reported_and_tried_again() {
            let (events, on_event) = recorder();
            let tunnel = start(Path::new("/no/such/cloudflared"), Kind::Quick, 1, on_event, fast());
            wait_for(|| events.lock().unwrap().len() >= 2).await;
            assert!(events.lock().unwrap().iter().all(|e| *e == Event::Down));
            tunnel.stop().await;
        }

        #[test]
        fn the_program_is_looked_for_where_it_is_installed() {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(find_in([dir.path().to_path_buf()]), None);
            let script = fake(dir.path(), 1);
            assert_eq!(find_in([PathBuf::from("/nowhere"), dir.path().to_path_buf()]), Some(script.clone()));
            // A program named by the app is the only one considered.
            assert_eq!(find_program(Some(&script)), Some(script));
            assert_eq!(find_program(Some(Path::new("/nowhere/cloudflared"))), None);
        }
    }
}
