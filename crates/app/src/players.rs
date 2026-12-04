//! The details view's players tab: the teams, a player's classes, and their scoreboards

use fragbook_core::demo::{
    SortedName,
    analyzer::{
        Class, GameSummary, MIN_CLASS_SECONDS, PlayerSummary, Scoreboard, Team, UserId,
        tick_seconds,
    },
};

use crate::format;

/// The classes in the order of [`PlayerSummary::time_on_class`]
pub const CLASSES: [Class; 9] = [
    Class::Scout,
    Class::Sniper,
    Class::Soldier,
    Class::Demoman,
    Class::Medic,
    Class::Heavy,
    Class::Pyro,
    Class::Spy,
    Class::Engineer,
];

/// The name of a class, as the game writes it
#[must_use]
pub const fn class_name(class: Class) -> &'static str {
    match class {
        Class::Scout => "Scout",
        Class::Sniper => "Sniper",
        Class::Soldier => "Soldier",
        Class::Demoman => "Demoman",
        Class::Medic => "Medic",
        Class::Heavy => "Heavy",
        Class::Pyro => "Pyro",
        Class::Spy => "Spy",
        Class::Engineer => "Engineer",
        Class::Other => "Other",
    }
}

/// The team a player spent the most time on, or [`Team::Other`] if neither, such as a spectator
#[must_use]
pub fn primary_team(player: &PlayerSummary) -> Team {
    let [red, blue] = player.time_on_team;

    match blue.cmp(&red) {
        std::cmp::Ordering::Greater => Team::Blue,
        std::cmp::Ordering::Less => Team::Red,
        std::cmp::Ordering::Equal => Team::Other,
    }
}

/// The class a player played longest, the first of them on a tie, or none if they played none
#[must_use]
pub fn primary_class(player: &PlayerSummary) -> Option<Class> {
    let mut primary = None;
    let mut longest = 0;

    for (class, &time) in CLASSES.iter().zip(&player.time_on_class) {
        if time > longest {
            longest = time;
            primary = Some(*class);
        }
    }

    primary
}

/// What players are sorted by: their name as the library sorts names ([`SortedName`]: as the
/// search reads it, with the numbers in it in order), then as it is, then the order they joined in
pub(crate) fn name_order(player: &PlayerSummary) -> (SortedName, String, UserId) {
    (
        SortedName::new(&player.name),
        player.name.clone(),
        player.user_id,
    )
}

/// A column of the teams' tables
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Score,
    Kills,
    Assists,
    Deaths,
}

impl Column {
    /// The columns of numbers, in the order the tables show them after the name
    pub const NUMBERS: [Self; 4] = [Self::Score, Self::Kills, Self::Assists, Self::Deaths];

    /// The header's text: "K" for the kills
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Score => "Score",
            Self::Kills => "K",
            Self::Assists => "A",
            Self::Deaths => "D",
        }
    }

    /// What the header stands for, which its tooltip says: "Kills" for "K"
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Score => "Score",
            Self::Kills => "Kills",
            Self::Assists => "Assists",
            Self::Deaths => "Deaths",
        }
    }

    /// The column's number in a player's match scoreboard, or none for the name
    #[must_use]
    pub const fn value(self, scoreboard: &Scoreboard) -> Option<u32> {
        match self {
            Self::Name => None,
            Self::Score => Some(scoreboard.points),
            Self::Kills => Some(scoreboard.kills),
            Self::Assists => Some(scoreboard.assists),
            Self::Deaths => Some(scoreboard.deaths),
        }
    }
}

/// How the teams' tables are sorted, both by the same
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

impl Default for Sort {
    /// The most points first, as the game's scoreboard has them
    fn default() -> Self {
        Self {
            column: Column::Score,
            descending: true,
        }
    }
}

impl Sort {
    /// The sort after a click on `column`'s header: the other way if the tables are sorted by
    /// it, else by it, the names from A and the numbers the most first
    #[must_use]
    pub fn clicked(self, column: Column) -> Self {
        Self {
            column,
            descending: if column == self.column {
                !self.descending
            } else {
                column != Column::Name
            },
        }
    }

