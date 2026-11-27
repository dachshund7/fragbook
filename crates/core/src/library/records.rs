//! What the library keeps of each player of a parsed demo, made from its summary
//!
//! - The counts the scoreboard has come from it. `airshots` counts the `Airshot` highlights,
//!   which a POV demo has for the recorder only, but not `CrossbowAirshot`: `crossbow_heal` gives
//!   its players' user IDs in a byte each, which is wrong on servers past 255.
//! - The kinds of kill, `airshots` and `streak` leave out the warm-ups
//!   ([`GameSummary::warm_ups`]), as the scoreboard does: their kills and airshots are no kind of
//!   kill and count for no streak. Their chat is kept, for `chat:`.
//! - `streak` is the most kills a player made in one life, counted from the kills, as the game's
//!   own counter (`kill_streak_total`) counts only with a Killstreak Kit: about half the kills of
//!   987 demos had it at 0. A life ends at the player's death, a round's start, their change of
//!   team and their leaving. Kills made after dying (a sentry's, a rocket that landed later)
//!   count from the death until the player spawns again, as the game's counter has them, by the
//!   kills' `killer_life`. A feign death is neither a kill nor a death.
//! - Highlights name players by the user ID they had then, which [`GameSummary::aliases`] maps to
//!   the one a player who reconnected has last. Highlights of no player in the summary, such as a
//!   death to the world, count for no one.
//! - Chat is each line a player said, folded, once.
//! - The kinds of kill a player made are their kills but feign deaths and suicides, each kind
//!   once: the victim's class, and the names `kill:` looks for, the kill icon, the weapon, the
//!   name of the weapon that made it, by the item held or the icon (see [`weapons`]), and the
//!   marks `drop` and `airshot`.
//! - What a search found is shown by the highlights it came from ([`Sources`]): each line and
//!   kind of kill, a player's `Airshot`s, and the kills of each of their streaks.

use std::collections::HashMap;

use crate::{
    demo::analyzer::{
        GameSummary, Highlight, HighlightPlayerSnapshot, UserId, tick_seconds,
        weapons::kill_item_name,
    },
    search::{Count, fold, kill_name},
};

/// A player's row in `players`, with their `player_text`
#[derive(Debug, Default, PartialEq)]
pub(super) struct PlayerRecord {
    /// 0 for a bot
    pub(super) steam_id: i64,
    /// The name they had last
    pub(super) name: String,
    /// Every name they had, folded, one per line
    pub(super) names: String,
    /// Seconds played as each class, as nine little-endian `f64`s
    pub(super) class_seconds: Vec<u8>,
    pub(super) is_recorder: bool,
    /// By [`Count::index`]
    pub(super) counts: [u32; Count::ALL.len()],
    /// The lines they said, folded, each once, one per line
    pub(super) chat: String,
    /// The kinds of kill they made, each once, one per line, as `search::Player::kill_kinds` has them
    pub(super) kill_kinds: String,
}

/// What a player did through the highlights, by the indices of the highlights
#[derive(Default)]
struct Tally {
    /// The kills of the streak going on
    streak: Vec<usize>,
    /// The `killer_life` of the player's last kill
    life: u32,
    /// The kills of each streak that ended
    streaks: Vec<Vec<usize>>,
    airshots: Vec<usize>,
    chat: Unique,
    kill_kinds: Unique,
}

impl Tally {
    /// Ends the streak going on, if any
    fn end_streak(&mut self) {
        if !self.streak.is_empty() {
            self.streaks.push(std::mem::take(&mut self.streak));
        }
    }

    fn longest_streak(&self) -> u32 {
        let longest = self.streaks.iter().map(Vec::len).max().unwrap_or(0);
        u32::try_from(longest).unwrap_or(u32::MAX)
    }

    fn airshots(&self) -> u32 {
        u32::try_from(self.airshots.len()).unwrap_or(u32::MAX)
    }
}

/// Lines, each once, in the order first seen, with the highlights each came from
#[derive(Default)]
struct Unique {
    lines: Vec<String>,
    /// By line, the indices of the highlights it came from, in order
    sources: Vec<Vec<usize>>,
    /// The index of each line
    seen: HashMap<String, usize>,
}

