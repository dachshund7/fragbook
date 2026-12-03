//! The details page's timeline: its search, the categories to show and the players picked, the
//! toggle of what the library's search found, and the highlights that pass them
//!
//! The players' menu lists them by team, as `fragbook_app::timeline::player_choices` has them,
//! with All Players above, which is ticked while no one is picked and takes every pick out. Past
//! a 6v6's players it has a search, whose Return picks the first player it finds and closes the
//! menu, and which a closed menu forgets.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use adw::{prelude::*, subclass::prelude::*};
use fragbook_app::{
    TriState, format,
    screens::details::{Details, Msg},
    timeline::{self, Category, PlayerChoice, TimelineFilter},
};
use fragbook_core::demo::analyzer::{GameSummary, HighlightEvent, Team, UserId};
use gtk::{gio, glib, pango};

use crate::{
    images::Images,
    pickers::close_on_stop_search,
    rendering::{Rendering, set_css_class, set_tooltip, set_tooltip_on_demand},
    segments,
};

/// The most players the menu lists without a search: a 6v6's, which show without scrolling
const PLAYERS_WITHOUT_SEARCH: usize = 12;

/// How wide the categories button's label is in a wide page, in the font's average characters,
/// which are wider than most letters: room for "All Categories", the longest it says
const CATEGORIES_LABEL_CHARS: i32 = 13;

