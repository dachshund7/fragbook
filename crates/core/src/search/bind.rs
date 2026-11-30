//! Binds the terms about players to the players they describe
//!
//! Terms about players are of two kinds. Identities name a player: `player:` (a name or a
//! SteamID), a bare SteamID, `player:( … )`, and `client:`, the player who recorded the demo.
//! Attributes describe one: `class:`, `chat:`, `kill:` and the counts, such as `kills:`. The
//! rules:
//!
//! - In terms joined by AND, the attributes describe each player that the identities beside them
//!   name. So `player:x class:scout` is x playing Scout, and `player:x -class:medic` is x, not
//!   playing Medic. This takes in attributes inside OR, NOT and parentheses that name no player
//!   themselves: `player:x class:(scout OR soldier)`.
//! - Where `player:` and `client:` are side by side, the attributes describe the `player:`
//!   players, and `client:` only says who recorded the demo: `client:me player:x class:medic` is
//!   x playing Medic in a demo I recorded.
//! - Identities joined by OR are one identity: `(player:a OR player:b) class:spy`. So is a group
//!   of `player:`, whose terms are all about one player: `player:(mad max)` is a player with both
//!   words in a name.
//! - Attributes with no identity beside them describe the players of the group around them, and
//!   at the top, each attribute is about any player on its own: `class:spy` is a demo with a Spy,
//!   `-class:medic` one without a Medic, and `class:spy class:medic` one with both, played by
//!   anyone.
//! - A negated identity, `-player:x`, names no one: the demo doesn't have x.
//! - Attributes inside `player:( … )` are about that player: `player:(class:sniper kills:>=30)`
//!   is one player who did both, where `class:sniper kills:>=30` at the top can be two.
//! - `chat:` is about one line of the player's, and `kill:` about one kind of kill they made:
//!   `chat:(good game)` is a line with both words, and `chat:good chat:game` can be two;
//!   `kill:(backstab medic)` is a backstab of a Medic, and `kill:backstab kill:medic` can be two
//!   kills. A group inside their parentheses stays about that item.
//! - `client:` with a name and no attribute stays a test of the demo's header, which needs no
//!   analysis.
//!
//! The result is a tree in which every term about a player is inside a [`Node::AnyPlayer`], where
//! it's tested on each player in turn, every term about an item (a line, a kind of kill) inside a
//! [`Node::AnyItem`], and without groups. Of the parts of each AND and OR, those that test each
//! player, or each item, come after those that don't, which are quicker (see [`loops_last`]).
//!
//! The attributes beside several identities are copied to each, so a tree of identities beside
//! attributes that hold identities beside attributes, and so on, grows with the product of the
//! identities at each level: `player:a player:b (class:spy OR …)` 30 levels deep would be 2³⁰
//! copies, from 1,000 bytes. Binding gives up past [`MAX_COPIED_NODES`].

use super::{
    Field, Node, Term, Test,
    parser::{and, or},
};

/// The most nodes binding copies, far more than a search someone means to make needs: the
/// attributes beside several identities count their nodes for each identity but one, which takes
/// them as they are
const MAX_COPIED_NODES: usize = 4096;

/// The query's tree with its terms about players bound to players, or `None` if binding would
/// copy more than [`MAX_COPIED_NODES`]
pub(super) fn bind(root: Node) -> Option<Node> {
    let mut budget = Budget {
        left: MAX_COPIED_NODES,
        spent: false,
    };
    let bound = bind_node(root, &mut budget);
    let node = settle(bound, &mut budget);
    (!budget.spent).then(|| loops_last(any_player_for_each_attribute(node)))
}

/// What's left of [`MAX_COPIED_NODES`]
struct Budget {
    left: usize,
    /// A copy took more than was left, so the tree is wrong, and binding only ends
    spent: bool,
}

