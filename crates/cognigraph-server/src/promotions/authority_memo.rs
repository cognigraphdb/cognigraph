//! Records already read and validated within one governed validation.
//!
//! Validating a tenant's M26 deployment chains walks every deployment
//! decision, and each one re-reads its generation (up to 16 MiB), the
//! promotion decision and evidence behind it, and the evidence again through
//! the generation's own validation. Stored governed records are immutable
//! and their validators are pure functions of the stored records, and the
//! caller holds the tenant's transition lock, so within one such call a
//! record read and validated once is the same record the second time. The
//! memo lives only for that call (a task-local scope); nothing is kept
//! between requests.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;

use crate::materialized_repairs::SemanticRepairGenerationRecord;

use super::{PromotionDecision, PromotionEvidence};

#[derive(Default)]
pub(crate) struct AuthorityMemo {
    decisions: HashMap<String, PromotionDecision>,
    evidence: HashMap<String, PromotionEvidence>,
    generations: HashMap<String, SemanticRepairGenerationRecord>,
}

tokio::task_local! {
    static AUTHORITY_MEMO: RefCell<AuthorityMemo>;
}

/// Run `work` with a memo, or inside the caller's memo if one is open.
pub(crate) async fn with_authority_memo<F: Future>(work: F) -> F::Output {
    if AUTHORITY_MEMO.try_with(|_| ()).is_ok() {
        work.await
    } else {
        AUTHORITY_MEMO
            .scope(RefCell::new(AuthorityMemo::default()), work)
            .await
    }
}

fn read<T: Clone>(pick: impl FnOnce(&AuthorityMemo) -> Option<&T>) -> Option<T> {
    AUTHORITY_MEMO
        .try_with(|memo| pick(&memo.borrow()).cloned())
        .ok()
        .flatten()
}

fn write(put: impl FnOnce(&mut AuthorityMemo)) {
    let _ = AUTHORITY_MEMO.try_with(|memo| put(&mut memo.borrow_mut()));
}

pub(crate) fn memo_decision(key: &str) -> Option<PromotionDecision> {
    read(|memo| memo.decisions.get(key))
}

pub(crate) fn remember_decision(key: &str, record: &PromotionDecision) {
    write(|memo| {
        memo.decisions.insert(key.to_string(), record.clone());
    });
}

pub(crate) fn memo_evidence(key: &str) -> Option<PromotionEvidence> {
    read(|memo| memo.evidence.get(key))
}

pub(crate) fn remember_evidence(key: &str, record: &PromotionEvidence) {
    write(|memo| {
        memo.evidence.insert(key.to_string(), record.clone());
    });
}

pub(crate) fn memo_generation(key: &str) -> Option<SemanticRepairGenerationRecord> {
    read(|memo| memo.generations.get(key))
}

pub(crate) fn remember_generation(key: &str, record: &SemanticRepairGenerationRecord) {
    write(|memo| {
        memo.generations.insert(key.to_string(), record.clone());
    });
}
