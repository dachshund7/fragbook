//! The library: every demo of the folders the user added, with the search field, the sort, the
//! list with its selection, and the bottom bar
//!
//! The search applies half a second after the last edit. The list on screen stays until a new
//! one arrives, and replies to older searches are dropped. The library's changes, as background
//! analysis makes them, search again, at most every [`REFRESH_INTERVAL`]. A new list carries the
//! selection over by path, and one equal to the list shown changes nothing, its revision
//! included, so that those searches don't disturb a selection or a click. A click on a row of an
//! older revision is dropped.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use fragbook_core::{demo::Demo, library::Listing};

use super::{
    Command, Context, Route, UiEffect,
    dialogs::{self, Dialog, Done, Outcome},
};
use crate::{
    autocomplete::{self, KnownValues, Suggestion},
    format,
    list::{Listed, ListedDemo, Sort},
    picker::{self, Picker},
    play,
    progress::{AnalysisPause, ProgressDisplay},
    query::{self, Highlight, Problem, Query},
    request::{Reply, Request},
    selection::{Selection, Totals},
    settings::DemoDir,
    text,
};

/// How long after the last edit the search applies
pub const SEARCH_DELAY: Duration = Duration::from_millis(500);

/// How often at most the library's changes search again
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// The search field's text and caret, a byte offset
    Edited {
        text: String,
        caret: usize,
    },
    /// Applies the suggestion at `index` of the suggestions of `revision`
    Suggest {
        revision: u64,
        index: usize,
    },
    /// The text of a picker's search, which narrows what it offers
    PickerSearch(Picker, String),
    /// Picks a picker's term, one of its offers', or Any for `None`
    Pick(Picker, Option<String>),
    Sort(Sort),
    /// A click on the checkbox of the row at `index` of the list of `revision`
    Select {
        revision: u64,
        index: usize,
        shift: bool,
    },
    /// Selects every demo of the list of `revision`
    SelectAll {
        revision: u64,
    },
    DeselectAll,
    /// Opens the details of the demo at this path
    Open(String),
    /// Plays the demo at this path in TF2 over RCON
    Play(String),
    /// Marks the demo at this path as played or unplayed
    MarkPlayed {
        path: String,
        played: bool,
    },
    /// Marks the selected demos as played or unplayed
    MarkSelected(bool),
    ShowInFolder(String),
    Rename(String),
    Delete(String),
    TagSelected,
    DeleteSelected,
    Dialog(dialogs::Msg),
    /// Searches again after an error
    Retry,
}

/// What the page shows where the list goes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown<'a> {
    /// That it's loading: no search has answered yet, or the folders have no demos, but no scan
    /// has ended since they changed
    Loading,
    /// Why the search failed
    Error(&'a str),
    /// Why the list is empty
    Empty(Empty),
    List,
}

/// Why the list is empty
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::enum_variant_names, reason = "each says what there's none of")]
pub enum Empty {
    /// The user added no folders yet, so the page offers to add one
    NoFolders,
    /// The folders have no demos
    NoDemos,
    /// The search found nothing
    NoMatches,
}

impl Empty {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::NoFolders => "No Demo Folders",
            Self::NoDemos => "No Demos",
            Self::NoMatches => "No Demos Found",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::NoFolders => "Add the folders where you keep demos",
            Self::NoDemos => "The demo folders have no demos yet",
            Self::NoMatches => "No demos match the search",
        }
    }
}

#[derive(Debug)]
pub struct Library {
    /// The search field as the user left it
    text: String,
    caret: usize,
    /// `text`, parsed, for its highlights
    typed: Query,
    suggestions: Vec<Suggestion>,
    /// Bumped whenever `suggestions` changes
    suggestions_revision: u64,
    /// The text of each picker's search, by [`Picker::index`]
    picker_texts: [String; Picker::ALL.len()],
    /// Bumped whenever what [`Self::offers`] gives may have changed: the text, a picker's or the
    /// known values
    offers_revision: u64,
    /// The search the list shows, or is loading, and its text
    query: Query,
    query_text: String,
    /// The search whose demos the list shows, which a demo opened carries
    listed_query: Query,
    /// When the text applies
    search_due: Option<Instant>,
    /// When the library's changes search again
    refresh_due: Option<Instant>,
    last_search: Option<Instant>,
    sort: Sort,
    known: KnownValues,
    /// Whether to ask for the known values again once a search answers
    known_stale: bool,
    known_generation: u64,
    listed: Listed,
    /// Bumped with each list that arrives and isn't the one shown
    revision: u64,
    /// Of the last search
    generation: u64,
    /// Whether a search has answered, which an empty list doesn't tell
    answered: bool,
    error: Option<String>,
    selection: Selection,
    progress: ProgressDisplay,
    /// The folders as the last search had them, to search again when they change
    folders: Vec<DemoDir>,
    dialog: Option<Dialog>,
}

