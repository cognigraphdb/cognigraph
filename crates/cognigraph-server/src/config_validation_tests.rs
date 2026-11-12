//! Cross-setting validation: bootstrap access and artifact consumption.

use super::{validate_artifact_config, validate_bootstrap_access};

#[test]
fn bootstrap_passwords_require_enabled_auth_and_jwt_login() {
    assert!(validate_bootstrap_access(true, false, false).is_ok());
    assert!(validate_bootstrap_access(true, true, true).is_ok());
    assert!(validate_bootstrap_access(false, true, true).is_err());
    assert!(validate_bootstrap_access(true, true, false).is_err());
}

#[test]
fn artifact_source_is_disabled_by_contract_without_a_cas_root() {
    assert!(validate_artifact_config("disabled", None, 1, 1).is_ok());
}

#[test]
fn local_artifact_cas_requires_an_absolute_root_and_positive_budget() {
    assert!(validate_artifact_config("local-cas", Some("/srv/cognigraph-cas"), 1, 1).is_ok());
    assert!(validate_artifact_config("local-cas", None, 1, 1).is_err());
    assert!(validate_artifact_config("local-cas", Some("relative/cas"), 1, 1).is_err());
    assert!(validate_artifact_config("local-cas", Some("/srv/cognigraph-cas"), 0, 1).is_err());
    assert!(validate_artifact_config("remote", None, 1, 1).is_err());
}

#[test]
fn custody_plan_budget_is_positive_and_independent_of_runtime_cas_mode() {
    assert!(validate_artifact_config("disabled", None, 1, 2).is_ok());
    assert!(validate_artifact_config("disabled", None, 1, 0).is_err());
    assert!(validate_artifact_config("local-cas", Some("/srv/cognigraph-cas"), 1, 2).is_ok());
}
