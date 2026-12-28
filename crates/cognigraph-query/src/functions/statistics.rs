//! What `MEDIAN`, `PERCENTILE` and the variances keep of the numbers they are
//! given one at a time.

use std::cmp::Ordering;

use cognigraph_core::number_cmp;
use serde_json::{Number, Value};

use super::numeric::{exact_integer, json_number, number};

/// The variance of the numbers so far, by Welford's method: the mean and the
/// sum of the squared distances from it follow each number.
///
/// Both are kept for the distances from the first number, which are exact for
/// integers. Large numbers close to each other (timestamps, counters) would
/// lose in the mean what little tells them apart.
#[derive(Debug, Clone, Default)]
pub(crate) struct Spread {
    first: Option<Value>,
    count: u64,
    mean: f64,
    squares: f64,
}

/// Whose variance is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Of {
    /// The numbers themselves.
    Population,
    /// Whatever they are a sample of, which one number says nothing about.
    Sample,
}

impl Spread {
    pub(super) fn add(&mut self, value: &Value) {
        let Some(double) = number(value) else { return };
        let first = self.first.get_or_insert_with(|| value.clone());
        let distance = match (exact_integer(value), exact_integer(first)) {
            (Some(value), Some(first)) => (value - first) as f64,
            _ => double - number(first).unwrap_or_default(),
        };
        self.count += 1;
        let before = distance - self.mean;
        self.mean += before / self.count as f64;
        self.squares += before * (distance - self.mean);
    }

    /// Nothing for too few numbers.
    pub(super) fn variance(&self, of: Of) -> Option<f64> {
        let among = match of {
            Of::Population => self.count,
            Of::Sample => self.count.saturating_sub(1),
        };
        (among > 0).then_some(self.squares / among as f64)
    }
}

/// Which of the numbers in their order is asked for.
#[derive(Debug, Clone, Copy)]
enum Place {
    Median,
    /// The first with at least this share of the numbers up to it, in percent.
    Rank(f64),
    /// This share of the way through, between two of them if need be.
    Interpolated(f64),
}

/// A number picked by its place in the order. It is exact, so it keeps the
/// numbers until all of them are there.
#[derive(Debug, Clone)]
pub(crate) struct Middle {
    numbers: Vec<Number>,
    /// Nothing for a share or a method that there is not: the result is null.
    place: Option<Place>,
}

impl Middle {
    pub(super) fn median() -> Self {
        Self::at(Some(Place::Median))
    }

    /// What `PERCENTILE` takes besides the numbers: a share from 0 to 100 and
    /// how to find it, "rank" unless said otherwise.
    pub(super) fn percentile(rest: &[Value]) -> Self {
        let share = rest
            .first()
            .and_then(number)
            .filter(|share| (0.0..=100.0).contains(share));
        let method = rest.get(1).map_or(Some("rank"), Value::as_str);
        Self::at(share.zip(method).and_then(|(share, method)| {
            match method.to_ascii_lowercase().as_str() {
                "rank" => Some(Place::Rank(share)),
                "interpolation" => Some(Place::Interpolated(share)),
                _ => None,
            }
        }))
    }

    fn at(place: Option<Place>) -> Self {
        Self {
            numbers: Vec::new(),
            place,
        }
    }

    /// Whether it keeps the value.
    pub(super) fn add(&mut self, value: &Value) -> bool {
        match value {
            Value::Number(number) if self.place.is_some() => {
                self.numbers.push(number.clone());
                true
            }
            _ => false,
        }
    }

    pub(super) fn found(mut self) -> Value {
        let count = self.numbers.len();
        let Some(place) = self.place.filter(|_| count > 0) else {
            return Value::Null;
        };
        match place {
            Place::Median if count % 2 == 1 => Value::Number(self.nth(count / 2)),
            Place::Median => {
                let (low, high) = self.pair(count / 2 - 1);
                between(&low, &high, 0.5)
            }
            Place::Rank(share) => {
                let rank = (share * count as f64 / 100.0).ceil() as usize;
                Value::Number(self.nth(rank.clamp(1, count) - 1))
            }
            Place::Interpolated(share) => {
                // One more step than there are numbers: the first and the last
                // of them lead to the least and from the largest.
                let steps = (share * (count + 1) as f64 / 100.0).clamp(1.0, count as f64);
                let whole = steps as usize;
                if whole == count {
                    let last = self.nth(count - 1);
                    return between(&last, &last, 0.0);
                }
                let (low, high) = self.pair(whole - 1);
                between(&low, &high, steps - whole as f64)
            }
        }
    }

    /// The number at `index` in the order. The larger ones are then behind it.
    fn nth(&mut self, index: usize) -> Number {
        let (_, found, _) = self.numbers.select_nth_unstable_by(index, order);
        found.clone()
    }

    /// The numbers at `index` and after it.
    fn pair(&mut self, index: usize) -> (Number, Number) {
        let low = self.nth(index);
        let next = self.numbers[index + 1..].iter().min_by(|a, b| order(a, b));
        (low.clone(), next.cloned().unwrap_or(low))
    }
}

/// Of equal numbers the integer first and a negative zero before a plain one,
/// so the order of the rows never decides which of them is the answer.
fn order(left: &Number, right: &Number) -> Ordering {
    let double = |number: &Number| number.is_f64().then(|| number.as_f64().unwrap_or_default());
    number_cmp(left, right).then_with(|| match (double(left), double(right)) {
        (Some(left), Some(right)) => left.total_cmp(&right),
        (left, right) => left.is_some().cmp(&right.is_some()),
    })
}

/// The double so far from `low` to `high`, 0 being `low` and 1 `high`.
fn between(low: &Number, high: &Number, share: f64) -> Value {
    let (low, high) = (Value::from(low.clone()), Value::from(high.clone()));
    if share == 0.5
        && let (Some(low), Some(high)) = (exact_integer(&low), exact_integer(&high))
    {
        // Rounded once, from the exact sum.
        return json_number((low + high) as f64 / 2.0);
    }
    let (Some(low), Some(high)) = (number(&low), number(&high)) else {
        return Value::Null;
    };
    if share == 0.5 {
        return json_number(low.midpoint(high) + 0.0);
    }
    let way = high - low;
    json_number(if way.is_finite() {
        low + way * share + 0.0
    } else {
        low * (1.0 - share) + high * share
    })
}
