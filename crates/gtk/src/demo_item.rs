//! A demo in the list's `gio::ListStore`, with its folder's label and its plays, and whether it's
//! selected as a property that its row follows

use std::sync::Arc;

use fragbook_core::{demo::Demo, plays::PlayStats};
use gtk::{glib, subclass::prelude::*};

mod imp {
    use std::{
        cell::{Cell, OnceCell},
        sync::Arc,
    };

    use fragbook_core::{demo::Demo, plays::PlayStats};
    use gtk::{glib, prelude::*, subclass::prelude::*};

    #[derive(glib::Properties, Default)]
    #[properties(wrapper_type = super::DemoItem)]
    pub struct DemoItem {
        #[property(get, set)]
        selected: Cell<bool>,
        pub demo: OnceCell<Arc<Demo>>,
        pub folder: OnceCell<String>,
        pub plays: OnceCell<PlayStats>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DemoItem {
        const NAME: &'static str = "FragbookDemoItem";
        type Type = super::DemoItem;
    }

    #[glib::derived_properties]
    impl ObjectImpl for DemoItem {}
}

glib::wrapper! {
    pub struct DemoItem(ObjectSubclass<imp::DemoItem>);
}

impl DemoItem {
    pub fn new(demo: Arc<Demo>, folder: String, plays: PlayStats) -> Self {
        let item: Self = glib::Object::new();
        let _set = item.imp().demo.set(demo);
        let _set = item.imp().folder.set(folder);
        let _set = item.imp().plays.set(plays);
        item
    }

    pub fn demo(&self) -> Option<&Arc<Demo>> {
        self.imp().demo.get()
    }

    /// The label of the demo's folder
    pub fn folder(&self) -> &str {
        self.imp().folder.get().map_or("", String::as_str)
    }

    /// What the play history knows of the demo
    pub fn plays(&self) -> PlayStats {
        self.imp().plays.get().copied().unwrap_or_default()
    }
}
