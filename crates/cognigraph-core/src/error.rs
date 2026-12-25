use thiserror::Error;

#[derive(Error, Debug)]
pub enum CogniGraphError {
    #[error("Document not found: {collection}/{key}")]
    DocumentNotFound { collection: String, key: String },

    #[error("Collection not found: {0}")]
    CollectionNotFound(String),

    #[error("Document conflict: {0}")]
    DocumentConflict(String),

    /// A write would give two documents the same value under a unique
    /// index. `existing` is the key that already holds the value.
    #[error(
        "Unique constraint `{index}` on `{collection}` violated: {collection}/{existing} already holds the value"
    )]
    UniqueViolation {
        collection: String,
        index: String,
        existing: String,
    },

    #[error("Capacity exceeded: {0}")]
    CapacityExceeded(String),

    #[error("Database connection error: {0}")]
    ConnectionError(String),

    /// A stored record exists but cannot be read, for example one written
    /// by another version or edited out of band. It is never treated as an
    /// absent record.
    #[error("Stored record cannot be read: {0}")]
    UnreadableRecord(String),

    #[error("Query execution error: {0}")]
    QueryError(String),

    /// A query stopped at one of its execution budgets. The request was
    /// understood and would fail the same way again, so API layers answer
    /// 422 and name the budget.
    #[error("Query budget exceeded: {message}")]
    QueryBudgetExceeded {
        /// `source_rows`, `intermediate_rows`, `memory` or `time`.
        budget: String,
        limit: u64,
        /// `rows`, `bytes` or `ms`.
        unit: String,
        message: String,
    },

    #[error("Authentication error: {0}")]
    AuthError(String),

    /// The password opens accounts of this name in more than one tenant and
    /// the caller named none. Given only to a caller holding the password;
    /// answered 401 with its own code so a client can ask for the tenant.
    #[error(
        "Authentication error: these credentials open accounts in more than one tenant; sign in with `tenant`"
    )]
    TenantRequired,

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("enterprise_feature_required: {0}")]
    EnterpriseFeatureRequired(String),

    #[error("Embedding error: {0}")]
    EmbeddingError(String),

    /// A configured embedding or completion provider failed, or answered
    /// with something unusable. The upstream text is logged where the
    /// failure is caught and is never part of this error; API layers answer
    /// 502 with this fixed text.
    #[error("The {provider} provider failed; the server log has the details")]
    ProviderUnavailable {
        /// `embedding` or `completion`.
        provider: &'static str,
    },

    /// An optional provider the request needs is not configured on this
    /// server. It is the server's configuration, not a failure: API layers
    /// answer 503 with this fixed text, which names the setting.
    #[error("No {provider} provider is configured; set {setting}")]
    ProviderNotConfigured {
        /// `embedding` or `completion`.
        provider: &'static str,
        /// The environment variable that configures it.
        setting: &'static str,
    },

    #[error("Serialization error: {0}")]
    SerializationError(#[from] serde_json::Error),

    #[error("Backend error: {0}")]
    BackendError(String),

    #[error("Lua script error: {0}")]
    LuaError(String),

    #[error("Validation error: {0}")]
    ValidationError(String),

    /// A Lua script failed for a reason in the script itself. API layers
    /// answer 400 for [`ScriptErrorKind::Syntax`] and 422 for the others,
    /// with a `code` that names the kind.
    #[error("Lua script error: {message}")]
    ScriptError {
        kind: ScriptErrorKind,
        message: String,
    },

    /// An error raised inside a named operation, such as a Lua binding. It
    /// reads as "operation: error"; API layers answer as they would for the
    /// error it wraps (see [`CogniGraphError::innermost`]).
    #[error("{operation}: {source}")]
    InOperation {
        operation: String,
        source: Box<CogniGraphError>,
    },

    /// The error that ended a Lua script, with what is known about the place
    /// it was raised at. It reads as the error it wraps; API layers answer as
    /// they would for that one and add the rest in fields of their own.
    #[error("{source}")]
    InScript {
        source: Box<CogniGraphError>,
        /// The line of the script.
        line: Option<u32>,
        /// The Lua calls that led there.
        traceback: Option<String>,
        /// The table the script raised.
        raised: Option<Box<serde_json::Value>>,
    },
}

/// Why a Lua script failed, when the failure is the script's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptErrorKind {
    /// The script text does not parse.
    Syntax,
    /// The script raised an error, or called something in a way it refuses.
    Runtime,
    /// The script ran into its instruction limit or time budget.
    Limit,
}

impl CogniGraphError {
    /// The error that decides how to answer: the one an
    /// [`InOperation`](Self::InOperation) or [`InScript`](Self::InScript)
    /// wraps, at any depth, or this one.
    pub fn innermost(&self) -> &CogniGraphError {
        match self {
            Self::InOperation { source, .. } | Self::InScript { source, .. } => source.innermost(),
            other => other,
        }
    }
}

