//! Typed environment settings that refuse what they do not recognise.
//!
//! A value the process cannot read must stop startup. Falling back to the
//! default turned `COGNIGRAPH_AUTH_ENABLED=True` into "auth off" and
//! `COGNIGRAPH_TOKEN_TTL_SECS=90d` into "tokens never expire" (CG-115).
//!
//! Every reader records its complaint and returns the default, so one start
//! reports every bad setting at once; [`Settings::finish`] turns the list
//! into the error. Typed values are trimmed and then matched exactly: one
//! spelling per value, in lower case. A typed setting that is set but empty
//! is refused; a text setting (a path, a key, a model name) that is empty
//! counts as unset.

use std::ffi::OsString;
use std::fmt;
use std::str::FromStr;

/// Longest value quoted back in a complaint. Longer ones are likely to be a
/// key pasted into the wrong variable, so only their length is reported.
const LONGEST_QUOTED_VALUE: usize = 40;

/// One refused setting: the variable and what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingError {
    pub name: String,
    pub problem: String,
}

/// Every setting refused by one start, in the order they were read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSettings(pub Vec<SettingError>);

impl InvalidSettings {
    /// The refused variables, for callers that only need the names.
    pub fn names(&self) -> Vec<&str> {
        self.0.iter().map(|error| error.name.as_str()).collect()
    }
}

impl fmt::Display for InvalidSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, error) in self.0.iter().enumerate() {
            if position > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{} {}", error.name, error.problem)?;
        }
        Ok(())
    }
}

impl std::error::Error for InvalidSettings {}

/// Whole-number types a setting can hold.
pub trait Whole: Copy + PartialOrd + FromStr + fmt::Display {
    const MAX: Self;
}

macro_rules! whole {
    ($($type:ty),*) => {$(
        impl Whole for $type {
            const MAX: Self = <$type>::MAX;
        }
    )*};
}
whole!(u16, u32, u64, usize);

/// Where a setting's raw value comes from: the process environment, or a
/// fixed list in tests.
type Lookup<'a> = Box<dyn Fn(&str) -> Option<OsString> + 'a>;

/// Reads settings through one lookup and collects what it refuses.
pub struct Settings<'a> {
    lookup: Lookup<'a>,
    errors: Vec<SettingError>,
}

impl Settings<'static> {
    /// Read the process environment.
    pub fn from_env() -> Self {
        Self::new(|name| std::env::var_os(name))
    }
}

impl<'a> Settings<'a> {
    pub fn new(lookup: impl Fn(&str) -> Option<OsString> + 'a) -> Self {
        Self {
            lookup: Box::new(lookup),
            errors: Vec::new(),
        }
    }

    /// Read from a fixed list, for tests and harnesses.
    pub fn from_pairs(pairs: &'a [(&'a str, &'a str)]) -> Self {
        Self::new(move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        })
    }

    /// A text setting, as written. Unset or empty is `None`.
    pub fn text(&mut self, name: &str) -> Option<String> {
        self.read(name).filter(|value| !value.is_empty())
    }

    /// Exactly `true` or `false`.
    pub fn flag(&mut self, name: &str, default: bool) -> bool {
        let Some(value) = self.typed(name) else {
            return default;
        };
        match value.as_str() {
            "true" => true,
            "false" => false,
            _ => {
                self.reject(
                    name,
                    format!("must be true or false, got {}", shown(&value)),
                );
                default
            }
        }
    }

    /// A whole number of at least `min`, written in plain digits.
    pub fn whole<T: Whole>(&mut self, name: &str, default: T, min: T) -> T {
        self.optional_whole(name, min).unwrap_or(default)
    }

    /// As [`Settings::whole`], for a setting whose default is computed.
    pub fn optional_whole<T: Whole>(&mut self, name: &str, min: T) -> Option<T> {
        let value = self.typed(name)?;
        if !value.bytes().all(|byte| byte.is_ascii_digit()) {
            self.reject(
                name,
                format!(
                    "must be a whole number in plain digits, got {}",
                    shown(&value)
                ),
            );
            return None;
        }
        match value.parse::<T>() {
            Ok(number) if number >= min => Some(number),
            Ok(_) => {
                self.reject(
                    name,
                    format!("must be at least {min}, got {}", shown(&value)),
                );
                None
            }
            Err(_) => {
                self.reject(
                    name,
                    format!("must be at most {}, got {}", T::MAX, shown(&value)),
                );
                None
            }
        }
    }

    /// A number from 0 to 1.
    pub fn fraction(&mut self, name: &str, default: f64) -> f64 {
        let Some(value) = self.typed(name) else {
            return default;
        };
        match value.parse::<f64>() {
            // NaN fails the range test, as it must: it parses.
            Ok(number) if (0.0..=1.0).contains(&number) => number,
            _ => {
                self.reject(
                    name,
                    format!("must be a number from 0 to 1, got {}", shown(&value)),
                );
                default
            }
        }
    }

    /// Exactly one of the listed spellings.
    pub fn choice<T: Clone>(&mut self, name: &str, default: T, options: &[(&str, T)]) -> T {
        let Some(value) = self.typed(name) else {
            return default;
        };
        if let Some((_, choice)) = options.iter().find(|(spelling, _)| *spelling == value) {
            return choice.clone();
        }
        let spellings: Vec<&str> = options.iter().map(|(spelling, _)| *spelling).collect();
        self.reject(
            name,
            format!(
                "must be one of {}; got {}",
                spellings.join(", "),
                shown(&value)
            ),
        );
        default
    }

    /// Record a complaint a reader cannot make, such as two settings that
    /// contradict each other.
    pub fn reject(&mut self, name: &str, problem: impl Into<String>) {
        self.errors.push(SettingError {
            name: name.to_owned(),
            problem: problem.into(),
        });
    }

    /// `Ok` when nothing was refused.
    pub fn finish(self) -> Result<(), InvalidSettings> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(InvalidSettings(self.errors))
        }
    }

    /// A typed value, trimmed. Set but empty is refused, not read as unset:
    /// `COGNIGRAPH_AUTH_ENABLED=${AUTH}` with `AUTH` undefined must not
    /// start a server without authentication.
    fn typed(&mut self, name: &str) -> Option<String> {
        let value = self.read(name)?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            self.reject(name, "is set but empty; give it a value or unset it");
            return None;
        }
        Some(trimmed.to_owned())
    }

    fn read(&mut self, name: &str) -> Option<String> {
        match (self.lookup)(name)?.into_string() {
            Ok(value) => Some(value),
            Err(_) => {
                self.reject(name, "is not valid UTF-8");
                None
            }
        }
    }
}

fn shown(value: &str) -> String {
    let length = value.chars().count();
    if length > LONGEST_QUOTED_VALUE {
        format!("a {length}-character value")
    } else {
        format!("{value:?}")
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