    /// Sorts `players` as the tables list them: by the column, then those it holds as equal by
    /// points, the most first, then by name, whichever way the column goes
    pub fn sort(self, players: &mut [&PlayerSummary]) {
        // By name first, each made once rather than once a comparison, which the stable sort by
        // the column then keeps between players it holds as equal
        players.sort_by_cached_key(|player| name_order(player));
        if self.column == Column::Name {
            // No two players are equal by name, which ends with their user ID
            if self.descending {
                players.reverse();
            }
            return;
        }
        players.sort_by(|a, b| {
            let by_column = self
                .column
                .value(&a.scoreboard)
                .cmp(&self.column.value(&b.scoreboard));
            let by_column = if self.descending {
                by_column.reverse()
            } else {
                by_column
            };
            by_column.then_with(|| b.scoreboard.points.cmp(&a.scoreboard.points))
        });
    }

    /// What the sorted column's header tells a screen reader of the order: "Sorted, most first"
    #[must_use]
    pub const fn description(self) -> &'static str {
        match (self.column, self.descending) {
            (Column::Name, false) => "Sorted, A to Z",
            (Column::Name, true) => "Sorted, Z to A",
            (_, true) => "Sorted, most first",
            (_, false) => "Sorted, least first",
        }
    }
}

/// The players by the team they spent the most time on
#[derive(Debug)]
pub struct Teams<'a> {
    /// By the sort
    pub blue: Vec<&'a PlayerSummary>,
    /// By the sort
    pub red: Vec<&'a PlayerSummary>,
    /// Spectators, and players who spent as much time on both teams, in the demo's order
    pub others: Vec<&'a PlayerSummary>,
}

impl<'a> Teams<'a> {
    #[must_use]
    pub fn of(summary: &'a GameSummary, sort: Sort) -> Self {
        let mut teams = Self {
            blue: Vec::new(),
            red: Vec::new(),
            others: Vec::new(),
        };

        for player in &summary.players {
            match primary_team(player) {
                Team::Blue => teams.blue.push(player),
                Team::Red => teams.red.push(player),
                Team::Other | Team::Spectator => teams.others.push(player),
            }
        }
        for team in [&mut teams.blue, &mut teams.red] {
            sort.sort(team);
        }

        teams
    }

    /// What the details page calls [`Self::others`]: "Spectators" while none of them spent time
    /// on a team, which all but always holds, else "Others", since one who spent as much time on
    /// both teams played
    #[must_use]
    pub fn others_label(&self) -> &'static str {
        if self
            .others
            .iter()
            .all(|player| player.time_on_team == [0, 0])
        {
            "Spectators"
        } else {
            "Others"
        }
    }
}

/// The player the details view shows first: the one who recorded the demo, or the first one
#[must_use]
pub fn main_player(summary: &GameSummary) -> Option<&PlayerSummary> {
    summary
        .players
        .iter()
        .find(|player| player.user_id == summary.local_user_id)
        .or_else(|| summary.players.first())
}

/// The player the details view shows first of those that the library's search found, by index in
/// the summary's players (see `fragbook_core::library::found_players`): the one who recorded the
/// demo if they're one, as the view shows them otherwise, else the one with the most points, and
/// of those with as many, the first by name, as the teams' tables have them at first
/// ([`Sort::default`]). None if it found nobody.
#[must_use]
pub fn first_found<'a>(summary: &'a GameSummary, found: &[usize]) -> Option<&'a PlayerSummary> {
    let found = found.iter().filter_map(|&index| summary.players.get(index));
    found
        .clone()
        .find(|player| player.user_id == summary.local_user_id)
        .or_else(|| {
            found.min_by_key(|player| {
                (
                    std::cmp::Reverse(player.scoreboard.points),
                    name_order(player),
                )
            })
        })
}

