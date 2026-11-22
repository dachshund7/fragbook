//! Parsing demos ahead of time, so that their details open at once, and so that the library knows
//! their players for searches
//!
//! Each scan passes the library's demos that need analyzing to [`BackgroundAnalysis::enqueue`]. A
//! few worker threads at a lowered priority then load each one through [`GameSummaries`], which
//! skips demos already in the cache and demos the details view is loading itself, and give the
//! library what the parse found.
//!
//! The app turns analysis on and off, following the setting, and pauses it while TF2 is
//! connected over RCON. Both take effect within a packet of the parses in progress: an abandoned
//! demo caches nothing and goes back into the queue.

use std::{
    collections::HashSet,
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
    time::{Duration, Instant, SystemTime},
};

use crate::{
    demo::{Error, FileStamp},
    game_summaries::{Claim, GameSummaries, Owner},
    library::Library,
    parsed_demo_cache::ParsedDemoCache,
    thread_priority,
};

/// How long after its last change a demo is left alone. TF2 may still be recording it, and writes
/// the header last.
const MIN_AGE: Duration = Duration::from_mins(1);

/// How often progress is reported at most
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// What the library's bottom bar shows
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    /// Demos queued or being analyzed. Demos found in the cache count as done once checked, and
    /// demos waiting until they're [`MIN_AGE`] old don't count, so that a demo being recorded
    /// doesn't keep the count above 0.
    pub left: usize,
}

pub struct BackgroundAnalysis {
    shared: Arc<Shared>,
}

struct Shared {
    summaries: Arc<GameSummaries>,

    /// The library, which gets what each parse found
    library: Arc<Library>,

    /// Held only to change the queue or the flags: never across a parse, file I/O, or another
    /// lock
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
    /// Set when the [`BackgroundAnalysis`] is dropped: the workers and the reporter end, and a
    /// parse in progress is abandoned
    shutdown: bool,

    /// The demos left to analyze, oldest first, since the newest is taken first
    queue: Vec<Queued>,

    /// Demos taken by workers that haven't finished with them
    in_progress: usize,

    /// The demos taken by workers, so that a scan doesn't queue them again meanwhile
    taken: HashSet<PathBuf>,

    /// Changes whenever the progress may have. The reporter compares this rather than the
    /// progress itself, since a change and its reversal while it sleeps can leave the progress
    /// equal to what it reported, but not to what the UI saw since.
    revision: u64,
}

struct Queued {
    path: PathBuf,
    modified: SystemTime,
    /// Before this, the demo was modified less than [`MIN_AGE`] ago
    not_before: Option<Instant>,
}

impl Queued {
    /// Whether the demo is old enough at `now`
    fn is_ready(&self, now: Instant) -> bool {
        self.not_before.is_none_or(|not_before| not_before <= now)
    }
}

/// What a worker should do next
#[derive(Debug, PartialEq)]
enum Next {
    Analyze(PathBuf),
    /// Wait until then, when a demo that's too new now becomes old enough
    WaitUntil(Instant),
    /// Wait until something is queued
    WaitForDemos,
}

/// How analyzing a demo ended
#[derive(Clone, Copy, Debug, PartialEq)]
enum Analyzed {
    /// Parsed, or skipped because it's in the cache or the details view is loading it
    Done,
    /// Deleted or renamed since it was queued. The next scan queues what's at its path then.
    Gone,
    /// It can't be parsed. The library remembers that, for that file and version, if the demo
    /// itself is what's wrong.
    Failed,
    /// Analysis was turned off or paused during the parse
    Abandoned,
    /// The details view wanted the demo, and parses it itself, to the end. Done as far as the
    /// queue is concerned.
    TakenOver,
    /// Modified too recently. It's tried again then.
    TooNew(Instant),
}

/// Ends the workers and the reporter, without waiting for them: a worker ends once the parse it
/// runs gets to its next check, which abandons it. They let go of the [`GameSummaries`] and the
/// library then.
impl Drop for BackgroundAnalysis {
    fn drop(&mut self) {
        self.shared.update(|state| state.shutdown = true);
        self.shared.progress_changed.notify_all();
    }
}

