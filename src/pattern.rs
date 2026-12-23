//! Regular expressions that are written in this crate.

use regex::Regex;

/// Compile a pattern from the source. Patterns that a user can influence do
/// not belong here, their errors have to be reported.
pub(crate) fn literal(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(err) => panic!("built-in pattern {pattern:?} is not valid: {err}"),
    }
}