/// A player's 64-bit Steam ID, or none for a bot
#[must_use]
pub fn steam_id(player: &PlayerSummary) -> Option<&str> {
    (player.steam_id != "0").then_some(player.steam_id.as_str())
}

/// The link to a player's Steam profile, or none for a bot
#[must_use]
pub fn steam_profile_url(player: &PlayerSummary) -> Option<String> {
    steam_id(player).map(|steam_id| format!("https://steamcommunity.com/profiles/{steam_id}"))
}

/// A part of the class playtime bar
#[derive(Clone, Debug, PartialEq)]
pub struct ClassTime {
    pub class: Class,
    /// The share of the player's time, from 0 to 1
    pub fraction: f64,
    /// "Soldier: 12 minutes"
    pub tooltip: String,
}

/// A player's classes for the playtime bar, the longest played first. Classes played for a
/// second or less are left out, but count toward the total that the fractions divide.
#[must_use]
pub fn class_times(player: &PlayerSummary, interval_per_tick: f32) -> Vec<ClassTime> {
    let interval_per_tick = tick_seconds(interval_per_tick);
    // Saturating: the values come from a cache entry, which could be garbage that decodes
    let total = player
        .time_on_class
        .iter()
        .fold(0_usize, |total, &ticks| total.saturating_add(ticks));

    let mut classes: Vec<(Class, usize)> = CLASSES
        .into_iter()
        .zip(player.time_on_class)
        // Some demos have classes played for less than a second
        .filter(|&(_class, ticks)| as_f64(ticks) * interval_per_tick > MIN_CLASS_SECONDS)
        .collect();
    classes.sort_by_key(|&(_class, ticks)| std::cmp::Reverse(ticks));

    classes
        .into_iter()
        .map(|(class, ticks)| ClassTime {
            class,
            fraction: as_f64(ticks) / as_f64(total),
            tooltip: format!(
                "{}: {}",
                class_name(class),
                format::duration(as_f64(ticks) * interval_per_tick)
            ),
        })
        .collect()
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a count of ticks, far below 2^52"
)]
fn as_f64(ticks: usize) -> f64 {
    ticks as f64
}

/// Which scoreboard of a player the details view shows
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScoreboardTab {
    /// The whole match
    #[default]
    Match,
    /// A round, counted from 0
    Round(u32),
}

/// The most round tabs shown, far more than a match has, so that a garbage round count can't
/// make millions
pub const MAX_ROUND_TABS: u32 = 1000;

/// A tab for a round's scoreboard
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundTab {
    pub round: u32,
    /// "Round 1" for round 0
    pub label: String,
    /// Whether the player has a scoreboard for the round
    pub enabled: bool,
}

/// The round tabs to show for `player`, one for each round of the match, but no more than
/// [`MAX_ROUND_TABS`]
#[must_use]
pub fn round_tabs(summary: &GameSummary, player: &PlayerSummary) -> Vec<RoundTab> {
    (0..summary.num_rounds.min(MAX_ROUND_TABS))
        .map(|round| RoundTab {
            round,
            label: format!("Round {}", round + 1),
            enabled: player.round_scoreboards.contains_key(&round),
        })
        .collect()
}

/// The scoreboard of `player` that `tab` chooses, with the tab it's really from: the match's, if
/// the player has none for the round, as after choosing another player
#[must_use]
pub fn scoreboard(player: &PlayerSummary, tab: ScoreboardTab) -> (&Scoreboard, ScoreboardTab) {
    match tab {
        ScoreboardTab::Round(round) => match player.round_scoreboards.get(&round) {
            Some(scoreboard) => (scoreboard, tab),
            None => (&player.scoreboard, ScoreboardTab::Match),
        },
        ScoreboardTab::Match => (&player.scoreboard, tab),
    }
}

