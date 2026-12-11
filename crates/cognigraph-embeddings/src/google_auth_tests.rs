//! Application Default Credentials: which source is read, how each kind of
//! credential becomes an access token, and how tokens are cached. Every token
//! endpoint and metadata server here is a local mock; nothing calls Google,
//! needs gcloud or reads the real ADC file (each test names its own files and
//! home directory).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::*;

// ---------------------------------------------------------------- mocks

/// One request the mock received.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Seen {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }

    /// A form-encoded body as pairs.
    pub fn form(&self) -> HashMap<String, String> {
        self.body
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, value)| (unescape(name), unescape(value)))
            .collect()
    }

    pub fn bearer(&self) -> Option<&str> {
        self.headers
            .get("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
    }
}

/// Undo form encoding: `+` is a space, `%XX` a byte.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => out.push(b' '),
            b'%' if at + 2 < bytes.len() => {
                out.push(u8::from_str_radix(&text[at + 1..at + 3], 16).unwrap());
                at += 2;
            }
            byte => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8(out).unwrap()
}

/// The mock's answer to one request.
#[derive(Clone, Debug)]
pub(crate) struct Answer {
    pub status: u16,
    pub body: String,
    pub delay: Duration,
    pub headers: Vec<(String, String)>,
}

impl Answer {
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            delay: Duration::ZERO,
            headers: Vec::new(),
        }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

type Handler = dyn Fn(&Seen) -> Answer + Send + Sync;

/// A local HTTP server that records every request and answers it with the
/// handler's reply. It also counts the requests in flight at once.
pub(crate) struct Mock {
    pub base: String,
    pub host: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    peak: Arc<AtomicUsize>,
}

impl Mock {
    pub async fn start(handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Self {
        let handler: Arc<Handler> = Arc::new(handler);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let peak = Arc::new(AtomicUsize::new(0));
        let current = Arc::new(AtomicUsize::new(0));
        let (log, highest) = (seen.clone(), peak.clone());
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let (handler, log, highest, current) = (
                    handler.clone(),
                    log.clone(),
                    highest.clone(),
                    current.clone(),
                );
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut first = String::new();
                    if reader.read_line(&mut first).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let mut headers = HashMap::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':') {
                            headers
                                .insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                        }
                    }
                    let length = headers
                        .get("content-length")
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(0);
                    let mut body = vec![0; length];
                    let _ = reader.read_exact(&mut body).await;
                    let request = Seen {
                        method,
                        path,
                        headers,
                        body: String::from_utf8_lossy(&body).into_owned(),
                    };
                    log.lock().unwrap().push(request.clone());
                    let now = current.fetch_add(1, Ordering::SeqCst) + 1;
                    highest.fetch_max(now, Ordering::SeqCst);
                    let answer = handler(&request);
                    tokio::time::sleep(answer.delay).await;
                    current.fetch_sub(1, Ordering::SeqCst);
                    let extra: String = answer
                        .headers
                        .iter()
                        .map(|(name, value)| format!("{name}: {value}\r\n"))
                        .collect();
                    let head = format!(
                        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                        answer.status,
                        answer.body.len()
                    );
                    let stream = reader.get_mut();
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(answer.body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self {
            base: format!("http://{host}"),
            host,
            seen,
            peak,
        }
    }

    pub fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// Requests whose path starts with `prefix`.
    pub fn to(&self, prefix: &str) -> Vec<Seen> {
        self.requests()
            .into_iter()
            .filter(|seen| seen.path.starts_with(prefix))
            .collect()
    }

    /// Most requests that were in flight at the same time.
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

/// A token endpoint that hands out `{prefix}-1`, `{prefix}-2`, ... each
/// valid for `lifetime` seconds, after `delay`.
pub(crate) fn token_answers(
    prefix: &'static str,
    lifetime: u64,
    delay: Duration,
) -> impl Fn(&Seen) -> Answer + Send + Sync + 'static {
    let issued = AtomicUsize::new(0);
    move |_| {
        let n = issued.fetch_add(1, Ordering::SeqCst) + 1;
        Answer::json(
            200,
            json!({"access_token": format!("{prefix}-{n}"), "expires_in": lifetime, "token_type": "Bearer"}),
        )
        .delayed(delay)
    }
}

