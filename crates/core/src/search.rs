//! The search syntax of the native apps' library: words, fields (`map:badwater`,
//! `recorded:<2026`), `OR`, `-` or `NOT`, parentheses, and quotes
//!
//! The grammar and its leniency are those of dismas's search (the same author's music player),
//! with the fields of a demo.
//!
//! - The lexer works on the raw text, and only ASCII `-`, `"`, `(` and `)` are syntax. Values are
//!   folded afterwards ([`fold::fold`]), so a pasted minus sign never negates.
//! - A term on what only a demo's analysis knows, such as its players, is unknown for a demo that
//!   hasn't been analyzed, and so is its negation (see [`Truth`]). `field:!=x` is `-field:=x`.
//! - While the text has an error, such as `recorded:abc`, the query matches nothing, and the
//!   problem says why. A hint, such as "did you mean", doesn't change what it matches.
//! - Terms about players bind to the players named beside them: `player:x class:scout` finds
//!   demos where that player played Scout. See [`bind`].

#![warn(clippy::string_slice, clippy::indexing_slicing)]

mod bind;
mod edit;
mod eval;
mod fold;
mod lexer;
mod parser;
mod steam_id;
mod values;

#[cfg(test)]
mod tests;

use std::ops::Range;

pub use edit::{field_terms, same_terms, with_term, without_term};
pub(crate) use eval::Found;
pub use eval::{Candidate, Player};
pub use fold::fold;
pub use parser::{
    TypedTerm, group_at, is_syntax_in_group, names, starts_with_operator, typed_term,
};
pub use steam_id::{starts_steam_id, steam3_text};
use values::{DateRange, NumberRange};

/// How deep parentheses can go
const MAX_DEPTH: usize = 64;

/// A word of a search's text, as the search reads it, for completions
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    /// In bytes of the text
    pub range: Range<usize>,
    /// `AND`, `OR` or `NOT`, rather than a term
    pub is_keyword: bool,
}

/// The words of `text`: terms, with their fields and values, and the keywords between them, but
/// not the parentheses and the `-` before a term
#[must_use]
pub fn words(text: &str) -> Vec<Word> {
    lexer::tokens(text)
        .into_iter()
        .filter_map(|spanned| match spanned.token {
            lexer::Token::Word(_) => Some(Word {
                range: spanned.span,
                is_keyword: false,
            }),
            lexer::Token::And | lexer::Token::Or | lexer::Token::Not => Some(Word {
                range: spanned.span,
                is_keyword: true,
            }),
            lexer::Token::Open
            | lexer::Token::Close
            | lexer::Token::Minus
            | lexer::Token::LoneMinus => None,
        })
        .collect()
}

/// A parsed search
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    root: Node,
    needs: Needs,
    problems: Vec<Problem>,
    highlights: Vec<Highlight>,
}

