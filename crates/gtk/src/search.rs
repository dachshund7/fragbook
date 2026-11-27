//! The library's search field: its terms and operators colored inside the entry, its errors
//! underlined and the field red while it has one, and a popover of completions that leaves the
//! focus in the entry
//!
//! The entry owns its text and caret. It reports both on every change, and is only set when a
//! completion is applied.
//!
//! The popover opens only when asked for, by Tab on a word begun or by Down, and Tab goes round
//! its completions, as `fragbook_app::completion` decides; it follows the typing once open. An
//! edit that leaves no word to complete at the caret, Escape and leaving the entry close it. A
//! completion is reported with the revision of the list it was chosen from.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use fragbook_app::{
    autocomplete::Suggestion,
    completion::{self, Action},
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

/// What the popover and its keys go by, as the last render and the entry's signals left it
#[derive(Default)]
struct Flags {
    /// Whether the popover was asked for since the entry got the focus or it was closed
    wanted: Cell<bool>,
    /// Whether the entry was typed in since it got the focus
    edited: Cell<bool>,
    /// Whether the entry was typed in since the last render
    edited_since_render: Cell<bool>,
    /// Whether a word to complete was begun at the caret, as of the last render
    begun: Cell<bool>,
    /// The revision of the suggestions shown
    revision: Cell<u64>,
}

pub struct Search {
    entry: gtk::Entry,
    popover: gtk::Popover,
    suggestion_list: gtk::ListBox,
    nothing_found: gtk::Label,
    focus: gtk::EventControllerFocus,
    flags: Rc<Flags>,
    /// What the text shows as syntax, and the spans of its errors
    shown: (Vec<Highlight>, Vec<Problem>),
    shown_suggestions: Rc<RefCell<Vec<Suggestion>>>,
}