impl Budget {
    /// `node` for each of `takers`: copies, and `node` itself for one, or [`Node::All`] for the
    /// others once the copies would take more than is left. [`Node::All`], no attributes at all,
    /// costs nothing, however many identities take it.
    fn share(&mut self, node: Node, takers: usize) -> Vec<Node> {
        if node == Node::All {
            return vec![Node::All; takers];
        }
        let copies = match takers {
            0 => return Vec::new(),
            1 => return vec![node],
            takers => takers - 1,
        };
        let cost = size(&node).saturating_mul(copies);
        let mut shares = if let Some(left) = self.left.checked_sub(cost) {
            self.left = left;
            vec![node.clone(); copies]
        } else {
            self.spent = true;
            vec![Node::All; copies]
        };
        shares.push(node);
        shares
    }
}

/// How many nodes `node` has, itself included
fn size(node: &Node) -> usize {
    match node {
        Node::And(nodes) | Node::Or(nodes) => 1 + nodes.iter().map(size).sum::<usize>(),
        Node::Not(inner)
        | Node::Group(inner)
        | Node::PlayerGroup(inner)
        | Node::ItemGroup(_, inner)
        | Node::AnyPlayer(inner)
        | Node::AnyItem(_, inner) => 1 + size(inner),
        Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder => 1,
    }
}

/// A node after binding what it can, and what's left for the nodes around it
struct Bound {
    node: Node,
    /// The node is an identity: an identity term, or identities joined by OR
    identity: bool,
    /// The node holds attributes that no identity has taken yet
    loose: bool,
}

impl Bound {
    fn other(node: Node) -> Self {
        Self {
            node,
            identity: false,
            loose: false,
        }
    }
}

