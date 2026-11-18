//! Summaries of parsed demos, from the cache or a parse, with at most one parse of a demo at a time
//!
//! Every load of a `GameSummary` goes through [`GameSummaries::claim`], so that the details view
//! and the background analysis don't parse the same demo twice. Whoever claims a demo first owns
//! it: they read the cache, parse on a miss, write the entry and publish the result. Everyone
//! claiming it in the meantime waits for that result.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tokio::sync::watch;

use crate::{
    demo::{
        analyser::GameSummary,
        error::{Error, Result},
        read_demo_details,
    },
    parsed_demo_cache::ParsedDemoCache,
};

/// What loading a demo produced: its summary, or the error as the frontend would receive it
pub type Outcome = std::result::Result<Arc<GameSummary>, String>;

type OutcomeReceiver = watch::Receiver<Option<Outcome>>;

pub struct GameSummaries {
    cache: ParsedDemoCache,

    /// The demos being loaded, by path. `Path` equality and hashing normalise, so `/a//b` and
    /// `/a/b` are the same demo, which they wouldn't be as strings.
    ///
    /// Each entry keeps a receiver, so that its channel always has one: a value sent without any
    /// receiver would be dropped, and a waiter that subscribes after the owner published, but
    /// before it removed the entry, would wait forever. The lock is held only to look up, insert
    /// or remove an entry, never across a parse, file I/O, or another lock.
    in_progress: Mutex<HashMap<PathBuf, OutcomeReceiver>>,
}

pub enum Claim {
    /// The caller loads the demo, and publishes the result through the owner
    Owner(Owner),
    /// Someone else is loading the demo. The receiver gets their result, or closes if they give
    /// up without one, in which case the demo can be claimed again.
    Wait(OutcomeReceiver),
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

    fn in_progress(&self) -> MutexGuard<'_, HashMap<PathBuf, OutcomeReceiver>> {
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

        if let Some(receiver) = in_progress.get(path) {
            return Claim::Wait(receiver.clone());
        }

        let (sender, receiver) = watch::channel(None);
        in_progress.insert(path.to_owned(), receiver);

        Claim::Owner(Owner {
            summaries: Arc::clone(self),
            path: path.to_owned(),
            sender,
        })
    }

    /// The summary of the demo at `path`: from the cache, from a load already in progress, or from
    /// a parse on the blocking pool
    pub async fn get(self: &Arc<Self>, path: PathBuf) -> Result<Arc<GameSummary>> {
        loop {
            match self.claim(&path) {
                Claim::Owner(owner) => {
                    // Parsing takes seconds of CPU time, which would hold up other commands on the
                    // async runtime. On the blocking pool, a panic in the analyser also becomes an
                    // error rather than a promise that never settles, and drops the owner, which
                    // releases the claim.
                    return tauri::async_runtime::spawn_blocking(move || {
                        owner.load_or_parse(&|| false)
                    })
                    .await?;
                }
                Claim::Wait(mut receiver) => {
                    let outcome = receiver
                        .wait_for(Option::is_some)
                        .await
                        .map(|outcome| outcome.clone());

                    match outcome {
                        Ok(Some(Ok(summary))) => return Ok(summary),
                        Ok(Some(Err(error))) => return Err(Error::Shared(error)),
                        // The owner gave up without a result: claim the demo again
                        Ok(None) | Err(_) => {}
                    }
                }
            }
        }
    }
}

impl Owner {
    /// Reads the demo's summary from the cache, or parses the demo and stores the result, and
    /// publishes it to everyone waiting
    ///
    /// A parse stopped by `cancelled` (see [`read_demo_details`]) publishes nothing and caches
    /// nothing. The claim ends when this returns, and anyone waiting claims the demo again.
    pub fn load_or_parse(self, cancelled: &dyn Fn() -> bool) -> Result<Arc<GameSummary>> {
        let path = &self.path;
        let cache = &self.summaries.cache;
        let display_path = path.display();

        match cache.get(path) {
            Ok(Some(summary)) => {
                log::trace!("cache hit for {display_path}");

                return Ok(self.publish(summary));
            }
            Ok(None) => log::trace!("cache miss for {display_path}"),
            Err(error) => log::warn!("could not read demo cache entry for {display_path}: {error}"),
        }

        match read_demo_details(path, cancelled) {
            Ok((summary, stamp)) => {
                if let Err(error) = cache.insert(path, stamp, &summary) {
                    // Log the error, but don't fail the entire operation
                    log::error!("Could not insert cache entry: {error}");
                }

                Ok(self.publish(summary))
            }
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(error) => {
                // A failed parse is published like a successful one. The claim then ends, so
                // asking again parses the demo again.
                self.sender.send_replace(Some(Err(error.to_string())));

                Err(error)
            }
        }
    }

