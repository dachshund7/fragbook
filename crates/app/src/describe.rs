//! The timeline's rows: each highlight as a sentence of segments, which the UIs draw
//!
//! Kills and captures align right, as in the game's kill feed. Chat and connection messages align
//! left, and the rest are centered. Segments hold their own spaces, so a UI draws them next to each
//! other without gaps.

use std::{borrow::Cow, collections::HashMap, sync::LazyLock};

use fragbook_core::demo::analyzer::{Highlight, HighlightPlayerSnapshot, Medigun, Team};

/// Where a row's sentence sits
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A part of a row's sentence
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Text(Cow<'static, str>),
    /// A player's name, in their team's color
    Player {
        name: String,
        team: Team,
    },
    /// A team's name ([`team_name`]), in its color
    Team(Team),
    /// A kill icon by the game's name for it, such as `tf_projectile_rocket`. Names without an
    /// icon show a skull.
    KillIcon(String),
    /// The killstreak icon with the count before it. Never 0.
    Killstreak(u32),
    /// Dimmed text, with a tooltip that explains it
    Note {
        text: &'static str,
        tooltip: &'static str,
    },
}

impl Segment {
    /// What its tooltip says, if it has one: a text's own, for a window too narrow to show all of
    /// a long chat message, and a note's explanation
    #[must_use]
    pub fn tooltip(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(&**text).filter(|text| !text.trim().is_empty()),
            Self::Note { tooltip, .. } => Some(tooltip),
            Self::Player { .. } | Self::Team(_) | Self::KillIcon(_) | Self::Killstreak(_) => None,
        }
    }
}

/// A highlight as a row of the timeline
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub align: Align,
    pub segments: Vec<Segment>,
}

impl Row {
    /// What the row says, as plain text: its players' and teams' names, its notes and its
    /// killstreak's count with the rest, but not its kill icons, which are only pictures
    #[must_use]
    pub fn text(&self) -> String {
        let mut text = String::new();
        for segment in &self.segments {
            match segment {
                Segment::Text(part) => text.push_str(part),
                Segment::Player { name, .. } => text.push_str(name),
                Segment::Team(team) => text.push_str(team_name(*team)),
                Segment::Note { text: note, .. } => text.push_str(note),
                Segment::Killstreak(streak) => text.push_str(&streak.to_string()),
                Segment::KillIcon(_) => text.push(' '),
            }
        }
        text
    }
}

/// The name the game gives a team
#[must_use]
pub const fn team_name(team: Team) -> &'static str {
    match team {
        Team::Red => "RED",
        Team::Blue => "BLU",
        Team::Spectator => "SPECTATOR",
        Team::Other => "OTHER",
    }
}

/// The name of a capture point, from its `#` localization key, or the key itself for a point
/// without a known name
#[must_use]
pub fn capture_point_name(point_name: &str) -> &str {
    // English names by key, from the game's localization files
    static NAMES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        // Beside the images in `crates/assets`, though only this crate reads them
        serde_json::from_str(include_str!(
            "../../assets/translations/capture_points.json"
        ))
        .unwrap_or_else(|error| {
            log::error!("Could not read the capture point names: {error}");
            HashMap::new()
        })
    });

    // The key starts with `#`, which the table leaves out
    let mut key = point_name.chars();
    key.next();

    NAMES.get(key.as_str()).map_or(point_name, String::as_str)
}

fn text(text: impl Into<Cow<'static, str>>) -> Segment {
    Segment::Text(text.into())
}

fn player(snapshot: &HighlightPlayerSnapshot) -> Segment {
    Segment::Player {
        name: snapshot.name.clone(),
        team: snapshot.team,
    }
}

