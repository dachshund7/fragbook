//! The search field's completion popover: when it opens, and what its keys do
//!
//! It opens only when asked for, so that it doesn't cover the list while a search is typed:
//!
//! - Down opens it, whatever is at the caret, with nothing chosen.
//! - Tab completes where there's something to offer: a word begun at the caret (see
//!   [`autocomplete::begun`](crate::autocomplete::begun)) that has completions, in a field typed
//!   in since it got the focus. The only completion is applied at once; of several, the popover
//!   opens with the first chosen. Anywhere else Tab moves the focus on, as in any field: an empty
//!   field, a value just completed, which ends in a space, and the search the field was left with,
//!   as the library's field has the focus whenever the window opens or comes back.
//!
//! While it's open:
//!
//! - Tab chooses the next completion, and Shift+Tab the one before, both going round, and never
//!   move the focus on. Of one, Tab applies it. With nothing to offer, they're the field's.
//! - Up and Down choose the one before and after, stopping at the ends.
//! - Return applies the one chosen; with none chosen, it's the field's.
//! - Escape closes it.
//!
//! Every other key is the field's, and so are these with Ctrl, Alt or Super, or Shift but for
//! Shift+Tab, which the toolkit tells apart. Typing goes on in the field with the popover open,
//! which follows it, with nothing chosen; an edit that leaves no word begun at the caret closes
//! it ([`stays_open`]), so that a value completed closes it, whereas a field's name completed
//! (`map:`) leaves it open on the field's values, but for a field with none to pick from
//! (`kills:`), whose value is no word to complete. Leaving the field closes it too.

/// A key the popover has a use for
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Tab,
    /// Shift+Tab
    BackTab,
    Return,
    Escape,
}

/// The popover and its field, as a key finds them
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub open: bool,
    /// The completion chosen, of those shown
    pub chosen: Option<usize>,
    /// How many completions it shows
    pub count: usize,
    /// Whether a word to complete has been begun at the caret
    pub begun: bool,
    /// Whether the field was typed in since it got the focus
    pub edited: bool,
}

/// What a key does
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing here: the field has the key
    PassOn,
    /// Takes the key and does nothing, as Down at the last completion
    Keep,
    /// Opens the popover with the completion at the index chosen, of those shown, or none
    Open(Option<usize>),
    Close,
    /// Chooses the completion at the index, of those shown
    Choose(usize),
    /// Applies the completion at the index, of those shown
    Apply(usize),
}

/// What `key` does to the popover and its field as `state` has them
#[must_use]
pub fn on_key(key: Key, state: State) -> Action {
    let count = state.count;
    // An index that no longer is one of those shown counts as none
    let chosen = state.chosen.filter(|&index| index < count);

    if !state.open {
        return match key {
            Key::Down => Action::Open(None),
            Key::Tab if state.begun && state.edited && count == 1 => Action::Apply(0),
            Key::Tab if state.begun && state.edited && count > 1 => Action::Open(Some(0)),
            Key::Up | Key::Tab | Key::BackTab | Key::Return | Key::Escape => Action::PassOn,
        };
    }

    match key {
        Key::Down => {
            let next = chosen.map_or(0, |index| index + 1);
            if next < count {
                Action::Choose(next)
            } else {
                Action::Keep
            }
        }
        Key::Up => match chosen {
            Some(index) => Action::Choose(index.saturating_sub(1)),
            None if count > 0 => Action::Choose(0),
            None => Action::Keep,
        },
        Key::Tab | Key::BackTab if count == 0 => Action::PassOn,
        Key::Tab if count == 1 => Action::Apply(0),
        Key::Tab => Action::Choose(chosen.map_or(0, |index| (index + 1) % count)),
        Key::BackTab => {
            Action::Choose(chosen.map_or(count - 1, |index| (index + count - 1) % count))
        }
        Key::Return => chosen.map_or(Action::PassOn, Action::Apply),
        Key::Escape => Action::Close,
    }
}

/// Whether the popover stays open after an edit that leaves the word at the caret `begun` or not
#[must_use]
pub const fn stays_open(begun: bool) -> bool {
    begun
}

#[cfg(test)]
mod tests {
    use super::{Action, Key, State, on_key, stays_open};

    /// An open popover of `count` completions, `chosen` chosen, after typing a word
    fn open(count: usize, chosen: Option<usize>) -> State {
        State {
            open: true,
            chosen,
            count,
            begun: true,
            edited: true,
        }
    }

    /// A closed popover with `count` completions to offer
    fn closed(count: usize, begun: bool, edited: bool) -> State {
        State {
            open: false,
            chosen: None,
            count,
            begun,
            edited,
        }
    }

