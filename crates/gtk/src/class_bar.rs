//! A player's class playtime: one section per class, as wide as its share of the time and at
//! least wide enough for its icon, with the time in a tooltip

use fragbook_app::players::ClassTime;
use gtk::{glib, prelude::*, subclass::prelude::*};

use crate::images::Images;

/// The narrowest a section gets: its icon and some room
const MIN_SECTION: i32 = 24;

mod imp {
    use std::cell::RefCell;

    use gtk::{glib, prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct ClassBar {
        /// Each section's share of the width
        pub fractions: RefCell<Vec<f64>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ClassBar {
        const NAME: &'static str = "FragbookClassBar";
        type Type = super::ClassBar;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("classbar");
        }
    }

    impl ObjectImpl for ClassBar {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Hidden);
            obj.add_css_class("class-bar");
            obj.set_hexpand(true);
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ClassBar {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let mut minimum = 0;
            let mut natural = 0;
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                let (child_minimum, child_natural, _, _) = widget.measure(orientation, -1);
                if orientation == gtk::Orientation::Horizontal {
                    minimum += child_minimum.max(super::MIN_SECTION);
                    natural += child_natural.max(super::MIN_SECTION);
                } else {
                    minimum = minimum.max(child_minimum);
                    natural = natural.max(child_natural);
                }
                child = widget.next_sibling();
            }

            (minimum, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let fractions = self.fractions.borrow();
            let count = i32::try_from(fractions.len()).unwrap_or(i32::MAX);
            // Each section has its minimum, and the rest is shared by the fractions
            let spare = f64::from((width - count * super::MIN_SECTION).max(0));
            let total: f64 = fractions.iter().sum::<f64>().max(f64::EPSILON);

            let mut x = 0;
            let mut child = self.obj().first_child();
            let mut index = 0;
            while let Some(widget) = child {
                let fraction = fractions.get(index).copied().unwrap_or_default();
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a share of a widget's width fits in its type"
                )]
                let extra = (spare * fraction / total).round() as i32;
                let section = if widget.next_sibling().is_none() {
                    // The last takes what rounding left
                    (width - x).max(0)
                } else {
                    super::MIN_SECTION + extra
                };
                widget.size_allocate(&gtk::Allocation::new(x, 0, section, height), -1);
                x += section;
                child = widget.next_sibling();
                index += 1;
            }
        }
    }
}

glib::wrapper! {
    pub struct ClassBar(ObjectSubclass<imp::ClassBar>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ClassBar {
    pub fn set_classes(&self, classes: &[ClassTime], images: &Images) {
        while let Some(child) = self.first_child() {
            child.unparent();
        }

        for class in classes {
            // An image, which keeps its size: a picture asks for the icon's 64 pixels, which a
            // page shorter than the window gives it
            let icon = gtk::Image::builder()
                .pixel_size(20)
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Center)
                .build();
            icon.set_paintable(images.class_icon(class.class).as_ref());
            let section = gtk::Box::builder()
                .tooltip_text(&class.tooltip)
                .css_classes(["class-section"])
                .build();
            section.append(&icon);
            icon.set_hexpand(true);
            section.set_parent(self);
        }
        let fractions: Vec<f64> = classes.iter().map(|class| class.fraction).collect();
        *self.imp().fractions.borrow_mut() = fractions;
        self.queue_allocate();
    }
}

impl Default for ClassBar {
    fn default() -> Self {
        glib::Object::new()
    }
}