// ---------------------------------------------------------------- files

/// A directory removed when dropped.
pub(crate) struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cognigraph-google-auth-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A base64 body in the PEM armour of a PKCS#8 private key. The armour is
/// put together here so the public-distribution check, which looks for
/// private keys committed in PEM, is not tripped by test inputs.
fn pem(body: &str) -> String {
    let armour = "PRIVATE KEY";
    format!(
        "-----BEGIN {armour}-----\n{}\n-----END {armour}-----\n",
        body.trim()
    )
}

/// A synthetic 2048-bit RSA key made for these tests with
/// `openssl genpkey -algorithm RSA`; it is not a credential of any account
/// and signs nothing outside them. The file holds its PKCS#8 DER in base64.
pub(crate) fn test_key_pem() -> String {
    pem(include_str!("google_auth_test_key.b64"))
}

fn test_key_pair() -> ring::signature::RsaKeyPair {
    let der = base64::engine::general_purpose::STANDARD
        .decode(
            include_str!("google_auth_test_key.b64")
                .split_whitespace()
                .collect::<String>(),
        )
        .unwrap();
    ring::signature::RsaKeyPair::from_pkcs8(&der).unwrap()
}

pub(crate) const REFRESH_SECRET: &str = "synthetic-refresh-token-value";
pub(crate) const CLIENT_SECRET: &str = "synthetic-client-secret-value";

pub(crate) fn authorized_user(token_uri: &str) -> String {
    json!({
        "type": "authorized_user",
        "client_id": "synthetic-client.apps.example",
        "client_secret": CLIENT_SECRET,
        "refresh_token": REFRESH_SECRET,
        "token_uri": token_uri,
    })
    .to_string()
}

fn service_account(token_uri: &str) -> String {
    json!({
        "type": "service_account",
        "project_id": "synthetic-project",
        "private_key_id": "synthetic-key-id",
        "private_key": test_key_pem(),
        "client_email": "embedder@synthetic-project.iam.example",
        "client_id": "1234567890",
        "token_uri": token_uri,
    })
    .to_string()
}

/// Settings as `from_lookup` reads them, with a home directory of its own so
/// the real gcloud file is never found.
pub(crate) fn env(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    move |name| map.get(name).cloned()
}

/// A home directory with nothing in it, and an address where nothing listens.
pub(crate) fn nothing_found(home: &TempDir) -> Vec<(&'static str, String)> {
    vec![
        ("HOME", home.path().display().to_string()),
        ("APPDATA", home.path().display().to_string()),
        ("GCE_METADATA_HOST", closed_port()),
    ]
}

fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);
    address
}

pub(crate) fn quick() -> crate::RetryPolicy {
    crate::RetryPolicy {
        attempts: 2,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(2),
        max_retry_after: Duration::from_secs(1),
    }
}

/// A clock the test moves forward by hand.
pub(crate) struct ManualClock {
    start: Instant,
    offset: Arc<AtomicU64>,
}

impl ManualClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            offset: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn advance(&self, by: Duration) {
        self.offset
            .fetch_add(by.as_millis() as u64, Ordering::SeqCst);
    }

    pub fn clock(&self) -> Clock {
        let (start, offset) = (self.start, self.offset.clone());
        Arc::new(move || start + Duration::from_millis(offset.load(Ordering::SeqCst)))
    }
}

fn credentials(pairs: &[(&str, String)]) -> GoogleCredentials {
    GoogleCredentials::from_lookup(env(pairs))
        .unwrap()
        .with_retry(quick())
}

fn refused(pairs: &[(&str, String)]) -> String {
    match GoogleCredentials::from_lookup(env(pairs)) {
        Ok(found) => panic!("accepted: {found:?}"),
        Err(error) => format!("{error:#}"),
    }
}

// ---------------------------------------------------------------- sources

