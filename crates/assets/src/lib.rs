//! The images Fragbook's native apps show, embedded as PNG files
//!
//! In a crate of their own, about 27 MB of them, so that `fragbook-app`'s test binaries don't
//! link them. The UIs decode each image once and keep it, since many rows show the same one.

/// Map thumbnails, 320×180, by name ([`map_thumbnail`] looks one up)
mod thumbnails {
    include!(concat!(env!("OUT_DIR"), "/thumbnails.rs"));
}

/// The thumbnail of `map_name`: the one named after the map, ignoring case, or after the map
/// without its trailing `_parts`, the longest first, so that `cp_process_f12` finds
/// `cp_process`
#[must_use]
pub fn map_thumbnail(map_name: &str) -> Option<&'static [u8]> {
    let map_name = map_name.to_lowercase();
    let mut name = map_name.as_str();

    loop {
        if let Ok(index) = thumbnails::THUMBNAILS.binary_search_by_key(&name, |(stem, _png)| stem) {
            return thumbnails::THUMBNAILS.get(index).map(|(_stem, png)| *png);
        }
        name = name.rsplit_once('_')?.0;
    }
}

/// A kill icon, in the variants for dark and light themes
///
/// Most are 32 pixels high, but a few are taller or shorter. The UIs scale them all to 32 pixels
/// high, keeping their aspect ratio.
#[derive(Debug)]
pub struct KillIcon {
    pub width: u32,
    pub height: u32,
    /// For a dark theme: light on transparent
    pub dark: &'static [u8],
    /// For a light theme
    pub light: &'static [u8],
}

mod kill_icons {
    use super::KillIcon;

    include!(concat!(env!("OUT_DIR"), "/kill_icons.rs"));
}

/// The kill icon of the game's name for it, such as `tf_projectile_rocket`, or a skull for a name
/// without one
#[must_use]
pub fn kill_icon(name: &str) -> &'static KillIcon {
    let find = |name: &str| {
        kill_icons::KILL_ICONS
            .binary_search_by_key(&name, |(icon, _)| icon)
            .ok()
            .and_then(|index| kill_icons::KILL_ICONS.get(index))
            .map(|(_name, icon)| icon)
    };

    find(name)
        .or_else(|| find("skull"))
        .unwrap_or_else(|| unreachable!("the table has a skull"))
}

/// A two-themed icon
#[derive(Debug)]
pub struct ThemedIcon {
    pub dark: &'static [u8],
    pub light: &'static [u8],
}

/// The icon after a killstreak's count, 34×32, drawn at half size
pub const KILLSTREAK_ICON: ThemedIcon = ThemedIcon {
    dark: include_bytes!("../../../src/assets/kill_icons/killstreak_icon.png"),
    light: include_bytes!("../../../src/assets/kill_icons/killstreak_icon_neg.png"),
};

/// The class icons, 64×64, from Scout to Engineer, in the order of `PlayerSummary::time_on_class`
pub const CLASS_ICONS: [&[u8]; 9] = [
    include_bytes!("../../../src/assets/class_icons/scout.png"),
    include_bytes!("../../../src/assets/class_icons/sniper.png"),
    include_bytes!("../../../src/assets/class_icons/soldier.png"),
    include_bytes!("../../../src/assets/class_icons/demoman.png"),
    include_bytes!("../../../src/assets/class_icons/medic.png"),
    include_bytes!("../../../src/assets/class_icons/heavy.png"),
    include_bytes!("../../../src/assets/class_icons/pyro.png"),
    include_bytes!("../../../src/assets/class_icons/spy.png"),
    include_bytes!("../../../src/assets/class_icons/engineer.png"),
];

/// The about page's banner, 4096×1024
pub const BANNER: &[u8] = include_bytes!("../../../src/assets/banner.png");

#[cfg(test)]
mod tests {
    use super::{CLASS_ICONS, kill_icon, map_thumbnail};

    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

    #[test]
    fn test_map_thumbnail() {
        let process = map_thumbnail("cp_process").unwrap();

        assert!(process.starts_with(PNG_SIGNATURE));
        // Ignoring case, and trailing parts
        assert_eq!(map_thumbnail("CP_Process_F12"), Some(process));
        assert_eq!(map_thumbnail("cp_process_"), Some(process));
        assert_eq!(map_thumbnail("cp_unknown_map"), None);
        assert_eq!(map_thumbnail(""), None);
    }

    #[test]
    fn test_kill_icon() {
        let rocket = kill_icon("tf_projectile_rocket");

        assert!(rocket.dark.starts_with(PNG_SIGNATURE));
        assert!(rocket.light.starts_with(PNG_SIGNATURE));
        assert_ne!(rocket.dark, rocket.light);
        // Unknown icons are a skull
        let skull = kill_icon("skull");
        assert!(std::ptr::eq(kill_icon("no_such_icon"), skull));
        assert_eq!((skull.width, skull.height), (96, 32));
    }

    #[test]
    fn test_class_icons() {
        assert!(
            CLASS_ICONS
                .iter()
                .all(|icon| icon.starts_with(PNG_SIGNATURE))
        );
    }
}