/// The row for `highlight`
#[must_use]
#[expect(clippy::too_many_lines, reason = "an arm for each kind of highlight")]
pub fn describe(highlight: &Highlight) -> Row {
    use Align::{Center, Left, Right};

    let (align, segments) = match highlight {
        Highlight::Kill {
            killer,
            assister,
            victim,
            kill_icon,
            streak,
            drop,
            airshot,
            feign,
            ..
        } => {
            let kill = Kill {
                killer,
                assister: assister.as_ref(),
                victim,
                icon: kill_icon,
                streak: u32::try_from(*streak).unwrap_or(u32::MAX),
                notes: [*drop, *airshot, *feign],
            };
            (Right, kill.describe())
        }
        Highlight::KillStreak {
            player: streaker,
            streak,
        } => (
            Center,
            vec![
                player(streaker),
                text(killstreak_message(*streak)),
                Segment::Killstreak(u32::from(*streak)),
            ],
        ),
        Highlight::KillStreakEnded {
            killer,
            victim,
            streak,
        } => {
            let mut segments = if killer.user_id == victim.user_id {
                vec![player(killer), text(" ended their own killstreak")]
            } else {
                vec![
                    player(killer),
                    text(" ended "),
                    player(victim),
                    text("'s killstreak"),
                ]
            };
            segments.extend(killstreak(u32::from(*streak)));
            (Center, segments)
        }
        Highlight::ChatMessage {
            sender,
            text: message,
        } => (
            Left,
            vec![player(sender), text(": "), text(message.clone())],
        ),
        Highlight::Message { text: message } => {
            let message = match message.as_str() {
                "#TF_TeamsSwitched" => "Teams have been switched.".into(),
                message => message.to_owned(),
            };
            (Center, vec![text(message)])
        }
        Highlight::Airshot { attacker, victim } => (
            Center,
            vec![text(format!(
                "AIRSHOT: {} airshot {}",
                attacker.name, victim.name
            ))],
        ),
        Highlight::CrossbowAirshot { healer, target } => (
            Center,
            vec![text(format!(
                "AIRSHOT: {} airshot {}",
                healer.name, target.name
            ))],
        ),
        Highlight::PointCaptured {
            point_name,
            capturing_team,
            cappers,
        } => {
            let mut segments = joined_players(cappers);
            segments.push(text(" "));
            // The icons are the game's own, in its colors
            match capturing_team {
                2 => segments.push(Segment::KillIcon("redcapture".into())),
                3 => segments.push(Segment::KillIcon("bluecapture".into())),
                _ => {}
            }
            segments.push(text(format!("captured {}", capture_point_name(point_name))));
            (Right, segments)
        }
        Highlight::Uber {
            medic,
            target,
            medigun,
        } => {
            // The game calls every medigun's charge an ÜberCharge
            let charge = match medigun.map(Medigun::of) {
                Some(Medigun::Kritzkrieg) => " deployed a Kritzkrieg ÜberCharge",
                Some(Medigun::QuickFix) => " deployed a Quick-Fix ÜberCharge",
                Some(Medigun::Vaccinator) => " deployed a Vaccinator ÜberCharge",
                Some(Medigun::MediGun) | None => " deployed an ÜberCharge",
            };
            let mut segments = vec![player(medic), text(charge)];
            if let Some(target) = target {
                segments.extend([text(" on "), player(target)]);
            }
            (Right, segments)
        }
        Highlight::RoundStalemate { .. } => (Center, vec![text("Round ended in a stalemate")]),
        Highlight::SuddenDeath { .. } => (Center, vec![text("Sudden death")]),
        Highlight::RoundStart { .. } => (Center, vec![text("New round started")]),
        Highlight::RoundWin { winner } => {
            (Center, vec![Segment::Team(*winner), text(" won the round")])
        }
        Highlight::PlayerConnected { player } => (
            Left,
            vec![text(format!("{} has joined the game", player.name))],
        ),
        Highlight::PlayerDisconnected { player, reason } => {
            let reason = match reason.as_str() {
                "#TF_MM_Generic_Kicked" => "Removed from match by system",
                "#TF_Idle_kicked" => "Kicked due to inactivity",
                reason => reason,
            };
            (
                Left,
                vec![text(format!("{} left the game ({reason})", player.name))],
            )
        }
        Highlight::NameChange { old, new, .. } => {
            (Left, vec![text(format!("{old} changed name to {new}"))])
        }
        Highlight::PlayerTeamChange { player, team } => (
            Left,
            vec![
                text(format!("{} has joined team ", player.name)),
                Segment::Team(*team),
            ],
        ),
        Highlight::Pause { pause } => (
            Center,
            vec![text(if *pause {
                "Game paused."
            } else {
                "Game resumed."
            })],
        ),
    };

    Row { align, segments }
}

