//! The library: the demos of every folder the user added
//!
//! The list is a `gtk::ListView` over a `gio::ListStore` of [`DemoItem`]s. A new list replaces
//! only the items between the ends it shares with the old one, compared by value, since each
//! search reads the demos anew, so GTK keeps the rows and the scroll position around them. Rows
//! follow their item's `selected` property.
//!
//! A row's bind only sets what its widgets show, as GTK binds about ten rows for each step of the
//! scroll wheel: the list keeps 200 rows around the visible ones, split before and after by how
//! far down the viewport one row sits, so they move back and forth by a few dozen rows as the
//! list scrolls. The menu and the tooltips are made as they show, since a
//! menu's popover costs milliseconds to build, and setting a tooltip a round trip to the display
//! server, as GTK looks for the pointer to update the tooltip under it.
//!
//! Rows say how long ago their demo was recorded, so a timer brings the rows the list has built
//! up to date every minute.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use adw::{prelude::*, subclass::prelude::*};
use async_channel::Sender;
use fragbook_app::{
    format,
    keys::{Key, TextField},
    list::{self, ListedDemo, SORT_KEYS, Sort},
    picker::Picker,
    play,
    screens::{
        Context, Msg, PageId, PageMsg, dialogs as dialog_model,
        library::{self, Empty, Library, Shown},
    },
    selection::Selection,
};
use fragbook_core::{
    demo::{Demo, DemoEventType},
    plays::PlayStats,
};
use gtk::{gdk, gio, glib};