impl BackgroundAnalysis {
    /// Starts the workers. They wait until [`Self::set_enabled`] turns analysis on, so that it
    /// never runs for a user who turned it off, even before the app has read the setting.
    ///
    /// `on_progress` is called on a thread of its own whenever the progress changes, at most every
    /// [`PROGRESS_INTERVAL`]. The last state is always reported.
    pub fn start(
        summaries: Arc<GameSummaries>,
        library: Arc<Library>,
        on_progress: impl Fn(Progress) + Send + 'static,
    ) -> std::io::Result<Self> {
        // Made first, so that a thread that can't be spawned drops it, which ends those that were
        let analysis = Self {
            shared: Arc::new(Shared {
                summaries,
                library,
                state: Mutex::new(State::default()),
                wake: Condvar::new(),
                progress_changed: Condvar::new(),
                running: AtomicBool::new(false),
            }),
        };

        for worker in 0..worker_count() {
            let shared = Arc::clone(&analysis.shared);

            thread_priority::spawn_background(
                format!("background-analysis-{worker}"),
                move || {
                    shared.work();
                },
            )?;
        }

        let reporter = Arc::clone(&analysis.shared);
        thread::Builder::new()
            .name("background-analysis-progress".into())
            .spawn(move || reporter.report_progress(on_progress))?;

        Ok(analysis)
    }

    /// Queues the library's demos, given newest first with their mtimes, that aren't queued or
    /// being analyzed. A demo is queued again however often it was before: the library asks only
    /// for the demos whose analysis it still lacks, which may be because a parse finished before
    /// the scan had the demo as it is now.
    pub fn enqueue(&self, demos: Vec<(PathBuf, SystemTime)>) {
        self.shared
            .enqueue_with(|state, now, instant| state.enqueue(demos, now, instant));
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.shared.update(|state| state.enabled = enabled);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.update(|state| state.paused = paused);
    }

    /// Drops the library's demos of `folder` from the queue, as the user removed it
    pub fn forget_folder(&self, folder: &Path) {
        let mut state = self.shared.state();
        let before = state.queue.len();
        state
            .queue
            .retain(|demo| demo.path.parent() != Some(folder));
        if state.queue.len() != before {
            state.revision += 1;
            drop(state);
            self.shared.progress_changed.notify_all();
        }
    }
}

/// One worker on machines with up to 4 hardware threads, so that background analysis takes at
/// most a single parse from them, and two on 8 or more
fn worker_count() -> usize {
    (thread::available_parallelism().map_or(1, NonZero::get) / 4).clamp(1, 2)
}

