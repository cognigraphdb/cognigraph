//! The recovery ledger keeps its deferred tenants after a panic poisoned
//! its lock.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;

#[test]
fn the_ledger_keeps_working_after_its_lock_is_poisoned() {
    let ledger = RecoveryLedger::default();
    ledger.defer("acme", "1");
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = ledger.deferred.lock().unwrap();
        panic!("poison the lock");
    }));
    assert!(ledger.deferred.is_poisoned());

    ledger.defer("beta", "2");
    assert_eq!(ledger.deferred_incarnation("acme").as_deref(), Some("1"));
    ledger.forget("acme");
    assert_eq!(ledger.deferred(), ["beta"]);
}
