use super::{TextWords, text_query_terms};

fn one(text: &str) -> String {
    let terms = text_query_terms(text);
    assert_eq!(terms.len(), 1, "{text:?} is one word: {terms:?}");
    terms[0].clone()
}

/// Whatever the letter and its place in the word, the word is one term, and
/// the same term in lower case and in upper case. A letter whose upper case is
/// several letters (`ß`, `SS`) is only held to the lower case.
#[test]
fn every_letter_makes_the_same_word_in_any_case() {
    let mut letters = 0;
    for letter in (char::MIN..=char::MAX).filter(|c| c.is_alphanumeric()) {
        letters += 1;
        for word in [
            format!("{letter}"),
            format!("a{letter}"),
            format!("{letter}a"),
            format!("a{letter}a"),
        ] {
            let term = one(&word);
            assert_eq!(one(&term), term, "{word:?} read twice");
            assert_eq!(one(&word.to_lowercase()), term, "{word:?} in lower case");
            if letter.to_uppercase().count() == 1 {
                assert_eq!(one(&word.to_uppercase()), term, "{word:?} in upper case");
            }
        }
    }
    assert!(letters > 100_000, "{letters}");
}

#[test]
fn forms_of_one_word_are_one_term() {
    for (term, forms) in [
        ("σοφοσ", &["ΣΟΦΟΣ", "σοφος", "Σοφος", "σοφοσ"][..]),
        (
            "istanbul",
            &[
                "İstanbul",
                "İSTANBUL",
                "istanbul",
                "ISTANBUL",
                "ıstanbul",
                "i\u{307}stanbul",
                "I\u{307}STANBUL",
            ],
        ),
        ("kirmizi", &["KIRMIZI", "kırmızı", "Kırmızı"]),
        ("straße", &["straße", "STRAẞE"]),
        ("école", &["École", "ÉCOLE"]),
        ("ǆep", &["Ǆep", "ǅep", "ǆEP"]),
    ] {
        for form in forms {
            assert_eq!(text_query_terms(form), [term], "{form:?}");
        }
    }
}

/// Case is all that is left out: accents, other letters and `ß` written as
/// `ss` still make another word.
#[test]
fn other_words_stay_other_words() {
    for (a, b) in [
        ("école", "ecole"),
        ("straße", "strasse"),
        ("schön", "schon"),
        ("σοφός", "σοφος"),
        ("graph", "граф"),
        ("j\u{307}a", "ja"),
    ] {
        assert_ne!(text_query_terms(a), text_query_terms(b), "{a:?} {b:?}");
    }
}

/// The dot belongs to the letter before it only behind an `i`, where the
/// lower case of `İ` puts it. Anywhere else it ends a word, as other marks do.
#[test]
fn a_dot_above_ends_a_word_except_after_an_i() {
    assert_eq!(text_query_terms("i\u{307}"), ["i"]);
    assert_eq!(text_query_terms("\u{307}i"), ["i"]);
    assert_eq!(text_query_terms("zi\u{307}z"), ["ziz"]);
    assert_eq!(text_query_terms("i\u{307}\u{307}z"), ["i", "z"]);
    assert_eq!(text_query_terms("z\u{307}aba"), ["z", "aba"]);
    assert_eq!(text_query_terms("i \u{307}z"), ["i", "z"]);
}

#[test]
fn a_word_comes_with_its_place_in_the_text() {
    let text = "Ο ΣΟΦΟΣ, i\u{307}x-y𐐀!";
    let mut words = TextWords::new(text);
    let mut word = String::new();
    let mut found = Vec::new();
    while let Some(place) = words.read(&mut word) {
        found.push((word.clone(), &text[place]));
    }
    let wanted = [
        ("ο", "Ο"),
        ("σοφοσ", "ΣΟΦΟΣ"),
        ("ix", "i\u{307}x"),
        ("y𐐨", "y𐐀"),
    ];
    assert_eq!(
        found,
        wanted.map(|(word, source)| (word.to_string(), source))
    );
    assert!(words.read(&mut word).is_none());
}

#[test]
fn words_are_runs_of_letters_and_digits_and_repeats_are_kept() {
    assert_eq!(
        text_query_terms("  The cat's 2nd-best cat, x1!"),
        ["the", "cat", "s", "2nd", "best", "cat", "x1"]
    );
    assert!(text_query_terms("").is_empty());
    assert!(text_query_terms(" -\u{307}!? ").is_empty());
}
