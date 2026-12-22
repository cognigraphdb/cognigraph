//! Integer spellings of doubles outside the 64-bit integer range.
//!
//! ArangoDB keeps a number outside `i64::MIN..=u64::MAX` as a double. Its
//! JSON writer (velocypack `Dumper::appendDouble`) adds `.0` to a whole
//! double below 2^64 but passes larger ones to fpconv, a Grisu2 conversion
//! without fallback. fpconv writes the digits followed by zeros while the
//! decimal exponent is below the digit count plus seven, so 2^64 arrives as
//! `18446744073709552000`. Its digits are not always the shortest: 1e23
//! arrives as `99999999999999990000000`.

/// Whether an integer token outside the 64-bit range names a double without
/// changing a value someone wrote: the double's exact value, its shortest
/// spelling, or the spelling the ArangoDB dumper writes for it.
pub(super) fn names_double(token: &str) -> bool {
    let magnitude = token.strip_prefix('-').unwrap_or(token);
    let Ok(value) = magnitude.parse::<f64>() else {
        return false;
    };
    value.is_finite()
        && (format!("{value:.0}") == magnitude
            || value.to_string() == magnitude
            || dumper_spelling(value).is_some_and(|spelling| spelling == magnitude))
}

/// fpconv's plain spelling of a whole double from 2^64 up to 10^25, or None
/// where the dumper writes an exponent or `.0` instead.
pub(super) fn dumper_spelling(value: f64) -> Option<String> {
    if !(18_446_744_073_709_551_616.0..1e25).contains(&value) {
        return None;
    }
    let (digits, k) = grisu2(value)?;
    let exponent = k + digits.len() as i32 - 1;
    (k >= 0 && exponent < digits.len() as i32 + 7).then(|| digits + &"0".repeat(k as usize))
}

#[derive(Clone, Copy)]
struct Fp {
    frac: u64,
    exp: i32,
}

/// Cached powers 10^-36, 10^-28, 10^-20 and 10^-12 of fpconv's table,
/// entries 39 to 42 of 87, which cover every value accepted above.
const POWERS: [Fp; 4] = [
    Fp {
        frac: 12_259_964_326_927_110_867,
        exp: -183,
    },
    Fp {
        frac: 18_268_770_466_636_286_478,
        exp: -157,
    },
    Fp {
        frac: 13_611_294_676_837_538_539,
        exp: -130,
    },
    Fp {
        frac: 10_141_204_801_825_835_212,
        exp: -103,
    },
];
const FIRST_INDEX: i32 = 39;
const HIDDEN: u64 = 1 << 52;

fn multiply(a: Fp, b: Fp) -> Fp {
    let product = u128::from(a.frac) * u128::from(b.frac) + (1 << 63);
    Fp {
        frac: (product >> 64) as u64,
        exp: a.exp + b.exp + 64,
    }
}

fn cached_power(exp: i32) -> Option<(Fp, i32)> {
    let approx = (-f64::from(exp + 87) * 0.301_029_995_663_981_14) as i32;
    let mut index = (approx + 348) / 8;
    loop {
        let power = *POWERS.get(usize::try_from(index - FIRST_INDEX).ok()?)?;
        let current = exp + power.exp + 64;
        if current < -60 {
            index += 1;
        } else if current > -32 {
            index -= 1;
        } else {
            return Some((power, -348 + index * 8));
        }
    }
}

fn grisu2(value: f64) -> Option<(String, i32)> {
    let bits = value.to_bits();
    let w = Fp {
        frac: (bits & (HIDDEN - 1)) + HIDDEN,
        exp: ((bits >> 52) & 0x7ff) as i32 - 1075,
    };
    let mut upper = Fp {
        frac: (w.frac << 1) + 1,
        exp: w.exp - 1,
    };
    while upper.frac & (HIDDEN << 1) == 0 {
        upper.frac <<= 1;
        upper.exp -= 1;
    }
    upper.frac <<= 10;
    upper.exp -= 10;
    let shift = if w.frac == HIDDEN { 2 } else { 1 };
    let mut lower = Fp {
        frac: (w.frac << shift) - 1,
        exp: w.exp - shift,
    };
    lower.frac <<= lower.exp - upper.exp;
    lower.exp = upper.exp;
    let normal = Fp {
        frac: w.frac << 11,
        exp: w.exp - 11,
    };
    let (power, k) = cached_power(upper.exp)?;
    let w = multiply(normal, power);
    let mut upper = multiply(upper, power);
    let mut lower = multiply(lower, power);
    lower.frac += 1;
    upper.frac -= 1;
    Some(digits(w, upper, lower, -k))
}

/// fpconv's digit generation and rounding, in its wrapping u64 arithmetic.
fn digits(w: Fp, upper: Fp, lower: Fp, mut k: i32) -> (String, i32) {
    let wfrac = upper.frac.wrapping_sub(w.frac);
    let mut delta = upper.frac.wrapping_sub(lower.frac);
    let shift = -upper.exp as u32;
    let one = 1u64 << shift;
    let mut part1 = upper.frac >> shift;
    let mut part2 = upper.frac & (one - 1);
    let mut digits = Vec::new();
    let mut kappa = 10;
    let mut divisor = 1_000_000_000u64;
    while kappa > 0 {
        let digit = part1 / divisor;
        if digit != 0 || !digits.is_empty() {
            digits.push(digit as u8);
        }
        part1 -= digit * divisor;
        kappa -= 1;
        let rest = (part1 << shift).wrapping_add(part2);
        if rest <= delta {
            k += kappa;
            round(&mut digits, delta, rest, divisor << shift, wfrac);
            return (text(&digits), k);
        }
        divisor /= 10;
    }
    let mut unit = 10u64;
    loop {
        part2 = part2.wrapping_mul(10);
        delta = delta.wrapping_mul(10);
        kappa -= 1;
        let digit = part2 >> shift;
        if digit != 0 || !digits.is_empty() {
            digits.push(digit as u8);
        }
        part2 &= one - 1;
        if part2 < delta {
            k += kappa;
            round(&mut digits, delta, part2, one, wfrac.wrapping_mul(unit));
            return (text(&digits), k);
        }
        unit = unit.wrapping_mul(10);
    }
}

fn round(digits: &mut [u8], delta: u64, mut rest: u64, kappa: u64, frac: u64) {
    while rest < frac
        && delta - rest >= kappa
        && (rest + kappa < frac || frac - rest > rest + kappa - frac)
    {
        if let Some(last) = digits.last_mut() {
            *last -= 1;
        }
        rest += kappa;
    }
}

fn text(digits: &[u8]) -> String {
    digits
        .iter()
        .map(|digit| char::from(b'0' + digit))
        .collect()
}

#[cfg(test)]
#[path = "doubles_tests.rs"]
mod tests;
