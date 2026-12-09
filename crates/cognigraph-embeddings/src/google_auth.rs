//! Google access tokens from Application Default Credentials, for Gemini on
//! Vertex AI.
//!
//! The sources are tried in the order Google's own libraries use: the file
//! named by `GOOGLE_APPLICATION_CREDENTIALS`, the gcloud ADC file, then the
//! metadata server of a Compute Engine VM or a GKE pod. A file holds
//! `authorized_user` credentials (a refresh token, exchanged at the token
//! endpoint) or `service_account` credentials (a JWT signed with the account's
//! RS256 key, granted at the token endpoint); a file of any other type is
//! refused, naming it.
//!
//! A token is cached and replaced shortly before it expires; callers that find
//! it stale at the same time wait for one shared refresh. Access tokens,
//! refresh tokens, client secrets and keys never appear in errors, logs or
//! `Debug` output.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;

/// The variable that names a credentials file.
pub const CREDENTIALS_ENV: &str = "GOOGLE_APPLICATION_CREDENTIALS";
/// Moves the metadata server (`host` or `host:port`), as Google's libraries allow.
const METADATA_HOST_ENV: &str = "GCE_METADATA_HOST";
const METADATA_HOST: &str = "metadata.google.internal";
const METADATA_TOKEN_PATH: &str = "/computeMetadata/v1/instance/service-accounts/default/token";
const ADC_FILE: &str = "application_default_credentials.json";
const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const JWT_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// How long a signed service account assertion is valid (Google's maximum).
const ASSERTION_LIFETIME_SECS: u64 = 3600;
/// A token is replaced this long before it expires, or at half its life if
/// it was issued for less than twice this.
const REFRESH_MARGIN: Duration = Duration::from_secs(300);
/// After a failed token request the endpoint is left alone this long: a token
/// that has not expired keeps serving, and requests that find none fail at
/// once instead of each repeating the request.
const FAILURE_PAUSE: Duration = Duration::from_secs(10);
/// Longest lifetime believed from a token endpoint (Google's tokens last an
/// hour); a larger `expires_in` is taken as this.
const MAX_LIFETIME_SECS: u64 = 86_400;
/// Lifetime assumed when a token endpoint does not say.
const UNSTATED_LIFETIME_SECS: u64 = 300;
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
/// A metadata server answers at once or is not there.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Longest error text kept from a token endpoint's answer.
const DETAIL_LIMIT: usize = 200;

pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// An OAuth access token. `Debug` does not show its value.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(String);

impl AccessToken {
    pub(crate) fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(<redacted>)")
    }
}

enum Source {
    AuthorizedUser {
        client_id: String,
        client_secret: String,
        refresh_token: String,
        token_uri: String,
        quota_project: Option<String>,
    },
    ServiceAccount {
        client_email: String,
        key_id: Option<String>,
        key: Box<RsaKeyPair>,
        token_uri: String,
    },
    Metadata {
        url: String,
    },
}

struct Cached {
    token: AccessToken,
    /// When it is replaced: shortly before it expires.
    fresh_until: Instant,
    /// When it stops working.
    expires_at: Instant,
}

/// The last token, and the last failed attempt to get one.
#[derive(Default)]
struct TokenState {
    cached: Option<Cached>,
    /// When the last token request failed, and its error.
    failure: Option<(Instant, String)>,
}

impl TokenState {
    /// The cached token if it still works at `now` and is not `refused`.
    fn usable(&self, now: Instant, refused: Option<&AccessToken>) -> Option<AccessToken> {
        self.cached
            .as_ref()
            .filter(|cached| now < cached.expires_at && Some(&cached.token) != refused)
            .map(|cached| cached.token.clone())
    }

    /// The error of a token request that failed less than [`FAILURE_PAUSE`] ago.
    fn recent_failure(&self, now: Instant) -> Option<anyhow::Error> {
        self.failure
            .as_ref()
            .filter(|(at, _)| now < *at + FAILURE_PAUSE)
            .map(|(_, message)| anyhow!("{message}"))
    }
}

/// Credentials found by the Application Default Credentials search, and the
/// access token they last produced.
pub struct GoogleCredentials {
    source: Source,
    /// Where the credentials were found, for messages.
    origin: String,
    client: reqwest::Client,
    retry: crate::RetryPolicy,
    cache: tokio::sync::Mutex<TokenState>,
    clock: Clock,
}

impl fmt::Debug for GoogleCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleCredentials")
            .field("kind", &self.kind())
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

