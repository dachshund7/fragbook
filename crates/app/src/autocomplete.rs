//! Completion of the search field's word at the caret
//!
//! A word without a field's name completes to the names that contain it, ignoring case, as
//! `name:`. A word with one completes to the values of the field that contain its value, read and
//! folded as the search reads it (see [`typed_term`] and [`fold`]), as `name:value ` with the
//! operator typed kept and the value quoted if it must be (see [`query::quote_value`]). In a
//! field's parentheses, as in `class:(scout OR s`, every word is a value of that field (see
//! [`group_at`]), and completes without the field's name, also quoted where it would be read as
//! syntax there (see [`query::quote_group_value`]); in `player:( … )`, a word begun completes
//! first to the names of the fields about the player that start with it. A player whose SteamID
//! starts with what's typed, in any form the search reads (see [`starts_steam_id`]: `7656…`,
//! `[U:1:104…`, an account number from four digits, `STEAM_0:1:52…`), is offered first, and not
//! again by their name. Either way a
//! player is completed as their SteamID3, which their label shows beside their name, as the
//! player picker picks them: a name finds whoever else had it, and misses the demos where they
//! had another. (The library lists no bots, which have none; one would be completed and labeled
//! by name.)
//!
//! A completion replaces the whole word the caret is in, the part after the caret too. After a
//! value it adds a space, and swallows one space that already followed the word, so that
//! completing in the middle of a search doesn't double it. A `-` or `NOT` before a word stays, and
//! the keywords `AND`, `OR` and `NOT` complete to nothing.

use std::{borrow::Cow, sync::LazyLock};

use fragbook_core::{
    demo::{SortedName, analyzer::weapons},
    library::KnownPlayer,
    search::{
        Class, DemoType, Field, Has, TypedTerm, Word, fold, group_at, kill_name, names,
        starts_steam_id, steam3_text, typed_term, words,
    },
};

use crate::{query, text};

/// The most completions offered, so that a library with thousands of players doesn't list them
/// all
pub const MAX_SUGGESTIONS: usize = 50;

/// What `kill:` offers: its marks, the classes, every weapon's name as the game has it, then
/// every kill icon, each with the name `kill:` looks for (see [`kill_name`]), and once for each
/// such name
static KILL_VALUES: LazyLock<Vec<(&'static str, String)>> = LazyLock::new(|| {
    // Beside the images in `crates/assets`, as `capture_points.json` is
    let icons = include_str!("../../assets/kill_icons.tsv")
        .lines()
        // As the assets' build script reads it
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split('\t').next());
    let mut values: Vec<(&'static str, String)> = Vec::new();
    for value in ["drop", "airshot"]
        .into_iter()
        .chain(Class::ALL.iter().map(|class| class.name()))
        .chain(weapons::names())
        .chain(icons)
    {
        let name = kill_name(value);
        if !values.iter().any(|(_, known)| *known == name) {
            values.push((value, name));
        }
    }
    values
});

/// The values that autocompletion offers for each field. Those of `type:`, `has:`, `class:` and
/// `kill:` are fixed; the others come from the library, and the folders from the settings.
///
/// Each value is kept with its folded form, which completions look in, so that a keystroke folds
/// only what was typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownValues {
    names: Vec<Folded<String>>,
    maps: Vec<Folded<String>>,
    servers: Vec<Folded<String>>,
    clients: Vec<Folded<String>>,
    tags: Vec<Folded<String>>,
    bookmarks: Vec<Folded<String>>,
    folders: Vec<Folded<String>>,
    /// The players seen in the most demos first, with their names folded
    players: Vec<Folded<KnownPlayer>>,
}

/// A known value, and the folded text completions look in
#[derive(Clone, Debug, PartialEq, Eq)]
struct Folded<T> {
    value: T,
    folded: String,
}

impl<T> Folded<T> {
    fn new(value: T, text: impl FnOnce(&T) -> &str) -> Self {
        let folded = fold(text(&value));
        Self { value, folded }
    }
}

/// A value a completion inserts, and the player it names, whose label has their SteamID3
pub(crate) type Offer<'a> = (Cow<'a, str>, Option<&'a KnownPlayer>);

