//! The models of the native apps' screens, in the Elm shape both toolkits use: state, messages,
//! and an `update` that returns what to do as data
//!
//! [`App`] holds a stack of pages, the dialogs that belong to no page, and the app's state that
//! every page sees ([`Context`]). The UIs build their views from it, pass what the user does
//! as [`Msg`]s, and carry out the [`Effect`]s that [`App::update`] returns: backend requests,
//! which [`Services::run`] runs and whose replies come back as [`Msg::Reply`], and the effects
//! only a toolkit can have ([`UiEffect`]).
//!
//! The toolkits pop pages themselves (a back button, Escape, a gesture), so a pop arrives as
//! [`Msg::Popped`]. Messages for a page carry its ID, and those for a page that's gone are
//! dropped, as are replies to its loads.
//!
//! Time is passed in, and [`App::next_deadline`] says when the debounces want a [`Msg::Tick`].
//!
//! [`Services::run`]: crate::services::Services::run

pub mod add_folder;
pub mod demo_list;
pub mod details;
pub mod dialogs;
pub mod rcon_pages;

use std::time::Instant;

use fragbook_core::Progress;

use crate::{
    progress::AnalysisPause,
    rcon_monitor::RconStatus,
    request::{Reply, Request},
    settings::{DemoDir, Imported, Settings, SettingsChange},
};

/// What every page sees of the app's state
#[derive(Clone, Debug)]
pub struct Context {
    pub settings: Settings,
    pub rcon: RconStatus,
    pub pause: Option<AnalysisPause>,
    pub progress: Progress,
}

/// A page's identity on the stack, never reused
pub type PageId = u64;

/// Who a request's reply goes to
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    App,
    Page(PageId),
}

/// A page to open
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The demo folders, at the bottom of the stack
    Folders,
    DemoList(DemoDir),
    /// The details of the demo at this path
    Details(String),
    RconSetup,
    /// The console, which only debug builds offer
    RconConsole,
}

/// A page of the stack
#[derive(Debug)]
pub enum Page {
    /// The demo folders. Its state is the settings'.
    Folders,
    DemoList(Box<demo_list::DemoList>),
    Details(Box<details::Details>),
    RconSetup(rcon_pages::RconSetup),
    RconConsole(rcon_pages::RconConsole),
}

/// What a page asks for, which [`App`] turns into [`Effect`]s or carries out itself
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Request(Request),
    Ui(UiEffect),
    /// Opens a page above this one
    Push(Route),
    /// Pops this page, as after deleting the demo it shows
    Close,
    /// Demos changed on disk, so the other pages showing them refresh
    DemosChanged,
}

/// An effect only a toolkit can have. Those with a result say how it comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiEffect {
    /// Puts text on the clipboard
    Copy(String),
    /// Opens a web or `steam://` link
    OpenUri(String),
    /// Opens a folder in the file manager
    OpenFolder(String),
    /// Opens the folder of a file in the file manager, with the file selected
    ShowInFolder(String),
    /// Asks for a folder, starting in TF2's demo folder if there is one, else the home folder.
    /// The folder chosen comes back as [`add_folder::Msg::Picked`].
    PickFolder,
    /// Sets a page's search field to `text`, with the caret at the byte offset `caret`
    SetSearchText { text: String, caret: usize },
    /// Shows a short message that needs no answer, such as why a demo didn't play
    Notify(String),
}

/// What [`App::update`] returns for a UI to carry out
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Runs on the services; the reply comes back as [`Msg::Reply`] with the same target
    Request {
        target: Target,
        request: Request,
    },
    Ui {
        target: Target,
        effect: UiEffect,
    },
}

/// A message for a page
#[derive(Clone, Debug)]
pub enum PageMsg {
    DemoList(demo_list::Msg),
    Details(details::Msg),
    RconSetup(rcon_pages::SetupMsg),
    RconConsole(rcon_pages::ConsoleMsg),
    /// The reply to one of the page's requests
    Reply(Reply),
}

