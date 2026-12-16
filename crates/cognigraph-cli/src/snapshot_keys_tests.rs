//! A repeated key is found wherever it is, in memory, in one long run or in
//! runs that need more than one merge, and distinct keys always pass.

use super::*;

/// `count` distinct keys in an order unrelated to their sorting.
fn scattered(count: usize) -> Vec<String> {
    (0..count as u64)
        .map(|i| format!("{:016x}", i.wrapping_mul(0x9E37_79B9_7F4A_7C15)))
        .collect()
}

fn check(keys: &[String]) -> Result<(), String> {
    let mut seen = DocumentKeys::default();
    for key in keys {
        seen.insert("notes", key)?;
    }
    seen.finish("notes")
}

#[test]
fn a_repeated_key_is_found_wherever_it_is() {
    let count = 2 * BATCH + 10;
    let ascending: Vec<String> = (0..count).map(|i| format!("key{i:08}")).collect();
    for keys in [ascending, scattered(count)] {
        check(&keys).unwrap();
        for (from, at) in [
            (0, 1),
            (0, BATCH - 1),
            (0, BATCH),
            (BATCH - 1, BATCH),
            (BATCH, count),
            (0, count),
            (count - 1, count),
        ] {
            let mut repeated = keys.clone();
            repeated.insert(at, keys[from].clone());
            assert_eq!(check(&repeated).unwrap_err(), duplicate("notes"), "{at}");
        }
    }
    assert!(check(&["".into(), "".into()]).is_err());
    check(&["".into(), "a".into()]).unwrap();
}

#[test]
fn keys_in_order_stay_one_run() {
    let mut seen = DocumentKeys::default();
    for i in 0..3 * BATCH {
        seen.insert("notes", &format!("key{i:08}")).unwrap();
    }
    assert_eq!(seen.spilled.as_ref().unwrap().starts.len(), 1);
    // Memory holds no more than one batch.
    assert!(seen.pending.len() < BATCH);
    seen.insert("notes", "key00000000").unwrap();
    assert_eq!(seen.finish("notes").unwrap_err(), duplicate("notes"));
}

#[test]
fn long_keys_are_written_before_the_batch_is_full() {
    let mut seen = DocumentKeys::default();
    let long = |i: usize| format!("{i}{}", "x".repeat(BATCH_BYTES / 4));
    for i in 0..9 {
        seen.insert("notes", &long(i)).unwrap();
        assert!(seen.bytes < BATCH_BYTES);
    }
    assert!(seen.spilled.is_some());
    seen.insert("notes", &long(0)).unwrap();
    assert_eq!(seen.finish("notes").unwrap_err(), duplicate("notes"));
}

/// Twenty runs merged three at a time take three rounds.
#[test]
fn many_runs_are_merged_in_rounds() {
    let keys = scattered(200);
    let runs = |repeat: Option<(usize, usize)>| {
        let mut runs = Runs::new().unwrap();
        for (index, batch) in keys.chunks(10).enumerate() {
            let mut batch = batch.to_vec();
            if let Some((_, key)) = repeat.filter(|(at, _)| *at == index) {
                batch.push(keys[key].clone());
            }
            batch.sort();
            runs.append(&batch).unwrap();
        }
        assert!(runs.starts.len() > 9, "{}", runs.starts.len());
        runs.check(3)
    };
    runs(None).unwrap();
    for repeat in [(19, 0), (1, 5), (10, 99)] {
        assert!(matches!(runs(Some(repeat)), Err(Stop::Duplicate)));
    }
}
