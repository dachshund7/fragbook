//! The views of the app's state: the window and its pages, which follow the model's stack, and
//! the dialogs that belong to no page
//!
//! Each page carries its ID as its tag, so that a page the toolkit pops (the back button,
//! Escape, a swipe) can be reported as [`Msg::Popped`].

use std::{
    cell::Cell,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use async_channel::Sender;
use fragbook_app::{
    screens::{App, Effect, Msg, Page, PageId, Route, Target, UiEffect, add_folder},
    services::Services,
    settings::ColorScheme,
};
use gtk::{gio, glib};

use crate::{
    details::DetailsView,
    dialogs,
    images::Images,
    library::LibraryView,
    rcon_pages::{RconConsoleView, RconSetupView},
    settings::SettingsView,
    watch::FolderWatch,
    window::Window,
    window_state,
};

enum PageView {
    Library(Box<LibraryView>),
    Details(Box<DetailsView>),
    RconSetup(RconSetupView),
    RconConsole(RconConsoleView),
}

impl PageView {
    fn page(&self) -> &adw::NavigationPage {
        match self {
            Self::Library(library) => library.page(),
            Self::Details(details) => details.page(),
            Self::RconSetup(setup) => setup.page(),
            Self::RconConsole(console) => console.page(),
        }
    }

    fn header_end(&self) -> crate::header::HeaderEnd {
        match self {
            Self::Library(library) => library.header_end(),
            Self::Details(details) => details.header_end(),
            Self::RconSetup(setup) => setup.header_end(),
            Self::RconConsole(console) => console.header_end(),
        }
    }
}

pub struct Ui {
    services: Rc<Services>,
    sender: Sender<Msg>,
    window: Window,
    images: Rc<Images>,
    pages: Vec<(PageId, PageView)>,
    add_folder: Option<dialogs::AddFolderView>,
    settings: Option<SettingsView>,
    search_syntax: Option<dialogs::SearchSyntax>,
    watch: FolderWatch,
    first_launch_asked: bool,
    /// The style last applied, since applying one restyles every widget
    color_scheme: Option<ColorScheme>,
    /// The deadline the timer is set for, and its source
    timer: Option<(Instant, glib::SourceId)>,
    /// Set once the window's close request has passed
    closed: Rc<Cell<bool>>,
}

impl Ui {
    pub fn new(gtk_app: &adw::Application, services: Rc<Services>, sender: Sender<Msg>) -> Self {
        let window = Window::new(gtk_app);
        window_state::restore(&window);
        let closed = Rc::new(Cell::new(false));
        window.connect_close_request({
            let closed = Rc::clone(&closed);
            move |window| {
                window_state::save(window);
                closed.set(true);
                glib::Propagation::Proceed
            }
        });
        add_window_actions(&window, &sender);
        // The folders may have changed while the app was in the background, where a share or a
        // future WinUI app has no watch
        window.connect_is_active_notify({
            let sender = sender.clone();
            move |window| {
                if window.is_active() {
                    let _closed = sender.try_send(Msg::Refresh);
                }
            }
        });

        window.navigation().connect_popped({
            let sender = sender.clone();
            move |_navigation, page| {
                if let Some(id) = page.tag().and_then(|tag| tag.parse().ok()) {
                    let _closed = sender.try_send(Msg::Popped(id));
                }
            }
        });

        Self {
            services,
            watch: FolderWatch::new(sender.clone()),
            sender,
            window,
            images: Rc::new(Images::default()),
            pages: Vec::new(),
            add_folder: None,
            settings: None,
            search_syntax: None,
            first_launch_asked: false,
            color_scheme: None,
            timer: None,
            closed,
        }
    }

    /// Whether the window has closed, after which nothing renders
    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn settings_moved_aside(&self, path: &Path) {
        dialogs::settings_moved_aside(path, self.window.upcast_ref());
    }

    pub fn render(&mut self, app: &App) {
        let context = app.context();
        // Before the first render presents the window, so that it doesn't show in the wrong style
        let scheme = context.settings.color_scheme;
        if self.color_scheme != Some(scheme) {
            adw::StyleManager::default().set_color_scheme(match scheme {
                // libadwaita's own default: the system's preference, else light
                ColorScheme::System => adw::ColorScheme::Default,
                ColorScheme::Light => adw::ColorScheme::ForceLight,
                ColorScheme::Dark => adw::ColorScheme::ForceDark,
            });
            self.color_scheme = Some(scheme);
        }

        self.watch.set_folders(&context.settings.demo_dirs);

        self.render_stack(app);
        for (id, view) in &mut self.pages {
            match (&mut *view, app.page(*id)) {
                (PageView::Library(view), Some(Page::Library(library))) => {
                    view.render(library, context);
                }
                (PageView::Details(view), Some(Page::Details(details))) => {
                    view.render(details, context);
                }
                (PageView::RconSetup(view), Some(Page::RconSetup(setup))) => {
                    view.render(setup, context);
                }
                (PageView::RconConsole(view), Some(Page::RconConsole(console))) => {
                    view.render(console);
                }
                _ => continue,
            }
            view.header_end().render(&context.rcon);
        }

        match (&self.add_folder, app.add_folder()) {
            (None, Some(model)) => {
                let sender = self.sender.clone();
                let view =
                    dialogs::AddFolderView::new(model, self.window.upcast_ref(), move |msg| {
                        let _closed = sender.try_send(Msg::AddFolder(msg));
                    });
                view.render(model, &context.settings.demo_dirs);
                self.add_folder = Some(view);
            }
            (Some(view), Some(model)) => view.render(model, &context.settings.demo_dirs),
            (Some(view), None) => {
                view.close();
                self.add_folder = None;
            }
            (None, None) => {}
        }

        // A dialog that closed itself is gone even where the model opened it again, in the
        // batch that also had its message saying it closed
        if self.settings.as_ref().is_some_and(SettingsView::is_closed) {
            self.settings = None;
        }
        if self
            .search_syntax
            .as_ref()
            .is_some_and(dialogs::SearchSyntax::is_closed)
        {
            self.search_syntax = None;
        }
        match (&mut self.settings, app.is_settings_open()) {
            (None, true) => {
                let mut view = SettingsView::open(self.window.upcast_ref(), &self.sender);
                view.render(&context.settings);
                self.settings = Some(view);
            }
            (Some(view), true) => view.render(&context.settings),
            (Some(view), false) => {
                view.close();
                self.settings = None;
            }
            (None, false) => {}
        }

        match (&self.search_syntax, app.is_search_syntax_open()) {
            (None, true) => {
                let sender = self.sender.clone();
                self.search_syntax = Some(dialogs::search_syntax(
                    self.window.upcast_ref(),
                    move || {
                        let _closed = sender.try_send(Msg::ShowSearchSyntax(false));
                    },
                ));
            }
            (Some(dialog), false) => {
                dialog.close();
                self.search_syntax = None;
            }
            _ => {}
        }

        if let Some(imported) = app.first_launch_import()
            && !self.first_launch_asked
        {
            self.first_launch_asked = true;
            let sender = self.sender.clone();
            dialogs::first_launch(imported, self.window.upcast_ref(), move |import| {
                let _closed = sender.try_send(Msg::FirstLaunch { import });
            });
        }
    }

    /// Pops the pages the model no longer has and pushes the new ones
    fn render_stack(&mut self, app: &App) {
        let navigation = self.window.navigation();
        let model = app.pages();
        let kept = self
            .pages
            .iter()
            .zip(model)
            .take_while(|((view_id, _view), (model_id, _page))| view_id == model_id)
            .count();

        if kept < self.pages.len() {
            for (_id, view) in self.pages.get_mut(kept..).unwrap_or_default() {
                match view {
                    PageView::Library(library) => library.close_dialogs(),
                    PageView::Details(details) => details.close_dialogs(),
                    PageView::RconSetup(_) | PageView::RconConsole(_) => {}
                }
            }
            self.pages.truncate(kept);
            if let Some((_id, view)) = self.pages.last() {
                navigation.pop_to_page(view.page());
            }
        }

        let first_render = self.pages.is_empty();
        for (id, page) in model.get(kept..).unwrap_or_default() {
            let view = match page {
                Page::Library(_) => PageView::Library(Box::new(LibraryView::new(
                    *id,
                    self.sender.clone(),
                    &self.images,
                ))),
                Page::Details(details) => PageView::Details(Box::new(DetailsView::new(
                    *id,
                    details,
                    self.sender.clone(),
                    &self.images,
                ))),
                Page::RconSetup(_) => PageView::RconSetup(RconSetupView::new(*id, &self.sender)),
                Page::RconConsole(_) => {
                    PageView::RconConsole(RconConsoleView::new(*id, self.sender.clone()))
                }
            };
            view.page().set_tag(Some(&id.to_string()));
            if !first_render {
                navigation.push(view.page());
            }
            self.pages.push((*id, view));
        }

        // The pages a launch starts with appear at once, without an animation
        if first_render {
            let pages: Vec<adw::NavigationPage> = self
                .pages
                .iter()
                .map(|(_id, view)| view.page().clone())
                .collect();
            navigation.replace(&pages);
        }
    }

    pub fn run(&self, effect: Effect) {
        match effect {
            Effect::Request { target, request } => {
                let reply = self.services.run(request.clone());
                let sender = self.sender.clone();
                glib::spawn_future_local(async move {
                    // A task that panicked or was canceled still answers, so that nothing
                    // waits for it
                    let reply = reply.await.unwrap_or_else(|error| {
                        log::error!("A request failed: {error}");
                        request.failed(&error.to_string())
                    });
                    let _closed = sender.send(Msg::Reply(target, reply)).await;
                });
            }
            Effect::Ui { target, effect } => self.run_ui(target, effect),
        }
    }

    fn run_ui(&self, target: Target, effect: UiEffect) {
        let window = &self.window;
        let log_error = |what: &'static str| {
            move |result: Result<(), glib::Error>| {
                if let Err(error) = result {
                    log::error!("Could not {what}: {error}");
                }
            }
        };

        match effect {
            UiEffect::Copy(text) => window.clipboard().set_text(&text),
            UiEffect::OpenUri(uri) => gtk::UriLauncher::new(&uri).launch(
                Some(window),
                gio::Cancellable::NONE,
                log_error("open a link"),
            ),
            UiEffect::ShowInFolder(path) => show_in_folder(window, &path, "the demo"),
            UiEffect::PickFolder => self.pick_folder(),
            UiEffect::SetSearchText { text, caret } => {
                if let Target::Page(id) = target
                    && let Some((_id, PageView::Library(view))) =
                        self.pages.iter().find(|(page_id, _view)| *page_id == id)
                {
                    view.set_search_text(&text, caret);
                }
            }
            UiEffect::Notify(text) => window.toasts().add_toast(
                adw::Toast::builder()
                    .title(text)
                    .use_markup(false)
                    .timeout(5)
                    .build(),
            ),
            UiEffect::ClipSaved(path) => {
                let toast = adw::Toast::builder()
                    .title("Clip saved")
                    .button_label("Show in Folder")
                    .timeout(10)
                    .build();
                let weak = window.downgrade();
                toast.connect_button_clicked(move |_toast| {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    show_in_folder(&window, &path, "the clip");
                });
                window.toasts().add_toast(toast);
            }
        }
    }

    fn pick_folder(&self) {
        let start = fragbook_app::settings::tf2_demo_dir()
            .map(|dir| gio::File::for_path(dir.path))
            .or_else(|| glib::home_dir().to_str().map(gio::File::for_path));
        let dialog = gtk::FileDialog::builder()
            .title("Choose a Demo Folder")
            .modal(true)
            .build();
        if let Some(start) = &start {
            dialog.set_initial_folder(Some(start));
        }

        let sender = self.sender.clone();
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let path = match result {
                Ok(folder) => folder
                    .path()
                    .map(|path| path.to_string_lossy().into_owned()),
                Err(error) => {
                    if !error.matches(gtk::DialogError::Dismissed) {
                        log::error!("Could not choose a folder: {error}");
                    }
                    None
                }
            };
            let _closed = sender.try_send(Msg::AddFolder(add_folder::Msg::Picked(path)));
        });
    }

    /// Sets the timer to send [`Msg::Tick`] at `deadline`
    pub fn schedule(&mut self, deadline: Option<Instant>) {
        let now = Instant::now();
        if let Some((at, source)) = self.timer.take() {
            // A timer whose time has come has fired, or will in a moment, and removed itself.
            // An extra tick does no harm.
            if at > now {
                if Some(at) == deadline {
                    self.timer = Some((at, source));
                    return;
                }
                source.remove();
            }
        }
        let Some(deadline) = deadline else {
            return;
        };

        // GLib counts in milliseconds, rounding down
        let delay = deadline.saturating_duration_since(now) + Duration::from_millis(1);
        let sender = self.sender.clone();
        let source = glib::timeout_add_local_once(delay, move || {
            let _closed = sender.try_send(Msg::Tick);
        });
        self.timer = Some((deadline, source));
    }
}

