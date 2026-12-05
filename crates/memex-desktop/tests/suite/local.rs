//! Local mode: no server and no account, and what happens to the brains
//! of this device when the user connects to a server later.

use crate::common::*;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

async fn local_device() -> Device {
    let device = Device::start().await;
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local", "name": "Ada"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    device
}

async fn new_brain(device: &Device, name: &str) -> Value {
    let (status, body) = device.post("/brains", json!({"name": name})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["brain"].clone()
}

async fn send(device: &Device, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let res = device.http.request(method, device.api(path)).json(&body).send().await.unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

fn quarantined(device: &Device) -> Vec<String> {
    std::fs::read_dir(device.folder().join(".memex-orphaned"))
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

/// Choosing Local needs nothing and nobody: brains are created, edited,
/// renamed and deleted on the device, and everything is there again after
/// a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_works_without_a_server() {
    let mut device = Device::start().await;
    let (status, state) =
        device.post("/desktop/connect", json!({"mode": "local", "name": " Ada ", "locale": "fr"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(
        (&state["mode"], &state["connected"], &state["server_url"]),
        (&json!("local"), &json!(false), &json!(null))
    );
    assert_eq!(state["user"], json!({"name": "Ada", "email": ""}));
    assert_eq!(state["language"], "fr");
    assert_eq!(state["sync"]["brains"], json!([]));
    let (_, status_answer) = device.get("/status").await;
    assert_eq!((&status_answer["local"], &status_answer["connected"]), (&json!(true), &json!(false)));

    // The identity of this device: someone who may create brains and
    // administers nothing.
    let (status, me) = device.get("/me").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&me["user"]["name"], &me["user"]["role"]), (&json!("Ada"), &json!("member")));
    assert_eq!(me["can_create_brain"], true);

    let brain = new_brain(&device, "Journal").await;
    assert_eq!(brain["slug"], "journal");
    assert!(device.folder().join("journal").is_dir());
    assert_eq!(device.api_put("journal", "day/one.md", "# One\n").await, StatusCode::OK);
    assert_eq!(device.read("journal", "day/one.md").as_deref(), Some("# One\n"));
    let (status, found) = device.get("/brains/journal/search?q=One").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found["hits"].as_array().map(Vec::len), Some(1), "{found}");
    let (status, history) = device.get("/brains/journal/history/day/one.md").await;
    assert_eq!(status, StatusCode::OK, "{history}");
    assert_eq!(history["changes"][0]["author_name"], "Ada", "{history}");

    // Renaming, the profile and the usage are answered here.
    let (status, renamed) = send(&device, Method::PATCH, "/brains/journal", json!({"name": "Diary"})).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!((&renamed["brain"]["name"], &renamed["brain"]["slug"]), (&json!("Diary"), &json!("journal")));
    let (status, profile) =
        send(&device, Method::PATCH, "/me", json!({"name": "Ada L.", "locale": "en"})).await;
    assert_eq!(status, StatusCode::OK, "{profile}");
    assert_eq!(profile["user"]["name"], "Ada L.");
    let state = device.state().await;
    assert_eq!((&state["user"]["name"], &state["language"]), (&json!("Ada L."), &json!("en")));
    assert_eq!(send(&device, Method::PATCH, "/me", json!({"name": " "})).await.0, StatusCode::BAD_REQUEST);
    let (status, usage) = device.get("/me/usage").await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    assert_eq!((&usage["usage"]["brains"], &usage["usage"]["max_brains"]), (&json!(1), &json!(0)));

    // Everything survives a restart, with nothing to sign in to.
    device.stop().await;
    device.boot().await;
    let state = device.state().await;
    assert_eq!((&state["mode"], &state["user"]["name"]), (&json!("local"), &json!("Ada L.")));
    assert_eq!(device.api_get("journal", "day/one.md").await.as_deref(), Some("# One\n"));
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"][0]["name"], "Diary", "{brains}");
    // Asking for Local again changes nothing.
    let (status, again) = device.post("/desktop/connect", json!({"mode": "local", "name": "Other"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["user"]["name"], "Ada L.");

    // A deleted brain leaves the app; its folder is kept aside, whole.
    let scratch = new_brain(&device, "Scratch").await;
    assert_eq!(device.api_put("scratch", "keep.md", "only copy").await, StatusCode::OK);
    let (status, _) =
        send(&device, Method::DELETE, &format!("/brains/{}", scratch["id"].as_str().unwrap()), json!({}))
            .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!device.folder().join("scratch").exists());
    let kept = quarantined(&device);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].starts_with("scratch-"));
    let aside = device.folder().join(".memex-orphaned").join(&kept[0]).join("keep.md");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), "only copy");
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"].as_array().map(Vec::len), Some(1));
    device.stop().await;
}

