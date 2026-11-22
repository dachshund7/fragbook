//! Tags: the tri-state tagger for several demos, and the tag picker of one demo
//!
//! Both offer to create the tag being searched for when no tag is called exactly that. The
//! search matches tags that contain it, ignoring case and the spaces around it, but the tag
//! created is the search as typed.
//!
//! Both save changes as tags turned on or off, which [`apply`] makes to a demo's tags as its
//! sidecar has them when it's saved (`Backend::edit_demo_sidecar`), so that tags another window
//! changed meanwhile stay.

use std::{collections::HashSet, sync::Arc};

use fragbook_core::demo::Demo;

use crate::{TriState, autocomplete::sort_ignoring_case};

/// A tag turned on (`true`) or off
pub type TagChange = (String, bool);

/// `tags` with `changes` made in order: a tag turned on goes at the end unless it's there, one
/// turned off goes wherever it's listed. `None` if that leaves the same set of tags, so that a
/// sidecar whose tags don't change is kept as it is; one edited by hand can list a tag twice,
/// which a change writes once.
#[must_use]
pub fn apply(tags: &[String], changes: &[TagChange]) -> Option<Vec<String>> {
    let mut new_tags: Vec<String> = Vec::new();
    for tag in tags {
        if !new_tags.contains(tag) {
            new_tags.push(tag.clone());
        }
    }
    for (tag, on) in changes {
        if !on {
            new_tags.retain(|new_tag| new_tag != tag);
        } else if !new_tags.contains(tag) {
            new_tags.push(tag.clone());
        }
    }

    let old: HashSet<&String> = tags.iter().collect();
    let new: HashSet<&String> = new_tags.iter().collect();
    (old != new).then_some(new_tags)
}

/// Whether `tag` matches the search `search`
fn matches(tag: &str, search: &str) -> bool {
    tag.to_lowercase().contains(&search.trim().to_lowercase())
}

/// The tag to offer creating for `search`: none if a tag in `tags` is called exactly that, or the
/// search is only spaces
fn create_option<'a>(mut tags: impl Iterator<Item = &'a str>, search: &str) -> Option<String> {
    (!search.trim().is_empty() && !tags.any(|tag| tag == search)).then(|| search.to_owned())
}

/// The tags of several demos, each on, off or mixed, as the user changes them
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchTagger {
    /// Every tag on offer, sorted ignoring case, with the state it started in
    initial: Vec<(String, TriState)>,
    /// The tags the user set on or off, in the order they first did
    changes: Vec<TagChange>,
}

impl BatchTagger {
    /// The tagger for `demos`, offering their tags and `known_tags`
    #[must_use]
    pub fn new(demos: &[Arc<Demo>], known_tags: &[String]) -> Self {
        let tag_sets: Vec<HashSet<&str>> = demos
            .iter()
            .map(|demo| demo.tags.iter().map(String::as_str).collect())
            .collect();

        let mut tags: Vec<String> = known_tags
            .iter()
            .chain(demos.iter().flat_map(|demo| &demo.tags))
            .cloned()
            .collect::<HashSet<String>>()
            .into_iter()
            .collect();
        sort_ignoring_case(&mut tags);

        let initial = tags
            .into_iter()
            .map(|tag| {
                let state = TriState::of(tag_sets.iter().map(|set| set.contains(tag.as_str())));
                // A tag none of no demos has is off, not on
                let state = if tag_sets.is_empty() {
                    TriState::Off
                } else {
                    state
                };
                (tag, state)
            })
            .collect();

        Self {
            initial,
            changes: Vec::new(),
        }
    }

    /// The state of `tag`
    #[must_use]
    pub fn state(&self, tag: &str) -> TriState {
        if let Some((_tag, on)) = self.changes.iter().find(|(changed, _on)| changed == tag) {
            return if *on { TriState::On } else { TriState::Off };
        }

        self.initial
            .iter()
            .find(|(initial, _state)| initial == tag)
            .map_or(TriState::Off, |(_tag, state)| *state)
    }

