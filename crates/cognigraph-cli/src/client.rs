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

/// What is known about a failed request that asked the server to store
/// something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// It never reached the server, or was refused before anything was stored.
    Nothing,
    /// Certain on a Community server. An Enterprise server checks the stored
    /// result too and can refuse that after the commit.
    NothingInCommunity,
    Unknown,
}

/// A failed request: the message for the user, and what it left behind.
#[derive(Debug)]
pub struct RequestFailure {
    pub message: String,
    pub stored: Stored,
}

impl From<String> for RequestFailure {
    fn from(message: String) -> Self {
        let stored = Stored::Unknown;
        Self { message, stored }
    }
}

impl RequestFailure {
    /// The request was not sent if no connection was made. Any other
    /// transport failure can hide an answer.
    fn transport(error: reqwest::Error) -> Self {
        let stored = if error.is_connect() {
            Stored::Nothing
        } else {
            Stored::Unknown
        };
        let message = request_failed(error);
        Self { message, stored }
    }

    /// 400, 401, 403 and 413 are only given before the server stores
    /// anything. 409 is too, except by Enterprise checks of a stored import.
    fn refusal(status: reqwest::StatusCode, text: &str) -> Self {
        Self {
            message: format!("HTTP {status}: {}", error_detail(text)),
            stored: match status.as_u16() {
                400 | 401 | 403 | 413 => Stored::Nothing,
                409 => Stored::NothingInCommunity,
                _ => Stored::Unknown,
            },
        }
    }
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
        Self::build(base, token, http_client_builder(timeout))
    }

    /// A redirect can follow a committed POST. A subsequent response says
    /// nothing about that write and a 307 could even replay it.
    pub fn for_import(base: String, token: Option<String>, timeout: Option<Duration>) -> Self {
        Self::build(
            base,
            token,
            http_client_builder(timeout).redirect(reqwest::redirect::Policy::none()),
        )
    }

    fn build(
        base: String,
        token: Option<String>,
        builder: reqwest::blocking::ClientBuilder,
    ) -> Self {
        let http = builder.build().expect("the HTTP client could not be built");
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

    /// POST a body that is already JSON text, without parsing it again. A
    /// failure says what the server may have stored.
    pub fn post_bytes(&self, path: &str, body: Vec<u8>) -> Result<Value, RequestFailure> {
        self.exchange(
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
        self.exchange(request).map_err(|failure| failure.message)
    }

    fn exchange(
        &self,
        request: reqwest::blocking::RequestBuilder,
    ) -> Result<Value, RequestFailure> {
        let response = self
            .authorized(request)
            .send()
            .map_err(RequestFailure::transport)?;
        let status = response.status();
        // A success status proves nothing about the body: the connection can
        // drop half-way, and a proxy or the console fallback can answer 200
        // with HTML. Either must fail the command.
        let text = response.text().map_err(|error| {
            let hint = if error.is_timeout() { TIMEOUT_HINT } else { "" };
            format!("HTTP {status}: the response body could not be read: {error}{hint}")
        })?;
        if !status.is_success() {
            return Err(RequestFailure::refusal(status, &text));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|error| {
            format!(
                "HTTP {status}: the response body is not valid JSON ({error}): {}",
                excerpt(&text)
            )
            .into()
        })
    }
}

/// The `error` of a JSON error body, with the place in the script when it
/// names one, or the start of any other body.
fn error_detail(text: &str) -> String {
    let body = serde_json::from_str::<Value>(text).unwrap_or_default();
    let Some(error) = body.get("error").and_then(Value::as_str) else {
        return excerpt(text);
    };
    let mut detail = error.to_string();
    if let Some(line) = body.get("line").and_then(Value::as_u64)
        && !error.contains(&format!("script:{line}:"))
    {
        detail.push_str(&format!(" (line {line})"));
    }
    let traceback = body.get("traceback").and_then(Value::as_str);
    for frame in traceback.unwrap_or_default().lines() {
        detail.push_str("\n  ");
        detail.push_str(frame);
    }
    detail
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
/// stays clean for scripting). Typed at a terminal, it is not shown.
pub fn read_password() -> Result<String, String> {
    use std::os::fd::AsFd as _;
    if let Ok(password) = std::env::var("COGNIGRAPH_PASSWORD")
        && !password.is_empty()
    {
        return Ok(password);
    }
    use std::io::Write as _;
    let _ = write!(std::io::stderr().lock(), "password: ");
    let stdin = std::io::stdin();
    let fd = stdin.as_fd();
    let tty = rustix::termios::isatty(fd).then_some(fd);
    read_secret_line(tty, &mut stdin.lock())
}

/// One line from `input`, without its line ending. With `tty`, the terminal
/// does not echo what is typed until the line is read, and its settings are
/// put back afterwards, also when the read fails.
pub(crate) fn read_secret_line(
    tty: Option<std::os::fd::BorrowedFd<'_>>,
    input: &mut impl std::io::BufRead,
) -> Result<String, String> {
    let quiet = tty.map(EchoOff::new).transpose()?;
    let mut line = String::new();
    let read = input.read_line(&mut line);
    drop(quiet);
    read.map_err(|e| format!("failed to read password: {e}"))?;
    let password = line.trim_end_matches(['\r', '\n']).to_string();
    if password.is_empty() {
        return Err("empty password (set COGNIGRAPH_PASSWORD or pipe one line)".into());
    }
    Ok(password)
}

/// Turns terminal echo off for as long as it lives. The newline is still
/// echoed, so the next output starts on its own line.
struct EchoOff<'a> {
    fd: std::os::fd::BorrowedFd<'a>,
    saved: rustix::termios::Termios,
}

impl<'a> EchoOff<'a> {
    fn new(fd: std::os::fd::BorrowedFd<'a>) -> Result<Self, String> {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
        let saved = tcgetattr(fd).map_err(|e| format!("read the terminal settings: {e}"))?;
        let mut quiet = saved.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        quiet.local_modes.insert(LocalModes::ECHONL);
        tcsetattr(fd, OptionalActions::Now, &quiet)
            .map_err(|e| format!("turn off terminal echo: {e}"))?;
        Ok(Self { fd, saved })
    }
}

impl Drop for EchoOff<'_> {
    fn drop(&mut self) {
        let _ =
            rustix::termios::tcsetattr(self.fd, rustix::termios::OptionalActions::Now, &self.saved);
    }
}

