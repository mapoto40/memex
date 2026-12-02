//! Supervises `cloudflared` for the tunnel access modes.

use crate::config::{Config, TunnelMode};
use anyhow::{bail, Result};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// Called with the public URL every time `cloudflared` announces one.
pub type UrlCallback = Arc<dyn Fn(String) + Send + Sync>;

/// A running tunnel. Dropping it stops `cloudflared`.
pub struct TunnelHandle {
    task: tokio::task::JoinHandle<()>,
    /// PID (and process group id) of the running child, 0 when none.
    pid: Arc<AtomicI32>,
}

impl TunnelHandle {
    /// PID of the `cloudflared` process currently running, if any.
    pub fn pid(&self) -> Option<i32> {
        match self.pid.load(Ordering::SeqCst) {
            0 => None,
            pid => Some(pid),
        }
    }
}

impl Drop for TunnelHandle {
    fn drop(&mut self) {
        // Stop supervising first so the child is not restarted, then kill its
        // whole process group (cloudflared may have children of its own).
        self.task.abort();
        kill_group(self.pid.swap(0, Ordering::SeqCst));
    }
}

fn kill_group(pid: i32) {
    if pid > 0 {
        // SAFETY: plain syscall; a stale or invalid group id only makes it fail.
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
    }
}

/// Delays between restarts of the child.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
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

/// Starts and supervises `cloudflared` according to `config.tunnel`. Returns
/// `None` when the tunnel mode is off.
///
/// Quick mode runs `cloudflared tunnel --no-autoupdate --url http://<listen>`
/// and parses its output for the `https://<random>.trycloudflare.com` URL;
/// every time a (new) URL is seen, `on_url(url)` is called. Named mode runs
/// `cloudflared tunnel --no-autoupdate run` with the token passed through the
/// `TUNNEL_TOKEN` environment variable (never on the command line, where
/// other users could read it).
///
/// The child is restarted with backoff if it exits, and killed when the
/// handle is dropped. Must be called from within a Tokio runtime.
pub fn start(config: &Config, on_url: UrlCallback) -> Result<Option<TunnelHandle>> {
    start_with(config, on_url, Backoff::default())
}

/// [`start`] with explicit restart delays (tests use short ones).
pub fn start_with(config: &Config, on_url: UrlCallback, backoff: Backoff) -> Result<Option<TunnelHandle>> {
    let Some(spec) = ChildSpec::from_config(config)? else { return Ok(None) };
    let pid = Arc::new(AtomicI32::new(0));
    let task = tokio::spawn(supervise(spec, on_url, backoff, pid.clone()));
    Ok(Some(TunnelHandle { task, pid }))
}

/// How to run `cloudflared` for a configuration.
#[derive(Debug, Clone, PartialEq)]
struct ChildSpec {
    program: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    quick: bool,
}

impl ChildSpec {
    fn from_config(config: &Config) -> Result<Option<ChildSpec>> {
        let program = if config.tunnel.cloudflared.as_os_str().is_empty() {
            PathBuf::from("cloudflared")
        } else {
            config.tunnel.cloudflared.clone()
        };
        let base = ["tunnel", "--no-autoupdate"].map(String::from);
        Ok(match config.tunnel.mode {
            TunnelMode::Off => None,
            TunnelMode::Quick => {
                // cloudflared connects to the local server: never use the
                // wildcard address as a destination.
                let ip = if config.listen.ip().is_unspecified() {
                    std::net::IpAddr::from([127, 0, 0, 1])
                } else {
                    config.listen.ip()
                };
                let origin = std::net::SocketAddr::new(ip, config.listen.port());
                let mut args = base.to_vec();
                args.extend(["--url".to_string(), format!("http://{origin}")]);
                Some(ChildSpec { program, args, env: Vec::new(), quick: true })
            }
            TunnelMode::Named => {
                if config.tunnel.token.trim().is_empty() {
                    bail!("tunnel.mode is \"named\" but tunnel.token is empty in the configuration");
                }
                let mut args = base.to_vec();
                args.push("run".to_string());
                let env = vec![("TUNNEL_TOKEN".to_string(), config.tunnel.token.trim().to_string())];
                Some(ChildSpec { program, args, env, quick: false })
            }
        })
    }
}