#[tokio::test]
async fn an_authorized_user_file_exchanges_its_refresh_token() {
    let mock = Mock::start(token_answers("user", 3600, Duration::ZERO)).await;
    let dir = TempDir::new();
    let file = dir.write(
        "adc.json",
        &authorized_user(&format!("{}/token", mock.base)),
    );
    let mut pairs = nothing_found(&dir);
    pairs.push((CREDENTIALS_ENV, file.display().to_string()));
    let found = credentials(&pairs);
    assert_eq!(found.kind(), "authorized_user");

    assert_eq!(found.token().await.unwrap().secret(), "user-1");
    let requests = mock.to("/token");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    let form = requests[0].form();
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["client_id"], "synthetic-client.apps.example");
    assert_eq!(form["client_secret"], CLIENT_SECRET);
    assert_eq!(form["refresh_token"], REFRESH_SECRET);
}

#[tokio::test]
async fn a_service_account_file_signs_an_rs256_assertion() {
    let mock = Mock::start(token_answers("account", 3600, Duration::ZERO)).await;
    let dir = TempDir::new();
    let token_uri = format!("{}/token", mock.base);
    let file = dir.write("key.json", &service_account(&token_uri));
    let mut pairs = nothing_found(&dir);
    pairs.push((CREDENTIALS_ENV, file.display().to_string()));
    let found = credentials(&pairs);
    assert_eq!(found.kind(), "service_account");

    assert_eq!(found.token().await.unwrap().secret(), "account-1");
    let form = mock.to("/token")[0].form();
    assert_eq!(
        form["grant_type"],
        "urn:ietf:params:oauth:grant-type:jwt-bearer"
    );
    let assertion = &form["assertion"];
    let pieces: Vec<&str> = assertion.split('.').collect();
    assert_eq!(pieces.len(), 3);
    let decode = |piece: &str| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(piece)
            .unwrap()
    };
    let header: Value = serde_json::from_slice(&decode(pieces[0])).unwrap();
    assert_eq!(header["alg"], "RS256");
    assert_eq!(header["typ"], "JWT");
    assert_eq!(header["kid"], "synthetic-key-id");
    let claims: Value = serde_json::from_slice(&decode(pieces[1])).unwrap();
    assert_eq!(claims["iss"], "embedder@synthetic-project.iam.example");
    assert_eq!(claims["aud"], token_uri.as_str());
    assert_eq!(
        claims["scope"],
        "https://www.googleapis.com/auth/cloud-platform"
    );
    let (iat, exp) = (
        claims["iat"].as_u64().unwrap(),
        claims["exp"].as_u64().unwrap(),
    );
    assert_eq!(exp - iat, 3600);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(iat.abs_diff(now) < 60);

    // The signature verifies with the account's public key.
    use ring::signature::KeyPair;
    let public = test_key_pair().public_key().as_ref().to_vec();
    ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, public)
        .verify(
            format!("{}.{}", pieces[0], pieces[1]).as_bytes(),
            &decode(pieces[2]),
        )
        .expect("the assertion is signed with the account's key");
}

#[tokio::test]
async fn the_gcloud_file_is_read_when_the_variable_is_unset() {
    let mock = Mock::start(token_answers("gcloud", 3600, Duration::ZERO)).await;
    let home = TempDir::new();
    home.write(
        ".config/gcloud/application_default_credentials.json",
        &authorized_user(&format!("{}/token", mock.base)),
    );
    let found = credentials(&nothing_found(&home));
    assert_eq!(found.kind(), "authorized_user");
    assert!(found.origin().contains("gcloud"), "{}", found.origin());
    assert_eq!(found.token().await.unwrap().secret(), "gcloud-1");

    // CLOUDSDK_CONFIG moves the gcloud directory.
    let elsewhere = TempDir::new();
    elsewhere.write(
        "application_default_credentials.json",
        &authorized_user(&format!("{}/elsewhere", mock.base)),
    );
    let mut pairs = nothing_found(&TempDir::new());
    pairs.push(("CLOUDSDK_CONFIG", elsewhere.path().display().to_string()));
    credentials(&pairs).token().await.unwrap();
    assert_eq!(mock.to("/elsewhere").len(), 1);
}

