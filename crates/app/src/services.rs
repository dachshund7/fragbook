//! What the native apps' screens use: the backend, the settings and the RCON monitor, on a tokio
//! runtime of their own
//!
//! The UIs never poll the backend's futures on their own executors: its file I/O, parses and
//! timeouts need a tokio context. [`Services::spawn`] runs a future on the runtime, and its
//! [`JoinHandle`] can be awaited from GTK's main loop or a Reactor background closure. State that
//! changes by itself (background analysis progress, the RCON status, the settings) is published
//! as [`watch::Receiver`]s, which hold the current value, so that there's nothing to miss between
//! subscribing and fetching.

use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, PoisonError, mpsc},
    thread,
    time::Duration,
};

use fragbook_core::{
    Backend, Progress,
    demo::{DemoEvent, Error},
    library::{Folder, normalize_folder},
    plays::PlayMethod,
    rcon,
};
use tokio::{
    runtime::{Handle, Runtime},
    sync::{oneshot, watch},
    task::JoinHandle,
};

mod clip;

use crate::{
    autocomplete::KnownValues,
    batch::Failure,
    bookmarks,
    clip::ClipStatus,
    list::{Listed, ListedDemo},
    play,
    progress::AnalysisPause,
    rcon_monitor::{self, RconStatus},
    request::{ClipRequest, Reply, Request},
    settings::{self, Settings, SettingsChange, SettingsFile},
    tags::{self, TagChange},
};

/// Why [`Services::start`] failed
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("could not start the runtime or the backend's threads: {0}")]
    Threads(io::Error),
    #[error("could not open the library: {0}")]
    Library(Error),
    #[error("could not read the settings in {}: {error}", path.display())]
    Settings { path: PathBuf, error: io::Error },
}

/// How long quitting waits for the plays on their way, as one whose RCON answer hasn't come: TF2
/// answers a `playdemo` before it loads anything, so this is long
const PLAYS_AT_QUIT: Duration = Duration::from_secs(5);

/// The play history's writes still running, which quitting waits for
#[derive(Clone, Default)]
struct InFlight(Arc<(Mutex<usize>, Condvar)>);

impl InFlight {
    /// Counts a write until the guard returned is dropped
    fn start(&self) -> InFlightGuard {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        InFlightGuard(self.clone())
    }

    /// Waits until none runs, for at most `timeout`
    fn wait(&self, timeout: Duration) {
        let (count, done) = &*self.0;
        let count = count.lock().unwrap_or_else(PoisonError::into_inner);
        let (count, waited) = done
            .wait_timeout_while(count, timeout, |count| *count > 0)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            log::warn!("Quitting with {} plays not recorded yet", *count);
        }
    }
}

struct InFlightGuard(InFlight);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let (count, done) = &*self.0.0;
        let mut count = count.lock().unwrap_or_else(PoisonError::into_inner);
        *count = count.saturating_sub(1);
        done.notify_all();
    }
}

/// A change to the settings, and where its result goes
type Change = (SettingsChange, oneshot::Sender<io::Result<Settings>>);

/// The backend, the settings and the RCON monitor, for the life of the app
pub struct Services {
    /// Always `Some` until dropped
    runtime: Option<Runtime>,
    handle: Handle,
    backend: Arc<Backend>,
    /// The queue of the thread that writes the settings, in the order changes are made. Always
    /// `Some` until dropped.
    settings_changes: Option<mpsc::Sender<Change>>,
    settings_writer: Option<thread::JoinHandle<()>>,
    settings: watch::Receiver<Settings>,
    settings_moved_aside: Option<PathBuf>,
    progress: watch::Receiver<Progress>,
    library: watch::Receiver<u64>,
    plays: watch::Receiver<u64>,
    plays_in_flight: InFlight,
    rcon: rcon_monitor::Channels,
    clips: clip::Clips,
}

impl Services {
    /// Reads the settings from `settings_path`, and starts the backend, with its caches in
    /// `cache_dir`, its library at `library_path` and its play history at `plays_path`, and the
    /// RCON monitor, which pauses background analysis until TF2 answers or doesn't
    ///
    /// # Errors
    /// If a thread can't be started, the settings can't be read, or the library can't be opened
    pub fn start(
        cache_dir: &Path,
        library_path: &Path,
        plays_path: &Path,
        settings_path: PathBuf,
    ) -> Result<Self, StartError> {
        Self::start_with(
            cache_dir,
            library_path,
            plays_path,
            settings_path,
            rcon_monitor::Rcon,
            system_clip_dirs(),
        )
    }

    fn start_with(
        cache_dir: &Path,
        library_path: &Path,
        plays_path: &Path,
        settings_path: PathBuf,
        tf2: impl rcon_monitor::Tf2,
        clip_dirs: clip::ClipDirs,
    ) -> Result<Self, StartError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("fragbook-tokio")
            .build()
            .map_err(StartError::Threads)?;

        let settings_file =
            SettingsFile::load(settings_path.clone()).map_err(|error| StartError::Settings {
                path: settings_path,
                error,
            })?;
        let settings = settings_file.settings().clone();
        let settings_moved_aside = settings_file.moved_aside().map(Path::to_owned);

