//! The details of one demo: its header data, which arrives first, then the parse that the tabs
//! show (players, bookmarks, the timeline)
//!
//! A page opened from a search that looks for what the highlights show (lines of chat and kills
//! with `chat:` and `kill:`, and airshots and streaks with `airshots:` and `streak:`) opens on the
//! timeline, showing only what the search found there, until the user asks for everything,
//! which marks what it found. It goes back to the players if the search found nothing there, as
//! one that matched the demo by its tags does, unless the user picked a tab meanwhile.
//!
//! The player it shows first is one a search about players found, as `player:x` finds x (see
//! [`players::first_found`]), else the main player: once both halves have loaded, unless the
//! user picked one meanwhile.
//!
//! Each half loads with its own generation and shows its own error. Switching tabs doesn't load
//! anything; tag and bookmark edits reload the header data, and a rename or delete changes the
//! page itself: a renamed demo keeps its page under the new path, a deleted one closes it.
//!
//! The header data is read again after every scan, and the parse and the play stats (which go by
//! the content) load again once the file is another than the one the parse read, by its stamp.
//! At once where it's another recording, by its header, as when TF2 has recorded another of the
//! name; where the header is the same, the file is more of the recording, as a copy still being
//! written, and if it only grew within the last [`MIN_AGE`](fragbook_core::demo::MIN_AGE), the
//! page keeps what it shows until the file has been left alone that long, so that a file being
//! written isn't parsed at every scan.
//!
//! A tag or bookmark change is an edit (a tag on or off, a bookmark added, replaced or deleted),
//! which the backend makes to the sidecar as it is then, so that what TF2 or another window
//! changed meanwhile stays. One runs at a time, and the next waits until the demo has been read
//! again after it, which shows what it did, or what the file holds if it failed: an edit or
//! delete fails if its event is gone from the file.

use std::{
    mem,
    sync::Arc,
    time::{Instant, SystemTime},
};

use fragbook_core::{
    backend::unix_now,
    demo::{
        Demo, DemoEvent, FileStamp,
        analyzer::{GameSummary, Highlight, PlayerSummary, UserId},
        settles_at,
    },
    library::{Listing, ParsedPlayers, found_highlights, found_players},
    plays::{PlayMethod, PlayStats},
};

use super::{
    Command, Context, UiEffect,
    dialogs::{self, Dialog, Done},
};
use crate::{
    bookmarks::{self, CHANGED_MEANWHILE, EventEdit},
    clip::{self, Around, ClipResolution, FieldErrors},
    play::{self, PlayButton, PlayOption},
    players::{self, Column, ScoreboardTab, Sort},
    request::{ClipRequest, Reply, Request, TickInterval},
    settings::SettingsChange,
    tags::{TagChange, TagPicker},
    timeline::{self, Category, SearchText, TimelineFilter},
};

/// The link the thumbnail's placeholder offers, to contribute one
pub const CONTRIBUTE_THUMBNAIL_URL: &str =
    "https://github.com/dachshund7/fragbook/wiki/Contributing-a-map-thumbnail";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Players,
    Bookmarks,
    Timeline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    Tab(Tab),
    /// Shows a player's details
    Player(UserId),
    Scoreboard(ScoreboardTab),
    /// A click on a column's header in the teams' tables, which sorts both by it, or the other
    /// way if they are
    SortPlayers(Column),
    /// Shows or hides a category of the timeline
    Category(Category, bool),
    /// The "All" box of the timeline's categories
    AllCategories,
    /// Picks a player whose highlights the timeline shows, with those of the others picked, or
    /// takes them out
    TimelinePlayer(UserId, bool),
    /// The "All Players" box of the timeline, which takes out every pick
    AllPlayers,
    /// The timeline's search
    TimelineSearch(String),
    /// Shows every category, for every player, without words, as the empty timeline offers
    ResetFilters,
    /// Shows only what the library's search found on the timeline, or everything
    FoundOnly(bool),
    /// A click on a play option: the main button's or the menu's
    Play(PlayOption),
    /// Marks the demo as played or unplayed
    MarkPlayed(bool),
    /// The tag picker opened, which loads the known tags the first time
    TagsOpened,
    TagSearch(String),
    /// Turns a tag of the demo on or off, saving at once
    ToggleTag(String),
    CreateTag(String),
    ShowInFolder,
    Rename,
    Delete,
    /// Opens a player's Steam profile
    SteamProfile(UserId),
    /// Copies a player's 64-bit Steam ID
    CopySteamId(UserId),
    ContributeThumbnail,
    AddBookmark,
    /// Edits the event at this index
    EditBookmark(usize),
    /// Asks whether to delete the event at this index
    DeleteBookmark(usize),
    /// For the bookmark dialog: its tick field
    BookmarkTick(String),
    /// For the bookmark dialog: its text field
    BookmarkText(String),
    /// Opens the dialog that records a clip, around what it's from, if anything
    RecordClip(Option<ClipFrom>),
    /// For the clip dialog: its start tick field
    ClipStart(String),
    /// For the clip dialog: its end tick field
    ClipEnd(String),
    /// For the clip dialog: the size to record at, which it remembers
    ClipResolution(ClipResolution),
    /// For the clip dialog of a SourceTV demo: the player to follow, or none for SourceTV's
    /// camera
    ClipFollow(Option<UserId>),
    /// Cancels the recording of this demo's clip
    CancelClip,
    /// For any of the page's dialogs
    Dialog(dialogs::Msg),
    /// Loads again what failed to load
    Retry,
}

/// The add or edit bookmark dialog
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookmarkDialog {
    /// The event edited, as it was when the dialog opened, which the edit replaces wherever it is
    /// in the file then; `None` for a new one
    editing: Option<DemoEvent>,
    tick: String,
    text: String,
    /// The backend's, if saving failed
    error: Option<String>,
    saving: bool,
}

impl BookmarkDialog {
    /// The dialog that starts with `event`, and edits it if `editing`
    fn new(event: &DemoEvent, editing: bool) -> Self {
        Self {
            editing: editing.then(|| event.clone()),
            tick: event.tick.to_string(),
            text: event.value.clone(),
            error: None,
            saving: false,
        }
    }

    #[must_use]
    pub const fn title(&self) -> &'static str {
        if self.editing.is_some() {
            "Edit Bookmark"
        } else {
            "Add Bookmark"
        }
    }

    #[must_use]
    pub fn tick(&self) -> &str {
        &self.tick
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    fn parsed_tick(&self, num_ticks: u32) -> Result<u64, &'static str> {
        let tick = self
            .tick
            .trim()
            .parse()
            .map_err(|_error| "The tick must be a whole number")?;
        bookmarks::validate_tick(tick, num_ticks)?;

        Ok(tick)
    }

    /// The error under the tick field, for a demo of `num_ticks`
    #[must_use]
    pub fn tick_error(&self, num_ticks: u32) -> Option<&'static str> {
        self.parsed_tick(num_ticks).err()
    }

    #[must_use]
    pub fn text_error(&self) -> Option<&'static str> {
        bookmarks::validate_text(&self.text).err()
    }

    /// The backend's error, if saving failed
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[must_use]
    pub fn can_save(&self, num_ticks: u32) -> bool {
        !self.saving && self.tick_error(num_ticks).is_none() && self.text_error().is_none()
    }
}

/// What a clip is recorded around
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipFrom {
    /// The demo's event at this index: a bookmark or a killstreak
    Event(usize),
    /// The parse's highlight at this index
    Highlight(usize),
}

/// The dialog that records a clip
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipDialog {
    start: String,
    end: String,
    /// The player a SourceTV demo's clip follows; never one in a POV demo's, which shows its
    /// recorder's view
    follow: Option<UserId>,
    resolution: ClipResolution,
    /// Why the recording didn't start
    error: Option<String>,
    starting: bool,
    /// Canceled as it started: it closes as the start's reply comes, however it ended
    canceling: bool,
}

impl ClipDialog {
    #[must_use]
    pub fn start(&self) -> &str {
        &self.start
    }

    #[must_use]
    pub fn end(&self) -> &str {
        &self.end
    }

    /// The player to follow, none for SourceTV's camera
    #[must_use]
    pub const fn follow(&self) -> Option<UserId> {
        self.follow
    }

    /// The size to record at: the settings' as the dialog opened, until another is picked
    #[must_use]
    pub const fn resolution(&self) -> ClipResolution {
        self.resolution
    }

    /// Why the recording didn't start, if it didn't
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether the recording is starting
    #[must_use]
    pub const fn starting(&self) -> bool {
        self.starting
    }

    /// Whether its start was canceled, which it waits for
    #[must_use]
    pub const fn canceling(&self) -> bool {
        self.canceling
    }

    /// What the fields come to, for the demo's parse
    #[must_use]
    pub fn check(&self, summary: &GameSummary) -> ClipCheck {
        let ticks = clip::validate(
            &self.start,
            &self.end,
            u32::from(summary.last_tick),
            summary.interval_per_tick,
        );
        let start = ticks.map_or(0, |(start, _)| start);
        ClipCheck {
            ticks,
            follow: self
                .follow
                .and_then(|follow| clip::name_at(summary, follow, start)),
            interval_per_tick: summary.interval_per_tick,
            starting: self.starting,
        }
    }
}

/// What the clip dialog's fields come to, for the demo's parse: made once for each render, as it
/// goes through the highlights for the name to follow
#[derive(Clone, Debug, PartialEq)]
pub struct ClipCheck {
    /// The ticks, or what's wrong with the fields
    ticks: Result<(u32, u32), FieldErrors>,
    /// The name TF2 is to follow, at the clip's start
    follow: Option<String>,
    interval_per_tick: f32,
    starting: bool,
}

impl ClipCheck {
    /// What's wrong with the fields
    #[must_use]
    pub fn field_errors(&self) -> FieldErrors {
        self.ticks.err().unwrap_or_default()
    }

    /// Why the clip can't follow the player picked, if it can't
    #[must_use]
    pub fn follow_error(&self) -> Option<&'static str> {
        clip::follow_problem(self.follow.as_deref()?)
    }

    /// How long the clip is, once its fields are right
    #[must_use]
    pub fn length(&self) -> Option<String> {
        let (start, end) = self.ticks.ok()?;
        Some(clip::length_text(start, end, self.interval_per_tick))
    }

    #[must_use]
    pub fn can_record(&self) -> bool {
        !self.starting && self.ticks.is_ok() && self.follow_error().is_none()
    }
}

/// A dialog of the details page
#[derive(Clone, Debug)]
pub enum DetailsDialog {
    /// Rename or delete the demo
    Demo(Dialog),
    Bookmark(BookmarkDialog),
    Clip(ClipDialog),
    /// Delete `event` after asking this
    DeleteBookmark {
        event: DemoEvent,
        question: String,
        deleting: bool,
    },
}

/// What the page knows of the file a parse is of
#[derive(Debug, Default)]
struct Analyzed {
    /// Its stamp: the parse's own, or for one that failed, the header's read nearest it. `None`
    /// for one that failed where the header couldn't be read either, which any file read after is
    /// another than.
    stamp: Option<FileStamp>,
    /// The header read at that stamp, if one was, which tells another recording from more of the
    /// same one
    header: Option<Arc<Demo>>,
    /// Whether the parse arrived before the first header read, which it's taken to be of: the two
    /// are read at the same time, so they find the file as it is, but where something writes it
    /// in that moment
    before_header: bool,
}

/// Where a tag or bookmark change is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    Idle,
    Saving,
    /// Saved: the demo is read again, and the next change waits for it
    Reloading,
}

/// What one of the page's loads brought, once it arrived or failed, and the generation of the
/// last one asked for, which its reply carries: a reply to an older one is dropped
#[derive(Debug)]
struct Load<T> {
    generation: u64,
    value: Option<Result<T, String>>,
}

impl<T> Load<T> {
    const fn new() -> Self {
        Self {
            generation: 0,
            value: None,
        }
    }

