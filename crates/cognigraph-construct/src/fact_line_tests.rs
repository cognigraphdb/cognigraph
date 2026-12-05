//! Strict reading of `A --REL--> B` lines from an evaluation spec. A line the
//! lenient parser would drop or split differently must be refused with the
//! reason, not scored.
use super::*;

fn reason(raw: &str) -> String {
    Fact::parse_strict(raw).expect_err(raw)
}

#[test]
fn a_well_formed_line_reads_exactly_as_the_lenient_parser_reads_it() {
    for raw in [
        "Alpha --ACQUIRED--> Beta",
        "  Alpha Corp  --  SUPPLIES  -->  Beta Labs  ",
        "Alpha --REL--> Beta--Gamma",
        "Alpha- --REL--> Beta",
    ] {
        assert_eq!(
            Fact::parse_strict(raw).as_ref().ok(),
            Fact::parse(raw).as_ref(),
            "{raw}"
        );
    }
    let fact = Fact::parse_strict("Alpha --REL--> Beta--Gamma").unwrap();
    assert_eq!(fact.target, "Beta--Gamma");
}

#[test]
fn a_missing_hyphen_is_refused_with_its_reason() {
    assert!(reason("Alpha -ACQUIRED-> Beta").contains("no `-->`"));
    assert!(reason("Alpha --ACQUIRED-> Beta").contains("no `-->`"));
    assert!(reason("Alpha -ACQUIRED--> Beta").contains("no `--` before"));
    assert!(reason("malformed").contains("no `-->`"));
}

#[test]
fn an_empty_component_is_refused() {
    assert!(reason(" --REL--> Beta").contains("empty source"));
    assert!(reason("Alpha -- --> Beta").contains("empty relation"));
    assert!(reason("Alpha --REL-->   ").contains("empty target"));
}

#[test]
fn a_source_containing_a_double_hyphen_is_refused_as_ambiguous() {
    // The lenient parser splits at the first `--`, reading this as the
    // relation `Bar --REL`; the strict reader refuses rather than guess.
    assert_eq!(
        Fact::parse("Foo--Bar --REL--> Baz").unwrap().relation,
        "Bar --REL"
    );
    assert!(reason("Foo--Bar --REL--> Baz").contains("more than one `--`"));
}

#[test]
fn a_spec_check_names_the_question_the_kind_and_the_line() {
    let spec: EvalSpec = serde_json::from_value(serde_json::json!({
        "space_id": "s",
        "questions": [
            {"id": "q1", "expected_facts": ["A --REL--> B"], "forbidden_facts": ["A --BAD--> C"]},
            {"id": "q2", "expected_facts": ["A --REL--> B"], "forbidden_facts": ["A -BAD-> D"]}
        ]
    }))
    .unwrap();
    let message = spec.check_fact_lines().unwrap_err().to_string();
    for part in ["`q2`", "forbidden", "`A -BAD-> D`", "no `-->`"] {
        assert!(message.contains(part), "{part} in {message}");
    }
    let mut valid = spec.clone();
    valid.questions.truncate(1);
    valid.check_fact_lines().unwrap();
}
