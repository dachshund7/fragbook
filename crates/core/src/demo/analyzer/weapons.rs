//! TF2's weapons by item definition index, from `crates/assets/translations/weapon_names.tsv`
//! (made by `weapon_names.py` there from the game's item schema), and which weapon made a kill
//!
//! A kill's `item` is the killer's weapon of the kind its `weapon_id` names, if they have one, and
//! else the one they held as the victim died (`CTFGameRules::DeathNotice`), which needn't be what
//! killed: stickies are a kind of their own, so those detonated with the grenade launcher out
//! have the grenade launcher, as a crossbow's bolt that lands with the medigun out has the
//! medigun, and a sentry's kill the weapon its engineer has out. So the item made the kill if:
//!
//! - the kill is named after the item's own kill icon, as `dragons_fury` is, or `dragons_fury_bonus`
//!   with a suffix after an underscore, or
//! - the item's class is the kind of weapon the kill's `weapon_id` says killed, or a kind its
//!   projectile has (`MADE_BY`), or both are melee, as a player has a single melee weapon, or
//! - the kill is a weapon's taunt's ([`TAUNT_KILLS`]), which has a `weapon_id` of 0 and the
//!   weapon out.
//!
//! Over 987 demos, this names 89% of the kills, and none wrongly as far as could be told. A kill
//! the item didn't make, or of an event without one, goes by the weapon its icon names
//! ([`ICONS`]): a stock weapon's, as `tf_projectile_pipe_remote` is the Stickybomb Launcher's, or
//! an item's own, as `crusaders_crossbow`.
//! Each copy of a weapon (a Festive one, a Botkiller) has its icon, so the icon names the first,
//! the original, whose name a copy's mostly has in it. The kills left are named after no weapon
//! (a sentry, bleeding). A reflected projectile isn't the weapon's that shot it, whatever the pyro
//! held as it landed.

use std::{collections::HashMap, sync::LazyLock};

use num_traits::FromPrimitive;

use super::weapon_class::WeaponClass;

/// A weapon of the item schema
struct Weapon {
    /// `item_class` without `tf_weapon_`, such as `knife`, or `saxxy` for some all-class melee
    class: &'static str,
    /// The kind of weapon its class is, if `WeaponClass` has it: not `saxxy` or `shotgun`
    kind: Option<WeaponClass>,
    melee: bool,
    /// The kill icon its kills are named after, if it has one of its own, such as `black_rose`
    icon: &'static str,
    /// As the game shows it, such as "Your Eternal Reward"
    name: &'static str,
}

static WEAPONS: LazyLock<HashMap<u32, Weapon>> = LazyLock::new(|| {
    // By the names of the game's constants, which the variants have, without `TF_WEAPON_`, as
    // `item_class` names them
    let kinds: HashMap<String, WeaponClass> = (0..)
        .map_while(WeaponClass::from_u16)
        .map(|kind| {
            let name = format!("{kind:?}");
            let name = name.strip_prefix("TF_WEAPON_").unwrap_or(&name);
            (name.to_ascii_lowercase(), kind)
        })
        .collect();
    // Beside the images in `crates/assets`, as `capture_points.json` is
    include_str!("../../../../assets/translations/weapon_names.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let index = fields.next()?.parse().ok()?;
            let class = fields.next()?;
            let slot = fields.next()?;
            let icon = fields.next()?;
            let name = fields.next()?;
            let class = class.strip_prefix("tf_weapon_").unwrap_or(class);
            let weapon = Weapon {
                class,
                kind: kinds.get(class).copied(),
                melee: slot == "melee",
                icon,
                name,
            };
            Some((index, weapon))
        })
        .collect()
});

/// The kinds of weapon whose projectiles, or variants for each class, have kinds of their own,
/// with the class of the item that makes them
const MADE_BY: [(WeaponClass, &str); 9] = [
    (WeaponClass::TF_WEAPON_GRENADE_PIPEBOMB, "pipebomblauncher"),
    (WeaponClass::TF_WEAPON_GRENADE_DEMOMAN, "grenadelauncher"),
    (WeaponClass::TF_WEAPON_SHOTGUN_PRIMARY, "shotgun"),
    (WeaponClass::TF_WEAPON_SHOTGUN_SOLDIER, "shotgun"),
    (WeaponClass::TF_WEAPON_SHOTGUN_PYRO, "shotgun"),
    (WeaponClass::TF_WEAPON_SHOTGUN_HWG, "shotgun"),
    (WeaponClass::TF_WEAPON_PISTOL_SCOUT, "pistol"),
    (
        WeaponClass::TF_WEAPON_ROCKETLAUNCHER,
        "rocketlauncher_airstrike",
    ),
    // Crossbow bolts are arrows
    (WeaponClass::TF_WEAPON_COMPOUND_BOW, "crossbow"),
];