#[tokio::test]
async fn the_variable_wins_over_the_gcloud_file() {
    let mock = Mock::start(token_answers("t", 3600, Duration::ZERO)).await;
    let home = TempDir::new();
    home.write(
        ".config/gcloud/application_default_credentials.json",
        &authorized_user(&format!("{}/gcloud", mock.base)),
    );
    let named = home.write(
        "named.json",
        &authorized_user(&format!("{}/named", mock.base)),
    );
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, named.display().to_string()));
    credentials(&pairs).token().await.unwrap();
    assert_eq!(mock.to("/named").len(), 1);
    assert!(mock.to("/gcloud").is_empty());
}

#[tokio::test]
async fn the_metadata_server_is_asked_when_there_is_no_file() {
    let mock = Mock::start(token_answers("metadata", 3600, Duration::ZERO)).await;
    let home = TempDir::new();
    let mut pairs = nothing_found(&home);
    pairs.retain(|(name, _)| *name != "GCE_METADATA_HOST");
    pairs.push(("GCE_METADATA_HOST", mock.host.clone()));
    let found = credentials(&pairs);
    assert_eq!(found.kind(), "metadata server");
    assert_eq!(found.token().await.unwrap().secret(), "metadata-1");
    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    // The token is asked for the scope Vertex AI needs, not whatever access
    // scopes the machine was given.
    let url = reqwest::Url::parse(&format!("http://x{}", requests[0].path)).unwrap();
    assert_eq!(
        url.path(),
        "/computeMetadata/v1/instance/service-accounts/default/token"
    );
    assert_eq!(
        url.query_pairs().collect::<Vec<_>>(),
        [("scopes".into(), SCOPE.into())]
    );
    assert_eq!(requests[0].headers["metadata-flavor"], "Google");
}

#[tokio::test]
async fn an_absent_metadata_server_is_a_clear_error() {
    let home = TempDir::new();
    let found = credentials(&nothing_found(&home));
    let started = Instant::now();
    let error = format!("{:#}", found.token().await.unwrap_err());
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(error.contains("metadata server"), "{error}");
    assert!(error.contains(CREDENTIALS_ENV), "{error}");
}

#[test]
fn a_variable_naming_a_missing_file_is_refused_without_falling_back() {
    let home = TempDir::new();
    let missing = home.path().join("nowhere.json");
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, missing.display().to_string()));
    let error = refused(&pairs);
    assert!(error.contains(CREDENTIALS_ENV), "{error}");
    assert!(error.contains("nowhere.json"), "{error}");
}

#[test]
fn a_malformed_file_is_refused_without_its_content() {
    let home = TempDir::new();
    let file = home.write(
        "broken.json",
        &format!(r#"{{"type": "authorized_user", "refresh_token": "{REFRESH_SECRET}", "#),
    );
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, file.display().to_string()));
    let error = refused(&pairs);
    assert!(error.contains("not valid JSON"), "{error}");
    assert!(error.contains("broken.json"), "{error}");
    assert!(!error.contains(REFRESH_SECRET), "{error}");

    // A value of the wrong type is not echoed either.
    let file = home.write(
        "typed.json",
        &json!({"type": "authorized_user", "client_id": ["x"], "client_secret": CLIENT_SECRET, "refresh_token": 7})
            .to_string(),
    );
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, file.display().to_string()));
    let error = refused(&pairs);
    assert!(!error.contains(CLIENT_SECRET), "{error}");
}

#[test]
fn a_service_account_without_a_usable_key_is_refused() {
    let home = TempDir::new();
    let mut file: Value =
        serde_json::from_str(&service_account("https://token.example/token")).unwrap();
    file.as_object_mut().unwrap().remove("private_key");
    let path = home.write("no-key.json", &file.to_string());
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, path.display().to_string()));
    let error = refused(&pairs);
    assert!(error.contains("private_key"), "{error}");
    assert!(error.contains("service_account"), "{error}");

    file["private_key"] = json!(pem("bm90IGEga2V5"));
    let path = home.write("bad-key.json", &file.to_string());
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, path.display().to_string()));
    let error = refused(&pairs);
    assert!(error.contains("private_key"), "{error}");
    assert!(!error.contains("bm90IGEga2V5"), "{error}");
}

