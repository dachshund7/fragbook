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
//! A reply that says demos changed on disk (`Reply::changed_demos`) has every other page read
//! them again, whichever page asked, and whether or not it's still open.
//!
//! Time is passed in, and [`App::next_deadline`] says when the debounces want a [`Msg::Tick`].
//!
//! [`Services::run`]: crate::services::Services::run

pub mod add_folder;
pub mod details;
pub mod dialogs;
pub mod library;
pub mod rcon_pages;
pub mod search_syntax;

use std::{
    fs,
    path::{Component, PathBuf},
    time::{Duration, Instant},
};

use fragbook_core::{Progress, library::Listing};

use crate::{
    clip::{self, ClipState, ClipStatus},
    play,
    progress::AnalysisPause,
    rcon_monitor::RconStatus,
    request::{Reply, Request},
    settings::{DemoDir, Imported, Settings, SettingsChange},
};

impl Context {
    /// Why TF2 can't be sent commands of the user's over RCON, if it can't: it isn't connected,
    /// or a clip records, which they'd take TF2 off
    #[must_use]
    pub fn rcon_unavailable(&self) -> Option<&'static str> {
        if !self.rcon.is_connected() {
            Some(play::RCON_REQUIRED)
        } else if self.clip.state.is_running() {
            Some(clip::RECORDING)
        } else {
            None
        }
    }

    /// Whether TF2 can be sent commands of the user's over RCON
    #[must_use]
    pub fn rcon_free(&self) -> bool {
        self.rcon_unavailable().is_none()
    }
}

/// What every page sees of the app's state
#[derive(Clone, Debug)]
pub struct Context {
    pub settings: Settings,
    pub rcon: RconStatus,
    pub pause: Option<AnalysisPause>,
    pub progress: Progress,
    /// Whether a scan of the library's folders is running
    pub scanning: bool,
    /// Whether a scan has ended since the folders last changed: until then, folders without
    /// demos may only not have been scanned yet
    pub scanned: bool,
    /// The clip that's recording, or was last
    pub clip: ClipStatus,
}

/// How long a folder must stay unchanged before it's scanned, so that a demo being copied or a
/// batch of renames makes one scan
pub const FOLDER_SETTLE: Duration = Duration::from_secs(2);

/// How long a folder that keeps changing waits for a scan at most, as while TF2 records a demo
/// into it
pub const FOLDER_MAX_WAIT: Duration = Duration::from_secs(10);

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
    /// The library, at the bottom of the stack
    Library,
    /// The details of the demo at `path`, whose timeline shows what `search`, the library's
    /// search it was opened from, found in it
    Details {
        path: String,
        search: Option<Listing>,
    },
    RconSetup,
    /// The console, which only debug builds offer
    RconConsole,
}

/// A page of the stack
#[derive(Debug)]
pub enum Page {
    Library(Box<library::Library>),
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
}

