//! The recorder thread, which takes each frame the watcher passes on to the encoder and deletes
//! it, makes the clip once the recording ends, and lets TF2 go however it ends

use std::{
    fs::{self, File},
    io::Read as _,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    Config, Error, Outcome, Status, TOLERANCE,
    ffmpeg::{Encoder, FrameSink, Killer},
    guard::Guard,
    session::{self, Lock, Session},
    tga::Header,
    vdm,
    watcher::{self, Event, Watcher},
};

/// What the threads of a recording share
#[derive(Default)]
pub struct Shared {
    /// Let go: the watcher ends, continuing TF2
    pub release: AtomicBool,
    /// Let go by the user, or by Fragbook quitting
    pub canceled: AtomicBool,
    /// TF2 has started the demo
    pub playing: AtomicBool,
    /// TF2 was sent `playdemo`, so it may be playing the demo, which the release then
    /// `disconnect`s from
    pub sent: AtomicBool,
    /// TF2 refused to play the demo, so the release doesn't `disconnect`
    pub refused: AtomicBool,
    /// Frames passed to the encoder and deleted
    pub deleted: AtomicU32,
    killer: Mutex<Option<Killer>>,
    guard: Mutex<Option<Guard>>,
}

impl Shared {
    /// Tells the guard which process TF2 is
    pub fn found_tf2(&self, pid: u32, start_time: u64) {
        if let Some(guard) = &mut *self.guard.lock().unwrap_or_else(PoisonError::into_inner)
            && let Err(error) = guard.set_pid(pid, start_time)
        {
            log::warn!("couldn't tell the guard TF2's pid: {error}");
        }
    }

    pub fn kill_sink(&self) {
        if let Some(kill) = &*self.killer.lock().unwrap_or_else(PoisonError::into_inner) {
            kill();
        }
    }
}

/// Sends the end commands it's given to TF2, and returns once TF2 has answered or it gave up:
/// each wait bounded, so that the release is. They're sent however the recording ended, as the
/// `.vdm`'s may not have run: TF2 also finishes the movie when it stops it itself.
pub type StopHook = Box<dyn FnOnce(String) + Send>;

/// Told of each change of the recording's status
pub type OnStatus = Arc<dyn Fn(Status) + Send + Sync>;

/// A recording running. Dropping it cancels it, and waits until TF2 is let go.
pub struct Recording {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// What `Recording::start` gives
pub struct Started {
    pub recording: Recording,
    /// The link to the demo that TF2 is to play
    pub demo: PathBuf,
}

impl Recording {
    /// Gets a recording of `config`'s clip ready, holding `lock` until it ends: TF2 is to play
    /// [`Started::demo`] next, and the recording to be told as `playdemo` is sent
    /// ([`Recording::playdemo_sent`]) and whether TF2 played it, with [`Recording::playing`] or
    /// [`Recording::refused`]. Its file I/O blocks.
    ///
    /// # Errors
    /// If ffmpeg can't encode, or the session can't be made
    pub fn start(
        config: Config,
        lock: Lock,
        stop: StopHook,
        on_status: OnStatus,
    ) -> Result<Started, Error> {
        super::ffmpeg::check()?;
        let sink = Box::new(Encoder::new(config.output_dir.clone(), config.max_height));
        Self::start_with(config, lock, sink, stop, on_status)
    }

    /// [`Recording::start`] with frames that go nowhere, for the tests of what drives a
    /// recording, which can't count on ffmpeg (CI's lacks libx264)
    ///
    /// # Errors
    /// If the session can't be made
    #[cfg(feature = "test-support")]
    pub fn start_discarding(
        config: Config,
        lock: Lock,
        stop: StopHook,
        on_status: OnStatus,
    ) -> Result<Started, Error> {
        Self::start_with(config, lock, Box::new(Discard), stop, on_status)
    }