mod imp {
    use std::cell::Cell;

    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/timeline.ui")]
    pub struct TimelineTab {
        #[template_child]
        pub search_row: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub search: gtk::TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub categories_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub categories_label: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub popover_filters: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub players_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub players_label: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub players_popover: gtk::TemplateChild<gtk::Popover>,
        #[template_child]
        pub players_search: gtk::TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub all_players: gtk::TemplateChild<gtk::CheckButton>,
        #[template_child]
        pub players_list: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub players_none: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub found_toggle: gtk::TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub list_stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub empty_page: gtk::TemplateChild<adw::StatusPage>,
        #[template_child]
        pub reset: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub list: gtk::TemplateChild<gtk::ListView>,
        /// Whether the page is narrow, which puts the search's toggle in the Show popover
        pub narrow: Cell<bool>,
        /// What the categories button says: how many categories show, and whether only what the
        /// search found does, which a narrow page has no toggle in the row for
        pub shown: Cell<Option<(usize, bool)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TimelineTab {
        const NAME: &'static str = "FragbookTimelineTab";
        type Type = super::TimelineTab;
        type ParentType = gtk::Box;

        fn class_init(class: &mut Self::Class) {
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TimelineTab {}
    impl WidgetImpl for TimelineTab {}
    impl BoxImpl for TimelineTab {}
}

glib::wrapper! {
    pub struct TimelineTab(ObjectSubclass<imp::TimelineTab>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl TimelineTab {
    /// Puts the toggle of what the search found in the Show button's popover, above the
    /// categories, for a narrow page, whose row has no room for it; or back at the row's end
    pub fn set_narrow(&self, narrow: bool) {
        let imp = self.imp();
        if imp.narrow.replace(narrow) == narrow {
            return;
        }
        let found = &*imp.found_toggle;
        if narrow {
            imp.search_row.remove(found);
            imp.popover_filters.prepend(found);
        } else {
            imp.popover_filters.remove(found);
            imp.search_row.append(found);
        }
        self.label_categories();
    }

    /// Puts the focus in the search with its text selected, as the library's search takes it, if
    /// the tab shows, and says whether it did. A search entry takes the focus without selecting,
    /// unlike the library's plain entry.
    pub fn focus_search(&self) -> bool {
        let search = &self.imp().search;
        let focused = self.is_mapped() && search.grab_focus();
        if focused {
            search.select_region(0, -1);
        }
        focused
    }

    /// Says on the categories button how many show, but on a narrow page, which has room for
    /// little more than Show, and says Matches there while only what the search found shows.
    /// The button is filled while its menu leaves highlights out, as the library's pickers are.
    fn label_categories(&self) {
        let imp = self.imp();
        let Some((shown, found_only)) = imp.shown.get() else {
            return;
        };
        let narrow = imp.narrow.get();
        let label = if narrow {
            (if found_only { "Matches" } else { "Show" }).to_owned()
        } else if shown == Category::ALL.len() {
            "All Categories".to_owned()
        } else {
            format::count(shown, "Category", "Categories")
        };
        if imp.categories_label.label() != label {
            imp.categories_label.set_label(&label);
        }
        // As wide whatever it says in a wide page. A narrow one has no room to spare for that,
        // and its label changes only with the search's toggle.
        let width = if narrow { -1 } else { CATEGORIES_LABEL_CHARS };
        if imp.categories_label.width_chars() != width {
            imp.categories_label.set_width_chars(width);
            imp.categories_label.set_max_width_chars(width);
        }
        set_css_class(
            &*imp.categories_button,
            "filtering",
            shown != Category::ALL.len() || (narrow && found_only),
        );
    }
}

/// A team's players in the menu, under its heading
struct PlayerGroup {
    heading: gtk::Label,
    players: Vec<PlayerRow>,
}

/// A player in the menu
struct PlayerRow {
    user_id: UserId,
    name: String,
    check: gtk::CheckButton,
}

/// The tab and what it shows
pub struct Timeline {
    tab: TimelineTab,
    /// The highlights' indices, as `u32` items
    store: gio::ListStore,
    /// The parse whose highlights the rows show, read when a row is bound
    summary: Rc<RefCell<Option<Arc<GameSummary>>>>,
    /// The indices of the highlights to mark as the search's finds, in order, read when a row is
    /// bound
    marked: Rc<RefCell<Vec<usize>>>,
    /// The number of highlights the search found, which the toggle shows
    shown_found: Option<usize>,
    shown_revision: Option<u64>,
    all: gtk::CheckButton,
    categories: Vec<(Category, gtk::CheckButton)>,
    /// The players offered, by team, which the menu's search reads too
    players: Rc<RefCell<Vec<PlayerGroup>>>,
    images: Rc<Images>,
    shown_filter: Option<TimelineFilter>,
    /// The scroll that waits for the list to lay out its last splice, which the next cancels
    scroll: Option<gtk::TickCallbackId>,
    /// Set while rendering, so that the check buttons' own signals don't come back as clicks
    rendering: Rendering,
}

impl Timeline {
    pub fn new(send: &Rc<dyn Fn(Msg)>, images: &Rc<Images>) -> Self {
        let tab: TimelineTab = glib::Object::new();
        let imp = tab.imp();
        let rendering = Rendering::default();

        let all = gtk::CheckButton::with_label("All");
        all.connect_toggled({
            let send = Rc::clone(send);
            let rendering = rendering.clone();
            move |_check| {
                if !rendering.is_on() {
                    send(Msg::AllCategories);
                }
            }
        });
        imp.popover_filters.append(&all);
        let categories: Vec<(Category, gtk::CheckButton)> = Category::ALL
            .into_iter()
            .map(|category| {
                let check = gtk::CheckButton::with_label(category.label());
                check.connect_toggled({
                    let send = Rc::clone(send);
                    let rendering = rendering.clone();
                    move |check| {
                        if !rendering.is_on() {
                            send(Msg::Category(category, check.is_active()));
                        }
                    }
                });
                imp.popover_filters.append(&check);
                (category, check)
            })
            .collect();

        imp.all_players.connect_toggled({
            let send = Rc::clone(send);
            let rendering = rendering.clone();
            move |check| {
                if rendering.is_on() {
                    return;
                }
                if check.is_active() {
                    send(Msg::AllPlayers);
                } else {
                    // Everyone shows already, which a click leaves as it is: only a pick takes
                    // the tick out, and no render comes for a filter that didn't change
                    rendering.during(|| check.set_active(true));
                }
            }
        });
        let players: Rc<RefCell<Vec<PlayerGroup>>> = Rc::default();
        connect_players_search(imp, &players);

        // Every change, not `search-changed`, which comes late enough for a render to undo
        imp.search.connect_changed({
            let send = Rc::clone(send);
            move |search| send(Msg::TimelineSearch(search.text().into()))
        });

        imp.found_toggle.connect_toggled({
            let send = Rc::clone(send);
            let rendering = rendering.clone();
            move |toggle| {
                if !rendering.is_on() {
                    send(Msg::FoundOnly(toggle.is_active()));
                }
            }
        });

        imp.reset.connect_clicked({
            let send = Rc::clone(send);
            move |_button| send(Msg::ResetFilters)
        });

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let summary = Rc::new(RefCell::new(None));
        let marked = Rc::new(RefCell::new(Vec::new()));
        imp.list
            .set_model(Some(&gtk::NoSelection::new(Some(store.clone()))));
        imp.list
            .set_factory(Some(&factory(&summary, &marked, images)));

        Self {
            tab,
            store,
            summary,
            marked,
            shown_found: None,
            shown_revision: None,
            all,
            categories,
            players,
            images: Rc::clone(images),
            shown_filter: None,
            scroll: None,
            rendering,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.tab.upcast_ref()
    }

    pub const fn tab(&self) -> &TimelineTab {
        &self.tab
    }

    pub fn render(
        &mut self,
        details: &Details,
        summary: &Arc<GameSummary>,
        send: &Rc<dyn Fn(Msg)>,
    ) {
        let new_summary = !self
            .summary
            .borrow()
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, summary));
        if new_summary {
            *self.summary.borrow_mut() = Some(Arc::clone(summary));
            self.offer_players(summary, send);
            self.shown_revision = None;
            self.shown_filter = None;
        }

        if self.shown_revision != Some(details.highlights_revision()) {
            // What the search found shows among the rest again: the one at the top stays there
            let unfiltered = self
                .shown_filter
                .as_ref()
                .is_some_and(|filter| filter.found_only)
                && !details.filter().found_only;
            let kept = if unfiltered { self.top_row() } else { None };
            // Before the splice, which binds the rows anew
            details.marked().clone_into(&mut self.marked.borrow_mut());
            let items: Vec<glib::BoxedAnyObject> = details
                .highlights()
                .iter()
                .map(|&index| glib::BoxedAnyObject::new(index))
                .collect();
            // Its position is in the list it was for. GTK goes by the callback's ID, which it
            // never gives another, so one that ran already isn't removed again.
            if let Some(scroll) = self.scroll.take() {
                scroll.remove();
            }
            self.store.splice(0, self.store.n_items(), &items);
            self.shown_revision = Some(details.highlights_revision());
            if let Some(index) = kept
                && let Ok(position) = details.highlights().binary_search(&index)
            {
                self.scroll = Some(self.scroll_to_top(position));
            }
        }

        let imp = self.tab.imp();
        let found = details.found().len();
        let filter = details.filter();
        if self.shown_found != Some(found) {
            imp.found_toggle
                .set_label(&format::count(found, "Search Match", "Search Matches"));
            imp.found_toggle.set_visible(found > 0);
            imp.categories_button.set_tooltip_text(Some(if found > 0 {
                "Categories, and what the search found"
            } else {
                "Categories"
            }));
            self.shown_found = Some(found);
        }

        if self.shown_filter.as_ref() != Some(filter) {
            self.rendering.during(|| {
                imp.found_toggle.set_active(filter.found_only);
                let all = filter.all();
                self.all.set_active(all == TriState::On);
                self.all.set_inconsistent(all == TriState::Mixed);
                for (category, check) in &self.categories {
                    check.set_active(filter.is_visible(*category));
                }
            });
            self.render_players(filter, summary);
            if imp.search.text() != filter.text {
                imp.search.set_text(&filter.text);
            }
            self.shown_filter = Some(filter.clone());
        }

        // Of the filter, and of what was found, which can come after the filter shows, when the
        // parse arrives before the header data
        let shown = Category::ALL
            .into_iter()
            .filter(|category| filter.is_visible(*category))
            .count();
        let shown = Some((shown, found > 0 && filter.found_only));
        if imp.shown.get() != shown {
            imp.shown.set(shown);
            self.tab.label_categories();
        }

        // Nothing shown: that the demo has no highlights, or what the filters left out, unless
        // there's nothing to leave out. A search waiting for the header data shows nothing yet,
        // which isn't the filters'.
        let empty = details.highlights().is_empty()
            && (summary.highlights.is_empty() || (!filter.is_reset() && !details.timeline_waits()));
        imp.list_stack
            .set_visible_child_name(if empty { "empty" } else { "list" });
        if empty {
            let nothing = summary.highlights.is_empty();
            imp.empty_page.set_title(if nothing {
                "No Highlights"
            } else {
                "Nothing Matches"
            });
            imp.empty_page.set_description(if nothing {
                None
            } else {
                Some("No highlights pass the filters")
            });
            imp.reset.set_visible(!filter.is_reset());
        }
    }

    /// The highlight of the row at the top of the list, as near as its scroll position tells: its
    /// rows are all as high
    fn top_row(&self) -> Option<usize> {
        let adjustment = self.tab.imp().list.vadjustment()?;
        let count = self.store.n_items();
        let height = row_height(&adjustment, count)?;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a position in the list, positive and below its count"
        )]
        let position = ((adjustment.value() + height / 2.0) / height) as u32;
        highlight_index(self.store.item(position.min(count.saturating_sub(1)))?)
    }

    /// Scrolls the list so that the row at `position` is at its top, once it has laid out the rows
    /// it was just given: the list knows its new height only then, and `ListView::scroll_to`, which
    /// scrolls as little as shows the row, goes by where the rows were before
    fn scroll_to_top(&self, position: usize) -> gtk::TickCallbackId {
        #[expect(
            clippy::cast_precision_loss,
            reason = "a position in the list, far below 2^52"
        )]
        let position = position as f64;
        let store = self.store.clone();
        // A tick callback runs before the frame's layout, so the second runs after the first's
        let first = Cell::new(true);
        self.tab.imp().list.add_tick_callback(move |list, _clock| {
            if first.replace(false) {
                return glib::ControlFlow::Continue;
            }
            if let Some(adjustment) = list.vadjustment()
                && let Some(height) = row_height(&adjustment, store.n_items())
            {
                adjustment.set_value(position * height);
            }
            glib::ControlFlow::Break
        })
    }

