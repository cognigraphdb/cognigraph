//! The side-view scope registry keeps handing out scopes after a panic
//! poisoned its lock, and a live scope is still shared.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;

#[test]
fn scopes_are_still_handed_out_after_the_lock_is_poisoned() {
    let views = SideViews::default();
    let before = views.scope("acme", "1");
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = views.scopes.lock().unwrap();
        panic!("poison the lock");
    }));
    assert!(views.scopes.is_poisoned());

    let again = views.scope("acme", "1");
    assert!(Arc::ptr_eq(&before, &again));
    let other = views.scope("beta", "1");
    assert!(!Arc::ptr_eq(&before, &other));
}
