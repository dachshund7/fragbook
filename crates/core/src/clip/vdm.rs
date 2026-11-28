//! The `.vdm` file TF2 reads beside a demo it plays: the actions that skip to the clip, start the
//! movie and end it

use std::fmt::Write as _;

/// What the clip's start and end change, and what to put back
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Restore {
    /// `host_framerate` before the recording
    pub host_framerate: f32,
    /// `snd_mute_losefocus` before the recording
    pub snd_mute_losefocus: f32,
    /// `spec_autodirector` before the recording, if it follows a player: SourceTV's director
    /// would take the camera elsewhere
    pub spec_autodirector: Option<f32>,
    /// `cl_spec_carrieditems` before the recording, if it showed the panel of the spectated
    /// player's items, which the clip hides
    pub cl_spec_carrieditems: Option<f32>,
}

/// The config file, in `tf/cfg/`, that points the camera at the player a clip follows: the
/// `.vdm`'s commands are in quotes with no escape for one, so the name, which `spec_player` needs
/// in quotes when it has spaces, goes in a file the `.vdm` runs
pub const CAMERA_CONFIG: &str = "fragbook-camera";

/// Whether TF2's camera can be pointed at the player named `name`: `spec_player` takes only a
/// name (or its start; not a user ID, nor an entity index, in a demo), in quotes, which a `"`
/// would end and a line break split. Nor a `;`, which may end the command even in quotes, and
/// would run the rest of the name as one.
#[must_use]
pub fn can_follow(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 128 && !name.contains(['"', ';', '\n', '\r'])
}

/// What [`CAMERA_CONFIG`] holds to follow the player named `name`, which [`can_follow`] took: in
/// first person, as a POV demo shows its player, with SourceTV's director off, which would take
/// the camera elsewhere
#[must_use]
pub fn camera_config(name: &str) -> String {
    format!("spec_autodirector 0\nspec_mode 4\nspec_player \"{name}\"\n")
}

/// The frame rate the clips are recorded at
pub const FPS: u32 = 60;

/// The commands that end a recording and put the settings back, which the `.vdm` runs at the
/// clip's end, and the release sends over RCON. `disconnect` closes the demo, which a release
/// leaves out if TF2 refused to play it, as it would take the user off a server they're on. It
/// comes before the settings: TF2 refuses to change `snd_mute_losefocus` while it plays a demo
/// (`Can't change snd_mute_losefocus when playing`).
#[must_use]
pub fn end_commands(restore: Restore, disconnect: bool) -> String {
    let disconnect = if disconnect { "disconnect; " } else { "" };
    let mut commands = format!(
        "endmovie; {disconnect}host_framerate {}; snd_mute_losefocus {}",
        restore.host_framerate, restore.snd_mute_losefocus
    );
    if let Some(director) = restore.spec_autodirector {
        let _ = write!(commands, "; spec_autodirector {director}");
    }
    if let Some(items) = restore.cl_spec_carrieditems {
        let _ = write!(commands, "; cl_spec_carrieditems {items}");
    }
    commands
}