/// What only a server does is refused with a reason, never relayed and
/// never half-done; and nothing removes the only copy in one request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_refuses_what_needs_a_server() {
    let mut device = local_device().await;
    new_brain(&device, "Notes").await;
    assert_eq!(device.api_put("notes", "a.md", "a").await, StatusCode::OK);
    for (method, path) in [
        (Method::GET, "/users"),
        (Method::POST, "/invitations"),
        (Method::GET, "/admin/settings"),
        (Method::PUT, "/me/notifications"),
        (Method::POST, "/me/password"),
        (Method::DELETE, "/me"),
        (Method::GET, "/brains/notes/grants"),
        (Method::PUT, "/brains/notes/grants"),
        (Method::GET, "/brains/notes/shares"),
    ] {
        let (status, body) = send(&device, method.clone(), path, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {body}");
        assert_eq!(body["error"]["code"], "error-local-mode", "{method} {path}");
    }
    // The AI clients of this device are listed here: there are none, and
    // nothing serves them until AI access is turned on (see `ai.rs`).
    let (status, listed) = device.get("/me/authorizations").await;
    assert_eq!((status, &listed["authorizations"]), (StatusCode::OK, &json!([])));
    for path in ["/mcp", "/.well-known/oauth-protected-resource", "/oauth/register"] {
        let res = device.http.post(format!("{}{path}", device.origin())).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    // There is no server to leave, and no request that erases the brains.
    for remove in [false, true] {
        let (status, body) = device.post("/desktop/disconnect", json!({"remove_local_data": remove})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "error-local-mode");
    }
    assert_eq!(device.read("notes", "a.md").as_deref(), Some("a"));
    assert_eq!(device.state().await["mode"], "local");
    // Syncing has nothing to do, and says so by doing nothing.
    assert_eq!(device.post("/desktop/sync", json!({})).await.0, StatusCode::OK);
    device.stop().await;
}

/// Files changed by another program are picked up: while the app runs,
/// and at the next start for what happened while it was closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_follows_edits_made_outside_the_app() {
    let mut device = local_device().await;
    new_brain(&device, "Notes").await;
    assert_eq!(device.api_put("notes", "kept.md", "kept").await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "gone.md", "gone").await, StatusCode::OK);

    device.write("notes", "from-editor.md", "written in an editor, findable-word");
    device.write("notes", "kept.md", "kept, then edited outside");
    device.write("notes", ".obsidian/workspace.json", "{}");
    device.remove("notes", "gone.md");
    eventually("the edits made on disk are indexed", || async {
        let (_, found) = device.get("/brains/notes/search?q=findable-word").await;
        let listed = device.api_get("notes", "gone.md").await.is_none();
        found["hits"].as_array().map(Vec::len) == Some(1) && listed
    })
    .await;
    assert_eq!(device.api_get("notes", "kept.md").await.as_deref(), Some("kept, then edited outside"));
    let (_, history) = device.get("/brains/notes/history/kept.md").await;
    let versions = history["changes"].as_array().unwrap();
    assert_eq!(versions.len(), 2, "{history}");
    assert_eq!(versions[0]["via"], "external");
    // What never counts as content stays out.
    assert!(device.api_get("notes", ".obsidian/workspace.json").await.is_none());

    // Closed: the folder keeps living.
    device.stop().await;
    device.write("notes", "while-closed.md", "written while the app was closed");
    device.boot().await;
    eventually("what changed while the app was closed is there", || async {
        device.api_get("notes", "while-closed.md").await.is_some()
    })
    .await;
    // The notes folder can be moved, and is still followed afterwards.
    let moved = device.dir.path().join("Elsewhere");
    let (status, state) = device.post("/desktop/settings", json!({"local_folder": moved})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["mode"], "local");
    assert_eq!(std::fs::read_to_string(moved.join("notes/kept.md")).unwrap(), "kept, then edited outside");
    std::fs::write(moved.join("notes/after-move.md"), "after the move").unwrap();
    eventually("the moved folder is watched", || async {
        device.api_get("notes", "after-move.md").await.is_some()
    })
    .await;
    device.stop().await;
}

/// Replicas left by an account are not this device's own notes: starting
/// Local keeps them aside, as connecting another account would.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starting_local_after_an_account_keeps_its_replicas_aside() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "from the server").await;
    let mut device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    // Connected: Local is not a switch to flip under a running sync.
    let (status, body) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-already-connected");

    assert_eq!(device.post("/desktop/disconnect", json!({})).await.0, StatusCode::OK);
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["user"]["name"], "Local");
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"], json!([]));
    let kept = quarantined(&device);
    assert_eq!(kept.len(), 1, "{kept:?}");
    let aside = device.folder().join(".memex-orphaned").join(&kept[0]).join("note.md");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), "from the server");
    // The server lost nothing either.
    assert_eq!(remote.get(&brain, "note.md").await.as_deref(), Some("from the server"));
    device.stop().await;
}

