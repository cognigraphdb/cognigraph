//! A field documented as nullable has to accept null. In OpenAPI 3.0
//! `nullable` only widens the `type` beside it: without one it has no effect,
//! and neither an `enum` without null nor a reference in an `allOf` lets null
//! through, so a client that validates answers would refuse them.
use serde_json::{Value, json};

fn spec() -> Value {
    serde_json::from_str(super::SPEC).expect("embedded OpenAPI must be JSON")
}

fn branches<'a>(schema: &'a Value, keyword: &str) -> Option<&'a Vec<Value>> {
    schema.get(keyword).and_then(Value::as_array)
}

/// Whether `schema` validates null.
fn accepts_null(spec: &Value, schema: &Value) -> bool {
    if let Some(target) = schema.get("$ref").and_then(Value::as_str) {
        let target = target.strip_prefix('#').expect("a local reference");
        return accepts_null(spec, spec.pointer(target).expect("a known reference"));
    }
    let accepting = |keyword| {
        branches(schema, keyword).map(|all| {
            let accepted = all.iter().filter(|branch| accepts_null(spec, branch));
            (accepted.count(), all.len())
        })
    };
    (schema.get("type").is_none() || schema["nullable"] == true)
        && branches(schema, "enum").is_none_or(|values| values.contains(&Value::Null))
        && accepting("allOf").is_none_or(|(accepted, all)| accepted == all)
        && accepting("anyOf").is_none_or(|(accepted, _)| accepted > 0)
        && accepting("oneOf").is_none_or(|(accepted, _)| accepted == 1)
}

fn refused_nullable(spec: &Value, node: &Value, path: &str, found: &mut Vec<String>) {
    match node {
        Value::Object(fields) => {
            if fields.get("nullable") == Some(&Value::Bool(true))
                && (!fields.contains_key("type") || !accepts_null(spec, node))
            {
                found.push(path.to_string());
            }
            for (name, child) in fields {
                refused_nullable(spec, child, &format!("{path}/{name}"), found);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                refused_nullable(spec, child, &format!("{path}/{index}"), found);
            }
        }
        _ => {}
    }
}

#[test]
fn every_nullable_schema_accepts_null() {
    let spec = spec();
    let mut found = Vec::new();
    refused_nullable(&spec, &spec, "", &mut found);
    assert!(found.is_empty(), "nullable but refuses null: {found:#?}");
}

#[test]
fn the_check_refuses_each_form_that_does_not_let_null_through() {
    let spec = json!({"components": {"schemas": {
        "Plain": {"type": "object"},
        "Open": {"type": "object", "nullable": true},
    }}});
    let plain = json!({"$ref": "#/components/schemas/Plain"});
    let open = json!({"$ref": "#/components/schemas/Open"});
    let only_null = json!({"type": "object", "nullable": true, "enum": [null]});
    for (schema, refused) in [
        (json!({"type": "string", "nullable": true}), false),
        (json!({"nullable": true}), true),
        (
            json!({"type": "string", "nullable": true, "enum": ["a"]}),
            true,
        ),
        (
            json!({"type": "string", "nullable": true, "enum": ["a", null]}),
            false,
        ),
        (json!({"allOf": [plain], "nullable": true}), true),
        (
            json!({"type": "object", "allOf": [plain], "nullable": true}),
            true,
        ),
        (
            json!({"type": "object", "allOf": [open], "nullable": true}),
            false,
        ),
        (json!({"properties": {"x": {"nullable": true}}}), true),
        (json!({"oneOf": [plain, only_null]}), false),
    ] {
        let mut found = Vec::new();
        refused_nullable(&spec, &schema, "", &mut found);
        assert_eq!(!found.is_empty(), refused, "{schema}");
    }
    assert!(accepts_null(&spec, &json!({"oneOf": [plain, only_null]})));
    assert!(!accepts_null(&spec, &json!({"oneOf": [open, only_null]})));
    assert!(!accepts_null(&spec, &plain));
}

/// Fields the server sends as null, or requires with a null value.
#[cfg(feature = "enterprise")]
#[test]
fn fields_that_carry_null_accept_it() {
    let spec = spec();
    for (name, field, required) in [
        ("CurrentSemanticRepairDeployment", "deployment_head", true),
        ("PromotionCurrent", "head", true),
        ("PromotionReconcileResult", "head", true),
        ("PromotionDecisionBase", "resulting_selection", true),
        ("PromotionRevisionAttestation", "candidate_digest", false),
        (
            "PromotionRevisionAttestation",
            "configuration_digest",
            false,
        ),
        (
            "GovernancePromotionIntentPayloadBase",
            "policy_revision_digest",
            true,
        ),
        (
            "GovernancePromotionIntentPayloadBase",
            "approval_digest",
            true,
        ),
        // A job's input is stored and returned as it was submitted.
        ("ConstructEvaluateJobInput", "eval", false),
        ("ConstructEvaluateJobInput", "promotion_context", false),
    ] {
        let schema = &spec["components"]["schemas"][name];
        let property = &schema["properties"][field];
        assert!(property.is_object(), "{name}.{field}");
        assert!(accepts_null(&spec, property), "{name}.{field}");
        if required {
            let names = schema["required"].as_array().unwrap();
            assert!(names.contains(&json!(field)), "{name}.{field} is required");
        }
    }
}