    #[test]
    fn test_down_opens_with_nothing_chosen() {
        for (begun, edited) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(
                on_key(Key::Down, closed(0, begun, edited)),
                Action::Open(None)
            );
            assert_eq!(
                on_key(Key::Down, closed(3, begun, edited)),
                Action::Open(None)
            );
        }
    }

    #[test]
    fn test_tab_completes_a_word_typed() {
        // Several: the first is chosen
        assert_eq!(
            on_key(Key::Tab, closed(3, true, true)),
            Action::Open(Some(0))
        );
        // The only one: applied
        assert_eq!(on_key(Key::Tab, closed(1, true, true)), Action::Apply(0));
        // Nothing typed at the caret, as in an empty field or after a value completed
        assert_eq!(on_key(Key::Tab, closed(3, false, true)), Action::PassOn);
        // The search left in the field, which has the focus back
        assert_eq!(on_key(Key::Tab, closed(3, true, false)), Action::PassOn);
        assert_eq!(on_key(Key::Tab, closed(1, true, false)), Action::PassOn);
        // Nothing to offer
        assert_eq!(on_key(Key::Tab, closed(0, true, true)), Action::PassOn);
    }

    #[test]
    fn test_the_other_keys_are_the_fields_while_closed() {
        for key in [Key::Up, Key::BackTab, Key::Return, Key::Escape] {
            assert_eq!(
                on_key(key, closed(3, true, true)),
                Action::PassOn,
                "{key:?}"
            );
        }
    }

    #[test]
    fn test_tab_goes_round() {
        assert_eq!(on_key(Key::Tab, open(3, Some(0))), Action::Choose(1));
        assert_eq!(on_key(Key::Tab, open(3, Some(1))), Action::Choose(2));
        assert_eq!(on_key(Key::Tab, open(3, Some(2))), Action::Choose(0));
        assert_eq!(on_key(Key::BackTab, open(3, Some(2))), Action::Choose(1));
        assert_eq!(on_key(Key::BackTab, open(3, Some(0))), Action::Choose(2));
        // From none chosen, as after typing with it open, or opening it with Down
        assert_eq!(on_key(Key::Tab, open(3, None)), Action::Choose(0));
        assert_eq!(on_key(Key::BackTab, open(3, None)), Action::Choose(2));
        // A choice from a longer list is none of this one's
        assert_eq!(on_key(Key::Tab, open(2, Some(5))), Action::Choose(0));
        // Whatever is at the caret, as Down may have opened it anywhere
        let anywhere = State {
            begun: false,
            edited: false,
            ..open(3, None)
        };
        assert_eq!(on_key(Key::Tab, anywhere), Action::Choose(0));
    }

    #[test]
    fn test_tab_applies_the_only_one() {
        assert_eq!(on_key(Key::Tab, open(1, None)), Action::Apply(0));
        assert_eq!(on_key(Key::Tab, open(1, Some(0))), Action::Apply(0));
        assert_eq!(on_key(Key::BackTab, open(1, None)), Action::Choose(0));
        // "Nothing found"
        assert_eq!(on_key(Key::Tab, open(0, None)), Action::PassOn);
        assert_eq!(on_key(Key::BackTab, open(0, None)), Action::PassOn);
    }

    #[test]
    fn test_arrows_stop_at_the_ends() {
        assert_eq!(on_key(Key::Down, open(3, None)), Action::Choose(0));
        assert_eq!(on_key(Key::Down, open(3, Some(0))), Action::Choose(1));
        assert_eq!(on_key(Key::Down, open(3, Some(2))), Action::Keep);
        assert_eq!(on_key(Key::Up, open(3, Some(2))), Action::Choose(1));
        assert_eq!(on_key(Key::Up, open(3, Some(0))), Action::Choose(0));
        assert_eq!(on_key(Key::Up, open(3, None)), Action::Choose(0));
        assert_eq!(on_key(Key::Down, open(0, None)), Action::Keep);
        assert_eq!(on_key(Key::Up, open(0, None)), Action::Keep);
        assert_eq!(on_key(Key::Down, open(2, Some(5))), Action::Choose(0));
    }

    #[test]
    fn test_return_applies_the_chosen() {
        assert_eq!(on_key(Key::Return, open(3, None)), Action::PassOn);
        assert_eq!(on_key(Key::Return, open(3, Some(1))), Action::Apply(1));
        assert_eq!(on_key(Key::Return, open(2, Some(5))), Action::PassOn);
    }

    #[test]
    fn test_escape_closes() {
        assert_eq!(on_key(Key::Escape, open(3, Some(1))), Action::Close);
        assert_eq!(on_key(Key::Escape, open(0, None)), Action::Close);
    }

    #[test]
    fn test_an_edit_without_a_word_closes() {
        assert!(stays_open(true));
        assert!(!stays_open(false));
    }
}
