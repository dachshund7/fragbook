//! The game settings a recording reads over RCON, changes and puts back, and the note that keeps
//! what to put back on disk, in case Fragbook or TF2 goes before it could

use std::{
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{FPS, vdm::Restore};

/// The command that lifts the mute of an unfocused TF2, sent once `snd_mute_losefocus` is 0
/// ([`Settings::unmute_command`]). It opens TF2's sound again on the default output.
pub const RESTART_SOUND: &str = "snd_restart";

/// The command that reads the settings a recording needs
pub const READ_COMMAND: &str = "host_framerate; snd_mute_losefocus; engine_no_focus_sleep; volume; spec_autodirector; \
     cl_spec_carrieditems";

/// The settings a recording needs, as TF2 has them
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub host_framerate: f32,
    /// While it's 1, TF2 mutes its mixer as it loses focus, which the movie's sound is taken from
    pub snd_mute_losefocus: f32,
    /// The milliseconds an unfocused TF2 sleeps a frame (50 by default), which slows a recording
    /// in the background
    pub engine_no_focus_sleep: f32,
    /// The game's volume, which is mixed into the movie's sound: the mux normalizes the sound,
    /// rather than the recording setting it to 1, which would be heard loud, and stay if TF2 quit
    pub volume: f32,
    /// Whether SourceTV's director picks the camera's player, which a clip that follows one
    /// turns off
    pub spec_autodirector: f32,
    /// Whether the spectator's view shows the panel of the player's items, which a clip hides
    pub cl_spec_carrieditems: f32,
}

impl Settings {
    /// Reads TF2's answer to [`READ_COMMAND`], or `None` if a setting is missing from it or isn't
    /// a number
    #[must_use]
    pub fn parse(answer: &str) -> Option<Self> {
        Some(Self {
            host_framerate: value(answer, "host_framerate")?,
            snd_mute_losefocus: value(answer, "snd_mute_losefocus")?,
            engine_no_focus_sleep: value(answer, "engine_no_focus_sleep")?,
            volume: value(answer, "volume")?,
            spec_autodirector: value(answer, "spec_autodirector")?,
            cl_spec_carrieditems: value(answer, "cl_spec_carrieditems")?,
        })
    }

    /// Whether the movie's sound would be silence: TF2's volume is 0
    #[must_use]
    pub fn is_silent(&self) -> bool {
        self.volume <= 0.0
    }

    /// The command that has TF2 record sound while unfocused, if it doesn't: it mutes as it loses
    /// focus while `snd_mute_losefocus` is 1, and only a focus change, or [`RESTART_SOUND`] with
    /// it at 0, lifts that. TF2 refuses it while it plays a demo or is on a server (the setting is
    /// `notconnected`), and answers it all the same.
    #[must_use]
    pub fn unmute_command(&self) -> Option<&'static str> {
        (self.snd_mute_losefocus != 0.0).then_some("snd_mute_losefocus 0")
    }

    /// What the end of a recording puts back, of one that follows a player if `follows`
    #[must_use]
    pub fn restore(&self, follows: bool) -> Restore {
        Restore {
            host_framerate: self.host_framerate,
            snd_mute_losefocus: self.snd_mute_losefocus,
            spec_autodirector: follows.then_some(self.spec_autodirector),
            cl_spec_carrieditems: (self.cl_spec_carrieditems != 0.0)
                .then_some(self.cl_spec_carrieditems),
        }
    }
}

/// The value of `name` in an answer that has `"volume" = "0.09"` in it, which TF2 prints in one
/// piece. The pieces around it (the default, the flags, the help, the line breaks) come out of
/// order while TF2 plays a demo, as ` client"cl_spec_carrieditems" = "1" archive`, or not at all,
/// so it's looked for anywhere rather than at a line's start. The quote before the name keeps a
/// longer name ending in it, as `"snd_volume"`, from matching.
fn value(answer: &str, name: &str) -> Option<f32> {
    let key = format!("\"{name}\" = \"");
    let at = answer.find(&key)?;
    let (number, _) = answer.get(at + key.len()..)?.split_once('"')?;
    number
        .trim()
        .parse()
        .ok()
        .filter(|value: &f32| value.is_finite())
}

/// What a recording changed, kept on disk from before the change until the settings are back
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// `host_framerate` before the recording, which the `.vdm` sets to [`FPS`]
    pub host_framerate: f32,
    /// `snd_mute_losefocus` before the recording, if the recording set it to 0
    pub snd_mute_losefocus: Option<f32>,
    /// `spec_autodirector` before the recording, if it followed a player, which sets it to 0. A
    /// note of an earlier version has none.
    #[serde(default)]
    pub spec_autodirector: Option<f32>,
    /// `cl_spec_carrieditems` before the recording, if it hid the panel. A note of an earlier
    /// version has none.
    #[serde(default)]
    pub cl_spec_carrieditems: Option<f32>,
}

