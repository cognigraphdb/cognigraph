//! The draft job's final pass, off the runtime workers.

use super::*;

/// On the final pass, run the cross-document specificity check
/// (`finalize_draft`) and the gate advisor over the whole corpus on the
/// blocking pool, and return the finished space, its skips and the advice.
/// Both are synchronous and grow with the corpus; on a runtime worker they
/// would hold it for the whole pass. The corpus is read from the job's
/// shared frozen body, not copied. Any other pass returns its input as is.
pub(super) async fn finish_draft_off_runtime(
    space: SpaceType,
    skips: Vec<String>,
    body: &Arc<JobBody>,
    final_pass: bool,
) -> Result<
    (
        SpaceType,
        Vec<String>,
        Option<cognigraph_construct::GateAdvisorReport>,
    ),
    CogniGraphError,
> {
    if !final_pass {
        return Ok((space, skips, None));
    }
    let body = Arc::clone(body);
    tokio::task::spawn_blocking(move || {
        let JobPayload::Draft { documents, .. } = &body.payload else {
            return Err(CogniGraphError::BackendError(
                "the draft's final pass ran on a job that is not a draft".into(),
            ));
        };
        let (mut space, mut skips) = (space, skips);
        cognigraph_construct::finalize_draft(&mut space, documents, &mut skips);
        let advice =
            cognigraph_construct::advise_gates_over(&space, &[], documents.iter().flatten());
        Ok((space, skips, Some(advice)))
    })
    .await
    .map_err(|error| {
        CogniGraphError::BackendError(format!("the draft's final pass did not finish: {error}"))
    })?
}
