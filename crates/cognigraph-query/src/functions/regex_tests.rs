//! The pattern cache hands every row the same compiled regex, keeps the
//! case-insensitive flag apart, and stays correct after it is emptied.

use std::sync::{Arc, Mutex, MutexGuard};

use super::{CACHE_CAPACITY, compiled};

/// The cache is process-wide; the filling test would empty it under the
/// others.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn the_same_pattern_is_compiled_once_and_shared() {
    let _serial = serial();
    let first = compiled("^cg-cache-[0-9]+$", false).unwrap();
    let second = compiled("^cg-cache-[0-9]+$", false).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(first.is_match("cg-cache-42"));
}

#[test]
fn the_case_flag_is_part_of_the_pattern() {
    let _serial = serial();
    let exact = compiled("^cg-case$", false).unwrap();
    let folded = compiled("^cg-case$", true).unwrap();
    assert!(!Arc::ptr_eq(&exact, &folded));
    assert!(!exact.is_match("CG-CASE"));
    assert!(folded.is_match("CG-CASE"));
}

#[test]
fn an_invalid_pattern_is_none_every_time() {
    let _serial = serial();
    assert!(compiled("(unclosed", false).is_none());
    assert!(compiled("(unclosed", false).is_none());
}

#[test]
fn patterns_still_compile_after_the_cache_fills() {
    let _serial = serial();
    for i in 0..CACHE_CAPACITY * 2 + 3 {
        let re = compiled(&format!("^cg-fill-{i}$"), i % 2 == 0).unwrap();
        assert!(re.is_match(&format!("cg-fill-{i}")), "{i}");
        assert!(!re.is_match(&format!("cg-fill-{i}x")), "{i}");
    }
}