        let (progress_sender, progress) = watch::channel(Progress::default());
        let backend = Arc::new(
            Backend::start(cache_dir, library_path, plays_path, move |new_progress| {
                progress_sender.send_replace(new_progress);
            })
            .map_err(StartError::Library)?,
        );
        let library = backend.library_revision();
        let plays = backend.plays_revision();

        let (settings_sender, settings_receiver) = watch::channel(settings.clone());
        // The monitor's and the recordings' both
        let tf2 = Arc::new(tf2);
        // Paused before it's enabled, so that no parse starts in between
        let paused_backend = Arc::clone(&backend);
        let rcon = rcon_monitor::start(
            runtime.handle(),
            Arc::clone(&tf2),
            settings_receiver.clone(),
            move |paused| paused_backend.set_background_analysis_paused(paused),
        );
        backend.set_background_analysis_enabled(settings.background_analysis);
        let clips = clip::Clips::new(runtime.handle(), clip_dirs, clip::send_command(tf2));
        let passwords = settings_receiver.clone();
        clips.restore_on_connect(runtime.handle(), rcon.status.clone(), move || {
            passwords.borrow().rcon_password.as_str().to_owned()
        });

        let (settings_changes, changes) = mpsc::channel();
        let settings_writer = thread::Builder::new()
            .name("settings".into())
            .spawn({
                let backend = Arc::clone(&backend);
                move || write_settings(settings_file, &changes, &settings_sender, &backend)
            })
            .map_err(StartError::Threads)?;

