//! CG-115: a setting the reader does not recognise is refused, not defaulted.

use super::*;

fn refused(pairs: &[(&str, &str)], read: impl FnOnce(&mut Settings<'_>)) -> Vec<SettingError> {
    let mut settings = Settings::from_pairs(pairs);
    read(&mut settings);
    settings
        .finish()
        .err()
        .map(|error| error.0)
        .unwrap_or_default()
}

fn problem(pairs: &[(&str, &str)], read: impl FnOnce(&mut Settings<'_>)) -> String {
    let errors = refused(pairs, read);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].name, pairs[0].0);
    errors[0].problem.clone()
}

#[test]
fn flags_accept_true_and_false_and_nothing_else() {
    for (text, expected) in [
        ("true", true),
        (" true\t", true),
        ("false", false),
        ("false\n", false),
    ] {
        let pairs = [("FLAG", text)];
        let mut settings = Settings::from_pairs(&pairs);
        // The default is the opposite, so the value is what decided.
        assert_eq!(settings.flag("FLAG", !expected), expected, "{text:?}");
        assert!(settings.finish().is_ok(), "{text:?}");
    }
    // `True` is what Python prints and what started CG-115; the last
    // `truе` ends in a Cyrillic letter.
    for text in [
        "True",
        "TRUE",
        "False",
        "FALSE",
        "1",
        "0",
        "yes",
        "no",
        "on",
        "off",
        "t",
        "f",
        "y",
        "enabled",
        "tru e",
        "true;",
        "truе",
        "\"true\"",
        "'true'",
        "true # on",
        "true false",
    ] {
        for default in [true, false] {
            let pairs = [("FLAG", text)];
            let mut settings = Settings::from_pairs(&pairs);
            assert_eq!(settings.flag("FLAG", default), default, "{text:?}");
            let error = settings.finish().unwrap_err();
            assert_eq!(error.names(), ["FLAG"], "{text:?}");
        }
    }
    assert!(
        problem(&[("FLAG", "True")], |s| {
            s.flag("FLAG", false);
        }) == "must be true or false, got \"True\""
    );
}

#[test]
fn an_unset_setting_takes_its_default_without_complaint() {
    let mut settings = Settings::from_pairs(&[]);
    assert!(settings.flag("A", true));
    assert!(!settings.flag("A", false));
    assert_eq!(settings.whole::<u64>("B", 7, 1), 7);
    assert_eq!(settings.optional_whole::<u32>("C", 0), None);
    assert_eq!(settings.fraction("D", 0.25), 0.25);
    assert_eq!(settings.choice("E", 'x', &[("y", 'y')]), 'x');
    assert_eq!(settings.text("F"), None);
    assert!(settings.finish().is_ok());
}

#[test]
fn a_typed_setting_that_is_set_but_empty_is_refused() {
    for text in ["", " ", "\t\n"] {
        let pairs = [("NAME", text)];
        let message = "is set but empty; give it a value or unset it";
        assert_eq!(
            problem(&pairs, |s| {
                assert!(!s.flag("NAME", false));
            }),
            message
        );
        assert_eq!(
            problem(&pairs, |s| {
                assert_eq!(s.whole::<u64>("NAME", 3, 0), 3);
            }),
            message
        );
        assert_eq!(
            problem(&pairs, |s| {
                assert_eq!(s.fraction("NAME", 0.5), 0.5);
            }),
            message
        );
        assert_eq!(
            problem(&pairs, |s| {
                assert_eq!(s.choice("NAME", 1, &[("one", 1)]), 1);
            }),
            message
        );
    }
}

#[test]
fn whole_numbers_are_plain_digits_only() {
    for text in [
        "90d", "5s", "10k", "1e6", "1e+06", "100/min", "-1", "+5", "1.0", "1.", "0x10", "1_000",
        "1,000", "1 000", "١٢٣", "１２", "ten", "∞",
    ] {
        let pairs = [("N", text)];
        let message = problem(&pairs, |s| {
            assert_eq!(s.whole::<u64>("N", 42, 0), 42, "{text:?}");
        });
        assert!(
            message.starts_with("must be a whole number in plain digits"),
            "{text:?}: {message}"
        );
    }
    for (text, expected) in [("0", 0), ("007", 7), (" 12 ", 12)] {
        let pairs = [("N", text)];
        let mut settings = Settings::from_pairs(&pairs);
        assert_eq!(settings.whole::<u64>("N", 42, 0), expected);
        assert!(settings.finish().is_ok());
    }
}

#[test]
fn whole_numbers_respect_the_minimum_and_the_width_of_the_type() {
    let low = [("N", "0")];
    assert_eq!(
        problem(&low, |s| {
            assert_eq!(s.whole::<u64>("N", 30, 1), 30);
        }),
        "must be at least 1, got \"0\""
    );
    // One past each type's maximum is refused, not wrapped or defaulted.
    assert_eq!(
        problem(&[("N", "65536")], |s| {
            assert_eq!(s.whole::<u16>("N", 3000, 0), 3000);
        }),
        "must be at most 65535, got \"65536\""
    );
    assert_eq!(
        problem(&[("N", "4294967296")], |s| {
            assert_eq!(s.optional_whole::<u32>("N", 0), None);
        }),
        "must be at most 4294967295, got \"4294967296\""
    );
    assert_eq!(
        problem(&[("N", "18446744073709551616")], |s| {
            assert_eq!(s.whole::<u64>("N", 9, 0), 9);
        }),
        "must be at most 18446744073709551615, got \"18446744073709551616\""
    );
    // The maximum itself and the minimum itself are accepted.
    let pairs = [("A", "18446744073709551615"), ("B", "65535"), ("C", "1")];
    let mut settings = Settings::from_pairs(&pairs);
    assert_eq!(settings.whole::<u64>("A", 0, 0), u64::MAX);
    assert_eq!(settings.whole::<u16>("B", 0, 0), u16::MAX);
    assert_eq!(settings.optional_whole::<usize>("C", 1), Some(1));
    assert!(settings.finish().is_ok());
}

