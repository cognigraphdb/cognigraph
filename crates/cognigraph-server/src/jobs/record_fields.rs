//! Record fields.

/// The stored header fields: everything but the frozen input and execution
/// payload, so scans of records in either form never carry the body.
pub(super) fn job_header_fields() -> Vec<String> {
    [
        "id",
        "schema_version",
        "tenant",
        "tenant_incarnation",
        "kind",
        "status",
        "idempotency_key_hash",
        "input_digest",
        "actor",
        "attempt",
        "recoveries",
        "created_at_ms",
        "updated_at_ms",
        "started_at_ms",
        "finished_at_ms",
        "archived_at_ms",
        "progress",
        "result",
        "error",
        "events",
        "retry_requests",
    ]
    .map(str::to_string)
    .to_vec()
}
