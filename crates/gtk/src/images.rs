//! The embedded images as textures, each decoded once, since many rows show the same one

use std::{cell::RefCell, collections::HashMap};

use fragbook_core::demo::analyser::Class;
use gtk::{gdk, glib};

#[derive(Default)]
pub struct Images {
    /// By the address of the PNG's bytes, which are static
    textures: RefCell<HashMap<usize, Option<gdk::Texture>>>,
}

impl Images {
    /// The thumbnail of `map_name`, if there is one
    pub fn thumbnail(&self, map_name: &str) -> Option<gdk::Texture> {
        self.texture(fragbook_assets::map_thumbnail(map_name)?)
    }

    /// A kill icon in the variant for the theme, and its size at 32 pixels high
    pub fn kill_icon(&self, name: &str) -> (Option<gdk::Texture>, i32, i32) {
        let icon = fragbook_assets::kill_icon(name);
        let png = if is_dark() { icon.dark } else { icon.light };
        let height = 32;
        let width = i32::try_from(u64::from(icon.width) * 32 / u64::from(icon.height.max(1)))
            .unwrap_or(height);

        (self.texture(png), width, height)
    }

    pub fn killstreak_icon(&self) -> Option<gdk::Texture> {
        let icon = &fragbook_assets::KILLSTREAK_ICON;
        self.texture(if is_dark() { icon.dark } else { icon.light })
    }

    pub fn class_icon(&self, class: Class) -> Option<gdk::Texture> {
        let index = fragbook_app::players::CLASSES
            .iter()
            .position(|known| *known == class)?;
        self.texture(fragbook_assets::CLASS_ICONS.get(index)?)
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

/// Whether the theme is dark, which picks the kill icons' variant: light on dark, or dark on
/// light
fn is_dark() -> bool {
    adw::StyleManager::default().is_dark()
}
