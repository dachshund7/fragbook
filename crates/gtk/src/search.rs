//! The library's search field: its terms and operators coloured inside the entry, its errors
//! underlined, and a popover of completions that leaves the focus in the entry
//!
//! The entry owns its text and caret. It reports both on every change, and is only set when a
//! completion is applied.
//!
//! The popover opens when the user asks for it: an edit, a click in the entry, or the Down
//! arrow. Focus alone doesn't open it, since the entry has the focus whenever the window opens
//! or comes back, and the popover would cover the list. Escape and leaving the entry close it.
//!
//! Nothing is highlighted in the popover until an arrow key moves there, so Return and Tab do
//! what they always do until then. A completion is reported with the revision of the list it
//! was chosen from.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use fragbook_app::{
    autocomplete::Suggestion,
    query::{Highlight, HighlightKind, Problem},
    text,
};
use gtk::{gdk, glib, pango, prelude::*};

/// What the field tells its page
pub enum Event {
    Edited {
        text: String,
        caret: usize,
    },
    /// The suggestion at `index` of the suggestions of `revision`
    Suggest {
        revision: u64,
        index: usize,
    },
}

pub struct Search {
    entry: gtk::Entry,
    popover: gtk::Popover,
    suggestion_list: gtk::ListBox,
    nothing_found: gtk::Label,
    focus: gtk::EventControllerFocus,
    /// Whether the user asked for the popover since the entry got the focus or Escape closed it
    wanted: Rc<Cell<bool>>,
    /// What the text shows as syntax, and the spans of its errors
    shown: (Vec<Highlight>, Vec<Problem>),
    shown_suggestions: Rc<RefCell<Vec<Suggestion>>>,
    /// The revision of the suggestions shown
    revision: Rc<Cell<u64>>,
}

impl Search {
    pub fn new(entry: &gtk::Entry, on_event: impl Fn(Event) + Clone + 'static) -> Self {
        let (content, suggestion_list, nothing_found) = popover_content();

        // Not focusable and without autohide, so that typing goes on in the entry
        let popover = gtk::Popover::builder()
            .child(&content)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .position(gtk::PositionType::Bottom)
            .halign(gtk::Align::Start)
            .build();
        popover.set_parent(entry);
        entry.connect_destroy({
            let popover = popover.clone();
            move |_entry| popover.unparent()
        });

        let wanted = Rc::new(Cell::new(false));
        let shown_suggestions = Rc::new(RefCell::new(Vec::new()));
        let revision = Rc::new(Cell::new(0));

        let report = {
            let on_event = on_event.clone();
            move |entry: &gtk::Entry| {
                let text = entry.text().to_string();
                let caret = usize::try_from(entry.position()).unwrap_or_default();
                let caret = text::char_to_byte(&text, caret);
                on_event(Event::Edited { text, caret });
            }
        };
        // The render that follows the report opens the popover. A caret that moves alone, as
        // when the focus comes back and the text is selected, doesn't ask for it.
        entry.connect_changed({
            let report = report.clone();
            let wanted = Rc::clone(&wanted);
            move |entry| {
                wanted.set(true);
                report(entry);
            }
        });
        entry.connect_notify_local(Some("cursor-position"), move |entry, _| report(entry));

        // In the capture phase, as the entry's text claims the clicks it gets. A click that
        // doesn't move the caret reports nothing, so it opens the popover itself.
        let click = gtk::GestureClick::builder()
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        click.connect_pressed({
            let popover = popover.clone();
            let wanted = Rc::clone(&wanted);
            move |_gesture, _presses, _x, _y| {
                wanted.set(true);
                popover.popup();
            }
        });
        entry.add_controller(click);

        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave({
            let popover = popover.clone();
            let wanted = Rc::clone(&wanted);
            move |_controller| {
                wanted.set(false);
                popover.popdown();
            }
        });
        entry.add_controller(focus.clone());

        entry.add_controller(keys(
            &popover,
            &suggestion_list,
            &wanted,
            &revision,
            on_event.clone(),
        ));

        suggestion_list.connect_row_activated({
            let revision = Rc::clone(&revision);
            move |_list, row| {
                if let Ok(index) = usize::try_from(row.index()) {
                    on_event(Event::Suggest {
                        revision: revision.get(),
                        index,
                    });
                }
            }
        });

        Self {
            entry: entry.clone(),
            focus,
            popover,
            suggestion_list,
            nothing_found,
            wanted,
            shown: (Vec::new(), Vec::new()),
            shown_suggestions,
            revision,
        }
    }

    pub fn render(
        &mut self,
        highlights: &[Highlight],
        problems: &[Problem],
        suggestions: &[Suggestion],
        revision: u64,
    ) {
        self.revision.set(revision);
        if self.shown.0 != highlights || self.shown.1 != problems {
            self.entry.set_attributes(&attributes(highlights, problems));
            self.shown = (highlights.to_vec(), problems.to_vec());
        }

        if *self.shown_suggestions.borrow() != suggestions {
            self.suggestion_list.remove_all();
            for suggestion in suggestions {
                let label = gtk::Label::builder()
                    .label(&suggestion.label)
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .build();
                self.suggestion_list.append(&label);
            }
            self.suggestion_list.unselect_all();
            self.nothing_found.set_visible(suggestions.is_empty());
            *self.shown_suggestions.borrow_mut() = suggestions.to_vec();
        }

        if self.focus.contains_focus() && self.wanted.get() {
            self.popover.popup();
        }
    }

