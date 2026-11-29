//! The details view's timeline: which highlights it shows
//!
//! Highlights are shown by category, then for the chosen players, then those that have every word
//! of the search, and, while the page shows what the library's search found in the demo, only
//! those (see `fragbook_core::library::found_highlights`). A highlight that involves no player,
//! such as a round's end, passes the player filter.
//!
//! The search looks in what each highlight's row says ([`SearchText`]): its players' names, a
//! chat message, a capture point's name, as `describe` writes them, and for a kill, whose row
//! shows its weapon as an icon, the names `kill:` finds it by and its victim's class. A word is
//! found within them as the library finds a value, folded (`fold`), and in a kill's names as
//! `kill:` reads its values (`kill_name`), so that `black_rose` finds the Black Rose and a player
//! named `x_y` is found too. Words are only words: the library's fields and operators mean nothing
//! here.

use std::collections::HashMap;

use fragbook_core::{
    demo::analyzer::{
        GameSummary, Highlight, HighlightEvent, HighlightPlayerSnapshot, PlayerSummary, UserId,
    },
    library::kill_names,
    search::{Class, fold, kill_name},
};

use crate::{TriState, describe::describe};

/// A kind of highlight that the timeline can hide
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Killfeed,
    Killstreaks,
    Captures,
    Chat,
    /// Joins, leaves and team changes
    Connections,
    /// Rounds, server messages and pauses
    Rounds,
    Airshots,
    Ubers,
}

impl Category {
    /// Every category, in the order of the timeline's toggles
    pub const ALL: [Self; 8] = [
        Self::Killfeed,
        Self::Killstreaks,
        Self::Captures,
        Self::Chat,
        Self::Connections,
        Self::Rounds,
        Self::Airshots,
        Self::Ubers,
    ];

