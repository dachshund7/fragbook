//! The details view's timeline: which highlights it shows
//!
//! Highlights are shown by category, then for the players picked, then those that have every word
//! of the search, and, while the page shows what the library's search found in the demo, only
//! those (see `fragbook_core::library::found_highlights`).
//!
//! The categories are all shown to start, and each is hidden by itself, as a highlight has one.
//! The players are picked instead, none to start, which is everyone: a highlight names up to
//! three, so hiding one player would leave the kills that name another, where picking one shows
//! all of theirs, their kills of the others too. With players picked, a highlight that names no
//! player, such as a round's end, still passes, but not one of `<unknown>` alone, as a server
//! plugin's chat, which is nobody's.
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
        self, GameSummary, Highlight, HighlightEvent, HighlightPlayerSnapshot, Team, UserId,
    },
    library::kill_names,
    search::{Class, fold, kill_name},
};

use crate::{
    TriState,
    describe::{self, describe},
    format,
    players::{Sort, Teams, name_order, primary_class},
};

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
    /// The players picked, whose highlights alone show, in the order they were picked, or none
    /// for everyone
    players: Vec<UserId>,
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

    /// The players picked, in the order they were, or none for everyone
    #[must_use]
    pub fn players(&self) -> &[UserId] {
        &self.players
    }

    #[must_use]
    pub fn is_picked(&self, user_id: UserId) -> bool {
        self.players.contains(&user_id)
    }

    /// Picks a player, whose highlights show with those of the others picked, or takes them out.
    /// Without any picked, everyone's show.
    pub fn set_player_picked(&mut self, user_id: UserId, picked: bool) {
        if !picked {
            self.players.retain(|&player| player != user_id);
        } else if !self.is_picked(user_id) {
            self.players.push(user_id);
        }
    }

    /// What "All Players" does: takes out every pick, which shows everyone's
    pub fn clear_players(&mut self) {
        self.players.clear();
    }

    /// What the players menu's button says: All Players without a pick, the name of the one
    /// picked, as `summary` has it, or how many are
    #[must_use]
    pub fn players_label(&self, summary: &GameSummary) -> String {
        match self.players.as_slice() {
            [] => "All Players".to_owned(),
            [_] => self
                .player_names(summary)
                .first()
                .map(|name| name.trim())
                .filter(|name| !name.is_empty())
                .map_or_else(|| format::count(1, "Player", "Players"), str::to_owned),
            players => format::count(players.len(), "Player", "Players"),
        }
    }

    /// The names of the players picked, as `summary` has them, in the order they were picked
    #[must_use]
    pub fn player_names<'a>(&self, summary: &'a GameSummary) -> Vec<&'a str> {
        self.players
            .iter()
            .filter_map(|picked| {
                summary
                    .players
                    .iter()
                    .find(|player| player.user_id == *picked)
            })
            .map(|player| player.name.as_str())
            .collect()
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

/// What the categories button says, and whether it's filled, as the players' is while they're
/// picked and the library's pickers are while they leave demos out
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoriesButton {
    pub label: String,
    pub filtering: bool,
}

impl CategoriesButton {
    /// The button of a timeline that shows `shown` of the categories, and only what the library's
    /// search found if `found_only` (while it found some). A wide page says how many categories
    /// show, and is filled while its menu hides some. A narrow page has room for little more than
    /// Show, and has the toggle of what the search found in the menu, as its row has no room for
    /// it: there the button says Matches, and is filled, while only what the search found shows.
    #[must_use]
    pub fn new(shown: usize, found_only: bool, narrow: bool) -> Self {
        let all = shown == Category::ALL.len();
        let label = if narrow {
            (if found_only { "Matches" } else { "Show" }).to_owned()
        } else if all {
            "All Categories".to_owned()
        } else {
            format::count(shown, "Category", "Categories")
        };
        Self {
            label,
            filtering: !all || (narrow && found_only),
        }
    }
}

/// A player the timeline's menu offers
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerChoice {
    pub user_id: UserId,
    pub name: String,
    /// The class they played longest, if they played any
    pub class: Option<analyzer::Class>,
}

/// The players of a team that the timeline's menu offers
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerGroup {
    /// BLU, RED, or [`Team::Other`] for the rest
    pub team: Team,
    /// What the menu calls the group, as the players tab does: "BLU", "RED", or for the rest
    /// [`Teams::others_label`]
    pub label: &'static str,
    /// Sorted by name, as names are
    pub players: Vec<PlayerChoice>,
}

