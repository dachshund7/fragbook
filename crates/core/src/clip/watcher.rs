//! The watcher thread: it sees TF2's frames and sound through inotify, tells the recorder thread
//! of each frame once it's whole, stops TF2 while too many wait, and decides every timeout. It
//! never waits on the encoder, so that it can always stop TF2 in time, and it's the only thread
//! that signals TF2, so that no stop can come after the release's last continue.

use std::{
    fs::{self, File},
    io::{self, Read as _},
    mem::MaybeUninit,
    os::fd::{AsFd as _, OwnedFd},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering, mpsc::Sender},
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags},
};

use super::{
    Error, Tf2Source, Timeouts, frame_index,
    proc::{FileId, Tf2},
    recorder::Shared,
    tga::{self, Header},
    wav,
};

/// TF2 is stopped once this many frames wait, the one it's writing included: 200 MB at 4K
pub const STOP_AT: u32 = 8;

/// TF2 is continued once no more than this many frames wait
pub const CONTINUE_AT: u32 = 4;

/// How long the watcher waits for an event before looking at the time again
const TICK: Duration = Duration::from_millis(50);

/// What the encoder does with the frames left, once the recording's end was told
enum AfterTheEnd {
    Taking,
    Taken,
    Stalled,
}

/// What the recorder thread is told
#[derive(Debug)]
pub enum Event {
    /// The frame at this path is whole
    Frame(PathBuf),
    /// The recording has ended with this many frames, or failed
    End(Result<u32, Error>),
}

/// Makes the inotify that sees what TF2 writes in `session`, before TF2 plays the demo
///
/// # Errors
/// If it can't be made
pub fn watch(session: &Path) -> io::Result<OwnedFd> {
    let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
    inotify::add_watch(&fd, session, WatchFlags::CREATE | WatchFlags::CLOSE_WRITE)?;
    Ok(fd)
}

pub struct Watcher {
    pub inotify: OwnedFd,
    pub session: PathBuf,
    pub demo: PathBuf,
    pub tf2_source: Tf2Source,
    pub shared: Arc<Shared>,
    pub events: Sender<Event>,
    pub expected: u32,
    pub timeouts: Timeouts,
}

/// The watcher's state as it runs
struct State {
    tf2: Option<Tf2>,
    demo_file: Option<FileId>,
    /// Frames TF2 has begun
    created: u32,
    /// Frames passed on, which are whole: the first that isn't
    next: u32,
    header: Option<Header>,
    /// When the sound was finished
    sound_finished: Option<Instant>,
    /// When TF2 was stopped, and how many frames had been deleted then
    stopped: Option<(Instant, u32)>,
    started: Instant,
    /// When a frame last came, or TF2 was last continued
    progress: Instant,
    playing: Option<Instant>,
    last_look: Instant,
    /// Once the recording has ended, which was told, how many frames had been deleted when the
    /// encoder last took one: it's watched until it has taken every frame
    ended: Option<(Instant, u32)>,
}

impl Drop for State {
    fn drop(&mut self) {
        if self.stopped.is_some()
            && let Some(tf2) = &self.tf2
        {
            let _ = tf2.continue_();
        }
    }
}

impl Watcher {
    /// Runs until the recording ends, fails, or is let go
    pub fn run(self) {
        let now = Instant::now();
        let mut state = State {
            tf2: None,
            demo_file: FileId::of(&self.demo).ok(),
            created: 0,
            next: 0,
            header: None,
            sound_finished: None,
            stopped: None,
            started: now,
            progress: now,
            playing: None,
            last_look: now,
            ended: None,
        };
        // Whatever ends it, a panic too, the state's drop leaves TF2 running
        let result = self.watch(&mut state);
        drop(state);
        if let Some(result) = result {
            let failed = result.is_err();
            let _ = self.events.send(Event::End(result));
            // A write blocked on the encoder ends, so that the recorder sees why
            if failed {
                self.shared.kill_sink();
            }
        }
    }