/// An effect only a toolkit can have. Those with a result say how it comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiEffect {
    /// Puts text on the clipboard
    Copy(String),
    /// Opens a web or `steam://` link
    OpenUri(String),
    /// Opens the folder of a file in the file manager, with the file selected
    ShowInFolder(String),
    /// Asks for a folder, starting in TF2's demo folder if there is one, else the home folder.
    /// The folder chosen comes back as [`add_folder::Msg::Picked`].
    PickFolder,
    /// Sets a page's search field to `text`, with the caret at the byte offset `caret`
    SetSearchText { text: String, caret: usize },
    /// Shows a short message that needs no answer, such as why a demo didn't play
    Notify(String),
    /// Says that a clip was saved at this path, offering to show it in its folder
    ClipSaved(String),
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
    Library(library::Msg),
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
    /// The clip recording changed
    Clip(ClipStatus),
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
    /// Opens or closes the help on the search syntax
    ShowSearchSyntax(bool),
    /// The library changed, here or in another instance of the app
    LibraryChanged,
    /// The play history changed, here or in another instance of the app
    PlaysChanged,
    /// Something changed in one of the library's folders: a scan follows once they've settled
    FolderChanged,
    /// Scans the library's folders now, as when the window comes back into focus; nothing while
    /// the scan the app starts with runs
    Refresh,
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
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent: two dialogs that may be open, and two facts about the scans"
)]
pub struct App {
    context: Context,
    pages: Vec<(PageId, Page)>,
    next_id: PageId,
    add_folder: Option<add_folder::AddFolder>,
    settings_open: bool,
    search_syntax_open: bool,
    /// When the folders' changes are scanned
    scan_due: Option<Instant>,
    /// When the first change waiting for that scan came
    first_change: Option<Instant>,
    /// Whether to scan again once the scan running ends
    scan_again: bool,
    /// Whether the scan the app starts with is running. The window comes into focus as it first
    /// shows, and a refresh then would only list the folders again.
    starting: bool,
    /// DemoMan's settings, while the first launch asks whether to import them
    first_launch: Option<FirstLaunch>,
    /// The last recording whose end was told
    clip_told: u64,
}