/// The fields of a [`Highlight::Kill`] that its row shows
struct Kill<'a> {
    killer: &'a HighlightPlayerSnapshot,
    assister: Option<&'a HighlightPlayerSnapshot>,
    victim: &'a HighlightPlayerSnapshot,
    icon: &'a str,
    streak: u32,
    /// Whether it was a drop, an airshot and a feign death, in the order of [`Self::NOTES`]
    notes: [bool; 3],
}

impl Kill<'_> {
    const NOTES: [(&'static str, &'static str); 3] = [
        ("(drop)", "The medic died with an ÜberCharge ready"),
        ("(airshot)", "Killed while blast jumping"),
        ("(feign death)", "Faked with the Dead Ringer: nobody died"),
    ];

    fn describe(&self) -> Vec<Segment> {
        let killer = player(self.killer);
        let victim = player(self.victim);

        // Deaths that the game describes in words rather than with an icon
        match self.icon {
            "#fall" => return vec![victim, text(" fell to a clumsy, painful death")],
            "#suicide" => return vec![victim, text(" bid farewell, cruel world!")],
            "#assisted_suicide" => {
                let mut segments = vec![killer];
                segments.extend(self.assister_segments());
                segments.extend([text(" finished off "), victim]);
                return segments;
            }
            _ => {}
        }

        let mut segments = Vec::new();
        // Not for a suicide, or a death to the world, such as a pit
        if self.killer.user_id != self.victim.user_id && self.killer.team != Team::Other {
            segments.push(killer);
        }
        segments.extend(self.assister_segments());
        segments.push(text(" "));
        segments.extend(killstreak(self.streak));
        segments.extend([Segment::KillIcon(self.icon.to_owned()), text(" "), victim]);

        for (shown, (note, tooltip)) in self.notes.into_iter().zip(Self::NOTES) {
            if shown {
                segments.extend([
                    text(" "),
                    Segment::Note {
                        text: note,
                        tooltip,
                    },
                ]);
            }
        }

        segments
    }

    fn assister_segments(&self) -> impl Iterator<Item = Segment> {
        self.assister
            .into_iter()
            .flat_map(|assister| [text(" + "), player(assister)])
    }
}

/// The killstreak segment, or none for a streak of 0
fn killstreak(streak: u32) -> Option<Segment> {
    (streak > 0).then_some(Segment::Killstreak(streak))
}

/// What the game announces for a killstreak of `streak`, after the player's name
fn killstreak_message(streak: u16) -> &'static str {
    match streak {
        5 => " is on a killing spree!",
        10 => " is unstoppable!",
        15 => " is on a rampage!",
        20 => " is GOD-like!",
        // Every five kills from then on
        streak if streak > 0 && streak % 5 == 0 => " is still GOD-like!",
        // Not a streak the game announces, so reported wrong
        _ => " is collecting frags!",
    }
}

/// The names of `players`, joined with " + "
fn joined_players(players: &[HighlightPlayerSnapshot]) -> Vec<Segment> {
    let mut segments = Vec::with_capacity(players.len() * 2);

    for (index, snapshot) in players.iter().enumerate() {
        if index > 0 {
            segments.push(text(" + "));
        }
        segments.push(player(snapshot));
    }

    segments
}

#[cfg(test)]
mod tests {
    use fragbook_core::demo::analyzer::{Highlight, Team};

    use super::{Align, Row, Segment, capture_point_name, describe};
    use crate::timeline::tests::{kill, snapshot};

    /// The row's sentence as plain text, with `[icon]` for icons and `*` around notes
    fn sentence(row: &Row) -> String {
        row.segments
            .iter()
            .map(|segment| match segment {
                Segment::Text(text) => text.to_string(),
                Segment::Player { name, .. } => name.clone(),
                Segment::Team(team) => super::team_name(*team).into(),
                Segment::KillIcon(icon) => format!("[{icon}]"),
                Segment::Killstreak(streak) => format!("[{streak}]"),
                Segment::Note { text, .. } => format!("*{text}*"),
            })
            .collect()
    }