/// What happened, from the user, the toolkit, the services or the clock
#[derive(Clone, Debug)]
pub enum Msg {
    /// For the page with this ID. Dropped if the page is gone.
    Page(PageId, PageMsg),
    /// The toolkit popped this page, and those above it
    Popped(PageId),
    /// Opens a page on top of the stack
    Open(Route),
    /// The reply to a request
    Reply(Target, Reply),
    /// The settings changed, here or in another instance of the app
    Settings(Settings),
    RconStatus(RconStatus),
    /// The pause of background analysis that the backend confirmed
    Pause(Option<AnalysisPause>),
    Progress(Progress),
    /// Time passed; a deadline from [`App::next_deadline`] may be due
    Tick,
    /// A change from the settings dialog
    ChangeSettings(SettingsChange),
    /// For the "Add demo folder" dialog
    AddFolder(add_folder::Msg),
    /// Opens or closes the settings dialog
    ShowSettings(bool),
    /// The answer to the first launch's question: whether to import DemoMan's settings
    FirstLaunch {
        import: bool,
    },
}

/// What a first launch found, to ask whether to import DemoMan's settings
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstLaunch {
    /// DemoMan's settings, if it's installed and had any
    pub demoman: Option<Imported>,
    /// TF2's demo folder, added if there's nothing to import
    pub tf2_demo_dir: Option<DemoDir>,
}

/// The app's screens and state
#[derive(Debug)]
pub struct App {
    context: Context,
    pages: Vec<(PageId, Page)>,
    next_id: PageId,
    add_folder: Option<add_folder::AddFolder>,
    settings_open: bool,
    /// DemoMan's settings, while the first launch asks whether to import them
    first_launch: Option<FirstLaunch>,
}

impl App {
    /// The app as it starts: the folder list, under the details of `file` if the app was opened
    /// with a demo. On a first launch, it asks whether to import DemoMan's settings if `first_launch`
    /// found some, or else ends the first launch at once.
    #[must_use]
    pub fn new(
        context: Context,
        file: Option<String>,
        first_launch: Option<FirstLaunch>,
        now: Instant,
    ) -> (Self, Vec<Effect>) {
        let mut app = Self {
            context,
            pages: Vec::new(),
            next_id: 1,
            add_folder: None,
            settings_open: false,
            first_launch: None,
        };
        let mut effects = Vec::new();

        app.push(Route::Folders, now, &mut effects);
        if let Some(file) = file {
            app.push(Route::Details(file), now, &mut effects);
        }
        match first_launch {
            Some(found)
                if found
                    .demoman
                    .as_ref()
                    .is_some_and(|demoman| !demoman.is_empty()) =>
            {
                app.first_launch = Some(found);
            }
            Some(FirstLaunch { tf2_demo_dir, .. }) => {
                effects.push(change_settings(SettingsChange::EndFirstLaunch {
                    import: None,
                    tf2_demo_dir,
                }));
            }
            None => {}
        }

        (app, effects)
    }

    #[must_use]
    pub const fn context(&self) -> &Context {
        &self.context
    }

    /// The pages, from the bottom of the stack to the top
    #[must_use]
    pub fn pages(&self) -> &[(PageId, Page)] {
        &self.pages
    }

    #[must_use]
    pub fn page(&self, id: PageId) -> Option<&Page> {
        self.pages
            .iter()
            .find(|(page_id, _page)| *page_id == id)
            .map(|(_id, page)| page)
    }

    /// The "Add demo folder" dialog, while it's open
    #[must_use]
    pub const fn add_folder(&self) -> Option<&add_folder::AddFolder> {
        self.add_folder.as_ref()
    }

    /// Whether the settings dialog is open
    #[must_use]
    pub const fn is_settings_open(&self) -> bool {
        self.settings_open
    }

    /// DemoMan's settings, while the first launch asks whether to import them
    #[must_use]
    pub fn first_launch_import(&self) -> Option<&Imported> {
        self.first_launch.as_ref()?.demoman.as_ref()
    }