    /// Asks for another load, keeping what shows until it answers, and returns its generation
    const fn start(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// Whether a reply of `generation` answers the last load asked for
    const fn is_current(&self, generation: u64) -> bool {
        generation == self.generation
    }

    const fn get(&self) -> Option<&Result<T, String>> {
        self.value.as_ref()
    }

    /// The value, if it loaded
    fn loaded(&self) -> Option<&T> {
        self.value.as_ref()?.as_ref().ok()
    }
}

#[derive(Debug)]
pub struct Details {
    path: String,
    /// The header data
    demo: Load<Arc<Demo>>,
    /// The parse
    summary: Load<Arc<GameSummary>>,
    /// The play stats
    plays: Load<PlayStats>,
    tab: Tab,
    player: Option<UserId>,
    scoreboard: ScoreboardTab,
    /// How the teams' tables are sorted
    player_sort: Sort,
    filter: TimelineFilter,
    /// The library's search the page was opened from, if it's about players (see
    /// [`Query::finds_players`](crate::query::Query::finds_players)), as every one that can find
    /// highlights is, with what it knew of the demo
    search: Option<Listing>,
    /// The parse's players as the search reads them, made once for each parse
    parsed_players: Option<ParsedPlayers>,
    /// What the parse's highlights say, by index, for the timeline's search, made once for each
    /// parse
    search_texts: Vec<SearchText>,
    /// The indices of the highlights the search found, in order
    found: Arc<[usize]>,
    /// Whether the page is on the timeline for the search, which it leaves if the search finds
    /// nothing there, until the user picks a tab or it's known
    awaiting_found: bool,
    /// The indices of the highlights that pass the filter
    highlights: Arc<[usize]>,
    /// Bumped whenever `highlights` or `marked` changes
    highlights_revision: u64,
    play: PlayButton,
    tag_picker: TagPicker,
    tag_search: String,
    write: Write,
    dialog: Option<DetailsDialog>,
    /// The file the last parse that arrived is of, which the play stats loaded with it are of too.
    /// A header that fails to read doesn't change it, so that the next one read is compared with
    /// the file the parse read.
    analyzed: Analyzed,
    /// When to read the header again, to see whether the file, another than the one the parse
    /// read, has been left alone long enough to parse it again
    settle: Option<Instant>,
}

impl Details {
    /// The details of the demo at `path`, opened from the library's `search`, and the commands
    /// that load them
    #[must_use]
    pub fn new(path: String, search: Option<Listing>) -> (Self, Vec<Command>) {
        let search = search.filter(|search| search.query.finds_players());
        let finds = search
            .as_ref()
            .is_some_and(|search| search.query.finds_highlights());
        let mut filter = TimelineFilter::default();
        filter.found_only = finds;
        let mut details = Self {
            path,
            demo: Load::new(),
            summary: Load::new(),
            plays: Load::new(),
            tab: if finds { Tab::Timeline } else { Tab::default() },
            player: None,
            scoreboard: ScoreboardTab::default(),
            player_sort: Sort::default(),
            filter,
            awaiting_found: finds,
            search,
            parsed_players: None,
            search_texts: Vec::new(),
            found: Arc::new([]),
            highlights: Arc::new([]),
            highlights_revision: 0,
            play: PlayButton::default(),
            tag_picker: TagPicker::default(),
            tag_search: String::new(),
            write: Write::Idle,
            dialog: None,
            analyzed: Analyzed::default(),
            settle: None,
        };
        let commands = details.load_all();

        (details, commands)
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The header data, once it arrived or failed
    #[must_use]
    pub const fn demo(&self) -> Option<&Result<Arc<Demo>, String>> {
        self.demo.get()
    }

    /// The parse, once it arrived or failed
    #[must_use]
    pub const fn summary(&self) -> Option<&Result<Arc<GameSummary>, String>> {
        self.summary.get()
    }

    /// What the play history knows of the demo, once it arrived or failed
    #[must_use]
    pub const fn plays(&self) -> Option<&Result<PlayStats, String>> {
        self.plays.get()
    }

    #[must_use]
    pub const fn tab(&self) -> Tab {
        self.tab
    }

    /// The player whose details show
    #[must_use]
    pub const fn player(&self) -> Option<UserId> {
        self.player
    }

    /// The scoreboard chosen, which shows if the player has it
    #[must_use]
    pub const fn scoreboard(&self) -> ScoreboardTab {
        self.scoreboard
    }

    /// How the teams' tables are sorted
    #[must_use]
    pub const fn player_sort(&self) -> Sort {
        self.player_sort
    }

    #[must_use]
    pub const fn filter(&self) -> &TimelineFilter {
        &self.filter
    }

    /// The indices of the highlights the timeline shows
    #[must_use]
    pub const fn highlights(&self) -> &Arc<[usize]> {
        &self.highlights
    }

    /// Whether the timeline waits for the header data, which the library's search may look at, to
    /// show what it found, and shows nothing until then, whatever its filters
    #[must_use]
    pub fn timeline_waits(&self) -> bool {
        self.finds_highlights() && self.demo.get().is_none()
    }

    /// The indices of the highlights the library's search found, in order
    #[must_use]
    pub const fn found(&self) -> &Arc<[usize]> {
        &self.found
    }

    /// The indices of the highlights to mark as the search's finds, in order: those it found,
    /// while the timeline shows the others too
    #[must_use]
    pub fn marked(&self) -> &[usize] {
        if self.filter.found_only {
            &[]
        } else {
            &self.found
        }
    }

    #[must_use]
    pub const fn highlights_revision(&self) -> u64 {
        self.highlights_revision
    }

    #[must_use]
    pub const fn play_button(&self) -> &PlayButton {
        &self.play
    }

    /// The tags to offer for the search, whether the demo has each, and the one to offer creating
    #[must_use]
    pub fn tag_options(&self) -> (Vec<(String, bool)>, Option<String>) {
        let tags = self.tags();
        (
            self.tag_picker.options(tags, &self.tag_search),
            self.tag_picker.create_option(tags, &self.tag_search),
        )
    }

    /// The demo's tags
    #[must_use]
    pub fn tags(&self) -> &[String] {
        self.loaded_demo().map_or(&[], |demo| &demo.tags)
    }

    #[must_use]
    pub fn tag_search(&self) -> &str {
        &self.tag_search
    }

    /// Whether a tag or bookmark change is being saved, or the demo read again after one, which
    /// disables the tag picker and the bookmark dialogs' buttons
    #[must_use]
    pub const fn is_writing(&self) -> bool {
        !matches!(self.write, Write::Idle)
    }

    /// Whether Rename and Delete are offered: once the demo is read, but not while a change is
    /// saved, whose reply goes by the demo's path, which a rename changes, nor while a clip
    /// records from it, as TF2 plays it through a link to its path
    #[must_use]
    pub fn can_rename_or_delete(&self, context: &Context) -> bool {
        self.loaded_demo().is_some() && !self.is_writing() && !context.clip.is_recording(&self.path)
    }

    /// Whether the recording of a clip of the demo can be canceled
    #[must_use]
    pub fn can_cancel_clip(&self, context: &Context) -> bool {
        context.clip.is_recording(&self.path) && context.clip.state.can_cancel()
    }

    #[must_use]
    pub const fn dialog(&self) -> Option<&DetailsDialog> {
        self.dialog.as_ref()
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.play.next_change().into_iter().chain(self.settle).min()
    }

    fn loaded_demo(&self) -> Option<&Arc<Demo>> {
        self.demo.loaded()
    }

    fn loaded_summary(&self) -> Option<&Arc<GameSummary>> {
        self.summary.loaded()
    }

    /// A player of the parse, if it loaded
    fn find_player(&self, user_id: UserId) -> Option<&PlayerSummary> {
        self.loaded_summary()?
            .players
            .iter()
            .find(|player| player.user_id == user_id)
    }

    pub fn update(&mut self, msg: Msg, context: &Context, now: Instant) -> Vec<Command> {
        match msg {
            Msg::Tab(tab) => {
                self.tab = tab;
                self.awaiting_found = false;
            }
            Msg::Player(player) => self.player = Some(player),
            Msg::Scoreboard(tab) => self.scoreboard = tab,
            Msg::SortPlayers(column) => self.player_sort = self.player_sort.clicked(column),
            Msg::Category(..)
            | Msg::AllCategories
            | Msg::TimelinePlayer(..)
            | Msg::AllPlayers
            | Msg::TimelineSearch(_)
            | Msg::ResetFilters
            | Msg::FoundOnly(_) => self.update_filter(msg),
            Msg::Play(option) => return self.play(option, context, now),
            Msg::TagsOpened => {
                if self.tag_picker.needs_known_tags() {
                    return vec![Command::Request(Request::KnownTags)];
                }
            }
            Msg::TagSearch(search) => self.tag_search = search,
            Msg::ToggleTag(tag) => {
                let change = TagPicker::toggle(self.tags(), &tag);
                return self.save_tags(change);
            }
            Msg::CreateTag(tag) => {
                let change = self.tag_picker.create(&tag);
                return self.save_tags(change);
            }
            Msg::ShowInFolder => {
                return vec![Command::Ui(UiEffect::ShowInFolder(self.path.clone()))];
            }
            Msg::MarkPlayed(played) => {
                return vec![Command::Request(Request::MarkPlayed {
                    paths: vec![self.path.clone()],
                    played,
                })];
            }
            Msg::Rename => self.open_demo_dialog(Dialog::rename, context),
            Msg::Delete => self.open_demo_dialog(Dialog::delete, context),
            Msg::SteamProfile(user_id) => {
                return self
                    .find_player(user_id)
                    .and_then(players::steam_profile_url)
                    .map(|url| Command::Ui(UiEffect::OpenUri(url)))
                    .into_iter()
                    .collect();
            }
            Msg::CopySteamId(user_id) => {
                let Some(steam_id) = self.find_player(user_id).and_then(players::steam_id) else {
                    return Vec::new();
                };
                return vec![
                    Command::Ui(UiEffect::Copy(steam_id.to_owned())),
                    Command::Ui(UiEffect::Notify(format!("Copied SteamID {steam_id}"))),
                ];
            }
            Msg::ContributeThumbnail => {
                return vec![Command::Ui(UiEffect::OpenUri(
                    CONTRIBUTE_THUMBNAIL_URL.into(),
                ))];
            }
            Msg::AddBookmark
            | Msg::EditBookmark(_)
            | Msg::DeleteBookmark(_)
            | Msg::BookmarkTick(_)
            | Msg::BookmarkText(_) => self.update_bookmarks(msg),
            Msg::RecordClip(_)
            | Msg::ClipStart(_)
            | Msg::ClipEnd(_)
            | Msg::ClipResolution(_)
            | Msg::ClipFollow(_)
            | Msg::CancelClip => {
                return self.update_clip(msg, context);
            }
            Msg::Dialog(msg) => return self.update_dialog(msg, context),
            Msg::Retry => return self.load_all(),
        }

        Vec::new()
    }

    /// Opens the clip dialog, edits its fields, and cancels the recording
    fn update_clip(&mut self, msg: Msg, context: &Context) -> Vec<Command> {
        match msg {
            Msg::RecordClip(from) => self.open_clip_dialog(from, context),
            Msg::ClipStart(start) => {
                if let Some(dialog) = self.editable_clip_dialog() {
                    dialog.start = start;
                    dialog.error = None;
                }
            }
            Msg::ClipEnd(end) => {
                if let Some(dialog) = self.editable_clip_dialog() {
                    dialog.end = end;
                    dialog.error = None;
                }
            }
            // Remembered as it's picked, as the play option is. Compared with the dialog's, not
            // the settings', which a pick made before the last one's change came back would
            // find unchanged.
            Msg::ClipResolution(resolution) => {
                if let Some(dialog) = self.editable_clip_dialog()
                    && resolution != dialog.resolution
                {
                    dialog.resolution = resolution;
                    dialog.error = None;
                    return vec![Command::Request(Request::Settings(
                        SettingsChange::ClipResolution(resolution),
                    ))];
                }
            }
            Msg::ClipFollow(follow) => {
                let stv = self.loaded_summary().is_some_and(|summary| summary.is_stv);
                if let Some(dialog) = self.editable_clip_dialog()
                    && stv
                {
                    dialog.follow = follow;
                    dialog.error = None;
                }
            }
            Msg::CancelClip if self.can_cancel_clip(context) => {
                return vec![Command::Request(Request::CancelClip)];
            }
            _ => {}
        }
        Vec::new()
    }

    /// Changes the timeline's filters, and filters its highlights again
    fn update_filter(&mut self, msg: Msg) {
        match msg {
            Msg::Category(category, visible) => self.filter.set_visible(category, visible),
            Msg::AllCategories => self.filter.toggle_all(),
            Msg::TimelinePlayer(player, picked) => self.filter.set_player_picked(player, picked),
            Msg::AllPlayers => self.filter.clear_players(),
            Msg::TimelineSearch(text) => self.filter.text = text,
            Msg::ResetFilters => self.filter.reset(),
            Msg::FoundOnly(found_only) => {
                if found_only != self.filter.found_only && !self.found.is_empty() {
                    // What's marked changes, even where the list stays the same
                    self.highlights_revision += 1;
                }
                self.filter.found_only = found_only;
            }
            _ => return,
        }
        self.filter_highlights();
    }

    /// Opens the bookmark dialogs, and edits the bookmark dialog's fields
    fn update_bookmarks(&mut self, msg: Msg) {
        match msg {
            Msg::AddBookmark => {
                if self.dialog.is_none() && self.loaded_demo().is_some() {
                    let dialog = BookmarkDialog::new(&bookmarks::new_bookmark(), false);
                    self.dialog = Some(DetailsDialog::Bookmark(dialog));
                }
            }
            Msg::EditBookmark(index) => {
                let event = self
                    .loaded_demo()
                    .and_then(|demo| demo.events.get(index))
                    .filter(|event| bookmarks::can_edit(event));
                if self.dialog.is_none()
                    && let Some(event) = event
                {
                    let dialog = BookmarkDialog::new(event, true);
                    self.dialog = Some(DetailsDialog::Bookmark(dialog));
                }
            }
            Msg::DeleteBookmark(index) => {
                let event = self
                    .loaded_demo()
                    .and_then(|demo| demo.events.get(index))
                    .cloned();
                if self.dialog.is_none()
                    && let Some(event) = event
                {
                    self.dialog = Some(DetailsDialog::DeleteBookmark {
                        question: bookmarks::delete_question(&event),
                        event,
                        deleting: false,
                    });
                }
            }
            Msg::BookmarkTick(tick) => {
                if let Some(DetailsDialog::Bookmark(dialog)) = &mut self.dialog {
                    dialog.tick = tick;
                    dialog.error = None;
                }
            }
            Msg::BookmarkText(text) => {
                if let Some(DetailsDialog::Bookmark(dialog)) = &mut self.dialog {
                    dialog.text = text;
                    dialog.error = None;
                }
            }
            _ => {}
        }
    }

    /// A reply to one of the page's requests
    pub fn reply(&mut self, reply: Reply, now: Instant) -> Vec<Command> {
        match reply {
            Reply::Demo { generation, result } if self.demo.is_current(generation) => {
                return self.header_read(result, now);
            }
            Reply::Details { generation, result } if self.summary.is_current(generation) => {
                return self.parsed(result);
            }
            Reply::KnownTags(known) => self.tag_picker.set_known_tags(known),
            Reply::TagsSet { path, result } if path == self.path => {
                let mut commands = self.written();
                if let Err(error) = result {
                    commands.push(Command::Ui(UiEffect::Notify(format!(
                        "Could not save the tags: {error}"
                    ))));
                }
                return commands;
            }
            Reply::EventsSet { path, result } if path == self.path => {
                return self.events_set(result);
            }
            // Of the preferred play option, which the play menu sets
            Reply::Settings(Err(error)) => {
                return vec![Command::Ui(super::settings_not_saved(&error))];
            }
            Reply::PlayStats { generation, result } if self.plays.is_current(generation) => {
                if let Err(error) = &result {
                    log::error!("Could not read the plays of {}: {error}", self.path);
                }
                self.plays.value = Some(result);
            }
            Reply::PlayDemo {
                played, recorded, ..
            } => {
                self.play.finished(played.is_ok(), now);
                if let Err(error) = &played {
                    log::error!("Could not play {}: {error}", self.path);
                }
                return match play::play_failure(&played, recorded.as_ref()) {
                    Some(failure) => vec![Command::Ui(UiEffect::Notify(failure))],
                    // At once, rather than when the play history's change reads them again
                    None => self.load_plays(),
                };
            }
            Reply::PlayRecorded { result, .. } => {
                return match result {
                    Ok(()) => self.load_plays(),
                    Err(error) => vec![Command::Ui(UiEffect::Notify(format!(
                        "Copied, but the play couldn't be recorded: {error}"
                    )))],
                };
            }
            Reply::ClipStarted(result) => return self.clip_started(result),
            Reply::ClipCanceled => {}
            Reply::Marked { played, result } => {
                let mut commands = self.load_plays();
                if let Some(failure) = play::mark_failure(played, &result) {
                    commands.push(Command::Ui(UiEffect::Notify(failure)));
                }
                return commands;
            }
            reply => {
                if let Some(DetailsDialog::Demo(dialog)) = &mut self.dialog {
                    let outcome = dialog.reply(&reply);
                    if outcome.close {
                        self.dialog = None;
                    }
                    return match outcome.done {
                        Some(Done::Renamed { new_path }) => {
                            self.path = new_path;
                            self.renamed()
                        }
                        Some(Done::Deleted { sidecar_kept }) => std::iter::once(Command::Close)
                            .chain(sidecar_kept.map(|told| Command::Ui(UiEffect::Notify(told))))
                            .collect(),
                        Some(Done::Batch) | None => Vec::new(),
                    };
                }
            }
        }

        Vec::new()
    }

    /// Whether the recording the clip dialog asked for started: the dialog closes, or says why
    /// not
    fn clip_started(&mut self, result: Result<(), String>) -> Vec<Command> {
        match (self.clip_dialog_mut(), result) {
            // Canceled as it started: whatever stopped it, the cancel did if nothing else
            (Some(dialog), _) if dialog.canceling => self.dialog = None,
            (Some(_), Ok(())) => self.dialog = None,
            (Some(dialog), Err(error)) => {
                dialog.starting = false;
                dialog.error = Some(error);
            }
            (None, Ok(())) => {}
            (None, Err(error)) => {
                return vec![Command::Ui(UiEffect::Notify(clip::failure_text(&error)))];
            }
        }
        Vec::new()
    }

    /// Another page changed demos, maybe this one
    pub fn demos_changed(&mut self) -> Vec<Command> {
        self.load_demo()
    }

    /// The play history changed, maybe for this demo
    pub fn plays_changed(&mut self) -> Vec<Command> {
        self.load_plays()
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Command> {
        self.play.tick(now);
        if self.settle.is_some_and(|settle| now >= settle) {
            self.settle = None;
            return self.load_demo();
        }
        Vec::new()
    }

    /// The header data arrived, or failed
    fn header_read(&mut self, result: Result<Arc<Demo>, String>, now: Instant) -> Vec<Command> {
        if let Err(error) = &result {
            log::error!("Could not read {}: {error}", self.path);
        }
        // The headers' cache answers with the same demo while its files are as they were, as after
        // most scans
        let unchanged = matches!(
            (self.loaded_demo(), &result),
            (Some(shown), Ok(read)) if Arc::ptr_eq(shown, read)
        );
        // The play stats of a file that couldn't be read before may have failed with it, where the
        // parse, of the file as it is now, didn't
        let plays_failed_unread = matches!(self.demo.get(), Some(Err(_unread)))
            && matches!(self.plays.get(), Some(Err(_failed)));
        let read = result.as_ref().ok().map(Arc::clone);
        self.demo.value = Some(result);
        // Read after the change, so the next one starts from what's on disk
        if self.write == Write::Reloading {
            self.write = Write::Idle;
        }
        let Some(read) = read else {
            // A parse that arrived before it keeps its own stamp, or is of a file that couldn't
            // be read
            self.analyzed.before_header = false;
            return Vec::new();
        };
        if self.analysis_outdated(&read, now) {
            return self.another_recording();
        }
        // The search may look at the header, as `client:me chat:gg` does
        if self.search.is_some() && !unchanged {
            self.find();
        }
        if plays_failed_unread {
            return self.load_plays();
        }
        Vec::new()
    }

    /// Whether the parse and the play stats are of another file than `read`, which isn't one still
    /// being written: more of the same recording, by its header, that only grew since the parse,
    /// within the last [`MIN_AGE`](fragbook_core::demo::MIN_AGE). The header is read again once
    /// it has been left alone that long, and what shows stays meanwhile, the players picked too.
    fn analysis_outdated(&mut self, read: &Arc<Demo>, now: Instant) -> bool {
        self.settle = None;
        // A parse still loading is compared with the header once it arrives
        if self.summary.get().is_none() {
            return false;
        }
        let analyzed = &mut self.analyzed;
        // A parse that failed is of this file, as one that didn't is if it read it
        if mem::take(&mut analyzed.before_header) {
            analyzed.stamp.get_or_insert(read.stamp);
        }
        let Some(stamp) = analyzed.stamp else {
            // Failed where the file couldn't be read
            return true;
        };
        if stamp == read.stamp {
            analyzed.header = Some(Arc::clone(read));
            return false;
        }
        if analyzed
            .header
            .as_ref()
            .is_some_and(|header| !header.same_header(read))
        {
            return true;
        }
        // More of the same recording, or of one whose header wasn't read at the parse's stamp
        match settles_at(read.stamp.modified_time, SystemTime::now(), now) {
            Some(settles) if read.stamp.may_follow(stamp) => {
                self.settle = Some(settles);
                false
            }
            _ => true,
        }
    }

    /// The parse arrived with the stamp of the file it read, or failed
    fn parsed(&mut self, result: Result<(Arc<GameSummary>, FileStamp), String>) -> Vec<Command> {
        let shown = self.loaded_demo().map(Arc::clone);
        let (result, stamp) = match result {
            Ok((summary, stamp)) => (Ok(summary), Some(stamp)),
            Err(error) => {
                log::error!("Could not analyze {}: {error}", self.path);
                (Err(error), shown.as_ref().map(|demo| demo.stamp))
            }
        };
        // The header read at its stamp: the one shown, or the one the last parse was known to be
        // of, as when this one waited for a parse in progress that read the file before it changed
        let header = [shown.as_ref(), self.analyzed.header.as_ref()]
            .into_iter()
            .flatten()
            .find(|header| Some(header.stamp) == stamp)
            .map(Arc::clone);
        self.analyzed = Analyzed {
            stamp,
            header,
            before_header: self.demo.get().is_none(),
        };
        self.parsed_players = self
            .search
            .as_ref()
            .and(result.as_ref().ok())
            .map(|summary| ParsedPlayers::new(summary));
        self.search_texts = result.as_ref().map_or_else(
            |_error| Vec::new(),
            |summary| timeline::search_texts(summary),
        );
        self.summary.value = Some(result);
        self.find();
        // Of another file than the header shown: one TF2 recorded more of before the parse read
        // it, or after, as a parse in progress that this one waited for may have read it before
        // the header. Reading the header again tells which, and whether to parse again.
        if shown.is_some_and(|shown| Some(shown.stamp) != stamp) {
            return self.load_demo();
        }
        Vec::new()
    }

    fn load_all(&mut self) -> Vec<Command> {
        let mut commands = self.load_demo();
        commands.extend(self.load_analysis());

        commands
    }

    /// Loads the parse and the play stats anew, showing them as loading meanwhile
    fn load_analysis(&mut self) -> Vec<Command> {
        self.summary.value = None;
        self.plays.value = None;
        self.parsed_players = None;
        self.search_texts = Vec::new();
        self.find();
        let mut commands = vec![self.load_summary()];
        commands.extend(self.load_plays());

        commands
    }

    /// The file at the path is another recording than the one shown: its parse and plays load
    /// anew, and what was picked of the old one's players goes, as its players are others, and so
    /// does a clip dialog, whose ticks and players to follow were the old parse's, unless its
    /// recording is starting
    fn another_recording(&mut self) -> Vec<Command> {
        self.player = None;
        self.filter.clear_players();
        if matches!(&self.dialog, Some(DetailsDialog::Clip(dialog)) if !dialog.starting) {
            self.dialog = None;
        }
        self.load_analysis()
    }

    fn load_summary(&mut self) -> Command {
        Command::Request(Request::Details {
            generation: self.summary.start(),
            path: self.path.clone(),
        })
    }

    /// The demo was renamed: what loads from it still, or failed, is asked for again by its new
    /// path, showing as loading meanwhile. The file may have gone from the old one before its load
    /// opened it, as when the parse it waits for, background analysis's, is taken over and begins
    /// anew, and that failure come before the rename's reply. A load that failed otherwise fails
    /// again, at little cost, as renames are few.
    fn renamed(&mut self) -> Vec<Command> {
        let mut commands = self.load_demo();
        if self.summary.loaded().is_none() {
            self.summary.value = None;
            commands.push(self.load_summary());
        }
        if self.plays.loaded().is_none() {
            self.plays.value = None;
            commands.extend(self.load_plays());
        }

        commands
    }

    /// Reloads the header data, keeping what shows meanwhile
    fn load_demo(&mut self) -> Vec<Command> {
        vec![Command::Request(Request::Demo {
            generation: self.demo.start(),
            path: self.path.clone(),
        })]
    }

    /// Reloads the play stats, keeping what shows meanwhile. They go by the demo's content, so a
    /// rename doesn't change them.
    fn load_plays(&mut self) -> Vec<Command> {
        vec![Command::Request(Request::PlayStats {
            generation: self.plays.start(),
            path: self.path.clone(),
        })]
    }

    /// A tag or bookmark change was saved, or failed: the next waits until the demo is read again,
    /// which shows what the change did, or what the file holds if it failed
    fn written(&mut self) -> Vec<Command> {
        self.write = Write::Reloading;
        self.load_demo()
    }

    /// Whether a change can start: the demo is loaded and no other change runs
    fn can_write(&self) -> bool {
        self.write == Write::Idle && self.loaded_demo().is_some()
    }

    /// Works out what the search found in the demo, once the header data and the parse have
    /// loaded, the highlights to show, and the player
    fn find(&mut self) {
        self.choose_player();
        let found: Arc<[usize]> = self
            .searched()
            .map_or_else(Vec::new, |(search, demo, players)| {
                found_highlights(search, demo, players, unix_now())
            })
            .into();
        // Known once both have arrived, or failed: a search finds nothing in a demo whose header
        // data couldn't be read
        if self.awaiting_found && self.demo.get().is_some() && self.summary.get().is_some() {
            if found.is_empty() {
                self.tab = Tab::default();
            }
            self.awaiting_found = false;
        }
        if found != self.found {
            self.found = found;
            // What's marked changes, even where the list stays the same
            self.highlights_revision += 1;
        }
        self.filter_highlights();
    }

    /// The search the page was opened with, and the demo's header data and players it's tested on,
    /// once both have loaded. The clock is read beside it for the relative dates, `recorded:-7d`,
    /// which change what's found only inside a player's terms.
    fn searched(&self) -> Option<(&Listing, &Arc<Demo>, &ParsedPlayers)> {
        Some((
            self.search.as_ref()?,
            self.loaded_demo()?,
            self.parsed_players.as_ref()?,
        ))
    }

    /// Picks the player to show first, unless one shows: once the parse has loaded, and for a
    /// search, once the header data has arrived or failed too, as what it finds may depend on it
    /// (`client:me player:x`). The first player it found, else the main player.
    fn choose_player(&mut self) {
        if self.player.is_some() || (self.search.is_some() && self.demo.get().is_none()) {
            return;
        }
        let Some(summary) = self.loaded_summary() else {
            return;
        };
        // A search finds nobody in a demo whose header data couldn't be read
        let found = self
            .searched()
            .map_or_else(Vec::new, |(search, demo, players)| {
                found_players(search, demo, players, unix_now())
            });
        self.player = players::first_found(summary, &found)
            .or_else(|| players::main_player(summary))
            .map(|player| player.user_id);
    }

    /// Whether the library's search can find highlights, which the timeline waits for
    fn finds_highlights(&self) -> bool {
        self.search
            .as_ref()
            .is_some_and(|search| search.query.finds_highlights())
    }

    fn filter_highlights(&mut self) {
        // None while the search waits for the header data, rather than every highlight until then
        let waiting = self.timeline_waits();
        let highlights: Arc<[usize]> = self
            .loaded_summary()
            .filter(|_summary| !waiting)
            .map_or_else(Vec::new, |summary| {
                self.filter.apply(summary, &self.found, &self.search_texts)
            })
            .into();
        if highlights != self.highlights {
            self.highlights = highlights;
            self.highlights_revision += 1;
        }
    }

    fn play(&mut self, option: PlayOption, context: &Context, now: Instant) -> Vec<Command> {
        let mut commands = Vec::new();
        if option != context.settings.preferred_play_option {
            commands.push(Command::Request(Request::Settings(
                SettingsChange::PreferredPlayOption(option),
            )));
        }

        if !self.play.click(option, context.rcon_free()) {
            return commands;
        }
        let command = match play::playdemo_command(&self.path) {
            Ok(command) => command,
            Err(error) => {
                self.play.finished(false, now);
                commands.push(Command::Ui(UiEffect::Notify(format!(
                    "Could not play the demo: {error}"
                ))));
                return commands;
            }
        };
        match option {
            PlayOption::Rcon => commands.push(Command::Request(Request::PlayDemo {
                path: self.path.clone(),
            })),
            PlayOption::CopyCommand => {
                commands.push(Command::Ui(UiEffect::Copy(command)));
                commands.push(Command::Request(Request::RecordPlay {
                    path: self.path.clone(),
                    method: PlayMethod::CopiedCommand,
                }));
                self.play.finished(true, now);
            }
        }

        commands
    }

    /// Saves a change of the tags, but not while a dialog is open: its reply goes by the demo's
    /// path, which the rename dialog may change meanwhile, and the change would never end. A
    /// dialog's own change is the only other, and none opens while one is saved.
    fn save_tags(&mut self, change: TagChange) -> Vec<Command> {
        if !self.can_write() || self.dialog.is_some() {
            return Vec::new();
        }
        self.write = Write::Saving;

        vec![Command::Request(Request::EditTags {
            path: self.path.clone(),
            changes: vec![change],
        })]
    }

    /// Whether a clip of the demo can be recorded: it needs TF2 over RCON, the parse (to know
    /// where the demo ends) and no other recording running
    #[must_use]
    pub fn can_record_clip(&self, context: &Context) -> bool {
        cfg!(target_os = "linux") && context.rcon_free() && self.loaded_summary().is_some()
    }

    /// Why the open clip dialog can't record now, which it says, if it can't: RCON went away
    /// since it opened, or a recording runs, as one let go after its start failed does a moment.
    /// Not while it starts its own.
    #[must_use]
    pub fn clip_unavailable(&self, context: &Context) -> Option<&'static str> {
        match &self.dialog {
            Some(DetailsDialog::Clip(dialog)) if !dialog.starting => context.rcon_unavailable(),
            _ => None,
        }
    }

    fn clip_dialog_mut(&mut self) -> Option<&mut ClipDialog> {
        match &mut self.dialog {
            Some(DetailsDialog::Clip(dialog)) => Some(dialog),
            _ => None,
        }
    }

    /// The clip dialog, unless its recording starts: the request has its fields as they were,
    /// so an edit meanwhile would be lost as the dialog closes, and a resolution picked saved
    /// though the recording doesn't have it
    fn editable_clip_dialog(&mut self) -> Option<&mut ClipDialog> {
        self.clip_dialog_mut().filter(|dialog| !dialog.starting)
    }

    fn open_clip_dialog(&mut self, from: Option<ClipFrom>, context: &Context) {
        if self.dialog.is_some() || !self.can_record_clip(context) {
            return;
        }
        let Some(summary) = self.loaded_summary() else {
            return;
        };
        let last_tick = u32::from(summary.last_tick);
        // A SourceTV demo's camera goes wherever SourceTV's did, so a clip follows the player
        // it's about: the highlight's first that the Follow choices offer (a kill's killer, or
        // its victim for a death by the world), by the ID they have, which is another for one who
        // reconnected since, else the one picked. Never a spectator, which the choices don't
        // offer: the dialog would show SourceTV's camera, and follow them.
        let follow = if summary.is_stv {
            let followable = |user_id: &UserId| clip::is_followable(summary, *user_id);
            let from_highlight = match from {
                Some(ClipFrom::Highlight(index)) => summary.highlights.get(index).and_then(|h| {
                    timeline::involved_players(&h.event)
                        .into_iter()
                        .map(|player| timeline::player_of(player.user_id, &summary.aliases))
                        .find(followable)
                }),
                _ => None,
            };
            from_highlight.or(self.player.filter(followable))
        } else {
            None
        };
        let around = match from {
            Some(ClipFrom::Event(index)) => self
                .loaded_demo()
                .and_then(|demo| demo.events.get(index))
                .map(|event| {
                    let tick = u32::try_from(event.tick).unwrap_or(u32::MAX);
                    (tick, Around::Moment)
                }),
            Some(ClipFrom::Highlight(index)) => summary.highlights.get(index).map(|highlight| {
                let around = match highlight.event {
                    Highlight::Kill { .. } => Around::Kill,
                    _ => Around::Moment,
                };
                (u32::from(highlight.tick), around)
            }),
            None => None,
        };
        let (start, end) = match around {
            Some((tick, around)) => {
                clip::default_range(tick, around, last_tick, summary.interval_per_tick)
            }
            None => clip::opening_range(last_tick, summary.interval_per_tick),
        };
        self.dialog = Some(DetailsDialog::Clip(ClipDialog {
            start: start.to_string(),
            end: end.to_string(),
            follow,
            resolution: context.settings.clip_resolution,
            error: None,
            starting: false,
            canceling: false,
        }));
    }

    fn open_demo_dialog(&mut self, dialog: impl FnOnce(&Demo) -> Dialog, context: &Context) {
        if self.dialog.is_none()
            && self.can_rename_or_delete(context)
            && let Some(demo) = self.loaded_demo()
        {
            self.dialog = Some(DetailsDialog::Demo(dialog(demo)));
        }
    }

    fn update_dialog(&mut self, msg: dialogs::Msg, context: &Context) -> Vec<Command> {
        let num_ticks = self.loaded_demo().map_or(0, |demo| demo.num_ticks);
        let can_write = self.can_write();
        let can_record = self.can_record_clip(context);
        let summary = self.loaded_summary().cloned();

        match &mut self.dialog {
            Some(DetailsDialog::Demo(dialog)) => {
                let outcome = dialog.update(msg, context.settings.skip_trash);
                if outcome.close {
                    self.dialog = None;
                }
                outcome.request.into_iter().map(Command::Request).collect()
            }
            Some(DetailsDialog::Clip(dialog)) => match msg {
                dialogs::Msg::Close if !dialog.starting => {
                    self.dialog = None;
                    Vec::new()
                }
                // Stops the start, which may otherwise take the user off a server first
                dialogs::Msg::Close if !dialog.canceling => {
                    dialog.canceling = true;
                    vec![Command::Request(Request::CancelClip)]
                }
                dialogs::Msg::Confirm if can_record => {
                    let Some(summary) = summary else {
                        return Vec::new();
                    };
                    let check = dialog.check(&summary);
                    let (true, Ok((start, end))) = (check.can_record(), check.ticks) else {
                        return Vec::new();
                    };
                    dialog.starting = true;
                    vec![Command::Request(Request::RecordClip(ClipRequest {
                        path: self.path.clone(),
                        start,
                        end,
                        interval_per_tick: TickInterval(summary.interval_per_tick),
                        follow: check.follow,
                        resolution: dialog.resolution,
                    }))]
                }
                _ => Vec::new(),
            },
            Some(DetailsDialog::Bookmark(dialog)) => match msg {
                dialogs::Msg::Close if !dialog.saving => {
                    self.dialog = None;
                    Vec::new()
                }
                dialogs::Msg::Confirm if dialog.can_save(num_ticks) => {
                    let (true, Ok(tick)) = (can_write, dialog.parsed_tick(num_ticks)) else {
                        return Vec::new();
                    };
                    let event = DemoEvent {
                        tick,
                        value: dialog.text.clone(),
                        ..bookmarks::new_bookmark()
                    };
                    let edit = match &dialog.editing {
                        Some(old) => EventEdit::Replace {
                            old: old.clone(),
                            new: event,
                        },
                        None => EventEdit::Add(event),
                    };
                    dialog.saving = true;
                    self.write = Write::Saving;
                    vec![Command::Request(Request::EditEvents {
                        path: self.path.clone(),
                        edit,
                    })]
                }
                _ => Vec::new(),
            },
            Some(DetailsDialog::DeleteBookmark {
                event, deleting, ..
            }) => match msg {
                dialogs::Msg::Close if !*deleting => {
                    self.dialog = None;
                    Vec::new()
                }
                dialogs::Msg::Confirm if !*deleting && can_write => {
                    *deleting = true;
                    self.write = Write::Saving;
                    vec![Command::Request(Request::EditEvents {
                        path: self.path.clone(),
                        edit: EventEdit::Delete(event.clone()),
                    })]
                }
                _ => Vec::new(),
            },
            None => Vec::new(),
        }
    }

    fn events_set(&mut self, result: Result<(), String>) -> Vec<Command> {
        let mut commands = self.written();
        let notify = |text: String| Command::Ui(UiEffect::Notify(text));

        match (&mut self.dialog, result) {
            (Some(DetailsDialog::Bookmark(dialog)), Err(error)) => {
                dialog.saving = false;
                dialog.error = Some(error);
            }
            // The bookmark is gone already
            (Some(DetailsDialog::DeleteBookmark { .. }), Err(error))
                if error == CHANGED_MEANWHILE =>
            {
                self.dialog = None;
                commands.push(notify(error));
            }
            (Some(DetailsDialog::DeleteBookmark { deleting, .. }), Err(error)) => {
                *deleting = false;
                commands.push(notify(format!("Could not delete the bookmark: {error}")));
            }
            (_, Err(error)) => {
                commands.push(notify(format!("Could not save the bookmarks: {error}")));
            }
            (_, Ok(())) => self.dialog = None,
        }

        commands
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use fragbook_core::{
        demo::{
            Demo, DemoEvent, DemoEventType, FileStamp,
            analyzer::{GameSummary, PlayerSummary, UserId},
        },
        plays::{PlayMethod, PlayStats},
    };

    use super::{Details, DetailsDialog, Msg};
    use crate::{
        bookmarks::{CHANGED_MEANWHILE, EventEdit},
        play::{PlayOption, PlayState},
        players::{Column, Sort},
        rcon_monitor::RconStatus,
        request::{Reply, Request},
        screens::{Command, UiEffect, dialogs, tests::context},
        selection::tests::demo,
        settings::SettingsChange,
    };

    const PATH: &str = "/demos/match.dem";

    fn generation(commands: &[Command]) -> u64 {
        match commands.first() {
            Some(Command::Request(Request::Demo { generation, .. })) => *generation,
            _ => panic!("not a load: {commands:?}"),
        }
    }

    /// The generation of the header load among `commands`
    fn generation_of(commands: &[Command]) -> u64 {
        commands
            .iter()
            .find_map(|command| match command {
                Command::Request(Request::Demo { generation, .. }) => Some(*generation),
                _ => None,
            })
            .expect("a load")
    }

    /// The generation of the parse among `commands`
    fn parse_generation(commands: &[Command]) -> u64 {
        match commands.get(1) {
            Some(Command::Request(Request::Details { generation, .. })) => *generation,
            _ => panic!("no parse: {commands:?}"),
        }
    }

    fn match_demo(events: Vec<DemoEvent>) -> Arc<Demo> {
        let mut demo = Arc::unwrap_or_clone(demo("match", 1, &["pub"]));
        demo.events = events;
        demo.num_ticks = 1000;
        Arc::new(demo)
    }

    /// A parse whose recorder is `recorder`, of the players `players`
    fn with_players(recorder: u16, players: &[u16]) -> GameSummary {
        GameSummary {
            local_user_id: recorder.into(),
            players: players
                .iter()
                .map(|&user_id| PlayerSummary {
                    user_id: user_id.into(),
                    ..PlayerSummary::default()
                })
                .collect(),
            ..GameSummary::default()
        }
    }

    /// The generation of the parse among `commands`, wherever it is
    fn parse_generation_of(commands: &[Command]) -> u64 {
        commands
            .iter()
            .find_map(|command| match command {
                Command::Request(Request::Details { generation, .. }) => Some(*generation),
                _ => None,
            })
            .expect("a parse")
    }

    /// Whether `commands` load the parse and the play stats again, and nothing else
    fn analyzes_again(commands: &[Command]) -> bool {
        matches!(
            commands,
            [
                Command::Request(Request::Details { .. }),
                Command::Request(Request::PlayStats { .. })
            ]
        )
    }

    /// A page with `demo`'s header data, its parse `summary` and its play stats loaded
    fn analyzed(demo: Arc<Demo>, summary: GameSummary) -> Details {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        let stamp = demo.stamp;
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(demo),
            },
            now,
        );
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: Ok((Arc::new(summary), stamp)),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Ok(PlayStats::default()),
            },
            now,
        );
        details
    }

    /// The match demo as it's written, as a copy: `size` bytes under its header, written to just
    /// now
    fn recording(size: u64) -> Arc<Demo> {
        let mut demo = Arc::unwrap_or_clone(match_demo(Vec::new()));
        demo.filesize = size;
        demo.stamp = FileStamp {
            modified_time: SystemTime::now(),
            file_size: size,
        };
        Arc::new(demo)
    }

    /// Has the page read its demo again, as a scan does, and fail to, as when the file is gone
    fn read_fails(details: &mut Details) -> Vec<Command> {
        let commands = details.demos_changed();
        details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Err("No such file or directory".into()),
            },
            Instant::now(),
        )
    }

    /// A parse of the file [`match_demo`] was read from that found `summary`
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the result of a reply, which the tests pass as it is"
    )]
    fn parse(
        summary: impl Into<Arc<GameSummary>>,
    ) -> Result<(Arc<GameSummary>, FileStamp), String> {
        Ok((summary.into(), match_demo(Vec::new()).stamp))
    }

    fn loaded(events: Vec<DemoEvent>) -> Details {
        let (mut details, commands) = Details::new(PATH.into(), None);
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(match_demo(events)),
            },
            Instant::now(),
        );
        details
    }

    fn bookmark(tick: u64, value: &str) -> DemoEvent {
        DemoEvent {
            name: DemoEventType::Bookmark,
            value: value.into(),
            tick,
        }
    }

    #[test]
    fn test_loads_both_halves() {
        let (details, commands) = Details::new(PATH.into(), None);

        assert_eq!(
            commands,
            [
                Command::Request(Request::Demo {
                    generation: 1,
                    path: PATH.into()
                }),
                Command::Request(Request::Details {
                    generation: 1,
                    path: PATH.into()
                }),
                Command::Request(Request::PlayStats {
                    generation: 1,
                    path: PATH.into()
                }),
            ]
        );
        assert!(details.demo().is_none());
        assert!(details.summary().is_none());
        assert!(details.plays().is_none());
    }

    #[test]
    fn test_plays() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();
        let stats = PlayStats {
            count: 2,
            last: Some(100),
            marked: false,
        };
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Ok(stats),
            },
            now,
        );
        assert_eq!(details.plays(), Some(&Ok(stats)));

        // A play TF2 started and the history recorded reads them again, and a reply to the older
        // read is dropped
        let commands = details.reply(
            Reply::PlayDemo {
                path: PATH.into(),
                played: Ok(()),
                recorded: Some(Ok(())),
            },
            now,
        );
        assert_eq!(
            commands,
            [Command::Request(Request::PlayStats {
                generation: 2,
                path: PATH.into()
            })]
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Err("old".into()),
            },
            now,
        );
        assert_eq!(details.plays(), Some(&Ok(stats)));
        assert!(matches!(
            details.play_button().state(),
            PlayState::Done {
                succeeded: true,
                ..
            }
        ));

        let commands = details.reply(
            Reply::PlayDemo {
                path: PATH.into(),
                played: Err("TF2 answered “no”".into()),
                recorded: None,
            },
            now,
        );
        assert_eq!(
            commands,
            [Command::Ui(UiEffect::Notify(
                "Could not play the demo: TF2 answered “no”".into()
            ))]
        );
        assert!(matches!(
            details.play_button().state(),
            PlayState::Done {
                succeeded: false,
                ..
            }
        ));

        assert_eq!(
            details.update(Msg::MarkPlayed(false), &context(), now),
            [Command::Request(Request::MarkPlayed {
                paths: vec![PATH.into()],
                played: false
            })]
        );
        assert_eq!(
            details.plays_changed(),
            [Command::Request(Request::PlayStats {
                generation: 3,
                path: PATH.into()
            })]
        );
    }

    #[test]
    fn test_a_tag_saves_and_reloads() {
        let mut details = loaded(Vec::new());

        let commands = details.update(Msg::ToggleTag("scrim".into()), &context(), Instant::now());
        assert_eq!(
            commands,
            [Command::Request(Request::EditTags {
                path: PATH.into(),
                changes: vec![("scrim".into(), true)],
            })]
        );
        assert!(details.is_writing());
        // One change at a time
        assert_eq!(
            details.update(Msg::ToggleTag("pub".into()), &context(), Instant::now()),
            []
        );

        let commands = details.reply(
            Reply::TagsSet {
                path: PATH.into(),
                result: Ok(()),
            },
            Instant::now(),
        );
        assert!(matches!(
            &commands[..],
            [Command::Request(Request::Demo { .. })]
        ));
    }

    #[test]
    fn test_no_rename_or_delete_while_a_change_saves() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();
        details.update(Msg::ToggleTag("scrim".into()), &context(), now);

        assert!(!details.can_rename_or_delete(&context()));
        for msg in [Msg::Rename, Msg::Delete] {
            details.update(msg, &context(), now);
            assert!(details.dialog().is_none());
        }

        // Once it's saved and read again
        let commands = details.reply(
            Reply::TagsSet {
                path: PATH.into(),
                result: Ok(()),
            },
            now,
        );
        let [Command::Request(Request::Demo { generation, .. })] = commands[..] else {
            panic!("no reload: {commands:?}")
        };
        details.reply(
            Reply::Demo {
                generation,
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        assert!(details.can_rename_or_delete(&context()));
        details.update(Msg::Rename, &context(), now);
        assert!(details.dialog().is_some());
    }

    /// Nor a tag change while a dialog is open, as GTK's, being modal, never sends: one saved
    /// while the rename dialog is open would be dropped when the rename's reply came first, as
    /// its reply goes by the old path, leaving the page saving for good
    #[test]
    fn test_no_tag_change_while_a_dialog_is_open() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();
        details.update(Msg::Rename, &context(), now);
        assert!(details.dialog().is_some());

        for msg in [Msg::ToggleTag("scrim".into()), Msg::CreateTag("pub".into())] {
            assert_eq!(details.update(msg, &context(), now), []);
        }
        assert!(!details.is_writing());

        details.update(Msg::Dialog(dialogs::Msg::Close), &context(), now);
        assert!(matches!(
            &details.update(Msg::ToggleTag("scrim".into()), &context(), now)[..],
            [Command::Request(Request::EditTags { .. })]
        ));
    }

    #[test]
    fn test_a_change_doesnt_drop_the_parse() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        let parse = parse_generation(&commands);
        details.reply(
            Reply::Demo {
                generation: 1,
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );

        // A tag saved, and the demo read again, while the parse runs
        details.update(Msg::ToggleTag("scrim".into()), &context(), now);
        let commands = details.reply(
            Reply::TagsSet {
                path: PATH.into(),
                result: Ok(()),
            },
            now,
        );
        details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        details.reply(
            Reply::Details {
                generation: parse,
                result: Err("parsing failed".into()),
            },
            now,
        );

        assert!(details.summary().is_some());
    }

    #[test]
    fn test_a_change_waits_for_the_last_one() {
        let now = Instant::now();
        let mut details = loaded(Vec::new());

        details.update(Msg::ToggleTag("scrim".into()), &context(), now);
        let commands = details.reply(
            Reply::TagsSet {
                path: PATH.into(),
                result: Ok(()),
            },
            now,
        );
        // Saved, but not read again yet: another change would start from the old tags
        assert!(details.is_writing());
        assert_eq!(
            details.update(Msg::ToggleTag("fun".into()), &context(), now),
            []
        );

        let mut saved = Arc::unwrap_or_clone(match_demo(Vec::new()));
        saved.tags.push("scrim".into());
        details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Ok(Arc::new(saved)),
            },
            now,
        );
        assert!(!details.is_writing());
        assert_eq!(
            details.update(Msg::ToggleTag("fun".into()), &context(), now),
            [Command::Request(Request::EditTags {
                path: PATH.into(),
                changes: vec![("fun".into(), true)],
            })]
        );
    }

    /// An edit names the event it replaces, which the backend finds wherever it is in the file
    /// then. One whose event is gone fails, and the demo is read again.
    #[test]
    fn test_an_edit_replaces_its_event() {
        let now = Instant::now();
        let mut details = loaded(vec![bookmark(100, "first"), bookmark(200, "second")]);

        details.update(Msg::EditBookmark(1), &context(), now);
        details.update(Msg::BookmarkText("renamed".into()), &context(), now);
        assert_eq!(
            details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now),
            [Command::Request(Request::EditEvents {
                path: PATH.into(),
                edit: EventEdit::Replace {
                    old: bookmark(200, "second"),
                    new: bookmark(200, "renamed"),
                },
            })]
        );

        // Another window deleted it meanwhile
        let commands = details.reply(
            Reply::EventsSet {
                path: PATH.into(),
                result: Err(CHANGED_MEANWHILE.into()),
            },
            now,
        );
        let Some(DetailsDialog::Bookmark(dialog)) = details.dialog() else {
            panic!("no bookmark dialog")
        };
        assert_eq!(dialog.error(), Some(CHANGED_MEANWHILE));
        assert!(matches!(
            commands[..],
            [Command::Request(Request::Demo { .. })]
        ));
    }

    /// A delete of a bookmark that's gone already closes its dialog, saying so
    #[test]
    fn test_a_delete_of_a_bookmark_gone_meanwhile() {
        let now = Instant::now();
        let mut details = loaded(vec![bookmark(100, "first")]);

        details.update(Msg::DeleteBookmark(0), &context(), now);
        assert_eq!(
            details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now),
            [Command::Request(Request::EditEvents {
                path: PATH.into(),
                edit: EventEdit::Delete(bookmark(100, "first")),
            })]
        );
        let commands = details.reply(
            Reply::EventsSet {
                path: PATH.into(),
                result: Err(CHANGED_MEANWHILE.into()),
            },
            now,
        );

        assert!(details.dialog().is_none());
        assert!(matches!(
            &commands[..],
            [
                Command::Request(Request::Demo { .. }),
                Command::Ui(UiEffect::Notify(text)),
            ] if text == CHANGED_MEANWHILE
        ));
    }

    /// A tag change that failed reads the demo again, so that the next starts from the file
    #[test]
    fn test_a_failed_tag_change_reloads() {
        let now = Instant::now();
        let mut details = loaded(Vec::new());
        details.update(Msg::ToggleTag("pub".into()), &context(), now);

        let commands = details.reply(
            Reply::TagsSet {
                path: PATH.into(),
                result: Err("invalid JSON".into()),
            },
            now,
        );
        assert!(matches!(
            &commands[..],
            [
                Command::Request(Request::Demo { .. }),
                Command::Ui(UiEffect::Notify(text)),
            ] if text == "Could not save the tags: invalid JSON"
        ));
        assert!(details.is_writing());
    }

    #[test]
    fn test_no_change_without_the_demo() {
        let now = Instant::now();
        let mut details = loaded(vec![bookmark(100, "first")]);

        details.update(Msg::AddBookmark, &context(), now);
        // Reading the demo again failed
        let commands = details.demos_changed();
        details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Err("gone".into()),
            },
            now,
        );

        assert_eq!(
            details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now),
            []
        );
    }

    /// A scan that finds another recording at the path loads its parse and plays again, where one
    /// that finds the file as it was reads only the header data
    #[test]
    fn test_a_rerecorded_demo_is_analyzed_again() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: parse(GameSummary::default()),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Ok(PlayStats::default()),
            },
            now,
        );

        let commands = details.demos_changed();
        let reloads = details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        assert_eq!(reloads, []);
        assert!(details.summary().is_some());

        // TF2 recorded more of it, and has finished
        let reloads = rerecord(&mut details);
        assert!(matches!(
            reloads.as_slice(),
            [
                Command::Request(Request::Details { .. }),
                Command::Request(Request::PlayStats { .. })
            ]
        ));
        assert!(details.summary().is_none());
        assert!(details.plays().is_none());
    }

    /// Another recording at the path, longer than the match demo, written at `modified`
    fn another_recording(modified: SystemTime) -> Arc<Demo> {
        let mut other = Arc::unwrap_or_clone(match_demo(Vec::new()));
        other.num_ticks += 500;
        other.filesize += 1000;
        other.stamp = FileStamp {
            modified_time: modified,
            file_size: other.filesize,
        };
        Arc::new(other)
    }

    /// Another recording at the path, written long ago
    fn other_recording() -> Arc<Demo> {
        another_recording(UNIX_EPOCH)
    }

    /// Has the page read its demo again, as a scan does, and find `demo` at the path, and returns
    /// what that asks for
    fn read_again(details: &mut Details, demo: Arc<Demo>, now: Instant) -> Vec<Command> {
        let commands = details.demos_changed();
        details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Ok(demo),
            },
            now,
        )
    }

    /// Has the page read its demo again, as a scan does, and find another recording at the path,
    /// and returns what that asks for
    fn rerecord(details: &mut Details) -> Vec<Command> {
        read_again(details, other_recording(), Instant::now())
    }

    /// Another recording's players are others: the one picked, and those the timeline shows, go,
    /// and the new parse's recorder shows
    #[test]
    fn test_another_recording_drops_the_players_picked() {
        let now = Instant::now();
        let summary = with_players;
        let (mut details, commands) = Details::new(PATH.into(), None);
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: parse(summary(3, &[2, 3])),
            },
            now,
        );
        assert_eq!(details.player(), Some(3_u16.into()));
        details.update(Msg::Player(2_u16.into()), &context(), now);
        details.update(Msg::TimelinePlayer(2_u16.into(), true), &context(), now);

        let commands = rerecord(&mut details);
        assert_eq!(details.player(), None);
        assert_eq!(details.filter().players(), Vec::<UserId>::new());

        let [Command::Request(Request::Details { generation, .. }), ..] = commands.as_slice()
        else {
            panic!("no parse: {commands:?}");
        };
        details.reply(
            Reply::Details {
                generation: *generation,
                result: Ok((Arc::new(summary(5, &[5, 6])), other_recording().stamp)),
            },
            now,
        );
        assert_eq!(details.player(), Some(5_u16.into()));
    }

    /// A column's header sorts both teams' tables by it, then the other way, and the sort is the
    /// page's, which another recording keeps, as it keeps the scoreboard chosen
    #[test]
    fn test_sorting_the_players() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        assert_eq!(details.player_sort(), Sort::default());
        let sorted = |column, descending| Sort { column, descending };

        details.update(Msg::SortPlayers(Column::Kills), &context(), now);
        assert_eq!(details.player_sort(), sorted(Column::Kills, true));
        details.update(Msg::SortPlayers(Column::Kills), &context(), now);
        assert_eq!(details.player_sort(), sorted(Column::Kills, false));
        details.update(Msg::SortPlayers(Column::Name), &context(), now);
        assert_eq!(details.player_sort(), sorted(Column::Name, false));

        rerecord(&mut details);
        assert_eq!(details.player_sort(), sorted(Column::Name, false));
    }

    /// A demo whose header data couldn't be read, as one TF2 had only begun, is analyzed again
    /// once it can be, if its parse or plays failed with it
    #[test]
    fn test_a_demo_read_at_last_is_analyzed_again() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        let unread = || "failed to fill whole buffer".to_owned();
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Err(unread()),
            },
            now,
        );
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: Err(unread()),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Err(unread()),
            },
            now,
        );

        let commands = details.demos_changed();
        let reloads = details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        assert!(matches!(
            reloads.as_slice(),
            [
                Command::Request(Request::Details { .. }),
                Command::Request(Request::PlayStats { .. })
            ]
        ));
        assert!(details.summary().is_none());
        assert!(details.plays().is_none());
    }

    /// A header that couldn't be read in between doesn't make another recording at the path pass
    /// for the one the parse read: the next one read is compared with the parse's file
    #[test]
    fn test_another_recording_after_a_failed_read_is_analyzed_again() {
        let now = Instant::now();
        let mut details = analyzed(match_demo(Vec::new()), GameSummary::default());

        assert_eq!(read_fails(&mut details), []);
        // The same file again, as on a drive mounted again: read anew, it's another `Demo`
        let same = Arc::new(Arc::unwrap_or_clone(match_demo(Vec::new())));
        assert_eq!(read_again(&mut details, same, now), []);
        assert!(details.summary().is_some());

        assert_eq!(read_fails(&mut details), []);
        assert!(analyzes_again(&read_again(
            &mut details,
            other_recording(),
            now
        )));
        assert!(details.summary().is_none());
    }

    /// Play stats that failed while the file couldn't be read load again once it can be, where
    /// the parse, of the file as it is, stays
    #[test]
    fn test_plays_that_failed_with_the_header_load_again() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        let unread = || "Permission denied".to_owned();
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Err(unread()),
            },
            now,
        );
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: parse(GameSummary::default()),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Err(unread()),
            },
            now,
        );

        let reloads = read_again(&mut details, match_demo(Vec::new()), now);
        assert!(matches!(
            reloads.as_slice(),
            [Command::Request(Request::PlayStats { .. })]
        ));
        assert!(details.summary().is_some());
    }

    /// A parse of the file as it was before the header was read, as a parse in progress that the
    /// page's waited for gives, has the header read again, then the file parsed as it is now: at
    /// once, though it was written just now, as the page knows the header the parse read
    #[test]
    fn test_a_parse_of_the_file_before_it_changed_is_made_again() {
        let now = Instant::now();
        let mut details = analyzed(match_demo(Vec::new()), GameSummary::default());
        let other = another_recording(SystemTime::now());
        let reloads = read_again(&mut details, Arc::clone(&other), now);
        assert!(analyzes_again(&reloads));

        let rereads = details.reply(
            Reply::Details {
                generation: parse_generation_of(&reloads),
                result: parse(GameSummary::default()),
            },
            now,
        );
        assert!(matches!(
            rereads.as_slice(),
            [Command::Request(Request::Demo { .. })]
        ));
        let reloads = details.reply(
            Reply::Demo {
                generation: generation_of(&rereads),
                result: Ok(Arc::clone(&other)),
            },
            now,
        );
        assert!(analyzes_again(&reloads));

        let parsed = details.reply(
            Reply::Details {
                generation: parse_generation_of(&reloads),
                result: Ok((Arc::new(GameSummary::default()), other.stamp)),
            },
            now,
        );
        assert_eq!(parsed, []);
        assert_eq!(details.next_deadline(), None);
    }

    /// Another recording at the path, as one TF2 recorded over the demo, which it leaves without
    /// a header to read until it's done, is parsed at once, though it's longer and was written
    /// just now
    #[test]
    fn test_a_demo_recorded_over_is_analyzed_once_done() {
        let now = Instant::now();
        let mut details = analyzed(match_demo(Vec::new()), with_players(3, &[2, 3]));
        details.update(Msg::Player(2_u16.into()), &context(), now);

        assert_eq!(read_fails(&mut details), []);
        let reloads = read_again(&mut details, another_recording(SystemTime::now()), now);
        assert!(analyzes_again(&reloads));
        assert_eq!(details.player(), None);
        assert_eq!(details.next_deadline(), None);
    }

    /// A parse that failed before the header arrived is taken to be of the file the header finds,
    /// rather than made again once it arrives, until the file changes
    #[test]
    fn test_a_parse_that_failed_before_the_header_is_of_its_file() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: Err("damaged".into()),
            },
            now,
        );
        let read = details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        assert_eq!(read, []);
        assert_eq!(read_again(&mut details, match_demo(Vec::new()), now), []);

        assert!(analyzes_again(&rerecord(&mut details)));
    }

    /// ... but one where the header couldn't be read either is of no file the page knows, so it's
    /// made again once one can be
    #[test]
    fn test_a_parse_that_failed_before_an_unread_header_is_made_again() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        let unread = || "failed to fill whole buffer".to_owned();
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: Err(unread()),
            },
            now,
        );
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Err(unread()),
            },
            now,
        );

        assert!(analyzes_again(&read_again(
            &mut details,
            match_demo(Vec::new()),
            now
        )));
    }

    /// A parse that read more of a demo than the header shown, as TF2 records it, reads the header
    /// again, and goes on showing while the file only grows
    #[test]
    fn test_a_parse_of_more_than_the_header_shows_reads_it_again() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        details.reply(
            Reply::Demo {
                generation: generation(&commands),
                result: Ok(recording(1000)),
            },
            now,
        );
        let rereads = details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: Ok((Arc::new(GameSummary::default()), recording(2000).stamp)),
            },
            now,
        );
        assert!(matches!(
            rereads.as_slice(),
            [Command::Request(Request::Demo { .. })]
        ));
        let read = details.reply(
            Reply::Demo {
                generation: generation_of(&rereads),
                result: Ok(recording(3000)),
            },
            now,
        );
        assert_eq!(read, []);
        assert!(details.summary().is_some());
    }

    /// A demo still being written, as a copy, isn't parsed at every scan: while it only grows under
    /// the same header, and was written to within the last minute, the page keeps what it shows,
    /// the players picked too, and reads the header again once the file has been left alone that
    /// long
    #[test]
    fn test_a_demo_being_written_is_analyzed_once_it_settles() {
        let now = Instant::now();
        let mut details = analyzed(recording(1000), with_players(3, &[2, 3]));
        details.update(Msg::Player(2_u16.into()), &context(), now);
        details.update(Msg::TimelinePlayer(2_u16.into(), true), &context(), now);
        assert_eq!(details.next_deadline(), None);

        for size in [2000, 3000] {
            assert_eq!(read_again(&mut details, recording(size), now), []);
        }
        assert!(details.summary().is_some_and(Result::is_ok));
        assert!(details.plays().is_some());
        assert_eq!(details.player(), Some(2_u16.into()));
        assert_eq!(details.filter().players(), [UserId::from(2_u16)]);

        let settles = details.next_deadline().expect("a deadline");
        assert!(settles > now + Duration::from_secs(55), "{settles:?}");
        let before = settles.checked_sub(Duration::from_millis(1)).unwrap();
        assert_eq!(details.tick(before), []);
        assert!(matches!(
            details.tick(settles).as_slice(),
            [Command::Request(Request::Demo { .. })]
        ));
        assert_eq!(details.next_deadline(), None);
    }

    /// ... but one that got shorter is written anew: its parse and play stats load at once
    #[test]
    fn test_a_demo_written_anew_is_analyzed_at_once() {
        let now = Instant::now();
        let mut details = analyzed(recording(5000), GameSummary::default());

        assert!(analyzes_again(&read_again(
            &mut details,
            recording(1000),
            now
        )));
        assert_eq!(details.next_deadline(), None);
    }

    #[test]
    fn test_a_preferred_option_not_saved_is_told() {
        let mut details = loaded(Vec::new());
        let commands = details.reply(Reply::Settings(Err("disk full".into())), Instant::now());
        assert_eq!(
            commands,
            [Command::Ui(UiEffect::Notify(
                "Could not save the settings: disk full".into()
            ))]
        );
    }

    #[test]
    fn test_play_makes_the_option_preferred() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();

        // RCON isn't connected: preferred, but not run
        let commands = details.update(Msg::Play(PlayOption::Rcon), &context(), now);
        assert_eq!(commands, []);

        let commands = details.update(Msg::Play(PlayOption::CopyCommand), &context(), now);
        assert_eq!(
            commands,
            [
                Command::Request(Request::Settings(SettingsChange::PreferredPlayOption(
                    PlayOption::CopyCommand
                ))),
                Command::Ui(UiEffect::Copy("playdemo \"/demos/match.dem\"".into())),
                Command::Request(Request::RecordPlay {
                    path: PATH.into(),
                    method: PlayMethod::CopiedCommand
                }),
            ]
        );
        assert!(details.next_deadline().is_some());

        let mut connected = context();
        connected.rcon = RconStatus::Connected;
        let mut details = loaded(Vec::new());
        assert_eq!(
            details.update(Msg::Play(PlayOption::Rcon), &connected, now),
            [Command::Request(Request::PlayDemo { path: PATH.into() })]
        );
    }

    #[test]
    fn test_bookmarks() {
        let mut details = loaded(vec![bookmark(500, "late")]);
        let now = Instant::now();

        details.update(Msg::AddBookmark, &context(), now);
        let Some(DetailsDialog::Bookmark(dialog)) = details.dialog() else {
            panic!("no bookmark dialog")
        };
        assert_eq!((dialog.tick(), dialog.text()), ("0", "General"));

        details.update(Msg::BookmarkTick("2000".into()), &context(), now);
        let Some(DetailsDialog::Bookmark(dialog)) = details.dialog() else {
            panic!("no bookmark dialog")
        };
        assert!(dialog.tick_error(1000).is_some());
        assert_eq!(
            details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now),
            []
        );

        details.update(Msg::BookmarkTick("100".into()), &context(), now);
        let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        assert_eq!(
            commands,
            [Command::Request(Request::EditEvents {
                path: PATH.into(),
                edit: EventEdit::Add(bookmark(100, "General")),
            })]
        );

        // Saving failed: the dialog stays, with the error
        details.reply(
            Reply::EventsSet {
                path: PATH.into(),
                result: Err("invalid JSON".into()),
            },
            now,
        );
        let Some(DetailsDialog::Bookmark(dialog)) = details.dialog() else {
            panic!("no bookmark dialog")
        };
        assert_eq!(dialog.error(), Some("invalid JSON"));
    }

    #[test]
    fn test_killstreaks_can_only_be_deleted() {
        let killstreak = DemoEvent {
            name: DemoEventType::Killstreak,
            value: "5".into(),
            tick: 10,
        };
        let mut details = loaded(vec![killstreak.clone()]);
        let now = Instant::now();

        details.update(Msg::EditBookmark(0), &context(), now);
        assert!(details.dialog().is_none());

        details.update(Msg::DeleteBookmark(0), &context(), now);
        let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        assert_eq!(
            commands,
            [Command::Request(Request::EditEvents {
                path: PATH.into(),
                edit: EventEdit::Delete(killstreak),
            })]
        );
        let commands = details.reply(
            Reply::EventsSet {
                path: PATH.into(),
                result: Ok(()),
            },
            now,
        );
        assert!(details.dialog().is_none());
        assert!(matches!(
            commands[..],
            [Command::Request(Request::Demo { .. })]
        ));
    }

    /// Renames the demo of `details` to `final`, and returns the page's commands
    fn rename(details: &mut Details) -> Vec<Command> {
        let now = Instant::now();
        details.update(Msg::Rename, &context(), now);
        details.update(
            Msg::Dialog(dialogs::Msg::Text("final".into())),
            &context(),
            now,
        );
        details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        details.reply(
            Reply::Renamed {
                path: PATH.into(),
                new_path: "/demos/final.dem".into(),
                result: Ok(()),
            },
            now,
        )
    }

    /// The page stays, by the new path, with what it loaded
    #[test]
    fn test_a_rename_keeps_the_page() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();
        details.reply(
            Reply::Details {
                generation: 1,
                result: parse(GameSummary::default()),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Ok(PlayStats::default()),
            },
            now,
        );

        let commands = rename(&mut details);

        assert_eq!(details.path(), "/demos/final.dem");
        assert!(details.dialog().is_none());
        assert!(matches!(
            &commands[..],
            [Command::Request(Request::Demo { path, .. })] if path == "/demos/final.dem"
        ));
    }

    /// The parse and the play stats are asked for again by the new path while they load: the
    /// rename may have taken the file from the old one before they opened it, as when a parse of
    /// background analysis they waited for is taken over
    #[test]
    fn test_a_rename_reloads_what_still_loads() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();

        let commands = rename(&mut details);

        let path = String::from("/demos/final.dem");
        assert_eq!(
            commands,
            [
                Command::Request(Request::Demo {
                    generation: 2,
                    path: path.clone()
                }),
                Command::Request(Request::Details {
                    generation: 2,
                    path: path.clone()
                }),
                Command::Request(Request::PlayStats {
                    generation: 2,
                    path
                }),
            ]
        );
        // Of the old path, which is gone
        let gone = || "No such file or directory".to_owned();
        details.reply(
            Reply::Details {
                generation: 1,
                result: Err(gone()),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Err(gone()),
            },
            now,
        );
        assert!(details.summary().is_none());
        assert!(details.plays().is_none());
    }

    /// ... and so is what failed, showing as loading meanwhile: the load may have opened the old
    /// path once the file had gone from it, and failed before the rename's reply came
    #[test]
    fn test_a_rename_reloads_what_failed() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();
        let gone = || "No such file or directory".to_owned();
        details.reply(
            Reply::Details {
                generation: 1,
                result: Err(gone()),
            },
            now,
        );
        details.reply(
            Reply::PlayStats {
                generation: 1,
                result: Err(gone()),
            },
            now,
        );

        let commands = rename(&mut details);

        let path = String::from("/demos/final.dem");
        assert_eq!(
            commands,
            [
                Command::Request(Request::Demo {
                    generation: 2,
                    path: path.clone()
                }),
                Command::Request(Request::Details {
                    generation: 2,
                    path: path.clone()
                }),
                Command::Request(Request::PlayStats {
                    generation: 2,
                    path
                }),
            ]
        );
        assert!(details.summary().is_none());
        assert!(details.plays().is_none());
    }

    #[test]
    fn test_a_delete_closes_the_page() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();

        details.update(Msg::Delete, &context(), now);
        details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        let commands = details.reply(
            Reply::Deleted {
                path: PATH.into(),
                result: Ok(()),
                sidecar_kept: None,
            },
            now,
        );

        assert_eq!(commands, [Command::Close]);
    }

    #[test]
    fn test_a_delete_that_kept_the_sidecar_closes_the_page_too() {
        let mut details = loaded(Vec::new());
        let now = Instant::now();

        details.update(Msg::Delete, &context(), now);
        details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now);
        let told = "The demo is deleted, but match.json couldn't be: denied";
        let commands = details.reply(
            Reply::Deleted {
                path: PATH.into(),
                result: Ok(()),
                sidecar_kept: Some(told.into()),
            },
            now,
        );

        assert!(details.dialog().is_none());
        assert_eq!(
            commands,
            [Command::Close, Command::Ui(UiEffect::Notify(told.into()))]
        );
    }

    #[test]
    fn test_a_search_shows_what_it_found_on_the_timeline() {
        use fragbook_core::{
            demo::analyzer::HighlightEvent,
            library::{Folder, Listing},
        };

        use super::Tab;
        use crate::{
            query::Query,
            timeline::tests::{chat, kill},
        };

        // As the library would have listed the demo
        let search = |query: &str| {
            Some(Listing {
                query: Query::parse(query),
                folder: Folder::default(),
                played: false,
            })
        };
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), search("chat:gg"));
        assert_eq!(details.tab(), Tab::Timeline);
        assert!(details.filter().found_only);

        let chat = |text: &str| chat(1, "Alice", text);
        let summary = GameSummary {
            players: vec![PlayerSummary {
                user_id: 1_u16.into(),
                name: "Alice".into(),
                ..PlayerSummary::default()
            }],
            highlights: [chat("gg"), kill(1, 2), chat("hello"), chat("GG")]
                .into_iter()
                .map(|event| HighlightEvent {
                    tick: 0_u32.into(),
                    event,
                })
                .collect(),
            ..GameSummary::default()
        };
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: parse(summary),
            },
            now,
        );
        // Not before the header data, which the search may look at, and nothing shows meanwhile
        assert_eq!(&**details.found(), Vec::<usize>::new());
        assert_eq!(&**details.highlights(), Vec::<usize>::new());
        assert!(details.timeline_waits());

        details.reply(
            Reply::Demo {
                generation: generation_of(&commands),
                result: Ok(match_demo(Vec::new())),
            },
            now,
        );
        assert_eq!(&**details.found(), [0, 3]);
        assert_eq!(&**details.highlights(), [0, 3]);
        assert!(!details.timeline_waits());
        // All of them are, so none stands out
        assert_eq!(details.marked(), Vec::<usize>::new());

        // Everything, with what it found marked
        let revision = details.highlights_revision();
        details.update(Msg::FoundOnly(false), &context(), now);
        assert_eq!(&**details.highlights(), [0, 1, 2, 3]);
        assert_eq!(details.marked(), [0, 3]);
        assert!(details.highlights_revision() > revision);

        // The timeline's search, in what the highlights say: Alice's name, in the kill too
        details.update(Msg::TimelineSearch("hello".into()), &context(), now);
        assert_eq!(&**details.highlights(), [2]);
        details.update(Msg::TimelineSearch("killer".into()), &context(), now);
        assert_eq!(&**details.highlights(), [1]);
        // Back to only what the library's search found, which the timeline's search narrows
        details.update(Msg::FoundOnly(true), &context(), now);
        assert_eq!(&**details.highlights(), Vec::<usize>::new());
        // Reset Filters clears the timeline's, and keeps the library's search's
        details.update(Msg::Category(super::Category::Chat, false), &context(), now);
        details.update(Msg::ResetFilters, &context(), now);
        assert!(details.filter().is_reset());
        assert!(details.filter().found_only);
        assert_eq!(&**details.highlights(), [0, 3]);

        // A search that can't find lines or kills opens the page as usual
        for listing in [None, search("map:badwater -chat:gg")] {
            let (details, _commands) = Details::new(PATH.into(), listing);
            assert_eq!(details.tab(), Tab::Players);
            assert!(!details.filter().found_only);
        }

        // One that found nothing in the demo goes back to the players, unless a tab was picked
        for pick in [None, Some(Tab::Bookmarks), Some(Tab::Timeline)] {
            let (mut details, commands) =
                Details::new(PATH.into(), search("chat:nothing OR map:badwater"));
            if let Some(tab) = pick {
                details.update(Msg::Tab(tab), &context(), now);
            }
            for reply in [
                Reply::Demo {
                    generation: generation_of(&commands),
                    result: Ok(match_demo(Vec::new())),
                },
                Reply::Details {
                    generation: parse_generation(&commands),
                    result: parse(GameSummary::default()),
                },
            ] {
                details.reply(reply, now);
            }
            assert_eq!(details.tab(), pick.unwrap_or(Tab::Players), "{pick:?}");
        }
    }

    /// A search finds nothing in a demo whose header data or parse couldn't be read, and goes
    /// back to the players as it does for one in which it found nothing
    #[test]
    fn test_a_search_finds_nothing_in_what_could_not_be_read() {
        use fragbook_core::library::{Folder, Listing};

        use super::Tab;
        use crate::query::Query;

        let now = Instant::now();
        let failures: [(Result<_, String>, Result<_, String>); 2] = [
            (Err("unreadable".into()), parse(GameSummary::default())),
            (Ok(match_demo(Vec::new())), Err("damaged".into())),
        ];
        for (demo, summary) in failures {
            let search = Listing {
                query: Query::parse("chat:gg"),
                folder: Folder::default(),
                played: false,
            };
            let (mut details, commands) = Details::new(PATH.into(), Some(search));
            assert_eq!(details.tab(), Tab::Timeline);
            let failed = (demo.is_err(), summary.is_err());
            details.reply(
                Reply::Demo {
                    generation: generation_of(&commands),
                    result: demo,
                },
                now,
            );
            details.reply(
                Reply::Details {
                    generation: parse_generation(&commands),
                    result: summary,
                },
                now,
            );
            assert_eq!(details.tab(), Tab::Players, "{failed:?}");
        }
    }

    #[test]
    fn test_a_search_for_players_shows_the_first_it_found() {
        use fragbook_core::{
            demo::analyzer::HighlightEvent,
            library::{Folder, Listing},
        };

        use super::Tab;
        use crate::{query::Query, timeline::tests::chat};

        let now = Instant::now();
        let player = |user_id: u16, name: &str| PlayerSummary {
            user_id: user_id.into(),
            name: name.into(),
            names: vec![name.into()],
            ..PlayerSummary::default()
        };
        // Recorded by Me
        let summary = Arc::new(GameSummary {
            local_user_id: 3_u16.into(),
            players: vec![player(1, "Alice"), player(2, "Bob"), player(3, "Me")],
            highlights: vec![HighlightEvent {
                tick: 0_u32.into(),
                event: chat(1, "Alice", "gg"),
            }],
            ..GameSummary::default()
        });
        // The page opened from `query`, as the library would have listed the demo, once it has
        // the parse
        let open = |query: Option<&str>| {
            let search = query.map(|query| Listing {
                query: Query::parse(query),
                folder: Folder::default(),
                played: false,
            });
            let (mut details, commands) = Details::new(PATH.into(), search);
            assert_eq!(details.tab(), Tab::Players);
            details.reply(
                Reply::Details {
                    generation: parse_generation(&commands),
                    result: parse(Arc::clone(&summary)),
                },
                now,
            );
            (details, commands)
        };
        let header = |details: &mut Details, commands: &[Command]| {
            details.reply(
                Reply::Demo {
                    generation: generation_of(commands),
                    result: Ok(match_demo(Vec::new())),
                },
                now,
            );
        };

        for (query, shown) in [
            (Some("player:bob"), 2_u16),
            (Some("player:bob player:alice"), 2),
            // The recorder, of those it found
            (Some("player:e"), 3),
            // Nobody, or a search about nobody: the recorder, as without a search
            (Some("player:nobody"), 3),
            (Some("-player:bob"), 3),
            (None, 3),
        ] {
            let (mut details, commands) = open(query);
            header(&mut details, &commands);
            assert_eq!(details.player(), Some(shown.into()), "{query:?}");
            // It finds no highlights, so the timeline shows every one
            assert!(!details.filter().found_only, "{query:?}");
            assert_eq!(&**details.highlights(), [0], "{query:?}");
        }

        // Not before the header data, which the search may look at, but the timeline doesn't
        // wait for it
        let (mut details, commands) = open(Some("player:bob"));
        assert_eq!(details.player(), None);
        assert_eq!(&**details.highlights(), [0]);
        // A player picked meanwhile stays
        details.update(Msg::Player(1_u16.into()), &context(), now);
        header(&mut details, &commands);
        assert_eq!(details.player(), Some(1_u16.into()));
        // And so does one picked later, as the header data loads again
        details.update(Msg::Player(3_u16.into()), &context(), now);
        let commands = details.demos_changed();
        header(&mut details, &commands);
        assert_eq!(details.player(), Some(3_u16.into()));
    }

    #[test]
    fn test_steam_buttons() {
        let now = Instant::now();
        let (mut details, commands) = Details::new(PATH.into(), None);
        let summary = GameSummary {
            players: vec![
                PlayerSummary {
                    user_id: 1_u16.into(),
                    steam_id: "76561197960287930".into(),
                    ..PlayerSummary::default()
                },
                PlayerSummary {
                    user_id: 2_u16.into(),
                    steam_id: "0".into(),
                    ..PlayerSummary::default()
                },
            ],
            ..GameSummary::default()
        };
        details.reply(
            Reply::Details {
                generation: parse_generation(&commands),
                result: parse(summary),
            },
            now,
        );

        assert_eq!(
            details.update(Msg::SteamProfile(1_u16.into()), &context(), now),
            [Command::Ui(UiEffect::OpenUri(
                "https://steamcommunity.com/profiles/76561197960287930".into()
            ))]
        );
        assert_eq!(
            details.update(Msg::CopySteamId(1_u16.into()), &context(), now),
            [
                Command::Ui(UiEffect::Copy("76561197960287930".into())),
                Command::Ui(UiEffect::Notify("Copied SteamID 76561197960287930".into())),
            ]
        );
        // A bot has neither, and neither has a player who isn't in the demo
        for user_id in [2_u16, 3] {
            assert_eq!(
                details.update(Msg::SteamProfile(user_id.into()), &context(), now),
                []
            );
            assert_eq!(
                details.update(Msg::CopySteamId(user_id.into()), &context(), now),
                []
            );
        }
    }

    // Recording needs Linux for now: elsewhere the page offers none (`can_record_clip`)
    #[cfg(target_os = "linux")]
    mod clips {
        use std::{sync::Arc, time::Instant};

        use fragbook_core::demo::{
            DemoEvent,
            analyzer::{GameSummary, HighlightEvent},
        };

        use super::{
            Details, DetailsDialog, Msg, PATH, bookmark, loaded, parse, parse_generation, rerecord,
        };
        use crate::{
            clip::{ClipResolution, ClipState, ClipStatus},
            rcon_monitor::RconStatus,
            request::{ClipRequest, Reply, Request, TickInterval},
            screens::{
                Command, Context, UiEffect,
                details::{ClipDialog, ClipFrom},
                dialogs,
                tests::context,
            },
            settings::SettingsChange,
            timeline::tests::{chat, kill},
        };

        /// The page with its demo and its parse: a kill at tick 2000 and a chat at 3000, in a
        /// demo that plays to 9107
        fn parsed() -> Details {
            with_summary(
                vec![bookmark(4000, "General")],
                GameSummary {
                    interval_per_tick: 0.015,
                    last_tick: 9107_u32.into(),
                    highlights: vec![
                        HighlightEvent {
                            tick: 2000_u32.into(),
                            event: kill(1, 2),
                        },
                        HighlightEvent {
                            tick: 3000_u32.into(),
                            event: chat(1, "Alice", "gg"),
                        },
                    ],
                    ..GameSummary::default()
                },
            )
        }

        /// The page with its demo, of `events`, and its parse
        fn with_summary(events: Vec<DemoEvent>, summary: GameSummary) -> Details {
            let mut details = loaded(events);
            let generation = parse_generation(&details.load_all());
            details.reply(
                Reply::Details {
                    generation,
                    result: parse(summary),
                },
                Instant::now(),
            );
            details
        }

        fn clip_dialog(details: &Details) -> &ClipDialog {
            match details.dialog() {
                Some(DetailsDialog::Clip(dialog)) => dialog,
                other => panic!("no clip dialog: {other:?}"),
            }
        }

        fn summary(details: &Details) -> Arc<GameSummary> {
            Arc::clone(details.summary().unwrap().as_ref().unwrap())
        }

        fn connected() -> Context {
            let mut context = context();
            context.rcon = RconStatus::Connected;
            context
        }

        #[test]
        fn test_the_dialog_starts_around_what_its_from() {
            let now = Instant::now();
            let context = connected();
            for (from, expected) in [
                (Some(ClipFrom::Highlight(0)), ("1667", "2200")),
                (Some(ClipFrom::Highlight(1)), ("2333", "3133")),
                (Some(ClipFrom::Event(0)), ("3333", "4133")),
                (None, ("266", "933")),
            ] {
                let mut details = parsed();
                details.update(Msg::RecordClip(from), &context, now);
                let dialog = clip_dialog(&details);
                assert_eq!((dialog.start(), dialog.end()), expected);
            }
        }

        #[test]
        fn test_a_clip_needs_rcon_the_parse_and_no_other_recording() {
            let now = Instant::now();
            let mut details = parsed();
            details.update(Msg::RecordClip(None), &context(), now);
            assert!(details.dialog().is_none());

            let mut recording = connected();
            recording.clip.state = ClipState::Starting;
            details.update(Msg::RecordClip(None), &recording, now);
            assert!(details.dialog().is_none());

            let mut unparsed = loaded(Vec::new());
            assert!(!unparsed.can_record_clip(&connected()));
            unparsed.update(Msg::RecordClip(None), &connected(), now);
            assert!(unparsed.dialog().is_none());
        }

        /// RCON going away with the dialog open: the dialog says so, and records nothing
        #[test]
        fn test_the_dialog_says_why_it_cant_record() {
            let now = Instant::now();
            let mut details = parsed();
            details.update(Msg::RecordClip(None), &connected(), now);
            assert_eq!(details.clip_unavailable(&connected()), None);
            assert_eq!(
                details.clip_unavailable(&context()),
                Some(crate::play::RCON_REQUIRED)
            );
            assert_eq!(
                details.update(Msg::Dialog(dialogs::Msg::Confirm), &context(), now),
                []
            );
            // Not of its own start, which the status shows as a recording
            details.update(Msg::Dialog(dialogs::Msg::Confirm), &connected(), now);
            let mut recording = connected();
            recording.clip.state = ClipState::Starting;
            assert_eq!(details.clip_unavailable(&recording), None);
        }

        #[test]
        fn test_recording() {
            let now = Instant::now();
            let context = connected();
            let mut details = parsed();
            details.update(Msg::RecordClip(Some(ClipFrom::Highlight(0))), &context, now);
            details.update(Msg::ClipEnd("9500".into()), &context, now);
            let dialog = clip_dialog(&details);
            let check = dialog.check(&summary(&details));
            assert_eq!(check.field_errors().end, Some("The demo ends before this"));
            assert!(!check.can_record());
            assert_eq!(
                details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now),
                []
            );

            details.update(Msg::ClipEnd("2400".into()), &context, now);
            let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            assert_eq!(
                commands,
                [Command::Request(Request::RecordClip(ClipRequest {
                    path: PATH.into(),
                    start: 1667,
                    end: 2400,
                    interval_per_tick: TickInterval(0.015),
                    follow: None,
                    resolution: ClipResolution::Window,
                }))]
            );
            // Not twice
            assert_eq!(
                details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now),
                []
            );
            // Nor edited meanwhile: the request has the fields as they were
            details.update(Msg::ClipEnd("2500".into()), &context, now);
            assert_eq!(
                details.update(Msg::ClipResolution(ClipResolution::P720), &context, now),
                []
            );
            let dialog = clip_dialog(&details);
            assert_eq!(
                (dialog.end(), dialog.resolution()),
                ("2400", ClipResolution::Window)
            );

            // Refused: the dialog says why
            details.reply(Reply::ClipStarted(Err("TF2 wasn't found".into())), now);
            let dialog = clip_dialog(&details);
            assert_eq!(dialog.error(), Some("TF2 wasn't found"));
            assert!(!dialog.starting());

            details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            details.reply(Reply::ClipStarted(Ok(())), now);
            assert!(details.dialog().is_none());

            // Canceled only while it records
            assert_eq!(details.update(Msg::CancelClip, &context, now), []);
            let mut recording = context.clone();
            recording.clip = ClipStatus {
                generation: 1,
                demo: PATH.into(),
                state: ClipState::Starting,
                slow_in_background: false,
            };
            assert_eq!(
                details.update(Msg::CancelClip, &recording, now),
                [Command::Request(Request::CancelClip)]
            );
        }

        /// Cancel or Escape while the clip starts stops the start, which may otherwise take the
        /// user off a server, and the dialog closes as its reply comes, whatever stopped it
        #[test]
        fn test_a_start_canceled() {
            let now = Instant::now();
            let context = connected();
            for reply in [
                Err("The clip was canceled".to_owned()),
                Err("TF2 wasn't found".to_owned()),
                // Started before the cancel came, which then lets the recording go
                Ok(()),
            ] {
                let mut details = parsed();
                details.update(Msg::RecordClip(None), &context, now);
                details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
                assert!(!clip_dialog(&details).canceling());
                assert_eq!(
                    details.update(Msg::Dialog(dialogs::Msg::Close), &context, now),
                    [Command::Request(Request::CancelClip)]
                );
                let dialog = clip_dialog(&details);
                assert!(dialog.starting() && dialog.canceling());
                // Once
                assert_eq!(
                    details.update(Msg::Dialog(dialogs::Msg::Close), &context, now),
                    []
                );
                assert_eq!(details.reply(Reply::ClipStarted(reply), now), []);
                assert!(details.dialog().is_none());
            }
        }

        /// Another recording at the path closes the dialog, whose ticks and players to follow
        /// were the old parse's, but for one whose recording is starting
        #[test]
        fn test_another_recording_closes_the_dialog() {
            let now = Instant::now();
            let context = connected();
            let mut details = parsed();
            details.update(Msg::RecordClip(None), &context, now);
            rerecord(&mut details);
            assert!(details.dialog().is_none());

            let mut details = parsed();
            details.update(Msg::RecordClip(None), &context, now);
            details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            rerecord(&mut details);
            assert!(clip_dialog(&details).starting());
        }

        /// The dialog opens at the size last picked, and remembers each one picked, which the
        /// recording gets
        #[test]
        fn test_the_dialog_remembers_its_resolution() {
            let now = Instant::now();
            let mut context = connected();
            context.settings.clip_resolution = ClipResolution::P1080;
            let mut details = parsed();
            details.update(Msg::RecordClip(None), &context, now);
            let resolution = |details: &Details| clip_dialog(details).resolution();
            assert_eq!(resolution(&details), ClipResolution::P1080);

            let remember = |resolution| {
                vec![Command::Request(Request::Settings(
                    SettingsChange::ClipResolution(resolution),
                ))]
            };
            assert_eq!(
                details.update(Msg::ClipResolution(ClipResolution::P720), &context, now),
                remember(ClipResolution::P720)
            );
            assert_eq!(resolution(&details), ClipResolution::P720);
            assert_eq!(
                details.update(Msg::ClipResolution(ClipResolution::P720), &context, now),
                []
            );
            // Back before the settings have the last pick: remembered all the same
            assert_eq!(
                details.update(Msg::ClipResolution(ClipResolution::P1080), &context, now),
                remember(ClipResolution::P1080)
            );

            details.update(Msg::ClipResolution(ClipResolution::Window), &context, now);
            let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            let [Command::Request(Request::RecordClip(request))] = commands.as_slice() else {
                panic!("{commands:?}");
            };
            assert_eq!(request.resolution, ClipResolution::Window);
        }

        /// While a clip of the demo records, playing would take TF2 off it, and a rename or
        /// delete would take the demo from under the link TF2 plays
        #[test]
        fn test_while_a_clip_records() {
            use crate::play::PlayOption;

            let now = Instant::now();
            let mut recording = connected();
            recording.clip = ClipStatus {
                generation: 1,
                demo: PATH.into(),
                state: ClipState::Recording {
                    frames: 1,
                    expected: 2,
                },
                slow_in_background: false,
            };
            let mut details = parsed();
            assert_eq!(
                details.update(Msg::Play(PlayOption::Rcon), &recording, now),
                []
            );
            let rcon = recording.rcon_unavailable();
            assert_eq!(
                PlayOption::Rcon.unavailable_reason(rcon),
                Some("A clip is being recorded")
            );
            assert_eq!(PlayOption::CopyCommand.unavailable_reason(rcon), None);
            assert_eq!(
                PlayOption::Rcon.unavailable_reason(context().rcon_unavailable()),
                Some("RCON connection required")
            );
            assert!(!details.can_rename_or_delete(&recording));
            details.update(Msg::Rename, &recording, now);
            details.update(Msg::Delete, &recording, now);
            assert!(details.dialog().is_none());

            // Canceled once
            recording.clip.state = ClipState::Canceling;
            assert_eq!(details.update(Msg::CancelClip, &recording, now), []);
        }

        /// A SourceTV demo: the kill at 2000 is player 1's, who's named "Old Name" until a
        /// name change at 1000
        fn stv() -> Details {
            with_summary(Vec::new(), stv_summary(1))
        }

        /// [`stv`]'s parse, where player 1's highlights have the user ID `before`: another for a
        /// player who reconnected after them, at 3000, as "Uno Again"
        fn stv_summary(before: u16) -> GameSummary {
            use std::collections::HashMap;

            use fragbook_core::demo::analyzer::{Highlight, PlayerSummary};

            use crate::timeline::tests::snapshot;

            let player = |user_id: u16, names: &[&str]| PlayerSummary {
                user_id: user_id.into(),
                name: (*names.last().unwrap()).into(),
                names: names.iter().map(|&name| name.into()).collect(),
                time_on_team: [100, 0],
                ..PlayerSummary::default()
            };
            GameSummary {
                is_stv: true,
                interval_per_tick: 0.015,
                last_tick: 9107_u32.into(),
                players: vec![
                    player(1, &["Old Name", "El Uno Vegetal"]),
                    player(2, &["say \"hi\""]),
                    // A spectator, never on a team
                    PlayerSummary {
                        user_id: 3_u16.into(),
                        name: "spectator".into(),
                        ..PlayerSummary::default()
                    },
                ],
                highlights: vec![
                    HighlightEvent {
                        tick: 1000_u32.into(),
                        event: Highlight::NameChange {
                            player: snapshot(
                                before,
                                "Old Name",
                                fragbook_core::demo::analyzer::Team::Red,
                            ),
                            old: "Old Name".into(),
                            new: "El Uno Vegetal".into(),
                        },
                    },
                    HighlightEvent {
                        tick: 2000_u32.into(),
                        event: kill(before, 2),
                    },
                ]
                .into_iter()
                // As the analyzer has a reconnect under another name: with the user ID from before
                .chain((before != 1).then(|| HighlightEvent {
                    tick: 3000_u32.into(),
                    event: Highlight::NameChange {
                        player: snapshot(
                            before,
                            "El Uno Vegetal",
                            fragbook_core::demo::analyzer::Team::Red,
                        ),
                        old: "El Uno Vegetal".into(),
                        new: "Uno Again".into(),
                    },
                }))
                .collect(),
                aliases: if before == 1 {
                    HashMap::new()
                } else {
                    HashMap::from([(before.into(), 1_u16.into())])
                },
                ..GameSummary::default()
            }
        }

        /// A player who reconnected has another user ID in the highlights from before: the
        /// clip follows them all the same, by the name they had then
        #[test]
        fn test_a_sourcetv_clip_follows_a_reconnected_player() {
            let now = Instant::now();
            let context = connected();
            let mut details = with_summary(Vec::new(), stv_summary(9));
            details.update(Msg::RecordClip(Some(ClipFrom::Highlight(1))), &context, now);
            // As the Follow choices have them
            assert_eq!(clip_dialog(&details).follow(), Some(1_u16.into()));
            let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            let [Command::Request(Request::RecordClip(request))] = commands.as_slice() else {
                panic!("{commands:?}");
            };
            assert_eq!(request.follow.as_deref(), Some("El Uno Vegetal"));

            let summary = summary(&details);
            for user_id in [1_u16, 9] {
                let name_at = |tick| crate::clip::name_at(&summary, user_id.into(), tick);
                assert_eq!(name_at(999).as_deref(), Some("Old Name"));
                assert_eq!(name_at(1000).as_deref(), Some("El Uno Vegetal"));
                // Back under another name, after a reconnect
                assert_eq!(name_at(3000).as_deref(), Some("Uno Again"));
            }
        }

        /// A SourceTV clip follows the player it's about, by their name at its start
        #[test]
        fn test_a_sourcetv_clip_follows_a_player() {
            let now = Instant::now();
            let context = connected();
            let mut details = stv();
            details.update(Msg::RecordClip(Some(ClipFrom::Highlight(1))), &context, now);
            let dialog = clip_dialog(&details);
            assert_eq!(dialog.follow(), Some(1_u16.into()));
            let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            let [Command::Request(Request::RecordClip(request))] = commands.as_slice() else {
                panic!("{commands:?}");
            };
            assert_eq!(request.follow.as_deref(), Some("El Uno Vegetal"));

            // One whose name TF2 can't take
            let mut details = stv();
            details.update(Msg::RecordClip(Some(ClipFrom::Highlight(1))), &context, now);
            details.update(Msg::ClipFollow(Some(2_u16.into())), &context, now);
            let summary = summary(&details);
            let check = clip_dialog(&details).check(&summary);
            assert!(check.follow_error().is_some());
            assert!(!check.can_record());
            // Not even if asked
            assert_eq!(
                details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now),
                []
            );
            // SourceTV's camera instead
            details.update(Msg::ClipFollow(None), &context, now);
            let commands = details.update(Msg::Dialog(dialogs::Msg::Confirm), &context, now);
            let [Command::Request(Request::RecordClip(request))] = commands.as_slice() else {
                panic!("{commands:?}");
            };
            assert_eq!(request.follow, None);

            let choices: Vec<_> = crate::clip::follow_choices(&summary)
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            assert_eq!(
                choices,
                ["SourceTV's camera", "El Uno Vegetal", "say \"hi\""]
            );
            assert_eq!(
                crate::clip::name_at(&summary, 1_u16.into(), 999).as_deref(),
                Some("Old Name")
            );
        }

        /// A SourceTV clip follows only a player the Follow choices offer: not a spectator, nor
        /// the world, which a kill by it names first, but its victim then. Else the player picked,
        /// if they're one, or else SourceTV's camera.
        #[test]
        fn test_a_sourcetv_clip_follows_no_spectator() {
            let now = Instant::now();
            let context = connected();
            let summary = || {
                let mut summary = stv_summary(1);
                summary.highlights.extend([
                    HighlightEvent {
                        tick: 4000_u32.into(),
                        event: chat(3, "spectator", "gg"),
                    },
                    // Fall damage, say
                    HighlightEvent {
                        tick: 5000_u32.into(),
                        event: kill(0, 2),
                    },
                ]);
                summary
            };
            // With the player picked on the players tab
            let follows = |picked: u16, index: usize| {
                let mut details = with_summary(Vec::new(), summary());
                details.update(Msg::Player(picked.into()), &context, now);
                details.update(
                    Msg::RecordClip(Some(ClipFrom::Highlight(index))),
                    &context,
                    now,
                );
                clip_dialog(&details).follow().map(u16::from)
            };
            assert_eq!(follows(2, 2), Some(2));
            assert_eq!(follows(3, 2), None);
            assert_eq!(follows(3, 3), Some(2));
            assert_eq!(follows(3, 1), Some(1));
            // As the choices have them
            let summary = summary();
            for user_id in [0_u16, 3] {
                assert!(!crate::clip::is_followable(&summary, user_id.into()));
            }
            assert!(crate::clip::is_followable(&summary, 2_u16.into()));
        }

        /// A POV demo shows its recorder's view, and follows no one
        #[test]
        fn test_a_pov_clip_follows_no_one() {
            let now = Instant::now();
            let context = connected();
            let mut details = parsed();
            details.update(Msg::RecordClip(Some(ClipFrom::Highlight(0))), &context, now);
            details.update(Msg::ClipFollow(Some(1_u16.into())), &context, now);
            let dialog = clip_dialog(&details);
            assert_eq!(dialog.follow(), None);
        }

        #[test]
        fn test_a_refusal_with_the_dialog_closed_is_told() {
            let mut details = parsed();
            assert_eq!(
                details.reply(Reply::ClipStarted(Err("no".into())), Instant::now()),
                [Command::Ui(UiEffect::Notify(
                    "Could not record the clip: no".into()
                ))]
            );
        }
    }

    /// The timeline's players are picked one by one, and its All Players box takes every pick out,
    /// which shows everyone's highlights again
    #[test]
    fn test_all_players() {
        let now = Instant::now();
        let mut details = analyzed(match_demo(Vec::new()), with_players(2, &[2, 3]));
        assert!(details.filter().is_reset());

        details.update(Msg::TimelinePlayer(3_u16.into(), true), &context(), now);
        details.update(Msg::TimelinePlayer(2_u16.into(), true), &context(), now);
        assert_eq!(details.filter().players(), [3_u16, 2].map(UserId::from));
        details.update(Msg::TimelinePlayer(3_u16.into(), false), &context(), now);
        assert_eq!(details.filter().players(), [UserId::from(2_u16)]);

        details.update(Msg::AllPlayers, &context(), now);
        assert!(details.filter().is_reset());
        // With no one picked, it changes nothing
        details.update(Msg::AllPlayers, &context(), now);
        assert!(details.filter().is_reset());
    }
}