/// The players to choose from for the player filter, by the team they spent the most time on, as
/// the players tab has them ([`Teams`]): BLU, RED, then the rest, without the groups that have
/// nobody, each sorted by name, as names are
#[must_use]
pub fn player_choices(summary: &GameSummary) -> Vec<PlayerGroup> {
    let teams = Teams::of(summary, Sort::default());
    let others_label = teams.others_label();
    [
        (Team::Blue, describe::team_name(Team::Blue), teams.blue),
        (Team::Red, describe::team_name(Team::Red), teams.red),
        (Team::Other, others_label, teams.others),
    ]
    .into_iter()
    .filter(|(_team, _label, players)| !players.is_empty())
    .map(|(team, label, mut players)| {
        players.sort_by_cached_key(|player| name_order(player));
        PlayerGroup {
            team,
            label,
            players: players
                .into_iter()
                .map(|player| PlayerChoice {
                    user_id: player.user_id,
                    name: player.name.clone(),
                    class: primary_class(player),
                })
                .collect(),
        }
    })
    .collect()
}

/// The most players the menu offers without a search: a 6v6's, which show without scrolling
const PLAYERS_WITHOUT_SEARCH: usize = 12;

/// Whether the players menu offers a search: past a 6v6's twelve players
#[must_use]
pub fn offers_search(groups: &[PlayerGroup]) -> bool {
    groups
        .iter()
        .map(|group| group.players.len())
        .sum::<usize>()
        > PLAYERS_WITHOUT_SEARCH
}

/// The players that the menu's search for `typed` finds, by team as `groups` has them, without
/// the teams it finds nobody of: the menu hides the rest, and their teams' headings. None found
/// while something's typed is what the menu says "No players found" of. Nothing typed, or only
/// spaces, finds everyone.
#[must_use]
pub fn found_players(groups: &[PlayerGroup], typed: &str) -> Vec<PlayerGroup> {
    let matches = name_search(typed);
    groups
        .iter()
        .filter_map(|group| {
            let players: Vec<PlayerChoice> = group
                .players
                .iter()
                .filter(|player| matches(&player.name))
                .cloned()
                .collect();
            (!players.is_empty()).then_some(PlayerGroup { players, ..*group })
        })
        .collect()
}

/// The player that Return in the menu's search for `typed` picks: the first it finds, or none
/// while it searches for nothing, as it finds everyone then, only spaces typed too
#[must_use]
pub fn picked_on_return(groups: &[PlayerGroup], typed: &str) -> Option<UserId> {
    if search_words(typed).is_empty() {
        return None;
    }
    let found = found_players(groups, typed);
    found.first()?.players.first().map(|player| player.user_id)
}

/// The words of the menu's search for `typed`, folded as the timeline's search folds
fn search_words(typed: &str) -> Vec<String> {
    typed
        .split_whitespace()
        .map(fold)
        .filter(|word| !word.is_empty())
        .collect()
}

