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
    /// The kills of each of their streaks, in order, which only what a search found looks at
    /// (see [`found`]): a search of `streak:` is of the longest, in `counts`
    pub streaks: &'a [u32],
}

/// What the terms inside the nodes around a node are about
#[derive(Clone, Copy, Default)]
struct Scope<'p, 'a> {
    /// Inside a [`Node::AnyPlayer`]
    player: Option<&'p Player<'a>>,
    /// Inside a [`Node::AnyItem`]: the player's item, a line of their chat or a kind of kill
    item: Option<&'a str>,
}

/// What's known of a demo's [`Node::AnyPlayer`]s, each of which tests the demo's players in turn
/// whatever the nodes around it are about, so that one inside another's is looked at once, rather
/// than once for each player around it, which would make a search's time grow exponentially with
/// how deep they're nested
#[derive(Default)]
struct Memo<'n> {
    /// Whether each of those inside another's holds
    truths: Vec<(&'n Node, Truth)>,
    /// Those [`find`] has looked into
    found: Vec<&'n Node>,
}

pub(super) fn matches(node: &Node, demo: &Candidate) -> Truth {
    eval(node, demo, Scope::default(), &mut Memo::default())
}

/// Something of a player's that a query's terms found, which their highlights show. `player` is
/// their index in the candidate's players.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// One of their items, by its line in their `chat` ([`Field::Chat`]) or `kill_kinds`
    /// ([`Field::Kill`])
    Item {
        player: usize,
        field: Field,
        line: usize,
    },
    /// Their airshots, which `airshots:` counts
    Airshots { player: usize },
    /// One of their streaks, by its index in their `streaks`
    Streak { player: usize, streak: usize },
}

/// What the terms of `node` found in `demo`, outside every NOT: for each [`Node::AnyItem`] there,
/// the items that make it true, and for each term of `airshots:` and `streak:`, the counts made
/// from the highlights, what it counts, of each player who makes the [`Node::AnyPlayer`] around
/// it true, in the branches of AND and OR the demo holds. A term of `streak:` finds each streak
/// it would hold for, were it the longest, so `streak:>=5` finds every one of 5 kills or more.
pub(super) fn found(node: &Node, demo: &Candidate) -> Vec<Found> {
    let mut memo = Memo::default();
    let mut found = Vec::new();
    if eval(node, demo, Scope::default(), &mut memo) == Truth::True {
        find(node, demo, None, &mut memo, &mut found);
    }
    found
}

/// What makes `node` hold for `player`, the player of the [`Node::AnyPlayer`] around it, if any,
/// by their index in the demo's. Every node it's called on holds: an AND that does has no part
/// that doesn't, and of the others, only the parts that hold are looked into.
fn find<'n, 'a>(
    node: &'n Node,
    demo: &Candidate<'a>,
    player: Option<(usize, &Player<'a>)>,
    memo: &mut Memo<'n>,
    found: &mut Vec<Found>,
) {
    let scope = Scope {
        player: player.map(|(_index, of)| of),
        item: None,
    };
    match node {
        // All of them hold
        Node::And(nodes) => {
            for node in nodes {
                find(node, demo, player, memo, found);
            }
        }
        Node::Or(nodes) => {
            for node in nodes {
                if eval(node, demo, scope, memo) == Truth::True {
                    find(node, demo, player, memo, found);
                }
            }
        }
        // Inside another player's too, which `bind` leaves for an identity beside an attribute in
        // an OR: `player:x (class:spy OR player:y)`. It's about the demo's players whoever the
        // player around it is, so what it finds is the same for each, and it's looked into once.
        Node::AnyPlayer(inner) => {
            if memo.found.iter().any(|of| std::ptr::eq(*of, node)) {
                return;
            }
            memo.found.push(node);
            for (index, of) in demo.players.unwrap_or_default().iter().enumerate() {
                let scope = Scope {
                    player: Some(of),
                    item: None,
                };
                if eval(inner, demo, scope, memo) == Truth::True {
                    find(inner, demo, Some((index, of)), memo, found);
                }
            }
        }
        Node::AnyItem(field, inner) => {
            let Some((player, of)) = player else {
                return;
            };
            for (line, item) in items(*field, of).enumerate() {
                let scope = Scope {
                    item: Some(item),
                    ..scope
                };
                if eval(inner, demo, scope, memo) == Truth::True {
                    found.push(Found::Item {
                        player,
                        field: *field,
                        line,
                    });
                }
            }
        }
        Node::Term(Term {
            field: Field::Count(count @ (Count::Airshots | Count::Streak)),
            test,
        }) => {
            let Some((player, of)) = player else {
                return;
            };
            if *count == Count::Streak {
                // Of which the longest is one, as the term holds
                for (streak, &kills) in of.streaks.iter().enumerate() {
                    if number_passes(test, kills.into()) {
                        found.push(Found::Streak { player, streak });
                    }
                }
            } else {
                found.push(Found::Airshots { player });
            }
        }
        // Gone once bound
        Node::Group(inner) | Node::PlayerGroup(inner) | Node::ItemGroup(_, inner) => {
            find(inner, demo, player, memo, found);
        }
        // What a NOT leaves out isn't there to be found
        Node::Not(_)
        | Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder => {}
    }
}

/// The players who make the first [`Node::AnyPlayer`] of `node` true, outside every NOT, in the
/// branches of AND and OR the demo holds, by their index in the demo's: the players the query is
/// about first, as `player:x player:y` is about x, and `class:spy` about each Spy
pub(super) fn players_found(node: &Node, demo: &Candidate) -> Vec<usize> {
    let mut memo = Memo::default();
    if eval(node, demo, Scope::default(), &mut memo) != Truth::True {
        return Vec::new();
    }
    first_players(node, demo, &mut memo).unwrap_or_default()
}

/// The players of the first [`Node::AnyPlayer`] that `node`, which holds, holds by, if it has one
/// outside every NOT. Every node it's called on is outside the players' terms, whose scope is the
/// demo's.
fn first_players<'n>(node: &'n Node, demo: &Candidate, memo: &mut Memo<'n>) -> Option<Vec<usize>> {
    match node {
        // All of them hold
        Node::And(nodes) => nodes
            .iter()
            .find_map(|node| first_players(node, demo, memo)),
        Node::Or(nodes) => nodes.iter().find_map(|node| {
            if eval(node, demo, Scope::default(), memo) == Truth::True {
                first_players(node, demo, memo)
            } else {
                None
            }
        }),
        Node::AnyPlayer(inner) => {
            let mut found = Vec::new();
            for (index, of) in demo.players.unwrap_or_default().iter().enumerate() {
                let scope = Scope {
                    player: Some(of),
                    item: None,
                };
                if eval(inner, demo, scope, memo) == Truth::True {
                    found.push(index);
                }
            }
            Some(found)
        }
        // Gone once bound
        Node::Group(inner) | Node::PlayerGroup(inner) | Node::ItemGroup(_, inner) => {
            first_players(inner, demo, memo)
        }
        // What a NOT leaves out isn't there to be found, and items are only inside a player's
        Node::Not(_)
        | Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder
        | Node::AnyItem(..) => None,
    }
}

