//! The library's map and player pickers beside its search field: a button whose popover has a
//! search over what the library knows, and a list of it, whose rows pick a term of the search's
//! text (see `fragbook_app::picker`)
//!
//! Return in the popover's search picks the first offer of what's typed there, but doesn't take
//! it out if it's picked already, as picking it again does, and does nothing with nothing typed,
//! where the first offer is only the first of the list. Where the list is of what was typed before,
//! as the key that changed it and Return can come before the render, it waits for the render that
//! lists what's typed now. Escape closes the popover, which the search would keep, as it takes
//! Escape to stop searching. A pick closes the popover and gives the search field the focus back
//! with its caret at the end, without selecting its text, as giving it the focus does, which the
//! next key would replace. Only an open popover lists what it offers, and only once what they're
//! made from has changed (`Library::offers_revision`), as a long list of players makes them slowly
//! and renders come for much else, as progress.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use fragbook_app::{
    picker::{Offer, Picker},
    screens::library::{Library, Msg},
};
use gtk::pango;

/// Has Escape close `popover`, which its search would otherwise keep open, as the search takes
/// Escape to stop searching
pub fn close_on_stop_search(search: &gtk::SearchEntry, popover: &gtk::Popover) {
    search.connect_stop_search({
        let popover = popover.downgrade();
        move |_search| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        }
    });
}

/// The icon of each picker's button
const fn icon(picker: Picker) -> &'static str {
    match picker {
        Picker::Map => "mark-location-symbolic",
        Picker::Player => "system-users-symbolic",
    }
}

/// What the list shows: the text of the popover's search it's of, and the term each row picks,
/// Any's `None`, with whether the search has it
#[derive(Default)]
struct Rows {
    text: String,
    terms: Vec<(Option<String>, bool)>,
}

/// What the list was made from: the offers, whether the search picks, which Any is shown for, and
/// whether anything is typed, which says why there are no offers
#[derive(PartialEq)]
struct Shown {
    offers: Vec<Offer>,
    picking: bool,
    typed: bool,
}

pub struct PickerButton {
    picker: Picker,
    button: gtk::MenuButton,
    popover: gtk::Popover,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    rows: Rc<RefCell<Rows>>,
    shown: Option<Shown>,
    /// The `Library::offers_revision` the list was made at
    listed: Option<u64>,
    /// What Return does, if the list is of what's typed, and whether it was
    pick_first: Rc<dyn Fn() -> bool>,
    /// Whether Return came while the list was of what was typed before
    return_pending: Rc<Cell<bool>>,
}

impl PickerButton {
    /// The button of `picker`, whose picks give the focus back to `entry`
    pub fn new(picker: Picker, entry: &gtk::Entry, send: &Rc<dyn Fn(Msg)>) -> Self {
        let search = gtk::SearchEntry::builder()
            .placeholder_text(format!("Search {}", picker.name().to_lowercase()))
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .width_request(280)
            .build();
        content.append(&search);
        content.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_width(true)
                .propagate_natural_height(true)
                .max_content_height(360)
                .build(),
        );
        let popover = gtk::Popover::builder().child(&content).build();
        let button = gtk::MenuButton::builder()
            .icon_name(icon(picker))
            .tooltip_text(picker.name())
            .popover(&popover)
            .build();

        // Every change, not `search-changed`, which comes late enough for a render to undo
        search.connect_changed({
            let send = Rc::clone(send);
            move |search| send(Msg::PickerSearch(picker, search.text().into()))
        });
        // A render, which lists the offers now that they show
        // Weak, as the popover holds the search, and the search the handlers
        popover.connect_show({
            let send = Rc::clone(send);
            let search = search.downgrade();
            move |_popover| {
                if let Some(search) = search.upgrade() {
                    send(Msg::PickerSearch(picker, search.text().into()));
                }
            }
        });
        close_on_stop_search(&search, &popover);

