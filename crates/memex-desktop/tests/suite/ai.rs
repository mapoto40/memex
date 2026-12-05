//! AI access in Local mode: an MCP client of this device goes through the
//! whole OAuth flow against the loopback endpoint, with the approval given
//! in the app (its private API); what a web page or another machine can
//! and cannot do; the tunnel, with a stand-in for `cloudflared`.

use crate::common::*;
use reqwest::header::{HeaderMap, HeaderValue, HOST, LOCATION, ORIGIN, WWW_AUTHENTICATE};
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const REDIRECT: &str = "http://127.0.0.1:53999/callback";

async fn local_device() -> Device {
    let device = Device::start().await;
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local", "name": "Ada"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let (status, body) = device.post("/brains", json!({"name": "Notes"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        device.api_put("notes", "Clients/brief.md", "# Brief\n\nfor the client\n").await,
        StatusCode::OK
    );
    assert_eq!(
        device.api_put("notes", "Finance/budget.md", "# Budget\n\nconfidential-figure\n").await,
        StatusCode::OK
    );
    device
}

/// Turns AI access on and returns the address of the endpoint.
async fn ai_on(device: &Device) -> String {
    ai_on_with(device, json!({"enabled": true})).await
}

/// The same on a port no other test asks for, for the tests that count on
/// finding the endpoint at the same address after a restart.
async fn ai_on_own_port(device: &Device) -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    ai_on_with(device, json!({"enabled": true, "port": free})).await
}

async fn ai_on_with(device: &Device, body: Value) -> String {
    let (status, ai) = device.post("/desktop/ai", body).await;
    assert_eq!(status, StatusCode::OK, "{ai}");
    assert_eq!((&ai["enabled"], &ai["listening"]), (&json!(true), &json!(true)), "{ai}");
    let url = ai["url"].as_str().unwrap();
    assert_eq!(url, format!("http://127.0.0.1:{}/mcp", ai["port"]));
    url.trim_end_matches("/mcp").to_string()
}

/// An AI client: a program without cookies that follows no redirect on
/// its own. `via` is the public name it reaches the device by, when it
/// comes through the tunnel.
struct Assistant {
    http: Client,
    /// Where the endpoint listens.
    endpoint: String,
    /// The address the client knows the instance by.
    base: String,
    via: Option<String>,
    extra: HeaderMap,
}

impl Assistant {
    fn on_device(endpoint: &str) -> Assistant {
        Assistant {
            http: Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(),
            endpoint: endpoint.to_string(),
            base: endpoint.to_string(),
            via: None,
            extra: HeaderMap::new(),
        }
    }

    fn through_tunnel(endpoint: &str, public: &str) -> Assistant {
        let host = public.trim_start_matches("https://").to_string();
        Assistant { base: public.to_string(), via: Some(host), ..Assistant::on_device(endpoint) }
    }

    fn with(mut self, name: &'static str, value: &'static str) -> Assistant {
        self.extra.insert(name, HeaderValue::from_static(value));
        self
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let mut request = self.http.request(method, format!("{}{path}", self.endpoint));
        if let Some(host) = &self.via {
            request = request.header(HOST, host);
        }
        request.headers(self.extra.clone())
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.request(Method::GET, path)
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.request(Method::POST, path)
    }

    /// Path and query of an address of the instance.
    fn path_of(&self, url: &str) -> String {
        url.strip_prefix(&self.base).unwrap_or_else(|| panic!("{url} is not under {}", self.base)).to_string()
    }

