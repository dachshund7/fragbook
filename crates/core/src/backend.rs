//! The operations the apps offer on demos, with the state they share
//!
//! Each method is one of the Tauri app's commands, so the native apps and the Tauri app go through
//! the same code. The async methods need a tokio runtime with timers: they run file I/O and parses
//! on its blocking pool.

use std::{
    cmp::Reverse,
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::{Arc, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use tokio::sync::{Mutex, watch};

use crate::{
    background_analysis::{BackgroundAnalysis, Progress},
    demo::{
        Demo, DemoEvent, Error, Filter, SortKey, analyser::GameSummary, error::Result,
        filter_demos, read_demos_in_directory, read_fingerprint, sort_demos,
    },
    demo_cache::DemoMetadataCache,
    game_summaries::GameSummaries,
    library::{Folder, KnownValues, Library, SearchResult},
    parsed_demo_cache::ParsedDemoCache,
    plays::{PlayMethod, PlayStats, Plays},
    search::Query,
    thread_priority,
};

/// The demo list's cache. Its lock is a tokio one, so that tasks waiting for it don't hold
/// threads.
type DemoCache = Arc<Mutex<DemoMetadataCache>>;

/// The demo list's cache, the parsed demos, background analysis and the native apps' library, for
/// the life of the app
pub struct Backend {
    demo_cache: DemoCache,
    game_summaries: Arc<GameSummaries>,
    background_analysis: BackgroundAnalysis,
    library: Option<LibraryState>,
}

/// The library, its scans, and the play history, which the native apps have with it
struct LibraryState {
    library: Arc<Library>,
    plays: Arc<Plays>,
    /// The scans asked for, so that those asked for while another runs are made once, after
    asked: std::sync::Mutex<ScansAsked>,
    /// What the scans did, held while one runs, and while a folder is removed
    scans: Mutex<Scans>,
}

#[derive(Default)]
struct ScansAsked {
    count: u64,
    /// The folders the last one asked for
    folders: Vec<String>,
}

#[derive(Default)]
struct Scans {
    /// The number of scans asked for when the last scan that succeeded started
    done: u64,
    /// The folders whose every demo a scan has queued for background analysis this session,
    /// which the first one to find each available does
    warmed: HashSet<String>,
}

impl Backend {
    /// Creates the backend, keeping parsed demos under `cache_dir`, and starts its threads:
    /// background analysis (disabled until [`Self::set_background_analysis_enabled`]), and the
    /// parsed-demo cache's clean-up
    ///
    /// `on_progress` gets background analysis progress, on a thread of its own, at most every
    /// 500 ms.
    ///
    /// # Errors
    /// If a thread can't be spawned
    pub fn start(
        cache_dir: &Path,
        on_progress: impl Fn(Progress) + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_inner(cache_dir, None, on_progress)
    }

    /// [`Self::start`], with the library in the database at `library_path`, whose demos background
    /// analysis then analyses (see [`Self::scan`]), and the play history in the one at
    /// `plays_path`
    ///
    /// # Errors
    /// If the library can't be opened, or a thread can't be spawned. The play history is opened
    /// when it's first needed, and each operation on it says if it can't be.
    pub fn start_with_library(
        cache_dir: &Path,
        library_path: &Path,
        plays_path: &Path,
        on_progress: impl Fn(Progress) + Send + 'static,
    ) -> Result<Self> {
        let library = Arc::new(Library::open(library_path, cache_dir)?);
        let plays = Arc::new(Plays::start(plays_path)?);
        Ok(Self::start_inner(
            cache_dir,
            Some((library, plays)),
            on_progress,
        )?)
    }

    fn start_inner(
        cache_dir: &Path,
        library: Option<(Arc<Library>, Arc<Plays>)>,
        on_progress: impl Fn(Progress) + Send + 'static,
    ) -> io::Result<Self> {
        // Debug builds keep their own entries. Their version differs from an installed
        // release's, so each would otherwise delete the other's entries as stale.
        let parsed_dir = if cfg!(debug_assertions) {
            "parsed-dev"
        } else {
            "parsed"
        };
        let game_summaries = Arc::new(GameSummaries::new(ParsedDemoCache::new(
            cache_dir.join(parsed_dir),
        )));
        clean_up_in_background(Arc::clone(&game_summaries))?;

        let background_analysis = BackgroundAnalysis::start(
            Arc::clone(&game_summaries),
            library
                .as_ref()
                .map(|(library, _plays)| Arc::clone(library)),
            on_progress,
        )?;

        Ok(Self {
            demo_cache: Arc::new(Mutex::new(DemoMetadataCache::new())),
            game_summaries,
            background_analysis,
            library: library.map(|(library, plays)| LibraryState {
                library,
                plays,
                asked: std::sync::Mutex::default(),
                scans: Mutex::default(),
            }),
        })
    }

    /// The demos in the folder at `dir_path` that pass `filters`, sorted by `sort_key`, and queues
    /// all of them for background analysis
    ///
    /// # Errors
    /// If the folder can't be read. A demo that can't be read is left out and logged.
    pub async fn get_demos_in_directory(
        &self,
        dir_path: &str,
        sort_key: SortKey,
        reverse: bool,
        filters: &[Filter],
    ) -> Result<Vec<Arc<Demo>>> {
        let path = dir_path.to_owned();
        let demos = self
            .with_demo_cache(move |demo_cache| read_demos_in_directory(&path, demo_cache))
            .await?;
        // Every demo of the folder, not only those the filters let through
        self.background_analysis
            .enqueue(Path::new(dir_path), &demos);

        let mut filtered_demos = filter_demos(&demos, filters);
        sort_demos(&mut filtered_demos, sort_key, reverse);

        Ok(filtered_demos)
    }

    /// Replaces the events in the sidecar file of the demo at `demo_path`
    ///
    /// # Errors
    /// If the sidecar can't be read, isn't valid JSON, or can't be written
    pub async fn set_demo_events(
        &self,
        demo_path: String,
        new_events: Vec<DemoEvent>,
    ) -> Result<()> {
        self.edit_demo_sidecar(demo_path, |events, _tags| {
            *events = new_events;
            Ok(())
        })
        .await
    }

    /// Replaces the tags in the sidecar file of the demo at `demo_path`
    ///
    /// # Errors
    /// If the sidecar can't be read, isn't valid JSON, or can't be written
    pub async fn set_demo_tags(&self, demo_path: String, new_tags: Vec<String>) -> Result<()> {
        self.edit_demo_sidecar(demo_path, |_events, tags| {
            *tags = new_tags;
            Ok(())
        })
        .await
    }

    /// Changes the events and tags in the sidecar file of the demo at `demo_path` with `edit`,
    /// which gets them as the file has them when it runs, so that changes made since the demo was
    /// read stay (`DemoMetadataCache::edit_sidecar`)
    ///
    /// # Errors
    /// If the sidecar can't be read, isn't valid JSON, or can't be written, or `edit` fails
    pub async fn edit_demo_sidecar(
        &self,
        demo_path: String,
        edit: impl FnOnce(&mut Vec<DemoEvent>, &mut Vec<String>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let path = demo_path.clone();
        let changed = self
            .with_demo_cache(move |demo_cache| demo_cache.edit_sidecar(&demo_path, edit))
            .await?;
        // A sidecar left as it was leaves the library's row as it was, as a demo of a batch whose
        // tags already were what the batch sets
        if changed && let Some(state) = &self.library {
            written(state.library.refresh(&path)).await;
        }
        Ok(())
    }

    /// The names of the events of every demo listed so far, for autocompletion
    pub async fn get_known_events(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_events()
    }

    /// The names of every demo listed so far, for autocompletion
    pub async fn get_known_demo_names(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_demo_names()
    }

    /// The tags of every demo listed so far, for autocompletion
    pub async fn get_known_tags(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_tags()
    }

    /// The maps of every demo listed so far, for autocompletion
    pub async fn get_known_maps(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_maps()
    }

    /// The recording players of every demo listed so far, for autocompletion
    pub async fn get_known_players(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_players()
    }

    /// Deletes the demo at `demo_path` and its sidecar, or moves them to the trash if `trash`
    ///
    /// # Errors
    /// If either file can't be deleted or moved to the trash
    pub async fn delete_demo(&self, demo_path: &str, trash: bool) -> Result<()> {
        let path = demo_path.to_owned();
        self.with_demo_cache(move |demo_cache| demo_cache.delete(&path, trash))
            .await?;
        if let Some(state) = &self.library {
            written(state.library.deleted(demo_path)).await;
        }
        self.demo_moved(demo_path, None).await;

        Ok(())
    }

    /// Renames the demo at `demo_path` to `new_path`, together with its sidecar
    ///
    /// # Errors
    /// If the rename would replace another demo or sidecar, or a file can't be renamed. A demo
    /// whose sidecar couldn't follow it is renamed back.
    pub async fn rename_demo(&self, demo_path: &str, new_path: &str) -> Result<()> {
        let (path, renamed_path) = (demo_path.to_owned(), new_path.to_owned());
        self.with_demo_cache(move |demo_cache| demo_cache.rename(&path, &renamed_path))
            .await?;
        if let Some(state) = &self.library {
            written(state.library.renamed(demo_path, new_path)).await;
        }
        self.demo_moved(demo_path, Some(new_path)).await;

        Ok(())
    }

    /// The demo at `demo_path`, with its events and tags
    ///
    /// # Errors
    /// If it isn't a TF2 demo or can't be read
    pub async fn get_demo(&self, demo_path: String) -> Result<Arc<Demo>> {
        self.with_demo_cache(move |demo_cache| demo_cache.get_demo(&demo_path))
            .await
    }

    /// The summary of the demo at `demo_path`, from the parsed-demo cache or a parse
    ///
    /// # Errors
    /// If the demo can't be read or parsed
    pub async fn get_demo_details(&self, demo_path: &str) -> Result<Arc<GameSummary>> {
        let path = PathBuf::from(demo_path);
        let (summary, stamp) = self.game_summaries.get(path.clone()).await?;
        // Without waiting for it to be written, so that the details don't wait for the library
        if let (Some(state), Some(stamp)) = (&self.library, stamp) {
            drop(state.library.set_parsed(
                &path,
                stamp,
                Arc::clone(&summary),
                ParsedDemoCache::version(),
            ));
        }
        Ok(summary)
    }

    /// Lists the library's `folders` and brings the library up to date with them, then queues
    /// the demos that need analysing, and the first time a scan finds a folder available this
    /// session, every demo of it, so that those the parsed-demo cache lost are parsed again.
    ///
    /// A scan asked for while another runs is made once that one ends, with the folders asked
    /// for last, and several asked for meanwhile are made as one. When that one fails, the others
    /// scan again.
    ///
    /// # Errors
    /// If there's no library, or it can't be read
    pub async fn scan(&self, folders: Vec<String>) -> Result<()> {
        let state = self.library()?;
        let asked = {
            let mut asked = state.asked.lock().unwrap_or_else(PoisonError::into_inner);
            asked.count += 1;
            asked.folders = folders;
            asked.count
        };
        let mut scans = state.scans.lock().await;
        // A scan that started since this one was asked for, and succeeded, did what it would
        if scans.done >= asked {
            return Ok(());
        }
        let (count, folders) = {
            let asked = state.asked.lock().unwrap_or_else(PoisonError::into_inner);
            (asked.count, asked.folders.clone())
        };

        let (warmed, cold): (Vec<String>, Vec<String>) = folders
            .iter()
            .cloned()
            .partition(|folder| scans.warmed.contains(folder));
        let library = Arc::clone(&state.library);
        let (to_analyse, now_warmed) = tokio::task::spawn_blocking(move || -> Result<_> {
            library.scan(&folders)?;
            let version = ParsedDemoCache::version();
            let mut demos = Vec::new();
            if !cold.is_empty() {
                demos.extend(library.to_warm(&cold, &version)?);
            }
            if !warmed.is_empty() {
                demos.extend(library.to_analyse(&warmed, &version)?);
            }
            demos.sort_unstable_by_key(|&(_, modified)| Reverse(modified));
            let now_warmed: Vec<String> = library
                .available(&cold)
                .into_iter()
                .map(str::to_owned)
                .collect();
            Ok((demos, now_warmed))
        })
        .await??;
        scans.done = count;
        scans.warmed.extend(now_warmed);

        // Before a folder removed meanwhile drops its demos from the queue
        self.background_analysis.enqueue_library(to_analyse);
        drop(scans);
        Ok(())
    }

    /// The demos of the library's `folders` that `query` matches, sorted by `sort_key`. Each hit
    /// says which of `folders` it's in.
    ///
    /// # Errors
    /// If there's no library, or it can't be read
    pub async fn search(
        &self,
        query: Query,
        folders: Vec<Folder>,
        sort_key: SortKey,
        reverse: bool,
    ) -> Result<SearchResult> {
        let state = self.library()?;
        let library = Arc::clone(&state.library);
        let plays = Arc::clone(&state.plays);
        let now = unix_now();
        tokio::task::spawn_blocking(move || {
            let history = plays.stats().map_err(|error| {
                log::debug!("Could not read the play history: {error}");
                error.to_string()
            });
            if let Err(reason) = &history
                && query.needs().plays
            {
                return Ok(SearchResult {
                    plays_error: Some(reason.clone()),
                    ..SearchResult::default()
                });
            }
            let mut result = library.search(
                &query,
                &folders,
                sort_key,
                reverse,
                now,
                history.as_ref().ok(),
            )?;
            result.plays_error = history.err();
            Ok(result)
        })
        .await?
    }

    /// Records that the demo at `demo_path` was played from the app by `method`, now. Returns once
    /// it's on disk.
    ///
    /// # Errors
    /// If there's no play history, the demo can't be read, or the play can't be written
    pub async fn record_play(&self, demo_path: String, method: PlayMethod) -> Result<()> {
        let plays = Arc::clone(&self.library()?.plays);
        tokio::task::spawn_blocking(move || {
            let fingerprint = read_fingerprint(&demo_path)?;
            plays.record(fingerprint, method, &demo_path, unix_now())
        })
        .await?
    }

    /// Marks the demos at `demo_paths` as played or unplayed, all at once. Returns the ones that
    /// couldn't be read, with why, once the others are on disk.
    ///
    /// # Errors
    /// If there's no play history, or it can't be written
    pub async fn mark_played(
        &self,
        demo_paths: Vec<String>,
        played: bool,
    ) -> Result<Vec<(String, Error)>> {
        let plays = Arc::clone(&self.library()?.plays);
        tokio::task::spawn_blocking(move || {
            let mut demos = Vec::new();
            let mut unread = Vec::new();
            for path in demo_paths {
                match read_fingerprint(&path) {
                    Ok(fingerprint) => demos.push((fingerprint, path)),
                    Err(error) => unread.push((path, error)),
                }
            }
            if !demos.is_empty() {
                plays.mark(demos, played, unix_now())?;
            }
            Ok(unread)
        })
        .await?
    }

    /// What the play history knows of the demo at `demo_path`, wherever it is
    ///
    /// # Errors
    /// If there's no play history, it can't be read, or the demo can't be read
    pub async fn play_stats(&self, demo_path: String) -> Result<PlayStats> {
        let plays = Arc::clone(&self.library()?.plays);
        tokio::task::spawn_blocking(move || plays.stats_of(read_fingerprint(&demo_path)?)).await?
    }

    /// Goes up whenever the play history changes, by this instance or another; `None` without
    /// one
    #[must_use]
    pub fn plays_revision(&self) -> Option<watch::Receiver<u64>> {
        self.library.as_ref().map(|state| state.plays.revision())
    }

    /// Waits until the play history's writes asked for so far are done, as before the app quits
    pub fn sync_plays(&self) {
        if let Some(state) = &self.library {
            state.plays.sync();
        }
    }

    /// What the demos of the library's `folders` hold, for autocompletion
    ///
    /// # Errors
    /// If there's no library, or it can't be read
    pub async fn known_values(&self, folders: Vec<String>) -> Result<KnownValues> {
        let library = Arc::clone(&self.library()?.library);
        tokio::task::spawn_blocking(move || library.known_values(&folders)).await?
    }

    /// The tags of the demos of the library's `folders`, for the native apps' tag pickers
    ///
    /// # Errors
    /// If there's no library, or it can't be read
    pub async fn known_tags(&self, folders: Vec<String>) -> Result<Vec<String>> {
        let library = Arc::clone(&self.library()?.library);
        tokio::task::spawn_blocking(move || library.known_tags(&folders)).await?
    }

    /// Removes the demos of the folder at `path` from the library and from background analysis's
    /// queue, as the user removed it. It waits for a scan that's running, which could otherwise
    /// write the folder's demos again after. Nothing without a library.
    pub async fn remove_folder(&self, path: &str) {
        let Some(state) = &self.library else {
            return;
        };
        let _scans = state.scans.lock().await;
        state.library.remove_folder(path);
        self.background_analysis.forget_folder(Path::new(path));
    }

    /// Goes up whenever the library changes, by this instance or another; `None` without a
    /// library
    #[must_use]
    pub fn library_revision(&self) -> Option<watch::Receiver<u64>> {
        self.library.as_ref().map(|state| state.library.revision())
    }

    fn library(&self) -> Result<&LibraryState> {
        self.library.as_ref().ok_or(Error::LibraryClosed)
    }

    /// Turns background analysis on or off, following the setting. Takes effect within one packet
    /// of the parses in progress.
    pub fn set_background_analysis_enabled(&self, enabled: bool) {
        self.background_analysis.set_enabled(enabled);
    }

    /// Pauses background analysis while TF2 is running, or resumes it. Takes effect within one
    /// packet of the parses in progress.
    pub fn set_background_analysis_paused(&self, paused: bool) {
        self.background_analysis.set_paused(paused);
    }

    /// The progress of background analysis, as last reported to `on_progress`
    #[must_use]
    pub fn get_background_analysis_status(&self) -> Progress {
        self.background_analysis.progress()
    }

    /// Runs `f` on the demo list's cache, on the blocking pool
    ///
    /// Listing a folder reads every demo the cache doesn't hold yet, and most other operations read
    /// or write files, which would hold up other tasks on the async runtime. The lock is taken
    /// before `f` moves to the blocking pool, so that operations waiting for it, such as a batch of
    /// tag changes, wait as tasks rather than each holding a thread.
    async fn with_demo_cache<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut DemoMetadataCache) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut demo_cache = Arc::clone(&self.demo_cache).lock_owned().await;

        tokio::task::spawn_blocking(move || f(&mut demo_cache)).await?
    }

    /// Updates the cache and background analysis after the demo at `demo_path` was renamed to
    /// `new_path`, or deleted if that's `None`. Its cache entry moves with it, or is removed, and
    /// background analysis may queue the old path again. Runs without the demo list's lock, which
    /// neither needs.
    ///
    /// The entry is dealt with before the path is forgotten. In the other order, a demo that
    /// appears at the old path in between could be queued and parsed, and its new entry then
    /// removed.
    ///
    /// A failure is only logged: the demo itself has already changed, and a stale entry is never
    /// used, since its header names the old path.
    async fn demo_moved(&self, demo_path: &str, new_path: Option<&str>) {
        let path = PathBuf::from(demo_path);
        let new_path = new_path.map(PathBuf::from);

        let game_summaries = Arc::clone(&self.game_summaries);
        let old_path = path.clone();
        let result = tokio::task::spawn_blocking(move || match new_path {
            Some(new_path) => game_summaries.cache().rename(&old_path, &new_path),
            None => game_summaries.cache().remove(&old_path),
        })
        .await;

        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                log::error!("Could not update the cache entry of {demo_path}: {error}");
            }
            Err(error) => log::error!("Could not update the cache entry of {demo_path}: {error}"),
        }

        self.background_analysis.forget(&path);
    }
}