/// The menu's search for `typed`, which finds a player by name: every word of it is in the name,
/// and nothing typed finds everyone. What's typed is folded once, for every name it's asked
/// about.
fn name_search(typed: &str) -> impl Fn(&str) -> bool + use<> {
    let words = search_words(typed);
    move |name| {
        let name = fold(name);
        words.iter().all(|word| name.contains(word.as_str()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use fragbook_core::demo::analyzer::{
        self, GameSummary, Highlight, HighlightEvent, HighlightPlayerSnapshot, PlayerSummary, Team,
        UserId,
    };

    use super::{
        CategoriesButton, Category, PlayerGroup, TimelineFilter, found_players, name_search,
        offers_search, picked_on_return, player_choices, search_texts,
    };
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

    fn player(user_id: u16, name: &str) -> PlayerSummary {
        PlayerSummary {
            user_id: user_id.into(),
            name: name.into(),
            ..PlayerSummary::default()
        }
    }

    /// A player with the ticks they spent on RED and on BLU
    fn on_teams(user_id: u16, name: &str, red: usize, blue: usize) -> PlayerSummary {
        PlayerSummary {
            time_on_team: [red, blue],
            ..player(user_id, name)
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
            // A fall, whose killer is the world (`<unknown>`, user ID 0), and a server plugin's
            // chat, by no player
            kill(0, 2),
            Highlight::ChatMessage {
                sender: HighlightPlayerSnapshot::default(),
                text: "[SOAP] Your attacker had 57 health remaining.".into(),
            },
        ]);
        let picked = |players: &[u16]| {
            let mut filter = TimelineFilter::default();
            for &player in players {
                filter.set_player_picked(player.into(), true);
            }
            filter
        };
        // Without a pick, everyone's
        assert_eq!(shown(&picked(&[]), &summary), [0, 1, 2, 3, 4, 5, 6, 7]);

        // All of a player's, with whoever else they name. Highlights without players always
        // pass, but not one by `<unknown>` alone, which is nobody's
        assert_eq!(shown(&picked(&[2]), &summary), [0, 2, 6]);
        // Under the ID they had before reconnecting too
        assert_eq!(shown(&picked(&[7]), &summary), [2, 3]);
        assert_eq!(shown(&picked(&[2, 4]), &summary), [0, 1, 2, 4, 5, 6]);
        assert_eq!(shown(&picked(&[9]), &summary), [2, 5]);

        // A player is picked once, and taken out again
        let mut filter = picked(&[2, 4, 2]);
        assert_eq!(filter.players(), [2u16, 4].map(UserId::from));
        assert!(filter.is_picked(4u16.into()));
        filter.set_player_picked(2u16.into(), false);
        filter.set_player_picked(8u16.into(), false);
        assert_eq!(filter.players(), [UserId::from(4u16)]);
        assert!(!filter.is_reset());

        // All Players takes every pick out
        filter.clear_players();
        assert!(filter.is_reset());
        assert_eq!(shown(&filter, &summary), [0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn test_players_label() {
        let summary = GameSummary {
            players: vec![player(1, "bob"), player(2, "Alice"), player(3, " ")],
            ..GameSummary::default()
        };
        let mut filter = TimelineFilter::default();
        assert_eq!(filter.players_label(&summary), "All Players");
        assert_eq!(filter.player_names(&summary), Vec::<&str>::new());

        filter.set_player_picked(2u16.into(), true);
        assert_eq!(filter.players_label(&summary), "Alice");
        filter.set_player_picked(1u16.into(), true);
        assert_eq!(filter.players_label(&summary), "2 Players");
        // In the order they were picked
        assert_eq!(filter.player_names(&summary), ["Alice", "bob"]);

        // A name that wouldn't show, and a player the parse doesn't have
        for nameless in [3u16, 9] {
            let mut filter = TimelineFilter::default();
            filter.set_player_picked(nameless.into(), true);
            assert_eq!(filter.players_label(&summary), "1 Player");
        }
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
            text: "gg".into(),
            found_only: true,
            ..TimelineFilter::default()
        };
        filter.set_player_picked(1u16.into(), true);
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
        filter.set_player_picked(2u16.into(), true);
        assert_eq!(filter.apply(&summary, &[0, 2], &[]), [2]);
        filter.clear_players();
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
        let summary = GameSummary {
            players: vec![
                on_teams(1, "bob", 0, 100),
                on_teams(2, "Alice", 100, 0),
                on_teams(3, "carl", 0, 100),
                on_teams(4, "bob", 0, 100),
                // Switched to BLU for a while, as by an autobalance: once, with RED, where they
                // were longest
                on_teams(5, "dan", 70, 30),
                // A spectator
                on_teams(6, "eve", 0, 0),
                on_teams(7, "Bea", 0, 100),
            ],
            ..GameSummary::default()
        };

        let groups = player_choices(&summary);
        let choices: Vec<(&str, Vec<(&str, u16)>)> = groups
            .iter()
            .map(|group| {
                let players = group
                    .players
                    .iter()
                    .map(|player| (player.name.as_str(), player.user_id.into()))
                    .collect();
                (group.label, players)
            })
            .collect();

        assert_eq!(
            choices,
            [
                ("BLU", vec![("Bea", 7), ("bob", 1), ("bob", 4), ("carl", 3)]),
                ("RED", vec![("Alice", 2), ("dan", 5)]),
                ("Spectators", vec![("eve", 6)]),
            ]
        );
        // Not sorted in place
        assert_eq!(summary.players.first().unwrap().name, "bob");

        // No group for a team without players, and the class each played longest
        let mut medic = on_teams(1, "med", 100, 0);
        medic.time_on_class = [0, 0, 5, 0, 60, 0, 0, 0, 0];
        let summary = GameSummary {
            players: vec![medic, on_teams(2, "spec", 0, 0)],
            ..GameSummary::default()
        };
        let groups = player_choices(&summary);
        let [red, others] = groups.as_slice() else {
            panic!("{groups:?}");
        };
        assert_eq!((red.team, others.team), (Team::Red, Team::Other));
        let classes = |group: &PlayerGroup| -> Vec<_> {
            group.players.iter().map(|player| player.class).collect()
        };
        assert_eq!(classes(red), [Some(analyzer::Class::Medic)]);
        assert_eq!(classes(others), [None]);
    }

    #[test]
    fn test_name_search() {
        let matches = |name: &str, typed: &str| name_search(typed)(name);
        assert!(matches("Narcha", ""));
        assert!(matches("Narcha", "  "));
        assert!(matches("Narcha", "arch"));
        assert!(matches("ΛLCHΣMIST", "λlch"));
        assert!(matches("Dan the Man", "man dan"));
        assert!(!matches("Narcha", "narcha x"));
        assert!(!matches("Narcha", "kyzo"));
    }

    #[test]
    fn test_found_players() {
        let summary = GameSummary {
            players: vec![
                on_teams(1, "Narcha", 0, 100),
                on_teams(2, "kyzo", 0, 100),
                on_teams(3, "Dan the Man", 100, 0),
                on_teams(4, "eve", 0, 0),
            ],
            ..GameSummary::default()
        };
        let groups = player_choices(&summary);
        let found = |typed: &str| -> Vec<(&'static str, Vec<u16>)> {
            found_players(&groups, typed)
                .iter()
                .map(|group| {
                    let ids = group.players.iter().map(|p| p.user_id.into()).collect();
                    (group.label, ids)
                })
                .collect()
        };

        // Nothing typed finds everyone, as the menu offers them
        assert_eq!(
            found(" "),
            [
                ("BLU", vec![2, 1]),
                ("RED", vec![3]),
                ("Spectators", vec![4])
            ]
        );
        // Without the teams it finds nobody of
        assert_eq!(found("a"), [("BLU", vec![1]), ("RED", vec![3])]);
        assert_eq!(found("MAN"), [("RED", vec![3])]);
        assert_eq!(found("zz"), []);

        // Return picks the first found, and nobody while nothing's searched for
        let picked = |typed: &str| picked_on_return(&groups, typed).map(u16::from);
        assert_eq!(picked("a"), Some(1));
        assert_eq!(picked("MAN"), Some(3));
        assert_eq!(picked("zz"), None);
        assert_eq!(picked(""), None);
        assert_eq!(picked("  "), None);
    }

    /// A player who spent as much time on both teams isn't called a spectator
    #[test]
    fn test_others_label() {
        let summary = GameSummary {
            players: vec![on_teams(1, "eve", 0, 0), on_teams(2, "dan", 50, 50)],
            ..GameSummary::default()
        };
        let groups = player_choices(&summary);
        let labels: Vec<_> = groups.iter().map(|group| group.label).collect();
        assert_eq!(labels, ["Others"]);
    }

    #[test]
    fn test_offers_search() {
        let with = |count: u16| {
            let summary = GameSummary {
                players: (1..=count).map(|id| on_teams(id, "x", 0, 100)).collect(),
                ..GameSummary::default()
            };
            offers_search(&player_choices(&summary))
        };
        // A 6v6's players show without one
        assert!(!with(12));
        assert!(with(13));
    }

    #[test]
    fn test_categories_button() {
        let all = Category::ALL.len();
        let button = |shown, found_only, narrow| {
            let button = CategoriesButton::new(shown, found_only, narrow);
            (button.label, button.filtering)
        };

        assert_eq!(button(all, false, false), ("All Categories".into(), false));
        assert_eq!(button(all - 1, false, false), ("7 Categories".into(), true));
        assert_eq!(button(1, false, false), ("1 Category".into(), true));
        // A wide page's toggle of what the search found is in the row, which shows it's on
        assert_eq!(button(all, true, false), ("All Categories".into(), false));
        assert_eq!(button(all, false, true), ("Show".into(), false));
        assert_eq!(button(all, true, true), ("Matches".into(), true));
        assert_eq!(button(1, false, true), ("Show".into(), true));
    }
}
