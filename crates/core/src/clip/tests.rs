use std::path::PathBuf;

use super::*;

#[test]
fn test_expected_frames() {
    // The spike's: 533 ticks at 66.67 a second, 479.7 frames, of which TF2 wrote 480 or 481
    assert_eq!(expected_frames(312, 845, 0.015), 480);
    assert_eq!(expected_frames(8800, 9107, 0.015), 276);
    assert_eq!(expected_frames(10, 10, 0.015), 0);
    assert_eq!(lead_ticks(0.015), 133);
    assert_eq!(earliest_start(0.015), 266);
}

#[test]
fn test_can_follow() {
    assert!(can_follow("Sherlock"));
    assert!(can_follow("ΛLCHΣMIST"));
    assert!(can_follow("El Uno Vegetal"));
    assert!(!can_follow("x; quit"));
    assert!(!can_follow("say \"hi\""));
    assert!(!can_follow("a\nb"));
    assert!(!can_follow(" "));
    // Each says why
    assert_eq!(
        follow_problem("\u{3000}"),
        Some("TF2 can't be told to follow a blank name")
    );
    assert_eq!(
        follow_problem("x; quit"),
        Some("TF2 can't be told to follow a name with a quote, a semicolon or a line break")
    );
    assert_eq!(follow_problem("Sherlock"), None);
}

#[test]
fn test_videos_dir() {
    let home = PathBuf::from("/home/a");
    let home = Some(home.as_path());
    assert_eq!(
        videos_dir(Some("/home/a/Vids".into()), home),
        Some("/home/a/Vids".into())
    );
    // Left out, as the home folder: unset
    for left_out in ["/home/a", "/home/a/"] {
        assert_eq!(
            videos_dir(Some(left_out.into()), home),
            Some("/home/a/Videos".into())
        );
    }
    assert_eq!(videos_dir(None, home), Some("/home/a/Videos".into()));
    assert_eq!(videos_dir(None, None), None);
}

#[test]
fn test_frame_index() {
    assert_eq!(frame_index("frame0000.tga"), Some(0));
    assert_eq!(frame_index("frame0299.tga"), Some(299));
    assert_eq!(frame_index("frame12345.tga"), Some(12345));
    assert_eq!(frame_index("frame.wav"), None);
    assert_eq!(frame_index("frame12.tga"), None);
    assert_eq!(frame_index("frame+123.tga"), None);
    assert_eq!(watcher::frame_name(7), "frame0007.tga");
}