impl Query {
    /// The search in `text`. Whatever doesn't parse is searched as text, or is a problem.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        parser::parse(text)
    }

    /// Whether it matches every demo, as an empty search does
    #[must_use]
    pub fn matches_all(&self) -> bool {
        self.root == Node::All && !self.has_errors()
    }

    /// Whether it can't match a demo, as while it has an error
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.problems.iter().any(Problem::is_error)
    }

    /// Its errors and hints, in the order of the text
    #[must_use]
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The parts of the text to show as syntax
    #[must_use]
    pub fn highlights(&self) -> &[Highlight] {
        &self.highlights
    }

    /// What it looks at beyond the demo's header and sidecar
    #[must_use]
    pub fn needs(&self) -> Needs {
        self.needs
    }

    /// Whether `demo` matches, at the time `now` (in seconds since the epoch) for the relative
    /// dates, in the system's time zone
    #[must_use]
    pub fn matches(&self, demo: &Candidate, now: i64) -> Truth {
        self.at(now).matches_resolved(demo)
    }

    /// The query with its relative dates worked out at `now`, so that matching many demos doesn't
    /// work them out for each; [`Self::matches_resolved`] then answers as [`Self::matches`] would
    #[must_use]
    pub(crate) fn at(&self, now: i64) -> Self {
        let zone = jiff::tz::TimeZone::system();
        let mut query = self.clone();
        query.root.resolve_dates(now, &zone);
        query
    }

    /// Whether `demo` matches a query returned by [`Self::at`]
    #[must_use]
    pub(crate) fn matches_resolved(&self, demo: &Candidate) -> Truth {
        if self.has_errors() {
            Truth::False
        } else {
            eval::matches(&self.root, demo)
        }
    }

    /// Whether it can find what a demo's highlights show of its players: lines they said and
    /// kills they made, with `chat:` and `kill:`, and their airshots and streaks, with
    /// `airshots:` and `streak:`, which are counted from the highlights, where no NOT is around
    /// them. The scoreboard's counts aren't: the details page's players show them, and they leave
    /// out what the highlights have, as a match's warm-up.
    #[must_use]
    pub fn finds_highlights(&self) -> bool {
        !self.has_errors() && eval::finds(&self.root)
    }

    /// What it found of `demo`'s players, at the time `now` (in seconds since the epoch) for the
    /// relative dates, as [`eval::found`] has it, and nothing while it has an error
    #[must_use]
    pub(crate) fn found(&self, demo: &Candidate, now: i64) -> Vec<Found> {
        if self.has_errors() {
            Vec::new()
        } else {
            eval::found(&self.at(now).root, demo)
        }
    }

    /// Whether it's about players, where no NOT is around the terms: `player:`, a SteamID, and
    /// the attributes, as `class:`, but not `client:` with a name alone, which reads the header
    #[must_use]
    pub fn finds_players(&self) -> bool {
        !self.has_errors() && eval::finds_players(&self.root)
    }

    /// The players it's about first in `demo`, by index in its players, at the time `now` (in
    /// seconds since the epoch) for the relative dates, as [`eval::players_found`] has them, and
    /// none while it has an error
    #[must_use]
    pub(crate) fn found_players(&self, demo: &Candidate, now: i64) -> Vec<usize> {
        if self.has_errors() {
            Vec::new()
        } else {
            eval::players_found(&self.at(now).root, demo)
        }
    }
}

/// Whether a demo matches. A demo that hasn't been analyzed may match once it is: a query on its
/// players, or on the name of a server whose address is all its header has, is unknown until
/// then, and so is `-player:x`, which a demo shouldn't match before anyone knows who played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Truth {
    False,
    Unknown,
    True,
}

impl Truth {
    /// Kleene's OR of `truths`: True if one is, else Unknown if one is. Stops at the first True.
    pub(crate) fn any(truths: impl IntoIterator<Item = Self>) -> Self {
        let mut any = Self::False;
        for truth in truths {
            match truth {
                Self::True => return Self::True,
                Self::Unknown => any = Self::Unknown,
                Self::False => (),
            }
        }
        any
    }

    /// Kleene's AND of `truths`, which is NOT (ANY (NOT …)). Stops at the first False.
    pub(crate) fn all(truths: impl IntoIterator<Item = Self>) -> Self {
        !Self::any(truths.into_iter().map(|truth| !truth))
    }
}

impl From<bool> for Truth {
    fn from(value: bool) -> Self {
        if value { Self::True } else { Self::False }
    }
}

impl std::ops::Not for Truth {
    type Output = Self;

    fn not(self) -> Self {
        match self {
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
            Self::True => Self::False,
        }
    }
}

/// What a query looks at beyond a demo's header and sidecar
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each says on its own what else the library reads for a search"
)]
pub struct Needs {
    /// The players, from the demo's parse
    pub players: bool,
    /// The server's name, which a POV demo's header doesn't have: it's read from the demo's
    /// start, or else from its parse
    pub hostname: bool,
    /// Whether the demo was played, from the play history
    pub plays: bool,
    /// What the players said, from the demo's parse, which a search reads only for `chat:`
    pub chat: bool,
    /// The kinds of kill the players made, from the demo's parse, read only for `kill:`
    pub kill_kinds: bool,
    /// The players' counts, from the demo's parse, read only for a count's field
    pub counts: bool,
}