    /// Ticks the players `filter` has picked, or All Players without any, and says on the button
    /// whose highlights show: the one picked by name, with every name as its tooltip, as a long
    /// one is cut short
    fn render_players(&self, filter: &TimelineFilter, summary: &GameSummary) {
        let imp = self.tab.imp();
        self.rendering.during(|| {
            imp.all_players.set_active(filter.players().is_empty());
            for player in self
                .players
                .borrow()
                .iter()
                .flat_map(|group| &group.players)
            {
                player.check.set_active(filter.is_picked(player.user_id));
            }
        });

        let label = filter.players_label(summary);
        if imp.players_label.label() != label {
            imp.players_label.set_label(&label);
        }
        let names = filter.player_names(summary).join(", ");
        set_tooltip(&*imp.players_button, Some(&names));
        set_css_class(
            &*imp.players_button,
            "filtering",
            !filter.players().is_empty(),
        );
    }

    /// Offers the players of `summary` in the player filter, by team
    fn offer_players(&self, summary: &GameSummary, send: &Rc<dyn Fn(Msg)>) {
        let imp = self.tab.imp();
        let list = &imp.players_list;
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        let mut groups = self.players.borrow_mut();
        groups.clear();

        for group in timeline::player_choices(summary) {
            let heading = gtk::Label::builder()
                .label(group.label())
                .xalign(0.0)
                .margin_top(6)
                .css_classes(["dim-label", "caption-heading"])
                .build();
            list.append(&heading);
            let players = group
                .players
                .into_iter()
                .map(|player| {
                    let check = player_check(&player, group.team, &self.images);
                    let user_id = player.user_id;
                    check.connect_toggled({
                        let send = Rc::clone(send);
                        let rendering = self.rendering.clone();
                        move |check| {
                            if !rendering.is_on() {
                                send(Msg::TimelinePlayer(user_id, check.is_active()));
                            }
                        }
                    });
                    list.append(&check);
                    PlayerRow {
                        user_id,
                        name: player.name,
                        check,
                    }
                })
                .collect();
            groups.push(PlayerGroup { heading, players });
        }

        let offered: usize = groups.iter().map(|group| group.players.len()).sum();
        imp.players_search
            .set_visible(offered > PLAYERS_WITHOUT_SEARCH);
        drop(groups);
        // Of the players there are now
        if imp.players_search.text().is_empty() {
            imp.players_none.set_visible(false);
        } else {
            imp.players_search.set_text("");
        }
    }
}

