//! Edits a search's text as a picker does: sets the term of a field, in place of those it had,
//! without changing what the rest of the search means
//!
//! A term of the field is the picker's to replace where it's joined by AND to the whole search
//! ([`field_terms`]): outside parentheses, with no `OR` beside it, not negated, compared as text
//! or as equal, and not right after a name and its colon alone (`class:`, `has:`), as taking it
//! out would change what that means: `class: map:a scout` would be `class:scout`. A field's name
//! alone with its value after a space, `map: badwater`, as a pasted "Map: badwater", is one term,
//! taken as one written together is: `map: !=badwater` stays.
//! Others, as `-map:x` or `map:(a OR b)`, stay, and the picked term goes beside them.
//!
//! The picked term goes first, so that what's being typed at the end stays at the end, where the
//! search leaves out a value still being typed (`class:sc`). Where the rest has an `OR` that the
//! term would bind with, that part of it is put in parentheses. A stray `)` ends a part of the
//! search that's joined to the rest by AND, so the term goes with the part before the first, and
//! the parentheses close before it, which closing them there can't change the meaning of. With
//! no stray `)`, they're closed only where closing them changes nothing, as it would for a value
//! still being typed or an unclosed phrase, and not where the search ends in a word that more is
//! being typed after (`a OR`), or in parentheses of its own left open (`a OR (b`), so that what's
//! typed next goes where it did before the pick.
//!
//! Picking again what's picked takes out only the terms that find what it finds
//! ([`without_term`]), so that of two players the search names, the other stays.
//!
//! Parentheses past [`MAX_DEPTH`] count for nothing, as the parser ignores them.
//!
//! A picked `player:` describes the player that the attributes beside it are about, as a typed one
//! does (see [`bind`](super::bind)): picking a player beside `class:sniper` finds that player
//! playing Sniper.

use std::ops::Range;

use super::{
    Field, MAX_DEPTH, Query,
    lexer::{Spanned, Token, Word, tokens},
    parser::{Name, has_known_name, operator},
};

/// The spans of the terms of `field` in `text` that a picker replaces (see the module's docs), in
/// order
#[must_use]
pub fn field_terms(text: &str, field: Field) -> Vec<Range<usize>> {
    let tokens = tokens(text);
    let mut depth = 0_usize;
    // The terms of `field` outside parentheses that a picker replaces: of each part of the search
    // that a stray `)` ends with no `OR` outside parentheses in it, then those of the current part
    let mut kept = Vec::new();
    let mut terms = Vec::new();
    let mut has_or = false;
    for (at, spanned) in tokens.iter().enumerate() {
        let before = |back: usize| at.checked_sub(back).and_then(|at| tokens.get(at));
        match &spanned.token {
            Token::Open if depth < MAX_DEPTH => depth += 1,
            Token::Close if depth > 0 => depth -= 1,
            Token::Close => {
                if !has_or {
                    kept.append(&mut terms);
                }
                terms.clear();
                has_or = false;
            }
            Token::Or if depth == 0 => has_or = true,
            Token::Word(word) if depth == 0 => {
                let (start, back) = match before(1) {
                    // `map: badwater`, from the name alone before it
                    Some(Spanned {
                        token: Token::Word(name),
                        span,
                    }) if name_alone(name) == Some(Name::Field(field))
                        && !has_known_name(word)
                        && is_compared_as_text(word) =>
                    {
                        (span.start, 2)
                    }
                    _ if is_term_of(word, field) => (spanned.span.start, 1),
                    _ => continue,
                };
                let previous = before(back).map(|previous| &previous.token);
                let negated = matches!(previous, Some(Token::Minus | Token::Not));
                let after_name =
                    matches!(previous, Some(Token::Word(name)) if name_alone(name).is_some());
                if !negated && !after_name {
                    terms.push(start..spanned.span.end);
                }
            }
            _ => {}
        }
    }
    if !has_or {
        kept.append(&mut terms);
    }
    kept
}

/// `text` with `term`, a term of `field` such as `map:=cp_process_f5`, in place of the terms of the
/// field that a picker replaces, or with none of them if `term` is `None` (see the module's docs)
#[must_use]
pub fn with_term(text: &str, field: Field, term: Option<&str>) -> String {
    let rest = without(text, &field_terms(text, field));
    let rest = rest.trim();
    let Some(term) = term else {
        return rest.to_owned();
    };
    if rest.is_empty() {
        return term.to_owned();
    }
    let Some(first) = first_part(rest) else {
        return format!("{term} {rest}");
    };
    if let Some(stray) = first.stray {
        let before = rest.get(..stray).unwrap_or_default().trim_end();
        let after = rest.get(stray..).unwrap_or_default();
        return format!("{term} ({before}) {after}");
    }
    let open = format!("{term} ({rest}");
    let closed = format!("{term} ({rest})");
    if !first.ends_open && same_meaning(&Query::parse(&open), &Query::parse(&closed)) {
        closed
    } else {
        open
    }
}

