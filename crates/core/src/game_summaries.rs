//! Summaries of parsed demos, from the cache or a parse, with at most one parse of a demo at a time
//!
//! Every load of a `GameSummary` goes through [`GameSummaries::claim`], so that the details view
//! and the background analysis don't parse the same demo twice. Whoever claims a demo first owns
//! it: they read the cache, parse on a miss, write the entry and publish the result. Everyone
//! claiming it in the meantime waits for that result.
//!
//! A background worker runs at a lowered priority, which a busy CPU can slow to a crawl. So a
//! details request that has waited [`TAKEOVER_DELAY`] for a worker asks it to give the demo up,
//! and parses it at its own priority.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::sync::watch;

use crate::{
    demo::{
        FileStamp,
        analyzer::GameSummary,
        error::{Error, Result},
        read_demo_details,
    },
    parsed_demo_cache::ParsedDemoCache,
};

/// What loading a demo produced: its summary with the stamp of the file it's of, or the error as
/// the app shows it
pub type Outcome = std::result::Result<(Arc<GameSummary>, FileStamp), String>;

type OutcomeReceiver = watch::Receiver<Option<Outcome>>;

/// How long a details request waits for a background parse of its demo before taking it over.
/// Without load, a parse usually finishes within this, and waiting for the rest of it beats
/// starting over.
const TAKEOVER_DELAY: Duration = Duration::from_secs(2);

/// A demo being loaded
struct InProgress {
    /// Kept so that the channel always has a receiver: a value sent without any would be dropped,
    /// and a waiter that subscribes after the owner published, but before it removed the entry,
    /// would wait forever
    receiver: OutcomeReceiver,
    /// Set when a waiter wants to parse the demo itself. See [`Owner::wanted`].
    wanted: Arc<AtomicBool>,
}

pub struct GameSummaries {
    cache: ParsedDemoCache,

    /// The demos being loaded, by path. `Path` equality and hashing normalize, so `/a//b` and
    /// `/a/b` are the same demo, which they wouldn't be as strings.
    ///
    /// The lock is held only to look up, insert or remove an entry, never across a parse, file
    /// I/O, or another lock.
    in_progress: Mutex<HashMap<PathBuf, InProgress>>,
}

pub enum Claim {
    /// The caller loads the demo, and publishes the result through the owner
    Owner(Owner),
    /// Someone else is loading the demo
    Wait(Waiter),
}

/// A summary [`GameSummaries::get`] gave
pub struct Loaded {
    pub summary: Arc<GameSummary>,
    /// The stamp of the file it's of, which may not be the file's now: a load already in progress
    /// may have read the file before it changed
    pub stamp: FileStamp,
    /// Whether it's of a load someone else made, who has the stamp themselves, rather than this
    /// caller's
    pub waited: bool,
}

pub struct Waiter {
    /// Gets the owner's result, or closes if they give up without one, in which case the demo can
    /// be claimed again
    receiver: OutcomeReceiver,
    wanted: Arc<AtomicBool>,
}

/// The right to load a demo, held by one caller at a time
///
/// Dropping it ends the claim, whether or not it published a result. That covers a panic during
/// the parse, an early return and an abandoned background parse: none of them leave the demo
/// claimed for good.
pub struct Owner {
    summaries: Arc<GameSummaries>,
    path: PathBuf,
    sender: watch::Sender<Option<Outcome>>,
    wanted: Arc<AtomicBool>,
}

impl GameSummaries {
    pub fn new(cache: ParsedDemoCache) -> Self {
        Self {
            cache,
            in_progress: Mutex::new(HashMap::new()),
        }
    }

    pub fn cache(&self) -> &ParsedDemoCache {
        &self.cache
    }

    fn in_progress(&self) -> MutexGuard<'_, HashMap<PathBuf, InProgress>> {
        // The map is consistent even if a thread panicked while holding the lock, since every
        // critical section is a single map operation
        self.in_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Claims the demo at `path`, unless someone else has
    ///
    /// The cache is read by the owner, not here. If it were read before claiming, a parse could
    /// finish in between: this caller would miss the cache, then find nobody loading the demo, and
    /// parse it a second time.
    pub fn claim(self: &Arc<Self>, path: &Path) -> Claim {
        let mut in_progress = self.in_progress();

        if let Some(entry) = in_progress.get(path) {
            return Claim::Wait(Waiter {
                receiver: entry.receiver.clone(),
                wanted: Arc::clone(&entry.wanted),
            });
        }

        let (sender, receiver) = watch::channel(None);
        let wanted = Arc::new(AtomicBool::new(false));
        in_progress.insert(
            path.to_owned(),
            InProgress {
                receiver,
                wanted: Arc::clone(&wanted),
            },
        );

        Claim::Owner(Owner {
            summaries: Arc::clone(self),
            path: path.to_owned(),
            sender,
            wanted,
        })
    }