    /// The earliest time something wants a [`Msg::Tick`]
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pages
            .iter()
            .filter_map(|(_id, page)| match page {
                Page::Folders | Page::RconSetup(_) | Page::RconConsole(_) => None,
                Page::DemoList(list) => list.next_deadline(),
                Page::Details(details) => details.next_deadline(),
            })
            .min()
    }

    pub fn update(&mut self, msg: Msg, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();

        match msg {
            Msg::Page(id, msg) => self.update_page(id, msg, now, &mut effects),
            Msg::Reply(Target::Page(id), reply) => {
                self.update_page(id, PageMsg::Reply(reply), now, &mut effects);
            }
            Msg::Reply(Target::App, reply) => self.reply(reply),
            Msg::Popped(id) => {
                if let Some(index) = self.index(id) {
                    self.pages.truncate(index);
                }
            }
            Msg::Open(route) => {
                // The menu opens these over any page, but not over themselves
                let open = matches!(
                    (&route, self.pages.last()),
                    (Route::RconSetup, Some((_, Page::RconSetup(_))))
                        | (Route::RconConsole, Some((_, Page::RconConsole(_))))
                );
                if !open {
                    self.push(route, now, &mut effects);
                }
            }
            Msg::Settings(settings) => {
                self.context.settings = settings;
                self.context_changed(now);
            }
            Msg::RconStatus(status) => self.context.rcon = status,
            Msg::Pause(pause) => {
                self.context.pause = pause;
                self.context_changed(now);
            }
            Msg::Progress(progress) => {
                self.context.progress = progress;
                self.context_changed(now);
            }
            Msg::Tick => self.tick(now, &mut effects),
            Msg::ChangeSettings(change) => effects.push(change_settings(change)),
            Msg::AddFolder(msg) => self.update_add_folder(msg, &mut effects),
            Msg::ShowSettings(open) => self.settings_open = open,
            Msg::FirstLaunch { import } => {
                if let Some(found) = self.first_launch.take() {
                    effects.push(change_settings(SettingsChange::EndFirstLaunch {
                        import: found.demoman.filter(|_demoman| import),
                        tf2_demo_dir: found.tf2_demo_dir,
                    }));
                }
            }
        }

        effects
    }

    fn index(&self, id: PageId) -> Option<usize> {
        self.pages
            .iter()
            .position(|(page_id, _page)| *page_id == id)
    }

    fn push(&mut self, route: Route, now: Instant, effects: &mut Vec<Effect>) {
        let id = self.next_id;
        self.next_id += 1;

        let (page, commands) = match route {
            Route::Folders => (Page::Folders, Vec::new()),
            Route::DemoList(dir) => {
                let (list, commands) = demo_list::DemoList::new(dir, &self.context, now);
                (Page::DemoList(Box::new(list)), commands)
            }
            Route::Details(path) => {
                let (details, commands) = details::Details::new(path);
                (Page::Details(Box::new(details)), commands)
            }
            Route::RconSetup => (
                Page::RconSetup(rcon_pages::RconSetup::default()),
                Vec::new(),
            ),
            Route::RconConsole => (
                Page::RconConsole(rcon_pages::RconConsole::default()),
                Vec::new(),
            ),
        };
        self.pages.push((id, page));
        self.run(id, commands, now, effects);
    }

    fn update_page(&mut self, id: PageId, msg: PageMsg, now: Instant, effects: &mut Vec<Effect>) {
        let context = &self.context;
        let Some((_id, page)) = self
            .pages
            .iter_mut()
            .find(|(page_id, _page)| *page_id == id)
        else {
            return;
        };

        let commands = match (page, msg) {
            (Page::DemoList(list), PageMsg::DemoList(msg)) => list.update(msg, context, now),
            (Page::DemoList(list), PageMsg::Reply(reply)) => list.reply(reply, context, now),
            (Page::Details(details), PageMsg::Details(msg)) => details.update(msg, context, now),
            (Page::Details(details), PageMsg::Reply(reply)) => details.reply(reply, now),
            (Page::RconSetup(setup), PageMsg::RconSetup(msg)) => setup.update(msg, context),
            (Page::RconSetup(setup), PageMsg::Reply(reply)) => {
                setup.reply(reply);
                Vec::new()
            }
            (Page::RconConsole(console), PageMsg::RconConsole(msg)) => console.update(msg),
            (Page::RconConsole(console), PageMsg::Reply(reply)) => {
                console.reply(reply);
                Vec::new()
            }
            // The folder list has no messages of its own, and IDs aren't reused, so a message
            // for another kind of page can't happen
            _ => Vec::new(),
        };
        self.run(id, commands, now, effects);
    }

    /// Carries out a page's commands
    fn run(&mut self, id: PageId, commands: Vec<Command>, now: Instant, effects: &mut Vec<Effect>) {
        let target = Target::Page(id);
        for command in commands {
            match command {
                Command::Request(request) => effects.push(Effect::Request { target, request }),
                Command::Ui(effect) => effects.push(Effect::Ui { target, effect }),
                Command::Push(route) => {
                    // Only the top page opens pages, and only while it's on top
                    if self.pages.last().is_some_and(|(top, _page)| *top == id) {
                        self.push(route, now, effects);
                    }
                }
                Command::Close => {
                    if let Some(index) = self.index(id) {
                        self.pages.truncate(index);
                    }
                }
                Command::DemosChanged => self.demos_changed(id, now, effects),
            }
        }
    }

    /// Tells every page but `source` that demos changed
    fn demos_changed(&mut self, source: PageId, now: Instant, effects: &mut Vec<Effect>) {
        let mut all_commands = Vec::new();
        for (id, page) in &mut self.pages {
            if *id == source {
                continue;
            }
            let commands = match page {
                Page::Folders | Page::RconSetup(_) | Page::RconConsole(_) => Vec::new(),
                Page::DemoList(list) => list.demos_changed(&self.context, now),
                Page::Details(details) => details.demos_changed(),
            };
            all_commands.push((*id, commands));
        }

        for (id, commands) in all_commands {
            self.run(id, commands, now, effects);
        }
    }

    fn context_changed(&mut self, now: Instant) {
        for (_id, page) in &mut self.pages {
            match page {
                Page::Folders | Page::Details(_) | Page::RconSetup(_) | Page::RconConsole(_) => {}
                Page::DemoList(list) => list.context_changed(&self.context, now),
            }
        }
    }

    fn tick(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let mut all_commands = Vec::new();
        for (id, page) in &mut self.pages {
            match page {
                Page::Folders | Page::RconSetup(_) | Page::RconConsole(_) => {}
                Page::DemoList(list) => all_commands.push((*id, list.tick(&self.context, now))),
                Page::Details(details) => details.tick(now),
            }
        }

        for (id, commands) in all_commands {
            self.run(id, commands, now, effects);
        }
    }

    fn update_add_folder(&mut self, msg: add_folder::Msg, effects: &mut Vec<Effect>) {
        let demo_dirs = &self.context.settings.demo_dirs;
        let update = match (&mut self.add_folder, msg) {
            (None, add_folder::Msg::Open) => {
                self.add_folder = Some(add_folder::AddFolder::new());
                return;
            }
            (None, _) => return,
            (Some(dialog), msg) => dialog.update(msg, demo_dirs),
        };

        match update {
            add_folder::Update::Stay => {}
            add_folder::Update::Pick => effects.push(Effect::Ui {
                target: Target::App,
                effect: UiEffect::PickFolder,
            }),
            add_folder::Update::Close(dir) => {
                self.add_folder = None;
                if let Some(dir) = dir {
                    effects.push(change_settings(SettingsChange::AddDemoDir(dir)));
                }
            }
        }
    }

    /// The reply to one of the app's own requests: only settings changes, whose results the
    /// settings themselves show
    #[expect(clippy::unused_self, reason = "the app may keep replies one day")]
    fn reply(&mut self, reply: Reply) {
        if let Reply::Settings(Err(error)) = reply {
            log::error!("Could not save the settings: {error}");
        }
    }
}

