//! The encoder and the mux: ffmpeg, given the frames' pixels on its stdin, and then the video and
//! the movie's sound
//!
//! ffmpeg is always run with `-nostdin` and its stdin a pipe or null: one that reads the terminal
//! while Fragbook is a background job is stopped by `SIGTTIN`.

use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use super::{Error, tga::Header};

/// The program, found on the `PATH`
const FFMPEG: &str = "ffmpeg";

/// Checks that ffmpeg can be run and has libx264
///
/// # Errors
/// [`Error::NoFfmpeg`] if it can't be run, [`Error::NoEncoder`] if it lacks libx264
pub fn check() -> Result<(), Error> {
    let output = Command::new(FFMPEG)
        .args(["-hide_banner", "-nostdin", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_error| Error::NoFfmpeg)?;
    let encoders = String::from_utf8_lossy(&output.stdout);
    if encoders
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some("libx264"))
    {
        Ok(())
    } else {
        Err(Error::NoEncoder)
    }
}

/// The size frames of `width` by `height` are scaled down to, if they're taller than
/// `max_height`: that high, and as wide as keeps their shape, both even, as 4:2:0 needs
fn scaled_size(width: u32, height: u32, max_height: Option<u32>) -> Option<(u32, u32)> {
    let scaled_height = max_height? & !1;
    if scaled_height == 0 || height <= scaled_height {
        return None;
    }
    // Half the width, rounded to the nearest whole number
    let half =
        (u64::from(width) * u64::from(scaled_height) + u64::from(height)) / (2 * u64::from(height));
    let scaled_width = u32::try_from(half.max(1) * 2).ok()?;
    Some((scaled_width, scaled_height))
}

/// The arguments that encode frames like `header`'s, given on stdin, to `video` (Matroska),
/// scaled down to at most `max_height` rows
#[must_use]
pub fn encode_args(
    header: &Header,
    fps: u32,
    max_height: Option<u32>,
    video: &Path,
) -> Vec<OsString> {
    let pixel_format = if header.bytes_per_pixel == 4 {
        "bgra"
    } else {
        "bgr24"
    };
    let flip = if header.top_down { "" } else { "vflip," };
    let size = match scaled_size(header.width, header.height, max_height) {
        // One scale both resizes and converts the colors. Lanczos keeps more of the detail than
        // the default bicubic as 4K's pixels are taken 4 into 1.
        Some((width, height)) => format!("scale={width}:{height}:flags=lanczos:"),
        // 4:2:0 needs even sizes, and cutting off an odd row keeps the rest pixel for pixel
        None => "crop=trunc(iw/2)*2:trunc(ih/2)*2,scale=".to_owned(),
    };
    let filters = format!("{flip}{size}out_color_matrix=bt709:out_range=tv,format=yuv420p");
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pixel_format",
        pixel_format,
        "-video_size",
        &format!("{}x{}", header.width, header.height),
        "-framerate",
        &fps.to_string(),
        "-i",
        "pipe:0",
        "-vf",
        &filters,
        "-c:v",
        "libx264",
        "-preset",
        "medium",
        "-crf",
        "18",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-colorspace",
        "bt709",
        "-color_range",
        "tv",
        "-f",
        "matroska",
        "-y",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(video.into());
    args
}

/// The loudness clips are made to: `YouTube`'s, -14 LUFS, with peaks at most -1 dBTP, so that a
/// clip sounds about as loud as other videos, whatever TF2's `volume` was
const LOUDNESS: &str = "I=-14:TP=-1:LRA=11";

/// The sample rate of a clip's sound: `loudnorm` gives 192 kHz
const SAMPLE_RATE: &str = "48000";

/// The arguments that measure the loudness of `sound`, which ffmpeg prints as JSON at the end
#[must_use]
pub fn measure_args(sound: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-i"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push(sound.into());
    args.extend(
        [
            "-af",
            &format!("loudnorm={LOUDNESS}:print_format=json"),
            "-f",
            "null",
            "-",
        ]
        .into_iter()
        .map(OsString::from),
    );
    args
}

