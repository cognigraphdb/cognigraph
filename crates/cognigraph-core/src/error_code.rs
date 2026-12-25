//! A stable name for each kind of error.

use crate::{CogniGraphError, ScriptErrorKind};

impl CogniGraphError {
    /// What went wrong, as a name a program can test for. An error in an
    /// operation or a script has the code of the error it wraps. API layers
    /// answer some of these as `code`; a Lua script finds all of them on the
    /// errors it catches.
    pub fn code(&self) -> &'static str {
        match self {
            Self::DocumentNotFound { .. } => "document_not_found",
            Self::CollectionNotFound(_) => "collection_not_found",
            Self::DocumentConflict(_) => "document_conflict",
            Self::UniqueViolation { .. } => "unique_violation",
            Self::CapacityExceeded(_) => "capacity_exceeded",
            Self::ConnectionError(_) => "unavailable",
            Self::UnreadableRecord(_) => "unreadable_record",
            Self::QueryBudgetExceeded { .. } => "query_budget_exceeded",
            Self::AuthError(_) => "unauthorized",
            Self::TenantRequired => "tenant_required",
            Self::Forbidden(_) => "forbidden",
            Self::EnterpriseFeatureRequired(_) => "enterprise_feature_required",
            Self::ProviderUnavailable { .. } => "provider_unavailable",
            Self::ProviderNotConfigured { .. } => "provider_not_configured",
            Self::ValidationError(_) => "validation_error",
            Self::ScriptError { kind, .. } => match kind {
                ScriptErrorKind::Syntax => "lua_syntax_error",
                ScriptErrorKind::Runtime => "lua_script_error",
                ScriptErrorKind::Limit => "lua_limit_exceeded",
            },
            Self::QueryError(_)
            | Self::EmbeddingError(_)
            | Self::SerializationError(_)
            | Self::BackendError(_)
            | Self::LuaError(_) => "internal_error",
            Self::InOperation { source, .. } | Self::InScript { source, .. } => source.code(),
        }
    }
}
