//! The console's files, shell fallback, missing-file 404, cache policy and
//! security headers, through the shape main.rs assembles.

use super::*;
use axum::http::HeaderMap;

/// A dist directory shaped like `bun run build` output.
fn dist_fixture() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("cognigraph-spa-test-")
        .tempdir()
        .expect("fixture dir");
    std::fs::write(dir.path().join("index.html"), "<html>console shell</html>").expect("index");
    std::fs::write(dir.path().join("index-ztpd4d7k.css"), "body{color:red}").expect("asset");
    std::fs::write(dir.path().join("index-30hmbvjw.js"), "console.log(1)").expect("asset");
    std::fs::write(dir.path().join("robots.txt"), "User-agent: *").expect("plain file");
    dir
}

/// Mirrors the shape main.rs assembles: exact routes, the /api nest
/// with its JSON 404 fallback, and the SPA fallback underneath.
fn app(dist: &std::path::Path) -> Router {
    let api = Router::new()
        .route("/ping", axum::routing::get(|| async { "pong" }))
        .fallback(api_not_found);
    Router::new()
        .route("/health", axum::routing::get(|| async { "ok" }))
        .nest("/api", api)
        .fallback_service(ui_service(dist.to_str().expect("utf8 path")))
}

struct Answer {
    status: StatusCode,
    body: String,
    headers: HeaderMap,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }
}

async fn get(path: &str) -> Answer {
    // Keep the fixture alive until the streamed file body has been consumed.
    // TempDir also removes it if request handling or an assertion panics.
    let dist = dist_fixture();
    let response = app(dist.path())
        .oneshot(
            axum::http::Request::get(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    dist.close().expect("fixture cleanup");
    Answer {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
        headers,
    }
}

fn assert_security_headers(answer: &Answer, path: &str) {
    assert_eq!(
        answer.header("content-security-policy"),
        CONSOLE_CSP,
        "{path}"
    );
    assert!(
        CONSOLE_CSP.contains("frame-ancestors 'none'"),
        "the policy forbids framing"
    );
    assert_eq!(answer.header("x-frame-options"), "DENY", "{path}");
    assert_eq!(answer.header("x-content-type-options"), "nosniff", "{path}");
    assert_eq!(answer.header("referrer-policy"), "no-referrer", "{path}");
}

#[tokio::test]
async fn client_routes_serve_the_index_shell() {
    for path in [
        "/",
        "/users/alice",
        "/review",
        "/collections",
        // A name with a dot below the top level is a client route, not a file.
        "/users/alice.smith",
        "/collections/logs.2026",
    ] {
        let answer = get(path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
        assert!(
            answer.body.contains("console shell"),
            "{path}: {}",
            answer.body
        );
        assert!(
            answer.header("content-type").starts_with("text/html"),
            "{path}"
        );
        assert_eq!(answer.header("cache-control"), REVALIDATE, "{path}");
        assert_security_headers(&answer, path);
    }
}

#[tokio::test]
async fn the_shell_by_name_is_revalidated_too() {
    let answer = get("/index.html").await;
    assert_eq!(answer.status, StatusCode::OK);
    assert!(answer.body.contains("console shell"));
    assert_eq!(answer.header("cache-control"), REVALIDATE);
    assert_security_headers(&answer, "/index.html");
}

#[tokio::test]
async fn hashed_assets_are_immutable_and_others_revalidated() {
    for (path, body, content_type, cache) in [
        (
            "/index-ztpd4d7k.css",
            "body{color:red}",
            "text/css",
            IMMUTABLE,
        ),
        (
            "/index-30hmbvjw.js",
            "console.log(1)",
            "text/javascript",
            IMMUTABLE,
        ),
        ("/robots.txt", "User-agent: *", "text/plain", REVALIDATE),
    ] {
        let answer = get(path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
        assert_eq!(answer.body, body, "{path}");
        assert!(
            answer.header("content-type").starts_with(content_type),
            "{path}: {}",
            answer.header("content-type")
        );
        assert_eq!(answer.header("cache-control"), cache, "{path}");
        assert_security_headers(&answer, path);
    }
}

#[tokio::test]
async fn a_missing_file_answers_404_not_the_shell() {
    // What a cached shell from the previous build asks for.
    for path in ["/index-oldbuild.js", "/index-a1b2c3d4.css", "/favicon.ico"] {
        let answer = get(path).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert!(!answer.body.contains("console shell"), "{path}");
        assert!(
            !answer.header("content-type").starts_with("text/html"),
            "{path}"
        );
        assert_eq!(answer.header("cache-control"), REVALIDATE, "{path}");
        assert_security_headers(&answer, path);
    }
}

#[tokio::test]
async fn unknown_api_paths_stay_json_404() {
    let answer = get("/api/definitely/not/a/route").await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert!(answer.body.contains("Unknown API route"), "{}", answer.body);
    assert!(answer.body.contains("unknown_route"), "{}", answer.body);
    assert!(
        answer
            .header("content-type")
            .starts_with("application/json")
    );
}

#[tokio::test]
async fn exact_routes_still_win() {
    let answer = get("/api/ping").await;
    assert_eq!(
        (answer.status, answer.body.as_str()),
        (StatusCode::OK, "pong")
    );
    let answer = get("/health").await;
    assert_eq!(
        (answer.status, answer.body.as_str()),
        (StatusCode::OK, "ok")
    );
}

#[test]
fn only_build_style_names_count_as_hashed() {
    for (name, hashed) in [
        ("/index-30hmbvjw.js", true),
        ("/cognigraph-mark-b1k1wyxb.svg", true),
        ("/index.html", false),
        ("/robots.txt", false),
        ("/index-ABCDEFGH.js", false),
        ("/index-abc123.js", false),
        ("/index-30hmbvjw", false),
        ("/index-30hmbvjw.", false),
        ("/30hmbvjw.js", false),
    ] {
        assert_eq!(is_hashed(name), hashed, "{name}");
    }
}
