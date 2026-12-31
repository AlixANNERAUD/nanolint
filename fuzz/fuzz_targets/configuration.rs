//! Reads a configuration, and compares a name with each of its patterns.
#![no_main]

use libfuzzer_sys::fuzz_target;
use nanolint::Configuration;
use nanolint::config::Pattern;

/// A simple comparison that is easy to verify, for short texts only.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.split_first(), name.split_first()) {
        (None, None) => true,
        (Some((b'*', rest)), _) => {
            matches(rest, name) || !name.is_empty() && matches(pattern, &name[1..])
        }
        (Some((left, pattern)), Some((right, name))) => left == right && matches(pattern, name),
        _ => false,
    }
}

fuzz_target!(|text: &str| {
    if let Ok(configuration) = Configuration::parse(text) {
        for rule in &configuration.forbidden {
            for pattern in rule.from.sections.iter().chain(&rule.to.sections) {
                let _ = pattern.matches(&rule.name.0);
            }
        }
    }
    if let Some((pattern, name)) = text.split_once('\n') {
        let result = Pattern(pattern.into()).matches(name);
        if pattern.len() <= 12 && name.len() <= 12 {
            assert_eq!(result, matches(pattern.as_bytes(), name.as_bytes()));
        }
    }
});
