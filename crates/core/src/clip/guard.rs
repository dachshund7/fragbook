//! The guard: a small shell process that lets TF2 go if Fragbook dies while it records, by any
//! means (a crash, `SIGKILL`, the OOM killer, an abort, GDK's `_exit` as the X connection goes).
//! Without it, TF2 would be left stopped, and an abandoned clip at 4K would keep gigabytes in
//! `/dev/shm` until the next start.
//!
//! It's given the session's path as its argument, and reads a pipe from Fragbook: `pid <pid>
//! <start time>` once TF2 is found, and `done` once Fragbook has let go itself. At the pipe's end without `done`, it renames the
//! session away (TF2 then stops the movie itself), continues TF2 if it's still that process, and
//! deletes the session. It's in a process group of its own, so that a signal to Fragbook's
//! doesn't end it too.

use std::{
    io::{self, Write as _},
    os::unix::process::CommandExt as _,
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
};

/// The guard's script. The 22nd field of `/proc/<pid>/stat` is the start time, as TF2's name has
/// no spaces.
const SCRIPT: &str = r#"
session=$1 pid= start=
while read -r key value rest; do
    case $key in
        pid) pid=$value start=$rest ;;
        done) exit 0 ;;
    esac
done
[ -n "$session" ] || exit 0
[ -d "$session" ] && mv -- "$session" "$session.released"
if [ -n "$pid" ] && stat=$(cat "/proc/$pid/stat" 2>/dev/null); then
    [ "$(printf '%s\n' "$stat" | cut -d ' ' -f 22)" = "$start" ] && kill -CONT "$pid"
fi
for _ in 1 2 3 4 5; do
    rm -rf -- "$session.released" 2>/dev/null && [ ! -e "$session.released" ] && exit 0
    sleep 0.1
done
"#;

/// A running guard
pub struct Guard {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Guard {
    /// Starts a guard for the session at `session`
    ///
    /// # Errors
    /// If it can't be started
    pub fn start(session: &Path) -> io::Result<Self> {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(SCRIPT)
            .arg("guard")
            .arg(session)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self {
            stdin: child.stdin.take(),
            child,
        })
    }

    /// Tells it TF2's pid and start time
    ///
    /// # Errors
    /// If it has ended
    pub fn set_pid(&mut self, pid: u32, start_time: u64) -> io::Result<()> {
        self.send(&format!("pid {pid} {start_time}"))
    }

    fn send(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        writeln!(stdin, "{line}")?;
        stdin.flush()
    }

    /// Ends it without it doing anything, once Fragbook has let go itself
    pub fn dismiss(mut self) {
        let _ = self.send("done");
    }
}

/// Without [`Guard::dismiss`], as when a recording's start fails after it, or a panic unwinds past
/// it, the pipe's end has it let TF2 go and delete the session. Either way its process is waited
/// for, which would otherwise stay a zombie until Fragbook ends.
impl Drop for Guard {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, process::Command};

    use super::*;
    use crate::clip::proc::{
        Tf2, is_stopped,
        tests::{Sleeper, wait_until},
    };

    /// A guard whose writer is a process of its own, standing in for Fragbook, so that the test
    /// can kill it
    fn guarded(session: &Path, tf2: &Tf2) -> Sleeper {
        let script = format!(
            "printf 'pid {} {}\\n'; exec sleep 600",
            tf2.pid(),
            tf2.start_time()
        );
        let mut guard = Command::new("/bin/sh")
            .arg("-c")
            .arg(SCRIPT)
            .arg("guard")
            .arg(session)
            .process_group(0)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pipe = guard.stdin.take().unwrap();
        let writer = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .stdout(pipe)
            .spawn()
            .unwrap();
        std::thread::spawn(move || guard.wait());
        Sleeper(writer)
    }

    /// Fragbook dying lets TF2 go and deletes the session
    #[test]
    fn test_fragbook_dying() {
        let dir = tempfile::tempdir().unwrap();
        // Spaces are no word breaks here
        let session = dir.path().join("1 2 3");
        fs::create_dir(dir.path().join("1")).unwrap();
        fs::create_dir(&session).unwrap();
        fs::write(session.join("frame0000.tga"), "").unwrap();
        let tf2_process = Sleeper::new();
        let tf2 = Tf2::open(tf2_process.pid()).unwrap();
        tf2.stop().unwrap();
        wait_until(|| is_stopped(tf2.pid()));

        let fragbook = guarded(&session, &tf2);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(session.exists());
        assert!(is_stopped(tf2.pid()));
        drop(fragbook);

        wait_until(|| !is_stopped(tf2.pid()));
        wait_until(|| fs::read_dir(dir.path()).unwrap().count() == 1);
        assert!(dir.path().join("1").exists());
    }

    /// A dismissed guard does nothing
    #[test]
    fn test_dismissed() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("1-2-3");
        fs::create_dir(&session).unwrap();
        let tf2_process = Sleeper::new();
        let tf2 = Tf2::open(tf2_process.pid()).unwrap();
        tf2.stop().unwrap();
        wait_until(|| is_stopped(tf2.pid()));

        let mut guard = Guard::start(&session).unwrap();
        guard.set_pid(tf2.pid(), tf2.start_time()).unwrap();
        let process = Path::new("/proc").join(guard.child.id().to_string());
        guard.dismiss();
        assert!(session.exists());
        assert!(is_stopped(tf2.pid()));
        // Waited for, not a zombie
        assert!(!process.exists());
    }

    /// Ended by its pipe, the guard lets TF2 go
    #[test]
    fn test_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("1-2-3");
        fs::create_dir(&session).unwrap();
        let tf2_process = Sleeper::new();
        let tf2 = Tf2::open(tf2_process.pid()).unwrap();
        tf2.stop().unwrap();
        wait_until(|| is_stopped(tf2.pid()));

        let mut guard = Guard::start(&session).unwrap();
        guard.set_pid(tf2.pid(), tf2.start_time()).unwrap();
        let process = Path::new("/proc").join(guard.child.id().to_string());
        drop(guard);
        // Done once the drop returns, which waited for it
        assert!(!session.exists());
        assert!(!process.exists());
        wait_until(|| !is_stopped(tf2.pid()));
    }
}
