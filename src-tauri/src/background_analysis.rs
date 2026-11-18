//! Parsing the demos of the folders the user opens ahead of time, so that their details open at
//! once
//!
//! The demo list passes every demo of a folder it lists to [`BackgroundAnalysis::enqueue`]. A few
//! worker threads at a lowered priority then load each one through [`GameSummaries`], which skips
//! demos already in the cache and demos the details view is loading itself.
//!
//! The frontend turns analysis on and off (a setting the backend can't read), and pauses it while
//! TF2 is connected over RCON. Both take effect within a packet of the parses in progress: an
//! abandoned demo caches nothing and goes back into the queue.

use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::ErrorKind,
    num::NonZero,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

use crate::{
    demo::{Demo, Error},
    game_summaries::{Claim, GameSummaries},
    thread_priority,
};

/// How long after its last change a demo is left alone. TF2 may still be recording it, and writes
/// the header last.
const MIN_AGE: Duration = Duration::from_mins(1);

/// How often progress is reported at most
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// How long a demo that the details view took over waits before a worker looks at it again. By
/// then it's in the cache, or still claimed by the details view, and either way counts as done.
const TAKEN_OVER_RETRY: Duration = Duration::from_secs(1);

/// What the demo list's bottom bar shows
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Progress {
    /// Demos queued or being analysed. Demos found in the cache count as done once checked, and
    /// demos waiting until they're [`MIN_AGE`] old don't count, so that a demo being recorded
    /// doesn't keep the count above 0.
    pub left: usize,
    /// Whether analysis is paused while TF2 is running
    pub paused: bool,
}

pub struct BackgroundAnalysis {
    shared: Arc<Shared>,
}

struct Shared {
    summaries: Arc<GameSummaries>,

    /// Held only to change the queue or the flags: never across a parse, file I/O, or another
    /// lock. `enqueue` runs under the demo list's lock, so holding this one longer would hold up
    /// every list and tag command.
    state: Mutex<State>,

    /// Notified whenever a worker might be able to start: a demo was queued, or analysis was
    /// enabled or resumed. Every condition a worker waits for is in `state`, behind the same lock,
    /// so no wakeup is lost.
    wake: Condvar,

    /// Notified whenever the [`Progress`] may have changed
    progress_changed: Condvar,

    /// Whether analysis is enabled and not paused, mirrored from `state` for the check after each
    /// packet of a parse. Written only while holding the `state` lock.
    running: AtomicBool,
}

#[derive(Default)]
struct State {
    enabled: bool,
    paused: bool,

    /// Every demo queued this session. A demo that failed to parse stays here and isn't queued
    /// again, so a corrupt demo isn't retried on every listing.
    seen: HashSet<PathBuf>,

    /// The demos left to analyse, by folder, the folder listed last first. A folder stays when it
    /// has no demos left, which keeps its place for demos put back into it.
    folders: VecDeque<Folder>,

    /// Demos taken by workers that haven't finished with them
    in_progress: usize,

    /// Changes whenever the progress may have. The reporter compares this rather than the
    /// progress itself, since a change and its reversal while it sleeps can leave the progress
    /// equal to what it reported, but not to what the frontend saw since.
    revision: u64,
}

struct Folder {
    path: PathBuf,
    /// Oldest first, since the newest demo is taken first
    demos: Vec<Queued>,
}

struct Queued {
    path: PathBuf,
    modified: SystemTime,
    /// Before this, the demo was modified less than [`MIN_AGE`] ago
    not_before: Option<Instant>,
}

/// What a worker should do next
#[derive(Debug, PartialEq)]
enum Next {
    Analyse(PathBuf),
    /// Wait until then, when a demo that's too new now becomes old enough
    WaitUntil(Instant),
    /// Wait until something is queued
    WaitForDemos,
}

/// How analysing a demo ended
#[derive(Debug, PartialEq)]
enum Analysed {
    /// Parsed, or skipped because it's in the cache, the details view is loading it, or it's gone
    Done,
    /// It can't be parsed. It isn't tried again this session.
    Failed,
    /// Analysis was turned off or paused during the parse
    Abandoned,
    /// The details view wanted the demo, and parses it itself
    TakenOver,
    /// Modified too recently. It's tried again then.
    TooNew(Instant),
}