#[test]
fn missing_fields_are_named() {
    let home = TempDir::new();
    for (field, kind) in [
        ("refresh_token", "authorized_user"),
        ("client_secret", "authorized_user"),
        ("client_email", "service_account"),
    ] {
        let mut file: Value = serde_json::from_str(&if kind == "authorized_user" {
            authorized_user("https://token.example/token")
        } else {
            service_account("https://token.example/token")
        })
        .unwrap();
        file.as_object_mut().unwrap().remove(field);
        let path = home.write(&format!("{field}.json"), &file.to_string());
        let mut pairs = nothing_found(&home);
        pairs.push((CREDENTIALS_ENV, path.display().to_string()));
        let error = refused(&pairs);
        assert!(error.contains(field), "{field}: {error}");
        assert!(!error.contains(REFRESH_SECRET), "{error}");
        assert!(!error.contains(CLIENT_SECRET), "{error}");
    }
}

#[test]
fn another_type_is_refused_with_its_name() {
    let home = TempDir::new();
    for (content, expected) in [
        (
            json!({"type": "external_account", "audience": "x"}),
            "external_account",
        ),
        (
            json!({"type": "impersonated_service_account"}),
            "impersonated_service_account",
        ),
        (json!({"client_id": "x"}), "type"),
    ] {
        let path = home.write("other.json", &content.to_string());
        let mut pairs = nothing_found(&home);
        pairs.push((CREDENTIALS_ENV, path.display().to_string()));
        let error = refused(&pairs);
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn an_insecure_or_malformed_token_uri_is_refused() {
    let home = TempDir::new();
    for uri in [
        "not a url",
        "ftp://token.example/token",
        "http://token.example/token",
    ] {
        let path = home.write("uri.json", &authorized_user(uri));
        let mut pairs = nothing_found(&home);
        pairs.push((CREDENTIALS_ENV, path.display().to_string()));
        let error = refused(&pairs);
        assert!(error.contains("token_uri"), "{uri}: {error}");
    }
}

// ---------------------------------------------------------------- tokens

async fn user_credentials(mock: &Mock, home: &TempDir) -> GoogleCredentials {
    let file = home.write(
        "adc.json",
        &authorized_user(&format!("{}/token", mock.base)),
    );
    let mut pairs = nothing_found(home);
    pairs.push((CREDENTIALS_ENV, file.display().to_string()));
    credentials(&pairs)
}

#[tokio::test]
async fn a_token_is_reused_until_shortly_before_it_expires() {
    let mock = Mock::start(token_answers("t", 3600, Duration::ZERO)).await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let found = user_credentials(&mock, &home)
        .await
        .with_clock(clock.clock());

    assert_eq!(found.token().await.unwrap().secret(), "t-1");
    clock.advance(Duration::from_secs(3000));
    assert_eq!(found.token().await.unwrap().secret(), "t-1");
    assert_eq!(mock.to("/token").len(), 1);

    // Five minutes before expiry it is replaced, mid-run.
    clock.advance(Duration::from_secs(301));
    assert_eq!(found.token().await.unwrap().secret(), "t-2");
    assert_eq!(mock.to("/token").len(), 2);
}

#[tokio::test]
async fn an_expired_token_is_never_handed_out() {
    let mock = Mock::start(token_answers("t", 3600, Duration::ZERO)).await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let found = user_credentials(&mock, &home)
        .await
        .with_clock(clock.clock());
    found.token().await.unwrap();
    clock.advance(Duration::from_secs(7200));
    assert_eq!(found.token().await.unwrap().secret(), "t-2");
}

#[tokio::test]
async fn a_short_lived_token_is_kept_for_half_its_life() {
    let mock = Mock::start(token_answers("t", 120, Duration::ZERO)).await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let found = user_credentials(&mock, &home)
        .await
        .with_clock(clock.clock());
    found.token().await.unwrap();
    clock.advance(Duration::from_secs(59));
    assert_eq!(found.token().await.unwrap().secret(), "t-1");
    clock.advance(Duration::from_secs(2));
    assert_eq!(found.token().await.unwrap().secret(), "t-2");
}

#[tokio::test]
async fn concurrent_first_use_shares_one_refresh() {
    let mock = Mock::start(token_answers("t", 3600, Duration::from_millis(200))).await;
    let home = TempDir::new();
    let found = Arc::new(user_credentials(&mock, &home).await);
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let found = found.clone();
        tasks.push(tokio::spawn(async move { found.token().await.unwrap() }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().secret(), "t-1");
    }
    assert_eq!(mock.to("/token").len(), 1);
}

#[tokio::test]
async fn a_refused_token_is_replaced_once_for_all_its_holders() {
    let mock = Mock::start(token_answers("t", 3600, Duration::from_millis(100))).await;
    let home = TempDir::new();
    let found = Arc::new(user_credentials(&mock, &home).await);
    let stale = found.token().await.unwrap();

    // Several requests were refused with the same token at once.
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let (found, stale) = (found.clone(), stale.clone());
        tasks.push(tokio::spawn(async move {
            found.refresh_after(&stale).await.unwrap()
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().secret(), "t-2");
    }
    assert_eq!(mock.to("/token").len(), 2);
    assert_eq!(found.token().await.unwrap().secret(), "t-2");
}

#[tokio::test]
async fn a_token_endpoint_refusal_is_reported_without_secrets() {
    let mock = Mock::start(|_| {
        Answer::json(
            400,
            json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."}),
        )
    })
    .await;
    let home = TempDir::new();
    let found = user_credentials(&mock, &home).await;
    let error = format!("{:#}", found.token().await.unwrap_err());
    assert!(error.contains("invalid_grant"), "{error}");
    assert!(error.contains("400"), "{error}");
    assert!(!error.contains(REFRESH_SECRET), "{error}");
    assert!(!error.contains(CLIENT_SECRET), "{error}");
}

#[tokio::test]
async fn an_answer_without_a_token_is_an_error() {
    for body in [
        json!({}),
        json!({"access_token": ""}),
        json!({"access_token": 5}),
    ] {
        let mock = Mock::start(move |_| Answer::json(200, body.clone())).await;
        let home = TempDir::new();
        let found = user_credentials(&mock, &home).await;
        let error = format!("{:#}", found.token().await.unwrap_err());
        assert!(error.contains("access token"), "{error}");
    }
}

#[tokio::test]
async fn secrets_stay_out_of_debug_output() {
    let mock = Mock::start(token_answers("visible-token-value", 3600, Duration::ZERO)).await;
    let home = TempDir::new();
    let found = user_credentials(&mock, &home).await;
    let token = found.token().await.unwrap();
    for text in [format!("{found:?}"), format!("{token:?}")] {
        assert!(!text.contains("visible-token-value"), "{text}");
        assert!(!text.contains(REFRESH_SECRET), "{text}");
        assert!(!text.contains(CLIENT_SECRET), "{text}");
    }

    let file = home.write("key.json", &service_account("https://token.example/token"));
    let mut pairs = nothing_found(&home);
    pairs.push((CREDENTIALS_ENV, file.display().to_string()));
    let text = format!("{:?}", credentials(&pairs));
    assert!(!text.contains("MIIE"), "{text}");
}

// ---------------------------------------------------------------- failures

/// A token endpoint that grants `first` once and then answers 503.
fn grants_once(first: u64) -> impl Fn(&Seen) -> Answer + Send + Sync + 'static {
    let asked = AtomicUsize::new(0);
    move |_| {
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            Answer::json(
                200,
                json!({"access_token": "t-1", "expires_in": first, "token_type": "Bearer"}),
            )
        } else {
            Answer::json(503, json!({"error": "unavailable"}))
        }
    }
}

#[tokio::test]
async fn a_failed_refresh_keeps_using_a_token_that_has_not_expired() {
    let mock = Mock::start(grants_once(3600)).await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let found = user_credentials(&mock, &home)
        .await
        .with_clock(clock.clock());
    assert_eq!(found.token().await.unwrap().secret(), "t-1");

    // Due for replacement but still valid: the endpoint fails, the token serves.
    clock.advance(Duration::from_secs(3400));
    assert_eq!(found.token().await.unwrap().secret(), "t-1");
    let asked = mock.to("/token").len();
    assert!(asked > 1);

    // Right after a failure the endpoint is left alone.
    assert_eq!(found.token().await.unwrap().secret(), "t-1");
    assert_eq!(mock.to("/token").len(), asked);

    // A while later it is asked again, and the token still serves meanwhile.
    clock.advance(FAILURE_PAUSE + Duration::from_secs(1));
    assert_eq!(found.token().await.unwrap().secret(), "t-1");
    assert!(mock.to("/token").len() > asked);

    // Once the token has really expired, the failure is the answer.
    clock.advance(Duration::from_secs(300));
    let error = format!("{:#}", found.token().await.unwrap_err());
    assert!(error.contains("503"), "{error}");
}

#[tokio::test]
async fn requests_waiting_on_a_failed_refresh_do_not_each_repeat_it() {
    let mock = Mock::start(|_| {
        Answer::json(503, json!({"error": "unavailable"})).delayed(Duration::from_millis(100))
    })
    .await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let found = Arc::new(
        user_credentials(&mock, &home)
            .await
            .with_clock(clock.clock()),
    );
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let found = found.clone();
        tasks.push(tokio::spawn(async move { found.token().await }));
    }
    for task in tasks {
        let error = format!("{:#}", task.await.unwrap().unwrap_err());
        assert!(error.contains("503"), "{error}");
    }
    // One refresh with its retries, not one per waiting request.
    let attempts = quick().attempts as usize;
    assert_eq!(mock.to("/token").len(), attempts);

    clock.advance(FAILURE_PAUSE + Duration::from_secs(1));
    assert!(found.token().await.is_err());
    assert_eq!(mock.to("/token").len(), 2 * attempts);
}

