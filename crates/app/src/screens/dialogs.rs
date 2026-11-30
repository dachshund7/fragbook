//! The dialogs that act on demos, which the demo list and the details page both open
//!
//! Each runs its request and waits for the reply. An error keeps the dialog open and shows it;
//! a batch that failed for some demos lists them, but the others changed all the same.

use std::sync::Arc;

use fragbook_core::demo::Demo;

use crate::{
    TriState,
    batch::{self, Failure},
    format,
    request::{Reply, Request},
    tags::{self, BatchTagger},
    validate,
};

/// A dialog on one demo or the selected ones
#[derive(Clone, Debug)]
pub enum Dialog {
    Rename(Rename),
    Delete(Delete),
    DeleteEach(DeleteEach),
    TagEach(TagEach),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// The text of the dialog's field: the new name, or the tag search
    Text(String),
    /// Turns a tag of the tag dialog on, or off if it's on
    Toggle(String),
    /// Creates a tag in the tag dialog
    Create(String),
    /// Renames, deletes or tags
    Confirm,
    /// Closes the dialog, also once a batch has listed its failures
    Close,
}

/// What changed on disk, once a dialog's action is done
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Done {
    Renamed {
        new_path: String,
    },
    Deleted {
        /// What to tell the user when the demo's sidecar couldn't be deleted
        sidecar_kept: Option<String>,
    },
    /// A batch ran, and changed some of its demos at least
    Batch,
}

/// What the page does after a dialog's update
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub request: Option<Request>,
    pub close: bool,
    pub done: Option<Done>,
}

impl Outcome {
    const fn stay() -> Self {
        Self {
            request: None,
            close: false,
            done: None,
        }
    }

    const fn close() -> Self {
        Self {
            request: None,
            close: true,
            done: None,
        }
    }

    const fn request(request: Request) -> Self {
        Self {
            request: Some(request),
            close: false,
            done: None,
        }
    }
}

impl Dialog {
    /// The rename dialog for `demo`
    #[must_use]
    pub fn rename(demo: &Demo) -> Self {
        Self::Rename(Rename {
            path: demo.path.clone(),
            old_name: demo.name.clone(),
            name: demo.name.clone(),
            error: None,
            saving: false,
        })
    }

    /// The delete dialog for `demo`
    #[must_use]
    pub fn delete(demo: &Demo) -> Self {
        Self::Delete(Delete {
            path: demo.path.clone(),
            name: demo.name.clone(),
            error: None,
            deleting: false,
        })
    }

    /// The delete dialog for the selected `demos`
    #[must_use]
    pub const fn delete_each(demos: Vec<Arc<Demo>>) -> Self {
        Self::DeleteEach(DeleteEach {
            demos,
            failures: None,
            deleting: false,
        })
    }

    /// The tag dialog for the selected `demos`, and the request for the known tags it offers
    #[must_use]
    pub const fn tag_each(demos: Vec<Arc<Demo>>) -> (Self, Request) {
        let dialog = Self::TagEach(TagEach {
            demos,
            tagger: None,
            search: String::new(),
            failures: None,
            saving: false,
        });

        (dialog, Request::KnownTags)
    }

