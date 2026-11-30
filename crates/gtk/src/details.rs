//! The details of one demo: the header, the demo's data, the play button, and the tabs

use std::{cell::Cell, rc::Rc, sync::Arc};

use adw::{prelude::*, subclass::prelude::*};
use async_channel::Sender;
use fragbook_app::{
    bookmarks,
    clip::{self, ClipResolution},
    format,
    play::{self, PlayOption, PlayState},
    screens::{
        Context, Msg as AppMsg, PageId, PageMsg,
        details::{BookmarkDialog, ClipDialog, ClipFrom, Details, DetailsDialog, Msg, Tab},
        dialogs as dialog_model,
    },
};
use fragbook_core::demo::{
    Demo, DemoEventType,
    analyzer::{GameSummary, UserId},
};
use gtk::{gio, glib};

use crate::{
    alert::{Alert, Appearance},
    dialogs::{self, DemoDialog},
    images::{Images, ThemedTexture},
    pickers,
    players_tab::{Players, PlayersTab},
    rendering::Rendering,
    timeline_tab::{Timeline, TimelineTab},
};

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/details.ui")]
    pub struct DetailsPage {
        #[template_child]
        pub title: gtk::TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub rename: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub header_end: gtk::TemplateChild<crate::header::HeaderEnd>,
        #[template_child]
        pub tags_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub show_in_folder: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub delete: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub breakpoint_bin: gtk::TemplateChild<adw::BreakpointBin>,
        #[template_child]
        pub switcher: gtk::TemplateChild<adw::ViewSwitcher>,
        #[template_child]
        pub info_column: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub play_buttons: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub narrow_actions: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub narrow_tags_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub tag_count: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub tags_popover: gtk::TemplateChild<gtk::Popover>,
        #[template_child]
        pub tag_search: gtk::TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub tag_list: gtk::TemplateChild<gtk::ListBox>,
        #[template_child]
        pub stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub demo_error: gtk::TemplateChild<adw::StatusPage>,
        #[template_child]
        pub thumbnail_stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub thumbnail: gtk::TemplateChild<gtk::Picture>,
        #[template_child]
        pub map: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub info: gtk::TemplateChild<gtk::Grid>,
        #[template_child]
        pub play: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub play_content: gtk::TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub play_menu: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub clip_progress: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub clip_hint: gtk::TemplateChild<gtk::Image>,
        #[template_child]
        pub clip_label: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub tabs: gtk::TemplateChild<adw::ViewStack>,
        #[template_child]
        pub players_stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub bookmark_list: gtk::TemplateChild<gtk::ListBox>,
        #[template_child]
        pub timeline_stack: gtk::TemplateChild<gtk::Stack>,
        /// Whether the page has its narrow layout
        pub narrow: std::cell::Cell<bool>,
        /// Whether the progress of a clip of the demo shows
        pub clip_shown: std::cell::Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DetailsPage {
        const NAME: &'static str = "FragbookDetailsPage";
        type Type = super::DetailsPage;
        type ParentType = adw::NavigationPage;

        fn class_init(class: &mut Self::Class) {
            <crate::header::HeaderEnd as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for DetailsPage {}
    impl WidgetImpl for DetailsPage {}
    impl NavigationPageImpl for DetailsPage {}
}

glib::wrapper! {
    pub struct DetailsPage(ObjectSubclass<imp::DetailsPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DetailsPage {
    /// Shows the play buttons, but in the narrow layout while a clip of the demo records, whose
    /// progress takes their place: beside them, it and its Cancel button needed 343 pixels, more
    /// than the page has, and the progress shrank to "…", and under them, the timeline 26 more
    /// than the window's least height. RCON can't play and no other clip can be recorded
    /// meanwhile, and the page keeps its height.
    fn lay_out_play_row(&self) {
        let imp = self.imp();
        imp.play_buttons
            .set_visible(!(imp.narrow.get() && imp.clip_shown.get()));
    }
}

/// The tab names of the view stack
const fn tab_name(tab: Tab) -> &'static str {
    match tab {
        Tab::Players => "players",
        Tab::Bookmarks => "bookmarks",
        Tab::Timeline => "timeline",
    }
}

fn tab_of(name: &str) -> Option<Tab> {
    [Tab::Players, Tab::Bookmarks, Tab::Timeline]
        .into_iter()
        .find(|tab| tab_name(*tab) == name)
}

/// A tab's halves that wait for the parse
struct Halves {
    error: adw::StatusPage,
}

impl Halves {
    /// Adds a spinner and an error page to `stack`, beside `content`
    fn add_to(stack: &gtk::Stack, content: &gtk::Widget) -> Self {
        let spinner = gtk::Spinner::builder()
            .spinning(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(32)
            .height_request(32)
            .build();
        let error = adw::StatusPage::builder()
            .icon_name("dialog-error-symbolic")
            .title("An Error Occurred While Loading This Demo")
            .build();
        let retry = gtk::Button::builder()
            .label("_Try Again")
            .use_underline(true)
            .halign(gtk::Align::Center)
            .action_name("details.retry")
            .css_classes(["pill"])
            .build();
        error.set_child(Some(&retry));
        stack.add_named(&spinner, Some("loading"));
        stack.add_named(&error, Some("error"));
        stack.add_named(content, Some("content"));

        Self { error }
    }

    fn render(&self, stack: &gtk::Stack, summary: Option<&Result<Arc<GameSummary>, String>>) {
        stack.set_visible_child_name(match summary {
            None => "loading",
            Some(Err(error)) => {
                self.error
                    .set_description(Some(&glib::markup_escape_text(error)));
                "error"
            }
            Some(Ok(_summary)) => "content",
        });
    }
}

/// A bookmark dialog, as shown
struct BookmarkView {
    alert: Alert,
    tick: adw::EntryRow,
    text: adw::EntryRow,
    tick_error: gtk::Label,
    text_error: gtk::Label,
    error: gtk::Label,
}

struct ClipView {
    alert: Alert,
    start: adw::EntryRow,
    end: adw::EntryRow,
    /// The Resolution row, and the Follow row of a SourceTV demo
    options: gtk::ListBox,
    start_error: gtk::Label,
    end_error: gtk::Label,
    length: gtk::Label,
    follow_error: gtk::Label,
    error: gtk::Label,
}

enum DialogView {
    Demo(DemoDialog),
    Bookmark(BookmarkView),
    Clip(ClipView),
    DeleteBookmark(Alert),
}

/// The tag picker as shown: the tags with whether the demo has each, the one offered for
/// creating, and whether a change is being saved
type TagsShown = (Vec<(String, bool)>, Option<String>, bool);

/// A message about the event at an index
type WithIndex = fn(usize) -> Msg;

/// A message about a player
type WithPlayer = fn(UserId) -> Msg;

/// The page and what it shows
pub struct DetailsView {
    page: DetailsPage,
    send: Rc<dyn Fn(Msg)>,
    send_dialog: Rc<dyn Fn(dialog_model::Msg)>,
    images: Rc<Images>,
    players: Players,
    players_halves: Halves,
    timeline: Timeline,
    timeline_halves: Halves,
    shown_demo: Option<Arc<Demo>>,
    shown_tags: Option<TagsShown>,
    /// The info's last row, which the demo's rows go above: it comes with the play stats, which
    /// load apart from the demo
    played_name: gtk::Label,
    played_value: gtk::Label,
    preferred: Rc<Cell<PlayOption>>,
    /// The preferred option the play menu was built for, and whether the demo was played, if
    /// that's known
    menu_for: Cell<Option<(PlayOption, Option<bool>)>>,
    dialog: Option<DialogView>,
    /// The page's `details.*` actions
    actions: gio::SimpleActionGroup,
    /// Set while rendering, so that the view stack's own signal doesn't come back as a click
    rendering: Rendering,
}

impl DetailsView {
    pub fn new(id: PageId, details: &Details, sender: Sender<AppMsg>, images: &Rc<Images>) -> Self {
        let page: DetailsPage = glib::Object::new();
        let imp = page.imp();
        // Until the demo is read, the file's name, which libadwaita needs for the back button
        let name = fragbook_app::format::demo_name(details.path());
        page.set_title(&name);
        imp.title.set_title(&name);
        let send: Rc<dyn Fn(Msg)> = Rc::new(move |msg| {
            // Only fails once the loop has ended, with the window
            let _closed = sender.try_send(AppMsg::Page(id, PageMsg::Details(msg)));
        });
        let send_dialog: Rc<dyn Fn(dialog_model::Msg)> = Rc::new({
            let send = Rc::clone(&send);
            move |msg| send(Msg::Dialog(msg))
        });
        let preferred = Rc::new(Cell::new(PlayOption::default()));
        let rendering = Rendering::default();

        let players = Players::new(&send);
        let players_halves = Halves::add_to(&imp.players_stack, players.widget());
        let timeline = Timeline::new(&send, images);
        let timeline_halves = Halves::add_to(&imp.timeline_stack, timeline.widget());

        add_breakpoint(&page, players.tab(), timeline.tab());
        add_shortcuts(&page, timeline.tab());
        imp.tabs.connect_visible_child_name_notify({
            let send = Rc::clone(&send);
            let rendering = rendering.clone();
            move |tabs| {
                if let Some(tab) = tabs.visible_child_name().as_deref().and_then(tab_of)
                    && !rendering.is_on()
                {
                    send(Msg::Tab(tab));
                }
            }
        });
        imp.tags_popover.connect_show({
            let send = Rc::clone(&send);
            move |_popover| send(Msg::TagsOpened)
        });
        pickers::close_on_stop_search(&imp.tag_search, &imp.tags_popover);
        // Every change, not `search-changed`, which comes late enough for a render to undo
        imp.tag_search.connect_changed({
            let send = Rc::clone(&send);
            move |search| send(Msg::TagSearch(search.text().into()))
        });
        imp.play.connect_clicked({
            let send = Rc::clone(&send);
            let preferred = Rc::clone(&preferred);
            move |_button| send(Msg::Play(preferred.get()))
        });
        let actions = add_actions(&page, &send);

        Self {
            page,
            send,
            send_dialog,
            images: Rc::clone(images),
            players,
            players_halves,
            timeline,
            timeline_halves,
            shown_demo: None,
            shown_tags: None,
            played_name: gtk::Label::builder()
                .label("Played")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
            played_value: gtk::Label::builder()
                .xalign(0.0)
                .selectable(true)
                .wrap(true)
                .build(),
            preferred,
            menu_for: Cell::new(None),
            dialog: None,
            actions,
            rendering,
        }
    }

    pub fn page(&self) -> &adw::NavigationPage {
        self.page.upcast_ref()
    }

    /// Closes the page's dialog, as the page goes: its buttons would talk to a page that's gone
    pub fn close_dialogs(&mut self) {
        match self.dialog.take() {
            Some(DialogView::Demo(dialog)) => dialogs::close(&dialog),
            Some(DialogView::Bookmark(view)) => view.alert.force_close(),
            Some(DialogView::Clip(view)) => view.alert.force_close(),
            Some(DialogView::DeleteBookmark(alert)) => alert.force_close(),
            None => {}
        }
    }

    pub fn header_end(&self) -> crate::header::HeaderEnd {
        self.page.imp().header_end.get()
    }

    pub fn render(&mut self, details: &Details, context: &Context) {
        let imp = self.page.imp();

        match details.demo() {
            None => imp.stack.set_visible_child_name("loading"),
            Some(Err(error)) => {
                imp.demo_error
                    .set_description(Some(&glib::markup_escape_text(error)));
                imp.stack.set_visible_child_name("error");
            }
            Some(Ok(demo)) => {
                imp.stack.set_visible_child_name("demo");
                if !self
                    .shown_demo
                    .as_ref()
                    .is_some_and(|shown| Arc::ptr_eq(shown, demo))
                {
                    self.render_demo(demo);
                    self.shown_demo = Some(Arc::clone(demo));
                }
            }
        }
        let loaded = matches!(details.demo(), Some(Ok(_)));
        imp.tags_button.set_sensitive(loaded);
        // The Rename button and the Delete menu item follow their actions
        self.set_actions_enabled(&["rename", "delete"], details.can_rename_or_delete(context));
        self.set_actions_enabled(&["cancel-clip"], details.can_cancel_clip(context));
        self.set_actions_enabled(
            &["record-clip", "record-clip-event", "record-clip-highlight"],
            details.can_record_clip(context),
        );
        self.render_clip(details, context);

        self.rendering.during(|| {
            if imp.tabs.visible_child_name().as_deref() != Some(tab_name(details.tab())) {
                imp.tabs.set_visible_child_name(tab_name(details.tab()));
            }
        });

        self.players_halves
            .render(&imp.players_stack, details.summary());
        self.timeline_halves
            .render(&imp.timeline_stack, details.summary());
        if let Some(Ok(summary)) = details.summary() {
            self.players
                .render(details, summary, &self.images, &self.send);
            self.timeline.render(details, summary, &self.send);
        }

        self.render_played(details);
        self.render_play(details, context);
        self.render_tags(details);
        self.render_dialog(details, context);
    }

    /// The recording of the demo's clip, while one runs
    fn render_clip(&self, details: &Details, context: &Context) {
        let imp = self.page.imp();
        let status = &context.clip;
        let text = status
            .is_recording(details.path())
            .then(|| status.progress_text())
            .flatten();
        imp.clip_progress.set_visible(text.is_some());
        imp.clip_shown.set(text.is_some());
        self.page.lay_out_play_row();
        if let Some(text) = text
            && imp.clip_label.label() != text
        {
            imp.clip_label.set_label(&text);
        }
        imp.clip_hint.set_visible(status.hint().is_some());
        // Setting a tooltip queries the pointer, a round trip to the X server, and every message
        // renders
        if imp.clip_hint.tooltip_text().as_deref() != status.hint() {
            imp.clip_hint.set_tooltip_text(status.hint());
        }
    }

    fn set_actions_enabled(&self, names: &[&str], enabled: bool) {
        for name in names {
            if let Some(action) = self
                .actions
                .lookup_action(name)
                .and_downcast::<gio::SimpleAction>()
            {
                action.set_enabled(enabled);
            }
        }
    }

    fn render_demo(&self, demo: &Demo) {
        let imp = self.page.imp();
        self.page.set_title(&demo.name);
        imp.title.set_title(&demo.name);
        imp.title.set_subtitle(&demo.map_name);

        self.images
            .show_thumbnail(&demo.map_name, &imp.thumbnail_stack, &imp.thumbnail);
        imp.map.set_label(&demo.map_name);

        while let Some(child) = imp.info.first_child() {
            imp.info.remove(&child);
        }
        let rows = [
            ("Client", demo.client_name.clone(), false),
            ("Server", demo.server_name.clone(), true),
            (
                "Recorded",
                crate::library::format_date(demo.birthtime),
                false,
            ),
            ("Size", format::file_size(demo.filesize), false),
            (
                "Playback time",
                format::duration(f64::from(demo.playback_time)),
                false,
            ),
        ];
        let played_row = i32::try_from(rows.len()).unwrap_or(i32::MAX);
        for (row, (name, value, monospace)) in (0..).zip(rows) {
            imp.info.attach(
                &gtk::Label::builder()
                    .label(name)
                    .xalign(0.0)
                    .css_classes(["dim-label"])
                    .build(),
                0,
                row,
                1,
                1,
            );
            let value = gtk::Label::builder()
                .label(value)
                .use_markup(false)
                .xalign(0.0)
                .selectable(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .build();
            if monospace {
                value.add_css_class("monospace");
            }
            imp.info.attach(&value, 1, row, 1, 1);
        }
        imp.info.attach(&self.played_name, 0, played_row, 1, 1);
        imp.info.attach(&self.played_value, 1, played_row, 1, 1);

        set_tag_count(imp, demo.tags.len());
        self.render_bookmarks(demo);
    }

    fn render_bookmarks(&self, demo: &Demo) {
        let list = &self.page.imp().bookmark_list;
        list.remove_all();
        list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("No bookmarks")
                .css_classes(["dim-label"])
                .margin_top(12)
                .margin_bottom(12)
                .build(),
        ));

        for (index, event) in (0_u32..).zip(&demo.events) {
            let row = adw::ActionRow::builder()
                .title(event.value.as_str())
                .subtitle(format!("Tick {}", event.tick))
                .use_markup(false)
                .build();
            let prefix: gtk::Widget = match event.name {
                DemoEventType::Bookmark => {
                    gtk::Image::from_icon_name("bookmark-new-symbolic").upcast()
                }
                DemoEventType::Killstreak => {
                    ThemedTexture::picture(self.images.killstreak_icon().as_ref()).upcast()
                }
            };
            row.add_prefix(&prefix);
            let record = gtk::Button::builder()
                .icon_name("media-record-symbolic")
                .tooltip_text("Record Clip…")
                .valign(gtk::Align::Center)
                .action_name("details.record-clip-event")
                .action_target(&index.to_variant())
                .css_classes(["flat"])
                .build();
            row.add_suffix(&record);
            if bookmarks::can_edit(event) {
                let edit = gtk::Button::builder()
                    .icon_name("document-edit-symbolic")
                    .tooltip_text("Edit…")
                    .valign(gtk::Align::Center)
                    .action_name("details.edit-bookmark")
                    .action_target(&index.to_variant())
                    .css_classes(["flat"])
                    .build();
                row.add_suffix(&edit);
            }
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Delete…")
                .valign(gtk::Align::Center)
                .action_name("details.delete-bookmark")
                .action_target(&index.to_variant())
                .css_classes(["flat"])
                .build();
            row.add_suffix(&delete);
            list.append(&row);
        }
    }

    /// When the demo was last played, once the play history has said
    fn render_played(&self, details: &Details) {
        let now = fragbook_core::backend::unix_now();
        let (text, tooltip) = match details.plays() {
            None => (String::new(), None),
            Some(Ok(stats)) => (play::played_value(stats, now), None),
            Some(Err(error)) => ("Unknown".to_owned(), Some(error.as_str())),
        };
        if self.played_value.label() != text {
            self.played_value.set_label(&text);
        }
        self.played_value.set_tooltip_text(tooltip);
    }

    fn render_play(&self, details: &Details, context: &Context) {
        let imp = self.page.imp();
        let preferred = context.settings.preferred_play_option;
        let rcon = context.rcon_unavailable();
        let connected = rcon.is_none();
        let button = details.play_button();
        self.preferred.set(preferred);

        imp.play_content.set_label(preferred.label());
        imp.play_content.set_icon_name(match button.state() {
            PlayState::Ready => "media-playback-start-symbolic",
            PlayState::Running => "content-loading-symbolic",
            PlayState::Done {
                succeeded: true, ..
            } => "object-select-symbolic",
            PlayState::Done {
                succeeded: false, ..
            } => "dialog-error-symbolic",
        });
        imp.play
            .set_sensitive(button.is_enabled(preferred, connected));
        imp.play
            .set_tooltip_text(preferred.unavailable_reason(rcon));
        // Gray while the option can't run, as DemoMan's, rather than a faded blue; the menu
        // beside it stays blue, as its option can
        if preferred.is_available(connected) {
            imp.play.add_css_class("suggested-action");
        } else {
            imp.play.remove_css_class("suggested-action");
        }

        // A new menu would close the one that's open, and every message renders
        let played = match details.plays() {
            Some(Ok(stats)) => Some(stats.is_played()),
            None | Some(Err(_)) => None,
        };
        if self.menu_for.get() == Some((preferred, played)) {
            imp.play_menu.set_sensitive(button.is_menu_enabled());
            return;
        }
        self.menu_for.set(Some((preferred, played)));
        let other = preferred.other();
        let menu = gio::Menu::new();
        let item = gio::MenuItem::new(Some(other.label()), None);
        item.set_action_and_target_value(Some("details.play"), Some(&other.key().to_variant()));
        menu.append_item(&item);
        // The mark that changes something, or both while the play history hasn't said
        let marks = gio::Menu::new();
        if played != Some(true) {
            marks.append(Some("Mark as _Played"), Some("details.mark-played"));
        }
        if played != Some(false) {
            marks.append(Some("Mark as _Unplayed"), Some("details.mark-unplayed"));
        }
        menu.append_section(None, &marks);
        let clips = gio::Menu::new();
        clips.append(Some("_Record Clip…"), Some("details.record-clip"));
        menu.append_section(None, &clips);
        imp.play_menu.set_menu_model(Some(&menu));
        imp.play_menu.set_sensitive(button.is_menu_enabled());
    }

    fn render_tags(&mut self, details: &Details) {
        let imp = self.page.imp();
        let (options, create) = details.tag_options();
        let saving = details.is_writing();
        let shown = (options, create, saving);
        if self.shown_tags.as_ref() == Some(&shown) {
            return;
        }

        imp.tag_list.remove_all();
        let (options, create, saving) = &shown;
        for (tag, on) in options {
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.set_opacity(if *on { 1.0 } else { 0.0 });
            let row = adw::ActionRow::builder()
                .title(tag.as_str())
                .use_markup(false)
                .activatable(true)
                .sensitive(!saving)
                .build();
            row.add_prefix(&check);
            row.connect_activated({
                let send = Rc::clone(&self.send);
                let tag = tag.clone();
                move |_row| send(Msg::ToggleTag(tag.clone()))
            });
            imp.tag_list.append(&row);
        }
        if let Some(create) = create {
            let row = adw::ActionRow::builder()
                .title(format!("+ Create {create}"))
                .use_markup(false)
                .activatable(true)
                .sensitive(!saving)
                .build();
            row.connect_activated({
                let send = Rc::clone(&self.send);
                let create = create.clone();
                move |_row| send(Msg::CreateTag(create.clone()))
            });
            imp.tag_list.append(&row);
        }
        if imp.tag_search.text() != details.tag_search() {
            imp.tag_search.set_text(details.tag_search());
        }
        set_tag_count(imp, details.tags().len());
        self.shown_tags = Some(shown);
    }

    fn render_dialog(&mut self, details: &Details, context: &Context) {
        let parent: gtk::Widget = self.page.clone().upcast();
        let model = details.dialog();
        let num_ticks = details
            .demo()
            .and_then(|demo| demo.as_ref().ok())
            .map_or(0, |demo| demo.num_ticks);

        // A view of another kind than the model's goes
        let keep = matches!(
            (&self.dialog, model),
            (Some(DialogView::Demo(_)), Some(DetailsDialog::Demo(_)))
                | (
                    Some(DialogView::Bookmark(_)),
                    Some(DetailsDialog::Bookmark(_))
                )
                | (Some(DialogView::Clip(_)), Some(DetailsDialog::Clip(_)))
                | (
                    Some(DialogView::DeleteBookmark(_)),
                    Some(DetailsDialog::DeleteBookmark { .. })
                )
        );
        if !keep {
            self.close_dialogs();
        }

        match model {
            Some(DetailsDialog::Demo(dialog)) => {
                let mut view = match self.dialog.take() {
                    Some(DialogView::Demo(view)) => Some(view),
                    _ => None,
                };
                dialogs::render_demo_dialog(
                    &mut view,
                    Some(dialog),
                    context.settings.skip_trash,
                    &parent,
                    &self.send_dialog,
                );
                self.dialog = view.map(DialogView::Demo);
            }
            Some(DetailsDialog::Bookmark(dialog)) => {
                if self.dialog.is_none() {
                    self.dialog = Some(DialogView::Bookmark(self.bookmark_view(dialog, &parent)));
                }
                if let Some(DialogView::Bookmark(view)) = &self.dialog {
                    render_bookmark(view, dialog, num_ticks, details.is_writing());
                }
            }
            Some(DetailsDialog::Clip(dialog)) => {
                if let Some(Ok(summary)) = details.summary() {
                    if self.dialog.is_none() {
                        self.dialog =
                            Some(DialogView::Clip(self.clip_view(dialog, summary, &parent)));
                    }
                    if let Some(DialogView::Clip(view)) = &self.dialog {
                        let unavailable = details.clip_unavailable(context);
                        render_clip_dialog(view, dialog, summary, unavailable);
                    }
                }
            }
            Some(DetailsDialog::DeleteBookmark {
                question, deleting, ..
            }) => {
                if self.dialog.is_none() {
                    let alert = dialogs::alert(
                        "Delete Bookmark?",
                        question,
                        "_Delete",
                        Appearance::Destructive,
                        &self.send_dialog,
                    );
                    alert.present(Some(&parent));
                    self.dialog = Some(DialogView::DeleteBookmark(alert));
                }
                if let Some(DialogView::DeleteBookmark(alert)) = &self.dialog {
                    alert.set_confirm_enabled(!deleting && !details.is_writing());
                }
            }
            None => {}
        }
    }

    fn bookmark_view(&self, dialog: &BookmarkDialog, parent: &gtk::Widget) -> BookmarkView {
        let alert = dialogs::alert(
            dialog.title(),
            "",
            "_Save",
            Appearance::Suggested,
            &self.send_dialog,
        );
        let tick = tick_row("Tick", dialog.tick(), Msg::BookmarkTick, &self.send);
        let text = adw::EntryRow::builder()
            .title("Bookmark text")
            .text(dialog.text())
            .activates_default(true)
            .build();
        text.connect_changed({
            let send = Rc::clone(&self.send);
            move |entry| send(Msg::BookmarkText(entry.text().into()))
        });

        let (tick_error, text_error, error) = (
            dialogs::error_label(),
            dialogs::error_label(),
            dialogs::error_label(),
        );
        for (row, row_error) in [(&tick, &tick_error), (&text, &text_error)] {
            alert.extra().append(&dialogs::boxed_list(row));
            alert.extra().append(row_error);
        }
        alert.extra().append(&error);
        alert.present(Some(parent));

        BookmarkView {
            alert,
            tick,
            text,
            tick_error,
            text_error,
            error,
        }
    }
}

impl DetailsView {
    fn clip_view(
        &self,
        dialog: &ClipDialog,
        summary: &GameSummary,
        parent: &gtk::Widget,
    ) -> ClipView {
        let alert = dialogs::alert(
            "Record Clip",
            &format!(
                "TF2 plays the demo and records the clip at {} frames a second, to your Videos \
                 folder. It runs slower than the demo while it records.",
                clip::FPS
            ),
            "_Record",
            Appearance::Suggested,
            &self.send_dialog,
        );
        let start = tick_row("Start tick", dialog.start(), Msg::ClipStart, &self.send);
        let end = tick_row("End tick", dialog.end(), Msg::ClipEnd, &self.send);

        let (start_error, end_error, error) = (
            dialogs::error_label(),
            dialogs::error_label(),
            dialogs::error_label(),
        );
        // In the end's row rather than a line of its own, which a SourceTV demo's dialog, with
        // an error, has no room for in a window of the least height
        let length = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["dim-label"])
            .build();
        end.add_suffix(&length);
        for (row, row_error) in [(&start, &start_error), (&end, &end_error)] {
            alert.extra().append(&dialogs::boxed_list(row));
            alert.extra().append(row_error);
        }

        let resolution = {
            let send = Rc::clone(&self.send);
            dialogs::choice_row(
                "Resolution",
                &ClipResolution::ALL.map(ClipResolution::label),
                ClipResolution::ALL
                    .iter()
                    .position(|&resolution| resolution == dialog.resolution()),
                move |index| {
                    if let Some(&picked) = ClipResolution::ALL.get(index) {
                        send(Msg::ClipResolution(picked));
                    }
                },
            )
        };
        let options = dialogs::boxed_list(&resolution);
        alert.extra().append(&options);
        // A SourceTV demo's camera goes wherever SourceTV's did, so its clip can follow a player
        let follow_error = dialogs::error_label();
        if summary.is_stv {
            let choices = clip::follow_choices(summary);
            let names: Vec<&str> = choices.iter().map(|(name, _)| name.as_str()).collect();
            let shown = choices
                .iter()
                .position(|&(_, follow)| follow == dialog.follow());
            let follows: Vec<_> = choices.iter().map(|&(_, follow)| follow).collect();
            let send = Rc::clone(&self.send);
            let row = dialogs::choice_row("Follow", &names, shown, move |index| {
                if let Some(&follow) = follows.get(index) {
                    send(Msg::ClipFollow(follow));
                }
            });
            options.prepend(&row);
            alert.extra().append(&follow_error);
        }
        alert.extra().append(&error);
        alert.present(Some(parent));

        ClipView {
            alert,
            start,
            end,
            options,
            start_error,
            end_error,
            length,
            follow_error,
            error,
        }
    }
}

/// A row for a tick, `text` at first, whose edits are sent as `msg`
fn tick_row(
    title: &str,
    text: &str,
    msg: fn(String) -> Msg,
    send: &Rc<dyn Fn(Msg)>,
) -> adw::EntryRow {
    let row = adw::EntryRow::builder()
        .title(title)
        .text(text)
        .input_purpose(gtk::InputPurpose::Digits)
        .activates_default(true)
        .build();
    let send = Rc::clone(send);
    row.connect_changed(move |entry| send(msg(entry.text().into())));
    row
}

/// Renders the clip dialog, which can't record while it's `unavailable`, as when RCON went away
fn render_clip_dialog(
    view: &ClipView,
    dialog: &ClipDialog,
    summary: &GameSummary,
    unavailable: Option<&str>,
) {
    if view.start.text() != dialog.start() {
        view.start.set_text(dialog.start());
    }
    if view.end.text() != dialog.end() {
        view.end.set_text(dialog.end());
    }
    let check = dialog.check(summary);
    let errors = check.field_errors();
    dialogs::show_error(&view.start_error, errors.start);
    dialogs::show_error(&view.end_error, errors.end);
    dialogs::show_error(&view.follow_error, check.follow_error());
    // Why the last start failed first: the recording it let go runs a moment more
    dialogs::show_error(&view.error, dialog.error().or(unavailable));
    let length = check.length().unwrap_or_default();
    view.length.set_label(&length);
    view.length.set_visible(!length.is_empty());
    view.alert
        .set_confirm_enabled(check.can_record() && unavailable.is_none());
    // The request has the fields as they were while the recording starts, which may take TF2 a
    // few seconds
    let starting = dialog.starting();
    for row in [
        view.start.upcast_ref::<gtk::Widget>(),
        view.end.upcast_ref(),
        view.options.upcast_ref(),
    ] {
        row.set_sensitive(!starting);
    }
    view.alert
        .set_confirm_label(if starting { "Starting…" } else { "_Record" });
    view.alert.set_canceling(dialog.canceling());
}

fn render_bookmark(view: &BookmarkView, dialog: &BookmarkDialog, num_ticks: u32, writing: bool) {
    if view.tick.text() != dialog.tick() {
        view.tick.set_text(dialog.tick());
    }
    if view.text.text() != dialog.text() {
        view.text.set_text(dialog.text());
    }
    dialogs::show_error(&view.tick_error, dialog.tick_error(num_ticks));
    dialogs::show_error(&view.text_error, dialog.text_error());
    dialogs::show_error(&view.error, dialog.error());
    view.alert
        .set_confirm_enabled(dialog.can_save(num_ticks) && !writing);
}

/// Below this width the page has its narrow layout. The wide one needs about 635 pixels at the
/// default text size, for its thumbnail beside the info; `sp` grows with the text.
const NARROW_PAGE: &str = "max-width: 720sp";

/// Gives the page its narrow layout below [`NARROW_PAGE`]: no thumbnail, which would leave the
/// tabs no height, the header bar's actions on the demo below the play button, where they fit, a
/// clip's progress in the play button's place, the tabs' narrow switcher, and the tabs' own
/// narrow layouts
fn add_breakpoint(page: &DetailsPage, players: &PlayersTab, timeline: &TimelineTab) {
    let imp = page.imp();
    let follow = {
        let page = page.downgrade();
        let players = players.downgrade();
        let timeline = timeline.downgrade();
        move |narrow| {
            if let Some(players) = players.upgrade() {
                players.set_narrow(narrow);
            }
            if let Some(timeline) = timeline.upgrade() {
                timeline.set_narrow(narrow);
            }
            // The tag picker goes with the button that shows
            let Some(page) = page.upgrade() else {
                return;
            };
            let imp = page.imp();
            imp.narrow.set(narrow);
            page.lay_out_play_row();
            let (from, to) = if narrow {
                (&imp.tags_button, &imp.narrow_tags_button)
            } else {
                (&imp.narrow_tags_button, &imp.tags_button)
            };
            from.set_popover(None::<&gtk::Popover>);
            to.set_popover(Some(&*imp.tags_popover));
        }
    };
    let Some(breakpoint) = crate::breakpoint::narrow(NARROW_PAGE, follow) else {
        return;
    };
    let hidden = false.to_value();
    for widget in [
        imp.thumbnail_stack.upcast_ref::<gtk::Widget>(),
        imp.map.upcast_ref(),
        imp.rename.upcast_ref(),
        imp.tags_button.upcast_ref(),
        imp.show_in_folder.upcast_ref(),
        imp.delete.upcast_ref(),
    ] {
        breakpoint.add_setter(widget, "visible", Some(&hidden));
    }
    breakpoint.add_setter(&*imp.narrow_actions, "visible", Some(&true.to_value()));

    // The play button lines up with the thumbnail's bottom in the wide layout, and has nothing
    // to line up with here
    breakpoint.add_setter(&*imp.info_column, "spacing", Some(&12.to_value()));
    // As wide as the page has room for at its narrowest: the breakpoint bin measures the page's
    // minimum height with each widget at its own minimum width, where the info's labels wrap onto
    // more lines, which made the page taller than the window's 480
    breakpoint.add_setter(&*imp.info_column, "width-request", Some(&300.to_value()));
    breakpoint.add_setter(
        &*imp.switcher,
        "policy",
        Some(&adw::ViewSwitcherPolicy::Narrow.to_value()),
    );
    imp.breakpoint_bin.add_breakpoint(breakpoint);
}

/// The page's keys, in the capture phase as the library's are, so that the page sees them before
/// the widget with the focus: Ctrl+F puts the focus in the timeline's search while the timeline
/// shows, and goes on to the widget with the focus otherwise, as on another tab or while the
/// parse loads.
///
/// On the page rather than the tab, which would see keys only while the focus is in it, and not
/// while the switcher's button that showed it has it. They don't fire while a dialog or one of
/// the page's popovers has the focus.
fn add_shortcuts(page: &DetailsPage, timeline: &TimelineTab) {
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);

    // The tab is the page's, and holds nothing of it, so this makes no cycle
    let timeline = timeline.clone();
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>f"),
        Some(gtk::CallbackAction::new(move |_widget, _args| {
            // Stop if it took the focus, else on to the widget with the focus
            glib::Propagation::from(timeline.focus_search())
        })),
    ));
    page.add_controller(shortcuts);
}