impl Needs {
    /// Whether the query looks at anything a demo only has once it's analyzed
    #[must_use]
    pub fn analysis(self) -> bool {
        self.players || self.hostname
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    /// Every demo, as for an empty search, or a term that isn't finished
    All,
    /// A word or a quoted phrase, folded, found in the demo's own text
    Word(String),
    /// A bare word that is a SteamID: the 64-bit ID of a player to find
    SteamId(u64),
    Term(Term),
    Has(Has),
    Type(DemoType),
    Not(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
    /// True if some player of the demo makes the node true. Terms about a player inside it are
    /// about that player; the others are about the demo. Made by [`bind`].
    AnyPlayer(Box<Node>),
    /// Whether the player is the one who recorded the demo, which `client:` makes of the player
    /// it names. Only inside [`Self::AnyPlayer`].
    IsRecorder,
    /// Terms in parentheses, which [`bind`] binds as a group of their own; `and` would otherwise
    /// flatten them into the terms around. Gone once bound.
    Group(Box<Node>),
    /// `player:( … )`: terms that are all about one player, as `player:(mad max)` is a player
    /// with both words in a name. Gone once bound.
    PlayerGroup(Box<Node>),
    /// `chat:( … )` or `kill:( … )`: terms that are all about one of a player's items of the
    /// field, as `chat:(good game)` is a line with both words. Gone once bound.
    ItemGroup(Field, Box<Node>),
    /// True if some item of the field (a line of chat, a kind of kill) of the player makes the
    /// node true. Terms of the field inside it are about that item. Only inside
    /// [`Self::AnyPlayer`]; made by [`bind`].
    AnyItem(Field, Box<Node>),
}

impl Node {
    fn add_needs(&self, needs: &mut Needs) {
        match self {
            Self::All | Self::Word(_) | Self::Type(_) => (),
            Self::Has(has) => needs.plays |= *has == Has::Played,
            Self::SteamId(_) | Self::IsRecorder => needs.players = true,
            Self::AnyPlayer(node) | Self::PlayerGroup(node) => {
                needs.players = true;
                node.add_needs(needs);
            }
            Self::ItemGroup(field, node) | Self::AnyItem(field, node) => {
                field.add_needs(needs);
                node.add_needs(needs);
            }
            Self::Term(term) => match (term.field, &term.test) {
                (Field::Player, _) | (Field::Client, Test::SteamId(_)) => needs.players = true,
                (Field::Server, _) => needs.hostname = true,
                (field, _) => field.add_needs(needs),
            },
            Self::Not(node) | Self::Group(node) => node.add_needs(needs),
            Self::And(nodes) | Self::Or(nodes) => {
                for node in nodes {
                    node.add_needs(needs);
                }
            }
        }
    }

    fn resolve_dates(&mut self, now: i64, zone: &jiff::tz::TimeZone) {
        match self {
            Self::Term(Term {
                test: Test::Dates(range),
                ..
            }) => *range = range.at(now, zone),
            Self::Not(node)
            | Self::AnyPlayer(node)
            | Self::Group(node)
            | Self::PlayerGroup(node)
            | Self::ItemGroup(_, node)
            | Self::AnyItem(_, node) => {
                node.resolve_dates(now, zone);
            }
            Self::And(nodes) | Self::Or(nodes) => {
                for node in nodes {
                    node.resolve_dates(now, zone);
                }
            }
            Self::All
            | Self::Word(_)
            | Self::SteamId(_)
            | Self::Term(_)
            | Self::Has(_)
            | Self::Type(_)
            | Self::IsRecorder => (),
        }
    }
}

/// A field with a value to compare its values with, e.g. `recorded:<2026`
#[derive(Clone, Debug, PartialEq, Eq)]
struct Term {
    field: Field,
    test: Test,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// `:`, which contains for text, and is equal for numbers
    Contains,
    /// `=` or `==`
    Equals,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

/// What a term compares a field's values with
#[derive(Clone, Debug, PartialEq, Eq)]
enum Test {
    /// A value contains the text, which is folded
    Contains(String),
    /// A value is the text, folded
    Equals(String),
    /// A value is in the range: whole seconds for lengths, bytes for sizes
    Numbers(NumberRange),
    Dates(DateRange),
    /// The player has this 64-bit SteamID
    SteamId(u64),
    /// For `class:`, the player played the class for more than a second; for `kill:`, the
    /// victim's class
    Class(Class),
}

/// What a field's values are
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    /// A name, or a SteamID in any form
    Player,
    Class,
    /// A class, which is the victim's, or else a kill's name (see [`kill_name`])
    Kill,
    /// In whole seconds, written as `3:30` or `5min`
    Duration,
    /// In bytes, written as `56.2MB`
    Size,
    Date,
    /// A whole number of things
    Count,
}

/// The fields a search can look into
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Map,
    Server,
    Client,
    Player,
    Class,
    Chat,
    Kill,
    Tag,
    Event,
    Folder,
    Recorded,
    Length,
    Size,
    Count(Count),
}

impl Field {
    /// Every field, in the order the help lists them
    pub const ALL: [Self; 14 + Count::ALL.len()] = [
        Self::Name,
        Self::Map,
        Self::Server,
        Self::Client,
        Self::Player,
        Self::Class,
        Self::Chat,
        Self::Kill,
        Self::Tag,
        Self::Event,
        Self::Folder,
        Self::Recorded,
        Self::Length,
        Self::Size,
        Self::Count(Count::Kills),
        Self::Count(Count::Deaths),
        Self::Count(Count::Assists),
        Self::Count(Count::Ubers),
        Self::Count(Count::Headshots),
        Self::Count(Count::Backstabs),
        Self::Count(Count::Dominations),
        Self::Count(Count::Airshots),
        Self::Count(Count::Streak),
    ];