#[test]
fn fractions_are_finite_and_between_zero_and_one() {
    for text in [
        "nan",
        "NaN",
        "inf",
        "-inf",
        "infinity",
        "-0.1",
        "1.0000001",
        "2",
        "0,7",
        "70%",
        "half",
        "0.7.1",
        "1e400",
    ] {
        let pairs = [("F", text)];
        let message = problem(&pairs, |s| {
            assert_eq!(s.fraction("F", 0.5), 0.5, "{text:?}");
        });
        assert!(
            message.starts_with("must be a number from 0 to 1"),
            "{text:?}"
        );
    }
    for (text, expected) in [
        ("0", 0.0),
        ("1", 1.0),
        ("0.97", 0.97),
        (".5", 0.5),
        ("1e-1", 0.1),
        ("-0", 0.0),
    ] {
        let pairs = [("F", text)];
        let mut settings = Settings::from_pairs(&pairs);
        assert_eq!(settings.fraction("F", 0.5), expected, "{text:?}");
        assert!(settings.finish().is_ok(), "{text:?}");
    }
}

#[test]
fn choices_match_exactly_and_name_the_accepted_spellings() {
    let options = [("resident", 1), ("paged", 2)];
    for text in ["paged", " paged ", "paged\n"] {
        let pairs = [("MODE", text)];
        let mut settings = Settings::from_pairs(&pairs);
        assert_eq!(settings.choice("MODE", 1, &options), 2, "{text:?}");
        assert!(settings.finish().is_ok());
    }
    for text in [
        "Paged",
        "PAGED",
        "page",
        "paged,resident",
        "pagеd",
        "2",
        "pag ed",
        "\"paged\"",
    ] {
        let pairs = [("MODE", text)];
        let message = problem(&pairs, |s| {
            assert_eq!(s.choice("MODE", 1, &options), 1, "{text:?}");
        });
        assert!(
            message.starts_with("must be one of resident, paged; got "),
            "{message}"
        );
    }
}

#[test]
fn text_settings_keep_their_bytes_and_treat_empty_as_unset() {
    let pairs = [("EMPTY", ""), ("SPACED", "  pass word  "), ("BLANK", " ")];
    let mut settings = Settings::from_pairs(&pairs);
    assert_eq!(settings.text("EMPTY"), None);
    // A password may begin or end with a space; text is never trimmed.
    assert_eq!(settings.text("SPACED").as_deref(), Some("  pass word  "));
    assert_eq!(settings.text("BLANK").as_deref(), Some(" "));
    assert!(settings.finish().is_ok());
}

#[test]
fn every_refusal_of_one_start_is_reported_in_reading_order() {
    let pairs = [("A", "True!"), ("B", "5s"), ("C", "0.5"), ("D", "nope")];
    let mut settings = Settings::from_pairs(&pairs);
    settings.flag("A", false);
    settings.whole::<u64>("B", 1, 0);
    settings.fraction("C", 0.1);
    settings.choice("D", 0, &[("x", 1)]);
    settings.reject("E", "needs F");
    let error = settings.finish().unwrap_err();
    assert_eq!(error.names(), ["A", "B", "D", "E"]);
    assert_eq!(
        error.to_string(),
        "A must be true or false, got \"True!\"\n\
         B must be a whole number in plain digits, got \"5s\"\n\
         D must be one of x; got \"nope\"\n\
         E needs F"
    );
}

#[test]
fn a_long_or_odd_value_is_not_echoed_as_written() {
    // A key pasted into the wrong variable must not reach the log.
    let secret = "sk-".to_owned() + &"a".repeat(60);
    let pairs = [("TTL", secret.as_str())];
    let message = problem(&pairs, |s| {
        s.whole::<u64>("TTL", 0, 0);
    });
    assert_eq!(
        message,
        "must be a whole number in plain digits, got a 63-character value"
    );
    assert!(!message.contains("sk-"));
    // Exactly at the limit it is still quoted; control characters are escaped.
    let edge = "x".repeat(40);
    let pairs = [("TTL", edge.as_str())];
    assert!(
        problem(&pairs, |s| {
            s.whole::<u64>("TTL", 0, 0);
        })
        .ends_with(&format!("got {edge:?}"))
    );
    let pairs = [("FLAG", "tr\u{1b}[2Jue")];
    let message = problem(&pairs, |s| {
        s.flag("FLAG", false);
    });
    assert!(message.contains("\\u{1b}"), "{message}");
    assert!(!message.contains('\u{1b}'));
}

#[cfg(unix)]
#[test]
fn a_value_that_is_not_utf8_is_refused_for_typed_and_text_settings() {
    use std::os::unix::ffi::OsStringExt;

    let lookup = |_: &str| Some(OsString::from_vec(vec![b't', b'r', 0xff, b'e']));
    let mut settings = Settings::new(lookup);
    assert!(!settings.flag("FLAG", false));
    assert_eq!(settings.text("PATH_SETTING"), None);
    assert_eq!(settings.whole::<u32>("NUMBER", 5, 0), 5);
    let error = settings.finish().unwrap_err();
    assert_eq!(error.names(), ["FLAG", "PATH_SETTING", "NUMBER"]);
    assert!(error.0.iter().all(|e| e.problem == "is not valid UTF-8"));
}