/// Connecting from Local hands the brains of the device to the account:
/// new brains it owns, with every file, and the folders stay in place
/// under the name the server gave. Nothing goes to the quarantine.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connecting_from_local_hands_the_brains_to_the_account() {
    let remote = Remote::start().await;
    // The account already has a brain with the name of a local one.
    let taken = remote.brain("Notes").await;
    remote.put(&taken, "server.md", "already on the server").await;

    let mut device = local_device().await;
    new_brain(&device, "Notes").await;
    new_brain(&device, "Journal").await;
    assert_eq!(device.api_put("notes", "local.md", "written offline").await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "deep/er.md", "nested").await, StatusCode::OK);
    assert_eq!(device.api_put("journal", "day.md", "today").await, StatusCode::OK);
    // Not yet seen by the app when the connection is made.
    device.write("journal", "just-saved.md", "saved a moment ago");

    let (status, state) = device.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!((&state["mode"], &state["connected"]), (&json!("self_hosted"), &json!(true)));

    // On the server: the brain that was there, and one new brain per
    // local brain, owned by the account.
    let (_, listed) = {
        let res = remote.admin.get(remote.api("/brains")).send().await.unwrap();
        (res.status(), res.json::<Value>().await.unwrap())
    };
    let brains = listed["brains"].as_array().unwrap();
    assert_eq!(brains.len(), 3, "{listed}");
    let by_name = |name: &str, not: &str| {
        brains.iter().find(|b| b["name"] == name && b["id"] != not).cloned().unwrap_or(Value::Null)
    };
    let (notes, journal) = (by_name("Notes", &taken), by_name("Journal", ""));
    let (notes_id, notes_slug) = (notes["id"].as_str().unwrap(), notes["slug"].as_str().unwrap());
    let (journal_id, journal_slug) = (journal["id"].as_str().unwrap(), journal["slug"].as_str().unwrap());
    assert_ne!(notes_slug, "notes", "the name was taken on the server");

    converged(&remote, notes_id, notes_slug, &[&device]).await;
    converged(&remote, journal_id, journal_slug, &[&device]).await;
    converged(&remote, &taken, "notes", &[&device]).await;
    assert_eq!(remote.get(notes_id, "local.md").await.as_deref(), Some("written offline"));
    assert_eq!(remote.get(notes_id, "deep/er.md").await.as_deref(), Some("nested"));
    assert_eq!(remote.get(journal_id, "day.md").await.as_deref(), Some("today"));
    assert_eq!(remote.get(journal_id, "just-saved.md").await.as_deref(), Some("saved a moment ago"));
    // The two brains called Notes did not mix.
    assert_eq!(remote.get(&taken, "local.md").await, None);
    assert_eq!(device.read("notes", "server.md").as_deref(), Some("already on the server"));
    assert_eq!(device.read(notes_slug, "local.md").as_deref(), Some("written offline"));
    assert!(device.read("notes", "local.md").is_none());
    // Nothing was set aside, and no folder is left half-way.
    assert!(quarantined(&device).is_empty(), "{:?}", quarantined(&device));
    let leftovers: Vec<String> = std::fs::read_dir(device.folder())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    // From here on it is an ordinary connected app, restart included.
    device.stop().await;
    device.boot().await;
    assert_eq!(device.state().await["mode"], "self_hosted");
    assert_eq!(device.api_get(notes_slug, "local.md").await.as_deref(), Some("written offline"));
    remote.put(notes_id, "from-server.md", "and back").await;
    converged(&remote, notes_id, notes_slug, &[&device]).await;
    assert_eq!(device.read(notes_slug, "from-server.md").as_deref(), Some("and back"));
    device.stop().await;
}