/// A player's box in the menu: the class they played longest and their name, in their team's
/// color, as the players tab's tables have them
fn player_check(player: &PlayerChoice, team: Team, images: &Images) -> gtk::CheckButton {
    let content = gtk::Box::builder().spacing(6).build();
    // An image, which keeps its size, as in the teams' tables
    let icon = gtk::Image::builder().pixel_size(20).build();
    icon.set_paintable(
        player
            .class
            .and_then(|class| images.class_icon(class))
            .as_ref(),
    );
    content.append(&icon);
    content.append(
        &gtk::Label::builder()
            .label(player.name.as_str())
            .use_markup(false)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes([segments::team_class(team)])
            .build(),
    );

    let check = gtk::CheckButton::new();
    check.set_child(Some(&content));
    // Its child's text isn't its name, as a label of its own is
    check.update_property(&[gtk::accessible::Property::Label(&player.name)]);
    check
}

/// Has the menu's search show only the players it finds, with their teams' headings, pick the
/// first of them on Return, and forget what was typed as the menu closes
fn connect_players_search(imp: &imp::TimelineTab, players: &Rc<RefCell<Vec<PlayerGroup>>>) {
    // Weak, as the tab holds the players, whose boxes are in the popover the search is in
    imp.players_search.connect_changed({
        let players = Rc::downgrade(players);
        let none = imp.players_none.downgrade();
        move |search| {
            let Some(players) = players.upgrade() else {
                return;
            };
            let typed = search.text();
            let mut found = false;
            for group in players.borrow().iter() {
                let mut found_in_group = false;
                for player in &group.players {
                    let matches = timeline::name_matches(&player.name, &typed);
                    player.check.set_visible(matches);
                    found_in_group |= matches;
                }
                group.heading.set_visible(found_in_group);
                found |= found_in_group;
            }
            if let Some(none) = none.upgrade() {
                none.set_visible(!found && !typed.is_empty());
            }
        }
    });
    imp.players_search.connect_activate({
        let players = Rc::downgrade(players);
        let popover = imp.players_popover.downgrade();
        move |search| {
            if search.text().is_empty() {
                return;
            }
            let Some(players) = players.upgrade() else {
                return;
            };
            // Out of the borrow before the pick, whose message may render
            let first = players
                .borrow()
                .iter()
                .flat_map(|group| &group.players)
                .find(|player| player.check.is_visible())
                .map(|player| player.check.clone());
            let Some(first) = first else {
                return;
            };
            first.set_active(true);
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        }
    });
    close_on_stop_search(&imp.players_search, &imp.players_popover);
    imp.players_popover.connect_closed({
        let search = imp.players_search.downgrade();
        move |_popover| {
            if let Some(search) = search.upgrade() {
                search.set_text("");
            }
        }
    });
}

