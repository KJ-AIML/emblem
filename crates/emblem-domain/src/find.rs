//! Find on page (F9): the words a search is made of, as pure data.
//!
//! - `FindQuery` is what a person typed, made fit to search for (`FindQuery::parse`, the
//!   normaliser): at most `MAX_QUERY_CHARS` characters, every run of white space one space, control
//!   characters gone. Its `Debug` never shows the text (R4: a query is what a person reads, and
//!   in a private tab nothing of it may reach a log or a disk), like `Secret`.
//! - `FindStep` is where a search starts or goes: `Start` (a new search, from the viewport),
//!   `Next`, `Prev`.
//! - `FindStatus` is what the page answers: which match is the current one (1-based, 0 when there
//!   is none), how many there are, and whether the page had more than the script counts
//!   (`capped`: a limit on matches, text nodes or time was reached). `FindStatus::from_json`
//!   reads the isolated-world script's answer and refuses an impossible one.
//!
//! The search itself (the text walk, the highlights) is the web engine's.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The longest query that is taken, in characters.
pub const MAX_QUERY_CHARS: usize = 200;

/// The most matches the page's script counts; past it the answer says `capped`.
pub const MAX_MATCHES: u32 = 10_000;

/// Why a query was refused. The text never says what the query was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindError {
    /// More than `MAX_QUERY_CHARS` characters.
    TooLong,
}

impl fmt::Display for FindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FindError::TooLong => write!(f, "a search is at most {MAX_QUERY_CHARS} characters"),
        }
    }
}

impl std::error::Error for FindError {}

/// A query, normalised. It is never empty (`parse` answers `None` for no text).
#[derive(Clone, PartialEq, Eq)]
pub struct FindQuery(String);

impl FindQuery {
    /// The query for `text`: `Ok(None)` for no text at all (which ends a search), `Err` past
    /// `MAX_QUERY_CHARS` characters (counted before anything is changed).
    ///
    /// Normalising: a run of white space (a space, a tab, a line break, a no-break space) becomes
    /// one space, because the page's text is searched with its white space collapsed; any other
    /// control character is dropped. Nothing else changes: a leading or trailing space stays, and
    /// the query is matched as plain text (the web engine never makes a pattern of it).
    pub fn parse(text: &str) -> Result<Option<FindQuery>, FindError> {
        if text.chars().count() > MAX_QUERY_CHARS {
            return Err(FindError::TooLong);
        }
        let mut out = String::with_capacity(text.len());
        let mut spaced = false;
        for c in text.chars() {
            if c.is_whitespace() {
                if !spaced {
                    out.push(' ');
                }
                spaced = true;
            } else if !c.is_control() {
                out.push(c);
                spaced = false;
            }
        }
        Ok((!out.is_empty()).then_some(FindQuery(out)))
    }

    /// The text, for the one place that searches with it (the web engine).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for FindQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FindQuery(<redacted>)")
    }
}

/// Where a search starts or goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FindStep {
    /// A new search: the current match is the first one at or after the top of the viewport.
    #[default]
    Start,
    /// The match after the current one; the last goes round to the first.
    Next,
    /// The match before the current one; the first goes round to the last.
    Prev,
}

/// What the page answers to a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindStatus {
    /// The current match, counting from 1; 0 when there are no matches.
    pub index: u32,
    /// How many matches there are (at most `MAX_MATCHES`).
    pub total: u32,
    /// The script stopped at a limit (matches, text nodes or time): there may be more than
    /// `total`.
    pub capped: bool,
}

impl FindStatus {
    /// No matches.
    pub const NONE: FindStatus = FindStatus {
        index: 0,
        total: 0,
        capped: false,
    };