fn bind_node(node: Node, budget: &mut Budget) -> Bound {
    match node {
        Node::Term(Term {
            field: Field::Player | Field::Client,
            ..
        })
        | Node::SteamId(_)
        | Node::PlayerGroup(_) => Bound {
            node,
            identity: true,
            loose: false,
        },
        Node::Term(Term { field, .. }) if field.is_attribute() => Bound {
            node: attribute(node),
            identity: false,
            loose: true,
        },
        Node::ItemGroup(..) | Node::AnyItem(..) => Bound {
            node: attribute(node),
            identity: false,
            loose: true,
        },
        Node::Not(inner) => {
            // A negated identity names no one, so it's settled here: the demo doesn't have that
            // player. Its loose attributes stay loose, so that `player:x -class:medic` is about x.
            let inner = bind_node(*inner, budget);
            let loose = inner.loose;
            Bound {
                node: Node::Not(Box::new(settle(inner, budget))),
                identity: false,
                loose,
            }
        }
        Node::Or(nodes) => {
            let bound: Vec<Bound> = nodes
                .into_iter()
                .map(|node| bind_node(node, budget))
                .collect();
            let identity = bound.iter().all(|node| node.identity);
            let loose = bound.iter().any(|node| node.loose);
            let nodes = if identity {
                bound.into_iter().map(|node| node.node).collect()
            } else {
                // Not one identity, so its identities name players of their own
                bound.into_iter().map(|node| settle(node, budget)).collect()
            };
            Bound {
                node: or(nodes),
                identity,
                loose,
            }
        }
        Node::And(nodes) => bind_and(nodes, budget),
        // Bound on its own, rather than with the terms around it
        Node::Group(inner) => bind_node(*inner, budget),
        Node::All
        | Node::Word(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::AnyPlayer(_)
        | Node::IsRecorder => Bound::other(node),
    }
}

/// Terms joined by AND: each identity among them takes the loose attributes of the others, but
/// `client:` only where no `player:` is beside it
///
/// The terms stay in the search's order, so that the players it names first come first in the
/// tree, which [`players_found`](super::eval::players_found) goes by: `player:x (player:y
/// class:spy)` is about x. [`loops_last`] then puts the tests of the demo before them.
fn bind_and(nodes: Vec<Node>, budget: &mut Budget) -> Bound {
    let bound: Vec<Bound> = nodes
        .into_iter()
        .map(|node| bind_node(node, budget))
        .collect();
    if !bound.iter().any(|node| node.identity) {
        // Left for the group around, or for any player at the top
        let loose = bound.iter().any(|node| node.loose);
        return Bound {
            node: and(bound.into_iter().map(|node| node.node).collect()),
            identity: false,
            loose,
        };
    }

    let (attributes, rest): (Vec<Bound>, Vec<Bound>) = bound
        .into_iter()
        .partition(|node| !node.identity && node.loose);
    let attributes = and(attributes.into_iter().map(|node| node.node).collect());
    let players_named = rest
        .iter()
        .any(|node| node.identity && names_other_players(&node.node));
    let takes = |node: &Bound| node.identity && (!players_named || names_other_players(&node.node));
    let mut shares = budget.share(attributes, rest.iter().filter(|node| takes(node)).count());
    let nodes = rest
        .into_iter()
        .map(|node| {
            if !node.identity {
                return node.node;
            }
            let attributes = if takes(&node) {
                shares.pop().unwrap_or(Node::All)
            } else {
                Node::All
            };
            any_player(node.node, attributes, budget)
        })
        .collect();
    Bound::other(and(nodes))
}

/// An attribute as it's tested on a player: a term about their items, or a group of them, inside
/// [`Node::AnyItem`], which tests it on each item in turn
fn attribute(node: Node) -> Node {
    match node {
        Node::Term(Term { field, .. }) if field.has_items() => Node::AnyItem(field, Box::new(node)),
        Node::ItemGroup(field, inner) => Node::AnyItem(field, Box::new(one_item(*inner))),
        node => node,
    }
}

/// The terms of an item group, which are all about the one item, without the groups inside: the
/// parentheses inside a field's take the field, so `chat:((a OR b) c)` has a group of its own in
/// it, which is still about the line
fn one_item(node: Node) -> Node {
    match node {
        Node::Group(inner) | Node::ItemGroup(_, inner) | Node::PlayerGroup(inner) => {
            one_item(*inner)
        }
        Node::Not(inner) => Node::Not(Box::new(one_item(*inner))),
        Node::And(nodes) => and(nodes.into_iter().map(one_item).collect()),
        Node::Or(nodes) => or(nodes.into_iter().map(one_item).collect()),
        node => node,
    }
}

/// Whether an identity names players with `player:`, a SteamID or a group of `player:`, rather
/// than only being `client:`
fn names_other_players(identity: &Node) -> bool {
    match identity {
        Node::Term(Term {
            field: Field::Client,
            ..
        }) => false,
        Node::Or(nodes) => nodes.iter().any(names_other_players),
        _ => true,
    }
}

/// A node as it is once nothing around it can take it: an identity becomes a test of whether
/// the demo has that player
fn settle(bound: Bound, budget: &mut Budget) -> Node {
    if bound.identity {
        any_player(bound.node, Node::All, budget)
    } else {
        bound.node
    }
}

/// Whether some player is the one `identity` names, and has the `attributes`
fn any_player(identity: Node, attributes: Node, budget: &mut Budget) -> Node {
    // `client:` alone is a test of the header, which a demo that isn't analyzed has too
    if attributes == Node::All && is_header_only(&identity) {
        return identity;
    }
    match identity {
        // Each of the players it names, with the attributes
        Node::Or(alternatives) => {
            let mut shares = budget.share(attributes, alternatives.len());
            or(alternatives
                .into_iter()
                .map(|alternative| {
                    let attributes = shares.pop().unwrap_or(Node::All);
                    any_player(alternative, attributes, budget)
                })
                .collect())
        }
        identity => Node::AnyPlayer(Box::new(and(vec![player_test(identity), attributes]))),
    }
}

/// Whether an identity only reads the demo's header: `client:` with a name, or several joined by
/// OR
fn is_header_only(identity: &Node) -> bool {
    match identity {
        Node::Term(Term {
            field: Field::Client,
            test,
        }) => !matches!(test, Test::SteamId(_)),
        Node::Or(nodes) => nodes.iter().all(is_header_only),
        _ => false,
    }
}

/// The test an identity makes of a player: `client:` is the player who recorded the demo, if the
/// header names them; a group of `player:` is its terms
fn player_test(identity: Node) -> Node {
    match identity {
        Node::Term(Term {
            field: Field::Client,
            ..
        }) => and(vec![Node::IsRecorder, identity]),
        // Whatever is inside is about this player: its own groups too
        Node::PlayerGroup(inner) => ungroup(*inner),
        identity => identity,
    }
}

/// A tree without its groups, which inside a group of `player:` are all about the one player,
/// with its attributes as they're tested on a player
fn ungroup(node: Node) -> Node {
    match node {
        Node::Group(inner) | Node::PlayerGroup(inner) => ungroup(*inner),
        Node::Not(inner) => Node::Not(Box::new(ungroup(*inner))),
        Node::And(nodes) => and(nodes.into_iter().map(ungroup).collect()),
        Node::Or(nodes) => or(nodes.into_iter().map(ungroup).collect()),
        node => attribute(node),
    }
}

/// At the top, each attribute that no identity took is about any player, alone: the nodes around
/// it, NOT included, stay about the demo
fn any_player_for_each_attribute(node: Node) -> Node {
    match node {
        Node::Term(Term { field, .. }) if field.is_attribute() => Node::AnyPlayer(Box::new(node)),
        Node::AnyItem(..) => Node::AnyPlayer(Box::new(node)),
        Node::Not(inner) => Node::Not(Box::new(any_player_for_each_attribute(*inner))),
        Node::And(nodes) => Node::And(
            nodes
                .into_iter()
                .map(any_player_for_each_attribute)
                .collect(),
        ),
        Node::Or(nodes) => Node::Or(
            nodes
                .into_iter()
                .map(any_player_for_each_attribute)
                .collect(),
        ),
        // Already bound, or gone in binding
        Node::AnyPlayer(_)
        | Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder
        | Node::Group(_)
        | Node::PlayerGroup(_)
        | Node::ItemGroup(..) => node,
    }
}

/// `node` with the parts of each AND and OR that test each of the demo's players, or of a
/// player's items, after those that don't, each in the order it had: AND stops at the first part
/// that's False, and OR at the first that's True, and a test of the demo, as `map:`, takes far less
/// than one of each of its players, as `chat:`. The players' tests keep their order, which
/// [`players_found`](super::eval::players_found) goes by.
fn loops_last(node: Node) -> Node {
    let parts = |nodes: Vec<Node>| {
        let (loops, rest): (Vec<Node>, Vec<Node>) =
            nodes.into_iter().map(loops_last).partition(loops);
        rest.into_iter().chain(loops).collect()
    };
    match node {
        Node::And(nodes) => Node::And(parts(nodes)),
        Node::Or(nodes) => Node::Or(parts(nodes)),
        Node::Not(inner) => Node::Not(Box::new(loops_last(*inner))),
        Node::AnyPlayer(inner) => Node::AnyPlayer(Box::new(loops_last(*inner))),
        Node::AnyItem(field, inner) => Node::AnyItem(field, Box::new(loops_last(*inner))),
        // Gone in binding
        Node::Group(_)
        | Node::PlayerGroup(_)
        | Node::ItemGroup(..)
        | Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder => node,
    }
}

/// Whether `node` tests each of the demo's players, or of a player's items
fn loops(node: &Node) -> bool {
    match node {
        Node::AnyPlayer(_) | Node::AnyItem(..) => true,
        Node::And(nodes) | Node::Or(nodes) => nodes.iter().any(loops),
        Node::Not(inner)
        | Node::Group(inner)
        | Node::PlayerGroup(inner)
        | Node::ItemGroup(_, inner) => loops(inner),
        Node::All
        | Node::Word(_)
        | Node::SteamId(_)
        | Node::Term(_)
        | Node::Has(_)
        | Node::Type(_)
        | Node::IsRecorder => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ProblemKind, Query};

    /// The bound tree of a query, as the tests compare it
    fn tree(query: &str) -> String {
        format!("{:?}", Query::parse(query).root)
    }

    #[test]
    fn test_the_demos_tests_go_before_its_players() {
        assert_eq!(tree("chat:gg map:badwater"), tree("map:badwater chat:gg"));
        assert_eq!(
            tree("player:x (player:y class:spy) tag:z"),
            tree("tag:z player:x (player:y class:spy)")
        );
        assert_eq!(tree("chat:gg OR map:x"), tree("map:x OR chat:gg"));
        // Inside a player's too, before their lines
        assert_eq!(
            tree("player:(chat:gg class:spy)"),
            tree("player:(class:spy chat:gg)")
        );
        // The players keep their order, which says who the search is about first
        assert_ne!(tree("player:x player:y"), tree("player:y player:x"));
        assert_ne!(
            tree("player:x (player:y class:spy)"),
            tree("(player:y class:spy) player:x")
        );
    }

    /// `players` beside a group `levels` deep, each with an attribute beside the next
    fn nested(players: &str, levels: usize) -> String {
        format!("{players} (class:spy OR ").repeat(levels) + &")".repeat(levels)
    }

    /// Whether `query` is too complex to search, which takes no time to tell
    fn too_complex(query: &str) -> bool {
        let query = query.to_owned();
        crate::tests::soon(move || {
            let parsed = Query::parse(&query);
            let found = parsed
                .problems()
                .iter()
                .find(|problem| problem.kind == ProblemKind::TooComplex);
            if let Some(problem) = found {
                assert_eq!(problem.span, 0..query.trim_end().len(), "{query}");
                assert!(parsed.has_errors());
            }
            found.is_some()
        })
    }

    #[test]
    fn test_too_complex() {
        // 2³⁰ and 4¹⁵ copies, of about 1,000 bytes
        assert!(too_complex(&nested("(player:a OR player:b)", 30)));
        assert!(too_complex(&nested(
            "player:a player:b player:c player:d",
            15
        )));
        assert!(too_complex(&format!(
            "map:x {} ",
            nested("player:a player:b", 30)
        )));
        // Searches someone means to make
        for query in [
            nested("player:a player:b", 4),
            nested("(player:a OR player:b OR player:c)", 3),
            crate::tests::nested_players(60, "chat:gg", "kills:>=0"),
            "(player:a OR player:b OR player:c) (class:spy OR class:sniper) kills:>=10 \
                chat:(good game) -class:medic"
                .to_owned(),
            "player:x (player:y (class:spy OR (player:z class:medic -kill:backstab)))".to_owned(),
        ] {
            assert!(!too_complex(&query), "{query}");
        }
        // Players without attributes, however many, as they copy nothing
        let players: Vec<_> = (0..5000).map(|n| format!("player:p{n}")).collect();
        assert!(!too_complex(&players.join(" OR ")), "OR");
        assert!(!too_complex(&players.join(" ")), "AND");
    }

    #[test]
    fn test_no_groups_are_left() {
        for query in [
            "(player:a class:medic) (player:b class:scout)",
            "player:(a (b c)) class:x",
            "((map:x map:y)) (class:spy)",
            "-(player:(a -b))",
            "chat:((a OR b) c) player:(x chat:(y (z)))",
            "player:(x class:(spy OR (medic)))",
        ] {
            let tree = tree(query);
            assert!(!tree.contains("Group"), "{query}: {tree}");
        }
    }
}