        let rows: Rc<RefCell<Rows>> = Rc::default();
        // Picks the row at an index, or only closes the popover with `again` off where the search
        // has its term already
        let pick = {
            let send = Rc::clone(send);
            let popover = popover.downgrade();
            let entry = entry.downgrade();
            let rows = Rc::clone(&rows);
            move |index: usize, again: bool| {
                let Some((term, has_it)) = rows.borrow().terms.get(index).cloned() else {
                    return;
                };
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                if again || !has_it {
                    send(Msg::Pick(picker, term));
                }
                if let Some(entry) = entry.upgrade() {
                    entry.grab_focus_without_selecting();
                }
            }
        };
        list.connect_row_activated({
            let pick = pick.clone();
            move |_list, row| {
                if let Ok(index) = usize::try_from(row.index()) {
                    pick(index, true);
                }
            }
        });
        let pick_first = pick_first(&search, &rows, pick);
        let return_pending = Rc::new(Cell::new(false));
        search.connect_activate({
            let pick_first = Rc::clone(&pick_first);
            let return_pending = Rc::clone(&return_pending);
            move |_search| return_pending.set(!pick_first())
        });

        Self {
            picker,
            button,
            popover,
            search,
            list,
            rows,
            shown: None,
            listed: None,
            pick_first,
            return_pending,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.button.upcast_ref()
    }

    pub fn render(&mut self, library: &Library) {
        let picking = library.is_picking(self.picker);
        if self.button.has_css_class("filtering") != picking {
            if picking {
                self.button.add_css_class("filtering");
            } else {
                self.button.remove_css_class("filtering");
            }
        }
        if self.search.text() != library.picker_text(self.picker) {
            self.search.set_text(library.picker_text(self.picker));
        }
        if !self.popover.is_visible() {
            self.return_pending.set(false);
            return;
        }

        self.list_offers(library, picking);
        library
            .picker_text(self.picker)
            .clone_into(&mut self.rows.borrow_mut().text);
        if self.return_pending.take() {
            // Only once: what's typed now may have changed again since
            (self.pick_first)();
        }
    }

    /// Lists what `picker` offers, where it's changed
    fn list_offers(&mut self, library: &Library, picking: bool) {
        // Of the texts and the known values, which `picking` follows too
        let revision = library.offers_revision();
        if self.listed.replace(revision) == Some(revision) {
            return;
        }
        let shown = Shown {
            offers: library.offers(self.picker),
            picking,
            typed: !library.picker_text(self.picker).is_empty(),
        };
        if self.shown.as_ref() == Some(&shown) {
            return;
        }
        self.list.remove_all();
        let mut terms = Vec::new();
        if shown.picking {
            self.list.append(&row(self.picker.any(), false));
            terms.push((None, false));
        }
        for offer in &shown.offers {
            self.list.append(&row(&offer.label, offer.picked));
            terms.push((Some(offer.term.clone()), offer.picked));
        }
        if shown.offers.is_empty() {
            let label = gtk::Label::builder()
                .label(if shown.typed {
                    "Nothing found"
                } else {
                    "None known yet"
                })
                .css_classes(["dim-label"])
                .margin_top(12)
                .margin_bottom(12)
                .build();
            self.list.append(
                &gtk::ListBoxRow::builder()
                    .child(&label)
                    .activatable(false)
                    .selectable(false)
                    .build(),
            );
        }
        self.rows.borrow_mut().terms = terms;
        self.shown = Some(shown);
    }
}

/// What Return in `search` does with `pick`, which picks the row at an index, and whether it
/// could: not where the list is of what was typed before
fn pick_first(
    search: &gtk::SearchEntry,
    rows: &Rc<RefCell<Rows>>,
    pick: impl Fn(usize, bool) + 'static,
) -> Rc<dyn Fn() -> bool> {
    let search = search.downgrade();
    let rows = Rc::clone(rows);
    Rc::new(move || {
        let Some(search) = search.upgrade() else {
            return true;
        };
        let text = search.text();
        if rows.borrow().text != text {
            return false;
        }
        if text.trim().is_empty() {
            return true;
        }
        // The first offer, after Any
        let first = rows
            .borrow()
            .terms
            .iter()
            .position(|(term, _)| term.is_some());
        if let Some(index) = first {
            pick(index, false);
        }
        true
    })
}

/// A row of the list, with a check mark where its term is picked
fn row(label: &str, picked: bool) -> gtk::ListBoxRow {
    let check = gtk::Image::from_icon_name("object-select-symbolic");
    check.set_opacity(if picked { 1.0 } else { 0.0 });
    let label = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .hexpand(true)
        .build();
    // With the row's padding, clear of the scrollbar, which shows over the row's end
    let content = gtk::Box::builder().spacing(6).margin_end(6).build();
    content.append(&check);
    content.append(&label);
    gtk::ListBoxRow::builder().child(&content).build()
}
