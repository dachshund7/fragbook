//! The library's pickers beside its search field: a map or a player picked from a list, as a term
//! of the search
//!
//! A pick writes its term into the search's text, rather than keeping a filter of its own, so
//! that the search stays the one thing that says what the list shows, and shows how to type it.
//! The term goes in place of the terms of its field that the search has joined by AND to the rest,
//! and the rest means what it did (see [`with_term`]). Any takes them all out, and picking what's
//! picked takes out only that, so that of two players the search names, the other stays.
//!
//! - A map is picked by its name, whole: `map:=cp_process_f5`, as `map:cp_process` would find
//!   `cp_process_final` too.
//! - A player is picked by their SteamID3, `player:=[U:1:22202]`, which the list shows beside
//!   their name: a name can be another player's too, and change. (The library lists no bots, which
//!   have none; one would be picked by name.)
//!
//! A pick is marked, and taken out by picking it again, where the search has a term that finds
//! what it finds, however it's written: `player:[U:1:22202]`, as the search field completes a
//! player, is the picker's `player:=[U:1:22202]`. A button shows as picking while the search has a
//! term of its field that a pick would replace.

use fragbook_core::search::{Field, field_terms, fold, same_terms, with_term, without_term};

use crate::{
    autocomplete::{KnownValues, MAX_SUGGESTIONS, shown},
    query::quote_value,
};

/// A picker beside the search field
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Picker {
    Map,
    Player,
}

impl Picker {
    pub const ALL: [Self; 2] = [Self::Map, Self::Player];

    /// Its index in [`Self::ALL`]
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The field it picks a term of
    #[must_use]
    pub const fn field(self) -> Field {
        match self {
            Self::Map => Field::Map,
            Self::Player => Field::Player,
        }
    }

    /// What its button's tooltip, and its list's search, call it
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Map => "Maps",
            Self::Player => "Players",
        }
    }

    /// The first row of its list, which takes its term out
    #[must_use]
    pub const fn any(self) -> &'static str {
        match self {
            Self::Map => "Any Map",
            Self::Player => "Any Player",
        }
    }
}

/// A row of a picker's list
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub label: String,
    /// The term that picks it
    pub term: String,
    /// Whether the search has it already, which picking it again takes out
    pub picked: bool,
}

/// What `picker` offers of the values the library knows whose folded form has `typed`, at most
/// [`MAX_SUGGESTIONS`], with those the search `query` picked marked
#[must_use]
pub fn offers(picker: Picker, known: &KnownValues, typed: &str, query: &str) -> Vec<Offer> {
    let terms = picked_terms(picker, query);
    let name = picker.field().name();
    known
        .matching(name, &fold(typed), MAX_SUGGESTIONS)
        .into_iter()
        .map(|offer| {
            let (label, value) = shown(offer);
            let term = format!("{name}:={}", quote_value(&value));
            let has_it = terms.iter().any(|had| same_terms(had, &term));
            Offer {
                label,
                term,
                picked: has_it,
            }
        })
        .collect()
}

/// The terms of the search `query` that `picker` would replace
fn picked_terms(picker: Picker, query: &str) -> Vec<&str> {
    field_terms(query, picker.field())
        .into_iter()
        .filter_map(|span| query.get(span))
        .collect()
}

/// Whether the search `query` has a term that `picker` would replace, which its button shows
#[must_use]
pub fn is_picking(picker: Picker, query: &str) -> bool {
    !field_terms(query, picker.field()).is_empty()
}