impl KnownValues {
    /// What the library knows, with the labels of the folders. Each list but the players' is
    /// sorted as names are ([`sort_names`]), which decides what completions and pickers list
    /// first, as they list only so many.
    #[must_use]
    pub fn new(known: fragbook_core::library::KnownValues, mut folders: Vec<String>) -> Self {
        let fragbook_core::library::KnownValues {
            mut names,
            mut maps,
            mut servers,
            mut clients,
            mut tags,
            mut bookmarks,
            players,
        } = known;
        for values in [
            &mut names,
            &mut maps,
            &mut servers,
            &mut clients,
            &mut tags,
            &mut bookmarks,
            &mut folders,
        ] {
            sort_names(values);
            values.dedup();
        }

        let folded = |values: Vec<String>| {
            values
                .into_iter()
                .map(|value| Folded::new(value, String::as_str))
                .collect()
        };
        Self {
            names: folded(names),
            maps: folded(maps),
            servers: folded(servers),
            clients: folded(clients),
            tags: folded(tags),
            bookmarks: folded(bookmarks),
            folders: folded(folders),
            players: players
                .into_iter()
                .map(|player| Folded::new(player, |player| player.name.as_str()))
                .collect(),
        }
    }

    /// The values of a field with text values whose folded form contains `wanted`, at most
    /// `limit` of them
    pub(crate) fn matching<'a>(&'a self, name: &str, wanted: &str, limit: usize) -> Vec<Offer<'a>> {
        let plain = |values: &'a [Folded<String>]| {
            values
                .iter()
                .filter(|value| value.folded.contains(wanted))
                .take(limit)
                .map(|value| (Cow::Borrowed(value.value.as_str()), None))
                .collect()
        };
        let fixed = |values: &mut dyn Iterator<Item = &'static str>| {
            values
                .filter(|value| fold(value).contains(wanted))
                .take(limit)
                .map(|value| (Cow::Borrowed(value), None))
                .collect()
        };
        if name.eq_ignore_ascii_case("type") {
            return fixed(&mut DemoType::ALL.iter().map(|demo_type| demo_type.name()));
        }
        if name.eq_ignore_ascii_case("has") {
            return fixed(&mut Has::ALL.iter().map(|has| has.name()));
        }
        let Some(field) = Field::from_name(name) else {
            return Vec::new();
        };
        match field {
            Field::Name => plain(&self.names),
            Field::Map => plain(&self.maps),
            Field::Server => plain(&self.servers),
            Field::Client => plain(&self.clients),
            Field::Tag => plain(&self.tags),
            Field::Bookmark => plain(&self.bookmarks),
            Field::Folder => plain(&self.folders),
            Field::Class => fixed(&mut Class::ALL.iter().map(|class| class.name())),
            // As `kill:` reads them, so that "black rose" finds black_rose
            Field::Kill => {
                let wanted = kill_name(wanted);
                KILL_VALUES
                    .iter()
                    .filter(|(_, name)| name.contains(&wanted))
                    .take(limit)
                    .map(|(value, _)| (Cow::Borrowed(*value), None))
                    .collect()
            }
            // By their SteamID in any form too
            Field::Player => self.players(wanted, limit),
            // Nothing to pick from, as `completes_values` has it
            Field::Recorded | Field::Length | Field::Size | Field::Chat | Field::Count(_) => {
                Vec::new()
            }
        }
    }

    /// The players whose SteamIDs `wanted`, folded, is the start of, in any form (see
    /// [`starts_steam_id`], which ignores case), then the others whose names contain it, at most
    /// `limit` of them in all. A player whose ID matches isn't offered by name too, as the labels
    /// would be the same.
    fn players(&self, wanted: &str, limit: usize) -> Vec<Offer<'_>> {
        let mut by_id = Vec::new();
        let mut by_name = Vec::new();
        // Until the IDs fill the list
        for player in &self.players {
            if by_id.len() >= limit {
                break;
            }
            let offer = (
                Cow::Borrowed(player.value.name.as_str()),
                Some(&player.value),
            );
            if starts_steam_id(wanted, player.value.steam_id) {
                by_id.push(offer);
            } else if by_name.len() < limit && player.folded.contains(wanted) {
                by_name.push(offer);
            }
        }
        let left = limit.saturating_sub(by_id.len());
        by_id.extend(by_name.into_iter().take(left));
        by_id
    }
}