/// The classes of the items that can't kill, which completions leave out
const HARMLESS: [&str; 13] = [
    "medigun",
    "lunchbox",
    "lunchbox_drink",
    "invis",
    "pda_engineer_build",
    "pda_engineer_destroy",
    "pda_spy",
    "builder",
    "sapper",
    "buff_item",
    "parachute",
    "jar",
    "jar_milk",
];

/// The Rocket Jumper and the Sticky Jumper, whose rockets and stickies do no harm, though their
/// classes are the launchers'
const JUMPERS: [u32; 2] = [237, 265];

/// The kill icons that are neither an item's own nor its class, with the item definition index of
/// the weapon they're of: the stock launchers' projectiles, and kinds of damage the game names
/// apart (`CTFGameRules::GetKillingWeaponName`)
const OTHER_ICONS: [(&str, u32); 5] = [
    ("tf_projectile_rocket", 18),
    ("tf_projectile_pipe", 19),
    ("tf_projectile_pipe_remote", 20),
    // The Sandman's ball
    ("ball", 44),
    // The Loose Cannon's cannonball as it hits, where its own icon is its explosion's
    ("loose_cannon_impact", 996),
];

/// The names the game gives the kills of weapons' taunts (`CTFGameRules::GetKillingWeaponName`,
/// without its `tf_weapon_`), which the weapon out made, as a taunt goes on with it out. The
/// Gunslinger's is named after its icon. A taunt item's kills, as the Shred Alert's
/// (`taunt_guitar_riff_kill`) and Texan Trickshot's (`taunt_trickshot`), aren't among them, as
/// whatever weapon was out goes on being so.
const TAUNT_KILLS: [&str; 12] = [
    // Hadouken
    "taunt_pyro",
    // The Rainblower's
    "armageddon",
    // The Thermal Thruster's gas blast
    "gas_blast",
    // High Noon
    "taunt_heavy",
    // Grand Slam
    "taunt_scout",
    // Barbarian Swing
    "taunt_demoman",
    // Uberslice
    "taunt_medic",
    // Fencing
    "taunt_spy",
    // Arrow Stab
    "taunt_sniper",
    // Kamikaze, and with the Lumbricus Lid on
    "taunt_soldier",
    "taunt_soldier_lumbricus",
    // The Frontier Justice's guitar smash
    "taunt_guitar_kill",
];

impl Weapon {
    /// Whether it can kill: something worn (a shield or boots) if it has a kill icon, since those
    /// that kill do it by a bash or a stomp of their own, and else if it isn't a jumper and its
    /// class isn't one of [`HARMLESS`]
    fn can_kill(&self, index: u32) -> bool {
        if self.class.starts_with("tf_wearable") {
            return !self.icon.is_empty();
        }
        !JUMPERS.contains(&index) && !HARMLESS.contains(&self.class)
    }

    /// Whether, held as the victim died, it made a kill (see the module's docs)
    fn made(&self, weapon_id: u16, weapon: &str) -> bool {
        let named_after_it = !self.icon.is_empty()
            && weapon
                .strip_prefix(self.icon)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'));
        if named_after_it || TAUNT_KILLS.contains(&weapon) {
            return true;
        }
        match WeaponClass::from_u16(weapon_id) {
            None | Some(WeaponClass::TF_WEAPON_NONE) => false,
            Some(kind) => {
                self.kind == Some(kind)
                    || MADE_BY.contains(&(kind, self.class))
                    || (kind.is_melee() && self.melee)
            }
        }
    }
}

/// The weapons that kill icons name, for kills their item didn't make
struct Icons {
    /// By an item's own icon, as `blackbox`: the first item that has it, as its copies do too
    own: HashMap<&'static str, &'static str>,
    /// By another: a stock weapon's, which has no icon of its own, as the game names its kills
    /// after its class (`minigun`, `rocketlauncher_directhit`), and those of [`OTHER_ICONS`]. The
    /// first item of a class without an icon is the stock one.
    other: HashMap<&'static str, &'static str>,
}

