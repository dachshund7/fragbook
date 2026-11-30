//! Reads the tokens of a search into a query:
//!
//! ```text
//! query  := or                 or := and ('OR' and)*
//! and    := unary ('AND'? unary)*
//! unary  := ('-' | 'NOT') unary | '(' or ')'? | term
//! term   := field ':' op? value | field ':' '(' or ')'? | ('has' | 'type') ':' name | value
//! ```
//!
//! In a field's parentheses, each bare value takes the field. In `player:`'s, the fields that
//! describe a player may go too, as in `player:(x class:spy)`; other fields can't go in a field's
//! parentheses. NOT binds tighter than AND, and AND than OR. Whatever doesn't parse is left out or
//! searched as text, as a search box is typed into.

use std::ops::Range;

use super::{
    Class, DemoType, Field, Has, Highlight, HighlightKind, Kind, MAX_DEPTH, Needs, Node, Op,
    Problem, ProblemKind, Query, Term, Test, bind,
    fold::fold,
    kill_name,
    lexer::{Spanned, Token, Word, keyword, tokens},
    steam_id::{self, Shape},
    values,
};

/// What a name before a colon is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Name {
    Field(Field),
    Has,
    Type,
}

impl Name {
    /// The name, ignoring ASCII case
    pub(super) fn parse(name: &str) -> Option<Self> {
        if let Some(field) = Field::from_name(name) {
            Some(Self::Field(field))
        } else if name.eq_ignore_ascii_case("has") {
            Some(Self::Has)
        } else if name.eq_ignore_ascii_case("type") {
            Some(Self::Type)
        } else {
            None
        }
    }

    /// All the names the syntax knows
    fn all() -> impl Iterator<Item = &'static str> {
        Field::ALL
            .iter()
            .map(|field| field.name())
            .chain(["has", "type"])
    }
}

/// Every name before a colon that the syntax knows, for completions: the fields, `has` and `type`
pub fn names() -> impl Iterator<Item = &'static str> {
    Name::all()
}

/// What a field's value can start with, and the comparison each makes: the two-character ones
/// first, so that `<=` isn't read as `<`. `!=` and `<>` are `=`, negated.
const OPERATORS: [(&str, Op); 8] = [
    ("==", Op::Equals),
    ("!=", Op::Equals),
    ("<>", Op::Equals),
    ("<=", Op::LessOrEqual),
    (">=", Op::GreaterOrEqual),
    ("=", Op::Equals),
    ("<", Op::Less),
    (">", Op::Greater),
];

/// The operator that a value whose unquoted start is `start` begins with, if any
pub(super) fn operator(start: &str) -> Option<(&'static str, Op)> {
    OPERATORS
        .into_iter()
        .find(|(prefix, _op)| start.starts_with(prefix))
}

/// Whether a field's value written as `value`, without quotes, would start with an operator
/// rather than be compared with one, for completions that quote such a value
#[must_use]
pub fn starts_with_operator(value: &str) -> bool {
    operator(value).is_some()
}

/// Whether a value written as `value`, without quotes, would be read as something else in a
/// field's parentheses, where it has no field's name before it and starts a term: as a `-` that
/// leaves the term out, a keyword, or a field's name, which is an error there. For completions,
/// which quote such a value.
#[must_use]
pub fn is_syntax_in_group(value: &str) -> bool {
    value.starts_with('-')
        || keyword(value).is_some()
        || value
            .split_once(':')
            .is_some_and(|(name, _value)| Name::parse(name).is_some())
}

/// A field's term as it's typed, as the search reads it, for completions
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedTerm<'a> {
    /// The name before the colon, as typed, which may not be one the syntax knows
    pub name: &'a str,
    /// The operator after the colon, as typed, or `""`. `has:` and `type:` have none: they take
    /// what follows the colon whole.
    pub operator: &'static str,
    /// The value after it, without its quotes and the backslashes of its escapes. A phrase still
    /// being typed has no closing quote.
    pub value: String,
}

