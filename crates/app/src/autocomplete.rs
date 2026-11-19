//! Completion of the search field's token at the caret
//!
//! A token that isn't a filter yet completes to the keys that contain it, as `key:`. A filter
//! completes to the known values of its key that contain its value, ignoring case, as
//! `key:value ` with the value quoted if it must be. A completion replaces the whole token the
//! caret is in, the part after the caret too. After a value, it adds a space, and swallows one
//! space that already followed the token, so that completing in the middle of a query doesn't
//! double it.

use crate::{
    query::{self, FilterKey, TokenKind},
    text,
};

/// The values that autocompletion offers for each key. Those of `type:` and `has:` are fixed; the
/// others come from the demos listed so far (`Backend::get_known_*`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownValues {
    events: Vec<String>,
    names: Vec<String>,
    maps: Vec<String>,
    players: Vec<String>,
    tags: Vec<String>,
}

impl KnownValues {
    /// The known values of each key, in any order. Each list is sorted, ignoring case.
    #[must_use]
    pub fn new(
        mut events: Vec<String>,
        mut names: Vec<String>,
        mut maps: Vec<String>,
        mut players: Vec<String>,
        mut tags: Vec<String>,
    ) -> Self {
        for values in [&mut events, &mut names, &mut maps, &mut players, &mut tags] {
            sort_ignoring_case(values);
        }

        Self {
            events,
            names,
            maps,
            players,
            tags,
        }
    }

    /// The values of `key` that come from demos. [`fixed_values`] has the others.
    fn values(&self, key: FilterKey) -> &[String] {
        match key {
            FilterKey::Type | FilterKey::Has => &[],
            FilterKey::Event => &self.events,
            FilterKey::Name => &self.names,
            FilterKey::Map => &self.maps,
            FilterKey::Player => &self.players,
            FilterKey::Tag => &self.tags,
        }
    }
}

/// Sorts `values` by their lowercase form, then as they are
pub(crate) fn sort_ignoring_case(values: &mut [String]) {
    values.sort_by_cached_key(|value| (value.to_lowercase(), value.clone()));
}

/// A completion of the token at the caret
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// What a list of completions shows: a key such as `tag:`, or a value as it's known
    pub label: String,
    /// The query with the completion applied
    pub query: String,
    /// The byte offset in `query` to put the caret at: after the completion
    pub caret: usize,
}

/// The completions of the token at the byte offset `caret` of `query`, or of the last token if
/// `caret` is `None`
///
/// Windows completes only the last token, since its text field doesn't say where the caret is.
#[must_use]
pub fn suggest(query: &str, caret: Option<usize>, known: &KnownValues) -> Vec<Suggestion> {
    let caret = text::floor_boundary(query, caret.unwrap_or(query.len()));
    let before_caret = text::slice(query, 0..caret);
    // The token ends at the caret in `before_caret`, but may go on after it in the query
    let start = query::split(before_caret)
        .last()
        .map_or(0, |range| range.start);
    let end = query::split(text::slice(query, start..query.len()))
        .first()
        .map_or(query.len(), |range| start + range.end);

    let token = text::slice(query, start..caret);
    let before = text::slice(query, 0..start);
    let after = text::slice(query, end..query.len());

    let complete = |completion: &str, after: &str| {
        let new_query = format!("{before}{completion}{after}");
        let caret = before.len() + completion.len();

        (new_query, caret)
    };

    match query::parse_token(token) {
        TokenKind::Text(_) => {
            let negation = if token.starts_with('!') { "!" } else { "" };

            FilterKey::ALL
                .into_iter()
                .map(|key| format!("{negation}{}", key.as_str()))
                .filter(|key| key.contains(token))
                .map(|key| {
                    let label = format!("{key}:");
                    let (query, caret) = complete(&label, after);

                    Suggestion {
                        label,
                        query,
                        caret,
                    }
                })
                .collect()
        }
        TokenKind::Filter {
            key,
            negated,
            value,
        } => {
            let typed_key = format!("{}{}", if negated { "!" } else { "" }, key.as_str());
            let value = value.to_lowercase();
            // One space follows the completion. Another one would be an empty token.
            let after = after.strip_prefix(' ').unwrap_or(after);

            known
                .values(key)
                .iter()
                .map(String::as_str)
                .chain(fixed_values(key).iter().copied())
                .filter(|known_value| known_value.to_lowercase().contains(&value))
                .map(|known_value| {
                    let completion = format!("{typed_key}:{} ", query::quote_value(known_value));
                    let (query, caret) = complete(&completion, after);

                    Suggestion {
                        label: known_value.to_owned(),
                        query,
                        caret,
                    }
                })
                .collect()
        }
        TokenKind::InvalidFilter { .. } => Vec::new(),
    }
}

/// The values of the keys whose values don't depend on the demos
fn fixed_values(key: FilterKey) -> &'static [&'static str] {
    match key {
        FilterKey::Type => &["stv", "pov"],
        FilterKey::Has => &["events", "tags"],
        FilterKey::Event
        | FilterKey::Name
        | FilterKey::Map
        | FilterKey::Player
        | FilterKey::Tag => &[],
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "a test that slices wrongly fails"
)]
mod tests {
    use super::{KnownValues, Suggestion, suggest};
    use crate::{
        query::{self, TokenKind},
        tests::random_text,
    };

