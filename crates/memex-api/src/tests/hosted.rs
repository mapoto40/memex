//! Hosted mode: open registration, quotas, privacy between strangers,
//! sharing by e-mail, and leaving.

use super::*;
use axum::routing::post;
use std::sync::Mutex;
use std::time::Duration;

/// Stands in for the e-mail provider and keeps what it was asked to send.
#[derive(Clone, Default)]
struct Mailbox(Arc<Mutex<Vec<Value>>>);

impl Mailbox {
    async fn serve(&self) -> String {
        let sink = self.0.clone();
        serve_router(Router::new().route(
            "/emails",
            post(move |axum::Json(mail): axum::Json<Value>| {
                let sink = sink.clone();
                async move {
                    sink.lock().unwrap().push(mail);
                    axum::Json(json!({"id": "sent"}))
                }
            }),
        ))
        .await
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// Text of the next message for `to` after the first `seen` messages.
    /// Messages leave in the background, so this waits for it.
    async fn next(&self, seen: usize, to: &str) -> String {
        for _ in 0..200 {
            let found = self.0.lock().unwrap().iter().skip(seen).find(|m| m["to"][0] == to).cloned();
            if let Some(mail) = found {
                return mail["text"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no message for {to}: {:?}", self.0.lock().unwrap());
    }

    /// Lets background sends finish, then tells how many messages exist.
    async fn settled(&self) -> usize {
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.count()
    }
}

/// The token at the end of the link `…/<page>/<token>` found in a message.
fn token_in(text: &str, page: &str) -> String {
    let marker = format!("/{page}/");
    let start = text.find(&marker).unwrap_or_else(|| panic!("no {page} link in: {text}")) + marker.len();
    text[start..].chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect()
}

async fn patch_settings(s: &Server, admin: &Client, body: Value) -> reqwest::Response {
    admin.patch(s.api("/admin/settings")).json(&body).send().await.unwrap()
}

/// An instance that anyone can join, with its administrator and mailbox.
async fn open_instance() -> (Server, Client, Mailbox) {
    let s = server().await;
    let admin = s.admin().await;
    let mailbox = Mailbox::default();
    let api_base = mailbox.serve().await;
    let res = admin
        .post(s.api("/admin/notify/channels"))
        .json(&json!({
            "kind": "resend", "name": "Mail",
            "config": {"api_key": "re_test", "from": "Memex <memex@example.test>", "api_base": api_base},
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let res = patch_settings(&s, &admin, json!({"registration": "open"})).await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    (s, admin, mailbox)
}

async fn register(s: &Server, body: Value) -> reqwest::Response {
    client().post(s.api("/auth/register")).json(&body).send().await.unwrap()
}

async fn login(s: &Server, email: &str, password: &str) -> (Client, reqwest::Response) {
    let c = client();
    let res = c
        .post(s.api("/auth/login"))
        .json(&json!({"email": email, "password": password}))
        .send()
        .await
        .unwrap();
    (c, res)
}

/// Signs up, opens the confirmation link and signs in.
async fn join(s: &Server, mailbox: &Mailbox, email: &str) -> Client {
    let seen = mailbox.count();
    let name = email.split('@').next().unwrap();
    let res = register(s, json!({"email": email, "name": name, "password": PW})).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED, "{}", res.text().await.unwrap());
    let token = token_in(&mailbox.next(seen, email).await, "verify-email");
    let res = client().post(s.api(&format!("/auth/verify/{token}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let (c, res) = login(s, email, PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    c
}

async fn code_of(res: reqwest::Response) -> String {
    let v: Value = res.json().await.unwrap();
    v["error"]["code"].as_str().unwrap_or_default().to_string()
}

async fn brain_names(s: &Server, c: &Client) -> Vec<String> {
    let v: Value = c.get(s.api("/brains")).send().await.unwrap().json().await.unwrap();
    v["brains"].as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap().to_string()).collect()
}

async fn share(
    s: &Server,
    c: &Client,
    brain: &str,
    path: &str,
    email: &str,
    level: &str,
) -> reqwest::Response {
    c.put(s.api(&format!("/brains/{brain}/grants")))
        .json(&json!({"path": path, "email": email, "level": level}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn registration_is_closed_until_an_administrator_opens_it() {
    let s = server().await;
    let admin = s.admin().await;
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert!(status.get("registration").is_none(), "{status}");
    assert_eq!(status["repository_url"], memex_core::REPOSITORY_URL);
    let body = json!({"email": "zoe@example.test", "name": "Zoe", "password": PW});
    let res = register(&s, body.clone()).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-registration-closed");

    // Nobody could confirm their address without a way to send e-mail.
    let res = patch_settings(&s, &admin, json!({"registration": "open"})).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-registration-no-email");
    let v: Value = admin.get(s.api("/admin/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!((v["registration"].as_str(), v["email_channel"].as_bool()), (Some("closed"), Some(false)));
    assert_eq!(v["allow_member_brains"], false, "a self-hosted instance keeps its defaults");

    // Open, then the channel goes away: sign-ups stop instead of creating
    // accounts that could never be confirmed.
    s.state.svc.store.set_setting("registration", "open").unwrap();
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert!(status.get("registration").is_none(), "{status}");
    let res = register(&s, body).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-registration-no-email");
    assert!(s.state.svc.store.get_user_by_email("zoe@example.test").unwrap().is_none());
}

#[tokio::test]
async fn signing_up_takes_a_confirmed_address() {
    let (s, admin, mailbox) = open_instance().await;
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(status["registration"], true);
    let v: Value = admin.get(s.api("/admin/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["allow_member_brains"], true, "opening lets members own brains");

    let body = json!({"email": "Zoe@Example.test", "name": "Zoe", "password": PW, "locale": "fr"});
    let res = register(&s, body.clone()).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert!(res.headers().get("set-cookie").is_none(), "signing up signs nobody in");
    let first = token_in(&mailbox.next(0, "zoe@example.test").await, "verify-email");

    // The password alone does not open the account, and only the right
    // password is told why.
    let (_, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-email-unverified");
    let (_, res) = login(&s, "zoe@example.test", "not-the-password").await;
    assert_eq!(code_of(res).await, "error-credentials");

    // "Send the link again": a new link, and the earlier one is dead.
    let seen = mailbox.count();
    let resend = |email: &str| {
        let req = client().post(s.api("/auth/verify/resend")).json(&json!({"email": email}));
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(resend("zoe@example.test").await, StatusCode::NO_CONTENT);
    let second = token_in(&mailbox.next(seen, "zoe@example.test").await, "verify-email");
    assert_ne!(first, second);
    let verify = |token: String| {
        let req = client().post(s.api(&format!("/auth/verify/{token}")));
        async move { req.send().await.unwrap() }
    };
    assert_eq!(verify(first).await.status(), StatusCode::NOT_FOUND);
    // The same answer for an address nobody signed up with, and no message.
    let seen = mailbox.count();
    assert_eq!(resend("nobody@example.test").await, StatusCode::NO_CONTENT);
    assert_eq!(mailbox.settled().await, seen);
    // A mailbox cannot be flooded.
    assert_eq!(resend("zoe@example.test").await, StatusCode::NO_CONTENT);
    let third = token_in(&mailbox.next(seen, "zoe@example.test").await, "verify-email");
    assert_eq!(resend("zoe@example.test").await, StatusCode::NO_CONTENT);
    assert_eq!(resend("zoe@example.test").await, StatusCode::TOO_MANY_REQUESTS);
    let _ = (second, third);
    let seen = mailbox.settled().await;
    let last = {
        let all = mailbox.0.lock().unwrap();
        token_in(all[seen - 1]["text"].as_str().unwrap(), "verify-email")
    };

    let res = verify(last.clone()).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("set-cookie").is_none(), "the link signs nobody in");
    assert_eq!(verify(last).await.status(), StatusCode::NOT_FOUND, "a link works once");
    let (zoe, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!((me["user"]["role"].as_str(), me["user"]["locale"].as_str()), (Some("member"), Some("fr")));
    assert_eq!(me["can_create_brain"], true);

    // Signing up again with that address answers the same and changes
    // nothing; only the address itself is told.
    let seen = mailbox.count();
    let again = json!({"email": "zoe@example.test", "name": "Mallory", "password": "another-password"});
    assert_eq!(register(&s, again).await.status(), StatusCode::ACCEPTED);
    let told = mailbox.next(seen, "zoe@example.test").await;
    assert!(told.contains("/login") && !told.contains("/verify-email/"), "{told}");
    let (_, res) = login(&s, "zoe@example.test", "another-password").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let (_, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);

    // A program that fills in the hidden field gets the usual answer and
    // no account.
    let seen = mailbox.count();
    let bot =
        json!({"email": "bot@example.test", "name": "Bot", "password": PW, "website": "https://spam.test"});
    assert_eq!(register(&s, bot).await.status(), StatusCode::ACCEPTED);
    assert_eq!(mailbox.settled().await, seen);
    assert!(s.state.svc.store.get_user_by_email("bot@example.test").unwrap().is_none());

    // The administrator sees who has not confirmed yet.
    assert_eq!(
        register(&s, json!({"email": "late@example.test", "name": "Late", "password": PW})).await.status(),
        StatusCode::ACCEPTED
    );
    let users: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    let verified = |email: &str| {
        users["users"].as_array().unwrap().iter().find(|u| u["email"] == email).unwrap()["verified"].clone()
    };
    assert_eq!((verified("zoe@example.test"), verified("late@example.test")), (json!(true), json!(false)));
}

#[tokio::test]
async fn sign_ups_honour_the_terms_and_the_account_cap() {
    let (s, admin, mailbox) = open_instance().await;
    let res = patch_settings(&s, &admin, json!({"terms_url": "javascript:alert(1)"})).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = patch_settings(
        &s,
        &admin,
        json!({"terms_url": "https://example.test/terms", "privacy_url": "https://example.test/privacy"}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(status["terms_url"], "https://example.test/terms");
    assert_eq!(status["privacy_url"], "https://example.test/privacy");

    let body = json!({"email": "zoe@example.test", "name": "Zoe", "password": PW});
    let res = register(&s, body.clone()).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code_of(res).await, "error-terms-required");
    let mut accepted = body.clone();
    accepted["accept_terms"] = json!(true);
    assert_eq!(register(&s, accepted).await.status(), StatusCode::ACCEPTED);
    mailbox.next(0, "zoe@example.test").await;

    // Two accounts exist (the administrator and Zoe): the instance is full.
    assert_eq!(patch_settings(&s, &admin, json!({"max_accounts": 2})).await.status(), StatusCode::OK);
    let res = register(
        &s,
        json!({"email": "yan@example.test", "name": "Yan", "password": PW, "accept_terms": true}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-registration-full");
    assert_eq!(
        patch_settings(&s, &admin, json!({"max_accounts": -1})).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn quotas_are_enforced_over_http() {
    let (s, admin, mailbox) = open_instance().await;
    let res =
        patch_settings(&s, &admin, json!({"max_brains_per_member": 1, "max_storage_mb_per_member": 1})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let mine = s.brain(&zoe, "Notes").await;

    let res = zoe.post(s.api("/brains")).json(&json!({"name": "Second"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-quota-brains");

    let put = |c: &Client, brain: &str, path: &str, size: usize| {
        let req = c.put(s.api(&format!("/brains/{brain}/files/{path}"))).body("x".repeat(size));
        async move { req.send().await.unwrap() }
    };
    assert_eq!(put(&zoe, &mine, "big.md", 700 * 1024).await.status(), StatusCode::OK);
    let res = put(&zoe, &mine, "more.md", 400 * 1024).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(code_of(res).await, "error-quota-storage");
    assert_eq!(tree_paths(&s, &zoe, &mine).await, vec!["big.md"], "nothing was written");

    let v: Value = zoe.get(s.api("/me/usage")).send().await.unwrap().json().await.unwrap();
    let usage = &v["usage"];
    assert_eq!((usage["brains"].as_i64(), usage["max_brains"].as_i64()), (Some(1), Some(1)));
    assert_eq!(usage["storage_bytes"], 700 * 1024);
    assert_eq!(usage["max_storage_bytes"], 1024 * 1024);
    assert_eq!(usage["owned"][0]["name"], "Notes");

    // Making room is always possible, and then the write goes through.
    assert_eq!(put(&zoe, &mine, "big.md", 10).await.status(), StatusCode::OK);
    assert_eq!(put(&zoe, &mine, "more.md", 400 * 1024).await.status(), StatusCode::OK);

    // Administrators are not limited.
    let a = s.brain(&admin, "One").await;
    s.brain(&admin, "Two").await;
    assert_eq!(put(&admin, &a, "huge.md", 2 * 1024 * 1024).await.status(), StatusCode::OK);
    let v: Value = admin.get(s.api("/me/usage")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (v["usage"]["max_brains"].as_i64(), v["usage"]["max_storage_bytes"].as_i64()),
        (Some(0), Some(0))
    );
}

#[tokio::test]
async fn strangers_cannot_find_each_other() {
    let (s, admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let yan_id = s.state.svc.store.get_user_by_email("yan@example.test").unwrap().unwrap().0.id;
    let brain = s.brain(&zoe, "Notes").await;
    s.brain(&yan, "Notes").await;

    // No directory: a member sees their own line and nothing else.
    let v: Value = zoe.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["directory"], false);
    let listed: Vec<&str> =
        v["users"].as_array().unwrap().iter().map(|u| u["email"].as_str().unwrap()).collect();
    assert_eq!(listed, vec!["zoe@example.test"]);
    let v: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!((v["directory"].as_bool(), v["users"].as_array().unwrap().len()), (Some(true), 3));

    // What administrators read stays theirs.
    for path in ["/admin/audit", "/admin/settings", "/admin/notify/channels"] {
        let status = zoe.get(s.api(path)).send().await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let guest = admin
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "email": "guest@example.test"}))
        .send()
        .await
        .unwrap();
    assert_eq!(guest.status(), StatusCode::OK);
    let v: Value = zoe.get(s.api("/invitations")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["invitations"], json!([]), "invitations sent by others are theirs");
    // Each sees their own brain only, and its address says nothing about
    // the other one of the same name.
    assert_eq!(brain_names(&s, &zoe).await, vec!["Notes"]);
    let v: Value = yan.get(s.api("/brains")).send().await.unwrap().json().await.unwrap();
    let slug = v["brains"][0]["slug"].as_str().unwrap();
    assert!(slug.starts_with("notes-") && slug.len() > "notes-".len(), "{slug}");
    assert_eq!(
        zoe.get(s.api(&format!("/brains/{slug}"))).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // An account id is not a way in: it only names someone already there.
    let res = zoe
        .put(s.api(&format!("/brains/{brain}/grants")))
        .json(&json!({"path": "", "user_id": yan_id, "level": "read"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(brain_names(&s, &yan).await, vec!["Notes"]);

    // Members invite guests into a folder, not members past the sign-up.
    let invite = |role: &str| {
        let grants = json!([{"brain_id": brain, "path": "", "level": "read"}]);
        let req = zoe.post(s.api("/invitations")).json(&json!({"role": role, "grants": grants}));
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(invite("member").await, StatusCode::FORBIDDEN);
    assert_eq!(invite("guest").await, StatusCode::OK);

    // Taking an address that has an account answers like any other
    // change: the new address must open its link first.
    let change = |email: &str| {
        let req = zoe.patch(s.api("/me")).json(&json!({"email": email, "current_password": PW}));
        async move { req.send().await.unwrap() }
    };
    let seen = mailbox.settled().await;
    let res = change("yan@example.test").await;
    assert_eq!(res.status(), StatusCode::OK);
    let taken: Value = res.json().await.unwrap();
    assert_eq!(taken["pending_email"], "yan@example.test");
    assert_eq!(taken["user"]["email"], "zoe@example.test");
    assert_eq!(mailbox.settled().await, seen, "the owner of the address is not bothered");

    let res = change("zoe.new@example.test").await;
    let free: Value = res.json().await.unwrap();
    assert_eq!(free["pending_email"], "zoe.new@example.test");
    assert_eq!(free["user"]["email"], "zoe@example.test");
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["pending_email"], "zoe.new@example.test");
    let token = token_in(&mailbox.next(seen, "zoe.new@example.test").await, "verify-email");
    let res = client().post(s.api(&format!("/auth/verify/{token}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["user"]["email"], "zoe.new@example.test");
    assert!(me["pending_email"].is_null());
    // Without the password, nothing is asked at all.
    let res = zoe.patch(s.api("/me")).json(&json!({"email": "other@example.test"})).send().await.unwrap();
    assert!(res.status().is_client_error());
}

#[tokio::test]
async fn a_closed_instance_keeps_its_directory() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let (lin, _) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let (_, sam_id) = s.invite(&admin, "sam@example.test", "member", json!([])).await;
    let v: Value = lin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!((v["directory"].as_bool(), v["users"].as_array().unwrap().len()), (Some(true), 3));
    // Sharing by account, as before, and by address when it has an account.
    let res = admin
        .put(s.api(&format!("/brains/{b}/grants")))
        .json(&json!({"path": "", "user_id": sam_id, "level": "read"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        share(&s, &admin, &b, "", "lin@example.test", "editor").await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(brain_names(&s, &lin).await, vec!["Agence"]);
    // Nobody can sign up here, so there is nothing to wait for.
    assert_eq!(
        share(&s, &admin, &b, "", "nobody@example.test", "read").await.status(),
        StatusCode::NOT_FOUND
    );
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/shares"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["shares"], json!([]));
}

#[tokio::test]
async fn a_folder_is_shared_by_typing_an_address() {
    let (s, admin, mailbox) = open_instance().await;
    let res =
        patch_settings(&s, &admin, json!({"max_brains_per_member": 1, "max_storage_mb_per_member": 1})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let clients = s.brain(&zoe, "Clients").await;
    s.put(&zoe, &clients, "acme/brief.md", "brief").await;
    s.put(&zoe, &clients, "private.md", "private").await;

    // An address with an account: the brain appears for that person, who
    // is told by the usual message.
    let seen = mailbox.count();
    let with_account = share(&s, &zoe, &clients, "", "Yan@Example.test", "editor").await;
    assert_eq!(with_account.status(), StatusCode::NO_CONTENT);
    assert_eq!(brain_names(&s, &yan).await, vec!["Clients"]);
    let told = mailbox.next(seen, "yan@example.test").await;
    assert!(told.contains("Clients") && !told.contains("/signup"), "{told}");

    // An address without one: the same answer; the share waits and the
    // address is invited to sign up.
    let seen = mailbox.count();
    let without = share(&s, &zoe, &clients, "acme", "Kim@Example.test", "read").await;
    assert_eq!(without.status(), StatusCode::NO_CONTENT);
    assert_eq!(without.headers().len(), with_account.headers().len(), "no telling header");
    let invitation = mailbox.next(seen, "kim@example.test").await;
    assert!(invitation.contains("/signup?email=kim%40example.test"), "{invitation}");
    assert!(invitation.contains("Clients"), "{invitation}");

    // The owner sees who was invited and who is waiting; a collaborator
    // sees neither.
    let shares = |c: &Client| {
        let req = c.get(s.api(&format!("/brains/{clients}/shares")));
        async move { req.send().await.unwrap() }
    };
    let v: Value = shares(&zoe).await.json().await.unwrap();
    let waiting = v["shares"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{v}");
    assert_eq!(
        (waiting[0]["email"].as_str(), waiting[0]["path"].as_str(), waiting[0]["level"].as_str()),
        (Some("kim@example.test"), Some("acme"), Some("read"))
    );
    let lifetime = waiting[0]["expires_at"].as_i64().unwrap() - waiting[0]["created_at"].as_i64().unwrap();
    assert_eq!(lifetime, memex_service::PENDING_SHARE_TTL);
    let v: Value = shares(&yan).await.json().await.unwrap();
    assert_eq!(v["shares"], json!([]));
    let v: Value =
        yan.get(s.api(&format!("/brains/{clients}/grants"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["grants"], json!([]));
    let v: Value =
        zoe.get(s.api(&format!("/brains/{clients}/grants"))).send().await.unwrap().json().await.unwrap();
    assert!(v.to_string().contains("yan@example.test"), "{v}");
    // Only the owner shares, and only as reader or editor.
    assert_eq!(
        share(&s, &yan, &clients, "", "ally@example.test", "read").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        share(&s, &zoe, &clients, "", "ally@example.test", "owner").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        share(&s, &zoe, &clients, "", "not an address", "read").await.status(),
        StatusCode::BAD_REQUEST
    );

    // A second share that is then cancelled never applies.
    assert_eq!(
        share(&s, &zoe, &clients, "", "kim@example.test", "editor").await.status(),
        StatusCode::NO_CONTENT
    );
    let v: Value = shares(&zoe).await.json().await.unwrap();
    let whole =
        v["shares"].as_array().unwrap().iter().find(|w| w["path"] == "").unwrap()["id"].as_str().unwrap();
    let cancel = |c: &Client, id: &str| {
        let req = c.delete(s.api(&format!("/brains/{clients}/shares/{id}")));
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(cancel(&yan, whole).await, StatusCode::NOT_FOUND);
    assert_eq!(cancel(&zoe, whole).await, StatusCode::NO_CONTENT);

    // Kim signs up with that address and confirms it: the folder is there.
    let kim = join(&s, &mailbox, "kim@example.test").await;
    assert_eq!(brain_names(&s, &kim).await, vec!["Clients"]);
    assert_eq!(tree_paths(&s, &kim, &clients).await, vec!["acme", "acme/brief.md"]);
    let res =
        kim.put(s.api(&format!("/brains/{clients}/files/acme/brief.md"))).body("x").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "a reader");
    let v: Value = shares(&zoe).await.json().await.unwrap();
    assert_eq!(v["shares"], json!([]), "nothing waits any more");

    // A shared brain weighs on its owner only. Yan owns nothing, still has
    // room for a brain of his own, and what he writes into Clients counts
    // for Zoe.
    let usage = |c: &Client| {
        let req = c.get(s.api("/me/usage"));
        async move { req.send().await.unwrap().json::<Value>().await.unwrap()["usage"].clone() }
    };
    assert_eq!(usage(&yan).await["brains"], 0);
    let res = yan
        .put(s.api(&format!("/brains/{clients}/files/from-yan.md")))
        .body("y".repeat(600 * 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(usage(&yan).await["storage_bytes"], 0);
    assert!(usage(&zoe).await["storage_bytes"].as_i64().unwrap() >= 600 * 1024);
    let res = yan
        .put(s.api(&format!("/brains/{clients}/files/more.md")))
        .body("y".repeat(600 * 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(code_of(res).await, "error-quota-storage");
    s.brain(&yan, "Mine").await;
    s.put(&yan, &s.brain_id(&yan, "Mine").await, "note.md", &"z".repeat(600 * 1024)).await;
}

#[tokio::test]
async fn a_share_waits_only_for_the_address_it_names() {
    let (s, _admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let clients = s.brain(&zoe, "Clients").await;
    assert_eq!(
        share(&s, &zoe, &clients, "", "kim@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );

    // Someone signs up with the address but never opens the link: they
    // have not shown that they read it, and get nothing.
    let seen = mailbox.count();
    let body = json!({"email": "kim@example.test", "name": "Not Kim", "password": PW});
    assert_eq!(register(&s, body).await.status(), StatusCode::ACCEPTED);
    mailbox.next(seen, "kim@example.test").await;
    let (_, res) = login(&s, "kim@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value =
        zoe.get(s.api(&format!("/brains/{clients}/shares"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["shares"].as_array().unwrap().len(), 1, "still waiting");

    // Sharing is limited per person: each call may send a message.
    let mut refused = 0;
    for i in 0..40 {
        let res = share(&s, &zoe, &clients, "", &format!("p{i}@example.test"), "read").await;
        refused += usize::from(res.status() == StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(refused > 0);
}

#[tokio::test]
async fn leaving_takes_an_archive_and_trashes_the_brains() {
    let (s, admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let notes = s.brain(&zoe, "Notes").await;
    s.put(&zoe, &notes, "plans/2027.md", "next year").await;
    s.put(&zoe, &notes, "shared/readme.md", "hello").await;
    assert_eq!(
        share(&s, &zoe, &notes, "shared", "yan@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );

    let export = |c: &Client| {
        let req = c.get(s.api(&format!("/brains/{notes}/export")));
        async move { req.send().await.unwrap() }
    };
    let res = export(&zoe).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "application/gzip");
    let disposition = res.headers()["content-disposition"].to_str().unwrap().to_string();
    assert!(disposition.starts_with("attachment; filename=\"notes-") && disposition.ends_with(".tar.gz\""));
    let files = |bytes: Vec<u8>| -> Vec<(String, String)> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
        let mut files: Vec<(String, String)> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let path = entry.path().unwrap().to_string_lossy().into_owned();
                let mut text = String::new();
                std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
                (path.split_once('/').unwrap().1.to_string(), text)
            })
            .collect();
        files.sort();
        files
    };
    assert_eq!(
        files(res.bytes().await.unwrap().to_vec()),
        vec![("plans/2027.md".into(), "next year".into()), ("shared/readme.md".into(), "hello".into())]
    );
    // An archive holds what its reader may read, and nothing for others.
    assert_eq!(
        files(export(&yan).await.bytes().await.unwrap().to_vec()),
        vec![("shared/readme.md".into(), "hello".into())]
    );
    assert_eq!(export(&admin).await.status(), StatusCode::OK, "the operator can read every brain");
    assert_eq!(export(&client()).await.status(), StatusCode::UNAUTHORIZED);

    // Leaving: the password, then the brains they created go to the trash
    // and nobody keeps a way in.
    let res = zoe.delete(s.api("/me")).json(&json!({"password": "wrong-password"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(brain_names(&s, &zoe).await, vec!["Notes"], "a refusal removes nothing");
    let res = zoe.delete(s.api("/me")).json(&json!({"password": PW})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(zoe.get(s.api("/me")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert!(brain_names(&s, &yan).await.is_empty());
    assert!(brain_names(&s, &admin).await.is_empty());
    let trash: Vec<_> = std::fs::read_dir(s.state.svc.data_dir().join("trash"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(trash.len(), 1);
    assert_eq!(std::fs::read_to_string(trash[0].join("files/plans/2027.md")).unwrap(), "next year");
    // The address is free again.
    let res = register(&s, json!({"email": "zoe@example.test", "name": "Zoe", "password": PW})).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn quotas_hold_for_an_ai_client() {
    let (s, admin, mailbox) = open_instance().await;
    let res =
        patch_settings(&s, &admin, json!({"max_brains_per_member": 1, "max_storage_mb_per_member": 1})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let token = oauth_access_token_with(&s, &zoe, json!([]), true).await;
    let anon = Client::new();
    let tool = |name: &str, args: Value| {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args},
        });
        let req = anon.post(format!("{}/mcp", s.url)).bearer_auth(&token).json(&body);
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };

    let v = tool("create_brain", json!({"name": "Research"})).await;
    assert_ne!(v["result"]["isError"], true, "{v}");
    let v = tool("create_brain", json!({"name": "Second"})).await;
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert_eq!(brain_names(&s, &zoe).await, vec!["Research"]);

    let research = s.brain_id(&zoe, "Research").await;
    let write = |path: &str, size: usize| {
        tool("write_note", json!({"brain": research, "path": path, "content": "x".repeat(size)}))
    };
    assert_ne!(write("a.md", 700 * 1024).await["result"]["isError"], true);
    let v = write("b.md", 400 * 1024).await;
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert_eq!(tree_paths(&s, &zoe, &research).await, vec!["a.md"]);
}
