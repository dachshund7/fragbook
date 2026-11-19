//! The demo list's search field: its filters coloured inside the entry, and a popover of
//! completions that leaves the focus in the entry
//!
//! The entry owns its text and caret. It reports both on every change, and is only set when a
//! completion is applied.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use fragbook_app::{
    autocomplete::Suggestion,
    query::{Token, TokenKind},
    text,
};
use gtk::{gdk, glib, pango, prelude::*};

const SYNTAX_URL: &str = "https://github.com/DemomanApp/DemoMan/wiki/Filtering";

/// What the field tells its page
pub enum Event {
    Edited { text: String, caret: usize },
    Suggest(usize),
}

pub struct Search {
    entry: gtk::Entry,
    popover: gtk::Popover,
    suggestion_list: gtk::ListBox,
    nothing_found: gtk::Label,
    focus: gtk::EventControllerFocus,
    /// Hidden with Escape until the next edit
    dismissed: Rc<Cell<bool>>,
    shown_tokens: Vec<Token>,
    shown_suggestions: Rc<RefCell<Vec<Suggestion>>>,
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

        let dismissed = Rc::new(Cell::new(false));
        let shown_suggestions = Rc::new(RefCell::new(Vec::new()));

        let report = {
            let on_event = on_event.clone();
            let dismissed = Rc::clone(&dismissed);
            move |entry: &gtk::Entry| {
                let text = entry.text().to_string();
                let caret = usize::try_from(entry.position()).unwrap_or_default();
                let caret = text::char_to_byte(&text, caret);
                dismissed.set(false);
                on_event(Event::Edited { text, caret });
            }
        };
        entry.connect_changed(report.clone());
        entry.connect_notify_local(Some("cursor-position"), move |entry, _| report(entry));

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter({
            let popover = popover.clone();
            let dismissed = Rc::clone(&dismissed);
            move |_controller| {
                if !dismissed.get() {
                    popover.popup();
                }
            }
        });
        focus.connect_leave({
            let popover = popover.clone();
            move |_controller| popover.popdown()
        });
        entry.add_controller(focus.clone());

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let popover = popover.clone();
            let list = suggestion_list.clone();
            let dismissed = Rc::clone(&dismissed);
            let on_event = on_event.clone();
            move |_controller, key, _code, _modifiers| {
                if !popover.is_visible() {
                    return glib::Propagation::Proceed;
                }
                let selected = list.selected_row().map(|row| row.index());
                match key {
                    gdk::Key::Down | gdk::Key::Up => {
                        let step = if key == gdk::Key::Down { 1 } else { -1 };
                        let next = selected.map_or(0, |index| index + step);
                        if let Some(row) = list.row_at_index(next) {
                            list.select_row(Some(&row));
                        }
                    }
                    gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::Tab => {
                        let Some(index) = selected.and_then(|index| usize::try_from(index).ok())
                        else {
                            return glib::Propagation::Proceed;
                        };
                        on_event(Event::Suggest(index));
                    }
                    gdk::Key::Escape => {
                        dismissed.set(true);
                        popover.popdown();
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        });
        entry.add_controller(keys);

        suggestion_list.connect_row_activated(move |_list, row| {
            if let Ok(index) = usize::try_from(row.index()) {
                on_event(Event::Suggest(index));
            }
        });

        Self {
            entry: entry.clone(),
            focus,
            popover,
            suggestion_list,
            nothing_found,
            dismissed,
            shown_tokens: Vec::new(),
            shown_suggestions,
        }
    }

    pub fn render(&mut self, tokens: &[Token], suggestions: &[Suggestion]) {
        if self.shown_tokens != tokens {
            self.entry.set_attributes(&attributes(tokens));
            self.shown_tokens = tokens.to_vec();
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
            if let Some(row) = self.suggestion_list.row_at_index(0) {
                self.suggestion_list.select_row(Some(&row));
            }
            self.nothing_found.set_visible(suggestions.is_empty());
            *self.shown_suggestions.borrow_mut() = suggestions.to_vec();
        }

        if self.focus.contains_focus() && !self.dismissed.get() {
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

/// The popover's content: the list of completions, "Nothing found" for none, and a link to the
/// syntax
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
            .label("Supports special search syntax")
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    footer.append(
        &gtk::LinkButton::builder()
            .uri(SYNTAX_URL)
            .label("Learn more")
            .can_focus(false)
            .css_classes(["caption"])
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

/// Filters on a tint of the accent colour, and unknown keys underlined as errors. Neither
/// changes the width of a glyph, so the caret stays where it's drawn.
fn attributes(tokens: &[Token]) -> pango::AttrList {
    let attributes = pango::AttrList::new();
    let range = |mut attribute: pango::Attribute, token: &Token| {
        attribute.set_start_index(u32::try_from(token.range.start).unwrap_or(u32::MAX));
        attribute.set_end_index(u32::try_from(token.range.end).unwrap_or(u32::MAX));
        attribute
    };

    for token in tokens {
        match token.kind {
            TokenKind::Filter { .. } => {
                // libadwaita's blue accent, translucent on light and dark alike
                attributes.insert(range(
                    pango::AttrColor::new_background(0x3535, 0x8484, 0xe4e4).upcast(),
                    token,
                ));
                attributes.insert(range(
                    pango::AttrInt::new_background_alpha(0x5000).upcast(),
                    token,
                ));
            }
            TokenKind::InvalidFilter { .. } => {
                attributes.insert(range(
                    pango::AttrInt::new_underline(pango::Underline::Error).upcast(),
                    token,
                ));
                attributes.insert(range(
                    pango::AttrColor::new_underline_color(0xe0e0, 0x1b1b, 0x2424).upcast(),
                    token,
                ));
            }
            TokenKind::Text(_) => {}
        }
    }

    attributes
}