/// The height of each of the `count` rows of the list that `adjustment` scrolls, which are all as
/// high
fn row_height(adjustment: &gtk::Adjustment, count: u32) -> Option<f64> {
    let height = adjustment.upper() / f64::from(count);
    (count > 0 && height.is_finite() && height > 0.0).then_some(height)
}

fn factory(
    summary: &Rc<RefCell<Option<Arc<GameSummary>>>>,
    marked: &Rc<RefCell<Vec<usize>>>,
    images: &Rc<Images>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();

    factory.connect_setup({
        let summary = Rc::clone(summary);
        move |_factory, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            item.set_child(Some(&row(item, &summary)));
            item.set_activatable(false);
        }
    });

    let summary = Rc::clone(summary);
    let marked = Rc::clone(marked);
    let images = Rc::clone(images);
    factory.connect_bind(move |_factory, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let summary = summary.borrow();
        let Some((index, highlight)) = shown_highlight(item, summary.as_deref()) else {
            return;
        };
        let Some(row) = item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        // The tick, the segments, then the menu
        let tick = row.first_child().and_downcast::<gtk::Label>();
        let content = tick
            .as_ref()
            .and_then(WidgetExt::next_sibling)
            .and_downcast::<gtk::Box>();
        let (Some(tick), Some(content)) = (tick, content) else {
            return;
        };

        // Only when it changes, as setting a class restyles the row even when it has it
        let found = marked.borrow().binary_search(&index).is_ok();
        if row.has_css_class("found") != found {
            if found {
                row.add_css_class("found");
            } else {
                row.remove_css_class("found");
            }
        }
        tick.set_label(&u32::from(highlight.tick).to_string());
        segments::render(
            &content,
            &fragbook_app::describe::describe(&highlight.event),
            &images,
        );
    });

    factory
}