/// Clears the shared PID and kills the group when the supervisor is aborted
/// or the child exits.
struct PidGuard(Arc<AtomicI32>);

impl Drop for PidGuard {
    fn drop(&mut self) {
        kill_group(self.0.swap(0, Ordering::SeqCst));
    }
}

async fn supervise(spec: ChildSpec, on_url: UrlCallback, backoff: Backoff, pid: Arc<AtomicI32>) {
    let mut delay = backoff.initial;
    loop {
        let started = Instant::now();
        match run_once(&spec, &on_url, &pid).await {
            Ok(status) => tracing::warn!("cloudflared exited ({status}); restarting in {delay:?}"),
            Err(e) => tracing::error!("cannot run {}: {e}; retrying in {delay:?}", spec.program.display()),
        }
        if started.elapsed() >= backoff.stable_after {
            delay = backoff.initial;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(backoff.max);
    }
}

async fn run_once(
    spec: &ChildSpec,
    on_url: &UrlCallback,
    pid: &Arc<AtomicI32>,
) -> Result<std::process::ExitStatus> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so the whole tree can be killed at once.
        .process_group(0)
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    pid.store(child.id().map(|p| p as i32).unwrap_or(0), Ordering::SeqCst);
    let _guard = PidGuard(pid.clone());

    // cloudflared logs to stderr; read both streams to be safe.
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    if let Some(out) = child.stdout.take() {
        tokio::spawn(forward_lines(out, tx.clone()));
    }
    if let Some(err) = child.stderr.take() {
        tokio::spawn(forward_lines(err, tx.clone()));
    }
    drop(tx);

    let mut last_url: Option<String> = None;
    let mut handle_line = |line: String| {
        tracing::debug!(target: "cloudflared", "{line}");
        if !spec.quick {
            return;
        }
        if let Some(url) = parse_quick_url(&line) {
            if last_url.as_deref() != Some(url.as_str()) {
                tracing::info!("quick tunnel available at {url}");
                last_url = Some(url.clone());
                on_url(url);
            }
        }
    };
    let status = loop {
        tokio::select! {
            line = rx.recv() => match line {
                Some(line) => handle_line(line),
                // Both streams closed: only the exit status is left to wait for.
                None => break child.wait().await?,
            },
            status = child.wait() => break status?,
        }
    };
    // Lines written just before the exit may still be in the pipe. Do not wait
    // for the pipe to close: a surviving grandchild could hold it open.
    while let Ok(Some(line)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
        handle_line(line);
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

/// Extracts the public URL of a quick tunnel from a line of `cloudflared`
/// output, e.g. `… INF |  https://calm-river-1234.trycloudflare.com  |`.
pub fn parse_quick_url(line: &str) -> Option<String> {
    const SUFFIX: &str = ".trycloudflare.com";
    let mut rest = line;
    while let Some(start) = rest.find("https://") {
        let candidate = &rest[start..];
        let host_len = candidate["https://".len()..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
            .unwrap_or(candidate.len() - "https://".len());
        let after = &candidate["https://".len() + host_len..];
        // A sentence may end right after the URL.
        let host = candidate["https://".len()..][..host_len].trim_end_matches('.').to_ascii_lowercase();
        if let Some(sub) = host.strip_suffix(SUFFIX) {
            // `api.trycloudflare.com` is the provisioning endpoint and shows
            // up in error messages; a URL with a path is not the banner either.
            let is_banner = !sub.is_empty() && !sub.contains('.') && sub != "api" && !after.starts_with('/');
            if is_banner {
                return Some(format!("https://{host}"));
            }
        }
        rest = &candidate["https://".len()..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TunnelConfig;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Mutex;

    #[test]
    fn parses_real_looking_output() {
        let banner = [
            "2025-03-02T10:11:12Z INF Thank you for trying Cloudflare Tunnel. Doing so, without a Cloudflare account, is a quick way to experiment and try it out. However, be aware that these account-less Tunnels have no uptime guarantee, are subject to the Cloudflare Online Services Terms of Use (https://www.cloudflare.com/website-terms/), and Cloudflare reserves the right to investigate your use of Tunnels for violations of such terms.",
            "2025-03-02T10:11:12Z INF Requesting new quick Tunnel on trycloudflare.com...",
            "2025-03-02T10:11:15Z INF +--------------------------------------------------------------------------------------------+",
            "2025-03-02T10:11:15Z INF |  Your quick Tunnel has been created! Visit it at (it may take some time to be reachable):  |",
            "2025-03-02T10:11:15Z INF |  https://seasonal-deck-organisms-sf.trycloudflare.com                                      |",
            "2025-03-02T10:11:15Z INF +--------------------------------------------------------------------------------------------+",
            "2025-03-02T10:11:15Z INF Version 2025.2.1 (Checksum 0000)",
            "2025-03-02T10:11:16Z INF Registered tunnel connection connIndex=0 connection=aaaa event=0 ip=198.41.200.13 location=cdg07 protocol=quic",
        ];
        let urls: Vec<String> = banner.iter().filter_map(|l| parse_quick_url(l)).collect();
        assert_eq!(urls, ["https://seasonal-deck-organisms-sf.trycloudflare.com"]);

        assert_eq!(
            parse_quick_url("see https://example.com and https://Abc-1.trycloudflare.com."),
            Some("https://abc-1.trycloudflare.com".to_string())
        );
        for line in [
            "failed to request quick Tunnel: Post \"https://api.trycloudflare.com/tunnel\": context deadline exceeded",
            "INF Requesting new quick Tunnel on trycloudflare.com...",
            "https://trycloudflare.com",
            "https://.trycloudflare.com",
            "https://a.b.trycloudflare.com",
            "https://evil.trycloudflare.com.example.org",
            "https://x.trycloudflare.com/path",
            "http://plain.trycloudflare.com",
            "",
        ] {
            assert_eq!(parse_quick_url(line), None, "{line}");
        }
    }

    fn config(mode: TunnelMode, cloudflared: &Path) -> Config {
        Config {
            listen: "0.0.0.0:8787".parse().unwrap(),
            tunnel: TunnelConfig {
                mode,
                token: "secret-token".into(),
                cloudflared: cloudflared.to_path_buf(),
            },
            ..Config::default()
        }
    }

    #[test]
    fn command_lines() {
        let quick = ChildSpec::from_config(&config(TunnelMode::Quick, Path::new(""))).unwrap().unwrap();
        assert_eq!(quick.program, PathBuf::from("cloudflared"));
        assert_eq!(quick.args, ["tunnel", "--no-autoupdate", "--url", "http://127.0.0.1:8787"]);
        assert!(quick.env.is_empty());

        let named =
            ChildSpec::from_config(&config(TunnelMode::Named, Path::new("/x/cloudflared"))).unwrap().unwrap();
        assert_eq!(named.args, ["tunnel", "--no-autoupdate", "run"]);
        // The token never appears in argv.
        assert_eq!(named.env, [("TUNNEL_TOKEN".to_string(), "secret-token".to_string())]);

        assert!(ChildSpec::from_config(&config(TunnelMode::Off, Path::new(""))).unwrap().is_none());
        let mut no_token = config(TunnelMode::Named, Path::new(""));
        no_token.tunnel.token.clear();
        assert!(ChildSpec::from_config(&no_token).is_err());
    }

    /// Writes a fake `cloudflared`: each start prints a banner with a
    /// different URL (counted in a state file), then exits or hangs.
    fn fake_cloudflared(dir: &Path, hang_from_run: u32) -> PathBuf {
        let script = dir.join("cloudflared");
        let body = format!(
            r#"#!/bin/sh
state="{dir}/runs"
n=$(cat "$state" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$state"
echo "$*" > "{dir}/args"
echo "${{TUNNEL_TOKEN:-none}}" > "{dir}/token"
echo "2025-03-02T10:11:12Z INF Requesting new quick Tunnel on trycloudflare.com..." >&2
echo "2025-03-02T10:11:15Z INF +----------------------------------------------------------+" >&2
echo "2025-03-02T10:11:15Z INF |  Your quick Tunnel has been created! Visit it at (it may take some time to be reachable):  |" >&2
echo "2025-03-02T10:11:15Z INF |  https://fake-tunnel-$n.trycloudflare.com                |" >&2
echo "2025-03-02T10:11:15Z INF |  https://fake-tunnel-$n.trycloudflare.com                |" >&2
echo "2025-03-02T10:11:15Z INF +----------------------------------------------------------+" >&2
if [ "$n" -ge {hang_from_run} ]; then
  sleep 600 &
  echo "$!" > "{dir}/grandchild"
  wait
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
        // A killed but not yet reaped process is a zombie: read its state.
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

    #[tokio::test(flavor = "multi_thread")]
    async fn quick_tunnel_url_changes_on_restart_and_child_dies_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake_cloudflared(dir.path(), 3);
        let urls = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = urls.clone();
        let handle = start_with(
            &config(TunnelMode::Quick, &script),
            Arc::new(move |u| sink.lock().unwrap().push(u)),
            fast(),
        )
        .unwrap()
        .unwrap();

        // Two runs exit immediately; the third one stays up.
        wait_for(|| urls.lock().unwrap().len() >= 3).await;
        assert_eq!(
            *urls.lock().unwrap(),
            [
                "https://fake-tunnel-1.trycloudflare.com",
                "https://fake-tunnel-2.trycloudflare.com",
                "https://fake-tunnel-3.trycloudflare.com"
            ],
            "one callback per run even though the banner repeats the URL"
        );
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        assert_eq!(args.trim(), "tunnel --no-autoupdate --url http://127.0.0.1:8787");

        // The file appears before its content is written: wait for a full PID.
        let read_grandchild = || {
            std::fs::read_to_string(dir.path().join("grandchild"))
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
        };
        wait_for(|| read_grandchild().is_some() && handle.pid().is_some()).await;
        let child = handle.pid().unwrap();
        let grandchild = read_grandchild().unwrap();
        assert!(alive(child) && alive(grandchild));

        drop(handle);
        wait_for(|| !alive(child) && !alive(grandchild)).await;
        // Not restarted after the drop.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(std::fs::read_to_string(dir.path().join("runs")).unwrap().trim(), "3");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn named_tunnel_gets_the_token_from_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake_cloudflared(dir.path(), 1);
        let urls = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = urls.clone();
        let handle = start_with(
            &config(TunnelMode::Named, &script),
            Arc::new(move |u| sink.lock().unwrap().push(u)),
            fast(),
        )
        .unwrap()
        .unwrap();
        wait_for(|| dir.path().join("grandchild").exists()).await;
        assert_eq!(std::fs::read_to_string(dir.path().join("token")).unwrap().trim(), "secret-token");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("args")).unwrap().trim(),
            "tunnel --no-autoupdate run"
        );
        // Named tunnels have a fixed hostname: nothing is reported.
        assert!(urls.lock().unwrap().is_empty());
        drop(handle);
    }

    #[tokio::test]
    async fn off_mode_and_missing_binary() {
        let noop: UrlCallback = Arc::new(|_| {});
        assert!(start(&config(TunnelMode::Off, Path::new("")), noop.clone()).unwrap().is_none());
        // A missing binary is retried, not a panic.
        let handle = start_with(&config(TunnelMode::Quick, Path::new("/no/such/cloudflared")), noop, fast())
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(handle.pid().is_none());
    }
}
