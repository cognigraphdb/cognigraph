//! Gemini on Vertex AI: the settings that turn it on, the endpoint each
//! location uses, and sending with a token from Application Default
//! Credentials ([`crate::google_auth`]).
//!
//! `COGNIGRAPH_GEMINI_VERTEX_PROJECT` turns Vertex mode on for the `gemini`
//! embedding provider and the Gemini completion lanes;
//! `COGNIGRAPH_GEMINI_VERTEX_LOCATION` defaults to `global`. A Gemini API key
//! or `GEMINI_BASE_URL` set as well is refused: neither can take effect.

use std::sync::Arc;

use anyhow::Result;
use reqwest::{RequestBuilder, Response, StatusCode};

use crate::google_auth::GoogleCredentials;

pub const PROJECT: &str = "COGNIGRAPH_GEMINI_VERTEX_PROJECT";
pub const LOCATION: &str = "COGNIGRAPH_GEMINI_VERTEX_LOCATION";
pub const DEFAULT_LOCATION: &str = "global";
/// Embedding requests one provider call keeps in flight (one text each).
pub const DEFAULT_EMBED_CONCURRENCY: usize = 8;

/// Where Vertex AI is called: a project and a location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexSettings {
    pub project: String,
    pub location: String,
}

/// A setting that cannot be used, and why (the text follows the name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingProblem {
    pub name: &'static str,
    pub problem: String,
}

impl SettingProblem {
    fn new(name: &'static str, problem: impl Into<String>) -> Self {
        Self {
            name,
            problem: problem.into(),
        }
    }
}

impl std::fmt::Display for SettingProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.name, self.problem)
    }
}

impl VertexSettings {
    /// Read the Vertex settings through `lookup` and refuse the combinations
    /// that cannot work. `None` when no project is set (Vertex mode off).
    pub fn read(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, Vec<SettingProblem>> {
        let set = |name: &str| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let location = set(LOCATION);
        let Some(project) = set(PROJECT) else {
            return match location {
                Some(_) => Err(vec![SettingProblem::new(
                    LOCATION,
                    format!("has no effect without {PROJECT}, which turns Vertex AI mode on"),
                )]),
                None => Ok(None),
            };
        };
        let mut problems = Vec::new();
        let settings = Self::new(&project, location.as_deref().unwrap_or(DEFAULT_LOCATION))
            .map_err(|problem| problems.push(problem))
            .ok();
        if set("GEMINI_API_KEY").is_some() {
            problems.push(SettingProblem::new(
                "GEMINI_API_KEY",
                format!(
                    "cannot be used with {PROJECT}: Vertex AI authenticates with Application \
                     Default Credentials, not an API key; unset one of them"
                ),
            ));
        }
        if set("GEMINI_BASE_URL").is_some() {
            problems.push(SettingProblem::new(
                "GEMINI_BASE_URL",
                format!(
                    "has no effect with {PROJECT}: Vertex AI requests go to the \
                     aiplatform.googleapis.com endpoint of {LOCATION}"
                ),
            ));
        }
        match settings {
            Some(settings) if problems.is_empty() => Ok(Some(settings)),
            _ => Err(problems),
        }
    }

    /// Check a project and a location that go into request URLs.
    pub fn new(project: &str, location: &str) -> Result<Self, SettingProblem> {
        if !project_id(project) {
            return Err(SettingProblem::new(
                PROJECT,
                "must be a Google Cloud project ID or number: lower-case letters, digits \
                 and hyphens, optionally after a domain and a colon",
            ));
        }
        if !location_id(location) {
            return Err(SettingProblem::new(
                LOCATION,
                "must be a Vertex AI location such as global or us-central1",
            ));
        }
        Ok(Self {
            project: project.to_owned(),
            location: location.to_owned(),
        })
    }

    /// The API origin: `global` has its own host, a region its regional one.
    pub fn origin(&self) -> String {
        if self.location == DEFAULT_LOCATION {
            "https://aiplatform.googleapis.com".to_owned()
        } else {
            format!("https://{}-aiplatform.googleapis.com", self.location)
        }
    }
}

/// `my-project`, `123456789012` or `example.com:my-project`.
fn project_id(text: &str) -> bool {
    let (domain, id) = text.rsplit_once(':').unwrap_or(("", text));
    let word = |part: &str, extra: &[u8]| {
        !part.is_empty()
            && part.len() <= 63
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || extra.contains(&b))
            && part.as_bytes()[0].is_ascii_alphanumeric()
            && part.as_bytes()[part.len() - 1].is_ascii_alphanumeric()
    };
    word(id, b"-") && (domain.is_empty() || word(domain, b"-."))
}

/// `global`, `us-central1`, `europe-west4`.
fn location_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 63
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && text.as_bytes()[0].is_ascii_lowercase()
        && text.as_bytes()[text.len() - 1].is_ascii_alphanumeric()
}

/// Vertex AI at one project and location, with the credentials its requests
/// carry. Clones share the credentials and their cached token.
#[derive(Clone, Debug)]
pub struct Vertex {
    settings: VertexSettings,
    origin: String,
    credentials: Arc<GoogleCredentials>,
}

impl Vertex {
    pub fn new(settings: VertexSettings, credentials: Arc<GoogleCredentials>) -> Self {
        Self {
            origin: settings.origin(),
            settings,
            credentials,
        }
    }

    /// Send to another origin (tests).
    #[cfg(test)]
    pub(crate) fn with_origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = origin.into();
        self
    }

    pub fn settings(&self) -> &VertexSettings {
        &self.settings
    }

    pub fn credentials(&self) -> &Arc<GoogleCredentials> {
        &self.credentials
    }

    /// `…/publishers/google/models/{model}:{method}`.
    pub(crate) fn model_url(&self, model: &str, method: &str) -> String {
        format!(
            "{}/v1/projects/{}/locations/{}/publishers/google/models/{model}:{method}",
            self.origin, self.settings.project, self.settings.location
        )
    }

    /// Send the request `build` makes with a bearer token, through `retry`.
    /// A 401 replaces the token once and sends again; a second 401 is the
    /// answer. The outer error is a token that could not be had (a provider
    /// failure); the inner one is the request's own.
    pub(crate) async fn send(
        &self,
        retry: &crate::RetryPolicy,
        build: impl Fn() -> RequestBuilder,
    ) -> Result<reqwest::Result<Response>> {
        let token = self
            .credentials
            .token()
            .await
            .map_err(crate::ProviderError::wrap)?;
        let sent = retry.send(|| self.authorize(build(), &token)).await;
        match sent {
            Ok(response) if response.status() == StatusCode::UNAUTHORIZED => {
                drop(response);
                let fresh = self
                    .credentials
                    .refresh_after(&token)
                    .await
                    .map_err(crate::ProviderError::wrap)?;
                Ok(retry.send(|| self.authorize(build(), &fresh)).await)
            }
            other => Ok(other),
        }
    }

    fn authorize(
        &self,
        request: RequestBuilder,
        token: &crate::google_auth::AccessToken,
    ) -> RequestBuilder {
        let request = request.bearer_auth(token.secret());
        match self.credentials.user_project(&self.settings.project) {
            Some(project) => request.header("x-goog-user-project", project),
            None => request,
        }
    }
}

#[cfg(test)]
#[path = "vertex_tests.rs"]
mod vertex_tests;