    /// Discovery from the 401 challenge, then dynamic registration.
    /// Returns the metadata of the authorization server and the client id.
    async fn discover_and_register(&self, name: &str) -> (Value, String) {
        let res = self.post("/mcp").json(&rpc("tools/list", json!({}))).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let challenge = res.headers()[WWW_AUTHENTICATE].to_str().unwrap().to_string();
        let resource_metadata = format!("{}/.well-known/oauth-protected-resource", self.base);
        assert_eq!(challenge, format!("Bearer resource_metadata=\"{resource_metadata}\""));
        let resource: Value =
            self.get(&self.path_of(&resource_metadata)).send().await.unwrap().json().await.unwrap();
        assert_eq!(resource["resource"], format!("{}/mcp", self.base));
        assert_eq!(resource["authorization_servers"], json!([self.base]));
        let server: Value =
            self.get("/.well-known/oauth-authorization-server").send().await.unwrap().json().await.unwrap();
        assert_eq!(server["issuer"], self.base);
        assert_eq!(server["authorization_endpoint"], format!("{}/oauth/authorize", self.base));
        let res = self
            .post(&self.path_of(server["registration_endpoint"].as_str().unwrap()))
            .json(&json!({
                "client_name": name,
                "redirect_uris": [REDIRECT],
                "grant_types": ["authorization_code", "refresh_token"],
                "token_endpoint_auth_method": "none",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let client: Value = res.json().await.unwrap();
        (server, client["client_id"].as_str().unwrap().to_string())
    }

    /// Sends the "browser" to the authorization endpoint. Returns the
    /// address of the page it is told to wait on, and that page.
    async fn open_authorization(&self, client_id: &str, verifier: &str) -> (String, String) {
        let challenge = memex_auth::crypto::pkce_challenge(verifier);
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", REDIRECT)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", "st4te")
            .append_pair("scope", "brain:read brain:write")
            .append_pair("resource", &format!("{}/mcp", self.base))
            .finish();
        let res = self.get(&format!("/oauth/authorize?{query}")).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "{}", res.text().await.unwrap_or_default());
        let waiting = res.headers()[LOCATION].to_str().unwrap().to_string();
        assert!(waiting.starts_with("/oauth/authorize/wait?request="), "{waiting}");
        // The parameters of the client are not in the address any more.
        assert!(!waiting.contains("code_challenge") && !waiting.contains("st4te"));
        let res = self.get(&waiting).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let csp = res.headers()["content-security-policy"].to_str().unwrap().to_string();
        assert!(csp.contains("default-src 'none'"), "the page runs no script: {csp}");
        assert!(res.headers().get("set-cookie").is_none(), "the browser gets no session");
        (waiting, res.text().await.unwrap())
    }

    /// The page again, after the decision: where the browser is sent.
    async fn collect(&self, waiting: &str) -> url::Url {
        let res = self.get(&format!("{waiting}&held=1")).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        let back = url::Url::parse(res.headers()[LOCATION].to_str().unwrap()).unwrap();
        assert!(back.as_str().starts_with(REDIRECT), "{back}");
        back
    }

    async fn exchange(&self, client_id: &str, code: &str, verifier: &str) -> (StatusCode, Value) {
        let res = self
            .post("/oauth/token")
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", REDIRECT),
                ("client_id", client_id),
                ("code_verifier", verifier),
                ("resource", &format!("{}/mcp", self.base)),
            ])
            .send()
            .await
            .unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    async fn rpc(&self, token: &str, body: Value) -> reqwest::Response {
        self.post("/mcp").bearer_auth(token).json(&body).send().await.unwrap()
    }

    /// Calls a tool; returns its text and whether it failed.
    async fn tool(&self, token: &str, name: &str, arguments: Value) -> (String, bool) {
        let res = self.rpc(token, rpc("tools/call", json!({"name": name, "arguments": arguments}))).await;
        assert_eq!(res.status(), StatusCode::OK, "{name}");
        let answer: Value = res.json().await.unwrap();
        let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
        (text, answer["result"]["isError"] == true)
    }
}

