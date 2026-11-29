//! The recording of a clip, one at a time, for [`Services`](super::Services)
//!
//! A recording starts in this order: the clips' lock is taken, which every change of the note of
//! TF2's settings is made under, as other instances share it and TF2; a note a recording left is
//! applied (after a `disconnect` if TF2 refuses it), so that the settings read next are the
//! user's; they're read over RCON and the note written, before anything changes; the recording is
//! made ready (the session, the `.vdm`, the guard), holding the lock, and put in the slot before
//! anything else is awaited, so that quitting finds it; TF2 is unmuted if it mutes in the
//! background, after a `disconnect` from the demo or server it may be on, which it refuses the
//! setting on, and the recording refused if it still won't be; and then it plays the demo. Each
//! step looks first whether the recording was let go, and the start holds `Slot::sending`
//! meanwhile.
//!
//! However it ends, the recording sends the end commands itself, through the stop hook here,
//! which then, once a start still sending is done, puts back what the note still finds, and
//! deletes the note once TF2 has it all back. A note left over is applied when RCON connects, and
//! every 30 s while it stays connected, while no instance records.

use std::{path::PathBuf, pin::Pin, sync::Arc};

use tokio::{runtime::Handle, sync::watch};

use crate::{
    clip::{ClipResolution, ClipState, ClipStatus},
    request::{Reply, TickInterval},
};

/// Where the recordings go
#[derive(Clone, Debug)]
pub(crate) struct ClipDirs {
    /// The folder in RAM, which `tf/fragbook-clips` links to
    pub root: PathBuf,
    /// Where clips are saved
    pub output: Option<PathBuf>,
    /// The note of TF2's settings to put back
    pub note: Option<PathBuf>,
    /// TF2's `tf` folder, for tests: else Steam's libraries are searched for TF2
    pub tf: Option<PathBuf>,
}

/// A command's answer from TF2
pub(crate) type Answer = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// Sends a command to TF2 with a password: over RCON, or a fake in tests
pub(crate) type SendCommand = Arc<dyn Fn(String, String) -> Answer + Send + Sync>;

/// `tf2`'s commands, as a [`SendCommand`]
pub(crate) fn send_command(tf2: Arc<impl crate::rcon_monitor::Tf2>) -> SendCommand {
    Arc::new(move |command, password| {
        let tf2 = Arc::clone(&tf2);
        Box::pin(async move { tf2.send(&command, &password).await })
    })
}

/// A clip to record, as the request has it
pub(crate) struct ClipRequest {
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub interval_per_tick: TickInterval,
    pub last_tick: u32,
    pub follow: Option<String>,
    pub resolution: ClipResolution,
}

