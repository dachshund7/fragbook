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
    if needs_quotes {
        quote(value)
    } else {
        value.to_owned()
    }
}

/// `value` written so that it reads back as it is in a field's parentheses, as in
/// `player:(a OR b)`, where no field's name comes before it: as [`quote_value`] writes it, and in
/// quotes too where it would be read as syntax there, as `-x`, `OR` and `map:x` would
#[must_use]
pub fn quote_group_value(value: &str) -> String {
    if fragbook_core::search::is_syntax_in_group(value) {
        quote(value)
    } else {
        quote_value(value)
    }
}

/// `value` in quotes, with `\` before a quote or a backslash in it
fn quote(value: &str) -> String {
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

    use super::{problem, quote_group_value, quote_value};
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

    /// Whether the search `query` finds a player named `value`
    fn finds_player(query: &str, value: &str) -> bool {
        let names = [fold(value)];
        let players = [Player {
            names: &names,
            ..Player::default()
        }];
        let candidate = Candidate {
            players: Some(&players),
            ..Candidate::default()
        };
        Query::parse(query).matches(&candidate, 0) == Truth::True
    }

    /// Whether `value` written by [`quote_value`] after `player:=`, and by [`quote_group_value`]
    /// alone in `player:( … )`, finds a player named `value`
    fn reads_back(value: &str) -> bool {
        finds_player(&format!("player:={}", quote_value(value)), value)
            && finds_player(&format!("player:({})", quote_group_value(value)), value)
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
            "OR",
            "-kirby-",
            "map:x",
            "Has:tags",
            "x:y",
        ] {
            assert!(reads_back(value), "{value}");
        }
        for value in random_text(2000) {
            // A value that's a SteamID looks for one, and one that folds to nothing is empty
            if fragbook_core::search::fold(&value).is_empty() {
                continue;
            }
            assert!(reads_back(&value), "{value:?}");
        }
    }

    #[test]
    fn test_quote_group_value() {
        assert_eq!(quote_group_value("pl_upward"), "pl_upward");
        assert_eq!(quote_group_value("a b"), "\"a b\"");
        // Syntax at the start of a term
        assert_eq!(quote_group_value("-kirby-"), "\"-kirby-\"");
        assert_eq!(quote_group_value("OR"), "\"OR\"");
        assert_eq!(quote_group_value("map:x"), "\"map:x\"");
        // Not syntax: a keyword only in capitals, a `-` only at the start, an unknown name
        assert_eq!(quote_group_value("or"), "or");
        assert_eq!(quote_group_value("x-y"), "x-y");
        assert_eq!(quote_group_value("x:y"), "x:y");
    }
}
