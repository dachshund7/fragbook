//! The search field's syntax, for the UIs: what to colour, what to say about the search, and how to
//! write a value so that it reads back as itself
//!
//! The syntax itself is the core's (`fragbook_core::search`); the Tauri app keeps DemoMan's.

pub use fragbook_core::search::{Highlight, HighlightKind, Problem, Query};

/// What to tell the user about `query`: its first error, or else its first hint
#[must_use]
pub fn problem(query: &Query) -> Option<&Problem> {
    let problems = query.problems();
    problems
        .iter()
        .find(|problem| problem.is_error())
        .or_else(|| problems.first())
}

/// `value` written so that a field's term reads it back as it is: in quotes if it's empty, has
/// spaces or parentheses, a quote, or starts like an operator, with `\` before a quote or a
/// backslash in it
#[must_use]
pub fn quote_value(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '"'))
        || value.starts_with(':')
        || fragbook_core::search::starts_with_operator(value);
    if !needs_quotes {
        return value.to_owned();
    }

    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use fragbook_core::search::{Candidate, Player, Query, Truth, fold};

    use super::{problem, quote_value};
    use crate::tests::random_text;

    #[test]
    fn test_problem() {
        assert_eq!(problem(&Query::parse("map:x")), None);
        // The error, though the hint comes first
        let query = Query::parse("playr:x recorded:abc");
        assert!(problem(&query).is_some_and(fragbook_core::search::Problem::is_error));
        let query = Query::parse("playr:x");
        assert!(problem(&query).is_some_and(|problem| !problem.is_error()));
    }

    #[test]
    fn test_quote_value() {
        assert_eq!(quote_value("pl_upward"), "pl_upward");
        assert_eq!(quote_value("5\"9"), "\"5\\\"9\"");
        assert_eq!(quote_value("a b"), "\"a b\"");
        assert_eq!(quote_value("(x)"), "\"(x)\"");
        assert_eq!(quote_value("<3"), "\"<3\"");
        assert_eq!(quote_value("a\\b"), "a\\b");
        assert_eq!(quote_value(""), "\"\"");
    }

    /// Whether `player:=` and `value` written by [`quote_value`] finds a player named `value`
    fn finds_player(value: &str) -> bool {
        let names = [fold(value)];
        let players = [Player {
            names: &names,
            ..Player::default()
        }];
        let candidate = Candidate {
            players: Some(&players),
            ..Candidate::default()
        };
        let query = Query::parse(&format!("player:={}", quote_value(value)));
        query.matches(&candidate, 0) == Truth::True
    }

    #[test]
    fn test_quoted_values_read_back_as_themselves() {
        for value in [
            "5\"9",
            "(mad) max",
            "<3 lover",
            "=x",
            "!=x",
            "a\\\"b",
            "NOT",
            "OR x",
        ] {
            assert!(finds_player(value), "{value}");
        }
        for value in random_text(2000) {
            // A value that's a SteamID looks for one, and one that folds to nothing is empty
            if fragbook_core::search::fold(&value).is_empty() {
                continue;
            }
            assert!(finds_player(&value), "{value:?}");
        }
    }
}
