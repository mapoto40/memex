use crate::common::*;
use reqwest::StatusCode;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connects_with_a_password_and_remembers_the_token() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Clients/brief.md", "the brief").await;

    let mut device = Device::start().await;
    let (_, before) = device.get("/desktop/state").await;
    assert_eq!((&before["desktop"], &before["connected"]), (&json!(true), &json!(false)));
    assert_eq!(before["version"], "9.9.9-test");
    assert_eq!(before["sync"]["brains"], json!([]));
    // The local instance says it is a desktop, and never asks for a setup.
    let (_, status) = device.get("/status").await;
    assert_eq!(
        (&status["desktop"], &status["connected"], &status["setup_required"]),
        (&json!(true), &json!(false), &json!(false))
    );
    // Not connected: there is no local user, content is closed.
    assert_eq!(device.get("/brains").await.0, StatusCode::UNAUTHORIZED);

    let (status, state) = device.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["connected"], true);
    assert_eq!(state["server_url"], remote.url);
    assert_eq!(state["user"], json!({"name": "Admin", "email": ADMIN}));
    assert_eq!(state["local_folder"], device.folder().display().to_string());
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(device.read("agency", "Clients/brief.md").as_deref(), Some("the brief"));

    // The interface is signed in without a login screen, as the same user.
    let (status, me) = device.get("/me").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&me["user"]["email"], &me["user"]["role"]), (&json!(ADMIN), &json!("admin")));
    assert_eq!(device.get("/status").await.1["connected"], true);
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"][0]["id"], brain);
    assert_eq!(brains["brains"][0]["level"], "owner");
    let brain_state = device.brain_state("agency").await;
    assert_eq!(
        (&brain_state["id"], &brain_state["level"], &brain_state["pending"]),
        (&json!(brain), &json!("owner"), &json!(0))
    );
    assert!(brain_state["last_sync"].is_i64());
    // Connecting twice is refused rather than silently replacing the account.
    assert_eq!(device.connect(&remote.url, ADMIN).await.0, StatusCode::CONFLICT);

    // The token is on disk for the user only, and nowhere in the settings.
    let credentials = device.internals().join("credentials");
    let token = std::fs::read_to_string(&credentials).unwrap();
    assert!(token.starts_with("mxs_"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&credentials).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let settings = std::fs::read_to_string(device.dir.path().join("app-data/desktop.json")).unwrap();
    assert!(!settings.contains(&token) && !settings.contains(PW));

    // After a restart the app is connected again without asking anything,
    // with the same token, and picks up what happened meanwhile.
    device.stop().await;
    remote.put(&brain, "Clients/later.md", "written while the app was closed").await;
    device.boot().await;
    let state = device.state().await;
    assert_eq!(state["connected"], true);
    assert_eq!(state["user"]["email"], ADMIN);
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(std::fs::read_to_string(&credentials).unwrap(), token);
    assert!(device.read("agency", "Clients/later.md").is_some());
    device.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connects_with_an_invitation_link_or_token() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Clients/brief.md", "the brief").await;
    remote.put(&brain, "Finance/secret.md", "not for guests").await;
    let grants = json!([{"brain_id": brain, "path": "Clients", "level": "editor"}]);

    // The whole link, as received by e-mail.
    let link = remote.invitation("guest", grants.clone()).await;
    let first = Device::start().await;
    let (status, state) = first
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "invitation", "invitation": link,
                   "email": "lin@example.test", "name": "Lin", "password": PW}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["user"], json!({"name": "Lin", "email": "lin@example.test"}));
    let tree = converged_for(&first, "agency", &["Clients/brief.md"]).await;
    assert_eq!(tree, vec!["Clients/brief.md"]);
    assert_eq!(first.brain_state("agency").await["level"], "none");
    assert_eq!(first.get("/me").await.1["user"]["role"], "guest");

    // The bare token.
    let link = remote.invitation("member", grants).await;
    let token = link.rsplit('/').next().unwrap();
    let second = Device::start().await;
    let (status, state) = second
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "invitation", "invitation": token,
                   "email": "sam@example.test", "name": "Sam", "password": PW}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{state}");
    converged_for(&second, "agency", &["Clients/brief.md"]).await;

    // A used or made-up invitation is refused with the server's own words.
    let third = Device::start().await;
    let (status, body) = third
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "invitation", "invitation": token,
                   "email": "eve@example.test", "name": "Eve", "password": PW}),
        )
        .await;
    assert!(status.is_client_error(), "{status} {body}");
    assert!(body["error"]["code"].as_str().unwrap().starts_with("error-"));
    assert_eq!(third.state().await["connected"], false);
    // Missing pieces are named before anything is sent.
    let (status, _) = third
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "invitation", "invitation": link,
                   "email": "eve@example.test", "password": PW}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// Waits for a replica to hold exactly `paths`.