impl GoogleCredentials {
    /// Search the process environment.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Search with the settings `lookup` answers: `GOOGLE_APPLICATION_CREDENTIALS`,
    /// `CLOUDSDK_CONFIG`, `HOME` (`APPDATA` on Windows) and `GCE_METADATA_HOST`.
    /// A file that is found must be usable; the metadata server is only asked
    /// for a token later, by [`Self::token`].
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let set = |name: &str| lookup(name).filter(|value| !value.trim().is_empty());
        let (source, origin) = if let Some(path) = set(CREDENTIALS_ENV) {
            let path = PathBuf::from(path);
            let origin = format!("the {CREDENTIALS_ENV} file {}", path.display());
            let text = std::fs::read_to_string(&path).with_context(|| {
                format!(
                    "{CREDENTIALS_ENV} names {}, which cannot be read",
                    path.display()
                )
            })?;
            (parse(&text, &origin)?, origin)
        } else if let Some(path) = gcloud_file(&set).filter(|path| path.exists()) {
            let origin = format!(
                "the gcloud Application Default Credentials file {}",
                path.display()
            );
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("{origin} cannot be read"))?;
            (parse(&text, &origin)?, origin)
        } else {
            let host = set(METADATA_HOST_ENV).unwrap_or_else(|| METADATA_HOST.to_owned());
            let mut url =
                reqwest::Url::parse(&format!("http://{}{METADATA_TOKEN_PATH}", host.trim()))
                    .ok()
                    .filter(|url| {
                        url.host_str().is_some()
                            && url.path() == METADATA_TOKEN_PATH
                            && url.query().is_none()
                            && url.fragment().is_none()
                    })
                    .with_context(|| format!("{METADATA_HOST_ENV} must be a host or host:port"))?;
            // Ask for the scope Vertex AI needs rather than the machine's access scopes.
            url.query_pairs_mut().append_pair("scopes", SCOPE);
            let url = url.to_string();
            let origin = format!(
                "the metadata server at {host} (no {CREDENTIALS_ENV} is set and there is no \
                 gcloud Application Default Credentials file)"
            );
            (Source::Metadata { url }, origin)
        };
        // Token requests carry secrets: a redirect is not followed, since it
        // would send the form elsewhere, and the metadata server, which is
        // plain HTTP on the machine's own network, is never asked through a proxy.
        let mut client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOKEN_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if matches!(source, Source::Metadata { .. }) {
            client = client.no_proxy();
        }
        let client = client
            .build()
            .context("Failed to build the HTTP client for Google credentials")?;
        Ok(Self {
            source,
            origin,
            client,
            retry: crate::RetryPolicy::default(),
            cache: tokio::sync::Mutex::new(TokenState::default()),
            clock: Arc::new(Instant::now),
        })
    }

    /// Replace the retry policy for token requests (the default retries twice).
    pub fn with_retry(mut self, retry: crate::RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// `authorized_user`, `service_account` or `metadata server`.
    pub fn kind(&self) -> &'static str {
        match self.source {
            Source::AuthorizedUser { .. } => "authorized_user",
            Source::ServiceAccount { .. } => "service_account",
            Source::Metadata { .. } => "metadata server",
        }
    }

    /// Where the credentials were found.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The project user credentials bill API use to: the file's quota
    /// project, else `fallback`. Service accounts and the metadata server
    /// bill their own project, so they name none.
    pub(crate) fn user_project<'a>(&'a self, fallback: &'a str) -> Option<&'a str> {
        match &self.source {
            Source::AuthorizedUser { quota_project, .. } => {
                Some(quota_project.as_deref().unwrap_or(fallback))
            }
            _ => None,
        }
    }

    /// A token valid for a while yet: the cached one, or a new one. When a
    /// new one cannot be had, a cached token that has not expired serves.
    pub async fn token(&self) -> Result<AccessToken> {
        let mut state = self.cache.lock().await;
        let now = (self.clock)();
        if let Some(cached) = state.cached.as_ref()
            && now < cached.fresh_until
        {
            return Ok(cached.token.clone());
        }
        if let Some(failure) = state.recent_failure(now) {
            return state.usable(now, None).ok_or(failure);
        }
        self.refill(&mut state, None).await
    }

    /// A token other than `stale`, which a server refused. Callers refused
    /// with the same token share the one replacement.
    pub(crate) async fn refresh_after(&self, stale: &AccessToken) -> Result<AccessToken> {
        let mut state = self.cache.lock().await;
        let now = (self.clock)();
        if let Some(cached) = state.cached.as_ref()
            && cached.token != *stale
            && now < cached.fresh_until
        {
            return Ok(cached.token.clone());
        }
        if let Some(failure) = state.recent_failure(now) {
            return state.usable(now, Some(stale)).ok_or(failure);
        }
        self.refill(&mut state, Some(stale)).await
    }

    /// Ask for a new token. If that fails, the failure is remembered for
    /// [`FAILURE_PAUSE`] and a cached token that still works (and is not
    /// `refused`) serves instead.
    async fn refill(
        &self,
        state: &mut TokenState,
        refused: Option<&AccessToken>,
    ) -> Result<AccessToken> {
        let asked = (self.clock)();
        match self
            .fetch()
            .await
            .with_context(|| format!("no Google access token from {}", self.origin))
        {
            Ok((token, lifetime)) => {
                let lifetime = Duration::from_secs(lifetime.min(MAX_LIFETIME_SECS));
                let margin = REFRESH_MARGIN.min(lifetime / 2);
                state.cached = Some(Cached {
                    token: token.clone(),
                    fresh_until: asked + (lifetime - margin),
                    expires_at: asked + lifetime,
                });
                state.failure = None;
                Ok(token)
            }
            Err(error) => {
                let now = (self.clock)();
                state.failure = Some((now, format!("{error:#}")));
                match state.usable(now, refused) {
                    Some(token) => {
                        tracing::warn!(
                            error = %format!("{error:#}"),
                            "Google access token not renewed; the current one serves until it expires"
                        );
                        Ok(token)
                    }
                    None => Err(error),
                }
            }
        }
    }

    /// Ask the source for a token; returns it and its lifetime in seconds.
    async fn fetch(&self) -> Result<(AccessToken, u64)> {
        let (sent, endpoint) = match &self.source {
            Source::AuthorizedUser {
                client_id,
                client_secret,
                refresh_token,
                token_uri,
                ..
            } => {
                let form = [
                    ("grant_type", "refresh_token"),
                    ("client_id", client_id.as_str()),
                    ("client_secret", client_secret.as_str()),
                    ("refresh_token", refresh_token.as_str()),
                ];
                let sent = self
                    .retry
                    .send(|| self.client.post(token_uri).form(&form))
                    .await;
                (sent, "the token endpoint")
            }
            Source::ServiceAccount {
                client_email,
                key_id,
                key,
                token_uri,
            } => {
                let assertion = assertion(client_email, key_id.as_deref(), key, token_uri)?;
                let form = [("grant_type", JWT_GRANT), ("assertion", assertion.as_str())];
                let sent = self
                    .retry
                    .send(|| self.client.post(token_uri).form(&form))
                    .await;
                (sent, "the token endpoint")
            }
            Source::Metadata { url } => {
                let sent = self
                    .retry
                    .send(|| self.client.get(url).header("Metadata-Flavor", "Google"))
                    .await;
                (sent, "the metadata server")
            }
        };
        // A request error names the URL, which holds no secret; the form is not in it.
        let response = sent.with_context(|| format!("{endpoint} did not answer"))?;
        let status = response.status();
        if !status.is_success() {
            let body = crate::provider_error::error_body(response).await;
            bail!(
                "{endpoint} refused the request ({status}){}",
                refusal_detail(&body)
            );
        }
        let body = response
            .text()
            .await
            .with_context(|| format!("the answer of {endpoint} could not be read"))?;
        #[derive(Deserialize)]
        struct Granted {
            access_token: String,
            expires_in: Option<u64>,
        }
        let granted = serde_json::from_str::<Granted>(&body)
            .ok()
            .filter(|granted| !granted.access_token.is_empty())
            .ok_or_else(|| anyhow!("{endpoint} answered without an access token"))?;
        Ok((
            AccessToken(granted.access_token),
            granted.expires_in.unwrap_or(UNSTATED_LIFETIME_SECS),
        ))
    }
}