/// A value of a scoreboard, with its label
pub type Stat = (&'static str, fn(&Scoreboard) -> u32);

/// The scoreboard's 16 values, by row, as the game's scoreboard lays them out
pub const SCOREBOARD_STATS: [[Stat; 4]; 4] = [
    [
        ("Kills", |scoreboard| scoreboard.kills),
        ("Captures", |scoreboard| scoreboard.captures),
        ("Invulns", |scoreboard| scoreboard.ubercharges),
        ("Backstabs", |scoreboard| scoreboard.backstabs),
    ],
    [
        ("Deaths", |scoreboard| scoreboard.deaths),
        ("Defenses", |scoreboard| scoreboard.defenses),
        ("Headshots", |scoreboard| scoreboard.headshots),
        ("Bonus", |scoreboard| scoreboard.bonus_points),
    ],
    [
        ("Assists", |scoreboard| scoreboard.assists),
        ("Domination", |scoreboard| scoreboard.dominations),
        ("Teleports", |scoreboard| scoreboard.teleports),
        ("Support", |scoreboard| scoreboard.support),
    ],
    [
        ("Destruction", |scoreboard| scoreboard.buildings_destroyed),
        ("Revenge", |scoreboard| scoreboard.revenges),
        ("Healing", |scoreboard| scoreboard.healing),
        ("Damage", |scoreboard| scoreboard.damage_dealt),
    ],
];

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use fragbook_core::demo::analyzer::{Class, GameSummary, PlayerSummary, Scoreboard, Team};

    use super::{
        ClassTime, Column, ScoreboardTab, Sort, Teams, class_times, first_found, main_player,
        primary_class, primary_team, round_tabs, scoreboard, steam_id, steam_profile_url,
    };

    fn player(user_id: u16, time_on_team: [usize; 2], points: u32) -> PlayerSummary {
        PlayerSummary {
            name: format!("player {user_id}"),
            steam_id: "76561197960287930".into(),
            user_id: user_id.into(),
            time_on_team,
            scoreboard: Scoreboard {
                points,
                ..Scoreboard::default()
            },
            ..PlayerSummary::default()
        }
    }

    fn ids(players: &[&PlayerSummary]) -> Vec<u16> {
        players.iter().map(|player| player.user_id.into()).collect()
    }

    #[test]
    fn test_primary_team() {
        assert_eq!(primary_team(&player(1, [10, 20], 0)), Team::Blue);
        assert_eq!(primary_team(&player(1, [20, 10], 0)), Team::Red);
        // Spectators and ties
        assert_eq!(primary_team(&player(1, [0, 0], 0)), Team::Other);
        assert_eq!(primary_team(&player(1, [5, 5], 0)), Team::Other);
    }

    #[test]
    fn test_teams() {
        let summary = GameSummary {
            players: vec![
                player(1, [10, 0], 5),
                player(2, [0, 10], 3),
                player(3, [10, 0], 9),
                player(4, [0, 0], 99),
                player(5, [0, 10], 7),
                player(6, [10, 0], 5),
            ],
            ..GameSummary::default()
        };

        let teams = Teams::of(&summary, Sort::default());

        // The most points first, and of 1 and 6, who have as many, "player 1" by name
        assert_eq!(ids(&teams.red), [3, 1, 6]);
        assert_eq!(ids(&teams.blue), [5, 2]);
        assert_eq!(ids(&teams.others), [4]);

        // Both teams by the same sort, the spectators as they were
        let teams = Teams::of(&summary, Sort::default().clicked(Column::Score));
        assert_eq!(ids(&teams.red), [1, 6, 3]);
        assert_eq!(ids(&teams.blue), [2, 5]);
        assert_eq!(ids(&teams.others), [4]);
    }

    #[test]
    fn test_others_label() {
        let label = |players: Vec<PlayerSummary>| {
            let summary = GameSummary {
                players,
                ..GameSummary::default()
            };
            Teams::of(&summary, Sort::default()).others_label()
        };
        assert_eq!(label(vec![player(1, [0, 0], 0)]), "Spectators");
        // One who played as long on each team isn't one
        assert_eq!(
            label(vec![player(1, [0, 0], 0), player(2, [5, 5], 0)]),
            "Others"
        );
        // Nobody, whom nothing shows a label for
        assert_eq!(label(vec![player(1, [0, 10], 0)]), "Spectators");
    }

    /// Names sort as the library sorts a demo's: as the search reads them, whatever their
    /// capitals, accents or styled letters, with the numbers in them in order
    #[test]
    fn test_sort_by_name() {
        let summary = GameSummary {
            players: [
                "player10",
                "Éclair",
                "player2",
                "\u{1d41d}\u{1d41a}\u{1d427}",
                "Bea",
            ]
            .into_iter()
            .zip(1..)
            .map(|(name, user_id)| PlayerSummary {
                name: name.into(),
                ..player(user_id, [10, 0], 0)
            })
            .collect(),
            ..GameSummary::default()
        };
        let by_name = Sort::default().clicked(Column::Name);
        // "𝐝𝐚𝐧" in bold letters is "dan"
        assert_eq!(ids(&Teams::of(&summary, by_name).red), [5, 4, 2, 3, 1]);
        assert_eq!(
            ids(&Teams::of(&summary, by_name.clicked(Column::Name)).red),
            [1, 3, 2, 4, 5]
        );
    }

    #[test]
    fn test_sort() {
        let with = |user_id: u16, name: &str, points: u32, kills: u32, deaths: u32| {
            let mut player = player(user_id, [10, 0], points);
            player.name = name.into();
            player.scoreboard.kills = kills;
            player.scoreboard.deaths = deaths;
            player
        };
        let summary = GameSummary {
            players: vec![
                with(1, "bravo", 10, 3, 5),
                with(2, "Alpha", 20, 3, 2),
                with(3, "charlie", 5, 7, 2),
                with(4, "alpha", 20, 1, 9),
            ],
            ..GameSummary::default()
        };
        let sorted = |sort: Sort| ids(&Teams::of(&summary, sort).red);

        // A first click: the numbers the most first, the names from A
        let kills = Sort::default().clicked(Column::Kills);
        assert_eq!(
            kills,
            Sort {
                column: Column::Kills,
                descending: true,
            }
        );
        // 1 and 2 have as many kills: 2 has more points
        assert_eq!(sorted(kills), [3, 2, 1, 4]);
        let name = kills.clicked(Column::Name);
        assert!(!name.descending);
        // Ignoring case, then "Alpha" before "alpha"
        assert_eq!(sorted(name), [2, 4, 1, 3]);

        // A second click turns the column around, but not what breaks its ties
        assert_eq!(sorted(kills.clicked(Column::Kills)), [4, 2, 1, 3]);
        assert_eq!(sorted(name.clicked(Column::Name)), [3, 1, 4, 2]);
        // And a third back
        assert_eq!(kills.clicked(Column::Kills).clicked(Column::Kills), kills);

        // 2 and 4 have as many points, and their names differ only by case
        assert_eq!(sorted(Sort::default()), [2, 4, 1, 3]);
        // 2 and 3 have as many deaths, and 2 more points
        assert_eq!(
            sorted(Sort::default().clicked(Column::Deaths)),
            [4, 1, 2, 3]
        );
        assert_eq!(
            sorted(
                Sort::default()
                    .clicked(Column::Deaths)
                    .clicked(Column::Deaths)
            ),
            [2, 3, 1, 4]
        );
    }

    #[test]
    fn test_primary_class() {
        let mut scout = player(1, [0, 0], 0);
        assert_eq!(primary_class(&scout), None);

        scout.time_on_class = [5, 0, 0, 0, 0, 0, 0, 0, 5];
        assert_eq!(primary_class(&scout), Some(Class::Scout));
        scout.time_on_class = [5, 0, 0, 0, 0, 0, 0, 0, 6];
        assert_eq!(primary_class(&scout), Some(Class::Engineer));
    }

    #[test]
    fn test_class_times() {
        let mut medic = player(1, [0, 0], 0);
        // 0.015 s per tick: 1 s is 66.7 ticks
        medic.time_on_class = [0, 60, 4000, 0, 6000, 0, 0, 0, 0];

        let times = class_times(&medic, 0.015);

        assert_eq!(
            times,
            [
                ClassTime {
                    class: Class::Medic,
                    fraction: 6000.0 / 10060.0,
                    tooltip: "Medic: 1 minute".into(),
                },
                ClassTime {
                    class: Class::Soldier,
                    fraction: 4000.0 / 10060.0,
                    tooltip: "Soldier: 1 minute".into(),
                },
            ]
        );
        assert_eq!(class_times(&player(1, [0, 0], 0), 0.015), []);
    }

    #[test]
    fn test_main_player() {
        let mut summary = GameSummary {
            players: vec![player(1, [0, 0], 0), player(2, [0, 0], 0)],
            local_user_id: 2u16.into(),
            ..GameSummary::default()
        };
        assert_eq!(
            main_player(&summary).map(|player| player.user_id),
            Some(2u16.into())
        );

        summary.local_user_id = 9u16.into();
        assert_eq!(
            main_player(&summary).map(|player| player.user_id),
            Some(1u16.into())
        );

        summary.players.clear();
        assert_eq!(main_player(&summary), None);
    }

    #[test]
    fn test_first_found() {
        let mut summary = GameSummary {
            // 3 and 1 have as many points, more than 2 and the recorder, 4
            players: vec![
                player(3, [0, 0], 10),
                player(2, [0, 0], 5),
                player(1, [0, 0], 10),
                player(4, [0, 0], 0),
            ],
            local_user_id: 4u16.into(),
            ..GameSummary::default()
        };
        let first = |summary: &GameSummary, found: &[usize]| {
            first_found(summary, found).map(|player| player.user_id)
        };

        // The most points, and of those with as many, the first by name, as the tables have them
        assert_eq!(first(&summary, &[1, 0]), Some(3u16.into()));
        assert_eq!(first(&summary, &[0, 1, 2]), Some(1u16.into()));
        // The recorder, whatever their points
        assert_eq!(first(&summary, &[0, 3]), Some(4u16.into()));
        // Nobody, and an index of no player
        assert_eq!(first(&summary, &[]), None);
        assert_eq!(first(&summary, &[9]), None);

        // By name, not by who joined first
        for (player, name) in summary.players.iter_mut().zip(["amy", "bob", "zed"]) {
            player.name = name.into();
        }
        assert_eq!(first(&summary, &[0, 1, 2]), Some(3u16.into()));
    }

    #[test]
    fn test_scoreboards() {
        let mut player = player(1, [0, 0], 10);
        let round = Scoreboard {
            points: 4,
            ..Scoreboard::default()
        };
        player.round_scoreboards = HashMap::from([(1, round.clone())]);
        let summary = GameSummary {
            num_rounds: 2,
            ..GameSummary::default()
        };

        let tabs: Vec<_> = round_tabs(&summary, &player)
            .into_iter()
            .map(|tab| (tab.label, tab.enabled))
            .collect();
        assert_eq!(tabs, [("Round 1".into(), false), ("Round 2".into(), true)]);

        assert_eq!(
            scoreboard(&player, ScoreboardTab::Round(1)),
            (&round, ScoreboardTab::Round(1))
        );
        // A round without a scoreboard falls back to the match
        assert_eq!(
            scoreboard(&player, ScoreboardTab::Round(0)),
            (&player.scoreboard, ScoreboardTab::Match)
        );
    }

    #[test]
    fn test_steam_profile_url() {
        let mut bot = player(1, [0, 0], 0);
        assert_eq!(steam_id(&bot), Some("76561197960287930"));
        assert_eq!(
            steam_profile_url(&bot).as_deref(),
            Some("https://steamcommunity.com/profiles/76561197960287930")
        );

        bot.steam_id = "0".into();
        assert_eq!(steam_id(&bot), None);
        assert_eq!(steam_profile_url(&bot), None);
    }
}
