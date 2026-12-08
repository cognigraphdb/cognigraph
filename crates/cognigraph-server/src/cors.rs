//! Which other origins a browser may call the API from.
//!
//! By default none: the server sends no CORS header, so only a page served
//! from the server's own origin (such as the embedded console) can read an
//! answer. `COGNIGRAPH_CORS_ALLOWED_ORIGINS` lists the origins allowed, or
//! `*` for any. Tokens travel in the `Authorization` header, not in cookies,
//! so credentials are never allowed cross-origin.

use axum::http::{HeaderValue, Uri};
use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin, Any, CorsLayer};

pub const SETTING: &str = "COGNIGRAPH_CORS_ALLOWED_ORIGINS";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CorsOrigins {
    /// No CORS headers.
    #[default]
    SameOrigin,
    /// `*`: every origin.
    Any,
    /// Exactly these origins, in the form a browser sends them.
    List(Vec<String>),
}

/// Reads the setting's value; blank or unset is same-origin only.
pub fn parse(text: Option<&str>) -> Result<CorsOrigins, String> {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(CorsOrigins::SameOrigin);
    };
    if text == "*" {
        return Ok(CorsOrigins::Any);
    }
    let mut origins: Vec<String> = Vec::new();
    for entry in text.split(',').map(str::trim) {
        if entry == "*" {
            return Err("`*` allows every origin and cannot be combined with a list".into());
        }
        let origin = origin(entry)?;
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    Ok(CorsOrigins::List(origins))
}

/// One entry as the browser's `Origin` header would carry it: lower-case
/// scheme and host, no default port.
fn origin(entry: &str) -> Result<String, String> {
    let refused = || {
        format!(
            "{entry:?} is not an origin: write scheme, host and optional port, such as \
             https://app.example.com or http://localhost:3000, without a path"
        )
    };
    let (scheme, rest) = entry.split_once("://").ok_or_else(refused)?;
    let scheme = scheme.to_ascii_lowercase();
    // Anything after the authority (path, query, fragment) or user
    // information makes it a URL, not an origin.
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) {
        return Err(refused());
    }
    let uri: Uri = entry.parse().map_err(|_| refused())?;
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return Err(refused()),
    };
    let host = uri
        .host()
        .filter(|host| !host.is_empty())
        .ok_or_else(refused)?
        .to_ascii_lowercase();
    Ok(match uri.port_u16() {
        Some(port) if port != default_port => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    })
}

/// The CORS layer for these origins; `None` adds no CORS header at all.
///
/// A preflight's requested method and headers are echoed rather than
/// answered with `*`: browsers never let `*` cover `Authorization`, which
/// carries the bearer token.
pub fn layer(origins: &CorsOrigins) -> Option<CorsLayer> {
    let allow_origin = match origins {
        CorsOrigins::SameOrigin => return None,
        CorsOrigins::Any => AllowOrigin::any(),
        CorsOrigins::List(list) => AllowOrigin::list(list.iter().map(|origin| {
            HeaderValue::from_str(origin).expect("a checked origin is a header value")
        })),
    };
    Some(
        CorsLayer::new()
            .allow_origin(allow_origin)
            .allow_methods(AllowMethods::mirror_request())
            .allow_headers(AllowHeaders::mirror_request())
            .expose_headers(Any),
    )
}

/// How the startup log names the allowed origins.
pub fn describe(origins: &CorsOrigins) -> String {
    match origins {
        CorsOrigins::SameOrigin => "same origin only".into(),
        CorsOrigins::Any => "any origin".into(),
        CorsOrigins::List(list) => list.join(", "),
    }
}

#[cfg(test)]
#[path = "cors_tests.rs"]
mod tests;
