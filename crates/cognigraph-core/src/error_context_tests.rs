use super::*;

fn every_variant() -> Vec<CogniGraphError> {
    vec![
        CogniGraphError::DocumentNotFound {
            collection: "c".into(),
            key: "k".into(),
        },
        CogniGraphError::CollectionNotFound("c".into()),
        CogniGraphError::DocumentConflict("d".into()),
        CogniGraphError::UniqueViolation {
            collection: "c".into(),
            index: "i".into(),
            existing: "e".into(),
        },
        CogniGraphError::CapacityExceeded("q".into()),
        CogniGraphError::ConnectionError("x".into()),
        CogniGraphError::QueryError("q".into()),
        CogniGraphError::QueryBudgetExceeded {
            budget: "source_rows".into(),
            limit: 3,
            unit: "rows".into(),
            message: "row budget".into(),
        },
        CogniGraphError::AuthError("a".into()),
        CogniGraphError::TenantRequired,
        CogniGraphError::Forbidden("f".into()),
        CogniGraphError::EnterpriseFeatureRequired("e".into()),
        CogniGraphError::EmbeddingError("e".into()),
        CogniGraphError::ProviderUnavailable {
            provider: "embedding",
        },
        CogniGraphError::ProviderNotConfigured {
            provider: "embedding",
            setting: "COGNIGRAPH_EMBEDDING_PROVIDER",
        },
        CogniGraphError::SerializationError(
            serde_json::from_str::<serde_json::Value>("{").unwrap_err(),
        ),
        CogniGraphError::BackendError("b".into()),
        CogniGraphError::LuaError("l".into()),
        CogniGraphError::ValidationError("v".into()),
        CogniGraphError::ScriptError {
            kind: ScriptErrorKind::Limit,
            message: "Script exceeded instruction limit".into(),
        },
        CogniGraphError::InOperation {
            operation: "graph.traverse".into(),
            source: Box::new(CogniGraphError::ValidationError("depth".into())),
        },
        CogniGraphError::InScript {
            source: Box::new(CogniGraphError::DocumentConflict("d".into())),
            line: Some(3),
            traceback: Some("stack traceback:".into()),
            raised: Some(Box::new(serde_json::json!({ "code": "mine" }))),
        },
    ]
}

/// A copy is the same variant with the same text, so a host that receives
/// a copy answers exactly as it would for the original.
#[test]
fn a_copy_keeps_variant_and_text() {
    for error in every_variant() {
        let copy = error.clone();
        assert_eq!(
            std::mem::discriminant(&copy),
            std::mem::discriminant(&error)
        );
        assert_eq!(copy.to_string(), error.to_string());
    }
}

#[test]
fn a_copied_serialization_error_keeps_its_position() {
    let error = CogniGraphError::SerializationError(
        serde_json::from_str::<serde_json::Value>("[1,\n  x]").unwrap_err(),
    );
    let text = error.to_string();
    assert!(text.contains("line 2"), "{text}");
    assert_eq!(error.clone().to_string(), text);
}

#[test]
fn an_operation_names_itself_before_the_error() {
    let error = CogniGraphError::InOperation {
        operation: "graph.similarity".into(),
        source: Box::new(CogniGraphError::ValidationError("dimension".into())),
    };
    assert_eq!(
        error.to_string(),
        "graph.similarity: Validation error: dimension"
    );
    assert!(matches!(
        error.innermost(),
        CogniGraphError::ValidationError(m) if m == "dimension"
    ));
    let nested = CogniGraphError::InOperation {
        operation: "outer".into(),
        source: Box::new(error),
    };
    assert_eq!(
        nested.to_string(),
        "outer: graph.similarity: Validation error: dimension"
    );
    assert!(matches!(
        nested.innermost(),
        CogniGraphError::ValidationError(_)
    ));
    let plain = CogniGraphError::BackendError("b".into());
    assert!(std::ptr::eq(plain.innermost(), &plain));
}

#[test]
fn a_script_error_reads_as_a_lua_script_error() {
    for kind in [
        ScriptErrorKind::Syntax,
        ScriptErrorKind::Runtime,
        ScriptErrorKind::Limit,
    ] {
        let error = CogniGraphError::ScriptError {
            kind,
            message: "boom".into(),
        };
        assert_eq!(error.to_string(), "Lua script error: boom");
    }
}

#[test]
fn the_code_of_a_wrapped_error_is_its_own() {
    let conflict = CogniGraphError::DocumentConflict("notes/a".into());
    let wrapped = CogniGraphError::InScript {
        source: Box::new(CogniGraphError::InOperation {
            operation: "graph.create_document".into(),
            source: Box::new(conflict),
        }),
        line: Some(3),
        traceback: None,
        raised: None,
    };
    assert_eq!(wrapped.code(), "document_conflict");
    assert!(matches!(
        wrapped.innermost(),
        CogniGraphError::DocumentConflict(_)
    ));
    assert_eq!(
        wrapped.to_string(),
        "graph.create_document: Document conflict: notes/a"
    );
}