/// The index of the highlight that `item`, one of the list's, stands for
fn highlight_index(item: glib::Object) -> Option<usize> {
    let object = item.downcast::<glib::BoxedAnyObject>().ok()?;
    let index = *object.borrow::<usize>();
    Some(index)
}

/// The highlight that `item` shows, of the parse shown, with its index in the parse's
fn shown_highlight<'s>(
    item: &gtk::ListItem,
    summary: Option<&'s GameSummary>,
) -> Option<(usize, &'s HighlightEvent)> {
    let index = highlight_index(item.item()?)?;
    Some((index, summary?.highlights.get(index)?))
}

/// A row of the list, whose segments' tooltips say what they do of the highlight `item` shows
fn row(item: &gtk::ListItem, summary: &Rc<RefCell<Option<Arc<GameSummary>>>>) -> gtk::Box {
    let tick = gtk::Label::builder()
        .xalign(1.0)
        .width_chars(8)
        .css_classes(["tick", "dim-label"])
        .build();
    let content = gtk::Box::builder().hexpand(true).build();
    segments::show_tooltips(&content, {
        // Weak, as the item holds the row, which holds the function
        let item = item.downgrade();
        let summary = Rc::clone(summary);
        move || {
            let item = item.upgrade()?;
            let summary = summary.borrow();
            let (_index, highlight) = shown_highlight(&item, summary.as_deref())?;
            Some(fragbook_app::describe::describe(&highlight.event))
        }
    });
    // Its ends padded in `style.css` rather than with margins, so that the mark of a highlight the
    // search found fills the row
    let row = gtk::Box::builder()
        .spacing(12)
        .css_classes(["highlight"])
        .build();
    row.append(&tick);
    row.append(&content);
    row.append(&row_menu(item));
    add_context_menu(&row, item);

    row
}

/// The menu of the highlight `item` shows, if it shows one
fn highlight_menu(item: &glib::WeakRef<gtk::ListItem>) -> Option<gio::Menu> {
    let index = highlight_index(item.upgrade()?.item()?)?;
    let menu = gio::Menu::new();
    let record = gio::MenuItem::new(Some("_Record Clip…"), None);
    record.set_action_and_target_value(
        Some("details.record-clip-highlight"),
        Some(&u32::try_from(index).ok()?.to_variant()),
    );
    menu.append_item(&record);
    Some(menu)
}

/// The menu at the end of a row, made as it opens, as making it for each bind would cost a few
/// milliseconds a row. The narrow layout's rows end past the page, as the list is as wide as its
/// widest row, so the row's context menu has the same.
fn row_menu(item: &gtk::ListItem) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    set_tooltip_on_demand(&button, "Highlight Options");
    // Weak, as the item holds the row, which holds the button
    let item = item.downgrade();
    button.set_create_popup_func(move |button| {
        button.set_menu_model(highlight_menu(&item).as_ref());
    });
    button
}

/// Opens the row's menu where it's right-clicked or long-pressed
fn add_context_menu(row: &gtk::Box, item: &gtk::ListItem) {
    let open = {
        let row = row.downgrade();
        let item = item.downgrade();
        move |x: f64, y: f64| {
            let (Some(row), Some(menu)) = (row.upgrade(), highlight_menu(&item)) else {
                return;
            };
            let popover = gtk::PopoverMenu::from_model(Some(&menu));
            popover.set_parent(&row);
            popover.set_has_arrow(false);
            popover.set_halign(gtk::Align::Start);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a point in the row, which is far smaller than i32's range"
            )]
            popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            // Made for each opening, and gone with it
            popover.connect_closed(|popover| {
                let popover = popover.clone();
                glib::idle_add_local_once(move || popover.unparent());
            });
            popover.popup();
        }
    };

    let click = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_SECONDARY)
        .build();
    click.connect_pressed({
        let open = open.clone();
        move |gesture, _presses, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            open(x, y);
        }
    });
    row.add_controller(click);

    let press = gtk::GestureLongPress::builder().touch_only(true).build();
    press.connect_pressed(move |gesture, x, y| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        open(x, y);
    });
    row.add_controller(press);
}
