//! Test bench: a real Memex server on a local port, desktop cores with
//! their own folders, and a proxy to cut a device off the network.

use futures_util::StreamExt;
use memex_api::{ApiOptions, AppState};
use memex_auth::accounts;
use memex_desktop::{Desktop, DesktopConfig, SecretStoreKind, Tuning};
use memex_service::Service;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PW: &str = "a-long-password";
pub const ADMIN: &str = "admin@example.test";
/// Stands in for the official instance: a local port nothing listens on.
pub const HOSTED: &str = "http://127.0.0.1:9";

/// A scratch folder. The suite writes and flushes thousands of small files:
/// a memory-backed file system keeps it fast where one is available.
pub fn scratch() -> tempfile::TempDir {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        tempfile::tempdir_in(shm).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

/// Waits until `check` holds. Timeouts are far below the engine's 60 s
/// safety poll: whatever passes here happened through real-time triggers.
pub async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for: {what}");
}

pub fn client() -> Client {
    Client::builder().cookie_store(true).redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

// ----- the remote server ---------------------------------------------------

pub struct Remote {
    _dir: tempfile::TempDir,
    pub url: String,
    pub addr: SocketAddr,
    pub svc: Arc<Service>,
    pub key: String,
    /// Signed-in administrator, once [`Remote::admin`] has run.
    pub admin: Client,
    /// Every bearer token a request to this server ever carried.
    pub tokens: Arc<Mutex<std::collections::BTreeSet<String>>>,
}

impl Remote {
    /// A fresh server that still waits for its first administrator.
    pub async fn fresh() -> Remote {
        Remote::serve(None).await
    }

    async fn serve(tls: Option<tokio_rustls::TlsAcceptor>) -> Remote {
        let dir = scratch();
        let svc = Arc::new(Service::open(dir.path()).unwrap());
        let key = accounts::create_admin_key(&svc.store).unwrap();
        let state = AppState::new(svc.clone(), ApiOptions::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tokens: Arc<Mutex<std::collections::BTreeSet<String>>> = Arc::default();
        let seen = tokens.clone();
        let router = memex_api::app(state.clone()).layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let seen = seen.clone();
                async move {
                    let bearer = req.headers().get("authorization").and_then(|v| v.to_str().ok());
                    if let Some(token) = bearer.and_then(|v| v.strip_prefix("Bearer ")) {
                        seen.lock().unwrap().insert(token.to_string());
                    }
                    next.run(req).await
                }
            },
        ));
        let scheme = if tls.is_some() { "https" } else { "http" };
        match tls {
            None => {
                tokio::spawn(async move {
                    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
                        .await
                        .unwrap();
                });
            }
            // What a reverse proxy does in production: TLS in front of the
            // same application, upgrades (the event stream) included.
            Some(acceptor) => {
                tokio::spawn(async move {
                    loop {
                        let Ok((tcp, _)) = listener.accept().await else { return };
                        let (acceptor, router) = (acceptor.clone(), router.clone());
                        tokio::spawn(async move {
                            let Ok(stream) = acceptor.accept(tcp).await else { return };
                            let service = hyper_util::service::TowerToHyperService::new(router);
                            let _ = hyper_util::server::conn::auto::Builder::new(
                                hyper_util::rt::TokioExecutor::new(),
                            )
                            .serve_connection_with_upgrades(hyper_util::rt::TokioIo::new(stream), service)
                            .await;
                        });
                    }
                });
            }
        }
        let url = format!("{scheme}://{addr}");
        state.set_public_url(&url);
        Remote { _dir: dir, url, addr, svc, key, admin: client(), tokens }
    }

    /// A server reached over TLS with a certificate signed by nobody but
    /// itself, its administrator created. Returns the certificate (DER) for
    /// whoever is meant to trust it.
    pub async fn start_tls() -> (Remote, Vec<u8>) {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .unwrap();
        let der = cert.cert.der().to_vec();
        let key =
            tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(cert.key_pair.serialize_der()).unwrap();
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key)
            .unwrap();
        let mut remote = Remote::serve(Some(tokio_rustls::TlsAcceptor::from(Arc::new(config)))).await;
        remote.admin = Client::builder()
            .cookie_store(true)
            .add_root_certificate(reqwest::Certificate::from_der(&der).unwrap())
            .build()
            .unwrap();
        remote.bootstrap().await;
        (remote, der)
    }

    /// A server with its administrator (`ADMIN` / `PW`) created.
    pub async fn start() -> Remote {
        let remote = Remote::fresh().await;
        remote.bootstrap().await;
        remote
    }

    async fn bootstrap(&self) {
        let remote = self;
        let res = remote
            .admin
            .post(remote.api("/auth/bootstrap"))
            .json(&json!({"key": remote.key, "email": ADMIN, "name": "Admin", "password": PW}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    pub fn api(&self, path: &str) -> String {
        format!("{}/api/v1{path}", self.url)
    }

    pub async fn brain(&self, name: &str) -> String {
        let res = self.admin.post(self.api("/brains")).json(&json!({"name": name})).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = res.json().await.unwrap();
        v["brain"]["id"].as_str().unwrap().to_string()
    }

    pub async fn put(&self, brain: &str, path: &str, body: impl Into<reqwest::Body>) {
        let res = self
            .admin
            .put(self.api(&format!("/brains/{brain}/files/{path}")))
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "PUT {path}");
    }

    pub async fn get(&self, brain: &str, path: &str) -> Option<String> {
        let res = self.admin.get(self.api(&format!("/brains/{brain}/files/{path}"))).send().await.unwrap();
        match res.status() {
            StatusCode::OK => Some(res.text().await.unwrap()),
            _ => None,
        }
    }

    /// Creates an invitation and returns its link.
    pub async fn invitation(&self, role: &str, grants: Value) -> String {
        let res = self
            .admin
            .post(self.api("/invitations"))
            .json(&json!({"role": role, "grants": grants}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = res.json().await.unwrap();
        v["url"].as_str().unwrap().to_string()
    }

    /// Invites a user and accepts on their behalf. Returns their id.
    pub async fn user(&self, email: &str, role: &str, grants: Value) -> String {
        let link = self.invitation(role, grants).await;
        let token = link.rsplit('/').next().unwrap();
        let res = client()
            .post(self.api(&format!("/invite/{token}")))
            .json(&json!({"email": email, "name": email.split('@').next().unwrap(), "password": PW}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = res.json().await.unwrap();
        v["user"]["id"].as_str().unwrap().to_string()
    }

    pub async fn grant(&self, brain: &str, path: &str, user_id: &str, level: &str) {
        let res = self
            .admin
            .put(self.api(&format!("/brains/{brain}/grants")))
            .json(&json!({"path": path, "user_id": user_id, "level": level}))
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success(), "grant {path} {level}: {}", res.status());
    }

    /// `path → content hash` of everything in a brain.
    pub fn tree(&self, brain: &str) -> BTreeMap<String, String> {
        self.svc.store.list_files(brain).unwrap().into_iter().map(|f| (f.path, f.hash)).collect()
    }

    /// Every change ever recorded: `(op, path, commit)`.
    pub fn log(&self, brain: &str) -> Vec<(String, String, Option<String>)> {
        self.svc
            .store
            .changes_since(brain, 0, 1_000_000)
            .unwrap()
            .into_iter()
            .map(|c| (c.op.as_str().to_string(), c.path, c.commit_oid))
            .collect()
    }
}

// ----- a network cable that can be unplugged -------------------------------

/// Forwards TCP connections to the server while "online". Going offline
/// cuts the connections in flight and refuses new ones.
pub struct Proxy {
    pub url: String,
    online: Arc<AtomicBool>,
    links: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    /// Connections cut by the last unplugging, and those refused since.
    cut: Mutex<Vec<tokio::task::AbortHandle>>,
    refused: Arc<std::sync::atomic::AtomicUsize>,
}

impl Proxy {
    pub async fn start(target: SocketAddr) -> Proxy {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let online = Arc::new(AtomicBool::new(true));
        let links: Arc<Mutex<Vec<tokio::task::AbortHandle>>> = Arc::default();
        let refused: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let (flag, list, turned_away) = (online.clone(), links.clone(), refused.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut inbound, _)) = listener.accept().await else { return };
                // Checked and registered under the lock `set_online` takes:
                // a connection accepted while the cable is being unplugged
                // must not survive the cut, or the device keeps a working
                // keep-alive connection and never notices it is offline.
                let mut list = list.lock().unwrap();
                if !flag.load(Ordering::SeqCst) {
                    turned_away.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                let link = tokio::spawn(async move {
                    if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
                list.retain(|l| !l.is_finished());
                list.push(link.abort_handle());
            }
        });
        Proxy { url, online, links, cut: Mutex::default(), refused }
    }

    pub fn set_online(&self, online: bool) {
        let mut links = self.links.lock().unwrap();
        self.online.store(online, Ordering::SeqCst);
        if !online {
            let mut cut = self.cut.lock().unwrap();
            cut.clear();
            for link in links.drain(..) {
                link.abort();
                cut.push(link);
            }
        }
    }

    /// For a failing test: what became of the connections since the cut.
    pub fn report(&self) -> String {
        let cut = self.cut.lock().unwrap();
        format!(
            "{} connections cut, {} of them still open; {} refused since; {} open now",
            cut.len(),
            cut.iter().filter(|link| !link.is_finished()).count(),
            self.refused.load(Ordering::SeqCst),
            self.links.lock().unwrap().iter().filter(|link| !link.is_finished()).count(),
        )
    }
}

// ----- a desktop -----------------------------------------------------------

pub fn tuning() -> Tuning {
    Tuning {
        debounce: Duration::from_millis(100),
        // Left at a minute on purpose: nothing in the suite may depend on it.
        poll: Duration::from_secs(60),
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        connect_timeout: Duration::from_secs(2),
        extra_roots: Vec::new(),
    }
}

pub struct Device {
    pub dir: tempfile::TempDir,
    /// Certificates this device trusts besides the public ones.
    pub roots: Vec<Vec<u8>>,
    pub desktop: Option<Desktop>,
    /// The address this device offers as the official instance.
    pub hosted: String,
    /// A client that has entered: it holds the secret cookie.
    pub http: Client,
    /// Where a test may put a stand-in for `cloudflared`: on a file
    /// system that runs programs, which the scratch folder may not be.
    pub tools: tempfile::TempDir,
}

impl Device {
    pub fn config(dir: &Path) -> DesktopConfig {
        DesktopConfig {
            app_data_dir: dir.join("app-data"),
            default_brains_dir: dir.join("Memex"),
            allow_insecure: false,
            secret_store: SecretStoreKind::File,
            app_version: "9.9.9-test".into(),
            // Nothing listens there: no test may reach the real instance.
            hosted_url: HOSTED.into(),
            // No test may run a real cloudflared: nothing is at this place.
            cloudflared: Some(dir.join("no-cloudflared")),
        }
    }

    pub async fn start() -> Device {
        Device::start_trusting(Vec::new()).await
    }

    pub async fn start_trusting(roots: Vec<Vec<u8>>) -> Device {
        let mut device = Device { roots, ..Device::unbooted() };
        device.boot().await;
        device
    }

    /// A device whose core has not started yet: a test can first put on
    /// disk what an earlier version of the app left there.
    pub fn unbooted() -> Device {
        Device {
            dir: scratch(),
            roots: Vec::new(),
            desktop: None,
            hosted: HOSTED.into(),
            http: client(),
            tools: tempfile::tempdir().unwrap(),
        }
    }

    /// Writes `desktop.json` as a version of the app without spaces did,
    /// and the token it kept next to it.
    pub fn write_legacy_settings(&self, settings: &Value, token: Option<&str>) {
        let app_data = self.dir.path().join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();
        std::fs::write(app_data.join("desktop.json"), serde_json::to_vec(settings).unwrap()).unwrap();
        if let Some(token) = token {
            std::fs::write(app_data.join("credentials"), token).unwrap();
        }
    }

    /// A device whose "Hosted by OpenMemex" is the server at `hosted`.
    pub async fn start_hosted_on(hosted: &str) -> Device {
        let mut device = Device {
            dir: scratch(),
            roots: Vec::new(),
            desktop: None,
            hosted: hosted.into(),
            http: client(),
            tools: tempfile::tempdir().unwrap(),
        };
        device.boot().await;
        device
    }

    /// Starts (or restarts) the core over the same folders.
    pub async fn boot(&mut self) {
        // Shown when a test fails: what the engines did and complained about.
        let _ = tracing_subscriber::fmt()
            .with_env_filter("memex_sync=debug,memex_desktop=debug,memex_api=warn")
            .with_test_writer()
            .try_init();
        let tuning = Tuning { extra_roots: self.roots.clone(), ..tuning() };
        let config = DesktopConfig {
            hosted_url: self.hosted.clone(),
            // Only what a test puts there is ever run as cloudflared.
            cloudflared: Some(self.tools.path().join("cloudflared")),
            ..Device::config(self.dir.path())
        };
        let desktop = Desktop::start_with(config, tuning).await.unwrap();
        self.http = client();
        let res = self.http.get(desktop.entry_url()).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        self.desktop = Some(desktop);
    }

    pub async fn stop(&mut self) {
        if let Some(desktop) = self.desktop.take() {
            desktop.shutdown().await;
        }
    }

    pub fn desktop(&self) -> &Desktop {
        self.desktop.as_ref().unwrap()
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.desktop().local_addr())
    }

    pub fn api(&self, path: &str) -> String {
        format!("{}/api/v1{path}", self.origin())
    }

    /// The notes folder: the folders of the spaces are in it.
    pub fn notes(&self) -> PathBuf {
        self.dir.path().join("Memex")
    }

    /// `desktop.json`, as it is on disk.
    pub fn settings(&self) -> Value {
        let text = std::fs::read_to_string(self.dir.path().join("app-data/desktop.json")).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// The settings of the current space.
    fn current_space(&self) -> Value {
        let settings = self.settings();
        let spaces = settings["spaces"].as_array().cloned().unwrap_or_default();
        spaces
            .iter()
            .find(|s| s["id"] == settings["current"])
            .or(spaces.first())
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The folder holding the brains of the current space.
    pub fn folder(&self) -> PathBuf {
        self.space_folder(&self.current_space())
    }

    /// The folder holding the brains of a space, given its settings or
    /// its entry in the state.
    pub fn space_folder(&self, space: &Value) -> PathBuf {
        match space["folder"].as_str() {
            Some(folder) if Path::new(folder).is_absolute() => PathBuf::from(folder),
            Some(folder) => self.notes().join(folder),
            None => self.notes(),
        }
    }

    /// Where the app keeps the internals of the current space: its token
    /// (`credentials`), its local instance (`data`), its sync state
    /// (`sync`).
    pub fn internals(&self) -> PathBuf {
        let space = self.current_space();
        let app = self.dir.path().join("app-data");
        match (space["folder"].as_str(), space["id"].as_str()) {
            (Some(folder), Some(id)) if !folder.is_empty() => app.join("spaces").join(id),
            _ => app,
        }
    }

    /// The entry of a space in the state, by name.
    pub async fn space(&self, name: &str) -> Value {
        let state = self.state().await;
        state["spaces"]
            .as_array()
            .and_then(|list| list.iter().find(|s| s["name"] == name))
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Makes a space the one requests without a space go to.
    pub async fn switch_to(&self, space: &Value) {
        let (status, body) = self.post("/desktop/spaces/current", json!({"space": space["id"]})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    pub fn file(&self, slug: &str, path: &str) -> PathBuf {
        self.folder().join(slug).join(path)
    }

    pub async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let res = self.http.post(self.api(path)).json(&body).send().await.unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        let res = self.http.get(self.api(path)).send().await.unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    pub async fn connect(&self, server: &str, email: &str) -> (StatusCode, Value) {
        self.post(
            "/desktop/connect",
            json!({"server_url": server, "method": "password", "email": email, "password": PW}),
        )
        .await
    }

    /// Starts a device and signs it in. Panics if the server refuses.
    pub async fn connected(server: &str, email: &str) -> Device {
        let device = Device::start().await;
        let (status, body) = device.connect(server, email).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        device
    }

    pub async fn state(&self) -> Value {
        self.get("/desktop/state").await.1
    }

    /// The sync state of one brain, by slug.
    pub async fn brain_state(&self, slug: &str) -> Value {
        let state = self.state().await;
        state["sync"]["brains"]
            .as_array()
            .and_then(|list| list.iter().find(|b| b["slug"] == slug))
            .cloned()
            .unwrap_or(Value::Null)
    }

    // ----- touching files on disk, as any editor would --------------------

    pub fn write(&self, slug: &str, path: &str, content: impl AsRef<[u8]>) {
        let full = self.file(slug, path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }

    pub fn read(&self, slug: &str, path: &str) -> Option<String> {
        std::fs::read_to_string(self.file(slug, path)).ok()
    }

    pub fn remove(&self, slug: &str, path: &str) {
        std::fs::remove_file(self.file(slug, path)).unwrap();
    }

    pub fn rename(&self, slug: &str, from: &str, to: &str) {
        let dest = self.file(slug, to);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::rename(self.file(slug, from), dest).unwrap();
    }

    /// `path → content hash` of a replica on disk.
    pub fn tree(&self, slug: &str) -> BTreeMap<String, String> {
        disk_tree(&self.folder().join(slug))
    }

    // ----- through the local API, as the interface would ------------------

    pub async fn api_put(&self, brain: &str, path: &str, body: &str) -> StatusCode {
        let url = self.api(&format!("/brains/{brain}/files/{path}"));
        self.http.put(url).body(body.to_string()).send().await.unwrap().status()
    }

    pub async fn api_get(&self, brain: &str, path: &str) -> Option<String> {
        let res = self.http.get(self.api(&format!("/brains/{brain}/files/{path}"))).send().await.unwrap();
        match res.status() {
            StatusCode::OK => Some(res.text().await.unwrap()),
            _ => None,
        }
    }
}

pub fn disk_tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                // Files being written by the engine are not content yet.
                if !rel.rsplit('/').next().unwrap().starts_with(".memex-tmp-") {
                    out.insert(rel, memex_core::content_hash(&bytes));
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Waits until the server and every device hold exactly the same files for
/// a brain, and returns that tree.
pub async fn converged(
    remote: &Remote,
    brain: &str,
    slug: &str,
    devices: &[&Device],
) -> BTreeMap<String, String> {
    let mut last = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let server = remote.tree(brain);
        let trees: Vec<BTreeMap<String, String>> = devices.iter().map(|d| d.tree(slug)).collect();
        if trees.iter().all(|t| *t == server) {
            // Equal trees while a pass is still running could be a
            // coincidence: wait for the engines to be at rest too.
            let mut idle = true;
            for device in devices {
                let brain = device.brain_state(slug).await;
                idle &= brain["status"] == "idle" && brain["pending"] == 0;
            }
            if idle && remote.tree(brain) == server && devices.iter().all(|d| d.tree(slug) == server) {
                return server;
            }
        }
        last = format!("server: {server:#?}\ndevices: {trees:#?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // What each engine believes about the files that differ.
    let server = remote.tree(brain);
    for (n, device) in devices.iter().enumerate() {
        let state_file = device.internals().join(format!("sync/{brain}.json"));
        let state: Value =
            std::fs::read(&state_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let local = device.tree(slug);
        for path in server.keys().chain(local.keys()).filter(|p| server.get(*p) != local.get(*p)) {
            last.push_str(&format!(
                "\ndevice {n}: {path}: base {} cursor {} scope {}",
                state["files"][path], state["cursor"], state["scope"]
            ));
        }
        last.push_str(&format!("\ndevice {n}: {}", device.brain_state(slug).await));
        last.push_str(&format!("\nserver log: {} changes", remote.log(brain).len()));
    }
    panic!("server and devices did not converge\n{last}");
}

/// The state of the move of the brain called `name`, once it is no
/// longer under way.
pub async fn moved(device: &Device, name: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = device.state().await;
        let found = state["moves"].as_array().and_then(|moves| moves.iter().find(|m| m["name"] == name));
        match found {
            Some(found) if found["stage"] == "done" || found["stage"] == "failed" => return found.clone(),
            _ if Instant::now() > deadline => panic!("timed out waiting for the move of {name}: {state}"),
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
}

/// The conflict copies in a tree.
pub fn copies(tree: &BTreeMap<String, String>) -> Vec<String> {
    tree.keys().filter(|p| p.contains(" (conflict ")).cloned().collect()
}

/// Opens the local event stream of a device with its secret cookie.
pub async fn events(
    device: &Device,
    secret_cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let url = format!("ws://{}/api/v1/events", device.desktop().local_addr());
    let mut request = url.into_client_request().unwrap();
    request.headers_mut().insert("cookie", secret_cookie.parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// The next JSON message of an event stream, within a few seconds.
pub async fn next_event<S>(stream: &mut S) -> Value
where
    S: futures_util::Stream<
            Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("no event in time")
            .expect("stream ended")
            .unwrap();
        if let tokio_tungstenite::tungstenite::Message::Text(text) = message {
            return serde_json::from_str(text.as_str()).unwrap();
        }
    }
}