impl Search {
    pub fn new(entry: &gtk::Entry, on_event: impl Fn(Event) + Clone + 'static) -> Self {
        let (content, scrolled, suggestion_list, nothing_found) = popover_content();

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

        let flags = Rc::new(Flags::default());
        let shown_suggestions = Rc::new(RefCell::new(Vec::new()));

        let report = {
            let on_event = on_event.clone();
            move |entry: &gtk::Entry| {
                let text = entry.text().to_string();
                let caret = usize::try_from(entry.position()).unwrap_or_default();
                let caret = text::char_to_byte(&text, caret);
                on_event(Event::Edited { text, caret });
            }
        };
        entry.connect_changed({
            let report = report.clone();
            let flags = Rc::clone(&flags);
            move |entry| {
                flags.edited.set(true);
                flags.edited_since_render.set(true);
                report(entry);
            }
        });
        entry.connect_notify_local(Some("cursor-position"), move |entry, _| report(entry));

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter({
            let flags = Rc::clone(&flags);
            move |_controller| flags.edited.set(false)
        });
        focus.connect_leave({
            let popover = popover.clone();
            let flags = Rc::clone(&flags);
            move |_controller| {
                flags.wanted.set(false);
                popover.popdown();
            }
        });
        entry.add_controller(focus.clone());

        entry.add_controller(keys(
            &popover,
            &scrolled,
            &suggestion_list,
            &flags,
            &shown_suggestions,
            on_event.clone(),
        ));

        suggestion_list.connect_row_activated({
            let flags = Rc::clone(&flags);
            move |_list, row| {
                if let Ok(index) = usize::try_from(row.index()) {
                    on_event(Event::Suggest {
                        revision: flags.revision.get(),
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
            flags,
            shown: (Vec::new(), Vec::new()),
            shown_suggestions,
        }
    }

    /// `begun` is whether a word to complete has been begun at the caret
    pub fn render(
        &mut self,
        highlights: &[Highlight],
        problems: &[Problem],
        suggestions: &[Suggestion],
        revision: u64,
        begun: bool,
    ) {
        self.flags.revision.set(revision);
        self.flags.begun.set(begun);
        if self.shown.0 != highlights || self.shown.1 != problems {
            self.entry.set_attributes(&attributes(highlights, problems));
            if problems.iter().any(Problem::is_error) {
                self.entry.add_css_class("error");
                self.entry.update_state(&[gtk::accessible::State::Invalid(
                    gtk::AccessibleInvalidState::True,
                )]);
            } else {
                self.entry.remove_css_class("error");
                self.entry.reset_state(gtk::AccessibleState::Invalid);
            }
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

        if self.flags.edited_since_render.take() && !completion::stays_open(begun) {
            self.flags.wanted.set(false);
        }
        if self.focus.contains_focus() && self.flags.wanted.get() {
            self.popover.popup();
        } else {
            self.popover.popdown();
        }
    }

    /// Sets the text and the caret, a byte offset, as a completion does
    pub fn set_text(&self, text: &str, caret: usize) {
        self.entry.set_text(text);
        self.entry
            .set_position(i32::try_from(text::byte_to_char(text, caret)).unwrap_or(-1));
    }
}

/// The entry's keys, which `completion::on_key` decides. Keys with Control, Alt or Super are the
/// entry's own, and so are those with Shift but for Shift+Tab.
fn keys(
    popover: &gtk::Popover,
    scrolled: &gtk::ScrolledWindow,
    suggestion_list: &gtk::ListBox,
    flags: &Rc<Flags>,
    shown_suggestions: &Rc<RefCell<Vec<Suggestion>>>,
    on_event: impl Fn(Event) + 'static,
) -> gtk::EventControllerKey {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let popover = popover.clone();
        let scrolled = scrolled.clone();
        let list = suggestion_list.clone();
        let flags = Rc::clone(flags);
        let shown_suggestions = Rc::clone(shown_suggestions);
        move |_controller, key, _code, modifiers| {
            if modifiers.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::META_MASK,
            ) {
                return glib::Propagation::Proceed;
            }
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            let key = match key {
                // Shift+Tab, which X and Wayland both give as ISO_Left_Tab
                gdk::Key::ISO_Left_Tab => completion::Key::BackTab,
                gdk::Key::Tab | gdk::Key::KP_Tab if shift => completion::Key::BackTab,
                _ if shift => return glib::Propagation::Proceed,
                gdk::Key::Up | gdk::Key::KP_Up => completion::Key::Up,
                gdk::Key::Down | gdk::Key::KP_Down => completion::Key::Down,
                gdk::Key::Tab | gdk::Key::KP_Tab => completion::Key::Tab,
                gdk::Key::Return | gdk::Key::KP_Enter => completion::Key::Return,
                gdk::Key::Escape => completion::Key::Escape,
                _ => return glib::Propagation::Proceed,
            };
            let choose = |index: usize| {
                if let Some(row) = i32::try_from(index)
                    .ok()
                    .and_then(|index| list.row_at_index(index))
                {
                    list.select_row(Some(&row));
                    show_row(&scrolled, &list, &row);
                }
            };
            let state = completion::State {
                open: popover.is_visible(),
                chosen: list
                    .selected_row()
                    .and_then(|row| usize::try_from(row.index()).ok()),
                count: shown_suggestions.borrow().len(),
                begun: flags.begun.get(),
                edited: flags.edited.get(),
            };
            match completion::on_key(key, state) {
                Action::PassOn => return glib::Propagation::Proceed,
                Action::Keep => {}
                Action::Open(chosen) => {
                    flags.wanted.set(true);
                    popover.popup();
                    if let Some(index) = chosen {
                        choose(index);
                    }
                }
                Action::Close => {
                    flags.wanted.set(false);
                    popover.popdown();
                }
                Action::Choose(index) => choose(index),
                Action::Apply(index) => on_event(Event::Suggest {
                    revision: flags.revision.get(),
                    index,
                }),
            }
            glib::Propagation::Stop
        }
    });

    keys
}

/// Scrolls `scrolled` as little as shows `row` of `list`, the list it scrolls, whole: a list box
/// doesn't scroll to the row it selects
fn show_row(scrolled: &gtk::ScrolledWindow, list: &gtk::ListBox, row: &gtk::ListBoxRow) {
    let Some(bounds) = row.compute_bounds(list) else {
        return;
    };
    let adjustment = scrolled.vadjustment();
    let top = f64::from(bounds.y());
    let bottom = f64::from(bounds.y() + bounds.height());
    if top < adjustment.value() {
        adjustment.set_value(top);
    } else if bottom > adjustment.value() + adjustment.page_size() {
        adjustment.set_value(bottom - adjustment.page_size());
    }
}

/// The popover's content: the list of completions, "Nothing found" for none, and a button for
/// the help on the syntax
fn popover_content() -> (gtk::Box, gtk::ScrolledWindow, gtk::ListBox, gtk::Label) {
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
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&suggestion_list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(300)
        .min_content_width(300)
        .build();
    content.append(&scrolled);
    content.append(&nothing_found);
    content.append(&footer);

    (content, scrolled, suggestion_list, nothing_found)
}

/// Terms on a tint of the accent color, operators in another color, and errors underlined.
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