/// The OAuth `error` and `error_description` of a refusal, cut short. Other
/// text in the body is not repeated.
fn refusal_detail(body: &str) -> String {
    #[derive(Deserialize)]
    struct Refusal {
        error: Option<serde_json::Value>,
        error_description: Option<String>,
    }
    let Ok(refusal) = serde_json::from_str::<Refusal>(body) else {
        return String::new();
    };
    let error = match refusal.error {
        Some(serde_json::Value::String(code)) => Some(code),
        // Google APIs nest `{"error": {"message": ...}}`.
        Some(serde_json::Value::Object(object)) => object
            .get("message")
            .and_then(|message| message.as_str())
            .map(str::to_owned),
        _ => None,
    };
    let parts: Vec<String> = [error, refusal.error_description]
        .into_iter()
        .flatten()
        .map(|text| printable(&text))
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(": {}", parts.join(": "))
    }
}

/// At most [`DETAIL_LIMIT`] characters, control characters dropped.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(DETAIL_LIMIT)
        .collect()
}

/// Where gcloud keeps its Application Default Credentials.
fn gcloud_file(set: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(directory) = set("CLOUDSDK_CONFIG") {
        return Some(Path::new(&directory).join(ADC_FILE));
    }
    if cfg!(windows) {
        set("APPDATA").map(|appdata| Path::new(&appdata).join("gcloud").join(ADC_FILE))
    } else {
        set("HOME").map(|home| Path::new(&home).join(".config/gcloud").join(ADC_FILE))
    }
}

