//! Job bodies: the frozen input and execution payload, stored once per job.

use super::*;

/// A split header is unreadable without its required body. The store
/// answered the lookup, so retrying the backend cannot repair the record.
pub(super) fn missing_body(id: &str) -> CogniGraphError {
    CogniGraphError::UnreadableRecord(format!(
        "stored record `{JOB_BODIES_COLLECTION}/{id}` is missing"
    ))
}

/// Whether a stored job document still carries its body inline.
pub(crate) fn inline_body(document: &Value) -> bool {
    document.get("_execution").is_some()
}

/// A header document joined with its body document into the inline form
/// that validation and provenance read.
pub(crate) fn join_body(mut header: Value, body: &Value) -> Result<Value, CogniGraphError> {
    let (Some(object), Some(input), Some(execution)) = (
        header.as_object_mut(),
        body.get("input"),
        body.get("_execution"),
    ) else {
        return Err(CogniGraphError::DocumentConflict(
            "job body or header is malformed".into(),
        ));
    };
    object.insert("input".into(), input.clone());
    object.insert("_execution".into(), execution.clone());
    Ok(header)
}

/// Which of a job's two documents does not parse.
pub(crate) enum JobDocumentError {
    Header(serde_json::Error),
    Body(serde_json::Error),
}

impl JobRecord {
    /// The record of a header document and its body document. They parse on
    /// their own, so that the error tells which one it is about.
    pub(crate) fn from_documents(header: &Value, body: &Value) -> Result<Self, JobDocumentError> {
        Ok(Self {
            header: JobHeader::deserialize(header).map_err(JobDocumentError::Header)?,
            body: Arc::new(JobBody::deserialize(body).map_err(JobDocumentError::Body)?),
            body_stored: false,
        })
    }
}

impl JobManager {
    pub(super) async fn put_body(
        &self,
        tenant: &str,
        id: &str,
        body: &JobBody,
    ) -> Result<(), CogniGraphError> {
        self.put_body_document(tenant, id, serde_json::to_value(body)?)
            .await
    }

    async fn put_body_document(
        &self,
        tenant: &str,
        id: &str,
        mut document: Value,
    ) -> Result<(), CogniGraphError> {
        document["_key"] = json!(id);
        let created = CURRENT_TENANT
            .scope(
                tenant.into(),
                self.raw_backend
                    .create_document(JOB_BODIES_COLLECTION, document.clone()),
            )
            .await;
        match created {
            Ok(_) => Ok(()),
            Err(CogniGraphError::DocumentConflict(_)) => CURRENT_TENANT
                .scope(
                    tenant.into(),
                    self.raw_backend
                        .replace_document(JOB_BODIES_COLLECTION, id, document),
                )
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn read_body(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<Arc<JobBody>, CogniGraphError> {
        let document = self
            .stored_document(tenant, JOB_BODIES_COLLECTION, id)
            .await?
            .ok_or_else(|| missing_body(id))?;
        let body = serde_json::from_value(document)
            .map_err(|error| unparseable(JOB_BODIES_COLLECTION, id, error))?;
        Ok(Arc::new(body))
    }

    /// The whole record of a document read from `collection` under `id`.
    pub(super) async fn record_from_document(
        &self,
        tenant: &str,
        collection: &str,
        id: &str,
        document: Value,
    ) -> Result<JobRecord, CogniGraphError> {
        let named = |error| unparseable(collection, id, error);
        if inline_body(&document) {
            return serde_json::from_value(document).map_err(named);
        }
        let header: JobHeader = serde_json::from_value(document).map_err(named)?;
        let body = self.read_body(tenant, &header.id).await?;
        Ok(JobRecord {
            header,
            body,
            body_stored: true,
        })
    }

    /// The hot record for one worker step. The body of a job stepped
    /// recently comes from memory, so a long job reads it once.
    pub(super) async fn load_step(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<Option<JobRecord>, CogniGraphError> {
        let Some(document) = self.stored_document(tenant, JOBS_COLLECTION, id).await? else {
            return Ok(None);
        };
        let named = |error| unparseable(JOBS_COLLECTION, id, error);
        if inline_body(&document) {
            let job = serde_json::from_value(document).map_err(named);
            self.record_data_error(tenant, &job);
            return job.map(Some);
        }
        let header = serde_json::from_value::<JobHeader>(document).map_err(named);
        self.record_data_error(tenant, &header);
        let header = header?;
        let body = match self.cached_body(tenant, id) {
            Some(body) => body,
            None => {
                let body = self.read_body(tenant, id).await;
                self.record_data_error(tenant, &body);
                let body = body?;
                self.remember_body(tenant, id, body.clone());
                body
            }
        };
        Ok(Some(JobRecord {
            header,
            body,
            body_stored: true,
        }))
    }

    fn cached_body(&self, tenant: &str, id: &str) -> Option<Arc<JobBody>> {
        let mut cache = self.step_bodies.lock().recover();
        let position = cache
            .iter()
            .position(|(cached_tenant, cached_id, _)| cached_tenant == tenant && cached_id == id)?;
        let entry = cache.remove(position)?;
        let body = entry.2.clone();
        cache.push_back(entry);
        Some(body)
    }

    fn remember_body(&self, tenant: &str, id: &str, body: Arc<JobBody>) {
        let mut cache = self.step_bodies.lock().recover();
        cache.retain(|(cached_tenant, cached_id, _)| cached_tenant != tenant || cached_id != id);
        cache.push_back((tenant.into(), id.into(), body));
        while cache.len() > STEP_BODY_CACHE {
            cache.pop_front();
        }
    }

    /// Drop a tenant's cached bodies when its stored jobs may have been
    /// replaced (recovery after import or activation, retirement).
    pub(super) fn forget_bodies(&self, tenant: &str) {
        self.step_bodies
            .lock()
            .recover()
            .retain(|(cached_tenant, _, _)| cached_tenant != tenant);
    }

    /// The hot header, with its body moved out first if the record is still
    /// in the inline form, so the header can be copied or rewritten alone.
    pub(super) async fn header_with_stored_body(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<Option<JobHeader>, CogniGraphError> {
        let Some(document) = self.stored_document(tenant, JOBS_COLLECTION, id).await? else {
            return Ok(None);
        };
        let named = |error| unparseable(JOBS_COLLECTION, id, error);
        if inline_body(&document) {
            if self
                .stored_document(tenant, JOB_ARCHIVE_COLLECTION, id)
                .await?
                .is_some()
                && !self.duplicate_bodies_match(tenant, id).await?
            {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "job `{id}` has an unsafe archive duplicate"
                )));
            }
            // Validate the typed payload but retain every frozen field, including
            // extensions this binary does not interpret.
            let job = JobRecord::deserialize(&document).map_err(named)?;
            let body = json!({"input":document["input"],"_execution":document["_execution"]});
            let stored = self.put_body_document(tenant, id, body).await;
            self.record_data_error(tenant, &stored);
            stored?;
            return Ok(Some(job.header));
        }
        let header = serde_json::from_value(document).map_err(named);
        self.record_data_error(tenant, &header);
        header.map(Some)
    }
}

impl JobManager {
    /// Re-read the header of the job a worker step holds, keeping its body.
    pub(super) async fn refresh_step(
        &self,
        tenant: &str,
        job: &mut JobRecord,
    ) -> Result<(), CogniGraphError> {
        if self.refresh_header(tenant, job).await? {
            return Ok(());
        }
        Err(CogniGraphError::DocumentNotFound {
            collection: "jobs".into(),
            key: job.id.clone(),
        })
    }
}