async fn converged_for(device: &Device, slug: &str, paths: &[&str]) -> Vec<String> {
    eventually("the replica to hold the visible files", || async {
        device.tree(slug).keys().map(String::as_str).eq(paths.iter().copied())
    })
    .await;
    device.tree(slug).into_keys().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sets_up_a_fresh_server_with_its_setup_key() {
    let remote = Remote::fresh().await;
    let device = Device::start().await;
    let body = |key: &str| {
        json!({"server_url": remote.url, "method": "setup_key", "setup_key": key,
               "email": "founder@example.test", "name": "Founder", "password": PW})
    };
    let (status, refused) = device.post("/desktop/connect", body("not-the-key")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, state) = device.post("/desktop/connect", body(&remote.key)).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["user"]["email"], "founder@example.test");
    assert_eq!(device.get("/me").await.1["user"]["role"], "admin");

    // The first administrator creates a brain from the app: the request goes
    // to the server, and the replica exists when the answer comes back.
    let (status, created) = device.post("/brains", json!({"name": "First brain"})).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let brain = created["brain"]["id"].as_str().unwrap().to_string();
    assert_eq!(remote.svc.store.get_brain(&brain).unwrap().unwrap().slug, "first-brain");
    assert_eq!(device.get("/brains").await.1["brains"][0]["id"], brain);
    assert!(device.folder().join("first-brain").is_dir());
    assert_eq!(device.api_put(&brain, "hello.md", "hello").await, StatusCode::OK);
    eventually("the note to reach the server", || async { remote.tree(&brain).contains_key("hello.md") })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explains_why_a_connection_fails() {
    let remote = Remote::start().await;
    let device = Device::start().await;
    let attempt = |server: String, password: &'static str| {
        let device = &device;
        async move {
            let (status, body) = device
                .post(
                    "/desktop/connect",
                    json!({"server_url": server, "method": "password", "email": ADMIN, "password": password}),
                )
                .await;
            (status, body["error"]["code"].as_str().unwrap_or_default().to_string())
        }
    };

    assert_eq!(attempt("".into(), PW).await, (StatusCode::BAD_REQUEST, "error-server-url-invalid".into()));
    assert_eq!(attempt("ftp://example.test".into(), PW).await.1, "error-server-url-invalid");
    // Plain http to a public host would send the password in clear.
    assert_eq!(attempt("http://memex.example.org".into(), PW).await.1, "error-server-insecure");

    // Nothing listens there.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    assert_eq!(
        attempt(format!("http://{closed}"), PW).await,
        (StatusCode::SERVICE_UNAVAILABLE, "error-server-unreachable".into())
    );
    // https was asked for, the server speaks plain http: a TLS problem, and
    // no silent downgrade.
    assert_eq!(attempt(remote.url.replace("http://", "https://"), PW).await.1, "error-server-tls");

    // Something answers, but it is not Memex.
    let other = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().fallback(|| async { axum::response::Html("<h1>It works!</h1>") });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    };
    assert_eq!(attempt(other, PW).await, (StatusCode::BAD_REQUEST, "error-server-not-memex".into()));

    assert_eq!(
        attempt(remote.url.clone(), "wrong-password").await,
        (StatusCode::UNAUTHORIZED, "error-credentials".into())
    );
    let (status, _) = device
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "magic", "email": ADMIN, "password": PW}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // None of this left a trace.
    assert_eq!(device.state().await["connected"], false);
    assert!(!device.internals().join("credentials").exists());

    // A scheme-less local address is tried over https, then http.
    let bare = remote.url.trim_start_matches("http://").to_string();
    assert_eq!(attempt(bare, PW).await.0, StatusCode::OK);
    assert_eq!(device.state().await["server_url"], remote.url);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnects_with_or_without_removing_local_data() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "v1").await;
    let mut device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    let token = std::fs::read_to_string(device.internals().join("credentials")).unwrap();
    let remote_me = || async {
        reqwest::Client::new().get(remote.api("/me")).bearer_auth(&token).send().await.unwrap().status()
    };
    assert_eq!(remote_me().await, StatusCode::OK);

    // Keeping the data: the folder stays, the session is closed on the
    // server and the token is forgotten.
    let (status, state) = device.post("/desktop/disconnect", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&state["connected"], &state["user"], &state["server_url"]),
        (&json!(false), &json!(null), &json!(null))
    );
    assert_eq!(device.read("agency", "note.md").as_deref(), Some("v1"));
    assert!(!device.internals().join("credentials").exists());
    assert_eq!(remote_me().await, StatusCode::UNAUTHORIZED);
    assert_eq!(device.get("/brains").await.0, StatusCode::UNAUTHORIZED);
    // Edits made while disconnected are not lost: they sync after signing
    // in again, even across a restart.
    device.write("agency", "offline.md", "written while signed out");
    remote.put(&brain, "note.md", "v2").await;
    device.stop().await;
    device.boot().await;
    assert_eq!(device.state().await["connected"], false);
    assert_eq!(device.connect(&remote.url, ADMIN).await.0, StatusCode::OK);
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(remote.get(&brain, "offline.md").await.as_deref(), Some("written while signed out"));
    assert_eq!(device.read("agency", "note.md").as_deref(), Some("v2"));

    // Removing the space from the device: only when asked. Its internals
    // go; its notes are moved aside, whole, and never deleted.
    device.write("agency", "unsynced.md", "written just before leaving");
    let (replica, internals) = (device.folder(), device.internals());
    let (status, state) = device.post("/desktop/disconnect", json!({"remove_local_data": true})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&state["connected"], &state["spaces"]), (&json!(false), &json!([])));
    assert!(!replica.exists());
    assert!(!internals.exists());
    let aside: Vec<_> = std::fs::read_dir(device.notes())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("(removed "))
        .collect();
    assert_eq!(aside.len(), 1);
    let kept = disk_tree(&aside[0].path());
    assert_eq!(
        kept.keys().map(String::as_str).collect::<Vec<_>>(),
        ["agency/note.md", "agency/offline.md", "agency/unsynced.md"]
    );
    // The server keeps everything.
    assert_eq!(remote.get(&brain, "note.md").await.as_deref(), Some("v2"));

    // Another account signing in on this machine starts from its own view.
    let reader = remote
        .user("reader@example.test", "guest", json!([{"brain_id": brain, "path": "", "level": "read"}]))
        .await;
    assert!(!reader.is_empty());
    assert_eq!(device.connect(&remote.url, "reader@example.test").await.0, StatusCode::OK);
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(device.get("/me").await.1["user"]["email"], "reader@example.test");
    // What was moved aside is nobody's replica any more: it is neither
    // shown to the new account nor sent to the server.
    assert_eq!(disk_tree(&aside[0].path()), kept);
    assert_eq!(remote.get(&brain, "unsynced.md").await, None);
    assert_eq!(device.tree("agency").len(), 2);
    device.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_different_account_does_not_inherit_the_previous_replicas() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Clients/a.md", "a").await;
    remote.put(&brain, "Finance/secret.md", "for the admin only").await;
    remote
        .user("guest@example.test", "guest", json!([{"brain_id": brain, "path": "Clients", "level": "read"}]))
        .await;

    let device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    let admin = device.state().await["spaces"][0].clone();
    let admin_folder = device.space_folder(&admin);
    device.post("/desktop/disconnect", json!({})).await;
    assert!(device.file("agency", "Finance/secret.md").exists());

    // The guest must not find the administrator's files in their replica,
    // and must not push them back as their own either: another account
    // gets a space, and a folder, of its own.
    let (status, state) = device.connect(&remote.url, "guest@example.test").await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 2, "{state}");
    assert_ne!(device.folder(), admin_folder);
    eventually("the guest's replica", || async {
        device.tree("agency").keys().map(String::as_str).eq(["Clients/a.md"])
    })
    .await;
    // The earlier replica is where it was, still the administrator's:
    // signed out, in step with nothing, and not destroyed.
    assert!(admin_folder.join("agency/Finance/secret.md").exists());
    assert!(!admin_folder.join(".memex-orphaned").exists());
    assert!(!device.folder().join(".memex-orphaned").exists());
    assert_eq!((&state["spaces"][0]["id"], &state["spaces"][0]["connected"]), (&admin["id"], &json!(false)));
    // Signing in to the administrator's space as the guest is refused:
    // a replica never changes account.
    let (status, body) = device
        .post(
            "/desktop/connect",
            json!({"space": admin["id"], "method": "password", "email": "guest@example.test", "password": PW}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-space-account");
    assert_eq!(remote.tree(&brain).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_the_account_signs_the_app_out_and_keeps_the_files() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "shared note").await;
    let grants = json!([{"brain_id": brain, "path": "", "level": "editor"}]);
    // Invited in French: the shell is told which language to speak.
    let link = remote.invitation("member", grants).await;
    let token = link.rsplit('/').next().unwrap();
    let res = client()
        .post(remote.api(&format!("/invite/{token}")))
        .json(&json!({"email": "lea@example.test", "name": "Léa", "password": PW, "locale": "fr"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let device = Device::start().await;
    assert_eq!(device.state().await["language"], "en");
    let (status, state) = device.connect(&remote.url, "lea@example.test").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["language"], "fr");
    assert_eq!(device.desktop().state().language, "fr");
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(device.api_put(&brain, "by-lea.md", "written by léa").await, StatusCode::OK);
    converged(&remote, &brain, "agency", &[&device]).await;

    // Wrong password: nothing happens, the app stays connected.
    let delete = |password: &'static str| {
        let req = device.http.delete(device.api("/me")).json(&json!({"password": password}));
        async move { req.send().await.unwrap() }
    };
    let res = delete("not-the-password").await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "error-credentials");
    assert_eq!(device.state().await["connected"], true);

    assert_eq!(delete(PW).await.status(), StatusCode::NO_CONTENT);
    // Deleted on the server…
    assert!(remote.svc.store.get_user_by_email("lea@example.test").unwrap().is_none());
    // …the app is signed out, and the replica is still on disk: removing it
    // is the user's separate decision.
    let state = device.state().await;
    assert_eq!((&state["connected"], &state["user"]), (&json!(false), &json!(null)));
    assert!(!device.internals().join("credentials").exists());
    assert_eq!(device.read("agency", "note.md").as_deref(), Some("shared note"));
    assert_eq!(device.get("/brains").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(device.connect(&remote.url, "lea@example.test").await.0, StatusCode::UNAUTHORIZED);
    // What they wrote stays on the server, under their name.
    assert_eq!(remote.get(&brain, "by-lea.md").await.as_deref(), Some("written by léa"));
    assert_eq!(remote.svc.store.path_history(&brain, "by-lea.md", 1).unwrap()[0].author_name, "Léa");
}

/// The two ways to name a server: the official instance, which needs no
/// address, and a self-hosted one. The state says which one is in use.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_official_instance_needs_no_address() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "hello").await;

    // Typed by hand, the server is a self-hosted one.
    let typed = Device::start().await;
    let (_, before) = typed.get("/desktop/state").await;
    assert_eq!((&before["hosted_url"], &before["mode"]), (&json!(HOSTED), &json!(null)));
    let (status, state) = typed.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["mode"], "self_hosted");

    // The official instance: the app knows where it is.
    let mut hosted = Device::start_hosted_on(&remote.url).await;
    let sign_in = json!({"mode": "hosted", "method": "password", "email": ADMIN, "password": PW});
    let (status, state) = hosted.post("/desktop/connect", sign_in.clone()).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!((&state["mode"], &state["server_url"]), (&json!("hosted"), &json!(remote.url)));
    converged(&remote, &brain, "agency", &[&hosted]).await;
    // The mode is what the address says, and survives a restart.
    hosted.stop().await;
    hosted.boot().await;
    assert_eq!(hosted.state().await["mode"], "hosted");
    // Whatever address comes with the request, hosted means the official one.
    let (status, _) = hosted.post("/desktop/disconnect", json!({"remove_local_data": true})).await;
    assert_eq!(status, StatusCode::OK);
    let mut elsewhere = sign_in.clone();
    elsewhere["server_url"] = json!("https://elsewhere.example.org");
    let (status, state) = hosted.post("/desktop/connect", elsewhere).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["server_url"], remote.url);

    // An unknown mode is refused before anything is contacted.
    let other = Device::start().await;
    let mut unknown = sign_in.clone();
    unknown["mode"] = json!("cloud");
    assert_eq!(other.post("/desktop/connect", unknown).await.0, StatusCode::BAD_REQUEST);
    for device in [typed, hosted, other] {
        let mut device = device;
        device.stop().await;
    }
}

/// The official instance may be down, or not exist yet: the answer comes
/// quickly and says that the server cannot be reached.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreachable_official_instance_is_reported_at_once() {
    let mut device = Device::start().await;
    let started = std::time::Instant::now();
    let (status, answer) = device
        .post(
            "/desktop/connect",
            json!({"mode": "hosted", "method": "password", "email": ADMIN, "password": PW}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert_eq!(answer["error"]["code"], "error-server-unreachable");
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    assert_eq!(device.state().await["connected"], false);

    // A server that accepts the connection and never answers does not
    // hold the screen either.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", silent.local_addr().unwrap());
    let held = tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok((socket, _)) = silent.accept().await {
            kept.push(socket);
        }
    });
    let started = std::time::Instant::now();
    let (status, answer) = device.connect(&address, ADMIN).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert_eq!(answer["error"]["code"], "error-server-unreachable");
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    held.abort();
    device.stop().await;
}