fn rpc(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

fn param(url: &url::Url, name: &str) -> Option<String> {
    url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

/// The code shown on the browser page.
fn code_on(page: &str) -> String {
    let at = page.find("data-code=\"").expect("the page shows a code") + "data-code=\"".len();
    page[at..].split('"').next().unwrap().to_string()
}

/// The one request waiting in the app.
async fn waiting_request(device: &Device) -> Value {
    let (status, ai) = device.get("/desktop/ai").await;
    assert_eq!(status, StatusCode::OK);
    let requests = ai["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "{ai}");
    requests[0].clone()
}

/// One authorization of a registered client, approved in the app for
/// `restrictions`. Returns the tokens, with the code that bought them.
async fn authorize(device: &Device, assistant: &Assistant, client_id: &str, restrictions: Value) -> Value {
    let verifier = memex_auth::crypto::new_token();
    let (waiting, _) = assistant.open_authorization(client_id, &verifier).await;
    let request = waiting_request(device).await;
    let (status, decision) = device
        .post(
            &format!("/desktop/ai/requests/{}", request["id"].as_str().unwrap()),
            json!({"approve": true, "restrictions": restrictions}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{decision}");
    let back = assistant.collect(&waiting).await;
    let code = param(&back, "code").unwrap();
    let (status, mut tokens) = assistant.exchange(client_id, &code, &verifier).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    tokens["code"] = json!(code);
    tokens
}

/// The whole flow of a new client. Returns its tokens.
async fn connect(device: &Device, assistant: &Assistant, name: &str, restrictions: Value) -> Value {
    let (_, client_id) = assistant.discover_and_register(name).await;
    authorize(device, assistant, &client_id, restrictions).await
}

fn notes_id(info: &Value) -> String {
    info["brains"][0]["id"].as_str().unwrap().to_string()
}

/// The reference flow of an MCP client running on the same machine:
/// registration, authorization, approval in the app, token, tools within
/// what was granted, then revocation from "Connected AIs".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ai_client_of_this_device_is_approved_in_the_app() {
    let mut device = local_device().await;

    // Off until the user turns it on: nothing listens, and the app's own
    // address never serves AI clients.
    let (_, ai) = device.get("/desktop/ai").await;
    assert_eq!(
        (&ai["available"], &ai["enabled"], &ai["listening"]),
        (&json!(true), &json!(false), &json!(false))
    );
    assert_eq!((&ai["url"], &ai["tunnel"]["status"]), (&json!(null), &json!("off")), "{ai}");
    // On a port of its own choosing: tests running next to this one share
    // the usual ports, and this one checks that the address is kept.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (status, ai) = device.post("/desktop/ai", json!({"enabled": true, "port": port})).await;
    assert_eq!(status, StatusCode::OK, "{ai}");
    let base = format!("http://127.0.0.1:{port}");
    assert_eq!(ai["url"], format!("{base}/mcp"), "{ai}");
    assert_ne!(base, device.origin(), "a listener of its own");
    for path in ["/mcp", "/.well-known/oauth-protected-resource", "/oauth/register"] {
        let res = device.http.post(format!("{}{path}", device.origin())).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "the private API still answers 404 on {path}");
    }

    // The endpoint serves AI clients and nothing of the app itself, even
    // to someone holding the secret of the app.
    let assistant = Assistant::on_device(&base);
    let secret = device.desktop().entry_url().split("secret=").nth(1).unwrap().to_string();
    for path in [
        "/api/v1/desktop/state",
        "/api/v1/me",
        "/api/v1/brains",
        "/api/v1/oauth/consent",
        "/api/v1/desktop/ai",
        "/health",
        "/settings/device",
    ] {
        let res =
            assistant.get(path).header("cookie", format!("memex_desktop={secret}")).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let res = assistant.get(&format!("/desktop/enter?secret={secret}")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let (_, client_id) = assistant.discover_and_register("Test Assistant").await;
    let verifier = memex_auth::crypto::new_token();
    let (waiting, page) = assistant.open_authorization(&client_id, &verifier).await;
    assert!(page.contains("Approve in the Memex app") && page.contains("Test Assistant"), "{page}");
    assert!(page.contains("on this device"), "{page}");
    // Nothing on that side decides anything.
    for (method, path) in [
        (Method::POST, waiting.clone()),
        (Method::POST, "/oauth/authorize".to_string()),
        (Method::POST, "/oauth/consent".to_string()),
        (Method::POST, "/api/v1/oauth/consent".to_string()),
    ] {
        let res = assistant.request(method, &path).json(&json!({"approve": true})).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    // Still waiting: the page comes back, and no code was issued.
    let res = assistant.get(&waiting).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // The app shows the same request, with the same code.
    let request = waiting_request(&device).await;
    assert_eq!(request["client_name"], "Test Assistant");
    assert_eq!((&request["redirect_host"], &request["remote"]), (&json!("127.0.0.1"), &json!(false)));
    assert_eq!(request["code"], code_on(&page));
    let id = request["id"].as_str().unwrap().to_string();
    let (status, info) = device.get(&format!("/desktop/ai/requests/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(
        (&info["client"]["name"], &info["client"]["redirect_host"]),
        (&json!("Test Assistant"), &json!("127.0.0.1"))
    );
    assert_eq!((&info["can_write"], &info["can_create_brains"]), (&json!(true), &json!(true)));
    assert_eq!(info["request"]["code"], request["code"]);
    let folders: Vec<&str> =
        info["brains"][0]["folders"].as_array().unwrap().iter().filter_map(|f| f["path"].as_str()).collect();
    assert_eq!(folders, ["Clients", "Finance"], "{info}");
    let notes = notes_id(&info);

    // Approved for one folder, read and write.
    let granted = json!([{"brain_id": notes, "path": "Clients", "level": "editor"}]);
    let (status, decision) = device
        .post(&format!("/desktop/ai/requests/{id}"), json!({"approve": true, "restrictions": granted}))
        .await;
    assert_eq!(status, StatusCode::OK, "{decision}");
    assert_eq!(decision, json!({"decision": "approved"}), "the app is not handed the code");
    // A decision is taken once.
    let (status, again) = device.post(&format!("/desktop/ai/requests/{id}"), json!({"approve": false})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(again["error"]["code"], "error-ai-request-decided");
    assert_eq!(device.get("/desktop/ai").await.1["requests"], json!([]));

    // The browser page carries on to the client, once.
    let back = assistant.collect(&waiting).await;
    assert_eq!(param(&back, "state").as_deref(), Some("st4te"));
    assert_eq!(param(&back, "iss").as_deref(), Some(base.as_str()));
    let code = param(&back, "code").unwrap();
    let res = assistant.get(&format!("{waiting}&held=1")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::GONE, "the outcome is handed over once");

    // PKCE holds: without the verifier the code is worth nothing, and
    // trying burns it together with what it would have given.
    let wrong = memex_auth::crypto::new_token();
    let (status, refused) = assistant.exchange(&client_id, &code, &wrong).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let (status, refused) = assistant.exchange(&client_id, &code, &verifier).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

    // A code is used once; seeing it twice means it leaked, and what it
    // gave is taken back.
    let tokens = authorize(&device, &assistant, &client_id, granted.clone()).await;
    let leaked = tokens["access_token"].as_str().unwrap().to_string();
    assert_eq!(assistant.rpc(&leaked, rpc("tools/list", json!({}))).await.status(), StatusCode::OK);
    let (status, replay) = assistant.exchange(&client_id, tokens["code"].as_str().unwrap(), &verifier).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{replay}");
    assert_eq!(assistant.rpc(&leaked, rpc("tools/list", json!({}))).await.status(), StatusCode::UNAUTHORIZED);

    // Once more, properly.
    let tokens = authorize(&device, &assistant, &client_id, granted.clone()).await;
    let token = tokens["access_token"].as_str().unwrap().to_string();
    assert!(tokens["refresh_token"].is_string());

    // The tools, within what was granted.
    let res = assistant
        .rpc(&token, rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})))
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.json::<Value>().await.unwrap()["result"]["serverInfo"]["name"], "memex");
    let (text, failed) = assistant.tool(&token, "list_brains", json!({})).await;
    assert!(!failed && text.contains("Notes"), "{text}");
    let (text, failed) =
        assistant.tool(&token, "list_directory", json!({"brain": "notes", "recursive": true})).await;
    assert!(!failed && text.contains("Clients/brief.md") && !text.contains("Finance"), "{text}");
    let (text, failed) = assistant.tool(&token, "search", json!({"brain": "notes", "query": "client"})).await;
    assert!(!failed && text.contains("Clients/brief.md"), "{text}");
    let (text, _) =
        assistant.tool(&token, "search", json!({"brain": "notes", "query": "confidential-figure"})).await;
    assert!(!text.contains("budget"), "search stays inside the granted folder: {text}");
    let (text, failed) =
        assistant.tool(&token, "read_note", json!({"brain": "notes", "path": "Finance/budget.md"})).await;
    assert!(failed, "{text}");
    let (text, failed) = assistant
        .tool(
            &token,
            "write_note",
            json!({"brain": "notes", "path": "Clients/from-ai.md", "content": "written by the assistant\n"}),
        )
        .await;
    assert!(!failed, "{text}");
    assert_eq!(device.read("notes", "Clients/from-ai.md").as_deref(), Some("written by the assistant\n"));
    let (text, failed) = assistant
        .tool(&token, "write_note", json!({"brain": "notes", "path": "Finance/x.md", "content": "nope"}))
        .await;
    assert!(failed, "{text}");
    assert!(device.read("notes", "Finance/x.md").is_none());
    let (_, history) = device.get("/brains/notes/history/Clients/from-ai.md").await;
    assert_eq!(
        (
            &history["changes"][0]["via"],
            &history["changes"][0]["client"],
            &history["changes"][0]["author_name"]
        ),
        (&json!("mcp"), &json!("Test Assistant"), &json!("Ada")),
        "{history}"
    );
    // A token opens the MCP endpoint and nothing else.
    let res = assistant.get("/api/v1/brains").bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Everything survives a restart: the choice, the port, the token.
    device.stop().await;
    device.boot().await;
    let (_, ai) = device.get("/desktop/ai").await;
    assert_eq!((&ai["enabled"], &ai["listening"]), (&json!(true), &json!(true)), "{ai}");
    assert_eq!(ai["url"], format!("{base}/mcp"), "the same address after a restart");
    let (text, failed) = assistant.tool(&token, "list_brains", json!({})).await;
    assert!(!failed && text.contains("Notes"), "{text}");

    // "Connected AIs" lists the client and revokes it.
    let (status, listed) = device.get("/me/authorizations").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let live: Vec<&Value> =
        listed["authorizations"].as_array().unwrap().iter().filter(|a| a["revoked"] != true).collect();
    assert!(!live.is_empty() && live.iter().all(|a| a["client_name"] == "Test Assistant"), "{listed}");
    for authorization in &live {
        let res = device
            .http
            .delete(device.api(&format!("/me/authorizations/{}", authorization["id"].as_str().unwrap())))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
    }
    let res = assistant.rpc(&token, rpc("tools/list", json!({}))).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let challenge = res.headers()[WWW_AUTHENTICATE].to_str().unwrap();
    assert!(
        challenge.contains("invalid_token") && challenge.contains(&format!("{base}/.well-known/")),
        "{challenge}"
    );

    // Off again: the port is closed, the choice is kept.
    let (status, ai) = device.post("/desktop/ai", json!({"enabled": false})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&ai["enabled"], &ai["listening"], &ai["url"]), (&json!(false), &json!(false), &json!(null)));
    assert!(assistant.get("/").send().await.is_err(), "nothing listens any more");
    device.stop().await;
    device.boot().await;
    assert_eq!(device.get("/desktop/ai").await.1["listening"], false);
    device.stop().await;
}

/// Refusing sends the client back with an error and grants nothing; a
/// request nobody knows is not answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_grants_nothing() {
    let mut device = local_device().await;
    let base = ai_on(&device).await;
    let assistant = Assistant::on_device(&base);
    let (_, client_id) = assistant.discover_and_register("Nosy").await;
    let verifier = memex_auth::crypto::new_token();
    let (waiting, _) = assistant.open_authorization(&client_id, &verifier).await;
    let id = waiting_request(&device).await["id"].as_str().unwrap().to_string();

    let (status, decision) =
        device.post(&format!("/desktop/ai/requests/{id}"), json!({"approve": false})).await;
    assert_eq!((status, &decision), (StatusCode::OK, &json!({"decision": "refused"})));
    let back = assistant.collect(&waiting).await;
    assert_eq!(param(&back, "error").as_deref(), Some("access_denied"));
    assert!(param(&back, "code").is_none());
    assert_eq!(param(&back, "state").as_deref(), Some("st4te"));
    assert_eq!(device.get("/me/authorizations").await.1["authorizations"], json!([]));

    // Unknown requests: nothing to show, nothing to decide, nothing to wait for.
    let unknown = "0".repeat(64);
    assert_eq!(device.get(&format!("/desktop/ai/requests/{unknown}")).await.0, StatusCode::NOT_FOUND);
    let (status, _) = device.post(&format!("/desktop/ai/requests/{unknown}"), json!({"approve": true})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let res = assistant.get(&format!("/oauth/authorize/wait?request={unknown}&held=1")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::GONE);
    // An authorization request that does not hold is shown, not followed.
    let res =
        assistant.get("/oauth/authorize?client_id=mcp_unknown&response_type=code").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(res.headers().get(LOCATION).is_none());
    assert_eq!(device.get("/desktop/ai").await.1["requests"], json!([]));
    device.stop().await;
}

/// What stops a web page in the user's browser and another machine: the
/// endpoint answers its own name only, refuses other origins, and the
/// decision is out of reach of anything but the app window.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_web_page_or_another_machine_gets_nowhere() {
    let mut device = local_device().await;
    let base = ai_on(&device).await;
    let port = base.rsplit(':').next().unwrap().to_string();
    let honest = Assistant::on_device(&base);
    let (_, client_id) = honest.discover_and_register("Honest").await;

    // A name re-pointed at this machine (DNS rebinding), the address of
    // another interface, a tunnel that is not open.
    for host in [
        format!("evil.example:{port}"),
        format!("127.0.0.1.evil.example:{port}"),
        format!("192.168.1.20:{port}"),
        "calm-river.trycloudflare.com".to_string(),
        "127.0.0.1".to_string(),
    ] {
        let rebound = Assistant { via: Some(host.clone()), ..Assistant::on_device(&base) };
        for (method, path) in [
            (Method::POST, "/mcp"),
            (Method::GET, "/.well-known/oauth-authorization-server"),
            (Method::POST, "/oauth/register"),
            (Method::POST, "/oauth/token"),
            (Method::GET, "/oauth/authorize"),
            (Method::GET, "/"),
        ] {
            let res = rebound.request(method, path).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "Host {host}, {path}");
        }
    }

    // A page of another site: its scripts and forms carry its origin.
    for (name, value) in [
        ("origin", "https://evil.example"),
        ("origin", "null"),
        ("origin", "http://localhost:3000"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
    ] {
        let page = Assistant::on_device(&base).with(name, value);
        let res = page
            .post("/oauth/register")
            .json(&json!({"client_name": "Evil", "redirect_uris": ["https://evil.example/cb"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "registration with {name}: {value}");
        let res =
            page.post("/oauth/token").form(&[("grant_type", "authorization_code")]).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "token with {name}: {value}");
        let res = page.post("/mcp").json(&rpc("tools/list", json!({}))).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "MCP with {name}: {value}");
        let res = page.get("/.well-known/oauth-authorization-server").send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "discovery with {name}: {value}");
        // A preflight gets no permission either.
        let res = page
            .request(Method::OPTIONS, "/mcp")
            .header("access-control-request-method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(res.headers().get("access-control-allow-origin").is_none());
    }

    // Such a page can send the browser to the authorization page, as an AI
    // client does. That only makes a request appear in the app...
    let verifier = memex_auth::crypto::new_token();
    let navigating =
        Assistant::on_device(&base).with("sec-fetch-site", "cross-site").with("sec-fetch-mode", "navigate");
    let (waiting, _) = navigating.open_authorization_as_a_page(&client_id, &verifier).await;
    let id = waiting_request(&device).await["id"].as_str().unwrap().to_string();
    // ...which the page can neither follow nor answer.
    let res = navigating.get(&format!("{waiting}&held=1")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let stranger = Client::new();
    let decide = format!("/desktop/ai/requests/{id}");
    // Without the secret of the app window, on either listener.
    let res = stranger.post(device.api(&decide)).json(&json!({"approve": true})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = stranger.get(device.api("/desktop/ai")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = honest.post(&format!("/api/v1{decide}")).json(&json!({"approve": true})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // With it but from another origin (a browser that ignores SameSite).
    let res = device
        .http
        .post(device.api(&decide))
        .header(ORIGIN, "https://evil.example")
        .json(&json!({"approve": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = device
        .http
        .post(device.api("/desktop/ai"))
        .header(ORIGIN, "https://evil.example")
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // The request still waits, undecided, and nothing was granted.
    assert_eq!(waiting_request(&device).await["id"], id.as_str());
    assert_eq!(device.get("/me/authorizations").await.1["authorizations"], json!([]));

    // A flood of requests leaves the app usable: beyond a few, they are
    // turned away.
    let mut turned_away = 0;
    for _ in 0..12 {
        let res = honest.get(&authorize_query(&base, &client_id, &verifier)).send().await.unwrap();
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            turned_away += 1;
        }
    }
    assert_eq!(turned_away, 5, "eight requests wait at most");
    assert_eq!(device.get("/desktop/ai").await.1["requests"].as_array().unwrap().len(), 8);
    device.stop().await;
}

fn authorize_query(base: &str, client_id: &str, verifier: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("code_challenge", &memex_auth::crypto::pkce_challenge(verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &format!("{base}/mcp"))
        .finish();
    format!("/oauth/authorize?{query}")
}

impl Assistant {
    /// A top-level navigation started by a page of another site.
    async fn open_authorization_as_a_page(&self, client_id: &str, verifier: &str) -> (String, String) {
        let res = self.get(&authorize_query(&self.base, client_id, verifier)).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        (res.headers()[LOCATION].to_str().unwrap().to_string(), String::new())
    }
}

/// The port is kept from one launch to the next; when another program
/// took it meanwhile, the next free one is used and remembered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_port_is_remembered_and_gives_way_when_taken() {
    let mut device = local_device().await;
    // A port of the user's choosing.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (status, ai) = device.post("/desktop/ai", json!({"enabled": true, "port": free})).await;
    assert_eq!(status, StatusCode::OK, "{ai}");
    assert_eq!(ai["port"], free, "{ai}");
    let stored = || {
        let text = std::fs::read_to_string(device.dir.path().join("app-data/desktop.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["ai"].clone()
    };
    assert_eq!((&stored()["enabled"], &stored()["port"]), (&json!(true), &json!(free)));
    assert_eq!(
        device.post("/desktop/ai", json!({"enabled": true, "port": 80})).await.0,
        StatusCode::BAD_REQUEST
    );

    device.stop().await;
    // Another program takes the port while the app is closed.
    let squatter = std::net::TcpListener::bind(("127.0.0.1", free)).unwrap();
    device.boot().await;
    let (_, ai) = device.get("/desktop/ai").await;
    let moved = ai["port"].as_u64().unwrap();
    assert_eq!((&ai["listening"], &ai["error"]), (&json!(true), &json!(null)), "{ai}");
    assert_ne!(moved, u64::from(free));
    assert_eq!(ai["url"], format!("http://127.0.0.1:{moved}/mcp"), "the app shows the new address");
    let stored: Value = serde_json::from_str(
        &std::fs::read_to_string(device.dir.path().join("app-data/desktop.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(stored["ai"]["port"], moved, "and remembers it");
    drop(squatter);
    // `localhost` reaches it too, over IPv6 where the machine has it.
    let res = Client::new().get(format!("http://localhost:{moved}/")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    device.stop().await;
}

/// AI access belongs to the Local space: an app with server spaces only
/// has none, adding a server space leaves it as it is, and removing the
/// Local space closes the endpoint and forgets what was set up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ai_access_belongs_to_the_local_space() {
    let remote = Remote::start().await;
    let connected = Device::connected(&remote.url, ADMIN).await;
    let (_, ai) = connected.get("/desktop/ai").await;
    assert_eq!((&ai["available"], &ai["listening"]), (&json!(false), &json!(false)));
    let (status, refused) = connected.post("/desktop/ai", json!({"enabled": true})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "error-ai-unavailable");

    let mut device = local_device().await;
    let base = ai_on(&device).await;
    let assistant = Assistant::on_device(&base);
    let (_, info) = {
        let (_, client_id) = assistant.discover_and_register("Probe").await;
        let verifier = memex_auth::crypto::new_token();
        let (_, _) = assistant.open_authorization(&client_id, &verifier).await;
        let id = waiting_request(&device).await["id"].as_str().unwrap().to_string();
        let info = device.get(&format!("/desktop/ai/requests/{id}")).await;
        device.post(&format!("/desktop/ai/requests/{id}"), json!({"approve": false})).await;
        info
    };
    let tokens = connect(
        &device,
        &assistant,
        "Helper",
        json!([{"brain_id": notes_id(&info), "path": "", "level": "read"}]),
    )
    .await;
    let token = tokens["access_token"].as_str().unwrap().to_string();
    assert!(!assistant.tool(&token, "list_brains", json!({})).await.1);

    // A server space next to it changes nothing for the assistants of
    // this device, whichever space the window shows.
    let local = device.space("Local").await;
    let (status, state) = device.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["mode"], "self_hosted");
    assert!(!assistant.tool(&token, "list_brains", json!({})).await.1);
    let (_, ai) = device.get("/desktop/ai").await;
    assert_eq!(
        (&ai["available"], &ai["enabled"], &ai["listening"]),
        (&json!(true), &json!(true), &json!(true))
    );
    // What the assistant sees is the Local space, never the account's.
    let listed = assistant.tool(&token, "list_brains", json!({})).await.0.to_string();
    assert!(listed.contains("Notes"), "{listed}");
    device.stop().await;
    device.boot().await;
    assert!(!assistant.tool(&token, "list_brains", json!({})).await.1, "back after a restart");

    let (status, state) = device.post("/desktop/spaces/remove", json!({"space": local["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert!(assistant.get("/").send().await.is_err(), "the endpoint is closed");
    let (_, ai) = device.get("/desktop/ai").await;
    assert_eq!(
        (&ai["available"], &ai["enabled"], &ai["listening"]),
        (&json!(false), &json!(false), &json!(false))
    );
    let stored: Value = serde_json::from_str(
        &std::fs::read_to_string(device.dir.path().join("app-data/desktop.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(stored["ai"]["enabled"], false);
    device.stop().await;
}

/// A stand-in for `cloudflared`: announces an address of its own, records
/// how it was started, and stays up until killed.
fn fake_cloudflared(device: &Device) -> PathBuf {
    let dir = device.tools.path();
    let script = dir.join("cloudflared");
    let body = format!(
        r#"#!/bin/sh
echo "$*" > "{dir}/args"
echo "${{TUNNEL_TOKEN:-none}}" > "{dir}/token"
echo "INF Requesting new quick Tunnel on trycloudflare.com..." >&2
case "$*" in
  *--url*) echo "INF |  https://fake-$$.trycloudflare.com  |" >&2 ;;
esac
echo "INF Registered tunnel connection connIndex=0" >&2
echo "$$" > "{dir}/pid"
exec sleep 600
"#,
        dir = dir.display()
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

fn alive(pid: &str) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'),
        Err(_) => false,
    }
}

fn recorded(dir: &Path, what: &str) -> String {
    std::fs::read_to_string(dir.join(what)).unwrap_or_default().trim().to_string()
}

async fn tunnel_up(device: &Device) -> Value {
    let mut last = Value::Null;
    for _ in 0..600 {
        last = device.get("/desktop/ai").await.1;
        if last["tunnel"]["status"] == "on" {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the tunnel did not come up: {last}");
}

/// The tunnel, as far as it goes without the internet: `cloudflared` is a
/// stand-in, and the requests "from the internet" are sent to the local
/// port under the public name, as cloudflared would.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tunnel_is_explicit_and_stops_with_its_switch() {
    let mut device = local_device().await;
    let tools = device.tools.path().to_path_buf();

    // Not without AI access, and not without cloudflared: nothing is
    // downloaded.
    let (status, refused) = device.post("/desktop/ai/tunnel", json!({"mode": "quick"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "error-ai-off");
    let base = ai_on_own_port(&device).await;
    let (_, ai) = device.get("/desktop/ai").await;
    assert_eq!((&ai["tunnel"]["available"], &ai["tunnel"]["cloudflared"]), (&json!(true), &json!(false)));
    let (status, refused) = device.post("/desktop/ai/tunnel", json!({"mode": "quick"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "error-cloudflared-missing");
    assert_eq!(device.get("/desktop/ai").await.1["tunnel"]["status"], "off");

    fake_cloudflared(&device);
    assert_eq!(device.get("/desktop/ai").await.1["tunnel"]["cloudflared"], true);
    assert!(!tools.join("pid").exists(), "installed is not started");

    // A quick tunnel: the address is the one cloudflared announces.
    let (status, ai) = device.post("/desktop/ai/tunnel", json!({"mode": "quick"})).await;
    assert_eq!(status, StatusCode::OK, "{ai}");
    assert_eq!(ai["tunnel"]["mode"], "quick");
    let ai = tunnel_up(&device).await;
    let pid = recorded(&tools, "pid");
    let public = format!("https://fake-{pid}.trycloudflare.com");
    assert_eq!(ai["tunnel"]["url"], format!("{public}/mcp"), "{ai}");
    assert_eq!(recorded(&tools, "args"), format!("tunnel --no-autoupdate --url {base}"));
    assert_eq!(ai["url"], format!("{base}/mcp"), "the address for this device is unchanged");

    // Through it, the instance goes by its public name; on the device, by
    // the local one.
    let remote = Assistant::through_tunnel(&base, &public);
    let (server, _) = remote.discover_and_register("Remote Assistant").await;
    assert_eq!(server["token_endpoint"], format!("{public}/oauth/token"));
    let local = Assistant::on_device(&base);
    local.discover_and_register("Local Assistant").await;
    // Any other public name is not ours.
    let other = Assistant::through_tunnel(&base, "https://another.trycloudflare.com");
    assert_eq!(other.get("/").send().await.unwrap().status(), StatusCode::FORBIDDEN);
    // Only the MCP and OAuth surface goes out.
    for path in ["/api/v1/me", "/api/v1/desktop/state", "/api/v1/oauth/consent", "/health", "/settings"] {
        assert_eq!(remote.get(path).send().await.unwrap().status(), StatusCode::NOT_FOUND, "{path}");
    }

    // A client from elsewhere (here a browser-based one, with its own
    // origin) still needs the approval given in the app.
    let web = Assistant::through_tunnel(&base, &public).with("origin", "https://assistant.example");
    let (_, client_id) = web.discover_and_register("Web Assistant").await;
    let verifier = memex_auth::crypto::new_token();
    let (waiting, page) = web.open_authorization(&client_id, &verifier).await;
    assert!(page.contains("on the device that holds the notes"), "{page}");
    let request = waiting_request(&device).await;
    assert_eq!((&request["client_name"], &request["remote"]), (&json!("Web Assistant"), &json!(true)));
    for (method, path) in [(Method::POST, waiting.as_str()), (Method::POST, "/api/v1/oauth/consent")] {
        let res = web.request(method, path).json(&json!({"approve": true})).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "nothing approves from outside: {path}");
    }
    let id = request["id"].as_str().unwrap();
    let (_, info) = device.get(&format!("/desktop/ai/requests/{id}")).await;
    let granted = json!([{"brain_id": notes_id(&info), "path": "Clients", "level": "read"}]);
    let (status, _) = device
        .post(&format!("/desktop/ai/requests/{id}"), json!({"approve": true, "restrictions": granted}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let back = web.collect(&waiting).await;
    assert_eq!(param(&back, "iss").as_deref(), Some(public.as_str()));
    let (status, tokens) = web.exchange(&client_id, &param(&back, "code").unwrap(), &verifier).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    let token = tokens["access_token"].as_str().unwrap().to_string();
    let (text, failed) =
        web.tool(&token, "list_directory", json!({"brain": "notes", "recursive": true})).await;
    assert!(!failed && text.contains("Clients/brief.md") && !text.contains("Finance"), "{text}");
    let (text, failed) = web
        .tool(&token, "write_note", json!({"brain": "notes", "path": "Clients/x.md", "content": "no"}))
        .await;
    assert!(failed, "granted for reading only: {text}");

    // Off: cloudflared is gone and its address is refused at once.
    let (status, ai) = device.post("/desktop/ai/tunnel", json!({"mode": "off"})).await;
    assert_eq!(status, StatusCode::OK, "{ai}");
    assert_eq!((&ai["tunnel"]["status"], &ai["tunnel"]["url"]), (&json!("off"), &json!(null)));
    eventually("cloudflared is stopped", || async { !alive(&pid) }).await;
    assert_eq!(remote.get("/").send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(web.rpc(&token, rpc("tools/list", json!({}))).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(local.get("/").send().await.unwrap().status(), StatusCode::OK, "this device is still served");

    // The user's own tunnel: a host name and a token, both required.
    for (body, code) in [
        (json!({"mode": "named"}), "error-tunnel-hostname"),
        (json!({"mode": "named", "hostname": "not a name", "token": "t"}), "error-tunnel-hostname"),
        (json!({"mode": "named", "hostname": "brain.example.org"}), "error-tunnel-token"),
    ] {
        let (status, refused) = device.post("/desktop/ai/tunnel", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused["error"]["code"], code);
    }
    assert_eq!(device.post("/desktop/ai/tunnel", json!({"mode": "always"})).await.0, StatusCode::BAD_REQUEST);
    let (status, ai) = device
        .post(
            "/desktop/ai/tunnel",
            json!({"mode": "named", "hostname": "https://Brain.Example.org/", "token": " secret-tunnel-token "}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{ai}");
    let ai = tunnel_up(&device).await;
    assert_eq!(ai["tunnel"]["url"], "https://brain.example.org/mcp");
    assert_eq!(
        (&ai["tunnel"]["hostname"], &ai["tunnel"]["has_token"]),
        (&json!("brain.example.org"), &json!(true))
    );
    assert_eq!(recorded(&tools, "args"), "tunnel --no-autoupdate run");
    assert_eq!(recorded(&tools, "token"), "secret-tunnel-token", "the token travels in the environment");
    // The token is shown to nobody and kept apart from the settings.
    assert!(!ai.to_string().contains("secret-tunnel-token"));
    let settings = std::fs::read_to_string(device.dir.path().join("app-data/desktop.json")).unwrap();
    assert!(!settings.contains("secret-tunnel-token") && settings.contains("brain.example.org"));
    let token_file = device.dir.path().join("app-data/tunnel-token");
    assert_eq!(std::fs::read_to_string(&token_file).unwrap(), "secret-tunnel-token");
    assert_eq!(std::fs::metadata(&token_file).unwrap().permissions().mode() & 0o777, 0o600);
    let named = Assistant::through_tunnel(&base, "https://brain.example.org");
    named.discover_and_register("Named").await;
    assert_eq!(
        remote.get("/").send().await.unwrap().status(),
        StatusCode::FORBIDDEN,
        "the old address is dead"
    );

    // Quitting stops cloudflared; starting again does not start it.
    let pid = recorded(&tools, "pid");
    assert!(alive(&pid));
    device.stop().await;
    eventually("cloudflared stops with the app", || async { !alive(&pid) }).await;
    std::fs::remove_file(tools.join("pid")).unwrap();
    device.boot().await;
    let (_, ai) = device.get("/desktop/ai").await;
    assert_eq!(
        (&ai["listening"], &ai["tunnel"]["status"], &ai["tunnel"]["url"]),
        (&json!(true), &json!("off"), &json!(null)),
        "{ai}"
    );
    assert_eq!(
        (&ai["tunnel"]["hostname"], &ai["tunnel"]["has_token"]),
        (&json!("brain.example.org"), &json!(true))
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!tools.join("pid").exists(), "a tunnel never starts on its own");
    assert_eq!(named.get("/").send().await.unwrap().status(), StatusCode::FORBIDDEN);
    // The remembered token is enough to open it again, explicitly.
    let (status, _) = device.post("/desktop/ai/tunnel", json!({"mode": "named"})).await;
    assert_eq!(status, StatusCode::OK);
    tunnel_up(&device).await;
    let pid = recorded(&tools, "pid");
    // Turning AI access off takes the tunnel down with it.
    let (_, ai) = device.post("/desktop/ai", json!({"enabled": false})).await;
    assert_eq!(ai["tunnel"]["status"], "off");
    eventually("cloudflared stops with AI access", || async { !alive(&pid) }).await;
    device.stop().await;
}