    /// The tags that match `search`, sorted ignoring case, with their states. Created tags are
    /// among them.
    #[must_use]
    pub fn tags(&self, search: &str) -> Vec<(String, TriState)> {
        let mut tags: Vec<String> = self.all_tags().map(str::to_owned).collect();
        sort_ignoring_case(&mut tags);

        tags.into_iter()
            .filter(|tag| matches(tag, search))
            .map(|tag| {
                let state = self.state(&tag);
                (tag, state)
            })
            .collect()
    }

    /// The tag to offer creating for `search`, if any
    #[must_use]
    pub fn create_option(&self, search: &str) -> Option<String> {
        create_option(self.all_tags(), search)
    }

    /// A click on `tag`: on, unless it is on
    pub fn toggle(&mut self, tag: &str) {
        let on = self.state(tag) != TriState::On;
        self.set(tag, on);
    }

    /// Creates `tag`, which is on for every demo
    pub fn create(&mut self, tag: &str) {
        self.set(tag, true);
    }

    fn set(&mut self, tag: &str, on: bool) {
        match self
            .changes
            .iter_mut()
            .find(|(changed, _on)| changed == tag)
        {
            Some((_tag, state)) => *state = on,
            None => self.changes.push((tag.to_owned(), on)),
        }
    }

    fn all_tags(&self) -> impl Iterator<Item = &str> {
        let created = self
            .changes
            .iter()
            .filter(|(tag, _on)| !self.initial.iter().any(|(initial, _state)| initial == tag));

        self.initial
            .iter()
            .map(|(tag, _state)| tag.as_str())
            .chain(created.map(|(tag, _on)| tag.as_str()))
    }

    /// The tags the user set on or off, for [`apply`]
    #[must_use]
    pub fn changes(&self) -> &[TagChange] {
        &self.changes
    }
}

/// The tag picker of the details view, which saves each change at once
///
/// It offers the known tags, which it loads when first opened, the demo's own, and those created
/// while it's open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagPicker {
    known: Option<Vec<String>>,
    created: Vec<String>,
}

impl TagPicker {
    /// Whether the known tags still have to be loaded, as when the picker first opens
    #[must_use]
    pub const fn needs_known_tags(&self) -> bool {
        self.known.is_none()
    }

    pub fn set_known_tags(&mut self, mut known: Vec<String>) {
        sort_ignoring_case(&mut known);
        self.known = Some(known);
    }

    /// The tags that match `search`, and whether the demo, which has `tags`, has each
    #[must_use]
    pub fn options(&self, tags: &[String], search: &str) -> Vec<(String, bool)> {
        self.all_tags(tags)
            .into_iter()
            .filter(|tag| matches(tag, search))
            .map(|tag| {
                let on = tags.contains(&tag);
                (tag, on)
            })
            .collect()
    }

    /// The tag to offer creating for `search`, if any
    #[must_use]
    pub fn create_option(&self, tags: &[String], search: &str) -> Option<String> {
        create_option(self.all_tags(tags).iter().map(String::as_str), search)
    }

    /// The change a click on `tag` makes, when the demo has `tags`: off if it has it, else on
    #[must_use]
    pub fn toggle(tags: &[String], tag: &str) -> TagChange {
        (tag.to_owned(), !tags.iter().any(|existing| existing == tag))
    }

    /// The change creating `tag` makes, which stays on offer
    pub fn create(&mut self, tag: &str) -> TagChange {
        self.created.push(tag.to_owned());

        (tag.to_owned(), true)
    }

    /// The known tags, then the demo's own and the created ones that aren't known
    fn all_tags(&self, tags: &[String]) -> Vec<String> {
        let mut all: Vec<String> = self.known.clone().unwrap_or_default();
        for tag in tags.iter().chain(&self.created) {
            if !all.contains(tag) {
                all.push(tag.clone());
            }
        }

        all
    }
}

#[cfg(test)]
mod tests {
    use super::{BatchTagger, TagPicker, apply};
    use crate::{TriState, selection::tests::demo};

