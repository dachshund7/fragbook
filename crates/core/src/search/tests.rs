//! Tests of the whole search: parsing, binding and matching

#![expect(clippy::indexing_slicing, reason = "tests index what they just built")]

use super::{
    Candidate, Count, Field, Player, ProblemKind, Query, Truth, field_terms, fold, same_terms,
    with_term, without_term,
};
use crate::tests::{nested_players, soon};

/// A demo to match, with what tests set
#[derive(Clone, Default)]
struct Demo {
    name: String,
    map: String,
    server: String,
    hostname: Option<String>,
    client: String,
    folder_label: String,
    folder_path: String,
    tags: Vec<String>,
    bookmarks: Vec<String>,
    recorded: i64,
    length: i64,
    size: i64,
    is_stv: bool,
    played: bool,
    players: Option<Vec<TestPlayer>>,
}

#[derive(Clone, Default)]
struct TestPlayer {
    steam_id: u64,
    names: Vec<String>,
    class_seconds: [f64; 9],
    is_recorder: bool,
    counts: [u32; Count::ALL.len()],
    /// Folded lines, one per line
    chat: String,
    /// As `Player::kill_kinds` has them
    kill_kinds: String,
}

impl TestPlayer {
    /// The player, with these counts and lines of chat
    fn did(mut self, counts: &[(Count, u32)], chat: &[&str]) -> Self {
        for &(count, n) in counts {
            self.counts[count.index()] = n;
        }
        self.chat = chat
            .iter()
            .map(|line| fold(line))
            .collect::<Vec<_>>()
            .join("\n");
        self
    }