/// The number of the demo's tags, on the tag button, which the narrow layout's follows
fn set_tag_count(imp: &imp::DetailsPage, count: usize) {
    imp.tag_count.set_label(&count.to_string());
}

/// Installs the page's `details.*` actions, and returns them
fn add_actions(page: &DetailsPage, send: &Rc<dyn Fn(Msg)>) -> gio::SimpleActionGroup {
    let actions = gio::SimpleActionGroup::new();

    for (name, msg) in [
        ("rename", Msg::Rename),
        ("delete", Msg::Delete),
        ("show-in-folder", Msg::ShowInFolder),
        ("retry", Msg::Retry),
        ("contribute-thumbnail", Msg::ContributeThumbnail),
        ("add-bookmark", Msg::AddBookmark),
        ("mark-played", Msg::MarkPlayed(true)),
        ("mark-unplayed", Msg::MarkPlayed(false)),
        ("record-clip", Msg::RecordClip(None)),
        ("cancel-clip", Msg::CancelClip),
    ] {
        let action = gio::SimpleAction::new(name, None);
        let send = Rc::clone(send);
        action.connect_activate(move |_action, _parameter| send(msg.clone()));
        actions.add_action(&action);
    }

    let with_index: [(&str, WithIndex); 4] = [
        ("edit-bookmark", Msg::EditBookmark),
        ("delete-bookmark", Msg::DeleteBookmark),
        ("record-clip-event", |index| {
            Msg::RecordClip(Some(ClipFrom::Event(index)))
        }),
        ("record-clip-highlight", |index| {
            Msg::RecordClip(Some(ClipFrom::Highlight(index)))
        }),
    ];
    for (name, msg) in with_index {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::UINT32));
        let send = Rc::clone(send);
        action.connect_activate(move |_action, parameter| {
            if let Some(index) = parameter
                .and_then(u32::from_variant)
                .and_then(|index| usize::try_from(index).ok())
            {
                send(msg(index));
            }
        });
        actions.add_action(&action);
    }

    let with_player: [(&str, WithPlayer); 2] = [
        ("steam-profile", Msg::SteamProfile),
        ("copy-steam-id", Msg::CopySteamId),
    ];
    for (name, msg) in with_player {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::UINT16));
        let send = Rc::clone(send);
        action.connect_activate(move |_action, parameter| {
            if let Some(user_id) = parameter.and_then(u16::from_variant) {
                send(msg(user_id.into()));
            }
        });
        actions.add_action(&action);
    }

    let play = gio::SimpleAction::new("play", Some(glib::VariantTy::STRING));
    play.connect_activate({
        let send = Rc::clone(send);
        move |_action, parameter| {
            let option = parameter
                .and_then(String::from_variant)
                .and_then(|key| PlayOption::from_key(&key));
            if let Some(option) = option {
                send(Msg::Play(option));
            }
        }
    });
    actions.add_action(&play);

    page.insert_action_group("details", Some(&actions));
    actions
}