impl Library {
    /// The library, and the commands that search it
    #[must_use]
    pub fn new(context: &Context, now: Instant) -> (Self, Vec<Command>) {
        let known = KnownValues::default();
        let mut library = Self {
            suggestions: autocomplete::suggest("", Some(0), &known),
            suggestions_revision: 0,
            picker_texts: Default::default(),
            offers_revision: 0,
            text: String::new(),
            caret: 0,
            typed: Query::parse(""),
            query: Query::parse(""),
            query_text: String::new(),
            listed_query: Query::parse(""),
            search_due: None,
            refresh_due: None,
            last_search: None,
            sort: Sort::default(),
            known,
            known_stale: true,
            known_generation: 0,
            listed: Listed::default(),
            revision: 0,
            generation: 0,
            answered: false,
            error: None,
            selection: Selection::new(0),
            progress: ProgressDisplay::default(),
            folders: context.settings.demo_dirs.clone(),
            dialog: None,
        };
        library.context_changed(context, now);
        let commands = library.load(now);

        (library, commands)
    }

    /// The parts of the search field's text to show as syntax
    #[must_use]
    pub fn highlights(&self) -> &[Highlight] {
        self.typed.highlights()
    }

    /// The problems of the search field's text as it's typed, whose errors it underlines
    #[must_use]
    pub fn typed_problems(&self) -> &[Problem] {
        self.typed.problems()
    }

    /// What to say about the search the list shows: its first error, or else a hint. It follows
    /// the text half a second late, as the search does.
    #[must_use]
    pub fn problem(&self) -> Option<&Problem> {
        query::problem(&self.query)
    }

