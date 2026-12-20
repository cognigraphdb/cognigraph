//! Job bodies in snapshot validation. A snapshot carries job headers and
//! bodies as separate collections; validation reads each job whole.

use super::*;
use crate::jobs::{
    JOB_BODIES_COLLECTION, JobBody, JobDocumentError, JobHeader, JobOrigin, JobOrigins, JobRecord,
    inline_body, join_body,
};
use crate::stored_record::Unparseable;

/// Whether a stored body can be replaced by the one of a backup: it is
/// missing, or it does not parse, so no read of the job works.
fn damaged(body: Option<&Value>) -> bool {
    body.is_none_or(|body| JobBody::deserialize(body).is_err())
}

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

fn matching_pair(
    collection: &str,
    incoming: &JobRecord,
    other: &JobRecord,
) -> Result<bool, CogniGraphError> {
    if collection == JOBS_COLLECTION {
        crate::jobs::archive_matches_hot(incoming, other)
    } else {
        crate::jobs::archive_matches_hot(other, incoming)
    }
}

impl PromotionManager {
    /// The stored `header` of job `key` joined with `incoming` in place of
    /// its damaged body. The header keeps the digest of the input the job was
    /// submitted with, so a body of another input is refused, and its kind,
    /// so the execution must be one of that kind and belong to that input.
    /// `collection` names where the stored header was read.
    fn repaired(
        &self,
        collection: &str,
        key: &str,
        header: Value,
        incoming: &Value,
    ) -> Result<Value, CogniGraphError> {
        let input = incoming.get("input").unwrap_or(&Value::Null);
        if !crate::jobs::input_matches_header(&header, input)? {
            return Err(conflict(format!(
                "job `{key}` has a missing or unreadable body, and the snapshot's body is not the input the stored job was submitted with"
            )));
        }
        let stored =
            JobHeader::deserialize(&header).map_err(|error| unparseable(collection, key, error))?;
        let body = JobBody::deserialize(incoming)
            .map_err(|error| unparseable_import(JOB_BODIES_COLLECTION, key, error))?;
        self.jobs.validate_repair_body(key, &stored, &body)?;
        join_body(header, incoming)
    }

