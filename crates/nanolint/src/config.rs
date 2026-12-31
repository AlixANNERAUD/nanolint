//! The configuration file.

use std::ops::RangeInclusive;

use serde::Deserialize;
use serde::de::{Deserializer, Error as _};

use crate::Error;

/// Contents of the configuration file.
///
/// A check runs only if its table is in the file.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Configuration {
    /// Limits for the stack frames.
    pub stack: Option<Stack>,
    /// Limits for the copies of `async` bodies.
    pub r#async: Option<Asynchronous>,
    /// References that some code must not have.
    #[serde(default)]
    pub forbidden: Vec<Forbidden>,
}

/// The table `[stack]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Stack {
    /// Largest frame, in bytes.
    pub limit: u32,
    /// Largest number of functions that the tool did not measure.
    pub not_measured_limit: Option<u32>,
    /// Functions with another limit.
    #[serde(default, rename = "exception")]
    pub exceptions: Vec<StackException>,
}

/// An entry of `[[stack.exception]]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct StackException {
    /// Name of the function.
    pub function: Pattern,
    /// Largest frame, in bytes. Without it, the exception has no limit.
    pub limit: Option<u32>,
    /// Why the exception is necessary.
    pub reason: Text,
}

/// The table `[async]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Asynchronous {
    /// Most bytes that the extra copies of one body can use.
    pub limit: u32,
    /// Largest number of Rust functions without debug information.
    pub not_checked_limit: Option<u32>,
    /// Bodies with another limit.
    #[serde(default, rename = "exception")]
    pub exceptions: Vec<StackException>,
}

/// An entry of `[[forbidden]]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Forbidden {
    /// Name of the rule in the report.
    pub name: Text,
    /// The code that the rule applies to.
    pub from: Area,
    /// The addresses that this code must not use.
    pub to: Area,
    /// References that are correct.
    #[serde(default, rename = "exception")]
    pub exceptions: Vec<ForbiddenException>,
}

/// An entry of `[[forbidden.exception]]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ForbiddenException {
    /// Name of the function that has the reference.
    pub function: Pattern,
    /// Name or address of the target. Without it, all targets match.
    pub target: Option<Pattern>,
    /// Why the exception is necessary.
    pub reason: Text,
}

/// Addresses, by section and by number.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case", default)]
pub struct Area {
    /// Names of sections.
    pub sections: Vec<Pattern>,
    /// Address ranges, written as `"0x40000000..0x40400000"`. The end is not in the range.
    pub ranges: Vec<Range>,
}

/// A text that is not empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text(pub String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.trim().is_empty() {
            return Err(D::Error::custom("this text must not be empty"));
        }
        Ok(Self(text))
    }
}

/// An address range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range(pub RangeInclusive<u32>);

impl<'de> Deserialize<'de> for Range {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let invalid = || {
            D::Error::custom(format!(
                "{text:?} is not an address range such as \"0x40000000..0x40400000\""
            ))
        };
        let (start, end) = text.split_once("..").ok_or_else(invalid)?;
        let start = number(start).ok_or_else(invalid)?;
        let end = number(end).ok_or_else(invalid)?;
        let (Ok(first), Some(Ok(last))) =
            (u32::try_from(start), end.checked_sub(1).map(u32::try_from))
        else {
            return Err(invalid());
        };
        if first > last {
            return Err(D::Error::custom(format!("the range {text:?} is empty")));
        }
        Ok(Self(first..=last))
    }
}

fn number(text: &str) -> Option<u64> {
    let text = text.trim().replace('_', "");
    // `from_str_radix` accepts a sign.
    if text.contains(['+', '-']) {
        return None;
    }
    match text.strip_prefix("0x") {
        Some(digits) => u64::from_str_radix(digits, 16).ok(),
        None => text.parse().ok(),
    }
}

/// A name in which `*` replaces any text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern(pub String);

impl<'de> Deserialize<'de> for Pattern {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Text::deserialize(deserializer).map(|text| Self(text.0))
    }
}