    /// Whether the dialog's request is running, so that its buttons are disabled
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        match self {
            Self::Rename(rename) => rename.saving,
            Self::Delete(delete) => delete.deleting,
            Self::DeleteEach(delete) => delete.deleting,
            Self::TagEach(tag) => tag.saving || tag.tagger.is_none(),
        }
    }

    pub fn update(&mut self, msg: Msg, skip_trash: bool) -> Outcome {
        if msg == Msg::Close {
            // Closing while the request runs would leave its reply nowhere to go
            return if self.is_busy() {
                Outcome::stay()
            } else {
                Outcome::close()
            };
        }

        match self {
            Self::Rename(rename) => rename.update(msg),
            Self::Delete(delete) => delete.update(&msg, skip_trash),
            Self::DeleteEach(delete) => delete.update(&msg, skip_trash),
            Self::TagEach(tag) => tag.update(msg),
        }
    }

    /// A reply to the page, which the dialog may be waiting for
    pub fn reply(&mut self, reply: &Reply) -> Outcome {
        match (self, reply) {
            (
                Self::Rename(rename),
                Reply::Renamed {
                    path,
                    new_path,
                    result,
                },
            ) if rename.saving && *path == rename.path => {
                rename.saving = false;
                match result {
                    Ok(()) => Outcome {
                        request: None,
                        close: true,
                        done: Some(Done::Renamed {
                            new_path: new_path.clone(),
                        }),
                    },
                    Err(error) => {
                        rename.error = Some(error.clone());
                        Outcome::stay()
                    }
                }
            }
            (
                Self::Delete(delete),
                Reply::Deleted {
                    path,
                    result,
                    sidecar_kept,
                },
            ) if delete.deleting && *path == delete.path => {
                delete.deleting = false;
                match result {
                    Ok(()) => Outcome {
                        request: None,
                        close: true,
                        done: Some(Done::Deleted {
                            sidecar_kept: sidecar_kept.clone(),
                        }),
                    },
                    Err(error) => {
                        delete.error = Some(format!("Could not delete the demo: {error}"));
                        Outcome::stay()
                    }
                }
            }
            (Self::DeleteEach(delete), Reply::Batch(failures)) if delete.deleting => {
                delete.deleting = false;
                delete.failures = Some(failures.clone());
                batch_done(failures)
            }
            (Self::TagEach(tag), Reply::KnownTags(known)) if tag.tagger.is_none() => {
                tag.tagger = Some(BatchTagger::new(&tag.demos, known));
                Outcome::stay()
            }
            (Self::TagEach(tag), Reply::Batch(failures)) if tag.saving => {
                tag.saving = false;
                tag.failures = Some(failures.clone());
                batch_done(failures)
            }
            _ => Outcome::stay(),
        }
    }
}

