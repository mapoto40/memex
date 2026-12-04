//! The embedded web UI (a single-page app) and its static assets.

use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "$CARGO_MANIFEST_DIR/../memex-ui/dist"]
struct Assets;

/// Policy for our own pages: only our own scripts (plus WebAssembly), no
/// framing, no third-party requests.
const CSP: &str =
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
                   img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data:; \
                   connect-src 'self' ws: wss:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
                   form-action 'self'; frame-ancestors 'none'";

/// First path segment of the client-side routes of the web UI.
const APP_ROUTES: &[&str] = &[
    "b",
    "login",
    "signup",
    "verify-email",
    "setup",
    "invite",
    "reset-password",
    "oauth",
    "settings",
    "admin",
    "graph",
    "search",
];

fn asset(path: &str, cache: &'static str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut res = file.data.into_owned().into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref()).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if path.ends_with(".html") {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    }
    Some(res)
}

/// Serves a static asset, or the app shell for any other path so that
/// client-side routes (`/b/…`, `/invite/…`, `/oauth/authorize`) work on reload.
pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") || path.starts_with("oauth/token") || path.starts_with(".well-known/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !path.is_empty() {
        // Build output file names are content-hashed where it matters; a short
        // cache with revalidation keeps updates immediate.
        if let Some(res) = asset(path, "public, max-age=300, must-revalidate") {
            return res;
        }
        // A missing file with an extension is a real 404 — unless it is an
        // app route, which may end with a note's file name.
        let app_route = APP_ROUTES.iter().any(|r| path == *r || path.starts_with(&format!("{r}/")));
        if !app_route && path.rsplit('/').next().map(|name| name.contains('.')).unwrap_or(false) {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    asset("index.html", "no-cache").unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}
