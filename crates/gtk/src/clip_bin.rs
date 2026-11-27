//! A bin that takes the room its parent has left, and cuts off what of its child doesn't fit
//! there: its minimum and natural widths are 0, it expands, and its child gets at least the
//! child's own minimum, clipped at the end: the right, or the left in a right-to-left language
//!
//! For what a row shows only where there's room for it, after the rest has what it would like,
//! such as a demo's tag badges after its name. They would otherwise make the row, and the
//! window with it, wider than the window's minimum, or take the name's room.

use gtk::glib;

mod imp {
    use adw::{prelude::*, subclass::prelude::*};
    use gtk::glib;

    #[derive(Default)]
    pub struct ClipBin;

    #[glib::object_subclass]
    impl ObjectSubclass for ClipBin {
        const NAME: &'static str = "FragbookClipBin";
        type Type = super::ClipBin;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for ClipBin {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Hidden);
            // Else GTK asks the bin's layout manager, rather than the measure and allocation below
            obj.set_layout_manager(None::<gtk::LayoutManager>);
            obj.set_hexpand(true);
        }
    }

    impl WidgetImpl for ClipBin {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().child() else {
                return (0, 0, -1, -1);
            };
            if orientation == gtk::Orientation::Horizontal {
                (0, 0, -1, -1)
            } else {
                // As high as the child is at the width it gets, which is at least its minimum
                let (child_width, _, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
                let width = if for_size < 0 {
                    for_size
                } else {
                    for_size.max(child_width)
                };
                child.measure(orientation, width)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let obj = self.obj();
            let Some(child) = obj.child() else {
                return;
            };
            let (minimum, _, _, _) = child.measure(gtk::Orientation::Horizontal, height);
            let child_width = width.max(minimum);
            // Its start shows, and its end is cut off
            let transform = (obj.direction() == gtk::TextDirection::Rtl).then(|| {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a widget's width, far below 2^24"
                )]
                let shift = (width - child_width) as f32;
                gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(shift, 0.0))
            });
            child.allocate(child_width, height, baseline, transform);
        }
    }

    impl BinImpl for ClipBin {}
}

glib::wrapper! {
    pub struct ClipBin(ObjectSubclass<imp::ClipBin>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}