    pub(crate) fn start_with(
        config: Config,
        lock: Lock,
        sink: Box<dyn FrameSink>,
        stop: StopHook,
        on_status: OnStatus,
    ) -> Result<Started, Error> {
        let expected = super::expected_frames(config.start, config.end, config.interval_per_tick);
        if config.start >= config.end || expected == 0 {
            return Err(Error::BadRange);
        }
        if expected > super::MAX_FRAMES {
            return Err(Error::TooLong);
        }
        if config.start < super::earliest_start(config.interval_per_tick) {
            return Err(Error::TooEarly);
        }
        // Room for the frames that wait at 1080p, before TF2 loads anything: the first frame's
        // size is checked against the room again
        let least = u64::from(watcher::STOP_AT + 2) * 1920 * 1080 * 3;
        if watcher::free_space(&config.root).is_some_and(|free| free < least) {
            return Err(Error::NoRoom);
        }
        if let Some(problem) = config.follow.as_deref().and_then(super::follow_problem) {
            return Err(Error::CantFollow(problem));
        }
        session::link(&config.tf_dir, &config.root)?;
        if let Some(name) = &config.follow {
            write_camera_config(&config.tf_dir, name)?;
        }
        let camera = config
            .follow
            .is_some()
            .then(|| camera_config_path(&config.tf_dir));

        Self::start_session(config, lock, sink, stop, on_status, expected).inspect_err(|_error| {
            // As the recording's release would
            if let Some(camera) = &camera {
                let _ = fs::remove_file(camera);
            }
        })
    }

    /// [`Self::start_with`], from the session on
    fn start_session(
        config: Config,
        lock: Lock,
        sink: Box<dyn FrameSink>,
        stop: StopHook,
        on_status: OnStatus,
        expected: u32,
    ) -> Result<Started, Error> {
        let lead = super::lead_ticks(config.interval_per_tick);
        let follows = config.follow.is_some();
        let restore = config.settings.restore(follows);
        let session = Session::create(&config.root, &config.demo, |prefix| {
            vdm::script(config.start, config.end, lead, prefix, restore, follows)
        })?;
        let demo = session.demo();

        let guard = match Guard::start(&session.path) {
            Ok(guard) => guard,
            Err(error) => {
                session::delete(&session.rename_away());
                return Err(Error::Io(error));
            }
        };
        let inotify = match watcher::watch(&session.path) {
            Ok(inotify) => inotify,
            Err(error) => {
                // First, as it would delete the session too
                guard.dismiss();
                session::delete(&session.rename_away());
                return Err(Error::Io(error));
            }
        };

        let shared = Arc::new(Shared {
            guard: Mutex::new(Some(guard)),
            ..Shared::default()
        });
        let (events, received) = mpsc::channel();
        let watcher = Watcher {
            inotify,
            session: session.path.clone(),
            demo: demo.clone(),
            tf2_source: config.tf2,
            shared: Arc::clone(&shared),
            events,
            expected,
            timeouts: config.timeouts,
        };
        let run = Run {
            config,
            session,
            _lock: lock,
            shared: Arc::clone(&shared),
            sink: Some(sink),
            stop: Some(stop),
            on_status,
            expected,
            events: received,
            watcher: None,
            ended: false,
        };
        // Should the thread not start, the run goes, and the guard with it, which deletes the
        // session
        let thread = thread::Builder::new()
            .name("clip-recorder".into())
            .spawn(move || run.run(watcher))
            .map_err(Error::Io)?;

        Ok(Started {
            recording: Self {
                shared,
                thread: Some(thread),
            },
            demo,
        })
    }

    /// `playdemo` is about to be sent: from now on TF2 may play the demo
    pub fn playdemo_sent(&self) {
        self.shared.sent.store(true, Ordering::SeqCst);
    }

    /// TF2 has started the demo
    pub fn playing(&self) {
        self.shared.playing.store(true, Ordering::SeqCst);
    }

    /// TF2 refused to play the demo: the recording is let go, without `disconnect`
    pub fn refused(&self) {
        self.shared.refused.store(true, Ordering::SeqCst);
        self.cancel();
    }