/// Closes a batch's dialog if nothing failed. Either way some demos may have changed.
fn batch_done(failures: &[Failure]) -> Outcome {
    Outcome {
        request: None,
        close: failures.is_empty(),
        done: Some(Done::Batch),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    path: String,
    old_name: String,
    name: String,
    /// From the backend, such as another demo having the name
    error: Option<String>,
    saving: bool,
}

impl Rename {
    /// "Rename match 2"
    #[must_use]
    pub fn title(&self) -> String {
        format!("Rename {}", self.old_name)
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The error under the field: the name's, or the backend's
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        validate::demo_name(&self.name)
            .err()
            .or(self.error.as_deref())
    }

    #[must_use]
    pub fn can_confirm(&self) -> bool {
        !self.saving && validate::demo_name(&self.name).is_ok()
    }

    fn update(&mut self, msg: Msg) -> Outcome {
        match msg {
            Msg::Text(name) => {
                if name != self.name {
                    self.name = name;
                    self.error = None;
                }
                Outcome::stay()
            }
            Msg::Confirm if self.can_confirm() => {
                if self.name == self.old_name {
                    return Outcome::close();
                }
                self.saving = true;
                Outcome::request(Request::Rename {
                    path: self.path.clone(),
                    new_path: validate::renamed_path(&self.path, &self.name),
                })
            }
            _ => Outcome::stay(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delete {
    path: String,
    name: String,
    error: Option<String>,
    deleting: bool,
}

impl Delete {
    #[must_use]
    pub fn title(&self) -> String {
        format!("Delete {}", self.name)
    }

    #[must_use]
    pub fn body(&self) -> String {
        format!(
            "You are about to delete the demo \u{201c}{}\u{201d}. Are you sure?",
            self.name
        )
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn update(&mut self, msg: &Msg, skip_trash: bool) -> Outcome {
        if *msg != Msg::Confirm || self.deleting {
            return Outcome::stay();
        }
        self.deleting = true;
        self.error = None;

        Outcome::request(Request::Delete {
            path: self.path.clone(),
            trash: !skip_trash,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DeleteEach {
    demos: Vec<Arc<Demo>>,
    /// Once the deletes ran
    failures: Option<Vec<Failure>>,
    deleting: bool,
}

impl DeleteEach {
    #[must_use]
    pub fn title(&self) -> String {
        format!("Delete {}", self.demos())
    }

    #[must_use]
    pub fn body(&self) -> String {
        format!("You are about to delete {}. Are you sure?", self.demos())
    }

    /// "1 demo", "3 demos"
    fn demos(&self) -> String {
        format::count(self.demos.len(), "demo", "demos")
    }

    /// The heading and the failures, once the deletes ran and some failed
    #[must_use]
    pub fn failures(&self) -> Option<(String, &[Failure])> {
        failure_list("delete", self.failures.as_deref())
    }

    fn update(&mut self, msg: &Msg, skip_trash: bool) -> Outcome {
        if *msg != Msg::Confirm || self.deleting || self.failures.is_some() {
            return Outcome::stay();
        }
        self.deleting = true;

        Outcome::request(Request::DeleteEach {
            paths: self.demos.iter().map(|demo| demo.path.clone()).collect(),
            trash: !skip_trash,
        })
    }
}

fn failure_list<'a>(
    action: &str,
    failures: Option<&'a [Failure]>,
) -> Option<(String, &'a [Failure])> {
    let failures = failures.filter(|failures| !failures.is_empty())?;

    Some((batch::heading(action, failures.len()), failures))
}

#[derive(Clone, Debug)]
pub struct TagEach {
    demos: Vec<Arc<Demo>>,
    /// Once the known tags arrived
    tagger: Option<BatchTagger>,
    search: String,
    failures: Option<Vec<Failure>>,
    saving: bool,
}

impl TagEach {
    #[must_use]
    pub fn title(&self) -> String {
        format!("Tag {}", format::count(self.demos.len(), "demo", "demos"))
    }

    #[must_use]
    pub fn search(&self) -> &str {
        &self.search
    }

    /// The tags that match the search, with their states, and the tag to offer creating
    #[must_use]
    pub fn tags(&self) -> (Vec<(String, TriState)>, Option<String>) {
        self.tagger.as_ref().map_or_else(
            || (Vec::new(), None),
            |tagger| {
                (
                    tagger.tags(&self.search),
                    tagger.create_option(&self.search),
                )
            },
        )
    }

    #[must_use]
    pub fn failures(&self) -> Option<(String, &[Failure])> {
        failure_list("tag", self.failures.as_deref())
    }

    fn update(&mut self, msg: Msg) -> Outcome {
        // The search may be typed while the tags load
        if let Msg::Text(search) = msg {
            self.search = search;
            return Outcome::stay();
        }
        let Some(tagger) = &mut self.tagger else {
            return Outcome::stay();
        };
        if self.saving || self.failures.is_some() {
            return Outcome::stay();
        }

        match msg {
            Msg::Text(_) | Msg::Close => {}
            Msg::Toggle(tag) => tagger.toggle(&tag),
            Msg::Create(tag) => tagger.create(&tag),
            Msg::Confirm => {
                let changes = tagger.changes();
                // Every demo is edited, as its sidecar is then, if any is changed as it shows
                if !self
                    .demos
                    .iter()
                    .any(|demo| tags::apply(&demo.tags, changes).is_some())
                {
                    return Outcome::close();
                }
                self.saving = true;
                return Outcome::request(Request::EditTagsOfEach {
                    paths: self.demos.iter().map(|demo| demo.path.clone()).collect(),
                    changes: changes.to_vec(),
                });
            }
        }

        Outcome::stay()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{path::Path, sync::Arc};

    use super::{Dialog, Done, Msg, Outcome};
    use crate::{
        TriState,
        batch::Failure,
        request::{Reply, Request},
        selection::tests::demo,
    };

    /// The path of `name` in `/demos`, joined as `validate::renamed_path` joins it: with `\` on
    /// Windows
    pub(crate) fn in_demos(name: &str) -> String {
        Path::new("/demos")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    fn rename_dialog() -> Dialog {
        let mut demo = Arc::unwrap_or_clone(demo("match", 1, &[]));
        demo.path = "/demos/match.dem".into();
        Dialog::rename(&demo)
    }

    #[test]
    fn test_rename() {
        let mut dialog = rename_dialog();
        let Dialog::Rename(rename) = &dialog else {
            unreachable!()
        };
        assert_eq!(rename.title(), "Rename match");
        assert_eq!(rename.name(), "match");

        // Unchanged: nothing to do
        assert_eq!(dialog.update(Msg::Confirm, false), Outcome::close());

        dialog.update(Msg::Text("a/b".into()), false);
        assert_eq!(dialog.update(Msg::Confirm, false), Outcome::stay());

        dialog.update(Msg::Text("final".into()), false);
        let rename = Request::Rename {
            path: "/demos/match.dem".into(),
            new_path: in_demos("final.dem"),
        };
        assert_eq!(dialog.update(Msg::Confirm, false), Outcome::request(rename));
        assert!(dialog.is_busy());
        // Not while it saves
        assert_eq!(dialog.update(Msg::Close, false), Outcome::stay());

        // The backend refuses: the error shows, and the dialog stays
        let refused = Reply::Renamed {
            path: "/demos/match.dem".into(),
            new_path: in_demos("final.dem"),
            result: Err("a file named final.dem already exists".into()),
        };
        assert_eq!(dialog.reply(&refused), Outcome::stay());
        let Dialog::Rename(rename) = &dialog else {
            unreachable!()
        };
        assert_eq!(
            rename.error(),
            Some("a file named final.dem already exists")
        );

        dialog.update(Msg::Text("final2".into()), false);
        let Dialog::Rename(rename) = &dialog else {
            unreachable!()
        };
        assert_eq!(rename.error(), None);
        dialog.update(Msg::Confirm, false);
        let renamed = Reply::Renamed {
            path: "/demos/match.dem".into(),
            new_path: in_demos("final2.dem"),
            result: Ok(()),
        };
        assert_eq!(
            dialog.reply(&renamed),
            Outcome {
                request: None,
                close: true,
                done: Some(Done::Renamed {
                    new_path: in_demos("final2.dem"),
                }),
            }
        );
    }

    #[test]
    fn test_delete_follows_skip_trash() {
        let mut demo = Arc::unwrap_or_clone(demo("match", 1, &[]));
        demo.path = "/demos/match.dem".into();

        let mut dialog = Dialog::delete(&demo);
        assert_eq!(
            dialog.update(Msg::Confirm, true),
            Outcome::request(Request::Delete {
                path: "/demos/match.dem".into(),
                trash: false,
            })
        );
        let failed = Reply::Deleted {
            path: "/demos/match.dem".into(),
            result: Err("denied".into()),
            sidecar_kept: None,
        };
        assert_eq!(dialog.reply(&failed), Outcome::stay());
        let Dialog::Delete(delete) = &dialog else {
            unreachable!()
        };
        assert_eq!(delete.error(), Some("Could not delete the demo: denied"));

        assert_eq!(
            dialog.update(Msg::Confirm, false),
            Outcome::request(Request::Delete {
                path: "/demos/match.dem".into(),
                trash: true,
            })
        );
    }

    #[test]
    fn test_a_delete_that_kept_the_sidecar_is_done() {
        let mut demo = Arc::unwrap_or_clone(demo("match", 1, &[]));
        demo.path = "/demos/match.dem".into();
        let mut dialog = Dialog::delete(&demo);
        dialog.update(Msg::Confirm, true);

        // The demo is gone: the page goes, saying why the sidecar stayed
        let told = "The demo is deleted, but match.json couldn't be: denied";
        let reply = Reply::Deleted {
            path: "/demos/match.dem".into(),
            result: Ok(()),
            sidecar_kept: Some(told.into()),
        };
        assert_eq!(
            dialog.reply(&reply),
            Outcome {
                request: None,
                close: true,
                done: Some(Done::Deleted {
                    sidecar_kept: Some(told.into()),
                }),
            }
        );
        assert!(reply.changed_demos());
    }

    #[test]
    fn test_a_batch_counts_its_demos() {
        let titles = |count: usize| {
            let demos: Vec<_> = (0..count).map(|_| demo("a", 1, &[])).collect();
            let Dialog::DeleteEach(delete) = Dialog::delete_each(demos.clone()) else {
                unreachable!()
            };
            let (Dialog::TagEach(tag), _) = Dialog::tag_each(demos) else {
                unreachable!()
            };
            (delete.title(), delete.body(), tag.title())
        };
        assert_eq!(
            titles(1),
            (
                "Delete 1 demo".into(),
                "You are about to delete 1 demo. Are you sure?".into(),
                "Tag 1 demo".into()
            )
        );
        assert_eq!(
            titles(3),
            (
                "Delete 3 demos".into(),
                "You are about to delete 3 demos. Are you sure?".into(),
                "Tag 3 demos".into()
            )
        );
    }

    #[test]
    fn test_a_batch_lists_its_failures() {
        let demos = vec![demo("a", 1, &[]), demo("b", 1, &[])];
        let mut dialog = Dialog::delete_each(demos);

        let Some(Request::DeleteEach { paths, trash: true }) =
            dialog.update(Msg::Confirm, false).request
        else {
            unreachable!()
        };
        assert_eq!(paths.len(), 2);

        let failure = Failure {
            name: "b".into(),
            error: "denied".into(),
        };
        let outcome = dialog.reply(&Reply::Batch(vec![failure.clone()]));
        assert_eq!(
            outcome,
            Outcome {
                request: None,
                close: false,
                done: Some(Done::Batch),
            }
        );
        let Dialog::DeleteEach(delete) = &dialog else {
            unreachable!()
        };
        assert_eq!(
            delete.failures(),
            Some(("Could not delete 1 demo:".into(), &[failure][..]))
        );
        // It doesn't run twice
        assert_eq!(dialog.update(Msg::Confirm, false), Outcome::stay());
        assert_eq!(dialog.update(Msg::Close, false), Outcome::close());
    }

    #[test]
    fn test_tag_each() {
        let demos = vec![demo("a", 1, &["pub"]), demo("b", 1, &[])];
        let (mut dialog, request) = Dialog::tag_each(demos);
        assert_eq!(request, Request::KnownTags);
        assert!(dialog.is_busy());
        // Nothing to toggle before the tags arrive
        assert_eq!(
            dialog.update(Msg::Toggle("pub".into()), false),
            Outcome::stay()
        );

        dialog.reply(&Reply::KnownTags(vec!["scrim".into()]));
        let Dialog::TagEach(tag) = &dialog else {
            unreachable!()
        };
        assert_eq!(
            tag.tags(),
            (
                vec![
                    ("pub".into(), TriState::Mixed),
                    ("scrim".into(), TriState::Off)
                ],
                None
            )
        );

        dialog.update(Msg::Toggle("pub".into()), false);
        // Each demo, as its sidecar is then: one may have lost the tag since it was read
        assert_eq!(
            dialog.update(Msg::Confirm, false).request,
            Some(Request::EditTagsOfEach {
                paths: vec!["/demos/a.dem".into(), "/demos/b.dem".into()],
                changes: vec![("pub".into(), true)],
            })
        );

        assert_eq!(
            dialog.reply(&Reply::Batch(Vec::new())),
            Outcome {
                request: None,
                close: true,
                done: Some(Done::Batch),
            }
        );
    }
}