/// The field of the parentheses that the byte offset `at` of `text` is in, whose bare values take
/// it, as `class:` is for the end of `class:(scout OR `. In `player:`'s parentheses, a field that
/// describes a player has parentheses of its own, as in `player:(x class:(`. Another field's name
/// before parentheses inside a field's is an error to the parser, which keeps the outer field, and
/// so does this.
#[must_use]
pub fn group_at(text: &str, at: usize) -> Option<Field> {
    // Each pair of parentheses open before `at`, innermost last, with its field
    let mut groups: Vec<Option<Field>> = Vec::new();
    // The field of a word that's a field's name and its colon alone, just before
    let mut named: Option<Field> = None;
    for Spanned { token, span } in tokens(text) {
        if span.end > at {
            break;
        }
        match &token {
            Token::Open => {
                let outer = groups.last().copied().flatten();
                groups.push(match (outer, named) {
                    (Some(outer), Some(named)) if outer.admits(named) => Some(named),
                    (outer, named) => outer.or(named),
                });
            }
            Token::Close => {
                groups.pop();
            }
            _ => {}
        }
        named = match &token {
            Token::Word(word) if word.pieces.len() == 1 => word
                .unquoted_start()
                .strip_suffix(':')
                .and_then(Field::from_name),
            _ => None,
        };
    }
    groups.last().copied().flatten()
}

/// The first word of `text` as a term of a field, `name:` with an operator and a value: `None` if
/// it doesn't start with a name of letters and a colon
#[must_use]
pub fn typed_term(text: &str) -> Option<TypedTerm<'_>> {
    let Spanned {
        token: Token::Word(word),
        span,
    } = tokens(text).into_iter().next()?
    else {
        return None;
    };
    let (name, _rest) = word.unquoted_start().split_once(':')?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let value = word.after(name.len() + 1);
    let operator = match Name::parse(name) {
        // As `flag_term` reads them
        Some(Name::Has | Name::Type) => "",
        Some(Name::Field(_)) | None => {
            operator(value.unquoted_start()).map_or("", |(prefix, _op)| prefix)
        }
    };

    Some(TypedTerm {
        // ASCII letters, as the word has them
        name: text.get(span.start..span.start + name.len())?,
        operator,
        value: value.after(operator.len()).text(),
    })
}

pub(super) fn parse(text: &str) -> Query {
    let tokens = tokens(text);
    let mut highlights: Vec<Highlight> = tokens
        .iter()
        .filter(|spanned| {
            matches!(
                spanned.token,
                Token::Open | Token::Close | Token::Minus | Token::And | Token::Or | Token::Not
            )
        })
        .map(|spanned| Highlight {
            range: spanned.span.clone(),
            kind: HighlightKind::Operator,
        })
        .collect();
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        problems: Vec::new(),
        terms: Vec::new(),
    };
    let mut nodes = Vec::new();
    loop {
        nodes.push(parser.or(None));
        // A stray ")" is ignored
        if parser.peek() == Some(&Token::Close) {
            parser.pos += 1;
        } else {
            break;
        }
    }
    let root = bind::bind(and(nodes)).unwrap_or_else(|| {
        // No term alone is too much, so it's the whole search's
        let start = parser.tokens.first().map_or(0, |token| token.span.start);
        let end = parser.tokens.last().map_or(0, |token| token.span.end);
        parser.problem(start..end, ProblemKind::TooComplex);
        Node::All
    });
    let mut needs = Needs::default();
    root.add_needs(&mut needs);
    highlights.extend(parser.terms.into_iter().map(|range| Highlight {
        range,
        kind: HighlightKind::Term,
    }));
    highlights.sort_by_key(|highlight| highlight.range.start);
    let mut problems = parser.problems;
    problems.sort_by_key(|problem| problem.span.start);
    Query {
        root,
        needs,
        problems,
        highlights,
    }
}

