//! A demo in the list's `gio::ListStore`, with whether it's selected as a property that its row
//! follows

use std::sync::Arc;

use fragbook_core::demo::Demo;
use gtk::{glib, subclass::prelude::*};

mod imp {
    use std::{
        cell::{Cell, OnceCell},
        sync::Arc,
    };

    use fragbook_core::demo::Demo;
    use gtk::{glib, prelude::*, subclass::prelude::*};

    #[derive(glib::Properties, Default)]
    #[properties(wrapper_type = super::DemoItem)]
    pub struct DemoItem {
        #[property(get, set)]
        selected: Cell<bool>,
        pub demo: OnceCell<Arc<Demo>>,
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
    pub fn new(demo: Arc<Demo>) -> Self {
        let item: Self = glib::Object::new();
        let _set = item.imp().demo.set(demo);
        item
    }

    pub fn demo(&self) -> Option<&Arc<Demo>> {
        self.imp().demo.get()
    }
}
