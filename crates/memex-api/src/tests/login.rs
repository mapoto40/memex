//! Limits on failed sign-ins: per client address and per account.

use super::*;

/// A server behind a proxy, so that a test chooses the address it calls from.
async fn proxied() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let key = accounts::create_admin_key(&svc.store).unwrap();
    let state = AppState::new(svc, ApiOptions { trusted_proxy: true, ..Default::default() });
    let url = serve_router(app(state.clone())).await;
    state.set_public_url(&url);
    Server { _dir: dir, url, state, key }
}

const ADMIN: &str = "admin@example.test";
const WRONG: &str = "not-the-password";

/// Tries to sign in from `address`; returns the status and the answer.
async fn sign_in(s: &Server, address: &str, email: &str, password: &str) -> (StatusCode, Value) {
    let res = Client::new()
        .post(s.api("/auth/login"))
        .header("x-forwarded-for", address)
        .json(&json!({"email": email, "password": password}))
        .send()
        .await
        .unwrap();
    let status = res.status();
    // The session it may carry is of no use to these tests.
    let mut body: Value = res.json().await.unwrap_or_default();
    if status == StatusCode::OK {
        body = json!({});
    }
    (status, body)
}

async fn set(s: &Server, admin: &Client, settings: Value) {
    let res = admin.patch(s.api("/admin/settings")).json(&settings).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
}