/// An account that cannot hold the brains is refused before anything
/// moves: the device stays in Local mode with every file, the session is
/// closed, and no brain is left on the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_adoption_changes_nothing() {
    let remote = Remote::start().await;
    remote.user("member@example.test", "member", json!([])).await;
    let mut device = local_device().await;
    new_brain(&device, "One").await;
    new_brain(&device, "Two").await;
    assert_eq!(device.api_put("one", "a.md", "first").await, StatusCode::OK);
    assert_eq!(device.api_put("two", "b.md", &"x".repeat(4096)).await, StatusCode::OK);
    let server_brains = || remote.svc.store.list_brains().unwrap().len();
    let unchanged = |device: &Device| {
        assert_eq!(device.read("one", "a.md").as_deref(), Some("first"));
        assert_eq!(device.read("two", "b.md").map(|s| s.len()), Some(4096));
        assert!(quarantined(device).is_empty());
    };

    // Members may not create brains on this server.
    let (status, body) = device.connect(&remote.url, "member@example.test").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-adopt-not-allowed");
    // One brain too many.
    remote.svc.store.set_setting("allow_member_brains", "true").unwrap();
    remote.svc.store.set_setting("max_brains_per_member", "1").unwrap();
    let (status, body) = device.connect(&remote.url, "member@example.test").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-adopt-quota-brains");
    // Enough brains, not enough room.
    remote.svc.store.set_setting("max_brains_per_member", "0").unwrap();
    remote.svc.store.set_setting("max_storage_mb_per_member", "1").unwrap();
    assert_eq!(device.api_put("two", "big.bin", &"y".repeat(1024 * 1024)).await, StatusCode::OK);
    let (status, body) = device.connect(&remote.url, "member@example.test").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-adopt-quota-storage");
    // A wrong password is the server's own refusal.
    let (status, body) = device
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "password", "email": ADMIN, "password": "wrong"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let state = device.state().await;
    assert_eq!((&state["mode"], &state["connected"]), (&json!("local"), &json!(false)));
    unchanged(&device);
    assert_eq!(server_brains(), 0);
    // Still fully usable, and still Local after a restart.
    assert_eq!(device.api_put("one", "later.md", "still here").await, StatusCode::OK);
    device.stop().await;
    device.boot().await;
    assert_eq!(device.state().await["mode"], "local");
    unchanged(&device);

    // With room, the same account takes them.
    remote.svc.store.set_setting("max_storage_mb_per_member", "0").unwrap();
    let (status, body) = device.connect(&remote.url, "member@example.test").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    eventually("the brains reach the server", || async { server_brains() == 2 }).await;
    device.stop().await;
}

/// The app can stop between the moment the connection is recorded and the
/// moment the folders have changed hands: the next start finishes the
/// work, whatever was done, and does it only once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_adoption_is_finished_at_the_next_start() {
    let remote = Remote::start().await;
    let mut device = local_device().await;
    let local = new_brain(&device, "Notes").await;
    new_brain(&device, "Notes 2").await;
    assert_eq!(device.api_put("notes", "a.md", "from notes").await, StatusCode::OK);
    assert_eq!(device.api_put("notes-2", "b.md", "from notes 2").await, StatusCode::OK);
    device.stop().await;

    // What the app would have written before touching any folder, with
    // names that cross: the first brain takes the name of the second.
    let first = remote.brain("Notes 2").await;
    let second = remote.brain("Notes 3").await;
    let login = client()
        .post(remote.api("/auth/login"))
        .json(&json!({"email": ADMIN, "password": PW, "device_name": "test"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let app_data = device.dir.path().join("app-data");
    let settings_path = app_data.join("desktop.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    let second_local = {
        let data = memex_service::Service::open_with(memex_service::ServiceOptions {
            data_dir: app_data.join("data"),
            brains_dir: Some(device.folder()),
        })
        .unwrap();
        data.store.get_brain("notes-2").unwrap().unwrap().id
    };
    settings["local"] = json!(false);
    settings["connected"] = json!(true);
    settings["server_url"] = json!(remote.url);
    settings["user"] = login["user"].clone();
    settings["adopting"] = json!([
        {"local_id": local["id"], "local_slug": "notes", "remote_id": first, "remote_slug": "notes-2", "name": "Notes 2"},
        {"local_id": second_local, "local_slug": "notes-2", "remote_id": second, "remote_slug": "notes-3", "name": "Notes 3"},
    ]);
    std::fs::write(&settings_path, serde_json::to_vec(&settings).unwrap()).unwrap();
    std::fs::write(app_data.join("credentials"), login["token"].as_str().unwrap()).unwrap();

    for _ in 0..2 {
        device.boot().await;
        converged(&remote, &first, "notes-2", &[&device]).await;
        converged(&remote, &second, "notes-3", &[&device]).await;
        assert_eq!(remote.get(&first, "a.md").await.as_deref(), Some("from notes"));
        assert_eq!(remote.get(&second, "b.md").await.as_deref(), Some("from notes 2"));
        assert_eq!(remote.get(&first, "b.md").await, None);
        assert!(!device.folder().join("notes").exists());
        assert!(quarantined(&device).is_empty(), "{:?}", quarantined(&device));
        let saved: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        assert_eq!(saved["adopting"], json!([]));
        device.stop().await;
    }
}