impl BackgroundAnalysis {
    /// Starts the workers. They wait until [`Self::set_enabled`] turns analysis on, so that it
    /// never runs for a user who turned it off, even before the frontend has said so.
    ///
    /// `on_progress` is called on a thread of its own whenever the progress changes, at most every
    /// [`PROGRESS_INTERVAL`]. The last state is always reported.
    pub fn start(
        summaries: Arc<GameSummaries>,
        on_progress: impl Fn(Progress) + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            summaries,
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            progress_changed: Condvar::new(),
            running: AtomicBool::new(false),
        });

        for worker in 0..worker_count() {
            let shared = Arc::clone(&shared);

            thread::Builder::new()
                .name(format!("background-analysis-{worker}"))
                .spawn(move || shared.work())?;
        }

        let reporter = Arc::clone(&shared);
        thread::Builder::new()
            .name("background-analysis-progress".into())
            .spawn(move || reporter.report_progress(on_progress))?;

        Ok(Self { shared })
    }

    pub fn progress(&self) -> Progress {
        self.shared.state().progress(Instant::now())
    }

    /// Queues the demos of the folder at `dir_path` that weren't queued before this session, and
    /// makes the folder the first to be analysed
    ///
    /// The demo list calls this for every listing, including each change of sort or filter, so
    /// it does one set lookup for each demo already seen.
    pub fn enqueue(&self, dir_path: &Path, demos: &[Arc<Demo>]) {
        let demos = demos.iter().map(|demo| {
            (
                Path::new(&demo.path),
                // `Demo::birthtime` is, despite its name, the file's mtime in seconds
                UNIX_EPOCH + Duration::from_secs(demo.birthtime),
            )
        });

        let mut state = self.shared.state();
        let added = state.enqueue(dir_path, demos, SystemTime::now(), Instant::now());
        if added {
            state.revision += 1;
        }
        drop(state);

        if added {
            self.shared.wake.notify_all();
            self.shared.progress_changed.notify_all();
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.shared.update(|state| state.enabled = enabled);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.update(|state| state.paused = paused);
    }

    /// Lets the demo at `path` be queued again, for when it was renamed or deleted. A demo that
    /// later appears under the same path is then analysed.
    pub fn forget(&self, path: &Path) {
        self.shared.state().seen.remove(path);
    }
}

/// One worker on machines with up to 4 hardware threads, so that background analysis takes at
/// most a single parse from them, and two on 8 or more
fn worker_count() -> usize {
    (thread::available_parallelism().map_or(1, NonZero::get) / 4).clamp(1, 2)
}