    /// The name typed before its colon
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Map => "map",
            Self::Server => "server",
            Self::Client => "client",
            Self::Player => "player",
            Self::Class => "class",
            Self::Chat => "chat",
            Self::Kill => "kill",
            Self::Tag => "tag",
            Self::Event => "event",
            Self::Folder => "folder",
            Self::Recorded => "recorded",
            Self::Length => "length",
            Self::Size => "size",
            Self::Count(count) => count.name(),
        }
    }

    /// The field named `name`, ignoring ASCII case
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|field| field.name().eq_ignore_ascii_case(name))
    }

    /// What it looks into, for the help on the syntax
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Name => "The file name",
            Self::Map => "The map",
            Self::Server => "The server's name or address",
            Self::Client => {
                "The player who recorded the demo, by name or SteamID; SourceTV Demo for SourceTV demos"
            }
            Self::Player => {
                "Any player, by a name they had or by their SteamID, in any form, or their profile's address"
            }
            Self::Class => "A class a player played, e.g. class:medic",
            Self::Chat => {
                "What a player said in the chat, e.g. chat:gg; chat:(good game) is one line with both words"
            }
            Self::Kill => {
                "A kill a player made, warm-ups aside: its weapon as the kill feed or the game names it (kill:black_rose, kill:\"festive knife\"), the victim's class (kill:medic), or drop or airshot; kill:(backstab medic) is one kill"
            }
            Self::Tag => "A tag",
            Self::Event => "The text of a bookmark or killstreak",
            Self::Folder => "The folder's label or path",
            Self::Recorded => "When it was recorded, e.g. recorded:2026-10 or recorded:-7d",
            Self::Length => "How long it plays, e.g. length:>20min or length:10:00..30:00",
            Self::Size => "The file's size, e.g. size:>100MB",
            Self::Count(count) => count.description(),
        }
    }

    /// Whether a term of `inner` may stand inside this field's parentheses, as a term of its own
    /// rather than a value of this field: the attributes, inside `player:( … )`
    #[must_use]
    pub fn admits(self, inner: Field) -> bool {
        self == Self::Player && inner.is_attribute()
    }

    /// Whether it describes a player, as the `player:` or `client:` beside it names them (see
    /// [`bind`]), rather than the demo
    #[must_use]
    pub(crate) fn is_attribute(self) -> bool {
        match self {
            Self::Class | Self::Chat | Self::Kill | Self::Count(_) => true,
            Self::Name
            | Self::Map
            | Self::Server
            | Self::Client
            | Self::Player
            | Self::Tag
            | Self::Event
            | Self::Folder
            | Self::Recorded
            | Self::Length
            | Self::Size => false,
        }
    }

    /// Whether its values are about items a player has several of, lines of chat or kinds of
    /// kill, so that its parentheses are one item: `chat:(good game)` is a line with both words
    fn has_items(self) -> bool {
        matches!(self, Self::Chat | Self::Kill)
    }

    /// What a search with a term of the field needs of a demo
    fn add_needs(self, needs: &mut Needs) {
        needs.players |= self.is_attribute();
        needs.chat |= self == Self::Chat;
        needs.kill_kinds |= self == Self::Kill;
        needs.counts |= matches!(self, Self::Count(_));
    }

    fn kind(self) -> Kind {
        match self {
            Self::Name
            | Self::Map
            | Self::Server
            | Self::Tag
            | Self::Event
            | Self::Folder
            | Self::Chat => Kind::Text,
            // A name in the header, or the SteamID of the player who recorded the demo
            Self::Client | Self::Player => Kind::Player,
            Self::Class => Kind::Class,
            Self::Kill => Kind::Kill,
            Self::Recorded => Kind::Date,
            Self::Length => Kind::Duration,
            Self::Size => Kind::Size,
            Self::Count(_) => Kind::Count,
        }
    }
}