        Ok(Self {
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
            backend,
            settings_changes: Some(settings_changes),
            settings_writer: Some(settings_writer),
            settings: settings_receiver,
            settings_moved_aside,
            progress,
            library,
            plays,
            plays_in_flight: InFlight::default(),
            rcon,
            clips,
        })
    }

    /// Runs `future` on the runtime
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.handle.spawn(future)
    }

    /// Whether this is a first launch whose question hasn't been answered: the UI offers to
    /// import DemoMan's settings, if `demoman_import::find` finds them, or else adds TF2's demo
    /// folder (`settings::tf2_demo_dir`), and then clears [`Settings::first_launch`]. Until then
    /// the RCON monitor doesn't ping.
    #[must_use]
    pub fn is_first_launch(&self) -> bool {
        self.settings.borrow().first_launch
    }

    /// Where the settings file was moved, if it wasn't a JSON object and the settings started
    /// over, so that the UI can tell the user where the old ones are
    #[must_use]
    pub fn settings_moved_aside(&self) -> Option<&Path> {
        self.settings_moved_aside.as_deref()
    }

    /// The settings, as the last change left them
    #[must_use]
    pub fn settings(&self) -> watch::Receiver<Settings> {
        unchanged(&self.settings)
    }

    /// Applies `change` to the settings, merged with the file on disk, writes them, and returns
    /// them. A change to background analysis takes effect at once, and a new RCON password once
    /// it has stayed the same for a second.
    ///
    /// Changes apply in the order this is called, whether or not the futures are awaited, and
    /// those made before `Services` is dropped are still written.
    ///
    /// It fails if the settings file can't be read or written, or a corrupt one moved aside. The
    /// settings stay as they were then.
    fn update_settings(
        &self,
        change: SettingsChange,
    ) -> impl Future<Output = io::Result<Settings>> + Send + 'static {
        let (reply, result) = oneshot::channel();
        if let Some(changes) = &self.settings_changes {
            // If the writer has stopped, the reply is dropped with the change
            let _not_sent = changes.send((change, reply));
        }

        async move {
            result
                .await
                .unwrap_or_else(|_dropped| Err(io::Error::other("the settings writer stopped")))
        }
    }

    /// Background analysis's progress
    #[must_use]
    pub fn progress(&self) -> watch::Receiver<Progress> {
        unchanged(&self.progress)
    }

    /// Goes up whenever the library changes, by this instance or another
    #[must_use]
    pub fn library_revision(&self) -> watch::Receiver<u64> {
        unchanged(&self.library)
    }

    /// Goes up whenever the play history changes, by this instance or another
    #[must_use]
    pub fn plays_revision(&self) -> watch::Receiver<u64> {
        unchanged(&self.plays)
    }

    /// What the last RCON ping found
    #[must_use]
    pub fn rcon_status(&self) -> watch::Receiver<RconStatus> {
        unchanged(&self.rcon.status)
    }

    /// The clip that's recording, or was last
    #[must_use]
    pub fn clip_status(&self) -> watch::Receiver<ClipStatus> {
        unchanged(&self.clips.status())
    }

    /// Why background analysis is paused, if it is
    #[must_use]
    pub fn analysis_pause(&self) -> watch::Receiver<Option<AnalysisPause>> {
        unchanged(&self.rcon.pause)
    }

    /// Sends `command` to TF2 over RCON with the current password, for a task of the runtime to
    /// await TF2's answer, and tells the monitor what TF2 made of the password
    fn send_rcon_command(
        &self,
        command: String,
    ) -> impl Future<Output = Result<String, String>> + Send + 'static {
        let password = self.settings.borrow().rcon_password.clone();
        let logins = self.rcon.logins.clone();

        async move {
            let answer = rcon::send_command(&command, password.as_str()).await;
            logins.tell(password, &answer);
            answer.map_err(|error| error.to_string())
        }
    }

    fn record_clip(&self, request: ClipRequest) -> JoinHandle<Reply> {
        let password = self.settings.borrow().rcon_password.as_str().to_owned();
        self.spawn(self.clips.record(request, password))
    }

    fn cancel_clip(&self) -> JoinHandle<Reply> {
        self.clips.cancel();
        self.spawn(std::future::ready(Reply::ClipCanceled))
    }

    /// Plays the demo at `path` in TF2 over RCON, and records the play if TF2's answer says it
    /// started. Not while a clip records, in this window or another.
    fn play_demo(&self, path: String) -> JoinHandle<Reply> {
        let answer = play::playdemo_command(&path)
            .map(|command| self.send_rcon_command(command))
            .map_err(|error| error.to_string());
        let recording = self.clips.recording_anywhere();
        let backend = Arc::clone(&self.backend);
        let in_flight = self.plays_in_flight.start();
        self.spawn(async move {
            let _in_flight = in_flight;
            // It would take TF2 off the clip. Sent only once awaited.
            if let Some(error) = recording.await {
                return Reply::PlayDemo {
                    path,
                    played: Err(error.into()),
                    recorded: None,
                };
            }
            let played = match answer {
                Ok(answer) => match answer.await {
                    Ok(answer) if play::started(&answer) => Ok(()),
                    Ok(answer) => Err(play::refusal(&answer)),
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            let recorded = match played {
                Ok(()) => Some(
                    backend
                        .record_play(path.clone(), PlayMethod::Rcon)
                        .await
                        .map_err(|error| error.to_string()),
                ),
                Err(_) => None,
            };
            if let Some(Err(error)) = &recorded {
                log::error!("Could not record the play of {path}: {error}");
            }
            Reply::PlayDemo {
                path,
                played,
                recorded,
            }
        })
    }

    /// Runs `request` on the runtime. Requests run concurrently, in no particular order, except
    /// settings changes, which apply in the order they're run.
    pub fn run(&self, request: Request) -> JoinHandle<Reply> {
        match request {
            Request::Settings(change) => {
                // Only an explicit removal removes a folder's demos from the library: settings
                // that fell back to no folders mustn't empty it
                let removed = match &change {
                    SettingsChange::RemoveDemoDir { path } => Some(normalize_folder(path)),
                    _ => None,
                };
                let update = self.update_settings(change);
                let backend = Arc::clone(&self.backend);
                self.spawn(async move {
                    let result = update.await;
                    // Unless another entry is the same folder
                    if let (Ok(settings), Some(removed)) = (&result, removed)
                        && !settings::has_folder(&settings.demo_dirs, &removed)
                    {
                        backend.remove_folder(&removed).await;
                    }
                    Reply::Settings(result.map(drop).map_err(|error| error.to_string()))
                })
            }
            Request::Search {
                generation,
                query,
                sort,
            } => {
                let settings = self.settings.borrow().clone();
                let backend = Arc::clone(&self.backend);
                self.spawn(async move {
                    let folders = folders(&settings);
                    let result = backend
                        .search(query, folders.clone(), sort.key, sort.descending)
                        .await
                        .map(|result| listed(result, &folders))
                        .map_err(|error| error.to_string());
                    Reply::Search { generation, result }
                })
            }
            Request::Scan => {
                let settings = self.settings.borrow().clone();
                let backend = Arc::clone(&self.backend);
                self.spawn(async move {
                    let paths = folder_paths(&settings);
                    Reply::Scanned(backend.scan(paths).await.map_err(|error| error.to_string()))
                })
            }
            Request::KnownValues { generation } => {
                let settings = self.settings.borrow().clone();
                let labels = settings
                    .demo_dirs
                    .iter()
                    .map(|dir| dir.label.clone())
                    .collect();
                let backend = Arc::clone(&self.backend);
                self.spawn(async move {
                    let known = backend
                        .known_values(folder_paths(&settings))
                        .await
                        .inspect_err(|error| log::error!("Could not read the library: {error}"))
                        .unwrap_or_default();
                    Reply::KnownValues {
                        generation,
                        values: KnownValues::new(known, labels),
                    }
                })
            }
            Request::Rcon { command } => {
                let answer = self.send_rcon_command(command.clone());
                self.spawn(async move {
                    Reply::Rcon {
                        command,
                        result: answer.await,
                    }
                })
            }
            Request::PlayDemo { path } => self.play_demo(path),
            Request::RecordClip(request) => self.record_clip(request),
            Request::CancelClip => self.cancel_clip(),
            // Writes of the play history, which quitting waits for
            request @ (Request::RecordPlay { .. } | Request::MarkPlayed { .. }) => {
                let in_flight = self.plays_in_flight.start();
                let backend = Arc::clone(&self.backend);
                self.spawn(async move {
                    let _in_flight = in_flight;
                    run(backend, request).await
                })
            }
            Request::KnownTags => {
                let paths = folder_paths(&self.settings.borrow());
                let backend = Arc::clone(&self.backend);
                self.spawn(async move {
                    let known = backend
                        .known_tags(paths)
                        .await
                        .inspect_err(|error| log::error!("Could not read the library: {error}"))
                        .unwrap_or_default();
                    Reply::KnownTags(known)
                })
            }
            request @ (Request::Rename { .. }
            | Request::Delete { .. }
            | Request::DeleteEach { .. }) => self.rename_or_delete(request),
            request => self.spawn(run(Arc::clone(&self.backend), request)),
        }
    }

    /// Renames or deletes demos, but not the one a clip records from, whichever page asks: TF2
    /// plays it through a link to its path. Of a batch, the others are deleted.
    fn rename_or_delete(&self, request: Request) -> JoinHandle<Reply> {
        let backend = Arc::clone(&self.backend);
        let Some(recorded) = self.recorded_demo() else {
            return self.spawn(run(backend, request));
        };
        let paths = match &request {
            Request::Rename { path, .. } | Request::Delete { path, .. } => vec![path.clone()],
            Request::DeleteEach { paths, .. } => paths.clone(),
            _ => Vec::new(),
        };
        let count = paths.len();

        self.spawn(async move {
            // On the blocking pool, as the window waits for this call: a folder on a slow drive
            // would hold it up
            let records = tokio::task::spawn_blocking(move || records_from(&recorded, &paths))
                .await
                // Refused, rather than risk deleting the demo TF2 plays
                .unwrap_or_else(|error| {
                    log::error!("Could not tell whether a clip records from the demos: {error}");
                    vec![true; count]
                });
            let refused = || Err(crate::clip::RECORDING_FROM.to_owned());

            match request {
                Request::Rename { path, new_path } if records.first() == Some(&true) => {
                    Reply::Renamed {
                        path,
                        new_path,
                        result: refused(),
                    }
                }
                Request::Delete { path, .. } if records.first() == Some(&true) => Reply::Deleted {
                    path,
                    result: refused(),
                    sidecar_kept: None,
                },
                Request::DeleteEach { paths, trash } => {
                    let (refused, paths): (Vec<_>, Vec<_>) = paths
                        .into_iter()
                        .zip(records)
                        .partition(|&(_, records)| records);
                    let paths = paths.into_iter().map(|(path, _)| path).collect();
                    let mut reply = run(backend, Request::DeleteEach { paths, trash }).await;
                    if let Reply::Batch(failures) = &mut reply {
                        failures.extend(refused.iter().map(|(path, _)| {
                            Failure::of(path, crate::clip::RECORDING_FROM.to_owned())
                        }));
                    }
                    reply
                }
                request => run(backend, request).await,
            }
        })
    }

    /// The demo a clip records from, which TF2 plays through a link to it, while one runs
    fn recorded_demo(&self) -> Option<String> {
        let status = self.clips.status();
        let status = status.borrow();
        status.state.is_running().then(|| status.demo.clone())
    }
}

/// Which of `paths` name the demo at `recorded`, by the file, not only the path: a recording
/// started from a page opened by another path to the demo, as one through a linked folder,
/// wouldn't otherwise stop the library's rename or delete of it
fn records_from(recorded: &str, paths: &[String]) -> Vec<bool> {
    let canonical = std::fs::canonicalize(recorded).ok();
    paths
        .iter()
        .map(|path| {
            path == recorded || canonical.is_some() && std::fs::canonicalize(path).ok() == canonical
        })
        .collect()
}

/// The edit of a demo's sidecar that makes `changes` to its tags as the file has them
fn edit_tags(
    changes: Vec<TagChange>,
) -> impl FnOnce(&mut Vec<DemoEvent>, &mut Vec<String>) -> Result<(), Error> + Send + 'static {
    move |_events, tags| {
        if let Some(new_tags) = tags::apply(tags, &changes) {
            *tags = new_tags;
        }
        Ok(())
    }
}