impl App {
    /// The app as it starts, scanning its folders: the library, under the details of `file` if
    /// the app was opened with a demo, a relative path going by the current directory. On a
    /// first launch, it asks whether to import DemoMan's settings if `first_launch` found some,
    /// or else ends the first launch at once.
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
            search_syntax_open: false,
            scan_due: None,
            first_change: None,
            scan_again: false,
            starting: true,
            first_launch: None,
            clip_told: 0,
        };
        let mut effects = Vec::new();

        app.scan(&mut effects);
        app.push(Route::Library, now, &mut effects);
        if let Some(file) = file {
            let route = Route::Details {
                path: opened_path(file),
                search: None,
            };
            app.push(route, now, &mut effects);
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

    /// Whether the help on the search syntax is open
    #[must_use]
    pub const fn is_search_syntax_open(&self) -> bool {
        self.search_syntax_open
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
                Page::RconSetup(_) | Page::RconConsole(_) => None,
                Page::Library(library) => library.next_deadline(),
                Page::Details(details) => details.next_deadline(),
            })
            .chain(self.scan_due)
            .min()
    }

    pub fn update(&mut self, msg: Msg, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();

        match msg {
            Msg::Page(id, msg) => self.update_page(id, msg, now, &mut effects),
            Msg::Reply(Target::Page(id), reply) => {
                let changed = reply.changed_demos();
                self.update_page(id, PageMsg::Reply(reply), now, &mut effects);
                if changed {
                    self.demos_changed(id, now, &mut effects);
                }
            }
            Msg::Reply(Target::App, reply) => match reply {
                Reply::Settings(Err(error)) => {
                    effects.push(Effect::Ui {
                        target: Target::App,
                        effect: settings_not_saved(&error),
                    });
                }
                Reply::Scanned(result) => {
                    if let Err(error) = result {
                        log::error!("Could not scan the library's folders: {error}");
                    }
                    self.context.scanning = false;
                    self.starting = false;
                    if std::mem::take(&mut self.scan_again) {
                        self.scan(&mut effects);
                    }
                    // Unless another runs now, which may be of folders added during this one
                    self.context.scanned |= !self.context.scanning;
                    self.context_changed(now, &mut effects);
                    // What the scan found, which another instance may have written before it
                    self.scanned(now, &mut effects);
                }
                _ => {}
            },
            Msg::Popped(id) => self.close(id),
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
                let folders_changed = settings.demo_dirs != self.context.settings.demo_dirs;
                self.context.settings = settings;
                if folders_changed {
                    self.context.scanned = false;
                    self.scan(&mut effects);
                }
                self.context_changed(now, &mut effects);
            }
            Msg::RconStatus(status) => self.context.rcon = status,
            Msg::Clip(status) => self.clip_changed(status, &mut effects),
            Msg::Pause(pause) => {
                self.context.pause = pause;
                self.context_changed(now, &mut effects);
            }
            Msg::Progress(progress) => {
                self.context.progress = progress;
                self.context_changed(now, &mut effects);
            }
            Msg::Tick => self.tick(now, &mut effects),
            Msg::ChangeSettings(change) => effects.push(change_settings(change)),
            Msg::AddFolder(msg) => self.update_add_folder(msg, &mut effects),
            Msg::ShowSettings(open) => self.settings_open = open,
            Msg::ShowSearchSyntax(open) => self.search_syntax_open = open,
            Msg::LibraryChanged => self.library_changed(now, &mut effects),
            Msg::PlaysChanged => self.plays_changed(now, &mut effects),
            Msg::FolderChanged => {
                let first = *self.first_change.get_or_insert(now);
                self.scan_due = Some((now + FOLDER_SETTLE).min(first + FOLDER_MAX_WAIT));
            }
            Msg::Refresh if self.starting => {}
            Msg::Refresh => self.scan(&mut effects),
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

    /// Scans the library's folders, or once more after the scan that's running
    fn scan(&mut self, effects: &mut Vec<Effect>) {
        self.scan_due = None;
        self.first_change = None;
        if self.context.scanning {
            self.scan_again = true;
            return;
        }
        self.context.scanning = true;
        effects.push(Effect::Request {
            target: Target::App,
            request: Request::Scan,
        });
    }

    fn scanned(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.broadcast(now, effects, |_id, page, _context| match page {
            Page::Library(library) => library.scanned(now),
            // A scan follows the files' changes, whoever made them, as TF2 adding a bookmark or
            // another window a tag: the details read their demo again, which the cache of the
            // headers answers at once while its files are as they were, and its parse and plays
            // once it's another recording
            Page::Details(details) => details.demos_changed(),
            Page::RconSetup(_) | Page::RconConsole(_) => Vec::new(),
        });
    }

    fn library_changed(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.broadcast(now, effects, |_id, page, _context| {
            if let Page::Library(library) = page {
                library.library_changed(now);
            }
            Vec::new()
        });
    }

    fn plays_changed(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.broadcast(now, effects, |_id, page, _context| match page {
            Page::Library(library) => {
                library.plays_changed(now);
                Vec::new()
            }
            Page::Details(details) => details.plays_changed(),
            Page::RconSetup(_) | Page::RconConsole(_) => Vec::new(),
        });
    }

    /// Asks every page for its commands, then carries them out
    fn broadcast(
        &mut self,
        now: Instant,
        effects: &mut Vec<Effect>,
        mut commands: impl FnMut(PageId, &mut Page, &Context) -> Vec<Command>,
    ) {
        let context = &self.context;
        let all_commands: Vec<_> = self
            .pages
            .iter_mut()
            .map(|(id, page)| (*id, commands(*id, page, context)))
            .collect();
        for (id, commands) in all_commands {
            self.run(id, commands, now, effects);
        }
    }

    fn index(&self, id: PageId) -> Option<usize> {
        self.pages
            .iter()
            .position(|(page_id, _page)| *page_id == id)
    }

    /// Drops page `id` and the pages above it
    fn close(&mut self, id: PageId) {
        if let Some(index) = self.index(id) {
            self.pages.truncate(index);
        }
    }

    fn push(&mut self, route: Route, now: Instant, effects: &mut Vec<Effect>) {
        let id = self.next_id;
        self.next_id += 1;

        let (page, commands) = match route {
            Route::Library => {
                let (library, commands) = library::Library::new(&self.context, now);
                (Page::Library(Box::new(library)), commands)
            }
            Route::Details { path, search } => {
                let (details, commands) = details::Details::new(path, search);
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
            (Page::Library(library), PageMsg::Library(msg)) => library.update(msg, context, now),
            (Page::Library(library), PageMsg::Reply(reply)) => library.reply(reply, now),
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
            // IDs aren't reused, so a message for another kind of page can't happen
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
                Command::Close => self.close(id),
            }
        }
    }

    /// Tells every page but `source`, which read them again itself, that demos changed
    fn demos_changed(&mut self, source: PageId, now: Instant, effects: &mut Vec<Effect>) {
        self.broadcast(now, effects, |id, page, _context| match page {
            _ if id == source => Vec::new(),
            Page::RconSetup(_) | Page::RconConsole(_) => Vec::new(),
            Page::Library(library) => library.demos_changed(now),
            Page::Details(details) => details.demos_changed(),
        });
    }

    /// Takes in the clip's status, telling how a recording ended once: the page that asked for it
    /// may have closed since
    fn clip_changed(&mut self, status: ClipStatus, effects: &mut Vec<Effect>) {
        if status.state.is_finished() && status.generation > self.clip_told {
            self.clip_told = status.generation;
            let told = match &status.state {
                ClipState::Saved(path) => Some(UiEffect::ClipSaved(path.clone())),
                ClipState::Failed(error) => Some(UiEffect::Notify(clip::failure_text(error))),
                _ => None,
            };
            effects.extend(told.map(|effect| Effect::Ui {
                target: Target::App,
                effect,
            }));
        }
        self.context.clip = status;
    }

    fn context_changed(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        self.broadcast(now, effects, |_id, page, context| match page {
            Page::Library(library) => library.context_changed(context, now),
            Page::Details(_) | Page::RconSetup(_) | Page::RconConsole(_) => Vec::new(),
        });
    }

    fn tick(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if self.scan_due.is_some_and(|due| now >= due) {
            self.scan(effects);
        }

        self.broadcast(now, effects, |_id, page, _context| match page {
            Page::Library(library) => library.tick(now),
            Page::Details(details) => {
                details.tick(now);
                Vec::new()
            }
            Page::RconSetup(_) | Page::RconConsole(_) => Vec::new(),
        });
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
}

fn change_settings(change: SettingsChange) -> Effect {
    Effect::Request {
        target: Target::App,
        request: Request::Settings(change),
    }
}

/// Logs that a change of the settings couldn't be saved, and returns the message saying so
pub(crate) fn settings_not_saved(error: &str) -> UiEffect {
    log::error!("Could not save the settings: {error}");
    UiEffect::Notify(format!("Could not save the settings: {error}"))
}

/// The path of the demo the app was opened with, as the library has it and TF2 can play it: a
/// relative one, as from a terminal, goes by the directory the app started in, where TF2 would
/// look in its own, and its `.` and `..` are taken out, as the library's paths have none, unless
/// that names another file, as `link/..` does where `link` is a linked folder. A path the
/// directory makes that isn't Unicode is left as it was given.
fn opened_path(file: String) -> String {
    let Ok(absolute) = std::path::absolute(&file) else {
        return file;
    };
    let mut normal = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            // Of the root, the root
            Component::ParentDir => {
                normal.pop();
            }
            component => normal.push(component),
        }
    }
    // The same name in the same folder, which is what a rename, a delete and the sidecar go by:
    // the files alone would be the same where the simpler path is a link to the one opened
    let same_entry = || match (normal.parent(), absolute.parent()) {
        (Some(normal_folder), Some(folder)) if normal.file_name() == absolute.file_name() => {
            matches!(
                (fs::canonicalize(normal_folder), fs::canonicalize(folder)),
                (Ok(normal_folder), Ok(folder)) if normal_folder == folder
            )
        }
        _ => false,
    };

    let path = if normal != absolute && same_entry() {
        normal
    } else {
        absolute
    };
    path.into_os_string().into_string().unwrap_or(file)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use fragbook_core::Progress;

    use std::time::Duration;

    use super::{
        App, Context, Effect, FOLDER_MAX_WAIT, FOLDER_SETTLE, FirstLaunch, Msg, Page, Route, Target,
    };
    use crate::{
        rcon_monitor::RconStatus,
        request::{Reply, Request},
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
            scanning: false,
            scanned: true,
            clip: crate::clip::ClipStatus::default(),
        }
    }

    pub(crate) fn dir() -> DemoDir {
        DemoDir {
            path: "/demos".into(),
            label: "Demos".into(),
        }
    }

    const SCAN: Effect = Effect::Request {
        target: Target::App,
        request: Request::Scan,
    };

    /// The app's effects that aren't its pages'
    fn app_effects(effects: &[Effect]) -> Vec<&Effect> {
        effects
            .iter()
            .filter(|effect| {
                matches!(
                    effect,
                    Effect::Request {
                        target: Target::App,
                        ..
                    }
                )
            })
            .collect()
    }

    #[test]
    fn test_starts_with_the_library_and_a_scan() {
        let (app, effects) = App::new(context(), None, None, Instant::now());

        assert!(matches!(app.pages(), [(_, Page::Library(_))]));
        assert_eq!(app_effects(&effects), [&SCAN]);
        assert!(app.context().scanning);
    }

    #[test]
    fn test_a_file_opens_above_the_library() {
        let (app, effects) = App::new(context(), Some("/demos/a.dem".into()), None, Instant::now());

        assert!(matches!(
            app.pages(),
            [(_, Page::Library(_)), (_, Page::Details(_))]
        ));
        // The scan, the library's search, and the details' three loads
        assert_eq!(effects.len(), 5);
    }

    /// A relative path, as from a terminal, is the library's path of the demo: TF2 would look
    /// for it in its own folder, and a clip recording from it would go by another path
    #[test]
    fn test_a_relative_file_opens_by_its_full_path() {
        let (app, _effects) = App::new(context(), Some("a.dem".into()), None, Instant::now());

        let [_, (_, Page::Details(details))] = app.pages() else {
            panic!("no details");
        };
        let expected = std::env::current_dir().unwrap().join("a.dem");
        assert_eq!(details.path(), expected.to_string_lossy());
    }

    /// The library's path, without `..`, so that a clip recording from it goes by the same
    #[test]
    fn test_a_file_opens_without_dots() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("a.dem"), b"").unwrap();

        let opened = dir.path().join("sub/./../a.dem");
        let path = super::opened_path(opened.to_str().unwrap().to_owned());
        assert_eq!(path, dir.path().join("a.dem").to_str().unwrap());
    }

    /// Unless that names another file: `..` after a linked folder goes up from where it links
    #[cfg(unix)]
    #[test]
    fn test_a_file_keeps_dots_after_a_link() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("deep/er")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("deep/er"), dir.path().join("link")).unwrap();
        std::fs::write(dir.path().join("a.dem"), b"").unwrap();
        std::fs::write(dir.path().join("deep/a.dem"), b"").unwrap();

        let opened = dir
            .path()
            .join("link/../a.dem")
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(super::opened_path(opened.clone()), opened);
    }

    /// Even where the path without them links to the file opened: a delete would take the link,
    /// and the tags would be the link's sidecar's
    #[cfg(unix)]
    #[test]
    fn test_a_file_keeps_dots_where_a_link_leads_to_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("deep/er")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("deep/er"), dir.path().join("link")).unwrap();
        std::fs::write(dir.path().join("deep/a.dem"), b"").unwrap();
        std::os::unix::fs::symlink(dir.path().join("deep/a.dem"), dir.path().join("a.dem"))
            .unwrap();

        let opened = dir
            .path()
            .join("link/../a.dem")
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(super::opened_path(opened.clone()), opened);
    }

    #[test]
    fn test_a_scan_has_the_details_read_their_demo_again() {
        let now = Instant::now();
        let demo = crate::tests::absolute("/demos/a.dem");
        let (mut app, _effects) = App::new(context(), Some(demo.clone()), None, now);
        let details = match app.pages() {
            [_, (id, Page::Details(_))] => *id,
            _ => panic!("no details"),
        };

        let effects = app.update(Msg::Reply(Target::App, Reply::Scanned(Ok(()))), now);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Request {
                target: Target::Page(id),
                request: Request::Demo { path, .. },
            } if *id == details && *path == demo
        )));
    }

    #[test]
    fn test_folder_changes_settle_before_a_scan() {
        let start = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, start);
        app.update(Msg::Reply(Target::App, Reply::Scanned(Ok(()))), start);
        assert!(!app.context().scanning);

        app.update(Msg::FolderChanged, start);
        assert_eq!(app.scan_due, Some(start + FOLDER_SETTLE));
        // Each change postpones it, but not past the longest wait
        let mut now = start;
        for _ in 0..10 {
            now += Duration::from_secs(1);
            app.update(Msg::FolderChanged, now);
        }
        assert_eq!(app.scan_due, Some(start + FOLDER_MAX_WAIT));
        assert_eq!(
            app_effects(&app.update(Msg::Tick, start + FOLDER_MAX_WAIT / 2)),
            Vec::<&Effect>::new()
        );
        let effects = app.update(Msg::Tick, start + FOLDER_MAX_WAIT);
        assert_eq!(app_effects(&effects), [&SCAN]);
        assert!(app.context().scanning);

        // Asked for during a scan: once more, after it
        assert_eq!(
            app_effects(&app.update(Msg::Refresh, now)),
            Vec::<&Effect>::new()
        );
        let effects = app.update(Msg::Reply(Target::App, Reply::Scanned(Ok(()))), now);
        assert_eq!(app_effects(&effects), [&SCAN]);
    }

    #[test]
    fn test_the_window_showing_doesnt_scan_again() {
        let now = Instant::now();
        let (mut app, effects) = App::new(context(), None, None, now);
        assert_eq!(app_effects(&effects), [&SCAN]);
        // As the window comes into focus for the first time
        assert_eq!(
            app_effects(&app.update(Msg::Refresh, now)),
            Vec::<&Effect>::new()
        );
        let effects = app.update(Msg::Reply(Target::App, Reply::Scanned(Ok(()))), now);
        assert_eq!(app_effects(&effects), Vec::<&Effect>::new());
        // Coming back into focus later does
        assert_eq!(app_effects(&app.update(Msg::Refresh, now)), [&SCAN]);
    }

    #[test]
    fn test_scanned_since_the_folders_changed() {
        let now = Instant::now();
        let start = Context {
            scanned: false,
            ..context()
        };
        let scanned = Msg::Reply(Target::App, Reply::Scanned(Ok(())));
        let (mut app, _effects) = App::new(start, None, None, now);
        assert!(!app.context().scanned);
        app.update(scanned.clone(), now);
        assert!(app.context().scanned);

        // A scan at the window's focus doesn't undo it
        app.update(Msg::Refresh, now);
        assert!(app.context().scanned);
        app.update(scanned.clone(), now);

        // New folders do, until the scan after the change ends
        let mut settings = app.context().settings.clone();
        settings.demo_dirs.push(dir());
        app.update(Msg::Settings(settings.clone()), now);
        assert!(!app.context().scanned);
        settings.demo_dirs.push(DemoDir {
            path: "/more".into(),
            label: "More".into(),
        });
        app.update(Msg::Settings(settings), now);
        // The first scan's end, with another one to run
        app.update(scanned.clone(), now);
        assert!(!app.context().scanned);
        app.update(scanned, now);
        assert!(app.context().scanned);
    }

    #[test]
    fn test_new_folders_are_scanned() {
        let now = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, now);
        app.update(Msg::Reply(Target::App, Reply::Scanned(Ok(()))), now);

        let mut settings = app.context().settings.clone();
        settings.rcon_password = "x".into();
        assert_eq!(
            app_effects(&app.update(Msg::Settings(settings.clone()), now)),
            Vec::<&Effect>::new()
        );
        settings.demo_dirs.push(dir());
        let effects = app.update(Msg::Settings(settings), now);
        assert_eq!(app_effects(&effects), [&SCAN]);
        // And the library searches again
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Request {
                request: Request::Search { .. },
                ..
            }
        )));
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
            app_effects(&effects),
            [
                &SCAN,
                &Effect::Request {
                    target: Target::App,
                    request: Request::Settings(SettingsChange::EndFirstLaunch {
                        import: None,
                        tf2_demo_dir: Some(tf2),
                    }),
                }
            ]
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
        assert_eq!(app_effects(&effects), [&SCAN]);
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
    fn test_a_change_on_one_page_refreshes_the_others() {
        let now = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, now);
        let library = app.pages().first().map(|(id, _page)| *id).unwrap();
        app.update(
            Msg::Open(Route::Details {
                path: "/demos/a.dem".into(),
                search: None,
            }),
            now,
        );
        let details = app.pages().last().map(|(id, _page)| *id).unwrap();
        let searches = |effects: &[Effect]| {
            effects
                .iter()
                .filter(|effect| {
                    matches!(
                        effect,
                        Effect::Request {
                            target,
                            request: Request::Search { .. },
                        } if *target == Target::Page(library)
                    )
                })
                .count()
        };
        let renamed = |result| {
            Msg::Reply(
                Target::Page(details),
                Reply::Renamed {
                    path: "/demos/a.dem".into(),
                    new_path: "/demos/b.dem".into(),
                    result,
                },
            )
        };

        assert_eq!(searches(&app.update(renamed(Err("no".into())), now)), 0);
        assert_eq!(searches(&app.update(renamed(Ok(())), now)), 1);
        // From a page that has gone since it asked
        app.update(Msg::Popped(details), now);
        assert_eq!(searches(&app.update(renamed(Ok(())), now)), 1);
    }

    #[test]
    fn test_popped_pages_are_gone() {
        let now = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, now);
        app.update(
            Msg::Open(Route::Details {
                path: "/demos/a.dem".into(),
                search: None,
            }),
            now,
        );
        let details = app.pages().last().map(|(id, _page)| *id).unwrap();

        app.update(Msg::Popped(details), now);

        assert_eq!(app.pages().len(), 1);
        assert!(app.page(details).is_none());
    }

    /// The app tells how a recording ended, once, whichever page asked for it
    #[test]
    fn test_a_clips_end_is_told_once() {
        use super::UiEffect;
        use crate::clip::{ClipState, ClipStatus};

        let now = Instant::now();
        let (mut app, _effects) = App::new(context(), None, None, now);
        let status = |generation, state| {
            Msg::Clip(ClipStatus {
                generation,
                demo: "/demos/a.dem".into(),
                state,
                slow_in_background: false,
            })
        };
        let told = |effects: Vec<Effect>| -> Vec<UiEffect> {
            effects
                .into_iter()
                .filter_map(|effect| match effect {
                    Effect::Ui { effect, .. } => Some(effect),
                    Effect::Request { .. } => None,
                })
                .collect()
        };
        assert_eq!(told(app.update(status(1, ClipState::Starting), now)), []);
        assert!(app.context().clip.state.is_running());
        let saved = ClipState::Saved("/videos/a-1.mp4".into());
        assert_eq!(
            told(app.update(status(1, saved.clone()), now)),
            [UiEffect::ClipSaved("/videos/a-1.mp4".into())]
        );
        assert_eq!(told(app.update(status(1, saved), now)), []);
        assert_eq!(
            told(app.update(status(2, ClipState::Failed("TF2 quit".into())), now)),
            [UiEffect::Notify(
                "Could not record the clip: TF2 quit".into()
            )]
        );
        assert_eq!(told(app.update(status(3, ClipState::Canceled), now)), []);
    }
}
