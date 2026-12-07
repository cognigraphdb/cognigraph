//! `COGNIGRAPH_JWT_TTL_SECS` and `COGNIGRAPH_TOKEN_TTL_SECS` are lifetimes
//! of at most `MAX_TOKEN_TTL_SECS` (100 years), so an expiry never
//! overflows; a token lifetime of 0 still means non-expiring.

use cognigraph_auth::MAX_TOKEN_TTL_SECS;
use cognigraph_core::settings::Settings;

use super::Config;

fn read(name: &str, value: &str) -> Result<(u64, u64), Vec<String>> {
    Config::from_settings(Settings::from_pairs(&[(name, value)]))
        .map(|config| (config.jwt_ttl_secs, config.token_ttl_secs))
        .map_err(|error| error.0.into_iter().map(|e| e.name).collect())
}

#[test]
fn lifetimes_up_to_the_maximum_are_accepted() {
    let max = MAX_TOKEN_TTL_SECS.to_string();
    assert_eq!(
        read("COGNIGRAPH_JWT_TTL_SECS", &max),
        Ok((MAX_TOKEN_TTL_SECS, 0))
    );
    assert_eq!(
        read("COGNIGRAPH_TOKEN_TTL_SECS", &max),
        Ok((3600, MAX_TOKEN_TTL_SECS))
    );
    assert_eq!(read("COGNIGRAPH_TOKEN_TTL_SECS", "0"), Ok((3600, 0)));
}

#[test]
fn longer_lifetimes_are_refused() {
    let over = (MAX_TOKEN_TTL_SECS + 1).to_string();
    let most = u64::MAX.to_string();
    for name in ["COGNIGRAPH_JWT_TTL_SECS", "COGNIGRAPH_TOKEN_TTL_SECS"] {
        for value in [over.as_str(), most.as_str()] {
            assert_eq!(
                read(name, value),
                Err(vec![name.to_owned()]),
                "{name}={value}"
            );
        }
    }
}