    /// Whether it has been let go, by [`Self::cancel`] or [`Self::refused`], or by quitting: it
    /// ends meanwhile, putting TF2's settings back
    #[must_use]
    pub fn is_let_go(&self) -> bool {
        self.shared.release.load(Ordering::SeqCst)
    }

    /// Lets the recording go, without a clip
    pub fn cancel(&self) {
        self.shared.canceled.store(true, Ordering::SeqCst);
        self.shared.release.store(true, Ordering::SeqCst);
        // A write blocked on a slow encoder ends
        self.shared.kill_sink();
    }

    /// Whether it has ended, TF2 let go
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The frames of [`Recording::start_discarding`], which go nowhere
#[cfg(feature = "test-support")]
struct Discard;

#[cfg(feature = "test-support")]
impl FrameSink for Discard {
    fn begin(&mut self, _header: &Header) -> Result<Killer, Error> {
        Ok(Box::new(|| {}))
    }

    fn write(&mut self, _pixels: &[u8]) -> Result<(), Error> {
        Ok(())
    }

    fn finish(&mut self, _sound: &Path) -> Result<PathBuf, Error> {
        Err(Error::NoFrames)
    }
}

/// The recorder thread's state
struct Run {
    config: Config,
    session: Session,
    _lock: Lock,
    shared: Arc<Shared>,
    sink: Option<Box<dyn FrameSink>>,
    stop: Option<StopHook>,
    on_status: OnStatus,
    expected: u32,
    events: Receiver<Event>,
    watcher: Option<JoinHandle<()>>,
    /// The `.vdm` reached the clip's end, which `disconnect`ed
    ended: bool,
}

impl Run {
    fn run(mut self, watcher: Watcher) {
        (self.on_status)(Status::Starting);
        let spawned = thread::Builder::new()
            .name("clip-watcher".into())
            .spawn(move || watcher.run());
        let result = match spawned {
            Ok(watcher) => {
                self.watcher = Some(watcher);
                panic::catch_unwind(AssertUnwindSafe(|| self.record()))
                    .unwrap_or(Err(Error::Panicked))
            }
            Err(error) => Err(Error::Io(error)),
        };
        // Not after the clip's end, when the `.vdm` did, as the user may be on a server by then
        let disconnect = self.shared.sent.load(Ordering::SeqCst)
            && !self.shared.refused.load(Ordering::SeqCst)
            && !self.ended
            && result.is_err();
        self.finish(vdm::end_commands(
            self.config.settings.restore(self.config.follow.is_some()),
            disconnect,
        ));
        let outcome = match result {
            Ok(clip) => Outcome::Saved(clip),
            Err(error) => {
                if self.shared.canceled.load(Ordering::SeqCst) {
                    Outcome::Canceled
                } else {
                    log::warn!("recording a clip failed: {error}");
                    Outcome::Failed(error.to_string())
                }
            }
        };
        (self.on_status)(Status::Finished(outcome));
    }