    /// Sets the text and the caret, a byte offset, as a completion does
    pub fn set_text(&self, text: &str, caret: usize) {
        self.entry.set_text(text);
        self.entry
            .set_position(i32::try_from(text::byte_to_char(text, caret)).unwrap_or(-1));
    }
}

/// The entry's keys: Down opens the popover, and while it's open the arrows move through the
/// suggestions, Return and Tab apply the one they chose, and Escape closes it. Arrows with Shift,
/// Control, Alt or Super are the entry's own.
fn keys(
    popover: &gtk::Popover,
    suggestion_list: &gtk::ListBox,
    wanted: &Rc<Cell<bool>>,
    revision: &Rc<Cell<u64>>,
    on_event: impl Fn(Event) + 'static,
) -> gtk::EventControllerKey {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let popover = popover.clone();
        let list = suggestion_list.clone();
        let wanted = Rc::clone(wanted);
        let revision = Rc::clone(revision);
        move |_controller, key, _code, modifiers| {
            let bare = !modifiers.intersects(
                gdk::ModifierType::SHIFT_MASK
                    | gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::META_MASK,
            );
            if !popover.is_visible() {
                if key != gdk::Key::Down || !bare {
                    return glib::Propagation::Proceed;
                }
                wanted.set(true);
                popover.popup();
                return glib::Propagation::Stop;
            }
            let selected = list.selected_row().map(|row| row.index());
            match key {
                gdk::Key::Down | gdk::Key::Up if bare => {
                    let step = if key == gdk::Key::Down { 1 } else { -1 };
                    let next = selected.map_or(0, |index| index + step);
                    if let Some(row) = list.row_at_index(next) {
                        list.select_row(Some(&row));
                    }
                }
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::Tab => {
                    // Only once an arrow key chose a suggestion
                    let Some(index) = selected.and_then(|index| usize::try_from(index).ok()) else {
                        return glib::Propagation::Proceed;
                    };
                    on_event(Event::Suggest {
                        revision: revision.get(),
                        index,
                    });
                }
                gdk::Key::Escape => {
                    wanted.set(false);
                    popover.popdown();
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    });

    keys
}

/// The popover's content: the list of completions, "Nothing found" for none, and a button for
/// the help on the syntax
fn popover_content() -> (gtk::Box, gtk::ListBox, gtk::Label) {
    let suggestion_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["navigation-sidebar"])
        .build();
    let nothing_found = gtk::Label::builder()
        .label("Nothing found")
        .css_classes(["dim-label"])
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let footer = gtk::Box::builder()
        .spacing(4)
        .margin_start(6)
        .margin_end(6)
        .build();
    footer.append(
        &gtk::Label::builder()
            .label("Fields, OR, - and parentheses work too")
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    footer.append(
        &gtk::Button::builder()
            .label("Search Syntax")
            .action_name("win.search-syntax")
            .can_focus(false)
            .css_classes(["flat", "caption"])
            .build(),
    );
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    content.append(
        &gtk::ScrolledWindow::builder()
            .child(&suggestion_list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(300)
            .min_content_width(300)
            .build(),
    );
    content.append(&nothing_found);
    content.append(&footer);

    (content, suggestion_list, nothing_found)
}

/// Terms on a tint of the accent colour, operators in another colour, and errors underlined.
/// None changes the width of a glyph, so the caret stays where it's drawn.
fn attributes(highlights: &[Highlight], problems: &[Problem]) -> pango::AttrList {
    let attributes = pango::AttrList::new();
    let insert = |mut attribute: pango::Attribute, range: &std::ops::Range<usize>| {
        attribute.set_start_index(u32::try_from(range.start).unwrap_or(u32::MAX));
        attribute.set_end_index(u32::try_from(range.end).unwrap_or(u32::MAX));
        attributes.insert(attribute);
    };

    for highlight in highlights {
        match highlight.kind {
            HighlightKind::Term => {
                // libadwaita's blue accent, translucent on light and dark alike
                insert(
                    pango::AttrColor::new_background(0x3535, 0x8484, 0xe4e4).upcast(),
                    &highlight.range,
                );
                insert(
                    pango::AttrInt::new_background_alpha(0x5000).upcast(),
                    &highlight.range,
                );
            }
            // A purple that reads on light and dark
            HighlightKind::Operator => insert(
                pango::AttrColor::new_foreground(0xc0c0, 0x6161, 0xcbcb).upcast(),
                &highlight.range,
            ),
        }
    }
    for problem in problems.iter().filter(|problem| problem.is_error()) {
        insert(
            pango::AttrInt::new_underline(pango::Underline::Error).upcast(),
            &problem.span,
        );
        insert(
            pango::AttrColor::new_underline_color(0xe0e0, 0x1b1b, 0x2424).upcast(),
            &problem.span,
        );
    }

    attributes
}