static ICONS: LazyLock<Icons> = LazyLock::new(|| {
    let mut indexes: Vec<u32> = WEAPONS.keys().copied().collect();
    indexes.sort_unstable();
    let mut icons = Icons {
        own: HashMap::new(),
        other: HashMap::new(),
    };
    for index in indexes {
        let Some(weapon) = WEAPONS.get(&index).filter(|weapon| weapon.can_kill(index)) else {
            continue;
        };
        if weapon.icon.is_empty() {
            icons.other.entry(weapon.class).or_insert(weapon.name);
        } else {
            icons.own.entry(weapon.icon).or_insert(weapon.name);
        }
    }
    for (icon, index) in OTHER_ICONS {
        if let Some(weapon) = WEAPONS.get(&index) {
            icons.other.insert(icon, weapon.name);
        }
    }
    icons
});

/// The weapon a kill is named after, by its icon (see [`ICONS`]), or an item's own with a suffix
/// after an underscore, as `dragons_fury_bonus`. Only an item's own icon takes one: `bat_wood`
/// isn't the Bat.
fn named_after(weapon: &str) -> Option<&'static str> {
    let icons = &*ICONS;
    if let Some(name) = icons.own.get(weapon).or_else(|| icons.other.get(weapon)) {
        return Some(name);
    }
    weapon
        .rmatch_indices('_')
        .find_map(|(at, _)| icons.own.get(weapon.get(..at)?))
        .copied()
}

/// The name of the weapon that made a kill, from the kill's `item`, `weapon_id` and `weapon`, its
/// name in the kill feed: the item if it made it, else the weapon the kill is named after (see the
/// module's docs)
pub(crate) fn kill_item_name(
    item: Option<u32>,
    weapon_id: u16,
    weapon: &str,
) -> Option<&'static str> {
    // Reflected by a pyro: `deflect_rocket`, `rescue_ranger_reflect`
    if weapon.starts_with("deflect") || weapon.ends_with("_reflect") {
        return None;
    }
    item.and_then(|item| WEAPONS.get(&item))
        .filter(|held| held.made(weapon_id, weapon))
        .map(|held| held.name)
        .or_else(|| named_after(weapon))
}