    /// Restore a split job from an older inline backup in the same commit.
    /// Keep the original JSON (including unknown execution fields). The
    /// usual preflight checks both halves against the original store, any
    /// explicit detached copy, the header digest and promotion evidence.
    pub(super) async fn split_inline_repairs(
        &self,
        snapshot: &mut Value,
    ) -> Result<(), CogniGraphError> {
        let mut repairs = Vec::new();
        for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
            let Some(rows) = snapshot_documents(snapshot, collection) else {
                continue;
            };
            for (key, row) in rows {
                if !inline_body(row)
                    || row.get("input").is_none()
                    || !damaged(self.stored_body(key).await?.as_ref())
                {
                    continue;
                }
                for stored in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
                    if self
                        .backend
                        .get_document(stored, key)
                        .await?
                        .as_ref()
                        .is_some_and(|header| !inline_body(header))
                    {
                        JobRecord::deserialize(row)
                            .map_err(|error| unparseable_import(collection, key, error))?;
                        repairs.push((collection, key.clone()));
                        break;
                    }
                }
            }
        }
        for (collection, key) in repairs {
            let row = snapshot["collections"][collection]["documents"][&key]
                .as_object_mut()
                .expect("inline job");
            let body = json!({"_key": key, "input": row.remove("input"), "_execution": row.remove("_execution")});
            let bodies = snapshot["collections"]
                .as_object_mut()
                .expect("snapshot collections")
                .entry(JOB_BODIES_COLLECTION)
                .or_insert_with(|| json!({"type":"document"}))
                .as_object_mut()
                .map(|entry| entry.entry("documents").or_insert_with(|| json!({})))
                .and_then(Value::as_object_mut)
                .ok_or_else(|| {
                    CogniGraphError::ValidationError("job bodies require a documents object".into())
                })?;
            if let Some(explicit) = bodies.get(&key) {
                JobBody::deserialize(explicit)
                    .map_err(|error| unparseable_import(JOB_BODIES_COLLECTION, &key, error))?;
                if !crate::jobs::same_frozen_body(explicit, &body) {
                    return Err(conflict(format!(
                        "detached and inline frozen body of job `{key}` differ"
                    )));
                }
            } else {
                bodies.insert(key, body);
            }
        }
        Ok(())
    }

    /// The job document `value` of `collection`, from the snapshot or, without
    /// one, from the store: in the inline form, the header joined with its
    /// body, and as a record. The body is taken from the snapshot when it
    /// carries one, else from the store. The document that does not parse is
    /// named, as the caller's when it came in the snapshot. Keep the body
    /// origin for validation of the decoded execution as well.
    pub(super) async fn whole_job(
        &self,
        snapshot: Option<&Value>,
        collection: &str,
        key: &str,
        value: Value,
    ) -> Result<(Value, JobRecord, JobOrigin), CogniGraphError> {
        let unparseable_header: Unparseable = match snapshot {
            Some(_) => unparseable_import,
            None => unparseable,
        };
        if inline_body(&value) {
            let job = serde_json::from_value(value.clone())
                .map_err(|error| unparseable_header(collection, key, error))?;
            // An earlier part may have supplied only a detached body.
            if snapshot.is_some()
                && let Some(body) = self
                    .backend
                    .get_document(JOB_BODIES_COLLECTION, key)
                    .await?
                && !crate::jobs::same_frozen_body(&value, &body)
            {
                return Err(conflict(format!(
                    "inline job `{key}` conflicts with its stored body"
                )));
            }
            let origin = if snapshot.is_some() {
                JobOrigin::Incoming
            } else {
                JobOrigin::Stored
            };
            return Ok((value, job, origin));
        }
        let carried = snapshot
            .and_then(|snapshot| snapshot_documents(snapshot, JOB_BODIES_COLLECTION))
            .and_then(|bodies| bodies.get(key));
        let (unparseable_body, origin): (Unparseable, _) = match carried {
            Some(_) => (unparseable_import, JobOrigin::Incoming),
            None => (unparseable, JobOrigin::Stored),
        };
        let body = match carried {
            Some(body) => body.clone(),
            None => self
                .backend
                .get_document(JOB_BODIES_COLLECTION, key)
                .await?
                .ok_or_else(|| match snapshot {
                    None => crate::jobs::missing_body(key),
                    Some(_) => conflict(format!("job `{key}` has no stored body")),
                })?,
        };
        let job = JobRecord::from_documents(&value, &body).map_err(|error| match error {
            JobDocumentError::Header(error) => unparseable_header(collection, key, error),
            JobDocumentError::Body(error) => unparseable_body(JOB_BODIES_COLLECTION, key, error),
        })?;
        Ok((join_body(value, &body)?, job, origin))
    }

    /// Compare against the pre-import state. In particular, never join an
    /// existing split header with the very body proposed as its replacement,
    /// unless the stored body is damaged and the proposed one belongs to the
    /// header. Jobs that evidence refers to were read whole before this, so a
    /// damaged one of them never gets here.
    pub(super) async fn validate_job_lineage(
        &self,
        snapshot: &Value,
        collection: &str,
        key: &str,
        value: &Value,
        job: &JobRecord,
    ) -> Result<Option<Value>, CogniGraphError> {
        let mut previous = None;
        for candidate in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
            if let Some(stored) = self.backend.get_document(candidate, key).await? {
                let (existing, record) = if !inline_body(&stored)
                    && damaged(self.stored_body(key).await?.as_ref())
                {
                    let joined = self.repaired(candidate, key, stored, value)?;
                    let record = serde_json::from_value(joined.clone())
                        .map_err(|error| unparseable(candidate, key, error))?;
                    (joined, record)
                } else {
                    let (inline, record, _) = self.whole_job(None, candidate, key, stored).await?;
                    (inline, record)
                };
                if !crate::jobs::same_frozen_body(&existing, value) {
                    return Err(conflict(format!(
                        "snapshot would replace the frozen body of job `{key}`"
                    )));
                }
                if candidate == collection {
                    previous = Some(existing);
                } else if !matching_pair(collection, job, &record)? {
                    return Err(conflict(format!(
                        "snapshot job `{key}` diverges from its stored counterpart"
                    )));
                }
            }
        }
        if collection == JOB_ARCHIVE_COLLECTION
            && let Some(hot) =
                snapshot_documents(snapshot, JOBS_COLLECTION).and_then(|docs| docs.get(key))
        {
            let (inline, record, _) = self
                .whole_job(Some(snapshot), JOBS_COLLECTION, key, hot.clone())
                .await?;
            if !crate::jobs::same_frozen_body(&inline, value)
                || !matching_pair(collection, job, &record)?
            {
                return Err(conflict(format!(
                    "snapshot hot and archived job `{key}` have divergent lineage"
                )));
            }
        }
        Ok(previous)
    }

    async fn stored_body(&self, key: &str) -> Result<Option<Value>, CogniGraphError> {
        self.backend.get_document(JOB_BODIES_COLLECTION, key).await
    }

    /// A body is stored under its job id and shared by that job's headers.
    /// One the snapshot carries without a header for the same job would end
    /// up under the stored header, so it must equal the stored body, or, if
    /// that one is damaged, belong to the header. A body is parsed here
    /// unless it was joined with its header before.
    pub(super) async fn validate_snapshot_job_bodies(
        &self,
        tenant: &str,
        incarnation: &str,
        snapshot: &Value,
    ) -> Result<(), CogniGraphError> {
        let Some(bodies) = snapshot_documents(snapshot, JOB_BODIES_COLLECTION) else {
            return Ok(());
        };
        let headers = [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION]
            .into_iter()
            .filter_map(|collection| snapshot_documents(snapshot, collection))
            .collect::<Vec<_>>();
        'bodies: for (key, body) in bodies {
            let header = headers.iter().find_map(|documents| documents.get(key));
            let detached = header
                .is_none_or(inline_body)
                .then(|| JobBody::deserialize(body))
                .transpose()
                .map_err(|error| unparseable_import(JOB_BODIES_COLLECTION, key, error))?;
            for inline in headers
                .iter()
                .filter_map(|docs| docs.get(key))
                .filter(|doc| inline_body(doc))
            {
                if !crate::jobs::same_frozen_body(inline, body) {
                    return Err(conflict(format!(
                        "detached and inline frozen body of job `{key}` differ"
                    )));
                }
            }
            let stored = self.stored_body(key).await?;
            let repair = damaged(stored.as_ref());
            if !repair && stored.is_some_and(|stored| !crate::jobs::same_frozen_body(body, &stored))
            {
                return Err(conflict(format!(
                    "snapshot would replace the frozen body of job `{key}` in storage"
                )));
            }
            if header.is_some() {
                // Both the whole job and its hot/archive lineage were
                // checked while processing the incoming header.
                continue;
            }
            // A detached repair changes the job read through a stored
            // header. Validate that job and its counterpart before commit,
            // just as for a snapshot that carries the header as well.
            for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
                let Some(row) = self.backend.get_document(collection, key).await? else {
                    continue;
                };
                let (joined, body_origin) = if inline_body(&row) {
                    if !crate::jobs::same_frozen_body(&row, body) {
                        return Err(conflict(format!(
                            "body of job `{key}` conflicts with its stored inline record"
                        )));
                    }
                    (row, JobOrigin::Stored)
                } else if repair {
                    (
                        self.repaired(collection, key, row, body)?,
                        JobOrigin::Incoming,
                    )
                } else {
                    (join_body(row, body)?, JobOrigin::Incoming)
                };
                // The supplied body already parsed on its own above.
                let job = JobRecord::deserialize(&joined)
                    .map_err(|error| unparseable(collection, key, error))?;
                self.validate_job_lineage(snapshot, collection, key, &joined, &job)
                    .await?;
                self.jobs.validate_snapshot_job(
                    tenant,
                    incarnation,
                    key,
                    &job,
                    collection == JOB_ARCHIVE_COLLECTION,
                    JobOrigins {
                        header: JobOrigin::Stored,
                        body: body_origin,
                    },
                )?;
                self.jobs.validate_snapshot_body(&job, body_origin)?;
                continue 'bodies;
            }
            if let Some(body) = detached {
                self.jobs.validate_detached_body(&body)?;
            }
        }
        Ok(())
    }
}