/// The search `query` once `term` is picked with `picker`, or Any if `term` is `None`. A term the
/// search has already is taken out, leaving the field's others.
#[must_use]
pub fn pick(picker: Picker, query: &str, term: Option<&str>) -> String {
    term.and_then(|term| without_term(query, picker.field(), term))
        .unwrap_or_else(|| with_term(query, picker.field(), term))
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a test that indexes wrongly fails")]
mod tests {
    use fragbook_core::library::{self, KnownPlayer};

    use super::{Offer, Picker, is_picking, offers, pick};
    use crate::autocomplete::KnownValues;

    fn known() -> KnownValues {
        KnownValues::new(
            library::KnownValues {
                maps: vec![
                    "cp_process_final".into(),
                    "cp_process_f12".into(),
                    "koth_product".into(),
                ],
                players: vec![
                    KnownPlayer {
                        name: "Sherlock".into(),
                        steam_id: 76_561_197_970_669_109,
                    },
                    KnownPlayer {
                        name: "BOT Gentlemanne".into(),
                        steam_id: 0,
                    },
                ],
                ..library::KnownValues::default()
            },
            Vec::new(),
        )
    }

    #[test]
    fn test_maps_are_picked_whole() {
        let offers = offers(Picker::Map, &known(), "PROC", "");
        assert_eq!(
            offers,
            [
                Offer {
                    label: "cp_process_f12".into(),
                    term: "map:=cp_process_f12".into(),
                    picked: false,
                },
                Offer {
                    label: "cp_process_final".into(),
                    term: "map:=cp_process_final".into(),
                    picked: false,
                },
            ]
        );
    }

    #[test]
    fn test_players_are_found_by_steam_id() {
        for typed in [
            "[U:1:104",
            "U:1:10403381",
            "1040",
            "steam_0:1:52",
            "765611979706",
        ] {
            let offers = offers(Picker::Player, &known(), typed, "");
            assert_eq!(offers.len(), 1, "{typed}");
            assert_eq!(offers[0].term, "player:=[U:1:10403381]", "{typed}");
        }
    }

    #[test]
    fn test_a_completed_player_is_picked() {
        // As the search field completes them
        let query = "player:[U:1:10403381] x";
        assert!(offers(Picker::Player, &known(), "", query)[0].picked);
        assert_eq!(
            pick(Picker::Player, query, Some("player:=[U:1:10403381]")),
            "x"
        );
    }

    #[test]
    fn test_picking_one_of_two_again_leaves_the_other() {
        // Two players completed in the search field, both marked
        let query = "player:[U:1:1] player:[U:1:2] x";
        assert_eq!(
            pick(Picker::Player, query, Some("player:=[U:1:1]")),
            "player:[U:1:2] x"
        );
        assert_eq!(
            pick(Picker::Player, query, Some("player:=[U:1:2]")),
            "player:[U:1:1] x"
        );
        // Another replaces both, and Any takes both out
        assert_eq!(
            pick(Picker::Player, query, Some("player:=[U:1:3]")),
            "player:=[U:1:3] x"
        );
        assert_eq!(pick(Picker::Player, query, None), "x");
        // Maps too
        assert_eq!(pick(Picker::Map, "map:=a map:=b", Some("map:=a")), "map:=b");
    }

    #[test]
    fn test_players_are_picked_by_steam_id() {
        let offers = offers(Picker::Player, &known(), "", "");
        assert_eq!(offers[0].label, "Sherlock · [U:1:10403381]");
        assert_eq!(offers[0].term, "player:=[U:1:10403381]");
        // A bot, by name
        assert_eq!(offers[1].label, "BOT Gentlemanne");
        assert_eq!(offers[1].term, "player:=\"BOT Gentlemanne\"");
    }

    #[test]
    fn test_a_pick_replaces_and_picking_it_again_takes_it_out() {
        let query = pick(Picker::Map, "upward", Some("map:=koth_product"));
        assert_eq!(query, "map:=koth_product upward");
        assert!(is_picking(Picker::Map, &query));
        assert!(!is_picking(Picker::Player, &query));
        let marked: Vec<bool> = offers(Picker::Map, &known(), "", &query)
            .into_iter()
            .map(|offer| offer.picked)
            .collect();
        assert_eq!(marked, [false, false, true]);

        // Another replaces it
        let query = pick(Picker::Map, &query, Some("map:=cp_process_final"));
        assert_eq!(query, "map:=cp_process_final upward");
        // Again, or Any, takes it out
        assert_eq!(
            pick(Picker::Map, &query, Some("map:=cp_process_final")),
            "upward"
        );
        assert_eq!(pick(Picker::Map, &query, None), "upward");
        // As it would be typed too, by any name's case, or written otherwise
        assert_eq!(
            pick(Picker::Map, "MAP:=koth_product", Some("map:=koth_product")),
            ""
        );
        assert_eq!(
            pick(Picker::Map, "map:==koth_product", Some("map:=koth_product")),
            ""
        );
        // A term typed otherwise is replaced, not marked
        assert!(!offers(Picker::Map, &known(), "", "map:koth")[2].picked);
        assert_eq!(
            pick(Picker::Map, "map:koth", Some("map:=koth_product")),
            "map:=koth_product"
        );
    }
}
