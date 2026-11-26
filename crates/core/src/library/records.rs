//! What the library keeps of each player of a parsed demo, made from its summary
//!
//! - The counts the scoreboard has come from it. `airshots` counts the `Airshot` highlights,
//!   which a POV demo has for the recorder only, but not `CrossbowAirshot`: `crossbow_heal` gives
//!   its players' user IDs in a byte each, which is wrong on servers past 255.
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

use std::collections::{HashMap, HashSet};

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

/// What a player did through the highlights
#[derive(Default)]
struct Tally {
    /// Kills in this life
    streak: u32,
    /// The `killer_life` of the player's last kill
    life: u32,
    longest_streak: u32,
    airshots: u32,
    chat: Unique,
    kill_kinds: Unique,
}

/// Lines, each once, in the order first seen
#[derive(Default)]
struct Unique {
    lines: Vec<String>,
    seen: HashSet<String>,
}

impl Unique {
    fn add(&mut self, line: String) {
        if !self.seen.contains(&line) {
            self.seen.insert(line.clone());
            self.lines.push(line);
        }
    }

    /// One per line
    fn joined(&self) -> String {
        self.lines.join("\n")
    }
}

/// The players of `summary`, as the library keeps them
pub(super) fn records(summary: &GameSummary) -> Vec<PlayerRecord> {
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
                Count::Airshots => tally.airshots,
                Count::Streak => tally.longest_streak,
            });
            PlayerRecord {
                steam_id: player.steam_id.parse().unwrap_or_default(),
                name: player.name.clone(),
                names: names.join("\n"),
                class_seconds,
                is_recorder: !summary.is_stv && player.user_id == summary.local_user_id,
                counts,
                chat: tally.chat.joined(),
                kill_kinds: tally.kill_kinds.joined(),
            }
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
    for highlight in &summary.highlights {
        match &highlight.event {
            Highlight::Kill { feign: true, .. } => {}
            Highlight::Kill {
                killer,
                victim,
                weapon,
                kill_icon,
                drop,
                airshot,
                victim_class,
                item,
                weapon_id,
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
                        tally.streak = 0;
                    }
                    tally.streak += 1;
                    tally.longest_streak = tally.longest_streak.max(tally.streak);
                    let item = kill_item_name(*item, *weapon_id, weapon);
                    tally.kill_kinds.add(kind_of_kill(
                        *victim_class,
                        kill_icon,
                        weapon,
                        item,
                        *drop,
                        *airshot,
                    ));
                }
                if let Some(tally) = victim.and_then(|victim| tallies.get_mut(victim)) {
                    tally.streak = 0;
                }
            }
            Highlight::RoundStart { .. } => {
                for tally in &mut tallies {
                    tally.streak = 0;
                }
            }
            Highlight::PlayerTeamChange { player, .. }
            | Highlight::PlayerDisconnected { player, .. } => {
                if let Some(tally) = player_of(player).and_then(|player| tallies.get_mut(player)) {
                    tally.streak = 0;
                }
            }
            Highlight::Airshot { attacker, .. } => {
                if let Some(tally) = player_of(attacker).and_then(|player| tallies.get_mut(player))
                {
                    tally.airshots += 1;
                }
            }
            Highlight::ChatMessage { sender, text } => {
                let line = fold(text);
                if let Some(tally) = player_of(sender).and_then(|player| tallies.get_mut(player))
                    && !line.is_empty()
                {
                    tally.chat.add(line);
                }
            }
            _ => {}
        }
    }
    tallies
}

/// A kind of kill as `search::Player::kill_kinds` has it: the victim's class, then its names
fn kind_of_kill(
    victim_class: u8,
    kill_icon: &str,
    weapon: &str,
    item: Option<&str>,
    drop: bool,
    airshot: bool,
) -> String {
    let mut names = vec![kill_name(kill_icon)];
    let mut add = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    add(kill_name(weapon));
    if let Some(item) = item {
        add(kill_name(item));
    }
    if drop {
        add("drop".to_owned());
    }
    if airshot {
        add("airshot".to_owned());
    }
    // A class as the game numbers them is a digit
    let victim_class = if victim_class <= 9 { victim_class } else { 0 };
    format!("{victim_class}\t{}", names.join("\t"))
}

#[cfg(test)]
mod tests {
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

    fn snapshot(user_id: u16) -> HighlightPlayerSnapshot {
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

    fn chat(sender: u16, text: &str) -> Highlight {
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