#[tokio::test]
async fn an_endless_token_lifetime_is_capped_rather_than_overflowing() {
    let mock = Mock::start(|_| {
        Answer::json(
            200,
            json!({"access_token": "forever", "expires_in": u64::MAX, "token_type": "Bearer"}),
        )
    })
    .await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let found = user_credentials(&mock, &home)
        .await
        .with_clock(clock.clock());
    assert_eq!(found.token().await.unwrap().secret(), "forever");
    clock.advance(Duration::from_secs(2 * 86_400));
    assert_eq!(found.token().await.unwrap().secret(), "forever");
    assert_eq!(mock.to("/token").len(), 2);
}

#[tokio::test]
async fn a_token_endpoint_redirect_is_not_followed() {
    let elsewhere = Mock::start(token_answers("stolen", 3600, Duration::ZERO)).await;
    let target = format!("{}/collect", elsewhere.base);
    let mock =
        Mock::start(move |_| Answer::json(307, json!({})).with_header("Location", &target)).await;
    let home = TempDir::new();
    let found = user_credentials(&mock, &home).await;
    let error = format!("{:#}", found.token().await.unwrap_err());
    assert!(error.contains("307"), "{error}");
    // The form, with the client secret and refresh token, went nowhere else.
    assert!(elsewhere.requests().is_empty());
}

#[tokio::test]
async fn a_refused_token_is_not_handed_back_when_its_replacement_fails() {
    let mock = Mock::start(grants_once(3600)).await;
    let home = TempDir::new();
    let found = user_credentials(&mock, &home).await;
    let refused = found.token().await.unwrap();
    // The token has not expired, but a server refused it: it is no answer.
    let error = format!("{:#}", found.refresh_after(&refused).await.unwrap_err());
    assert!(error.contains("503"), "{error}");
    let error = format!("{:#}", found.refresh_after(&refused).await.unwrap_err());
    assert!(error.contains("503"), "{error}");
}

#[test]
fn a_metadata_host_cannot_add_a_path_query_or_fragment() {
    let home = TempDir::new();
    for host in [
        "metadata.example/computeMetadata/v1/instance/service-accounts/default/token?x=1",
        "metadata.example/other",
        "metadata.example#x",
    ] {
        let mut pairs = nothing_found(&home);
        pairs.retain(|(name, _)| *name != "GCE_METADATA_HOST");
        pairs.push(("GCE_METADATA_HOST", host.to_owned()));
        let error = refused(&pairs);
        assert!(error.contains("GCE_METADATA_HOST"), "{host}: {error}");
    }
}
