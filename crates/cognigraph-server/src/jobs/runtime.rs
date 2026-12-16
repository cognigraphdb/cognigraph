//! Runtime.

use super::*;

#[derive(Clone)]
pub(super) struct JobRuntime {
    pub(super) registry: Option<Arc<crate::tenancy::TenantRegistry>>,
    pub(super) backend: Arc<dyn GraphBackend>,
    pub(super) side_views: Arc<crate::side_views::SideViews>,
    pub(super) cache: Option<Arc<dyn QueryCache>>,
    pub(super) auth: Option<Arc<AuthProvider>>,
    pub(super) promotions: Weak<crate::promotions::PromotionManager>,
    pub(super) artifact_cas: Option<Arc<crate::artifact_cas::LocalArtifactCas>>,
    pub(super) artifact_executable_digest: Option<String>,
    pub(super) embedder: Option<Arc<dyn EmbeddingProvider>>,
    pub(super) sideviews_completion: Option<Arc<dyn CompletionProvider>>,
    /// The general completion provider (`state.completion`), used by
    /// `construct.draft`. Deliberately NOT the side-view provider: drafting
    /// proposes governed vocabulary, side-view generation writes quarantined
    /// retrieval surfaces, and the two are configured independently.
    pub(super) completion: Option<Arc<dyn CompletionProvider>>,
}
impl JobRuntime {
    pub(super) fn from_state(state: &AppState) -> Self {
        Self {
            registry: state.tenant_registry.clone(),
            backend: state.managed_backend.clone(),
            side_views: state.side_views.clone(),
            cache: state.cache.clone(),
            auth: state.auth.clone(),
            promotions: Arc::downgrade(&state.promotions),
            artifact_cas: state.artifact_cas.clone(),
            artifact_executable_digest: state.artifact_executable_digest.clone(),
            embedder: state.embedder.clone(),
            sideviews_completion: state.sideviews_completion.clone(),
            completion: state.completion.clone(),
        }
    }

    pub(super) async fn invalidate_search_results(&self) {
        if let Some(cache) = self.cache.as_deref() {
            cache.invalidate_results().await;
        }
    }
}
#[derive(Clone)]
pub(super) struct ScheduledWork {
    pub(super) retry_at: Option<tokio::time::Instant>,
    /// Steps in a row the store refused before they began.
    pub(super) refusals: u32,
    pub(super) runtime: JobRuntime,
    pub(super) tenant: String,
    pub(super) id: String,
}
#[derive(Default)]
pub(super) struct FairQueue {
    pub(super) by_tenant: HashMap<String, VecDeque<ScheduledWork>>,
    pub(super) rotation: VecDeque<String>,
    pub(super) running: Option<(String, String)>,
    /// A retry or queued cancellation after dispatch can supersede the
    /// running step's outcome. There is only one running step.
    pub(super) handoff: Option<DispatchOutcome>,
    /// The running step claimed its job, or found it claimed. Until then
    /// the step did nothing, so it can be repeated.
    pub(super) begun: bool,
    pub(super) dispatcher_alive: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DispatchOutcome {
    Complete,
    Continue,
    Parked,
    StoreBusy,
    /// The store refused both the claim and the record of that failure.
    Refused,
}