/// The recorder over a stand-in for TF2: a thread that writes frames and the sound as TF2 does,
/// waiting while a sleeping process stands stopped in its place, and a sink that collects what
/// it's given
mod recording {
    use std::{
        fs::{self, File, OpenOptions},
        io::{Seek as _, SeekFrom, Write as _},
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    use tempfile::TempDir;

    use super::super::{
        Config, Error, Outcome, Recording, Settings, Started, Status, Tf2Source, Timeouts,
        ffmpeg::{FrameSink, Killer},
        proc::{is_stopped, tests::Sleeper},
        session, tga,
        watcher::{STOP_AT, frame_name},
    };
    use crate::tests::eventually;

    /// The ticks of a clip of 20 frames, and of 40
    const TWENTY: (u32, u32) = (1000, 1022);
    const FORTY: (u32, u32) = (1000, 1044);

    #[derive(Default)]
    struct Collected {
        frames: Vec<Vec<u8>>,
        finished: bool,
    }

    /// How the sink behaves
    #[derive(Clone, Copy, Default)]
    struct Behavior {
        /// Time taken for each frame
        delay: Duration,
        /// Blocks from this frame on, until it's killed
        block_at: Option<usize>,
    }

    struct Sink {
        collected: Arc<Mutex<Collected>>,
        killed: Arc<AtomicBool>,
        behavior: Behavior,
        output_dir: PathBuf,
    }

    impl FrameSink for Sink {
        fn begin(&mut self, _header: &tga::Header) -> Result<Killer, Error> {
            let killed = Arc::clone(&self.killed);
            Ok(Box::new(move || killed.store(true, Ordering::SeqCst)))
        }

        fn write(&mut self, pixels: &[u8]) -> Result<(), Error> {
            let index = self.collected.lock().unwrap().frames.len();
            if self.behavior.block_at.is_some_and(|at| index >= at) {
                while !self.killed.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            thread::sleep(self.behavior.delay);
            if self.killed.load(Ordering::SeqCst) {
                return Err(Error::Ffmpeg {
                    log: "killed".into(),
                });
            }
            self.collected.lock().unwrap().frames.push(pixels.to_vec());
            Ok(())
        }

        fn finish(&mut self, sound: &Path) -> Result<PathBuf, Error> {
            assert!(sound.exists());
            self.collected.lock().unwrap().finished = true;
            let clip = session::temporary(&self.output_dir, "mp4");
            fs::write(&clip, "clip").unwrap();
            Ok(clip)
        }
    }

    /// What the stand-in for TF2 saw
    #[derive(Debug, Default)]
    struct Seen {
        written: usize,
        /// The most frames there were in the folder at once
        most_waiting: usize,
        /// How often it found the process stopped
        stops: usize,
    }

    /// What the stand-in for TF2 writes: frames of these sizes, then the sound finished if
    /// `finish`
    struct Script {
        sizes: Vec<(u16, u16)>,
        finish: bool,
        /// Time taken for each frame: TF2 takes 75 ms at 4K
        frame_time: Duration,
    }

    impl Script {
        fn frames(count: usize) -> Self {
            Self {
                sizes: vec![(8, 4); count],
                finish: true,
                frame_time: Duration::ZERO,
            }
        }
    }

    fn pixel(index: usize) -> u8 {
        u8::try_from(index % 251).unwrap()
    }

    /// Writes what `script` says into `session` as TF2 would: each frame created, written and
    /// closed in turn, never while `pid` is stopped, and the sound appended to after each
    fn fake_tf2(session: PathBuf, pid: u32, script: Script) -> JoinHandle<Seen> {
        thread::spawn(move || {
            let mut seen = Seen::default();
            let sound = session.join("frame.wav");
            let mut header = b"RIFF\0\0\0\0WAVE".to_vec();
            header.resize(44, 0);
            if fs::write(&sound, &header).is_err() {
                return seen;
            }
            for (index, &(width, height)) in script.sizes.iter().enumerate() {
                thread::sleep(script.frame_time);
                if is_stopped(pid) {
                    seen.stops += 1;
                    while is_stopped(pid) {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                let waiting = fs::read_dir(&session).map_or(0, |entries| {
                    entries
                        .flatten()
                        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tga"))
                        .count()
                });
                seen.most_waiting = seen.most_waiting.max(waiting + 1);
                // Gone once it's let go
                let Ok(mut file) =
                    File::create_new(session.join(frame_name(u32::try_from(index).unwrap())))
                else {
                    return seen;
                };
                let mut frame = tga::header(width, height, 24, 0x20).to_vec();
                let pixels = usize::from(width) * usize::from(height) * 3;
                frame.resize(frame.len() + pixels, pixel(index));
                file.write_all(&frame).unwrap();
                drop(file);
                seen.written += 1;
                let Ok(mut sound) = OpenOptions::new().append(true).open(&sound) else {
                    return seen;
                };
                sound.write_all(&[0; 64]).unwrap();
            }
            if script.finish
                && let Ok(mut file) = OpenOptions::new().write(true).open(&sound)
            {
                let len = file.metadata().unwrap().len();
                file.seek(SeekFrom::Start(4)).unwrap();
                file.write_all(&u32::try_from(len - 8).unwrap().to_le_bytes())
                    .unwrap();
            }
            seen
        })
    }

    struct Fixture {
        dir: TempDir,
        tf2: Sleeper,
        collected: Arc<Mutex<Collected>>,
        statuses: Arc<Mutex<Vec<Status>>>,
        stopped_with: Arc<Mutex<Vec<String>>>,
        timeouts: Timeouts,
        behavior: Behavior,
        follow: Option<String>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for folder in ["tf", "out", "demos"] {
                fs::create_dir(dir.path().join(folder)).unwrap();
            }
            fs::write(dir.path().join("demos/a.dem"), "demo").unwrap();
            Self {
                dir,
                tf2: Sleeper::new(),
                collected: Arc::default(),
                statuses: Arc::default(),
                stopped_with: Arc::default(),
                timeouts: Timeouts {
                    first_frame: Duration::from_secs(10),
                    frame_gap: Duration::from_secs(10),
                    stall: Duration::from_secs(10),
                    find_tf2: Duration::from_secs(10),
                },
                behavior: Behavior::default(),
                follow: None,
            }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().join("clips")
        }

        fn out(&self) -> PathBuf {
            self.dir.path().join("out")
        }

        fn start(&self, (start, end): (u32, u32)) -> Result<Started, Error> {
            let config = Config {
                demo: self.dir.path().join("demos/a.dem"),
                tf_dir: self.dir.path().join("tf"),
                output_dir: self.out(),
                start,
                end,
                interval_per_tick: 0.015,
                settings: Settings {
                    host_framerate: 0.0,
                    snd_mute_losefocus: 1.0,
                    engine_no_focus_sleep: 0.0,
                    volume: 1.0,
                    spec_autodirector: 1.0,
                    // Already off, which the clip leaves be
                    cl_spec_carrieditems: 0.0,
                },
                root: self.root(),
                tf2: Tf2Source::Pid(self.tf2.pid()),
                timeouts: self.timeouts,
                follow: self.follow.clone(),
                max_height: None,
            };
            let sink = Box::new(Sink {
                collected: Arc::clone(&self.collected),
                killed: Arc::default(),
                behavior: self.behavior,
                output_dir: self.out(),
            });
            let stopped_with = Arc::clone(&self.stopped_with);
            let statuses = Arc::clone(&self.statuses);
            let lock = session::Lock::take(&self.root())?;
            Recording::start_with(
                config,
                lock,
                sink,
                Box::new(move |commands| stopped_with.lock().unwrap().push(commands)),
                Arc::new(move |status| statuses.lock().unwrap().push(status)),
            )
        }

        /// Starts a recording that TF2 plays, as `script` says
        fn record(&self, ticks: (u32, u32), script: Script) -> (Recording, JoinHandle<Seen>) {
            let started = self.start(ticks).unwrap();
            started.recording.playdemo_sent();
            started.recording.playing();
            let session = started.demo.parent().unwrap().to_owned();
            let tf2 = fake_tf2(session, self.tf2.pid(), script);
            (started.recording, tf2)
        }

        fn outcome(&self) -> Outcome {
            assert!(eventually(|| {
                matches!(
                    self.statuses.lock().unwrap().last(),
                    Some(Status::Finished(_))
                )
            }));
            match self.statuses.lock().unwrap().last() {
                Some(Status::Finished(outcome)) => outcome.clone(),
                _ => unreachable!(),
            }
        }

        fn frames(&self) -> usize {
            self.collected.lock().unwrap().frames.len()
        }

        /// Checks that TF2 was let go: running, its sessions gone, and sent `commands`
        fn assert_let_go(&self, commands: &str) {
            assert!(eventually(|| self.stopped_with.lock().unwrap().len() == 1));
            assert_eq!(self.stopped_with.lock().unwrap()[0], commands);
            assert!(!is_stopped(self.tf2.pid()));
            let left: Vec<_> = fs::read_dir(self.root())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(left, ["lock"]);
        }
    }

    const END_COMMANDS: &str = "endmovie; disconnect; host_framerate 0; snd_mute_losefocus 1";

    /// Without `disconnect`: after the clip's end, which the `.vdm` `disconnect`ed, or where TF2
    /// was never sent `playdemo`, or refused it
    const RESTORED: &str = "endmovie; host_framerate 0; snd_mute_losefocus 1";

    #[test]
    fn test_records_a_clip() {
        let fixture = Fixture::new();
        let (recording, tf2) = fixture.record(TWENTY, Script::frames(20));
        let outcome = fixture.outcome();
        assert_eq!(outcome, Outcome::Saved(fixture.out().join("a-1000.mp4")));
        assert_eq!(
            fs::read_to_string(fixture.out().join("a-1000.mp4")).unwrap(),
            "clip"
        );
        let collected = fixture.collected.lock().unwrap();
        assert!(collected.finished);
        assert_eq!(collected.frames.len(), 20);
        for (index, frame) in collected.frames.iter().enumerate() {
            assert_eq!(frame.len(), 8 * 4 * 3);
            assert!(frame.iter().all(|&byte| byte == pixel(index)));
        }
        drop(collected);
        assert_eq!(tf2.join().unwrap().written, 20);
        fixture.assert_let_go(RESTORED);
        assert!(recording.is_finished() || eventually(|| recording.is_finished()));
        assert!(
            fixture
                .statuses
                .lock()
                .unwrap()
                .starts_with(&[Status::Starting])
        );
        drop(recording);

        // Another of the same ticks doesn't replace it
        let fixture = Fixture {
            dir: fixture.dir,
            ..Fixture::new()
        };
        let (_recording, _tf2) = fixture.record(TWENTY, Script::frames(20));
        assert_eq!(
            fixture.outcome(),
            Outcome::Saved(fixture.out().join("a-1000 (2).mp4"))
        );
    }

    /// A slow encoder stops TF2 while too many frames wait
    #[test]
    fn test_throttles() {
        let mut fixture = Fixture::new();
        fixture.behavior.delay = Duration::from_millis(15);
        let script = Script {
            frame_time: Duration::from_millis(3),
            ..Script::frames(40)
        };
        let (_recording, tf2) = fixture.record(FORTY, script);
        assert!(matches!(fixture.outcome(), Outcome::Saved(_)));
        let seen = tf2.join().unwrap();
        assert_eq!(fixture.frames(), 40);
        assert!(seen.stops > 0, "{seen:?}");
        // The stop takes a moment to come, longer while the other tests load the machine
        assert!(seen.most_waiting <= STOP_AT as usize + 3, "{seen:?}");
        fixture.assert_let_go(RESTORED);
    }

    #[test]
    fn test_cancel() {
        let mut fixture = Fixture::new();
        fixture.behavior.delay = Duration::from_millis(15);
        // Slower than the watcher, as TF2 is, so that it still writes when the cancel comes
        let script = Script {
            frame_time: Duration::from_millis(3),
            ..Script::frames(40)
        };
        let (recording, tf2) = fixture.record(FORTY, script);
        assert!(eventually(|| fixture.frames() >= 5));
        recording.cancel();
        assert_eq!(fixture.outcome(), Outcome::Canceled);
        assert!(tf2.join().unwrap().written < 40);
        fixture.assert_let_go(END_COMMANDS);
    }

    /// Dropping it cancels it, and waits until TF2 is let go
    #[test]
    fn test_dropped() {
        let mut fixture = Fixture::new();
        fixture.behavior.delay = Duration::from_millis(15);
        let (recording, _tf2) = fixture.record(FORTY, Script::frames(40));
        assert!(eventually(|| fixture.frames() >= 5));
        drop(recording);
        assert_eq!(
            fixture.statuses.lock().unwrap().last(),
            Some(&Status::Finished(Outcome::Canceled))
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    /// TF2 refusing the demo lets it go without `disconnect`, which would take the user off a
    /// server
    #[test]
    fn test_refused() {
        let fixture = Fixture::new();
        let started = fixture.start(TWENTY).unwrap();
        started.recording.refused();
        assert_eq!(fixture.outcome(), Outcome::Canceled);
        fixture.assert_let_go(RESTORED);
    }

    /// Canceled before `playdemo` was sent: no `disconnect`, which would take the user off a
    /// server
    #[test]
    fn test_canceled_before_playdemo() {
        let fixture = Fixture::new();
        let started = fixture.start(TWENTY).unwrap();
        started.recording.cancel();
        assert_eq!(fixture.outcome(), Outcome::Canceled);
        fixture.assert_let_go(RESTORED);
    }

    #[test]
    fn test_no_first_frame() {
        let mut fixture = Fixture::new();
        fixture.timeouts.first_frame = Duration::from_millis(300);
        let started = fixture.start(TWENTY).unwrap();
        started.recording.playdemo_sent();
        started.recording.playing();
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(Error::NoFrames.to_string())
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    #[test]
    fn test_stopped_early() {
        let fixture = Fixture::new();
        let (_recording, _tf2) = fixture.record(TWENTY, Script::frames(10));
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(
                Error::StoppedEarly {
                    frames: 10,
                    expected: 20
                }
                .to_string()
            )
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    /// A gap with no finished sound fails, but not while TF2 is stopped
    #[test]
    fn test_gap() {
        let mut fixture = Fixture::new();
        fixture.timeouts.frame_gap = Duration::from_millis(500);
        fixture.behavior.delay = Duration::from_millis(100);
        let script = Script {
            finish: false,
            frame_time: Duration::from_millis(3),
            ..Script::frames(12)
        };
        let (_recording, tf2) = fixture.record(TWENTY, script);
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(
                Error::FramesStopped {
                    frames: 12,
                    expected: 20
                }
                .to_string()
            )
        );
        // Not while it was stopped for longer than the gap, as the encoder took its time
        let seen = tf2.join().unwrap();
        assert_eq!(seen.written, 12);
        assert!(seen.stops > 0);
        fixture.assert_let_go(END_COMMANDS);
    }

    #[test]
    fn test_overran() {
        let fixture = Fixture::new();
        let (_recording, _tf2) = fixture.record(TWENTY, Script::frames(40));
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(Error::Overran.to_string())
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    #[test]
    fn test_size_changed() {
        let fixture = Fixture::new();
        let mut script = Script::frames(20);
        script.sizes[5] = (6, 4);
        let (_recording, _tf2) = fixture.record(TWENTY, script);
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(Error::SizeChanged.to_string())
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    /// An encoder that stops taking frames while TF2 is stopped is let go of
    #[test]
    fn test_stalled() {
        let mut fixture = Fixture::new();
        fixture.timeouts.stall = Duration::from_millis(300);
        fixture.behavior.block_at = Some(2);
        let (_recording, _tf2) = fixture.record(FORTY, Script::frames(40));
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(Error::Stalled.to_string())
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    /// An encoder that stops taking frames once TF2 has written them all, the sound finished, is
    /// let go of all the same: TF2 too fast for a stop to come
    #[test]
    fn test_stalled_after_the_end() {
        let mut fixture = Fixture::new();
        fixture.timeouts.stall = Duration::from_millis(300);
        fixture.behavior.block_at = Some(2);
        // Fewer than stop TF2, which so writes them all and finishes the sound
        let (_recording, tf2) = fixture.record((1000, 1007), Script::frames(6));
        assert_eq!(tf2.join().unwrap().written, 6);
        assert_eq!(
            fixture.outcome(),
            Outcome::Failed(Error::Stalled.to_string())
        );
        fixture.assert_let_go(END_COMMANDS);
    }

    /// A SourceTV clip that follows a player runs the camera's config, which goes with it
    #[test]
    fn test_following_a_player() {
        let mut fixture = Fixture::new();
        fixture.follow = Some("El Uno Vegetal".into());
        let started = fixture.start(TWENTY).unwrap();
        let config = fixture.dir.path().join("tf/cfg/fragbook-camera.cfg");
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "spec_autodirector 0\nspec_mode 4\nspec_player \"El Uno Vegetal\"\n"
        );
        let vdm = fs::read_to_string(started.demo.with_file_name("demo.vdm")).unwrap();
        assert!(vdm.contains("commands \"exec fragbook-camera\""), "{vdm}");
        started.recording.playdemo_sent();
        started.recording.playing();
        let session = started.demo.parent().unwrap().to_owned();
        let tf2 = fake_tf2(session, fixture.tf2.pid(), Script::frames(20));
        assert!(matches!(fixture.outcome(), Outcome::Saved(_)));
        tf2.join().unwrap();
        fixture.assert_let_go(&format!("{RESTORED}; spec_autodirector 1"));
        assert!(!config.exists());
        drop(started.recording);

        fixture.follow = Some("say \"hi\"".into());
        assert!(eventually(|| matches!(
            fixture.start(TWENTY),
            Err(Error::CantFollow(_))
        )));
    }

    /// One recording at a time
    #[test]
    fn test_busy() {
        let fixture = Fixture::new();
        let started = fixture.start(TWENTY).unwrap();
        assert!(matches!(fixture.start(TWENTY), Err(Error::Busy)));
        drop(started);
        // Another test's child process may hold the lock a moment: forked, it has the lock's file
        // until it runs its program
        assert!(eventually(|| fixture.start(TWENTY).is_ok()));
    }

    #[test]
    fn test_bad_ranges() {
        let fixture = Fixture::new();
        // Another test's child process may hold the lock a moment, as in `test_busy`
        for (ticks, error) in [
            ((1000, 1000), "BadRange"),
            ((1000, 900), "BadRange"),
            ((0, 20_000), "TooLong"),
            ((1, 668), "TooEarly"),
            ((265, 668), "TooEarly"),
        ] {
            assert!(eventually(|| fixture
                .start(ticks)
                .is_err_and(|got| format!("{got:?}") == error)));
        }
        // Nothing but the lock's folder
        assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
    }

    /// A stop never comes after the release's last continue
    #[test]
    fn test_never_left_stopped() {
        for _ in 0..5 {
            let mut fixture = Fixture::new();
            fixture.behavior.delay = Duration::from_millis(10);
            let (recording, _tf2) = fixture.record(FORTY, Script::frames(40));
            assert!(eventually(|| fixture.frames() >= 8));
            drop(recording);
            thread::sleep(Duration::from_millis(100));
            assert!(!is_stopped(fixture.tf2.pid()));
        }
    }
}
