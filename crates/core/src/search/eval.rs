//! Whether a demo matches a query

use super::{DemoType, Field, Has, Node, Term, Test, Truth};

/// What a query looks at in a demo, borrowed from wherever the demo is kept. The text is folded,
/// as [`super::fold`] folds it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Candidate<'a> {
    /// The file name, without `.dem`
    pub name: &'a str,
    pub map: &'a str,
    /// The header's server: its name for a SourceTV demo, its address for a POV demo
    pub server: &'a str,
    /// The server's name from the demo's parse, if it has one
    pub hostname: Option<&'a str>,
    /// The header's player who recorded the demo, `sourcetv demo` for SourceTV demos
    pub client: &'a str,
    pub folder_label: &'a str,
    pub folder_path: &'a str,
    pub tags: &'a [String],
    pub bookmarks: &'a [String],
    pub killstreaks: &'a [String],
    /// When it was recorded: the file's mtime, in seconds since the epoch
    pub recorded: i64,
    /// How long it plays, in whole seconds
    pub length: i64,
    /// In bytes
    pub size: i64,
    pub is_stv: bool,
    /// Its players, `None` if it hasn't been analysed
    pub players: Option<&'a [Player<'a>]>,
}

/// A player of a demo, as a query looks at them
#[derive(Clone, Copy, Debug, Default)]
pub struct Player<'a> {
    /// The 64-bit SteamID, 0 for a bot
    pub steam_id: u64,
    /// Every name they had in the demo, folded
    pub names: &'a [String],
    /// Seconds played as each class, in the order of [`super::Class::ALL`]
    pub class_seconds: [f32; 9],
    /// Whether they recorded the demo
    pub is_recorder: bool,
}

/// The time a class must be played for to count, as the players tab counts it: some demos have
/// classes played for less
const CLASS_MIN_SECONDS: f32 = 1.0;

pub(super) fn matches(node: &Node, demo: &Candidate) -> Truth {
    eval(node, demo, None)
}

/// Whether `node` holds for `demo`, and for `player`, inside a [`Node::AnyPlayer`]. Terms about
/// players, and about the server's name where the header only has its address, are unknown for
/// a demo that hasn't been analysed, and AND, OR and NOT treat unknown as Kleene's logic does.
fn eval(node: &Node, demo: &Candidate, player: Option<&Player>) -> Truth {
    match node {
        Node::All => Truth::True,
        Node::Word(word) => demo_text(demo)
            .any(|text| text.contains(word.as_str()))
            .into(),
        Node::SteamId(id) => player.is_some_and(|player| player.steam_id == *id).into(),
        Node::Term(term) => eval_term(term, demo, player),
        Node::Has(has) => match has {
            Has::Tags => !demo.tags.is_empty(),
            Has::Events => !demo.bookmarks.is_empty() || !demo.killstreaks.is_empty(),
            Has::Bookmarks => !demo.bookmarks.is_empty(),
            Has::Killstreaks => !demo.killstreaks.is_empty(),
        }
        .into(),
        Node::Type(demo_type) => match demo_type {
            DemoType::Pov => !demo.is_stv,
            DemoType::Stv => demo.is_stv,
        }
        .into(),
        Node::Not(node) => !eval(node, demo, player),
        Node::And(nodes) => {
            let mut truth = Truth::True;
            for node in nodes {
                match eval(node, demo, player) {
                    Truth::False => return Truth::False,
                    Truth::Unknown => truth = Truth::Unknown,
                    Truth::True => (),
                }
            }
            truth
        }
        Node::Or(nodes) => {
            let mut truth = Truth::False;
            for node in nodes {
                match eval(node, demo, player) {
                    Truth::True => return Truth::True,
                    Truth::Unknown => truth = Truth::Unknown,
                    Truth::False => (),
                }
            }
            truth
        }
        Node::AnyPlayer(node) => {
            let Some(players) = demo.players else {
                return Truth::Unknown;
            };
            let mut truth = Truth::False;
            for player in players {
                match eval(node, demo, Some(player)) {
                    Truth::True => return Truth::True,
                    Truth::Unknown => truth = Truth::Unknown,
                    Truth::False => (),
                }
            }
            truth
        }
        Node::IsRecorder => player.is_some_and(|player| player.is_recorder).into(),
        // Gone once bound
        Node::Group(node) | Node::PlayerGroup(node) => eval(node, demo, player),
    }
}

/// The text a word is looked for in: the demo's own, not its players'
fn demo_text<'a>(demo: &Candidate<'a>) -> impl Iterator<Item = &'a str> {
    [demo.name, demo.map, demo.server, demo.client]
        .into_iter()
        .chain(demo.hostname)
        .chain(demo.tags.iter().map(String::as_str))
        .chain(demo.bookmarks.iter().map(String::as_str))
        .chain(demo.killstreaks.iter().map(String::as_str))
}

/// Whether one of `values` passes a test of text
fn text_matches<'a>(test: &Test, mut values: impl Iterator<Item = &'a str>) -> bool {
    match test {
        Test::Contains(wanted) => values.any(|value| value.contains(wanted.as_str())),
        Test::Equals(wanted) => values.any(|value| value == wanted),
        Test::Numbers(_) | Test::Dates(_) | Test::SteamId(_) | Test::Class(_) => false,
    }
}

fn eval_term(term: &Term, demo: &Candidate, player: Option<&Player>) -> Truth {
    let number = |n: i64| match &term.test {
        Test::Numbers(range) => range.contains(n),
        Test::Dates(range) => range.contains(n),
        _ => false,
    };
    let truth = match term.field {
        Field::Name => text_matches(&term.test, [demo.name].into_iter()),
        Field::Map => text_matches(&term.test, [demo.map].into_iter()),
        Field::Server => {
            let found = text_matches(&term.test, [demo.server].into_iter().chain(demo.hostname));
            // A POV demo's header only has the server's address, and its name is only known once
            // the demo is analysed
            if !found && demo.hostname.is_none() && demo.players.is_none() {
                return Truth::Unknown;
            }
            found
        }
        Field::Client => match &term.test {
            // Of the player who recorded it, whom `bind` makes sure this is about
            Test::SteamId(id) => player.is_some_and(|player| player.steam_id == *id),
            _ => text_matches(&term.test, [demo.client].into_iter()),
        },
        Field::Folder => text_matches(
            &term.test,
            [demo.folder_label, demo.folder_path].into_iter(),
        ),
        Field::Tag => text_matches(&term.test, demo.tags.iter().map(String::as_str)),
        Field::Event => text_matches(
            &term.test,
            demo.bookmarks
                .iter()
                .chain(demo.killstreaks)
                .map(String::as_str),
        ),
        Field::Recorded => number(demo.recorded),
        Field::Length => number(demo.length),
        Field::Size => number(demo.size),
        Field::Player => player.is_some_and(|player| match &term.test {
            Test::SteamId(id) => player.steam_id == *id,
            _ => text_matches(&term.test, player.names.iter().map(String::as_str)),
        }),
        Field::Class => player.is_some_and(|player| match &term.test {
            Test::Class(class) => player
                .class_seconds
                .get(class.index())
                .is_some_and(|&seconds| seconds > CLASS_MIN_SECONDS),
            _ => false,
        }),
    };
    truth.into()
}