/// Makes the message an action sends
type MakeMsg = fn() -> Msg;

/// Opens the folder of the file at `path`, `what` it is, showing it there
fn show_in_folder(window: &Window, path: &str, what: &'static str) {
    gtk::FileLauncher::new(Some(&gio::File::for_path(path))).open_containing_folder(
        Some(window),
        gio::Cancellable::NONE,
        move |result| {
            if let Err(error) = result {
                log::error!("Could not show {what} in its folder: {error}");
            }
        },
    );
}

/// The `win.*` actions of the main menu, the library page and the settings
fn add_window_actions(window: &Window, sender: &Sender<Msg>) {
    let about = gio::SimpleAction::new("about", None);
    about.connect_activate({
        let window = window.downgrade();
        move |_action, _parameter| {
            if let Some(window) = window.upgrade() {
                crate::dialogs::about(window.upcast_ref());
            }
        }
    });
    window.add_action(&about);

    let mut messages: Vec<(&str, MakeMsg)> = vec![
        ("add-folder", || Msg::AddFolder(add_folder::Msg::Open)),
        ("settings", || Msg::ShowSettings(true)),
        ("rcon-setup", || Msg::Open(Route::RconSetup)),
        ("search-syntax", || Msg::ShowSearchSyntax(true)),
        ("refresh", || Msg::Refresh),
    ];
    // A tool for development: the menu hides its item when the action is missing
    if cfg!(debug_assertions) {
        messages.push(("rcon-console", || Msg::Open(Route::RconConsole)));
    }
    for (name, msg) in messages {
        let action = gio::SimpleAction::new(name, None);
        let sender = sender.clone();
        action.connect_activate(move |_action, _parameter| {
            let _closed = sender.try_send(msg());
        });
        window.add_action(&action);
    }
}
