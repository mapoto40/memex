//! Encrypted brains over HTTP: account keys, recovery, who opens what.

use super::*;

const SECRET: &str = "zqsecretmarkerxk";
const FOLDER: &str = "zqfoldermarkerxk";

async fn encrypting_server() -> Server {
    let s = server().await;
    s.state.svc.store.set_setting("brain_encryption", "optional").unwrap();
    s.state.svc.store.set_setting("allow_member_brains", "true").unwrap();
    s
}

async fn get(s: &Server, c: &Client, path: &str) -> (StatusCode, Value) {
    let res = c.get(s.api(path)).send().await.unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

async fn post(s: &Server, c: &Client, path: &str, body: Value) -> (StatusCode, Value) {
    let res = c.post(s.api(path)).json(&body).send().await.unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

async fn login(s: &Server, email: &str, password: &str) -> Client {
    let c = client();
    let (status, _) = post(s, &c, "/auth/login", json!({"email": email, "password": password})).await;
    assert_eq!(status, StatusCode::OK);
    c
}

/// Shows and confirms the recovery key of the account; returns it.
async fn save_recovery_key(s: &Server, c: &Client) -> String {
    let (status, v) = post(s, c, "/me/recovery-key", json!({"password": PW})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let key = v["recovery_key"].as_str().unwrap().to_string();
    let res = c.post(s.api("/me/recovery-key/confirm")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    key
}

async fn encrypted_brain(s: &Server, c: &Client, name: &str) -> String {
    let (status, v) = post(s, c, "/brains", json!({"name": name, "encrypted": true})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let id = v["brain"]["id"].as_str().unwrap().to_string();
    s.put(c, &id, &format!("{FOLDER}/plan.md"), &format!("The {SECRET} plan.")).await;
    s.put(c, &id, "open.md", "Nothing here.").await;
    id
}

async fn read(s: &Server, c: &Client, brain: &str, path: &str) -> (StatusCode, String) {
    let res = c.get(s.api(&format!("/brains/{brain}/files/{path}"))).send().await.unwrap();
    (res.status(), res.text().await.unwrap())
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or_default()
}

/// A member with a key pair and a saved recovery key.
async fn member(s: &Server, admin: &Client, email: &str) -> (Client, String, String) {
    let (c, id) = s.invite(admin, email, "member", json!([])).await;
    let key = save_recovery_key(s, &c).await;
    (c, id, key)
}

fn seen_on_disk(dir: &std::path::Path, marker: &str) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().any(|entry| {
        let path = entry.path();
        if path.to_string_lossy().contains(marker) {
            return true;
        }
        if path.is_dir() {
            return seen_on_disk(&path, marker);
        }
        std::fs::read(&path).unwrap().windows(marker.len()).any(|w| w == marker.as_bytes())
    })
}

#[tokio::test]
async fn keys_come_with_the_next_sign_in_and_the_recovery_key_first() {
    let s = server().await;
    let admin = s.admin().await;
    // Not offered: the account page says nothing about encryption.
    let (_, me) = get(&s, &admin, "/me").await;
    assert!(me.get("encryption").is_none(), "{me}");
    let (status, v) = post(&s, &admin, "/brains", json!({"name": "A", "encrypted": true})).await;
    assert_eq!((status, code(&v)), (StatusCode::FORBIDDEN, "error-encryption-disabled"));

    // The operator turns it on. A session opened before has no key.
    let (status, _) = {
        let res = admin
            .patch(s.api("/admin/settings"))
            .json(&json!({"brain_encryption": "optional"}))
            .send()
            .await
            .unwrap();
        (res.status(), ())
    };
    assert_eq!(status, StatusCode::OK);
    let (_, me) = get(&s, &admin, "/me").await;
    assert_eq!(me["encryption"]["mode"], "optional");
    assert_eq!(me["encryption"]["unlocked"], false);
    let (status, v) = post(&s, &admin, "/brains", json!({"name": "A", "encrypted": true})).await;
    assert_eq!((status, code(&v)), (StatusCode::FORBIDDEN, "error-brain-locked"));

    // The next sign-in makes the key pair, silently.
    let admin = login(&s, "admin@example.test", PW).await;
    let (_, me) = get(&s, &admin, "/me").await;
    assert_eq!(me["encryption"]["unlocked"], true);
    assert_eq!(me["encryption"]["recovery_key_saved"], false);
    // No encrypted brain before the recovery key was shown and saved.
    let (status, v) = post(&s, &admin, "/brains", json!({"name": "A", "encrypted": true})).await;
    assert_eq!((status, code(&v)), (StatusCode::FORBIDDEN, "error-recovery-key-required"));
    let (status, _) = post(&s, &admin, "/me/recovery-key", json!({"password": "not-the-password"})).await;
    assert_ne!(status, StatusCode::OK);
    let key = save_recovery_key(&s, &admin).await;
    assert_eq!(key.split('-').count(), 13, "{key}");

    let brain = encrypted_brain(&s, &admin, "Plans").await;
    assert_eq!(read(&s, &admin, &brain, &format!("{FOLDER}/plan.md")).await.1, format!("The {SECRET} plan."));
    let (_, v) = get(&s, &admin, "/brains").await;
    assert_eq!(v["brains"][0]["encrypted"], true);
    assert!(v["brains"][0].get("locked").is_none());
    let (_, me) = get(&s, &admin, "/me").await;
    assert_eq!(me["encryption"]["encrypted_brains"], 1);
    // A clear brain says nothing about encryption.
    let clear = s.brain(&admin, "Clear").await;
    let (_, v) = get(&s, &admin, &format!("/brains/{clear}")).await;
    assert!(v["brain"].get("encrypted").is_none(), "{v}");
}

#[tokio::test]
async fn nobody_but_its_members_reads_an_encrypted_brain() {
    let s = encrypting_server().await;
    let admin = s.admin().await;
    let (owner, _, _) = member(&s, &admin, "owner@example.test").await;
    let (other, _, _) = member(&s, &admin, "other@example.test").await;
    let brain = encrypted_brain(&s, &owner, "Plans").await;
    let slug = "plans";

    // The administrator of a closed instance opens every clear brain.
    let clear = s.brain(&owner, "Clear").await;
    assert_eq!(get(&s, &admin, &format!("/brains/{clear}/tree")).await.0, StatusCode::OK);
    for who in [&admin, &other] {
        for id in [brain.as_str(), slug] {
            assert_eq!(get(&s, who, &format!("/brains/{id}/tree")).await.0, StatusCode::NOT_FOUND);
            assert_eq!(read(&s, who, id, "open.md").await.0, StatusCode::NOT_FOUND);
            assert_eq!(
                get(&s, who, &format!("/brains/{id}/search?q={SECRET}")).await.0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(get(&s, who, &format!("/brains/{id}/export")).await.0, StatusCode::NOT_FOUND);
            assert_eq!(get(&s, who, &format!("/sync/{id}/snapshot")).await.0, StatusCode::NOT_FOUND);
        }
        let (_, v) = get(&s, who, "/brains").await;
        assert!(v["brains"].as_array().unwrap().iter().all(|b| b["id"] != brain.as_str()));
    }
    // The audit log names the brain, not what is in it.
    let (_, log) = get(&s, &admin, "/admin/audit").await;
    assert!(!log.to_string().contains(FOLDER), "{log}");

    // A copy of the data directory holds neither names nor contents.
    for marker in [SECRET, FOLDER] {
        assert!(!seen_on_disk(s._dir.path(), marker), "{marker} is readable on disk");
    }
    assert!(seen_on_disk(s._dir.path(), "Nothing here.") || seen_on_disk(s._dir.path(), "Clear"));
}

#[tokio::test]
async fn a_password_change_keeps_the_brains_and_a_reset_needs_the_recovery_key() {
    let s = encrypting_server().await;
    let admin = s.admin().await;
    let (owner, owner_id, recovery) = member(&s, &admin, "owner@example.test").await;
    let brain = encrypted_brain(&s, &owner, "Plans").await;
    let note = format!("{FOLDER}/plan.md");

    // A wrong password opens no session.
    let (status, _) = post(
        &s,
        &client(),
        "/auth/login",
        json!({"email": "owner@example.test", "password": "wrong-password"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Changing the password wraps the same key again.
    let (status, v) =
        post(&s, &owner, "/me/password", json!({"current": PW, "new": "another-long-one"})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(read(&s, &owner, &brain, &note).await.0, StatusCode::OK);
    let owner = login(&s, "owner@example.test", "another-long-one").await;
    assert_eq!(read(&s, &owner, &brain, &note).await.0, StatusCode::OK);

    let reset_link = || async {
        let (_, v) = post(&s, &admin, &format!("/users/{owner_id}/reset-link"), json!({})).await;
        v["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string()
    };
    // The page is told what is at stake before anything is confirmed.
    let token = reset_link().await;
    let (_, v) = get(&s, &client(), &format!("/password-reset/{token}")).await;
    assert_eq!(v["encrypted_brains"], 1);
    // Without a choice nothing happens, and the link still works.
    let c = client();
    let (status, v) =
        post(&s, &c, &format!("/password-reset/{token}"), json!({"password": "third-password-x"})).await;
    assert_eq!((status, code(&v)), (StatusCode::CONFLICT, "error-recovery-key-needed"), "{v}");
    let (status, v) = post(
        &s,
        &c,
        &format!("/password-reset/{token}"),
        json!({"password": "third-password-x", "recovery_key": "AAAA-BBBB"}),
    )
    .await;
    assert_eq!(code(&v), "error-recovery-key-invalid", "{status}");
    // With the recovery key the brains come along.
    let (status, v) = post(
        &s,
        &c,
        &format!("/password-reset/{token}"),
        json!({"password": "third-password-x", "recovery_key": recovery.to_lowercase()}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(read(&s, &c, &brain, &note).await.1, format!("The {SECRET} plan."));

    // Without it, and saying so, the account lives on and the brain is lost
    // to it: listed, locked, never emptied.
    let token = reset_link().await;
    let c = client();
    let (status, v) = post(
        &s,
        &c,
        &format!("/password-reset/{token}"),
        json!({"password": "fourth-password-x", "forfeit_encrypted": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (_, v) = get(&s, &c, "/brains").await;
    assert_eq!(v["brains"][0]["locked"], "error-brain-key-lost", "{v}");
    let (status, v) = get(&s, &c, &format!("/brains/{brain}/tree")).await;
    assert_eq!((status, code(&v)), (StatusCode::FORBIDDEN, "error-brain-key-lost"));
    // The files are still there, as unreadable as before.
    assert!(s._dir.path().join("brains/plans").read_dir().unwrap().count() >= 2);
    // The owner can still delete what they can no longer read.
    let res = c.delete(s.api(&format!("/brains/{brain}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn an_ai_client_must_be_authorized_with_the_key() {
    let s = encrypting_server().await;
    let admin = s.admin().await;
    let (owner, _, _) = member(&s, &admin, "owner@example.test").await;
    let brain = encrypted_brain(&s, &owner, "Plans").await;
    let note = format!("{FOLDER}/plan.md");
    let anon = Client::new();

    let token =
        oauth_access_token(&s, &owner, json!([{"brain_id": brain, "path": FOLDER, "level": "read"}])).await;
    let res =
        anon.get(s.api(&format!("/brains/{brain}/files/{note}"))).bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), format!("The {SECRET} plan."));
    // The folder restriction holds, and its name is not stored in the clear.
    let res =
        anon.get(s.api(&format!("/brains/{brain}/files/open.md"))).bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(!seen_on_disk(s._dir.path(), FOLDER));
    // The owner still reads which folder they opened to the client.
    let (_, v) = get(&s, &owner, "/me/authorizations").await;
    assert_eq!(v["authorizations"][0]["restrictions"][0]["path"], FOLDER, "{v}");

    // A token that carries no key (authorized before the brain was
    // encrypted) is told to reconnect, over MCP too.
    let hash = memex_auth::crypto::hash_token(&token);
    s.state.svc.store.set_oauth_token_handles(&hash, b"", b"").unwrap();
    s.state.svc.close_brain(&brain);
    let res =
        anon.get(s.api(&format!("/brains/{brain}/files/{note}"))).bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value = res.json().await.unwrap();
    assert_eq!(code(&v), "error-brain-reconnect");
    let rpc = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "read_note", "arguments": {"brain": brain, "path": note}}});
    let v: Value = anon
        .post(format!("{}/mcp", s.url))
        .bearer_auth(&token)
        .json(&rpc)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["result"]["isError"], true);
    let text = v["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("error-brain-reconnect") && text.contains("connect it again"), "{text}");

    // Authorized again, it works, with nobody signed in.
    let token =
        oauth_access_token(&s, &owner, json!([{"brain_id": brain, "path": "", "level": "editor"}])).await;
    s.state.svc.close_brain(&brain);
    let v: Value = anon
        .post(format!("{}/mcp", s.url))
        .bearer_auth(&token)
        .json(&rpc)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(v["result"]["isError"], true, "{v}");
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains(SECRET));
}

#[tokio::test]
async fn a_share_waits_for_a_member_holding_the_key() {
    let s = encrypting_server().await;
    let admin = s.admin().await;
    let (owner, _, _) = member(&s, &admin, "owner@example.test").await;
    let brain = encrypted_brain(&s, &owner, "Plans").await;
    let note = format!("{FOLDER}/plan.md");
    // Someone invited straight into a folder: their account, and so their
    // key pair, does not exist when the share is made.
    let (guest, _) = s
        .invite(
            &owner,
            "guest@example.test",
            "guest",
            json!([{"brain_id": brain, "path": FOLDER, "level": "read"}]),
        )
        .await;
    assert!(!seen_on_disk(s._dir.path(), FOLDER));
    s.state.svc.close_brain(&brain);
    let (_, v) = get(&s, &guest, "/brains").await;
    assert_eq!(v["brains"][0]["locked"], "error-brain-key-pending", "{v}");
    let (status, v) = get(&s, &guest, &format!("/brains/{brain}/tree")).await;
    assert_eq!((status, code(&v)), (StatusCode::FORBIDDEN, "error-brain-key-pending"));
    // The owner comes back: any request of theirs completes the share.
    get(&s, &owner, "/brains").await;
    assert_eq!(read(&s, &guest, &brain, &note).await.1, format!("The {SECRET} plan."));
    assert_eq!(read(&s, &guest, &brain, "open.md").await.0, StatusCode::NOT_FOUND);
    // The owner sees who has the folder, by name.
    let (_, v) = get(&s, &owner, &format!("/brains/{brain}/grants")).await;
    assert!(v["grants"].as_array().unwrap().iter().any(|g| g["path"] == FOLDER), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_syncs_readable_files_of_an_encrypted_brain() {
    use memex_sync::client::SyncClient;
    use memex_sync::http::HttpTransport;
    let s = encrypting_server().await;
    let admin = s.admin().await;
    let (owner, _, _) = member(&s, &admin, "owner@example.test").await;
    let brain = encrypted_brain(&s, &owner, "Plans").await;
    let (_, v) = post(
        &s,
        &client(),
        "/auth/login",
        json!({"email": "owner@example.test", "password": PW, "device_name": "laptop"}),
    )
    .await;
    let token = v["token"].as_str().unwrap().to_string();
    let dir = tempfile::tempdir().unwrap();
    let (url, id, root) = (s.url.clone(), brain.clone(), dir.path().to_path_buf());
    let note = format!("{FOLDER}/plan.md");
    let local_note = dir.path().join("local").join(&note);
    tokio::task::spawn_blocking(move || {
        let t = HttpTransport::new(&url, &id, &token).unwrap();
        let mut c = SyncClient::new(t, &root.join("local"), &root.join("state.json")).unwrap();
        c.device_id = "laptop-1".into();
        let first = c.sync_once().unwrap();
        assert_eq!(first.downloaded.len(), 2);
        std::fs::write(root.join("local/from-laptop.md"), "written on the laptop").unwrap();
        assert_eq!(c.sync_once().unwrap().uploaded, vec!["from-laptop.md"]);
    })
    .await
    .unwrap();
    // The device holds a readable copy; the server does not.
    assert_eq!(std::fs::read_to_string(local_note).unwrap(), format!("The {SECRET} plan."));
    assert_eq!(read(&s, &owner, &brain, "from-laptop.md").await.1, "written on the laptop");
    assert!(!seen_on_disk(s._dir.path(), "written on the laptop"));
    assert!(!seen_on_disk(s._dir.path(), "from-laptop"));
}

#[tokio::test]
async fn an_owner_encrypts_a_brain_and_its_ai_client_must_reconnect() {
    let s = encrypting_server().await;
    let admin = s.admin().await;
    let (owner, _, _) = member(&s, &admin, "owner@example.test").await;
    let brain = s.brain(&owner, "Plans").await;
    let note = format!("{FOLDER}/plan.md");
    s.put(&owner, &brain, &note, &format!("The {SECRET} plan.")).await;
    let token =
        oauth_access_token(&s, &owner, json!([{"brain_id": brain, "path": FOLDER, "level": "read"}])).await;
    let anon = Client::new();
    let via_ai = || anon.get(s.api(&format!("/brains/{brain}/files/{note}"))).bearer_auth(&token).send();
    assert_eq!(via_ai().await.unwrap().status(), StatusCode::OK);
    // While clear, the administrator of this closed instance reads it.
    assert_eq!(read(&s, &admin, &brain, &note).await.0, StatusCode::OK);

    // Only its owner converts it, and not through an AI client.
    let (status, _) = post(&s, &admin, &format!("/brains/{brain}/encrypt"), json!({})).await;
    assert_ne!(status, StatusCode::OK);
    let res = anon.post(s.api(&format!("/brains/{brain}/encrypt"))).bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let (status, v) = post(&s, &owner, &format!("/brains/{brain}/encrypt"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{v}");

    assert_eq!(read(&s, &owner, &brain, &note).await.1, format!("The {SECRET} plan."));
    assert_eq!(read(&s, &admin, &brain, &note).await.0, StatusCode::NOT_FOUND);
    for marker in [SECRET, FOLDER] {
        assert!(!seen_on_disk(s._dir.path(), marker), "{marker} is readable on disk");
    }
    // The connection made before carries no key: it says what to do.
    let res = via_ai().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value = res.json().await.unwrap();
    assert_eq!(code(&v), "error-brain-reconnect");
    // Connected again, it reads the folder it was given, and only that.
    let token =
        oauth_access_token(&s, &owner, json!([{"brain_id": brain, "path": FOLDER, "level": "read"}])).await;
    let res =
        anon.get(s.api(&format!("/brains/{brain}/files/{note}"))).bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), format!("The {SECRET} plan."));
}