    /// Takes every frame, and makes the clip
    fn record(&mut self) -> Result<PathBuf, Error> {
        let mut buffer = Vec::new();
        let mut header: Option<Header> = None;
        let mut published: Option<Instant> = None;
        let sink = self.sink.as_mut().ok_or(Error::Canceled)?;
        loop {
            let event = self.events.recv().map_err(|_let_go| Error::Canceled)?;
            if self.shared.release.load(Ordering::SeqCst) {
                return Err(Error::Canceled);
            }
            match event {
                Event::Frame(path) => {
                    buffer.clear();
                    File::open(&path)
                        .and_then(|mut file| file.read_to_end(&mut buffer))
                        .map_err(Error::Io)?;
                    let frame = Header::parse(&buffer).ok_or(Error::BadFrame)?;
                    if header.is_none() {
                        let killer = sink.begin(&frame)?;
                        *self
                            .shared
                            .killer
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Some(killer);
                        // Canceled as it began
                        if self.shared.release.load(Ordering::SeqCst) {
                            self.shared.kill_sink();
                        }
                        header = Some(frame);
                    }
                    let pixels = usize::try_from(frame.pixels_len())
                        .ok()
                        .and_then(|len| buffer.get(frame.data_offset..frame.data_offset + len))
                        .ok_or(Error::BadFrame)?;
                    if let Err(error) = sink.write(pixels) {
                        return Err(watchers_reason(&self.events).unwrap_or(error));
                    }
                    fs::remove_file(&path).map_err(Error::Io)?;
                    let deleted = self.shared.deleted.fetch_add(1, Ordering::SeqCst) + 1;
                    if published.is_none_or(|at| at.elapsed() >= Duration::from_millis(500)) {
                        published = Some(Instant::now());
                        (self.on_status)(Status::Recording {
                            frames: deleted,
                            expected: self.expected,
                        });
                    }
                }
                Event::End(Ok(frames)) => {
                    if frames + TOLERANCE < self.expected {
                        return Err(Error::StoppedEarly {
                            frames,
                            expected: self.expected,
                        });
                    }
                    self.ended = true;
                    (self.on_status)(Status::Encoding);
                    let clip = sink
                        .finish(&sound(&self.session.path))
                        .map_err(|error| watchers_reason(&self.events).unwrap_or(error))?;
                    let stem = self
                        .config
                        .demo
                        .file_stem()
                        .map_or_else(|| "clip".into(), |stem| stem.to_string_lossy());
                    return session::place(
                        &clip,
                        &self.config.output_dir,
                        &stem,
                        self.config.start,
                    )
                    .map_err(Error::Io);
                }
                Event::End(Err(error)) => return Err(error),
            }
        }
    }

    /// Lets TF2 go, in this order: the watcher ends, continuing TF2, so that no stop comes after;
    /// the session is renamed away, so that TF2 stops the movie itself; ffmpeg is killed; TF2 is
    /// sent `commands`; the session is deleted; and the guard is told it's done
    fn finish(&mut self, commands: String) {
        self.shared.release.store(true, Ordering::SeqCst);
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        let released = self.session.rename_away();
        if self.config.follow.is_some() {
            let _ = fs::remove_file(camera_config_path(&self.config.tf_dir));
        }
        self.shared.kill_sink();
        // Its drop waits for ffmpeg and deletes its temporary files
        drop(self.sink.take());
        if let Some(stop) = self.stop.take() {
            stop(commands);
        }
        session::delete(&released);
        let guard = self
            .shared
            .guard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(guard) = guard {
            guard.dismiss();
        }
    }
}

/// Where TF2 finds [`vdm::CAMERA_CONFIG`]: `exec` runs files in `tf/cfg/` only
fn camera_config_path(tf_dir: &Path) -> PathBuf {
    tf_dir
        .join("cfg")
        .join(vdm::CAMERA_CONFIG)
        .with_extension("cfg")
}

/// Writes the config that points the camera at the player named `name`, replacing the last
/// recording's, which the lock says has ended
fn write_camera_config(tf_dir: &Path, name: &str) -> Result<(), Error> {
    let path = camera_config_path(tf_dir);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(Error::Io)?;
    }
    crate::write_atomically(&path, vdm::camera_config(name).as_bytes()).map_err(Error::Io)
}

/// Why the watcher ended the recording, if it did: it kills the encoder as it fails, which the
/// encoder's error would hide
fn watchers_reason(events: &Receiver<Event>) -> Option<Error> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::End(Err(error))) => return Some(error),
            Ok(_other) => {}
            Err(_none) => return None,
        }
    }
}

/// The movie's sound in `session`, by the name TF2 gave it
fn sound(session: &Path) -> PathBuf {
    fs::read_dir(session)
        .ok()
        .and_then(|entries| {
            entries.flatten().map(|entry| entry.path()).find(|path| {
                path.file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("frame.wav"))
            })
        })
        .unwrap_or_else(|| session.join("frame.wav"))
}
