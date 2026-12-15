//! Proposal schemas in the generated Enterprise document.
use super::{post, routes, schema, spec, state, strings};
use serde_json::{Value, json};

fn request(path: &str) -> &'static Value {
    &spec()["paths"][path]["post"]["requestBody"]["content"]["application/json"]["schema"]
}

#[test]
fn commas_in_property_descriptions_stay_inside_the_description() {
    // An unquoted comma in a YAML flow mapping starts a new, null-valued key.
    let legacy = &schema("PromotionHead")["properties"]["unsigned_legacy"];
    let candidates = &request("/api/construct/propose")["properties"]["side_views"]["properties"]["max_candidates"];
    for (field, expected) in [
        (
            legacy,
            "Present and true when the applied decision is an unsigned M18 decision, so no signed promoter intent selected this head. Absent on a signed head.",
        ),
        (
            candidates,
            "Candidates proposed, strongest support first. The rest are reported as over_max_candidates.",
        ),
    ] {
        assert_eq!(field["description"], expected);
        assert!(field.as_object().unwrap().values().all(|v| !v.is_null()));
    }
}

#[tokio::test]
async fn neuron_proposals_require_evidence_and_the_fields_of_their_kind() {
    let schema = request("/api/neurons");
    assert_eq!(
        strings(&schema["required"]),
        strings(&json!(["space_type", "id", "type", "evidence"]))
    );
    assert_eq!(schema["properties"]["evidence"]["minItems"], 1);
    let branches = schema["oneOf"].as_array().unwrap();
    let state = state();
    state
        .managed_backend
        .create_document(
            "space_types",
            json!({
                "_key":"notes", "id":"notes", "entities":[{"name":"A"},{"name":"B"}],
                "relation_rules":[{"source":"A","target":"B","relation":"SUPPLIES"}]
            }),
        )
        .await
        .unwrap();
    let app = routes::neurons::router().with_state(state.clone());
    for (kind, fields) in [
        ("alias", json!({"entity":"A","aliases":["Alpha"]})),
        (
            "relation_rank_hint",
            json!({"relation":"SUPPLIES","boost":0.5}),
        ),
        (
            "relation_hint",
            json!({"source":"A","target":"B","relation":"SUPPLIES","triggers":["ships"]}),
        ),
        (
            "relation_blocker",
            json!({"source":"A","target":"B","relation":"SUPPLIES","when_any":["stopped"]}),
        ),
    ] {
        let branch = branches
            .iter()
            .find(|b| strings(&b["properties"]["type"]["enum"]).contains(kind))
            .unwrap();
        let mut body = json!({"id":kind.replace('_', "-"),"space_type":"notes","type":kind,"evidence":["sample"]});
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut required = strings(&branch["required"]);
        if let Some(alternatives) = branch["oneOf"].as_array() {
            let names: Vec<_> = alternatives
                .iter()
                .map(|b| b["required"][0].as_str().unwrap())
                .collect();
            assert!(names.contains(&"triggers") && names.contains(&"when_any"));
            required.insert(
                names
                    .into_iter()
                    .find(|name| fields.get(name).is_some())
                    .unwrap()
                    .into(),
            );
        }
        assert_eq!(
            required,
            fields.as_object().unwrap().keys().cloned().collect()
        );
        for field in required.iter().map(String::as_str).chain(["evidence"]) {
            let mut missing = body.clone();
            missing.as_object_mut().unwrap().remove(field);
            let (status, error) = post(app.clone(), "/", missing, None).await;
            assert_eq!(status, 400, "{kind} without {field}: {error}");
        }
        // A serialized neuron can include the empty defaults for other kinds.
        for field in ["aliases", "triggers"] {
            if field == "triggers" && body.get("when_any").is_some() {
                continue;
            }
            if body.get(field).is_none() {
                body[field] = json!([]);
                assert!(schema["properties"][field].get("minItems").is_none());
            } else {
                assert_eq!(branch["properties"][field]["minItems"], 1);
            }
        }
        let mut blank = body.clone();
        blank["evidence"] = json!([" ", ""]);
        let (status, error) = post(app.clone(), "/", blank, None).await;
        assert_eq!(status, 400, "{kind} with blank evidence: {error}");
        let (status, response) = post(app.clone(), "/", body, None).await;
        assert_eq!(status, 200, "{kind}: {response}");
    }
    state.jobs.shutdown().await;
}
