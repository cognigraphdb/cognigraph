//! Job bodies in snapshot validation. A snapshot carries job headers and
//! bodies as separate collections; validation reads each job whole.

use super::*;
use crate::jobs::{
    JOB_BODIES_COLLECTION, JobBody, JobDocumentError, JobRecord, inline_body, join_body,
};
use crate::stored_record::Unparseable;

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
    /// The job document `value` of `collection`, from the snapshot or, without
    /// one, from the store: in the inline form, the header joined with its
    /// body, and as a record. The body is taken from the snapshot when it
    /// carries one, else from the store. The document that does not parse is
    /// named, as the caller's when it came in the snapshot.
    pub(super) async fn whole_job(
        &self,
        snapshot: Option<&Value>,
        collection: &str,
        key: &str,
        value: Value,
    ) -> Result<(Value, JobRecord), CogniGraphError> {
        let unparseable_header: Unparseable = match snapshot {
            Some(_) => unparseable_import,
            None => unparseable,
        };
        if inline_body(&value) {
            let job = serde_json::from_value(value.clone())
                .map_err(|error| unparseable_header(collection, key, error))?;
            return Ok((value, job));
        }
        let carried = snapshot
            .and_then(|snapshot| snapshot_documents(snapshot, JOB_BODIES_COLLECTION))
            .and_then(|bodies| bodies.get(key));
        let unparseable_body: Unparseable = match carried {
            Some(_) => unparseable_import,
            None => unparseable,
        };
        let body = match carried {
            Some(body) => body.clone(),
            None => self
                .backend
                .get_document(JOB_BODIES_COLLECTION, key)
                .await?
                .ok_or_else(|| conflict(format!("job `{key}` has no stored body")))?,
        };
        let job = JobRecord::from_documents(&value, &body).map_err(|error| match error {
            JobDocumentError::Header(error) => unparseable_header(collection, key, error),
            JobDocumentError::Body(error) => unparseable_body(JOB_BODIES_COLLECTION, key, error),
        })?;
        Ok((join_body(value, &body)?, job))
    }

    /// A body is stored under its job id and shared by that job's headers.
    /// One the snapshot carries without a header for the same job would end
    /// up under the stored header, so it must equal the stored body. A body
    /// is parsed here unless it was joined with its header before.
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
            let header = headers.iter().find_map(|documents| documents.get(key));
            if header.is_none_or(inline_body) {
                JobBody::deserialize(body)
                    .map_err(|error| unparseable_import(JOB_BODIES_COLLECTION, key, error))?;
            }
            if header.is_some() {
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