/// When a demo modified at `modified` is old enough to be analyzed, if it isn't yet
fn not_before(modified: SystemTime, now: SystemTime, now_instant: Instant) -> Option<Instant> {
    // A modification time in the future comes from a skewed clock, not from TF2 writing the demo
    // now. Waiting for it to pass could take hours, so the demo is analyzed at once.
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

    /// Queues demos through `enqueue`, which says whether it added any, at the current time
    fn enqueue_with(&self, enqueue: impl FnOnce(&mut State, SystemTime, Instant) -> bool) {
        let mut state = self.state();
        let added = enqueue(&mut state, SystemTime::now(), Instant::now());
        if added {
            state.revision += 1;
        }
        drop(state);

        if added {
            self.wake.notify_all();
            self.progress_changed.notify_all();
        }
    }

    /// Changes the flags. The progress doesn't depend on them: a parse they stop changes it once
    /// the worker has given the demo up.
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        self.running.store(state.running(), Ordering::Relaxed);
        drop(state);

        self.wake.notify_all();
    }

    fn work(&self) {
        while let Some(path) = self.next_demo() {
            // A panic would otherwise end the worker, for the rest of the session, and leave
            // `in_progress` counting the demo. Unwinding drops the claim, if there was one.
            let analyzed = panic::catch_unwind(AssertUnwindSafe(|| self.analyze(&path)))
                .unwrap_or_else(|_panic| {
                    log::error!("Analyzing {} panicked", path.display());
                    Analyzed::Failed
                });

            log::trace!(target: "BACKGROUND", "{}: {analyzed:?}", path.display());

            self.state().finish(path, analyzed);
            self.progress_changed.notify_all();
        }
    }

    fn report_progress(&self, on_progress: impl Fn(Progress)) {
        // Nothing is queued at the start, so there's nothing to report until something changes
        let mut reported = 0;

        loop {
            let state = self
                .progress_changed
                .wait_while(self.state(), |state| {
                    state.revision == reported && !state.shutdown
                })
                .unwrap_or_else(PoisonError::into_inner);
            if state.shutdown {
                return;
            }
            reported = state.revision;
            let progress = state.progress(Instant::now());
            drop(state);

            on_progress(progress);

            // Changes in the meantime are reported after this, so the last state always is
            thread::sleep(PROGRESS_INTERVAL);
        }
    }

    /// Waits until analysis runs and a demo is ready, and takes it from the queue. `None` once
    /// the analysis is dropped.
    fn next_demo(&self) -> Option<PathBuf> {
        let mut state = self.state();

        loop {
            if state.shutdown {
                return None;
            }
            let next = if state.running() {
                state.next(Instant::now())
            } else {
                Next::WaitForDemos
            };

            state = match next {
                Next::Analyze(path) => {
                    state.in_progress += 1;
                    // A demo that was too new until now starts counting
                    state.revision += 1;
                    drop(state);
                    self.progress_changed.notify_all();

                    return Some(path);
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

    fn analyze(&self, path: &Path) -> Analyzed {
        // The file's own mtime, rather than the library's, which is as old as the scan that queued
        // the demo
        let stamp = match fs::metadata(path) {
            Ok(metadata) => FileStamp::of(&metadata),
            Err(error) if error.kind() == ErrorKind::NotFound => return Analyzed::Gone,
            Err(error) => {
                log::warn!("Could not read {}: {error}", path.display());
                return Analyzed::Failed;
            }
        };

        if let Some(not_before) = not_before(stamp.modified_time, SystemTime::now(), Instant::now())
        {
            return Analyzed::TooNew(not_before);
        }

        let version = ParsedDemoCache::version();
        if self.library.is_analyzed(path, stamp, &version) && self.summaries.cache().is_fresh(path)
        {
            return Analyzed::Done;
        }

        match self.summaries.claim(path) {
            Claim::Owner(owner) => self.analyze_claimed(path, owner, stamp, version),
            // The details view is loading it, and gives the library what it finds
            Claim::Wait(_) => Analyzed::Done,
        }
    }

    /// Loads the demo at `path`, which `owner` claims, and was at `stamp` when the worker took
    /// it. A fresh cache entry is read rather than parsed again, which gives the library the
    /// players of a demo parsed before it had them.
    fn analyze_claimed(
        &self,
        path: &Path,
        owner: Owner,
        stamp: FileStamp,
        version: String,
    ) -> Analyzed {
        // Stops when analysis is turned off or paused, or when the details view, waiting for the
        // demo, wants to parse it at its own priority
        let wanted = owner.wanted();
        let canceled = || !self.running.load(Ordering::Relaxed) || wanted.load(Ordering::Relaxed);

        // The owner reads the cache again before parsing, since another parse may have finished
        // since `is_fresh`. The claim ends when it returns, before the demo goes back into the
        // queue. In the other order, another worker could take it, find it claimed, and skip it
        // as done.
        // A panic in the parser is a failed parse, which the library remembers, so that the next
        // scan doesn't queue the demo again. Unwinding drops the claim.
        let loaded = panic::catch_unwind(AssertUnwindSafe(|| owner.load_or_parse(&canceled)));
        let Ok(loaded) = loaded else {
            log::error!("Analyzing {} panicked", path.display());
            let _ = self.library.set_failed(path, stamp, version).recv();
            return Analyzed::Failed;
        };
        match loaded {
            Ok((summary, parsed_stamp)) => {
                // Written before the worker finishes, so that the search that the progress
                // reaching 0 makes again finds it
                let _ = self
                    .library
                    .set_parsed(path, parsed_stamp, summary, version)
                    .recv();
                Analyzed::Done
            }
            Err(Error::Canceled) if wanted.load(Ordering::Relaxed) => Analyzed::TakenOver,
            Err(Error::Canceled) => Analyzed::Abandoned,
            Err(error) => {
                log::warn!("Could not analyze {}: {error}", path.display());
                // Only what's wrong with the demo itself: a drive unplugged during the read, say,
                // isn't, and the demo is analyzed again at the next scan
                let in_the_demo = matches!(
                    error,
                    Error::DemoParsing(_) | Error::Bitbuffer(_) | Error::NotTf2
                );
                if in_the_demo {
                    let _ = self.library.set_failed(path, stamp, version).recv();
                }
                Analyzed::Failed
            }
        }
    }
}

impl State {
    /// Whether analysis is enabled and not paused
    fn running(&self) -> bool {
        self.enabled && !self.paused && !self.shutdown
    }

    /// Queues the demos that aren't queued or taken. Returns whether any was queued.
    fn enqueue(
        &mut self,
        demos: Vec<(PathBuf, SystemTime)>,
        now: SystemTime,
        now_instant: Instant,
    ) -> bool {
        let queued: HashSet<&Path> = self.queue.iter().map(|demo| demo.path.as_path()).collect();
        let new: Vec<Queued> = demos
            .into_iter()
            .filter(|(path, _)| !queued.contains(path.as_path()) && !self.taken.contains(path))
            .map(|(path, modified)| Queued {
                path,
                modified,
                not_before: not_before(modified, now, now_instant),
            })
            .collect();
        if new.is_empty() {
            return false;
        }
        self.queue.extend(new);
        self.queue.sort_by_key(|demo| demo.modified);
        true
    }

    /// Takes the newest demo that's ready
    fn next(&mut self, now: Instant) -> Next {
        if let Some(index) = self.queue.iter().rposition(|demo| demo.is_ready(now)) {
            let path = self.queue.remove(index).path;
            self.taken.insert(path.clone());
            return Next::Analyze(path);
        }

        // Every demo left is too new
        self.queue
            .iter()
            .filter_map(|demo| demo.not_before)
            .min()
            .map_or(Next::WaitForDemos, Next::WaitUntil)
    }

    /// Records that a worker finished with the demo at `path`, which it took from the queue
    fn finish(&mut self, path: PathBuf, analyzed: Analyzed) {
        self.in_progress -= 1;
        self.revision += 1;
        self.taken.remove(&path);

        match analyzed {
            // A demo the details view took over isn't put back: the worker could claim it again
            // before the details view does
            Analyzed::Done | Analyzed::Failed | Analyzed::TakenOver | Analyzed::Gone => {}
            Analyzed::Abandoned => self.put_back(path, None),
            Analyzed::TooNew(not_before) => self.put_back(path, Some(not_before)),
        }
    }

    /// Puts a demo back, to be taken next once `not_before` has passed
    fn put_back(&mut self, path: PathBuf, not_before: Option<Instant>) {
        self.queue.push(Queued {
            path,
            // Only its place among the demos queued with it matters, which `push` gives it
            modified: SystemTime::now(),
            not_before,
        });
    }

    fn progress(&self, now: Instant) -> Progress {
        let ready = self.queue.iter().filter(|demo| demo.is_ready(now)).count();

        Progress {
            left: ready + self.in_progress,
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

    use super::{Analyzed, BackgroundAnalysis, Next, Progress, State};
    use crate::{
        demo::{Error, FileStamp, read_demo_details},
        game_summaries::Claim,
        library::Library,
        parsed_demo_cache::ParsedDemoCache,
        tests::{DEMO_AGE as OLD, SummariesFixture as Fixture},
    };

    /// Queues the demos at `paths`, each modified that long ago
    fn enqueue(state: &mut State, demos: &[(&str, Duration)], now: SystemTime) -> bool {
        let demos = demos
            .iter()
            .map(|(path, age)| (PathBuf::from(path), now - *age))
            .collect();

        state.enqueue(demos, now, Instant::now())
    }

    /// Takes every ready demo, by file name
    fn drain(state: &mut State) -> Vec<String> {
        let mut names = Vec::new();

        while let Next::Analyze(path) = state.next(Instant::now()) {
            names.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }

        names
    }

    impl Fixture {
        fn analysis(&self) -> BackgroundAnalysis {
            self.analysis_reporting(|_| {})
        }

        /// The analysis, with a library of its own, that reports its progress to `on_progress`
        fn analysis_reporting(
            &self,
            on_progress: impl Fn(Progress) + Send + 'static,
        ) -> BackgroundAnalysis {
            let library = Library::open(
                &self.cache_dir.path().join("library.db"),
                self.cache_dir.path(),
            )
            .unwrap();

            BackgroundAnalysis::start(Arc::clone(&self.summaries), Arc::new(library), on_progress)
                .unwrap()
        }

        fn enqueue(analysis: &BackgroundAnalysis, paths: &[&Path]) {
            analysis.enqueue(
                paths
                    .iter()
                    .map(|path| (path.to_path_buf(), SystemTime::now() - OLD))
                    .collect(),
            );
        }
    }

    fn progress(analysis: &BackgroundAnalysis) -> Progress {
        analysis.shared.state().progress(Instant::now())
    }

    fn queued(analysis: &BackgroundAnalysis) -> usize {
        analysis.shared.state().queue.len()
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

    /// Dropping it ends its threads, which let go of what they shared, a parse in progress too
    #[test]
    fn test_dropping_it_ends_its_threads() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        analysis.set_enabled(true);
        let demo = fixture.demo("a.dem");
        Fixture::enqueue(&analysis, &[&demo]);
        // A worker has taken it, and parses it for a second or more
        assert!(eventually(|| analysis.shared.state().in_progress == 1));
        let shared = Arc::downgrade(&analysis.shared);

        drop(analysis);

        assert!(eventually(|| shared.strong_count() == 0));
        // Abandoned, so nothing was cached
        assert!(fixture.cache().get(&demo).unwrap().is_none());
    }

    #[test]
    fn test_a_removed_folder_leaves_the_queue() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        let now = SystemTime::now();
        analysis.enqueue(vec![
            (PathBuf::from("/a/1.dem"), now - OLD),
            (PathBuf::from("/b/2.dem"), now - OLD),
        ]);
        analysis.forget_folder(Path::new("/a"));
        assert_eq!(queued(&analysis), 1);
        assert_eq!(progress(&analysis).left, 1);
    }

    /// A demo is queued once while it's queued or taken, and again after: the library asks only
    /// for the demos whose analysis it lacks
    #[test]
    fn test_a_demo_queued_or_taken_isnt_queued_again() {
        let mut state = State::default();
        let now = SystemTime::now();
        let demo = [("/a/1.dem", OLD)];

        assert!(enqueue(&mut state, &demo, now));
        assert!(!enqueue(&mut state, &demo, now));
        assert_eq!(state.queue.len(), 1);

        assert_eq!(drain(&mut state), ["1.dem"]);
        assert!(!enqueue(&mut state, &demo, now));

        state.in_progress += 1;
        state.finish(PathBuf::from("/a/1.dem"), Analyzed::Done);
        assert!(enqueue(&mut state, &demo, now));
    }

    #[test]
    fn test_the_newest_demo_goes_first() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(
            &mut state,
            &[
                ("/a/a2.dem", OLD * 3),
                ("/b/b1.dem", OLD * 2),
                ("/a/a1.dem", OLD * 4),
            ],
            now,
        );
        // Queued later, but older
        enqueue(
            &mut state,
            &[("/b/b2.dem", OLD * 5), ("/b/b0.dem", OLD)],
            now,
        );

        assert_eq!(
            drain(&mut state),
            ["b0.dem", "b1.dem", "a2.dem", "a1.dem", "b2.dem"]
        );
    }

    #[test]
    fn test_a_new_demo_waits_until_it_is_old_enough() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(
            &mut state,
            &[("/a/new.dem", Duration::from_secs(10)), ("/a/old.dem", OLD)],
            now,
        );

        assert_eq!(drain(&mut state), ["old.dem"]);

        let Next::WaitUntil(when) = state.next(Instant::now()) else {
            panic!("expected to wait for the new demo");
        };
        assert!(when > Instant::now() + Duration::from_secs(45));

        // Without another scan, the demo is ready once its minute has passed
        assert_eq!(state.next(when), Next::Analyze(PathBuf::from("/a/new.dem")));
    }

    #[test]
    fn test_a_demo_put_back_is_taken_next() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(&mut state, &[("/a/1.dem", OLD), ("/a/2.dem", OLD * 2)], now);
        let Next::Analyze(first) = state.next(Instant::now()) else {
            panic!("expected a demo");
        };

        state.put_back(first.clone(), None);

        assert_eq!(state.next(Instant::now()), Next::Analyze(first));
    }

    #[test]
    fn test_nothing_runs_until_enabled() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        // Cached, so that the test doesn't wait for a parse at the workers' lowered priority
        let demo = fixture.cached_demo("a.dem");

        Fixture::enqueue(&analysis, &[&demo]);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(queued(&analysis), 1);

        analysis.set_enabled(true);
        assert!(eventually(|| progress(&analysis).left == 0));
        assert_eq!(queued(&analysis), 0);
    }

    #[test]
    fn test_a_demo_that_disappeared_is_skipped() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        let missing = fixture.demo_dir.path().join("missing.dem");
        assert_eq!(analysis.shared.analyze(&missing), Analyzed::Gone);
    }

    /// How the queue takes each way a worker can finish with a demo
    #[test]
    fn test_finishing_a_demo() {
        let finish = |analyzed| {
            let mut state = State::default();
            enqueue(&mut state, &[("/a/1.dem", OLD)], SystemTime::now());
            let Next::Analyze(path) = state.next(Instant::now()) else {
                panic!("expected a demo");
            };
            state.in_progress += 1;

            state.finish(path, analyzed);
            assert_eq!(state.in_progress, 0);
            assert!(state.taken.is_empty());
            state
        };

        // Not queued again, so that the worker doesn't claim it before the details view does
        assert!(finish(Analyzed::TakenOver).queue.is_empty());
        // The next scan queues it again if the library still lacks it
        assert!(finish(Analyzed::Done).queue.is_empty());
        assert!(finish(Analyzed::Failed).queue.is_empty());
        assert!(finish(Analyzed::Gone).queue.is_empty());

        assert_eq!(finish(Analyzed::Abandoned).queue.len(), 1);
        let later = Instant::now() + OLD;
        let state = finish(Analyzed::TooNew(later));
        assert_eq!(
            state.queue.first().and_then(|demo| demo.not_before),
            Some(later)
        );
    }

    /// A worker gives the library what a parse found: the analysis of a demo that parses, and the
    /// failure of one that doesn't, so that the next scan queues neither again
    #[test]
    fn test_the_library_gets_what_a_parse_found() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        // Running, or the parses would stop at their first check
        analysis.set_enabled(true);
        let good = fixture.demo("good.dem");
        // The fixture demo's header, which the library lists, then bytes that aren't packets
        let broken = fixture.demo_dir.path().join("broken.dem");
        let mut bytes = crate::tests::test_demo_header();
        bytes.truncate(crate::demo::HEADER_SIZE);
        bytes.extend([0xff; 4096]);
        fs::write(&broken, bytes).unwrap();
        crate::tests::make_old(&broken);
        let folders = [fixture.demo_dir.path().to_str().unwrap().to_owned()];
        let library = &analysis.shared.library;
        library.scan(&folders).unwrap();
        let version = ParsedDemoCache::version();
        assert_eq!(library.to_analyze(&folders, &version).unwrap().len(), 2);

        assert_eq!(analysis.shared.analyze(&good), Analyzed::Done);
        assert_eq!(analysis.shared.analyze(&broken), Analyzed::Failed);

        let stamp = FileStamp::of(&fs::metadata(&good).unwrap());
        assert!(library.is_analyzed(&good, stamp, &version));
        assert_eq!(library.to_analyze(&folders, &version).unwrap(), []);
    }

    #[test]
    fn test_a_demo_in_the_cache_is_not_parsed() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        // Not a demo, so only the cache can make it count as done
        let path = fixture.cached_demo("cached.dem");

        assert_eq!(analysis.shared.analyze(&path), Analyzed::Done);
    }

    #[test]
    fn test_a_new_demo_is_left_for_later() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();

        let path = fixture.demo_dir.path().join("recording.dem");
        fs::write(&path, "still recording").unwrap();

        assert!(matches!(
            analysis.shared.analyze(&path),
            Analyzed::TooNew(_)
        ));
    }

    #[test]
    fn test_pausing_abandons_the_parse() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        let demo = fixture.demo("a.dem");

        analysis.set_paused(true);
        assert_eq!(analysis.shared.analyze(&demo), Analyzed::Abandoned);

        // Nothing was cached, and the claim ended
        assert!(!fixture.summaries.cache().is_fresh(&demo));
        assert!(matches!(fixture.summaries.claim(&demo), Claim::Owner(_)));
    }

    /// A parse stops at the first check that says so, before reading the rest of the demo
    #[test]
    fn test_a_canceled_parse_stops_at_the_first_check() {
        let checks = AtomicUsize::new(0);

        let result = read_demo_details(Path::new(crate::tests::TEST_DEMO), &|| {
            checks.fetch_add(1, Ordering::Relaxed);
            true
        });

        assert!(matches!(result, Err(Error::Canceled)));
        assert_eq!(checks.load(Ordering::Relaxed), 1);
    }

    /// A worker gives up a demo that the details view has waited for, so that the details view
    /// can claim it
    #[test]
    fn test_a_worker_gives_up_a_demo_the_details_view_wants() {
        let fixture = Fixture::new();
        let analysis = fixture.analysis();
        analysis.set_enabled(true);
        let demo = fixture.demo("a.dem");

        // The worker's claim, taken here so that the details view is sure to find the demo claimed
        let Claim::Owner(owner) = fixture.summaries.claim(&demo) else {
            panic!("expected to own the demo");
        };
        let Claim::Wait(waiter) = fixture.summaries.claim(&demo) else {
            panic!("expected to wait for the worker");
        };
        waiter.take_over();

        let stamp = FileStamp::of(&fs::metadata(&demo).unwrap());
        assert_eq!(
            analysis
                .shared
                .analyze_claimed(&demo, owner, stamp, String::new()),
            Analyzed::TakenOver
        );
        assert!(matches!(fixture.summaries.claim(&demo), Claim::Owner(_)));
    }

    #[test]
    fn test_a_demo_from_the_future_is_analyzed_now() {
        let now = SystemTime::now();

        assert_eq!(super::not_before(now + OLD, now, Instant::now()), None);
        assert!(super::not_before(now - Duration::from_secs(1), now, Instant::now()).is_some());
    }

    #[test]
    fn test_demos_too_new_to_analyze_are_not_counted() {
        let mut state = State::default();
        let now = SystemTime::now();

        enqueue(
            &mut state,
            &[("/a/new.dem", Duration::from_secs(10)), ("/a/old.dem", OLD)],
            now,
        );

        assert_eq!(state.progress(Instant::now()).left, 1);
        assert_eq!(state.progress(Instant::now() + OLD).left, 2);
    }

    #[test]
    fn test_progress() {
        let fixture = Fixture::new();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let analysis = {
            let reports = Arc::clone(&reports);
            fixture.analysis_reporting(move |progress| {
                reports.lock().unwrap().push(progress);
            })
        };
        let last_report = || reports.lock().unwrap().last().copied();

        let first = fixture.cached_demo("first.dem");
        let second = fixture.cached_demo("second.dem");
        Fixture::enqueue(&analysis, &[&first, &second]);

        let queued = Progress { left: 2 };
        assert_eq!(progress(&analysis), queued);
        assert!(eventually(|| last_report() == Some(queued)));

        // Demos in the cache count as done once checked, and the last state is reported
        analysis.set_enabled(true);
        assert!(eventually(|| last_report() == Some(Progress::default())));
        assert_eq!(progress(&analysis), Progress::default());

        // A change and its reversal while the reporter sleeps are still reported, since a view
        // may have read the progress in between. Here a worker takes a demo and finishes with it,
        // both under one lock, so that the reporter can only see the progress as it was.
        let reports_before = reports.lock().unwrap().len();
        let mut state = analysis.shared.state();
        state.in_progress += 1;
        state.revision += 1;
        state.finish(fixture.demo_dir.path().join("third.dem"), Analyzed::Done);
        drop(state);
        analysis.shared.progress_changed.notify_all();

        assert!(eventually(|| reports.lock().unwrap().len() > reports_before));
        assert_eq!(last_report(), Some(Progress::default()));
    }
}
