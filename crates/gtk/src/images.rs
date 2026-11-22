//! The embedded images as textures, each decoded once, since many rows show the same one
//!
//! Icons drawn in two variants, light on dark and dark on light, are [`ThemedTexture`]s, which
//! draw the one for the current style and redraw when it changes, so that rows built before a
//! change follow it too. They also keep the size they're shown at, as DemoMan's: kill icons 32
//! pixels high, the killstreak icon 17 by 16.

use std::{cell::RefCell, collections::HashMap};

use fragbook_core::demo::analyzer::Class;
use gtk::{gdk, glib, subclass::prelude::*};

#[derive(Default)]
pub struct Images {
    /// By the address of the PNG's bytes, which are static
    textures: RefCell<HashMap<usize, Option<gdk::Texture>>>,
    /// By the address of the light variant's bytes
    themed: RefCell<HashMap<usize, Option<ThemedTexture>>>,
}

impl Images {
    /// The thumbnail of `map_name`, if there is one
    pub fn thumbnail(&self, map_name: &str) -> Option<gdk::Texture> {
        self.texture(fragbook_assets::map_thumbnail(map_name)?)
    }

    /// Shows the thumbnail of `map_name` in `picture`, or the stack's `none` child without one
    pub fn show_thumbnail(&self, map_name: &str, stack: &gtk::Stack, picture: &gtk::Picture) {
        let thumbnail = self.thumbnail(map_name);
        picture.set_paintable(thumbnail.as_ref());
        stack.set_visible_child_name(if thumbnail.is_some() {
            "thumbnail"
        } else {
            "none"
        });
    }

    /// A kill icon, 32 pixels high: a few are cut at other heights
    pub fn kill_icon(&self, name: &str) -> Option<ThemedTexture> {
        let icon = fragbook_assets::kill_icon(name);
        let height = 32;
        let width = i32::try_from(u64::from(icon.width) * 32 / u64::from(icon.height.max(1)))
            .unwrap_or(height);

        self.themed(icon.light, icon.dark, (width, height))
    }

    /// The killstreak icon, at half its pixels' size
    pub fn killstreak_icon(&self) -> Option<ThemedTexture> {
        let icon = &fragbook_assets::KILLSTREAK_ICON;
        self.themed(icon.light, icon.dark, (17, 16))
    }

    pub fn class_icon(&self, class: Class) -> Option<gdk::Texture> {
        let index = fragbook_app::players::CLASSES
            .iter()
            .position(|known| *known == class)?;
        self.texture(fragbook_assets::CLASS_ICONS.get(index)?)
    }

    /// The icon in `light` and `dark`, shown at `size`, which is the same each time for an icon
    fn themed(
        &self,
        light: &'static [u8],
        dark: &'static [u8],
        size: (i32, i32),
    ) -> Option<ThemedTexture> {
        if let Some(themed) = self.themed.borrow().get(&(light.as_ptr() as usize)) {
            return themed.clone();
        }

        let themed = self
            .texture(light)
            .zip(self.texture(dark))
            .map(|(light, dark)| ThemedTexture::new(light, dark, size));
        self.themed
            .borrow_mut()
            .insert(light.as_ptr() as usize, themed.clone());
        themed
    }

    fn texture(&self, png: &'static [u8]) -> Option<gdk::Texture> {
        self.textures
            .borrow_mut()
            .entry(png.as_ptr() as usize)
            .or_insert_with(|| {
                gdk::Texture::from_bytes(&glib::Bytes::from_static(png))
                    .inspect_err(|error| log::error!("Could not decode an image: {error}"))
                    .ok()
            })
            .clone()
    }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use adw::prelude::*;
    use gtk::{gdk, glib, subclass::prelude::*};

    #[derive(Default)]
    pub struct ThemedTexture {
        /// Dark on light, and light on dark
        pub variants: OnceCell<(gdk::Texture, gdk::Texture)>,
        /// The width and height it's shown at
        pub size: Cell<(i32, i32)>,
        /// The style manager's `notify::dark`, which redraws the texture
        pub dark_changed: RefCell<Option<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ThemedTexture {
        const NAME: &'static str = "FragbookThemedTexture";
        type Type = super::ThemedTexture;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for ThemedTexture {
        fn constructed(&self) {
            self.parent_constructed();
            let texture = self.obj().downgrade();
            let handler = adw::StyleManager::default().connect_dark_notify(move |_manager| {
                if let Some(texture) = texture.upgrade() {
                    texture.invalidate_contents();
                }
            });
            self.dark_changed.replace(Some(handler));
        }

        fn dispose(&self) {
            if let Some(handler) = self.dark_changed.take() {
                adw::StyleManager::default().disconnect(handler);
            }
        }
    }

    impl PaintableImpl for ThemedTexture {
        fn intrinsic_width(&self) -> i32 {
            self.size.get().0
        }

        fn intrinsic_height(&self) -> i32 {
            self.size.get().1
        }

        /// None, so that a `gtk::Picture` keeps the size rather than growing to the height its
        /// row offers, keeping the aspect ratio: a timeline row's 40 pixels made the kill icons
        /// 25% larger than DemoMan's
        fn intrinsic_aspect_ratio(&self) -> f64 {
            0.0
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            if let Some(texture) = self.current() {
                texture.snapshot(snapshot, width, height);
            }
        }
    }

    impl ThemedTexture {
        /// The variant for the current style
        fn current(&self) -> Option<&gdk::Texture> {
            let (light, dark) = self.variants.get()?;
            Some(if adw::StyleManager::default().is_dark() {
                dark
            } else {
                light
            })
        }
    }
}

glib::wrapper! {
    /// An icon in two variants, which draws the one for the current style: the light variant
    /// (dark on light) in a light style, the dark one (light on dark) in a dark style
    pub struct ThemedTexture(ObjectSubclass<imp::ThemedTexture>)
        @implements gdk::Paintable;
}

impl ThemedTexture {
    /// The icon in `light` and `dark`, shown `size` large whatever the textures' own size
    fn new(light: gdk::Texture, dark: gdk::Texture, size: (i32, i32)) -> Self {
        let themed: Self = glib::Object::new();
        let _set = themed.imp().variants.set((light, dark));
        themed.imp().size.set(size);
        themed
    }

    /// A picture of `icon` at its own size, centered vertically, or an empty one without it
    pub fn picture(icon: Option<&Self>) -> gtk::Picture {
        let picture = gtk::Picture::builder()
            .can_shrink(false)
            .valign(gtk::Align::Center)
            .build();
        picture.set_paintable(icon);
        picture
    }
}