/// What the first pass of `loudnorm` measured, for the second to apply as one gain
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    input_i: f64,
    input_tp: f64,
    input_lra: f64,
    input_thresh: f64,
    target_offset: f64,
}

impl Loudness {
    /// What ffmpeg's `log` of [`measure_args`] says, if it measured anything: silence measures
    /// -∞, which can't be normalized
    #[must_use]
    pub fn parse(log: &str) -> Option<Self> {
        let start = log.rfind('{')?;
        let end = start + log.get(start..)?.find('}')?;
        let json: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(log.get(start..=end)?).ok()?;
        let number = |name: &str| -> Option<f64> {
            let value: f64 = json.get(name)?.as_str()?.trim().parse().ok()?;
            value.is_finite().then_some(value)
        };
        Some(Self {
            input_i: number("input_i")?,
            input_tp: number("input_tp")?,
            input_lra: number("input_lra")?,
            input_thresh: number("input_thresh")?,
            target_offset: number("target_offset")?,
        })
    }

    /// The filter that makes sound so measured [`LOUDNESS`], with one gain throughout
    fn filter(&self) -> String {
        format!(
            "loudnorm={LOUDNESS}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:\
             offset={}:linear=true,aresample={SAMPLE_RATE}",
            self.input_i, self.input_tp, self.input_lra, self.input_thresh, self.target_offset
        )
    }
}

/// The arguments that put `video` and `sound` together in `output` (MP4), the sound made the
/// clips' loudness as `loudness` measured it, or kept as it is where that measured nothing
#[must_use]
pub fn mux_args(
    video: &Path,
    sound: &Path,
    loudness: Option<&Loudness>,
    output: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-i"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push(video.into());
    args.push("-i".into());
    args.push(sound.into());
    let filter = loudness.map_or_else(|| format!("aresample={SAMPLE_RATE}"), Loudness::filter);
    args.extend(
        [
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "copy",
            "-af",
            &filter,
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
            "-y",
        ]
        .into_iter()
        .map(OsString::from),
    );
    args.push(output.into());
    args
}

/// An ffmpeg that another thread can kill, as one blocked writing to it, or waiting for it, can't
#[derive(Clone)]
pub struct Process {
    child: Arc<Mutex<Child>>,
    log: PathBuf,
}

impl Process {
    /// Runs ffmpeg with `args`, its stderr to `log`, and its stdin piped if `stdin`
    ///
    /// # Errors
    /// [`Error::NoFfmpeg`] if it can't be run, or the log can't be made
    pub fn spawn(
        args: &[OsString],
        log: &Path,
        stdin: bool,
    ) -> Result<(Self, Option<ChildStdin>), Error> {
        let stderr = File::create(log).map_err(Error::Io)?;
        let mut child = Command::new(FFMPEG)
            .args(args)
            .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .map_err(|_error| Error::NoFfmpeg)?;
        let input = child.stdin.take();
        let process = Self {
            child: Arc::new(Mutex::new(child)),
            log: log.to_owned(),
        };
        Ok((process, input))
    }

    /// Kills it, if it's still running
    pub fn kill(&self) {
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        // It may have ended, which is no error here
        let _ = child.kill();
    }

