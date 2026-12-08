//! What this process has validated of each tenant's governed history.
//!
//! Reconciling a promotion target, or validating a tenant's M26 deployment
//! chains, reads and checks the whole history behind it. Head reads, ingest
//! admission and governed transitions need the answer, not a fresh proof,
//! as long as nothing in the tenant changed since the last full validation.
//! Every governed write of a tenant (records, heads, deployment batches,
//! snapshot import), its integrity latch and its retirement drop what was
//! remembered for it, and a change of the governance root drops everything.
//! An answer is remembered only if no such drop happened while it was being
//! computed (the tenant's epoch is unchanged).
//!
//! Status, recovery, snapshot import and the explicit reconcile route still
//! validate in full; they are what catches a store changed behind the
//! server's back.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::materialized_repairs::SemanticRepairDeploymentDecision;
use crate::panic_boundary::Recover;

/// Validated M26 deployment chains, by space type.
pub(crate) type DeploymentChains = BTreeMap<String, Vec<SemanticRepairDeploymentDecision>>;

#[derive(Default)]
struct TenantState {
    epoch: u64,
    /// Reconciled promotion targets, as (incarnation, target key).
    targets: HashSet<(String, String)>,
    /// Validated deployment chains, with the incarnation they belong to.
    deployments: Option<(String, Arc<DeploymentChains>)>,
}

#[derive(Default)]
pub(crate) struct ValidatedState {
    tenants: Mutex<HashMap<String, TenantState>>,
    /// Bumped by `invalidate_all`, part of every tenant's epoch.
    generation: Mutex<u64>,
}

/// The point in a tenant's history an answer was computed at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Epoch(u64, u64);

impl ValidatedState {
    pub(crate) fn epoch(&self, tenant: &str) -> Epoch {
        let generation = *self.generation.lock().recover();
        let tenants = self.tenants.lock().recover();
        Epoch(
            generation,
            tenants.get(tenant).map_or(0, |state| state.epoch),
        )
    }

    /// Something in the tenant changed: forget what was validated.
    pub(crate) fn invalidate(&self, tenant: &str) {
        let mut tenants = self.tenants.lock().recover();
        let state = tenants.entry(tenant.to_string()).or_default();
        state.epoch = state.epoch.wrapping_add(1);
        state.targets.clear();
        state.deployments = None;
    }

    /// The trust root changed: forget everything.
    pub(crate) fn invalidate_all(&self) {
        let mut generation = self.generation.lock().recover();
        *generation = generation.wrapping_add(1);
        for state in self.tenants.lock().recover().values_mut() {
            state.targets.clear();
            state.deployments = None;
        }
    }

    pub(crate) fn target_reconciled(&self, tenant: &str, incarnation: &str, target: &str) -> bool {
        self.tenants
            .lock()
            .recover()
            .get(tenant)
            .is_some_and(|state| {
                state
                    .targets
                    .contains(&(incarnation.to_string(), target.to_string()))
            })
    }

    pub(crate) fn remember_target(&self, tenant: &str, at: Epoch, incarnation: &str, target: &str) {
        if self.epoch(tenant) != at {
            return;
        }
        self.tenants
            .lock()
            .recover()
            .entry(tenant.to_string())
            .or_default()
            .targets
            .insert((incarnation.to_string(), target.to_string()));
    }

    pub(crate) fn deployment_chains(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Option<Arc<DeploymentChains>> {
        let tenants = self.tenants.lock().recover();
        let (stored, chains) = tenants.get(tenant)?.deployments.as_ref()?;
        (stored == incarnation).then(|| chains.clone())
    }

    pub(crate) fn remember_deployment_chains(
        &self,
        tenant: &str,
        at: Epoch,
        incarnation: &str,
        chains: Arc<DeploymentChains>,
    ) {
        if self.epoch(tenant) != at {
            return;
        }
        self.tenants
            .lock()
            .recover()
            .entry(tenant.to_string())
            .or_default()
            .deployments = Some((incarnation.to_string(), chains));
    }
}