/// Runs a request that only needs the backend
async fn run(backend: Arc<Backend>, request: Request) -> Reply {
    let message = |error: Error| error.to_string();

    match request {
        Request::Demo { generation, path } => Reply::Demo {
            generation,
            result: backend.get_demo(path).await.map_err(message),
        },
        Request::Details { generation, path } => Reply::Details {
            generation,
            result: backend.get_demo_details(&path).await.map_err(message),
        },
        Request::EditTags { path, changes } => Reply::TagsSet {
            result: backend
                .edit_demo_sidecar(path.clone(), edit_tags(changes))
                .await
                .map_err(message),
            path,
        },
        Request::EditEvents { path, edit } => Reply::EventsSet {
            result: backend
                .edit_demo_sidecar(path.clone(), move |events, _tags| {
                    *events = bookmarks::apply(events, &edit)
                        .map_err(|error| Error::Changed(error.to_owned()))?;
                    Ok(())
                })
                .await
                .map_err(message),
            path,
        },
        Request::Rename { path, new_path } => Reply::Renamed {
            result: backend.rename_demo(&path, &new_path).await.map_err(message),
            path,
            new_path,
        },
        Request::Delete { path, trash } => delete(&backend, path, trash).await,
        Request::EditTagsOfEach { paths, changes } => Reply::Batch(
            each(
                &backend,
                paths.into_iter().map(|path| (path, changes.clone())),
                |backend, path, changes| async move {
                    backend.edit_demo_sidecar(path, edit_tags(changes)).await
                },
            )
            .await,
        ),
        Request::RecordPlay { path, method } => Reply::PlayRecorded {
            result: backend
                .record_play(path.clone(), method)
                .await
                .map_err(message),
            path,
        },
        Request::MarkPlayed { paths, played } => Reply::Marked {
            played,
            result: backend
                .mark_played(paths, played)
                .await
                .map(|unread| {
                    unread
                        .into_iter()
                        .map(|(path, error)| {
                            log::error!("Could not mark {path}: {error}");
                            Failure::of(&path, error.to_string())
                        })
                        .collect()
                })
                .map_err(message),
        },
        Request::PlayStats { generation, path } => Reply::PlayStats {
            generation,
            result: backend.play_stats(path).await.map_err(message),
        },
        Request::DeleteEach { paths, trash } => Reply::Batch(
            each(
                &backend,
                paths.into_iter().map(|path| (path, ())),
                |backend, path, ()| async move { backend.delete_demo(&path, trash).await },
            )
            .await,
        ),
        // `Services::run` runs these itself, since they need more than the backend
        request @ (Request::Search { .. }
        | Request::Scan
        | Request::KnownValues { .. }
        | Request::KnownTags
        | Request::Rcon { .. }
        | Request::PlayDemo { .. }
        | Request::Settings(_)
        | Request::RecordClip(_)
        | Request::CancelClip) => request.failed("not a backend request"),
    }
}

