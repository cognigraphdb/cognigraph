//! Catalog listing.

use super::*;

/// Whether an error only says that no tenant store could be opened right now.
/// It says nothing about the tenant's records, so no health check remembers
/// it: the next attempt finds a free store or meets the same refusal.
pub(super) fn store_busy(error: &CogniGraphError) -> bool {
    matches!(error, CogniGraphError::CapacityExceeded(_))
}

impl JobManager {
    pub(super) fn record_data_error<T>(&self, tenant: &str, result: &Result<T, CogniGraphError>) {
        if let Err(error) = result
            && !matches!(error, CogniGraphError::DocumentConflict(_))
            && !store_busy(error)
        {
            self.data_errors
                .lock()
                .recover()
                .insert(tenant.into(), error.to_string());
        }
    }

    pub(super) fn mark_catalog_error(&self, tenant: &str, error: String) {
        self.catalog_errors
            .lock()
            .recover()
            .insert(tenant.into(), error);
    }
}
