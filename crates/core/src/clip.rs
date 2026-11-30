//! Recording part of a demo to an MP4, with TF2's `startmovie` (Linux only, but for the rules a
//! clip's ticks and name follow, which every platform's dialog checks)
//!
//! TF2 can't encode video itself on Linux, so it plays the demo with a `.vdm` that skips to the
//! clip and runs `startmovie … tga wav` there with `host_framerate` fixed. That writes an
//! uncompressed TGA for each frame, 24.9 MB at 4K, and the sound as a WAV. The frames go to a
//! folder in RAM (`session`), where the watcher sees each one finished (`watcher`) and the
//! recorder passes its pixels to ffmpeg and deletes it (`recorder`), stopping TF2 while too many
//! wait: with a fixed frame rate, the game's clock moves only as frames render, so that changes
//! nothing in the clip. At the end, the video and the sound go in an MP4 in the output folder.
//!
//! However a recording ends, TF2 is let go: continued, its movie stopped, and its settings put
//! back. If Fragbook dies, the guard (`guard`) does that, and the next start's `clean_up` is the
//! backstop.

#[cfg(target_os = "linux")]
pub mod audio;
#[cfg(target_os = "linux")]
mod cvar;
#[cfg(target_os = "linux")]
mod ffmpeg;
#[cfg(target_os = "linux")]
mod guard;
#[cfg(target_os = "linux")]
mod proc;
#[cfg(target_os = "linux")]
mod recorder;
#[cfg(target_os = "linux")]
mod session;
#[cfg(target_os = "linux")]
mod tga;
#[cfg(target_os = "linux")]
mod vdm;
#[cfg(target_os = "linux")]
mod watcher;
#[cfg(target_os = "linux")]
mod wav;

#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(target_os = "linux")]
pub use cvar::{Note, READ_COMMAND, RESTART_SOUND, Settings};
#[cfg(target_os = "linux")]
pub use recorder::{OnStatus, Recording, Started, StopHook};
#[cfg(target_os = "linux")]
pub use session::{LINK_NAME, Lock, root};
#[cfg(target_os = "linux")]
pub use vdm::{Restore, end_commands};

use crate::demo::analyzer::tick_seconds;

/// The frame rate the clips are recorded at
pub const FPS: u32 = 60;

/// The most frames a clip can have: frames are named `frame%04d.tga`, and longer names are untried
pub const MAX_FRAMES: u32 = 9_999;

/// How far before the clip the demo skips to, so that the game has caught up by the start
const LEAD: Duration = Duration::from_secs(2);

/// Why TF2's camera can't be pointed at the player named `name`, if it can't: `spec_player` takes
/// only a name (or its start, so a blank one could be anyone's; not a user ID, nor an entity
/// index, in a demo), in quotes, which a `"` would end and a line break split. Nor a `;`, which
/// may end the command even in quotes, and would run the rest of the name as one.
#[must_use]
pub fn follow_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("TF2 can't be told to follow a blank name")
    } else if name.len() > 128 {
        Some("TF2 can't be told to follow a name this long")
    } else if name.contains(['"', ';', '\n', '\r']) {
        Some("TF2 can't be told to follow a name with a quote, a semicolon or a line break")
    } else {
        None
    }
}

/// Whether TF2's camera can be pointed at the player named `name` ([`follow_problem`])
#[must_use]
pub fn can_follow(name: &str) -> bool {
    follow_problem(name).is_none()
}

/// How long a clip of ticks `start` to `end` is, in seconds
#[must_use]
pub fn clip_seconds(start: u32, end: u32, interval_per_tick: f32) -> f64 {
    f64::from(end.saturating_sub(start)) * tick_seconds(interval_per_tick)
}

/// The frames a clip of ticks `start` to `end` has
#[must_use]
pub fn expected_frames(start: u32, end: u32, interval_per_tick: f32) -> u32 {
    to_u32(clip_seconds(start, end, interval_per_tick) * f64::from(FPS))
}

/// The ticks in `seconds`, rounded
#[must_use]
pub fn seconds_to_ticks(seconds: f64, interval_per_tick: f32) -> u32 {
    let tick = tick_seconds(interval_per_tick);
    if tick <= 0.0 {
        return 0;
    }
    to_u32(seconds / tick)
}

/// The earliest tick a clip can start at: one that leaves room for the skip to [`LEAD`] before it,
/// so that the movie starts once the skip is over. One from the demo's start began while TF2 still
/// loaded the map, and came out short (ticks 1 to 668: "it wrote fewer frames").
#[must_use]
pub fn earliest_start(interval_per_tick: f32) -> u32 {
    lead_ticks(interval_per_tick).saturating_mul(2)
}

/// The ticks in [`LEAD`]
fn lead_ticks(interval_per_tick: f32) -> u32 {
    seconds_to_ticks(LEAD.as_secs_f64(), interval_per_tick)
}

/// `value` rounded, and clamped to `u32`'s range
fn to_u32(value: f64) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to u32's range"
    )]
    let value = value.round().clamp(0.0, f64::from(u32::MAX)) as u32;
    value
}

/// How far a clip's frame count may be from what its ticks make: 533 ticks gave 480 frames once,
/// and 481 three times
pub const TOLERANCE: u32 = 2;

/// Where TF2 is
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tf2Source {
    /// The `tf_linux64` that has the demo open, once it plays it
    Find,
    /// This process, which a test stands in for TF2 with
    Pid(u32),
}