    fn strings(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|&tag| tag.to_owned()).collect()
    }

    #[test]
    fn test_batch_initial_states() {
        let demos = [demo("a", 0, &["pub", "x"]), demo("b", 0, &["pub", "y"])];

        let tagger = BatchTagger::new(&demos, &strings(&["Known", "pub"]));

        assert_eq!(
            tagger.tags(""),
            [
                ("Known".into(), TriState::Off),
                ("pub".into(), TriState::On),
                ("x".into(), TriState::Mixed),
                ("y".into(), TriState::Mixed),
            ]
        );
        assert_eq!(
            BatchTagger::new(&[], &strings(&["a"])).tags(""),
            [("a".into(), TriState::Off)]
        );
    }

    #[test]
    fn test_batch_toggle_and_create() {
        let demos = [demo("a", 0, &["x"]), demo("b", 0, &[])];
        let mut tagger = BatchTagger::new(&demos, &[]);

        // Mixed turns on, then off
        tagger.toggle("x");
        assert_eq!(tagger.state("x"), TriState::On);
        tagger.toggle("x");
        assert_eq!(tagger.state("x"), TriState::Off);

        tagger.create("new");
        assert_eq!(tagger.tags("NE"), [("new".into(), TriState::On)]);
    }

    #[test]
    fn test_batch_create_option() {
        let tagger = BatchTagger::new(&[demo("a", 0, &["Pub"])], &[]);

        // Exact and case-sensitive, and the search as typed
        assert_eq!(tagger.create_option("Pub"), None);
        assert_eq!(tagger.create_option("pub"), Some("pub".into()));
        assert_eq!(tagger.create_option(" pub "), Some(" pub ".into()));
        assert_eq!(tagger.create_option("  "), None);
        // The search ignores the spaces around it
        assert_eq!(tagger.tags(" pu "), [("Pub".into(), TriState::On)]);
    }

    #[test]
    fn test_changes_apply_to_each_demo() {
        let demos = [
            demo("a", 0, &["x"]),
            demo("b", 0, &["y"]),
            demo("c", 0, &[]),
        ];
        // Both mixed: x turns on, y on then off
        let mut tagger = BatchTagger::new(&demos, &[]);
        tagger.toggle("x");
        tagger.toggle("y");
        tagger.toggle("y");
        let changes = tagger.changes();
        assert_eq!(changes, [("x".into(), true), ("y".into(), false)]);

        // Unchanged as a set
        assert_eq!(apply(&strings(&["x", "keep"]), changes), None);
        assert_eq!(
            apply(&strings(&["keep"]), changes),
            Some(strings(&["keep", "x"]))
        );
        // Listed twice by hand: on for every demo, and y off
        assert_eq!(apply(&strings(&["y", "y"]), changes), Some(strings(&["x"])));
        // A tag listed twice, which no change touches, keeps the sidecar as it is
        assert_eq!(apply(&strings(&["z", "z"]), &[]), None);
    }

    #[test]
    fn test_picker_options() {
        let mut picker = TagPicker::default();
        assert!(picker.needs_known_tags());
        picker.set_known_tags(strings(&["pug", "Pub"]));
        let tags = strings(&["mine"]);

        assert_eq!(
            picker.options(&tags, ""),
            [
                ("Pub".into(), false),
                ("pug".into(), false),
                ("mine".into(), true)
            ]
        );
        assert_eq!(
            picker.options(&tags, "PU"),
            [("Pub".into(), false), ("pug".into(), false)]
        );
        assert_eq!(picker.create_option(&tags, "mine"), None);
        assert_eq!(picker.create_option(&tags, "new "), Some("new ".into()));
    }

    #[test]
    fn test_picker_toggle_and_create() {
        let mut picker = TagPicker::default();
        let tags = strings(&["a", "b"]);

        assert_eq!(TagPicker::toggle(&tags, "a"), ("a".into(), false));
        assert_eq!(TagPicker::toggle(&tags, "c"), ("c".into(), true));

        assert_eq!(picker.create("new"), ("new".into(), true));
        // Still on offer, though the demo doesn't have it
        assert_eq!(picker.options(&tags, "new"), [("new".into(), false)]);
    }
}