/// When a demo modified at `modified` is old enough to be analysed, if it isn't yet
fn not_before(modified: SystemTime, now: SystemTime, now_instant: Instant) -> Option<Instant> {
    // A modification time in the future comes from a skewed clock, not from TF2 writing the demo
    // now. Waiting for it to pass could take hours, so the demo is analysed at once.
    let Ok(age) = now.duration_since(modified) else {
        return None;
    };

    MIN_AGE
        .checked_sub(age)
        .filter(|remaining| !remaining.is_zero())
        .map(|remaining| now_instant + remaining)
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        // Every critical section leaves the state consistent, so a panic in one doesn't matter
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        state.revision += 1;
        self.running
            .store(state.enabled && !state.paused, Ordering::Relaxed);
        drop(state);

        self.wake.notify_all();
        self.progress_changed.notify_all();
    }

    fn work(&self) {
        thread_priority::lower_for_background_work();

        loop {
            let path = self.next_demo();

            // A panic would otherwise end the worker, for the rest of the session, and leave
            // `in_progress` counting the demo. Unwinding drops the claim, if there was one.
            let analysed = panic::catch_unwind(AssertUnwindSafe(|| self.analyse(&path)))
                .unwrap_or_else(|_panic| {
                    log::error!("Analysing {} panicked", path.display());
                    Analysed::Failed
                });

            log::trace!(target: "BACKGROUND", "{}: {analysed:?}", path.display());

            let mut state = self.state();
            state.in_progress -= 1;
            state.revision += 1;
            match analysed {
                Analysed::Done | Analysed::Failed => {}
                Analysed::Abandoned => state.put_back(path, None),
                // Put back for later, not to be taken next: the waiter claims the demo once the
                // worker's claim ends, but the worker could claim it again first
                Analysed::TakenOver => {
                    state.put_back(path, Some(Instant::now() + TAKEN_OVER_RETRY));
                }
                Analysed::TooNew(not_before) => state.put_back(path, Some(not_before)),
            }
            drop(state);

            self.progress_changed.notify_all();
        }
    }

    fn report_progress(&self, on_progress: impl Fn(Progress)) {
        // Nothing is queued at the start, so there's nothing to report until something changes
        let mut reported = 0;

        loop {
            let state = self
                .progress_changed
                .wait_while(self.state(), |state| state.revision == reported)
                .unwrap_or_else(PoisonError::into_inner);
            reported = state.revision;
            let progress = state.progress(Instant::now());
            drop(state);

            on_progress(progress);

            // Changes in the meantime are reported after this, so the last state always is
            thread::sleep(PROGRESS_INTERVAL);
        }
    }

    /// Waits until analysis runs and a demo is ready, and takes it from the queue
    fn next_demo(&self) -> PathBuf {
        let mut state = self.state();

        loop {
            let next = if state.enabled && !state.paused {
                state.next(Instant::now())
            } else {
                Next::WaitForDemos
            };

            state = match next {
                Next::Analyse(path) => {
                    state.in_progress += 1;
                    // A demo that was too new until now starts counting
                    state.revision += 1;
                    drop(state);
                    self.progress_changed.notify_all();

                    return path;
                }
                Next::WaitUntil(when) => {
                    let timeout = when.saturating_duration_since(Instant::now());

                    self.wake
                        .wait_timeout(state, timeout)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                Next::WaitForDemos => self
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    fn analyse(&self, path: &Path) -> Analysed {
        // The file's own mtime, rather than the demo list's: `DemoMetadataCache` never re-reads a
        // demo it holds, so its value can be out of date
        let modified = match fs::metadata(path).and_then(|metadata| metadata.modified()) {
            Ok(modified) => modified,
            // Deleted or renamed since it was queued
            Err(error) if error.kind() == ErrorKind::NotFound => return Analysed::Done,
            Err(error) => {
                log::warn!("Could not read {}: {error}", path.display());
                return Analysed::Failed;
            }
        };

        if let Some(not_before) = not_before(modified, SystemTime::now(), Instant::now()) {
            return Analysed::TooNew(not_before);
        }

        if self.summaries.cache().is_fresh(path) {
            return Analysed::Done;
        }

        let owner = match self.summaries.claim(path) {
            Claim::Owner(owner) => owner,
            // The details view is loading it
            Claim::Wait(_) => return Analysed::Done,
        };

        // Stops when analysis is turned off or paused, or when the details view, waiting for the
        // demo, wants to parse it at its own priority
        let wanted = owner.wanted();
        let cancelled = || !self.running.load(Ordering::Relaxed) || wanted.load(Ordering::Relaxed);

        // The owner reads the cache again before parsing, since another parse may have finished
        // since `is_fresh`. The claim ends when it returns, before the demo goes back into the
        // queue. In the other order, another worker could take it, find it claimed, and skip it
        // as done.
        match owner.load_or_parse(&cancelled) {
            Ok(_summary) => Analysed::Done,
            Err(Error::Cancelled) if wanted.load(Ordering::Relaxed) => Analysed::TakenOver,
            Err(Error::Cancelled) => Analysed::Abandoned,
            Err(error) => {
                log::warn!("Could not analyse {}: {error}", path.display());
                Analysed::Failed
            }
        }
    }
}

impl State {
    /// Queues the demos that weren't queued before, and moves the folder to the front. Returns
    /// whether any demo was queued.
    fn enqueue<'a>(
        &mut self,
        dir_path: &Path,
        demos: impl Iterator<Item = (&'a Path, SystemTime)>,
        now: SystemTime,
        now_instant: Instant,
    ) -> bool {
        let mut folder = self
            .folders
            .iter()
            .position(|folder| folder.path == dir_path)
            .and_then(|index| self.folders.remove(index))
            .unwrap_or_else(|| Folder {
                path: dir_path.to_owned(),
                demos: Vec::new(),
            });

        let mut added = false;

        for (path, modified) in demos {
            if self.seen.contains(path) {
                continue;
            }

            self.seen.insert(path.to_owned());
            folder.demos.push(Queued {
                path: path.to_owned(),
                modified,
                not_before: not_before(modified, now, now_instant),
            });
            added = true;
        }

        if added {
            folder.demos.sort_by_key(|demo| demo.modified);
        }

        self.folders.push_front(folder);

        added
    }

    /// Takes the newest demo of the first folder that has one ready
    fn next(&mut self, now: Instant) -> Next {
        for folder in &mut self.folders {
            let ready = folder
                .demos
                .iter()
                .rposition(|demo| demo.not_before.is_none_or(|not_before| not_before <= now));

            if let Some(index) = ready {
                return Next::Analyse(folder.demos.remove(index).path);
            }
        }

        // Every demo left is too new
        self.folders
            .iter()
            .flat_map(|folder| &folder.demos)
            .filter_map(|demo| demo.not_before)
            .min()
            .map_or(Next::WaitForDemos, Next::WaitUntil)
    }

    /// Puts a demo back into its folder, to be taken next once `not_before` has passed
    fn put_back(&mut self, path: PathBuf, not_before: Option<Instant>) {
        let parent = path.parent().unwrap_or(Path::new(""));

        let index =
            if let Some(index) = self.folders.iter().position(|folder| folder.path == parent) {
                index
            } else {
                self.folders.push_back(Folder {
                    path: parent.to_owned(),
                    demos: Vec::new(),
                });
                self.folders.len() - 1
            };

        self.folders[index].demos.push(Queued {
            path,
            // Only its place among the demos queued with it matters, which `push` gives it
            modified: SystemTime::now(),
            not_before,
        });
    }

    /// The number of demos queued
    #[cfg(test)]
    fn queued(&self) -> usize {
        self.folders.iter().map(|folder| folder.demos.len()).sum()
    }

    fn progress(&self, now: Instant) -> Progress {
        let ready = self
            .folders
            .iter()
            .flat_map(|folder| &folder.demos)
            .filter(|demo| demo.not_before.is_none_or(|not_before| not_before <= now))
            .count();

        Progress {
            left: ready + self.in_progress,
            paused: self.paused,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Arc,
        thread,
        time::{Duration, Instant, SystemTime},
    };

    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use super::{Analysed, BackgroundAnalysis, Next, Progress, State};
    use crate::{
        demo::{Error, FileStamp, analyser::GameSummary, read_demo_details},
        game_summaries::{Claim, GameSummaries},
        parsed_demo_cache::ParsedDemoCache,
    };

    const OLD: Duration = Duration::from_hours(1);

    fn enqueue(state: &mut State, dir: &str, demos: &[(&str, Duration)], now: SystemTime) -> bool {
        let demos: Vec<_> = demos
            .iter()
            .map(|(name, age)| (Path::new(dir).join(name), now - *age))
            .collect();

        state.enqueue(
            Path::new(dir),
            demos
                .iter()
                .map(|(path, modified)| (path.as_path(), *modified)),
            now,
            Instant::now(),
        )
    }

    /// Takes every ready demo, by file name
    fn drain(state: &mut State) -> Vec<String> {
        let mut names = Vec::new();

        while let Next::Analyse(path) = state.next(Instant::now()) {
            names.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }

        names
    }

    #[test]
    fn test_a_demo_is_queued_once() {
        let mut state = State::default();
        let now = SystemTime::now();

        assert!(enqueue(&mut state, "/a", &[("1.dem", OLD)], now));
        assert!(!enqueue(&mut state, "/a", &[("1.dem", OLD)], now));
        assert_eq!(state.queued(), 1);

        assert_eq!(drain(&mut state), ["1.dem"]);
        assert!(!enqueue(&mut state, "/a", &[("1.dem", OLD)], now));
        assert_eq!(state.queued(), 0);
    }

    #[test]
    fn test_folder_listed_last_goes_first_newest_demo_first() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(
            &mut state,
            "/a",
            &[("a2.dem", OLD * 2), ("a1.dem", OLD), ("a3.dem", OLD * 3)],
            now,
        );
        enqueue(
            &mut state,
            "/b",
            &[("b1.dem", OLD), ("b2.dem", OLD * 2)],
            now,
        );
        // Going back to a folder listed earlier puts it first again
        enqueue(&mut state, "/a", &[("a1.dem", OLD)], now);

        assert_eq!(
            drain(&mut state),
            ["a1.dem", "a2.dem", "a3.dem", "b1.dem", "b2.dem"]
        );
    }

    #[test]
    fn test_a_new_demo_waits_until_it_is_old_enough() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(
            &mut state,
            "/a",
            &[("new.dem", Duration::from_secs(10)), ("old.dem", OLD)],
            now,
        );

        assert_eq!(drain(&mut state), ["old.dem"]);

        let Next::WaitUntil(when) = state.next(Instant::now()) else {
            panic!("expected to wait for the new demo");
        };
        assert!(when > Instant::now() + Duration::from_secs(45));

        // Without another listing, the demo is ready once its minute has passed
        assert_eq!(state.next(when), Next::Analyse(PathBuf::from("/a/new.dem")));
    }

    #[test]
    fn test_a_demo_put_back_is_taken_next() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(&mut state, "/a", &[("1.dem", OLD), ("2.dem", OLD * 2)], now);
        let Next::Analyse(first) = state.next(Instant::now()) else {
            panic!("expected a demo");
        };

        state.put_back(first.clone(), None);

        assert_eq!(state.next(Instant::now()), Next::Analyse(first));
    }

    struct Fixture {
        summaries: Arc<GameSummaries>,
        _cache_dir: tempfile::TempDir,
        demo_dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let cache_dir = tempfile::tempdir().unwrap();

            Self {
                summaries: Arc::new(GameSummaries::new(ParsedDemoCache::new(
                    cache_dir.path().to_owned(),
                ))),
                _cache_dir: cache_dir,
                demo_dir: tempfile::tempdir().unwrap(),
            }
        }

        fn analysis(&self) -> BackgroundAnalysis {
            BackgroundAnalysis::start(Arc::clone(&self.summaries), |_| {}).unwrap()
        }

        /// A file an hour old that isn't a demo, with an empty summary in the cache
        fn cached(&self, name: &str) -> PathBuf {
            let path = self.not_a_demo(name);
            let stamp = FileStamp::of(&fs::metadata(&path).unwrap());

            self.summaries
                .cache()
                .insert(&path, stamp, &GameSummary::default())
                .unwrap();

            path
        }

        /// A copy of the test demo, an hour old
        fn demo(&self, name: &str) -> PathBuf {
            let path = self.demo_dir.path().join(name);
            fs::copy("src/tests/data/demos/test_demo.dem", &path).unwrap();
            make_old(&path);
            path
        }

        /// A file an hour old that isn't a demo, so parsing it fails
        fn not_a_demo(&self, name: &str) -> PathBuf {
            let path = self.demo_dir.path().join(name);
            fs::write(&path, "not a demo").unwrap();
            make_old(&path);
            path
        }

        fn enqueue(&self, analysis: &BackgroundAnalysis, paths: &[&Path]) {
            let demos: Vec<_> = paths
                .iter()
                .map(|path| (*path, SystemTime::now() - OLD))
                .collect();

            let mut state = analysis.shared.state();
            state.enqueue(
                self.demo_dir.path(),
                demos.into_iter(),
                SystemTime::now(),
                Instant::now(),
            );
            state.revision += 1;
            drop(state);
            analysis.shared.wake.notify_all();
            analysis.shared.progress_changed.notify_all();
        }
    }

    fn make_old(path: &Path) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - OLD)
            .unwrap();
    }

    /// Waits up to 30 s for `condition`
    fn eventually(condition: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(30);

        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }

        false
    }

    #[test]
    fn test_nothing_runs_until_enabled() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        // Cached, so that the test doesn't wait for a parse at the workers' lowered priority
        let demo = fixture.cached("a.dem");

        fixture.enqueue(&analysis, &[&demo]);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(analysis.shared.state().queued(), 1);

        analysis.set_enabled(true);
        assert!(eventually(|| analysis.progress().left == 0));
        assert_eq!(analysis.shared.state().queued(), 0);
    }

    #[test]
    fn test_a_demo_that_disappeared_is_skipped() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        let missing = fixture.demo_dir.path().join("missing.dem");
        assert_eq!(analysis.shared.analyse(&missing), Analysed::Done);
    }

    #[test]
    fn test_a_demo_in_the_cache_is_not_parsed() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        // Not a demo, so only the cache can make it count as done
        let path = fixture.cached("cached.dem");

        assert_eq!(analysis.shared.analyse(&path), Analysed::Done);
    }

    #[test]
    fn test_a_new_demo_is_left_for_later() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        let path = fixture.demo_dir.path().join("recording.dem");
        fs::write(&path, "still recording").unwrap();

        assert!(matches!(
            analysis.shared.analyse(&path),
            Analysed::TooNew(_)
        ));
    }

    #[test]
    fn test_pausing_abandons_the_parse() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        let demo = fixture.demo("a.dem");

        analysis.set_paused(true);
        assert_eq!(analysis.shared.analyse(&demo), Analysed::Abandoned);

        // Nothing was cached, and the claim ended
        assert!(!fixture.summaries.cache().is_fresh(&demo));
        assert!(matches!(fixture.summaries.claim(&demo), Claim::Owner(_)));
    }

    /// A parse stops at the first check that says so, before reading the rest of the demo
    #[test]
    fn test_a_cancelled_parse_stops_at_the_first_check() {
        let checks = AtomicUsize::new(0);

        let result = read_demo_details(Path::new("src/tests/data/demos/test_demo.dem"), &|| {
            checks.fetch_add(1, Ordering::Relaxed);
            true
        });

        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(checks.load(Ordering::Relaxed), 1);
    }

    /// A worker gives up a demo that the details view has waited for, and leaves it for a while
    /// rather than claiming it again before the details view does
    #[test]
    fn test_a_worker_gives_up_a_demo_the_details_view_wants() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        analysis.set_enabled(true);
        let demo = fixture.demo("a.dem");

        let worker = {
            let shared = Arc::clone(&analysis.shared);
            let demo = demo.clone();
            thread::spawn(move || shared.analyse(&demo))
        };

        let waiter = loop {
            if let Claim::Wait(waiter) = fixture.summaries.claim(&demo) {
                break waiter;
            }
            thread::yield_now();
        };
        waiter.take_over();

        assert_eq!(worker.join().unwrap(), Analysed::TakenOver);
        assert!(matches!(fixture.summaries.claim(&demo), Claim::Owner(_)));
    }

    #[test]
    fn test_a_demo_from_the_future_is_analysed_now() {
        let now = SystemTime::now();

        assert_eq!(super::not_before(now + OLD, now, Instant::now()), None);
        assert!(super::not_before(now - Duration::from_secs(1), now, Instant::now()).is_some());
    }

    #[test]
    fn test_demos_too_new_to_analyse_are_not_counted() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(
            &mut state,
            "/a",
            &[("new.dem", Duration::from_secs(10)), ("old.dem", OLD)],
            now,
        );

        assert_eq!(state.progress(Instant::now()).left, 1);
        assert_eq!(state.progress(Instant::now() + OLD).left, 2);
    }

    #[test]
    fn test_a_forgotten_demo_is_queued_again() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        let demo = fixture.cached("a.dem");

        fixture.enqueue(&analysis, &[&demo]);
        analysis.shared.state().folders.clear();
        fixture.enqueue(&analysis, &[&demo]);
        assert_eq!(analysis.shared.state().queued(), 0);

        analysis.forget(&demo);
        fixture.enqueue(&analysis, &[&demo]);
        assert_eq!(analysis.shared.state().queued(), 1);
    }

    #[test]
    fn test_a_demo_that_fails_to_parse_is_not_retried() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        let path = fixture.not_a_demo("broken.dem");

        analysis.set_enabled(true);
        fixture.enqueue(&analysis, &[&path]);

        assert!(eventually(|| analysis.shared.state().queued() == 0));
        fixture.enqueue(&analysis, &[&path]);
        assert_eq!(analysis.shared.state().queued(), 0);
    }

    #[test]
    fn test_progress() {
        let fixture = Fixture::new();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let analysis = {
            let reports = Arc::clone(&reports);
            BackgroundAnalysis::start(Arc::clone(&fixture.summaries), move |progress| {
                reports.lock().unwrap().push(progress);
            })
            .unwrap()
        };
        let last_report = || reports.lock().unwrap().last().copied();

        let first = fixture.cached("first.dem");
        let second = fixture.cached("second.dem");
        fixture.enqueue(&analysis, &[&first, &second]);

        let queued = Progress {
            left: 2,
            paused: false,
        };
        assert_eq!(analysis.progress(), queued);
        assert!(eventually(|| last_report() == Some(queued)));

        // Demos in the cache count as done once checked, and the last state is reported
        analysis.set_enabled(true);
        assert!(eventually(|| last_report() == Some(Progress::default())));
        assert_eq!(analysis.progress(), Progress::default());

        analysis.set_paused(true);
        let paused = Progress {
            left: 0,
            paused: true,
        };
        assert!(eventually(|| last_report() == Some(paused)));
        assert_eq!(analysis.progress(), paused);

        // A change and its reversal while the reporter sleeps are still reported, since a view
        // may have fetched the status in between
        let reports_before = reports.lock().unwrap().len();
        analysis.set_paused(false);
        analysis.set_paused(true);
        assert!(eventually(|| reports.lock().unwrap().len() > reports_before));
        assert_eq!(last_report(), Some(paused));
    }
}