/// How long a recording waits
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// For the first frame once TF2 plays the demo: the map's load and the skip to the clip
    pub first_frame: Duration,
    /// For the next frame while TF2 runs
    pub frame_gap: Duration,
    /// For the encoder to take a frame while TF2 is stopped
    pub stall: Duration,
    /// For TF2 to be found with the demo open, once it plays it: it closes the demo while it
    /// loads the map (for 12 s once), and opens it again to play it
    pub find_tf2: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            first_frame: Duration::from_mins(5),
            frame_gap: Duration::from_secs(30),
            stall: Duration::from_secs(15),
            find_tf2: Duration::from_mins(1),
        }
    }
}

/// A clip to record
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub struct Config {
    /// The demo, which TF2 plays through a link
    pub demo: PathBuf,
    /// TF2's `tf` folder
    pub tf_dir: PathBuf,
    /// Where the clip goes
    pub output_dir: PathBuf,
    /// The clip's first and last ticks
    pub start: u32,
    pub end: u32,
    pub interval_per_tick: f32,
    /// The settings TF2 had, which the end puts back
    pub settings: Settings,
    /// The folder in RAM: [`root`]
    pub root: PathBuf,
    pub tf2: Tf2Source,
    pub timeouts: Timeouts,
    /// The player whose view a SourceTV demo's clip shows, by the name they have at its start,
    /// else wherever SourceTV's camera is
    pub follow: Option<String>,
    /// The most rows the clip's video has: TF2 records at its window's size, and ffmpeg scales
    /// taller frames down to this, keeping their shape. None keeps the window's size.
    pub max_height: Option<u32>,
}

/// How a recording is going
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Waiting for TF2 to load the demo and skip to the clip
    Starting,
    /// `frames` of the `expected` are encoded
    Recording {
        frames: u32,
        expected: u32,
    },
    /// Every frame is in, and the clip is being made
    Encoding,
    Finished(Outcome),
}

/// How a recording ended
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The clip is at this path
    Saved(PathBuf),
    Canceled,
    /// Why it failed
    Failed(String),
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("ffmpeg isn't installed")]
    NoFfmpeg,
    #[error("ffmpeg can't encode H.264: it lacks libx264")]
    NoEncoder,
    #[error("another clip is being recorded")]
    Busy,
    #[error("{} isn't a folder only you can use", .0.display())]
    NotOurs(PathBuf),
    #[error("{} is in the way", .0.display())]
    InTheWay(PathBuf),
    #[error("there isn't enough room in /dev/shm for the frames")]
    NoRoom,
    #[error("no TF2 is playing the demo")]
    NotRunning,
    #[error("TF2's settings couldn't be read")]
    BadSetting,
    #[error("the clip has to end after it starts")]
    BadRange,
    #[error("the clip is longer than {MAX_FRAMES} frames")]
    TooLong,
    #[error("TF2 didn't start recording")]
    NoFrames,
    #[error("TF2 wrote a frame that couldn't be read")]
    BadFrame,
    #[error("TF2's window changed size")]
    SizeChanged,
    #[error("TF2 didn't stop recording at the clip's end")]
    Overran,
    #[error("TF2 stopped recording before the clip's end: it wrote {frames} of {expected} frames")]
    StoppedEarly { frames: u32, expected: u32 },
    #[error("TF2 stopped writing frames, after {frames} of {expected}")]
    FramesStopped { frames: u32, expected: u32 },
    #[error("the clip has to start 4 s into the demo or later, once TF2 has loaded it")]
    TooEarly,
    /// Why, as [`follow_problem`] says it
    #[error("{0}")]
    CantFollow(&'static str),
    #[error("the encoder stopped taking frames")]
    Stalled,
    #[error("TF2 quit")]
    Tf2Quit,
    #[error("ffmpeg failed{}", if log.is_empty() { String::new() } else { format!(": {log}") })]
    Ffmpeg { log: String },
    #[error("canceled")]
    Canceled,
    #[error("the recording failed unexpectedly")]
    Panicked,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The index of the frame named `name`: `frame0123.tga` is 123
#[must_use]
pub fn frame_index(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("frame")?.strip_suffix(".tga")?;
    if digits.len() < 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Where clips are saved: `Fragbook` in the videos folder the desktop names, or in `~/Videos`
#[must_use]
pub fn output_dir() -> Option<PathBuf> {
    videos_dir(dirs::video_dir(), dirs::home_dir().as_deref()).map(|videos| videos.join("Fragbook"))
}

/// The videos folder, from what `user-dirs.dirs` names (`named`): one set to the home folder is
/// unset, as the XDG standard has it (`XDG_VIDEOS_DIR="$HOME/"` is how a desktop leaves it out),
/// and `~/Videos` stands in
fn videos_dir(named: Option<PathBuf>, home: Option<&Path>) -> Option<PathBuf> {
    let is_home = |dir: &Path| home.is_some_and(|home| dir.components().eq(home.components()));
    named
        .filter(|dir| !is_home(dir))
        .or_else(|| home.map(|home| home.join("Videos")))
}

/// At startup: lets go of what a recording that didn't end left in `root` ([`root`]) and
/// `output_dir`, if none runs now
#[cfg(target_os = "linux")]
pub fn clean_up(root: &Path, output_dir: &Path) {
    session::clean_up(root, output_dir);
}
