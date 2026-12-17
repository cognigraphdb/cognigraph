//! A store that could not be opened because every slot was in use is not a
//! damaged record: the next attempt may find a free one. Any other error
//! keeps the job system's health check failing until the tenant is recovered.

use super::*;

#[tokio::test]
async fn only_a_real_storage_error_is_remembered_as_a_data_error() {
    let state = AppState::new(NativeBackend::new());
    let busy: Result<(), _> = Err(CogniGraphError::CapacityExceeded("every slot".into()));
    state.jobs.record_data_error(DEFAULT_TENANT, &busy);
    assert_eq!(state.jobs.health(), Ok(()));

    let damaged: Result<(), _> = Err(CogniGraphError::BackendError("damaged".into()));
    state.jobs.record_data_error(DEFAULT_TENANT, &damaged);
    // A busy store does not hide it either.
    state.jobs.record_data_error(DEFAULT_TENANT, &busy);
    assert!(state.jobs.health().unwrap_err().contains("damaged"));
}
