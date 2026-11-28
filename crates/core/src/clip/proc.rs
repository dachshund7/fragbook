//! TF2's process: found by the demo it has open, stopped and continued through a pidfd, so that a
//! pid used again by another process is never signaled

use std::{
    fs, io,
    os::{fd::OwnedFd, unix::fs::MetadataExt as _},
    path::Path,
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal},
};

/// The name of the native TF2's process
const TF2_NAME: &str = "tf_linux64";

/// A file, by its device and inode: `/proc`'s links name the target of the link TF2 opened, so
/// they're compared by what they are
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    dev: u64,
    ino: u64,
}

impl FileId {
    /// The file `path` names, following links
    ///
    /// # Errors
    /// If it can't be read
    pub fn of(path: &Path) -> io::Result<Self> {
        let metadata = fs::metadata(path)?;
        Ok(Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
        })
    }
}

/// A process to stop and continue
#[derive(Debug)]
pub struct Tf2 {
    pid: u32,
    pidfd: OwnedFd,
    start_time: u64,
}

impl Tf2 {
    /// The process `pid`
    ///
    /// # Errors
    /// If it isn't running
    pub fn open(pid: u32) -> io::Result<Self> {
        let raw = Pid::from_raw(pid.try_into().map_err(io::Error::other)?)
            .ok_or_else(|| io::Error::other("pid 0"))?;
        let pidfd = pidfd_open(raw, PidfdFlags::empty())?;
        // Read after the pidfd is open, so that it's this process's
        let start_time = start_time(pid).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(Self {
            pid,
            pidfd,
            start_time,
        })
    }

    /// The TF2 that has `file` open, if one does
    #[must_use]
    pub fn find(file: FileId) -> Option<Self> {
        fs::read_dir("/proc")
            .ok()?
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .filter(|&pid| {
                fs::read_to_string(format!("/proc/{pid}/comm"))
                    .is_ok_and(|name| name.trim_end() == TF2_NAME)
            })
            .filter_map(|pid| Self::open(pid).ok())
            .find(|tf2| tf2.has_open(file))
    }

    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// When it started, in clock ticks after boot, which tells it from a process given its pid
    /// after it
    #[must_use]
    pub fn start_time(&self) -> u64 {
        self.start_time
    }

    /// Whether it has `file` open
    #[must_use]
    pub fn has_open(&self, file: FileId) -> bool {
        let Ok(fds) = fs::read_dir(format!("/proc/{}/fd", self.pid)) else {
            return false;
        };
        fds.flatten()
            .any(|fd| FileId::of(&fd.path()).is_ok_and(|id| id == file))
    }

    /// Stops it
    ///
    /// # Errors
    /// If it has ended
    pub fn stop(&self) -> io::Result<()> {
        pidfd_send_signal(&self.pidfd, Signal::STOP).map_err(Into::into)
    }

    /// Continues it
    ///
    /// # Errors
    /// If it has ended
    pub fn continue_(&self) -> io::Result<()> {
        pidfd_send_signal(&self.pidfd, Signal::CONT).map_err(Into::into)
    }

    /// Whether it has ended
    #[must_use]
    pub fn ended(&self) -> bool {
        let mut fds = [PollFd::new(&self.pidfd, PollFlags::IN)];
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        poll(&mut fds, Some(&now)).is_ok_and(|ready| ready > 0)
    }
}

/// The fields of `/proc/<pid>/stat` after its name, which is in parentheses and may hold spaces:
/// the state first
fn stat_fields(pid: u32) -> Option<Vec<String>> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_name) = stat.rsplit_once(')')?;
    Some(after_name.split_whitespace().map(str::to_owned).collect())
}

/// When `pid` started, in clock ticks after boot: the stat's 22nd field
#[must_use]
pub fn start_time(pid: u32) -> Option<u64> {
    stat_fields(pid)?.get(22 - 3)?.parse().ok()
}

/// Whether `pid` is stopped
#[must_use]
pub fn is_stopped(pid: u32) -> bool {
    stat_fields(pid).is_some_and(|fields| fields.first().is_some_and(|state| state == "T"))
}

/// Continues `pid` if it's stopped and still the process that started at `start_time`
pub fn continue_if_stopped(pid: u32, start_time: u64) {
    let Ok(tf2) = Tf2::open(pid) else {
        return;
    };
    if tf2.start_time == start_time && is_stopped(pid) {
        log::info!("continuing TF2 ({pid}), which an old recording left stopped");
        let _ = tf2.continue_();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        process::{Child, Command},
        thread,
        time::Duration,
    };

    use super::*;

    /// A process to stop and continue, killed as it's dropped
    pub(crate) struct Sleeper(pub Child);

    impl Sleeper {
        pub(crate) fn new() -> Self {
            Self(Command::new("sleep").arg("600").spawn().unwrap())
        }

        pub(crate) fn pid(&self) -> u32 {
            self.0.id()
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub(crate) fn wait_until(condition: impl Fn() -> bool) {
        assert!(crate::tests::eventually(condition));
    }

    #[test]
    fn test_stop_and_continue() {
        let sleeper = Sleeper::new();
        let tf2 = Tf2::open(sleeper.pid()).unwrap();
        assert_eq!(Some(tf2.start_time()), start_time(sleeper.pid()));
        tf2.stop().unwrap();
        wait_until(|| is_stopped(sleeper.pid()));
        tf2.continue_().unwrap();
        wait_until(|| !is_stopped(sleeper.pid()));

        tf2.stop().unwrap();
        wait_until(|| is_stopped(sleeper.pid()));
        // Not another process's
        continue_if_stopped(sleeper.pid(), tf2.start_time() + 1);
        thread::sleep(Duration::from_millis(50));
        assert!(is_stopped(sleeper.pid()));
        continue_if_stopped(sleeper.pid(), tf2.start_time());
        wait_until(|| !is_stopped(sleeper.pid()));

        assert!(!tf2.ended());
        drop(sleeper);
        wait_until(|| tf2.ended());
    }

    /// Found by the file a link names, as TF2 opens the session's `demo.dem`
    #[test]
    fn test_has_open_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let demo = dir.path().join("a.dem");
        fs::write(&demo, "demo").unwrap();
        let link = dir.path().join("demo.dem");
        std::os::unix::fs::symlink(&demo, &link).unwrap();
        let other = dir.path().join("b.dem");
        fs::write(&other, "other").unwrap();

        let child = Command::new("sh")
            .arg("-c")
            .arg("exec 3<\"$0\"; exec sleep 600")
            .arg(&link)
            .spawn()
            .unwrap();
        let sleeper = Sleeper(child);
        let tf2 = Tf2::open(sleeper.pid()).unwrap();
        wait_until(|| tf2.has_open(FileId::of(&demo).unwrap()));
        assert!(!tf2.has_open(FileId::of(&other).unwrap()));
    }
}