struct Parser {
    tokens: Vec<Spanned>,
    pos: usize,
    depth: usize,
    problems: Vec<Problem>,
    /// The spans of the terms read, for highlighting
    terms: Vec<Range<usize>>,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos).map(|spanned| &spanned.token)
    }

    fn span(&self) -> Range<usize> {
        self.tokens
            .get(self.pos)
            .map_or(0..0, |spanned| spanned.span.clone())
    }

    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn problem(&mut self, span: Range<usize>, kind: ProblemKind) {
        self.problems.push(Problem { span, kind });
    }

    /// Terms with OR between them; `field` is the field of the parentheses they're in, if any
    fn or(&mut self, field: Option<Field>) -> Node {
        let mut nodes = vec![self.and(field)];
        while self.peek() == Some(&Token::Or) {
            self.pos += 1;
            // An OR at the end is ignored, as is one at the start, which `and` gave nothing
            if matches!(self.peek(), None | Some(Token::Close | Token::Or)) {
                continue;
            }
            nodes.push(self.and(field));
        }
        or(nodes)
    }

    fn and(&mut self, field: Option<Field>) -> Node {
        let mut nodes = Vec::new();
        loop {
            match self.peek() {
                None | Some(Token::Close | Token::Or) => break,
                // Ignored, as is an AND with nothing on one side
                Some(Token::LoneMinus | Token::And) => self.pos += 1,
                Some(_) => nodes.push(self.unary(field)),
            }
        }
        and(nodes)
    }

    fn unary(&mut self, field: Option<Field>) -> Node {
        // Each "-" or NOT turns the term around; they're counted rather than nested, so that a
        // long run of them can't go deep
        let mut negated = false;
        while matches!(self.peek(), Some(Token::Minus | Token::Not)) {
            self.pos += 1;
            negated = !negated;
            if matches!(
                self.peek(),
                None | Some(Token::Close | Token::Or | Token::And)
            ) {
                return Node::All;
            }
        }
        let node = match self.peek() {
            Some(Token::Open) => self.group(field),
            Some(Token::Word(_)) => self.term(field),
            _ => return Node::All,
        };
        // Leaving out an unfinished term leaves out nothing
        if negated && node != Node::All {
            not(node)
        } else {
            node
        }
    }

    /// Parentheses; past the deepest they can go, they're ignored
    fn group(&mut self, field: Option<Field>) -> Node {
        let span = self.span();
        self.pos += 1;
        if self.depth >= MAX_DEPTH {
            if !self.problems.iter().any(|p| p.kind == ProblemKind::TooDeep) {
                self.problem(span, ProblemKind::TooDeep);
            }
            return Node::All;
        }
        self.depth += 1;
        let node = self.or(field);
        self.depth -= 1;
        if self.peek() == Some(&Token::Close) {
            self.pos += 1;
        }
        match (field, node) {
            (Some(Field::Player), node) if node != Node::All => Node::PlayerGroup(Box::new(node)),
            (Some(field), node) if field.has_items() && node != Node::All => {
                Node::ItemGroup(field, Box::new(node))
            }
            (_, node @ Node::And(_)) => Node::Group(Box::new(node)),
            (_, node) => node,
        }
    }

    fn term(&mut self, group_field: Option<Field>) -> Node {
        let span = self.span();
        let Some(Token::Word(word)) = self.peek().cloned() else {
            return Node::All;
        };
        self.pos += 1;
        let start = word.unquoted_start();

        // A name, before a colon, of letters only
        let name = start
            .split_once(':')
            .map(|(name, _)| name)
            .filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphabetic()));
        let Some(name) = name else {
            return match group_field {
                Some(field) => self.value_term(field, &word, span),
                None => self.word(&word, span),
            };
        };
        let value = word.after(name.len() + 1);

        if let Some(known) = Name::parse(name) {
            // In `player:( … )`, a field that describes the player is about them
            let admitted = matches!(known, Name::Field(field)
                if group_field.is_some_and(|group| group.admits(field)));
            if group_field.is_some() && !admitted {
                self.problem(span, ProblemKind::FieldInGroup);
                return Node::All;
            }
            return match known {
                Name::Field(field) => self.field_term(field, &value, span),
                Name::Has => self.flag_term(Flag::Has, &word, &value, span),
                Name::Type => self.flag_term(Flag::Type, &word, &value, span),
            };
        }

        // Not a name the syntax knows, so it's text, as in "Re: x" or "STEAM_0:1:5"
        if let Some(field) = near_name(name, value.unquoted_start()) {
            self.problem(
                span.clone(),
                ProblemKind::DidYouMean {
                    typed: name.to_owned(),
                    field,
                },
            );
        }
        match group_field {
            Some(field) => self.value_term(field, &word, span),
            None => self.word(&word, span),
        }
    }

    /// A word or a phrase, searched in the demo's own text; or a SteamID, which looks for the
    /// player
    fn word(&mut self, word: &Word, span: Range<usize>) -> Node {
        let text = word.text();
        let start = word.unquoted_start();
        if start == "!" && word.pieces.len() == 1 {
            self.problem(span, ProblemKind::LoneBang);
            return Node::All;
        }
        if start.starts_with('!') && start.len() > 1 && has_known_name(&word.after(1)) {
            self.problem(span.clone(), ProblemKind::LoneBang);
        } else if start.starts_with(['<', '>']) {
            self.problem(span.clone(), ProblemKind::NoFieldToCompare);
        }
        if let Shape::Id(id) = steam_id::parse(&text) {
            self.terms.push(span);
            return Node::SteamId(id);
        }
        let folded = fold(&text);
        if folded.is_empty() {
            Node::All
        } else {
            Node::Word(folded)
        }
    }

    /// A field and what follows its colon
    fn field_term(&mut self, field: Field, value: &Word, span: Range<usize>) -> Node {
        if value.unquoted_start().starts_with(':') {
            self.problem(span, ProblemKind::Reserved);
            return Node::All;
        }
        if !value.is_empty() {
            return self.value_term(field, value, span);
        }
        // `class:(scout OR soldier)`, and spaces after the colon, as in a pasted "Map: badwater"
        match self.peek() {
            Some(Token::Open) => {
                self.terms.push(span);
                self.group(Some(field))
            }
            Some(Token::Word(next)) if !has_known_name(next) => {
                let value_span = self.span();
                let Some(Token::Word(value)) = self.peek().cloned() else {
                    return Node::All;
                };
                self.pos += 1;
                self.value_term(field, &value, span.start..value_span.end)
            }
            // Unfinished, as while it's being typed
            _ => Node::All,
        }
    }

    /// A field's term, from its value with the operator before it
    fn value_term(&mut self, field: Field, value: &Word, span: Range<usize>) -> Node {
        let start = value.unquoted_start();
        let (op, op_len) =
            operator(start).map_or((Op::Contains, 0), |(prefix, op)| (op, prefix.len()));
        let negated = start.starts_with("!=") || start.starts_with("<>");
        let value = value.after(op_len);
        let raw = value.text();
        if value.is_empty() {
            return Node::All;
        }
        let at_end = self.at_end();
        let test = match values::ordered(field, op, &raw, at_end) {
            // A range whose end is still being typed reads as open
            Some((test, _opened)) => test,
            None => match field.kind() {
                Kind::Player => player_test(op, &raw, field),
                Kind::Class => class_test(op, &raw, at_end),
                Kind::Kill => kill_test(op, &raw),
                _ => text_test(op, &raw, field),
            },
        };
        let test = match test {
            Ok(test) => test,
            // A value still being typed is left out until it's whole
            Err(ProblemKind::Incomplete) => return Node::All,
            Err(kind) => {
                self.problem(span, kind);
                return Node::All;
            }
        };
        if field == Field::Kill && values::is_count(&raw) {
            self.problem(span.clone(), ProblemKind::KillByNumber(raw.clone()));
        }
        self.terms.push(span);
        let term = Node::Term(Term { field, test });
        if negated { not(term) } else { term }
    }

    /// `has:` and `type:`, whose values follow their colons: a pasted "Type: x" is text
    fn flag_term(&mut self, flag: Flag, word: &Word, value: &Word, span: Range<usize>) -> Node {
        if value.is_empty() {
            if self.at_end() {
                return Node::All;
            }
            return self.word(word, span);
        }
        let name = value.text();
        let node = match flag {
            Flag::Has => Has::from_name(&name).map(Node::Has),
            Flag::Type => DemoType::from_name(&name).map(Node::Type),
        };
        if let Some(node) = node {
            self.terms.push(span);
            return node;
        }
        let known: Vec<&str> = match flag {
            Flag::Has => Has::ALL.iter().map(|has| has.name()).collect(),
            Flag::Type => DemoType::ALL
                .iter()
                .map(|demo_type| demo_type.name())
                .collect(),
        };
        // Still being typed, as `has:ta` on its way to `has:tags`
        if self.at_end() && being_typed(&name, known) {
            return Node::All;
        }
        let kind = match flag {
            Flag::Has => ProblemKind::UnknownHas(name),
            Flag::Type => ProblemKind::UnknownType(name),
        };
        self.problem(span, kind);
        Node::All
    }
}