impl Unique {
    /// Adds `line`, which the highlight at `highlight` gave
    fn add(&mut self, line: String, highlight: usize) {
        if let Some(sources) = self
            .seen
            .get(&line)
            .and_then(|&index| self.sources.get_mut(index))
        {
            sources.push(highlight);
        } else {
            self.seen.insert(line.clone(), self.lines.len());
            self.lines.push(line);
            self.sources.push(vec![highlight]);
        }
    }

    /// One per line
    fn joined(&self) -> String {
        self.lines.join("\n")
    }
}

/// The highlights that what a player did came from, by their indices in the summary's
/// highlights, in order
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Sources {
    /// For each line of their record's `chat`, those that gave it
    pub(super) chat: Vec<Vec<usize>>,
    /// For each line of their record's `kill_kinds`, those that gave it
    pub(super) kill_kinds: Vec<Vec<usize>>,
    /// Their `Airshot`s, which `airshots` counts
    pub(super) airshots: Vec<usize>,
    /// The kills of each of their streaks, in order, of which `streak` is the longest
    pub(super) streaks: Vec<Vec<usize>>,
}

/// The players of `summary`, as the library keeps them
pub(super) fn records(summary: &GameSummary) -> Vec<PlayerRecord> {
    records_with_sources(summary)
        .into_iter()
        .map(|(record, _sources)| record)
        .collect()
}

/// The players of `summary`, as the library keeps them, with the highlights their items came from
pub(super) fn records_with_sources(summary: &GameSummary) -> Vec<(PlayerRecord, Sources)> {
    let tick_seconds = tick_seconds(summary.interval_per_tick);
    summary
        .players
        .iter()
        .zip(tallies(summary))
        .map(|(player, tally)| {
            let names: Vec<String> = player.names.iter().map(|name| fold(name)).collect();
            let mut class_seconds = Vec::with_capacity(9 * 8);
            for ticks in player.time_on_class {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a count of ticks, far below 2^52"
                )]
                let seconds = ticks as f64 * tick_seconds;
                class_seconds.extend_from_slice(&seconds.to_le_bytes());
            }
            let scoreboard = &player.scoreboard;
            let counts = Count::ALL.map(|count| match count {
                Count::Kills => scoreboard.kills,
                Count::Deaths => scoreboard.deaths,
                Count::Assists => scoreboard.assists,
                Count::Ubers => scoreboard.ubercharges,
                Count::Headshots => scoreboard.headshots,
                Count::Backstabs => scoreboard.backstabs,
                Count::Dominations => scoreboard.dominations,
                Count::Airshots => tally.airshots(),
                Count::Streak => tally.longest_streak(),
            });
            let record = PlayerRecord {
                steam_id: player.steam_id.parse().unwrap_or_default(),
                name: player.name.clone(),
                names: names.join("\n"),
                class_seconds,
                is_recorder: !summary.is_stv && player.user_id == summary.local_user_id,
                counts,
                chat: tally.chat.joined(),
                kill_kinds: tally.kill_kinds.joined(),
            };
            let sources = Sources {
                chat: tally.chat.sources,
                kill_kinds: tally.kill_kinds.sources,
                airshots: tally.airshots,
                streaks: tally.streaks,
            };
            (record, sources)
        })
        .collect()
}

