//! A body restored under a stored header must be the execution of that
//! header's input: a valid execution of another evaluation is refused.
use super::*;

/// The execution of another verified evaluation: valid on its own, but not
/// the one this job's input asked for.
async fn other_execution(f: &Fixture) -> Value {
    let context = stored_consumed_context(
        &f.state,
        &f.cas_root.0,
        &f.attestor,
        "m21-other",
        &f.policy,
        None,
    )
    .await;
    let id = submit_evaluation(&f.state, "other", context).await;
    assert!(f.state.jobs.drain_tenant(TENANT).await);
    f.raw.get_document(BODIES, &id).await.unwrap().unwrap()["_execution"].clone()
}

#[test]
fn a_header_backed_repair_refuses_the_execution_of_another_evaluation() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let mut swapped = f.body.clone();
        swapped["_execution"] = other_execution(&f).await;
        assert_ne!(swapped["_execution"], f.body["_execution"]);
        let mut failed = f.header.clone();
        failed.as_object_mut().unwrap().remove("result");
        failed["status"] = json!(JobStatus::Failed);
        f.raw
            .replace_document(JOBS_COLLECTION, &f.id, failed.clone())
            .await
            .unwrap();
        for unreadable in [false, true] {
            if unreadable {
                let mut garbage = f.body.clone();
                garbage["_execution"] = json!("broken");
                f.raw
                    .replace_document(BODIES, &f.id, garbage)
                    .await
                    .unwrap();
            } else {
                f.raw.delete_document(BODIES, &f.id).await.unwrap();
            }
            for rows in [
                vec![(BODIES, &swapped)],
                vec![(JOBS_COLLECTION, &failed), (BODIES, &swapped)],
            ] {
                let error = f.refuse(&rows).await;
                assert!(
                    matches!(&error, CogniGraphError::ValidationError(reason)
                        if reason.contains("differs from its submitted input")),
                    "{error}"
                );
            }
            f.import(&[(BODIES, &f.body)]).await.unwrap();
            assert_eq!(
                f.raw.get_document(BODIES, &f.id).await.unwrap().unwrap()["_execution"],
                f.body["_execution"]
            );
            f.reconcile(false).await.unwrap();
        }
        f.state.jobs.shutdown().await;
    });
}

/// An execution of another kind or schema generation does not belong to the
/// stored header: 409 whether the snapshot carries the body alone or with the
/// header, and nothing is written.
#[test]
fn a_header_backed_repair_refuses_another_kind_or_generation_alike() {
    lifecycle(|| async {
        let f = Fixture::new().await;
        let mut failed = f.header.clone();
        failed.as_object_mut().unwrap().remove("result");
        failed["status"] = json!(JobStatus::Failed);
        f.raw
            .replace_document(JOBS_COLLECTION, &f.id, failed.clone())
            .await
            .unwrap();
        f.raw.delete_document(BODIES, &f.id).await.unwrap();
        let mut ingest = f.body.clone();
        ingest["_execution"] = json!({
            "kind": "ingest", "space_type": {"id": SPACE},
            "accepted_neurons": [], "chunks": [], "batch_size": 1
        });
        let mut unverified = f.body.clone();
        unverified["_execution"]
            .as_object_mut()
            .unwrap()
            .remove("promotion_context");
        for (bad, reason) in [
            (&ingest, "its execution runs construct.ingest"),
            (&unverified, "unsupported schema/payload generation"),
        ] {
            for rows in [
                vec![(BODIES, bad)],
                vec![(JOBS_COLLECTION, &failed), (BODIES, bad)],
            ] {
                let error = f.refuse(&rows).await;
                assert!(
                    matches!(&error, CogniGraphError::DocumentConflict(message)
                        if message.contains(reason) && message.contains(&f.id)),
                    "{error}"
                );
            }
        }
        f.import(&[(BODIES, &f.body)]).await.unwrap();
        f.reconcile(false).await.unwrap();
        f.state.jobs.shutdown().await;
    });
}