    /// The completions of the word at the caret, each the whole new search
    #[must_use]
    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }

    /// Changes whenever [`Self::suggestions`] does
    #[must_use]
    pub const fn suggestions_revision(&self) -> u64 {
        self.suggestions_revision
    }

    /// The text of `picker`'s search
    #[must_use]
    pub fn picker_text(&self, picker: Picker) -> &str {
        self.picker_texts
            .get(picker.index())
            .map_or("", String::as_str)
    }

    /// What `picker` offers for its search, marking what the search field's text picked, which
    /// takes a while with many players known: see [`Self::offers_revision`]
    #[must_use]
    pub fn offers(&self, picker: Picker) -> Vec<picker::Offer> {
        picker::offers(picker, &self.known, self.picker_text(picker), &self.text)
    }

    /// Changes whenever [`Self::offers`] may have, of either picker
    #[must_use]
    pub const fn offers_revision(&self) -> u64 {
        self.offers_revision
    }

    /// Whether the search field's text has a term that `picker` would replace
    #[must_use]
    pub fn is_picking(&self, picker: Picker) -> bool {
        picker::is_picking(picker, &self.text)
    }

    /// Whether a word to complete has been begun at the caret, which decides when the completions
    /// open (see [`crate::completion`])
    #[must_use]
    pub fn completing(&self) -> bool {
        autocomplete::begun(&self.text, self.caret)
    }

    #[must_use]
    pub const fn sort(&self) -> Sort {
        self.sort
    }

    /// The demos shown, with their folders' labels
    #[must_use]
    pub fn listed(&self) -> &Arc<[ListedDemo]> {
        &self.listed.demos
    }

    /// Changes whenever [`Self::listed`] does
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// What shows where the list goes: an error over the list, and before the first answer,
    /// nothing yet
    #[must_use]
    pub fn shown(&self, context: &Context) -> Shown<'_> {
        if let Some(error) = &self.error {
            return Shown::Error(error);
        }
        if !self.answered {
            return Shown::Loading;
        }
        if !self.listed.demos.is_empty() {
            return Shown::List;
        }
        if context.settings.demo_dirs.is_empty() {
            Shown::Empty(Empty::NoFolders)
        } else if !self.query.matches_all() {
            Shown::Empty(Empty::NoMatches)
        } else if !context.scanned {
            Shown::Loading
        } else {
            Shown::Empty(Empty::NoDemos)
        }
    }

    /// Whether rows say which folder their demo is in, which they do with more than one
    #[must_use]
    pub fn shows_folders(context: &Context) -> bool {
        context.settings.demo_dirs.len() > 1
    }

    #[must_use]
    pub const fn selection(&self) -> &Selection {
        &self.selection
    }

    /// The bottom bar's counts and sizes
    #[must_use]
    pub fn totals(&self) -> Totals {
        Totals::of(&self.listed.demos, &self.selection)
    }

    /// What the bottom bar says about background analysis, if anything
    #[must_use]
    pub fn progress_text(&self, context: &Context) -> Option<String> {
        self.progress.text(context.pause, context.progress.left)
    }

    /// Why the search found nothing, when it needs the play history and that couldn't be read
    #[must_use]
    pub fn plays_problem(&self) -> Option<String> {
        let error = self.listed.plays_error.as_ref()?;
        self.query.needs().plays.then(|| {
            format!("Could not read the play history, so the search found nothing: {error}")
        })
    }

    /// What the bottom bar says about the demos the search couldn't look at, as it's about what
    /// only their analysis knows: those that aren't analyzed yet, with why if nothing will change
    /// it soon, and those whose parse failed, which analysis won't change, so the reason follows
    /// the demos it's about
    #[must_use]
    pub fn unanalyzed_text(&self, context: &Context) -> Option<String> {
        let Listed {
            unanalyzed, failed, ..
        } = self.listed;
        if (unanalyzed == 0 && failed == 0) || !self.query.needs().analysis() {
            return None;
        }
        let why = if !context.settings.background_analysis {
            " (background analysis is off in Preferences)"
        } else if context.pause == Some(AnalysisPause::Tf2Running) {
            " (background analysis waits until TF2 closes)"
        } else {
            ""
        };
        let not_yet = format::count(
            unanalyzed,
            "demo isn't analyzed yet",
            "demos aren't analyzed yet",
        );
        let demos = match (unanalyzed, failed) {
            (0, failed) => format::count(
                failed,
                "demo couldn't be analyzed",
                "demos couldn't be analyzed",
            ),
            (_, 0) => format!("{not_yet}{why}"),
            (_, failed) => format!("{not_yet}{why} and {failed} couldn't be analyzed"),
        };
        Some(format!(
            "{demos}, so the search can't tell whether they match"
        ))
    }

    #[must_use]
    pub const fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        [
            self.search_due,
            self.refresh_due,
            self.progress.next_change(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn update(&mut self, msg: Msg, context: &Context, now: Instant) -> Vec<Command> {
        match msg {
            Msg::Edited { text, caret } => {
                self.edited(text, caret, now);
                Vec::new()
            }
            Msg::Suggest { revision, index } => self.apply_suggestion(revision, index, now),
            Msg::PickerSearch(picker, text) => {
                if let Some(shown) = self.picker_texts.get_mut(picker.index())
                    && *shown != text
                {
                    *shown = text;
                    self.offers_revision += 1;
                }
                Vec::new()
            }
            Msg::Pick(picker, term) => self.pick(picker, term.as_deref(), now),
            Msg::Sort(sort) => {
                if sort == self.sort {
                    return Vec::new();
                }
                self.sort = sort;
                self.load(now)
            }
            Msg::Select {
                revision,
                index,
                shift,
            } => {
                if revision == self.revision {
                    self.selection.click(index, shift);
                }
                Vec::new()
            }
            Msg::SelectAll { revision } => {
                if revision == self.revision {
                    self.selection.select_all();
                }
                Vec::new()
            }
            Msg::DeselectAll => {
                self.selection.deselect_all();
                Vec::new()
            }
            Msg::Open(path) => {
                // With what the list knew of the demo, which the search's terms of its folder and
                // plays look at
                let search = self
                    .listed
                    .demos
                    .iter()
                    .find(|listed| listed.demo.path == path)
                    .filter(|_listed| !self.listed_query.matches_all())
                    .map(|listed| Listing {
                        query: self.listed_query.clone(),
                        folder: listed.folder.clone(),
                        played: listed.plays.is_played(),
                    });
                vec![Command::Push(Route::Details { path, search })]
            }
            // `Services` refuses a path TF2 can't play, and the reply says why
            Msg::Play(path) => vec![Command::Request(Request::PlayDemo { path })],
            Msg::MarkPlayed { path, played } => vec![Command::Request(Request::MarkPlayed {
                paths: vec![path],
                played,
            })],
            Msg::MarkSelected(played) => self.mark_selected(played),
            Msg::ShowInFolder(path) => vec![Command::Ui(UiEffect::ShowInFolder(path))],
            Msg::Rename(path) => {
                self.open_dialog(&path, Dialog::rename);
                Vec::new()
            }
            Msg::Delete(path) => {
                self.open_dialog(&path, Dialog::delete);
                Vec::new()
            }
            Msg::TagSelected => {
                let demos = self.selection.demos(&self.listed.demos);
                if demos.is_empty() || self.dialog.is_some() {
                    return Vec::new();
                }
                let (dialog, request) = Dialog::tag_each(demos);
                self.dialog = Some(dialog);
                vec![Command::Request(request)]
            }
            Msg::DeleteSelected => {
                let demos = self.selection.demos(&self.listed.demos);
                if !demos.is_empty() && self.dialog.is_none() {
                    self.dialog = Some(Dialog::delete_each(demos));
                }
                Vec::new()
            }
            Msg::Dialog(msg) => {
                let Some(dialog) = &mut self.dialog else {
                    return Vec::new();
                };
                let outcome = dialog.update(msg, context.settings.skip_trash);
                self.apply(outcome, now)
            }
            Msg::Retry => self.load(now),
        }
    }

    fn mark_selected(&self, played: bool) -> Vec<Command> {
        let paths: Vec<String> = self
            .selection
            .demos(&self.listed.demos)
            .iter()
            .map(|demo| demo.path.clone())
            .collect();
        if paths.is_empty() {
            return Vec::new();
        }
        vec![Command::Request(Request::MarkPlayed { paths, played })]
    }

    /// A reply to one of the page's requests
    pub fn reply(&mut self, reply: Reply, now: Instant) -> Vec<Command> {
        match reply {
            Reply::Search { generation, result } if generation == self.generation => match result {
                Ok(listed) => {
                    self.show(listed);
                    // The reply to the last search, which `query` is until another is made
                    self.listed_query.clone_from(&self.query);
                    self.answered = true;
                    self.error = None;
                    if self.known_stale {
                        self.known_stale = false;
                        self.known_generation += 1;
                        return vec![Command::Request(Request::KnownValues {
                            generation: self.known_generation,
                        })];
                    }
                    Vec::new()
                }
                Err(error) => {
                    log::error!("Could not search the library: {error}");
                    self.error = Some(error);
                    Vec::new()
                }
            },
            Reply::KnownValues { generation, values } if generation == self.known_generation => {
                self.known = values;
                self.offers_revision += 1;
                self.suggest();
                Vec::new()
            }
            Reply::PlayDemo {
                played, recorded, ..
            } => match play::play_failure(&played, recorded.as_ref()) {
                Some(failure) => vec![Command::Ui(UiEffect::Notify(failure))],
                // At once, rather than when the play history's change searches again
                None => self.load(now),
            },
            Reply::Marked { played, result } => {
                let mut commands = self.load(now);
                if let Some(failure) = play::mark_failure(played, &result) {
                    commands.push(Command::Ui(UiEffect::Notify(failure)));
                }
                commands
            }
            reply => match &mut self.dialog {
                Some(dialog) => {
                    let outcome = dialog.reply(&reply);
                    self.apply(outcome, now)
                }
                None => Vec::new(),
            },
        }
    }

    /// Shows a new list, unless it's the one shown, whose `Arc` then stays, so that a view
    /// can tell by pointer that nothing changed
    fn show(&mut self, listed: Listed) {
        let demos = if listed.demos == self.listed.demos {
            Arc::clone(&self.listed.demos)
        } else {
            self.selection = self.selection.carried(&self.listed.demos, &listed.demos);
            self.revision += 1;
            Arc::clone(&listed.demos)
        };
        self.listed = Listed { demos, ..listed };
    }

    /// Another page changed demos
    pub fn demos_changed(&mut self, now: Instant) -> Vec<Command> {
        self.load(now)
    }

    /// The library changed: the search runs again, once it's been [`REFRESH_INTERVAL`] since the
    /// last one
    pub fn library_changed(&mut self, now: Instant) {
        self.known_stale = true;
        self.plays_changed(now);
    }

    /// The play history changed: the search runs again, as for the library's changes, to show
    /// the plays
    pub fn plays_changed(&mut self, now: Instant) {
        if self.refresh_due.is_none() {
            let earliest = self
                .last_search
                .map_or(now, |last| (last + REFRESH_INTERVAL).max(now));
            self.refresh_due = Some(earliest);
        }
    }

    /// A scan ended: the search runs again at once, to show what it found, as the folders that
    /// turned out unavailable, whose demos it hides
    pub fn scanned(&mut self, now: Instant) -> Vec<Command> {
        self.load(now)
    }

    /// The context changed: a change of folders searches again
    pub fn context_changed(&mut self, context: &Context, now: Instant) -> Vec<Command> {
        self.progress.update(
            context.settings.background_analysis,
            context.progress.left,
            now,
        );
        if context.settings.demo_dirs == self.folders {
            return Vec::new();
        }
        self.folders.clone_from(&context.settings.demo_dirs);
        self.known_stale = true;
        self.load(now)
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Command> {
        self.progress.tick(now);
        let mut commands = Vec::new();

        if self.search_due.is_some_and(|due| now >= due) {
            commands = self.search_now(now);
        }
        if self.refresh_due.is_some_and(|due| now >= due) && commands.is_empty() {
            commands = self.load(now);
        }

        commands
    }

    /// Applies the suggestion at `index` of the suggestions of `revision`, unless they've changed
    fn apply_suggestion(&mut self, revision: u64, index: usize, now: Instant) -> Vec<Command> {
        if revision != self.suggestions_revision {
            return Vec::new();
        }
        let Some(suggestion) = self.suggestions.get(index).cloned() else {
            return Vec::new();
        };
        self.edited(suggestion.query.clone(), suggestion.caret, now);
        vec![Command::Ui(UiEffect::SetSearchText {
            text: suggestion.query,
            caret: suggestion.caret,
        })]
    }

    /// Picks `term` with `picker`, or Any for `None`, in the search field's text, and searches for
    /// it at once, as a pick isn't typed
    fn pick(&mut self, picker: Picker, term: Option<&str>, now: Instant) -> Vec<Command> {
        let text = picker::pick(picker, &self.text, term);
        if let Some(shown) = self.picker_texts.get_mut(picker.index())
            && !shown.is_empty()
        {
            shown.clear();
            self.offers_revision += 1;
        }
        let caret = text.len();
        self.edited(text.clone(), caret, now);
        let mut commands = vec![Command::Ui(UiEffect::SetSearchText { text, caret })];
        commands.extend(self.search_now(now));
        commands
    }

    /// Searches for the text as it is, rather than once it's been left for [`SEARCH_DELAY`]
    fn search_now(&mut self, now: Instant) -> Vec<Command> {
        self.search_due = None;
        if self.text == self.query_text {
            return Vec::new();
        }
        self.query_text.clone_from(&self.text);
        self.query = self.typed.clone();
        self.load(now)
    }

    fn edited(&mut self, text: String, caret: usize, now: Instant) {
        if text != self.text {
            self.typed = Query::parse(&text);
            self.text = text;
            self.offers_revision += 1;
            self.search_due = Some(now + SEARCH_DELAY);
        }
        self.caret = text::floor_boundary(&self.text, caret);
        self.suggest();
    }

    /// The completions at the caret, a new revision of them if they changed
    fn suggest(&mut self) {
        let suggestions = autocomplete::suggest(&self.text, Some(self.caret), &self.known);
        if suggestions != self.suggestions {
            self.suggestions = suggestions;
            self.suggestions_revision += 1;
        }
    }

    fn load(&mut self, now: Instant) -> Vec<Command> {
        self.generation += 1;
        self.last_search = Some(now);
        self.refresh_due = None;

        vec![Command::Request(Request::Search {
            generation: self.generation,
            query: self.query.clone(),
            sort: self.sort,
        })]
    }

    fn open_dialog(&mut self, path: &str, dialog: impl FnOnce(&Demo) -> Dialog) {
        if self.dialog.is_none()
            && let Some(listed) = self
                .listed
                .demos
                .iter()
                .find(|listed| listed.demo.path == path)
        {
            self.dialog = Some(dialog(&listed.demo));
        }
    }

    fn apply(&mut self, outcome: Outcome, now: Instant) -> Vec<Command> {
        let mut commands: Vec<Command> =
            outcome.request.into_iter().map(Command::Request).collect();
        if outcome.close {
            self.dialog = None;
        }
        if let Some(Done::Deleted {
            sidecar_kept: Some(told),
        }) = &outcome.done
        {
            commands.push(Command::Ui(UiEffect::Notify(told.clone())));
        }
        if outcome.done.is_some() {
            commands.extend(self.load(now));
        }

        commands
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use fragbook_core::{
        demo::SortKey,
        library::{Folder, Listing},
    };

    use super::{Empty, Library, Msg, REFRESH_INTERVAL, SEARCH_DELAY, Shown};
    use crate::{
        list::{Listed, ListedDemo, Sort},
        picker::Picker,
        query::Query,
        request::{Reply, Request},
        screens::{
            Command, Context, Route, UiEffect, dialogs,
            tests::{context, dir},
        },
        selection::tests::demo,
    };

    fn listed(names: &[&str]) -> Listed {
        Listed {
            demos: crate::selection::tests::listed(names.iter().map(|name| demo(name, 1000, &[])))
                .into(),
            unanalyzed: 0,
            failed: 0,
            plays_error: None,
        }
    }

    fn generation(commands: &[Command]) -> u64 {
        match commands {
            [Command::Request(Request::Search { generation, .. })] => *generation,
            _ => panic!("not a search: {commands:?}"),
        }
    }

    /// A list that has found `names`
    fn loaded(names: &[&str], now: Instant) -> Library {
        let (mut library, commands) = Library::new(&context(), now);
        let reply = Reply::Search {
            generation: generation(&commands),
            result: Ok(listed(names)),
        };
        library.reply(reply, now);
        library
    }

    fn names(listed: &[ListedDemo]) -> Vec<&str> {
        listed
            .iter()
            .map(|listed| listed.demo.name.as_str())
            .collect()
    }

    #[test]
    fn test_searches_on_open() {
        let now = Instant::now();
        let (mut library, commands) = Library::new(&context(), now);

        assert_eq!(
            commands,
            [Command::Request(Request::Search {
                generation: 1,
                query: Query::parse(""),
                sort: Sort::default(),
            })]
        );
        let reply = Reply::Search {
            generation: 1,
            result: Ok(listed(&["a", "b"])),
        };
        let commands = library.reply(reply, now);

        assert_eq!(
            commands,
            [Command::Request(Request::KnownValues { generation: 1 })]
        );
        assert_eq!(names(library.listed()), ["a", "b"]);
        assert_eq!(library.revision(), 1);
    }

    #[test]
    fn test_drops_replies_to_older_searches() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);

        let sort = Sort {
            key: SortKey::Name,
            descending: false,
        };
        let first = generation(&library.update(Msg::Sort(sort), &context(), now));
        let second = generation(&library.update(Msg::Sort(Sort::default()), &context(), now));
        library.reply(
            Reply::Search {
                generation: second,
                result: Ok(listed(&["new"])),
            },
            now,
        );
        library.reply(
            Reply::Search {
                generation: first,
                result: Ok(listed(&["old"])),
            },
            now,
        );

        assert_eq!(names(library.listed()), ["new"]);
    }

    #[test]
    fn test_search_applies_after_a_pause() {
        let start = Instant::now();
        let mut library = loaded(&["a"], start);

        library.update(
            Msg::Edited {
                text: "map:cp".into(),
                caret: 6,
            },
            &context(),
            start,
        );
        assert_eq!(library.next_deadline(), Some(start + SEARCH_DELAY));
        // Highlighted at once
        assert_eq!(library.highlights().len(), 1);
        // Typing on postpones it
        let later = start + SEARCH_DELAY / 2;
        library.update(
            Msg::Edited {
                text: "map:cp_".into(),
                caret: 7,
            },
            &context(),
            later,
        );
        assert_eq!(library.tick(start + SEARCH_DELAY), []);

        let commands = library.tick(later + SEARCH_DELAY);
        let [Command::Request(Request::Search { query, .. })] = &commands[..] else {
            panic!("not a search: {commands:?}")
        };
        assert_eq!(query, &Query::parse("map:cp_"));
        assert_eq!(library.next_deadline(), None);
    }

    #[test]
    fn test_the_problem_follows_the_search() {
        let start = Instant::now();
        let mut library = loaded(&["a"], start);
        library.update(
            Msg::Edited {
                text: "recorded:abc".into(),
                caret: 12,
            },
            &context(),
            start,
        );
        assert!(library.problem().is_none());
        library.tick(start + SEARCH_DELAY);
        assert!(
            library
                .problem()
                .is_some_and(crate::query::Problem::is_error)
        );
    }

    #[test]
    fn test_a_suggestion_sets_the_text() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        library.update(
            Msg::Edited {
                text: "ma".into(),
                caret: 2,
            },
            &context(),
            now,
        );
        let index = library
            .suggestions()
            .iter()
            .position(|suggestion| suggestion.label == "map:")
            .unwrap();

        let revision = library.suggestions_revision();
        let commands = library.update(Msg::Suggest { revision, index }, &context(), now);

        assert_eq!(
            commands,
            [Command::Ui(UiEffect::SetSearchText {
                text: "map:".into(),
                caret: 4,
            })]
        );
    }

    #[test]
    fn test_a_pick_sets_the_text_and_searches_at_once() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        library.update(
            Msg::Edited {
                text: "upward".into(),
                caret: 6,
            },
            &context(),
            now,
        );
        library.update(
            Msg::PickerSearch(Picker::Map, "bad".into()),
            &context(),
            now,
        );
        assert_eq!(library.picker_text(Picker::Map), "bad");
        assert!(!library.is_picking(Picker::Map));

        let commands = library.update(
            Msg::Pick(Picker::Map, Some("map:=pl_badwater".into())),
            &context(),
            now,
        );
        let text = "map:=pl_badwater upward";
        let [
            Command::Ui(UiEffect::SetSearchText { text: set, caret }),
            Command::Request(Request::Search { query, .. }),
        ] = &commands[..]
        else {
            panic!("{commands:?}");
        };
        assert_eq!((set.as_str(), *caret), (text, text.len()));
        assert_eq!(*query, Query::parse(text));
        // Not again once its time comes
        assert_eq!(library.next_deadline(), None);
        assert!(library.is_picking(Picker::Map));
        // The picker's search starts over
        assert_eq!(library.picker_text(Picker::Map), "");

        // Any takes it out
        let commands = library.update(Msg::Pick(Picker::Map, None), &context(), now);
        assert!(matches!(
            &commands[..],
            [
                Command::Ui(UiEffect::SetSearchText { text, .. }),
                Command::Request(Request::Search { .. }),
            ] if text == "upward"
        ));
    }

    /// The offers change only with what they're made from, which the pickers go by to list them
    /// again
    #[test]
    fn test_the_offers_revision_follows_what_they_are_made_of() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        let mut revision = library.offers_revision();
        let mut changed = |library: &Library| {
            let had = std::mem::replace(&mut revision, library.offers_revision());
            had != revision
        };

        let search = |text: &str| Msg::PickerSearch(Picker::Map, text.into());
        library.update(search("bad"), &context(), now);
        assert!(changed(&library));
        // The same text, as the popover sends as it opens
        library.update(search("bad"), &context(), now);
        assert!(!changed(&library));

        let edited = |text: &str| Msg::Edited {
            text: text.into(),
            caret: text.len(),
        };
        library.update(edited("upward"), &context(), now);
        assert!(changed(&library));
        // Only the caret
        library.update(
            Msg::Edited {
                text: "upward".into(),
                caret: 0,
            },
            &context(),
            now,
        );
        assert!(!changed(&library));

        // A pick, which sets the text and clears the picker's
        library.update(
            Msg::Pick(Picker::Map, Some("map:=pl_badwater".into())),
            &context(),
            now,
        );
        assert!(changed(&library));
        assert_eq!(library.picker_text(Picker::Map), "");
    }

    #[test]
    fn test_the_library_changing_searches_again_now_and_then() {
        let start = Instant::now();
        let mut library = loaded(&["a"], start);

        library.library_changed(start);
        // Not before the interval since the last search
        assert_eq!(library.next_deadline(), Some(start + REFRESH_INTERVAL));
        assert_eq!(library.tick(start + REFRESH_INTERVAL / 2), []);
        // Changes meanwhile make one search
        library.library_changed(start + REFRESH_INTERVAL / 2);
        let commands = library.tick(start + REFRESH_INTERVAL);
        let generation = generation(&commands);
        assert_eq!(library.tick(start + REFRESH_INTERVAL * 2), []);

        // And the known values once it answers
        let commands = library.reply(
            Reply::Search {
                generation,
                result: Ok(listed(&["a"])),
            },
            start + REFRESH_INTERVAL,
        );
        assert!(matches!(
            &commands[..],
            [Command::Request(Request::KnownValues { .. })]
        ));
    }

    #[test]
    fn test_the_same_list_keeps_its_revision_and_selection() {
        let now = Instant::now();
        let mut library = loaded(&["a", "b", "c"], now);
        let revision = library.revision();
        library.update(
            Msg::Select {
                revision,
                index: 1,
                shift: false,
            },
            &context(),
            now,
        );

        let commands = library.demos_changed(now);
        library.reply(
            Reply::Search {
                generation: generation(&commands),
                result: Ok(listed(&["a", "b", "c"])),
            },
            now,
        );
        assert_eq!(library.revision(), revision);
        assert!(library.selection().is_selected(1));

        // Another list carries it over by path
        let commands = library.demos_changed(now);
        library.reply(
            Reply::Search {
                generation: generation(&commands),
                result: Ok(listed(&["b", "c"])),
            },
            now,
        );
        assert_eq!(library.revision(), revision + 1);
        assert!(library.selection().is_selected(0));
        assert_eq!(library.selection().count(), 1);

        // A click on a row of an older list
        library.update(
            Msg::Select {
                revision,
                index: 1,
                shift: false,
            },
            &context(),
            now,
        );
        assert_eq!(library.selection().count(), 1);
    }

    #[test]
    fn test_what_shows() {
        let now = Instant::now();
        let context = context();
        let (mut library, commands) = Library::new(&context, now);
        assert_eq!(library.shown(&context), Shown::Loading);
        library.reply(
            Reply::Search {
                generation: generation(&commands),
                result: Err("no".into()),
            },
            now,
        );
        assert_eq!(library.shown(&context), Shown::Error("no"));
        let commands = library.update(Msg::Retry, &context, now);
        library.reply(
            Reply::Search {
                generation: generation(&commands),
                result: Ok(listed(&["a"])),
            },
            now,
        );
        assert_eq!(library.shown(&context), Shown::List);
    }

    #[test]
    fn test_why_it_is_empty() {
        let now = Instant::now();
        let mut library = loaded(&[], now);
        let mut context = context();
        assert_eq!(library.shown(&context), Shown::Empty(Empty::NoFolders));
        context.settings.demo_dirs = vec![dir()];
        assert_eq!(library.shown(&context), Shown::Empty(Empty::NoDemos));
        // Until a scan of them ends, which may find some
        context.scanned = false;
        assert_eq!(library.shown(&context), Shown::Loading);

        library.update(
            Msg::Edited {
                text: "x".into(),
                caret: 1,
            },
            &context,
            now,
        );
        let commands = library.tick(now + SEARCH_DELAY);
        library.reply(
            Reply::Search {
                generation: generation(&commands),
                result: Ok(listed(&[])),
            },
            now,
        );
        assert_eq!(library.shown(&context), Shown::Empty(Empty::NoMatches));
    }

    #[test]
    fn test_unanalyzed_demos() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        let mut context: Context = context();
        library.update(
            Msg::Edited {
                text: "player:x".into(),
                caret: 8,
            },
            &context,
            now,
        );
        let commands = library.tick(now + SEARCH_DELAY);
        let mut found = listed(&[]);
        found.unanalyzed = 3;
        library.reply(
            Reply::Search {
                generation: generation(&commands),
                result: Ok(found),
            },
            now,
        );
        let text = library.unanalyzed_text(&context).unwrap();
        assert!(text.starts_with("3 demos aren't analyzed yet"), "{text}");
        context.settings.background_analysis = false;
        assert_eq!(
            library.unanalyzed_text(&context).as_deref(),
            Some(
                "3 demos aren't analyzed yet (background analysis is off in Preferences), so the \
                 search can't tell whether they match"
            )
        );

        // And those whose parse failed, which analysis won't change
        let mut show = |unanalyzed, failed| {
            let mut found = listed(&[]);
            found.unanalyzed = unanalyzed;
            found.failed = failed;
            library.reply(
                Reply::Search {
                    generation: generation(&commands),
                    result: Ok(found),
                },
                now,
            );
            library.unanalyzed_text(&context)
        };
        // The reason is only the ones' that aren't analyzed yet
        assert_eq!(
            show(3, 2).as_deref(),
            Some(
                "3 demos aren't analyzed yet (background analysis is off in Preferences) and 2 \
                 couldn't be analyzed, so the search can't tell whether they match"
            )
        );
        assert_eq!(
            show(0, 1).as_deref(),
            Some("1 demo couldn't be analyzed, so the search can't tell whether they match")
        );
        assert_eq!(show(0, 0), None);
    }

    #[test]
    fn test_a_change_of_folders_searches_again() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        let mut context = context();
        assert_eq!(library.context_changed(&context, now), []);
        context.settings.demo_dirs = vec![dir()];
        assert_eq!(generation(&library.context_changed(&context, now)), 2);
    }

    #[test]
    fn test_a_demo_opens_with_the_search_that_found_it() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        library.update(
            Msg::Edited {
                text: "chat:gg".into(),
                caret: 7,
            },
            &context(),
            now,
        );
        let open = |library: &mut Library| {
            library.update(Msg::Open("/demos/a.dem".into()), &context(), now)
        };
        // The one the list shows, not one still being typed or loading
        let none = [Command::Push(Route::Details {
            path: "/demos/a.dem".into(),
            search: None,
        })];
        assert_eq!(open(&mut library), none);
        let commands = library.tick(now + SEARCH_DELAY);
        assert_eq!(open(&mut library), none);

        let reply = Reply::Search {
            generation: generation(&commands),
            result: Ok(listed(&["a"])),
        };
        library.reply(reply, now);
        // With the folder and plays it listed the demo with
        assert_eq!(
            open(&mut library),
            [Command::Push(Route::Details {
                path: "/demos/a.dem".into(),
                search: Some(Listing {
                    query: Query::parse("chat:gg"),
                    folder: Folder {
                        path: "/demos".into(),
                        label: "Demos".into(),
                    },
                    played: false,
                }),
            })]
        );
        // Not for a demo it doesn't list
        assert_eq!(
            library.update(Msg::Open("/demos/b.dem".into()), &context(), now),
            [Command::Push(Route::Details {
                path: "/demos/b.dem".into(),
                search: None,
            })]
        );
    }

    #[test]
    fn test_row_actions() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);

        assert_eq!(
            library.update(Msg::Open("/demos/a.dem".into()), &context(), now),
            [Command::Push(Route::Details {
                path: "/demos/a.dem".into(),
                search: None,
            })]
        );
        assert_eq!(
            library.update(Msg::Play("/demos/a.dem".into()), &context(), now),
            [Command::Request(Request::PlayDemo {
                path: "/demos/a.dem".into()
            })]
        );
        assert_eq!(
            library.update(
                Msg::MarkPlayed {
                    path: "/demos/a.dem".into(),
                    played: true
                },
                &context(),
                now
            ),
            [Command::Request(Request::MarkPlayed {
                paths: vec!["/demos/a.dem".into()],
                played: true
            })]
        );
    }

    #[test]
    fn test_plays() {
        let now = Instant::now();
        let mut library = loaded(&["a", "b", "c"], now);

        // A play TF2 started and the history recorded searches again at once
        let played = |played, recorded| Reply::PlayDemo {
            path: "/demos/a.dem".into(),
            played,
            recorded,
        };
        let commands = library.reply(played(Ok(()), Some(Ok(()))), now);
        assert_eq!(generation(&commands), 2);
        let notice = |reply, library: &mut Library| match library.reply(reply, now).as_slice() {
            [Command::Ui(UiEffect::Notify(notice))] => notice.clone(),
            commands => panic!("no notice: {commands:?}"),
        };
        assert_eq!(
            notice(played(Err("TF2 answered “no”".into()), None), &mut library),
            "Could not play the demo: TF2 answered “no”"
        );
        assert_eq!(
            notice(played(Ok(()), Some(Err("locked".into()))), &mut library),
            "Played, but the play couldn't be recorded: locked"
        );

        // The selection, all at once
        assert_eq!(library.update(Msg::MarkSelected(true), &context(), now), []);
        library.update(
            Msg::Select {
                revision: library.revision(),
                index: 0,
                shift: false,
            },
            &context(),
            now,
        );
        library.update(
            Msg::Select {
                revision: library.revision(),
                index: 2,
                shift: false,
            },
            &context(),
            now,
        );
        assert_eq!(
            library.update(Msg::MarkSelected(false), &context(), now),
            [Command::Request(Request::MarkPlayed {
                paths: vec!["/demos/a.dem".into(), "/demos/c.dem".into()],
                played: false
            })]
        );
        let commands = library.reply(
            Reply::Marked {
                played: false,
                result: Err("no history".into()),
            },
            now,
        );
        assert!(matches!(
            commands.as_slice(),
            [Command::Request(Request::Search { .. }), Command::Ui(UiEffect::Notify(notice))]
                if notice == "Could not mark as unplayed: no history"
        ));
    }

    #[test]
    fn test_a_search_that_needs_plays_it_couldnt_read() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);
        let unread = |library: &mut Library| {
            let commands = library.load(now);
            library.reply(
                Reply::Search {
                    generation: generation(&commands),
                    result: Ok(Listed {
                        plays_error: Some("damaged".into()),
                        ..listed(&[])
                    }),
                },
                now,
            );
        };

        // Not needed: the rows show no plays, and nothing says so
        unread(&mut library);
        assert_eq!(library.plays_problem(), None);

        library.update(
            Msg::Edited {
                text: "-has:played".into(),
                caret: 11,
            },
            &context(),
            now,
        );
        library.tick(now + SEARCH_DELAY);
        unread(&mut library);
        assert_eq!(
            library.plays_problem().as_deref(),
            Some("Could not read the play history, so the search found nothing: damaged")
        );
    }

    #[test]
    fn test_a_rename_searches_again() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);

        library.update(Msg::Rename("/demos/a.dem".into()), &context(), now);
        library.update(Msg::Dialog(dialogs::Msg::Text("b".into())), &context(), now);
        let commands = library.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        assert_eq!(
            commands,
            [Command::Request(Request::Rename {
                path: "/demos/a.dem".into(),
                new_path: dialogs::tests::in_demos("b.dem"),
            })]
        );

        let commands = library.reply(
            Reply::Renamed {
                path: "/demos/a.dem".into(),
                new_path: dialogs::tests::in_demos("b.dem"),
                result: Ok(()),
            },
            now,
        );
        assert!(library.dialog().is_none());
        assert!(matches!(
            &commands[..],
            [Command::Request(Request::Search { .. })]
        ));
    }

    #[test]
    fn test_a_delete_that_kept_the_sidecar_says_so() {
        let now = Instant::now();
        let mut library = loaded(&["a"], now);

        library.update(Msg::Delete("/demos/a.dem".into()), &context(), now);
        library.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        let told = "The demo is deleted, but a.json couldn't be: denied";
        let commands = library.reply(
            Reply::Deleted {
                path: "/demos/a.dem".into(),
                result: Ok(()),
                sidecar_kept: Some(told.into()),
            },
            now,
        );
        assert!(library.dialog().is_none());
        assert!(matches!(
            &commands[..],
            [
                Command::Ui(UiEffect::Notify(shown)),
                Command::Request(Request::Search { .. }),
            ] if shown == told
        ));
    }
}
