//! The oracle, scorer and verifier attestations of a reproducible context.

use super::*;

/// The shared set's oracle, scorer and verifier unless the prepared output
/// is forged; otherwise a new oracle, with the scorer and verifier still
/// shared when a set is given.
#[allow(clippy::too_many_arguments)]
pub(super) async fn reproducible_oracle_scorer_verifier(
    state: &AppState,
    cas_root: &Path,
    attestor: &TestGovernancePrincipal,
    context: &PromotionContext,
    artifact_scope: &str,
    shared: Option<&ArtifactAttestationSet>,
    prepare_from_raw: bool,
    forge_prepared_output: bool,
    corpus_manifest_digest: &str,
) -> (String, String, String) {
    if let Some(shared) = shared.filter(|_| !forge_prepared_output) {
        (
            shared.oracle.attestation_id.clone(),
            shared.scorer.attestation_id.clone(),
            shared.verifier.attestation_id.clone(),
        )
    } else {
        let oracle_artifact = PromotionOracleArtifact {
            schema_version: 1,
            case_manifest_digest: context.case_manifest.digest.clone(),
            corpus_manifest_digest: corpus_manifest_digest.to_string(),
            eval_spec: attested_oracle_spec(),
        };
        let oracle_bytes = serde_json::to_vec(&oracle_artifact).unwrap();
        let oracle = store_signed_manifest_attestation(
            state,
            attestor,
            &format!(
                "{}-{artifact_scope}-oracle-{}",
                if prepare_from_raw { "m23" } else { "m22" },
                if forge_prepared_output {
                    "forged"
                } else {
                    "valid"
                }
            ),
            staged_manifest(
                cas_root,
                ArtifactKind::Oracle,
                ORACLE_ARTIFACT_FORMAT,
                ORACLE_ENTRYPOINT,
                "application/json",
                false,
                &oracle_bytes,
            ),
            ArtifactSubject::Oracle {
                revision: context.revisions.oracle.clone(),
                eval_spec_digest: context.effective_configuration.eval_spec_digest.clone(),
                case_manifest_digest: context.case_manifest.digest.clone(),
                corpus_manifest_digest: corpus_manifest_digest.to_string(),
            },
        )
        .await;
        let (scorer_attestation_id, verifier_attestation_id) = if let Some(shared) = shared {
            (
                shared.scorer.attestation_id.clone(),
                shared.verifier.attestation_id.clone(),
            )
        } else {
            let scorer = store_signed_manifest_attestation(
                state,
                attestor,
                &format!(
                    "{}-{artifact_scope}-scorer",
                    if prepare_from_raw { "m23" } else { "m22" }
                ),
                staged_executable_manifest(
                    cas_root,
                    ArtifactKind::Scorer,
                    &context.reproducibility.executable_digest,
                ),
                ArtifactSubject::Scorer {
                    scorer_id: context.effective_configuration.scorer_id.clone(),
                    scorer_version: context.effective_configuration.scorer_version.clone(),
                    semantics_identity_digest: context
                        .effective_configuration
                        .scorer_artifact_digest
                        .clone(),
                    metric_semantics_version: context.policy.metric_semantics_version.clone(),
                    executable_digest: context.reproducibility.executable_digest.clone(),
                },
            )
            .await;
            let verifier = store_signed_manifest_attestation(
                state,
                attestor,
                &format!(
                    "{}-{artifact_scope}-verifier",
                    if prepare_from_raw { "m23" } else { "m22" }
                ),
                staged_executable_manifest(
                    cas_root,
                    ArtifactKind::Verifier,
                    &context.reproducibility.executable_digest,
                ),
                ArtifactSubject::Verifier {
                    verifier_name: context.policy.oracle.verifier_name.clone(),
                    verifier_version: context.policy.oracle.verifier_version.clone(),
                    semantics_identity_digest: context
                        .policy
                        .oracle
                        .verifier_artifact_digest
                        .clone(),
                },
            )
            .await;
            (scorer.attestation_id, verifier.attestation_id)
        };
        (
            oracle.attestation_id,
            scorer_attestation_id,
            verifier_attestation_id,
        )
    }
}