    /// The answer in the script's JSON text, `{"index":3,"total":17,"capped":false}`. `None` for
    /// anything else, and for an answer that cannot be true: no matches with a current one, a
    /// current one past the last, a total past the limit, a cap with nothing counted.
    pub fn from_json(text: &str) -> Option<FindStatus> {
        let status: FindStatus = serde_json::from_str(text).ok()?;
        let sound = status.total <= MAX_MATCHES
            && (status.index == 0) == (status.total == 0)
            && status.index <= status.total;
        sound.then_some(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Option<FindQuery> {
        FindQuery::parse(text).unwrap()
    }

    #[test]
    fn no_text_is_no_query() {
        assert_eq!(q(""), None);
        // Only control characters: nothing to search for.
        assert_eq!(q("\u{0}\u{7}"), None);
    }

    #[test]
    fn a_query_is_at_most_200_characters_not_bytes() {
        let ok: String = "\u{e9}".repeat(MAX_QUERY_CHARS);
        assert_eq!(ok.len(), 2 * MAX_QUERY_CHARS);
        assert_eq!(q(&ok).map(|q| q.as_str().to_owned()), Some(ok));
        let long: String = "a".repeat(MAX_QUERY_CHARS + 1);
        assert_eq!(FindQuery::parse(&long), Err(FindError::TooLong));
        // The limit counts what was typed: a long run of spaces is too long though it is one.
        let spaces = " ".repeat(MAX_QUERY_CHARS + 1);
        assert_eq!(FindQuery::parse(&spaces), Err(FindError::TooLong));
    }

    #[test]
    fn white_space_runs_become_one_space_and_controls_go() {
        let text = |t: &str| q(t).map(|q| q.as_str().to_owned());
        assert_eq!(text("a  b"), Some("a b".to_owned()));
        assert_eq!(text("a\t\n b\u{a0}\u{a0}c"), Some("a b c".to_owned()));
        assert_eq!(text("a\u{0}b\u{1b}c"), Some("abc".to_owned()));
        // An edge space is what the person typed.
        assert_eq!(text(" a "), Some(" a ".to_owned()));
        assert_eq!(text(" "), Some(" ".to_owned()));
        // Pattern characters are only characters.
        assert_eq!(text("a.*b(["), Some("a.*b([".to_owned()));
    }

    #[test]
    fn the_debug_of_a_query_never_shows_it() {
        let query = q("my secret search").unwrap();
        let shown = format!("{query:?} {:?}", Some(&query));
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("redacted"));
        // The error says nothing of what was typed either.
        let err = FindQuery::parse(&"x".repeat(MAX_QUERY_CHARS + 1)).unwrap_err();
        assert!(!err.to_string().contains('x'));
    }

    #[test]
    fn steps_are_lower_case_words_and_start_is_the_default() {
        for (step, word) in [
            (FindStep::Start, "start"),
            (FindStep::Next, "next"),
            (FindStep::Prev, "prev"),
        ] {
            assert_eq!(serde_json::to_value(step).unwrap(), word);
            assert_eq!(
                serde_json::from_value::<FindStep>(serde_json::json!(word)).unwrap(),
                step
            );
        }
        assert_eq!(FindStep::default(), FindStep::Start);
        assert!(serde_json::from_value::<FindStep>(serde_json::json!("first")).is_err());
    }

    #[test]
    fn a_status_is_read_from_the_scripts_json_and_impossible_ones_are_refused() {
        let ok = |t| FindStatus::from_json(t);
        assert_eq!(
            ok(r#"{"index":3,"total":17,"capped":false}"#),
            Some(FindStatus {
                index: 3,
                total: 17,
                capped: false
            })
        );
        assert_eq!(
            ok(r#"{"index":0,"total":0,"capped":false}"#),
            Some(FindStatus::NONE)
        );
        assert_eq!(
            ok(r#"{"index":1,"total":10000,"capped":true}"#),
            Some(FindStatus {
                index: 1,
                total: 10_000,
                capped: true
            })
        );
        for bad in [
            "",
            "null",
            "3",
            r#"{"index":3,"total":2,"capped":false}"#,
            r#"{"index":0,"total":2,"capped":false}"#,
            r#"{"index":1,"total":0,"capped":false}"#,
            r#"{"index":1,"total":10001,"capped":true}"#,
            r#"{"index":-1,"total":2,"capped":false}"#,
            r#"{"index":1,"total":2}"#,
            r#"{"index":1,"total":2,"capped":false,"query":"x"}"#,
        ] {
            assert_eq!(FindStatus::from_json(bad), None, "{bad}");
        }
        // Nothing counted yet with a limit reached (a page too big to scan in time): fine.
        assert_eq!(
            ok(r#"{"index":0,"total":0,"capped":true}"#),
            Some(FindStatus {
                index: 0,
                total: 0,
                capped: true
            })
        );
    }
}