/// What each player of `summary` did through its highlights, in the order of its players
fn tallies(summary: &GameSummary) -> Vec<Tally> {
    let index: HashMap<UserId, usize> = summary
        .players
        .iter()
        .enumerate()
        .map(|(index, player)| (player.user_id, index))
        .collect();
    let player_of = |snapshot: &HighlightPlayerSnapshot| {
        let user_id = summary
            .aliases
            .get(&snapshot.user_id)
            .copied()
            .unwrap_or(snapshot.user_id);
        index.get(&user_id).copied()
    };

    let mut tallies: Vec<Tally> = summary.players.iter().map(|_| Tally::default()).collect();
    for (index, highlight) in summary.highlights.iter().enumerate() {
        let warm_up = summary.in_warm_up(highlight.tick);
        match &highlight.event {
            Highlight::Kill { feign: true, .. } => {}
            Highlight::Kill {
                killer,
                victim,
                victim_class,
                killer_life,
                ..
            } => {
                let (killer, victim) = (player_of(killer), player_of(victim));
                if let Some(tally) = killer
                    .filter(|_| killer != victim)
                    .and_then(|killer| tallies.get_mut(killer))
                {
                    // They spawned since their last kill
                    if tally.life != *killer_life {
                        tally.life = *killer_life;
                        tally.end_streak();
                    }
                    if !warm_up {
                        tally.streak.push(index);
                        let kind = kind_of_kill(*victim_class, &kill_names(&highlight.event));
                        tally.kill_kinds.add(kind, index);
                    }
                }
                if let Some(tally) = victim.and_then(|victim| tallies.get_mut(victim)) {
                    tally.end_streak();
                }
            }
            Highlight::RoundStart { .. } => {
                for tally in &mut tallies {
                    tally.end_streak();
                }
            }
            Highlight::PlayerTeamChange { player, .. }
            | Highlight::PlayerDisconnected { player, .. } => {
                if let Some(tally) = player_of(player).and_then(|player| tallies.get_mut(player)) {
                    tally.end_streak();
                }
            }
            Highlight::Airshot { attacker, .. } if !warm_up => {
                if let Some(tally) = player_of(attacker).and_then(|player| tallies.get_mut(player))
                {
                    tally.airshots.push(index);
                }
            }
            Highlight::ChatMessage { sender, text } => {
                let line = fold(text);
                if let Some(tally) = player_of(sender).and_then(|player| tallies.get_mut(player))
                    && !line.is_empty()
                {
                    tally.chat.add(line, index);
                }
            }
            _ => {}
        }
    }
    for tally in &mut tallies {
        tally.end_streak();
    }
    tallies
}

/// The names `kill:` finds a kill by, each once, as [`kill_name`] folds them, in order: its kill
/// icon's, its weapon's as the kill feed has it, the name of the weapon that made it, by the item
/// held or the icon (see [`weapons`](crate::demo::analyzer::weapons)), and the marks `drop` and
/// `airshot`. Empty for a highlight that isn't a kill. A feign death has them too, though it's no
/// kind of kill a player made.
#[must_use]
pub fn kill_names(highlight: &Highlight) -> Vec<String> {
    let Highlight::Kill {
        weapon,
        kill_icon,
        drop,
        airshot,
        item,
        weapon_id,
        ..
    } = highlight
    else {
        return Vec::new();
    };
    let mut names = vec![kill_name(kill_icon)];
    let mut add = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    add(kill_name(weapon));
    if let Some(item) = kill_item_name(*item, *weapon_id, weapon) {
        add(kill_name(item));
    }
    if *drop {
        add("drop".to_owned());
    }
    if *airshot {
        add("airshot".to_owned());
    }
    names
}

/// A kind of kill as `search::Player::kill_kinds` has it: the victim's class, then its names
fn kind_of_kill(victim_class: u8, names: &[String]) -> String {
    // A class as the game numbers them is a digit
    let victim_class = if victim_class <= 9 { victim_class } else { 0 };
    format!("{victim_class}\t{}", names.join("\t"))
}

#[cfg(test)]
pub(crate) mod tests {
    #![expect(clippy::indexing_slicing, reason = "tests index what they just built")]

    use std::collections::HashMap;

    use super::records;
    use crate::{
        demo::analyzer::{
            GameSummary, Highlight, HighlightEvent, HighlightPlayerSnapshot, PlayerSummary,
            Scoreboard, Team, UserId,
        },
        search::Count,
    };

    pub(crate) fn snapshot(user_id: u16) -> HighlightPlayerSnapshot {
        HighlightPlayerSnapshot {
            user_id: user_id.into(),
            name: format!("player {user_id}"),
            team: Team::Red,
        }
    }

