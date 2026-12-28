//! `SQRT`, `POW`, `EXP`, `LOG` and `LOG10`: a number that is finite, or null.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_plan};
use serde_json::Value;

fn run(expression: &str) -> Value {
    let query = format!("RETURN {expression}");
    parse_and_execute(&query, &InMemoryDataset::new(), &HashMap::new())
        .unwrap_or_else(|e| panic!("{expression}: {e}"))
        .remove(0)
}

fn close(expression: &str, wanted: f64) {
    let found = run(expression).as_f64().unwrap_or(f64::NAN);
    // The last digits are the platform's mathematics library's own.
    let off = (found - wanted).abs() / wanted.abs().max(1.0);
    assert!(off < 1e-12, "{expression}: {found}, not {wanted}");
}

#[test]
fn they_compute_what_their_names_say() {
    for (expression, wanted) in [
        ("SQRT(9)", "3.0"),
        ("SQRT(2.25)", "1.5"),
        ("SQRT(0)", "0.0"),
        ("SQRT(-0.0)", "0.0"),
        ("EXP(0)", "1.0"),
        ("LOG(1)", "0.0"),
        ("LOG10(1000)", "3.0"),
        ("LOG10(1)", "0.0"),
        ("sqrt(4)", "2.0"),
    ] {
        assert_eq!(run(expression).to_string(), wanted, "{expression}");
    }
    close("SQRT(2)", std::f64::consts::SQRT_2);
    close("EXP(1)", std::f64::consts::E);
    close("EXP(-1)", 1.0 / std::f64::consts::E);
    close("LOG(2)", std::f64::consts::LN_2);
    close("LOG(EXP(3))", 3.0);
    close("LOG10(2)", std::f64::consts::LOG10_2);
    close("LOG10(18446744073709551615)", 19.265_919_722_494_797);
    close("EXP(700)", 1.014_232_054_735_004_5e304);
    close("POW(2, 0.5)", std::f64::consts::SQRT_2);
}

#[test]
fn a_power_of_integers_is_an_integer_while_it_is_exact() {
    for (expression, wanted) in [
        ("POW(2, 10)", "1024"),
        ("POW(-3, 3)", "-27"),
        ("POW(-2, 63)", "-9223372036854775808"),
        ("POW(2, 63)", "9223372036854775808"),
        ("POW(3, 40)", "12157665459056928801"),
        ("POW(18446744073709551615, 1)", "18446744073709551615"),
        ("POW(9007199254740993, 1)", "9007199254740993"),
        ("POW(5, 0)", "1"),
        ("POW(0, 0)", "1"),
        ("POW(0, 5)", "0"),
        // However many times it is multiplied by itself.
        ("POW(1, 18446744073709551615)", "1"),
        ("POW(0, 18446744073709551615)", "0"),
        ("POW(-1, 18446744073709551615)", "-1"),
        ("POW(-1, 18446744073709551614)", "1"),
    ] {
        assert_eq!(run(expression).to_string(), wanted, "{expression}");
    }
    for (expression, wanted) in [
        // Beyond 64 bits it is a double, and so it is for anything else.
        ("POW(2, 64)", 18_446_744_073_709_551_616.0),
        ("POW(-2, 65)", -36_893_488_147_419_103_232.0),
        ("POW(10, 300)", 1e300),
        ("POW(2, -1)", 0.5),
        ("POW(1, -1)", 1.0),
        ("POW(2.0, 3)", 8.0),
        ("POW(2, 3.0)", 8.0),
        ("POW(1.5, 2)", 2.25),
    ] {
        let found = run(expression);
        assert!(found.is_f64(), "{expression}: {found}");
        close(expression, wanted);
    }
}

#[test]
fn what_is_no_finite_number_is_null() {
    for expression in [
        "SQRT(-1)",
        "SQRT(-9223372036854775808)",
        "LOG(0)",
        "LOG(-0.0)",
        "LOG(-1)",
        "LOG10(0)",
        "LOG10(-10)",
        "EXP(710)",
        "EXP(18446744073709551615)",
        "POW(0, -1)",
        "POW(-8, 0.5)",
        "POW(10, 400)",
        "POW(18446744073709551615, 18446744073709551615)",
        "POW(1e200, 2)",
    ] {
        assert_eq!(run(expression), Value::Null, "{expression}");
    }
    // Too small for a double is a zero, which is finite.
    assert_eq!(run("EXP(-1000)").to_string(), "0.0");
    assert_eq!(run("POW(10, -400)").to_string(), "0.0");
}

#[test]
fn another_kind_gives_null() {
    for value in ["null", "true", "\"4\"", "[4]", "{ a: 4 }", "[]"] {
        for expression in [
            format!("SQRT({value})"),
            format!("EXP({value})"),
            format!("LOG({value})"),
            format!("LOG10({value})"),
            format!("POW({value}, 2)"),
            format!("POW(2, {value})"),
            format!("POW({value}, {value})"),
        ] {
            assert_eq!(run(&expression), Value::Null, "{expression}");
        }
    }
}

#[test]
fn the_number_of_arguments_is_checked_before_the_query_runs() {
    for (call, wanted) in [
        ("SQRT()", "`SQRT` expects 1 argument(s), got 0"),
        ("SQRT(1, 2)", "`SQRT` expects 1 argument(s), got 2"),
        ("POW(2)", "`POW` expects 2 argument(s), got 1"),
        ("LOG(8, 2)", "`LOG` expects 1 argument(s), got 2"),
    ] {
        let error = parse_and_plan(&format!("RETURN {call}")).unwrap_err();
        assert!(error.to_string().contains(wanted), "{call}: {error}");
    }
}
