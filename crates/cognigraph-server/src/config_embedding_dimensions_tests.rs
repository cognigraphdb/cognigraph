//! `COGNIGRAPH_EMBEDDING_DIMENSIONS`: the vector size requested from an
//! embedding model that can return reduced sizes. Unset, every model keeps its
//! own size; a value no provider can honour stops the start with its name.

use cognigraph_core::settings::Settings;

use super::Config;

const NAME: &str = "COGNIGRAPH_EMBEDDING_DIMENSIONS";

fn read(pairs: &[(&str, &str)]) -> Result<Option<usize>, Vec<(String, String)>> {
    Config::from_settings(Settings::from_pairs(pairs))
        .map(|config| config.embedding_dimensions)
        .map_err(|error| error.0.into_iter().map(|e| (e.name, e.problem)).collect())
}

fn refused(pairs: &[(&str, &str)]) -> Vec<String> {
    read(pairs)
        .err()
        .unwrap_or_else(|| panic!("{pairs:?} should have been refused"))
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

const OPENAI: [(&str, &str); 2] = [
    ("COGNIGRAPH_EMBEDDING_PROVIDER", "openai"),
    ("OPENAI_API_KEY", "k"),
];

#[test]
fn unset_keeps_the_model_size() {
    assert_eq!(read(&OPENAI), Ok(None));
    assert_eq!(read(&[]), Ok(None));
}

#[test]
fn a_whole_number_is_read_for_openai_and_gemini() {
    assert_eq!(
        read(&[OPENAI[0], OPENAI[1], (NAME, "1024")]),
        Ok(Some(1024))
    );
    assert_eq!(
        read(&[
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "k"),
            (NAME, "768"),
        ]),
        Ok(Some(768))
    );
    assert_eq!(
        read(&[
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "openai"),
            ("COGNIGRAPH_EMBEDDING_BASE_URL", "http://127.0.0.1:8081/v1"),
            (NAME, "1"),
        ]),
        Ok(Some(1))
    );
}

#[test]
fn zero_a_sign_a_fraction_or_words_are_refused() {
    for value in ["0", "-256", "+256", "256.0", "1e3", "large", "2 56"] {
        assert_eq!(
            refused(&[OPENAI[0], OPENAI[1], (NAME, value)]),
            [NAME],
            "{value:?}"
        );
    }
}

#[test]
fn surrounding_spaces_are_trimmed_as_for_every_number_setting() {
    assert_eq!(
        read(&[OPENAI[0], OPENAI[1], (NAME, " 256 ")]),
        Ok(Some(256))
    );
}

#[test]
fn ollama_cannot_honour_it() {
    let problems = read(&[("COGNIGRAPH_EMBEDDING_PROVIDER", "ollama"), (NAME, "256")]).unwrap_err();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].0, NAME);
    assert!(problems[0].1.contains("ollama"), "{problems:?}");
}

#[test]
fn without_a_provider_it_is_accepted_like_the_other_embedding_settings() {
    assert_eq!(read(&[(NAME, "256")]), Ok(Some(256)));
}

#[test]
fn the_name_is_a_known_server_setting() {
    assert!(super::names::SERVER.contains(&NAME));
}