/// What a list of completions or a picker shows of `offer`, and the value it inserts: a player's
/// SteamID3, which the label has beside their name, which their profile and the scoreboard show,
/// as a name finds whoever else had it too, and misses the demos where they had another. A bot
/// has none, and is offered by name.
pub(crate) fn shown((value, player): Offer<'_>) -> (String, Cow<'_, str>) {
    match player.filter(|player| player.steam_id != 0) {
        Some(player) => {
            let id = steam3_text(player.steam_id);
            (format!("{} · {id}", player.name), Cow::Owned(id))
        }
        None => (value.to_string(), value),
    }
}

/// Sorts `values` as the library sorts file and map names ([`SortedName`]: as the search reads
/// them, whatever their capitals, accents and styled letters, with the numbers in them in order),
/// then as they are, so that values the same are side by side
pub(crate) fn sort_names(values: &mut [String]) {
    values.sort_by_cached_key(|value| (SortedName::new(value), value.clone()));
}

/// A completion of the word at the caret
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// What a list of completions shows: a name such as `tag:`, or a value as it's known
    pub label: String,
    /// The search with the completion applied
    pub query: String,
    /// The byte offset in `query` to put the caret at: after the completion
    pub caret: usize,
}

/// Whether a word to complete has been begun at the byte offset `caret` of `query`: the caret is
/// in a word, or at its end, after at least its first character. Between words or at the start
/// of one, nothing has been typed, though [`suggest`] offers what a new word there could be. The
/// keywords `AND`, `OR` and `NOT` complete to nothing, and so does the value of a field with
/// nothing to pick from, as `kills:>=10`, from its name and colon alone: so the completions close
/// as `kills:` is completed, rather than say they found nothing until the term ends.
#[must_use]
pub fn begun(query: &str, caret: usize) -> bool {
    let caret = text::floor_boundary(query, caret);
    let Some(word) = word_at(query, caret).filter(|word| !word.is_keyword) else {
        return false;
    };
    let typed = text::slice(query, word.range.start..caret);
    let field = typed_field(typed);
    group_of(query, word.range.start, field)
        .or(field)
        .is_none_or(completes_values)
}

/// Whether the values of `field` complete to what the library knows or the search reads: not
/// what people said, nor the numbers, dates and sizes, which have nothing to pick from
const fn completes_values(field: Field) -> bool {
    match field {
        Field::Name
        | Field::Map
        | Field::Server
        | Field::Client
        | Field::Player
        | Field::Class
        | Field::Kill
        | Field::Tag
        | Field::Bookmark
        | Field::Folder => true,
        Field::Recorded | Field::Length | Field::Size | Field::Chat | Field::Count(_) => false,
    }
}

/// The field whose term `typed` is, as `class` of `class:sc`
fn typed_field(typed: &str) -> Option<Field> {
    typed_term(typed).and_then(|term| Field::from_name(term.name))
}

/// The field whose parentheses the word from the byte offset `start` of `query` is a value of, as
/// `s` in `class:(scout OR s`; but not in `player:( … )` where the word is a term of `field`, one
/// about the player (see [`typed_field`]), as `player:(x class:sc`
fn group_of(query: &str, start: usize, field: Option<Field>) -> Option<Field> {
    group_at(query, start).filter(|&group| !field.is_some_and(|field| group.admits(field)))
}

/// The word the caret, a byte offset on a character boundary, is in or at the end of, but not at
/// the start of
fn word_at(query: &str, caret: usize) -> Option<Word> {
    words(query)
        .into_iter()
        .find(|word| word.range.start < caret && caret <= word.range.end)
}