/// The time in seconds since the epoch
fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Waits on the blocking pool until the library's writer has done what `done` tells of, so that
/// the search the app makes after a change of its own finds it
async fn written(done: std::sync::mpsc::Receiver<()>) {
    let _ = tokio::task::spawn_blocking(move || done.recv()).await;
}

/// Removes stale parsed-demo cache entries, on a thread of its own at a low priority
fn clean_up_in_background(game_summaries: Arc<GameSummaries>) -> io::Result<()> {
    thread_priority::spawn_background("cache-cleanup".into(), move || {
        match game_summaries.cache().clean_up() {
            Ok(counts) => log::info!(
                "Cleaned up the parsed-demo cache: kept {}, removed {}",
                counts.kept,
                counts.removed
            ),
            Err(error) => log::error!("Could not clean up the parsed-demo cache: {error}"),
        }
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::Backend;
    use crate::{
        demo::SortKey,
        library::Folder,
        plays::PlayMethod,
        search::Query,
        tests::{make_old, runtime, test_demo_header},
    };

    /// A folder of demos `a.dem` and `b.dem`, which are two recordings, and a backend with a
    /// library of it
    fn library_fixture(plays_path: Option<&std::path::Path>) -> (tempfile::TempDir, Backend) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("demos");
        fs::create_dir(&folder).unwrap();
        let mut header = test_demo_header();
        for name in ["a.dem", "b.dem"] {
            header.push(0);
            fs::write(folder.join(name), &header).unwrap();
            make_old(&folder.join(name));
        }
        let backend = Backend::start_with_library(
            &dir.path().join("cache"),
            &dir.path().join("library.db"),
            &plays_path.map_or_else(|| dir.path().join("plays.db"), ToOwned::to_owned),
            |_progress| {},
        )
        .unwrap();
        (dir, backend)
    }

    fn names(result: &crate::library::SearchResult) -> Vec<&str> {
        result
            .hits
            .iter()
            .map(|hit| hit.demo.name.as_str())
            .collect()
    }

    #[test]
    fn test_plays_through_the_backend() {
        let (dir, backend) = library_fixture(None);
        let folder = dir.path().join("demos");
        let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        let folders = vec![Folder {
            path: path(""),
            label: "Demos".into(),
        }];
        let runtime = runtime();
        runtime.block_on(backend.scan(vec![path("")])).unwrap();
        let search = |query: &str| {
            runtime
                .block_on(backend.search(
                    Query::parse(query),
                    folders.clone(),
                    SortKey::Name,
                    false,
                ))
                .unwrap()
        };

        runtime
            .block_on(backend.record_play(path("a.dem"), PlayMethod::Rcon))
            .unwrap();
        assert_eq!(names(&search("has:played")), ["a"]);
        let stats = runtime.block_on(backend.play_stats(path("a.dem"))).unwrap();
        assert_eq!(stats.count, 1);

        let unread = runtime
            .block_on(backend.mark_played(vec![path("b.dem"), path("missing.dem")], true))
            .unwrap();
        let unread: Vec<_> = unread.iter().map(|(path, _error)| path.as_str()).collect();
        assert_eq!(unread, [path("missing.dem")]);
        assert_eq!(names(&search("has:played")), ["a", "b"]);

        runtime
            .block_on(backend.mark_played(vec![path("a.dem")], false))
            .unwrap();
        assert_eq!(names(&search("-has:played")), ["a"]);
        assert!(search("").plays_error.is_none());
    }

    #[test]
    fn test_a_search_that_needs_plays_it_cant_read() {
        let dir = tempfile::tempdir().unwrap();
        let damaged = dir.path().join("plays.db");
        fs::write(&damaged, b"not a database".repeat(100)).unwrap();
        let (fixture_dir, backend) = library_fixture(Some(&damaged));
        let folder = fixture_dir
            .path()
            .join("demos")
            .to_str()
            .unwrap()
            .to_owned();
        let folders = vec![Folder {
            path: folder.clone(),
            label: "Demos".into(),
        }];
        let runtime = runtime();
        runtime.block_on(backend.scan(vec![folder])).unwrap();
        let search = |query: &str| {
            runtime
                .block_on(backend.search(
                    Query::parse(query),
                    folders.clone(),
                    SortKey::Name,
                    false,
                ))
                .unwrap()
        };

        // Nothing, and why
        let needing = search("-has:played");
        assert_eq!(needing.hits, []);
        assert!(needing.plays_error.is_some());
        // A search that doesn't need them lists its demos, and says why they show no plays
        let other = search("");
        assert_eq!(names(&other), ["a", "b"]);
        assert!(other.plays_error.is_some());
    }

    #[test]
    fn test_the_library_through_the_backend() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("demos");
        fs::create_dir(&folder).unwrap();
        let header = test_demo_header();
        for name in ["a.dem", "b.dem"] {
            fs::write(folder.join(name), &header).unwrap();
            make_old(&folder.join(name));
        }
        let backend = Backend::start_with_library(
            &dir.path().join("cache"),
            &dir.path().join("library.db"),
            &dir.path().join("plays.db"),
            |_progress| {},
        )
        .unwrap();
        let folder_path = folder.to_str().unwrap().to_owned();
        let folders = vec![Folder {
            path: folder_path.clone(),
            label: "Demos".into(),
        }];

        let runtime = runtime();
        // Asked for together, and made as one or two
        let backend = std::sync::Arc::new(backend);
        let scans: Vec<_> = (0..2)
            .map(|_| {
                let backend = std::sync::Arc::clone(&backend);
                let folders = vec![folder_path.clone()];
                runtime.spawn(async move { backend.scan(folders).await })
            })
            .collect();
        for scan in scans {
            runtime.block_on(scan).unwrap().unwrap();
        }
        let result = runtime
            .block_on(backend.search(Query::parse("name:b"), folders, SortKey::Name, false))
            .unwrap();
        let names: Vec<_> = result
            .hits
            .iter()
            .map(|hit| hit.demo.name.as_str())
            .collect();
        assert_eq!(names, ["b"]);

        // Without a library
        let plain = Backend::start(&dir.path().join("cache2"), |_progress| {}).unwrap();
        assert!(runtime.block_on(plain.scan(Vec::new())).is_err());
    }

    #[test]
    fn test_with_demo_cache() {
        let cache_dir = tempfile::tempdir().unwrap();
        let backend = Backend::start(cache_dir.path(), |_progress| {}).unwrap();

        let tags = runtime()
            .block_on(backend.with_demo_cache(|demo_cache| Ok(demo_cache.get_known_tags())));

        assert_eq!(tags.unwrap(), Vec::<String>::new());
    }
}