#[derive(Clone, Copy)]
enum Flag {
    Has,
    Type,
}

/// The test of a field of text. A value that folds to nothing, as `chat:"` while its phrase is
/// typed, or `chat:" "`, is as unfinished as `chat:`: every line contains it, so that it would
/// find every demo where a player said something.
fn text_test(op: Op, value: &str, field: Field) -> Result<Test, ProblemKind> {
    if !matches!(op, Op::Contains | Op::Equals) {
        return Err(ProblemKind::CantCompare(field));
    }
    let value = fold(value);
    if value.is_empty() {
        return Err(ProblemKind::Incomplete);
    }
    Ok(if op == Op::Equals {
        Test::Equals(value)
    } else {
        Test::Contains(value)
    })
}

/// The test of `kill:`: a class, which is the victim's, or else a kill's name (see [`kill_name`])
fn kill_test(op: Op, value: &str) -> Result<Test, ProblemKind> {
    if !matches!(op, Op::Contains | Op::Equals) {
        return Err(ProblemKind::CantCompare(Field::Kill));
    }
    if let Some(class) = Class::from_name(value) {
        return Ok(Test::Class(class));
    }
    let name = kill_name(value);
    // `kill:_`, which would find every kill, is as unfinished as `kill:`
    if name.is_empty() {
        return Err(ProblemKind::Incomplete);
    }
    Ok(if op == Op::Equals {
        Test::Equals(name)
    } else {
        Test::Contains(name)
    })
}

