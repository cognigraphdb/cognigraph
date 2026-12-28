use serde_json::json;

use super::*;

fn len(args: Value) -> Option<u64> {
    Range::of(args.as_array().unwrap()).map(|range| range.len)
}

#[test]
fn the_length_of_a_range_is_known_without_making_it() {
    for (args, wanted) in [
        (json!([1, 1_000_000_000_000_000_i64]), 1_000_000_000_000_000),
        (json!([0, i64::MAX]), 1 << 63),
        // One more than can be counted, and far more.
        (json!([0, u64::MAX]), u64::MAX),
        (json!([i64::MIN, u64::MAX]), u64::MAX),
        (json!([0, 1e300, 1]), u64::MAX),
        (json!([0, -1e300, -1]), u64::MAX),
        (json!([i64::MIN, 1e300, 1]), u64::MAX),
        (json!([0, 1, 1e-300]), u64::MAX),
        (json!([1e300, 1.1e300, 1]), u64::MAX),
        (json!([0, 10, u64::MAX]), 1),
        (json!([0, 0]), 1),
        (json!([0, -1]), 0),
        (json!([0.5, -1e300, 1]), 0),
        (json!([0.5, 0.4, 1]), 0),
    ] {
        assert_eq!(len(args.clone()), Some(wanted), "{args}");
    }
    for args in [
        json!([1, 2, 0]),
        json!([1.5, 2, 0]),
        json!([1.5, 1.5, 0.0]),
        // Further apart than a double can say.
        json!([-1e308, 1e308, 1e307]),
        // The first whole number that 64 bits do not hold.
        json!([18_446_744_073_709_551_616.0, 18_446_744_073_709_551_616.0]),
        json!([-9_223_372_036_854_777_856.0, 0]),
    ] {
        assert_eq!(len(args.clone()), None, "{args}");
    }
}

#[test]
fn a_range_ends_where_the_next_number_would_be_past_its_stop() {
    let check = |start: f64, stop: f64, step: f64| {
        let made = fn_range(&[json!(start), json!(stop), json!(step)], u64::MAX).unwrap();
        let last = made.as_array().unwrap().last().unwrap().as_f64().unwrap();
        let count = made.as_array().unwrap().len() as f64;
        let next = start + count * step;
        let past = |n: f64| if step > 0.0 { n > stop } else { n < stop };
        assert!(!past(last) && past(next), "{start} {stop} {step}: {last}");
        last
    };
    for step in [0.1, 0.3, 0.7, 1.0 / 3.0, 1.1, -0.1, -0.7] {
        for place in 0..200 {
            check(0.5, 0.5 + f64::from(place) * step, step);
            // Ends as they are written, on either side of the last number.
            check(-5.0, -5.0 + f64::from(place) / 10.0 * step.signum(), step);
        }
    }
    // Seventeen times 0.1 is a little more than 1.7.
    assert_eq!(check(0.0, 1.7, 0.1), 1.6);
    assert_eq!(check(0.0, 1.6, 0.1), 1.6);
}

#[test]
fn a_range_stops_before_a_list_that_is_too_large() {
    let range = |limit| fn_range(&[json!(1), json!(1000)], limit);
    assert_eq!(range(1000 * NUMBER_BYTES - 1), None);
    let made = range(1000 * NUMBER_BYTES).unwrap();
    assert_eq!(made.as_array().unwrap().len(), 1000);
    // One that is no range or holds nothing always fits.
    assert_eq!(fn_range(&[json!(1), json!(null)], 0), Some(Value::Null));
    assert_eq!(fn_range(&[json!(1), json!(0)], 0), Some(json!([])));
}