/// What a player did that a search counts, as `kills:>=30` does
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Count {
    Kills,
    Deaths,
    Assists,
    Ubers,
    Headshots,
    Backstabs,
    Dominations,
    Airshots,
    Streak,
}

impl Count {
    /// Every count, in the order of [`Self::index`]
    pub const ALL: [Self; 9] = [
        Self::Kills,
        Self::Deaths,
        Self::Assists,
        Self::Ubers,
        Self::Headshots,
        Self::Backstabs,
        Self::Dominations,
        Self::Airshots,
        Self::Streak,
    ];

    /// The field's name, which is also the library's column
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Kills => "kills",
            Self::Deaths => "deaths",
            Self::Assists => "assists",
            Self::Ubers => "ubers",
            Self::Headshots => "headshots",
            Self::Backstabs => "backstabs",
            Self::Dominations => "dominations",
            Self::Airshots => "airshots",
            Self::Streak => "streak",
        }
    }

    /// What it counts, for the help on the syntax
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            // In one row of the help
            Self::Kills
            | Self::Deaths
            | Self::Assists
            | Self::Ubers
            | Self::Headshots
            | Self::Backstabs
            | Self::Dominations => {
                "A player's kills, deaths and so on, as the scoreboard counts them, e.g. kills:>=30 \
                    or ubers:2..5"
            }
            Self::Airshots => {
                "A player's hits with a rocket, grenade or crossbow bolt on an enemy blast jumping, warm-ups aside; in a POV demo, the recorder's only"
            }
            Self::Streak => {
                "The most kills a player made in one life, warm-ups aside, e.g. streak:>=10"
            }
        }
    }

    /// Whether the scoreboard has it, as the details page shows it
    #[must_use]
    pub fn is_scoreboard(self) -> bool {
        !matches!(self, Self::Airshots | Self::Streak)
    }

    /// Its index in [`Self::ALL`], and in `Player::counts`
    #[must_use]
    pub fn index(self) -> usize {
        self as usize
    }
}

/// What `has:` takes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Has {
    Tags,
    Events,
    Bookmarks,
    Killstreaks,
    /// Played from the app, or marked as played
    Played,
}

impl Has {
    pub const ALL: [Self; 5] = [
        Self::Tags,
        Self::Events,
        Self::Bookmarks,
        Self::Killstreaks,
        Self::Played,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Events => "events",
            Self::Bookmarks => "bookmarks",
            Self::Killstreaks => "killstreaks",
            Self::Played => "played",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|has| has.name().eq_ignore_ascii_case(name))
    }
}

/// What `type:` takes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoType {
    /// Recorded by a player
    Pov,
    /// Recorded by SourceTV
    Stv,
}

impl DemoType {
    pub const ALL: [Self; 2] = [Self::Pov, Self::Stv];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Pov => "pov",
            Self::Stv => "stv",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|demo_type| demo_type.name().eq_ignore_ascii_case(name))
    }
}

