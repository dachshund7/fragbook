/// The bits of `player_death`'s `damage_bits`, in order, so that a variant's position is its bit
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(
    non_camel_case_types,
    reason = "named after the constants in the TF2 source code"
)]
#[expect(
    dead_code,
    reason = "the whole table of the game's bits, of which the analyzer reads only a few"
)]
pub(crate) enum DamageFlag {
    DMG_CRUSH,
    DMG_BULLET,
    DMG_SLASH,
    DMG_BURN,
    DMG_VEHICLE,
    DMG_FALL,
    DMG_BLAST,
    DMG_CLUB,
    DMG_SHOCK,
    DMG_SONIC,
    DMG_RADIUS_MAX,
    DMG_PREVENT_PHYSICS_FORCE,
    DMG_NEVERGIB,
    DMG_ALWAYSGIB,
    DMG_DROWN,
    DMG_PARALYZE,
    DMG_NERVEGAS,
    DMG_NOCLOSEDISTANCEMOD,
    DMG_HALF_FALLOFF,
    DMG_DROWNRECOVER,
    DMG_CRITICAL,
    DMG_USEDISTANCEMOD,
    DMG_REMOVENORAGDOLL,
    DMG_PHYSGUN,
    DMG_IGNITE,
    DMG_USE_HITLOCATIONS,
    DMG_DONT_COUNT_DAMAGE_TOWARDS_CRIT_RATE,
    DMG_MELEE,
    DMG_DIRECT,
    DMG_BUCKSHOT,
}

impl DamageFlag {
    pub const fn bitmask(self) -> u32 {
        1 << (self as u32)
    }
}
