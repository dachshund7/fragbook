//! The demos of one folder: the search field, the sort, the list with its selection, and the
//! bottom bar
//!
//! The search applies half a second after the last edit. The list on screen stays until a new
//! one arrives, and replies to older loads are dropped. Every load clears the selection, which
//! is by index, and bumps the list's revision; a click on a row of an older revision is dropped.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use fragbook_core::demo::Demo;

use super::{
    Command, Context, Route, UiEffect,
    dialogs::{self, Dialog, Done, Outcome},
};
use crate::{
    autocomplete::{self, KnownValues, Suggestion},
    list::Sort,
    play,
    progress::ProgressDisplay,
    query::{self, Token},
    request::{Reply, Request},
    selection::{Selection, Totals},
    settings::DemoDir,
    text,
};

/// How long after the last edit the search applies
pub const SEARCH_DELAY: Duration = Duration::from_millis(500);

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
    ShowInFolder(String),
    Rename(String),
    Delete(String),
    /// Opens the folder in the file manager
    OpenFolder,
    TagSelected,
    DeleteSelected,
    Dialog(dialogs::Msg),
    /// Loads the list again after an error
    Retry,
}

#[derive(Debug)]
pub struct DemoList {
    dir: DemoDir,
    /// The search field as the user left it
    text: String,
    caret: usize,
    tokens: Vec<Token>,
    suggestions: Vec<Suggestion>,
    /// Bumped whenever `suggestions` changes
    suggestions_revision: u64,
    /// The query the list shows, or is loading
    query: String,
    /// When the text applies
    search_due: Option<Instant>,
    sort: Sort,
    known: KnownValues,
    demos: Arc<[Arc<Demo>]>,
    /// Bumped with each list that arrives
    revision: u64,
    /// Of the last load
    generation: u64,
    loading: bool,
    error: Option<String>,
    selection: Selection,
    progress: ProgressDisplay,
    dialog: Option<Dialog>,
}

impl DemoList {
    /// The list of `dir`'s demos, and the commands that load it
    #[must_use]
    pub fn new(dir: DemoDir, context: &Context, now: Instant) -> (Self, Vec<Command>) {
        let known = KnownValues::default();
        let mut list = Self {
            dir,
            suggestions: autocomplete::suggest("", Some(0), &known),
            suggestions_revision: 0,
            text: String::new(),
            caret: 0,
            tokens: Vec::new(),
            query: String::new(),
            search_due: None,
            sort: Sort::default(),
            known,
            demos: Arc::new([]),
            revision: 0,
            generation: 0,
            loading: false,
            error: None,
            selection: Selection::new(0),
            progress: ProgressDisplay::default(),
            dialog: None,
        };
        list.context_changed(context, now);
        let commands = list.load();

        (list, commands)
    }

    #[must_use]
    pub const fn dir(&self) -> &DemoDir {
        &self.dir
    }