fn change_settings(change: SettingsChange) -> Effect {
    Effect::Request {
        target: Target::App,
        request: Request::Settings(change),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use fragbook_core::Progress;

    use super::{App, Context, Effect, FirstLaunch, Msg, Page, Route, Target};
    use crate::{
        rcon_monitor::RconStatus,
        request::Request,
        settings::{DemoDir, Imported, Settings, SettingsChange},
    };

    pub(crate) fn context() -> Context {
        Context {
            settings: Settings {
                first_launch: false,
                ..Settings::new()
            },
            rcon: RconStatus::Unknown,
            pause: None,
            progress: Progress::default(),
        }
    }

    pub(crate) fn dir() -> DemoDir {
        DemoDir {
            path: "/demos".into(),
            label: "Demos".into(),
        }
    }

    #[test]
    fn test_starts_with_the_folders() {
        let (app, effects) = App::new(context(), None, None, Instant::now());

        assert!(matches!(app.pages(), [(_, Page::Folders)]));
        assert_eq!(effects, []);
    }

    #[test]
    fn test_a_file_opens_above_the_folders() {
        let (app, effects) = App::new(context(), Some("/demos/a.dem".into()), None, Instant::now());

        assert!(matches!(
            app.pages(),
            [(_, Page::Folders), (_, Page::Details(_))]
        ));
        assert_eq!(effects.len(), 2);
    }

    #[test]
    fn test_first_launch_without_demoman() {
        let tf2 = DemoDir {
            path: "/tf/demos".into(),
            label: "TF2 demos".into(),
        };
        let found = FirstLaunch {
            demoman: None,
            tf2_demo_dir: Some(tf2.clone()),
        };

        let (app, effects) = App::new(context(), None, Some(found), Instant::now());

        assert_eq!(app.first_launch_import(), None);
        assert_eq!(
            effects,
            [Effect::Request {
                target: Target::App,
                request: Request::Settings(SettingsChange::EndFirstLaunch {
                    import: None,
                    tf2_demo_dir: Some(tf2),
                }),
            }]
        );
    }

    #[test]
    fn test_first_launch_asks_to_import_demoman() {
        let demoman = Imported {
            rcon_password: Some("demoman".into()),
            ..Imported::default()
        };
        let found = || FirstLaunch {
            demoman: Some(demoman.clone()),
            tf2_demo_dir: None,
        };
        let end = |import| Effect::Request {
            target: Target::App,
            request: Request::Settings(SettingsChange::EndFirstLaunch {
                import,
                tf2_demo_dir: None,
            }),
        };

        let (mut app, effects) = App::new(context(), None, Some(found()), Instant::now());
        assert_eq!(effects, []);
        assert_eq!(app.first_launch_import(), Some(&demoman));
        let effects = app.update(Msg::FirstLaunch { import: true }, Instant::now());
        assert_eq!(effects, [end(Some(demoman.clone()))]);
        assert_eq!(app.first_launch_import(), None);
        // Answered once
        assert_eq!(
            app.update(Msg::FirstLaunch { import: true }, Instant::now()),
            []
        );

        let (mut app, _effects) = App::new(context(), None, Some(found()), Instant::now());
        let effects = app.update(Msg::FirstLaunch { import: false }, Instant::now());
        assert_eq!(effects, [end(None)]);
    }

    #[test]
    fn test_the_menu_doesnt_open_a_page_twice() {
        let now = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, now);

        app.update(Msg::Open(Route::RconSetup), now);
        app.update(Msg::Open(Route::RconSetup), now);
        assert_eq!(app.pages().len(), 2);
        app.update(Msg::Open(Route::RconConsole), now);
        assert_eq!(app.pages().len(), 3);
    }

    #[test]
    fn test_popped_pages_are_gone() {
        let now = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, now);
        app.update(Msg::Open(Route::DemoList(dir())), now);
        let list = app.pages().last().map(|(id, _page)| *id).unwrap();

        app.update(Msg::Popped(list), now);

        assert_eq!(app.pages().len(), 1);
        assert!(app.page(list).is_none());
    }
}
