//! Which keys a page takes from the widget with the focus
//!
//! The library's search field has the focus whenever the window opens or comes back, and a click
//! on a demo's checkbox leaves it there, so the library can't have only the keys the field
//! doesn't use: a text field takes Ctrl+A and Delete even when they change nothing. The page sees
//! them first, and passes them on when they're the field's:
//!
//! - Ctrl+A selects the field's text while it has text that isn't all selected, and else every
//!   demo, so that a first press selects what was typed and the next the demos it found.
//! - Delete deletes the selected demos while there are some, unless the field would delete part
//!   of its text: a character after the caret, or a selection that isn't all of it, where the
//!   caret was put to edit the search. Not when it would delete all of it: it has all of its text
//!   selected whenever the focus comes back to it, as after every dialog, so Delete would clear
//!   the search rather than delete the demos the page shows as selected. Nor when it would delete
//!   nothing, as with the caret at the end, where typing the search left it. While no demos are
//!   selected, it's the field's.
//!
//! - Escape clears the selection while there is one. It comes to the page last instead, only if
//!   the widget with the focus has no use for it: the search's completions and an open menu close
//!   first.
//!
//! Ctrl+F, which puts the focus in the search field, does nothing in a text field, so it's always
//! the page's.

/// A key that a page and the widget with the focus both have a use for
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Ctrl+A: the field's text, or every demo
    SelectAll,
    /// Delete: in the field's text, or the selected demos
    Delete,
    /// Escape, once the widget with the focus has had it: clears the selection
    Deselect,
}

impl Key {
    /// Whether the page takes the key from the widget with the focus, which is `field` if that's
    /// a text field. `selecting` is whether the page has demos selected.
    #[must_use]
    pub fn goes_to_page(self, field: Option<TextField>, selecting: bool) -> bool {
        match self {
            Self::SelectAll => field.is_none_or(TextField::is_all_selected),
            Self::Delete => selecting && !field.is_some_and(TextField::deletes_part),
            Self::Deselect => selecting,
        }
    }
}

/// A text field as a key finds it, its positions counted in the toolkit's units: characters in
/// GTK, UTF-16 code units in WinUI. They're only compared with each other, so any unit does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextField {
    /// The length of its text
    pub len: usize,
    /// The ends of its selection, in either order: both are the caret where nothing is selected
    pub selection: (usize, usize),
}

impl TextField {
    /// Whether it has no text left to select: all of it is selected, or there's none. A position
    /// past the end of the text counts as the end.
    #[must_use]
    pub fn is_all_selected(self) -> bool {
        let (anchor, caret) = self.selection;

        anchor.min(caret).min(self.len) == 0 && anchor.max(caret) >= self.len
    }

    /// Whether Delete would delete part of its text: the character after the caret, or a
    /// selection that isn't all of it. Not all of it, nor nothing, as with the caret at the end.
    #[must_use]
    pub fn deletes_part(self) -> bool {
        let (anchor, caret) = self.selection;
        let (start, end) = (anchor.min(caret), anchor.max(caret).min(self.len));

        !self.is_all_selected() && (start < end || end < self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::{Key, TextField};

    /// A focused field with `len` characters, `anchor..caret` selected
    fn field(len: usize, anchor: usize, caret: usize) -> TextField {
        TextField {
            len,
            selection: (anchor, caret),
        }
    }

    #[test]
    fn test_select_all_selects_the_text_first() {
        for selecting in [false, true] {
            // A text field doesn't have the focus, or has nothing to select
            assert!(Key::SelectAll.goes_to_page(None, selecting));
            assert!(Key::SelectAll.goes_to_page(Some(field(0, 0, 0)), selecting));

            for caret in 0..=5 {
                assert!(
                    !Key::SelectAll.goes_to_page(Some(field(5, caret, caret)), selecting),
                    "{caret}"
                );
            }
            for (anchor, caret) in [(1, 5), (5, 1), (0, 4), (4, 0), (2, 3)] {
                assert!(
                    !Key::SelectAll.goes_to_page(Some(field(5, anchor, caret)), selecting),
                    "{anchor}..{caret}"
                );
            }

            // All of it selected, whichever way round: the demos are next
            assert!(Key::SelectAll.goes_to_page(Some(field(5, 0, 5)), selecting));
            assert!(Key::SelectAll.goes_to_page(Some(field(5, 5, 0)), selecting));
        }
    }

    #[test]
    fn test_delete_deletes_the_demos_while_some_are_selected() {
        // No text field, or one where Delete would delete all of its text, as it's all selected
        // each time it gets the focus back, or nothing
        let fields = [
            None,
            Some(field(0, 0, 0)),
            Some(field(5, 0, 5)),
            Some(field(5, 5, 0)),
            Some(field(5, 5, 5)),
            Some(field(5, 9, 9)),
        ];
        for field in fields {
            assert!(Key::Delete.goes_to_page(field, true), "{field:?}");
            assert!(!Key::Delete.goes_to_page(field, false), "{field:?}");
        }
    }

    #[test]
    fn test_delete_edits_the_text_where_the_caret_was_put() {
        // A character after the caret, or a selection that isn't all of the text
        let edits = [
            (0, 0),
            (2, 2),
            (4, 4),
            (1, 3),
            (3, 1),
            (0, 4),
            (2, 5),
            (2, 9),
        ];
        for (anchor, caret) in edits {
            let field = Some(field(5, anchor, caret));
            for selecting in [false, true] {
                assert!(
                    !Key::Delete.goes_to_page(field, selecting),
                    "{anchor}..{caret}"
                );
            }
        }
    }

    #[test]
    fn test_escape_deselects_while_some_are_selected() {
        for field in [None, Some(field(0, 0, 0)), Some(field(5, 1, 3))] {
            assert!(Key::Deselect.goes_to_page(field, true), "{field:?}");
            assert!(!Key::Deselect.goes_to_page(field, false), "{field:?}");
        }
    }

    #[test]
    fn test_positions_past_the_end_are_the_end() {
        assert!(Key::SelectAll.goes_to_page(Some(field(5, 0, 9)), false));
        assert!(Key::SelectAll.goes_to_page(Some(field(5, 9, 0)), false));
        assert!(!Key::SelectAll.goes_to_page(Some(field(5, 9, 9)), false));
        assert!(Key::SelectAll.goes_to_page(Some(field(0, 3, 7)), false));
    }
}