#[cfg(target_os = "linux")]
pub(crate) use linux::Clips;

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        fs, io,
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex, MutexGuard, PoisonError,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    use fragbook_core::{
        clip::{
            self, Config, Lock, Note, OnStatus, Outcome, Recording, Settings, Started, Status,
            StopHook, Tf2Source,
        },
        steam,
    };

    use super::{ClipDirs, ClipRequest, ClipState, ClipStatus, Handle, Reply, SendCommand, watch};
    use crate::{play, rcon_monitor::RconStatus};

    /// How long the end commands get at quit: TF2 doesn't answer while it loads a map, and the
    /// `.vdm` and the note put things back then anyway
    const STOP_AT_QUIT: Duration = Duration::from_secs(4);

    /// How long they get otherwise
    const STOP: Duration = Duration::from_secs(30);

    /// How often a note left over is tried again while RCON is connected
    const RESTORE_AGAIN: Duration = Duration::from_secs(30);

    /// What makes a recording ready: [`Recording::start`], or a stand-in in tests, as it needs
    /// ffmpeg
    pub(crate) type Starter =
        Arc<dyn Fn(Config, Lock, StopHook, OnStatus) -> Result<Started, clip::Error> + Send + Sync>;

    struct Slot {
        /// The recording that runs or ran last, with its generation
        recording: Mutex<Option<(u64, Recording)>>,
        quitting: AtomicBool,
        generation: AtomicU64,
        status: watch::Sender<ClipStatus>,
        dirs: ClipDirs,
        tf2: SendCommand,
        start: Starter,
        /// Held by a start while it sends TF2 its commands, which the release waits for before
        /// it reads back what to put back: a command already on its way when the recording was
        /// let go would otherwise land after
        sending: tokio::sync::Mutex<()>,
        /// Whether the clean-up at startup is done, which holds the clips' lock meanwhile
        cleaned: watch::Receiver<bool>,
        /// Whether a recording moves TF2's sound streams back where they played (`clip::audio`),
        /// which tests leave out, as it acts on the desktop's sound server
        moves_sound: bool,
    }

    impl Slot {
        /// TF2's answer to `command`
        fn send(&self, command: &str, password: &str) -> super::Answer {
            (self.tf2)(command.to_owned(), password.to_owned())
        }

        fn recording(&self) -> MutexGuard<'_, Option<(u64, Recording)>> {
            self.recording
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        }

        /// Whether a recording runs
        fn is_running(&self) -> bool {
            self.recording()
                .as_ref()
                .is_some_and(|(_, recording)| !recording.is_finished())
        }

        /// Runs `act` on the recording of `generation`, if it's still the slot's, runs and wasn't
        /// let go
        fn with_own<T>(&self, generation: u64, act: impl FnOnce(&Recording) -> T) -> Option<T> {
            match &*self.recording() {
                Some((own, recording))
                    if *own == generation && !recording.is_finished() && !recording.is_let_go() =>
                {
                    Some(act(recording))
                }
                _ => None,
            }
        }

        fn set_state(&self, generation: u64, state: ClipState) {
            self.status.send_if_modified(|status| {
                // A status of a recording before the last
                if status.generation != generation || status.state == state {
                    return false;
                }
                // Only its end follows a cancel, not the progress the recorder had on its way
                if status.state == ClipState::Canceling && !state.is_finished() {
                    return false;
                }
                status.state = state;
                true
            });
        }

        /// The note's path, or an error to show
        fn note_path(&self) -> Result<&Path, String> {
            self.dirs
                .note
                .as_deref()
                .ok_or_else(|| "Fragbook's data folder isn't known".to_owned())
        }

        /// Takes the clips' lock, which every note's change is made under: another instance may
        /// be recording. The clean-up at startup holds it too, which this waits for.
        async fn lock(&self) -> Result<Lock, clip::Error> {
            // Ended without saying, it's done
            let _ = self.cleaned.clone().wait_for(|cleaned| *cleaned).await;
            let root = self.dirs.root.clone();
            tokio::task::spawn_blocking(move || Lock::take(&root))
                .await
                .map_err(|_panicked| clip::Error::Panicked)?
        }
    }

    /// The recording that runs, if one does
    pub(crate) struct Clips {
        slot: Arc<Slot>,
        status: watch::Receiver<ClipStatus>,
    }

    impl Clips {
        /// Starts with nothing recording, and lets go of what a recording that didn't end left
        pub(crate) fn new(handle: &Handle, dirs: ClipDirs, tf2: SendCommand) -> Self {
            Self::with_starter(handle, dirs, tf2, Arc::new(Recording::start), true)
        }

        pub(crate) fn with_starter(
            handle: &Handle,
            dirs: ClipDirs,
            tf2: SendCommand,
            start: Starter,
            moves_sound: bool,
        ) -> Self {
            let (sender, status) = watch::channel(ClipStatus::default());
            let (clean, cleaned) = watch::channel(false);
            if let Some(output) = dirs.output.clone() {
                let root = dirs.root.clone();
                // It takes the clips' lock, so a recording started meanwhile waits for it
                handle.spawn_blocking(move || {
                    clip::clean_up(&root, &output);
                    let _ = clean.send(true);
                });
            } else {
                let _ = clean.send(true);
            }
            let slot = Arc::new(Slot {
                recording: Mutex::default(),
                quitting: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                status: sender,
                dirs,
                tf2,
                start,
                sending: tokio::sync::Mutex::new(()),
                cleaned,
                moves_sound,
            });
            Self { slot, status }
        }

        pub(crate) fn status(&self) -> watch::Receiver<ClipStatus> {
            self.status.clone()
        }

        pub(crate) fn is_running(&self) -> bool {
            self.slot.is_running()
        }

        /// Records the clip, and returns whether it started
        pub(crate) fn record(
            &self,
            request: ClipRequest,
            password: String,
        ) -> impl Future<Output = Reply> + Send + 'static {
            let slot = Arc::clone(&self.slot);
            async move { Reply::ClipStarted(record(slot, request, password).await) }
        }

        pub(crate) fn cancel(&self) {
            if let Some((generation, recording)) = &*self.slot.recording()
                && !recording.is_finished()
            {
                self.slot.set_state(*generation, ClipState::Canceling);
                recording.cancel();
            }
        }

        /// Puts back what a recording that didn't end left changed, once RCON connects and every
        /// 30 s while it stays connected, with no recording running in any instance
        pub(crate) fn restore_on_connect(
            &self,
            handle: &Handle,
            mut rcon: watch::Receiver<RconStatus>,
            password: impl Fn() -> String + Send + 'static,
        ) {
            let slot = Arc::clone(&self.slot);
            handle.spawn(async move {
                loop {
                    // A change, or the time to try again
                    if let Ok(Err(_closed)) =
                        tokio::time::timeout(RESTORE_AGAIN, rcon.changed()).await
                    {
                        return;
                    }
                    let connected = rcon.borrow_and_update().is_connected();
                    let pending = slot.note_path().is_ok_and(Path::exists);
                    if connected && pending && !slot.is_running() {
                        restore(&slot, &password()).await;
                    }
                }
            });
        }

        /// At quit: cancels the recording, and waits until TF2 is let go, which sends the end
        /// commands with a short timeout
        pub(crate) fn quit(&self) {
            self.slot.quitting.store(true, Ordering::SeqCst);
            // Taken out first, as its status callback mustn't wait on the slot as it ends
            let recording = self.slot.recording().take();
            drop(recording);
        }
    }

    async fn record(slot: Arc<Slot>, request: ClipRequest, password: String) -> Result<(), String> {
        const BUSY: &str = "Another clip is being recorded";
        const LET_GO: &str = "The clip was canceled";

        if slot.is_running() {
            return Err(BUSY.into());
        }
        let output_dir = slot
            .dirs
            .output
            .clone()
            .ok_or("The videos folder isn't known")?;
        let note_path = slot.note_path()?.to_owned();
        // The link TF2 plays is made to it
        let demo = std::path::absolute(&request.path).map_err(|error| error.to_string())?;

        let tf_dir = tf_dir(&slot).await?;

        // Held from here on, by the recording once it starts
        let lock = slot.lock().await.map_err(|error| match error {
            clip::Error::Busy => BUSY.to_owned(),
            error => error.to_string(),
        })?;
        let settings = read_tf2(&slot, &note_path, &password).await?;

        let generation = slot.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let config = Config {
            demo,
            tf_dir,
            output_dir,
            start: request.start,
            end: request.end.min(request.last_tick),
            interval_per_tick: request.interval_per_tick.0,
            settings,
            root: slot.dirs.root.clone(),
            tf2: Tf2Source::Find,
            timeouts: clip::Timeouts::default(),
            follow: request.follow,
            max_height: request.resolution.max_height(),
        };
        let demo = {
            let slot = Arc::clone(&slot);
            let path = request.path.clone();
            let password = password.clone();
            let note_path = note_path.clone();
            tokio::task::spawn_blocking(move || {
                start(&slot, config, lock, generation, path, &note_path, password)
            })
            .await
            .map_err(|error| error.to_string())?
        }?;
        // Taken once the recording is in the slot, so that its release, as Fragbook quits while
        // the recording's made ready, doesn't wait for this start, which waits for that
        let _sending = slot.sending.lock().await;

        // Every step from here lets the recording go if it fails, and stops if it was let go
        let fail = |error: String, refused: bool| {
            slot.with_own(generation, |recording| {
                if refused {
                    recording.refused();
                } else {
                    recording.cancel();
                }
            });
            Err(error)
        };
        // Before the unmute, which takes TF2 off a server it's on: not for a demo it can't play
        let command = match play::playdemo_command(&demo.to_string_lossy()) {
            Ok(command) => command,
            Err(error) => return fail(error.to_string(), true),
        };
        match ready_tf2(&slot, generation, &settings, &password).await {
            Ok(()) => {}
            Err(Stopped::LetGo) => return Err(LET_GO.into()),
            Err(Stopped::Failed(error)) => return fail(error, true),
        }
        // From here TF2 may play it, which the release then `disconnect`s from
        if slot
            .with_own(generation, Recording::playdemo_sent)
            .is_none()
        {
            return Err(LET_GO.into());
        }
        match slot.send(&command, &password).await {
            Ok(answer) if play::started(&answer) => {
                slot.with_own(generation, Recording::playing);
                Ok(())
            }
            Ok(answer) => fail(play::refusal(&answer), true),
            Err(error) => fail(error, false),
        }
    }

    /// TF2's `tf` folder
    async fn tf_dir(slot: &Slot) -> Result<PathBuf, String> {
        if let Some(tf_dir) = &slot.dirs.tf {
            return Ok(tf_dir.clone());
        }
        tokio::task::spawn_blocking(steam::get_tf2_dir)
            .await
            .map_err(|error| error.to_string())?
            .map(|dir| PathBuf::from(dir).join("tf"))
            .map_err(|error| match error {
                steam::TF2DirError::SteamNotFound => "Steam wasn't found".to_owned(),
                steam::TF2DirError::Tf2NotFound => {
                    "TF2 wasn't found in Steam's libraries".to_owned()
                }
            })
    }

    /// TF2's settings, as the user has them, read under the clips' lock before anything changes
    async fn read_tf2(slot: &Slot, note_path: &Path, password: &str) -> Result<Settings, String> {
        // What the last recording left, which the settings read next would otherwise take for
        // the user's. TF2 refuses some of it while it plays a demo or is on a server, which the
        // recording would leave anyway.
        if let Err(error) = apply_note(slot, note_path, password).await {
            log::info!("Putting back what the last clip left once TF2 is disconnected: {error}");
            slot.send("disconnect", password).await?;
            apply_note(slot, note_path, password)
                .await
                .map_err(|error| {
                    format!("TF2's settings from the last clip couldn't be put back: {error}")
                })?;
        }
        let answer = slot.send(clip::READ_COMMAND, password).await?;
        let settings = read_settings(&answer)?;
        if settings.is_silent() {
            return Err(
                "TF2's volume is 0, so the clip would have no sound: turn it up first".into(),
            );
        }
        Ok(settings)
    }

    /// Why a start's step stopped it
    enum Stopped {
        /// The recording was let go meanwhile
        LetGo,
        Failed(String),
    }

    /// Gets TF2 ready for the recording of `generation`, before it plays the demo: `disconnect`s
    /// it, as it doesn't take the unmute while it plays a demo or is on a server, which
    /// `playdemo` would leave anyway, and unmutes it in the background. Each step looks first
    /// whether the recording is still its own: one let go has put TF2's settings back, or does
    /// once this start ends.
    async fn ready_tf2(
        slot: &Arc<Slot>,
        generation: u64,
        settings: &Settings,
        password: &str,
    ) -> Result<(), Stopped> {
        let own = || slot.with_own(generation, |_| ()).ok_or(Stopped::LetGo);
        if let Some(unmute) = settings.unmute_command() {
            own()?;
            // A command of its own, so that the unmute comes as TF2 plays nothing
            slot.send("disconnect", password)
                .await
                .map_err(Stopped::Failed)?;
            own()?;
            unmute_where_it_plays(slot, generation, unmute, password)
                .await
                .map_err(Stopped::Failed)?;
        }
        Ok(())
    }

    /// Unmutes TF2 in the background with `unmute` and then [`clip::RESTART_SOUND`], which opens
    /// TF2's sound again on the default output, rather than the one the user picked for it, as the
    /// demo's load may again, so each new stream is moved back there until the first frame.
    ///
    /// TF2 refuses the setting while it plays a demo or is on a server, so the start
    /// `disconnect`s it first: the clip's `playdemo` would leave either anyway. It answers a
    /// setting it refused too, so the restart waits until it's read back taken, and the
    /// recording is refused if it isn't, rather than made silent: a restart's stream wouldn't be
    /// moved back.
    async fn unmute_where_it_plays(
        slot: &Arc<Slot>,
        generation: u64,
        unmute: &str,
        password: &str,
    ) -> Result<(), String> {
        let placement = if slot.moves_sound {
            // pactl, which a sound server that doesn't answer would hold up
            tokio::time::timeout(
                Duration::from_secs(5),
                tokio::task::spawn_blocking(clip::audio::tf2_placement),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
        } else {
            None
        };
        slot.send(unmute, password).await?;
        let answer = slot.send(clip::READ_COMMAND, password).await?;
        check_unmuted(&read_settings(&answer)?)?;
        slot.send(clip::RESTART_SOUND, password).await?;
        if let Some(placement) = placement {
            let slot = Arc::clone(slot);
            tokio::task::spawn_blocking(move || {
                let started = || {
                    let status = slot.status.borrow();
                    status.generation != generation || status.state != ClipState::Starting
                };
                clip::audio::keep(placement, started, Duration::from_mins(3));
            });
        }
        Ok(())
    }

    /// Writes the note and makes the recording ready, holding `lock`, in the slot: on the
    /// blocking pool. Returns the link TF2 is to play.
    fn start(
        slot: &Arc<Slot>,
        config: Config,
        lock: Lock,
        generation: u64,
        demo: String,
        note_path: &Path,
        password: String,
    ) -> Result<PathBuf, String> {
        if slot.quitting.load(Ordering::SeqCst) {
            return Err("Fragbook is quitting".into());
        }
        fs::create_dir_all(&config.output_dir)
            .map_err(|error| format!("Could not make {}: {error}", config.output_dir.display()))?;

        let note = Note::new(&config.settings, config.follow.is_some());
        note.save(note_path)
            .map_err(|error| format!("Could not keep TF2's settings: {error}"))?;

        slot.status.send_replace(ClipStatus {
            generation,
            demo,
            state: ClipState::Starting,
            slow_in_background: config.settings.engine_no_focus_sleep > 0.0,
        });
        let stopped = Arc::clone(slot);
        let stop_note = note_path.to_owned();
        let stop = Box::new(move |commands: String| {
            stop_tf2(&stopped, &commands, &password, &stop_note);
        });
        let statuses = Arc::downgrade(slot);
        let on_status = Arc::new(move |status: Status| {
            if let Some(slot) = statuses.upgrade() {
                slot.set_state(generation, state_of(status));
            }
        });

        let started = match (slot.start)(config, lock, stop, on_status) {
            Ok(started) => started,
            Err(error) => {
                // This start wrote it, under the lock, and changed nothing
                let _ = fs::remove_file(note_path);
                // The reply tells why
                slot.set_state(generation, ClipState::Idle);
                return Err(error.to_string());
            }
        };
        let mut recording = slot.recording();
        if slot.quitting.load(Ordering::SeqCst) {
            drop(recording);
            // Its drop lets TF2 go, which sends the end commands
            drop(started.recording);
            return Err("Fragbook is quitting".into());
        }
        // The last one, which has ended, as the lock was free
        let last = recording.replace((generation, started.recording));
        drop(recording);
        drop(last);
        Ok(started.demo)
    }

    /// The stop hook: sends the end commands, then puts back what the note still finds as the
    /// recording set it (TF2 answers a command it refused too), once a start still sending is
    /// done, and deletes the note once TF2 has it all back. It runs on the recorder's thread, with a runtime of its
    /// own, as the app's may be shutting down, and gives up 4 s after a quit begins.
    fn stop_tf2(slot: &Slot, commands: &str, password: &str, note: &Path) {
        let started = Instant::now();
        let left = || {
            let timeout = if slot.quitting.load(Ordering::SeqCst) {
                STOP_AT_QUIT
            } else {
                STOP
            };
            timeout.saturating_sub(started.elapsed())
        };
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                log::error!("Could not end the recording: {error}");
                return;
            }
        };
        let answered = runtime.block_on(async {
            let send = slot.send(commands, password);
            tokio::pin!(send);
            loop {
                let left = left();
                if left.is_zero() {
                    log::warn!("TF2 didn't answer the end of the recording");
                    return false;
                }
                // Looked at again every 100 ms, for a quit beginning meanwhile
                match tokio::time::timeout(left.min(Duration::from_millis(100)), &mut send).await {
                    Ok(Ok(_answer)) => return true,
                    Ok(Err(error)) => {
                        log::warn!("TF2 didn't take the end of the recording: {error}");
                        return false;
                    }
                    Err(_elapsed) => {}
                }
            }
        });
        if !answered {
            return;
        }
        let put_back = runtime.block_on(async {
            // A start still sending finds the recording let go at its next step
            let Ok(_sending) = tokio::time::timeout(left(), slot.sending.lock()).await else {
                return Err("the start of the recording didn't end".to_owned());
            };
            tokio::time::timeout(left(), apply_note(slot, note, password))
                .await
                .map_err(|_elapsed| "TF2 didn't answer for its settings".to_owned())?
        });
        // Kept, and applied once TF2 takes it
        if let Err(error) = put_back {
            log::warn!("TF2's settings aren't all back yet, which is tried again: {error}");
        }
    }

    /// The commands that would still put back what `note` says, by the settings TF2 has now
    async fn left_to_put_back(
        slot: &Slot,
        note: &Note,
        password: &str,
    ) -> Result<Option<String>, String> {
        let answer = slot.send(clip::READ_COMMAND, password).await?;
        Ok(note.commands(&read_settings(&answer)?))
    }

    /// TF2's settings in its `answer` to [`clip::READ_COMMAND`], or the error that says they
    /// couldn't be read, with the answer logged
    fn read_settings(answer: &str) -> Result<Settings, String> {
        Settings::parse(answer).ok_or_else(|| {
            log::warn!("TF2's settings couldn't be read from its answer: {answer:?}");
            "TF2's settings couldn't be read".to_owned()
        })
    }

    /// Whether TF2 took the unmute, by `settings` read back after it, which it answers when it
    /// refuses it too: a TF2 still muted in the background would make the clip silent
    fn check_unmuted(settings: &Settings) -> Result<(), String> {
        match settings.unmute_command() {
            None => Ok(()),
            Some(_) => Err("TF2 didn't unmute, so the clip would be silent".to_owned()),
        }
    }

    /// Puts back what the note at `path` says, where TF2 still has it as the recording set it,
    /// and deletes it once TF2 has them back. Under the clips' lock.
    ///
    /// # Errors
    /// If TF2 couldn't be asked or told, or didn't take them
    async fn apply_note(slot: &Slot, path: &Path, password: &str) -> Result<(), String> {
        let note = {
            let path = path.to_owned();
            tokio::task::spawn_blocking(move || Note::load(&path))
                .await
                .map_err(|error| error.to_string())?
        };
        let note = match note {
            Ok(Some(note)) => note,
            Ok(None) => return Ok(()),
            // Not one this version can read: what it held can't be put back, but is kept
            Err(error) => {
                let aside = path.with_extension("json.unreadable");
                log::warn!(
                    "Setting {} aside as {}, which can't be read: {error}",
                    path.display(),
                    aside.display()
                );
                let _ = fs::rename(path, &aside);
                return Ok(());
            }
        };
        if let Some(commands) = left_to_put_back(slot, &note, password).await? {
            log::info!("Putting back TF2's settings that a recording changed: {commands}");
            let answer = slot.send(&commands, password).await?;
            // It answers a command it refused too
            if left_to_put_back(slot, &note, password).await?.is_some() {
                let answer = answer.trim();
                return Err(if answer.is_empty() {
                    "TF2 didn't take them".to_owned()
                } else {
                    format!("TF2 answered “{answer}”")
                });
            }
        }
        fs::remove_file(path).or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error.to_string())
            }
        })
    }

    /// Applies a note left over, unless a recording runs in any instance, or one of this
    /// instance still starts: its release puts back what it sends
    async fn restore(slot: &Slot, password: &str) {
        let Ok(path) = slot.note_path() else {
            return;
        };
        let Ok(_sending) = slot.sending.try_lock() else {
            return;
        };
        let Ok(_lock) = slot.lock().await else {
            return;
        };
        if let Err(error) = apply_note(slot, path, password).await {
            log::warn!("Could not put back TF2's settings: {error}");
        }
    }

    fn state_of(status: Status) -> ClipState {
        match status {
            Status::Starting => ClipState::Starting,
            Status::Recording { frames, expected } => ClipState::Recording { frames, expected },
            Status::Encoding => ClipState::Encoding,
            Status::Finished(Outcome::Saved(path)) => {
                ClipState::Saved(path.to_string_lossy().into_owned())
            }
            Status::Finished(Outcome::Canceled) => ClipState::Canceled,
            Status::Finished(Outcome::Failed(error)) => ClipState::Failed(error),
        }
    }

    #[cfg(test)]
    #[expect(
        clippy::indexing_slicing,
        reason = "tests, which check the lengths they index"
    )]
    mod tests {
        use std::{
            collections::BTreeMap,
            fmt::Write as _,
            path::{Path, PathBuf},
            sync::{
                Arc, Mutex,
                atomic::{AtomicBool, Ordering},
            },
            time::{Duration, Instant},
        };

        use fragbook_core::clip::{self, Config, Lock, Note, Recording, Settings};
        use tempfile::TempDir;

        use super::{Clips, Starter, check_unmuted, restore, stop_tf2};
        use crate::{
            clip::{ClipResolution, ClipState},
            request::{Reply, TickInterval},
            services::clip::{ClipDirs, ClipRequest, SendCommand},
        };

        /// A command's hook in [`FakeTf2`]
        type Hook = Arc<dyn Fn(&str) + Send + Sync>;

        /// A TF2 that answers what its settings are, takes the ones it's sent, and refuses the
        /// commands that hold `refuse`. While it plays a demo, until `disconnect`, it refuses
        /// `snd_mute_losefocus` with an answer, as TF2 does.
        #[derive(Default)]
        struct FakeTf2 {
            settings: Mutex<BTreeMap<&'static str, String>>,
            sent: Mutex<Vec<String>>,
            refuse: Mutex<Option<&'static str>>,
            playing: Mutex<bool>,
            /// Runs on each command as it comes, before it's answered
            hook: Mutex<Option<Hook>>,
        }

        impl FakeTf2 {
            fn new(host_framerate: &str, snd_mute_losefocus: &str, volume: &str) -> Arc<Self> {
                let fake = Self::default();
                *fake.settings.lock().unwrap() = BTreeMap::from([
                    ("host_framerate", host_framerate.to_owned()),
                    ("snd_mute_losefocus", snd_mute_losefocus.to_owned()),
                    ("engine_no_focus_sleep", "0".to_owned()),
                    ("volume", volume.to_owned()),
                    ("spec_autodirector", "1".to_owned()),
                    ("cl_spec_carrieditems", "0".to_owned()),
                ]);
                Arc::new(fake)
            }

            fn answer(&self, command: &str) -> Result<String, String> {
                let hook = self.hook.lock().unwrap().clone();
                if let Some(hook) = hook {
                    hook(command);
                }
                self.sent.lock().unwrap().push(command.to_owned());
                if self
                    .refuse
                    .lock()
                    .unwrap()
                    .is_some_and(|refused| command.contains(refused))
                {
                    return Err("Connection refused".into());
                }
                let mut settings = self.settings.lock().unwrap();
                if command == clip::READ_COMMAND {
                    let mut answer = String::new();
                    for (name, value) in settings.iter() {
                        let _ = writeln!(answer, "\"{name}\" = \"{value}\"");
                    }
                    return Ok(answer);
                }
                let mut playing = self.playing.lock().unwrap();
                if let Some(demo) = command.strip_prefix("playdemo ") {
                    *playing = true;
                    return Ok(format!("Playing demo from {demo}.\n"));
                }
                let mut answer = String::new();
                for part in command.split("; ") {
                    if part == "disconnect" {
                        *playing = false;
                    } else if let Some((name, value)) = part.split_once(' ')
                        && let Some(setting) = settings.get_mut(name)
                    {
                        if *playing && name == "snd_mute_losefocus" {
                            answer.push_str(
                                "Can't change snd_mute_losefocus when playing, disconnect from \
                                 the server or switch team to spectators\n",
                            );
                        } else {
                            *setting = value.to_owned();
                        }
                    }
                }
                Ok(answer)
            }

            fn sent(&self) -> Vec<String> {
                self.sent.lock().unwrap().clone()
            }

            fn send_command(self: &Arc<Self>) -> SendCommand {
                let fake = Arc::clone(self);
                Arc::new(move |command, _password| {
                    Box::pin(std::future::ready(fake.answer(&command)))
                })
            }
        }

        /// What the stand-in for the recording's start saw: the recording, and whether the note
        /// was written by then
        type Seen = Arc<Mutex<Vec<(Config, bool)>>>;

        struct Fixture {
            dir: TempDir,
            runtime: tokio::runtime::Runtime,
            tf2: Arc<FakeTf2>,
            seen: Seen,
            clips: Arc<Clips>,
        }

        impl Fixture {
            /// Where a recording's start fails, as where ffmpeg isn't installed (CI's isn't)
            fn new(tf2: Arc<FakeTf2>) -> Self {
                Self::with(tf2, false)
            }

            /// Where a recording starts, its frames going nowhere, and waits for a TF2 that
            /// never comes
            fn recording(tf2: Arc<FakeTf2>) -> Self {
                Self::with(tf2, true)
            }

            fn with(tf2: Arc<FakeTf2>, starts: bool) -> Self {
                let dir = tempfile::tempdir().unwrap();
                std::fs::create_dir_all(dir.path().join("tf")).unwrap();
                let runtime = tokio::runtime::Runtime::new().unwrap();
                let dirs = ClipDirs {
                    root: dir.path().join("clips"),
                    output: Some(dir.path().join("videos")),
                    note: Some(dir.path().join("clip-restore.json")),
                    tf: Some(dir.path().join("tf")),
                };
                let seen = Seen::default();
                let starter: Starter = {
                    let seen = Arc::clone(&seen);
                    let note = dir.path().join("clip-restore.json");
                    Arc::new(move |config: Config, lock, stop, on_status| {
                        seen.lock().unwrap().push((config.clone(), note.exists()));
                        if starts {
                            Recording::start_discarding(config, lock, stop, on_status)
                        } else {
                            Err(clip::Error::NoFfmpeg)
                        }
                    })
                };
                let clips = Arc::new(Clips::with_starter(
                    runtime.handle(),
                    dirs,
                    tf2.send_command(),
                    starter,
                    false,
                ));
                // As the clean-up holds the clips' lock, which a test may take
                let mut cleaned = clips.slot.cleaned.clone();
                let _ = runtime.block_on(cleaned.wait_for(|cleaned| *cleaned));
                Self {
                    dir,
                    runtime,
                    tf2,
                    seen,
                    clips,
                }
            }

            fn note(&self) -> PathBuf {
                self.dir.path().join("clip-restore.json")
            }

            fn record(&self) -> Result<(), String> {
                self.record_at(ClipResolution::Window)
            }

            /// A recording at `resolution`
            fn record_at(&self, resolution: ClipResolution) -> Result<(), String> {
                let request = ClipRequest {
                    path: self.dir.path().join("a.dem").to_string_lossy().into_owned(),
                    start: 400,
                    end: 700,
                    interval_per_tick: TickInterval(0.015),
                    last_tick: 9000,
                    follow: None,
                    resolution,
                };
                match self
                    .runtime
                    .block_on(self.clips.record(request, "password".into()))
                {
                    Reply::ClipStarted(result) => result,
                    reply => panic!("{reply:?}"),
                }
            }

            fn lock(&self) -> Lock {
                Lock::take(&self.dir.path().join("clips")).unwrap()
            }

            /// Waits until the recording has ended, TF2 let go
            fn ended(&self) {
                let deadline = Instant::now() + Duration::from_secs(30);
                while !self.clips.status().borrow().state.is_finished() {
                    assert!(Instant::now() < deadline, "never ended");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }

        /// What a recording that didn't end leaves: TF2 at the recording's settings
        const LEFT: Note = Note {
            host_framerate: 0.0,
            snd_mute_losefocus: Some(1.0),
            spec_autodirector: None,
            cl_spec_carrieditems: None,
        };

        fn has_note(path: &Path) -> bool {
            Note::load(path).unwrap().is_some()
        }

        /// A note left over is applied before the settings are read for the next recording, which
        /// would otherwise take the recording's own for the user's
        #[test]
        fn test_a_note_left_is_applied_first() {
            let fixture = Fixture::new(FakeTf2::new("60", "0", "0.5"));
            LEFT.save(&fixture.note()).unwrap();
            assert_eq!(fixture.record(), Err("ffmpeg isn't installed".into()));
            assert_eq!(
                fixture.tf2.sent(),
                [
                    clip::READ_COMMAND,
                    "host_framerate 0; snd_mute_losefocus 1",
                    // Read back, to see TF2 took them
                    clip::READ_COMMAND,
                    clip::READ_COMMAND
                ]
            );
            let seen = fixture.seen.lock().unwrap();
            let (config, noted) = &seen[0];
            assert_eq!(
                (
                    config.settings.host_framerate,
                    config.settings.snd_mute_losefocus
                ),
                (0.0, 1.0)
            );
            // Before anything changed, and deleted as the start failed, changing nothing
            assert!(*noted);
            assert!(!has_note(&fixture.note()));
            assert_eq!(fixture.clips.status().borrow().state, ClipState::Idle);
        }

        /// What the user changed since stays
        #[test]
        fn test_a_note_puts_back_only_what_the_recording_set() {
            let fixture = Fixture::new(FakeTf2::new("30", "0", "0.5"));
            LEFT.save(&fixture.note()).unwrap();
            assert!(fixture.record().is_err());
            assert_eq!(fixture.tf2.sent()[1], "snd_mute_losefocus 1");
        }

        #[test]
        fn test_a_note_that_cant_be_applied_refuses() {
            let fixture = Fixture::new(FakeTf2::new("60", "0", "0.5"));
            *fixture.tf2.refuse.lock().unwrap() = Some("host_framerate 0");
            LEFT.save(&fixture.note()).unwrap();
            let error = fixture.record().unwrap_err();
            assert!(error.contains("couldn't be put back"), "{error}");
            assert!(has_note(&fixture.note()));
            assert!(fixture.seen.lock().unwrap().is_empty());
        }

        /// Another instance records: its note and TF2 are left alone
        #[test]
        fn test_another_recording() {
            let fixture = Fixture::new(FakeTf2::new("60", "0", "0.5"));
            LEFT.save(&fixture.note()).unwrap();
            let elsewhere = fixture.lock();
            assert_eq!(
                fixture.record(),
                Err("Another clip is being recorded".into())
            );
            assert_eq!(fixture.tf2.sent(), Vec::<String>::new());
            assert!(has_note(&fixture.note()));

            // Nor does connecting put its settings back
            fixture
                .runtime
                .block_on(restore(&fixture.clips.slot, "password"));
            assert_eq!(fixture.tf2.sent(), Vec::<String>::new());
            assert!(has_note(&fixture.note()));

            drop(elsewhere);
            // Another test's child process may hold the lock a moment: forked, it has the
            // lock's file until it runs its program
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while has_note(&fixture.note()) {
                assert!(std::time::Instant::now() < deadline, "never restored");
                fixture
                    .runtime
                    .block_on(restore(&fixture.clips.slot, "password"));
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_eq!(
                fixture.tf2.sent()[1],
                "host_framerate 0; snd_mute_losefocus 1"
            );
        }

        /// TF2 answers a setting it refused too, so the note goes only once it has it back.
        /// Connecting can't take the user off a demo or server for it, but a start, which plays a
        /// demo anyway, does.
        #[test]
        fn test_a_refused_setting_keeps_the_note() {
            let fixture = Fixture::new(FakeTf2::new("60", "0", "0.5"));
            *fixture.tf2.playing.lock().unwrap() = true;
            LEFT.save(&fixture.note()).unwrap();
            fixture
                .runtime
                .block_on(restore(&fixture.clips.slot, "password"));
            assert!(has_note(&fixture.note()));
            // The frame rate went back, which the note no longer asks for
            assert_eq!(fixture.tf2.settings.lock().unwrap()["host_framerate"], "0");
            assert!(!fixture.tf2.sent().contains(&"disconnect".to_owned()));

            assert_eq!(fixture.record(), Err("ffmpeg isn't installed".into()));
            assert!(fixture.tf2.sent().contains(&"disconnect".to_owned()));
            assert_eq!(
                fixture.tf2.settings.lock().unwrap()["snd_mute_losefocus"],
                "1"
            );
            // Read as the user's
            assert_eq!(
                fixture.seen.lock().unwrap()[0]
                    .0
                    .settings
                    .snd_mute_losefocus,
                1.0
            );
        }

        /// The end commands put the settings back only after `disconnect`, and the note stays
        /// until they're back
        #[test]
        fn test_the_end_commands() {
            let fixture = Fixture::new(FakeTf2::new("60", "0", "0.5"));
            *fixture.tf2.playing.lock().unwrap() = true;
            LEFT.save(&fixture.note()).unwrap();
            let slot = &fixture.clips.slot;

            stop_tf2(
                slot,
                "endmovie; host_framerate 0; snd_mute_losefocus 1",
                "password",
                &fixture.note(),
            );
            assert!(has_note(&fixture.note()));

            stop_tf2(
                slot,
                &clip::end_commands(LEFT_RESTORE, true),
                "password",
                &fixture.note(),
            );
            assert!(!has_note(&fixture.note()));
            assert_eq!(
                fixture.tf2.settings.lock().unwrap()["snd_mute_losefocus"],
                "1"
            );
        }

        const LEFT_RESTORE: clip::Restore = clip::Restore {
            host_framerate: 0.0,
            snd_mute_losefocus: 1.0,
            spec_autodirector: None,
            cl_spec_carrieditems: None,
        };

        #[test]
        fn test_a_silent_clip_is_refused() {
            let fixture = Fixture::new(FakeTf2::new("0", "1", "0"));
            let error = fixture.record().unwrap_err();
            assert!(error.contains("volume is 0"), "{error}");
            assert!(fixture.seen.lock().unwrap().is_empty());
            assert!(!fixture.note().exists());
        }

        /// TF2 answers a change of `snd_mute_losefocus` it refused too, as it refuses one while
        /// it plays a demo or is on a server: the setting read back refuses the recording, which
        /// would be silent
        #[test]
        fn test_a_refused_unmute_refuses_the_recording() {
            let settings = |snd_mute_losefocus| Settings {
                host_framerate: 0.0,
                snd_mute_losefocus,
                engine_no_focus_sleep: 0.0,
                volume: 1.0,
                spec_autodirector: 1.0,
                cl_spec_carrieditems: 0.0,
            };
            assert_eq!(check_unmuted(&settings(0.0)), Ok(()));
            let refused = check_unmuted(&settings(1.0)).unwrap_err();
            assert!(refused.contains("silent"), "{refused}");
        }

        /// The note a start wrote goes with it, when it fails
        #[test]
        fn test_a_failed_start_leaves_no_note() {
            let fixture = Fixture::new(FakeTf2::new("0", "1", "0.5"));
            assert_eq!(fixture.record(), Err("ffmpeg isn't installed".into()));
            let seen = fixture.seen.lock().unwrap();
            assert!(seen[0].1);
            assert_eq!(seen[0].0.settings.snd_mute_losefocus, 1.0);
            assert!(!fixture.note().exists());
            assert_eq!(fixture.tf2.sent(), [clip::READ_COMMAND]);
        }

        /// The resolution picked reaches the encoder, which scales the frames down to it, and asks
        /// nothing more of TF2
        #[test]
        fn test_the_resolution_reaches_the_encoder() {
            let fixture = Fixture::new(FakeTf2::new("0", "0", "0.5"));
            assert_eq!(
                fixture.record_at(ClipResolution::P1080),
                Err("ffmpeg isn't installed".into())
            );
            assert_eq!(fixture.seen.lock().unwrap()[0].0.max_height, Some(1080));
            assert_eq!(fixture.tf2.sent(), [clip::READ_COMMAND]);
        }

        /// The start's commands to a TF2 that mutes in the background and plays a demo, but for
        /// its `playdemo`
        const START: [&str; 5] = [
            clip::READ_COMMAND,
            "disconnect",
            "snd_mute_losefocus 0",
            clip::READ_COMMAND,
            clip::RESTART_SOUND,
        ];

        /// A TF2 that mutes in the background and plays a demo
        fn playing() -> Arc<FakeTf2> {
            let tf2 = FakeTf2::new("0", "1", "0.5");
            *tf2.playing.lock().unwrap() = true;
            tf2
        }

        /// Whether TF2 is as the user had it: muted in the background, at its frame rate
        fn as_the_user_had_it(tf2: &FakeTf2) -> bool {
            let settings = tf2.settings.lock().unwrap().clone();
            settings["snd_mute_losefocus"] == "1" && settings["host_framerate"] == "0"
        }

        /// A recording from a demo that plays: TF2 is taken off it, unmuted and plays the clip's
        /// demo, and its release puts it all back
        #[test]
        fn test_a_recording_puts_back() {
            let fixture = Fixture::recording(playing());
            // The note has the user's settings before TF2's change
            let note = fixture.note();
            *fixture.tf2.hook.lock().unwrap() = Some(Arc::new(move |command: &str| {
                if command == "snd_mute_losefocus 0" {
                    assert_eq!(
                        Note::load(&note).unwrap().unwrap().snd_mute_losefocus,
                        Some(1.0)
                    );
                }
            }));
            assert_eq!(fixture.record(), Ok(()));
            let sent = fixture.tf2.sent();
            let [start @ .., playdemo] = sent.as_slice() else {
                panic!("{sent:?}");
            };
            assert_eq!(start, START);
            assert!(playdemo.starts_with("playdemo "), "{playdemo}");

            fixture.clips.cancel();
            fixture.ended();
            let ended = fixture.tf2.sent();
            assert_eq!(
                &ended[sent.len()..],
                [
                    "endmovie; disconnect; host_framerate 0; snd_mute_losefocus 1",
                    clip::READ_COMMAND,
                ]
            );
            assert!(as_the_user_had_it(&fixture.tf2));
            assert!(!fixture.note().exists());
        }

        /// A cancel at each of the start's commands: TF2 goes back as the user had it, the note
        /// with it, and the start sends nothing after, the release waiting for it
        #[test]
        fn test_a_cancel_at_each_step() {
            for step in 0..=START.len() {
                let fixture = Fixture::recording(playing());
                let clips = Arc::downgrade(&fixture.clips);
                let count = std::sync::atomic::AtomicUsize::new(0);
                *fixture.tf2.hook.lock().unwrap() = Some(Arc::new(move |_command: &str| {
                    if count.fetch_add(1, Ordering::SeqCst) == step
                        && let Some(clips) = clips.upgrade()
                    {
                        clips.cancel();
                    }
                }));
                let result = fixture.record();
                // Before the recording is made ready, there's none to cancel
                if step == 0 {
                    assert_eq!(result, Ok(()), "{step}");
                    fixture.clips.cancel();
                }
                fixture.ended();
                *fixture.tf2.hook.lock().unwrap() = None;
                let sent = fixture.tf2.sent();
                let played = sent.iter().any(|sent| sent.starts_with("playdemo"));
                assert_eq!(played, step == 0 || step == START.len(), "{step}: {sent:?}");
                assert!(as_the_user_had_it(&fixture.tf2), "{step}: {sent:?}");
                assert!(!fixture.note().exists(), "{step}");
            }
        }

        /// A cancel as the start unmutes TF2: the release, which ends meanwhile, waits for the
        /// start before it reads back what to put back, so that the unmute landing after its end
        /// commands is put back too
        #[test]
        fn test_a_cancel_as_the_unmute_is_sent() {
            let fixture = Fixture::recording(playing());
            let clips = Arc::downgrade(&fixture.clips);
            let sent = Arc::downgrade(&fixture.tf2);
            let fired = AtomicBool::new(false);
            *fixture.tf2.hook.lock().unwrap() = Some(Arc::new(move |command: &str| {
                if command != "snd_mute_losefocus 0" || fired.swap(true, Ordering::SeqCst) {
                    return;
                }
                clips.upgrade().unwrap().cancel();
                // Until the release's end commands came, and a while for what follows them
                let deadline = Instant::now() + Duration::from_secs(10);
                let ended = || {
                    let tf2 = sent.upgrade().unwrap();
                    tf2.sent().iter().any(|sent| sent.starts_with("endmovie"))
                };
                while !ended() {
                    assert!(Instant::now() < deadline, "the release never came");
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(300));
            }));
            assert_eq!(fixture.record(), Err("The clip was canceled".into()));
            fixture.ended();
            *fixture.tf2.hook.lock().unwrap() = None;
            let sent = fixture.tf2.sent();
            assert!(
                !sent.iter().any(|sent| sent.starts_with("playdemo")),
                "{sent:?}"
            );
            // The unmute that landed after the end commands, put back too
            let unmuted = sent.iter().position(|sent| sent == "snd_mute_losefocus 0");
            let ended = sent.iter().position(|sent| sent.starts_with("endmovie"));
            assert!(unmuted > ended, "{sent:?}");
            assert!(as_the_user_had_it(&fixture.tf2), "{sent:?}");
            assert!(!fixture.note().exists());
        }
    }
}

/// Off Linux, where TF2 can't be recorded yet
#[cfg(not(target_os = "linux"))]
pub(crate) struct Clips {
    status: watch::Receiver<ClipStatus>,
    _sender: watch::Sender<ClipStatus>,
}

#[cfg(not(target_os = "linux"))]
impl Clips {
    pub(crate) fn new(_handle: &Handle, _dirs: ClipDirs, _tf2: super::SendCommand) -> Self {
        let (sender, status) = watch::channel(ClipStatus::default());
        Self {
            status,
            _sender: sender,
        }
    }

    pub(crate) fn status(&self) -> watch::Receiver<ClipStatus> {
        self.status.clone()
    }

    pub(crate) const fn is_running(&self) -> bool {
        false
    }

    pub(crate) fn record(
        &self,
        _request: ClipRequest,
        _password: String,
    ) -> impl Future<Output = Reply> + Send + 'static {
        std::future::ready(Reply::ClipStarted(Err(
            "Recording clips needs Linux for now".into(),
        )))
    }

    pub(crate) const fn cancel(&self) {}

    pub(crate) fn restore_on_connect(
        &self,
        _handle: &Handle,
        _rcon: watch::Receiver<crate::rcon_monitor::RconStatus>,
        _password: impl Fn() -> String + Send + 'static,
    ) {
    }

    pub(crate) const fn quit(&self) {}
}
