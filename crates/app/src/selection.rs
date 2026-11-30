//! The demo list's selection, by index into the list as it's shown
//!
//! Indices only hold for one list, so a new list carries the selection over by path
//! ([`Selection::carried`]): the library's list is searched again whenever the library changes,
//! as while background analysis runs.

use std::sync::Arc;

use fragbook_core::demo::Demo;

use crate::{format, list::ListedDemo};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    selected: Vec<bool>,
    /// The row last clicked, where a shift-click's range starts
    anchor: Option<usize>,
}

impl Selection {
    /// Nothing selected in a list of `len` demos
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            selected: vec![false; len],
            anchor: None,
        }
    }

    #[must_use]
    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.get(index).copied().unwrap_or_default()
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.selected.iter().filter(|&&selected| selected).count()
    }

    /// Whether anything is selected, which puts the list in selection mode
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.selected.contains(&true)
    }

    /// Whether every demo shown is selected, and there are some
    #[must_use]
    pub fn all_selected(&self) -> bool {
        !self.selected.is_empty() && !self.selected.contains(&false)
    }

    /// The indices of the selected demos, in order
    pub fn indices(&self) -> impl Iterator<Item = usize> {
        self.selected
            .iter()
            .enumerate()
            .filter(|(_index, selected)| **selected)
            .map(|(index, _selected)| index)
    }

    /// The selected demos of `listed`, the list the selection is for
    #[must_use]
    pub fn demos(&self, listed: &[ListedDemo]) -> Vec<Arc<Demo>> {
        self.indices()
            .filter_map(|index| listed.get(index))
            .map(|listed| Arc::clone(&listed.demo))
            .collect()
    }

    /// A click on the checkbox of the demo at `index`. It toggles the demo, or with `shift`, sets
    /// every demo from the last one clicked to this one to the opposite of this one's state.
    pub fn click(&mut self, index: usize, shift: bool) {
        let Some(&was_selected) = self.selected.get(index) else {
            return;
        };

        match self.anchor.filter(|_anchor| shift) {
            Some(anchor) => {
                let range = anchor.min(index)..=anchor.max(index);
                if let Some(rows) = self.selected.get_mut(range) {
                    rows.fill(!was_selected);
                }
            }
            None => {
                if let Some(row) = self.selected.get_mut(index) {
                    *row = !was_selected;
                }
            }
        }

        // A range that ends selection mode doesn't leave an anchor behind
        self.anchor = self.is_active().then_some(index);
    }

    /// The selection, of the list `old`, in the list `new`: the same demos, by path, with the
    /// anchor on the same one if it's still listed
    #[must_use]
    pub fn carried(&self, old: &[ListedDemo], new: &[ListedDemo]) -> Self {
        fn path(listed: &ListedDemo) -> &str {
            &listed.demo.path
        }
        let selected: std::collections::HashSet<&str> = self
            .indices()
            .filter_map(|index| old.get(index))
            .map(path)
            .collect();
        let anchor = self
            .anchor
            .and_then(|anchor| old.get(anchor))
            .and_then(|demo| new.iter().position(|listed| path(listed) == path(demo)));
        Self {
            selected: new
                .iter()
                .map(|listed| selected.contains(path(listed)))
                .collect(),
            anchor,
        }
    }

    pub fn select_all(&mut self) {
        self.selected.fill(true);
    }

    pub fn deselect_all(&mut self) {
        self.selected.fill(false);
        self.anchor = None;
    }
}

/// What the bottom bar shows about a list and its selection
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Totals {
    pub count: usize,
    pub size: u64,
    pub selected_count: usize,
    pub selected_size: u64,
}

impl Totals {
    #[must_use]
    pub fn of(listed: &[ListedDemo], selection: &Selection) -> Self {
        let size = |demos: &mut dyn Iterator<Item = &Demo>| {
            demos.map(|demo| demo.filesize).fold(0, u64::saturating_add)
        };
        let selected = selection.demos(listed);

        Self {
            count: listed.len(),
            size: size(&mut listed.iter().map(|listed| &*listed.demo)),
            selected_count: selected.len(),
            selected_size: size(&mut selected.iter().map(|demo| &**demo)),
        }
    }

