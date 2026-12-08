//! Thin blocking HTTP wrapper over the server API: adds the bearer token,
//! surfaces non-2xx responses as readable errors, parses JSON.

use serde_json::Value;
use std::time::Duration;

/// How long the client waits to open a connection to the server. A server
/// that cannot be reached fails fast; one that is working on a slow request
/// is governed by the total timeout instead.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Environment variable that sets the total request timeout, in seconds,
/// when `--timeout` is not given.
pub const TIMEOUT_ENV: &str = "COGNIGRAPH_CLI_TIMEOUT_SECS";

const TIMEOUT_HINT: &str =
    "; set a longer limit with --timeout SECS or COGNIGRAPH_CLI_TIMEOUT_SECS (0 for none)";

/// The total time one request may take: the `--timeout` flag, else
/// `COGNIGRAPH_CLI_TIMEOUT_SECS`, else none. Zero means none, so a slow
/// import, export or embedding run is never cut off by the client by
/// default; the server's own request deadline still applies.
pub fn request_timeout(flag: Option<u64>, env: Option<&str>) -> Result<Option<Duration>, String> {
    let seconds = match (flag, env.map(str::trim)) {
        (Some(seconds), _) => seconds,
        (None, None | Some("")) => 0,
        (None, Some(value)) => value.parse::<u64>().map_err(|_| {
            format!(
                "{TIMEOUT_ENV} must be a whole number of seconds (0 for no limit), got {value:?}"
            )
        })?,
    };
    Ok((seconds > 0).then(|| Duration::from_secs(seconds)))
}

/// The server base URL: the `--url` flag, else a non-empty `COGNIGRAPH_URL`,
/// else the local server on `COGNIGRAPH_PORT` (3000 when unset or empty). A
/// CLI that shares the server's environment, such as the image health check,
/// so reaches the port the server listens on. The port is read only when no
/// URL is given, and must be one the CLI can connect to (1 to 65535).
pub fn server_url(
    flag: Option<String>,
    url_env: Option<&str>,
    port_env: Option<&str>,
) -> Result<String, String> {
    if let Some(url) = flag {
        return Ok(url);
    }
    if let Some(url) = url_env.filter(|url| !url.is_empty()) {
        return Ok(url.to_string());
    }
    let port = match port_env.map(str::trim) {
        None | Some("") => 3000,
        Some(value) => value
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or_else(|| {
                format!(
                    "COGNIGRAPH_PORT must be a port from 1 to 65535 for the default server URL, \
                 got {value:?}; pass --url or set COGNIGRAPH_URL"
                )
            })?,
    };
    Ok(format!("http://127.0.0.1:{port}"))
}

fn request_failed(error: reqwest::Error) -> String {
    if error.is_timeout() {
        format!("request failed: {error} (timed out){TIMEOUT_HINT}")
    } else {
        format!("request failed: {error}")
    }
}

/// The client settings: a fixed connect timeout and the given total request
/// timeout, `None` letting a request take as long as the server needs.
fn http_client_builder(timeout: Option<Duration>) -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
}

pub struct Api {
    base: String,
    token: Option<String>,
    http: reqwest::blocking::Client,
}

impl Api {
    /// A client built by [`http_client_builder`].
    pub fn new(base: String, token: Option<String>, timeout: Option<Duration>) -> Self {
        let http = http_client_builder(timeout)
            .build()
            .expect("the HTTP client could not be built");
        Self { base, token, http }
    }