/// The fields of a credentials file that are read. Every one is optional
/// here so a missing field is named rather than reported by the parser.
#[derive(Deserialize)]
struct CredentialsFile {
    #[serde(rename = "type")]
    kind: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    refresh_token: Option<String>,
    quota_project_id: Option<String>,
    client_email: Option<String>,
    private_key: Option<String>,
    private_key_id: Option<String>,
    token_uri: Option<String>,
}

fn parse(text: &str, origin: &str) -> Result<Source> {
    // Only the position is reported: a parser message can quote a value.
    let file: CredentialsFile = serde_json::from_str(text).map_err(|error| {
        anyhow!(
            "{origin} is not valid JSON credentials (line {}, column {})",
            error.line(),
            error.column()
        )
    })?;
    let Some(kind) = file.kind.as_deref() else {
        bail!("{origin} has no `type`; expected authorized_user or service_account");
    };
    let required = |value: &Option<String>, field: &str| -> Result<String> {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("the {kind} credentials in {origin} have no {field}"))
    };
    let token_uri = token_uri(file.token_uri.as_deref())
        .with_context(|| format!("the {kind} credentials in {origin}"))?;
    match kind {
        "authorized_user" => Ok(Source::AuthorizedUser {
            client_id: required(&file.client_id, "client_id")?,
            client_secret: required(&file.client_secret, "client_secret")?,
            refresh_token: required(&file.refresh_token, "refresh_token")?,
            token_uri,
            quota_project: file
                .quota_project_id
                .filter(|project| !project.trim().is_empty()),
        }),
        "service_account" => {
            let client_email = required(&file.client_email, "client_email")?;
            let pem = required(&file.private_key, "private_key")?;
            let key = rsa_key(&pem).ok_or_else(|| {
                anyhow!(
                    "the private_key of the service_account credentials in {origin} \
                     is not an RSA private key in PEM"
                )
            })?;
            Ok(Source::ServiceAccount {
                client_email,
                key_id: file.private_key_id.filter(|id| !id.trim().is_empty()),
                key: Box::new(key),
                token_uri,
            })
        }
        other => bail!(
            "{origin} holds `{}` credentials, which are not supported; use an \
             authorized_user or service_account file, or the metadata server",
            printable(other)
        ),
    }
}

/// The file's token endpoint, Google's when it names none. Secrets go to it,
/// so plain HTTP is accepted only to the machine itself (a local test endpoint).
fn token_uri(given: Option<&str>) -> Result<String> {
    let Some(given) = given.map(str::trim).filter(|uri| !uri.is_empty()) else {
        return Ok(GOOGLE_TOKEN_URI.to_owned());
    };
    let url = reqwest::Url::parse(given).map_err(|_| anyhow!("token_uri is not a URL"))?;
    let host = url.host_str().unwrap_or_default();
    let loopback = host == "localhost"
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    match url.scheme() {
        "https" if !host.is_empty() => Ok(url.to_string()),
        "http" if loopback => Ok(url.to_string()),
        _ => bail!("token_uri must be an https URL"),
    }
}

/// A PKCS#8 (`PRIVATE KEY`) or PKCS#1 (`RSA PRIVATE KEY`) RSA key in PEM.
fn rsa_key(pem: &str) -> Option<RsaKeyPair> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    let der = STANDARD.decode(body).ok()?;
    RsaKeyPair::from_pkcs8(&der)
        .or_else(|_| RsaKeyPair::from_der(&der))
        .ok()
}

/// A signed JWT that asks `token_uri` for a cloud-platform token.
fn assertion(
    client_email: &str,
    key_id: Option<&str>,
    key: &RsaKeyPair,
    token_uri: &str,
) -> Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("the system clock is before 1970")?
        .as_secs();
    let mut header = serde_json::json!({"alg": "RS256", "typ": "JWT"});
    if let Some(key_id) = key_id {
        header["kid"] = key_id.into();
    }
    let claims = serde_json::json!({
        "iss": client_email,
        "scope": SCOPE,
        "aud": token_uri,
        "iat": now,
        "exp": now + ASSERTION_LIFETIME_SECS,
    });
    let signed = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|_| anyhow!("the service account assertion could not be signed"))?;
    Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

#[cfg(test)]
#[path = "google_auth_tests.rs"]
pub(crate) mod tests;