    /// Watches until the end, which it returns, or until it's let go, when it returns `None`
    fn watch(&self, state: &mut State) -> Option<Result<u32, Error>> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 16 * 1024];
        loop {
            if self.shared.release.load(Ordering::SeqCst) {
                return None;
            }
            if let Err(error) = self.wait_for_events() {
                return Some(Err(Error::Io(error)));
            }
            let mut reader = inotify::Reader::new(self.inotify.as_fd(), &mut buffer);
            loop {
                match reader.next() {
                    Ok(event) => {
                        let flags = event.events();
                        let name = event
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned());
                        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                            if let Err(error) = self.rescan(state) {
                                return Some(Err(error));
                            }
                        } else if let Some(name) = name
                            && let Err(error) = self.handle(state, &name, flags)
                        {
                            return Some(Err(error));
                        }
                    }
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(rustix::io::Errno::INTR) => {}
                    Err(error) => return Some(Err(Error::Io(error.into()))),
                }
            }
            if self.shared.release.load(Ordering::SeqCst) {
                return None;
            }
            if state.ended.is_some() {
                match self.after_the_end(state, Instant::now()) {
                    AfterTheEnd::Taking => continue,
                    // Told already
                    AfterTheEnd::Taken => return None,
                    AfterTheEnd::Stalled => return Some(Err(Error::Stalled)),
                }
            }
            if let Some(end) = self.look(state) {
                return Some(end);
            }
        }
    }

    fn wait_for_events(&self) -> io::Result<()> {
        let mut fds = [PollFd::new(&self.inotify, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: TICK.as_nanos().try_into().unwrap_or(0),
        };
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Takes in an event of the file `name`
    fn handle(&self, state: &mut State, name: &str, flags: ReadFlags) -> Result<(), Error> {
        if name.eq_ignore_ascii_case("frame.wav") {
            if flags.contains(ReadFlags::CLOSE_WRITE)
                && state.sound_finished.is_none()
                && sound_finished(&self.session.join(name))
            {
                state.sound_finished = Some(Instant::now());
            }
            return Ok(());
        }
        let Some(index) = frame_index(name) else {
            return Ok(());
        };
        // One a rescan after an overflow counted already
        if flags.contains(ReadFlags::CREATE) && index < state.created {
            return Ok(());
        }
        if flags.contains(ReadFlags::CREATE) {
            // Frames come one at a time, in order, so the last is whole once this one begins: its
            // close can come after this, if a process forked meanwhile held a copy of it
            if state.next < state.created {
                self.take_if_whole(state, state.next)?;
            }
            if index != state.created || state.next != state.created {
                return Err(Error::BadFrame);
            }
            state.created += 1;
            state.progress = Instant::now();
            if state.created > self.expected + super::TOLERANCE {
                return Err(Error::Overran);
            }
        }
        if flags.contains(ReadFlags::CLOSE_WRITE) && index == state.next {
            self.take_if_whole(state, index)?;
        }
        Ok(())
    }

    /// Passes the frame `index` on if it's whole
    fn take_if_whole(&self, state: &mut State, index: u32) -> Result<(), Error> {
        let path = self.session.join(frame_name(index));
        let Some((header, len)) = read_header(&path) else {
            return Ok(());
        };
        if let Some(first) = state.header {
            if (first.width, first.height, first.bytes_per_pixel)
                != (header.width, header.height, header.bytes_per_pixel)
            {
                return Err(Error::SizeChanged);
            }
        } else {
            // Room for the frames that wait and the one TF2 writes, now that their size is known:
            // the header's, as the file may not be whole yet
            let needed = u64::from(STOP_AT + 2) * header.file_len();
            if free_space(&self.session).is_some_and(|free| free < needed) {
                return Err(Error::NoRoom);
            }
            state.header = Some(header);
        }
        if len == header.file_len() {
            state.next += 1;
            self.events
                .send(Event::Frame(path))
                .map_err(|_gone| Error::Canceled)?;
        }
        Ok(())
    }

    /// After inotify's queue overflowed: takes in what the folder holds
    fn rescan(&self, state: &mut State) -> Result<(), Error> {
        let mut indices: Vec<u32> = fs::read_dir(&self.session)
            .map_err(Error::Io)?
            .flatten()
            .filter_map(|entry| frame_index(&entry.file_name().to_string_lossy()))
            .filter(|&index| index >= state.next)
            .collect();
        indices.sort_unstable();
        for index in indices {
            if index >= state.created {
                state.created = index + 1;
                state.progress = Instant::now();
            }
            if index == state.next {
                self.take_if_whole(state, index)?;
            }
        }
        if state.sound_finished.is_none() && sound_finished(&self.session.join("frame.wav")) {
            state.sound_finished = Some(Instant::now());
        }
        Ok(())
    }

    /// Looks at TF2, the time and the frames waiting, and returns the end if it has come
    fn look(&self, state: &mut State) -> Option<Result<u32, Error>> {
        let now = Instant::now();
        let timeouts = &self.timeouts;

        if let Some(finished) = state.sound_finished {
            if state.next < state.created
                && let Err(error) = self.take_if_whole(state, state.next)
            {
                return Some(Err(error));
            }
            if state.next == state.created {
                // Told now, and watched on until the encoder has taken every frame
                let _ = self.events.send(Event::End(Ok(state.created)));
                state.ended = Some((now, self.shared.deleted.load(Ordering::SeqCst)));
                if state.stopped.take().is_some()
                    && let Some(tf2) = &state.tf2
                {
                    // No frame is to come
                    let _ = tf2.continue_();
                }
                return None;
            }
            // The last frame's close may come just after the sound's, as above
            if now - finished > Duration::from_secs(1) {
                return Some(Err(Error::BadFrame));
            }
        }

        if state.playing.is_none() && self.shared.playing.load(Ordering::SeqCst) {
            state.playing = Some(now);
        }
        if let Err(error) = self.find_tf2(state, now) {
            return Some(Err(error));
        }
        if let Some(tf2) = &state.tf2
            && tf2.ended()
        {
            return Some(Err(Error::Tf2Quit));
        }

        if state.created == 0 {
            let since = state.playing.unwrap_or(state.started);
            if now - since > timeouts.first_frame {
                return Some(Err(Error::NoFrames));
            }
            return None;
        }

        self.throttle(state, now)
    }

    /// Once the end was told: whether the encoder still takes the frames left, has taken them
    /// all, or has stopped taking them
    fn after_the_end(&self, state: &mut State, now: Instant) -> AfterTheEnd {
        let Some((since, deleted_then)) = state.ended else {
            return AfterTheEnd::Taking;
        };
        let deleted = self.shared.deleted.load(Ordering::SeqCst);
        if deleted >= state.created {
            AfterTheEnd::Taken
        } else if deleted != deleted_then {
            state.ended = Some((now, deleted));
            AfterTheEnd::Taking
        } else if now - since > self.timeouts.stall {
            AfterTheEnd::Stalled
        } else {
            AfterTheEnd::Taking
        }
    }

    /// Finds TF2 once it plays the demo
    fn find_tf2(&self, state: &mut State, now: Instant) -> Result<(), Error> {
        if state.tf2.is_some() {
            return Ok(());
        }
        let found = match self.tf2_source {
            Tf2Source::Pid(pid) => Tf2::open(pid).ok(),
            Tf2Source::Find => {
                let Some(playing) = state.playing else {
                    return Ok(());
                };
                if now - state.last_look < Duration::from_millis(250) {
                    return Ok(());
                }
                state.last_look = now;
                let found = state.demo_file.and_then(Tf2::find);
                if found.is_none() && now - playing > self.timeouts.find_tf2 {
                    return Err(Error::NotRunning);
                }
                found
            }
        };
        if let Some(tf2) = found {
            log::debug!("TF2 is process {}", tf2.pid());
            // For the cleanup at the next start, should the guard fail too
            if let Err(error) =
                super::session::write_pid(&self.session, tf2.pid(), tf2.start_time())
            {
                log::warn!("couldn't keep TF2's pid: {error}");
            }
            self.shared.found_tf2(tf2.pid(), tf2.start_time());
            state.tf2 = Some(tf2);
        }
        Ok(())
    }

    /// Stops TF2 while too many frames wait or the room runs short, and continues it once the
    /// encoder has caught up
    fn throttle(&self, state: &mut State, now: Instant) -> Option<Result<u32, Error>> {
        let deleted = self.shared.deleted.load(Ordering::SeqCst);
        let waiting = state.created.saturating_sub(deleted);
        let frame_len = state.header.map_or(0, |header| header.file_len());
        let short = free_space(&self.session).is_some_and(|free| free < 2 * frame_len);

        match state.stopped {
            None => {
                if waiting >= STOP_AT || short {
                    let tf2 = state.tf2.as_ref()?;
                    if let Err(error) = tf2.stop() {
                        return Some(Err(Error::Io(error)));
                    }
                    state.stopped = Some((now, deleted));
                } else if now - state.progress > self.timeouts.frame_gap {
                    return Some(Err(Error::FramesStopped {
                        frames: state.created,
                        expected: self.expected,
                    }));
                }
            }
            Some((since, deleted_then)) => {
                if waiting <= CONTINUE_AT && !short {
                    if let Some(tf2) = &state.tf2
                        && let Err(error) = tf2.continue_()
                    {
                        return Some(Err(Error::Io(error)));
                    }
                    state.stopped = None;
                    state.progress = now;
                } else if deleted != deleted_then {
                    state.stopped = Some((now, deleted));
                } else if now - since > self.timeouts.stall {
                    return Some(Err(Error::Stalled));
                }
            }
        }
        None
    }
}

/// The name of the frame `index`
#[must_use]
pub fn frame_name(index: u32) -> String {
    format!("frame{index:04}.tga")
}

/// The header of the frame at `path`, and the frame's length
fn read_header(path: &Path) -> Option<(Header, u64)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut head = [0; tga::HEADER_LEN];
    file.read_exact(&mut head).ok()?;
    Some((Header::parse(&head)?, len))
}

/// Whether the sound at `path` has been finished
fn sound_finished(path: &Path) -> bool {
    let read = || -> io::Result<bool> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        Ok(wav::finished(&head, len))
    };
    read().unwrap_or(false)
}

/// The room left where `path` is
pub fn free_space(path: &Path) -> Option<u64> {
    let stats = rustix::fs::statvfs(path).ok()?;
    Some(stats.f_bavail.saturating_mul(stats.f_frsize))
}
