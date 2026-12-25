//! Serving the built console UI (`COGNIGRAPH_UI_DIST`) with an SPA
//! fallback: real files win; every other non-API path serves index.html so
//! the console's copyable path URLs (`/users/alice`, `/review`) deep-link
//! straight into the app. The API namespace never falls through to the
//! UI — unknown `/api` paths get an honest JSON 404 from [`api_not_found`]
//! instead of a 200 text/html.
//!
//! The build's output is flat: `index.html` and content-hashed files such
//! as `index-30hmbvjw.js`. So:
//!
//! - a missing top-level name with an extension (an asset a stale shell
//!   still asks for) answers 404, never the shell, which a browser would
//!   reject as a script and leave the console blank;
//! - the shell is served `no-cache`, so an upgrade reaches the browser at
//!   the next load, and hashed files are `immutable` for a year;
//! - every console response carries the same security headers: no framing,
//!   no content sniffing, no referrer, and a content security policy that
//!   allows only this origin (styles inline, because the component library
//!   injects them at run time; images also from `data:` and `blob:`).

use std::path::Path;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, HeaderName, HeaderValue, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

/// The content security policy of every console response.
pub const CONSOLE_CSP: &str = "default-src 'self'; script-src 'self'; \
     style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
     font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; \
     object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// Cache policy of the shell and of files without a content hash.
pub const REVALIDATE: &str = "no-cache";

/// Cache policy of content-hashed build files.
pub const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Fallback for the nested `/api` router. Without it, an unknown API path
/// would fall through to the SPA fallback and answer 200 with index.html —
/// the worst kind of API error to debug.
pub async fn api_not_found() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "Unknown API route", "code": "unknown_route" })),
    )
}

/// The console: exact files first, index.html for client routes, 404 for
/// a missing top-level file, with cache and security headers.
pub fn ui_service(dist: &str) -> Router {
    let files = ServeDir::new(dist);
    let shell = ServeFile::new(Path::new(dist).join("index.html"));
    Router::new().fallback(move |request: Request| console(request, files.clone(), shell.clone()))
}

async fn console(request: Request, files: ServeDir, shell: ServeFile) -> Response {
    let path = request.uri().path().to_owned();
    let (parts, body) = request.into_parts();
    let found = files
        .oneshot(Request::from_parts(parts.clone(), body))
        .await
        .map(|response| response.map(Body::new))
        .unwrap_or_else(|never| match never {});
    let mut response = if found.status() == StatusCode::NOT_FOUND && !is_top_level_file(&path) {
        shell
            .oneshot(Request::from_parts(parts, Body::empty()))
            .await
            .map(|response| response.map(Body::new))
            .unwrap_or_else(|never| match never {})
    } else if found.status() == StatusCode::NOT_FOUND {
        (StatusCode::NOT_FOUND, "Not found").into_response()
    } else {
        found
    };
    let cache = if response.status().is_success() && is_hashed(&path) {
        IMMUTABLE
    } else {
        REVALIDATE
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (CACHE_CONTROL, cache),
        (CONTENT_SECURITY_POLICY, CONSOLE_CSP),
        (X_FRAME_OPTIONS, "DENY"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert::<HeaderName>(name, HeaderValue::from_static(value));
    }
    response
}

/// One path segment whose name has an extension, like the build's files.
fn is_top_level_file(path: &str) -> bool {
    let name = path.trim_start_matches('/');
    !name.is_empty() && !name.contains('/') && name.contains('.')
}

/// A build file named `<stem>-<8 lowercase letters or digits>.<ext>`.
fn is_hashed(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    let Some((_, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    !extension.is_empty()
        && hash.len() == 8
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

#[cfg(test)]
#[path = "spa_tests.rs"]
mod tests;