/// The completions of the word at the byte offset `caret` of `query`, or of the last word if
/// `caret` is `None`
///
/// Windows completes only the last word, since its text field doesn't say where the caret is.
#[must_use]
pub fn suggest(query: &str, caret: Option<usize>, known: &KnownValues) -> Vec<Suggestion> {
    let caret = text::floor_boundary(query, caret.unwrap_or(query.len()));
    let word = word_at(query, caret);
    let (start, end) = match &word {
        Some(word) if word.is_keyword => return Vec::new(),
        Some(word) => (word.range.start, word.range.end),
        // Between words: a new one at the caret
        None => (caret, caret),
    };

    let typed = text::slice(query, start..caret);
    let before = text::slice(query, 0..start);
    let after = text::slice(query, end..query.len());
    let complete = |completion: &str, after: &str| {
        let new_query = format!("{before}{completion}{after}");
        let caret = before.len() + completion.len();
        (new_query, caret)
    };

    // The field, what's written before its value, and the value as typed so far. In a field's
    // parentheses, a bare value takes the field, so its name isn't written again; but in
    // `player:( … )`, a field about the player is a term of its own, as `player:(x class:sc`.
    let group = group_of(query, start, typed_field(typed));
    let (name, written, operator, value) = if let Some(field) = group {
        let name = field.name();
        let Some(TypedTerm {
            operator, value, ..
        }) = typed_term(&format!("{name}:{typed}"))
        else {
            return Vec::new();
        };
        (name, String::new(), operator, value)
    } else {
        let Some(TypedTerm {
            name,
            operator,
            value,
        }) = typed_term(typed)
        else {
            return complete_name(typed, names(), |label| complete(label, after));
        };
        if !names().any(|known_name| known_name.eq_ignore_ascii_case(name)) {
            return Vec::new();
        }
        (name, format!("{name}:"), operator, value)
    };

    // In `player:( … )`, a word begun may also be the name of a field about the player, as
    // `player:(x cla` on its way to `class:`. Those names go first, as they're few, and only
    // the ones it starts, so that a player's name isn't crowded out by every name it's part of.
    let fields = match group {
        Some(group) if !typed.is_empty() => {
            let start = typed.to_ascii_lowercase();
            let admitted = Field::ALL
                .into_iter()
                .filter(|&field| group.admits(field))
                .map(Field::name)
                .filter(|name| name.starts_with(&start));
            complete_name(typed, admitted, |label| complete(label, after))
        }
        _ => Vec::new(),
    };

    let wanted = fold(&value);
    // One space follows the completion. Another one would make an empty word.
    let after = after.strip_prefix(' ').unwrap_or(after);

    // A player by their SteamID3, as the player picker picks them
    let values = known.matching(name, &wanted, MAX_SUGGESTIONS);
    let values = values.into_iter().map(|offer| {
        let (label, inserted) = shown(offer);
        // Without a name or an operator before it, a value starts a term
        let quoted = if group.is_some() && operator.is_empty() {
            query::quote_group_value(&inserted)
        } else {
            query::quote_value(&inserted)
        };
        let completion = format!("{written}{operator}{quoted} ");
        let (query, caret) = complete(&completion, after);
        Suggestion {
            label,
            query,
            caret,
        }
    });
    fields
        .into_iter()
        .chain(values)
        .take(MAX_SUGGESTIONS)
        .collect()
}

