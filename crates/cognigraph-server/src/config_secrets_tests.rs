//! The secrets: a JWT secret has at least 32 bytes, and none of the three
//! secrets may be a placeholder that `.env.example` published, since a
//! server configured by copying the example would sign sessions with a
//! public key. A refusal never echoes the value.

use cognigraph_core::settings::Settings;

use super::Config;

const NAMES: [&str; 3] = [
    "COGNIGRAPH_ADMIN_PASSWORD",
    "COGNIGRAPH_HOST_ADMIN_PASSWORD",
    "COGNIGRAPH_JWT_SECRET",
];
const PLACEHOLDERS: [&str; 3] = [
    "change-me",
    "use-a-different-secret",
    "replace-with-at-least-32-random-bytes",
];

fn refusal(name: &str, value: &str) -> Option<String> {
    match Config::from_settings(Settings::from_pairs(&[(name, value)])) {
        Ok(_) => None,
        Err(error) => {
            let names: Vec<String> = error.0.iter().map(|e| e.name.clone()).collect();
            assert_eq!(names, vec![name.to_owned()], "{name}");
            Some(
                error
                    .0
                    .iter()
                    .map(|e| e.problem.clone())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        }
    }
}

#[test]
fn every_published_placeholder_is_refused_in_every_secret() {
    for name in NAMES {
        for placeholder in PLACEHOLDERS {
            let message = refusal(name, placeholder)
                .unwrap_or_else(|| panic!("{name}={placeholder} was accepted"));
            assert!(message.contains(".env.example"), "{message}");
            assert!(
                !message.contains(placeholder),
                "the value is echoed: {message}"
            );
        }
    }
}

#[test]
fn a_jwt_secret_needs_32_bytes() {
    let short = "s".repeat(31);
    let message = refusal("COGNIGRAPH_JWT_SECRET", &short).expect("31 bytes accepted");
    assert!(message.contains("32 bytes"), "{message}");
    assert!(!message.contains(&short), "the value is echoed: {message}");
    // Bytes, not characters: 16 two-byte characters are 32 bytes.
    assert_eq!(refusal("COGNIGRAPH_JWT_SECRET", &"é".repeat(16)), None);
    assert!(refusal("COGNIGRAPH_JWT_SECRET", &"é".repeat(15)).is_some());
    assert_eq!(refusal("COGNIGRAPH_JWT_SECRET", &"s".repeat(32)), None);
}

#[test]
fn other_bootstrap_passwords_are_the_operators_choice() {
    for name in [
        "COGNIGRAPH_ADMIN_PASSWORD",
        "COGNIGRAPH_HOST_ADMIN_PASSWORD",
    ] {
        assert_eq!(refusal(name, "p"), None, "{name}");
        // Only the exact published values are refused.
        assert_eq!(refusal(name, "change-me-please"), None, "{name}");
    }
}