    fn kill(killer: u16, victim: u16) -> Highlight {
        Highlight::Kill {
            killer: snapshot(killer),
            assister: None,
            victim: snapshot(victim),
            weapon: "knife".into(),
            kill_icon: "backstab".into(),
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

    /// A kill in the killer's `life`th life, by their spawns
    fn kill_in_life(killer: u16, victim: u16, life: u32) -> Highlight {
        let mut highlight = kill(killer, victim);
        if let Highlight::Kill { killer_life, .. } = &mut highlight {
            *killer_life = life;
        }
        highlight
    }

    fn feign(killer: u16, victim: u16) -> Highlight {
        let mut highlight = kill(killer, victim);
        if let Highlight::Kill { feign, .. } = &mut highlight {
            *feign = true;
        }
        highlight
    }

    pub(crate) fn chat(sender: u16, text: &str) -> Highlight {
        Highlight::ChatMessage {
            sender: snapshot(sender),
            text: text.into(),
        }
    }

    /// Players 1, 2 and 3, of whom 3 had the user ID 9 before reconnecting
    fn summary(highlights: Vec<Highlight>) -> GameSummary {
        let player = |user_id: u16| PlayerSummary {
            user_id: user_id.into(),
            name: format!("player {user_id}"),
            names: vec![format!("Player {user_id}")],
            steam_id: format!("7656119800000000{user_id}"),
            scoreboard: Scoreboard {
                kills: 10 * u32::from(user_id),
                ubercharges: u32::from(user_id),
                ..Scoreboard::default()
            },
            ..PlayerSummary::default()
        };
        GameSummary {
            players: vec![player(1), player(2), player(3)],
            highlights: highlights
                .into_iter()
                .map(|event| HighlightEvent {
                    tick: 0u32.into(),
                    event,
                })
                .collect(),
            aliases: HashMap::from([(UserId::from(9u16), UserId::from(3u16))]),
            ..GameSummary::default()
        }
    }

    fn streaks(highlights: Vec<Highlight>) -> Vec<u32> {
        records(&summary(highlights))
            .iter()
            .map(|record| record.counts[Count::Streak.index()])
            .collect()
    }

    #[test]
    fn test_counts_come_from_the_scoreboard() {
        let records = records(&summary(Vec::new()));
        assert_eq!(records[1].counts[Count::Kills.index()], 20);
        assert_eq!(records[1].counts[Count::Ubers.index()], 2);
        assert_eq!(records[1].counts[Count::Deaths.index()], 0);
        assert_eq!(records[1].steam_id, 76_561_198_000_000_002);
        assert_eq!(records[1].names, "player 2");
    }

    #[test]
    fn test_a_streak_is_the_most_kills_in_one_life() {
        // Player 1 kills three, dies, then kills two
        assert_eq!(
            streaks(vec![
                kill(1, 2),
                kill(1, 3),
                kill(1, 2),
                kill(2, 1),
                kill(1, 2),
                kill(1, 3)
            ]),
            [3, 1, 0]
        );
        // A round's start, a change of team and leaving end a life
        assert_eq!(
            streaks(vec![
                kill(1, 2),
                Highlight::RoundStart { full_reset: false },
                kill(1, 2),
                Highlight::PlayerTeamChange {
                    player: snapshot(1),
                    team: Team::Blue
                },
                kill(1, 2),
                Highlight::PlayerDisconnected {
                    player: snapshot(1),
                    reason: String::new()
                },
                kill(1, 2),
            ]),
            [1, 0, 0]
        );
        // A suicide is a death, not a kill, and a feign death neither
        assert_eq!(streaks(vec![kill(1, 2), kill(1, 1), kill(1, 2)]), [1, 0, 0]);
        assert_eq!(
            streaks(vec![kill(1, 2), feign(3, 1), feign(1, 2), kill(1, 2)]),
            [2, 0, 0]
        );
        // A death to the world ends it too; the world isn't a player
        assert_eq!(streaks(vec![kill(1, 2), kill(0, 1), kill(1, 2)]), [1, 0, 0]);
    }

    #[test]
    fn test_kills_made_while_dead_end_at_the_next_spawn() {
        // Player 1 kills two in their first life and dies. Their sentry kills two, and once they
        // spawn again, they kill one: neither adds to the next life's
        assert_eq!(
            streaks(vec![
                kill_in_life(1, 2, 1),
                kill_in_life(1, 3, 1),
                kill(2, 1),
                kill_in_life(1, 2, 1),
                kill_in_life(1, 3, 1),
                kill_in_life(1, 2, 2),
            ]),
            [2, 1, 0]
        );
        // The sentry's three are a streak of their own, as the game counts them
        assert_eq!(
            streaks(vec![
                kill_in_life(1, 2, 1),
                kill(2, 1),
                kill_in_life(1, 2, 1),
                kill_in_life(1, 3, 1),
                kill_in_life(1, 2, 1),
                kill_in_life(1, 3, 2),
            ]),
            [3, 1, 0]
        );
        // A life without kills between
        assert_eq!(
            streaks(vec![
                kill_in_life(1, 2, 1),
                kill_in_life(1, 3, 3),
                kill_in_life(1, 2, 3),
            ]),
            [2, 0, 0]
        );
    }

    #[test]
    fn test_warm_ups_count_for_no_kill_streak_or_airshot() {
        let airshot = |attacker| Highlight::Airshot {
            attacker: snapshot(attacker),
            victim: snapshot(2),
        };
        let mut headshot = kill(1, 3);
        if let Highlight::Kill { kill_icon, .. } = &mut headshot {
            *kill_icon = "headshot".into();
        }
        // The highlights at ticks 0, 10, 20 and so on, of which the first four are in a warm-up
        let mut summary = summary(vec![
            kill(1, 2),
            headshot,
            airshot(1),
            chat(1, "gg"),
            Highlight::RoundStart { full_reset: true },
            kill(1, 2),
            airshot(1),
        ]);
        for (tick, highlight) in (0u32..).step_by(10).zip(&mut summary.highlights) {
            highlight.tick = tick.into();
        }
        summary.warm_ups = vec![0u32.into()..40u32.into()];

        let records = records(&summary);
        assert_eq!(records[0].counts[Count::Streak.index()], 1);
        assert_eq!(records[0].counts[Count::Airshots.index()], 1);
        // Not the headshot, but what they said
        assert_eq!(records[0].kill_kinds, "0\tbackstab\tknife");
        assert_eq!(records[0].chat, "gg");
    }

    #[test]
    fn test_highlights_follow_a_player_who_reconnected() {
        // Player 3 under the user ID they had before
        let records = records(&summary(vec![
            kill(9, 1),
            kill(9, 2),
            Highlight::Airshot {
                attacker: snapshot(9),
                victim: snapshot(1),
            },
            chat(9, "hello"),
        ]));
        assert_eq!(records[2].counts[Count::Streak.index()], 2);
        assert_eq!(records[2].counts[Count::Airshots.index()], 1);
        assert_eq!(records[2].chat, "hello");
    }

    #[test]
    fn test_airshots_leave_the_crossbows_out() {
        let records = records(&summary(vec![
            Highlight::Airshot {
                attacker: snapshot(1),
                victim: snapshot(2),
            },
            Highlight::CrossbowAirshot {
                healer: snapshot(1),
                target: snapshot(3),
            },
        ]));
        assert_eq!(records[0].counts[Count::Airshots.index()], 1);
    }

    #[test]
    fn test_the_kinds_of_kill() {
        let kill_of = |victim_class, item, weapon_id, drop| {
            let mut highlight = kill(1, 2);
            if let Highlight::Kill {
                victim_class: class,
                item: kill_item,
                weapon_id: id,
                drop: kill_drop,
                ..
            } = &mut highlight
            {
                (*class, *kill_item, *id, *kill_drop) = (victim_class, item, weapon_id, drop);
            }
            highlight
        };
        let records = records(&summary(vec![
            // A backstab of a medic with the Black Rose, as the Knife's kind, a drop, twice
            kill_of(5, Some(727), 7, true),
            kill_of(5, Some(727), 7, true),
            // Without a kind of weapon, whose item isn't named
            kill_of(1, Some(4), 0, false),
            // Neither a feign death nor a suicide is a kill
            feign(1, 3),
            kill(1, 1),
            kill(2, 1),
        ]));
        assert_eq!(
            records[0].kill_kinds,
            "5\tbackstab\tknife\tblack rose\tdrop\n1\tbackstab\tknife"
        );
        assert_eq!(records[1].kill_kinds, "0\tbackstab\tknife");
        assert_eq!(records[2].kill_kinds, "");
    }

    #[test]
    fn test_chat_is_each_line_once_folded() {
        let records = records(&summary(vec![
            chat(1, "GG  WP"),
            chat(1, "gg wp"),
            chat(1, "  "),
            chat(1, "nice shot"),
            chat(2, "gg"),
            // Nobody in the summary
            chat(7, "console"),
        ]));
        assert_eq!(records[0].chat, "gg wp\nnice shot");
        assert_eq!(records[1].chat, "gg");
        assert_eq!(records[2].chat, "");
    }
}