    /// The player, with these kinds of kill: the victim's class as the game numbers it, and the
    /// kill's names as the library keeps them
    fn killed(mut self, kinds: &[(u8, &[&str])]) -> Self {
        self.kill_kinds = kinds
            .iter()
            .map(|(class, names)| {
                let names: Vec<String> = names.iter().map(|name| super::kill_name(name)).collect();
                format!("{class}\t{}", names.join("\t"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        self
    }
}

// Classes as the game numbers them, as kills keep their victims'
const GAME_SCOUT: u8 = 1;
const GAME_SOLDIER: u8 = 3;
const GAME_MEDIC: u8 = 5;
const GAME_SPY: u8 = 8;

const SHERLOCK: u64 = 76_561_197_970_669_109;
const WATSON: u64 = 76_561_197_960_278_073;
const MORIARTY: u64 = 76_561_198_000_000_000;

fn player(steam_id: u64, name: &str, classes: &[(usize, f64)]) -> TestPlayer {
    let mut class_seconds = [0.0; 9];
    for &(class, seconds) in classes {
        class_seconds[class] = seconds;
    }
    TestPlayer {
        steam_id,
        names: vec![fold(name)],
        class_seconds,
        ..TestPlayer::default()
    }
}

// The indices of `PlayerSummary::time_on_class`
const SCOUT: usize = 0;
const SOLDIER: usize = 2;
const MEDIC: usize = 4;
const SPY: usize = 7;

/// A POV demo recorded by Sherlock, playing Spy, with Watson as Medic and Moriarty as Scout.
/// Sherlock got 25 kills and a streak of 8, Watson 7 ubers, and Moriarty 31 kills and a streak of
/// 12. Watson said "good luck" and Moriarty "game on". Sherlock backstabbed a Medic with the
/// Black Rose, a drop, killed a Scout with the Spy-cicle and a Soldier with his taunt; Moriarty
/// killed a Spy with his.
fn pov() -> Demo {
    let mut sherlock = player(SHERLOCK, "Sherlock", &[(SPY, 1200.0), (SCOUT, 0.5)])
        .did(
            &[
                (Count::Kills, 25),
                (Count::Streak, 8),
                (Count::Backstabs, 6),
            ],
            &["gl hf"],
        )
        .killed(&[
            (
                GAME_MEDIC,
                &["backstab", "black_rose", "Black Rose", "drop"],
            ),
            (GAME_SCOUT, &["spy_cicle", "Spy-cicle"]),
            (GAME_SOLDIER, &["taunt_spy"]),
        ]);
    sherlock.is_recorder = true;
    sherlock.names.push(fold("Sherlock (2)"));
    Demo {
        name: "2026-10-10_21-57-24".into(),
        map: "pl_upward".into(),
        server: "108.181.62.21:27015".into(),
        hostname: Some(fold("Uncletopia | Seattle | 1")),
        client: fold("Sherlock"),
        folder_label: fold("demos"),
        folder_path: fold("/home/x/tf/demos"),
        tags: vec!["pub".into(), "good spy".into()],
        bookmarks: vec!["general".into()],
        recorded: 1_791_000_000,
        length: 1860,
        size: 56_200_000,
        players: Some(vec![
            sherlock,
            player(WATSON, "Dr. Watson", &[(MEDIC, 1500.0)]).did(
                &[(Count::Ubers, 7), (Count::Kills, 3)],
                &["Good luck", "nice shot"],
            ),
            player(MORIARTY, "Moriarty", &[(SCOUT, 900.0), (SOLDIER, 300.0)])
                .did(&[(Count::Kills, 31), (Count::Streak, 12)], &["game on"])
                .killed(&[(GAME_SPY, &["taunt_scout"])]),
            player(0, "BOT Gentlemanne", &[(SPY, 10.0)]),
        ]),
        ..Demo::default()
    }
}

/// A SourceTV demo with Watson as Scout and Moriarty as Medic, which the POV demo's recorder
/// isn't in. Watson got 30 kills and said "good game", backstabbed a Scout with the Festive Knife
/// and killed a Medic with a scattergun, an airshot.
fn stv() -> Demo {
    Demo {
        name: "20251026-214229-pl_borneo".into(),
        map: "pl_borneo".into(),
        // Its header names the server, so it has no hostname
        server: fold("Uncletopia | Seattle | 2 | All Maps+"),
        client: fold("SourceTV Demo"),
        folder_label: fold("Sherlock"),
        folder_path: fold("/home/x/tf/demos/sherlock"),
        recorded: 1_761_500_000,
        length: 1700,
        size: 120_000_000,
        is_stv: true,
        played: true,
        players: Some(vec![
            player(WATSON, "Watson", &[(SCOUT, 1500.0)])
                .did(&[(Count::Kills, 30)], &["good game"])
                .killed(&[
                    (GAME_SCOUT, &["backstab", "knife", "Festive Knife"]),
                    (GAME_MEDIC, &["scattergun", "airshot"]),
                ]),
            player(MORIARTY, "Moriarty", &[(MEDIC, 1600.0)]),
        ]),
        ..Demo::default()
    }
}

/// A POV demo that hasn't been analyzed: no players and no hostname
fn unparsed() -> Demo {
    Demo {
        name: "2026-11-01_20-00-00".into(),
        map: "koth_product_final".into(),
        server: "74.91.117.2:27015".into(),
        client: fold("Sherlock"),
        folder_label: fold("demos"),
        recorded: 1_793_500_000,
        length: 600,
        size: 20_000_000,
        ..Demo::default()
    }
}

fn matches(query: &str, demo: &Demo) -> bool {
    truth(query, demo) == Truth::True
}

/// Whether `query` matches `demo`, or can't tell
fn truth(query: &str, demo: &Demo) -> Truth {
    let players: Option<Vec<Player>> = demo.players.as_ref().map(|players| {
        players
            .iter()
            .map(|player| Player {
                steam_id: player.steam_id,
                names: &player.names,
                class_seconds: player.class_seconds,
                is_recorder: player.is_recorder,
                counts: player.counts,
                chat: &player.chat,
                kill_kinds: &player.kill_kinds,
                streaks: &[],
            })
            .collect()
    });
    let candidate = Candidate {
        name: &demo.name,
        map: &demo.map,
        server: &demo.server,
        hostname: demo.hostname.as_deref(),
        client: &demo.client,
        folder_label: &demo.folder_label,
        folder_path: &demo.folder_path,
        tags: &demo.tags,
        bookmarks: &demo.bookmarks,
        recorded: demo.recorded,
        length: demo.length,
        size: demo.size,
        is_stv: demo.is_stv,
        played: demo.played,
        players: players.as_deref(),
    };
    Query::parse(query).matches(&candidate, 1_793_600_000)
}

/// Whether `query` is unknown for the demo that hasn't been analyzed
fn unknown_unparsed(query: &str) -> bool {
    let demo = unparsed();
    let candidate = Candidate {
        name: &demo.name,
        map: &demo.map,
        server: &demo.server,
        client: &demo.client,
        folder_label: &demo.folder_label,
        recorded: demo.recorded,
        length: demo.length,
        size: demo.size,
        ..Candidate::default()
    };
    Query::parse(query).matches(&candidate, 1_793_600_000) == Truth::Unknown
}

/// Which of the three demos match: the POV one, the SourceTV one, the unparsed one
fn which(query: &str) -> [bool; 3] {
    [
        matches(query, &pov()),
        matches(query, &stv()),
        matches(query, &unparsed()),
    ]
}

fn problems(query: &str) -> Vec<ProblemKind> {
    Query::parse(query)
        .problems()
        .iter()
        .map(|problem| problem.kind.clone())
        .collect()
}

#[test]
fn test_words_search_the_demos_own_text() {
    assert_eq!(which(""), [true, true, true]);
    assert_eq!(which("upward"), [true, false, false]);
    // Every word, anywhere in the demo's own text
    assert_eq!(which("UPWARD uncletopia"), [true, false, false]);
    assert_eq!(which("uncletopia"), [true, true, false]);
    assert_eq!(which("\"good spy\""), [true, false, false]);
    assert_eq!(which("general"), [true, false, false]);
    // Not the players' names
    assert_eq!(which("watson"), [false, false, false]);
    assert_eq!(which("sherlock"), [true, false, true]);
}

#[test]
fn test_or_and_not() {
    assert_eq!(which("upward OR borneo"), [true, true, false]);
    // AND binds tighter than OR
    assert_eq!(which("upward OR borneo koth"), [true, false, false]);
    assert_eq!(which("(upward OR borneo) uncletopia"), [true, true, false]);
    assert_eq!(which("-upward"), [false, true, true]);
    assert_eq!(which("NOT upward"), [false, true, true]);
    assert_eq!(which("--upward"), [true, false, false]);
    // Lowercase operators are words
    assert_eq!(which("upward or borneo"), [false, false, false]);
}

#[test]
fn test_what_doesnt_parse_is_ignored() {
    for query in [
        "upward )",
        "upward -",
        "upward OR",
        "OR upward",
        "upward AND",
        "(upward",
        "upward ( ",
    ] {
        assert_eq!(which(query), [true, false, false], "{query}");
        assert!(!Query::parse(query).has_errors(), "{query}");
    }
}

#[test]
fn test_fields() {
    assert_eq!(which("map:pl_"), [true, true, false]);
    assert_eq!(which("map:=pl_upward"), [true, false, false]);
    assert_eq!(which("map:!=pl_upward"), [false, true, true]);
    assert_eq!(which("MAP:UPWARD"), [true, false, false]);
    assert_eq!(which("name:2026"), [true, false, true]);
    assert_eq!(which("client:sherlock"), [true, false, true]);
    assert_eq!(which("client:sourcetv"), [false, true, false]);
    assert_eq!(which("tag:pub"), [true, false, false]);
    assert_eq!(which("bookmark:general"), [true, false, false]);
    assert_eq!(which("folder:sherlock"), [false, true, false]);
    assert_eq!(which("folder:tf/demos"), [true, true, false]);
    assert_eq!(which("type:stv"), [false, true, false]);
    assert_eq!(which("type:pov"), [true, false, true]);
    assert_eq!(which("has:tags"), [true, false, false]);
    assert_eq!(which("has:bookmarks"), [true, false, false]);
    assert_eq!(which("-has:tags"), [false, true, true]);
    assert_eq!(which("has:played"), [false, true, false]);
    assert_eq!(which("-has:played"), [true, false, true]);
    // Spaces after the colon, as pasted
    assert_eq!(which("map: upward"), [true, false, false]);
    // A field group
    assert_eq!(which("map:(upward OR borneo)"), [true, true, false]);
    assert_eq!(which("map:(pl -upward)"), [false, true, false]);
}

#[test]
fn test_server_looks_at_the_header_and_the_hostname() {
    // The POV demo's header has an address, and its parse the name
    assert_eq!(which("server:uncletopia"), [true, true, false]);
    assert_eq!(which("server:108.181"), [true, false, false]);
    assert_eq!(which("server:74.91"), [false, false, true]);
    // A SourceTV demo's header has the name, before it's analyzed too
    let stv = Demo {
        hostname: None,
        players: None,
        ..stv()
    };
    assert_eq!(truth("server:uncletopia", &stv), Truth::True);
    assert_eq!(truth("server:london", &stv), Truth::False);
    assert_eq!(truth("-server:london", &stv), Truth::True);
    assert!(Query::parse("server:x").needs().hostname);
    assert!(!Query::parse("server:x").needs().players);
    // Play history isn't analysis
    assert!(Query::parse("upward -has:played").needs().plays);
    assert!(!Query::parse("has:played").needs().analysis());
    assert!(!Query::parse("has:tags").needs().plays);
}

#[test]
fn test_numbers() {
    assert_eq!(which("length:>30min"), [true, false, false]);
    assert_eq!(which("length:<=10:00"), [false, false, true]);
    assert_eq!(which("length:28min..31min"), [true, true, false]);
    assert_eq!(which("length:31:00"), [true, false, false]);
    assert_eq!(which("size:56.2MB"), [true, false, false]);
    assert_eq!(which("size:56MB"), [true, false, false]);
    assert_eq!(which("size:57MB"), [false, false, false]);
    assert_eq!(which("size:>100MB"), [false, true, false]);
    assert_eq!(which("size:10MB..60MB"), [true, false, true]);
    assert_eq!(which("recorded:2026"), [true, false, true]);
    assert_eq!(which("recorded:<2026"), [false, true, false]);
    // In the last 30 days, at the time the tests match at
    assert_eq!(which("recorded:-30d"), [false, false, true]);
}

#[test]
fn test_errors_match_nothing() {
    for (query, kind) in [
        (
            "recorded:abc",
            ProblemKind::NotADate(super::Field::Recorded),
        ),
        ("length:5x", ProblemKind::NotALength(super::Field::Length)),
        ("size:5x", ProblemKind::NotASize(super::Field::Size)),
        ("class:wizard", ProblemKind::NotAClass("wizard".into())),
        ("map:<x", ProblemKind::CantCompare(super::Field::Map)),
        ("player:>x", ProblemKind::CantCompare(super::Field::Player)),
        ("length:30min..20min upward", ProblemKind::ReversedRange),
        ("has:wings", ProblemKind::UnknownHas("wings".into())),
        // No longer taken: has:bookmarks is what has:events found but the killstreaks TF2 marks,
        // which streak: finds better
        ("has:events", ProblemKind::UnknownHas("events".into())),
        (
            "has:killstreaks",
            ProblemKind::UnknownHas("killstreaks".into()),
        ),
        ("type:hltv", ProblemKind::UnknownType("hltv".into())),
        (
            "player:https://steamcommunity.com/id/sherlock",
            ProblemKind::VanityUrl,
        ),
        ("map:(tag:x)", ProblemKind::FieldInGroup),
        ("map::x", ProblemKind::Reserved),
    ] {
        assert_eq!(problems(query), [kind], "{query}");
        assert_eq!(which(query), [false, false, false], "{query}");
        // Inside OR and NOT too
        assert_eq!(which(&format!("upward OR {query}")), [false, false, false]);
        assert_eq!(which(&format!("-({query})")), [false, false, false]);
    }
}

#[test]
fn test_values_still_being_typed_are_left_out() {
    for query in [
        "upward recorded:20",
        "upward recorded:2026-1",
        "upward recorded:-3",
        "upward length:5m",
        "upward length:3:",
        "upward size:56.",
        "upward kills:10.",
        "upward class:sc",
        "upward class:Médi",
        "upward class:\" medi",
        "upward map:\"",
        "upward chat:\"",
        "upward player:\"",
        "upward has:ta",
        "upward type:s",
        "upward map:",
        "upward player:",
        "upward \"",
    ] {
        assert!(!Query::parse(query).has_errors(), "{query}");
        assert_eq!(which(query), [true, false, false], "{query}");
    }
    // But not before more text, nor what can't become a value
    assert!(Query::parse("class:sc upward").has_errors());
    assert!(Query::parse("class:Médi upward").has_errors());
    assert!(Query::parse("kills:10. upward").has_errors());
    assert!(Query::parse("kills:>10.").has_errors());
    assert!(Query::parse("recorded:2026-13").has_errors());
    // A range whose end is being typed reads as open
    assert_eq!(which("length:20min..3"), [true, true, false]);
}

#[test]
fn test_hints_dont_change_what_matches() {
    assert_eq!(problems("!"), [ProblemKind::LoneBang]);
    assert_eq!(which("! upward"), [true, false, false]);
    assert_eq!(problems("!tag:pub"), [ProblemKind::LoneBang]);
    assert_eq!(problems(">2000"), [ProblemKind::NoFieldToCompare]);
    assert_eq!(
        problems("playr:sherlock"),
        [ProblemKind::DidYouMean {
            typed: "playr".into(),
            field: "player"
        }]
    );
    // The name that takes the value, of two as close
    assert_eq!(
        problems("kils:>5"),
        [ProblemKind::DidYouMean {
            typed: "kils".into(),
            field: "kills"
        }]
    );
    // Searched as text
    assert_eq!(which("Re: x"), [false, false, false]);
    assert_eq!(problems("12:30"), Vec::<ProblemKind>::new());
    let deep = format!("{}upward{}", "(".repeat(100), ")".repeat(100));
    assert_eq!(problems(&deep), [ProblemKind::TooDeep]);
    // A long run of minus signs is counted, not nested
    let minuses = format!("{}upward", "-".repeat(10_001));
    assert_eq!(which(&minuses), [false, true, true]);
}

#[test]
fn test_quotes() {
    let mut demo = pov();
    demo.tags.push("5\"9 gaming".into());
    // A quote inside a word is text
    assert!(matches(r#"tag:5"9"#, &demo));
    assert!(matches(r#"5"9"#, &demo));
    // A phrase keeps its spaces, and takes a quote after a backslash
    assert!(matches(r#""5\"9 gaming""#, &demo));
    assert!(matches(r#"tag:"5\"9 gaming""#, &demo));
    assert!(!matches(r#""9 gaming upward""#, &demo));
}

#[test]
fn test_player_by_name_or_steam_id() {
    assert_eq!(which("player:watson"), [true, true, false]);
    assert_eq!(which("player:\"dr. watson\""), [true, false, false]);
    assert_eq!(which("player:=watson"), [false, true, false]);
    // Any name they had
    assert_eq!(which("player:\"sherlock (2)\""), [true, false, false]);
    for id in [
        "76561197960278073",
        "[U:1:12345]",
        "U:1:12345",
        "STEAM_0:1:6172",
        "STEAM_1:1:6172",
        "https://steamcommunity.com/profiles/76561197960278073/",
    ] {
        assert_eq!(which(&format!("player:{id}")), [true, true, false], "{id}");
        // A SteamID alone looks for the player too
        assert_eq!(which(id), [true, true, false], "{id}");
    }
    assert_eq!(which("player:76561197970669109"), [true, false, false]);
    // Not who played in a demo that hasn't been analyzed, which nobody knows
    assert_eq!(which("-player:76561197970669109"), [false, true, false]);
    // A bot has no SteamID to find
    assert_eq!(which("player:bot"), [true, false, false]);
    assert!(Query::parse("player:x").needs().players);
    assert!(Query::parse("[U:1:5]").needs().players);
}

#[test]
fn test_class_binds_to_the_player_beside_it() {
    // That player played Scout
    assert_eq!(which("player:moriarty class:scout"), [true, false, false]);
    assert_eq!(which("player:moriarty class:medic"), [false, true, false]);
    assert_eq!(which("[U:1:12345] class:medic"), [true, false, false]);
    // Both players are in the demo
    assert_eq!(which("player:watson player:moriarty"), [true, true, false]);
    assert_eq!(which("player:watson player:sherlock"), [true, false, false]);
    // Each with a class of their own
    assert_eq!(
        which("(player:watson class:medic) (player:moriarty class:scout)"),
        [true, false, false]
    );
    assert_eq!(
        which("(player:watson class:scout) (player:moriarty class:medic)"),
        [false, true, false]
    );
    // That player, not playing Medic
    assert_eq!(which("player:watson -class:medic"), [false, true, false]);
    // Either class
    assert_eq!(
        which("player:moriarty class:(scout OR medic)"),
        [true, true, false]
    );
    assert_eq!(
        which("player:moriarty (class:soldier OR class:medic)"),
        [true, true, false]
    );
    // Either player
    assert_eq!(
        which("(player:watson OR player:moriarty) class:scout"),
        [true, true, false]
    );
    assert_eq!(
        which("player:(watson OR sherlock) class:spy"),
        [true, false, false]
    );
    // Several players with one class: each of them
    assert_eq!(
        which("player:watson player:moriarty class:medic"),
        [false, false, false]
    );
    // The player who recorded the demo
    assert_eq!(which("client:sherlock class:spy"), [true, false, false]);
    assert_eq!(which("client:sherlock class:medic"), [false, false, false]);
    // Anyone
    assert_eq!(which("class:spy"), [true, false, false]);
    assert_eq!(which("class:medic"), [true, true, false]);
    assert_eq!(which("class:\"Médic \""), [true, true, false]);
    assert_eq!(which("-class:spy"), [false, true, false]);
    assert_eq!(which("class:scout class:medic"), [true, true, false]);
    // A class played for a second or less doesn't count
    assert_eq!(which("player:sherlock class:scout"), [false, false, false]);
    // Short names
    assert_eq!(which("player:watson class:Med"), [true, false, false]);
    assert_eq!(which("player:moriarty class:demo"), [false, false, false]);
    assert_eq!(which("class:Solly"), which("class:soldier"));
    assert_eq!(which("class:engy"), which("class:engineer"));
    assert_eq!(
        problems("class:hwg"),
        [ProblemKind::NotAClass("hwg".into())]
    );
}

#[test]
fn test_negated_players_name_no_one() {
    // A demo without Sherlock, with a Scout
    assert_eq!(which("-player:sherlock class:scout"), [false, true, false]);
    // Not Watson as Medic
    assert_eq!(which("-(player:watson class:medic)"), [false, true, false]);
}

#[test]
fn test_what_needs_analysis_is_unknown_without_it() {
    for query in [
        "player:x",
        "-player:x",
        "class:spy",
        "-class:spy",
        "[U:1:5]",
        "client:sherlock class:spy",
        "server:uncletopia",
        "-server:uncletopia",
        "map:koth player:x",
        "map:upward OR player:x",
    ] {
        assert!(unknown_unparsed(query), "{query}");
    }
    for query in [
        // Known from the header alone
        "map:upward player:x",
        "map:koth",
        "client:sherlock",
        "server:74.91",
        "map:koth OR player:x OR name:2026",
        "map:upward -player:x",
    ] {
        assert!(!unknown_unparsed(query), "{query}");
    }
}

#[test]
fn test_attributes_go_to_player_rather_than_client() {
    // Watson played Medic in a demo Sherlock recorded
    assert_eq!(
        which("client:sherlock player:watson class:medic"),
        [true, false, false]
    );
    assert_eq!(
        which("client:sherlock player:moriarty class:medic"),
        [false, false, false]
    );
    // With no player: beside it, client: takes them
    assert_eq!(which("client:sherlock class:spy"), [true, false, false]);
}

#[test]
fn test_a_group_of_player_is_one_player() {
    let mut demo = pov();
    if let Some(players) = &mut demo.players {
        players.push(player(5, "Mad Dog", &[]));
        players.push(player(6, "Max Power", &[]));
    }
    // Two players with a word each, but not one with both
    assert!(!matches("player:(mad max)", &demo));
    assert!(matches("player:mad player:max", &demo));
    assert!(matches("player:(mad dog)", &demo));
    assert!(matches("player:(mad -max)", &demo));
    assert!(matches("player:(watson OR nobody) class:medic", &demo));
    assert!(!matches("player:(moriarty -scout) class:medic", &demo));
}

#[test]
fn test_client_takes_a_steam_id() {
    assert_eq!(which("client:76561197970669109"), [true, false, false]);
    assert_eq!(which("client:[U:1:12345]"), [false, false, false]);
    assert_eq!(
        which("client:76561197970669109 class:spy"),
        [true, false, false]
    );
    assert!(Query::parse("client:[U:1:5]").needs().players);
}

#[test]
fn test_client_alone_reads_the_header() {
    // Which a demo that isn't analyzed has
    assert_eq!(which("client:sherlock"), [true, false, true]);
    assert!(!Query::parse("client:sherlock").needs().analysis());
    assert!(Query::parse("client:sherlock class:spy").needs().players);
}

#[test]
fn test_the_type_of_a_demo_with_a_recorder() {
    // `client:` on a SourceTV demo names no player, so it has no class
    assert_eq!(which("client:sourcetv class:scout"), [false, false, false]);
}

#[test]
fn test_mixed_or() {
    // Moriarty is in the demo, or anyone played Spy
    assert_eq!(which("player:moriarty OR class:spy"), [true, true, false]);
    // Moriarty, playing Scout or on borneo
    assert_eq!(
        which("player:moriarty (class:scout OR map:borneo)"),
        [true, true, false]
    );
    // Watson, with Moriarty in the demo or Watson playing Scout
    assert_eq!(
        which("player:watson (player:moriarty OR class:scout)"),
        [true, true, false]
    );
}

#[test]
fn test_classes_are_indexed_as_time_on_class() {
    use super::Class;
    // `players::CLASSES` in fragbook-app lists them in this order
    let order = [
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
    for (index, class) in order.into_iter().enumerate() {
        assert_eq!(class.index(), index, "{class:?}");
    }
}

#[test]
fn test_highlights() {
    use super::HighlightKind as K;
    let query = Query::parse("map:upward -(player:x OR tag:y) word");
    let highlights: Vec<_> = query
        .highlights()
        .iter()
        .map(|highlight| (highlight.range.clone(), highlight.kind))
        .collect();
    assert_eq!(
        highlights,
        [
            (0..10, K::Term),
            (11..12, K::Operator),
            (12..13, K::Operator),
            (13..21, K::Term),
            (22..24, K::Operator),
            (25..30, K::Term),
            (30..31, K::Operator),
        ]
    );
}

#[test]
fn test_counts() {
    assert_eq!(which("kills:31"), [true, false, false]);
    assert_eq!(which("kills:=30"), [false, true, false]);
    assert_eq!(which("kills:>=30"), [true, true, false]);
    assert_eq!(which("kills:>30"), [true, false, false]);
    assert_eq!(which("kills:26..30"), [false, true, false]);
    assert_eq!(which("kills:..3"), [true, true, false]);
    assert_eq!(which("ubers:>0"), [true, false, false]);
    assert_eq!(which("STREAK:>=10"), [true, false, false]);
    // Nobody got more than 31
    assert_eq!(which("-kills:>31"), [true, true, false]);
    // As for every field, `!=` leaves out: neither demo is without a player with no kills
    assert_eq!(which("kills:!=0"), [false, false, false]);
    assert_eq!(which("-kills:0"), [false, false, false]);
    assert!(Query::parse("kills:>3").needs().players);
    assert!(Query::parse("kills:>3").needs().counts);
    assert!(Query::parse("player:(x -streak:0)").needs().counts);
    assert!(!Query::parse("kills:>3").needs().chat);
    // Only a count's field reads the counts
    assert!(!Query::parse("class:spy kill:x chat:y").needs().counts);
    assert!(unknown_unparsed("kills:>3"));
    assert!(unknown_unparsed("-kills:>3"));
}

#[test]
fn test_counts_bind_to_the_player_beside_them() {
    assert_eq!(which("player:moriarty kills:>30"), [true, false, false]);
    assert_eq!(which("player:watson kills:>=30"), [false, true, false]);
    assert_eq!(which("client:sherlock streak:>=8"), [true, false, false]);
    assert_eq!(which("client:sherlock streak:>8"), [false, false, false]);
    assert_eq!(which("player:sherlock -backstabs:0"), [true, false, false]);
    // Each about anyone at the top, so two players can make it
    assert_eq!(which("class:medic kills:>30"), [true, false, false]);
    // But one player inside player:( … )
    assert_eq!(
        which("player:(class:medic kills:>30)"),
        [false, false, false]
    );
    assert_eq!(
        which("player:(class:scout kills:>=30)"),
        [true, true, false]
    );
    assert_eq!(
        which("player:(class:scout kills:>30)"),
        [true, false, false]
    );
    assert_eq!(
        which("player:(moriarty class:scout kills:>30)"),
        [true, false, false]
    );
    assert_eq!(
        which("player:(class:(spy OR medic) ubers:>5)"),
        [true, false, false]
    );
    // What's beside player:( … ) is about that player too
    assert_eq!(
        which("player:(class:medic -ubers:0) class:spy"),
        [false, false, false]
    );
    assert_eq!(
        which("player:(class:medic -ubers:0) kills:3"),
        [true, false, false]
    );
    assert!(!Query::parse("player:(class:spy kills:>3)").has_errors());
}

#[test]
fn test_chat() {
    assert_eq!(which("chat:gg"), [false, false, false]);
    assert_eq!(which("chat:\"gl hf\""), [true, false, false]);
    assert_eq!(which("chat:luck"), [true, false, false]);
    assert_eq!(which("chat:=\"good game\""), [false, true, false]);
    assert_eq!(which("chat:=good"), [false, false, false]);
    // A value that folds to nothing is unfinished, rather than in every line, wherever it is
    assert_eq!(which("chat:\""), [true, true, true]);
    assert_eq!(which("-chat:\" \" upward"), which("upward"));
    assert!(!Query::parse("player:\"\" upward").needs().analysis());
    // Folded, as typed
    assert_eq!(which("chat:GOOD"), [true, true, false]);
    // Who said it
    assert_eq!(which("player:watson chat:luck"), [true, false, false]);
    assert_eq!(which("player:moriarty chat:luck"), [false, false, false]);
    assert_eq!(which("client:sherlock chat:gl"), [true, false, false]);
    // One line, or maybe two, by two players
    assert_eq!(which("chat:(good game)"), [false, true, false]);
    assert_eq!(which("chat:good chat:game"), [true, true, false]);
    assert_eq!(which("chat:(good -game)"), [true, false, false]);
    assert_eq!(which("chat:((good OR nice) shot)"), [true, false, false]);
    assert_eq!(which("chat:((good OR nice) game)"), [false, true, false]);
    // A player who said both, in two lines
    assert_eq!(
        which("player:(watson chat:good chat:shot)"),
        [true, false, false]
    );
    assert_eq!(
        which("player:(watson chat:(good shot))"),
        [false, false, false]
    );
    // Nobody said it
    assert_eq!(which("-chat:luck"), [false, true, false]);
    assert!(Query::parse("chat:x").needs().chat);
    assert!(Query::parse("player:(x chat:y)").needs().chat);
    assert!(Query::parse("chat:x").needs().analysis());
    assert!(unknown_unparsed("chat:x"));
    assert!(unknown_unparsed("-chat:(x y)"));
}

#[test]
fn test_fields_in_player_parentheses() {
    // Only the ones about a player
    assert_eq!(
        problems("player:(x map:upward)"),
        [ProblemKind::FieldInGroup]
    );
    assert_eq!(problems("player:(x has:tags)"), [ProblemKind::FieldInGroup]);
    assert_eq!(problems("class:(spy kills:3)"), [ProblemKind::FieldInGroup]);
    assert_eq!(problems("chat:(gg class:spy)"), [ProblemKind::FieldInGroup]);
    // Their parentheses take their own field, there too
    assert_eq!(
        super::group_at("player:(x class:(sp", 18),
        Some(Field::Class)
    );
    assert_eq!(super::group_at("player:(x chat:(go", 17), Some(Field::Chat));
    assert_eq!(super::group_at("player:(x (wat", 13), Some(Field::Player));
    // And not elsewhere
    assert_eq!(super::group_at("map:(x class:(sp", 15), Some(Field::Map));
}

#[test]
fn test_count_errors() {
    for (query, kind) in [
        (
            "kills:abc",
            ProblemKind::NotACount(Field::Count(Count::Kills)),
        ),
        (
            "kills:1.5",
            ProblemKind::NotACount(Field::Count(Count::Kills)),
        ),
        (
            "kills:-1",
            ProblemKind::NotACount(Field::Count(Count::Kills)),
        ),
        (
            "kills:>5..9",
            ProblemKind::NotACount(Field::Count(Count::Kills)),
        ),
        ("streak:9..5", ProblemKind::ReversedRange),
        ("chat:<x", ProblemKind::CantCompare(Field::Chat)),
    ] {
        // Before more text, so that a range isn't one being typed
        let query = format!("{query} upward");
        assert_eq!(problems(&query), [kind], "{query}");
        assert_eq!(which(&query), [false, false, false], "{query}");
    }
    // A value still being typed is left out
    assert!(!Query::parse("upward kills:>").has_errors());
    assert_eq!(which("upward kills:>"), [true, false, false]);
    // A range whose end is being typed reads as open
    assert_eq!(which("streak:9..5"), [true, false, false]);
    assert_eq!(problems("kills:1"), Vec::<ProblemKind>::new());
}

/// Random text from a small alphabet of what the syntax treats specially, as `fragbook-app`'s
/// property tests make it
fn random_text(count: usize) -> Vec<String> {
    const ALPHABET: [&str; 27] = [
        " ", "\"", "\\", ":", "!", "-", "(", ")", "=", "<", ">", ".", "OR", "AND", "NOT", "map",
        "class", "player", "chat", "kill", "kills", "é", "\u{301}", "€", "😀", "\t", "1",
    ];
    let mut rng = fastrand::Rng::with_seed(0x005e_a7c4);
    (0..count)
        .map(|_| {
            let len = rng.usize(0..20);
            (0..len)
                .map(|_| ALPHABET[rng.usize(0..ALPHABET.len())])
                .collect()
        })
        .collect()
}

#[test]
fn test_any_text_parses() {
    for text in random_text(5000) {
        let query = Query::parse(&text);
        for range in query
            .highlights()
            .iter()
            .map(|highlight| &highlight.range)
            .chain(query.problems().iter().map(|problem| &problem.span))
        {
            assert!(
                text.get(range.clone()).is_some(),
                "{text:?}: {range:?} isn't a range of the text"
            );
        }
        let _ = which(&text);
    }
}

#[test]
fn test_kills() {
    assert_eq!(which("kill:backstab"), [true, true, false]);
    assert_eq!(which("kill:=backstab"), [true, true, false]);
    assert_eq!(which("kill:=back"), [false, false, false]);
    assert_eq!(which("kill:drop"), [true, false, false]);
    assert_eq!(which("kill:airshot"), [false, true, false]);
    // By the kill feed's name or the game's, which a reskin has of its own
    for query in [
        "kill:black_rose",
        "kill:\"black rose\"",
        "kill:=\"Black Rose\"",
        "kill:spy-cicle",
        "kill:spy_cicle",
        "kill:\"spy cicle\"",
    ] {
        assert_eq!(which(query), [true, false, false], "{query}");
    }
    assert_eq!(which("kill:\"festive knife\""), [false, true, false]);
    assert_eq!(which("kill:knife"), [false, true, false]);
    // A class is the victim's, whole: the Spy-cicle killed a Scout
    assert_eq!(which("kill:spy"), [true, false, false]);
    assert_eq!(which("kill:(spy -taunt)"), [false, false, false]);
    assert_eq!(which("kill:medic"), [true, true, false]);
    // A short name too, rather than the kills whose names have it (Unarmed Combat)
    assert_eq!(which("kill:Med"), [true, true, false]);
    // Folded, as every value is
    assert_eq!(which("kill:\"Medic \""), [true, true, false]);
    assert_eq!(which("kill:Médic"), [true, true, false]);
    // A taunt kill named after its class, against a taunt kill of that class
    assert_eq!(which("kill:(taunt_spy spy)"), [false, false, false]);
    assert_eq!(which("kill:(taunt_spy soldier)"), [true, false, false]);
    assert_eq!(which("kill:(taunt spy)"), [true, false, false]);
    assert!(Query::parse("kill:x").needs().kill_kinds);
    assert!(Query::parse("kill:x").needs().players);
    assert!(!Query::parse("kill:x").needs().chat);
    assert!(!Query::parse("kills:3").needs().kill_kinds);
    assert!(unknown_unparsed("kill:backstab"));
    assert!(unknown_unparsed("-kill:(backstab medic)"));
    // A name that folds to nothing is left out, rather than finding every kill
    assert_eq!(which("map:upward kill:_"), [true, false, false]);
    assert_eq!(which("map:upward kill:\"-\""), [true, false, false]);
}

#[test]
fn test_a_group_of_kill_is_one_kill() {
    assert_eq!(which("kill:(backstab medic)"), [true, false, false]);
    assert_eq!(which("kill:(backstab scout)"), [false, true, false]);
    // Watson's backstab was of a Scout, his kill of a Medic another
    assert_eq!(which("kill:backstab kill:medic"), [true, true, false]);
    assert_eq!(
        which("kill:((backstab OR headshot) medic)"),
        [true, false, false]
    );
    assert_eq!(which("kill:(backstab -medic)"), [false, true, false]);
    assert_eq!(which("-kill:(backstab medic)"), [false, true, false]);
    // Bound to a player
    assert_eq!(
        which("player:sherlock kill:(backstab medic)"),
        [true, false, false]
    );
    assert_eq!(which("player:watson kill:backstab"), [false, true, false]);
    assert_eq!(which("player:moriarty -kill:backstab"), [true, true, false]);
    assert_eq!(
        which("player:sherlock -kill:backstab"),
        [false, false, false]
    );
    assert_eq!(
        which("player:(class:spy kill:(black_rose drop))"),
        [true, false, false]
    );
    assert_eq!(
        which("client:sherlock kill:(drop black_rose)"),
        [true, false, false]
    );
}

#[test]
fn test_kill_and_kills_point_at_each_other() {
    assert_eq!(
        problems("kill:>=20 upward"),
        [ProblemKind::CantCompare(Field::Kill)]
    );
    // A hint, which leaves the search as it is
    assert_eq!(
        problems("kill:20"),
        [ProblemKind::KillByNumber("20".into())]
    );
    assert!(!Query::parse("kill:20").has_errors());
    let message = |query: &str| {
        Query::parse(query)
            .problems()
            .first()
            .map_or_default(super::Problem::message)
    };
    assert!(message("kill:>=20 upward").contains("kills:"));
    assert!(message("kill:20").contains("kills:20"));
    assert!(message("kills:backstab upward").contains("kill:backstab"));
    assert!(!message("deaths:backstab upward").contains("kill:"));
}

#[test]
fn test_players_inside_each_others_are_tested_once() {
    // 16 players, who said nothing
    let demo = Demo {
        players: Some(
            (1..=16)
                .map(|n| player(n, &format!("Player {n}"), &[]))
                .collect(),
        ),
        ..pov()
    };
    // Each level is false for each player, and each player's would be tested for each player
    // around it: 16 to the 10th times the innermost
    let query = nested_players(10, "chat:zzz", "chat:zzz");
    let tested = demo.clone();
    assert_eq!(soon(move || truth(&query, &tested)), Truth::False);
    let query = nested_players(10, "chat:zzz", "kills:>=0");
    assert_eq!(soon(move || truth(&query, &demo)), Truth::True);
}

/// A picked map, as the library's picker writes it
const PICKED: &str = "map:=pl_borneo";

fn pick(text: &str) -> String {
    with_term(text, Field::Map, Some(PICKED))
}

#[test]
fn test_a_pick_goes_first() {
    assert_eq!(pick(""), PICKED);
    assert_eq!(pick("  "), PICKED);
    assert_eq!(pick("upward"), "map:=pl_borneo upward");
    // Before what's still being typed, which is left out only at the end
    assert_eq!(pick("upward class:sc"), "map:=pl_borneo upward class:sc");
    assert_eq!(pick("-x"), "map:=pl_borneo -x");
}

#[test]
fn test_a_pick_replaces_the_fields_terms() {
    assert_eq!(pick("map:upward x"), "map:=pl_borneo x");
    assert_eq!(pick("x map:upward"), "map:=pl_borneo x");
    assert_eq!(pick("x Map:=pl_upward y"), "map:=pl_borneo x y");
    assert_eq!(pick("map:a map:b"), PICKED);
    assert_eq!(pick("map:\"pl upward\" x"), "map:=pl_borneo x");
    assert_eq!(pick("(a)map:b(c)"), "map:=pl_borneo (a) (c)");
    // After a stray `)`, which ends a part joined to the rest by AND
    assert_eq!(pick("a ) map:b"), "map:=pl_borneo a )");
    // Removed, for none
    assert_eq!(with_term("map:a upward", Field::Map, None), "upward");
    assert_eq!(with_term("upward map:a", Field::Map, None), "upward");
    assert_eq!(with_term("map:a", Field::Map, None), "");
}

#[test]
fn test_a_pick_keeps_the_terms_it_cant_replace() {
    // Negated, compared otherwise, or in parentheses
    assert_eq!(pick("-map:a"), "map:=pl_borneo -map:a");
    assert_eq!(pick("NOT map:a"), "map:=pl_borneo NOT map:a");
    assert_eq!(pick("map:!=a"), "map:=pl_borneo map:!=a");
    assert_eq!(pick("map:(a OR b)"), "map:=pl_borneo map:(a OR b)");
    assert_eq!(pick("(map:a x)"), "map:=pl_borneo (map:a x)");
    // Right after a name and its colon alone, which taking it out would give it as a value:
    // `class: map:a scout` is Scout, `class: scout` isn't. `has:` takes none, but is left out at
    // the end, which `has: map:a` would leave it.
    assert_eq!(
        pick("class: map:a scout"),
        "map:=pl_borneo class: map:a scout"
    );
    assert_eq!(pick("has: map:a"), "map:=pl_borneo has: map:a");
    // Beside an OR
    assert_eq!(pick("map:a OR x"), "map:=pl_borneo (map:a OR x)");
    // Of another field, or unfinished
    assert_eq!(pick("player:map:a"), "map:=pl_borneo player:map:a");
    assert_eq!(pick("map:"), "map:=pl_borneo map:");
    assert_eq!(pick("map: player:x"), "map:=pl_borneo map: player:x");
    // Parentheses past the deepest the parser reads count for nothing: `a` is in 64 of them, and
    // the OR outside them all
    let deep = format!("{}a{} OR b", "(".repeat(65), ")".repeat(64));
    assert!(
        pick(&deep).starts_with("map:=pl_borneo (("),
        "{}",
        pick(&deep)
    );
}

#[test]
fn test_a_name_alone_and_its_value_are_a_term() {
    // As a pasted "Map: badwater"
    assert_eq!(pick("Map: badwater x"), "map:=pl_borneo x");
    assert_eq!(pick("x map: \"pl b\""), "map:=pl_borneo x");
    assert_eq!(with_term("map: badwater", Field::Map, None), "");
    assert_eq!(pick("-map: badwater"), "map:=pl_borneo -map: badwater");
    // Compared otherwise, as it would be written together
    assert_eq!(pick("map: !=badwater"), "map:=pl_borneo map: !=badwater");
    assert_eq!(
        with_term("map: <>badwater x", Field::Map, None),
        "map: <>badwater x"
    );
    assert_eq!(
        field_terms("map: !=badwater", Field::Map),
        Vec::<std::ops::Range<usize>>::new()
    );
}

#[test]
fn test_terms_are_the_same_by_what_they_find() {
    assert!(same_terms("player:[U:1:5]", "player:=[U:1:5]"));
    assert!(same_terms("player:[U:1:5]", "PLAYER:76561197960265733"));
    assert!(same_terms("map:=koth", "MAP:==koth"));
    assert!(!same_terms("map:koth", "map:=koth"));
    assert!(!same_terms("class:sc map:x", "map:x"));
}

#[test]
fn test_picking_again_takes_out_that_term_alone() {
    let without = |text: &str, term: &str| without_term(text, Field::Map, term);
    assert_eq!(
        without("map:=a map:=b x", "map:=a").as_deref(),
        Some("map:=b x")
    );
    assert_eq!(
        without("x map:=a y map:=b", "map:=b").as_deref(),
        Some("x map:=a y")
    );
    // However it's written, every time it's there
    assert_eq!(
        without("MAP:==a map:=b map:=a", "map:=a").as_deref(),
        Some("map:=b")
    );
    // Not a term that finds more, or one the picker leaves
    assert_eq!(without("map:a map:=b", "map:=a"), None);
    assert_eq!(without("-map:=a (map:=a x)", "map:=a"), None);
    assert_eq!(without("", "map:=a"), None);
}

#[test]
fn test_a_pick_doesnt_join_an_or() {
    assert_eq!(pick("a OR b"), "map:=pl_borneo (a OR b)");
    assert_eq!(pick("OR b"), "map:=pl_borneo (OR b)");
    // Closed before a stray `)`, which ends the part joined by AND to the rest, so that an OR
    // after it doesn't join the pick
    assert_eq!(pick("a OR b ) c"), "map:=pl_borneo (a OR b) ) c");
    assert_eq!(pick("a OR b ) c OR d"), "map:=pl_borneo (a OR b) ) c OR d");
    // `map:c` is beside an OR in its part, so it stays
    assert_eq!(
        pick("a OR b ) map:c d OR e"),
        "map:=pl_borneo (a OR b) ) map:c d OR e"
    );
    // Not closed where closing would change what they mean: a value still being typed, an
    // unclosed phrase, or parentheses left open
    assert_eq!(pick("a OR class:sc"), "map:=pl_borneo (a OR class:sc");
    assert_eq!(pick("a OR \"b c"), "map:=pl_borneo (a OR \"b c");
    // Nor where what's typed next goes with the end
    assert_eq!(pick("a OR"), "map:=pl_borneo (a OR");
    assert_eq!(pick("a OR b -"), "map:=pl_borneo (a OR b -");
    assert_eq!(pick("a OR class:"), "map:=pl_borneo (a OR class:");
    // Nor where what's typed next goes in parentheses of the search's own, left open, which
    // closing them would end
    assert_eq!(pick("a OR (b"), "map:=pl_borneo (a OR (b");
    assert_eq!(pick("a OR class:("), "map:=pl_borneo (a OR class:(");
    assert_eq!(pick("a OR (b) (c d"), "map:=pl_borneo (a OR (b) (c d");
    // A part after a stray `)` is joined to the rest by AND already
    assert_eq!(pick("a ) b OR c"), "map:=pl_borneo a ) b OR c");
}

/// Random searches with terms of `map:` and `player:` among the words, which the picks replace or
/// keep, words of the fields the search treats apart (the flags, the ordered values, what a
/// player's binds to), and most words apart
fn random_searches(count: usize) -> Vec<String> {
    const WORDS: [&str; 47] = [
        "(",
        ")",
        "(",
        ")",
        "-",
        "OR",
        "OR",
        "OR",
        "AND",
        "NOT",
        "\"",
        "upward",
        "borneo",
        "pl",
        "x",
        "\"pl borneo\"",
        "map:",
        "map:upward",
        "map:=pl_upward",
        "MAP:koth",
        "map:!=pl_borneo",
        // After `map:`, a negated value of its own
        "!=pl_borneo",
        "map:pl",
        "map:=pl_borneo",
        "map:\"pl_\"",
        "map:(upward OR borneo)",
        "class:",
        "class:sc",
        "class:spy",
        "class:medic",
        "has:",
        "has:played",
        "has:ta",
        "type:",
        "type:stv",
        "length:>10",
        "length:20min..",
        "kills:>=5",
        "player:",
        "player:watson",
        "player:=[U:1:5]",
        "player:sherlock",
        "-player:moriarty",
        "client:sherlock",
        "tag:",
        "name:",
        ":",
    ];
    let mut rng = fastrand::Rng::with_seed(0x0e_d175);
    (0..count)
        .map(|_| {
            let mut text = String::new();
            for _ in 0..rng.usize(0..10) {
                text.push_str(WORDS[rng.usize(0..WORDS.len())]);
                if rng.u8(0..10) != 0 {
                    text.push(' ');
                }
            }
            text
        })
        .collect()
}

/// The demos that the property tests of picks match: the three, and a POV demo and an unparsed one
/// on the picked map
fn pick_demos() -> [Demo; 5] {
    let on_borneo = |demo: Demo| Demo {
        name: format!("{} on borneo", demo.name),
        map: "pl_borneo".into(),
        ..demo
    };
    [
        pov(),
        stv(),
        unparsed(),
        on_borneo(pov()),
        on_borneo(unparsed()),
    ]
}

/// Removing the terms a picker replaces leaves the rest meaning what it did: a search without
/// errors finds what the rest and each term it took out find
#[test]
fn test_what_a_pick_takes_out_is_anded() {
    let demos = pick_demos();
    let mut took_out = 0;
    for text in random_searches(20_000) {
        let rest = with_term(&text, Field::Map, None);
        assert!(
            field_terms(&rest, Field::Map).is_empty(),
            "{text:?} → {rest:?}"
        );
        if Query::parse(&text).has_errors() {
            continue;
        }
        let terms: Vec<&str> = field_terms(&text, Field::Map)
            .into_iter()
            .filter_map(|span| text.get(span))
            .collect();
        took_out += usize::from(!terms.is_empty());
        for demo in &demos {
            assert_eq!(
                truth(&text, demo),
                Truth::all(
                    std::iter::once(truth(&rest, demo))
                        .chain(terms.iter().map(|term| truth(term, demo)))
                ),
                "{text:?} → {rest:?}, {terms:?}, {}",
                demo.name
            );
        }
    }
    // Enough of them had terms to take out to tell
    assert!(took_out > 2000, "{took_out}");
}

/// Taking out one of the terms a picker replaces leaves the field's others, and the rest meaning
/// what it did, as taking out all of them does
#[test]
fn test_what_picking_again_takes_out_is_anded() {
    let demos = pick_demos();
    let mut kept_some = 0;
    for text in random_searches(10_000) {
        let terms: Vec<&str> = field_terms(&text, Field::Map)
            .into_iter()
            .filter_map(|span| text.get(span))
            .collect();
        for &term in &terms {
            let rest = without_term(&text, Field::Map, term).expect("it has the term");
            // But for the spaces at the end of the search, which it leaves out, as an unclosed
            // phrase there has them
            let others: Vec<&str> = terms
                .iter()
                .copied()
                .filter(|other| !same_terms(other, term))
                .map(str::trim_end)
                .collect();
            let left: Vec<&str> = field_terms(&rest, Field::Map)
                .into_iter()
                .filter_map(|span| rest.get(span))
                .collect();
            assert_eq!(left, others, "{text:?} - {term:?} → {rest:?}");
            kept_some += usize::from(!others.is_empty());
            if Query::parse(&text).has_errors() {
                continue;
            }
            for demo in &demos {
                assert_eq!(
                    truth(&text, demo),
                    Truth::all([truth(&rest, demo), truth(term, demo)]),
                    "{text:?} - {term:?} → {rest:?}, {}",
                    demo.name
                );
            }
        }
    }
    // Enough of them had another term to keep to tell
    assert!(kept_some > 200, "{kept_some}");
}

/// A pick finds what the rest of the search finds that the picked term finds, and is the one term
/// the next pick replaces
#[test]
fn test_a_pick_is_anded_with_the_rest() {
    let demos = pick_demos();
    let (mut replaced, mut wrapped) = (0, 0);
    for text in random_searches(20_000) {
        let rest = with_term(&text, Field::Map, None);
        let picked = pick(&text);
        assert_eq!(
            field_terms(&picked, Field::Map),
            vec![0..PICKED.len()],
            "{text:?} → {picked:?}"
        );
        assert_eq!(pick(&picked), picked, "{text:?}");
        replaced += usize::from(!field_terms(&text, Field::Map).is_empty());
        wrapped +=
            usize::from(picked.starts_with(&format!("{PICKED} (")) && !rest.starts_with('('));
        assert_eq!(
            Query::parse(&rest).has_errors(),
            Query::parse(&picked).has_errors(),
            "{text:?} → {picked:?}"
        );
        if Query::parse(&rest).has_errors() {
            continue;
        }
        for demo in &demos {
            assert_eq!(
                truth(&picked, demo),
                Truth::all([truth(PICKED, demo), truth(&rest, demo)]),
                "{text:?} → {picked:?}, {}",
                demo.name
            );
        }
    }
    assert!(
        replaced > 2000 && wrapped > 1000,
        "{replaced} replaced, {wrapped} wrapped"
    );
}

/// A picked player is the one term of `player:` the next pick replaces, and keeps the rest's
/// errors. What it finds isn't the rest's and its own: the attributes beside it are about them.
#[test]
fn test_a_picked_player_is_its_one_term() {
    const PLAYER: &str = "player:=[U:1:5]";
    for text in random_searches(20_000) {
        let picked = with_term(&text, Field::Player, Some(PLAYER));
        let rest = with_term(&text, Field::Player, None);
        assert_eq!(
            field_terms(&picked, Field::Player),
            vec![0..PLAYER.len()],
            "{text:?} → {picked:?}"
        );
        assert_eq!(
            with_term(&picked, Field::Player, Some(PLAYER)),
            picked,
            "{text:?}"
        );
        assert_eq!(
            Query::parse(&rest).has_errors(),
            Query::parse(&picked).has_errors(),
            "{text:?} → {picked:?}"
        );
    }
}

#[test]
fn test_any_text_can_be_picked_in() {
    for text in random_text(5000) {
        for field in [Field::Map, Field::Player] {
            for span in field_terms(&text, field) {
                assert!(text.get(span.clone()).is_some(), "{text:?}: {span:?}");
            }
            let _ = with_term(&text, field, Some("x:=y"));
            let _ = with_term(&text, field, None);
        }
    }
}