#[tokio::test]
async fn the_limits_are_settings_with_the_former_values_as_defaults() {
    let s = proxied().await;
    let admin = s.admin().await;
    let v: Value = admin.get(s.api("/admin/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["login_attempts"], 10);
    assert_eq!(v["login_account_attempts"], 10);
    assert_eq!(v["login_window_minutes"], 5);

    // None can be turned off or made absurd, and a refusal changes nothing.
    for bad in [
        json!({"login_attempts": 0}),
        json!({"login_account_attempts": -1}),
        json!({"login_window_minutes": 0}),
        json!({"login_window_minutes": 1441}),
        json!({"login_attempts": 100_001}),
    ] {
        let res = admin.patch(s.api("/admin/settings")).json(&bad).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(crate::admin::login_limits(&s.state.svc.store).attempts, 10);

    let res = admin
        .patch(s.api("/admin/settings"))
        .json(&json!({"login_attempts": 200, "login_window_minutes": 15}))
        .send()
        .await
        .unwrap();
    let v: Value = res.json().await.unwrap();
    assert_eq!(v["login_attempts"], 200);
    assert_eq!(v["login_account_attempts"], 10, "left as it was");
    assert_eq!(v["login_window_minutes"], 15);
    // A value that got into the database some other way counts as not set.
    s.state.svc.store.set_setting("login_attempts", "0").unwrap();
    assert_eq!(crate::admin::login_limits(&s.state.svc.store).attempts, 10);
}

#[tokio::test]
async fn only_failed_sign_ins_count_against_an_address() {
    let s = proxied().await;
    let admin = s.admin().await;
    set(&s, &admin, json!({"login_attempts": 3})).await;
    let office = "198.51.100.7";

    // Many people behind one address sign in: none of it is held against it.
    for _ in 0..8 {
        assert_eq!(sign_in(&s, office, ADMIN, PW).await.0, StatusCode::OK);
    }
    // Failures are: the configured three, then the address waits.
    for i in 0..3 {
        let (status, _) = sign_in(&s, office, &format!("nobody{i}@example.test"), WRONG).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "failure {i}");
    }
    let (status, body) = sign_in(&s, office, "nobody9@example.test", WRONG).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "error-rate-limited");
    // Whatever the password, for the time being.
    assert_eq!(sign_in(&s, office, ADMIN, PW).await.0, StatusCode::TOO_MANY_REQUESTS);
    // Refused attempts are not failures: the count does not grow with them.
    // Another address is not concerned.
    assert_eq!(sign_in(&s, "198.51.100.8", ADMIN, PW).await.0, StatusCode::OK);

    // A wider limit applies at once, to the failures already counted.
    set(&s, &admin, json!({"login_attempts": 5})).await;
    assert_eq!(sign_in(&s, office, ADMIN, PW).await.0, StatusCode::OK);
    assert_eq!(sign_in(&s, office, "nobody@example.test", WRONG).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in(&s, office, "nobody@example.test", WRONG).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in(&s, office, "nobody@example.test", WRONG).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn an_account_accepts_a_few_failures_whatever_the_addresses() {
    let s = proxied().await;
    let admin = s.admin().await;
    // A very wide limit per address must not help guess one password.
    set(&s, &admin, json!({"login_attempts": 100_000, "login_account_attempts": 3})).await;
    // The owner signs in from home.
    let home = "203.0.113.5";
    assert_eq!(sign_in(&s, home, ADMIN, PW).await.0, StatusCode::OK);

    // Guesses from many addresses: three in all.
    for i in 0..3 {
        let (status, _) = sign_in(&s, &format!("198.51.100.{i}"), ADMIN, WRONG).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "guess {i}");
    }
    assert_eq!(sign_in(&s, "198.51.100.50", ADMIN, WRONG).await.0, StatusCode::TOO_MANY_REQUESTS);
    // Even the right password, from an address the account never used…
    assert_eq!(sign_in(&s, "198.51.100.51", ADMIN, PW).await.0, StatusCode::TOO_MANY_REQUESTS);
    // …and one address is not held back for it: other accounts sign in there.
    let (status, _) = sign_in(&s, "198.51.100.50", "nobody@example.test", WRONG).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The owner is not kept out of where they sign in from.
    assert_eq!(sign_in(&s, home, ADMIN, PW).await.0, StatusCode::OK);
    // Nor does their signing in give the guessers a fresh start.
    assert_eq!(sign_in(&s, "198.51.100.52", ADMIN, WRONG).await.0, StatusCode::TOO_MANY_REQUESTS);

    // Someone at the owner's own address gets the same few guesses, no
    // more, counted apart.
    for i in 0..3 {
        assert_eq!(sign_in(&s, home, ADMIN, WRONG).await.0, StatusCode::UNAUTHORIZED, "guess {i} at home");
    }
    assert_eq!(sign_in(&s, home, ADMIN, WRONG).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sign_in(&s, home, ADMIN, PW).await.0, StatusCode::TOO_MANY_REQUESTS);
}

/// Nothing in the answers tells an address that has an account from one
/// that has none: same refusals, in the same order, after the same count.
#[tokio::test]
async fn an_unknown_address_is_answered_like_a_wrong_password() {
    let s = proxied().await;
    let admin = s.admin().await;
    set(&s, &admin, json!({"login_attempts": 1000, "login_account_attempts": 4})).await;
    // Where the owner of the real account signs in from.
    let home = "203.0.113.5";
    assert_eq!(sign_in(&s, home, ADMIN, PW).await.0, StatusCode::OK);
    let mut answers = Vec::new();
    for (n, email) in [ADMIN, "nobody@example.test"].into_iter().enumerate() {
        let mut seen = Vec::new();
        for i in 0..6 {
            seen.push(sign_in(&s, &format!("198.51.{n}.{i}"), email, WRONG).await);
        }
        // The owner signs in meanwhile: it must not show in what the
        // guesser is told next.
        assert_eq!(sign_in(&s, home, ADMIN, PW).await.0, StatusCode::OK);
        seen.push(sign_in(&s, &format!("198.51.{n}.99"), email, WRONG).await);
        answers.push(seen);
    }
    assert_eq!(answers[0], answers[1]);
    let statuses: Vec<u16> = answers[0].iter().map(|(status, _)| status.as_u16()).collect();
    assert_eq!(statuses, [401, 401, 401, 401, 429, 429, 429]);
    assert_eq!(answers[0][0].1["error"]["code"], "error-credentials");
}

/// Attempts are counted when they arrive: many at once do not all get
/// through before the first of them has failed.
#[tokio::test]
async fn a_burst_of_guesses_does_not_outrun_the_count() {
    let s = proxied().await;
    let admin = s.admin().await;
    set(&s, &admin, json!({"login_attempts": 1000, "login_account_attempts": 3})).await;
    let guesses = (0..12).map(|i| {
        let s = &s;
        async move { sign_in(s, &format!("198.51.100.{i}"), ADMIN, WRONG).await.0 }
    });
    let statuses = futures_util::future::join_all(guesses).await;
    let tried = statuses.iter().filter(|s| **s == StatusCode::UNAUTHORIZED).count();
    assert_eq!(tried, 3, "{statuses:?}");
    assert_eq!(statuses.iter().filter(|s| **s == StatusCode::TOO_MANY_REQUESTS).count(), 9);
}
