//! A stored job record that does not parse is unreadable (503) and names its
//! collection and key on every read that meets it, without quoting what the
//! record holds: job health is written to the server log.

use super::*;

const SECRET: &str = "Meridian pays 41 million, expected in March";

/// A finished promotion evaluation whose record is then damaged in
/// `collection`.
async fn damaged(collection: &str, damage: impl Fn(&mut Value)) -> (AppState, String) {
    let state = seeded().await;
    state
        .jobs
        .raw_backend
        .ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/m18/promotion-evaluation.json"
    ))
    .unwrap();
    let id = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "unreadable",
            JobKind::ConstructEvaluate,
            fixture["input"].clone(),
        )
        .await
        .unwrap()
        .job
        .id
        .clone();
    let job = wait_terminal(&state, &id).await;
    assert_eq!(job.status, JobStatus::Succeeded);
    wait_unscheduled(&state).await;
    // A later step reads the stored body, as it does after a restart.
    state.jobs.forget_bodies("default");
    let store = &state.jobs.raw_backend;
    let mut document = store.get_document(JOBS_COLLECTION, &id).await.unwrap();
    if collection == JOB_BODIES_COLLECTION {
        document = store.get_document(collection, &id).await.unwrap();
    }
    let mut document = document.unwrap();
    damage(&mut document);
    if collection == JOB_ARCHIVE_COLLECTION {
        store.create_document(collection, document).await.unwrap();
    } else {
        store
            .replace_document(collection, &id, document)
            .await
            .unwrap();
    }
    (state, id)
}

fn assert_names(error: CogniGraphError, collection: &str, id: &str) {
    let text = error.to_string();
    assert!(
        matches!(error, CogniGraphError::UnreadableRecord(_)),
        "{text}"
    );
    let named = format!("stored record `{collection}/{id}` does not parse: ");
    assert!(text.contains(&named), "{text}");
    assert!(!text.contains("Meridian"), "{text}");
}

#[tokio::test]
async fn every_read_of_a_header_names_it() {
    let attempt = |document: &mut Value| document["attempt"] = json!(SECRET);
    for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
        let (state, id) = damaged(collection, attempt).await;
        let (tenant, jobs) = ("default", &state.jobs);
        // Whole, the header alone, and by reconciliation, which recovery runs.
        assert_names(
            jobs.get(tenant, tenant, &id).await.unwrap_err(),
            collection,
            &id,
        );
        let header = jobs.get_header_from(tenant, collection, &id).await;
        assert_names(header.unwrap_err(), collection, &id);
        let reconciled = jobs.reconcile_fully(tenant, tenant).await;
        assert_names(reconciled.unwrap_err(), collection, &id);
        // As the source of a promotion.
        let source = jobs.promotion_evaluation_source(tenant, tenant, &id).await;
        assert_names(source.unwrap_err(), collection, &id);
        let health = jobs.health().unwrap_err();
        assert!(
            health.contains(&id) && !health.contains("Meridian"),
            "{health}"
        );
    }
    // The scan of every hot header, and the reads of a worker step.
    let (state, id) = damaged(JOBS_COLLECTION, attempt).await;
    let jobs = &state.jobs;
    assert!(
        jobs.pause_tenant_if_idle("default", "default")
            .await
            .is_err()
    );
    assert!(!jobs.tenant_paused("default"));
    let listed = jobs.list_headers("default").await;
    assert_names(listed.unwrap_err(), JOBS_COLLECTION, &id);
    let step = jobs.load_step("default", &id).await;
    assert_names(step.unwrap_err(), JOBS_COLLECTION, &id);
    let header = jobs.header_with_stored_body("default", &id).await;
    assert_names(header.unwrap_err(), JOBS_COLLECTION, &id);
}

#[tokio::test]
async fn a_body_that_does_not_parse_is_named_in_its_own_collection() {
    let (state, id) = damaged(JOB_BODIES_COLLECTION, |document| {
        document["_execution"] = json!({"kind": SECRET});
    })
    .await;
    let error = state.jobs.get("default", "default", &id).await.unwrap_err();
    assert_names(error, JOB_BODIES_COLLECTION, &id);
    let error = state.jobs.load_step("default", &id).await.unwrap_err();
    assert_names(error, JOB_BODIES_COLLECTION, &id);
    let source = state
        .jobs
        .promotion_evaluation_source("default", "default", &id)
        .await;
    assert_names(source.unwrap_err(), JOB_BODIES_COLLECTION, &id);
    let health = state.jobs.health().unwrap_err();
    assert!(!health.contains("Meridian"), "{health}");
}

#[tokio::test]
async fn a_catalog_row_that_does_not_parse_is_not_quoted() {
    let (state, id) = damaged(JOBS_COLLECTION, |_| {}).await;
    let (tenant, jobs) = ("default", &state.jobs);
    let stored = jobs.get_header_from(tenant, JOBS_COLLECTION, &id).await;
    let key = catalog_key(&stored.unwrap().unwrap());
    let row = json!({"_key": key, "schema_version": SECRET, "job": SECRET});
    let replace = || async {
        jobs.raw_backend
            .replace_document(JOB_CATALOG_COLLECTION, &key, row.clone())
            .await
            .unwrap();
    };
    let reported = |what: &str| {
        let health = jobs.health().unwrap_err();
        assert!(
            health.contains(&format!("{what} `{key}`: invalid type: string")),
            "{health}"
        );
        assert!(!health.contains("Meridian"), "{health}");
        jobs.catalog_errors.lock().unwrap().clear();
    };
    replace().await;
    jobs.list_cursor(tenant, tenant, None, None, ArchiveFilter::Include, 10, None)
        .await
        .unwrap();
    reported("listing catalog row");
    // A preview leaves the row: the live record finds it first, then the
    // check of the rows themselves.
    let mut cursor = None;
    loop {
        let page = jobs
            .reconcile(tenant, tenant, true, 10, cursor.as_deref())
            .await
            .unwrap();
        match page.phase.as_str() {
            "live" => reported("malformed canonical catalog row"),
            "catalog" => reported("malformed catalog row"),
            _ => assert!(jobs.health().is_ok()),
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
}

#[tokio::test]
async fn a_malformed_receipt_is_not_quoted() {
    let (state, id) = damaged(JOBS_COLLECTION, |document| {
        document["result"]["artifact_consumption"] = json!(SECRET);
    })
    .await;
    let source = state
        .jobs
        .promotion_evaluation_source("default", "default", &id)
        .await;
    let text = source.unwrap_err().to_string();
    assert!(
        text.contains("malformed artifact consumption receipt: invalid type: string"),
        "{text}"
    );
    assert!(!text.contains("Meridian"), "{text}");
}