/// The test of `player:`: a SteamID, in any form, or else a name
fn player_test(op: Op, value: &str, field: Field) -> Result<Test, ProblemKind> {
    if matches!(
        op,
        Op::Less | Op::LessOrEqual | Op::Greater | Op::GreaterOrEqual
    ) {
        return Err(ProblemKind::CantCompare(field));
    }
    match steam_id::parse(value) {
        Shape::Id(id) => Ok(Test::SteamId(id)),
        Shape::Vanity => Err(ProblemKind::VanityUrl),
        Shape::NotAnId => text_test(op, value, field),
    }
}

/// The test of `class:`; a class still being typed at the end of the search is left out
fn class_test(op: Op, value: &str, at_end: bool) -> Result<Test, ProblemKind> {
    if matches!(
        op,
        Op::Less | Op::LessOrEqual | Op::Greater | Op::GreaterOrEqual
    ) {
        return Err(ProblemKind::CantCompare(Field::Class));
    }
    if let Some(class) = Class::from_name(value) {
        return Ok(Test::Class(class));
    }
    let names = Class::ALL
        .iter()
        .flat_map(|class| std::iter::once(class.name()).chain(class.aliases().iter().copied()));
    // Folded, as `Class::from_name` reads it, so that `Médi` is on its way to `Médic`
    if at_end && being_typed(&fold(value), names) {
        Err(ProblemKind::Incomplete)
    } else {
        Err(ProblemKind::NotAClass(value.to_owned()))
    }
}

/// Whether `value` is the start of one of `names`, ignoring ASCII case
fn being_typed<'a>(value: &str, names: impl IntoIterator<Item = &'a str>) -> bool {
    names.into_iter().any(|name| {
        name.get(..value.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(value))
    })
}