/// `text` without the terms of `field` that a picker replaces and that find what `term` finds
/// ([`same_terms`]), keeping the field's others, or `None` if it has none: what picking again what
/// it picked does, so that it takes out the one player of two the search names. Each of those
/// terms is joined by AND to the whole search, so the rest means what it did.
#[must_use]
pub fn without_term(text: &str, field: Field, term: &str) -> Option<String> {
    let same: Vec<Range<usize>> = field_terms(text, field)
        .into_iter()
        .filter(|span| {
            text.get(span.clone())
                .is_some_and(|had| same_terms(had, term))
        })
        .collect();
    (!same.is_empty()).then(|| without(text, &same).trim().to_owned())
}

/// Whether the searches `a` and `b`, as two terms, find the same demos: the same tree, and an
/// error in both or neither. `player:[U:1:5]` and `player:=[U:1:5]` do.
#[must_use]
pub fn same_terms(a: &str, b: &str) -> bool {
    same_meaning(&Query::parse(a), &Query::parse(b))
}

/// Whether a word is a term of `field` with a value, compared as text or as equal
fn is_term_of(word: &Word, field: Field) -> bool {
    let Some((name, _rest)) = word.unquoted_start().split_once(':') else {
        return false;
    };
    Field::from_name(name) == Some(field) && is_compared_as_text(&word.after(name.len() + 1))
}

/// Whether a field's value, with the operator before it, is compared as text or as equal: not
/// negated (`!=x`), ordered (`<x`), reserved (`:x`) or missing
fn is_compared_as_text(value: &Word) -> bool {
    let start = value.unquoted_start();
    !value.is_empty()
        && !start.starts_with(':')
        && matches!(operator(start), None | Some(("=" | "==", _)))
}

/// What a word is if it's a name and its colon alone: a field's, which takes the word after it
/// as its value, or `has:` or `type:`, which don't, but are left out at the end of the search
fn name_alone(word: &Word) -> Option<Name> {
    if word.pieces.len() != 1 {
        return None;
    }
    Name::parse(word.unquoted_start().strip_suffix(':')?)
}

/// `text` without the spans of `terms`, which are in order, each with the spaces around it left
/// as one, so that what was on either side doesn't join: a `-` after `)` would be text
fn without(text: &str, terms: &[Range<usize>]) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut from = 0;
    for term in terms {
        kept.push_str(text.get(from..term.start).unwrap_or_default().trim_end());
        kept.push(' ');
        let after = text.get(term.end..).unwrap_or_default();
        from = term.end + (after.len() - after.trim_start().len());
    }
    kept.push_str(text.get(from..).unwrap_or_default());
    kept
}

/// The part of a search before its first stray `)`, where it has an `OR` outside parentheses that
/// a term before it would bind with
struct FirstPart {
    /// Where the stray `)` is, if there's one
    stray: Option<usize>,
    /// Whether what's typed next goes with the search's end: after a keyword, a `-`, or a name
    /// and its colon alone, or inside parentheses the search leaves open, which closing them
    /// would leave it outside of
    ends_open: bool,
}

/// The first part of `text`, if it has an `OR` outside parentheses
fn first_part(text: &str) -> Option<FirstPart> {
    let tokens = tokens(text);
    let mut depth = 0_usize;
    let mut has_or = false;
    let mut stray = None;
    for spanned in &tokens {
        match &spanned.token {
            Token::Open if depth < MAX_DEPTH => depth += 1,
            Token::Close if depth > 0 => depth -= 1,
            Token::Close => {
                stray = Some(spanned.span.start);
                break;
            }
            Token::Or if depth == 0 => has_or = true,
            _ => {}
        }
    }
    let left_open = stray.is_none() && depth > 0;
    let ends_open = left_open
        || match tokens.last().map(|last| &last.token) {
            Some(Token::Or | Token::And | Token::Not | Token::Minus | Token::LoneMinus) => true,
            Some(Token::Word(word)) => name_alone(word).is_some(),
            _ => false,
        };
    has_or.then_some(FirstPart { stray, ends_open })
}

/// Whether two searches find the same demos: the same tree, and an error in both or neither
fn same_meaning(a: &Query, b: &Query) -> bool {
    a.root == b.root && a.has_errors() == b.has_errors()
}
