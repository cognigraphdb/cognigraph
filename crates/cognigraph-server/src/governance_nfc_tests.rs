//! Signed free text must arrive in the normalised form it is signed in.
//!
//! Canonicalisation hashes and signs the NFC spelling of every string, so a
//! decomposed spelling would be stored as submitted while its digest and
//! signature describe another spelling. Signed text is refused unless it is
//! already NFC.

use super::*;

const DECOMPOSED: &str = "cafe\u{301}";
const COMPOSED: &str = "caf\u{e9}";

fn located(
    attestor: &RegisteredPrincipal,
    edit: impl FnOnce(&mut crate::artifact_attestations::ArtifactLocationObservation),
) -> CreateArtifactAttestationRequest {
    let mut request = signed_artifact_request(attestor, ArtifactKind::Corpus);
    edit(&mut request.statement.payload.locations[0]);
    request.attestor_signature = attestor.signing_key.sign(&request.statement).unwrap();
    request
}

async fn attestor_state() -> (AppState, SigningKeyMaterial, RegisteredPrincipal) {
    let state = AppState::new(NativeBackend::new());
    let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    state
        .promotions
        .configure_governance_root(Some(&root.verification_key().unwrap().public_key))
        .unwrap();
    let attestor = register_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "nfc-attestor-principal",
        "nfc-attestor-user",
    )
    .await;
    (state, root, attestor)
}

#[tokio::test]
async fn attestation_location_text_must_be_nfc() {
    let (state, _root, attestor) = attestor_state().await;
    type Edit = fn(&mut crate::artifact_attestations::ArtifactLocationObservation, &str);
    let fields: [(&str, Edit); 5] = [
        ("uri", |location, text| {
            location.uri = format!("urn:cognigraph:test:{text}")
        }),
        ("object_version", |location, text| {
            location.object_version = Some(text.into())
        }),
        ("etag", |location, text| location.etag = Some(text.into())),
        ("last_modified", |location, text| {
            location.last_modified = Some(text.into())
        }),
        ("content_encoding", |location, text| {
            location.content_encoding = Some(text.into())
        }),
    ];
    for (label, edit) in fields {
        let request = located(&attestor, |location| edit(location, DECOMPOSED));
        let error = state
            .promotions
            .create_artifact_attestation(
                TENANT,
                INCARNATION,
                attestor.actor.clone(),
                &format!("nfc-{label}"),
                request,
            )
            .await
            .unwrap_err();
        match error {
            CogniGraphError::ValidationError(message) => assert!(
                message.contains(label) && message.contains("NFC"),
                "{label}: {message}"
            ),
            other => panic!("{label}: expected a validation error, got {other:?}"),
        }
    }
    assert!(
        state
            .promotions
            .list_artifact_attestations(TENANT, INCARNATION, 10, None)
            .await
            .unwrap()
            .records
            .is_empty()
    );
}

#[tokio::test]
async fn composed_location_is_accepted_and_decomposed_is_never_its_replay() {
    let (state, _root, attestor) = attestor_state().await;
    let composed = located(&attestor, |location| {
        location.uri = format!("urn:cognigraph:test:{COMPOSED}");
        location.etag = Some(COMPOSED.into());
    });
    let mut decomposed = composed.clone();
    let location = &mut decomposed.statement.payload.locations[0];
    location.uri = format!("urn:cognigraph:test:{DECOMPOSED}");
    location.etag = Some(DECOMPOSED.into());
    decomposed.attestor_signature = attestor.signing_key.sign(&decomposed.statement).unwrap();
    // Both spellings carry the same canonical digest and the same signature.
    assert_eq!(
        canonical_digest(&composed.statement).unwrap(),
        canonical_digest(&decomposed.statement).unwrap()
    );
    assert_eq!(composed.attestor_signature, decomposed.attestor_signature);

    let created = state
        .promotions
        .create_artifact_attestation(
            TENANT,
            INCARNATION,
            attestor.actor.clone(),
            "nfc-location",
            composed.clone(),
        )
        .await
        .unwrap();
    assert!(!created.replayed);
    for key in ["nfc-location", "nfc-location-again"] {
        let error = state
            .promotions
            .create_artifact_attestation(
                TENANT,
                INCARNATION,
                attestor.actor.clone(),
                key,
                decomposed.clone(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, CogniGraphError::ValidationError(_)),
            "decomposed spelling under `{key}`: {error:?}"
        );
    }
    let replay = state
        .promotions
        .create_artifact_attestation(
            TENANT,
            INCARNATION,
            attestor.actor.clone(),
            "nfc-location",
            composed,
        )
        .await
        .unwrap();
    assert!(replay.replayed);
    let stored = state
        .promotions
        .list_artifact_attestations(TENANT, INCARNATION, 10, None)
        .await
        .unwrap()
        .records;
    assert_eq!(stored.len(), 1);
}

#[tokio::test]
async fn signed_reasons_must_be_nfc() {
    for reason in [DECOMPOSED, "rotate cafe\u{301} credentials"] {
        let error = crate::promotions::validate_reason(reason).unwrap_err();
        assert!(
            matches!(error, CogniGraphError::ValidationError(ref message) if message.contains("NFC"))
        );
    }
    crate::promotions::validate_reason("rotate caf\u{e9} credentials").unwrap();

    let (state, root, attestor) = attestor_state().await;
    let now = now_millis();
    let revocation = |cafe: &str| {
        let statement = GovernanceStatement::new(
            KEY_REVOCATION_DOMAIN,
            TENANT,
            INCARNATION,
            KeyRevocationPayload {
                revocation_id: key_revocation_id(
                    TENANT,
                    INCARNATION,
                    &attestor.record.registration_id,
                ),
                registration_id: attestor.record.registration_id.clone(),
                key_id: attestor.record.verification_key.key_id.clone(),
                public_key_digest: attestor.record.public_key_digest.clone(),
                reason: format!("rotate {cafe} credentials"),
                signed_at_ms: now,
                effective_at_ms: now,
            },
        );
        RevokeGovernanceKeyRequest {
            root_signature: root.sign(&statement).unwrap(),
            statement,
        }
    };
    let revoke = |key: &'static str, request: RevokeGovernanceKeyRequest| {
        state.promotions.revoke_governance_key(
            TENANT,
            INCARNATION,
            governance_actor(Role::Admin, "admin-user"),
            key,
            request,
        )
    };
    let refused = |error: CogniGraphError| {
        assert!(
            matches!(error, CogniGraphError::ValidationError(ref message) if message.contains("reason")),
            "{error:?}"
        );
    };

    refused(
        revoke("nfc-revocation", revocation(DECOMPOSED))
            .await
            .unwrap_err(),
    );
    // A decomposed retry of a stored composed revocation is refused, not
    // replayed, although both share one canonical request digest.
    let stored = revoke("nfc-revocation-composed", revocation(COMPOSED))
        .await
        .unwrap();
    assert!(!stored.replayed);
    refused(
        revoke("nfc-revocation-composed", revocation(DECOMPOSED))
            .await
            .unwrap_err(),
    );
}