/// The name of every weapon that can kill, once each, sorted, for autocompletion
#[must_use]
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = WEAPONS
        .iter()
        .filter(|(index, weapon)| weapon.can_kill(**index))
        .map(|(_, weapon)| weapon.name)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::{HARMLESS, JUMPERS, WEAPONS, WeaponClass, kill_item_name, names};

    // `weapon_id`s, as `WeaponClass` numbers them
    const WRENCH: u16 = 10;
    const KNIFE: u16 = 7;
    const BOTTLE: u16 = 3;
    const ROCKETLAUNCHER: u16 = 22;
    const GRENADE_PIPEBOMB: u16 = 35;
    const COMPOUND_BOW: u16 = 61;
    const BREAKABLE_SIGN: u16 = 104;

    #[test]
    fn test_the_table_names_weapons() {
        assert!(WEAPONS.len() > 400, "{}", WEAPONS.len());
        let name = |index| WEAPONS.get(&index).map(|weapon| weapon.name);
        assert_eq!(name(4), Some("Knife"));
        assert_eq!(name(665), Some("Festive Knife"));
        assert_eq!(name(727), Some("Black Rose"));
        // Of a kind by its class, but for classes the kinds don't have
        let kind = |index| WEAPONS.get(&index).and_then(|weapon| weapon.kind);
        assert_eq!(kind(727), Some(WeaponClass::TF_WEAPON_KNIFE));
        assert_eq!(
            kind(127),
            Some(WeaponClass::TF_WEAPON_ROCKETLAUNCHER_DIRECTHIT)
        );
        assert_eq!(kind(1104), None);
        assert_eq!(kind(264), None);
        // Not a weapon
        assert_eq!(name(30_000), None);
    }

    #[test]
    fn test_the_names_are_of_what_can_kill() {
        // Each a class of the table, so that one misspelled, or gone from a table made again,
        // shows
        for class in HARMLESS {
            assert!(
                WEAPONS.values().any(|weapon| weapon.class == class),
                "{class}"
            );
        }
        let names = names();
        assert!(names.contains(&"Your Eternal Reward"));
        for harmless in ["Medi Gun", "Sandvich", "Bonk! Atomic Punch", "Crit-a-Cola"] {
            assert!(!names.contains(&harmless), "{harmless}");
        }
        // What's worn kills with an icon of its own, a bash or a stomp
        for worn in ["Splendid Screen", "Tide Turner", "Mantreads"] {
            assert!(names.contains(&worn), "{worn}");
        }
        for worn in [
            "Razorback",
            "Gunboats",
            "Darwin's Danger Shield",
            "Bootlegger",
        ] {
            assert!(!names.contains(&worn), "{worn}");
        }
        // The sentry kills for the Wrangler, but the Giger Counter's kills have its icon
        assert!(names.contains(&"Giger Counter"));
        // Nor the jumpers, unlike the launchers of their classes
        let name = |index| WEAPONS.get(&index).map(|weapon| weapon.name);
        assert_eq!(
            JUMPERS.map(name),
            [Some("Rocket Jumper"), Some("Sticky Jumper")]
        );
        for jumper in ["Rocket Jumper", "Sticky Jumper"] {
            assert!(!names.contains(&jumper), "{jumper}");
        }
        for launcher in ["Rocket Launcher", "Stickybomb Launcher"] {
            assert!(names.contains(&launcher), "{launcher}");
        }
    }

    #[test]
    fn test_the_item_that_made_a_kill() {
        // The Black Rose, by the Knife's kind
        assert_eq!(
            kill_item_name(Some(727), KNIFE, "black_rose"),
            Some("Black Rose")
        );
        assert_eq!(
            kill_item_name(Some(665), KNIFE, "knife"),
            Some("Festive Knife")
        );
        // A rocket, by the launcher or the Air Strike
        let rocket = "tf_projectile_rocket";
        assert_eq!(
            kill_item_name(Some(18), ROCKETLAUNCHER, rocket),
            Some("Rocket Launcher")
        );
        assert_eq!(
            kill_item_name(Some(1104), ROCKETLAUNCHER, "airstrike"),
            Some("Air Strike")
        );
        // Stickies, by the stickybomb launcher
        let sticky = "tf_projectile_pipe_remote";
        assert_eq!(
            kill_item_name(Some(20), GRENADE_PIPEBOMB, sticky),
            Some("Stickybomb Launcher")
        );
        // A bolt, by the crossbow
        let bolt = "crusaders_crossbow";
        assert_eq!(
            kill_item_name(Some(305), COMPOUND_BOW, bolt),
            Some("Crusader's Crossbow")
        );
        // A level 3 sentry's rocket, with the Jag in hand
        assert_eq!(
            kill_item_name(Some(329), ROCKETLAUNCHER, "obj_sentrygun3"),
            None
        );
        // Melee: the Frying Pan as a demoman's, the Gunslinger as a wrench, the Neon Annihilator
        assert_eq!(
            kill_item_name(Some(264), BOTTLE, "fryingpan"),
            Some("Frying Pan")
        );
        assert_eq!(
            kill_item_name(Some(142), WRENCH, "robot_arm"),
            Some("Gunslinger")
        );
        assert_eq!(
            kill_item_name(Some(813), BREAKABLE_SIGN, "annihilator"),
            Some("Neon Annihilator")
        );
        // Named after the item's own icon, with no kind of weapon: a reskin of the Backburner,
        // and the Dragon's Fury, which has a bonus too
        assert_eq!(
            kill_item_name(Some(1146), 0, "backburner"),
            Some("Festive Backburner")
        );
        assert_eq!(
            kill_item_name(Some(1178), 0, "dragons_fury_bonus"),
            Some("Dragon's Fury")
        );
        assert_eq!(kill_item_name(Some(1178), 0, "dragons_furyx"), None);
        // A reflected projectile, whatever the pyro holds as it lands
        assert_eq!(
            kill_item_name(Some(215), ROCKETLAUNCHER, "deflect_rocket"),
            None
        );
        assert_eq!(kill_item_name(Some(39), 0, "deflect_flare"), None);
        assert_eq!(kill_item_name(Some(40), 0, "rescue_ranger_reflect"), None);
    }

    #[test]
    fn test_a_weapons_taunt_is_its_kill() {
        for (item, weapon, name) in [
            (37, "taunt_medic", "Übersaw"),
            (1003, "taunt_medic", "Festive Übersaw"),
            (128, "taunt_soldier", "Equalizer"),
            (128, "taunt_soldier_lumbricus", "Equalizer"),
            (141, "taunt_guitar_kill", "Frontier Justice"),
            (741, "armageddon", "Rainblower"),
            (1179, "gas_blast", "Thermal Thruster"),
        ] {
            assert_eq!(
                kill_item_name(Some(item), 0, weapon),
                Some(name),
                "{weapon} with {item}"
            );
        }
        // Without the item, which the name alone doesn't tell
        assert_eq!(kill_item_name(None, 0, "taunt_medic"), None);
        // A taunt item's, with whatever was out
        assert_eq!(kill_item_name(Some(141), 0, "taunt_guitar_riff_kill"), None);
        assert_eq!(kill_item_name(Some(9), 0, "taunt_trickshot"), None);
    }

    #[test]
    fn test_the_weapon_a_kill_is_named_after() {
        // A stock launcher's rocket as the shotgun came out, its stickies detonated with the
        // grenade launcher out, and a stock weapon's kill without the event's item
        let rocket = "tf_projectile_rocket";
        assert_eq!(
            kill_item_name(Some(199), ROCKETLAUNCHER, rocket),
            Some("Rocket Launcher")
        );
        let sticky = "tf_projectile_pipe_remote";
        assert_eq!(
            kill_item_name(Some(19), GRENADE_PIPEBOMB, sticky),
            Some("Stickybomb Launcher")
        );
        assert_eq!(
            kill_item_name(None, GRENADE_PIPEBOMB, "tf_projectile_pipe"),
            Some("Grenade Launcher")
        );
        assert_eq!(kill_item_name(Some(13), 0, "ball"), Some("Sandman"));
        // The Loose Cannon's cannonball, as it hits and as it explodes, held or not, but not
        // reflected
        for (item, weapon) in [
            (Some(996), "loose_cannon_impact"),
            (None, "loose_cannon_impact"),
            (Some(996), "loose_cannon_explosion"),
            (Some(131), "loose_cannon_explosion"),
        ] {
            assert_eq!(
                kill_item_name(item, 0, weapon),
                Some("Loose Cannon"),
                "{weapon} with {item:?}"
            );
        }
        assert_eq!(kill_item_name(None, 0, "loose_cannon_reflect"), None);
        // Stock weapons by their classes, without a kind or an item, or with one the table
        // doesn't have
        assert_eq!(kill_item_name(Some(4), 0, "knife"), Some("Knife"));
        assert_eq!(kill_item_name(None, KNIFE, "knife"), Some("Knife"));
        assert_eq!(kill_item_name(Some(30_000), KNIFE, "knife"), Some("Knife"));
        assert_eq!(kill_item_name(Some(4), u16::MAX, "knife"), Some("Knife"));
        assert_eq!(kill_item_name(Some(12), 0, "flaregun"), Some("Flare Gun"));
        assert_eq!(
            kill_item_name(Some(10), 0, "rocketlauncher_directhit"),
            Some("Direct Hit")
        );
        // An item's own icon, by the first item with it: a bolt with the medigun out, and the
        // Black Box's rocket whether the Festive one or the stock shotgun is out
        assert_eq!(
            kill_item_name(Some(211), COMPOUND_BOW, "crusaders_crossbow"),
            Some("Crusader's Crossbow")
        );
        assert_eq!(
            kill_item_name(Some(1085), ROCKETLAUNCHER, "blackbox"),
            Some("Festive Black Box")
        );
        assert_eq!(
            kill_item_name(Some(199), ROCKETLAUNCHER, "blackbox"),
            Some("Black Box")
        );
        // With a suffix, but only after an item's own icon, the longest that fits
        assert_eq!(
            kill_item_name(None, 0, "dragons_fury_bonus"),
            Some("Dragon's Fury")
        );
        assert_eq!(
            kill_item_name(None, 0, "gloves_running_urgently"),
            Some("Gloves of Running Urgently")
        );
        assert_eq!(
            kill_item_name(None, 0, "gloves"),
            Some("Killing Gloves of Boxing")
        );
        assert_eq!(kill_item_name(None, 0, "bat_wood"), None);
        // Named after no weapon: a sentry, bleeding
        assert_eq!(kill_item_name(Some(7), 0, "obj_sentrygun3"), None);
        assert_eq!(kill_item_name(Some(4), 0, "bleed_kill"), None);
        // Nor after what can't kill
        assert_eq!(kill_item_name(None, 0, "medigun"), None);
    }
}
