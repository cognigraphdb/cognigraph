//! Which origins a browser may call the API from: none but its own unless
//! listed, each listed origin exactly, `*` for any; a malformed entry stops
//! the start.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::post;
use tower::ServiceExt;

use super::*;
use crate::hardening::{Metrics, Observability, RecentErrors};

fn parsed(text: &str) -> Result<CorsOrigins, String> {
    parse(Some(text))
}

#[test]
fn unset_or_blank_means_same_origin_only() {
    assert_eq!(parse(None), Ok(CorsOrigins::SameOrigin));
    assert_eq!(parsed("  "), Ok(CorsOrigins::SameOrigin));
}

#[test]
fn a_star_alone_allows_any_origin() {
    assert_eq!(parsed("*"), Ok(CorsOrigins::Any));
    assert_eq!(parsed(" * "), Ok(CorsOrigins::Any));
}

#[test]
fn listed_origins_are_kept_in_the_form_a_browser_sends() {
    assert_eq!(
        parsed("https://App.Example.com, http://localhost:3000,https://app.example.com:443"),
        Ok(CorsOrigins::List(vec![
            "https://app.example.com".into(),
            "http://localhost:3000".into(),
        ]))
    );
    assert_eq!(
        parsed("http://[::1]:8080,http://127.0.0.1:80"),
        Ok(CorsOrigins::List(vec![
            "http://[::1]:8080".into(),
            "http://127.0.0.1".into(),
        ]))
    );
}

#[test]
fn an_entry_that_is_not_an_origin_is_refused_naming_it() {
    for bad in [
        "app.example.com",
        "https://app.example.com/",
        "https://app.example.com/api",
        "https://app.example.com?x=1",
        "https://app.example.com#top",
        "ftp://app.example.com",
        "https://user@app.example.com",
        "https://",
        "null",
        "https://a.example,,https://b.example",
        "*,https://app.example.com",
    ] {
        let problem = parsed(bad).expect_err(bad);
        assert!(!problem.is_empty(), "{bad}");
    }
    let problem = parsed("https://ok.example, app.example.com").unwrap_err();
    assert!(problem.contains("app.example.com"), "{problem}");
}

fn app(origins: &CorsOrigins) -> Router {
    let observability = Observability {
        metrics: Arc::new(Metrics::new()),
        errors: Arc::new(RecentErrors::new(8)),
    };
    let peer: SocketAddr = "192.0.2.7:4000".parse().unwrap();
    crate::edge::edge(
        Router::new().route("/api/query", post(|| async { "rows" })),
        observability,
        Duration::from_secs(5),
        None,
        layer(origins),
    )
    .layer(MockConnectInfo(peer))
}

async fn send(app: &Router, method: Method, origin: &str) -> axum::http::Response<Body> {
    let mut request = Request::builder()
        .method(method.clone())
        .uri("/api/query")
        .header(header::ORIGIN, origin);
    if method == Method::OPTIONS {
        request = request
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "authorization,content-type",
            );
    }
    app.clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

fn allowed_origin(response: &axum::http::Response<Body>) -> Option<&str> {
    response
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .map(|value| value.to_str().unwrap())
}

#[tokio::test]
async fn by_default_no_other_origin_is_allowed_and_no_preflight_succeeds() {
    let app = app(&CorsOrigins::SameOrigin);
    let answer = send(&app, Method::POST, "https://evil.example").await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(allowed_origin(&answer), None);
    let preflight = send(&app, Method::OPTIONS, "https://evil.example").await;
    assert_eq!(allowed_origin(&preflight), None);
    assert!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .is_none()
    );
}

#[tokio::test]
async fn a_listed_origin_is_allowed_and_its_preflight_passes() {
    let app = app(&CorsOrigins::List(vec!["http://localhost:3000".into()]));
    let answer = send(&app, Method::POST, "http://localhost:3000").await;
    assert_eq!(allowed_origin(&answer), Some("http://localhost:3000"));
    let preflight = send(&app, Method::OPTIONS, "http://localhost:3000").await;
    assert_eq!(preflight.status(), StatusCode::OK);
    assert_eq!(allowed_origin(&preflight), Some("http://localhost:3000"));
    let methods = preflight
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_METHODS)
        .map(|value| value.to_str().unwrap().to_ascii_uppercase())
        .unwrap_or_default();
    assert!(methods.contains("POST"), "{methods}");
    let headers = preflight
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
        .map(|value| value.to_str().unwrap().to_ascii_lowercase())
        .unwrap_or_default();
    assert!(headers.contains("authorization"), "{headers}");
}

#[tokio::test]
async fn an_unlisted_origin_is_refused_even_when_it_differs_only_by_port() {
    let app = app(&CorsOrigins::List(vec!["http://localhost:3000".into()]));
    for origin in [
        "http://localhost:3001",
        "https://localhost:3000",
        "https://evil.example",
    ] {
        let answer = send(&app, Method::POST, origin).await;
        assert_eq!(allowed_origin(&answer), None, "{origin}");
        let preflight = send(&app, Method::OPTIONS, origin).await;
        assert_eq!(allowed_origin(&preflight), None, "{origin}");
    }
}

#[tokio::test]
async fn a_star_allows_every_origin() {
    let app = app(&CorsOrigins::Any);
    let answer = send(&app, Method::POST, "https://anywhere.example").await;
    assert_eq!(allowed_origin(&answer), Some("*"));
    let preflight = send(&app, Method::OPTIONS, "https://anywhere.example").await;
    assert_eq!(allowed_origin(&preflight), Some("*"));
    // A `*` never covers Authorization in a browser, so it is named.
    let headers = preflight
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
        .map(|value| value.to_str().unwrap().to_ascii_lowercase())
        .unwrap_or_default();
    assert!(headers.contains("authorization"), "{headers}");
}