/// Whether `node` has a [`Node::AnyPlayer`] outside every NOT, whose players [`players_found`]
/// can find
pub(super) fn finds_players(node: &Node) -> bool {
    match node {
        Node::AnyPlayer(_) => true,
        Node::And(nodes) | Node::Or(nodes) => nodes.iter().any(finds_players),
        Node::Group(node) | Node::PlayerGroup(node) | Node::ItemGroup(_, node) => {
            finds_players(node)
        }
        Node::Not(_)
        | Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder
        | Node::AnyItem(..) => false,
    }
}

/// Whether `node` has terms outside every NOT that [`found`] can find something of
pub(super) fn finds(node: &Node) -> bool {
    match node {
        Node::AnyItem(..) => true,
        Node::Term(term) => matches!(term.field, Field::Count(Count::Airshots | Count::Streak)),
        Node::And(nodes) | Node::Or(nodes) => nodes.iter().any(finds),
        Node::AnyPlayer(node)
        | Node::Group(node)
        | Node::PlayerGroup(node)
        | Node::ItemGroup(_, node) => finds(node),
        Node::Not(_)
        | Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder => false,
    }
}

/// Whether `node` holds for `demo`, and for the player and item in `scope`. Terms about players,
/// and about the server's name where the header only has its address, are unknown for a demo that
/// hasn't been analyzed, and AND, OR and NOT treat unknown as Kleene's logic does.
fn eval<'n, 'a>(
    node: &'n Node,
    demo: &Candidate<'a>,
    scope: Scope<'_, 'a>,
    memo: &mut Memo<'n>,
) -> Truth {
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
        Node::Not(inner) => !eval(inner, demo, scope, memo),
        Node::And(nodes) => Truth::all(nodes.iter().map(|node| eval(node, demo, scope, memo))),
        Node::Or(nodes) => Truth::any(nodes.iter().map(|node| eval(node, demo, scope, memo))),
        Node::AnyPlayer(inner) => {
            // One inside another's is the same for each player around it
            let nested = player.is_some();
            if nested
                && let Some(&(_node, truth)) = memo
                    .truths
                    .iter()
                    .find(|(of, _truth)| std::ptr::eq(*of, node))
            {
                return truth;
            }
            let truth = demo.players.map_or(Truth::Unknown, |players| {
                Truth::any(players.iter().map(|player| {
                    let scope = Scope {
                        player: Some(player),
                        item: None,
                    };
                    eval(inner, demo, scope, memo)
                }))
            });
            if nested {
                memo.truths.push((node, truth));
            }
            truth
        }
        Node::AnyItem(field, inner) => {
            let Some(player) = player else {
                return Truth::False;
            };
            Truth::any(items(*field, player).map(|item| {
                let scope = Scope {
                    item: Some(item),
                    ..scope
                };
                eval(inner, demo, scope, memo)
            }))
        }
        Node::IsRecorder => player.is_some_and(|player| player.is_recorder).into(),
        // Gone once bound
        Node::Group(inner) | Node::PlayerGroup(inner) | Node::ItemGroup(_, inner) => {
            eval(inner, demo, scope, memo)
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

/// Whether `n` passes a test of numbers or dates
fn number_passes(test: &Test, n: i64) -> bool {
    match test {
        Test::Numbers(range) => range.contains(n),
        Test::Dates(range) => range.contains(n),
        _ => false,
    }
}

fn eval_term(term: &Term, demo: &Candidate, scope: Scope) -> Truth {
    let player = scope.player;
    let number = |n: i64| number_passes(&term.test, n);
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