use crate::{
    demo_item::DemoItem,
    dialogs::{self, DemoDialog},
    header::HeaderEnd,
    images::Images,
    pickers::PickerButton,
    rendering::{set_tooltip, set_tooltip_on_demand},
    search::{self, Search},
};

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib, prelude::*};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/library.ui")]
    pub struct LibraryPage {
        #[template_child]
        pub header_end: gtk::TemplateChild<crate::header::HeaderEnd>,
        #[template_child]
        pub search: gtk::TemplateChild<gtk::Entry>,
        #[template_child]
        pub banner: gtk::TemplateChild<adw::Banner>,
        #[template_child]
        pub sort_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub pickers: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub error_page: gtk::TemplateChild<adw::StatusPage>,
        #[template_child]
        pub empty_page: gtk::TemplateChild<adw::StatusPage>,
        #[template_child]
        pub add_folder: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub list_view: gtk::TemplateChild<gtk::ListView>,
        #[template_child]
        pub breakpoint_bin: gtk::TemplateChild<adw::BreakpointBin>,
        #[template_child]
        pub bottom_bar: gtk::TemplateChild<gtk::ActionBar>,
        #[template_child]
        pub totals: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub selected: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub progress: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub unanalyzed: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub select_all: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub tag_selected: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub delete_selected: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub mark_selected: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub selection_menu: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub cancel: gtk::TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LibraryPage {
        const NAME: &'static str = "FragbookLibraryPage";
        type Type = super::LibraryPage;
        type ParentType = adw::NavigationPage;

        fn class_init(class: &mut Self::Class) {
            <crate::header::HeaderEnd as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for LibraryPage {}
    impl WidgetImpl for LibraryPage {}
    impl NavigationPageImpl for LibraryPage {}

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/demo-row.ui")]
    pub struct DemoRow {
        #[template_child]
        pub check_area: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub check: gtk::TemplateChild<gtk::CheckButton>,
        #[template_child]
        pub thumbnail_stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub thumbnail: gtk::TemplateChild<gtk::Picture>,
        #[template_child]
        pub map: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub stv: gtk::TemplateChild<gtk::Image>,
        #[template_child]
        pub played: gtk::TemplateChild<gtk::Image>,
        #[template_child]
        pub tags: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub client: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub time: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub bookmarks: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub menu: gtk::TemplateChild<gtk::MenuButton>,
        /// The item shown, and its `notify::selected` handler
        pub bound: std::cell::RefCell<Option<(super::DemoItem, glib::SignalHandlerId)>>,
        /// The folder the row shows, if it shows one
        pub folder: std::cell::RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DemoRow {
        const NAME: &'static str = "FragbookDemoRow";
        type Type = super::DemoRow;
        type ParentType = gtk::Box;

        fn class_init(class: &mut Self::Class) {
            <crate::clip_bin::ClipBin as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for DemoRow {
        /// Adds the tag badges, then "+2 more", hidden until a bind fills them in, and has the
        /// menu and the tooltips made as they show
        fn constructed(&self) {
            self.parent_constructed();
            for _ in 0..fragbook_app::list::SHOWN_TAGS {
                self.tags.append(
                    &gtk::Label::builder()
                        .css_classes(["tag"])
                        .visible(false)
                        .build(),
                );
            }
            self.tags.append(
                &gtk::Label::builder()
                    .css_classes(["dim-label"])
                    .visible(false)
                    .build(),
            );
            self.obj().make_on_demand();
        }
    }
    impl WidgetImpl for DemoRow {}
    impl BoxImpl for DemoRow {}
}

glib::wrapper! {
    pub struct LibraryPage(ObjectSubclass<imp::LibraryPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

glib::wrapper! {
    pub struct DemoRow(ObjectSubclass<imp::DemoRow>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl DemoRow {
    /// Shows `item`, with its folder if `shows_folder`
    fn bind(&self, item: &DemoItem, images: &Images, shows_folder: bool) {
        let imp = self.imp();
        let Some(demo) = item.demo() else {
            return;
        };

        images.show_thumbnail(&demo.map_name, &imp.thumbnail_stack, &imp.thumbnail);
        imp.map.set_label(&demo.map_name);
        imp.name.set_label(&demo.name);
        imp.stv.set_visible(demo.is_stv);
        imp.client.set_label(&demo.client_name);
        imp.client.set_visible(!demo.is_stv);
        let folder = shows_folder.then(|| item.folder().to_owned());
        let now = unix_now();
        show_time(&imp.time, demo, folder.as_deref(), now);
        imp.folder.replace(folder);
        show_played(&imp.played, &item.plays(), now);
        self.show_tags(&demo.tags);
        imp.bookmarks
            .set_label(&list::bookmark_count(demo.events.len()));

        // What the tooltips say, for screen readers, which would otherwise read it from the
        // tooltips' text. The played icon's is its accessible name (`show_played`).
        for (widget, tooltip) in [
            (imp.time.upcast_ref::<gtk::Widget>(), Tooltip::Recorded),
            (imp.bookmarks.upcast_ref(), Tooltip::Bookmarks),
        ] {
            match tooltip_text(item, demo, tooltip) {
                Some(text) => {
                    widget.update_property(&[gtk::accessible::Property::Description(&text)]);
                }
                None => widget.reset_property(gtk::AccessibleProperty::Description),
            }
        }

        self.show_selected(item.selected());
        let handler = item.connect_selected_notify({
            let row = self.downgrade();
            move |item| {
                if let Some(row) = row.upgrade() {
                    row.show_selected(item.selected());
                }
            }
        });
        if let Some((old, handler)) = imp.bound.replace(Some((item.clone(), handler))) {
            old.disconnect(handler);
        }
    }

    /// Stops showing the item bound, and closes its demo's menu if it's open, as a bind of
    /// another demo would otherwise leave it open on the wrong row
    fn unbind(&self) {
        let imp = self.imp();
        if let Some((item, handler)) = imp.bound.take() {
            item.disconnect(handler);
        }
        imp.menu.popdown();
    }

    /// Shows the first tags as badges, then how many more there are, in the labels the row was
    /// built with
    fn show_tags(&self, tags: &[String]) {
        let (shown, more) = list::tag_badges(tags);
        let texts = (0..list::SHOWN_TAGS)
            .map(|index| shown.get(index).map(String::as_str))
            .chain([more.as_deref()]);
        let labels = std::iter::successors(self.imp().tags.first_child(), WidgetExt::next_sibling);
        for (label, text) in labels.zip(texts) {
            if let Some(label) = label.downcast_ref::<gtk::Label>() {
                label.set_label(text.unwrap_or_default());
                label.set_visible(text.is_some());
            }
        }
    }

    /// Makes the menu and the tooltips of the demo shown as they show. Made by each bind, the
    /// menu's popover would cost a few milliseconds, and each tooltip a round trip to the display
    /// server, as GTK looks for the pointer to update the tooltip under it. The tooltips that
    /// never change are made as they show too, as the list builds its rows by the 200.
    fn make_on_demand(&self) {
        let imp = self.imp();
        imp.menu.set_create_popup_func({
            // Weak, as the button holds the function
            let row = self.downgrade();
            move |_button| {
                if let Some(row) = row.upgrade() {
                    row.set_menu();
                }
            }
        });

        for (widget, text) in [
            (imp.check_area.upcast_ref::<gtk::Widget>(), "Select"),
            (imp.stv.upcast_ref(), "STV Demo"),
            (imp.menu.upcast_ref(), "Demo Actions"),
        ] {
            set_tooltip_on_demand(widget, text);
        }
        for (widget, tooltip) in [
            (imp.time.upcast_ref::<gtk::Widget>(), Tooltip::Recorded),
            (imp.bookmarks.upcast_ref(), Tooltip::Bookmarks),
            (imp.played.upcast_ref(), Tooltip::Played),
        ] {
            widget.set_has_tooltip(true);
            let row = self.downgrade();
            widget.connect_query_tooltip(move |_widget, _x, _y, _keyboard, shown| {
                let text = row.upgrade().and_then(|row| row.tooltip(tooltip));
                shown.set_text(text.as_deref());
                text.is_some()
            });
        }
    }

    /// What a tooltip says of the demo shown, if there's one to show
    fn tooltip(&self, tooltip: Tooltip) -> Option<String> {
        let bound = self.imp().bound.borrow();
        let (item, _handler) = bound.as_ref()?;
        tooltip_text(item, item.demo()?, tooltip)
    }

    /// Gives the menu button the menu of the demo shown, as it opens
    fn set_menu(&self) {
        let imp = self.imp();
        // Not borrowed while the button changes
        let menu = imp
            .bound
            .borrow()
            .as_ref()
            .and_then(|(item, _)| Some(row_menu(&item.demo()?.path, item.plays().is_played())));
        imp.menu.set_menu_model(menu.as_ref());
    }

    /// Brings the times since the recording and the last play up to date, if the row shows a
    /// demo
    fn update_time(&self, now: u64) {
        let imp = self.imp();
        // Not borrowed while the labels change, in case GTK binds a row meanwhile
        let shown = imp
            .bound
            .borrow()
            .as_ref()
            .and_then(|(item, _)| Some((item.demo().cloned()?, item.plays())));
        if let Some((demo, plays)) = shown {
            let folder = imp.folder.borrow().clone();
            show_time(&imp.time, &demo, folder.as_deref(), now);
            show_played(&imp.played, &plays, now);
        }
    }

    /// Styles the row itself: the list's widget around it must not be touched while the list
    /// binds it, or GTK crashes (GTK 4.22, in `gtk_widget_set_state_flags`)
    fn show_selected(&self, selected: bool) {
        self.imp().check.set_active(selected);
        if selected {
            self.add_css_class("selected-demo");
        } else {
            self.remove_css_class("selected-demo");
        }
    }
}

/// How long ago the demo was recorded, its playing time, and its folder if there's one to show
fn show_time(label: &gtk::Label, demo: &Demo, folder: Option<&str>, now: u64) {
    let mut text = format!(
        "{} · {}",
        format::time_ago(demo.birthtime, now),
        format::duration(f64::from(demo.playback_time))
    );
    if let Some(folder) = folder {
        text.push_str(" · ");
        text.push_str(folder);
    }
    label.set_label(&text);
}

/// What a row's tooltips tell of its demo
#[derive(Clone, Copy, Debug)]
enum Tooltip {
    /// When it was recorded, on the time since
    Recorded,
    /// Its bookmarks
    Bookmarks,
    /// When it was played, on the played icon
    Played,
}

/// What a tooltip of `item`'s row says of its `demo`, if there's one to show
fn tooltip_text(item: &DemoItem, demo: &Demo, tooltip: Tooltip) -> Option<String> {
    match tooltip {
        Tooltip::Recorded => Some(recorded_text(demo)),
        Tooltip::Bookmarks => (!demo.events.is_empty()).then(|| bookmark_tooltip(demo)),
        Tooltip::Played => played_text(&item.plays(), unix_now()),
    }
}

/// Whether the demo was played, and when as the icon's accessible name, which its tooltip says
/// as it shows
fn show_played(icon: &gtk::Image, plays: &PlayStats, now: u64) {
    let text = played_text(plays, now);
    if let Some(text) = &text {
        icon.update_property(&[gtk::accessible::Property::Label(text)]);
    }
    icon.set_visible(text.is_some());
}

/// What the played icon says of a demo's plays at `now`, if it shows
fn played_text(plays: &PlayStats, now: u64) -> Option<String> {
    play::played_text(plays, i64::try_from(now).unwrap_or(i64::MAX))
}

/// When the demo was recorded, in the user's locale
fn recorded_text(demo: &Demo) -> String {
    format!("Recorded {}", format_date(demo.birthtime))
}

/// The time in seconds since the Unix epoch, as `Demo::birthtime` counts it
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The date and time in the user's locale
pub fn format_date(unix_time: u64) -> String {
    i64::try_from(unix_time)
        .ok()
        .and_then(|time| glib::DateTime::from_unix_local(time).ok())
        .and_then(|time| time.format("%c").ok())
        .map_or_default(Into::into)
}

fn bookmark_tooltip(demo: &Demo) -> String {
    demo.events
        .iter()
        .map(|event| {
            let kind = match event.name {
                DemoEventType::Bookmark => "Bookmark",
                DemoEventType::Killstreak => "Killstreak",
            };
            format!("{kind}: {} (tick {})", event.value, event.tick)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The menu of a row's demo, which offers to mark it unplayed if it's `played`, else played
fn row_menu(path: &str, played: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    let mark = if played {
        ("_Mark as Unplayed", "list.mark-unplayed")
    } else {
        ("_Mark as Played", "list.mark-played")
    };
    for (label, action) in [
        ("_Play", "list.play"),
        mark,
        ("_Show in Folder", "list.show-in-folder"),
        ("_Rename…", "list.rename"),
        ("_Delete…", "list.delete"),
    ] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(action), Some(&path.to_variant()));
        menu.append_item(&item);
    }

    menu
}

/// The menu of sort keys and directions, whose actions hold the sort shown
fn sort_menu() -> gio::Menu {
    let keys = gio::Menu::new();
    for (index, (_key, label)) in (0_u32..).zip(SORT_KEYS) {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("list.sort-key"), Some(&index.to_variant()));
        keys.append_item(&item);
    }
    let directions = gio::Menu::new();
    for (label, target) in [("Ascending", false), ("Descending", true)] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("list.descending"), Some(&target.to_variant()));
        directions.append_item(&item);
    }

    let menu = gio::Menu::new();
    menu.append_section(Some("Sort By"), &keys);
    menu.append_section(Some("Sort Direction"), &directions);
    menu
}

/// Sends the page's messages
#[derive(Clone)]
struct Emit {
    sender: Sender<Msg>,
    page: PageId,
}

impl Emit {
    fn send(&self, msg: library::Msg) {
        // Only fails once the loop has ended, with the window
        let _closed = self
            .sender
            .try_send(Msg::Page(self.page, PageMsg::Library(msg)));
    }
}

/// The page and what it shows
pub struct LibraryView {
    page: LibraryPage,
    search: Search,
    pickers: Vec<PickerButton>,
    store: gio::ListStore,
    /// The demos in the store
    shown: Arc<[ListedDemo]>,
    /// Whether rows show their folder, which they do with more than one folder
    shows_folders: Rc<Cell<bool>>,
    /// The revision of the list the store holds, for selection clicks
    revision: Rc<Cell<u64>>,
    shown_selection: Option<Selection>,
    sort_key: gio::SimpleAction,
    descending: gio::SimpleAction,
    dialog: Option<DemoDialog>,
    send_dialog: Rc<dyn Fn(dialog_model::Msg)>,
    /// The timer that updates the rows' times, removed with the view
    time_updates: Option<glib::SourceId>,
    /// Whether the bottom bar is laid out for a selection, as the last render had it, and for a
    /// narrow window, as the breakpoint has it
    bar: Rc<Cell<BarLayout>>,
}

/// What the bottom bar shows, which renders and the breakpoint both change
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BarLayout {
    selecting: bool,
    narrow: bool,
}

/// Below this width the bottom bar shows the selection's actions as one menu. The bar with them
/// as buttons needs about 520 pixels at the default text size; `sp` grows with it.
const NARROW_BAR: &str = "max-width: 600sp";

impl Drop for LibraryView {
    fn drop(&mut self) {
        if let Some(source) = self.time_updates.take() {
            source.remove();
        }
    }
}

impl LibraryView {
    pub fn new(id: PageId, sender: Sender<Msg>, images: &Rc<Images>) -> Self {
        let page: LibraryPage = glib::Object::new();
        let imp = page.imp();
        let emit = Emit { sender, page: id };

        let search = Search::new(&imp.search, {
            let emit = emit.clone();
            move |event| {
                emit.send(match event {
                    search::Event::Edited { text, caret } => library::Msg::Edited { text, caret },
                    search::Event::Suggest { revision, index } => {
                        library::Msg::Suggest { revision, index }
                    }
                });
            }
        });

        let pickers = add_pickers(&page, &emit);
        let store = gio::ListStore::new::<DemoItem>();
        let revision = Rc::new(Cell::new(0));
        let shows_folders = Rc::new(Cell::new(false));
        let rows = Rc::new(RefCell::new(Vec::new()));
        imp.list_view
            .set_model(Some(&gtk::NoSelection::new(Some(store.clone()))));
        imp.list_view.set_factory(Some(&factory(
            &emit,
            &revision,
            &shows_folders,
            &rows,
            images,
        )));
        let time_updates = glib::timeout_add_seconds_local(60, move || {
            // Not borrowed while the labels change, in case GTK builds a row meanwhile
            let live: Vec<DemoRow> = {
                let mut rows = rows.borrow_mut();
                rows.retain(|row: &glib::WeakRef<DemoRow>| row.upgrade().is_some());
                rows.iter().filter_map(glib::WeakRef::upgrade).collect()
            };
            let now = unix_now();
            for row in live {
                row.update_time(now);
            }
            glib::ControlFlow::Continue
        });
        imp.list_view.connect_activate({
            let emit = emit.clone();
            let store = store.clone();
            move |_view, position| {
                if let Some(demo) = store.item(position).and_downcast::<DemoItem>()
                    && let Some(demo) = demo.demo()
                {
                    emit.send(library::Msg::Open(demo.path.clone()));
                }
            }
        });

        let (sort_key, descending) = add_actions(&page, &emit, &revision);
        imp.sort_button.set_menu_model(Some(&sort_menu()));

        let send_dialog: Rc<dyn Fn(dialog_model::Msg)> = Rc::new({
            let emit = emit.clone();
            move |msg| emit.send(library::Msg::Dialog(msg))
        });

        let bar = Rc::new(Cell::new(BarLayout::default()));
        let follow = {
            let page = page.downgrade();
            let bar = Rc::clone(&bar);
            move |narrow| {
                bar.set(BarLayout {
                    narrow,
                    ..bar.get()
                });
                if let Some(page) = page.upgrade() {
                    lay_out_bar(&page, bar.get());
                }
            }
        };
        if let Some(breakpoint) = crate::breakpoint::narrow(NARROW_BAR, follow) {
            imp.breakpoint_bin.add_breakpoint(breakpoint);
        }
        lay_out_bar(&page, bar.get());
        add_shortcuts(&page, &emit, &revision, &bar);

        Self {
            page,
            search,
            pickers,
            store,
            shown: Arc::new([]),
            shows_folders,
            revision,
            shown_selection: None,
            sort_key,
            descending,
            dialog: None,
            send_dialog,
            time_updates: Some(time_updates),
            bar,
        }
    }

    pub fn page(&self) -> &adw::NavigationPage {
        self.page.upcast_ref()
    }

    pub fn header_end(&self) -> HeaderEnd {
        self.page.imp().header_end.get()
    }

    /// Closes the page's dialog, as the page goes: its buttons would talk to a page that's gone
    pub fn close_dialogs(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            dialogs::close(&dialog);
        }
    }

    pub fn set_search_text(&self, text: &str, caret: usize) {
        self.search.set_text(text, caret);
    }

    pub fn render(&mut self, list: &Library, context: &Context) {
        let imp = self.page.imp();

        self.search.render(
            list.highlights(),
            list.typed_problems(),
            list.suggestions(),
            list.suggestions_revision(),
            list.completing(),
        );
        for picker in &mut self.pickers {
            picker.render(list);
        }
        self.render_sort(list.sort());
        // Why a search that needs the play history found nothing comes first: the search's own
        // problem, if it has one, says nothing about that
        if let Some(problem) = list.plays_problem() {
            imp.banner.set_title(&problem);
            imp.banner.set_button_label(None);
            imp.banner.set_revealed(true);
        } else if let Some(problem) = list.problem() {
            imp.banner.set_title(&problem.message());
            imp.banner.set_button_label(Some("Search _Syntax"));
            imp.banner.set_revealed(true);
        } else {
            imp.banner.set_revealed(false);
        }

        let visible = match list.shown(context) {
            Shown::Loading => "loading",
            Shown::Error(error) => {
                imp.error_page
                    .set_description(Some(&glib::markup_escape_text(error)));
                "error"
            }
            Shown::Empty(empty) => {
                imp.empty_page.set_title(empty.title());
                imp.empty_page.set_description(Some(empty.description()));
                imp.add_folder.set_visible(empty == Empty::NoFolders);
                "empty"
            }
            Shown::List => "list",
        };
        imp.stack.set_visible_child_name(visible);

        // Rows show their folder or not as they're bound, so a change binds them all again
        let shows_folders = Library::shows_folders(context);
        if shows_folders != self.shows_folders.get() {
            self.shows_folders.set(shows_folders);
            self.store.remove_all();
            self.shown = Arc::new([]);
        }
        // The model keeps the `Arc` of a list that didn't change, so another one did
        if !Arc::ptr_eq(&self.shown, list.listed()) {
            splice(&self.store, &self.shown, list.listed());
            self.shown = Arc::clone(list.listed());
            // New items start unselected
            self.shown_selection = None;
        }
        self.revision.set(list.revision());
        if self.shown_selection.as_ref() != Some(list.selection()) {
            for (position, selected) in
                (0..self.store.n_items()).map(|position| (position, usize::try_from(position).ok()))
            {
                let selected = selected.is_some_and(|index| list.selection().is_selected(index));
                if let Some(item) = self.store.item(position).and_downcast::<DemoItem>()
                    && item.selected() != selected
                {
                    item.set_selected(selected);
                }
            }
            self.shown_selection = Some(list.selection().clone());
        }

        self.render_bottom_bar(list, context);

        dialogs::render_demo_dialog(
            &mut self.dialog,
            list.dialog(),
            context.settings.skip_trash,
            self.page.upcast_ref(),
            &self.send_dialog,
        );
    }

    fn render_sort(&self, sort: Sort) {
        let index = SORT_KEYS
            .iter()
            .position(|(key, _label)| *key == sort.key)
            .and_then(|index| u32::try_from(index).ok())
            .unwrap_or_default();
        if self.sort_key.state() != Some(index.to_variant()) {
            self.sort_key.set_state(&index.to_variant());
        }
        if self.descending.state() != Some(sort.descending.to_variant()) {
            self.descending.set_state(&sort.descending.to_variant());
        }
        self.page
            .imp()
            .sort_button
            .set_icon_name(if sort.descending {
                "view-sort-descending-symbolic"
            } else {
                "view-sort-ascending-symbolic"
            });
    }

    fn render_bottom_bar(&self, list: &Library, context: &Context) {
        let imp = self.page.imp();
        let totals = list.totals();
        let selecting = list.selection().is_active();

        imp.totals.set_label(&totals.label());
        imp.selected.set_label(&totals.selected_label());
        imp.selected.set_visible(selecting);
        let progress = list.progress_text(context);
        imp.progress
            .set_label(progress.as_deref().unwrap_or_default());
        imp.progress.set_visible(progress.is_some());
        let unanalyzed = list.unanalyzed_text(context);
        imp.unanalyzed
            .set_label(unanalyzed.as_deref().unwrap_or_default());
        set_tooltip(&*imp.unanalyzed, unanalyzed.as_deref());
        imp.unanalyzed.set_visible(unanalyzed.is_some());

        if list.selection().all_selected() {
            imp.select_all.set_label("_Deselect All");
            imp.select_all.set_action_name(Some("list.deselect-all"));
        } else {
            imp.select_all.set_label("Select _All");
            imp.select_all.set_action_name(Some("list.select-all"));
        }
        imp.select_all.set_sensitive(!list.listed().is_empty());
        let bar = BarLayout {
            selecting,
            ..self.bar.get()
        };
        if bar != self.bar.get() {
            self.bar.set(bar);
            lay_out_bar(&self.page, bar);
        }
        if selecting {
            imp.bottom_bar.add_css_class("selection-mode");
        } else {
            imp.bottom_bar.remove_css_class("selection-mode");
        }
    }
}

/// The pickers, in the header bar beside the search field
fn add_pickers(page: &LibraryPage, emit: &Emit) -> Vec<PickerButton> {
    let imp = page.imp();
    let send: Rc<dyn Fn(library::Msg)> = Rc::new({
        let emit = emit.clone();
        move |msg| emit.send(msg)
    });
    let pickers: Vec<PickerButton> = Picker::ALL
        .into_iter()
        .map(|picker| PickerButton::new(picker, &imp.search, &send))
        .collect();
    for picker in &pickers {
        imp.pickers.append(picker.widget());
    }
    pickers
}

/// Shows the bottom bar's buttons for `bar`: while selecting, the actions on the selection as
/// buttons beside Select All, or in a narrow window as one menu that has Select All, so that the
/// bar fits the window. A narrow window's header bar has no room for the pickers, and its rows have
/// smaller thumbnails.
fn lay_out_bar(page: &LibraryPage, bar: BarLayout) {
    let imp = page.imp();
    imp.pickers.set_visible(!bar.narrow);
    // Smaller thumbnails, so that a row has room for a name and its icons
    if bar.narrow {
        imp.list_view.add_css_class("narrow");
    } else {
        imp.list_view.remove_css_class("narrow");
    }
    let buttons = bar.selecting && !bar.narrow;
    let menu = bar.selecting && bar.narrow;
    imp.tag_selected.set_visible(buttons);
    imp.mark_selected.set_visible(buttons);
    imp.delete_selected.set_visible(buttons);
    imp.selection_menu.set_visible(menu);
    imp.cancel.set_visible(bar.selecting);
    imp.select_all.set_visible(!menu);
    // "N Selected" says enough
    imp.totals.set_visible(!menu);
}

/// Replaces the items of `store`, which shows `old`, between the ends that `new` shares with it
fn splice(store: &gio::ListStore, old: &[ListedDemo], new: &[ListedDemo]) {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(old, new)| old == new)
        .count();
    let (old_rest, new_rest) = (
        old.get(prefix..).unwrap_or_default(),
        new.get(prefix..).unwrap_or_default(),
    );
    let suffix = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(old, new)| old == new)
        .count();

    let removed = old_rest.len() - suffix;
    let added: Vec<DemoItem> = new_rest
        .get(..new_rest.len() - suffix)
        .unwrap_or_default()
        .iter()
        .map(|listed| {
            DemoItem::new(
                Arc::clone(&listed.demo),
                listed.folder.label.clone(),
                listed.plays,
            )
        })
        .collect();
    store.splice(
        u32::try_from(prefix).unwrap_or(u32::MAX),
        u32::try_from(removed).unwrap_or(u32::MAX),
        &added,
    );
}

/// Builds the rows, and adds each to `rows` for the timer that updates their times
fn factory(
    emit: &Emit,
    revision: &Rc<Cell<u64>>,
    shows_folders: &Rc<Cell<bool>>,
    rows: &Rc<RefCell<Vec<glib::WeakRef<DemoRow>>>>,
    images: &Rc<Images>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();

    factory.connect_setup({
        let emit = emit.clone();
        let revision = Rc::clone(revision);
        let rows = Rc::clone(rows);
        move |_factory, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let row: DemoRow = glib::Object::new();
            rows.borrow_mut().push(row.downgrade());

            // The click selects through the model, which then checks the box. Claimed, so that
            // the list's row neither takes the focus nor opens the demo on a double click.
            let click = gtk::GestureClick::new();
            click.set_propagation_phase(gtk::PropagationPhase::Capture);
            click.connect_pressed({
                let emit = emit.clone();
                let revision = Rc::clone(&revision);
                let item = item.downgrade();
                move |gesture, _presses, _x, _y| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    let Some(item) = item.upgrade() else {
                        return;
                    };
                    let Ok(index) = usize::try_from(item.position()) else {
                        return;
                    };
                    let shift = gesture
                        .current_event_state()
                        .contains(gdk::ModifierType::SHIFT_MASK);
                    emit.send(library::Msg::Select {
                        revision: revision.get(),
                        index,
                        shift,
                    });
                }
            });
            row.imp().check_area.add_controller(click);
            crate::pointer::set_hand(&*row.imp().check_area);

            item.set_child(Some(&row));
        }
    });
    factory.connect_bind({
        let images = Rc::clone(images);
        let shows_folders = Rc::clone(shows_folders);
        move |_factory, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            if let (Some(row), Some(demo)) = (
                item.child().and_downcast::<DemoRow>(),
                item.item().and_downcast::<DemoItem>(),
            ) {
                row.bind(&demo, &images, shows_folders.get());
            }
        }
    });
    factory.connect_unbind(|_factory, item| {
        if let Some(row) = item
            .downcast_ref::<gtk::ListItem>()
            .and_then(|item| item.child().and_downcast::<DemoRow>())
        {
            row.unbind();
        }
    });

    factory
}

/// A message about the demo at a path
type WithPath = fn(String) -> library::Msg;

/// Installs the page's `list.*` actions, and returns the two that hold the sort
fn add_actions(
    page: &LibraryPage,
    emit: &Emit,
    revision: &Rc<Cell<u64>>,
) -> (gio::SimpleAction, gio::SimpleAction) {
    let actions = gio::SimpleActionGroup::new();

    for (name, msg) in [
        ("retry", library::Msg::Retry),
        ("deselect-all", library::Msg::DeselectAll),
        ("tag-selected", library::Msg::TagSelected),
        ("delete-selected", library::Msg::DeleteSelected),
        ("mark-selected-played", library::Msg::MarkSelected(true)),
        ("mark-selected-unplayed", library::Msg::MarkSelected(false)),
    ] {
        let action = gio::SimpleAction::new(name, None);
        let emit = emit.clone();
        action.connect_activate(move |_action, _parameter| emit.send(msg.clone()));
        actions.add_action(&action);
    }

    // For the list shown, which may have changed since the click
    let select_all = gio::SimpleAction::new("select-all", None);
    select_all.connect_activate({
        let emit = emit.clone();
        let revision = Rc::clone(revision);
        move |_action, _parameter| {
            emit.send(library::Msg::SelectAll {
                revision: revision.get(),
            });
        }
    });
    actions.add_action(&select_all);

    let with_path: [(&str, WithPath); 6] = [
        ("play", library::Msg::Play),
        ("mark-played", |path| library::Msg::MarkPlayed {
            path,
            played: true,
        }),
        ("mark-unplayed", |path| library::Msg::MarkPlayed {
            path,
            played: false,
        }),
        ("show-in-folder", library::Msg::ShowInFolder),
        ("rename", library::Msg::Rename),
        ("delete", library::Msg::Delete),
    ];
    for (name, msg) in with_path {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let emit = emit.clone();
        action.connect_activate(move |_action, parameter| {
            if let Some(path) = parameter.and_then(String::from_variant) {
                emit.send(msg(path));
            }
        });
        actions.add_action(&action);
    }

    let sort_key = gio::SimpleAction::new_stateful(
        "sort-key",
        Some(glib::VariantTy::UINT32),
        &0_u32.to_variant(),
    );
    let descending = gio::SimpleAction::new_stateful(
        "descending",
        Some(glib::VariantTy::BOOLEAN),
        &true.to_variant(),
    );
    sort_key.connect_activate({
        let emit = emit.clone();
        let descending = descending.clone();
        move |_action, parameter| {
            let key = parameter
                .and_then(u32::from_variant)
                .and_then(|index| SORT_KEYS.get(usize::try_from(index).ok()?));
            if let Some((key, _label)) = key {
                emit.send(library::Msg::Sort(Sort {
                    key: *key,
                    descending: descending
                        .state()
                        .and_then(|state| state.get())
                        .unwrap_or(true),
                }));
            }
        }
    });
    descending.connect_activate({
        let emit = emit.clone();
        let sort_key = sort_key.clone();
        move |_action, parameter| {
            let key = sort_key
                .state()
                .and_then(|state| state.get::<u32>())
                .and_then(|index| SORT_KEYS.get(usize::try_from(index).ok()?));
            if let (Some((key, _label)), Some(descending)) =
                (key, parameter.and_then(bool::from_variant))
            {
                emit.send(library::Msg::Sort(Sort {
                    key: *key,
                    descending,
                }));
            }
        }
    });
    actions.add_action(&sort_key);
    actions.add_action(&descending);

    page.insert_action_group("list", Some(&actions));

    (sort_key, descending)
}

/// The page's keys, in the capture phase so that the page sees them before the widget with the
/// focus: the search field, which has it whenever the window opens or comes back, would take
/// Ctrl+A and Delete even when they change nothing in it, and the list Ctrl+A for its own
/// selection model, which has nothing to select. Ctrl+F puts the focus in the search field, whose
/// text GTK selects as it takes it. Ctrl+A and Delete select every demo or delete the selected
/// ones, or go on to the widget with the focus, as [`Key::goes_to_page`] decides from the text
/// field with the focus and the selection the last render showed.
///
/// Escape clears the selection, in the bubble phase instead, as no widget's use of it should be
/// taken: the search's completions and an open menu close with it first.
///
/// On the page rather than the window, so that they're the page's only while the focus is in it,
/// and not while a dialog or another page has it. Nor do they fire while one of the page's
/// popovers has it, such as a demo's menu: GTK takes a key pressed in one through the popover's
/// widgets only.
fn add_shortcuts(
    page: &LibraryPage,
    emit: &Emit,
    revision: &Rc<Cell<u64>>,
    bar: &Rc<Cell<BarLayout>>,
) {
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);

    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>f"),
        Some(gtk::CallbackAction::new(|widget, _args| {
            if let Some(page) = widget.downcast_ref::<LibraryPage>() {
                page.imp().search.grab_focus();
            }
            glib::Propagation::Stop
        })),
    ));
    for (trigger, key) in [
        ("<Control>a", Key::SelectAll),
        ("Delete|KP_Delete", Key::Delete),
    ] {
        shortcuts.add_shortcut(page_key(trigger, key, emit, revision, bar));
    }
    page.add_controller(shortcuts);

    let escape = gtk::ShortcutController::new();
    escape.set_propagation_phase(gtk::PropagationPhase::Bubble);
    escape.add_shortcut(page_key("Escape", Key::Deselect, emit, revision, bar));
    page.add_controller(escape);
}

