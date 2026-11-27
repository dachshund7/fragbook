//! The library's map and player pickers beside its search field: a button whose popover has a
//! search over what the library knows, and a list of it, whose rows pick a term of the search's
//! text (see `fragbook_app::picker`)
//!
//! Return in the popover's search picks the first offer of what's typed there, but doesn't take
//! it out if it's picked already, as picking it again does, and does nothing with nothing typed,
//! where the first offer is only the first of the list; Escape closes the popover, which the search would keep, as
//! it takes Escape to stop searching. A pick closes the popover and gives the search field the
//! focus back with its caret at the end, without selecting its text, as giving it the focus does,
//! which the next key would replace. Only an open popover lists what it offers, which a long list
//! of players makes for each render.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use fragbook_app::{
    picker::{Offer, Picker},
    screens::library::{Library, Msg},
};
use gtk::pango;

/// The icon of each picker's button
const fn icon(picker: Picker) -> &'static str {
    match picker {
        Picker::Map => "mark-location-symbolic",
        Picker::Player => "system-users-symbolic",
    }
}

/// The term each row of the list picks, Any's `None`, and whether the search has it
type Rows = Rc<RefCell<Vec<(Option<String>, bool)>>>;

pub struct PickerButton {
    picker: Picker,
    button: gtk::MenuButton,
    popover: gtk::Popover,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    terms: Rows,
    /// What the list shows: the offers, and whether the search picks, which Any is shown for
    shown: Option<(Vec<Offer>, bool)>,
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
        search.connect_stop_search({
            let popover = popover.downgrade();
            move |_search| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }
        });

        let terms: Rows = Rc::default();
        // Picks the row at an index, or only closes the popover with `again` off where the search
        // has its term already
        let pick = {
            let send = Rc::clone(send);
            let popover = popover.downgrade();
            let entry = entry.downgrade();
            let terms = Rc::clone(&terms);
            move |index: usize, again: bool| {
                let Some((term, has_it)) = terms.borrow().get(index).cloned() else {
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
        search.connect_activate({
            let terms = Rc::clone(&terms);
            move |search| {
                if search.text().trim().is_empty() {
                    return;
                }
                // The first offer, after Any
                let first = terms.borrow().iter().position(|(term, _)| term.is_some());
                if let Some(index) = first {
                    pick(index, false);
                }
            }
        });

        Self {
            picker,
            button,
            popover,
            search,
            list,
            terms,
            shown: None,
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
            return;
        }

        let shown = (library.offers(self.picker), picking);
        if self.shown.as_ref() == Some(&shown) {
            return;
        }
        self.list.remove_all();
        let mut terms = Vec::new();
        let (offers, picking) = &shown;
        if *picking {
            self.list.append(&row(self.picker.any(), false));
            terms.push((None, false));
        }
        for offer in offers {
            self.list.append(&row(&offer.label, offer.picked));
            terms.push((Some(offer.term.clone()), offer.picked));
        }
        if offers.is_empty() {
            let label = gtk::Label::builder()
                .label(if library.picker_text(self.picker).is_empty() {
                    "None known yet"
                } else {
                    "Nothing found"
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
        *self.terms.borrow_mut() = terms;
        self.shown = Some(shown);
    }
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
    let content = gtk::Box::builder().spacing(6).build();
    content.append(&check);
    content.append(&label);
    gtk::ListBoxRow::builder().child(&content).build()
}