/// Whether a word starts with a name the syntax knows and its colon, so that a field before it
/// doesn't take it as its value
pub(super) fn has_known_name(word: &Word) -> bool {
    word.unquoted_start()
        .split_once(':')
        .is_some_and(|(name, _)| Name::parse(name).is_some())
}

/// The terms together, without the ones that match every demo
pub(super) fn and(nodes: Vec<Node>) -> Node {
    let mut flat = Vec::new();
    for node in nodes {
        match node {
            Node::All => (),
            Node::And(inner) => flat.extend(inner),
            node => flat.push(node),
        }
    }
    match flat.len() {
        0 => Node::All,
        1 => flat.pop().unwrap_or(Node::All),
        _ => Node::And(flat),
    }
}

/// Either of the terms. The ones that match every demo are empty or unfinished, as in
/// `badwater OR map:` while it's typed, so they're left out rather than making the whole match
/// every demo.
pub(super) fn or(nodes: Vec<Node>) -> Node {
    let mut flat = Vec::new();
    for node in nodes {
        match node {
            Node::All => (),
            Node::Or(inner) => flat.extend(inner),
            node => flat.push(node),
        }
    }
    match flat.len() {
        0 => Node::All,
        1 => flat.pop().unwrap_or(Node::All),
        _ => Node::Or(flat),
    }
}

pub(super) fn not(node: Node) -> Node {
    match node {
        Node::Not(inner) => *inner,
        node => Node::Not(Box::new(node)),
    }
}

/// The name of a field close to what was typed, as "player" is to "playr", for a hint. Of names
/// as close, one whose values have an order goes first for a `value` that starts as a number or
/// a comparison does, so that `kils:>5` is `kills:` rather than `kill:`, and one of another kind
/// for another value.
fn near_name(typed: &str, value: &str) -> Option<&'static str> {
    let typed = typed.to_ascii_lowercase();
    let len = typed.chars().count();
    if len < 4 {
        return None;
    }
    let most = if len >= 7 { 2 } else { 1 };
    let numeric = value.starts_with(|c: char| c.is_ascii_digit() || c == '<' || c == '>');
    let ordered = |name: &str| {
        matches!(Name::parse(name), Some(Name::Field(field)) if matches!(
            field.kind(),
            Kind::Duration | Kind::Size | Kind::Date | Kind::Count
        ))
    };
    Name::all()
        .map(|name| (distance(&typed, name), name))
        .filter(|(distance, _)| *distance <= most)
        // The first of the closest, those of the value's kind first
        .min_by_key(|&(distance, name)| (distance, ordered(name) != numeric))
        .map(|(_, name)| name)
}

