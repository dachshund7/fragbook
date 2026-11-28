//! TF2's sound stream in `PulseAudio` (or `PipeWire`'s), through `pactl`: the `snd_restart` that
//! unmutes TF2 in the background opens a new stream, which lands on the default output rather
//! than the one the user picked for TF2, so the recording notes where TF2's stream is first and
//! moves the new one there
//!
//! Each step does its best: without `pactl`, or a stream of TF2's, nothing moves, and the clip
//! records all the same.

use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

/// The program TF2's streams are told by: its process runs in Steam's container, so its pid
/// isn't one to go by
const TF2_BINARY: &str = "tf_linux64";

/// A stream, as `pactl -f json list sink-inputs` lists it
#[derive(Debug, Deserialize)]
struct SinkInput {
    index: serde_json::Value,
    sink: serde_json::Value,
    #[serde(default)]
    properties: serde_json::Map<String, serde_json::Value>,
}

/// Where TF2's stream is
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// The stream
    stream: u64,
    /// The output it plays on
    sink: u64,
}

/// A number that `pactl` may give as text
fn number(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

/// TF2's streams in `pactl`'s list, with where each plays
fn tf2_streams(json: &str) -> Vec<Placement> {
    let Ok(inputs) = serde_json::from_str::<Vec<SinkInput>>(json) else {
        return Vec::new();
    };
    inputs
        .iter()
        .filter(|input| {
            input
                .properties
                .get("application.process.binary")
                .and_then(serde_json::Value::as_str)
                == Some(TF2_BINARY)
        })
        .filter_map(|input| {
            Some(Placement {
                stream: number(&input.index)?,
                sink: number(&input.sink)?,
            })
        })
        .collect()
}

/// `pactl`'s list of streams, as JSON
fn list() -> Option<String> {
    let output = Command::new("pactl")
        .args(["-f", "json", "list", "sink-inputs"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Where TF2's stream plays now, if it has one `pactl` can see
#[must_use]
pub fn tf2_placement() -> Option<Placement> {
    let placement = tf2_streams(&list()?).into_iter().next();
    if placement.is_none() {
        log::info!("TF2 has no sound stream that pactl lists, so its output isn't kept");
    }
    placement
}

/// TF2's streams `now` that play elsewhere than on `sink`, but for those in `moved` already: a
/// stream the user moves after is theirs
fn strays(now: &[Placement], sink: u64, moved: &[u64]) -> Vec<Placement> {
    now.iter()
        .filter(|stream| stream.sink != sink && !moved.contains(&stream.stream))
        .copied()
        .collect()
}

/// Keeps TF2's sound on the output it played on `before`: each stream TF2 opens elsewhere, as
/// `snd_restart` and the demo's load do, is moved there once. Every half second until `done`, or
/// `longest` has passed.
pub fn keep(before: Placement, done: impl Fn() -> bool, longest: Duration) {
    let deadline = Instant::now() + longest;
    let mut moved = Vec::new();
    while !done() && Instant::now() < deadline {
        let now = list().map_or_else(Vec::new, |json| tf2_streams(&json));
        for stray in strays(&now, before.sink, &moved) {
            moved.push(stray.stream);
            let status = Command::new("pactl")
                .arg("move-sink-input")
                .arg(stray.stream.to_string())
                .arg(before.sink.to_string())
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if status.is_ok_and(|status| status.success()) {
                log::info!("Moved TF2's sound back to the output it played on");
            } else {
                log::warn!("Could not move TF2's sound back to the output it played on");
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `pactl -f json list sink-inputs` gives them, with what doesn't matter left out
    const LIST: &str = r#"[
        {"index": 41, "sink": 2, "properties": {"application.process.binary": "firefox"}},
        {"index": 57, "sink": 5, "properties": {
            "application.name": "Team Fortress 2",
            "application.process.binary": "tf_linux64"
        }},
        {"index": "58", "sink": "1", "properties": {"application.process.binary": "tf_linux64"}}
    ]"#;

    #[test]
    fn test_tf2_streams() {
        assert_eq!(
            tf2_streams(LIST),
            [
                Placement {
                    stream: 57,
                    sink: 5
                },
                Placement {
                    stream: 58,
                    sink: 1
                }
            ]
        );
        assert_eq!(tf2_streams("[]"), []);
        assert_eq!(tf2_streams("not JSON"), []);
    }

    #[test]
    fn test_strays() {
        let on = |stream, sink| Placement { stream, sink };
        // The old stream on the output, the new one opened on the default
        assert_eq!(strays(&[on(57, 5), on(58, 1)], 5, &[]), [on(58, 1)]);
        // Moved once: the user's to move after
        assert_eq!(strays(&[on(58, 2)], 5, &[58]), []);
        assert_eq!(strays(&[on(59, 5)], 5, &[58]), []);
    }
}
