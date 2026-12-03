use crate::common::*;
use reqwest::StatusCode;
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_local_api_only_answers_its_own_window() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "private").await;
    let device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    let addr = device.desktop().local_addr();
    assert!(addr.ip().is_loopback());
    let outsider = client();

    // Without the secret nothing answers: not the API, not the files, not
    // even the interface.
    for path in ["/api/v1/desktop/state", "/api/v1/status", "/api/v1/brains", "/", "/health"] {
        let res = outsider.get(format!("{}{path}", device.origin())).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    let res = outsider
        .get(format!("{}/api/v1/brains/{brain}/files/note.md", device.origin()))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // Guessing does not help, as a cookie or on the entry address.
    let res = outsider
        .get(device.api("/desktop/state"))
        .header("cookie", "memex_desktop=0000000000000000000000000000000000000000000000000000000000000000")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = outsider.get(format!("{}/desktop/enter?secret=nope", device.origin())).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(res.headers().get("set-cookie").is_none());
    let res = outsider.get(format!("{}/desktop/enter", device.origin())).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // The entry address hands the secret over as a cookie scripts cannot
    // read and other sites cannot make the browser send.
    let entry = device.desktop().entry_url();
    assert!(entry.starts_with(&format!("http://127.0.0.1:{}/desktop/enter?secret=", addr.port())));
    let res = client().get(&entry).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/");
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(cookie.starts_with("memex_desktop="));
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict") && cookie.contains("Path=/"));
    let secret_cookie = cookie.split(';').next().unwrap().to_string();
    // A deep link is followed when it is a path of the app, ignored otherwise.
    for (next, location) in [
        ("/b/agency/note.md", "/b/agency/note.md"),
        ("/search?q=a b", "/search?q=a b"),
        ("//evil.example/x", "/"),
        ("https://evil.example/", "/"),
        ("/\\evil.example", "/"),
        ("b/agency", "/"),
    ] {
        let res = client().get(&entry).query(&[("next", next)]).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], location, "next={next}");
        assert!(res.headers().get("set-cookie").is_some());
    }

    // With it, the interface and the API answer, already signed in.
    assert_eq!(device.http.get(device.origin()).send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(device.get("/me").await.0, StatusCode::OK);
    assert_eq!(device.api_get(&brain, "note.md").await.as_deref(), Some("private"));

    // A page that got its own domain pointed at 127.0.0.1 still names that
    // domain in `Host`: refused, cookie or not.
    for host in ["evil.example", &format!("evil.example:{}", addr.port()), "127.0.0.1:1", "127.0.0.1"] {
        let res = outsider
            .get(device.api("/desktop/state"))
            .header("host", host)
            .header("cookie", &secret_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "Host: {host}");
    }
    let res = outsider.get(&entry).header("host", "evil.example").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = outsider
        .get(device.api("/desktop/state"))
        .header("host", format!("localhost:{}", addr.port()))
        .header("cookie", &secret_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // A state-changing request from another origin is refused even with the
    // cookie; from the app's own origin it goes through.
    let write = |origin: Option<String>| {
        let mut req = outsider
            .put(device.api(&format!("/brains/{brain}/files/forged.md")))
            .header("cookie", &secret_cookie)
            .body("forged");
        if let Some(origin) = origin {
            req = req.header("origin", origin);
        }
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(write(Some("http://evil.example".into())).await, StatusCode::FORBIDDEN);
    assert_eq!(write(Some("null".into())).await, StatusCode::FORBIDDEN);
    assert_eq!(write(Some(format!("http://localhost:{}", addr.port()))).await, StatusCode::FORBIDDEN);
    assert!(device.api_get(&brain, "forged.md").await.is_none());
    let res = outsider
        .post(device.api("/desktop/disconnect"))
        .header("cookie", &secret_cookie)
        .header("origin", "http://evil.example")
        .json(&json!({"remove_local_data": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(device.state().await["connected"], true);
    assert_eq!(write(Some(device.origin())).await, StatusCode::OK);
    assert_eq!(write(None).await, StatusCode::OK);

    // The event stream is checked the same way.
    {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let open = |cookie: Option<&str>, origin: Option<&str>| {
            let mut request = format!("ws://{addr}/api/v1/events").into_client_request().unwrap();
            if let Some(cookie) = cookie {
                request.headers_mut().insert("cookie", cookie.parse().unwrap());
            }
            if let Some(origin) = origin {
                request.headers_mut().insert("origin", origin.parse().unwrap());
            }
            async move { tokio_tungstenite::connect_async(request).await.is_ok() }
        };
        assert!(!open(None, None).await);
        assert!(!open(Some(&secret_cookie), Some("http://evil.example")).await);
        assert!(open(Some(&secret_cookie), Some(&device.origin())).await);
    }

    // What the page sends cannot change who it is: credentials of its own
    // are dropped, the caller stays the local user.
    let res =
        device.http.get(device.api("/me")).header("authorization", "Bearer mxs_forged").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    // No login form, no sync endpoints, no third-party protocol endpoints.
    assert_eq!(
        device.post("/auth/login", json!({"email": ADMIN, "password": PW})).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(device.get(&format!("/sync/{brain}/snapshot")).await.0, StatusCode::NOT_FOUND);
    for path in ["/mcp", "/.well-known/oauth-authorization-server", "/oauth/token"] {
        let res = device.http.post(format!("{}{path}", device.origin())).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_matters_are_relayed_and_content_works_offline() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Notes/alpha.md", "alpha links to [[beta]]").await;
    remote.put(&brain, "Notes/beta.md", "beta").await;
    let cable = Proxy::start(remote.addr).await;
    let device = Device::connected(&cable.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;

    // Online: administration is the server's, reached with the app token.
    let (status, users) = device.get("/users").await;
    assert_eq!(status, StatusCode::OK, "{users}");
    assert_eq!(users["users"][0]["email"], ADMIN);
    let (status, invitation) = device.post("/invitations", json!({"role": "guest", "grants": []})).await;
    assert_eq!(status, StatusCode::OK);
    // Links are the server's, not 127.0.0.1's.
    assert!(invitation["url"].as_str().unwrap().starts_with(&remote.url), "{invitation}");
    assert_eq!(device.get("/admin/settings").await.0, StatusCode::OK);
    assert_eq!(device.get(&format!("/brains/{brain}/grants")).await.0, StatusCode::OK);
    // A profile change is made on the server and shows locally at once.
    let res = device.http.patch(device.api("/me")).json(&json!({"name": "Ada"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(remote.svc.store.list_users().unwrap()[0].name, "Ada");
    assert_eq!(device.get("/me").await.1["user"]["name"], "Ada");
    assert_eq!(device.state().await["user"]["name"], "Ada");
    // Renaming a brain too.
    let res = device
        .http
        .patch(device.api(&format!("/brains/{brain}")))
        .json(&json!({"name": "Studio"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(device.get("/brains").await.1["brains"][0]["name"], "Studio");

    // The local event stream also carries the sync state.
    let res = client().get(device.desktop().entry_url()).send().await.unwrap();
    let secret_cookie = res.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let mut stream = events(&device, &secret_cookie).await;
    let first = next_event(&mut stream).await;
    assert_eq!(first["type"], "sync_state");
    assert_eq!(first["sync"]["brains"][0]["id"], brain);
    assert!(first["sync"]["status"].is_string() && first["sync"]["brains"][0]["conflicts"].is_array());

    cable.set_online(false);
    // The stream says so without being asked.
    let mut seen_offline = false;
    for _ in 0..20 {
        let event = next_event(&mut stream).await;
        if event["type"] == "sync_state" && event["sync"]["status"] == "offline" {
            seen_offline = true;
            break;
        }
    }
    assert!(seen_offline);
    assert_eq!(device.state().await["sync"]["status"], "offline");

    // Offline: server matters answer 503 `error-network`…
    let offline = |status: StatusCode, body: &Value| {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"]["code"], "error-network", "{body}");
    };
    let (status, body) = device.get("/users").await;
    offline(status, &body);
    let (status, body) = device.post("/invitations", json!({"role": "guest", "grants": []})).await;
    offline(status, &body);
    let (status, body) = device.post("/brains", json!({"name": "Another"})).await;
    offline(status, &body);
    let (status, body) = device.get(&format!("/brains/{brain}/grants")).await;
    offline(status, &body);
    let res = device.http.patch(device.api("/me")).json(&json!({"name": "Bob"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let res = device.http.delete(device.api(&format!("/brains/{brain}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(device.get("/admin/settings").await.0, StatusCode::SERVICE_UNAVAILABLE);

    // …while content keeps working: listing, reading, writing, moving,
    // history, search, backlinks, graph.
    assert_eq!(device.get("/me").await.0, StatusCode::OK);
    assert_eq!(device.get("/brains").await.1["brains"][0]["id"], brain);
    let (status, tree) = device.get(&format!("/brains/{brain}/tree")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(tree["entries"].as_array().unwrap().iter().any(|e| e["path"] == "Notes/alpha.md"));
    assert_eq!(device.api_get(&brain, "Notes/beta.md").await.as_deref(), Some("beta"));
    assert_eq!(
        device.api_put(&brain, "Notes/gamma.md", "gamma, written offline, mentions [[beta]]").await,
        StatusCode::OK
    );
    let (status, _) = device
        .post(&format!("/brains/{brain}/move"), json!({"from": "Notes/alpha.md", "to": "Notes/alef.md"}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(device.get(&format!("/brains/{brain}/history/Notes/gamma.md")).await.0, StatusCode::OK);
    let (_, found) = device.get(&format!("/brains/{brain}/search?q=offline")).await;
    assert_eq!(found["hits"][0]["path"], "Notes/gamma.md");
    let (_, links) = device.get(&format!("/brains/{brain}/links/Notes/beta.md")).await;
    assert_eq!(links["incoming"], json!(["Notes/alef.md", "Notes/gamma.md"]));
    assert_eq!(device.get(&format!("/brains/{brain}/graph")).await.0, StatusCode::OK);
    eventually("pending changes to be counted", || async {
        device.brain_state("agency").await["pending"].as_u64() >= Some(2)
    })
    .await;
    assert_eq!(device.brain_state("agency").await["status"], "offline");
    // Nothing reached the server.
    assert!(!remote.tree(&brain).contains_key("Notes/gamma.md"));

    // Back online: no error was ever shown for the data, and everything
    // made offline is pushed.
    cable.set_online(true);
    let tree = converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(tree.keys().collect::<Vec<_>>(), ["Notes/alef.md", "Notes/beta.md", "Notes/gamma.md"]);
    assert_eq!(device.get("/users").await.0, StatusCode::OK);
    eventually("the engine to be at rest, without an error", || async {
        let state = device.state().await;
        state["sync"]["status"] == "idle" && state["sync"]["error"] == json!(null)
    })
    .await;
}
