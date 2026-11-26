//! Whether a demo matches a query

use super::{Count, DemoType, Field, Has, Node, Term, Test, Truth};
use crate::demo::analyzer::MIN_CLASS_SECONDS;

/// What a query looks at in a demo, borrowed from wherever the demo is kept. The text is folded,
/// as [`super::fold`] folds it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Candidate<'a> {
    /// The file name, without `.dem`
    pub name: &'a str,
    pub map: &'a str,
    /// The header's server: its name for a SourceTV demo, its address for a POV demo
    pub server: &'a str,
    /// The server's name, for a POV demo whose start or parse had it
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
    /// Whether it was played from the app, or marked as played
    pub played: bool,
    /// Its players, `None` if it hasn't been analyzed
    pub players: Option<&'a [Player<'a>]>,
}

/// A player of a demo, as a query looks at them
#[derive(Clone, Copy, Debug, Default)]
pub struct Player<'a> {
    /// The 64-bit SteamID, 0 for a bot
    pub steam_id: u64,
    /// Every name they had in the demo, folded
    pub names: &'a [String],
    /// Seconds played as each class, in the order of `PlayerSummary::time_on_class` (see
    /// [`super::Class::index`])
    pub class_seconds: [f64; 9],
    /// Whether they recorded the demo
    pub is_recorder: bool,
    /// What they did, by [`Count::index`]
    pub counts: [u32; Count::ALL.len()],
    /// The lines they said in the chat, folded, one per line, so that a folded value, which has
    /// no line break, is found within one
    pub chat: &'a str,
    /// The kinds of kill they made, one per line: the victim's class as the game numbers it, 0
    /// if unknown, then the kill's names (`kill_name`s of its kill icon, weapon and item, and
    /// `drop` and `airshot` for its marks), each after a tab
    pub kill_kinds: &'a str,
}

/// What the terms inside the nodes around a node are about
#[derive(Clone, Copy, Default)]
struct Scope<'p, 'a> {
    /// Inside a [`Node::AnyPlayer`]
    player: Option<&'p Player<'a>>,
    /// Inside a [`Node::AnyItem`]: the player's item, a line of their chat or a kind of kill
    item: Option<&'a str>,
}

pub(super) fn matches(node: &Node, demo: &Candidate) -> Truth {
    eval(node, demo, Scope::default())
}

/// Whether `node` holds for `demo`, and for the player and item in `scope`. Terms about players,
/// and about the server's name where the header only has its address, are unknown for a demo that
/// hasn't been analyzed, and AND, OR and NOT treat unknown as Kleene's logic does.
fn eval<'a>(node: &Node, demo: &Candidate<'a>, scope: Scope<'_, 'a>) -> Truth {
    let player = scope.player;
    match node {
        Node::All => Truth::True,
        Node::Word(word) => demo_text(demo)
            .any(|text| text.contains(word.as_str()))
            .into(),
        Node::SteamId(id) => player.is_some_and(|player| player.steam_id == *id).into(),
        Node::Term(term) => eval_term(term, demo, scope),
        Node::Has(has) => match has {
            Has::Tags => !demo.tags.is_empty(),
            Has::Events => !demo.bookmarks.is_empty() || !demo.killstreaks.is_empty(),
            Has::Bookmarks => !demo.bookmarks.is_empty(),
            Has::Killstreaks => !demo.killstreaks.is_empty(),
            Has::Played => demo.played,
        }
        .into(),
        Node::Type(demo_type) => match demo_type {
            DemoType::Pov => !demo.is_stv,
            DemoType::Stv => demo.is_stv,
        }
        .into(),
        Node::Not(node) => !eval(node, demo, scope),
        Node::And(nodes) => Truth::all(nodes.iter().map(|node| eval(node, demo, scope))),
        Node::Or(nodes) => Truth::any(nodes.iter().map(|node| eval(node, demo, scope))),
        Node::AnyPlayer(node) => demo.players.map_or(Truth::Unknown, |players| {
            Truth::any(players.iter().map(|player| {
                let scope = Scope {
                    player: Some(player),
                    item: None,
                };
                eval(node, demo, scope)
            }))
        }),
        Node::AnyItem(field, node) => {
            let Some(player) = player else {
                return Truth::False;
            };
            Truth::any(items(*field, player).map(|item| {
                let scope = Scope {
                    item: Some(item),
                    ..scope
                };
                eval(node, demo, scope)
            }))
        }
        Node::IsRecorder => player.is_some_and(|player| player.is_recorder).into(),
        // Gone once bound
        Node::Group(node) | Node::PlayerGroup(node) | Node::ItemGroup(_, node) => {
            eval(node, demo, scope)
        }
    }
}

/// The items of the field that `player` has: the lines they said, the kinds of kill they made
fn items<'a>(field: Field, player: &Player<'a>) -> impl Iterator<Item = &'a str> {
    let text = match field {
        Field::Chat => player.chat,
        Field::Kill => player.kill_kinds,
        _ => "",
    };
    // An empty text has no lines, rather than an empty one. The lines hold no `\r`, which folding
    // makes a space.
    text.lines()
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

fn eval_term(term: &Term, demo: &Candidate, scope: Scope) -> Truth {
    let player = scope.player;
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
            // A POV demo's header only has the server's address. Its name is read from the
            // demo's start, and failing that is only known once the demo is analyzed. A SourceTV
            // demo's header has the name.
            if !found && !demo.is_stv && demo.hostname.is_none() && demo.players.is_none() {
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
                .is_some_and(|&seconds| seconds > MIN_CLASS_SECONDS),
            _ => false,
        }),
        // A line of the player's, which `bind` makes sure this is inside
        Field::Chat => scope
            .item
            .is_some_and(|line| text_matches(&term.test, [line].into_iter())),
        // A kind of kill of the player's, as `items` gives it
        Field::Kill => scope.item.is_some_and(|kill| {
            let (victim, names) = kill.split_once('\t').unwrap_or((kill, ""));
            match &term.test {
                Test::Class(class) => victim.parse() == Ok(class.index() + 1),
                // A folded value has no tab, so it's found within one name, and needn't be looked
                // for in each
                Test::Contains(wanted) => names.contains(wanted.as_str()),
                test => text_matches(test, names.split('\t')),
            }
        }),
        Field::Count(count) => player.is_some_and(|player| {
            player
                .counts
                .get(count.index())
                .is_some_and(|&n| number(i64::from(n)))
        }),
    };
    truth.into()
}
