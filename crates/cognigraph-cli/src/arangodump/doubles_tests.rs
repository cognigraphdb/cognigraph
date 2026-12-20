use super::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Vectors shared with the reference reader's tests.
fn shared() -> Value {
    serde_json::from_str(include_str!("../../tests/dump_doubles.json")).unwrap()
}

fn tokens<'a>(cases: &'a Value, list: &str) -> impl Iterator<Item = &'a str> {
    cases[list]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
}

#[test]
fn dumper_spellings_match_the_exporter() {
    for case in shared()["spellings"].as_array().unwrap() {
        let value = case[0].as_f64().unwrap();
        assert_eq!(
            dumper_spelling(value).as_deref(),
            case[1].as_str(),
            "{value:e}"
        );
    }
}

/// The same bit patterns as the reference reader's test, spread over every
/// double from 2^64 up to 10^25, give the same spellings.
#[test]
fn sampled_dumper_spellings_read_back_and_match_the_reference() {
    let cases = shared();
    let sample = &cases["sample"];
    let low = 18_446_744_073_709_551_616f64.to_bits();
    let span = 1e25f64.to_bits() - low;
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let (mut plain, mut hash) = (0, Sha256::new());
    for _ in 0..sample["count"].as_u64().unwrap() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let value = f64::from_bits(low + state % span);
        assert!(grisu2(value).is_some(), "{value:e}: no cached power");
        let spelling = dumper_spelling(value);
        if let Some(spelling) = &spelling {
            plain += 1;
            assert_eq!(spelling.parse::<f64>(), Ok(value), "{spelling}");
            assert!(spelling.trim_end_matches('0').len() <= 17, "{spelling}");
            assert!(names_double(spelling) && names_double(&format!("-{spelling}")));
        }
        hash.update(format!("{}\n", spelling.as_deref().unwrap_or("-")));
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(plain, sample["plain"].as_u64().unwrap());
    assert_eq!(digest, sample["sha256"].as_str().unwrap());
}

/// The cached powers equal 10^k rounded to 64 significant bits.
#[test]
fn cached_powers_round_ten_to_sixty_four_bits() {
    for (index, power) in POWERS.iter().enumerate() {
        let k = -348 + (FIRST_INDEX + index as i32) * 8;
        let divisor = 10u128.pow(k.unsigned_abs());
        // 10^k * 2^-exp = 2^-exp / 10^-k, by long division over the shift.
        let (mut quotient, mut remainder) = (0u128, 1u128);
        for _ in 0..-power.exp {
            remainder <<= 1;
            quotient <<= 1;
            if remainder >= divisor {
                remainder -= divisor;
                quotient |= 1;
            }
        }
        quotient += u128::from(remainder * 2 >= divisor);
        assert_eq!(quotient, u128::from(power.frac), "10^{k}");
        assert_eq!(power.frac >> 63, 1, "10^{k}");
    }
}

#[test]
fn integer_tokens_name_a_double_only_without_changing_it() {
    let cases = shared();
    for token in tokens(&cases, "accepted") {
        assert!(names_double(token), "{token}");
    }
    for token in tokens(&cases, "refused") {
        assert!(!names_double(token), "{token}");
    }
}