impl Pattern {
    /// Compares a complete name with the pattern.
    pub fn matches(&self, name: &str) -> bool {
        let pattern = self.0.as_bytes();
        let name = name.as_bytes();
        let (mut in_pattern, mut in_name) = (0, 0);
        // The last star, and the first byte of the name that it does not replace.
        let mut star = None;
        while in_name < name.len() {
            match pattern.get(in_pattern) {
                Some(b'*') => {
                    star = Some((in_pattern, in_name));
                    in_pattern += 1;
                }
                Some(byte) if *byte == name[in_name] => {
                    in_pattern += 1;
                    in_name += 1;
                }
                _ => {
                    let Some((position, replaced)) = star else {
                        return false;
                    };
                    star = Some((position, replaced + 1));
                    in_pattern = position + 1;
                    in_name = replaced + 1;
                }
            }
        }
        pattern[in_pattern..].iter().all(|byte| *byte == b'*')
    }
}

impl Configuration {
    /// Reads the text of a configuration file.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let configuration: Self =
            toml::from_str(text).map_err(|error| Error::new(error.to_string()))?;
        if configuration.stack.is_none()
            && configuration.r#async.is_none()
            && configuration.forbidden.is_empty()
        {
            return Err(Error::new("the configuration has no rule".into()));
        }
        for rule in &configuration.forbidden {
            for (key, area) in [("from", &rule.from), ("to", &rule.to)] {
                if area.sections.is_empty() && area.ranges.is_empty() {
                    return Err(Error::new(format!(
                        "the rule {:?} has no section and no range in `{key}`",
                        rule.name.0
                    )));
                }
            }
        }
        Ok(configuration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, name: &str) -> bool {
        Pattern(pattern.into()).matches(name)
    }

    #[test]
    fn a_pattern_matches_a_complete_name() {
        assert!(matches("main", "main"));
        assert!(!matches("main", "main2"));
        assert!(!matches("main", "a::main"));
        assert!(!matches("main", ""));
    }

    #[test]
    fn a_star_replaces_any_text() {
        assert!(matches("*", ""));
        assert!(matches("*::main", "a::b::main"));
        assert!(matches("a*c*e", "abcde"));
        assert!(matches("a*bc", "abcbc"));
        assert!(matches("a**", "a"));
        assert!(!matches("a*c*e", "abcd"));
    }

    fn range(text: &str) -> Result<Configuration, Error> {
        Configuration::parse(&format!(
            "[[forbidden]]\nname = \"a\"\nfrom.sections = [\"b\"]\nto.ranges = [\"{text}\"]"
        ))
    }

    #[test]
    fn ranges_have_limits() {
        let complete = range("0..0x1_0000_0000").unwrap();
        assert_eq!(complete.forbidden[0].to.ranges[0].0, 0..=u32::MAX);
        for wrong in [
            "",
            "1",
            "4..4",
            "5..4",
            "0..0",
            "0..0x100000001",
            "-1..4",
            "0x..4",
            "a..b",
        ] {
            assert!(range(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_reason_is_necessary() {
        let start = "[stack]\nlimit = 1\n[[stack.exception]]\nfunction = \"a\"\n";
        assert!(Configuration::parse(start).is_err());
        assert!(Configuration::parse(&format!("{start}reason = \" \"")).is_err());
        assert!(Configuration::parse(&format!("{start}reason = \"b\"")).is_ok());
    }

    #[test]
    fn mistakes_are_errors() {
        assert!(Configuration::parse("").is_err());
        assert!(Configuration::parse("[stack]").is_err());
        assert!(Configuration::parse("[stack]\nlimit = -1").is_err());
        assert!(Configuration::parse("[stack]\nlimit = 1\nlimits = 2").is_err());
        let empty = "[[forbidden]]\nname = \"a\"\nfrom.sections = [\"b\"]\nto = {}";
        assert!(Configuration::parse(empty).is_err());
    }
}