    /// The summary of the demo at `path`: from the cache, from a load already in progress, or from
    /// a parse on the blocking pool
    pub async fn get(self: &Arc<Self>, path: PathBuf) -> Result<Loaded> {
        self.get_with_takeover_delay(path, TAKEOVER_DELAY).await
    }

    async fn get_with_takeover_delay(
        self: &Arc<Self>,
        path: PathBuf,
        takeover_delay: Duration,
    ) -> Result<Loaded> {
        loop {
            match self.claim(&path) {
                Claim::Owner(owner) => {
                    // Parsing takes seconds of CPU time, which would hold up other commands on the
                    // async runtime. On the blocking pool, a panic in the analyzer also becomes an
                    // error rather than a promise that never settles, and drops the owner, which
                    // releases the claim.
                    let (summary, stamp) =
                        tokio::task::spawn_blocking(move || owner.load_or_parse(&|| false))
                            .await??;
                    return Ok(Loaded {
                        summary,
                        stamp,
                        waited: false,
                    });
                }
                Claim::Wait(mut waiter) => {
                    let outcome = tokio::time::timeout(takeover_delay, waiter.outcome()).await;

                    let outcome = match outcome {
                        Ok(outcome) => outcome,
                        Err(_elapsed) => {
                            waiter.take_over();
                            waiter.outcome().await
                        }
                    };

                    match outcome {
                        Some(Ok((summary, stamp))) => {
                            return Ok(Loaded {
                                summary,
                                stamp,
                                waited: true,
                            });
                        }
                        Some(Err(error)) => return Err(Error::Shared(error)),
                        // The owner gave up without a result: claim the demo again
                        None => {}
                    }
                }
            }
        }
    }
}

impl Waiter {
    /// The owner's result, or `None` if they gave up without one
    async fn outcome(&mut self) -> Option<Outcome> {
        self.receiver
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|outcome| outcome.clone())
    }

    /// Asks the owner to give the demo up, if it's a background parse. That ends the claim
    /// without a result, so that the waiter can claim the demo itself.
    pub(crate) fn take_over(&self) {
        self.wanted.store(true, Ordering::Relaxed);
    }
}

