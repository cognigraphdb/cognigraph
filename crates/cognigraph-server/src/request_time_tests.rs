//! How much time what starts now may take, by how long its request has waited.

use super::*;

const TIMEOUT: Duration = Duration::from_secs(30);

fn budget(milliseconds: Option<u64>) -> ExecutionBudget {
    ExecutionBudget {
        time_budget_ms: milliseconds,
        max_source_rows: Some(7),
        ..ExecutionBudget::unlimited()
    }
}

/// A request that arrived `seconds` ago.
fn after(seconds: f64) -> RequestTime {
    let mut request = RequestTime::new(TIMEOUT);
    request.arrived -= Duration::from_secs_f64(seconds);
    request
}

/// What is left in tenths of a second, which the test cannot be late for.
fn left(waited: f64, milliseconds: u64) -> Option<u64> {
    let short = after(waited).shorten(budget(Some(milliseconds)))?;
    assert_eq!(short.max_source_rows, Some(7));
    Some((short.time_budget_ms.unwrap() + 50) / 100)
}

#[test]
fn a_wait_shortens_the_budget_when_the_request_would_end_first() {
    // The default budget: a wait of 1.5 s leaves it whole.
    assert_eq!(left(0.0, 27_000), None);
    assert_eq!(left(1.0, 27_000), None);
    assert_eq!(left(2.0, 27_000), Some(265));
    assert_eq!(left(26.0, 27_000), Some(25));
    assert_eq!(left(29.0, 27_000), Some(0));
    // A smaller one fits in much longer.
    assert_eq!(left(26.0, 2_000), None);
    assert_eq!(left(27.0, 2_000), Some(15));
}

#[test]
fn a_budget_that_leaves_the_end_to_the_request_stays_as_it_is() {
    for milliseconds in [None, Some(28_500), Some(60_000), Some(u64::MAX)] {
        assert_eq!(after(20.0).shorten(budget(milliseconds)), None);
    }
}

#[test]
fn nothing_starts_in_the_last_tenth() {
    let request = after(0.0);
    let last = request.last_start().unwrap() - request.arrived;
    assert_eq!(last, Duration::from_secs(27));
    assert_eq!(RequestTime::new(Duration::MAX).last_start(), None);
}

#[tokio::test]
async fn only_the_task_of_the_request_knows_its_time() {
    assert!(RequestTime::current().is_none());
    let request = after(5.0);
    let (own, spawned) = request
        .scope(async {
            let spawned = tokio::spawn(async { RequestTime::current().is_none() });
            (RequestTime::current(), spawned.await.unwrap())
        })
        .await;
    assert!(own.unwrap().used() >= Duration::from_secs(5));
    assert!(spawned);
}
