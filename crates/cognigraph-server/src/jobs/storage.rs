//! Storage.

use super::*;

/// Copy-first archival may finish between the first miss and the hot read.
/// A second archive read on a double miss sees the immutable copy.
pub(super) const JOB_LOOKUP: [(&str, bool); 3] = [
    (JOB_ARCHIVE_COLLECTION, true),
    (JOBS_COLLECTION, false),
    (JOB_ARCHIVE_COLLECTION, true),
];

/// Headers read per page when a whole hot collection is scanned.
const HEADER_PAGE: usize = 256;

pub(super) fn header_document(header: &JobHeader) -> Result<Value, CogniGraphError> {
    let mut document = serde_json::to_value(header)?;
    document["_key"] = json!(header.id);
    Ok(document)
}

impl JobManager {
    pub(super) async fn ensure_repository(&self, tenant: &str) -> Result<(), CogniGraphError> {
        let result: Result<(), CogniGraphError> = CURRENT_TENANT
            .scope(tenant.into(), async {
                for collection in [
                    JOBS_COLLECTION,
                    JOB_ARCHIVE_COLLECTION,
                    JOB_CATALOG_COLLECTION,
                    JOB_BODIES_COLLECTION,
                ] {
                    self.raw_backend
                        .ensure_collection(collection, CollectionType::Document)
                        .await?;
                }
                Ok(())
            })
            .await;
        match result {
            Ok(()) => {
                self.collection_errors.lock().recover().remove(tenant);
                Ok(())
            }
            Err(error) => {
                if !catalog_listing::store_busy(&error) {
                    self.collection_errors
                        .lock()
                        .recover()
                        .insert(tenant.into(), error.to_string());
                }
                Err(error)
            }
        }
    }

    /// Store a new job: the body first, so a crash between the two writes
    /// leaves an unreferenced body rather than a header without one. Runs
    /// under the transition lock after admission found no record with this
    /// id, so a body already under the id is a leftover and is replaced.
    pub(super) async fn create_raw(
        &self,
        tenant: &str,
        job: &JobRecord,
    ) -> Result<(), CogniGraphError> {
        let stored = self.put_body(tenant, &job.id, &job.body).await;
        self.record_data_error(tenant, &stored);
        stored?;
        let result = CURRENT_TENANT
            .scope(
                tenant.into(),
                self.raw_backend
                    .create_document(JOBS_COLLECTION, header_document(&job.header)?),
            )
            .await
            .map(|_| ());
        self.record_data_error(tenant, &result);
        if result.is_ok() {
            self.sync_catalog_best_effort(tenant, &job.header).await;
        }
        result
    }

    /// Rewrite the job's header. A record read in the inline form moves its
    /// body out first, so the header never refers to a body that is absent.
    pub(super) async fn save_raw(
        &self,
        tenant: &str,
        job: &JobRecord,
    ) -> Result<(), CogniGraphError> {
        #[cfg(test)]
        if self.take_injected_write_fault(job.status) {
            let result = Err(CogniGraphError::BackendError(
                "injected job record write failure".into(),
            ));
            self.record_data_error(tenant, &result);
            return result;
        }
        if !job.body_stored {
            // The typed payload may omit fields frozen by another version.
            // Use the same raw detachment as archive, under the transition lock.
            self.header_with_stored_body(tenant, &job.id)
                .await?
                .ok_or_else(|| CogniGraphError::DocumentNotFound {
                    collection: JOBS_COLLECTION.into(),
                    key: job.id.clone(),
                })?;
        }
        let result = CURRENT_TENANT
            .scope(
                tenant.into(),
                self.raw_backend.replace_document(
                    JOBS_COLLECTION,
                    &job.id,
                    header_document(&job.header)?,
                ),
            )
            .await
            .map(|_| ());
        self.record_data_error(tenant, &result);
        if result.is_ok() {
            self.sync_catalog_best_effort(tenant, &job.header).await;
        }
        result
    }