impl Owner {
    /// Set when someone waiting for this demo wants to parse it at their own priority. A
    /// background parse stops when it sees this, and a parse for the details view ignores it.
    pub fn wanted(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.wanted)
    }

    /// Reads the demo's summary from the cache, or parses the demo and stores the result, and
    /// publishes it to everyone waiting. Returns it with the stamp of the file it's of.
    ///
    /// A parse stopped by `canceled` (see [`read_demo_details`]) publishes nothing and caches
    /// nothing. The claim ends when this returns, and anyone waiting claims the demo again.
    pub fn load_or_parse(
        self,
        canceled: &dyn Fn() -> bool,
    ) -> Result<(Arc<GameSummary>, FileStamp)> {
        let path = &self.path;
        let cache = &self.summaries.cache;
        let display_path = path.display();

        match cache.get(path) {
            Ok(Some((summary, stamp))) => {
                log::trace!("cache hit for {display_path}");

                return Ok((self.publish(summary, stamp), stamp));
            }
            Ok(None) => log::trace!("cache miss for {display_path}"),
            Err(error) => log::warn!("could not read demo cache entry for {display_path}: {error}"),
        }

        match read_demo_details(path, canceled) {
            Ok((summary, stamp)) => {
                if let Err(error) = cache.insert(path, stamp, &summary) {
                    // Log the error, but don't fail the entire operation
                    log::error!("Could not insert cache entry: {error}");
                }

                Ok((self.publish(summary, stamp), stamp))
            }
            Err(Error::Canceled) => Err(Error::Canceled),
            Err(error) => {
                // A failed parse is published like a successful one. The claim then ends, so
                // asking again parses the demo again.
                self.sender.send_replace(Some(Err(error.to_string())));

                Err(error)
            }
        }
    }

    fn publish(&self, summary: GameSummary, stamp: FileStamp) -> Arc<GameSummary> {
        let summary = Arc::new(summary);

        self.sender
            .send_replace(Some(Ok((Arc::clone(&summary), stamp))));

        summary
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // The entry goes before the sender (a field, dropped after this), so a waiter woken by the
        // closed channel finds the demo unclaimed
        self.summaries.in_progress().remove(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        pin::pin,
        sync::Arc,
        task::{Context, Waker},
        thread,
        time::Duration,
    };

    use super::{Claim, Owner};
    use crate::{
        demo::{FileStamp, analyzer::GameSummary},
        tests::{SummariesFixture as Fixture, runtime},
    };

    fn stamp_of(path: &Path) -> FileStamp {
        FileStamp::of(&std::fs::metadata(path).unwrap())
    }

    impl Fixture {
        fn owner(&self, path: &Path) -> Owner {
            match self.summaries.claim(path) {
                Claim::Owner(owner) => owner,
                Claim::Wait(_) => panic!("expected to own {}", path.display()),
            }
        }

        fn waiter(&self, path: &Path) -> super::Waiter {
            match self.summaries.claim(path) {
                Claim::Wait(waiter) => waiter,
                Claim::Owner(_) => panic!("expected to wait for {}", path.display()),
            }
        }
    }

    #[test]
    fn test_second_claim_waits_for_the_owner() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let waiter = fixture.waiter(&path);
        // `Path` normalizes, so this is the same demo
        let _same_demo = fixture.waiter(&fixture.demo_dir.path().join(".//a.dem"));

        assert_eq!(
            *owner.load_or_parse(&|| false).unwrap().0,
            GameSummary::default()
        );

        let outcome = waiter.receiver.borrow().clone();
        assert_eq!(*outcome.unwrap().unwrap().0, GameSummary::default());

        // The claim ended
        drop(fixture.owner(&path));
    }

    #[test]
    fn test_waiter_subscribing_after_publish_gets_the_result() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        owner.publish(GameSummary::default(), stamp_of(&path));
        let mut waiter = fixture.waiter(&path);
        drop(owner);

        let outcome = runtime().block_on(waiter.outcome());
        assert!(outcome.unwrap().is_ok());
    }

    /// Since the owner reads the cache, a claim after another load finished doesn't parse again
    #[test]
    fn test_claim_after_a_finished_load_reads_the_cache() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        fixture.owner(&path).load_or_parse(&|| false).unwrap();

        // The file isn't a demo, so only the cache can give a summary
        assert!(fixture.owner(&path).load_or_parse(&|| false).is_ok());
    }

    #[test]
    fn test_owner_dropped_without_publishing_lets_the_waiter_claim_again() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let mut waiter = fixture.waiter(&path);
        drop(owner);

        assert!(runtime().block_on(waiter.outcome()).is_none());
        drop(fixture.owner(&path));
    }

    #[test]
    fn test_panic_during_a_parse_ends_the_claim() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let panicked = thread::spawn(move || {
            let _owner = owner;
            panic!("analyzer bug");
        })
        .join();

        assert!(panicked.is_err());
        drop(fixture.owner(&path));
    }

    #[test]
    fn test_failed_parse_is_published_and_can_be_retried() {
        let fixture = Fixture::new();
        let path = fixture.not_a_demo("a.dem");

        let owner = fixture.owner(&path);
        let waiter = fixture.waiter(&path);

        assert!(owner.load_or_parse(&|| false).is_err());
        assert!(waiter.receiver.borrow().clone().unwrap().is_err());

        drop(fixture.owner(&path));
    }

    #[test]
    fn test_get_waits_for_a_load_in_progress() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let runtime = runtime();
        let mut get = pin!(fixture.summaries.get(path));
        // Polled once, it finds the owner's claim and waits: had it claimed the demo only after
        // the load, it would read the cache itself
        {
            let _runtime = runtime.enter();
            let poll = get.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            assert!(poll.is_pending());
        }

        let (_summary, stamp) = owner.load_or_parse(&|| false).unwrap();

        let loaded = runtime.block_on(get).unwrap();
        assert_eq!(*loaded.summary, GameSummary::default());
        // With the stamp of the file the owner's load is of, which has it itself
        assert_eq!(loaded.stamp, stamp);
        assert!(loaded.waited);
    }

    /// A request that waits too long for a background parse takes it over: the parse stops, and
    /// the request parses the demo itself
    #[test]
    fn test_waiting_request_takes_over_a_background_parse() {
        let fixture = Fixture::new();
        let path = fixture.demo("a.dem");

        let owner = fixture.owner(&path);
        let wanted = owner.wanted();
        let background = thread::spawn(move || {
            owner.load_or_parse(&|| wanted.load(std::sync::atomic::Ordering::Relaxed))
        });

        let summaries = Arc::clone(&fixture.summaries);
        let summary = runtime()
            .block_on(summaries.get_with_takeover_delay(path.clone(), Duration::from_millis(50)));

        assert!(matches!(
            background.join().unwrap(),
            Err(crate::demo::Error::Canceled)
        ));
        assert!(summary.is_ok());
        assert!(fixture.summaries.cache().is_fresh(&path));
    }
}
