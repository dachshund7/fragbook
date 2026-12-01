//! The demo list's sort menu, what a search lists, and the text of its rows

use std::sync::Arc;

use fragbook_core::{
    demo::{Demo, SortKey},
    library::Folder,
    plays::PlayStats,
};

use crate::format;

/// A demo of the library's list, with its folder
#[derive(Clone, Debug, PartialEq)]
pub struct ListedDemo {
    pub demo: Arc<Demo>,
    pub folder: Folder,
    /// What the play history knows of it
    pub plays: PlayStats,
}

/// What a search of the library found
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    pub demos: Arc<[ListedDemo]>,
    /// The demos the search may find once they're analyzed
    pub unanalyzed: usize,
    /// The demos the search can't tell about, as their parse failed
    pub failed: usize,
    /// Why the play history couldn't be read, if it couldn't: the rows then show no plays, and a
    /// search that needs them finds nothing
    pub plays_error: Option<String>,
}

/// Every sort key with its label, in the order of the sort menu
pub const SORT_KEYS: [(SortKey, &str); 6] = [
    (SortKey::Birthtime, "Recorded"),
    (SortKey::FileSize, "File size"),
    (SortKey::Name, "File name"),
    (SortKey::MapName, "Map name"),
    (SortKey::BookmarkCount, "Number of bookmarks"),
    (SortKey::PlaybackTime, "Playback time"),
];

/// How the list is sorted
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

impl Default for Sort {
    /// The newest first
    fn default() -> Self {
        Self {
            key: SortKey::Birthtime,
            descending: true,
        }
    }
}

/// How many tags a row shows
pub const SHOWN_TAGS: usize = 3;

/// The tags a row shows as badges, and "+2 more" for the rest, if any
#[must_use]
pub fn tag_badges(tags: &[String]) -> (&[String], Option<String>) {
    let (shown, rest) = tags.split_at(tags.len().min(SHOWN_TAGS));

    (
        shown,
        (!rest.is_empty()).then(|| format!("+{} more", rest.len())),
    )
}

/// "1 Bookmark", "3 Bookmarks", for a row's demo. The killstreaks TF2 marks are left out, as
/// `has:bookmarks` leaves them out; the demo's Bookmarks tab lists them.
#[must_use]
pub fn bookmark_count(demo: &Demo) -> String {
    format::count(demo.bookmarks().count(), "Bookmark", "Bookmarks")
}

/// What the tooltip of a row's bookmark count says: each bookmark's text and tick, a line each,
/// if the demo has any. One whose text is blank, as a bookmark of spaces is, has its tick alone,
/// as the Bookmarks tab says it.
#[must_use]
pub fn bookmark_tooltip(demo: &Demo) -> Option<String> {
    let lines: Vec<String> = demo
        .bookmarks()
        .map(|event| match event.value.trim() {
            "" => format!("Tick {}", event.tick),
            text => format!("{text} (tick {})", event.tick),
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a test that slices wrongly fails")]
mod tests {
    use fragbook_core::demo::{DemoEvent, DemoEventType};

    use super::{bookmark_count, bookmark_tooltip, tag_badges};
    use crate::selection::tests::demo;

    #[test]
    fn test_tag_badges() {
        let tags: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).into();

        assert_eq!(tag_badges(&tags), (&tags[..3], Some("+2 more".into())));
        assert_eq!(tag_badges(&tags[..3]), (&tags[..3], None));
        assert_eq!(tag_badges(&[]), (&[][..], None));
    }

    fn event(name: DemoEventType, value: &str, tick: u64) -> DemoEvent {
        DemoEvent {
            name,
            value: value.into(),
            tick,
        }
    }

    #[test]
    fn test_bookmark_count() {
        let mut demo = (*demo("a", 0, &[])).clone();
        assert_eq!(bookmark_count(&demo), "0 Bookmarks");
        assert_eq!(bookmark_tooltip(&demo), None);

        // A killstreak isn't one, as has:bookmarks doesn't find it
        demo.events = vec![event(DemoEventType::Killstreak, "5", 100)];
        assert_eq!(bookmark_count(&demo), "0 Bookmarks");
        assert_eq!(bookmark_tooltip(&demo), None);

        demo.events
            .push(event(DemoEventType::Bookmark, "General", 200));
        assert_eq!(bookmark_count(&demo), "1 Bookmark");
        assert_eq!(
            bookmark_tooltip(&demo).as_deref(),
            Some("General (tick 200)")
        );

        demo.events
            .push(event(DemoEventType::Bookmark, "Airshot", 300));
        assert_eq!(bookmark_count(&demo), "2 Bookmarks");
        assert_eq!(
            bookmark_tooltip(&demo).as_deref(),
            Some("General (tick 200)\nAirshot (tick 300)")
        );

        // A text of spaces, which the bookmark dialog takes, and none, which only a file edited
        // by hand has
        demo.events = vec![
            event(DemoEventType::Bookmark, " ", 200),
            event(DemoEventType::Bookmark, "", 300),
            event(DemoEventType::Bookmark, " Airshot ", 400),
        ];
        assert_eq!(
            bookmark_tooltip(&demo).as_deref(),
            Some("Tick 200\nTick 300\nAirshot (tick 400)")
        );
    }
}