    /// GET an application endpoint (served under `/api`).
    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.get(self.api_url(path)))
    }

    /// GET an operational endpoint that lives at the server root
    /// (`/health`, `/health/database`, `/metrics`).
    pub fn get_root(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.get(self.root_url(path)))
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.send(self.http.post(self.api_url(path)).json(body))
    }

    /// POST a body that is already JSON text, without parsing it again.
    pub fn post_bytes(&self, path: &str, body: Vec<u8>) -> Result<Value, String> {
        self.send(
            self.http
                .post(self.api_url(path))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body),
        )
    }

    /// POST a durable operation with the caller-provided replay key.
    #[cfg(feature = "enterprise")]
    pub fn post_idempotent(
        &self,
        path: &str,
        body: &Value,
        idempotency_key: &str,
    ) -> Result<Value, String> {
        self.send(self.idempotent_post_request(path, body, idempotency_key))
    }

    pub fn delete(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.delete(self.api_url(path)))
    }

    /// COGNIGRAPH_URL stays the plain server base; the application API
    /// lives under `/api` and the prefix is applied here, at the one
    /// URL choke point, so call sites keep their route-relative paths.
    fn api_url(&self, path: &str) -> String {
        format!("{}/api{path}", self.base.trim_end_matches('/'))
    }

    fn root_url(&self, path: &str) -> String {
        format!("{}{path}", self.base.trim_end_matches('/'))
    }

    #[cfg(any(test, feature = "enterprise"))]
    fn idempotent_post_request(
        &self,
        path: &str,
        body: &Value,
        idempotency_key: &str,
    ) -> reqwest::blocking::RequestBuilder {
        self.http
            .post(self.api_url(path))
            .header("Idempotency-Key", idempotency_key)
            .json(body)
    }

    /// GET an application endpoint and hand back the response, to read its
    /// body as a stream. A non-success status is an error, as in `send`.
    pub fn get_stream(&self, path: &str) -> Result<reqwest::blocking::Response, String> {
        let response = self
            .authorized(self.http.get(self.api_url(path)))
            .send()
            .map_err(request_failed)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let text = response.text().unwrap_or_default();
        Err(format!("HTTP {status}: {}", error_detail(&text)))
    }

    fn authorized(
        &self,
        request: reqwest::blocking::RequestBuilder,
    ) -> reqwest::blocking::RequestBuilder {
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    fn send(&self, request: reqwest::blocking::RequestBuilder) -> Result<Value, String> {
        let response = self.authorized(request).send().map_err(request_failed)?;
        let status = response.status();
        // A success status proves nothing about the body: the connection can
        // drop half-way, and a proxy or the console fallback can answer 200
        // with HTML. Either must fail the command.
        let text = response.text().map_err(|error| {
            let hint = if error.is_timeout() { TIMEOUT_HINT } else { "" };
            format!("HTTP {status}: the response body could not be read: {error}{hint}")
        })?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {}", error_detail(&text)));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|error| {
            format!(
                "HTTP {status}: the response body is not valid JSON ({error}): {}",
                excerpt(&text)
            )
        })
    }
}

/// The `error` of a JSON error body, or the start of any other body.
fn error_detail(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|body| {
            body.get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| excerpt(text))
}

/// The start of a response body, for an error message.
fn excerpt(text: &str) -> String {
    const LIMIT: usize = 120;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "<empty body>".into();
    }
    let short: String = trimmed.chars().take(LIMIT).collect();
    if short.len() < trimmed.len() {
        format!("{short}…")
    } else {
        short
    }
}

/// Password source for `login` / `user create`: COGNIGRAPH_PASSWORD, or a
/// single line from stdin (pipeable; the prompt goes to stderr so stdout
/// stays clean for scripting).
pub fn read_password() -> Result<String, String> {
    if let Ok(password) = std::env::var("COGNIGRAPH_PASSWORD")
        && !password.is_empty()
    {
        return Ok(password);
    }
    eprint!("password: ");
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("failed to read password: {e}"))?;
    let password = line.trim_end_matches(['\r', '\n']).to_string();
    if password.is_empty() {
        return Err("empty password (set COGNIGRAPH_PASSWORD or pipe one line)".into());
    }
    Ok(password)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the CLI kept requesting application endpoints at the
    /// server root after the API moved under `/api`, so commands received
    /// the console's index.html (or a 404) instead of API JSON.
    #[test]
    fn application_paths_get_the_api_prefix_and_health_stays_at_root() {
        let api = Api::new("http://localhost:3000/".into(), None, None);
        assert_eq!(
            api.api_url("/admin/export"),
            "http://localhost:3000/api/admin/export"
        );
        assert_eq!(
            api.api_url("/documents?collection=docs"),
            "http://localhost:3000/api/documents?collection=docs"
        );
        assert_eq!(api.root_url("/health"), "http://localhost:3000/health");
    }

    #[test]
    fn idempotent_posts_carry_the_replay_key() {
        let api = Api::new("http://localhost:3000".into(), None, None);
        let request = api
            .idempotent_post_request(
                "/jobs",
                &serde_json::json!({ "kind": "construct.evaluate", "input": {} }),
                "evaluation-42",
            )
            .build()
            .unwrap();

        assert_eq!(request.url().as_str(), "http://localhost:3000/api/jobs");
        assert_eq!(
            request
                .headers()
                .get("idempotency-key")
                .and_then(|value| value.to_str().ok()),
            Some("evaluation-42")
        );
    }
}

#[cfg(test)]
#[path = "client_timeout_tests.rs"]
mod timeout_tests;

#[cfg(test)]
#[path = "client_url_tests.rs"]
mod url_tests;
