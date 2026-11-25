//! The details page's timeline: the category toggles, the chat search, the player filter, and
//! the highlights that pass them

use std::{cell::RefCell, rc::Rc, sync::Arc};

use adw::{prelude::*, subclass::prelude::*};
use fragbook_app::{
    TriState,
    screens::details::{Details, Msg},
    timeline::{self, Category, TimelineFilter},
};
use fragbook_core::demo::analyzer::{GameSummary, HighlightEvent, UserId};
use gtk::{gio, glib};

use crate::{images::Images, rendering::Rendering, segments};

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/timeline.ui")]
    pub struct TimelineTab {
        #[template_child]
        pub filters: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub categories: gtk::TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub categories_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub categories_popover: gtk::TemplateChild<gtk::Popover>,
        #[template_child]
        pub chat_search: gtk::TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub players_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub players_list: gtk::TemplateChild<gtk::ListBox>,
        #[template_child]
        pub list: gtk::TemplateChild<gtk::ListView>,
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
    /// Puts the categories in the Show button's popover, one a line, for a narrow page, which
    /// they would otherwise take several rows of; or back above the chat search
    pub fn set_narrow(&self, narrow: bool) {
        let imp = self.imp();
        let categories = &*imp.categories;
        // Not by the parent: a popover holds its child inside a widget of its own
        let in_popover = imp.categories_popover.child().as_ref() == Some(categories.upcast_ref());
        if narrow == in_popover {
            return;
        }
        if narrow {
            imp.filters.remove(categories);
            categories.set_max_children_per_line(1);
            categories.set_min_children_per_line(1);
            imp.categories_popover.set_child(Some(categories));
        } else {
            imp.categories_popover.set_child(None::<&gtk::Widget>);
            categories.set_min_children_per_line(2);
            categories.set_max_children_per_line(8);
            imp.filters.prepend(categories);
        }
        imp.categories_button.set_visible(narrow);
    }
}

/// The tab and what it shows
pub struct Timeline {
    tab: TimelineTab,
    /// The highlights' indices, as `u32` items
    store: gio::ListStore,
    /// The parse whose highlights the rows show, read when a row is bound
    summary: Rc<RefCell<Option<Arc<GameSummary>>>>,
    shown_revision: Option<u64>,
    all: gtk::CheckButton,
    categories: Vec<(Category, gtk::CheckButton)>,
    /// The players offered, with their check buttons
    players: Rc<RefCell<Vec<(UserId, gtk::CheckButton)>>>,
    shown_filter: Option<TimelineFilter>,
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
        imp.categories.append(&all);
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
                imp.categories.append(&check);
                (category, check)
            })
            .collect();

        // Every change, not `search-changed`, which comes late enough for a render to undo
        imp.chat_search.connect_changed({
            let send = Rc::clone(send);
            move |search| send(Msg::ChatSearch(search.text().into()))
        });

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let summary = Rc::new(RefCell::new(None));
        imp.list
            .set_model(Some(&gtk::NoSelection::new(Some(store.clone()))));
        imp.list.set_factory(Some(&factory(&summary, images)));

        Self {
            tab,
            store,
            summary,
            shown_revision: None,
            all,
            categories,
            players: Rc::new(RefCell::new(Vec::new())),
            shown_filter: None,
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
            let items: Vec<glib::BoxedAnyObject> = details
                .highlights()
                .iter()
                .map(|&index| glib::BoxedAnyObject::new(index))
                .collect();
            self.store.splice(0, self.store.n_items(), &items);
            self.shown_revision = Some(details.highlights_revision());
        }

        let filter = details.filter();
        if self.shown_filter.as_ref() != Some(filter) {
            self.rendering.during(|| {
                let all = filter.all();
                self.all.set_active(all == TriState::On);
                self.all.set_inconsistent(all == TriState::Mixed);
                for (category, check) in &self.categories {
                    check.set_active(filter.is_visible(*category));
                }
                for (user_id, check) in self.players.borrow().iter() {
                    check.set_active(filter.players.contains(user_id));
                }
            });

            let imp = self.tab.imp();
            imp.players_button.set_label(&match filter.players.len() {
                0 => "All Players".to_owned(),
                1 => "1 Player".to_owned(),
                count => format!("{count} Players"),
            });
            if imp.chat_search.text() != filter.chat_search {
                imp.chat_search.set_text(&filter.chat_search);
            }
            imp.chat_search
                .set_sensitive(filter.is_visible(Category::Chat));
            self.shown_filter = Some(filter.clone());
        }
    }

    /// Offers the players of `summary` in the player filter
    fn offer_players(&self, summary: &GameSummary, send: &Rc<dyn Fn(Msg)>) {
        let list = &self.tab.imp().players_list;
        list.remove_all();
        let mut players = self.players.borrow_mut();
        players.clear();

        for (name, user_id) in timeline::player_choices(summary) {
            let check = gtk::CheckButton::new();
            let row = adw::ActionRow::builder()
                .title(name.as_str())
                .title_lines(1)
                .use_markup(false)
                .activatable_widget(&check)
                .build();
            row.add_prefix(&check);
            check.connect_toggled({
                let send = Rc::clone(send);
                let rendering = self.rendering.clone();
                let players = Rc::downgrade(&self.players);
                move |_check| {
                    if rendering.is_on() {
                        return;
                    }
                    let Some(players) = players.upgrade() else {
                        return;
                    };
                    let chosen = players
                        .borrow()
                        .iter()
                        .filter(|(_user_id, check)| check.is_active())
                        .map(|(user_id, _check)| *user_id)
                        .collect();
                    send(Msg::TimelinePlayers(chosen));
                }
            });
            list.append(&row);
            players.push((user_id, check));
        }
    }
}

fn factory(
    summary: &Rc<RefCell<Option<Arc<GameSummary>>>>,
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
    let images = Rc::clone(images);
    factory.connect_bind(move |_factory, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let summary = summary.borrow();
        let Some(highlight) = shown_highlight(item, summary.as_deref()) else {
            return;
        };
        let Some(row) = item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let (Some(tick), Some(content)) = (
            row.first_child().and_downcast::<gtk::Label>(),
            row.last_child().and_downcast::<gtk::Box>(),
        ) else {
            return;
        };

        tick.set_label(&u32::from(highlight.tick).to_string());
        segments::render(
            &content,
            &fragbook_app::describe::describe(&highlight.event),
            &images,
        );
    });

    factory
}

/// The highlight that `item` shows, of the parse shown
fn shown_highlight<'s>(
    item: &gtk::ListItem,
    summary: Option<&'s GameSummary>,
) -> Option<&'s HighlightEvent> {
    let index = item
        .item()
        .and_downcast::<glib::BoxedAnyObject>()
        .map(|object| *object.borrow::<usize>())?;

    summary?.highlights.get(index)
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
            Some(fragbook_app::describe::describe(
                &shown_highlight(&item, summary.as_deref())?.event,
            ))
        }
    });
    // Wider at the end, where kill rows end in the victim's name: the scrolled window's
    // overlay scrollbar takes about 14 pixels there while hovered
    let row = gtk::Box::builder()
        .spacing(12)
        .margin_start(12)
        .margin_end(24)
        .build();
    row.append(&tick);
    row.append(&content);

    row
}