    fn publish(&self, summary: GameSummary) -> Arc<GameSummary> {
        let summary = Arc::new(summary);

        self.sender.send_replace(Some(Ok(Arc::clone(&summary))));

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
        fs,
        path::{Path, PathBuf},
        sync::Arc,
        thread,
    };

    use tempfile::TempDir;

    use super::{Claim, GameSummaries, Owner};
    use crate::{
        demo::{FileStamp, analyser::GameSummary},
        parsed_demo_cache::ParsedDemoCache,
    };

    struct Fixture {
        summaries: Arc<GameSummaries>,
        _cache_dir: TempDir,
        demo_dir: TempDir,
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

        /// A file that isn't a demo, so parsing it fails
        fn invalid_demo(&self, name: &str) -> PathBuf {
            let path = self.demo_dir.path().join(name);
            fs::write(&path, "not a demo").unwrap();
            path
        }

        /// A file that isn't a demo, with an empty summary in the cache, so it loads only from the
        /// cache
        fn cached_demo(&self, name: &str) -> PathBuf {
            let path = self.invalid_demo(name);
            let stamp = FileStamp::of(&fs::metadata(&path).unwrap());

            self.summaries
                .cache()
                .insert(&path, stamp, &GameSummary::default())
                .unwrap();

            path
        }

        fn owner(&self, path: &Path) -> Owner {
            match self.summaries.claim(path) {
                Claim::Owner(owner) => owner,
                Claim::Wait(_) => panic!("expected to own {}", path.display()),
            }
        }

        fn waiter(&self, path: &Path) -> super::OutcomeReceiver {
            match self.summaries.claim(path) {
                Claim::Wait(receiver) => receiver,
                Claim::Owner(_) => panic!("expected to wait for {}", path.display()),
            }
        }
    }

    #[test]
    fn test_second_claim_waits_for_the_owner() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let receiver = fixture.waiter(&path);
        // `Path` normalises, so this is the same demo
        let _same_demo = fixture.waiter(&fixture.demo_dir.path().join(".//a.dem"));

        assert_eq!(
            *owner.load_or_parse(&|| false).unwrap(),
            GameSummary::default()
        );

        let outcome = receiver.borrow().clone();
        assert_eq!(*outcome.unwrap().unwrap(), GameSummary::default());

        // The claim ended
        drop(fixture.owner(&path));
    }

    #[test]
    fn test_waiter_subscribing_after_publish_gets_the_result() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        owner.publish(GameSummary::default());
        let mut receiver = fixture.waiter(&path);
        drop(owner);

        let outcome = tauri::async_runtime::block_on(receiver.wait_for(Option::is_some))
            .map(|outcome| outcome.clone())
            .unwrap();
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
        let mut receiver = fixture.waiter(&path);
        drop(owner);

        assert!(tauri::async_runtime::block_on(receiver.wait_for(Option::is_some)).is_err());
        drop(fixture.owner(&path));
    }

    #[test]
    fn test_panic_during_a_parse_ends_the_claim() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let panicked = thread::spawn(move || {
            let _owner = owner;
            panic!("analyser bug");
        })
        .join();

        assert!(panicked.is_err());
        drop(fixture.owner(&path));
    }

    #[test]
    fn test_failed_parse_is_published_and_can_be_retried() {
        let fixture = Fixture::new();
        let path = fixture.invalid_demo("a.dem");

        let owner = fixture.owner(&path);
        let receiver = fixture.waiter(&path);

        assert!(owner.load_or_parse(&|| false).is_err());
        assert!(receiver.borrow().clone().unwrap().is_err());

        drop(fixture.owner(&path));
    }

    #[test]
    fn test_get_waits_for_a_load_in_progress() {
        let fixture = Fixture::new();
        let path = fixture.cached_demo("a.dem");

        let owner = fixture.owner(&path);
        let summaries = Arc::clone(&fixture.summaries);
        let get = tauri::async_runtime::spawn(async move { summaries.get(path).await });

        owner.load_or_parse(&|| false).unwrap();

        let summary = tauri::async_runtime::block_on(get).unwrap().unwrap();
        assert_eq!(*summary, GameSummary::default());
    }
}