    fn kill_with(change: impl FnOnce(&mut Highlight)) -> Row {
        let mut highlight = kill(1, 2);
        change(&mut highlight);
        describe(&highlight)
    }

    #[test]
    fn test_kill() {
        let row = kill_with(|_| {});

        assert_eq!(row.align, Align::Right);
        assert_eq!(sentence(&row), "killer [tf_projectile_rocket] victim");
        assert_eq!(
            row.segments.first(),
            Some(&Segment::Player {
                name: "killer".into(),
                team: Team::Red
            })
        );
    }

    #[test]
    fn test_kill_with_assister_and_streak() {
        let row = kill_with(|highlight| {
            if let Highlight::Kill {
                assister, streak, ..
            } = highlight
            {
                *assister = Some(snapshot(3, "medic", Team::Red));
                *streak = 7;
            }
        });

        assert_eq!(
            sentence(&row),
            "killer + medic [7][tf_projectile_rocket] victim"
        );
    }

    #[test]
    fn test_kill_hides_the_killer_of_a_suicide_or_world_kill() {
        let suicide = describe(&kill(2, 2));
        let world = kill_with(|highlight| {
            if let Highlight::Kill { killer, .. } = highlight {
                killer.team = Team::Other;
            }
        });

        assert_eq!(sentence(&suicide), " [tf_projectile_rocket] victim");
        assert_eq!(sentence(&world), " [tf_projectile_rocket] victim");
    }

    #[test]
    fn test_kills_in_words() {
        let with_icon = |icon: &str| {
            kill_with(|highlight| {
                if let Highlight::Kill {
                    kill_icon,
                    assister,
                    ..
                } = highlight
                {
                    *kill_icon = icon.into();
                    *assister = Some(snapshot(3, "pusher", Team::Red));
                }
            })
        };

        assert_eq!(
            sentence(&with_icon("#fall")),
            "victim fell to a clumsy, painful death"
        );
        assert_eq!(
            sentence(&with_icon("#suicide")),
            "victim bid farewell, cruel world!"
        );
        assert_eq!(
            sentence(&with_icon("#assisted_suicide")),
            "killer + pusher finished off victim"
        );
    }

    #[test]
    fn test_kill_notes() {
        let row = kill_with(|highlight| {
            if let Highlight::Kill { drop, airshot, .. } = highlight {
                *drop = true;
                *airshot = true;
            }
        });
        let feign = kill_with(|highlight| {
            if let Highlight::Kill { feign, .. } = highlight {
                *feign = true;
            }
        });

        assert_eq!(
            sentence(&row),
            "killer [tf_projectile_rocket] victim *(drop)* *(airshot)*"
        );
        assert_eq!(
            sentence(&feign),
            "killer [tf_projectile_rocket] victim *(feign death)*"
        );
    }

    #[test]
    fn test_killstreaks() {
        let streak = |streak| {
            sentence(&describe(&Highlight::KillStreak {
                player: snapshot(1, "scout", Team::Blue),
                streak,
            }))
        };

        assert_eq!(streak(5), "scout is on a killing spree![5]");
        assert_eq!(streak(10), "scout is unstoppable![10]");
        assert_eq!(streak(15), "scout is on a rampage![15]");
        assert_eq!(streak(20), "scout is GOD-like![20]");
        assert_eq!(streak(35), "scout is still GOD-like![35]");
        assert_eq!(streak(7), "scout is collecting frags![7]");
    }

    #[test]
    fn test_killstreak_ended() {
        let ended = |killer, victim| {
            sentence(&describe(&Highlight::KillStreakEnded {
                killer: snapshot(killer, "a", Team::Red),
                victim: snapshot(victim, "b", Team::Blue),
                streak: 6,
            }))
        };

        assert_eq!(ended(1, 2), "a ended b's killstreak[6]");
        assert_eq!(ended(1, 1), "a ended their own killstreak[6]");
    }