    /// The search field's tokens, to colour its filters
    #[must_use]
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    /// The completions of the token at the caret, each the whole new query
    #[must_use]
    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }

    /// Changes whenever [`Self::suggestions`] does
    #[must_use]
    pub const fn suggestions_revision(&self) -> u64 {
        self.suggestions_revision
    }

    #[must_use]
    pub const fn sort(&self) -> Sort {
        self.sort
    }

    /// The demos shown
    #[must_use]
    pub const fn demos(&self) -> &Arc<[Arc<Demo>]> {
        &self.demos
    }

    /// Changes whenever [`Self::demos`] does
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether a list is loading. The old one stays on screen meanwhile.
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        self.loading
    }

    /// Why the list couldn't be loaded
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[must_use]
    pub const fn selection(&self) -> &Selection {
        &self.selection
    }

    /// The bottom bar's counts and sizes
    #[must_use]
    pub fn totals(&self) -> Totals {
        Totals::of(&self.demos, &self.selection)
    }

    /// What the bottom bar says about background analysis, if anything
    #[must_use]
    pub fn progress_text(&self, context: &Context) -> Option<String> {
        self.progress.text(context.pause, context.progress.left)
    }

    #[must_use]
    pub const fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        [self.search_due, self.progress.next_change()]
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
            Msg::Suggest { revision, index } => {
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
            Msg::Sort(sort) => {
                if sort == self.sort {
                    return Vec::new();
                }
                self.sort = sort;
                self.load()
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
            Msg::Open(path) => vec![Command::Push(Route::Details(path))],
            Msg::Play(path) => vec![match play::playdemo_command(&path) {
                Ok(command) => Command::Request(Request::Rcon { command }),
                Err(error) => Command::Ui(UiEffect::Notify(format!(
                    "Could not play the demo: {error}"
                ))),
            }],
            Msg::ShowInFolder(path) => vec![Command::Ui(UiEffect::ShowInFolder(path))],
            Msg::Rename(path) => {
                self.open_dialog(&path, Dialog::rename);
                Vec::new()
            }
            Msg::Delete(path) => {
                self.open_dialog(&path, Dialog::delete);
                Vec::new()
            }
            Msg::OpenFolder => vec![Command::Ui(UiEffect::OpenFolder(self.dir.path.clone()))],
            Msg::TagSelected => {
                let demos = self.selection.demos(&self.demos);
                if demos.is_empty() || self.dialog.is_some() {
                    return Vec::new();
                }
                let (dialog, request) = Dialog::tag_each(demos);
                self.dialog = Some(dialog);
                vec![Command::Request(request)]
            }
            Msg::DeleteSelected => {
                let demos = self.selection.demos(&self.demos);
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
                self.apply(outcome)
            }
            Msg::Retry => self.load(),
        }
    }

    /// A reply to one of the page's requests
    pub fn reply(&mut self, reply: Reply, _context: &Context, _now: Instant) -> Vec<Command> {
        match reply {
            Reply::Demos { generation, result } if generation == self.generation => {
                self.loading = false;
                match result {
                    Ok(demos) => {
                        self.selection = Selection::new(demos.len());
                        self.demos = demos;
                        self.revision += 1;
                        self.error = None;
                        // The cache knows the folder's demos now
                        vec![Command::Request(Request::KnownValues { generation })]
                    }
                    Err(error) => {
                        log::error!("Could not list {}: {error}", self.dir.path);
                        self.error = Some(error);
                        Vec::new()
                    }
                }
            }
            Reply::KnownValues { generation, values } if generation == self.generation => {
                self.known = values;
                self.suggestions = autocomplete::suggest(&self.text, Some(self.caret), &self.known);
                Vec::new()
            }
            Reply::Rcon {
                result: Err(error), ..
            } => vec![Command::Ui(UiEffect::Notify(format!(
                "Could not play the demo: {error}"
            )))],
            reply => match &mut self.dialog {
                Some(dialog) => {
                    let outcome = dialog.reply(&reply);
                    self.apply(outcome)
                }
                None => Vec::new(),
            },
        }
    }

    /// Another page changed demos
    pub fn demos_changed(&mut self, _context: &Context, _now: Instant) -> Vec<Command> {
        self.load()
    }

    pub fn context_changed(&mut self, context: &Context, now: Instant) {
        self.progress.update(
            context.settings.background_analysis,
            context.progress.left,
            now,
        );
    }

    pub fn tick(&mut self, _context: &Context, now: Instant) -> Vec<Command> {
        self.progress.tick(now);

        if self.search_due.is_some_and(|due| now >= due) {
            self.search_due = None;
            if self.text != self.query {
                self.query.clone_from(&self.text);
                return self.load();
            }
        }

        Vec::new()
    }

    fn edited(&mut self, text: String, caret: usize, now: Instant) {
        if text != self.text {
            self.tokens = query::tokenize(&text);
            self.text = text;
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

    fn load(&mut self) -> Vec<Command> {
        self.generation += 1;
        self.loading = true;

        vec![Command::Request(Request::Demos {
            generation: self.generation,
            dir: self.dir.path.clone(),
            sort: self.sort,
            filters: query::filters(&self.query),
        })]
    }

    fn open_dialog(&mut self, path: &str, dialog: impl FnOnce(&Demo) -> Dialog) {
        if self.dialog.is_none()
            && let Some(demo) = self.demos.iter().find(|demo| demo.path == path)
        {
            self.dialog = Some(dialog(demo));
        }
    }

    fn apply(&mut self, outcome: Outcome) -> Vec<Command> {
        let mut commands: Vec<Command> =
            outcome.request.into_iter().map(Command::Request).collect();
        if outcome.close {
            self.dialog = None;
        }
        if let Some(Done::Renamed { .. } | Done::Deleted { .. } | Done::Batch) = outcome.done {
            commands.extend(self.load());
            commands.push(Command::DemosChanged);
        }

        commands
    }
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a test that indexes wrongly fails")]
mod tests {
    use std::{sync::Arc, time::Instant};

    use fragbook_core::demo::{Demo, Filter, SortKey};

    use super::{DemoList, Msg, SEARCH_DELAY};
    use crate::{
        list::Sort,
        request::{Reply, Request},
        screens::{
            Command, Route, UiEffect, dialogs,
            tests::{context, dir},
        },
        selection::tests::demo,
    };

    fn demos(names: &[&str]) -> Arc<[Arc<Demo>]> {
        names.iter().map(|name| demo(name, 1000, &[])).collect()
    }

    fn generation(commands: &[Command]) -> u64 {
        match commands {
            [Command::Request(Request::Demos { generation, .. })] => *generation,
            _ => panic!("not a load: {commands:?}"),
        }
    }

    /// A list that has loaded `names`
    fn loaded(names: &[&str], now: Instant) -> DemoList {
        let (mut list, commands) = DemoList::new(dir(), &context(), now);
        let reply = Reply::Demos {
            generation: generation(&commands),
            result: Ok(demos(names)),
        };
        list.reply(reply, &context(), now);
        list
    }

    #[test]
    fn test_loads_on_open() {
        let now = Instant::now();
        let (mut list, commands) = DemoList::new(dir(), &context(), now);

        assert_eq!(
            commands,
            [Command::Request(Request::Demos {
                generation: 1,
                dir: "/demos".into(),
                sort: Sort::default(),
                filters: Vec::new(),
            })]
        );
        assert!(list.is_loading());
        let reply = Reply::Demos {
            generation: 1,
            result: Ok(demos(&["a", "b"])),
        };
        let commands = list.reply(reply, &context(), now);

        assert_eq!(
            commands,
            [Command::Request(Request::KnownValues { generation: 1 })]
        );
        assert!(!list.is_loading());
        assert_eq!(list.demos().len(), 2);
        assert_eq!(list.revision(), 1);
    }

    #[test]
    fn test_drops_replies_to_older_loads() {
        let now = Instant::now();
        let mut list = loaded(&["a"], now);

        let sort = Sort {
            key: SortKey::Name,
            descending: false,
        };
        let first = generation(&list.update(Msg::Sort(sort), &context(), now));
        let second = generation(&list.update(Msg::Sort(Sort::default()), &context(), now));
        // The second load answers first
        list.reply(
            Reply::Demos {
                generation: second,
                result: Ok(demos(&["new"])),
            },
            &context(),
            now,
        );
        list.reply(
            Reply::Demos {
                generation: first,
                result: Ok(demos(&["old"])),
            },
            &context(),
            now,
        );

        assert_eq!(list.demos()[0].name, "new");
    }

    #[test]
    fn test_search_applies_after_a_pause() {
        let start = Instant::now();
        let mut list = loaded(&["a"], start);

        list.update(
            Msg::Edited {
                text: "map:cp".into(),
                caret: 6,
            },
            &context(),
            start,
        );
        assert_eq!(list.next_deadline(), Some(start + SEARCH_DELAY));
        // Typing on postpones it
        let later = start + SEARCH_DELAY / 2;
        list.update(
            Msg::Edited {
                text: "map:cp_".into(),
                caret: 7,
            },
            &context(),
            later,
        );
        assert_eq!(list.tick(&context(), start + SEARCH_DELAY), []);

        let commands = list.tick(&context(), later + SEARCH_DELAY);
        let [Command::Request(Request::Demos { filters, .. })] = &commands[..] else {
            panic!("not a load: {commands:?}")
        };
        assert_eq!(filters, &[Filter::MapName("cp_".into())]);
        assert_eq!(list.next_deadline(), None);
    }

    #[test]
    fn test_a_suggestion_sets_the_text() {
        let now = Instant::now();
        let mut list = loaded(&["a"], now);
        list.update(
            Msg::Edited {
                text: "ma".into(),
                caret: 2,
            },
            &context(),
            now,
        );
        let index = list
            .suggestions()
            .iter()
            .position(|suggestion| suggestion.label == "map:")
            .unwrap();

        let revision = list.suggestions_revision();
        let commands = list.update(Msg::Suggest { revision, index }, &context(), now);

        assert_eq!(
            commands,
            [Command::Ui(UiEffect::SetSearchText {
                text: "map:".into(),
                caret: 4,
            })]
        );
        // The entry then reports the text it was given, which changes nothing
        list.update(
            Msg::Edited {
                text: "map:".into(),
                caret: 4,
            },
            &context(),
            now,
        );
        assert_eq!(list.tokens().len(), 1);
    }

    #[test]
    fn test_selection_is_for_one_revision() {
        let now = Instant::now();
        let mut list = loaded(&["a", "b", "c"], now);
        let revision = list.revision();

        list.update(
            Msg::Select {
                revision,
                index: 0,
                shift: false,
            },
            &context(),
            now,
        );
        list.update(
            Msg::Select {
                revision,
                index: 2,
                shift: true,
            },
            &context(),
            now,
        );
        assert_eq!(list.selection().count(), 3);

        // A click on a row of an older list
        list.update(
            Msg::Select {
                revision: revision - 1,
                index: 1,
                shift: false,
            },
            &context(),
            now,
        );
        assert_eq!(list.selection().count(), 3);

        // A new list clears it
        let commands = list.demos_changed(&context(), now);
        list.reply(
            Reply::Demos {
                generation: generation(&commands),
                result: Ok(demos(&["a", "b", "c"])),
            },
            &context(),
            now,
        );
        assert!(!list.selection().is_active());
    }

    #[test]
    fn test_row_actions() {
        let now = Instant::now();
        let mut list = loaded(&["a"], now);

        assert_eq!(
            list.update(Msg::Open("/demos/a.dem".into()), &context(), now),
            [Command::Push(Route::Details("/demos/a.dem".into()))]
        );
        assert_eq!(
            list.update(Msg::Play("/demos/a.dem".into()), &context(), now),
            [Command::Request(Request::Rcon {
                command: "playdemo \"/demos/a.dem\"".into()
            })]
        );
        assert_eq!(
            list.update(Msg::Play("/demos/\"a\".dem".into()), &context(), now),
            [Command::Ui(UiEffect::Notify(
                "Could not play the demo: TF2 can't play a demo whose path contains a \"".into()
            ))]
        );
    }

    #[test]
    fn test_a_rename_refreshes_every_list() {
        let now = Instant::now();
        let mut list = loaded(&["a"], now);

        list.update(Msg::Rename("/demos/a.dem".into()), &context(), now);
        list.update(Msg::Dialog(dialogs::Msg::Text("b".into())), &context(), now);
        let commands = list.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        assert_eq!(
            commands,
            [Command::Request(Request::Rename {
                path: "/demos/a.dem".into(),
                new_path: dialogs::tests::in_demos("b.dem"),
            })]
        );

        let commands = list.reply(
            Reply::Renamed {
                path: "/demos/a.dem".into(),
                new_path: dialogs::tests::in_demos("b.dem"),
                result: Ok(()),
            },
            &context(),
            now,
        );
        assert!(list.dialog().is_none());
        assert!(matches!(
            &commands[..],
            [
                Command::Request(Request::Demos { .. }),
                Command::DemosChanged
            ]
        ));
    }
}
