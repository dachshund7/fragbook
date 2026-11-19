//! The embedded images as textures, each decoded once, since many rows show the same one

use std::{cell::RefCell, collections::HashMap};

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