    /// Waits for it to end
    ///
    /// # Errors
    /// [`Error::Ffmpeg`] with the end of its log, if it failed or was killed
    pub fn wait(&self) -> Result<(), Error> {
        loop {
            let status = self
                .child
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .try_wait()
                .map_err(Error::Io)?;
            match status {
                Some(status) if status.success() => return Ok(()),
                Some(_failed) => return Err(self.error()),
                // Not holding the lock meanwhile, so that it can be killed
                None => thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    /// What it wrote to its log
    #[must_use]
    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Its failure, with the end of its log
    #[must_use]
    pub fn error(&self) -> Error {
        Error::Ffmpeg {
            log: log_tail(&self.log),
        }
    }
}

/// The last kilobyte or so of the log at `path`
fn log_tail(path: &Path) -> String {
    const TAIL: u64 = 1024;
    let read = || -> io::Result<String> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
    };
    read().unwrap_or_default()
}

/// What kills a sink from another thread
pub type Killer = Box<dyn Fn() + Send + Sync>;

/// What takes the frames' pixels and makes the clip: ffmpeg's encoder and mux, or what a test
/// collects them in
pub trait FrameSink: Send {
    /// Starts taking frames like `header`'s, and returns what kills it from another thread
    ///
    /// # Errors
    /// If the encoder can't be started
    fn begin(&mut self, header: &Header) -> Result<Killer, Error>;

    /// Takes a frame's pixels
    ///
    /// # Errors
    /// If the encoder failed or was killed
    fn write(&mut self, pixels: &[u8]) -> Result<(), Error>;

    /// Ends the video once every frame is written, adds `sound` to it, and returns the clip: a
    /// temporary file in the output folder
    ///
    /// # Errors
    /// If the encoder or the mux failed or was killed
    fn finish(&mut self, sound: &Path) -> Result<PathBuf, Error>;
}

/// The sink that encodes the video with ffmpeg, then puts it and the sound in an MP4
pub struct Encoder {
    output_dir: PathBuf,
    /// The most rows the video has
    max_height: Option<u32>,
    /// The temporary files it made, deleted as it's dropped
    temporaries: Vec<PathBuf>,
    /// The ffmpeg running, which the killer kills
    running: Arc<Mutex<Option<Process>>>,
    killed: Arc<AtomicBool>,
    stdin: Option<ChildStdin>,
}

impl Encoder {
    /// An encoder of clips to `output_dir`, at most `max_height` rows high
    #[must_use]
    pub fn new(output_dir: PathBuf, max_height: Option<u32>) -> Self {
        Self {
            output_dir,
            max_height,
            temporaries: Vec::new(),
            running: Arc::default(),
            killed: Arc::default(),
            stdin: None,
        }
    }

    fn temporary(&mut self, extension: &str) -> PathBuf {
        let path = super::session::temporary(&self.output_dir, extension);
        self.temporaries.push(path.clone());
        path
    }

    /// Runs ffmpeg with `args`, where the killer can kill it
    fn spawn(&mut self, args: &[OsString], stdin: bool) -> Result<Process, Error> {
        let log = self.temporary("log");
        let (process, input) = Process::spawn(args, &log, stdin)?;
        self.stdin = input;
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = Some(process.clone());
        // Killed as it started
        if self.killed.load(Ordering::SeqCst) {
            process.kill();
        }
        Ok(process)
    }

    fn running(&self) -> Option<Process> {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl FrameSink for Encoder {
    fn begin(&mut self, header: &Header) -> Result<Killer, Error> {
        let video = self.temporary("mkv");
        let args = encode_args(header, super::vdm::FPS, self.max_height, &video);
        self.spawn(&args, true)?;
        let running = Arc::clone(&self.running);
        let killed = Arc::clone(&self.killed);
        Ok(Box::new(move || {
            killed.store(true, Ordering::SeqCst);
            if let Some(process) = &*running.lock().unwrap_or_else(PoisonError::into_inner) {
                process.kill();
            }
        }))
    }

    fn write(&mut self, pixels: &[u8]) -> Result<(), Error> {
        let (Some(process), Some(stdin)) = (self.running(), &mut self.stdin) else {
            return Err(Error::Ffmpeg { log: String::new() });
        };
        stdin.write_all(pixels).map_err(|_error| process.error())
    }

    fn finish(&mut self, sound: &Path) -> Result<PathBuf, Error> {
        let encoder = self.running().ok_or(Error::NoFrames)?;
        // The end of its input ends the video
        drop(self.stdin.take());
        encoder.wait()?;

        let video = self
            .temporaries
            .iter()
            .find(|path| path.extension().is_some_and(|extension| extension == "mkv"))
            .cloned()
            .ok_or(Error::NoFrames)?;
        let measure = self.spawn(&measure_args(sound), false)?;
        measure.wait()?;
        let loudness = Loudness::parse(&measure.log());
        if loudness.is_none() {
            log::info!("The clip's sound is silent, and is kept as it is");
        }
        let clip = self.temporary("mp4");
        let args = mux_args(&video, sound, loudness.as_ref(), &clip);
        self.spawn(&args, false)?.wait()?;
        Ok(clip)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(process) = self.running() {
            process.kill();
            let _ = process.wait();
        }
        // The clip is gone from here once it's named
        for path in &self.temporaries {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(args: &[OsString]) -> String {
        args.iter()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn test_encode_args() {
        let header = Header::parse(&crate::clip::tga::header(3840, 2160, 24, 0x20)).unwrap();
        assert_eq!(
            joined(&encode_args(&header, 60, None, Path::new("/v/.clip.mkv"))),
            "-hide_banner -nostdin -loglevel error -f rawvideo -pixel_format bgr24 -video_size \
             3840x2160 -framerate 60 -i pipe:0 -vf crop=trunc(iw/2)*2:trunc(ih/2)*2,\
             scale=out_color_matrix=bt709:out_range=tv,format=yuv420p -c:v libx264 -preset \
             medium -crf 18 -color_primaries bt709 -color_trc bt709 -colorspace bt709 \
             -color_range tv -f matroska -y /v/.clip.mkv"
        );
        let bottom_up = Header::parse(&crate::clip::tga::header(4, 2, 32, 0x08)).unwrap();
        let args = joined(&encode_args(&bottom_up, 60, None, Path::new("v.mkv")));
        assert!(args.contains("-pixel_format bgra"));
        assert!(args.contains("-vf vflip,crop"));

        // Scaled down, its size still the frames' as TF2 wrote them
        let args = joined(&encode_args(&header, 60, Some(1080), Path::new("v.mkv")));
        assert!(args.contains("-video_size 3840x2160"), "{args}");
        assert!(
            args.contains(
                "-vf scale=1920:1080:flags=lanczos:out_color_matrix=bt709:out_range=tv,\
                 format=yuv420p -c:v"
            ),
            "{args}"
        );
        let bottom_up = Header::parse(&crate::clip::tga::header(3840, 2160, 24, 0x08)).unwrap();
        let args = joined(&encode_args(&bottom_up, 60, Some(720), Path::new("v.mkv")));
        assert!(
            args.contains("-vf vflip,scale=1280:720:flags=lanczos:"),
            "{args}"
        );
        // No taller than it was: cut to even sizes alone
        let args = joined(&encode_args(&header, 60, Some(2160), Path::new("v.mkv")));
        assert!(args.contains("-vf crop="), "{args}");
    }

    #[test]
    fn test_scaled_size() {
        assert_eq!(scaled_size(3840, 2160, None), None);
        assert_eq!(scaled_size(3840, 2160, Some(1080)), Some((1920, 1080)));
        assert_eq!(scaled_size(3840, 2160, Some(720)), Some((1280, 720)));
        assert_eq!(scaled_size(2560, 1440, Some(1080)), Some((1920, 1080)));
        // Ultrawide and 16:10, keeping their shape
        assert_eq!(scaled_size(3440, 1440, Some(1080)), Some((2580, 1080)));
        assert_eq!(scaled_size(1920, 1200, Some(1080)), Some((1728, 1080)));
        // A window of odd size: 1279.2 wide, to the nearest even width
        assert_eq!(scaled_size(1281, 721, Some(720)), Some((1280, 720)));
        // Never up, nor to the same height
        assert_eq!(scaled_size(1920, 1080, Some(1080)), None);
        assert_eq!(scaled_size(1280, 720, Some(1080)), None);
        // An odd height to the even one below it, and none at all
        assert_eq!(scaled_size(3840, 2160, Some(1081)), Some((1920, 1080)));
        assert_eq!(scaled_size(3840, 2160, Some(1)), None);
        // A sliver keeps a width
        assert_eq!(scaled_size(1, 2000, Some(720)), Some((2, 720)));
        assert_eq!(
            scaled_size(u32::from(u16::MAX), u32::from(u16::MAX), Some(1080)),
            Some((1080, 1080))
        );
    }

    /// A WAV of `seconds` of a quiet 440 Hz tone, as TF2 writes them: 44.1 kHz, stereo, 16 bits
    fn tone(path: &Path, seconds: f32) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a short test sound"
        )]
        let data = (44_100.0 * seconds) as u32 * 4;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(44_100u32.to_le_bytes());
        wav.extend((44_100u32 * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data.to_le_bytes());
        for sample in 0..data / 4 {
            let phase = f64::from(sample) * 440.0 * std::f64::consts::TAU / 44_100.0;
            #[expect(clippy::cast_possible_truncation, reason = "a sample of at most 2000")]
            let value = (phase.sin() * 2000.0) as i16;
            wav.extend(value.to_le_bytes());
            wav.extend(value.to_le_bytes());
        }
        std::fs::write(path, wav).unwrap();
    }

    /// A clip of 30 frames of 65 by 37 pixels, an odd size, encoded with `max_height` into `dir`,
    /// with the encoder that has it, as dropping it deletes the clip
    fn encode(dir: &Path, max_height: Option<u32>) -> (Encoder, PathBuf) {
        let sound = dir.join("frame.wav");
        tone(&sound, 1.0);
        let header = Header::parse(&crate::clip::tga::header(65, 37, 24, 0x20)).unwrap();
        let mut encoder = Encoder::new(dir.to_owned(), max_height);
        let _killer = encoder.begin(&header).unwrap();
        let pixels = usize::try_from(header.pixels_len()).unwrap();
        for index in 0..30u8 {
            encoder.write(&vec![index * 8; pixels]).unwrap();
        }
        let clip = encoder.finish(&sound).unwrap();
        (encoder, clip)
    }

    /// What ffprobe says of `clip`'s streams, a `key=value` a line
    fn probe(clip: &Path) -> String {
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries"])
            .arg(
                "stream=codec_name,pix_fmt,width,height,nb_read_frames,color_space,\
                 color_primaries,color_transfer,r_frame_rate",
            )
            .args(["-count_frames", "-of", "default=noprint_wrappers=1"])
            .arg(clip)
            .output()
            .unwrap();
        String::from_utf8(probe.stdout).unwrap()
    }

    /// The real encoder, where ffmpeg can encode H.264: CI's can't
    #[test]
    fn test_encoder() {
        if check().is_err() {
            eprintln!("skipped: no ffmpeg with libx264");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sound = dir.path().join("frame.wav");
        // Its odd size cropped to an even one
        let (encoder, clip) = encode(dir.path(), None);

        let probe = probe(&clip);
        for line in [
            "codec_name=h264",
            "width=64",
            "height=36",
            "pix_fmt=yuv420p",
            "color_space=bt709",
            "color_primaries=bt709",
            "color_transfer=bt709",
            "r_frame_rate=60/1",
            "nb_read_frames=30",
            "codec_name=aac",
        ] {
            assert!(
                probe.lines().any(|found| found == line),
                "{line} in {probe}"
            );
        }

        // Its sound, quiet, made -14 LUFS
        let measured = Command::new(FFMPEG)
            .args(measure_args(&clip))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let loudness = Loudness::parse(&String::from_utf8_lossy(&measured.stderr)).unwrap();
        assert!((loudness.input_i + 14.0).abs() < 1.0, "{loudness:?}");

        // Its temporary files go with it, but for the clip, which is named next
        drop(encoder);
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0], sound);
    }

    /// Scaled down by ffmpeg, which takes the scale's arguments
    #[test]
    fn test_encoder_scales() {
        if check().is_err() {
            eprintln!("skipped: no ffmpeg with libx264");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // 65 by 37 to 20 rows: 35.1 wide, to the nearest even width
        let (_encoder, clip) = encode(dir.path(), Some(20));
        let probe = probe(&clip);
        for line in [
            "width=36",
            "height=20",
            "pix_fmt=yuv420p",
            "color_space=bt709",
            "nb_read_frames=30",
        ] {
            assert!(
                probe.lines().any(|found| found == line),
                "{line} in {probe}"
            );
        }
    }

    /// Killed from another thread, as a cancel does, a write blocked on it ends
    #[test]
    fn test_encoder_killed() {
        if check().is_err() {
            eprintln!("skipped: no ffmpeg with libx264");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let header = Header::parse(&crate::clip::tga::header(640, 360, 24, 0x20)).unwrap();
        let mut encoder = Encoder::new(dir.path().to_owned(), None);
        let killer = encoder.begin(&header).unwrap();
        killer();
        let pixels = vec![0; usize::try_from(header.pixels_len()).unwrap()];
        let failed =
            crate::tests::soon(move || (0..1000).find_map(|_| encoder.write(&pixels).err()));
        assert!(matches!(failed, Some(Error::Ffmpeg { .. })));
    }

    /// ffmpeg's log of the measure, as 6.1 prints it, for a tone and for silence
    const MEASURED: &str = "size=N/A time=00:00:00.00 bitrate=N/A speed=   0x\n\
        [Parsed_loudnorm_0 @ 0x559bc457c480] \n{\n\t\"input_i\" : \"-21.75\",\n\
        \t\"input_tp\" : \"-21.07\",\n\t\"input_lra\" : \"0.00\",\n\
        \t\"input_thresh\" : \"-31.75\",\n\t\"output_i\" : \"-14.05\",\n\
        \t\"output_tp\" : \"-13.32\",\n\t\"output_lra\" : \"0.00\",\n\
        \t\"output_thresh\" : \"-24.05\",\n\t\"normalization_type\" : \"linear\",\n\
        \t\"target_offset\" : \"0.05\"\n}\n";

    #[test]
    fn test_loudness() {
        let loudness = Loudness::parse(MEASURED).unwrap();
        assert_eq!(
            loudness,
            Loudness {
                input_i: -21.75,
                input_tp: -21.07,
                input_lra: 0.0,
                input_thresh: -31.75,
                target_offset: 0.05,
            }
        );
        let silence = MEASURED
            .replace("\"-21.75\"", "\"-inf\"")
            .replace("\"-21.07\"", "\"-inf\"");
        assert_eq!(Loudness::parse(&silence), None);
        assert_eq!(Loudness::parse("no JSON"), None);
    }

    #[test]
    fn test_mux_args() {
        let loudness = Loudness::parse(MEASURED).unwrap();
        assert_eq!(
            joined(&mux_args(
                Path::new("v.mkv"),
                Path::new("frame.wav"),
                Some(&loudness),
                Path::new("out.mp4")
            )),
            "-hide_banner -nostdin -loglevel error -i v.mkv -i frame.wav -map 0:v -map 1:a -c:v \
             copy -af loudnorm=I=-14:TP=-1:LRA=11:measured_I=-21.75:measured_TP=-21.07:\
             measured_LRA=0:measured_thresh=-31.75:offset=0.05:linear=true,aresample=48000 -c:a \
             aac -b:a 192k -movflags +faststart -f mp4 -y out.mp4"
        );
        // Silence, kept as it is
        let silent = joined(&mux_args(
            Path::new("v.mkv"),
            Path::new("frame.wav"),
            None,
            Path::new("out.mp4"),
        ));
        assert!(silent.contains("-af aresample=48000 -c:a"), "{silent}");
        assert_eq!(
            joined(&measure_args(Path::new("frame.wav"))),
            "-hide_banner -nostdin -i frame.wav -af loudnorm=I=-14:TP=-1:LRA=11:print_format=json \
             -f null -"
        );
    }
}