/// The edits from one text to another, a swap of two letters next to each other counting as one
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Three rows of the table: two back, one back, and this one
    let mut two_back = vec![0_usize; b.len() + 1];
    let mut one_back: Vec<usize> = (0..=b.len()).collect();
    let mut row = vec![0_usize; b.len() + 1];
    for (i, &a_char) in a.iter().enumerate() {
        if let Some(first) = row.first_mut() {
            *first = i + 1;
        }
        for (j, &b_char) in b.iter().enumerate() {
            let cost = usize::from(a_char != b_char);
            let deleted = one_back.get(j + 1).map_or(usize::MAX, |d| d + 1);
            let inserted = row.get(j).map_or(usize::MAX, |d| d + 1);
            let replaced = one_back.get(j).map_or(usize::MAX, |d| d + cost);
            let mut best = deleted.min(inserted).min(replaced);
            let swapped =
                i > 0 && j > 0 && a.get(i - 1) == Some(&b_char) && b.get(j - 1) == Some(&a_char);
            if swapped && let Some(d) = two_back.get(j - 1) {
                best = best.min(d + 1);
            }
            if let Some(cell) = row.get_mut(j + 1) {
                *cell = best;
            }
        }
        std::mem::swap(&mut two_back, &mut one_back);
        std::mem::swap(&mut one_back, &mut row);
    }
    one_back.last().copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{TypedTerm, distance, group_at, near_name, typed_term};
    use crate::search::Field;

    #[test]
    fn test_group_at() {
        let at_end = |text: &str| group_at(text, text.len());
        assert_eq!(at_end("class:(s"), Some(Field::Class));
        assert_eq!(at_end("class:("), Some(Field::Class));
        assert_eq!(at_end("-map: (a OR b"), Some(Field::Map));
        // Nested, and a field inside, which keeps the outer one
        assert_eq!(at_end("map:((a"), Some(Field::Map));
        assert_eq!(at_end("map:(tag:(a"), Some(Field::Map));
        // Closed, plain, or not open yet
        assert_eq!(at_end("map:(a) b"), None);
        assert_eq!(at_end("(a"), None);
        assert_eq!(at_end("x:(a"), None);
        assert_eq!(at_end(r#"map:"x"(a"#), None);
        assert_eq!(group_at("map:(a)", 6), Some(Field::Map));
        assert_eq!(group_at("map:(a)", 4), None);
        // A stray ")" closes nothing
        assert_eq!(at_end(") map:(a"), Some(Field::Map));
    }

    #[test]
    fn test_typed_term() {
        let term = |name, operator, value: &str| {
            Some(TypedTerm {
                name,
                operator,
                value: value.to_owned(),
            })
        };
        assert_eq!(typed_term("map:pl"), term("map", "", "pl"));
        assert_eq!(typed_term("MAP:"), term("MAP", "", ""));
        assert_eq!(typed_term("map:<=up"), term("map", "<=", "up"));
        assert_eq!(typed_term("map:!="), term("map", "!=", ""));
        // Flags take what follows the colon whole
        assert_eq!(typed_term("has:=t"), term("has", "", "=t"));
        assert_eq!(typed_term("TYPE:<s"), term("TYPE", "", "<s"));
        // Quotes, closed or still being typed, and escapes in them
        assert_eq!(typed_term(r#"tag:"good ga"#), term("tag", "", "good ga"));
        assert_eq!(typed_term(r#"map:="a\"b" x"#), term("map", "=", r#"a"b"#));
        // An operator in quotes is text
        assert_eq!(typed_term(r#"map:"=x"#), term("map", "", "=x"));
        // A quote inside a value is text
        assert_eq!(typed_term(r#"player:5"9"#), term("player", "", r#"5"9"#));
        // Not a name of letters before a colon
        assert_eq!(typed_term("map"), None);
        assert_eq!(typed_term("STEAM_0:1:5"), None);
        assert_eq!(typed_term(":x"), None);
        assert_eq!(typed_term(r#""a:b"#), None);
        assert_eq!(typed_term("(map:x"), None);
    }

    #[test]
    fn test_distance() {
        assert_eq!(distance("player", "player"), 0);
        assert_eq!(distance("playr", "player"), 1);
        assert_eq!(distance("palyer", "player"), 1);
        assert_eq!(distance("", "map"), 3);
        assert_eq!(distance("map", ""), 3);
        assert_eq!(distance("recroded", "recorded"), 1);
        assert_eq!(distance("kitten", "sitting"), 3);
    }

    #[test]
    fn test_near_names() {
        assert_eq!(near_name("playr", "x"), Some("player"));
        assert_eq!(near_name("Sever", "x"), Some("server"));
        assert_eq!(near_name("recroded", "x"), Some("recorded"));
        // Too short to guess
        assert_eq!(near_name("mpa", "x"), None);
        assert_eq!(near_name("steam", "x"), None);
        // As close to two names, the one that takes the value goes first
        assert_eq!(near_name("kils", ">5"), Some("kills"));
        assert_eq!(near_name("kils", "30"), Some("kills"));
        assert_eq!(near_name("kils", "medic"), Some("kill"));
        assert_eq!(near_name("kils", ""), Some("kill"));
        // Of one name, that name, whatever the value
        assert_eq!(near_name("playr", ">5"), Some("player"));
    }
}