    /// The label of the category's toggle
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Killfeed => "Killfeed",
            Self::Killstreaks => "Killstreaks",
            Self::Captures => "Captures",
            Self::Chat => "Chat",
            Self::Connections => "Player joins",
            Self::Rounds => "Rounds and pauses",
            Self::Airshots => "Airshots",
            Self::Ubers => "Ubers",
        }
    }

    /// The category of `highlight`
    #[must_use]
    pub const fn of(highlight: &Highlight) -> Self {
        match highlight {
            Highlight::Kill { .. } => Self::Killfeed,
            Highlight::KillStreak { .. } | Highlight::KillStreakEnded { .. } => Self::Killstreaks,
            Highlight::ChatMessage { .. } => Self::Chat,
            Highlight::Airshot { .. } | Highlight::CrossbowAirshot { .. } => Self::Airshots,
            Highlight::Uber { .. } => Self::Ubers,
            Highlight::PointCaptured { .. } => Self::Captures,
            Highlight::PlayerConnected { .. }
            | Highlight::PlayerDisconnected { .. }
            | Highlight::PlayerTeamChange { .. }
            | Highlight::NameChange { .. } => Self::Connections,
            Highlight::Message { .. }
            | Highlight::RoundStalemate { .. }
            | Highlight::SuddenDeath { .. }
            | Highlight::RoundStart { .. }
            | Highlight::RoundWin { .. }
            | Highlight::Pause { .. } => Self::Rounds,
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// The players a highlight names
#[must_use]
pub fn involved_players(highlight: &Highlight) -> Vec<&HighlightPlayerSnapshot> {
    match highlight {
        Highlight::Kill {
            killer,
            assister,
            victim,
            ..
        } => [Some(killer), assister.as_ref(), Some(victim)]
            .into_iter()
            .flatten()
            .collect(),
        Highlight::KillStreak { player, .. }
        | Highlight::PlayerConnected { player }
        | Highlight::PlayerDisconnected { player, .. }
        | Highlight::PlayerTeamChange { player, .. }
        | Highlight::NameChange { player, .. } => vec![player],
        Highlight::KillStreakEnded { killer, victim, .. } => vec![killer, victim],
        Highlight::ChatMessage { sender, .. } => vec![sender],
        Highlight::Airshot { attacker, victim } => vec![attacker, victim],
        Highlight::CrossbowAirshot { healer, target } => vec![healer, target],
        Highlight::PointCaptured { cappers, .. } => cappers.iter().collect(),
        Highlight::Uber { medic, target, .. } => [Some(medic), target.as_ref()]
            .into_iter()
            .flatten()
            .collect(),
        // Listed rather than matched with `_`, so that a new kind must say whether it names
        // players
        Highlight::Message { .. }
        | Highlight::RoundStalemate { .. }
        | Highlight::SuddenDeath { .. }
        | Highlight::RoundStart { .. }
        | Highlight::RoundWin { .. }
        | Highlight::Pause { .. } => Vec::new(),
    }
}

/// What the timeline shows
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineFilter {
    /// By [`Category::index`]
    visible: [bool; Category::ALL.len()],
    /// The players whose highlights to show, or all if empty
    pub players: Vec<UserId>,
    /// The words that shown highlights have, in what they say (see [`SearchText`])
    pub text: String,
    /// Whether to show only the highlights the library's search found. Applies only while it found
    /// some.
    pub found_only: bool,
}

impl Default for TimelineFilter {
    /// Everything
    fn default() -> Self {
        Self {
            visible: [true; Category::ALL.len()],
            players: Vec::new(),
            text: String::new(),
            found_only: false,
        }
    }
}

impl TimelineFilter {
    #[must_use]
    pub fn is_visible(&self, category: Category) -> bool {
        self.visible
            .get(category.index())
            .copied()
            .unwrap_or_default()
    }

    pub fn set_visible(&mut self, category: Category, visible: bool) {
        if let Some(value) = self.visible.get_mut(category.index()) {
            *value = visible;
        }
    }

    /// The state of the "All" toggle: on if every category is shown, mixed if some are
    #[must_use]
    pub fn all(&self) -> TriState {
        TriState::of(self.visible.iter().copied())
    }

    /// What clicking "All" does: shows every category, unless they all are, then hides them
    pub fn toggle_all(&mut self) {
        let visible = self.all() != TriState::On;
        self.visible = [visible; Category::ALL.len()];
    }

    /// Whether it shows everything it can: every category, for every player, without words. What
    /// the library's search found isn't counted, which [`Self::reset`] leaves.
    #[must_use]
    pub fn is_reset(&self) -> bool {
        self.all() == TriState::On && self.players.is_empty() && words(&self.text).is_empty()
    }

    /// Shows every category, for every player, without words, but only what the library's search
    /// found while it did
    pub fn reset(&mut self) {
        *self = Self {
            found_only: self.found_only,
            ..Self::default()
        };
    }

    /// The indices of the highlights of `summary` that pass the filter, in order, of which the
    /// library's search found those at `found`, which are in order. `texts` are what the
    /// highlights say, by index ([`search_texts`]).
    #[must_use]
    pub fn apply(
        &self,
        summary: &GameSummary,
        found: &[usize],
        texts: &[SearchText],
    ) -> Vec<usize> {
        let words = words(&self.text);
        let found_only = self.found_only && !found.is_empty();

        summary
            .highlights
            .iter()
            .enumerate()
            .filter(|(index, HighlightEvent { event, .. })| {
                (!found_only || found.binary_search(index).is_ok())
                    && self.is_visible(Category::of(event))
                    && self.includes_players(event, &summary.aliases)
                    && (words.is_empty()
                        || texts
                            .get(*index)
                            .is_some_and(|text| words.iter().all(|word| text.has(word))))
            })
            .map(|(index, _highlight)| index)
            .collect()
    }

    fn includes_players(&self, highlight: &Highlight, aliases: &HashMap<UserId, UserId>) -> bool {
        if self.players.is_empty() {
            return true;
        }

        let involved = involved_players(highlight);
        involved.is_empty()
            || self.players.iter().any(|&player| {
                involved
                    .iter()
                    .any(|snapshot| is_same_player(player, snapshot, aliases))
            })
    }
}

/// Whether `snapshot` is of the player with the user ID `user_id`, possibly under the ID they had
/// before they reconnected
pub(crate) fn is_same_player(
    user_id: UserId,
    snapshot: &HighlightPlayerSnapshot,
    aliases: &HashMap<UserId, UserId>,
) -> bool {
    snapshot.user_id == user_id || aliases.get(&snapshot.user_id) == Some(&user_id)
}

/// The user ID the parse's players have for the player who had `user_id`: another for one who
/// reconnected since, as their highlights before keep the ID they had then
pub(crate) fn player_of(user_id: UserId, aliases: &HashMap<UserId, UserId>) -> UserId {
    aliases.get(&user_id).copied().unwrap_or(user_id)
}

/// What the timeline's search looks in for a highlight (see the module's docs)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchText {
    /// What its row says, folded
    text: String,
    /// For a kill, the names `kill:` finds it by, then its victim's class and the short names for
    /// it (`engie`), if known
    kill_names: Vec<String>,
}

impl SearchText {
    #[must_use]
    pub fn of(highlight: &Highlight) -> Self {
        let mut kill_names = kill_names(highlight);
        if let Highlight::Kill { victim_class, .. } = highlight
            && let Some(class) = Class::ALL
                .into_iter()
                .find(|class| class.index() + 1 == usize::from(*victim_class))
        {
            kill_names.push(class.name().to_owned());
            kill_names.extend(class.aliases().iter().map(|&alias| alias.to_owned()));
        }
        Self {
            text: fold(&describe(highlight).text()),
            kill_names,
        }
    }

    fn has(&self, word: &Word) -> bool {
        self.text.contains(&word.folded)
            // One that's only `_` or `-` is no name, which every one would have
            || (!word.kill_name.is_empty()
                && self
                    .kill_names
                    .iter()
                    .any(|name| name.contains(&word.kill_name)))
    }
}

/// What the timeline's search looks in for each highlight of `summary`, by index
#[must_use]
pub fn search_texts(summary: &GameSummary) -> Vec<SearchText> {
    summary
        .highlights
        .iter()
        .map(|highlight| SearchText::of(&highlight.event))
        .collect()
}

/// A word of the timeline's search, as it's looked for
struct Word {
    folded: String,
    /// As `kill:` reads a value
    kill_name: String,
}

/// The words of `text`, but for those that fold to nothing, which would be found everywhere
fn words(text: &str) -> Vec<Word> {
    text.split_whitespace()
        .map(|word| Word {
            folded: fold(word),
            kill_name: kill_name(word),
        })
        .filter(|word| !word.folded.is_empty())
        .collect()
}

/// The players to choose from for the player filter, with their user IDs, sorted by name ignoring
/// case
#[must_use]
pub fn player_choices(summary: &GameSummary) -> Vec<(String, UserId)> {
    choices(&summary.players)
}

/// `players`' names with their user IDs, sorted by name ignoring case
pub(crate) fn choices<'a>(
    players: impl IntoIterator<Item = &'a PlayerSummary>,
) -> Vec<(String, UserId)> {
    let mut choices: Vec<(String, UserId)> = players
        .into_iter()
        .map(|player| (player.name.clone(), player.user_id))
        .collect();
    choices.sort_by_cached_key(|(name, user_id)| (name.to_lowercase(), name.clone(), *user_id));

    choices
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use fragbook_core::demo::analyzer::{
        GameSummary, Highlight, HighlightEvent, HighlightPlayerSnapshot, PlayerSummary, Team,
        UserId,
    };

    use super::{Category, TimelineFilter, player_choices, search_texts};
    use crate::TriState;

    pub fn snapshot(user_id: u16, name: &str, team: Team) -> HighlightPlayerSnapshot {
        HighlightPlayerSnapshot {
            user_id: user_id.into(),
            name: name.into(),
            team,
        }
    }

    pub fn kill(killer: u16, victim: u16) -> Highlight {
        Highlight::Kill {
            killer: snapshot(killer, "killer", Team::Red),
            assister: None,
            victim: snapshot(victim, "victim", Team::Blue),
            weapon: "tf_projectile_rocket".into(),
            kill_icon: "tf_projectile_rocket".into(),
            streak: 0,
            drop: false,
            airshot: false,
            feign: false,
            victim_class: 0,
            item: None,
            weapon_id: 0,
            killer_life: 0,
        }
    }

    pub(crate) fn chat(sender: u16, name: &str, text: &str) -> Highlight {
        Highlight::ChatMessage {
            sender: snapshot(sender, name, Team::Red),
            text: text.into(),
        }
    }

    fn summary(highlights: Vec<Highlight>) -> GameSummary {
        GameSummary {
            highlights: highlights
                .into_iter()
                .enumerate()
                .map(|(tick, event)| HighlightEvent {
                    tick: u32::try_from(tick).unwrap().into(),
                    event,
                })
                .collect(),
            aliases: HashMap::from([(UserId::from(5u16), UserId::from(7u16))]),
            ..GameSummary::default()
        }
    }

    fn shown(filter: &TimelineFilter, summary: &GameSummary) -> Vec<usize> {
        filter.apply(summary, &[], &search_texts(summary))
    }

    /// A kill by player 1 of player 2 with the Black Rose, as a backstab of a Medic
    fn backstab() -> Highlight {
        let mut highlight = kill(1, 2);
        if let Highlight::Kill {
            weapon,
            kill_icon,
            victim_class,
            item,
            weapon_id,
            ..
        } = &mut highlight
        {
            "knife".clone_into(weapon);
            "backstab".clone_into(kill_icon);
            *victim_class = 5;
            *item = Some(727);
            *weapon_id = 7;
        }
        highlight
    }

    /// A kill by player 1 of player 2, an Engineer
    fn engineer_kill() -> Highlight {
        let mut highlight = kill(1, 2);
        if let Highlight::Kill { victim_class, .. } = &mut highlight {
            *victim_class = 9;
        }
        highlight
    }

    #[test]
    fn test_categories() {
        let summary = summary(vec![
            kill(1, 2),
            chat(1, "a", "hi"),
            Highlight::Pause { pause: true },
            Highlight::Uber {
                medic: snapshot(3, "c", Team::Red),
                target: None,
                medigun: None,
            },
        ]);
        let mut filter = TimelineFilter::default();
        assert_eq!(shown(&filter, &summary), [0, 1, 2, 3]);
        assert_eq!(filter.all(), TriState::On);

        filter.set_visible(Category::Killfeed, false);
        filter.set_visible(Category::Ubers, false);
        assert_eq!(shown(&filter, &summary), [1, 2]);
        assert_eq!(filter.all(), TriState::Mixed);

        // From mixed, "All" shows everything, and from everything nothing
        filter.toggle_all();
        assert_eq!(shown(&filter, &summary), [0, 1, 2, 3]);
        filter.toggle_all();
        assert_eq!(filter.all(), TriState::Off);
        assert_eq!(shown(&filter, &summary), Vec::<usize>::new());
    }

    #[test]
    fn test_players() {
        let summary = summary(vec![
            kill(1, 2),
            kill(3, 4),
            Highlight::RoundStart { full_reset: false },
            // Player 7 under the ID they had before reconnecting
            kill(5, 6),
            Highlight::PointCaptured {
                point_name: "#cap".into(),
                capturing_team: 2,
                cappers: vec![snapshot(8, "x", Team::Red), snapshot(4, "y", Team::Red)],
            },
            // The medic and their target
            Highlight::Uber {
                medic: snapshot(9, "m", Team::Red),
                target: Some(snapshot(4, "y", Team::Red)),
                medigun: None,
            },
        ]);
        let mut filter = TimelineFilter {
            players: vec![2u16.into()],
            ..TimelineFilter::default()
        };
        // Highlights without players always pass
        assert_eq!(shown(&filter, &summary), [0, 2]);

        filter.players = vec![7u16.into()];
        assert_eq!(shown(&filter, &summary), [2, 3]);

        filter.players = vec![2u16.into(), 4u16.into()];
        assert_eq!(shown(&filter, &summary), [0, 1, 2, 4, 5]);

        filter.players = vec![9u16.into()];
        assert_eq!(shown(&filter, &summary), [2, 5]);
    }

    #[test]
    fn test_text_search() {
        let summary = summary(vec![
            chat(1, "Alice", "gg"),
            chat(2, "Bob", "GG WP"),
            chat(3, "Carol", "hellö"),
            kill(1, 2),
            backstab(),
            Highlight::PointCaptured {
                point_name: "#Gravelpit_cap_A".into(),
                capturing_team: 2,
                cappers: vec![snapshot(4, "Dan_the_man", Team::Red)],
            },
            Highlight::Pause { pause: true },
            engineer_kill(),
        ]);
        let mut filter = TimelineFilter::default();
        let mut search = |text: &str| {
            filter.text = text.into();
            shown(&filter, &summary)
        };

        // Nothing, or nothing but spaces: everything
        assert_eq!(search(""), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(search("  "), [0, 1, 2, 3, 4, 5, 6, 7]);
        // Ignoring case and accents, in what was said or who said it
        assert_eq!(search("gg"), [0, 1]);
        assert_eq!(search("HELLO"), [2]);
        assert_eq!(search("car"), [2]);
        // Every word
        assert_eq!(search("gg wp"), [1]);
        assert_eq!(search("wp alice"), Vec::<usize>::new());
        // The players a kill names, and its weapon, as `kill:` has it
        assert_eq!(search("victim"), [3, 4, 7]);
        assert_eq!(search("rocket"), [3, 7]);
        assert_eq!(search("Black_Rose"), [4]);
        assert_eq!(search("rose backstab"), [4]);
        // The victim's class, by a short name for it too, as `kill:` takes it
        assert_eq!(search("medic"), [4]);
        assert_eq!(search("engie"), [7]);
        assert_eq!(search("Engineer"), [7]);
        // The point captured, and a capper by their name as it's written
        assert_eq!(search("radio tower"), [5]);
        assert_eq!(search("dan_the"), [5]);
        // Punctuation alone, in what a row says, but in no kill's names
        assert_eq!(search("_"), [5]);
        // A pause, by what its row says
        assert_eq!(search("paused"), [6]);
        // Not the library's syntax
        assert_eq!(search("kill:backstab"), Vec::<usize>::new());

        // Whatever categories are shown
        filter.text = "gg".into();
        filter.set_visible(Category::Chat, false);
        assert_eq!(shown(&filter, &summary), Vec::<usize>::new());
    }

    #[test]
    fn test_reset() {
        let mut filter = TimelineFilter {
            players: vec![1u16.into()],
            text: "gg".into(),
            found_only: true,
            ..TimelineFilter::default()
        };
        filter.set_visible(Category::Chat, false);
        assert!(!filter.is_reset());
        filter.reset();
        assert!(filter.is_reset());
        // What the search found stays
        assert!(filter.found_only);
        assert_eq!(
            filter,
            TimelineFilter {
                found_only: true,
                ..TimelineFilter::default()
            }
        );
        // Words that are only spaces are none
        filter.text = " ".into();
        assert!(filter.is_reset());
    }

    #[test]
    fn test_found_only() {
        let summary = summary(vec![
            chat(1, "a", "gg"),
            kill(1, 2),
            chat(2, "b", "gg"),
            Highlight::Pause { pause: true },
        ]);
        let mut filter = TimelineFilter {
            found_only: true,
            ..TimelineFilter::default()
        };
        assert_eq!(filter.apply(&summary, &[0, 2], &[]), [0, 2]);
        // With the other filters
        filter.players = vec![2u16.into()];
        assert_eq!(filter.apply(&summary, &[0, 2], &[]), [2]);
        filter.players.clear();
        filter.set_visible(Category::Chat, false);
        assert_eq!(filter.apply(&summary, &[0, 1, 2], &[]), [1]);

        // Only while the search found some
        filter.set_visible(Category::Chat, true);
        assert_eq!(filter.apply(&summary, &[], &[]), [0, 1, 2, 3]);
        filter.found_only = false;
        assert_eq!(filter.apply(&summary, &[0, 2], &[]), [0, 1, 2, 3]);
    }

    #[test]
    fn test_player_choices() {
        let player = |user_id: u16, name: &str| PlayerSummary {
            user_id: user_id.into(),
            name: name.into(),
            ..PlayerSummary::default()
        };
        let summary = GameSummary {
            players: vec![
                player(1, "bob"),
                player(2, "Alice"),
                player(3, "carl"),
                player(4, "bob"),
            ],
            ..GameSummary::default()
        };

        let choices: Vec<(String, u16)> = player_choices(&summary)
            .into_iter()
            .map(|(name, user_id)| (name, user_id.into()))
            .collect();

        assert_eq!(
            choices,
            [
                ("Alice".into(), 2),
                ("bob".into(), 1),
                ("bob".into(), 4),
                ("carl".into(), 3)
            ]
        );
        // Not sorted in place
        assert_eq!(summary.players.first().unwrap().name, "bob");
    }
}