/// Deletes the demo at `path`, or moves it to the trash. One that's gone though its sidecar isn't
/// counts as deleted, with why the sidecar stayed for the pages to say.
async fn delete(backend: &Backend, path: String, trash: bool) -> Reply {
    let (result, sidecar_kept) = match backend.delete_demo(&path, trash).await {
        Ok(()) => (Ok(()), None),
        Err(Error::JsonNotDeleted(name, error)) => {
            log::error!("Deleted {path}, but not {name}: {error}");
            let told = format!("The demo is deleted, but {name} couldn't be: {error}");
            (Ok(()), Some(told))
        }
        Err(error) => (Err(error.to_string()), None),
    };
    Reply::Deleted {
        path,
        result,
        sidecar_kept,
    }
}

/// Runs `change` for each demo of `items` concurrently, and lists the demos it failed for
async fn each<T, F, Fut>(
    backend: &Arc<Backend>,
    items: impl IntoIterator<Item = (String, T)>,
    change: F,
) -> Vec<Failure>
where
    F: Fn(Arc<Backend>, String, T) -> Fut,
    Fut: Future<Output = Result<(), Error>> + Send + 'static,
{
    let tasks = items
        .into_iter()
        .map(|(path, item)| {
            let task = tokio::spawn(change(Arc::clone(backend), path.clone(), item));
            (path, task)
        })
        .collect();

    failures(tasks).await
}

