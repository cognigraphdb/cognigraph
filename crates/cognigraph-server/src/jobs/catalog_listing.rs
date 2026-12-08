//! Catalog listing.

use super::*;

impl JobManager {
    pub(super) fn record_data_error<T>(&self, tenant: &str, result: &Result<T, CogniGraphError>) {
        if let Err(error) = result
            && !matches!(error, CogniGraphError::DocumentConflict(_))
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
