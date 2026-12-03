//! RFC 3339 timestamps in the exact form CogniGraph has always stored.
//!
//! Stored `created_at`/`updated_at` values and CGQL date results use one
//! layout, fixed before the move from `chrono` to `time` (CG-200):
//! `YYYY-MM-DDTHH:MM:SS`, then a fraction of exactly 3, 6 or 9 digits when the
//! nanoseconds are not zero (the shortest of those that is exact), then the
//! offset as `±HH:MM` (UTC is `+00:00`, never `Z`). A year outside 0..=9999
//! carries an explicit sign.

use std::fmt::Write as _;

pub use time::{Duration, OffsetDateTime, UtcOffset};

/// The current UTC time in the stored layout.
pub fn now_rfc3339() -> String {
    format_rfc3339(OffsetDateTime::now_utc())
}

/// Format `value` in the stored layout, keeping its offset.
pub fn format_rfc3339(value: OffsetDateTime) -> String {
    let mut output = String::with_capacity(35);
    let year = value.year();
    if (0..=9999).contains(&year) {
        let _ = write!(output, "{year:04}");
    } else if year < 0 {
        let _ = write!(output, "-{:04}", year.unsigned_abs());
    } else {
        let _ = write!(output, "+{year}");
    }
    let _ = write!(
        output,
        "-{:02}-{:02}T{:02}:{:02}:{:02}",
        u8::from(value.month()),
        value.day(),
        value.hour(),
        value.minute(),
        value.second()
    );
    let nanos = value.nanosecond();
    if nanos != 0 {
        if nanos.is_multiple_of(1_000_000) {
            let _ = write!(output, ".{:03}", nanos / 1_000_000);
        } else if nanos.is_multiple_of(1_000) {
            let _ = write!(output, ".{:06}", nanos / 1_000);
        } else {
            let _ = write!(output, ".{nanos:09}");
        }
    }
    let offset = value.offset();
    let total_minutes = offset.whole_minutes();
    let sign = if total_minutes < 0 { '-' } else { '+' };
    let minutes = total_minutes.unsigned_abs();
    let _ = write!(output, "{sign}{:02}:{:02}", minutes / 60, minutes % 60);
    output
}

/// Serde for `Option<OffsetDateTime>` fields that previously held
/// `chrono::DateTime<Utc>`: values serialize in UTC with a `Z` suffix and the
/// same 3/6/9-digit fraction, and any RFC 3339 offset deserializes to UTC.
pub mod utc_option {
    use serde::{Deserialize, Deserializer, Serializer};
    use time::format_description::well_known::Rfc3339;

    use super::{OffsetDateTime, UtcOffset, format_rfc3339};

    pub fn serialize<S: Serializer>(
        value: &Option<OffsetDateTime>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(value) => {
                let utc = format_rfc3339(value.to_offset(UtcOffset::UTC));
                let text = utc.strip_suffix("+00:00").unwrap_or(&utc);
                serializer.serialize_str(&format!("{text}Z"))
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<OffsetDateTime>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| {
                OffsetDateTime::parse(&text, &Rfc3339)
                    .map(|value| value.to_offset(UtcOffset::UTC))
                    .map_err(serde::de::Error::custom)
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn layout_matches_the_previously_stored_form() {
        assert_eq!(
            format_rfc3339(datetime!(2026-12-03 19:49:22.767179482 UTC)),
            "2026-12-03T19:49:22.767179482+00:00"
        );
        assert_eq!(
            format_rfc3339(datetime!(2026-12-03 19:45:08.5 UTC)),
            "2026-12-03T19:45:08.500+00:00"
        );
        assert_eq!(
            format_rfc3339(datetime!(2026-12-03 19:45:08.000_250 UTC)),
            "2026-12-03T19:45:08.000250+00:00"
        );
        assert_eq!(
            format_rfc3339(datetime!(2026-12-03 19:45:07 +2)),
            "2026-12-03T19:45:07+02:00"
        );
        assert_eq!(
            format_rfc3339(datetime!(2026-12-03 19:45:07 -5:30)),
            "2026-12-03T19:45:07-05:30"
        );
        assert_eq!(
            format_rfc3339(datetime!(0000-01-01 0:00 UTC)),
            "0000-01-01T00:00:00+00:00"
        );
        assert_eq!(
            format_rfc3339(datetime!(-0001-12-31 0:00 UTC)),
            "-0001-12-31T00:00:00+00:00"
        );
        let now = now_rfc3339();
        assert!(now.ends_with("+00:00"), "{now}");
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Stamped {
        #[serde(with = "utc_option")]
        at: Option<OffsetDateTime>,
    }

    #[test]
    fn struct_fields_keep_the_previous_utc_serde_form() {
        let json = |at| serde_json::to_string(&Stamped { at }).unwrap();
        assert_eq!(
            json(Some(datetime!(2026-12-03 19:45:08.5 UTC))),
            r#"{"at":"2026-12-03T19:45:08.500Z"}"#
        );
        assert_eq!(
            json(Some(datetime!(2026-12-03 21:45:07 +2))),
            r#"{"at":"2026-12-03T19:45:07Z"}"#
        );
        assert_eq!(json(None), r#"{"at":null}"#);
        let back: Stamped = serde_json::from_str(r#"{"at":"2026-12-03T21:45:07+02:00"}"#).unwrap();
        assert_eq!(back.at, Some(datetime!(2026-12-03 19:45:07 UTC)));
        assert_eq!(back.at.unwrap().offset(), UtcOffset::UTC);
    }
}