    fn known() -> KnownValues {
        KnownValues::new(
            vec!["Bookmark".into()],
            vec!["match 1".into()],
            vec![
                "cp_process_f12".into(),
                "koth_product".into(),
                "pl_upward".into(),
            ],
            vec!["Player".into()],
            vec!["pub".into(), "PUG".into(), "a\"b".into()],
        )
    }

    /// The labels of the completions at the `|` in `query`
    fn labels(query: &str) -> Vec<String> {
        let caret = query.find('|').unwrap();
        let query = query.replacen('|', "", 1);

        suggest(&query, Some(caret), &known())
            .into_iter()
            .map(|suggestion| suggestion.label)
            .collect()
    }

    /// The query, with a `|` at the caret, after applying the completion `label` at the `|`
    fn apply(query: &str, label: &str) -> String {
        let caret = query.find('|').unwrap();
        let query = query.replacen('|', "", 1);
        let Suggestion { query, caret, .. } = suggest(&query, Some(caret), &known())
            .into_iter()
            .find(|suggestion| suggestion.label == label)
            .unwrap();

        format!("{}|{}", &query[..caret], &query[caret..])
    }

    #[test]
    fn test_keys() {
        assert_eq!(
            labels("|"),
            [
                "type:", "event:", "name:", "map:", "player:", "tag:", "has:"
            ]
        );
        assert_eq!(labels("a|"), ["name:", "map:", "player:", "tag:", "has:"]);
        assert_eq!(labels("!t|"), ["!type:", "!tag:"]);
        // Case-sensitive
        assert_eq!(labels("T|"), Vec::<String>::new());
    }

    #[test]
    fn test_values() {
        // Case-insensitive
        assert_eq!(labels("tag:pu|"), ["pub", "PUG"]);
        assert_eq!(
            labels("map:P|"),
            ["cp_process_f12", "koth_product", "pl_upward"]
        );
        assert_eq!(labels("type:|"), ["stv", "pov"]);
        assert_eq!(labels("!has:t|"), ["events", "tags"]);
        assert_eq!(labels("foo:|"), Vec::<String>::new());
    }

    #[test]
    fn test_only_the_part_before_the_caret_counts() {
        assert_eq!(labels("tag:p|zzz"), ["pub", "PUG"]);
        assert_eq!(labels("ta|g:x"), ["tag:"]);
    }

    #[test]
    fn test_apply_key() {
        assert_eq!(apply("ta|", "tag:"), "tag:|");
        assert_eq!(apply("x ta| y", "tag:"), "x tag:| y");
        assert_eq!(apply("!m|", "!map:"), "!map:|");
    }

    #[test]
    fn test_apply_value() {
        assert_eq!(apply("tag:pu|", "PUG"), "tag:PUG |");
        // The whole token is replaced, and one following space swallowed
        assert_eq!(apply("tag:pu|xx map:a", "pub"), "tag:pub |map:a");
        assert_eq!(apply("a !tag:| b", "pub"), "a !tag:pub |b");
        assert_eq!(apply("name:|", "match 1"), r#"name:"match 1" |"#);
        assert_eq!(apply("tag:|", "a\"b"), r#"tag:"a\"b" |"#);
    }

    #[test]
    fn test_quoted_token_at_the_caret() {
        assert_eq!(apply(r#"name:"mat|" b"#, "match 1"), r#"name:"match 1" |b"#);
        // A quote that isn't closed runs to the end of the query, so the completion replaces it all
        assert_eq!(apply(r#"name:"mat| b"#, "match 1"), r#"name:"match 1" |"#);
    }

    #[test]
    fn test_without_a_caret_completes_the_last_token() {
        let suggestions = suggest("map:x tag:p", None, &known());

        assert_eq!(suggestions[0].query, "map:x tag:pub ");
        assert_eq!(suggestions[0].caret, suggestions[0].query.len());
    }

    #[test]
    fn test_caret_outside_the_query_or_inside_a_character() {
        assert_eq!(
            suggest("é", Some(1), &known()),
            suggest("é", Some(0), &known())
        );
        assert_eq!(
            suggest("ta", Some(100), &known()),
            suggest("ta", None, &known())
        );
    }

    #[test]
    fn test_any_query_and_caret() {
        let known = known();

        for query in random_text(1000) {
            for caret in 0..=query.len() + 1 {
                for suggestion in suggest(&query, Some(caret), &known) {
                    assert!(suggestion.query.is_char_boundary(suggestion.caret));
                    // A completed value ends its token, and parses back to the value
                    if suggestion.query[..suggestion.caret].ends_with(' ') {
                        let tokens = query::tokenize(&suggestion.query[..suggestion.caret - 1]);
                        let TokenKind::Filter { value, .. } = &tokens.last().unwrap().kind else {
                            panic!("{:?} doesn't end in a filter", suggestion.query);
                        };
                        assert_eq!(*value, suggestion.label);
                    }
                }
            }
        }
    }
}