/// A copy is the same variant with the same text. `serde_json::Error` cannot
/// be copied, so a serialization error is rebuilt from its text, which
/// already holds the line and column.
impl Clone for CogniGraphError {
    fn clone(&self) -> Self {
        use serde::de::Error as _;
        match self {
            Self::DocumentNotFound { collection, key } => Self::DocumentNotFound {
                collection: collection.clone(),
                key: key.clone(),
            },
            Self::CollectionNotFound(m) => Self::CollectionNotFound(m.clone()),
            Self::DocumentConflict(m) => Self::DocumentConflict(m.clone()),
            Self::UniqueViolation {
                collection,
                index,
                existing,
            } => Self::UniqueViolation {
                collection: collection.clone(),
                index: index.clone(),
                existing: existing.clone(),
            },
            Self::CapacityExceeded(m) => Self::CapacityExceeded(m.clone()),
            Self::ConnectionError(m) => Self::ConnectionError(m.clone()),
            Self::UnreadableRecord(m) => Self::UnreadableRecord(m.clone()),
            Self::QueryError(m) => Self::QueryError(m.clone()),
            Self::QueryBudgetExceeded {
                budget,
                limit,
                unit,
                message,
            } => Self::QueryBudgetExceeded {
                budget: budget.clone(),
                limit: *limit,
                unit: unit.clone(),
                message: message.clone(),
            },
            Self::AuthError(m) => Self::AuthError(m.clone()),
            Self::Forbidden(m) => Self::Forbidden(m.clone()),
            Self::EnterpriseFeatureRequired(m) => Self::EnterpriseFeatureRequired(m.clone()),
            Self::EmbeddingError(m) => Self::EmbeddingError(m.clone()),
            Self::ProviderUnavailable { provider } => Self::ProviderUnavailable { provider },
            Self::TenantRequired => Self::TenantRequired,
            Self::ProviderNotConfigured { provider, setting } => {
                Self::ProviderNotConfigured { provider, setting }
            }
            Self::SerializationError(error) => {
                Self::SerializationError(serde_json::Error::custom(error.to_string()))
            }
            Self::BackendError(m) => Self::BackendError(m.clone()),
            Self::LuaError(m) => Self::LuaError(m.clone()),
            Self::ValidationError(m) => Self::ValidationError(m.clone()),
            Self::ScriptError { kind, message } => Self::ScriptError {
                kind: *kind,
                message: message.clone(),
            },
            Self::InOperation { operation, source } => Self::InOperation {
                operation: operation.clone(),
                source: source.clone(),
            },
            Self::InScript {
                source,
                line,
                traceback,
                raised,
            } => Self::InScript {
                source: source.clone(),
                line: *line,
                traceback: traceback.clone(),
                raised: raised.clone(),
            },
        }
    }
}

pub type Result<T> = std::result::Result<T, CogniGraphError>;

#[cfg(test)]
#[path = "error_context_tests.rs"]
mod context_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_document_not_found() {
        let err = CogniGraphError::DocumentNotFound {
            collection: "docs".into(),
            key: "123".into(),
        };
        assert_eq!(format!("{err}"), "Document not found: docs/123");
    }

    #[test]
    fn display_collection_not_found() {
        let err = CogniGraphError::CollectionNotFound("users".into());
        assert_eq!(format!("{err}"), "Collection not found: users");
    }

    #[test]
    fn display_capacity_exceeded() {
        let err = CogniGraphError::CapacityExceeded("durable job queue is full".into());
        assert_eq!(
            format!("{err}"),
            "Capacity exceeded: durable job queue is full"
        );
    }

    #[test]
    fn display_connection_error() {
        let err = CogniGraphError::ConnectionError("timeout".into());
        assert_eq!(format!("{err}"), "Database connection error: timeout");
    }

    #[test]
    fn display_query_error() {
        let err = CogniGraphError::QueryError("syntax".into());
        assert_eq!(format!("{err}"), "Query execution error: syntax");
    }

    #[test]
    fn display_auth_error() {
        let err = CogniGraphError::AuthError("invalid token".into());
        assert_eq!(format!("{err}"), "Authentication error: invalid token");
    }

    #[test]
    fn display_embedding_error() {
        let err = CogniGraphError::EmbeddingError("dim mismatch".into());
        assert_eq!(format!("{err}"), "Embedding error: dim mismatch");
    }

    #[test]
    fn display_backend_error() {
        let err = CogniGraphError::BackendError("unavailable".into());
        assert_eq!(format!("{err}"), "Backend error: unavailable");
    }

    #[test]
    fn display_lua_error() {
        let err = CogniGraphError::LuaError("runtime fault".into());
        assert_eq!(format!("{err}"), "Lua script error: runtime fault");
    }

    #[test]
    fn display_validation_error() {
        let err = CogniGraphError::ValidationError("missing field".into());
        assert_eq!(format!("{err}"), "Validation error: missing field");
    }

    #[test]
    fn serialization_error_from_serde() {
        let bad_json = "not json";
        let serde_err = serde_json::from_str::<serde_json::Value>(bad_json).unwrap_err();
        let err = CogniGraphError::from(serde_err);
        let msg = format!("{err}");
        assert!(msg.starts_with("Serialization error:"));
    }

    #[test]
    fn error_is_debug() {
        let err = CogniGraphError::BackendError("test".into());
        let debug = format!("{:?}", err);
        assert!(debug.contains("BackendError"));
    }
}