/// The names of `names` that contain `typed`, a name being typed, as `name:`, each completed by
/// `complete`, which returns the new search and caret; nothing if it isn't letters only
fn complete_name<'a>(
    typed: &str,
    names: impl Iterator<Item = &'a str>,
    complete: impl Fn(&str) -> (String, usize),
) -> Vec<Suggestion> {
    if !typed.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let typed = typed.to_ascii_lowercase();
    names
        .filter(|name| name.contains(&typed))
        .map(|name| {
            let label = format!("{name}:");
            let (query, caret) = complete(&label);
            Suggestion {
                label,
                query,
                caret,
            }
        })
        .collect()
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a test that indexes wrongly fails")]
mod tests {
    use fragbook_core::{
        library::{self, KnownPlayer},
        search::Field,
    };

    use super::{KnownValues, MAX_SUGGESTIONS, Suggestion, begun, suggest};
    use crate::{tests::random_text, text};

    /// Whatever lines `kill_icons.tsv` gains, as a blank one
    #[test]
    fn test_no_kill_value_is_empty() {
        assert!(
            super::KILL_VALUES
                .iter()
                .all(|(value, name)| !value.is_empty() && !name.is_empty())
        );
    }

    fn known() -> KnownValues {
        KnownValues::new(
            library::KnownValues {
                names: vec!["2026-10-10_21-57-24".into()],
                maps: vec![
                    "pl_upward".into(),
                    "pl_badwater".into(),
                    "koth_product".into(),
                ],
                tags: vec!["pub".into(), "good game".into()],
                bookmarks: vec!["uber drop".into()],
                players: vec![
                    KnownPlayer {
                        name: "Sherlock".into(),
                        steam_id: 76_561_197_970_669_109,
                    },
                    KnownPlayer {
                        name: "5\"9".into(),
                        steam_id: 76_561_197_960_278_073,
                    },
                ],
                ..library::KnownValues::default()
            },
            vec!["Demos".into()],
        )
    }

    fn labels(query: &str, caret: Option<usize>) -> Vec<String> {
        suggest(query, caret, &known())
            .into_iter()
            .map(|suggestion| suggestion.label)
            .collect()
    }

    #[test]
    fn test_names() {
        assert_eq!(labels("pla", None), ["player:"]);
        assert_eq!(labels("PLA", None), ["player:"]);
        assert_eq!(labels("as", None), ["class:", "assists:", "has:"]);
        // Every name for a word not begun: the fields, has and type
        let every = Field::ALL.len() + 2;
        assert_eq!(labels("", None).len(), every);
        assert_eq!(labels("map:x ", None).len(), every);
        // After a minus or NOT, which stay
        let suggestions = suggest("-ma", None, &known());
        assert_eq!(suggestions[0].query, "-map:");
        let suggestions = suggest("NOT ma", None, &known());
        assert_eq!(suggestions[0].query, "NOT map:");
        // Not a keyword, nor what can't be a name
        assert_eq!(labels("OR", None), Vec::<String>::new());
        assert_eq!(labels("5\"9", None), Vec::<String>::new());
    }

    #[test]
    fn test_begun() {
        // Nothing typed: an empty search, between words, or at the start of one
        assert!(!begun("", 0));
        assert!(!begun("map:x ", 6));
        assert!(!begun("map:x pla", 6));
        assert!(!begun("a  b", 2));
        // In a word, or at its end, its field's name and an operator included
        assert!(begun("pla", 3));
        assert!(begun("pla", 1));
        assert!(begun("map:", 4));
        assert!(begun("map:x pla", 5));
        assert!(begun("map:x pla", 9));
        assert!(begun("tag:!=", 6));
        assert!(begun("-ma", 3));
        // A keyword completes to nothing
        assert!(!begun("a OR", 4));
        assert!(!begun("NOT", 2));
        // A caret past the end is at the end; one inside a character, before it
        assert!(begun("pla", 99));
        assert!(!begun("é", 1));
        assert!(begun("é", 2));
    }

    #[test]
    fn test_nothing_begun_where_nothing_completes() {
        // The value of a field with nothing to pick from, from its name and colon alone
        assert!(!begun("kills:", 6));
        assert!(!begun("kills:>=", 8));
        assert!(!begun("kills:10", 8));
        assert!(!begun("-kills:10", 9));
        assert!(!begun("map:x chat:gg", 13));
        assert!(!begun("recorded:-30d", 13));
        // In its parentheses, and as a term about a player
        assert!(!begun("kills:(1 OR 2", 13));
        assert!(!begun("player:(x kills:1", 17));
        // But not its name typed so far, nor a word the caret has only the start of
        assert!(begun("kills", 5));
        assert!(begun("kills:10", 3));
        assert!(begun("player:(x kil", 13));
        // The flags have values of their own
        assert!(begun("has:", 4));
        assert!(begun("type:", 5));
    }

    /// A field's name and colon is a word begun only where its values are offered, with a value
    /// of each kind known
    #[test]
    fn test_begun_where_values_complete() {
        let every = KnownValues::new(
            library::KnownValues {
                names: vec!["a".into()],
                maps: vec!["a".into()],
                servers: vec!["a".into()],
                clients: vec!["a".into()],
                tags: vec!["a".into()],
                bookmarks: vec!["a".into()],
                players: vec![KnownPlayer {
                    name: "a".into(),
                    steam_id: 76_561_197_970_669_109,
                }],
            },
            vec!["a".into()],
        );
        for field in Field::ALL {
            let query = format!("{}:", field.name());
            assert_eq!(
                begun(&query, query.len()),
                !suggest(&query, None, &every).is_empty(),
                "{query}"
            );
        }
    }

    #[test]
    fn test_kills() {
        // The marks and classes, then the weapons, then the kill icons
        assert_eq!(labels("kill:dro", None)[0], "drop");
        assert_eq!(labels("kill:medi", None)[0], "medic");
        // Not what can't kill
        assert!(!labels("kill:medi", None).contains(&"Medi Gun".to_owned()));
        // As kill: reads them, and the icon of the same name not again
        assert_eq!(labels("kill:\"black rose", None), ["Black Rose"]);
        assert_eq!(labels("kill:black_ro", None), ["Black Rose"]);
        assert!(labels("kill:backst", None).contains(&"backstab".to_owned()));
        assert_eq!(labels("kill:festive kn", None), Vec::<String>::new());
        assert_eq!(labels("kill:\"festive kn", None), ["Festive Knife"]);
        // In its parentheses too
        assert!(labels("kill:(backstab med", None).contains(&"medic".to_owned()));
    }

    #[test]
    fn test_fields_in_player_parentheses() {
        // A field about the player is its own term there
        assert_eq!(labels("player:(x class:sc", None), ["scout"]);
        assert!(labels("player:(hassium kill:backst", None).contains(&"backstab".to_owned()));
        let suggestions = suggest("player:(x class:sc", None, &known());
        assert_eq!(suggestions[0].query, "player:(x class:scout ");
        // A bare value is a player's name, as before
        assert_eq!(labels("player:(sher", None), labels("player:sher", None));
        // Or the name of a field about the player, which goes first, by its start
        assert_eq!(labels("player:(x cla", None), ["class:"]);
        let suggestions = suggest("player:(x cla", None, &known());
        assert_eq!(suggestions[0].query, "player:(x class:");
        assert_eq!(suggestions[0].caret, "player:(x class:".len());
        let players = labels("player:s", None);
        assert_eq!(players.len(), 1);
        assert_eq!(
            labels("player:(x s", None),
            [vec!["streak:".to_owned()], players].concat()
        );
        assert_eq!(labels("player:(x KILL", None), ["kill:", "kills:"]);
        // But not the demo's fields, nor any name before a word is begun
        assert_eq!(labels("player:(x ma", None), Vec::<String>::new());
        assert!(!labels("player:(", None).contains(&"class:".to_owned()));
    }

    #[test]
    fn test_values() {
        assert_eq!(labels("map:pl", None), ["pl_badwater", "pl_upward"]);
        assert_eq!(labels("MAP:PL_U", None), ["pl_upward"]);
        assert_eq!(labels("type:", None), ["pov", "stv"]);
        assert_eq!(labels("has:ta", None), ["tags"]);
        assert_eq!(labels("has:s", None), ["tags", "bookmarks"]);
        // A flag has no operators, so "=t" is no flag's name
        assert_eq!(labels("has:=t", None), Vec::<String>::new());
        assert_eq!(labels("class:med", None), ["medic"]);
        assert_eq!(labels("folder:", None), ["Demos"]);
        assert_eq!(labels("tag:\"good", None), ["good game"]);
        // The bookmarks' text, not the tags'
        assert_eq!(labels("bookmark:", None), ["uber drop"]);
        assert_eq!(labels("recorded:2", None), Vec::<String>::new());
        assert_eq!(labels("nope:x", None), Vec::<String>::new());
    }

    #[test]
    fn test_players() {
        assert_eq!(labels("player:sher", None), ["Sherlock · [U:1:10403381]"]);
        // What's inserted is their SteamID3, as their label has it: their name would find
        // whoever else had it, and miss the demos where they had another
        let suggestions = suggest("player:sher", None, &known());
        assert_eq!(suggestions[0].query, "player:[U:1:10403381] ");
        let suggestions = suggest("player:(watson OR sher", None, &known());
        assert_eq!(suggestions[0].query, "player:(watson OR [U:1:10403381] ");
        // By the start of their SteamID too
        let suggestions = suggest("player:7656119797", None, &known());
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].query, "player:[U:1:10403381] ");
        // By the start of their SteamID in the other forms, which are inserted as SteamID3
        for typed in [
            "player:[U:1:104",
            "player:u:1:10403381",
            "player:1040",
            "player:STEAM_0:1:52",
            "player:=[U:1:104",
        ] {
            let suggestions = suggest(typed, None, &known());
            assert_eq!(suggestions.len(), 1, "{typed}");
            assert!(
                suggestions[0].query.ends_with("[U:1:10403381] "),
                "{typed}: {:?}",
                suggestions[0].query
            );
        }
        // Digits in a name too, after the IDs, but not the SteamID3 every label has
        assert_eq!(labels("player:5", None), ["5\"9 · [U:1:12345]"]);
        assert_eq!(labels("player:1", None), Vec::<String>::new());

        // A bot has no SteamID, and is completed by name, quoted where it must be
        let known = KnownValues::new(
            library::KnownValues {
                players: vec![KnownPlayer {
                    name: "BOT \"Pyro\"".into(),
                    steam_id: 0,
                }],
                ..library::KnownValues::default()
            },
            Vec::new(),
        );
        let suggestions = suggest("player:bot", None, &known);
        assert_eq!(suggestions[0].label, "BOT \"Pyro\"");
        assert_eq!(suggestions[0].query, "player:\"BOT \\\"Pyro\\\"\" ");
    }

    /// Values are offered as the library sorts names, with the numbers in them in order, which
    /// decides which are offered at all, as only so many are
    #[test]
    fn test_values_are_sorted_as_names() {
        let known = KnownValues::new(
            library::KnownValues {
                maps: ["koth_product_rc10", "Koth_Product_rc8", "koth_product_rc8"]
                    .into_iter()
                    .chain(["koth_product_rc9", "koth_product_rc8", "kóth_product_rc11"])
                    .map(str::to_owned)
                    .collect(),
                tags: vec!["frag 10".into(), "Frag 2".into()],
                ..library::KnownValues::default()
            },
            Vec::new(),
        );
        let offered = |name: &str, limit: usize| -> Vec<String> {
            known
                .matching(name, "", limit)
                .into_iter()
                .map(|(value, _player)| value.into_owned())
                .collect()
        };

        // Each once, capitals and accents aside, the same text written two ways side by side
        assert_eq!(
            offered("map", 10),
            [
                "Koth_Product_rc8",
                "koth_product_rc8",
                "koth_product_rc9",
                "koth_product_rc10",
                "kóth_product_rc11",
            ]
        );
        assert_eq!(offered("map", 2), ["Koth_Product_rc8", "koth_product_rc8"]);
        assert_eq!(offered("tag", 10), ["Frag 2", "frag 10"]);
    }

    #[test]
    fn test_in_a_fields_parentheses() {
        assert_eq!(labels("class:(med", None), ["medic"]);
        assert_eq!(labels("type:pov tag:(", None), ["good game", "pub"]);
        assert_eq!(labels("map:((pl", None), ["pl_badwater", "pl_upward"]);
        // Without the field's name, which would be an error there
        let suggestion = &suggest("map:(x OR pl_u", None, &known())[0];
        assert_eq!(suggestion.query, "map:(x OR pl_upward ");
        let suggestion = &suggest("class:(med OR x)", Some(10), &known())[0];
        assert_eq!(suggestion.query, "class:(medic OR x)");
        assert_eq!(suggestion.caret, 13);
        // Once they're closed, a name again
        assert_eq!(labels("map:(x) pla", None), ["player:"]);

        // Quoted where a value without the field's name would be read as syntax
        let known = KnownValues::new(
            library::KnownValues {
                tags: vec!["OR".into(), "-x".into(), "map:x".into()],
                ..library::KnownValues::default()
            },
            Vec::new(),
        );
        let queries = |query| -> Vec<String> {
            suggest(query, None, &known)
                .into_iter()
                .map(|suggestion| suggestion.query)
                .collect()
        };
        assert_eq!(
            queries("tag:("),
            ["tag:(\"-x\" ", "tag:(\"map:x\" ", "tag:(\"OR\" "]
        );
        // After an operator, or the field's name, it's a value as it is
        assert_eq!(queries("tag:(=-"), ["tag:(=-x "]);
        assert_eq!(queries("tag:-"), ["tag:-x "]);
    }

    #[test]
    fn test_a_player_is_offered_once() {
        let known = KnownValues::new(
            library::KnownValues {
                players: vec![KnownPlayer {
                    name: "7656".into(),
                    steam_id: 76_561_198_000_000_000,
                }],
                ..library::KnownValues::default()
            },
            Vec::new(),
        );
        // By their SteamID, which their name starts like
        let suggestions = suggest("player:7656", None, &known);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].query, "player:[U:1:39734272] ");
    }

    #[test]
    fn test_players_by_id_go_before_those_by_name() {
        let known = |by_id: u64| {
            let players = (0..by_id)
                .map(|n| KnownPlayer {
                    name: format!("player {n}"),
                    steam_id: 76_561_198_000_000_000 + n,
                })
                // A bot, which has no SteamID to match
                .chain([KnownPlayer {
                    name: "7656 fan".into(),
                    steam_id: 0,
                }]);
            KnownValues::new(
                library::KnownValues {
                    // The name first, which the IDs still go before
                    players: players.rev().collect(),
                    ..library::KnownValues::default()
                },
                Vec::new(),
            )
        };
        let queries = |known: &KnownValues| -> Vec<String> {
            suggest("player:7656", None, known)
                .into_iter()
                .map(|suggestion| suggestion.query)
                .collect()
        };

        assert_eq!(
            queries(&known(2)),
            [
                "player:[U:1:39734273] ",
                "player:[U:1:39734272] ",
                "player:\"7656 fan\" ",
            ]
        );
        // The IDs fill the list
        let all = queries(&known(60));
        assert_eq!(all.len(), MAX_SUGGESTIONS);
        assert!(
            all.iter()
                .all(|query| query.starts_with("player:[U:1:3973"))
        );
    }

    #[test]
    fn test_values_fold_as_the_search_does() {
        let known = KnownValues::new(
            library::KnownValues {
                maps: vec!["Bädwater".into()],
                ..library::KnownValues::default()
            },
            Vec::new(),
        );
        let labels = |query| -> Vec<String> {
            suggest(query, None, &known)
                .into_iter()
                .map(|suggestion| suggestion.label)
                .collect()
        };
        assert_eq!(labels("map:badw"), ["Bädwater"]);
        assert_eq!(labels("map:BÄD"), ["Bädwater"]);
    }

    #[test]
    fn test_apply() {
        assert_eq!(
            suggest("map:up", None, &known()),
            [Suggestion {
                label: "pl_upward".into(),
                query: "map:pl_upward ".into(),
                caret: 14,
            }]
        );
        // The operator stays
        assert_eq!(
            suggest("map:=up", None, &known())[0].query,
            "map:=pl_upward "
        );
        // In the middle, the whole word goes, and one space after it
        let suggestion = &suggest("tag:pu map:x", Some(6), &known())[0];
        assert_eq!(suggestion.query, "tag:pub map:x");
        assert_eq!(suggestion.caret, 8);
        let suggestion = &suggest("pla map:x", Some(2), &known())[0];
        assert_eq!(suggestion.query, "player: map:x");
        assert_eq!(suggestion.caret, 7);
        // Inside parentheses
        let suggestion = &suggest("(ma)", Some(3), &known())[0];
        assert_eq!(suggestion.query, "(map:)");
    }

    #[test]
    fn test_at_most_this_many() {
        let players = (0..200)
            .map(|n| KnownPlayer {
                name: format!("player {n}"),
                steam_id: 76_561_197_960_265_728 + n,
            })
            .collect();
        let known = KnownValues::new(
            library::KnownValues {
                players,
                ..library::KnownValues::default()
            },
            Vec::new(),
        );
        assert_eq!(suggest("player:", None, &known).len(), MAX_SUGGESTIONS);
    }

    #[test]
    fn test_any_query_and_caret() {
        let known = known();
        for query in random_text(1000) {
            for caret in 0..=query.len() + 1 {
                let _ = begun(&query, caret);
                for suggestion in suggest(&query, Some(caret), &known) {
                    assert!(
                        suggestion.query.is_char_boundary(suggestion.caret),
                        "{query:?} at {caret}: {suggestion:?}"
                    );
                    // The caret is just after the completion
                    let _ = text::slice(&suggestion.query, 0..suggestion.caret);
                }
            }
        }
    }
}