    /// "12 Demos (1.2 GB)"
    #[must_use]
    pub fn label(&self) -> String {
        format!(
            "{} ({})",
            format::count(self.count, "Demo", "Demos"),
            format::file_size(self.size)
        )
    }

    /// "3 Selected (240.5 MB)"
    #[must_use]
    pub fn selected_label(&self) -> String {
        format!(
            "{} Selected ({})",
            self.selected_count,
            format::file_size(self.selected_size)
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{sync::Arc, time::UNIX_EPOCH};

    use fragbook_core::demo::{Demo, FileStamp};

    use super::{Selection, Totals};
    use crate::list::ListedDemo;

    pub fn demo(name: &str, filesize: u64, tags: &[&str]) -> Arc<Demo> {
        Arc::new(Demo {
            name: name.into(),
            path: format!("/demos/{name}.dem"),
            birthtime: 0,
            filesize,
            events: Vec::new(),
            tags: tags.iter().map(|&tag| tag.into()).collect(),
            server_name: String::new(),
            client_name: String::new(),
            map_name: String::new(),
            playback_time: 0.0,
            num_ticks: 0,
            is_stv: false,
            stamp: FileStamp {
                modified_time: UNIX_EPOCH,
                file_size: filesize,
            },
        })
    }

    /// The demos, as a list of one folder shows them
    pub fn listed(demos: impl IntoIterator<Item = Arc<Demo>>) -> Vec<ListedDemo> {
        demos
            .into_iter()
            .map(|demo| ListedDemo {
                demo,
                folder: fragbook_core::library::Folder {
                    path: "/demos".into(),
                    label: "Demos".into(),
                },
                plays: fragbook_core::plays::PlayStats::default(),
            })
            .collect()
    }

    fn selected(selection: &Selection) -> Vec<usize> {
        selection.indices().collect()
    }

    #[test]
    fn test_click_toggles() {
        let mut selection = Selection::new(5);

        selection.click(1, false);
        selection.click(3, false);
        assert_eq!(selected(&selection), [1, 3]);
        assert!(selection.is_active());

        selection.click(1, false);
        assert_eq!(selected(&selection), [3]);
        // Out of the list
        selection.click(9, false);
        assert_eq!(selected(&selection), [3]);
    }

    #[test]
    fn test_shift_click_sets_a_range() {
        let mut selection = Selection::new(6);

        selection.click(1, false);
        selection.click(4, true);
        assert_eq!(selected(&selection), [1, 2, 3, 4]);

        // To the opposite of the clicked row's state, from the last row clicked
        selection.click(2, true);
        assert_eq!(selected(&selection), [1]);
    }

    #[test]
    fn test_shift_click_without_an_anchor_toggles() {
        let mut selection = Selection::new(4);

        selection.click(2, true);
        assert_eq!(selected(&selection), [2]);

        // Emptying the selection drops the anchor
        selection.click(2, false);
        selection.click(0, true);
        assert_eq!(selected(&selection), [0]);
    }

    #[test]
    fn test_select_and_deselect_all() {
        let mut selection = Selection::new(3);
        assert!(!selection.all_selected());

        selection.select_all();
        assert!(selection.all_selected());
        assert_eq!(selection.count(), 3);

        selection.deselect_all();
        assert!(!selection.is_active());
        selection.click(1, true);
        assert_eq!(selected(&selection), [1]);

        assert!(!Selection::new(0).all_selected());
    }

    #[test]
    fn test_totals() {
        let demos = listed([
            demo("a", 1500, &[]),
            demo("b", 2500, &[]),
            demo("c", 1_000_000, &[]),
        ]);
        let mut selection = Selection::new(3);
        selection.click(0, false);
        selection.click(1, false);

        let totals = Totals::of(&demos, &selection);

        assert_eq!(totals.label(), "3 Demos (1.0 MB)");
        assert_eq!(totals.selected_label(), "2 Selected (4.0 kB)");
        assert_eq!(
            Totals::of(&listed([demo("a", 1500, &[])]), &Selection::new(1)).label(),
            "1 Demo (1.5 kB)"
        );
    }
}