/// A kill's name as the library keeps it and `kill:` looks for it: folded, with `_` and `-` as
/// spaces, so that `black_rose`, `"black rose"` and `spy-cicle` are found as the kill feed
/// names them
#[must_use]
pub fn kill_name(name: &str) -> String {
    fold(&fold(name).replace(['_', '-'], " "))
}

/// A class, as `class:` takes it
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Scout,
    Soldier,
    Pyro,
    Demoman,
    Heavy,
    Engineer,
    Medic,
    Sniper,
    Spy,
}

impl Class {
    /// In the order completions and the syntax help list them, which isn't the order of
    /// `PlayerSummary::time_on_class` (see [`Self::index`])
    pub const ALL: [Self; 9] = [
        Self::Scout,
        Self::Soldier,
        Self::Pyro,
        Self::Demoman,
        Self::Heavy,
        Self::Engineer,
        Self::Medic,
        Self::Sniper,
        Self::Spy,
    ];

    /// The name `class:` takes, which completions offer
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Scout => "scout",
            Self::Soldier => "soldier",
            Self::Pyro => "pyro",
            Self::Demoman => "demoman",
            Self::Heavy => "heavy",
            Self::Engineer => "engineer",
            Self::Medic => "medic",
            Self::Sniper => "sniper",
            Self::Spy => "spy",
        }
    }

    /// The short names players use for it, which `class:` and `kill:` take as its name, folded
    #[must_use]
    pub const fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Soldier => &["solly"],
            Self::Demoman => &["demo"],
            Self::Engineer => &["engie", "engy"],
            Self::Medic => &["med"],
            Self::Scout | Self::Pyro | Self::Heavy | Self::Sniper | Self::Spy => &[],
        }
    }

    /// The class named `name` or one of its [`aliases`](Self::aliases), folded as values are, so
    /// that `"Medic "` and `médic` are the Medic as `medic` is
    fn from_name(name: &str) -> Option<Self> {
        let name = fold(name);
        Self::ALL
            .into_iter()
            .find(|class| class.name() == name || class.aliases().contains(&name.as_str()))
    }

    /// Its index in `PlayerSummary::time_on_class`, which follows the game's numbers for the
    /// classes, from 1 for Scout to 9 for Engineer
    #[must_use]
    pub fn index(self) -> usize {
        use crate::demo::analyzer::Class as Numbered;
        let numbered = match self {
            Self::Scout => Numbered::Scout,
            Self::Soldier => Numbered::Soldier,
            Self::Pyro => Numbered::Pyro,
            Self::Demoman => Numbered::Demoman,
            Self::Heavy => Numbered::Heavy,
            Self::Engineer => Numbered::Engineer,
            Self::Medic => Numbered::Medic,
            Self::Sniper => Numbered::Sniper,
            Self::Spy => Numbered::Spy,
        };
        (numbered as usize).saturating_sub(1)
    }
}

/// A part of the text a UI shows as syntax
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight {
    /// In bytes of the text
    pub range: Range<usize>,
    pub kind: HighlightKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightKind {
    /// A field's term, with its value, or `has:` or `type:` with theirs
    Term,
    /// `AND`, `OR`, `NOT`, a `-` before a term, or a parenthesis
    Operator,
}

/// Something wrong with a search, or worth knowing, at a place in its text
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// In bytes of the text
    pub span: Range<usize>,
    pub kind: ProblemKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    // Errors, which make the search match nothing
    NotADate(Field),
    NotALength(Field),
    NotASize(Field),
    NotAClass(String),
    NotACount(Field),
    CantCompare(Field),
    ReversedRange,
    UnknownHas(String),
    UnknownType(String),
    /// A custom profile URL, which can't be turned into a SteamID without asking Steam
    VanityUrl,
    FieldInGroup,
    /// `field::`, kept for regular expressions later
    Reserved,
    /// Players beside groups inside each other, so many that the terms they take in would make
    /// too large a tree (`bind::MAX_COPIED_NODES`)
    TooComplex,
    // Hints, which change nothing
    LoneBang,
    NoFieldToCompare,
    DidYouMean {
        typed: String,
        field: &'static str,
    },
    /// `kill:20`, which looks for a weapon by that name, where `kills:20` counts kills
    KillByNumber(String),
    TooDeep,
    /// Something not finished, which a search leaves out, as while it's being typed
    Incomplete,
}