/// The most a token file may hold.
pub const TOKEN_FILE_LIMIT: usize = 16 * 1024;

/// Printed when the token is given with `--token`.
pub const TOKEN_FLAG_WARNING: &str = "warning: --token shows the token in the process list and \
     keeps it in shell history; prefer COGNIGRAPH_TOKEN or --token-file";

/// The bearer token: `--token`, else the `--token-file` file (`-` reads
/// `stdin`), else a non-empty COGNIGRAPH_TOKEN. A token file holds one line;
/// a final line ending and trailing spaces are dropped. Errors name the source
/// and never the token.
pub fn resolve_token(
    flag: Option<String>,
    file: Option<&str>,
    env: Option<String>,
    stdin: &mut dyn std::io::Read,
) -> Result<Option<String>, String> {
    use std::io::Read as _;
    if flag.is_some() {
        return Ok(flag);
    }
    let Some(path) = file else {
        return Ok(env.filter(|value| !value.is_empty()));
    };
    let source = if path == "-" {
        "standard input".to_string()
    } else {
        format!("token file {path}")
    };
    let limit = TOKEN_FILE_LIMIT as u64 + 1;
    let mut bytes = Vec::new();
    let read = if path == "-" {
        stdin.take(limit).read_to_end(&mut bytes)
    } else {
        std::fs::File::open(path).and_then(|file| file.take(limit).read_to_end(&mut bytes))
    };
    read.map_err(|e| format!("read the token from {source}: {e}"))?;
    if bytes.len() > TOKEN_FILE_LIMIT {
        return Err(format!(
            "the token in {source} is longer than {TOKEN_FILE_LIMIT} bytes"
        ));
    }
    let text =
        String::from_utf8(bytes).map_err(|_| format!("the token in {source} is not UTF-8"))?;
    let line = text
        .strip_suffix('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .unwrap_or(&text)
        .trim_end_matches([' ', '\t']);
    if line.is_empty() {
        return Err(format!("the token in {source} is empty"));
    }
    if line.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "the token in {source} must be one line with no spaces or control characters"
        ));
    }
    Ok(Some(line.to_string()))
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

#[cfg(test)]
#[path = "client_secret_tests.rs"]
mod secret_tests;