/// Waits for every task, and lists the demos they failed for, logging why
async fn failures(tasks: Vec<(String, JoinHandle<Result<(), Error>>)>) -> Vec<Failure> {
    let mut failures = Vec::new();
    for (path, task) in tasks {
        let error = match task.await {
            Ok(Ok(())) => continue,
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        log::error!("{path}: {error}");
        failures.push(Failure::of(&path, error));
    }

    failures
}

/// A receiver of the channel of `receiver` that sees its current value as seen, as a new
/// subscriber would
fn unchanged<T>(receiver: &watch::Receiver<T>) -> watch::Receiver<T> {
    let mut receiver = receiver.clone();
    receiver.mark_unchanged();

    receiver
}

/// The library's folders, as the settings have them
fn folders(settings: &Settings) -> Vec<Folder> {
    settings
        .demo_dirs
        .iter()
        .map(|dir| Folder {
            path: normalize_folder(&dir.path),
            label: dir.label.clone(),
        })
        .collect()
}

/// The paths of the library's folders, as the settings have them
fn folder_paths(settings: &Settings) -> Vec<String> {
    folders(settings)
        .into_iter()
        .map(|folder| folder.path)
        .collect()
}

/// What a search found, with its folders
fn listed(result: fragbook_core::library::SearchResult, folders: &[Folder]) -> Listed {
    Listed {
        demos: result
            .hits
            .into_iter()
            .map(|hit| ListedDemo {
                demo: hit.demo,
                folder: folders.get(hit.folder).cloned().unwrap_or_default(),
                plays: hit.plays,
            })
            .collect(),
        unanalyzed: result.unanalyzed,
        failed: result.failed,
        plays_error: result.plays_error,
    }
}

/// Applies the settings changes from `changes` to `file`, one after another, until the queue
/// closes, publishing the settings on `sender` and applying background analysis to `backend`
fn write_settings(
    mut file: SettingsFile,
    changes: &mpsc::Receiver<Change>,
    sender: &watch::Sender<Settings>,
    backend: &Backend,
) {
    for (change, reply) in changes {
        let result = file
            .update(|settings| change.apply(settings))
            .map(|()| file.settings().clone());
        if let Ok(settings) = &result {
            backend.set_background_analysis_enabled(settings.background_analysis);
            sender.send_replace(settings.clone());
        }

        // The caller may have stopped waiting
        let _unanswered = reply.send(result);
    }
}

/// Where the recordings go: the folder in RAM, `~/Videos/Fragbook`, and the note in the data
/// folder
fn system_clip_dirs() -> clip::ClipDirs {
    #[cfg(target_os = "linux")]
    let (root, output) = (
        fragbook_core::clip::root(),
        fragbook_core::clip::output_dir(),
    );
    #[cfg(not(target_os = "linux"))]
    let (root, output) = (PathBuf::new(), None);
    clip::ClipDirs {
        root,
        output,
        note: fragbook_core::paths::data_dir()
            .ok()
            .map(|dir| dir.join("clip-restore.json")),
        tf: None,
    }
}

impl Drop for Services {
    /// Writes the settings changes and the plays recorded so far, but doesn't wait for the
    /// runtime's tasks: a parse for the details view can't be canceled
    fn drop(&mut self) {
        // While the runtime runs: the recording lets TF2 go, sending the end commands over RCON
        // with a short timeout
        self.clips.quit();

        // A play is reported once it's written, but one whose report the app no longer waits
        // for may still be on its way, as one whose RCON answer hasn't come
        self.plays_in_flight.wait(PLAYS_AT_QUIT);
        self.backend.sync_plays();

        // The writer ends once the changes queued before the queue closed are written
        drop(self.settings_changes.take());
        if let Some(writer) = self.settings_writer.take()
            && writer.join().is_err()
        {
            log::error!("The settings writer panicked");
        }

        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{future::Future, time::Duration};

    use fragbook_core::plays::PlayMethod;

    use super::{InFlight, Services};
    use crate::{
        progress::AnalysisPause,
        rcon_monitor::{Failure, RconStatus, Tf2},
        request::{Reply, Request},
        settings::{Password, SettingsChange, SettingsFile},
    };

    /// TF2 isn't running
    struct Closed;

    impl Tf2 for Closed {
        fn send(
            &self,
            _command: &str,
            _password: &str,
        ) -> impl Future<Output = Result<String, Failure>> + Send {
            std::future::ready(Err(Failure::NotListening("Connection refused".into())))
        }

        fn is_listening(&self) -> impl Future<Output = Result<(), Failure>> + Send {
            std::future::ready(Err(Failure::NotListening("Connection refused".into())))
        }
    }

    fn services() -> (Services, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let services = Services::start_with(
            &dir.path().join("cache"),
            &dir.path().join("library.db"),
            &dir.path().join("plays.db"),
            dir.path().join("settings.json"),
            Closed,
            super::clip::ClipDirs {
                root: dir.path().join("clips"),
                output: Some(dir.path().join("videos")),
                note: Some(dir.path().join("clip-restore.json")),
                tf: None,
            },
        )
        .unwrap();

        (services, dir)
    }

    /// Waits for `future` from the test's thread, which isn't one of the runtime's
    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// Waits for `receiver`'s value to pass `done`, for at most 10 s
    fn wait_for<T>(mut receiver: tokio::sync::watch::Receiver<T>, done: impl Fn(&T) -> bool) {
        let waited = block_on(async move {
            tokio::time::timeout(Duration::from_secs(10), receiver.wait_for(done))
                .await
                .is_ok()
        });

        assert!(waited);
    }

    /// Another window records a clip, holding the clips' lock: a play, which would take TF2 off
    /// it, is refused
    #[cfg(target_os = "linux")]
    #[test]
    fn test_no_play_while_another_window_records() {
        let (services, dir) = services();
        let elsewhere = fragbook_core::clip::Lock::take(&dir.path().join("clips")).unwrap();
        let path = dir.path().join("a.dem").to_str().unwrap().to_owned();
        let reply = block_on(services.run(Request::PlayDemo { path })).unwrap();
        assert!(
            matches!(
                &reply,
                Reply::PlayDemo { played: Err(error), recorded: None, .. }
                    if error == crate::clip::RECORDING_ELSEWHERE
            ),
            "{reply:?}"
        );
        drop(elsewhere);
    }

    /// The demo a clip records from is neither renamed nor deleted meanwhile, whichever page
    /// asks, as TF2 plays it through a link to its path: of a batch, the others are deleted
    #[cfg(target_os = "linux")]
    #[test]
    fn test_the_demo_a_clip_records_from_stays() {
        use std::path::Path;

        use crate::{
            batch::Failure,
            clip::{ClipState, ClipStatus, RECORDING_FROM},
        };

        let (services, dir) = services();
        let demo = |name: &str| {
            let path = dir.path().join(name).to_str().unwrap().to_owned();
            std::fs::write(&path, b"").unwrap();
            path
        };
        let (recorded, other) = (demo("a.dem"), demo("b.dem"));
        let publish = |state| {
            services.clips.publish(ClipStatus {
                generation: 1,
                demo: recorded.clone(),
                state,
                ..ClipStatus::default()
            });
        };
        publish(ClipState::Recording {
            frames: 0,
            expected: 60,
        });
        let run = |request| block_on(services.run(request)).unwrap();
        let refused = Err(RECORDING_FROM.to_owned());

        let new_path = dir.path().join("c.dem").to_str().unwrap().to_owned();
        let reply = run(Request::Rename {
            path: recorded.clone(),
            new_path,
        });
        assert!(
            matches!(&reply, Reply::Renamed { result, .. } if *result == refused),
            "{reply:?}"
        );
        let delete = || Request::Delete {
            path: recorded.clone(),
            trash: false,
        };
        let reply = run(delete());
        assert!(
            matches!(&reply, Reply::Deleted { result, .. } if *result == refused),
            "{reply:?}"
        );
        let reply = run(Request::DeleteEach {
            paths: vec![recorded.clone(), other.clone()],
            trash: false,
        });
        let Reply::Batch(failures) = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(
            failures,
            [Failure::of(&recorded, RECORDING_FROM.to_owned())]
        );
        assert!(Path::new(&recorded).exists());
        assert!(!Path::new(&other).exists());

        // By another path to the same file, as one with `..` from a terminal
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let roundabout = dir.path().join("sub/../a.dem").to_str().unwrap().to_owned();
        let reply = run(Request::Delete {
            path: roundabout,
            trash: false,
        });
        assert!(
            matches!(&reply, Reply::Deleted { result, .. } if *result == refused),
            "{reply:?}"
        );
        assert!(Path::new(&recorded).exists());

        // Once the recording has ended
        publish(ClipState::Canceled);
        let reply = run(delete());
        assert!(
            matches!(&reply, Reply::Deleted { result: Ok(()), .. }),
            "{reply:?}"
        );
        assert!(!Path::new(&recorded).exists());
    }

    #[test]
    fn test_settings_changes_are_published_and_saved() {
        let (services, dir) = services();
        let receiver = services.settings();

        let saved = block_on(services.update_settings(SettingsChange::SkipTrash(true))).unwrap();

        assert!(saved.skip_trash);
        assert!(receiver.borrow().skip_trash);
        let on_disk = SettingsFile::load(dir.path().join("settings.json")).unwrap();
        assert!(on_disk.settings().skip_trash);
    }

    #[test]
    fn test_settings_changes_apply_in_order() {
        let (services, dir) = services();

        let changes: Vec<_> = (0..200)
            .map(|change| {
                services.update_settings(SettingsChange::RconPassword(
                    format!("password {change}").into(),
                ))
            })
            .collect();
        let results = block_on(async {
            let mut results = Vec::new();
            for change in changes {
                results.push(change.await.unwrap().rcon_password);
            }
            results
        });

        assert_eq!(results.last().map(Password::as_str), Some("password 199"));
        assert_eq!(
            services.settings().borrow().rcon_password.as_str(),
            "password 199"
        );
        let on_disk = SettingsFile::load(dir.path().join("settings.json")).unwrap();
        assert_eq!(on_disk.settings().rcon_password.as_str(), "password 199");
    }

    #[test]
    fn test_drop_writes_the_changes_made() {
        let (services, dir) = services();

        drop(services.update_settings(SettingsChange::SkipTrash(true)));
        drop(services);

        let on_disk = SettingsFile::load(dir.path().join("settings.json")).unwrap();
        assert!(on_disk.settings().skip_trash);
    }

    #[test]
    fn test_first_launch() {
        let (services, _dir) = services();
        assert!(services.is_first_launch());
        // No ping until the question is answered
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*services.rcon_status().borrow(), RconStatus::Unknown);
        assert_eq!(
            *services.analysis_pause().borrow(),
            Some(AnalysisPause::WaitingForFirstPing)
        );

        block_on(services.update_settings(SettingsChange::EndFirstLaunch {
            import: None,
            tf2_demo_dir: None,
        }))
        .unwrap();

        assert!(!services.is_first_launch());
        // TF2 isn't running, so analysis resumes at the first ping
        wait_for(services.analysis_pause(), Option::is_none);
        assert_eq!(
            *services.rcon_status().borrow(),
            RconStatus::Failed("Connection refused".into())
        );
    }

    #[test]
    fn test_backend_runs_on_the_runtime() {
        let (services, dir) = services();
        let backend = std::sync::Arc::clone(&services.backend);
        let folder = dir.path().to_str().unwrap().to_owned();

        // On its blocking pool, which a runtime without one would panic for
        let tags = block_on(services.spawn(async move { backend.known_tags(vec![folder]).await }))
            .unwrap()
            .unwrap();

        assert_eq!(tags, Vec::<String>::new());
    }

    #[test]
    fn test_plays_through_the_services() {
        use std::io::Read;

        let (services, dir) = services();
        // The fixture demo's header, which is all a play reads of it
        let mut header = vec![0; 4096];
        std::fs::File::open("../core/src/tests/data/demos/test_demo.dem")
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        let path = dir.path().join("a.dem").to_str().unwrap().to_owned();
        std::fs::write(&path, header).unwrap();
        let run = |request| block_on(services.run(request)).unwrap();
        let count = |run: &dyn Fn(Request) -> Reply| match run(Request::PlayStats {
            generation: 1,
            path: path.clone(),
        }) {
            Reply::PlayStats {
                result: Ok(stats), ..
            } => stats.count,
            reply => panic!("{reply:?}"),
        };

        let reply = run(Request::RecordPlay {
            path: path.clone(),
            method: PlayMethod::CopiedCommand,
        });
        assert!(
            matches!(reply, Reply::PlayRecorded { result: Ok(()), .. }),
            "{reply:?}"
        );
        assert_eq!(count(&run), 1);

        let reply = run(Request::MarkPlayed {
            paths: vec![path.clone(), "/nowhere/missing.dem".into()],
            played: false,
        });
        let Reply::Marked {
            played: false,
            result: Ok(failures),
        } = reply
        else {
            panic!("{reply:?}")
        };
        let names: Vec<_> = failures
            .iter()
            .map(|failure| failure.name.as_str())
            .collect();
        assert_eq!(names, ["missing"]);
        assert_eq!(count(&run), 0);
    }

    /// Tag and bookmark edits apply to the sidecar as it is when they run, so that what another
    /// window or TF2 wrote since the page read the demo stays
    #[test]
    fn test_edits_keep_what_changed_meanwhile() {
        use std::io::Read;

        use fragbook_core::demo::{DemoEvent, DemoEventType};

        use crate::bookmarks::{CHANGED_MEANWHILE, EventEdit};

        let (services, dir) = services();
        let mut header = vec![0; 4096];
        std::fs::File::open("../core/src/tests/data/demos/test_demo.dem")
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        let path = dir.path().join("a.dem").to_str().unwrap().to_owned();
        std::fs::write(&path, header).unwrap();
        let json = dir.path().join("a.json");
        let run = |request| block_on(services.run(request)).unwrap();
        let bookmark = |value: &str, tick| DemoEvent {
            name: DemoEventType::Bookmark,
            value: value.into(),
            tick,
        };
        let sidecar = || {
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
            (value.get("events").cloned(), value.get("tags").cloned())
        };

        // Read by the page, then changed by another window
        assert!(matches!(
            run(Request::Demo {
                generation: 1,
                path: path.clone()
            }),
            Reply::Demo { result: Ok(_), .. }
        ));
        std::fs::write(
            &json,
            r#"{"events": [{"name": "Bookmark", "value": "theirs", "tick": 50}], "tags": ["pub"]}"#,
        )
        .unwrap();

        let reply = run(Request::EditEvents {
            path: path.clone(),
            edit: EventEdit::Add(bookmark("mine", 100)),
        });
        assert!(
            matches!(reply, Reply::EventsSet { result: Ok(()), .. }),
            "{reply:?}"
        );
        let reply = run(Request::EditTags {
            path: path.clone(),
            changes: vec![("scrim".into(), true)],
        });
        assert!(
            matches!(reply, Reply::TagsSet { result: Ok(()), .. }),
            "{reply:?}"
        );
        let reply = run(Request::EditTagsOfEach {
            paths: vec![path.clone(), "/nowhere/missing.dem".into()],
            changes: vec![("pub".into(), false)],
        });
        let Reply::Batch(failures) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(failures.len(), 1);
        assert_eq!(
            sidecar(),
            (
                Some(serde_json::json!([
                    { "name": "Bookmark", "value": "theirs", "tick": 50 },
                    { "name": "Bookmark", "value": "mine", "tick": 100 },
                ])),
                Some(serde_json::json!(["scrim"])),
            )
        );

        // An edit of a bookmark gone meanwhile changes nothing
        let before = std::fs::read(&json).unwrap();
        let reply = run(Request::EditEvents {
            path: path.clone(),
            edit: EventEdit::Delete(bookmark("gone", 1)),
        });
        let Reply::EventsSet {
            result: Err(error), ..
        } = reply
        else {
            panic!("{reply:?}")
        };
        assert_eq!(error, CHANGED_MEANWHILE);
        assert_eq!(std::fs::read(&json).unwrap(), before);
    }

    #[test]
    fn test_quitting_waits_for_plays_on_their_way() {
        let in_flight = InFlight::default();
        let guard = in_flight.start();
        let start = std::time::Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(guard);
        });

        in_flight.wait(Duration::from_secs(10));
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(200), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");

        // With none, at once; and for at most the time given
        in_flight.wait(Duration::from_secs(10));
        let _stuck = in_flight.start();
        let start = std::time::Instant::now();
        in_flight.wait(Duration::from_millis(100));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn test_drop_doesnt_wait_for_tasks() {
        let (services, _dir) = services();
        services.spawn(async { tokio::time::sleep(Duration::from_secs(3600)).await });

        let start = std::time::Instant::now();
        drop(services);

        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