impl Problem {
    /// Whether the search can't be used, and matches nothing
    #[must_use]
    pub fn is_error(&self) -> bool {
        use ProblemKind as K;
        match &self.kind {
            K::NotADate(_)
            | K::NotALength(_)
            | K::NotASize(_)
            | K::NotAClass(_)
            | K::NotACount(_)
            | K::CantCompare(_)
            | K::ReversedRange
            | K::UnknownHas(_)
            | K::UnknownType(_)
            | K::VanityUrl
            | K::FieldInGroup
            | K::Reserved
            | K::TooComplex => true,
            K::LoneBang
            | K::NoFieldToCompare
            | K::DidYouMean { .. }
            | K::KillByNumber(_)
            | K::TooDeep
            | K::Incomplete => false,
        }
    }

    /// What to tell the user
    #[must_use]
    pub fn message(&self) -> String {
        use ProblemKind as K;
        let name = |field: &Field| format!("{}:", field.name());
        match &self.kind {
            K::NotADate(field) => format!(
                "{0} takes a date, e.g. {0}2026-10, or {0}-30d for the last 30 days",
                name(field)
            ),
            K::NotALength(field) => format!(
                "{0} takes a length, e.g. {0}>20min, {0}1h30min or {0}10:00..30:00",
                name(field)
            ),
            K::NotASize(field) => format!(
                "{0} takes a size, e.g. {0}>100MB or {0}50MB..200MB",
                name(field)
            ),
            K::NotAClass(value) => format!(
                "class:{value} isn't a class; class: takes scout, soldier, pyro, demoman, heavy, engineer, medic, sniper or spy"
            ),
            K::NotACount(Field::Count(Count::Kills)) => {
                "kills: takes a number, e.g. kills:>=20 or kills:10..20; kill:backstab finds a kind of kill"
                    .to_owned()
            }
            K::NotACount(field) => format!(
                "{0} takes a number, e.g. {0}>=20 or {0}10..20",
                name(field)
            ),
            K::CantCompare(Field::Kill) => {
                "kill: finds a kind of kill, and can't be compared with < or >; kills: counts them, e.g. kills:>=20"
                    .to_owned()
            }
            K::CantCompare(field) => {
                format!("{} can't be compared with < or >", name(field))
            }
            K::ReversedRange => "A range goes from the smaller value to the larger one".to_owned(),
            K::UnknownHas(value) => format!(
                "has:{value} isn't known; has: takes tags, events, bookmarks, killstreaks or played"
            ),
            K::UnknownType(value) => {
                format!("type:{value} isn't known; type: takes pov or stv")
            }
            K::VanityUrl => {
                "A custom profile address can't be searched for; use the player's SteamID, which their profile shows"
                    .to_owned()
            }
            K::FieldInGroup => "A field can't go inside another field's parentheses, but for \
                class:, chat:, kill: and the counts inside player:( … )"
                .to_owned(),
            K::Reserved => {
                "“::” is kept for regular expressions, which aren't supported yet".to_owned()
            }
            K::TooComplex => "Too complex to search: each player: takes in the terms beside it, \
                and here they have players beside them in turn too many times over"
                .to_owned(),
            K::LoneBang => {
                "To leave demos out, put “-” before a term, e.g. -type:stv".to_owned()
            }
            K::NoFieldToCompare => {
                "Comparing needs a field, e.g. length:>20min; this is searched as text".to_owned()
            }
            K::DidYouMean { typed, field } => {
                format!("{typed}: isn't a field, and is searched as text; did you mean {field}:?")
            }
            K::KillByNumber(value) => {
                format!("kill:{value} looks for a weapon by that name; kills:{value} counts kills")
            }
            K::TooDeep => {
                "Too many parentheses inside each other; the inner ones are ignored".to_owned()
            }
            K::Incomplete => "This isn't finished".to_owned(),
        }
    }
}
