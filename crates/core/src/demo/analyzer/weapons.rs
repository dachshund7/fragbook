//! TF2's weapons by item definition index, from `crates/assets/translations/weapon_names.tsv`
//! (made by `weapon_names.py` there from the game's item schema), and which item made a kill
//!
//! A kill's `item` is the weapon its killer held as the victim died, which needn't be what
//! killed: a rocket lands after its soldier took out their shotgun, a medic shoots a bolt and
//! takes out their medigun, a sentry kills while its engineer holds the Wrangler. So the item made
//! the kill if:
//!
//! - the kill is named after the item's own kill icon, as `dragons_fury` is, or `dragons_fury_bonus`
//!   with a suffix after an underscore, or
//! - the item's class is the kind of weapon the kill's `weapon_id` says killed, or a kind its
//!   projectile has (`MADE_BY`), or both are melee, as a player has a single melee weapon.
//!
//! A reflected projectile isn't the item's, whatever the pyro held as it landed. Over 987 demos,
//! this names 89% of the kills, and none wrongly as far as could be told: the kills that go without
//! a name have no `weapon_id` and no icon of the item's (a sentry, afterburn, bleeding), or another
//! weapon in hand.

use std::{collections::HashMap, sync::LazyLock};

use num_traits::FromPrimitive;

use super::weapon_class::WeaponClass;

/// A weapon of the item schema
struct Weapon {
    /// `item_class` without `tf_weapon_`, such as `knife`, or `saxxy` for some all-class melee
    class: &'static str,
    melee: bool,
    /// The kill icon its kills are named after, if it has one of its own, such as `black_rose`
    icon: &'static str,
    /// As the game shows it, such as "Your Eternal Reward"
    name: &'static str,
}

static WEAPONS: LazyLock<HashMap<u32, Weapon>> = LazyLock::new(|| {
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
            let weapon = Weapon {
                class: class.strip_prefix("tf_weapon_").unwrap_or(class),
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
const HARMLESS: [&str; 15] = [
    "medigun",
    "lunchbox",
    "invis",
    "pda",
    "pda_engineer_build",
    "pda_engineer_destroy",
    "pda_spy",
    "builder",
    "sapper",
    "buff_item",
    "parachute",
    "grapplinghook",
    "spellbook",
    "jar",
    "jar_milk",
];

/// The name of the item that made a kill, from the kill's `item`, `weapon_id` and `weapon`, its
/// name in the kill feed, if that item made it (see the module's docs)
pub(crate) fn kill_item_name(
    item: Option<u32>,
    weapon_id: u16,
    weapon: &str,
) -> Option<&'static str> {
    let held = WEAPONS.get(&item?)?;
    if weapon.starts_with("deflect") {
        return None;
    }
    let named_after_it = !held.icon.is_empty()
        && weapon
            .strip_prefix(held.icon)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'));
    if named_after_it {
        return Some(held.name);
    }
    let kind = WeaponClass::from_u16(weapon_id)?;
    if kind == WeaponClass::TF_WEAPON_NONE {
        return None;
    }
    // The variant's name is the game's constant's, which `MADE_BY` and the tests pin
    let kind_name = format!("{kind:?}");
    let kind_name = kind_name.strip_prefix("TF_WEAPON_").unwrap_or(&kind_name);
    let made = kind_name.eq_ignore_ascii_case(held.class)
        || MADE_BY.contains(&(kind, held.class))
        || (kind.is_melee() && held.melee);
    made.then_some(held.name)
}

/// The name of every weapon that can kill, once each, sorted, for autocompletion
#[must_use]
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = WEAPONS
        .values()
        .filter(|weapon| !HARMLESS.contains(&weapon.class))
        .map(|weapon| weapon.name)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::{WEAPONS, kill_item_name, names};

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
        // Not a weapon
        assert_eq!(name(30_000), None);
        let names = names();
        assert!(names.contains(&"Your Eternal Reward"));
        // Nor what can't kill
        assert!(!names.contains(&"Medi Gun"));
        assert!(!names.contains(&"Sandvich"));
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
        // A rocket, by the launcher or the Air Strike, but not as the shotgun came out
        let rocket = "tf_projectile_rocket";
        assert_eq!(
            kill_item_name(Some(18), ROCKETLAUNCHER, rocket),
            Some("Rocket Launcher")
        );
        assert_eq!(
            kill_item_name(Some(1104), ROCKETLAUNCHER, "airstrike"),
            Some("Air Strike")
        );
        assert_eq!(kill_item_name(Some(199), ROCKETLAUNCHER, rocket), None);
        // Stickies, by the stickybomb launcher, but not with the grenade launcher out
        let sticky = "tf_projectile_pipe_remote";
        assert_eq!(
            kill_item_name(Some(20), GRENADE_PIPEBOMB, sticky),
            Some("Stickybomb Launcher")
        );
        assert_eq!(kill_item_name(Some(19), GRENADE_PIPEBOMB, sticky), None);
        // A bolt, by the crossbow, but not with the medigun out
        let bolt = "crusaders_crossbow";
        assert_eq!(
            kill_item_name(Some(305), COMPOUND_BOW, bolt),
            Some("Crusader's Crossbow")
        );
        assert_eq!(kill_item_name(Some(211), COMPOUND_BOW, bolt), None);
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
        // Without a kind or an icon, or an item, or one the table doesn't have
        assert_eq!(kill_item_name(Some(4), 0, "knife"), None);
        assert_eq!(kill_item_name(None, KNIFE, "knife"), None);
        assert_eq!(kill_item_name(Some(30_000), KNIFE, "knife"), None);
        assert_eq!(kill_item_name(Some(4), u16::MAX, "knife"), None);
    }
}
