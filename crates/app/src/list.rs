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
    (SortKey::EventCount, "Number of events"),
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

/// "1 Bookmark", "3 Bookmarks", for a row's events, killstreaks included
#[must_use]
pub fn bookmark_count(events: usize) -> String {
    format::count(events, "Bookmark", "Bookmarks")
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a test that slices wrongly fails")]
mod tests {
    use super::{bookmark_count, tag_badges};

    #[test]
    fn test_tag_badges() {
        let tags: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).into();

        assert_eq!(tag_badges(&tags), (&tags[..3], Some("+2 more".into())));
        assert_eq!(tag_badges(&tags[..3]), (&tags[..3], None));
        assert_eq!(tag_badges(&[]), (&[][..], None));
    }

    #[test]
    fn test_bookmark_count() {
        assert_eq!(bookmark_count(1), "1 Bookmark");
        assert_eq!(bookmark_count(2), "2 Bookmarks");
    }
}