    pub(super) async fn get_raw(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<Option<JobRecord>, CogniGraphError> {
        self.get_raw_from(tenant, JOBS_COLLECTION, id).await
    }

    pub(super) async fn get_raw_any(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<Option<JobRecord>, CogniGraphError> {
        // Copy-first archival can intentionally leave both records present if
        // deleting the hot copy fails. Prefer the immutable archive so public
        // lifecycle operations fail closed until reconciliation removes the
        // duplicate.
        for (collection, archived) in JOB_LOOKUP {
            if let Some(job) = self.get_raw_from(tenant, collection, id).await? {
                if archived {
                    validate_archive_record(&job)?;
                }
                return Ok(Some(job));
            }
        }
        Ok(None)
    }

    /// A whole record, header and body.
    pub(super) async fn get_raw_from(
        &self,
        tenant: &str,
        collection: &str,
        id: &str,
    ) -> Result<Option<JobRecord>, CogniGraphError> {
        let Some(document) = self.stored_document(tenant, collection, id).await? else {
            return Ok(None);
        };
        let result = self
            .record_from_document(tenant, collection, id, document)
            .await;
        self.record_data_error(tenant, &result);
        result.map(Some)
    }

    /// The header alone, from a record in either form.
    pub(super) async fn get_header_from(
        &self,
        tenant: &str,
        collection: &str,
        id: &str,
    ) -> Result<Option<JobHeader>, CogniGraphError> {
        let Some(document) = self.stored_document(tenant, collection, id).await? else {
            return Ok(None);
        };
        let result =
            serde_json::from_value(document).map_err(|error| unparseable(collection, id, error));
        self.record_data_error(tenant, &result);
        result.map(Some)
    }

    /// Re-read the hot header of a record whose body is already in hand.
    /// Returns false when the record is gone.
    pub(super) async fn refresh_header(
        &self,
        tenant: &str,
        job: &mut JobRecord,
    ) -> Result<bool, CogniGraphError> {
        let Some(document) = self
            .stored_document(tenant, JOBS_COLLECTION, &job.id)
            .await?
        else {
            return Ok(false);
        };
        let inline = document.get("_execution").is_some();
        let header = serde_json::from_value(document)
            .map_err(|error| unparseable(JOBS_COLLECTION, &job.id, error));
        self.record_data_error(tenant, &header);
        job.header = header?;
        if !inline {
            job.body_stored = true;
        }
        Ok(true)
    }

    pub(super) async fn stored_document(
        &self,
        tenant: &str,
        collection: &str,
        id: &str,
    ) -> Result<Option<Value>, CogniGraphError> {
        let result = CURRENT_TENANT
            .scope(tenant.into(), self.raw_backend.get_document(collection, id))
            .await;
        self.record_data_error(tenant, &result);
        result
    }

    pub(super) async fn sync_catalog_best_effort(&self, tenant: &str, job: &JobHeader) {
        if let Err(error) = self.upsert_catalog(tenant, job).await {
            tracing::warn!(tenant, job_id = job.id, %error, "job catalog update deferred");
            self.catalog_errors
                .lock()
                .recover()
                .insert(tenant.into(), error.to_string());
        }
    }

    pub(super) async fn upsert_catalog(
        &self,
        tenant: &str,
        job: &JobHeader,
    ) -> Result<(), CogniGraphError> {
        let catalog = JobCatalogRecord::from_job(job);
        let key = catalog.key.clone();
        let document = serde_json::to_value(catalog)?;
        let existing = CURRENT_TENANT
            .scope(
                tenant.into(),
                self.raw_backend.get_document(JOB_CATALOG_COLLECTION, &key),
            )
            .await?;
        let result: Result<(), CogniGraphError> = if existing.is_some() {
            CURRENT_TENANT
                .scope(
                    tenant.into(),
                    self.raw_backend
                        .replace_document(JOB_CATALOG_COLLECTION, &key, document),
                )
                .await
                .map(|_| ())
        } else {
            match CURRENT_TENANT
                .scope(
                    tenant.into(),
                    self.raw_backend
                        .create_document(JOB_CATALOG_COLLECTION, document.clone()),
                )
                .await
            {
                Err(CogniGraphError::DocumentConflict(_)) => CURRENT_TENANT
                    .scope(
                        tenant.into(),
                        self.raw_backend
                            .replace_document(JOB_CATALOG_COLLECTION, &key, document),
                    )
                    .await
                    .map(|_| ()),
                Ok(_) => Ok(()),
                Err(error) => Err(error),
            }
        };
        result
    }

    /// Copy a terminal header to the archive. The body stays where it is and
    /// is shared; the caller has made sure it is stored.
    pub(super) async fn copy_to_archive(
        &self,
        tenant: &str,
        job: &JobHeader,
    ) -> Result<JobHeader, CogniGraphError> {
        match CURRENT_TENANT
            .scope(
                tenant.into(),
                self.raw_backend
                    .create_document(JOB_ARCHIVE_COLLECTION, header_document(job)?),
            )
            .await
        {
            Ok(_) => Ok(job.clone()),
            Err(CogniGraphError::DocumentConflict(_)) => {
                let existing = self
                .get_header_from(tenant, JOB_ARCHIVE_COLLECTION, &job.id)
                .await?
                .ok_or_else(|| {
                    CogniGraphError::BackendError(format!(
                        "archive insert for job `{}` conflicted but no archive record is readable",
                        job.id
                    ))
                })?;
                validate_archive_record(&existing)?;
                if !same_archived_lineage(job, &existing)?
                    || (self
                        .stored_document(tenant, JOBS_COLLECTION, &job.id)
                        .await?
                        .is_some()
                        && !self.duplicate_bodies_match(tenant, &job.id).await?)
                {
                    return Err(CogniGraphError::BackendError(format!(
                        "archive conflict for job `{}` does not match the authoritative job",
                        job.id
                    )));
                }
                Ok(existing)
            }
            Err(error) => Err(error),
        }
    }

    /// Every hot header, read in pages of projected fields so no frozen body
    /// is loaded, whichever form the records are stored in.
    pub(super) async fn list_headers(
        &self,
        tenant: &str,
    ) -> Result<Vec<JobHeader>, CogniGraphError> {
        let result = self.list_headers_inner(tenant).await;
        self.record_data_error(tenant, &result);
        result
    }

    async fn list_headers_inner(&self, tenant: &str) -> Result<Vec<JobHeader>, CogniGraphError> {
        let fields = job_header_fields();
        let mut headers = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let page = CURRENT_TENANT
                .scope(
                    tenant.into(),
                    self.raw_backend.list_documents_after_key(
                        JOBS_COLLECTION,
                        after.as_deref(),
                        &fields,
                        HEADER_PAGE,
                    ),
                )
                .await?;
            let full = page.len() == HEADER_PAGE;
            for document in page {
                after = document
                    .get("_key")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                headers.push(serde_json::from_value(document).map_err(|error| {
                    unparseable(JOBS_COLLECTION, after.as_deref().unwrap_or_default(), error)
                })?);
            }
            if !full || after.is_none() {
                return Ok(headers);
            }
        }
    }
}