/// The shortcut that `trigger` gives `key`: the page's message for it, if it goes to the page
fn page_key(
    trigger: &str,
    key: Key,
    emit: &Emit,
    revision: &Rc<Cell<u64>>,
    bar: &Rc<Cell<BarLayout>>,
) -> gtk::Shortcut {
    let emit = emit.clone();
    let revision = Rc::clone(revision);
    let bar = Rc::clone(bar);

    gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string(trigger),
        Some(gtk::CallbackAction::new(move |widget, _args| {
            if !key.goes_to_page(focused_field(widget), bar.get().selecting) {
                return glib::Propagation::Proceed;
            }
            emit.send(match key {
                // The list shown, which the model's may be newer than
                Key::SelectAll => library::Msg::SelectAll {
                    revision: revision.get(),
                },
                Key::Delete => library::Msg::DeleteSelected,
                Key::Deselect => library::Msg::DeselectAll,
            });
            glib::Propagation::Stop
        })),
    )
}

/// The text field with the focus in `widget`'s window, if one has it, counted in characters as
/// GTK's `Editable` counts
fn focused_field(widget: &gtk::Widget) -> Option<TextField> {
    let editable = widget.root()?.focus().and_downcast::<gtk::Editable>()?;
    let position = |position: i32| usize::try_from(position).unwrap_or_default();
    let caret = position(editable.position());

    Some(TextField {
        len: editable.text().chars().count(),
        selection: editable
            .selection_bounds()
            .map_or((caret, caret), |(start, end)| {
                (position(start), position(end))
            }),
    })
}
