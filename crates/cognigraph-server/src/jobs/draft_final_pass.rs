//! The draft job's final pass, off the runtime workers.

use super::*;

/// On the final pass, run the cross-document specificity check
/// (`finalize_draft`) and the gate advisor over the whole corpus on the
/// blocking pool, and return the finished space, its skips and the advice.
/// Both are synchronous and grow with the corpus; on a runtime worker they
/// would hold it for the whole pass. Any other pass returns its input as is.
pub(super) async fn finish_draft_off_runtime(
    space: SpaceType,
    skips: Vec<String>,
    documents: &[Vec<Chunk>],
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
    let documents = documents.to_vec();
    tokio::task::spawn_blocking(move || {
        let (mut space, mut skips) = (space, skips);
        cognigraph_construct::finalize_draft(&mut space, &documents, &mut skips);
        let corpus: Vec<Chunk> = documents.iter().flatten().cloned().collect();
        let advice = cognigraph_construct::advise_gates(&space, &[], &corpus);
        (space, skips, Some(advice))
    })
    .await
    .map_err(|error| {
        CogniGraphError::BackendError(format!("the draft's final pass did not finish: {error}"))
    })
}
