//! The help on the search syntax: sections of examples, each with what it finds
//!
//! The rows of the fields come from [`Field::description`], so that a field added to the search
//! shows here too. The counts the scoreboard has share one row.

use fragbook_core::search::{Class, Count, DemoType, Field, Has};

/// A section of the help
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub description: &'static str,
    pub rows: Vec<Row>,
}

/// An example, and what it finds
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub syntax: String,
    pub description: String,
}

fn row(syntax: impl Into<String>, description: impl Into<String>) -> Row {
    Row {
        syntax: syntax.into(),
        description: description.into(),
    }
}

/// The sections of the help, in order
#[must_use]
pub fn sections() -> Vec<Section> {
    vec![words(), fields(), players(), values()]
}

fn words() -> Section {
    Section {
        title: "Words",
        description: "A search finds the demos with every word in their name, map, server, \
                recording player, tags or bookmarks, ignoring case and accents",
        rows: vec![
            row("upward uncletopia", "Both words"),
            row(
                "\"good game\"",
                "A phrase, as it's written; a quote in one takes a backslash, \"5\\\"9 x\"",
            ),
            row("upward OR borneo", "Either word"),
            row(
                "-upward",
                "Leaves out the demos with a word; NOT upward does the same",
            ),
            row(
                "(upward OR borneo) uncletopia",
                "Parentheses group words; without them, words side by side go together \
                    before OR",
            ),
            row(
                "76561197970669109",
                "A SteamID alone, in any form, finds the demos with that player",
            ),
        ],
    }
}

fn fields() -> Section {
    Section {
        title: "Fields",
        description: "A field looks into one part of a demo, e.g. map:upward. map:=pl_upward \
                is the whole value; map:(upward OR borneo) looks for either; -map:upward or \
                map:!=pl_upward leaves out",
        rows: Field::ALL
            .into_iter()
            .filter_map(|field| match field {
                Field::Count(count) if count.is_scoreboard() => {
                    (count == Count::Kills).then(scoreboard_counts)
                }
                field => Some(row(format!("{}:", field.name()), field.description())),
            })
            .chain([
                row(
                    DemoType::ALL
                        .iter()
                        .map(|demo_type| format!("type:{}", demo_type.name()))
                        .collect::<Vec<_>>()
                        .join(", "),
                    "Demos a player recorded, or SourceTV",
                ),
                row(
                    Has::ALL
                        .iter()
                        .filter(|has| **has != Has::Played)
                        .map(|has| format!("has:{}", has.name()))
                        .collect::<Vec<_>>()
                        .join(", "),
                    "Demos with any; -has:tags, without",
                ),
                row(
                    format!("-has:{}", Has::Played.name()),
                    "Demos you haven't played from Fragbook or marked as played; has:played, \
                        those you have",
                ),
            ])
            .collect(),
    }
}

/// The counts the scoreboard has, in one row
fn scoreboard_counts() -> Row {
    row(
        Count::ALL
            .iter()
            .filter(|count| count.is_scoreboard())
            .map(|count| format!("{}:", count.name()))
            .collect::<Vec<_>>()
            .join(", "),
        Count::Kills.description(),
    )
}

fn players() -> Section {
    Section {
        title: "Players",
        description: "Only a demo's analysis knows its players, what they played, did and said, \
                so the search can't tell for a demo that isn't analyzed yet. A class, a kill, a \
                count or chat describes the player named beside it, or in player:( … ) the \
                player of the parentheses",
        rows: vec![
            row(
                "player:76561197970669109 class:scout",
                "That player played Scout",
            ),
            row(
                "player:[U:1:10403381], player:STEAM_0:1:5201690",
                "The same player, as a profile or the game writes the ID; a profile's address \
                    works too",
            ),
            row("player:a player:b", "Both players are in the demo"),
            row(
                "(player:a class:medic) (player:b class:scout)",
                "Each with a class of their own",
            ),
            row(
                "client:me player:x class:medic",
                "x played Medic in a demo I recorded",
            ),
            row("client:me class:spy", "I played Spy"),
            row(
                "client:me streak:>=10",
                "I got 10 kills or more in one life",
            ),
            row(
                "player:(class:sniper kills:>=30)",
                "One player played Sniper and got 30 kills or more",
            ),
            row(
                "class:sniper kills:>=30",
                "Someone played Sniper, and someone, maybe another player, got 30 kills or more",
            ),
            row(
                "player:hassium kill:(backstab medic)",
                "Hassium backstabbed a Medic",
            ),
            row(
                "kill:backstab kill:medic",
                "A backstab, and a Medic killed, maybe in two kills; kill:(backstab medic) is one",
            ),
            row(
                "kill:(backstab drop)",
                "A backstab of a medic with an ÜberCharge ready",
            ),
            row(
                "kill:black_rose, kill:\"festive knife\"",
                "A weapon, as the kill feed or the game names it, so that most reskins, which \
                    have the kill icon of the weapon they're of, are found by their own names",
            ),
            row(
                "kill:taunt_spy",
                "The Spy's taunt kill, where kill:(taunt spy) is a taunt kill on a Spy",
            ),
            row(
                "kill:airshot, airshots:>0",
                "A kill of a player blast jumping, by any weapon; a hit on one with a rocket, \
                    grenade or crossbow bolt, the recorder's only in a POV demo",
            ),
            row("player:x chat:gg", "x said gg in the chat"),
            row(
                "chat:(good game)",
                "Someone said a line with both words; chat:good chat:game can be two lines",
            ),
            row(
                "class:spy, -class:medic",
                "Anyone played Spy; nobody played Medic",
            ),
            row("player:(mad max)", "One player with both words in a name"),
            row(
                Class::ALL
                    .iter()
                    .map(|class| class.name())
                    .collect::<Vec<_>>()
                    .join(", "),
                format!("The classes; {} work too", short_class_names()),
            ),
        ],
    }
}

/// The short names `class:` and `kill:` take, as `solly, demo, … and med`
fn short_class_names() -> String {
    let names: Vec<&str> = Class::ALL
        .iter()
        .flat_map(|class| class.aliases())
        .copied()
        .collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn values() -> Section {
    Section {
        title: "Dates, lengths, sizes and counts",
        description: "Each compares with <, <=, > and >=, and takes a range, a..b",
        rows: vec![
            row(
                "recorded:2026",
                "A year, a month (2026-10) or a day (2026-10-31)",
            ),
            row(
                "recorded:-30d",
                "In the last 30 days; -2w is two weeks, -6m six months, -1y a year",
            ),
            row("recorded:<2026-06", "Before a date; > is after it"),
            row(
                "length:>20min",
                "Longer than 20 minutes; 1h30min, 90s and 10:00 work too",
            ),
            row(
                "size:56.2MB",
                "What the details show as 56.2 MB; size:>100MB is larger",
            ),
            row(
                "kills:>=30",
                "30 kills or more; kills:20..30 is from 20 to 30",
            ),
        ],
    }
}

#[cfg(test)]
mod tests {
    use fragbook_core::search::Query;

    use super::{sections, short_class_names};

    #[test]
    fn test_short_class_names() {
        assert_eq!(short_class_names(), "solly, demo, engie, engy and med");
    }

    /// Every example that's one search parses without an error
    #[test]
    fn test_the_examples_are_searches() {
        for section in sections() {
            for row in section.rows {
                for example in row.syntax.split(", ") {
                    let query = Query::parse(example);
                    assert!(!query.has_errors(), "{example}: {:?}", query.problems());
                }
            }
        }
    }
}