/// The `.vdm` for a clip of ticks `start` to `end`, with frames written under `prefix` (relative
/// to `tf/`): it skips to `lead_ticks` before the start, points the camera at a player half way
/// from there if `follow` (running [`CAMERA_CONFIG`]), starts the movie at the start and ends it
/// at the end. Every value in it is a number or a path Fragbook made, never RCON's text.
#[must_use]
pub fn script(
    start: u32,
    end: u32,
    lead_ticks: u32,
    prefix: &str,
    restore: Restore,
    follow: bool,
) -> String {
    // TF2 writes no frame while its console is open ("frames will record after console is
    // cleared"), as one opened to watch the recording is
    let mut start_commands =
        format!("hideconsole; host_framerate {FPS}; startmovie {prefix} tga wav");
    // The panel a spectator's view has of the player's items
    if restore.cl_spec_carrieditems.is_some() {
        start_commands = format!("cl_spec_carrieditems 0; {start_commands}");
    }
    let end_commands = end_commands(restore, true);

    let lead = start.saturating_sub(lead_ticks);
    let mut actions = Vec::new();
    if lead > 1 {
        actions.push((
            "SkipAhead",
            "skip",
            1,
            format!("\t\tskiptotick \"{lead}\"\n"),
        ));
    }
    if follow {
        let camera = format!("exec {CAMERA_CONFIG}");
        // A second ahead, so that the camera has settled by the start, where it runs again: an
        // action before the start didn't run, or something reset the camera after it, which the
        // start's can't miss, as it starts the movie
        let camera_tick = start.saturating_sub(lead_ticks / 2).max(lead + 1);
        if camera_tick < start {
            actions.push((
                "PlayCommands",
                "camera",
                camera_tick,
                format!("\t\tcommands \"{camera}\"\n"),
            ));
        }
        start_commands = format!("{camera}; {start_commands}");
    }
    actions.push((
        "PlayCommands",
        "start",
        start,
        format!("\t\tcommands \"{start_commands}\"\n"),
    ));
    actions.push((
        "PlayCommands",
        "end",
        end,
        format!("\t\tcommands \"{end_commands}\"\n"),
    ));

    let mut text = String::from("demoactions\n{\n");
    for (number, (factory, name, tick, extra)) in (1..).zip(actions) {
        let _ = write!(
            text,
            "\t\"{number}\"\n\t{{\n\t\tfactory \"{factory}\"\n\t\tname \"{name}\"\n\t\tstarttick \
             \"{tick}\"\n{extra}\t}}\n"
        );
    }
    text.push_str("}\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESTORE: Restore = Restore {
        host_framerate: 0.0,
        snd_mute_losefocus: 1.0,
        spec_autodirector: None,
        cl_spec_carrieditems: None,
    };

    #[test]
    fn test_script() {
        let text = script(645, 845, 133, "fragbook-clips/a/frame", RESTORE, false);
        assert_eq!(
            text,
            "demoactions\n{\n\
             \t\"1\"\n\t{\n\t\tfactory \"SkipAhead\"\n\t\tname \"skip\"\n\t\tstarttick \"1\"\n\
             \t\tskiptotick \"512\"\n\t}\n\
             \t\"2\"\n\t{\n\t\tfactory \"PlayCommands\"\n\t\tname \"start\"\n\t\tstarttick \"645\"\n\
             \t\tcommands \"hideconsole; host_framerate 60; startmovie fragbook-clips/a/frame tga wav\"\n\t}\n\
             \t\"3\"\n\t{\n\t\tfactory \"PlayCommands\"\n\t\tname \"end\"\n\t\tstarttick \"845\"\n\
             \t\tcommands \"endmovie; disconnect; host_framerate 0; snd_mute_losefocus 1\"\n\t}\n\
             }\n"
        );
    }

    /// A clip near the demo's start has nothing to skip
    #[test]
    fn test_script_without_a_skip() {
        let text = script(100, 300, 133, "p", RESTORE, false);
        assert!(!text.contains("SkipAhead"));
        assert!(text.starts_with("demoactions\n{\n\t\"1\"\n\t{\n\t\tfactory \"PlayCommands\""));
    }

    /// The camera goes to the player a second before the clip, and the director comes back at
    /// its end
    #[test]
    fn test_script_following_a_player() {
        let restore = Restore {
            spec_autodirector: Some(1.0),
            cl_spec_carrieditems: Some(1.0),
            ..RESTORE
        };
        let text = script(645, 845, 133, "p", restore, true);
        assert!(
            text.contains(
                "\t\"2\"\n\t{\n\t\tfactory \"PlayCommands\"\n\t\tname \"camera\"\n\t\tstarttick \
                 \"579\"\n\t\tcommands \"exec fragbook-camera\"\n"
            ),
            "{text}"
        );
        assert_eq!(
            camera_config("El Uno Vegetal"),
            "spec_autodirector 0\nspec_mode 4\nspec_player \"El Uno Vegetal\"\n"
        );
        assert!(text.contains(
            "commands \"exec fragbook-camera; cl_spec_carrieditems 0; hideconsole; host_framerate \
             60; startmovie p tga wav\""
        ));
        assert!(
            text.contains("snd_mute_losefocus 1; spec_autodirector 1; cl_spec_carrieditems 1\"")
        );
        assert_eq!(text.matches("factory").count(), 4);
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
    }

    #[test]
    fn test_end_commands() {
        let restore = Restore {
            host_framerate: 0.5,
            snd_mute_losefocus: 0.0,
            spec_autodirector: None,
            cl_spec_carrieditems: None,
        };
        assert_eq!(
            end_commands(restore, false),
            "endmovie; host_framerate 0.5; snd_mute_losefocus 0"
        );
    }
}