impl Note {
    #[must_use]
    /// What a recording with `settings` changes, of one that follows a player if `follows`
    pub fn new(settings: &Settings, follows: bool) -> Self {
        Self {
            host_framerate: settings.host_framerate,
            snd_mute_losefocus: settings
                .unmute_command()
                .map(|_| settings.snd_mute_losefocus),
            spec_autodirector: (follows && settings.spec_autodirector != 0.0)
                .then_some(settings.spec_autodirector),
            cl_spec_carrieditems: (settings.cl_spec_carrieditems != 0.0)
                .then_some(settings.cl_spec_carrieditems),
        }
    }

    /// The commands that put back what's still as the recording set it, by the settings TF2 has
    /// now: what the user changed since stays
    #[must_use]
    #[expect(
        clippy::float_cmp,
        reason = "both are TF2's decimals as parsed, and 60 is exact"
    )]
    pub fn commands(&self, now: &Settings) -> Option<String> {
        let mut commands = Vec::new();
        #[expect(clippy::cast_precision_loss, reason = "60 is exact")]
        let recording_rate = FPS as f32;
        if now.host_framerate == recording_rate && self.host_framerate != recording_rate {
            commands.push(format!("host_framerate {}", self.host_framerate));
        }
        if let Some(old) = self.snd_mute_losefocus
            && now.snd_mute_losefocus == 0.0
        {
            commands.push(format!("snd_mute_losefocus {old}"));
        }
        if let Some(old) = self.spec_autodirector
            && now.spec_autodirector == 0.0
        {
            commands.push(format!("spec_autodirector {old}"));
        }
        if let Some(old) = self.cl_spec_carrieditems
            && now.cl_spec_carrieditems == 0.0
        {
            commands.push(format!("cl_spec_carrieditems {old}"));
        }
        (!commands.is_empty()).then(|| commands.join("; "))
    }

    /// Writes the note to `path`, synced, replacing one there
    ///
    /// # Errors
    /// If it can't be written
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        crate::write_atomically(path, &json)
    }

    /// Reads the note at `path`, `None` if there's none
    ///
    /// # Errors
    /// If it can't be read, or isn't a note this version can read, as
    /// [`io::ErrorKind::InvalidData`]
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(json) => serde_json::from_slice(&json)
                .map(Some)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Moves the note at `path`, one that can't be read, aside, to
    /// `<name>.unreadable-<time>-<pid>-<n>` beside it, which never replaces a file, and returns
    /// where: what it held can't be put back, but is kept
    ///
    /// # Errors
    /// If it can't be moved
    pub fn set_aside(path: &Path) -> io::Result<std::path::PathBuf> {
        static ASIDE: AtomicU64 = AtomicU64::new(0);

        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        loop {
            let mut name = path.file_name().unwrap_or_default().to_owned();
            name.push(format!(
                ".unreadable-{time}-{}-{}",
                std::process::id(),
                ASIDE.fetch_add(1, Ordering::Relaxed)
            ));
            let aside = path.with_file_name(name);
            if super::session::rename_new(path, &aside)? {
                return Ok(aside);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "\"host_framerate\" = \"0\"\n - Set to lock per-frame time elapse.\n\
                          \"snd_mute_losefocus\" = \"1\" ( def. \"1\" )\n archive\n\
                          \"engine_no_focus_sleep\" = \"50\" ( def. \"50\" )\n archive\n\
                          \"volume\" = \"0.09\" ( def. \"1.0\" )\n archive\n\
                          \"spec_autodirector\" = \"1\" ( def. \"1\" )\n\
                          \"cl_spec_carrieditems\" = \"1\" ( def. \"1\" )\n archive\n";

    #[test]
    fn test_parse() {
        let settings = Settings::parse(ANSWER).unwrap();
        assert_eq!(
            settings,
            Settings {
                host_framerate: 0.0,
                snd_mute_losefocus: 1.0,
                engine_no_focus_sleep: 50.0,
                volume: 0.09,
                spec_autodirector: 1.0,
                cl_spec_carrieditems: 1.0,
            }
        );
        assert_eq!(settings.unmute_command(), Some("snd_mute_losefocus 0"));
    }

    /// What doesn't parse refuses the recording, rather than putting RCON's text in the `.vdm`
    #[test]
    fn test_what_doesnt_parse() {
        assert_eq!(Settings::parse(""), None);
        assert_eq!(
            Settings::parse(&ANSWER.replace("\"50\" (", "\"x; quit\" (")),
            None
        );
        assert_eq!(
            Settings::parse(&ANSWER.replace("\"0\"\n", "\"nan\"\n")),
            None
        );
        // Another setting whose name starts with it, or ends with it
        assert_eq!(
            value("\"host_framerate_x\" = \"3\"", "host_framerate"),
            None
        );
        assert_eq!(value("\"snd_volume\" = \"1\"", "volume"), None);
    }

    /// TF2's answer while it plays a demo, as RCON had it: the pieces around each value come out
    /// of order, and the last value no longer starts a line
    const ANSWER_PLAYING: &str = "\"host_framerate\" = \"0\"\n - Set to lock per-frame time \
        elapse.\n\"snd_mute_losefocus\" = \"1\" archive\n notconnected\n\"engine_no_focus_sleep\" \
        = \"0\" ( def. \"50\" )\n archive\n\"volume\" = \"0.09\" ( def. \"1.0\" ) min. 0.000000 \
        max. 1.000000\n archive\n - Sound volume\n\"spec_autodirector\" = \"0\" ( def. \"1\" )\n \
        client clientcmd_can_execute\n - Auto-director chooses best view modes while \
        spectating\n client\"cl_spec_carrieditems\" = \"1\" archive\n\n - Show non-standard \
        items being carried by player you're spectating.\n";

    #[test]
    fn test_parse_while_playing_a_demo() {
        assert_eq!(
            Settings::parse(ANSWER_PLAYING),
            Some(Settings {
                host_framerate: 0.0,
                snd_mute_losefocus: 1.0,
                engine_no_focus_sleep: 0.0,
                volume: 0.09,
                spec_autodirector: 0.0,
                cl_spec_carrieditems: 1.0,
            })
        );
        // Each alone, as TF2 answered it then: its line break before it, its rest missing
        for (answer, name, expected) in [
            (
                "\n\"host_framerate\" = \"0\" - Set to lock per-frame time elapse.\n",
                "host_framerate",
                0.0,
            ),
            (
                "\"engine_no_focus_sleep\" = \"0\" ( def. \"50\" )",
                "engine_no_focus_sleep",
                0.0,
            ),
            ("\"volume\" = \"0.09\"", "volume", 0.09),
        ] {
            assert_eq!(value(answer, name), Some(expected), "{answer:?}");
        }
    }

    #[test]
    fn test_note() {
        let settings = Settings::parse(ANSWER).unwrap();
        let note = Note::new(&settings, false);
        assert_eq!(
            note,
            Note {
                host_framerate: 0.0,
                snd_mute_losefocus: Some(1.0),
                spec_autodirector: None,
                cl_spec_carrieditems: Some(1.0),
            }
        );

        let as_set = Settings {
            host_framerate: 60.0,
            snd_mute_losefocus: 0.0,
            engine_no_focus_sleep: 50.0,
            volume: 1.0,
            spec_autodirector: 0.0,
            cl_spec_carrieditems: 0.0,
        };
        assert!(!as_set.is_silent());
        assert!(
            Settings {
                volume: 0.0,
                ..as_set
            }
            .is_silent()
        );
        assert_eq!(
            note.commands(&as_set).as_deref(),
            Some("host_framerate 0; snd_mute_losefocus 1; cl_spec_carrieditems 1")
        );
        // The user changed them since
        let changed = Settings {
            host_framerate: 30.0,
            snd_mute_losefocus: 1.0,
            cl_spec_carrieditems: 1.0,
            ..as_set
        };
        assert_eq!(note.commands(&changed), None);
        // A recording that didn't unmute leaves the setting be
        let unmuted = Note::new(&as_set, false);
        assert_eq!(unmuted.snd_mute_losefocus, None);

        // One that followed a player turned the director off
        let following = Note::new(&settings, true);
        assert_eq!(following.spec_autodirector, Some(1.0));
        assert_eq!(
            following.commands(&as_set).as_deref(),
            Some(
                "host_framerate 0; snd_mute_losefocus 1; spec_autodirector 1; \
                 cl_spec_carrieditems 1"
            )
        );
        assert_eq!(settings.restore(true).spec_autodirector, Some(1.0));
        assert_eq!(settings.restore(false).spec_autodirector, None);
    }

    /// A note of the version before, which had no director
    #[test]
    fn test_an_older_note() {
        let note: Note =
            serde_json::from_str(r#"{"host_framerate":0.0,"snd_mute_losefocus":1.0}"#).unwrap();
        assert_eq!(note.spec_autodirector, None);
        assert_eq!(note.cl_spec_carrieditems, None);
    }

    #[test]
    fn test_note_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.json");
        assert_eq!(Note::load(&path).unwrap(), None);
        let note = Note {
            host_framerate: 0.0,
            snd_mute_losefocus: None,
            spec_autodirector: Some(1.0),
            cl_spec_carrieditems: None,
        };
        note.save(&path).unwrap();
        assert_eq!(Note::load(&path).unwrap(), Some(note));
    }

    /// A note this version can't read is set aside, each one apart, and one that can't be read
    /// at all is no such note
    #[test]
    fn test_an_unreadable_note() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.json");
        let mut aside = Vec::new();
        for held in ["not a note", "nor this"] {
            std::fs::write(&path, held).unwrap();
            let error = Note::load(&path).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            let set = Note::set_aside(&path).unwrap();
            assert!(!path.exists());
            assert_eq!(std::fs::read_to_string(&set).unwrap(), held);
            aside.push(set);
        }
        assert_ne!(aside[0], aside[1]);
        let name = aside[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("note.json.unreadable-"), "{name}");

        std::fs::create_dir(&path).unwrap();
        assert_ne!(
            Note::load(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
