//! Job bodies in snapshot validation. A snapshot carries job headers and
//! bodies as separate collections; validation reads each job whole.

use super::*;
use crate::jobs::{JOB_BODIES_COLLECTION, inline_body, join_body};

fn snapshot_documents<'a>(
    snapshot: &'a Value,
    collection: &str,
) -> Option<&'a serde_json::Map<String, Value>> {
    snapshot
        .get("collections")?
        .get(collection)?
        .get("documents")?
        .as_object()
}

impl PromotionManager {
    /// A job document in the inline form: the header joined with its body,
    /// taken from the snapshot when it carries one, else from the store.
    pub(super) async fn inline_job_value(
        &self,
        snapshot: Option<&Value>,
        key: &str,
        value: Value,
    ) -> Result<Value, CogniGraphError> {
        if inline_body(&value) {
            return Ok(value);
        }
        let carried = snapshot
            .and_then(|snapshot| snapshot_documents(snapshot, JOB_BODIES_COLLECTION))
            .and_then(|bodies| bodies.get(key));
        let body = match carried {
            Some(body) => body.clone(),
            None => self
                .backend
                .get_document(JOB_BODIES_COLLECTION, key)
                .await?
                .ok_or_else(|| conflict(format!("job `{key}` has no stored body")))?,
        };
        join_body(value, &body)
    }

    /// A body is stored under its job id and shared by that job's headers.
    /// One the snapshot carries without a header for the same job would end
    /// up under the stored header, so it must equal the stored body.
    pub(super) async fn validate_snapshot_job_bodies(
        &self,
        snapshot: &Value,
    ) -> Result<(), CogniGraphError> {
        let Some(bodies) = snapshot_documents(snapshot, JOB_BODIES_COLLECTION) else {
            return Ok(());
        };
        let headers = [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION]
            .into_iter()
            .filter_map(|collection| snapshot_documents(snapshot, collection))
            .collect::<Vec<_>>();
        for (key, body) in bodies {
            if headers.iter().any(|documents| documents.contains_key(key)) {
                continue;
            }
            let Some(stored) = self
                .backend
                .get_document(JOB_BODIES_COLLECTION, key)
                .await?
            else {
                continue;
            };
            if body.get("input") != stored.get("input")
                || body.get("_execution") != stored.get("_execution")
            {
                return Err(conflict(format!(
                    "snapshot would replace the frozen body of job `{key}` without its record"
                )));
            }
        }
        Ok(())
    }
}
