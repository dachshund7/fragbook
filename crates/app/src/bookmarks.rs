//! Editing a demo's events: bookmarks can be added, edited and deleted, killstreaks only deleted
//!
//! Each change gives the demo's new list of events, sorted by tick, for
//! `Backend::set_demo_events`.

use fragbook_core::demo::{DemoEvent, DemoEventType};

/// What the add dialog starts with
#[must_use]
pub fn new_bookmark() -> DemoEvent {
    DemoEvent {
        name: DemoEventType::Bookmark,
        value: "General".into(),
        tick: 0,
    }
}

/// Whether `event` can be edited. Killstreaks, which TF2 records, can only be deleted.
#[must_use]
pub const fn can_edit(event: &DemoEvent) -> bool {
    matches!(event.name, DemoEventType::Bookmark)
}

/// Checks a bookmark's tick against the demo's length
///
/// # Errors
/// The message to show if the tick is past the demo's end
pub const fn validate_tick(tick: u64, num_ticks: u32) -> Result<(), &'static str> {
    if tick <= num_ticks as u64 {
        Ok(())
    } else {
        Err("Tick value is outside of the recorded time span")
    }
}

/// Checks a bookmark's text
///
/// # Errors
/// The message to show if the text is empty
pub const fn validate_text(text: &str) -> Result<(), &'static str> {
    if text.is_empty() {
        Err("This cannot be empty")
    } else {
        Ok(())
    }
}

/// `events` with `event` added, or put in place of the event at `index`, sorted by tick. Events
/// with the same tick keep their order.
#[must_use]
pub fn saved(events: &[DemoEvent], index: Option<usize>, event: DemoEvent) -> Vec<DemoEvent> {
    let mut events = events.to_vec();

    match index.and_then(|index| events.get_mut(index)) {
        Some(old) => *old = event,
        None => events.push(event),
    }
    events.sort_by_key(|event| event.tick);

    events
}

/// `events` without the event at `index`
#[must_use]
pub fn deleted(events: &[DemoEvent], index: usize) -> Vec<DemoEvent> {
    events
        .iter()
        .enumerate()
        .filter(|&(other, _event)| other != index)
        .map(|(_index, event)| event.clone())
        .collect()
}

/// What the delete dialog asks
#[must_use]
pub fn delete_question(event: &DemoEvent) -> String {
    let kind = match event.name {
        DemoEventType::Bookmark => "bookmark",
        DemoEventType::Killstreak => "killstreak",
    };

    format!(
        "You are about to delete the {kind} \"{}\". Are you sure?",
        event.value
    )
}

#[cfg(test)]
mod tests {
    use fragbook_core::demo::{DemoEvent, DemoEventType};

    use super::{can_edit, delete_question, deleted, saved, validate_text, validate_tick};

    fn event(name: DemoEventType, value: &str, tick: u64) -> DemoEvent {
        DemoEvent {
            name,
            value: value.into(),
            tick,
        }
    }

    fn bookmark(value: &str, tick: u64) -> DemoEvent {
        event(DemoEventType::Bookmark, value, tick)
    }

    #[test]
    fn test_validation() {
        assert_eq!(validate_tick(0, 100), Ok(()));
        assert_eq!(validate_tick(100, 100), Ok(()));
        assert!(validate_tick(101, 100).is_err());
        assert!(validate_text("").is_err());
        assert_eq!(validate_text(" "), Ok(()));
    }

    #[test]
    fn test_only_bookmarks_can_be_edited() {
        assert!(can_edit(&bookmark("a", 1)));
        assert!(!can_edit(&event(DemoEventType::Killstreak, "5", 1)));
    }

    #[test]
    fn test_saved_sorts_by_tick() {
        let events = [bookmark("a", 10), bookmark("b", 20)];

        assert_eq!(
            saved(&events, None, bookmark("new", 15)),
            [bookmark("a", 10), bookmark("new", 15), bookmark("b", 20)]
        );
        assert_eq!(
            saved(&events, Some(0), bookmark("moved", 30)),
            [bookmark("b", 20), bookmark("moved", 30)]
        );
        // Stable for equal ticks
        assert_eq!(
            saved(&events, None, bookmark("same", 10)),
            [bookmark("a", 10), bookmark("same", 10), bookmark("b", 20)]
        );
    }

    #[test]
    fn test_deleted() {
        let events = [bookmark("a", 1), bookmark("b", 2), bookmark("c", 3)];

        assert_eq!(deleted(&events, 1), [bookmark("a", 1), bookmark("c", 3)]);
        assert_eq!(deleted(&events, 5), events);
    }

    #[test]
    fn test_delete_question() {
        assert_eq!(
            delete_question(&bookmark("General", 1)),
            r#"You are about to delete the bookmark "General". Are you sure?"#
        );
    }
}
