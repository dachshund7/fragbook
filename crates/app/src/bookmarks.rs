//! Editing a demo's events: bookmarks can be added, edited and deleted, killstreaks only deleted
//!
//! A change is an [`EventEdit`], which [`apply`] makes to the events as the demo's sidecar has
//! them when it's saved (`Backend::edit_demo_sidecar`), so that bookmarks TF2 or another window
//! added meanwhile stay.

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

/// Why an edit or delete didn't apply: the event isn't among the demo's any more
pub const CHANGED_MEANWHILE: &str = "The bookmarks changed meanwhile. Close this and try again.";

/// A change to a demo's events
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventEdit {
    Add(DemoEvent),
    /// Puts `new` in place of `old`
    Replace {
        old: DemoEvent,
        new: DemoEvent,
    },
    Delete(DemoEvent),
}

/// `events` with `edit` made. An event added or put in place of another is sorted in by tick,
/// after those with the same tick. The event replaced or deleted is found by value, so that it's
/// found wherever events added meanwhile moved it.
///
/// # Errors
/// [`CHANGED_MEANWHILE`], if the event to replace or delete isn't in `events`
pub fn apply(events: &[DemoEvent], edit: &EventEdit) -> Result<Vec<DemoEvent>, &'static str> {
    let position = |old: &DemoEvent| {
        events
            .iter()
            .position(|event| event == old)
            .ok_or(CHANGED_MEANWHILE)
    };
    let mut events = events.to_vec();

    match edit {
        EventEdit::Add(event) => events.push(event.clone()),
        EventEdit::Replace { old, new } => {
            let index = position(old)?;
            events.remove(index);
            events.insert(index, new.clone());
        }
        EventEdit::Delete(old) => {
            events.remove(position(old)?);
            return Ok(events);
        }
    }
    events.sort_by_key(|event| event.tick);

    Ok(events)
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

    use super::{
        CHANGED_MEANWHILE, EventEdit, apply, can_edit, delete_question, validate_text,
        validate_tick,
    };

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
    fn test_added_and_replaced_events_sort_by_tick() {
        let events = [bookmark("a", 10), bookmark("b", 20)];
        let add = |event| apply(&events, &EventEdit::Add(event)).unwrap();

        assert_eq!(
            add(bookmark("new", 15)),
            [bookmark("a", 10), bookmark("new", 15), bookmark("b", 20)]
        );
        // Stable for equal ticks
        assert_eq!(
            add(bookmark("same", 10)),
            [bookmark("a", 10), bookmark("same", 10), bookmark("b", 20)]
        );
        assert_eq!(
            apply(
                &events,
                &EventEdit::Replace {
                    old: bookmark("a", 10),
                    new: bookmark("moved", 30)
                }
            ),
            Ok(vec![bookmark("b", 20), bookmark("moved", 30)])
        );
    }

    #[test]
    fn test_deleted() {
        let events = [bookmark("a", 1), bookmark("b", 2), bookmark("c", 3)];

        assert_eq!(
            apply(&events, &EventEdit::Delete(bookmark("b", 2))),
            Ok(vec![bookmark("a", 1), bookmark("c", 3)])
        );
        // The order is kept, sorted or not
        let unsorted = [bookmark("c", 3), bookmark("a", 1), bookmark("b", 2)];
        assert_eq!(
            apply(&unsorted, &EventEdit::Delete(bookmark("a", 1))),
            Ok(vec![bookmark("c", 3), bookmark("b", 2)])
        );
    }

    /// The event is found by value, wherever it is now, and an edit of one that's gone fails
    #[test]
    fn test_an_edit_finds_its_event() {
        // A bookmark was added before the one edited since the dialog opened
        let events = [bookmark("added", 5), bookmark("a", 10)];
        assert_eq!(
            apply(
                &events,
                &EventEdit::Replace {
                    old: bookmark("a", 10),
                    new: bookmark("renamed", 10)
                }
            ),
            Ok(vec![bookmark("added", 5), bookmark("renamed", 10)])
        );

        let gone = bookmark("gone", 1);
        assert_eq!(
            apply(&events, &EventEdit::Delete(gone.clone())),
            Err(CHANGED_MEANWHILE)
        );
        assert_eq!(
            apply(
                &events,
                &EventEdit::Replace {
                    old: gone,
                    new: bookmark("new", 1)
                }
            ),
            Err(CHANGED_MEANWHILE)
        );
    }

    #[test]
    fn test_delete_question() {
        assert_eq!(
            delete_question(&bookmark("General", 1)),
            r#"You are about to delete the bookmark "General". Are you sure?"#
        );
    }
}