    #[test]
    fn test_capture() {
        let capture = |team, point_name: &str| {
            describe(&Highlight::PointCaptured {
                point_name: point_name.into(),
                capturing_team: team,
                cappers: vec![snapshot(1, "a", Team::Red), snapshot(2, "b", Team::Red)],
            })
        };

        let row = capture(2, "#Dustbowl_cap_1_A");
        assert_eq!(row.align, Align::Right);
        assert_eq!(
            sentence(&row),
            "a + b [redcapture]captured First Cap, Stage One"
        );
        assert_eq!(
            sentence(&capture(3, "#unknown")),
            "a + b [bluecapture]captured #unknown"
        );
        assert_eq!(sentence(&capture(0, "")), "a + b captured ");
    }

    #[test]
    fn test_uber() {
        let uber = |target: Option<u16>, medigun| {
            describe(&Highlight::Uber {
                medic: snapshot(1, "medic", Team::Blue),
                target: target.map(|user_id| snapshot(user_id, "soldier", Team::Blue)),
                medigun,
            })
        };

        let row = uber(Some(2), Some(211));
        assert_eq!(row.align, Align::Right);
        assert_eq!(sentence(&row), "medic deployed an ÜberCharge on soldier");
        // A medigun the demo didn't send may have been any
        assert_eq!(sentence(&uber(None, None)), "medic deployed an ÜberCharge");
        assert_eq!(
            sentence(&uber(Some(2), Some(35))),
            "medic deployed a Kritzkrieg ÜberCharge on soldier"
        );
        assert_eq!(
            sentence(&uber(None, Some(411))),
            "medic deployed a Quick-Fix ÜberCharge"
        );
        assert_eq!(
            sentence(&uber(Some(2), Some(998))),
            "medic deployed a Vaccinator ÜberCharge on soldier"
        );
    }

    #[test]
    fn test_capture_point_name() {
        assert_eq!(
            capture_point_name("#Dustbowl_cap_1_A"),
            "First Cap, Stage One"
        );
        // The first character is dropped whatever it is
        assert_eq!(
            capture_point_name("xDustbowl_cap_1_A"),
            "First Cap, Stage One"
        );
        assert_eq!(capture_point_name("#dustbowl_cap_1_a"), "#dustbowl_cap_1_a");
        assert_eq!(capture_point_name("é"), "é");
    }

    #[test]
    fn test_messages() {
        let row = |highlight| sentence(&describe(&highlight));
        let player = || snapshot(1, "p", Team::Blue);

        assert_eq!(
            row(Highlight::ChatMessage {
                sender: player(),
                text: "gg".into()
            }),
            "p: gg"
        );
        assert_eq!(
            row(Highlight::Message {
                text: "#TF_TeamsSwitched".into()
            }),
            "Teams have been switched."
        );
        assert_eq!(
            row(Highlight::NameChange {
                player: player(),
                old: "p".into(),
                new: "q".into()
            }),
            "p changed name to q"
        );
        assert_eq!(
            row(Highlight::PlayerDisconnected {
                player: player(),
                reason: "#TF_Idle_kicked".into()
            }),
            "p left the game (Kicked due to inactivity)"
        );
        assert_eq!(
            row(Highlight::PlayerDisconnected {
                player: player(),
                reason: "#TF_MM_Generic_Kicked".into()
            }),
            "p left the game (Removed from match by system)"
        );
        assert_eq!(
            row(Highlight::PlayerTeamChange {
                player: player(),
                team: Team::Blue
            }),
            "p has joined team BLU"
        );
        assert_eq!(
            row(Highlight::RoundWin { winner: Team::Red }),
            "RED won the round"
        );
        assert_eq!(row(Highlight::Pause { pause: false }), "Game resumed.");
        assert_eq!(
            row(Highlight::Airshot {
                attacker: player(),
                victim: snapshot(2, "q", Team::Red)
            }),
            "AIRSHOT: p airshot q"
        );
    }

    #[test]
    fn test_tooltips() {
        assert_eq!(
            Segment::Text("a long chat message".into()).tooltip(),
            Some("a long chat message")
        );
        // Not for the spaces between the parts of a sentence
        assert_eq!(Segment::Text(" ".into()).tooltip(), None);
        assert_eq!(
            Segment::Note {
                text: "AIRSHOT",
                tooltip: "In the air"
            }
            .tooltip(),
            Some("In the air")
        );
        assert_eq!(Segment::Team(Team::Red).tooltip(), None);
        assert_eq!(Segment::Killstreak(3).tooltip(), None);
    }
}
