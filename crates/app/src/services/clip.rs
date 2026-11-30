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
//! meanwhile. A cancel before the recording is in the slot abandons the start (`Starting`),
//! which looks between its steps until then, so that it doesn't take the user off a server.
//!
//! However it ends, the recording sends the end commands itself, through the stop hook here,
//! which then, once a start still sending is done, puts back what the note still finds, and
//! deletes the note once TF2 has it all back. A note left over is applied when RCON connects, and
//! every 30 s while it stays connected, while no instance records.

use std::{path::PathBuf, pin::Pin, sync::Arc};

use tokio::{runtime::Handle, sync::watch};

use crate::{
    clip::ClipStatus,
    request::{ClipRequest, Reply},
};

/// Where the recordings go
#[derive(Clone, Debug)]
#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "made for the services, but only Linux records")
)]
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
        Box::pin(async move {
            tf2.send(&command, &password)
                .await
                .map_err(|failure| failure.to_string())
        })
    })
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

    use super::{ClipDirs, ClipRequest, ClipStatus, Handle, Reply, SendCommand, watch};
    use crate::{clip::ClipState, play, rcon_monitor::RconStatus};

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

    /// Why a start refuses as another of this instance's or another's runs
    const BUSY: &str = "Another clip is being recorded";

    /// Why a start stopped as it was canceled
    const LET_GO: &str = "The clip was canceled";

    /// Why a start stopped as Fragbook quits
    const QUITTING: &str = "Fragbook is quitting";

    /// Why a start is to stop, if it is: Fragbook quits, or a cancel `abandoned` it
    fn stopped(slot: &Slot, abandoned: &AtomicBool) -> Option<&'static str> {
        if slot.quitting.load(Ordering::SeqCst) {
            Some(QUITTING)
        } else if abandoned.load(Ordering::SeqCst) {
            Some(LET_GO)
        } else {
            None
        }
    }

    struct Slot {
        /// The recording that runs or ran last, with its generation
        recording: Mutex<Option<(u64, Recording)>>,
        /// Whether the start under way was abandoned, set by a cancel that comes before its
        /// recording is in the slot, which it looks at between its steps (`Starting`)
        starting: Mutex<Option<Arc<AtomicBool>>>,
        /// Held by [`start`] while it makes a recording ready on the blocking pool, and lets go of
        /// one it doesn't put in the slot, which a quit waits for: Fragbook would otherwise end
        /// before that recording had let TF2 go
        making: Mutex<()>,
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

        fn starting(&self) -> MutexGuard<'_, Option<Arc<AtomicBool>>> {
            self.starting.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Whether a recording runs
        fn is_running(&self) -> bool {
            self.recording()
                .as_ref()
                .is_some_and(|(_, recording)| !recording.is_finished())
        }

        /// Whether a recording runs, or starts
        fn is_busy(&self) -> bool {
            self.is_running() || self.starting().is_some()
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
                // Its end is its last: the recorder tells it before its thread ends, so a cancel
                // can come after, which would otherwise be left Canceling for good
                if status.state.is_finished() {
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

    /// A start under way, which a cancel abandons before its recording is in the slot: the start
    /// looks between its steps, and puts the recording in the slot only under the slot's lock,
    /// which the cancel takes as it abandons it, so that each sees the other
    struct Starting {
        slot: Arc<Slot>,
        abandoned: Arc<AtomicBool>,
    }

    impl Starting {
        /// Registers a start, unless another of this instance's is under way
        fn begin(slot: &Arc<Slot>) -> Option<Self> {
            let mut starting = slot.starting();
            if starting.is_some() {
                return None;
            }
            let abandoned = Arc::new(AtomicBool::new(false));
            *starting = Some(Arc::clone(&abandoned));
            Some(Self {
                slot: Arc::clone(slot),
                abandoned,
            })
        }

        /// Stops the start if it was abandoned, or Fragbook quits: the start would otherwise
        /// go on sending TF2 its commands, such as a `disconnect`, until the runtime shuts down
        fn go_on(&self) -> Result<(), String> {
            match stopped(&self.slot, &self.abandoned) {
                Some(stopped) => Err(stopped.into()),
                None => Ok(()),
            }
        }
    }

    impl Drop for Starting {
        fn drop(&mut self) {
            // The only one, as another isn't registered while it is
            *self.slot.starting() = None;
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
                starting: Mutex::default(),
                making: Mutex::default(),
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

        /// Publishes `status` as a recording's, for the tests of what a recording keeps from the
        /// pages
        #[cfg(test)]
        pub(crate) fn publish(&self, status: ClipStatus) {
            self.slot.status.send_replace(status);
        }

        /// Why TF2 isn't to be sent the user's commands, if a recording runs or starts: in this
        /// instance, or in another, which holds the clips' lock meanwhile
        pub(crate) fn recording_anywhere(
            &self,
        ) -> impl Future<Output = Option<&'static str>> + Send + 'static {
            let slot = Arc::clone(&self.slot);
            async move {
                if slot.is_busy() {
                    return Some(crate::clip::RECORDING);
                }
                // This instance's restore of a note, which holds the lock, ends first, and none
                // begins meanwhile
                let _sending = slot.sending.lock().await;
                if slot.is_busy() {
                    return Some(crate::clip::RECORDING);
                }
                match slot.lock().await {
                    Err(clip::Error::Busy) => Some(crate::clip::RECORDING_ELSEWHERE),
                    // Let go of at once. One that can't be taken for another reason tells
                    // nothing of a recording, which would have taken it.
                    Ok(_) | Err(_) => None,
                }
            }
        }

        /// Records the clip, and returns whether it started
        ///
        /// The start is registered as this is called, not as the future first runs: a cancel or
        /// a play that comes before the runtime gets to it would otherwise find none
        pub(crate) fn record(
            &self,
            request: ClipRequest,
            password: String,
        ) -> impl Future<Output = Reply> + Send + 'static {
            let starting = if self.slot.is_running() {
                None
            } else {
                Starting::begin(&self.slot)
            };
            let slot = Arc::clone(&self.slot);
            async move {
                Reply::ClipStarted(match starting {
                    Some(starting) => record(slot, starting, request, password).await,
                    None => Err(BUSY.into()),
                })
            }
        }

        /// Cancels the recording, or the start under way, which stops at its next step
        pub(crate) fn cancel(&self) {
            let recording = self.slot.recording();
            // Under the slot's lock, which the start puts its recording there under
            if let Some(abandoned) = &*self.slot.starting() {
                abandoned.store(true, Ordering::SeqCst);
            }
            if let Some((generation, recording)) = &*recording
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
                    if !connected || slot.is_running() {
                        continue;
                    }
                    let Ok(note) = slot.note_path().map(Path::to_owned) else {
                        continue;
                    };
                    if blocking(move || note.exists()).await == Ok(true) {
                        restore(&slot, &password()).await;
                    }
                }
            });
        }

        /// At quit: cancels the recording, and waits until TF2 is let go, which sends the end
        /// commands with a short timeout. A start making its recording ready meanwhile is waited
        /// for: it puts the recording in the slot, which this then lets go, or, seeing the quit,
        /// lets it go itself.
        pub(crate) fn quit(&self) {
            self.slot.quitting.store(true, Ordering::SeqCst);
            drop(
                self.slot
                    .making
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            // Taken out first, as its status callback mustn't wait on the slot as it ends
            let recording = self.slot.recording().take();
            drop(recording);
        }
    }

    /// Records the clip of the start `starting`, which a cancel abandons until its recording is
    /// in the slot, which then lets that go
    async fn record(
        slot: Arc<Slot>,
        starting: Starting,
        request: ClipRequest,
        password: String,
    ) -> Result<(), String> {
        // Canceled before the runtime got to it
        starting.go_on()?;
        let output_dir = slot
            .dirs
            .output
            .clone()
            .ok_or("The videos folder isn't known")?;
        let note_path = slot.note_path()?.to_owned();
        // The link TF2 plays is made to it
        let demo = std::path::absolute(&request.path).map_err(|error| error.to_string())?;

        let tf_dir = tf_dir(&slot).await?;
        starting.go_on()?;

        // Held from here on, by the recording once it starts. Taken once this instance's restore
        // of a note, or a play's look at whether one runs, which take it a moment, is done, as
        // either would have it refused as another recording's.
        let lock = {
            let _sending = slot.sending.lock().await;
            starting.go_on()?;
            slot.lock().await.map_err(|error| match error {
                clip::Error::Busy => BUSY.to_owned(),
                error => error.to_string(),
            })?
        };
        starting.go_on()?;
        let settings = read_tf2(&slot, &note_path, &password, &starting).await?;
        starting.go_on()?;

        let generation = slot.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let config = Config {
            demo,
            tf_dir,
            output_dir,
            start: request.start,
            end: request.end,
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
            let made = Made {
                generation,
                demo: request.path.clone(),
                note: note_path.clone(),
                password: password.clone(),
                abandoned: Arc::clone(&starting.abandoned),
            };
            tokio::task::spawn_blocking(move || start(&slot, config, lock, &made))
                .await
                .map_err(|error| error.to_string())?
        }?;
        // In the slot, which a cancel lets go of from here
        drop(starting);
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

    /// What `work` comes to, on the blocking pool, as file I/O mustn't hold up the runtime's
    /// threads
    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| error.to_string())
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
    async fn read_tf2(
        slot: &Slot,
        note_path: &Path,
        password: &str,
        starting: &Starting,
    ) -> Result<Settings, String> {
        let unapplied = |error: Unapplied| {
            format!("TF2's settings from the last clip couldn't be put back: {error}")
        };
        // What the last recording left, which the settings read next would otherwise take for
        // the user's. TF2 refuses some of it while it plays a demo or is on a server, which the
        // recording would leave anyway, but only that is worth taking the user off one for.
        match apply_note(slot, note_path, password).await {
            Ok(()) => {}
            Err(Unapplied::Refused(error)) => {
                starting.go_on()?;
                log::info!(
                    "Putting back what the last clip left once TF2 is disconnected: {error}"
                );
                slot.send("disconnect", password).await?;
                apply_note(slot, note_path, password)
                    .await
                    .map_err(unapplied)?;
            }
            Err(error @ Unapplied::Failed(_)) => return Err(unapplied(error)),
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

    impl From<String> for Stopped {
        fn from(error: String) -> Self {
            Self::Failed(error)
        }
    }

    /// Whether the recording of `generation` is still the start's own, or was let go: one let go
    /// has put TF2's settings back, or does once the start ends
    fn own(slot: &Slot, generation: u64) -> Result<(), Stopped> {
        slot.with_own(generation, |_| ()).ok_or(Stopped::LetGo)
    }

    /// Gets TF2 ready for the recording of `generation`, before it plays the demo: `disconnect`s
    /// it, as it doesn't take the unmute while it plays a demo or is on a server, which
    /// `playdemo` would leave anyway, and unmutes it in the background. Each step looks first
    /// whether the recording is still its own.
    async fn ready_tf2(
        slot: &Arc<Slot>,
        generation: u64,
        settings: &Settings,
        password: &str,
    ) -> Result<(), Stopped> {
        if let Some(unmute) = settings.unmute_command() {
            own(slot, generation)?;
            // A command of its own, so that the unmute comes as TF2 plays nothing
            slot.send("disconnect", password).await?;
            unmute_where_it_plays(slot, generation, unmute, password).await?;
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
    /// moved back. Nor would it be for a recording let go, so each command waits until it's
    /// looked whether it was.
    async fn unmute_where_it_plays(
        slot: &Arc<Slot>,
        generation: u64,
        unmute: &str,
        password: &str,
    ) -> Result<(), Stopped> {
        own(slot, generation)?;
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
        own(slot, generation)?;
        slot.send(unmute, password).await?;
        own(slot, generation)?;
        let answer = slot.send(clip::READ_COMMAND, password).await?;
        check_unmuted(&read_settings(&answer)?)?;
        own(slot, generation)?;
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

    /// What [`start`] makes a recording of, besides its config
    struct Made {
        generation: u64,
        /// The demo's path, as the request had it
        demo: String,
        note: PathBuf,
        password: String,
        /// Whether a cancel abandoned the start
        abandoned: Arc<AtomicBool>,
    }

    impl Made {
        /// Why the recording isn't to be put in the slot, if it isn't
        fn stopped(&self, slot: &Slot) -> Option<&'static str> {
            stopped(slot, &self.abandoned)
        }
    }

    /// Writes the note and makes the recording ready, holding `lock`, in the slot: on the
    /// blocking pool. Returns the link TF2 is to play.
    fn start(slot: &Arc<Slot>, config: Config, lock: Lock, made: &Made) -> Result<PathBuf, String> {
        // Taken before the quit is looked at, which a quit sets before it waits for this
        let _making = slot.making.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(stopped) = made.stopped(slot) {
            return Err(stopped.into());
        }
        let (generation, note) = (made.generation, &made.note);
        fs::create_dir_all(&config.output_dir)
            .map_err(|error| format!("Could not make {}: {error}", config.output_dir.display()))?;
        // Held until the note is deleted if the recording doesn't start, which lets go of its
        // own: another instance could otherwise write its own note before that's deleted
        let held = lock
            .try_clone()
            .map_err(|error| format!("Could not keep the clips' lock: {error}"))?;

        Note::new(&config.settings, config.follow.is_some())
            .save(note)
            .map_err(|error| format!("Could not keep TF2's settings: {error}"))?;

        slot.status.send_replace(ClipStatus {
            generation,
            demo: made.demo.clone(),
            state: ClipState::Starting,
            slow_in_background: config.settings.engine_no_focus_sleep > 0.0,
        });
        let stopped = Arc::clone(slot);
        let (stop_note, password) = (note.clone(), made.password.clone());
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
                let _ = fs::remove_file(note);
                drop(held);
                // The reply tells why
                slot.set_state(generation, ClipState::Idle);
                return Err(error.to_string());
            }
        };
        // The recording holds it now
        drop(held);
        // Under the lock a cancel abandons the start under
        let mut recording = slot.recording();
        if let Some(stopped) = made.stopped(slot) {
            drop(recording);
            // Its drop lets TF2 go, which sends the end commands
            drop(started.recording);
            return Err(stopped.into());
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
        runtime.block_on(async {
            match within(&left, slot.send(commands, password)).await {
                Some(Ok(_answer)) => {}
                Some(Err(error)) => {
                    log::warn!("TF2 didn't take the end of the recording: {error}");
                    return;
                }
                None => {
                    log::warn!("TF2 didn't answer the end of the recording");
                    return;
                }
            }
            // A start still sending finds the recording let go at its next step
            let put_back = match within(&left, slot.sending.lock()).await {
                Some(_sending) => match within(&left, apply_note(slot, note, password)).await {
                    Some(applied) => applied.map_err(|error| error.to_string()),
                    None => Err("TF2 didn't answer for its settings".to_owned()),
                },
                None => Err("the start of the recording didn't end".to_owned()),
            };
            // Kept, and applied once TF2 takes it
            if let Err(error) = put_back {
                log::warn!("TF2's settings aren't all back yet, which is tried again: {error}");
            }
        });
    }

    /// What `future` comes to, unless the time `left` gives runs out first: looked at again every
    /// 100 ms, as a quit beginning meanwhile shortens it
    async fn within<T>(left: impl Fn() -> Duration, future: impl Future<Output = T>) -> Option<T> {
        let mut future = std::pin::pin!(future);
        loop {
            let left = left();
            if left.is_zero() {
                return None;
            }
            let slice = left.min(Duration::from_millis(100));
            if let Ok(output) = tokio::time::timeout(slice, &mut future).await {
                return Some(output);
            }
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

    /// Why a note wasn't put back
    enum Unapplied {
        /// TF2 answered, but didn't take a setting: as while it plays a demo or is on a server
        Refused(String),
        /// TF2 couldn't be asked or told, or the note read, set aside or deleted
        Failed(String),
    }

    impl From<String> for Unapplied {
        fn from(error: String) -> Self {
            Self::Failed(error)
        }
    }

    impl std::fmt::Display for Unapplied {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Refused(error) | Self::Failed(error) => f.write_str(error),
            }
        }
    }

    /// Puts back what the note at `path` says, where TF2 still has it as the recording set it,
    /// and deletes it once TF2 has them back. Under the clips' lock.
    ///
    /// # Errors
    /// If TF2 didn't take them ([`Unapplied::Refused`]), or couldn't be asked or told, or the
    /// note couldn't be read
    async fn apply_note(slot: &Slot, path: &Path, password: &str) -> Result<(), Unapplied> {
        let owned = path.to_owned();
        let note = blocking(move || Note::load(&owned)).await?;
        let note = match note {
            Ok(Some(note)) => note,
            Ok(None) => return Ok(()),
            // Not one this version can read: what it held can't be put back, but is kept
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let owned = path.to_owned();
                let aside =
                    blocking(move || Note::set_aside(&owned))
                        .await?
                        .map_err(|aside_error| {
                            format!("Could not set {} aside: {aside_error}", path.display())
                        })?;
                log::warn!(
                    "Set {} aside as {}, which can't be read: {error}",
                    path.display(),
                    aside.display()
                );
                return Ok(());
            }
            Err(error) => {
                return Err(Unapplied::Failed(format!(
                    "Could not read {}: {error}",
                    path.display()
                )));
            }
        };
        if let Some(commands) = left_to_put_back(slot, &note, password).await? {
            log::info!("Putting back TF2's settings that a recording changed: {commands}");
            let answer = slot.send(&commands, password).await?;
            // It answers a command it refused too
            if left_to_put_back(slot, &note, password).await?.is_some() {
                let answer = answer.trim();
                return Err(Unapplied::Refused(if answer.is_empty() {
                    "TF2 didn't take them".to_owned()
                } else {
                    format!("TF2 answered “{answer}”")
                }));
            }
        }
        let owned = path.to_owned();
        match blocking(move || fs::remove_file(owned)).await? {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Unapplied::Failed(format!(
                "Could not delete {}: {error}",
                path.display()
            ))),
        }
    }

    /// Applies a note left over, unless a recording runs in any instance, or one of this
    /// instance still starts: its release puts back what it sends
    async fn restore(slot: &Slot, password: &str) {
        let Ok(path) = slot.note_path() else {
            return;
        };
        // Nor while a play looks whether one runs (`Clips::recording_anywhere`)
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
            clip::{ClipResolution, ClipState, ClipStatus},
            request::{ClipRequest, Reply, TickInterval},
            services::clip::{ClipDirs, send_command},
        };

        /// A command's hook in [`FakeTf2`]
        type Hook = Arc<dyn Fn(&str) + Send + Sync>;

        /// What a test does as the recording is made, in [`Fixture`]
        type Making = Arc<dyn Fn() + Send + Sync>;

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
            /// A command it takes but never answers, as while it loads a map
            stall: Mutex<Option<&'static str>>,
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
        }

        impl crate::rcon_monitor::Tf2 for FakeTf2 {
            fn send(
                &self,
                command: &str,
                _password: &str,
            ) -> impl Future<Output = Result<String, crate::rcon_monitor::Failure>> + Send
            {
                let stalls = *self.stall.lock().unwrap() == Some(command);
                let answer = self
                    .answer(command)
                    .map_err(crate::rcon_monitor::Failure::Other);
                async move {
                    if stalls {
                        std::future::pending::<()>().await;
                    }
                    answer
                }
            }

            fn is_listening(
                &self,
            ) -> impl Future<Output = Result<(), crate::rcon_monitor::Failure>> + Send {
                std::future::ready(Ok(()))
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
            /// Runs as the recording is made, before it's in the slot
            making: Arc<Mutex<Option<Making>>>,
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
                let making = Arc::new(Mutex::new(None::<Making>));
                let starter: Starter = {
                    let (seen, making) = (Arc::clone(&seen), Arc::clone(&making));
                    let note = dir.path().join("clip-restore.json");
                    Arc::new(move |config: Config, lock, stop, on_status| {
                        seen.lock().unwrap().push((config.clone(), note.exists()));
                        let hook = making.lock().unwrap().clone();
                        if let Some(hook) = hook {
                            hook();
                        }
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
                    send_command(Arc::clone(&tf2)),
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
                    making,
                    clips,
                }
            }

            fn note(&self) -> PathBuf {
                self.dir.path().join("clip-restore.json")
            }

            fn record(&self) -> Result<(), String> {
                self.record_at(ClipResolution::Window)
            }

            fn request(&self, resolution: ClipResolution) -> ClipRequest {
                ClipRequest {
                    path: self.dir.path().join("a.dem").to_string_lossy().into_owned(),
                    start: 400,
                    end: 700,
                    interval_per_tick: TickInterval(0.015),
                    follow: None,
                    resolution,
                }
            }

            /// A recording at `resolution`
            fn record_at(&self, resolution: ClipResolution) -> Result<(), String> {
                let request = self.request(resolution);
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
            // TF2 couldn't be told, which isn't a refusal worth taking the user off a server for
            assert!(!fixture.tf2.sent().contains(&"disconnect".to_owned()));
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

        /// A quit as the release waits for TF2's settings, which it doesn't answer, as while it
        /// loads a map: the release gives up 4 s after it began, not the 30 s it has otherwise
        #[test]
        fn test_a_quit_shortens_the_release() {
            let fixture = Fixture::recording(FakeTf2::new("0", "0", "0.5"));
            assert_eq!(fixture.record(), Ok(()));
            *fixture.tf2.stall.lock().unwrap() = Some(clip::READ_COMMAND);
            let started = fixture.tf2.sent().len();
            fixture.clips.cancel();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !fixture.tf2.sent()[started..].contains(&clip::READ_COMMAND.to_owned()) {
                assert!(Instant::now() < deadline, "the release never asked");
                std::thread::sleep(Duration::from_millis(5));
            }
            let quit = Instant::now();
            fixture.clips.quit();
            assert!(
                quit.elapsed() < Duration::from_secs(8),
                "{:?}",
                quit.elapsed()
            );
        }

        /// A cancel that comes once the recorder has told the end, as its thread ends, leaves the
        /// end: Canceling would keep the pages from playing or recording for good
        #[test]
        fn test_nothing_follows_the_end() {
            let fixture = Fixture::new(FakeTf2::new("0", "1", "0.5"));
            let slot = &fixture.clips.slot;
            slot.status.send_replace(ClipStatus {
                generation: 1,
                state: ClipState::Encoding,
                ..ClipStatus::default()
            });
            let saved = ClipState::Saved("a-400.mp4".into());
            slot.set_state(1, saved.clone());
            for state in [
                ClipState::Canceling,
                ClipState::Encoding,
                ClipState::Canceled,
            ] {
                slot.set_state(1, state);
                assert_eq!(fixture.clips.status().borrow().state, saved);
            }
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

        /// A cancel at each of the start's commands, the first before its recording is made: TF2
        /// goes back as the user had it, the note with it, and the start sends nothing after,
        /// the release waiting for it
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
                // Before its recording is made: the start stops at its next step, making none
                if step == 0 {
                    assert_eq!(result, Err("The clip was canceled".into()));
                    assert!(fixture.seen.lock().unwrap().is_empty());
                } else {
                    fixture.ended();
                }
                *fixture.tf2.hook.lock().unwrap() = None;
                let sent = fixture.tf2.sent();
                let played = sent.iter().any(|sent| sent.starts_with("playdemo"));
                assert_eq!(played, step == START.len(), "{step}: {sent:?}");
                // The start's commands that only it sends, up to the one canceled at: a sound
                // restart after it would leave TF2's sound on the default output
                for (index, command) in START.iter().enumerate().skip(1) {
                    if *command != clip::READ_COMMAND {
                        let expected = step >= index;
                        let was_sent = sent.iter().any(|sent| sent == command);
                        assert_eq!(was_sent, expected, "{step}: {command} in {sent:?}");
                    }
                }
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

        /// A cancel as the recording is made, before it's in the slot: the start lets it go
        /// rather than put it there, and sends TF2 nothing more, and the release puts the note
        /// back
        #[test]
        fn test_a_cancel_as_the_recording_is_made() {
            let fixture = Fixture::recording(playing());
            let clips = Arc::downgrade(&fixture.clips);
            *fixture.making.lock().unwrap() = Some(Arc::new(move || {
                if let Some(clips) = clips.upgrade() {
                    clips.cancel();
                }
            }));
            assert_eq!(fixture.record(), Err("The clip was canceled".into()));
            fixture.ended();
            assert_eq!(fixture.clips.status().borrow().state, ClipState::Canceled);
            let sent = fixture.tf2.sent();
            assert!(
                !sent
                    .iter()
                    .any(|sent| sent == "disconnect" || sent.starts_with("playdemo")),
                "{sent:?}"
            );
            assert!(as_the_user_had_it(&fixture.tf2), "{sent:?}");
            assert!(!fixture.note().exists());
        }

        /// A start is registered as it's asked for, not as the runtime gets to it: a cancel right
        /// after, as of the same batch of the UI's messages, stops it before it sends TF2
        /// anything, and a play meanwhile is refused
        #[test]
        fn test_a_cancel_before_the_start_runs() {
            let fixture = Fixture::recording(playing());
            let request = fixture.request(ClipResolution::Window);
            let start = fixture.clips.record(request, "password".into());
            assert_eq!(
                fixture.runtime.block_on(fixture.clips.recording_anywhere()),
                Some(crate::clip::RECORDING)
            );
            fixture.clips.cancel();
            assert!(matches!(
                fixture.runtime.block_on(start),
                Reply::ClipStarted(Err(error)) if error == "The clip was canceled"
            ));
            assert_eq!(fixture.tf2.sent(), Vec::<String>::new());
            assert!(fixture.seen.lock().unwrap().is_empty());
            assert_eq!(
                fixture.runtime.block_on(fixture.clips.recording_anywhere()),
                None
            );
        }

        /// A quit while a start makes its recording ready, on the blocking pool, waits for it: the
        /// start lets that recording go rather than put it in the slot, which lets TF2 go and
        /// deletes the note, before Fragbook ends
        #[test]
        fn test_a_quit_as_the_recording_is_made() {
            let fixture = Fixture::recording(FakeTf2::new("0", "0", "0.5"));
            let (making, made) = std::sync::mpsc::channel();
            *fixture.making.lock().unwrap() = Some(Arc::new(move || {
                let _ = making.send(());
                // As a slow one would, so that the quit comes meanwhile
                std::thread::sleep(Duration::from_millis(300));
            }));
            let request = fixture.request(ClipResolution::Window);
            let reply = fixture
                .runtime
                .spawn(fixture.clips.record(request, "password".into()));
            made.recv_timeout(Duration::from_secs(30)).unwrap();
            fixture.clips.quit();
            assert_eq!(fixture.clips.status().borrow().state, ClipState::Canceled);
            assert!(!fixture.note().exists());
            assert!(matches!(
                fixture.runtime.block_on(reply).unwrap(),
                Reply::ClipStarted(Err(error)) if error == "Fragbook is quitting"
            ));
        }

        /// A start while this instance puts back a note left over, which holds the clips' lock
        /// until TF2 has answered, waits for it, rather than take it for another recording's
        #[test]
        fn test_a_start_as_a_note_is_put_back() {
            let fixture = Fixture::new(FakeTf2::new("60", "0", "0.5"));
            LEFT.save(&fixture.note()).unwrap();
            let (restoring, restored) = std::sync::mpsc::channel();
            let first = AtomicBool::new(true);
            *fixture.tf2.hook.lock().unwrap() = Some(Arc::new(move |_command: &str| {
                if first.swap(false, Ordering::SeqCst) {
                    let _ = restoring.send(());
                    // Longer than a start would wait for the lock, as for a map that loads
                    std::thread::sleep(Duration::from_millis(500));
                }
            }));
            let slot = Arc::clone(&fixture.clips.slot);
            let restoring = fixture
                .runtime
                .spawn(async move { restore(&slot, "password").await });
            restored.recv_timeout(Duration::from_secs(30)).unwrap();
            assert_eq!(fixture.record(), Err("ffmpeg isn't installed".into()));
            fixture.runtime.block_on(restoring).unwrap();
            // Put back before the start read them as the user's
            assert_eq!(
                fixture.seen.lock().unwrap()[0].0.settings.host_framerate,
                0.0
            );
        }

        /// A note this version can't read is set aside, apart from one set aside before, and the
        /// recording goes on. One that can't be read at all refuses it.
        #[test]
        fn test_an_unreadable_note() {
            let fixture = Fixture::new(FakeTf2::new("0", "1", "0.5"));
            for held in ["not a note", "nor this"] {
                std::fs::write(fixture.note(), held).unwrap();
                assert_eq!(fixture.record(), Err("ffmpeg isn't installed".into()));
            }
            let mut aside: Vec<String> = std::fs::read_dir(fixture.dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("clip-restore.json.unreadable-")
                })
                .map(|path| std::fs::read_to_string(path).unwrap())
                .collect();
            aside.sort();
            assert_eq!(aside, ["nor this", "not a note"]);
            assert!(!fixture.note().exists());

            std::fs::create_dir(fixture.note()).unwrap();
            let error = fixture.record().unwrap_err();
            assert!(error.contains("couldn't be put back"), "{error}");
            assert!(fixture.note().is_dir());
            assert_eq!(fixture.seen.lock().unwrap().len(), 2);
        }

        /// A recording in another instance, which holds the clips' lock, or a start in this one,
        /// is told of to a play, which would take TF2 off it. A start meanwhile is refused.
        #[test]
        fn test_a_recording_anywhere() {
            let fixture = Fixture::new(FakeTf2::new("0", "1", "0.5"));
            let anywhere = || fixture.runtime.block_on(fixture.clips.recording_anywhere());
            assert_eq!(anywhere(), None);
            let elsewhere = fixture.lock();
            assert_eq!(anywhere(), Some(crate::clip::RECORDING_ELSEWHERE));
            drop(elsewhere);
            // Another test's child process may hold the lock a moment
            let deadline = Instant::now() + Duration::from_secs(30);
            while anywhere().is_some() {
                assert!(Instant::now() < deadline, "never let go");
                std::thread::sleep(Duration::from_millis(20));
            }

            let starting = super::Starting::begin(&fixture.clips.slot).unwrap();
            assert_eq!(anywhere(), Some(crate::clip::RECORDING));
            assert_eq!(
                fixture.record(),
                Err("Another clip is being recorded".into())
            );
            drop(starting);
            assert_eq!(fixture.tf2.sent(), Vec::<String>::new());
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
    pub(crate) fn new(_handle: &Handle, _dirs: ClipDirs, _tf2: SendCommand) -> Self {
        let (sender, status) = watch::channel(ClipStatus::default());
        Self {
            status,
            _sender: sender,
        }
    }

    pub(crate) fn status(&self) -> watch::Receiver<ClipStatus> {
        self.status.clone()
    }

    pub(crate) fn recording_anywhere(
        &self,
    ) -> impl Future<Output = Option<&'static str>> + Send + 'static {
        std::future::ready(None)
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
