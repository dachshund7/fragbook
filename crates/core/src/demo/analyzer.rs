mod custom_damage;
mod damage_flag;
mod player_condition;
mod scoreboard;
mod weapon_class;
pub mod weapons;

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    hash::{BuildHasherDefault, Hasher},
    ops::{Index, IndexMut, Range},
};

use log::{trace, warn};
use num_derive::FromPrimitive;
use num_traits::FromPrimitive;
use serde::{Deserialize, Serialize};
use wyhash::WyHash;

use steamid_ng::SteamID;
use tf_demo_parser::{
    MessageType, ParserState, Stream,
    demo::{
        data::UserInfo,
        gameevent_gen::{
            CrossbowHealEvent, GameEventType, ObjectDestroyedEvent, PlayerChargeDeployedEvent,
            PlayerConnectClientEvent, PlayerDeathEvent, PlayerDisconnectEvent, PlayerHurtEvent,
            PlayerSpawnEvent, PlayerTeamEvent, TeamPlayFlagEventEvent, TeamPlayPointCapturedEvent,
            TeamPlayRoundStalemateEvent, TeamPlayRoundStartEvent, TeamPlayRoundWinEvent,
        },
        gamevent::{GameEvent, GameEventEntry, GameEventValueType},
        header::Header,
        message::{
            Message,
            gameevent::GameEventMessage,
            packetentities::{EntityId, PacketEntity, UpdateType},
            usermessage::{ChatMessageKind, HudTextLocation, UserMessage},
        },
        packet::{
            datatable::{ClassId, ParseSendTable, ServerClass},
            stringtable::StringTableEntry,
        },
        parser::MessageHandler,
        sendprop::{SendProp, SendPropIdentifier, SendPropValue},
    },
};

/// The parser's types that appear in a [`GameSummary`]
pub use tf_demo_parser::demo::{
    data::DemoTick,
    parser::analyser::{Class, Team, UserId},
};

use custom_damage::CustomDamage;
use damage_flag::DamageFlag;
use player_condition::PlayerCondition;
use scoreboard::{Counts, EventStat, ResourceStat, SCORE_DATA_PROPS, StatSources, StatTracker};
use weapon_class::WeaponClass;

/// Version of the analysis. Bump it whenever the analyzer's output changes for the same demo,
/// so that results cached by an older version are discarded.
pub(crate) const ANALYZER_VERSION: u32 = 19;

/// The least time a class must be played for to count as played, in seconds: some demos have
/// classes played for less. The players tab and the search's `class:` both go by it.
pub const MIN_CLASS_SECONDS: f64 = 1.0;

/// The most names kept of a player, so that one renaming every second can't make the summary
/// huge
const MAX_NAMES: usize = 16;

/// The most names kept of a player that the chat or the player info has shown and the other not
/// yet ([`PlayerState::unannounced`], [`PlayerState::unshown`]): one gets a line a few ticks after
/// the other, so a few are plenty
const PENDING_NAMES: usize = 4;

/// Takes `name` out of `pending`, with the names before it, which the other source showed
/// without this one: whether it was there
fn take_pending(pending: &mut Vec<String>, name: &str) -> bool {
    let Some(index) = pending.iter().position(|pending| pending == name) else {
        return false;
    };
    pending.drain(..=index);
    true
}

/// Adds `name` to `pending`, dropping the oldest past [`PENDING_NAMES`]
fn add_pending(pending: &mut Vec<String>, name: String) {
    if pending.len() >= PENDING_NAMES {
        pending.remove(0);
    }
    pending.push(name);
}

/// A tick of `interval_per_tick` seconds as the decimal it stands for: `0.015` for `0.015f32`,
/// which is `0.01499999966…`, and would put 4000 ticks at 59.99 seconds. JSON passed the shortest
/// decimal to the old UI, too.
#[must_use]
pub fn tick_seconds(interval_per_tick: f32) -> f64 {
    interval_per_tick
        .to_string()
        .parse()
        .unwrap_or_else(|_| f64::from(interval_per_tick))
}

// `death_flags` of the player_death event (TF_DEATH_* in tf_shareddefs.h)
const DEATH_FLAG_DOMINATION: u16 = 0x0001;
const DEATH_FLAG_ASSISTER_DOMINATION: u16 = 0x0002;
const DEATH_FLAG_REVENGE: u16 = 0x0004;
const DEATH_FLAG_ASSISTER_REVENGE: u16 = 0x0008;
const DEATH_FLAG_FEIGN_DEATH: u16 = 0x0020;

/// Whether a death is a Dead Ringer's feign death, which shows in the kill feed but leaves the spy
/// alive
fn is_feign_death(event: &PlayerDeathEvent) -> bool {
    event.death_flags & DEATH_FLAG_FEIGN_DEATH != 0
}

/// The ticks from `from` to `to`, saturating, should a damaged demo's ticks run backwards
fn ticks_between(from: DemoTick, to: DemoTick) -> u32 {
    u32::from(to).saturating_sub(u32::from(from))
}

/// A Vaccinator's charge comes in four chunks, each an uber of its own
/// (`CWeaponMedigun::GetMinChargeAmount`)
const VACCINATOR_CHUNK: f32 = 0.25;

/// A [`VACCINATOR_CHUNK`] in percent, as the player resource sends charges
const VACCINATOR_CHUNK_PERCENT: u8 = 25;

/// How much a Vaccinator's charge drops by at once as it deploys a chunk, in percent, both as
/// the medigun and as the player resource show it: less than a [`VACCINATOR_CHUNK`], allowing for
/// healing in between
const VACCINATOR_CHUNK_DROP_PERCENT: u8 = 20;

/// The most an uber drains in one refresh of the player resource, in percent: over the fixture's
/// 30, every one was a run of drops of 1 or 2, every 0.1 s, for 5 to 8 s
const DRAIN_STEP_PERCENT: u8 = 4;

/// How long after a Vaccinator's chunk its medigun showed the player resource may show it too.
/// Over the fixture, the resource showed each uber 1 to 8 ticks after the medigun; this allows
/// for a server that refreshes it about once a second.
const RESOURCE_LAG_TICKS: u32 = 2 * 66;

/// How far apart the medigun and the player resource can show one chunk the other way around: the
/// resource first only within one packet, whose resource entity is read before the mediguns
const SAME_PACKET_TICKS: u32 = 2;

/// A kind of medigun, by what its uber does
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medigun {
    /// The Medi Gun and its reskins: invulnerability
    MediGun,
    /// Critical hits
    Kritzkrieg,
    /// Faster healing, and immunity to knockback
    QuickFix,
    /// Resistance to one kind of damage, a quarter of a charge at a time
    Vaccinator,
}

impl Medigun {
    /// The kind of the medigun whose item definition index is `item`
    #[must_use]
    pub const fn of(item: u32) -> Self {
        match item {
            35 => Self::Kritzkrieg,
            411 => Self::QuickFix,
            998 => Self::Vaccinator,
            _ => Self::MediGun,
        }
    }
}

/// A medigun's charge, from 0 to 1
#[derive(Debug, Default, Clone, Copy)]
struct Charge {
    value: f32,
    /// When the charge last fell to 0 at once, and what it was before. A death empties the
    /// medic's medigun, and that update arrives up to a few ticks before the death event.
    emptied: Option<(DemoTick, f32)>,
    /// When the medic last deployed an uber that empties the medigun, in this life
    deployed: Option<DemoTick>,
}

impl Charge {
    /// How long before a death the update emptying the medigun may arrive: about a quarter of a
    /// second at TF2's 66 ticks per second. A Valve casual match showed up to 7 ticks.
    const DEATH_EMPTIES_WITHIN: u32 = 16;

    /// How long an uber lasts (`weapon_medigun_chargerelease_rate`, 8 s), as its charge drains
    /// from full (`CWeaponMedigun::DrainCharge`)
    ///
    /// Moving it between patients drains it faster, by half as much again for each patient
    /// besides the one healed, so it can end sooner, and an Ubersaw hit adds a quarter of a charge
    /// even meanwhile (`CWeaponMedigun::AddCharge`), so it can last longer, or fill the charge
    /// again early on. A medigun deploys again only once its charge has drained and filled again,
    /// which no medic did within 8 s over the user's demos.
    const UBER_TICKS: u32 = 8 * 66;

    /// A charge as the medigun sends it
    fn update(&mut self, value: f32, tick: DemoTick) {
        if value <= 0.0 && self.value > 0.0 {
            self.emptied = Some((tick, self.value));
        }
        self.value = value;
    }

    /// A charge as the player resource sends it
    ///
    /// The resource is refreshed less often than the medigun, so a full charge it sends during an
    /// uber is from before the uber, which can arrive after the deploy event. It would undo the
    /// deploy, and a death in a pit or by a telefrag, which uber doesn't prevent, would count as
    /// a drop.
    fn update_from_resource(&mut self, value: f32, tick: DemoTick) {
        let stale = value >= 1.0
            && self
                .deployed
                .is_some_and(|deployed| ticks_between(deployed, tick) <= Self::UBER_TICKS);

        if !stale {
            self.update(value, tick);
        }
    }

    /// Empties the medigun for an uber deployed at `tick`, as only the Vaccinator's doesn't
    fn deploy(&mut self, tick: DemoTick) {
        self.clear();
        self.mark_deployed(tick);
    }

    /// Notes an uber deployed at `tick` that the medigun shows, draining its charge
    fn mark_deployed(&mut self, tick: DemoTick) {
        self.deployed = Some(tick);
    }

    /// Empties the medigun for a new life
    fn clear(&mut self) {
        *self = Self::default();
    }

    /// The charge as a death at `tick` found it, before emptying it
    fn at_death(&self, tick: DemoTick) -> f32 {
        match self.emptied {
            Some((emptied, before))
                if self.value <= 0.0
                    && ticks_between(emptied, tick) <= Self::DEATH_EMPTIES_WITHIN =>
            {
                before
            }
            _ => self.value,
        }
    }
}

/// Whether a medigun with `charge` (from 0 to 1) holds an uber, which dying drops: a full charge,
/// or a chunk of the Vaccinator's
///
/// Compared exactly, as `CTFPlayer::Event_Killed` does: the medigun sends its charge as an exact
/// float, and the player resource sends it in percent rounded down, so 100 means full. A charge of
/// 99.75% that was still building is no uber, which the game's `medic_death` confirms.
fn holds_uber(charge: f32, vaccinator: bool) -> bool {
    charge >= if vaccinator { VACCINATOR_CHUNK } else { 1.0 }
}

/// Whether the server's `player_death` event has `weapon_def_index`, which the parser reads as 0,
/// the Bat's index, when it doesn't
fn death_has_item(parser_state: &ParserState) -> bool {
    let hash = GameEventEntry::new("weapon_def_index", GameEventValueType::Long).hash;
    parser_state
        .event_definitions
        .iter()
        .find(|definition| definition.event_type == GameEventType::PlayerDeath)
        .is_some_and(|definition| definition.get_entry(hash).is_some())
}

/// An item definition index as `player_death` gives it, if it's one: the game's invalid index is
/// 65535, `INVALID_ITEM_DEF_INDEX`, and items stay below it
fn item_of(index: u32) -> Option<u32> {
    (index < u32::from(u16::MAX)).then_some(index)
}

/// `object_type` of a sapper. Sappers are buildings to the game, but destroying one doesn't count.
const OBJECT_TYPE_SAPPER: u16 = 3;

/// `m_iObjectMode` of a teleporter exit
const OBJECT_MODE_TELEPORTER_EXIT: i64 = 1;

/// Entity handles carry the entity index in their low 11 bits (`MAX_EDICT_BITS`)
fn entity_id_from_handle(handle: i64) -> EntityId {
    #[expect(clippy::cast_sign_loss, reason = "the masked index is never negative")]
    EntityId::from((handle & 0x7FF) as u32)
}

/// The 64-bit ID of a SteamID3 such as `[U:1:12345]`, or 0 for one that doesn't parse. Bots have
/// the SteamID3 `BOT`, so they all get 0.
fn steam_id_from_steam3(steam3: &str) -> u64 {
    SteamID::from_steam3(steam3).map_or(0, u64::from)
}

/// The props of an entity update, as `PacketEntity::props` yields them, but without copying them.
///
/// An entity entering the PVS also gets the props of its baseline that the update doesn't set.
/// Then only the first prop with each identifier is kept, the update's before the baseline's.
/// `PacketEntity::props` clones every prop, and for an entering entity the whole baseline, and
/// tells duplicates apart with a set using the standard (slow, DoS-resistant) hasher. That was a
/// large part of the analysis.
fn entity_props<'a>(
    entity: &'a PacketEntity,
    parser_state: &'a ParserState,
) -> impl Iterator<Item = Cow<'a, SendProp>> {
    let entering = entity.update_type == UpdateType::Enter;
    let baseline = if entering {
        entity.get_baseline_props(parser_state)
    } else {
        Cow::Borrowed(&[][..])
    };
    let mut seen = HashSet::with_capacity_and_hasher(
        if entering {
            entity.props.len() + baseline.len()
        } else {
            0
        },
        BuildHasherDefault::<PropIdentifierHasher>::default(),
    );

    // The baseline is borrowed from the parser state, unless it had to be decoded for this call
    let baseline_props = (0..baseline.len()).filter_map(move |index| match &baseline {
        Cow::Borrowed(props) => props.get(index).map(Cow::Borrowed),
        Cow::Owned(props) => props.get(index).cloned().map(Cow::Owned),
    });

    entity
        .props
        .iter()
        .map(Cow::Borrowed)
        .chain(baseline_props)
        .filter(move |prop| !entering || seen.insert(prop.identifier))
}

/// A map for the analyzer's state, which is looked up for every entity update. The standard
/// hasher resists collision attacks, which a demo file can't mount (the worst it can do is make its
/// own analysis slow), and is slow for the small integer keys used here.
type FastHashMap<K, V> = HashMap<K, V, BuildHasherDefault<WyHash>>;

/// A map keyed by `SendPropIdentifier`
type PropIdentifierMap<V> =
    HashMap<SendPropIdentifier, V, BuildHasherDefault<PropIdentifierHasher>>;

/// A hasher for `SendPropIdentifier`s, which are hashes of the prop's name already
#[derive(Default)]
struct PropIdentifierHasher(u64);

impl Hasher for PropIdentifierHasher {
    fn write(&mut self, bytes: &[u8]) {
        // Not used by `SendPropIdentifier`, which hashes as a single `u64`
        for &byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(byte);
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = value;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// A per-player array of `CTFPlayerResource` that the analyzer reads
#[derive(Debug, Clone, Copy)]
enum ResourceProp {
    UserId,
    Connected,
    Team,
    PlayerClass,
    ChargeLevel,
    Stat(ResourceStat),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, FromPrimitive)]
pub(crate) enum PlayerLifeState {
    #[default]
    Alive = 0,
    Dying = 1,
    Death = 2,
    Respawnable = 3,
}
impl TryFrom<&SendPropValue> for PlayerLifeState {
    type Error = ();

    fn try_from(value: &SendPropValue) -> Result<Self, Self::Error> {
        Self::from_i64(i64::try_from(value).or(Err(()))?).ok_or(())
    }
}

/// Something that happened in the game, for the timeline
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct HighlightEvent {
    pub tick: DemoTick,
    pub event: Highlight,
}

/// Snapshot of a player at the time a highlight occurred so highlights will display using the
/// correct team colors.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct HighlightPlayerSnapshot {
    /// The ID of the player.
    pub user_id: UserId,

    /// The name of the player at the time the highlight occurred.
    pub name: String,

    /// What team the player was on at the time.
    /// NOTE: This can sometimes be `Team::Other` (probably when an `m_iTeam` update is missing)
    pub team: Team,
}

impl Default for HighlightPlayerSnapshot {
    fn default() -> Self {
        Self {
            user_id: 0u16.into(),
            name: "<unknown>".into(),
            team: Team::Other,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub enum Highlight {
    Kill {
        killer: HighlightPlayerSnapshot,
        assister: Option<HighlightPlayerSnapshot>,
        victim: HighlightPlayerSnapshot,
        weapon: String,
        kill_icon: String,
        streak: usize,
        drop: bool,
        airshot: bool,
        /// A Dead Ringer's feign death, which the kill feed shows like any other, though nobody died
        feign: bool,
        /// The victim's class as the game numbers it (`tf_demo_parser`'s `Class`), 0 if unknown.
        /// A number, as that `Class` deserializes untagged, which postcard can't read.
        victim_class: u8,
        /// The item definition index the event gives (`weapon_def_index`): the killer's weapon of
        /// the kind `weapon_id` names, if they have one, else the one they held as the victim died
        /// (`CTFGameRules::DeathNotice`), which needn't be what killed, as for stickies, which are
        /// a kind of their own, a sentry or bleeding. `None` if the server's event doesn't have
        /// it, since 0 is the Bat, and for the invalid index.
        item: Option<u32>,
        /// The event's `weapon_id`: the kind of weapon that killed, a [`WeaponClass`], or the
        /// projectile's (pipes have one of their own), 0 where the game doesn't say. Whether it
        /// agrees with `item` tells whether that item made the kill.
        weapon_id: u16,
        /// How many times the killer had spawned, by the spawn events: the kills of one life have
        /// the same, and those made after dying (a sentry's, a rocket that landed later) that of
        /// the life that ended. The game's streak counts them from the death until the next spawn
        /// (`CTFPlayer::Event_Killed` and `ForceRespawn` reset it), so they don't add to the next
        /// life's.
        killer_life: u32,
    },
    KillStreak {
        player: HighlightPlayerSnapshot,
        streak: u16,
    },
    KillStreakEnded {
        killer: HighlightPlayerSnapshot,
        victim: HighlightPlayerSnapshot,
        streak: u16,
    },
    ChatMessage {
        sender: HighlightPlayerSnapshot,
        text: String,
    },
    Message {
        text: String,
    },
    Airshot {
        attacker: HighlightPlayerSnapshot,
        victim: HighlightPlayerSnapshot,
    },
    CrossbowAirshot {
        healer: HighlightPlayerSnapshot,
        target: HighlightPlayerSnapshot,
    },
    PointCaptured {
        point_name: String,
        capturing_team: u8,
        cappers: Vec<HighlightPlayerSnapshot>,
    },
    /// A round ended without a winner. `reason` is a `WINREASON_*`.
    RoundStalemate {
        reason: u8,
    },
    /// A round ran out of time on a server with `mp_stalemate_enable`, and goes on in sudden death
    /// until one team is dead, or its timer runs out. `reason` is a `STALEMATE_*`.
    SuddenDeath {
        reason: u8,
    },
    RoundStart {
        full_reset: bool,
    },
    RoundWin {
        winner: Team,
        // TODO: Win reason?
    },
    PlayerConnected {
        player: HighlightPlayerSnapshot,
    },
    PlayerDisconnected {
        player: HighlightPlayerSnapshot,
        reason: String,
    },
    PlayerTeamChange {
        player: HighlightPlayerSnapshot,
        team: Team,
    },
    Pause {
        pause: bool,
    },
    /// A player took another name: each change their player info shows, which the game announces
    /// in the chat (`#TF_Name_Change`), but for a server's plugin renaming them and a reconnect
    /// under another name, whose `player` has the user ID from before
    NameChange {
        player: HighlightPlayerSnapshot,
        old: String,
        new: String,
    },
    /// A medic deployed an uber, or a chunk of the Vaccinator's, which the game counts as one of
    /// its own
    ///
    /// Most servers send `player_chargedeployed` to every player and to SourceTV, so most demos,
    /// POV ones included, have every medic's. Where it's missing, as from servers that send it to
    /// nobody (the fixture's) or not to SourceTV, the ubers are those the medigun's props showed,
    /// while the medigun was in the recorder's PVS, and those the player resource's charges
    /// showed, which servers in tournament mode send for every medic.
    Uber {
        medic: HighlightPlayerSnapshot,
        /// Who the medigun was healing, if anyone and if the demo says: the player resource
        /// doesn't
        target: Option<HighlightPlayerSnapshot>,
        /// The medigun's item definition index ([`Medigun::of`] tells its kind), if the demo
        /// had sent the medigun
        medigun: Option<u32>,
    },
    // TODO:
    // Multikill?
    // Midair kills?
    // Flicks?
}

#[derive(Default, Debug, Deserialize, Serialize, PartialEq)]
pub struct GameSummary {
    /// The player who recorded the demo, in a POV demo. It's the default in a SourceTV demo, and
    /// in a POV demo whose recorder's slot no player holds.
    pub local_user_id: UserId,
    /// Whether SourceTV recorded the demo, as its server info says
    pub is_stv: bool,
    /// The server's name as it gave it, which a POV demo's header doesn't have: its server field
    /// is the address the player connected to
    pub server_name: String,
    pub highlights: Vec<HighlightEvent>,
    pub red_team_score: u32,
    pub blue_team_score: u32,
    pub interval_per_tick: f32,
    pub num_rounds: u32,
    pub players: Vec<PlayerSummary>,
    pub aliases: HashMap<UserId, UserId>,
    /// The warm-ups, by their ticks: `m_bInWaitingForPlayers`, before a match, and on tournament
    /// servers again after it. The restart that ends one sets the scoreboard to 0, and the
    /// library's counts of the highlights (`streak`, `airshots`) leave them out too.
    pub warm_ups: Vec<Range<DemoTick>>,
    /// The tick of the last message the parse handled, where the demo stops playing: the header's
    /// tick count can run past it (by 943 ticks, 14 s, over one of the user's demos), so a clip
    /// must end by this one
    pub last_tick: DemoTick,
}

impl GameSummary {
    /// Whether `tick` is in one of the warm-ups
    #[must_use]
    pub fn in_warm_up(&self, tick: DemoTick) -> bool {
        self.warm_ups.iter().any(|warm_up| warm_up.contains(&tick))
    }
}

/**
 * Generic scoreboard struct. This is used to track the current scores for a single player.
 */
#[derive(Debug, Serialize, Deserialize, PartialEq, Default, Clone)]
pub struct Scoreboard {
    pub points: u32,
    pub kills: u32,
    pub assists: u32,
    pub deaths: u32,
    pub buildings_destroyed: u32,
    pub captures: u32,
    pub defenses: u32,
    pub dominations: u32,
    pub revenges: u32,
    pub ubercharges: u32,
    pub headshots: u32,
    pub teleports: u32,
    pub healing: u32,
    pub backstabs: u32,
    pub bonus_points: u32,
    pub support: u32,
    pub damage_dealt: u32,
}

/// Store something for each of the nine classes, and the "other" class
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Classes<T>([T; 10]);

impl<T> Classes<T> {
    pub fn into_real_classes(self) -> [T; 9] {
        let [_other, real_classes @ ..] = self.0;

        real_classes
    }
}

impl<T> Index<Class> for Classes<T> {
    type Output = T;

    fn index(&self, index: Class) -> &Self::Output {
        &self.0[index as usize]
    }
}

impl<T> IndexMut<Class> for Classes<T> {
    fn index_mut(&mut self, index: Class) -> &mut Self::Output {
        &mut self.0[index as usize]
    }
}

/// Store something for each of the "real" teams, and the two other teams
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Teams<T>([T; 4]);

impl<T> Teams<T> {
    pub fn into_real_teams(self) -> [T; 2] {
        let [_other, _spectator, real_teams @ ..] = self.0;

        real_teams
    }
}

impl<T> Index<Team> for Teams<T> {
    type Output = T;

    fn index(&self, index: Team) -> &Self::Output {
        &self.0[index as usize]
    }
}

impl<T> IndexMut<Team> for Teams<T> {
    fn index_mut(&mut self, index: Team) -> &mut Self::Output {
        &mut self.0[index as usize]
    }
}

/// A player's stats at the end of a round they took part in
#[derive(Debug)]
struct RoundEnd {
    round: u32,
    /// When the round ended
    tick: u32,
    stats: StatTracker,
}

#[derive(Debug, Default)]
pub(crate) struct PlayerState {
    name: String,
    /// The names before `name`, each once
    earlier_names: Vec<String>,
    /// The names the player info gave the player that the chat hasn't announced yet, oldest
    /// first, so that a change both show is one: in POV demos the chat's line comes a few ticks
    /// after, by when the player info may show another change
    unannounced: Vec<String>,
    /// The names the chat announced that the player info hasn't shown yet, as in SourceTV demos,
    /// where the line comes first
    unshown: Vec<String>,
    steam_id: u64,
    user_id: UserId,
    entity_id: EntityId,

    /// Scoreboard stats from every source, accumulated over the demo
    stats: StatTracker,

    /// `stats` as they were at the end of each round the player took part in, in order
    round_end_stats: Vec<RoundEnd>,

    /// Whether the player is currently connected
    connected: bool,

    /// Whether the player was connected at some point during the current round
    present_this_round: bool,

    // Temporary state data
    class: Class,
    team: Team,
    life_state: PlayerLifeState,
    /// The charge of the player's medigun, for telling whether dying drops an uber (see
    /// [`holds_uber`]). It comes from the medigun while it's in the recorder's PVS, and from
    /// the player resource on servers in tournament mode, matchmaking included, which send every
    /// medic's to every client. Elsewhere, a POV demo has it as of the last time the medigun was
    /// in view, less an uber deployed since. The `medic_death` event would say for sure, but only
    /// some SourceTV demos have it, whose medigun props are exact anyway.
    medigun_charge: Charge,
    /// The player resource's last charge for the player, in percent, if it sent one. It sends
    /// one only when it changes.
    resource_charge: Option<u8>,
    /// The last uber the props of the player's medigun or the player resource showed, which the
    /// other may show again (see [`GameDetailsAnalyzer::see_uber`])
    last_seen_uber: Option<SeenUber>,
    /// An uber the player resource showed that what follows may yet disprove (see
    /// [`GameDetailsAnalyzer::resource_charge_changed`])
    pending_uber: Option<PendingUber>,
    /// When the player last died, as the death event says
    last_death_tick: Option<DemoTick>,

    player_cond: u32,
    player_cond_ex: u32,
    player_cond_ex2: u32,
    player_cond_ex3: u32,

    // The same as `player_cond`.
    // For some reason, only TF_COND_CRITBOOSTED is stored
    // in this variable (bit 11), everything else is in player_cond.
    condition_bits: u32,

    // TODO use server tick instead
    // Demo ticks continue running while the game is paused,
    // making the class play durations inaccurate
    last_spawn_tick: Option<DemoTick>,
    /// The spawn events the player had, which number their lives (see `Highlight::Kill`'s
    /// `killer_life`)
    spawns: u32,

    // Track time (ticks) spent on each class/team
    time_on_class: Classes<usize>,
    time_on_team: Teams<usize>,
}

impl PlayerState {
    pub fn has_cond(&self, cond: PlayerCondition) -> bool {
        let cond = cond as u32;
        if cond < 32 {
            // All conditions with index <32 are stored in `player_cond`,
            // except for TF_COND_CRITBOOSTED, which is stored in bit 11
            // of `condition_bits`.
            ((self.player_cond | self.condition_bits) & (1 << cond)) != 0
        } else if cond < 64 {
            (self.player_cond_ex & (1 << (cond - 32))) != 0
        } else if cond < 96 {
            (self.player_cond_ex2 & (1 << (cond - 64))) != 0
        } else if cond < 128 {
            (self.player_cond_ex3 & (1 << (cond - 96))) != 0
        } else {
            false
        }
    }

    #[expect(dead_code, reason = "debugging aid")]
    fn format_conditions(&self) -> Vec<PlayerCondition> {
        let mut conditions = Vec::new();
        for i in 0..128u32 {
            if let Some(cond) = PlayerCondition::from_u32(i)
                && self.has_cond(cond)
            {
                conditions.push(cond);
            }
        }
        conditions
    }

    /// Follows the player's `m_lifeState`, which starts a life only as a fallback
    ///
    /// Lives start with the spawn events and end with the death events or the next spawn, which
    /// reach the recorder wherever the player is. In a POV demo, the prop changes only while the
    /// player is in the recorder's PVS, possibly long after the spawn, so it doesn't restart a
    /// life that's open.
    fn handle_life_state(&mut self, life_state: PlayerLifeState, tick: DemoTick) {
        if life_state == PlayerLifeState::Alive
            && self.life_state != life_state
            && self.last_spawn_tick.is_none()
        {
            self.last_spawn_tick = Some(tick);
        }

        self.life_state = life_state;
    }

    fn handle_life_end(&mut self, teams_switched: bool, tick: DemoTick) {
        if let Some(last_spawn_tick) = self.last_spawn_tick {
            let life_duration = ticks_between(last_spawn_tick, tick) as usize;

            let team = if teams_switched {
                match self.team {
                    Team::Red => Team::Blue,
                    Team::Blue => Team::Red,
                    other => other,
                }
            } else {
                self.team
            };

            self.time_on_class[self.class] += life_duration;
            self.time_on_team[team] += life_duration;

            // Prevent this life from contributing to class playtime a
            // second time, for example by dying after a round ended
            self.last_spawn_tick = None;
        }
    }

    /// The player left, or connected again: the charge their medigun had says nothing of the
    /// next connection's, which starts at 0, and the player resource's falling to 0 as they leave
    /// isn't an uber
    fn forget_charge(&mut self) {
        self.medigun_charge = Charge::default();
        self.resource_charge = None;
        self.pending_uber = None;
    }

    /// Forgets the pending uber, which wasn't one, so that it's no other's first sight, and
    /// returns its index in the highlights
    fn disprove_pending_uber(&mut self) -> Option<usize> {
        let index = self.pending_uber.take()?.index;
        if self.last_seen_uber.is_some_and(|last| last.index == index) {
            self.last_seen_uber = None;
        }
        Some(index)
    }

    fn snapshot(&self) -> HighlightPlayerSnapshot {
        HighlightPlayerSnapshot {
            user_id: self.user_id,
            name: self.name.clone(),
            team: self.team,
        }
    }

    /// The server reset this player's stats. Rounds before that don't count any more either.
    fn reset_stats(&mut self) {
        self.stats.reset();
        self.round_end_stats.clear();
    }

    fn handle_round_end(&mut self, round: u32, tick: u32) {
        if self.present_this_round {
            self.round_end_stats.push(RoundEnd {
                round,
                tick,
                stats: self.stats.clone(),
            });
        }
        self.present_this_round = self.connected;
    }

    /// Records the server's value of `stat` as of `tick`, from an `m_ScoreData` snapshot compared
    /// [`SCORE_DATA_DELAY_TICKS`] late. A round that ended since had that value too, so its stats
    /// are corrected with it, or what the events missed (such as the payload pushed in a round's
    /// last second) would count in the round after.
    fn observe_score_data(&mut self, tick: u32, stat: EventStat, value: u32) {
        self.stats.observe_score_data(stat, value);
        for round_end in self
            .round_end_stats
            .iter_mut()
            .rev()
            .take_while(|round_end| round_end.tick >= tick)
        {
            round_end
                .stats
                .observe_score_data_after_the_end(stat, value);
        }
    }

    /// Gives the player the name their player info has, and returns the change, unless the chat
    /// announced it already
    fn take_name(&mut self, name: String) -> Option<Highlight> {
        if self.name == name {
            return None;
        }
        // As it was, as the chat's are
        let player = self.snapshot();
        let old = self.name.clone();
        self.rename(name);
        if take_pending(&mut self.unshown, &self.name) {
            return None;
        }
        add_pending(&mut self.unannounced, self.name.clone());
        Some(Highlight::NameChange {
            player,
            old,
            new: self.name.clone(),
        })
    }

    /// Gives the player a new name, keeping the one they had among the earlier ones
    fn rename(&mut self, name: String) {
        let old = std::mem::replace(&mut self.name, name);
        if !self.earlier_names.contains(&old) && self.earlier_names.len() < MAX_NAMES {
            self.earlier_names.push(old);
        }
    }

    fn into_summary(self, sources: StatSources, round_in_progress: Option<u32>) -> PlayerSummary {
        let PlayerState {
            name,
            earlier_names,
            steam_id,
            user_id,
            stats,
            round_end_stats,
            present_this_round,
            time_on_class,
            time_on_team,
            ..
        } = self;

        let scoreboard = stats.scoreboard(sources);

        // Each round's scoreboard is the difference between the totals at its end and at the end
        // of the round before. A round still in progress when the demo ended gets one as well, but
        // not the time after the last round's end, such as the humiliation after a match's win.
        let mut round_scoreboards = HashMap::new();
        let mut previous_totals = Scoreboard::default();
        for RoundEnd {
            round,
            stats: round_stats,
            ..
        } in round_end_stats
        {
            let totals = round_stats.scoreboard(sources);
            round_scoreboards.insert(round, totals.since(&previous_totals));
            previous_totals = totals;
        }
        if present_this_round && let Some(round) = round_in_progress {
            round_scoreboards.insert(round, scoreboard.since(&previous_totals));
        }

        // The last name always stays, as the one the players tab shows
        let mut names = earlier_names;
        if !names.contains(&name) {
            names.truncate(MAX_NAMES - 1);
            names.push(name.clone());
        }

        PlayerSummary {
            name,
            names,
            steam_id: steam_id.to_string(),
            user_id,
            time_on_class: time_on_class.into_real_classes(),
            time_on_team: time_on_team.into_real_teams(),
            scoreboard,
            round_scoreboards,
        }
    }
}

/// A player of the match, with what they did in it
#[derive(Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct PlayerSummary {
    /// The name they had last
    pub name: String,
    /// Every name they had, in the order they first had it, `name` among them; at most 16
    pub names: Vec<String>,
    /// The 64-bit Steam ID, as text: as a number it would lose precision in JavaScript. `"0"` for a
    /// bot, or an ID that doesn't parse.
    pub steam_id: String,
    pub user_id: UserId,

    /// Ticks played as each class, from Scout to Engineer ([`Class`] minus one)
    pub time_on_class: [usize; 9],
    /// Ticks played on RED and on BLU
    pub time_on_team: [usize; 2],

    /// The scoreboard for the entire match
    pub scoreboard: Scoreboard,

    /// Per-round scoreboards, by the round's number counted from 0
    pub round_scoreboards: HashMap<u32, Scoreboard>,
}

#[derive(Default, Debug)]
pub(crate) struct Players {
    // Indexed by user ID
    by_user_id: FastHashMap<UserId, PlayerState>,

    // The player currently occupying each entity slot. Slots are reused:
    // a player joining late often gets the slot of one who left.
    by_entity_id: FastHashMap<EntityId, UserId>,

    // Players are assigned userIDs when joining the server.
    // This ID is not reused after the player disconnects.
    // Thus, if someone leaves and reconnects, he now has two
    // user IDs throughout the game. This map keeps track of
    // these "aliases".
    // Key: old, unused user ID
    // Value: new user ID
    aliases: HashMap<UserId, UserId>,
}

impl Players {
    pub fn get(&self, user_id: UserId) -> Option<&PlayerState> {
        self.by_user_id.get(&user_id)
    }

    pub fn get_mut(&mut self, user_id: UserId) -> Option<&mut PlayerState> {
        self.by_user_id.get_mut(&user_id)
    }

    pub fn get_by_entity_id(&self, entity_id: EntityId) -> Option<&PlayerState> {
        self.by_entity_id
            .get(&entity_id)
            .and_then(|user_id| self.by_user_id.get(user_id))
    }

    pub fn get_by_entity_id_mut(&mut self, entity_id: EntityId) -> Option<&mut PlayerState> {
        self.by_entity_id
            .get(&entity_id)
            .and_then(|user_id| self.by_user_id.get_mut(user_id))
    }

    pub fn user_id_by_entity_id(&self, entity_id: EntityId) -> Option<UserId> {
        self.by_entity_id.get(&entity_id).copied()
    }

    pub fn snapshot(&self, user_id: UserId) -> Option<HighlightPlayerSnapshot> {
        self.get(user_id).map(PlayerState::snapshot)
    }

    pub fn snapshot_or_fallback(&self, user_id: UserId) -> HighlightPlayerSnapshot {
        self.snapshot(user_id).unwrap_or_default()
    }

    pub fn snapshot_by_entity_id(&self, entity_id: EntityId) -> HighlightPlayerSnapshot {
        self.get_by_entity_id(entity_id)
            .map_or_default(PlayerState::snapshot)
    }

    /// `round_in_progress` is the round still running when the demo ended, if one was
    pub fn finish(
        mut self,
        teams_switched: bool,
        tick: DemoTick,
        sources: StatSources,
        round_in_progress: Option<u32>,
    ) -> (Vec<PlayerSummary>, HashMap<UserId, UserId>) {
        self.end_lives(teams_switched, tick);

        let Self {
            by_user_id,
            aliases,
            ..
        } = self;
        let player_summaries = by_user_id
            .into_values()
            .map(|player| player.into_summary(sources, round_in_progress))
            .collect();

        (player_summaries, aliases)
    }

    /// The round `round` ended at `tick`
    pub fn handle_round_end(&mut self, round: u32, tick: u32) {
        for player in self.by_user_id.values_mut() {
            player.handle_round_end(round, tick);
        }
    }

    pub fn player_leave(&mut self, teams_switched: bool, user_id: UserId, tick: DemoTick) {
        if let Some(player) = self.get_mut(user_id) {
            player.handle_life_end(teams_switched, tick);
            player.connected = false;
            player.forget_charge();
        }
    }

    /// Ends every life in progress
    ///
    /// Every open one, not only those of the players whose `life_state` is Alive: in a POV demo,
    /// that prop is out of date for players outside the recorder's PVS.
    pub fn end_lives(&mut self, teams_switched: bool, tick: DemoTick) {
        for player in self.by_user_id.values_mut() {
            player.handle_life_end(teams_switched, tick);
        }
    }

    fn find_previous_user_id(&self, steam_id: u64) -> Option<UserId> {
        // Bot accounts all have the same steamID (0)
        if steam_id == 0 {
            return None;
        }

        self.by_user_id
            .iter()
            .find_map(|(old_user_id, player)| {
                if player.steam_id == steam_id {
                    Some(old_user_id)
                } else {
                    None
                }
            })
            .copied()
    }

    /// Adds the player of `user_info`, or updates the one they are, and returns the change of name
    /// it shows, unless the chat announced it already. The chat announces most, in the same tick
    /// in SourceTV demos and a few ticks after in POV demos, but a server's plugin may rename a
    /// player without a line, and a reconnect under another name has none.
    pub fn insert_or_update_player(&mut self, user_info: UserInfo) -> Option<Highlight> {
        // The SourceTV and replay relays occupy a player slot, but don't play
        if user_info.player_info.is_hl_tv != 0 || user_info.player_info.is_replay != 0 {
            return None;
        }

        let steam_id = steam_id_from_steam3(&user_info.player_info.steam_id);
        let name = user_info.player_info.name;
        let user_id = user_info.player_info.user_id;
        let entity_id = user_info.entity_id;

        self.by_entity_id.insert(entity_id, user_id);

        if let Some(player) = self.by_user_id.get_mut(&user_id) {
            let renamed = player.take_name(name);

            // Not sure if these can ever change during a game.
            // I put logging in here to find cases where this happens,
            // and to enable us to investigate what best to do in these cases.
            if player.entity_id != entity_id {
                trace!(
                    "{user_id:?}: entity_id changed from {:?} to {entity_id:?}",
                    player.entity_id
                );
                player.entity_id = entity_id;
            }
            if player.steam_id != steam_id {
                trace!(
                    "{user_id:?}: steamID changed from {} to {steam_id}",
                    player.steam_id
                );
                player.steam_id = steam_id;
            }
            renamed
        } else if let Some(old_user_id) = self.find_previous_user_id(steam_id) {
            let mut player = self.by_user_id.remove(&old_user_id).unwrap();
            let renamed = player.take_name(name);

            player.user_id = user_id;
            player.entity_id = entity_id;
            player.life_state = PlayerLifeState::Death;
            // A life the leaving didn't end, as neither a `player_disconnect` nor the player
            // resource said so, isn't counted on through the time they were gone
            player.last_spawn_tick = None;
            player.connected = true;
            player.present_this_round = true;
            // The server counts the new connection's stats from 0
            player.stats.start_new_session();
            player.forget_charge();

            self.by_user_id.insert(user_id, player);
            self.aliases.insert(old_user_id, user_id);

            // In case this user already has aliases, update them
            for alias_target in self.aliases.values_mut() {
                if *alias_target == old_user_id {
                    *alias_target = user_id;
                }
            }
            renamed
        } else {
            trace!("New player: {name} with {user_id:?}");

            self.by_user_id.insert(
                user_id,
                PlayerState {
                    name,
                    steam_id,
                    user_id,
                    entity_id,
                    life_state: PlayerLifeState::Death,
                    connected: true,
                    present_this_round: true,
                    ..Default::default()
                },
            );
            None
        }
    }

    /// Notes that the chat announced that the player in the slot `entity_id` took the name
    /// `name`, and returns whether that's news: the player info may have shown it first
    fn announce_name(&mut self, entity_id: EntityId, name: &str) -> bool {
        let Some(player) = self.get_by_entity_id_mut(entity_id) else {
            return true;
        };
        if take_pending(&mut player.unannounced, name) {
            return false;
        }
        add_pending(&mut player.unshown, name.to_owned());
        true
    }
}

#[derive(Default, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "unrelated facts about the demo, each set and read in its own place"
)]
pub(crate) struct GameDetailsAnalyzer {
    highlights: Vec<HighlightEvent>,
    interval_per_tick: f32,
    is_stv: bool,
    players: Players,
    /// The kind of each server class, by class ID, if the analyzer reads its entities
    entity_kinds: Vec<Option<EntityKind>>,
    mediguns: FastHashMap<EntityId, MedigunState>,
    red_team_entity_id: EntityId,
    blue_team_entity_id: EntityId,
    server_name: String,
    red_team_score: u32,
    blue_team_score: u32,
    teams_switched: bool,
    local_entity_id: EntityId,

    initial_packet_entities_parsed: bool,

    current_round: u32,

    demo_tick: DemoTick,

    /// `CTFPlayerResource` props, by identifier: which array, and the slot they belong to
    resource_props: PropIdentifierMap<(ResourceProp, EntityId)>,
    /// The user in each slot, according to `CTFPlayerResource.m_iUserID`
    resource_user_ids: FastHashMap<EntityId, UserId>,
    /// Whether each slot is occupied, according to `CTFPlayerResource.m_bConnected`
    resource_connected: FastHashMap<EntityId, bool>,
    /// Whether the server sends medics' charges in `CTFPlayerResource.m_iChargeLevel`, as servers
    /// in tournament mode do. Known once one has been above 0.
    resource_sends_charges: bool,
    /// When the game last restarted, resetting everyone's stats
    last_restart_tick: Option<u32>,
    /// Who took each team's flag from its base, if it isn't back there yet
    flag_first_carriers: HashMap<u8, EntityId>,
    /// The stat of each `m_ScoreData` prop of `CTFPlayer`, indexed like the class's flattened
    /// props. `m_RoundScoreData` has props with identical identifiers, so the index is needed.
    score_data_props: Option<Vec<Option<EventStat>>>,
    /// `m_ScoreData` values not yet compared with the event counts
    pending_score_data: VecDeque<PendingScoreData>,

    /// Events that some servers don't send to SourceTV
    seen_events: SeenEvents,
    /// The indices in `highlights` of the ubers the props of the mediguns and the player resource
    /// showed, which the events replace if the demo has them
    inferred_ubers: Vec<usize>,
    /// The indices in `highlights` of the ubers the player resource seemed to show, which turned
    /// out not to be
    disproved_ubers: Vec<usize>,
    /// Whether the server's `player_death` has `weapon_def_index`, once the event definitions
    /// have been seen
    death_has_item: Option<bool>,
    map_name: String,
    match_state: MatchState,
    /// The latest medigun of each player
    medigun_by_owner: FastHashMap<EntityId, EntityId>,
    teleporters: FastHashMap<EntityId, TeleporterState>,
}

/// The number of ticks (about a second) to wait before comparing an `m_ScoreData` snapshot with
/// the event counts. The update carrying a new server value can arrive before the event that
/// caused it, by 9 ticks for a building destroyed by a sapper; compared right away, the server
/// would seem one ahead of the events. Waiting longer only ever understates the difference,
/// which `StatTracker::observe_score_data` tolerates.
const SCORE_DATA_DELAY_TICKS: u32 = 66;

#[derive(Debug, Clone, Copy)]
struct PendingScoreData {
    tick: u32,
    user_id: UserId,
    stat: EventStat,
    value: u32,
}

#[derive(Debug, Default)]
struct MatchState {
    /// Whether the server hosts a Valve matchmaking (casual or competitive) match
    matchmaking: bool,
    round: RoundState,
    /// The warm-ups that ended
    warm_ups: Vec<Range<DemoTick>>,
    /// When the warm-up going on began, while `m_bInWaitingForPlayers` is set: the warm-up before
    /// a match, during which the round state says a round is running. Tournament servers return
    /// to it after a match (`RestartTournament`).
    warm_up_start: Option<DemoTick>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum RoundState {
    /// Before a round, or after one ended
    #[default]
    NotRunning,
    Running,
    /// Sudden death, the end of a round that ran out of time on servers with
    /// `mp_stalemate_enable`, or an arena round, which is a stalemate from start to end
    Stalemate,
}

impl MatchState {
    // gamerules_roundstate_t
    const GR_STATE_RND_RUNNING: i64 = 4;
    const GR_STATE_TEAM_WIN: i64 = 5;
    const GR_STATE_STALEMATE: i64 = 7;

    /// Follows `m_iRoundState`
    ///
    /// A round's end and sudden death follow their events instead (see `handle_round_end` and
    /// `handle_sudden_death_event`): within a tick, this update can come before the events of the
    /// kills that happened just before. A stalemate that follows no running round has no event to
    /// follow, though. An arena round goes from pre-round straight to one
    /// (`CTeamplayRoundBasedRules::State_Think_PREROUND`), and a recording that starts during
    /// sudden death starts after its event.
    fn handle_round_state(&mut self, value: i64) {
        match value {
            Self::GR_STATE_RND_RUNNING => self.round = RoundState::Running,
            Self::GR_STATE_STALEMATE if self.round == RoundState::NotRunning => {
                self.round = RoundState::Stalemate;
            }
            Self::GR_STATE_TEAM_WIN | Self::GR_STATE_STALEMATE => {}
            _ => self.round = RoundState::NotRunning,
        }
    }

    /// Follows `m_bInWaitingForPlayers`, as of `tick`
    fn handle_waiting_for_players(&mut self, waiting: bool, tick: DemoTick) {
        match (waiting, self.warm_up_start) {
            (true, None) => self.warm_up_start = Some(tick),
            (false, Some(start)) => {
                self.warm_up_start = None;
                self.warm_ups.push(start..tick);
            }
            _ => {}
        }
    }

    /// The warm-ups, of a demo whose last tick is `last`
    fn warm_ups(&self, last: DemoTick) -> Vec<Range<DemoTick>> {
        let going_on = self.warm_up_start.map(|start| start..last + 1);
        self.warm_ups.iter().cloned().chain(going_on).collect()
    }

    /// On matchmaking servers, the game only counts scoreboard stats in `GR_STATE_RND_RUNNING`
    /// (`CTFGameStats::IncrementStat`). Neither humiliation after a round win nor sudden death
    /// counts, for example.
    fn stats_paused(&self) -> bool {
        self.matchmaking && self.round != RoundState::Running
    }

    /// Whether a round is in progress, warm-ups aside
    fn round_in_progress(&self) -> bool {
        self.round != RoundState::NotRunning && self.warm_up_start.is_none()
    }
}

/// Whether the demo contains events that some servers don't send to SourceTV
#[derive(Debug, Default)]
struct SeenEvents {
    charge_deployed: bool,
    teleported: bool,
}

#[derive(Debug, Default)]
struct MedigunState {
    owner: Option<EntityId>,
    /// The item definition index
    item: Option<u32>,
    /// Who the medigun is healing, if anyone: the entity of an invalid handle is no player
    healing_target: Option<EntityId>,
    charge: Option<f32>,
    charge_released: bool,
}

impl MedigunState {
    fn is_vaccinator(&self) -> bool {
        self.item.map(Medigun::of) == Some(Medigun::Vaccinator)
    }

    /// Whether the medigun is known to be another than the Vaccinator, which an unknown item
    /// isn't
    fn is_known_other_than_vaccinator(&self) -> bool {
        self.item
            .is_some_and(|item| Medigun::of(item) != Medigun::Vaccinator)
    }
}

/// An uber that the props of a medic's medigun or the player resource showed, as a highlight
#[derive(Debug, Clone, Copy)]
struct SeenUber {
    tick: DemoTick,
    /// Its index in the highlights
    index: usize,
    from_resource: bool,
    /// Whether the other already showed this Vaccinator's chunk too
    merged: bool,
}

/// What showed an uber, where the demo has no `player_chargedeployed`
#[derive(Debug, Clone, Copy)]
enum SeenBy {
    /// The props of this medigun
    Medigun(EntityId),
    /// The player resource's charges, dropping so, to `charge` percent
    Resource { drop: ChargeDrop, charge: u8 },
}

/// How a medic's charge in the player resource shows an uber deployed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChargeDrop {
    /// A full charge starting to drain, as every medigun's does but the Vaccinator's
    Drain,
    /// A quarter of a charge gone at once: a Vaccinator's chunk
    Chunk,
}

/// An uber the player resource showed, which isn't one if what follows says so
#[derive(Debug, Clone, Copy)]
struct PendingUber {
    tick: DemoTick,
    /// Its index in the highlights
    index: usize,
    drop: ChargeDrop,
    /// The charge it dropped to, in percent
    charge: u8,
}

/// How the player resource's charge for a medic going from `previous` to `current` percent shows
/// an uber deployed, if it does
///
/// A drain starts at 100, or at 99 for an uber deployed as soon as it's full, before the resource
/// was refreshed. The charge drops otherwise to 0 as the medic dies or spawns (changing class, or
/// a new round), and to what a Vita-Saw keeps (see [`vita_saw_keeps`]) as they die with one; a
/// Pomson hit takes up to 10%. So a small drop from a full charge is only a drain if the next
/// change doesn't undo it, and a chunk isn't one if a death comes with it and it dropped to what a
/// Vita-Saw keeps, or a death or a spawn and it dropped to 0
/// ([`GameDetailsAnalyzer::resource_charge_changed`]).
///
/// A drop to 0 is a chunk only from at most one: a Vaccinator's last, deployed as soon as it
/// filled (and from 23 to 25% each time over the user's demos, as its medic spams the key). From
/// more, it's a reset, as a chunk leaves the rest.
fn resource_shows_uber(previous: u8, current: u8) -> Option<ChargeDrop> {
    let drop = previous.checked_sub(current).filter(|&drop| drop > 0)?;
    if current == 0 {
        return (drop >= VACCINATOR_CHUNK_DROP_PERCENT && previous <= VACCINATOR_CHUNK_PERCENT)
            .then_some(ChargeDrop::Chunk);
    }
    if previous >= 99 && drains(previous, current) {
        Some(ChargeDrop::Drain)
    } else if drop >= VACCINATOR_CHUNK_DROP_PERCENT {
        Some(ChargeDrop::Chunk)
    } else {
        None
    }
}

/// Whether the player resource's charge going from `previous` to `current` percent drains it, as
/// an uber does
fn drains(previous: u8, current: u8) -> bool {
    previous
        .checked_sub(current)
        .is_some_and(|drop| (1..=DRAIN_STEP_PERCENT).contains(&drop))
}

/// Whether `charge`, in percent as the player resource sends it, may be what a Vita-Saw keeps of a
/// greater charge as its medic dies: 15% for each organ it took, up to 4
/// (`CWeaponMedigun::SetChargeLevelToPreserve`, `ubercharge_preserved_on_spawn_max`), within a
/// point either way, as the resource sends the charge times 100 cut to an integer
fn vita_saw_keeps(charge: u8) -> bool {
    const ORGAN_PERCENT: u8 = 15;
    (1..=4).any(|organs| (organs * ORGAN_PERCENT).abs_diff(charge) <= 1)
}

/// Where a counted stat comes from
#[derive(Debug, Clone, Copy)]
enum CountSource {
    Events,
    /// Inferred from entity props
    Props,
}

/// The entity classes the analyzer reads. Every update of every entity goes through `handle_entity`,
/// so the class names are matched once per demo, when the data tables arrive.
#[derive(Debug, Clone, Copy)]
enum EntityKind {
    Player,
    PlayerResource,
    Team,
    Medigun,
    Teleporter,
    GameRules,
}

impl EntityKind {
    fn from_class_name(name: &str) -> Option<Self> {
        Some(match name {
            "CTFPlayer" => Self::Player,
            "CTFPlayerResource" => Self::PlayerResource,
            "CTFTeam" => Self::Team,
            "CWeaponMedigun" => Self::Medigun,
            "CObjectTeleporter" => Self::Teleporter,
            "CTFGameRulesProxy" => Self::GameRules,
            _ => return None,
        })
    }
}

#[derive(Debug, Default)]
struct TeleporterState {
    builder: Option<EntityId>,
    is_exit: bool,
    times_used: Option<u32>,
}

impl MessageHandler for GameDetailsAnalyzer {
    type Output = GameSummary;

    fn does_handle(message_type: MessageType) -> bool {
        matches!(
            message_type,
            MessageType::PacketEntities
                | MessageType::GameEvent
                | MessageType::SetPause
                | MessageType::ServerInfo
                | MessageType::UserMessage
        )
    }

    fn handle_message(&mut self, message: &Message, tick: DemoTick, parser_state: &ParserState) {
        self.demo_tick = tick;
        self.apply_pending_score_data(Some(tick));
        match message {
            Message::PacketEntities(message) => {
                self.initial_packet_entities_parsed = true;
                for entity in &message.entities {
                    self.handle_entity(entity, parser_state);
                }
                // Entities the server deleted while they were out of the recorder's PVS, as a
                // medigun replaced at a resupply cabinet out of view, come only as these
                for &entity_id in &message.removed_entities {
                    self.forget_medigun(entity_id);
                }
            }
            Message::GameEvent(GameEventMessage { event, .. }) => {
                // Sigh...
                // On some demos, there are garbage game events that occur
                // before the first PacketEntities message.
                // These have incorrect demo ticks, probably carried over from previous rounds,
                // and bogus content: On one of the demos I tested, there were a bunch of
                // player spawn events with class=Other. We just ignore every game event that
                // came before the initial PacketEntities message.
                if self.initial_packet_entities_parsed {
                    if self.death_has_item.is_none() {
                        self.death_has_item = Some(death_has_item(parser_state));
                    }
                    self.handle_game_event(event);
                }
            }
            Message::UserMessage(message) => {
                self.handle_usermessage(message);
            }
            Message::SetPause(message) => {
                self.add_highlight(Highlight::Pause {
                    pause: message.pause,
                });
            }
            Message::ServerInfo(message) => {
                self.local_entity_id = EntityId::from(u32::from(message.player_slot) + 1);
                self.interval_per_tick = message.interval_per_tick;
                self.is_stv = message.stv;
                self.server_name.clone_from(&message.server_name);
            }
            _ => {}
        }
    }

    fn handle_string_entry(
        &mut self,
        table: &str,
        index: usize,
        entry: &StringTableEntry,
        _parser_state: &ParserState,
    ) {
        if table == "userinfo" {
            self.parse_user_info(
                index,
                entry.text.as_ref().map(AsRef::as_ref),
                entry.extra_data.as_ref().map(|data| data.data.clone()),
            );
        }
    }

    fn handle_data_tables(
        &mut self,
        parse_tables: &[ParseSendTable],
        server_classes: &[ServerClass],
        _parser_state: &ParserState,
    ) {
        self.entity_kinds = server_classes
            .iter()
            .map(|class| EntityKind::from_class_name(class.name.as_str()))
            .collect();

        // Each per-player array of CTFPlayerResource is a table named after the array,
        // with one prop per slot, named after the slot number.
        for table in parse_tables {
            let field = match table.name.as_str() {
                "m_iUserID" => ResourceProp::UserId,
                "m_bConnected" => ResourceProp::Connected,
                "m_iTeam" => ResourceProp::Team,
                "m_iPlayerClass" => ResourceProp::PlayerClass,
                "m_iChargeLevel" => ResourceProp::ChargeLevel,
                name => match ResourceStat::from_array_name(name) {
                    Some(stat) => ResourceProp::Stat(stat),
                    None => continue,
                },
            };
            for prop in &table.props {
                if let Ok(slot) = prop.name.as_str().parse::<u32>() {
                    self.resource_props
                        .insert(prop.identifier(), (field, EntityId::from(slot)));
                }
            }
        }
    }

    fn handle_header(&mut self, header: &Header) {
        // Overridden by the ServerInfo message, which states it explicitly
        self.is_stv = super::is_stv_header(header);
        self.map_name.clone_from(&header.map);
    }

    fn into_output(mut self, _state: &ParserState) -> Self::Output {
        self.apply_pending_score_data(None);

        let Self {
            mut highlights,
            inferred_ubers,
            mut disproved_ubers,
            interval_per_tick,
            players,
            red_team_score,
            blue_team_score,
            local_entity_id,
            current_round,
            demo_tick,
            is_stv,
            seen_events,
            map_name,
            match_state,
            server_name,
            ..
        } = self;

        // SourceTV's slot holds no player
        let local_user_id = if is_stv {
            UserId::default()
        } else {
            players
                .get_by_entity_id(local_entity_id)
                .map_or_default(|player| player.user_id)
        };

        // Only infer from entity props for SourceTV demos without these events: in POV demos, the
        // props of entities outside the PVS are not sent. So a POV demo from a server that sends
        // its players no `player_chargedeployed` (the fixture's medics deployed 30 ubers without
        // one) counts ubers by `m_ScoreData` alone, though most servers send it: every POV demo of
        // the user's with an uber has it, but two from one host's servers.
        let sources = StatSources {
            infer_ubercharges: is_stv && !seen_events.charge_deployed,
            infer_teleports: is_stv && !seen_events.teleported,
            // Payload and payload race
            infer_escort_captures: map_name.starts_with("pl_") || map_name.starts_with("plr_"),
        };

        // The events have every uber, the props and the resource only some
        let removed = if seen_events.charge_deployed {
            inferred_ubers
        } else {
            disproved_ubers.sort_unstable();
            disproved_ubers
        };
        if !removed.is_empty() {
            let mut index = 0;
            highlights.retain(|_| {
                let keep = removed.binary_search(&index).is_err();
                index += 1;
                keep
            });
        }

        // Counted as a round of its own, with the stats since the last round ended
        let round_in_progress = match_state.round_in_progress().then_some(current_round);

        let (players, aliases) =
            players.finish(self.teams_switched, demo_tick, sources, round_in_progress);

        Self::Output {
            local_user_id,
            is_stv,
            server_name,
            highlights,
            red_team_score,
            blue_team_score,
            interval_per_tick,
            players,
            num_rounds: current_round + u32::from(round_in_progress.is_some()),
            aliases,
            warm_ups: match_state.warm_ups(demo_tick),
            last_tick: demo_tick,
        }
    }
}

impl GameDetailsAnalyzer {
    fn add_highlight(&mut self, event: Highlight) {
        let tick = self.demo_tick;
        self.highlights.push(HighlightEvent { tick, event });
    }

    pub fn handle_entity(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        let Some(&Some(kind)) = self.entity_kinds.get(usize::from(entity.server_class)) else {
            return;
        };
        match kind {
            EntityKind::Player => self.handle_player_entity(entity, parser_state),
            EntityKind::PlayerResource => self.handle_player_resource(entity, parser_state),
            EntityKind::Team => self.handle_team(entity, parser_state),
            EntityKind::Medigun if entity.update_type == UpdateType::Delete => {
                self.forget_medigun(entity.entity_index);
            }
            EntityKind::Medigun => self.handle_medigun(entity, parser_state),
            EntityKind::Teleporter => self.handle_teleporter(entity, parser_state),
            EntityKind::GameRules => self.handle_game_rules(entity, parser_state),
        }
    }

    pub fn handle_game_event(&mut self, event: &GameEvent) {
        match event {
            GameEvent::PlayerDeath(event) => {
                self.handle_player_death_event(event);
            }
            GameEvent::PlayerHurt(event) => {
                self.handle_player_hurt_event(event);
            }
            GameEvent::PlayerTeam(event) => {
                // Player changed teams (game assigned on join, manually changed, or autobalanced)
                self.handle_player_team_event(event);
            }
            GameEvent::PlayerSpawn(event) => {
                self.handle_player_spawn_event(event);
            }
            GameEvent::TeamPlayRoundStalemate(event) => {
                self.handle_sudden_death_event(event);
            }
            GameEvent::TeamPlayRoundStart(event) => {
                self.handle_round_start_event(event);
            }
            GameEvent::TeamPlayRoundWin(event) => {
                self.handle_round_win_event(event);
                self.handle_round_end();
            }
            GameEvent::PlayerConnectClient(event) => {
                self.handle_player_connect_event(event);
            }
            GameEvent::PlayerDisconnect(event) => {
                self.handle_player_disconnect_event(event);
            }
            GameEvent::TeamPlayPointCaptured(event) => {
                self.handle_point_captured_event(event);
            }
            GameEvent::TeamPlayFlagEvent(event) => {
                self.handle_flag_event(event);
            }
            GameEvent::TeamPlayCaptureBlocked(event) => {
                self.count_stat_by_entity_id(
                    EntityId::from(u32::from(event.blocker)),
                    EventStat::Defenses,
                );
            }
            GameEvent::ObjectDestroyed(event) => {
                self.handle_object_destroyed_event(event);
            }
            GameEvent::PlayerChargeDeployed(event) => {
                self.handle_charge_deployed_event(event);
            }
            GameEvent::PlayerTeleported(event) => {
                self.seen_events.teleported = true;
                // The game doesn't count the builder's own teleports
                if event.builder_id != event.user_id {
                    self.count_stat(UserId::from(event.builder_id), EventStat::Teleports);
                }
            }
            GameEvent::CrossbowHeal(event) => {
                self.handle_crossbow_heal_event(event);
            }
            _ => {}
        }
    }

    /// Where to count a player's stats, or `None` while the game doesn't count any.
    /// All event-counted and inferred stats go through here.
    fn counts(&mut self, user_id: UserId, source: CountSource) -> Option<&mut Counts> {
        if self.match_state.stats_paused() {
            return None;
        }
        let stats = &mut self.players.get_mut(user_id)?.stats;
        Some(match source {
            CountSource::Events => &mut stats.events,
            CountSource::Props => &mut stats.inferred,
        })
    }

    fn count_stat(&mut self, user_id: UserId, stat: EventStat) {
        if let Some(counts) = self.counts(user_id, CountSource::Events) {
            counts.count(stat);
        }
    }

    fn count_stat_by_entity_id(&mut self, entity_id: EntityId, stat: EventStat) {
        if let Some(user_id) = self.players.user_id_by_entity_id(entity_id) {
            self.count_stat(user_id, stat);
        }
    }

    fn handle_flag_event(&mut self, event: &TeamPlayFlagEventEvent) {
        // TF_FLAGEVENT_* in tf_shareddefs.h
        const PICKUP: u16 = 1;
        const CAPTURE: u16 = 2;
        const DEFEND: u16 = 3;
        const RETURNED: u16 = 5;

        // `team` is the flag's team, `player` an entity ID
        let player_id = EntityId::from(u32::from(event.player));
        match event.event_type {
            PICKUP if event.home != 0 => {
                self.flag_first_carriers.insert(event.team, player_id);
            }
            CAPTURE => {
                self.count_stat_by_entity_id(player_id, EventStat::Captures);
                // Whoever took the flag from its base gets a capture as well
                if let Some(first_carrier) = self.flag_first_carriers.remove(&event.team)
                    && first_carrier != player_id
                {
                    self.count_stat_by_entity_id(first_carrier, EventStat::Captures);
                }
            }
            DEFEND => self.count_stat_by_entity_id(player_id, EventStat::Defenses),
            RETURNED => {
                self.flag_first_carriers.remove(&event.team);
            }
            _ => {}
        }
    }

    fn handle_object_destroyed_event(&mut self, event: &ObjectDestroyedEvent) {
        if event.object_type == OBJECT_TYPE_SAPPER {
            return;
        }
        let owner_id = UserId::from(event.user_id);
        let attacker_id = UserId::from(event.attacker);

        if attacker_id != owner_id {
            self.count_stat(attacker_id, EventStat::BuildingsDestroyed);
        }
        // The assister is either the owner of a sapper on the building, who gets a kill assist,
        // or the medic healing the attacker, who doesn't (CBaseObject::Killed). Sappers are a
        // spy's, and the healer must be a medic.
        let assister_id = UserId::from(event.assister);
        if event.assister != u16::MAX
            && assister_id != owner_id
            && self
                .players
                .get(assister_id)
                .is_some_and(|assister| assister.class == Class::Spy)
        {
            self.count_stat(assister_id, EventStat::Assists);
        }
    }

    fn handle_charge_deployed_event(&mut self, event: &PlayerChargeDeployedEvent) {
        self.seen_events.charge_deployed = true;

        let user_id = UserId::from(event.user_id);
        let uses_vaccinator = self.uses_vaccinator(user_id);

        if let Some(counts) = self.counts(user_id, CountSource::Events) {
            if uses_vaccinator {
                counts.count_vaccinator_chunk();
            } else {
                counts.count(EventStat::Ubercharges);
            }
        }

        // An uber uses up the whole charge, even where no medigun or player resource shows it
        // going. A Vaccinator's uses a chunk, which they show where they're sent. Subtracting it
        // here as well could count it twice, since an update can come before this event.
        if !uses_vaccinator && let Some(medic) = self.players.get_mut(user_id) {
            medic.medigun_charge.deploy(self.demo_tick);
        }

        let target = (event.target_id != 0)
            .then(|| self.players.snapshot(UserId::from(event.target_id)))
            .flatten();
        self.add_highlight(Highlight::Uber {
            medic: self.players.snapshot_or_fallback(user_id),
            target,
            medigun: self.medigun_of(user_id).and_then(|medigun| medigun.item),
        });
    }

    /// The player's latest medigun, as last seen
    fn medigun_of(&self, user_id: UserId) -> Option<&MedigunState> {
        let player = self.players.get(user_id)?;
        self.medigun_by_owner
            .get(&player.entity_id)
            .and_then(|medigun_id| self.mediguns.get(medigun_id))
            .filter(|medigun| medigun.owner == Some(player.entity_id))
    }

    /// Whether the player's medigun, as last seen, is a Vaccinator
    fn uses_vaccinator(&self, user_id: UserId) -> bool {
        self.medigun_of(user_id)
            .is_some_and(MedigunState::is_vaccinator)
    }

    /// Adds the uber that `seen_by` shows `medic_id` deployed, unless the demo has the events,
    /// which tell every uber, or it's one already added; one the player resource showed is
    /// pending until what follows proves it or not
    ///
    /// The medigun shows an uber at once, but only while it's in the recorder's PVS, and the
    /// player resource a moment later, wherever the medic is, so both can show the same. Another
    /// uber within an uber's 8 s is the same one (see [`Charge::UBER_TICKS`]): an Ubersaw hit
    /// early on can fill the charge again, which the resource then shows draining from full a
    /// second time (three times over the user's demos), and no medigun deployed again so soon.
    /// The Vaccinator's chunks can follow one another at once, though: a chunk one shows soon
    /// after the other showed one is that one. The medigun names the target, which the resource
    /// doesn't, so it's added to an uber the resource showed first, and confirms it.
    fn see_uber(&mut self, medic_id: UserId, seen_by: SeenBy) {
        if self.seen_events.charge_deployed {
            return;
        }

        let tick = self.demo_tick;
        let (item, target, vaccinator) = match seen_by {
            SeenBy::Medigun(medigun_id) => {
                let medigun = self.mediguns.get(&medigun_id);
                let target = medigun
                    .and_then(|medigun| medigun.healing_target)
                    .and_then(|entity_id| self.players.get_by_entity_id(entity_id))
                    .map(PlayerState::snapshot);
                (
                    medigun.and_then(|medigun| medigun.item),
                    target,
                    medigun.is_some_and(MedigunState::is_vaccinator),
                )
            }
            // The resource's drop tells the kind, and the medigun last seen may be another. It
            // may be out of the PVS too, its target long out of date.
            SeenBy::Resource { drop, .. } => {
                let chunk = drop == ChargeDrop::Chunk;
                let item = self
                    .medigun_of(medic_id)
                    .filter(|medigun| medigun.is_vaccinator() == chunk)
                    .and_then(|medigun| medigun.item);
                (item, None, chunk)
            }
        };
        let from_resource = matches!(seen_by, SeenBy::Resource { .. });
        let Some(medic) = self.players.get_mut(medic_id) else {
            return;
        };

        let same = medic.last_seen_uber.as_mut().filter(|last| {
            let since = ticks_between(last.tick, tick);
            if vaccinator {
                let within = if from_resource {
                    RESOURCE_LAG_TICKS
                } else {
                    SAME_PACKET_TICKS
                };
                !last.merged && last.from_resource != from_resource && since <= within
            } else {
                since <= Charge::UBER_TICKS
            }
        });
        if let Some(same) = same {
            same.merged = vaccinator;
            let index = same.index;
            if !from_resource
                && medic
                    .pending_uber
                    .is_some_and(|pending| pending.index == index)
            {
                medic.pending_uber = None;
            }
            if let Some(target) = target
                && let Some(HighlightEvent {
                    event: Highlight::Uber { target: seen, .. },
                    ..
                }) = self.highlights.get_mut(index)
                && seen.is_none()
            {
                *seen = Some(target);
            }
            return;
        }

        let index = self.highlights.len();
        medic.last_seen_uber = Some(SeenUber {
            tick,
            index,
            from_resource,
            merged: false,
        });
        if let SeenBy::Resource { drop, charge } = seen_by {
            medic.pending_uber = Some(PendingUber {
                tick,
                index,
                drop,
                charge,
            });
        }
        let medic = medic.snapshot();
        self.add_highlight(Highlight::Uber {
            medic,
            target,
            medigun: item,
        });
        self.inferred_ubers.push(index);
    }

    /// Follows the player resource's charge for `medic_id` going from `previous` to `current`
    /// percent: the uber it shows, if it does (see [`resource_shows_uber`]), and whether it
    /// disproves the one it seemed to show before
    ///
    /// A drain is an uber once the next change drains further, or empties the medigun as the
    /// medic dies or changes class, but for what a Vita-Saw keeps: a medic dying as they deploy
    /// is common, a Pomson's hit from afar that small just before rare. A chunk isn't one if the
    /// medic died with it, within as long as the update emptying a medigun may come before or
    /// after the death event, and it dropped to what a Vita-Saw keeps, nor if they died or spawned
    /// with it and it dropped to 0. Nor is it one if the medic's medigun is known to be another
    /// than the Vaccinator: over the user's demos, none of the chunks the events confirmed was,
    /// and every drop by a chunk such a medigun showed was false (to 1 or 2%, from 30 to 72).
    fn resource_charge_changed(&mut self, medic_id: UserId, previous: u8, current: u8) {
        let tick = self.demo_tick;
        let other_medigun = self
            .medigun_of(medic_id)
            .is_some_and(MedigunState::is_known_other_than_vaccinator);
        let Some(medic) = self.players.get_mut(medic_id) else {
            return;
        };

        if let Some(pending) = medic.pending_uber {
            let cut_off = current == 0 || vita_saw_keeps(current);
            match pending.drop {
                ChargeDrop::Drain if !drains(previous, current) && !cut_off => {
                    self.disproved_ubers.extend(medic.disprove_pending_uber());
                }
                // Proved
                ChargeDrop::Drain => medic.pending_uber = None,
                ChargeDrop::Chunk
                    if ticks_between(pending.tick, tick) > Charge::DEATH_EMPTIES_WITHIN =>
                {
                    medic.pending_uber = None;
                }
                // A death may still come with it
                ChargeDrop::Chunk => {}
            }
        }

        let Some(drop) = resource_shows_uber(previous, current) else {
            return;
        };
        let just = |at: Option<DemoTick>| {
            at.is_some_and(|at| ticks_between(at, tick) <= Charge::DEATH_EMPTIES_WITHIN)
        };
        let just_died = just(medic.last_death_tick);
        let reset = match drop {
            ChargeDrop::Chunk if current == 0 => just_died || just(medic.last_spawn_tick),
            ChargeDrop::Chunk => just_died && vita_saw_keeps(current),
            ChargeDrop::Drain => false,
        };
        if reset || (drop == ChargeDrop::Chunk && other_medigun) {
            return;
        }
        self.see_uber(
            medic_id,
            SeenBy::Resource {
                drop,
                charge: current,
            },
        );
    }

    fn handle_usermessage(&mut self, message: &UserMessage) {
        match message {
            // The game's own line, "* {old} changed name to {new}", from the old name and the new,
            // which SourceTV demos have just before the player info shows the change, and POV
            // demos a few ticks after
            UserMessage::SayText2(message) if message.kind == ChatMessageKind::NameChange => {
                let new = message.plain_text();
                if self.players.announce_name(message.client, &new) {
                    self.add_highlight(Highlight::NameChange {
                        player: self.players.snapshot_by_entity_id(message.client),
                        old: message.from.as_ref().map_or_default(ToString::to_string),
                        new,
                    });
                }
            }
            UserMessage::SayText2(message) => {
                self.add_highlight(Highlight::ChatMessage {
                    sender: self.players.snapshot_by_entity_id(message.client),
                    text: message.plain_text(),
                });
            }
            UserMessage::Text(message) if message.location == HudTextLocation::PrintTalk => {
                self.add_highlight(Highlight::Message {
                    text: message.plain_text(),
                });
            }
            _ => {}
        }
    }

    pub fn handle_player_resource(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        let tick = self.demo_tick;
        // The first update of the demo holds every value, including those equal to the baseline
        let is_first_update =
            entity.update_type == UpdateType::Enter && self.resource_connected.is_empty();
        let props: Vec<_> = entity_props(entity, parser_state)
            .filter_map(|prop| {
                let (field, slot) = self.resource_props.get(&prop.identifier).copied()?;
                let value = i64::try_from(&prop.value).unwrap_or_default();
                Some((field, slot, value))
            })
            .collect();

        // The slots the resource showed connected, and now doesn't: their player left
        let mut left = Vec::new();
        // Apply user ID changes first, so the other values in this update
        // are attributed to the slot's new occupant.
        for &(field, slot, value) in &props {
            match field {
                ResourceProp::UserId => {
                    if let Ok(user_id @ 1..) = u16::try_from(value) {
                        self.resource_user_ids.insert(slot, UserId::from(user_id));
                    }
                }
                ResourceProp::Connected => {
                    let was_connected = self.resource_connected.insert(slot, value != 0);
                    if value == 0 && was_connected == Some(true) {
                        left.push(slot);
                    }
                }
                _ => {}
            }
        }

        self.detect_restart(&props);

        // The medics whose charge changed, from what to what
        let mut charge_changes = Vec::new();
        for (field, slot, value) in props {
            // A slot keeps the values of the player who left it until someone else takes it, but
            // for the charge, which falls to 0 (that isn't a Vaccinator's chunk deployed)
            if matches!(field, ResourceProp::Stat(_) | ResourceProp::ChargeLevel)
                && self.resource_connected.get(&slot) == Some(&false)
            {
                continue;
            }

            let Some(player) = self
                .resource_user_id(slot)
                .and_then(|user_id| self.players.get_mut(user_id))
            else {
                continue;
            };

            match field {
                // Where the demo has no `player_disconnect` for the player: the life they were in
                // ends as they leave, rather than at the round's end, or at their next spawn
                // after a reconnect, which would count the time they were gone, and they take
                // part in no round after. Only once the resource has shown them connected: a slot
                // it never sent a user ID for goes by the player info's occupant
                // (`resource_user_id`), who may still be connecting, as in the first update.
                ResourceProp::Connected if left.contains(&slot) => {
                    player.handle_life_end(self.teams_switched, tick);
                    player.connected = false;
                    player.forget_charge();
                }
                ResourceProp::UserId | ResourceProp::Connected => {}
                // In percent. Only servers in tournament mode send it, matchmaking included
                // (`CTFPlayerResource::UpdatePlayerData`), and 0 everywhere else. So it's taken
                // once some medic's has been above 0: a full update of a server that doesn't send
                // it would set everyone's to 0.
                ResourceProp::ChargeLevel => {
                    let percent = u8::try_from(value).unwrap_or_default();
                    let charge = f32::from(percent) / 100.0;
                    self.resource_sends_charges |= charge > 0.0;
                    if self.resource_sends_charges {
                        player.medigun_charge.update_from_resource(charge, tick);
                        if let Some(previous) = player.resource_charge.replace(percent)
                            && percent != previous
                        {
                            charge_changes.push((player.user_id, previous, percent));
                        }
                    }
                }
                ResourceProp::Team => {
                    if player.team == Team::Other {
                        if player.last_spawn_tick.is_none() {
                            player.last_spawn_tick = Some(tick);
                        }
                        player.team = Team::new(value);
                    }
                }
                // We only use the player resource to determine the player class
                // initially, right after the start of the demo (when player.class == Class::Other).
                // After that, we only consider player spawn events.
                ResourceProp::PlayerClass => {
                    if player.class == Class::Other {
                        // Not quite accurate, but it's the best we can do.
                        // This player was already alive when we started recording the demo.
                        if player.last_spawn_tick.is_none() {
                            player.last_spawn_tick = Some(tick);
                        }
                        player.class = Class::new(value);
                    }
                }
                ResourceProp::Stat(stat) => {
                    if is_first_update {
                        player.stats.observe_first_update(stat, value);
                    }
                    player.stats.observe_resource(stat, value, u32::from(tick));
                }
            }
        }

        for (user_id, previous, percent) in charge_changes {
            self.resource_charge_changed(user_id, previous, percent);
        }
    }

    /// The user in a slot, as far as `CTFPlayerResource` is concerned
    fn resource_user_id(&self, slot: EntityId) -> Option<UserId> {
        self.resource_user_ids
            .get(&slot)
            .copied()
            .or_else(|| self.players.user_id_by_entity_id(slot))
    }

    /// Find a restart of the game in an update of `CTFPlayerResource`, and discard what the
    /// players had before it, as the game does.
    ///
    /// A restart (e.g. when waiting for players ends) sets the kills, deaths and points of every
    /// connected player to 0 at once. One player's totals can also drop to 0 by themselves (a
    /// kill credited on a teammate takes a frag away), so it takes two players at once, or one
    /// shortly after another restart was seen.
    fn detect_restart(&mut self, props: &[(ResourceProp, EntityId, i64)]) {
        const TOTALS: [ResourceStat; 3] = [
            ResourceStat::Kills,
            ResourceStat::Deaths,
            ResourceStat::Points,
        ];
        /// About a second, in case the update of a restart is split across packets
        const RESTART_WINDOW_TICKS: u32 = 66;

        let mut updated_totals: FastHashMap<EntityId, [Option<i64>; 3]> = FastHashMap::default();
        for &(field, slot, value) in props {
            if let ResourceProp::Stat(stat) = field
                && let Some(index) = TOTALS.iter().position(|total| *total == stat)
            {
                updated_totals.entry(slot).or_default()[index] = Some(value);
            }
        }
        // Most updates don't touch the totals (about 97%), and then nobody's can have dropped
        if updated_totals.is_empty() {
            return;
        }

        // The connected players whose totals are 0 after this update,
        // and how many of them had any before
        let mut zeroed = Vec::new();
        let mut players_reset = 0;
        for (&slot, &connected) in &self.resource_connected {
            let Some(player) = self
                .resource_user_id(slot)
                .and_then(|user_id| self.players.get(user_id))
            else {
                continue;
            };
            if !connected || !player.connected {
                continue;
            }
            let before = TOTALS.map(|stat| i64::from(player.stats.resource_value(stat)));
            let updated = updated_totals.get(&slot).copied().unwrap_or_default();
            let all_zero = updated
                .iter()
                .zip(before)
                .all(|(updated, before)| updated.unwrap_or(before) == 0);

            if all_zero {
                zeroed.push(player.user_id);
                if before.iter().any(|value| *value > 0) {
                    players_reset += 1;
                }
            }
        }

        let now = u32::from(self.demo_tick);
        let restarted_recently = self
            .last_restart_tick
            .is_some_and(|tick| now.saturating_sub(tick) <= RESTART_WINDOW_TICKS);
        if players_reset >= 2 || (players_reset == 1 && restarted_recently) {
            self.last_restart_tick = Some(now);

            // Also those without kills, deaths or points: they may have healed, or assisted
            for user_id in zeroed {
                if let Some(player) = self.players.get_mut(user_id) {
                    trace!("stats of {} were reset", player.name);
                    player.reset_stats();
                }
                // Snapshots taken before the reset no longer apply
                self.pending_score_data
                    .retain(|snapshot| snapshot.user_id != user_id);
            }
        }
    }

    pub fn handle_player_entity(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        const LIFE_STATE_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_BasePlayer", "m_lifeState");

        // Player conditions
        const PLAYER_COND_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFPlayerShared", "m_nPlayerCond");
        const PLAYER_COND_EX_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFPlayerShared", "m_nPlayerCondEx");
        const PLAYER_COND_EX2_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFPlayerShared", "m_nPlayerCondEx2");
        const PLAYER_COND_EX3_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFPlayerShared", "m_nPlayerCondEx3");
        const PLAYER_CONDITION_BITS_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFPlayerConditionListExclusive", "_condition_bits");

        self.handle_score_data(entity, parser_state);

        // No player: a SourceTV or replay relay's slot, which `Players` leaves out, or a slot
        // whose user info hasn't arrived. Not logged, as this runs for every update of the entity.
        let Some(player) = self.players.get_by_entity_id_mut(entity.entity_index) else {
            return;
        };

        for prop in entity_props(entity, parser_state) {
            #[expect(
                clippy::cast_sign_loss,
                clippy::cast_possible_truncation,
                reason = "the condition props are 32-bit bit fields, widened to i64 by the parser"
            )]
            match prop.identifier {
                LIFE_STATE_PROP => {
                    let life_state = PlayerLifeState::try_from(&prop.value).unwrap_or_default();

                    player.handle_life_state(life_state, self.demo_tick);
                }
                PLAYER_COND_PROP => {
                    player.player_cond = i64::try_from(&prop.value).unwrap_or_default() as u32;
                }
                PLAYER_COND_EX_PROP => {
                    player.player_cond_ex = i64::try_from(&prop.value).unwrap_or_default() as u32;
                }
                PLAYER_COND_EX2_PROP => {
                    player.player_cond_ex2 = i64::try_from(&prop.value).unwrap_or_default() as u32;
                }
                PLAYER_COND_EX3_PROP => {
                    player.player_cond_ex3 = i64::try_from(&prop.value).unwrap_or_default() as u32;
                }
                PLAYER_CONDITION_BITS_PROP => {
                    player.condition_bits = i64::try_from(&prop.value).unwrap_or_default() as u32;
                }
                _ => {}
            }
        }
    }

    /// Record the `m_ScoreData` values in an update of a `CTFPlayer` entity.
    ///
    /// Reads the props of the update itself: `PacketEntity::props` merges in baseline props by
    /// identifier, which would mix up `m_ScoreData` and `m_RoundScoreData`.
    fn handle_score_data(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        // Rare in SourceTV demos, but sometimes there, and then just as exact
        let score_data_props = self
            .score_data_props
            .get_or_insert_with(|| Self::find_score_data_props(entity.server_class, parser_state));

        for prop in &entity.props {
            let Some(&Some(stat)) = usize::try_from(prop.index)
                .ok()
                .and_then(|index| score_data_props.get(index))
            else {
                continue;
            };
            let Some(user_id) = self.players.user_id_by_entity_id(entity.entity_index) else {
                return;
            };
            let value = i64::try_from(&prop.value).unwrap_or_default();
            self.pending_score_data.push_back(PendingScoreData {
                tick: u32::from(self.demo_tick),
                user_id,
                stat,
                value: u32::try_from(value).unwrap_or_default(),
            });
        }
    }

    /// Compare the `m_ScoreData` snapshots that are old enough with the event counts.
    /// Pass `None` to compare all of them.
    fn apply_pending_score_data(&mut self, now: Option<DemoTick>) {
        while let Some(snapshot) = self.pending_score_data.front() {
            if now.is_some_and(|now| {
                snapshot.tick.saturating_add(SCORE_DATA_DELAY_TICKS) > u32::from(now)
            }) {
                break;
            }
            let PendingScoreData {
                tick,
                user_id,
                stat,
                value,
            } = *snapshot;
            self.pending_score_data.pop_front();

            if let Some(player) = self.players.get_mut(user_id) {
                player.observe_score_data(tick, stat, value);
            }
        }
    }

    /// Find the `m_ScoreData` props among the flattened props of the `CTFPlayer` class.
    ///
    /// `m_ScoreData` (match totals) and `m_RoundScoreData` (current round) are both
    /// `DT_TFPlayerScoringDataExclusive` tables, so their props share identifiers. `m_ScoreData` is
    /// declared first, so it holds the first occurrence of each prop. If a future layout broke
    /// that, the round values would be read instead, which are never larger: the correction they
    /// feed into would only get weaker.
    fn find_score_data_props(
        class_id: ClassId,
        parser_state: &ParserState,
    ) -> Vec<Option<EventStat>> {
        let Some(send_table) = parser_state.send_tables.get(usize::from(class_id)) else {
            return Vec::new();
        };
        let mut found = Vec::new();

        send_table
            .flattened_props
            .iter()
            .map(|definition| {
                let (_, stat) = SCORE_DATA_PROPS
                    .iter()
                    .find(|(identifier, _)| *identifier == definition.identifier)?;
                if found.contains(stat) {
                    return None;
                }
                found.push(*stat);
                Some(*stat)
            })
            .collect()
    }

    fn handle_medigun(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        const CHARGE_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFWeaponMedigunDataNonLocal", "m_flChargeLevel");
        const LOCAL_CHARGE_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_LocalTFWeaponMedigunData", "m_flChargeLevel");
        const OWNER_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_BaseCombatWeapon", "m_hOwner");
        const CHARGE_RELEASE_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_WeaponMedigun", "m_bChargeRelease");
        const ITEM_DEFINITION_INDEX_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_ScriptCreatedItem", "m_iItemDefinitionIndex");
        const HEALING_TARGET_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_WeaponMedigun", "m_hHealingTarget");

        let medigun_id = entity.entity_index;
        let props: Vec<_> = entity_props(entity, parser_state).collect();

        let medigun = self.mediguns.entry(medigun_id).or_default();
        if entity.update_type == UpdateType::Enter {
            // Possibly a new medigun reusing the entity ID of another
            *medigun = MedigunState::default();
        }

        // Owner and item first: a medigun picked up from a dead medic arrives as a new entity,
        // whose charge must be credited to its new owner.
        for prop in &props {
            match prop.identifier {
                OWNER_PROP => {
                    let owner_id =
                        entity_id_from_handle(i64::try_from(&prop.value).unwrap_or_default());
                    medigun.owner = Some(owner_id);
                    self.medigun_by_owner.insert(owner_id, medigun_id);
                }
                ITEM_DEFINITION_INDEX_PROP => {
                    medigun.item = i64::try_from(&prop.value)
                        .ok()
                        .and_then(|item| u32::try_from(item).ok())
                        .and_then(item_of);
                }
                HEALING_TARGET_PROP => {
                    medigun.healing_target = Some(entity_id_from_handle(
                        i64::try_from(&prop.value).unwrap_or_default(),
                    ));
                }
                _ => {}
            }
        }
        // A medic's previous medigun can linger with a charge of its own,
        // so only the latest one decides the medic's charge.
        let mut owner = medigun.owner.and_then(|owner_id| {
            let is_current = self.medigun_by_owner.get(&owner_id) == Some(&medigun_id);
            let owner = self.players.get_by_entity_id_mut(owner_id)?;
            Some((owner, is_current))
        });
        let mut deploys = 0;
        let mut vaccinator_chunks = 0;

        for prop in props {
            match prop.identifier {
                CHARGE_PROP | LOCAL_CHARGE_PROP => {
                    let charge = f32::try_from(&prop.value).unwrap_or_default();
                    let previous_charge = medigun.charge.replace(charge);
                    let Some((owner, true)) = owner.as_mut() else {
                        continue;
                    };
                    owner.medigun_charge.update(charge, self.demo_tick);

                    // The Vaccinator sets m_bChargeRelease and clears it again within the same
                    // frame, so its deploys only show as its charge dropping by a chunk (25%) at
                    // once. Other mediguns drain theirs over seconds.
                    // The charge is also lost when the medic dies or respawns.
                    let dropped_a_chunk = previous_charge.is_some_and(|previous| {
                        previous - charge >= f32::from(VACCINATOR_CHUNK_DROP_PERCENT) / 100.0
                    });
                    let in_use = owner.life_state == PlayerLifeState::Alive
                        && owner.last_spawn_tick != Some(self.demo_tick);
                    if medigun.is_vaccinator() && dropped_a_chunk && in_use {
                        vaccinator_chunks += 1;
                    }
                }
                CHARGE_RELEASE_PROP => {
                    let released = bool::try_from(&prop.value).unwrap_or_default();
                    let was_released = std::mem::replace(&mut medigun.charge_released, released);

                    if released && !was_released {
                        // Only count deploys, not mediguns entering the PVS mid-charge
                        if entity.update_type != UpdateType::Enter {
                            deploys += 1;
                        }
                        // For servers that don't send `player_chargedeployed`, which marks it
                        // otherwise (see `Charge::update_from_resource`)
                        if !medigun.is_vaccinator()
                            && let Some((owner, true)) = owner.as_mut()
                        {
                            owner.medigun_charge.mark_deployed(self.demo_tick);
                        }
                    }
                }
                _ => {}
            }
        }

        let vaccinator = medigun.is_vaccinator();
        if let Some(owner_user_id) = owner.map(|(owner, _)| owner.user_id) {
            self.medigun_deployed(
                owner_user_id,
                medigun_id,
                vaccinator,
                deploys,
                vaccinator_chunks,
            );
        }
    }

    /// Counts the ubers that a medic's medigun showed in one update: a Vaccinator's chunks, as its
    /// release may show too but not always, or another medigun's releases
    fn medigun_deployed(
        &mut self,
        medic_id: UserId,
        medigun_id: EntityId,
        vaccinator: bool,
        releases: u32,
        chunks: u32,
    ) {
        if let Some(counts) = self.counts(medic_id, CountSource::Props) {
            if vaccinator {
                for _ in 0..chunks {
                    counts.count_vaccinator_chunk();
                }
            } else {
                counts.add(EventStat::Ubercharges, releases);
            }
        }
        let ubers = if vaccinator { chunks } else { releases };
        for _ in 0..ubers {
            self.see_uber(medic_id, SeenBy::Medigun(medigun_id));
        }
    }

    /// Forgets a medigun the server deleted, so that its owner's next isn't taken for it
    fn forget_medigun(&mut self, medigun_id: EntityId) {
        if let Some(medigun) = self.mediguns.remove(&medigun_id)
            && let Some(owner_id) = medigun.owner
            && self.medigun_by_owner.get(&owner_id) == Some(&medigun_id)
        {
            self.medigun_by_owner.remove(&owner_id);
        }
    }

    fn handle_teleporter(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        const BUILDER_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_BaseObject", "m_hBuilder");
        const OBJECT_MODE_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_BaseObject", "m_iObjectMode");
        const TIMES_USED_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_ObjectTeleporter", "m_iTimesUsed");

        let teleporter = self.teleporters.entry(entity.entity_index).or_default();
        if entity.update_type == UpdateType::Enter {
            // Possibly a new building reusing the entity ID of a destroyed one
            *teleporter = TeleporterState::default();
        }

        let mut new_uses: u32 = 0;
        for prop in entity_props(entity, parser_state) {
            let value = i64::try_from(&prop.value).unwrap_or_default();
            match prop.identifier {
                BUILDER_PROP => teleporter.builder = Some(entity_id_from_handle(value)),
                OBJECT_MODE_PROP => teleporter.is_exit = value == OBJECT_MODE_TELEPORTER_EXIT,
                TIMES_USED_PROP => {
                    let times_used = u32::try_from(value).unwrap_or_default();
                    if let Some(previous) = teleporter.times_used {
                        new_uses = new_uses.saturating_add(times_used.saturating_sub(previous));
                    }
                    teleporter.times_used = Some(times_used);
                }
                _ => {}
            }
        }

        // Both ends of a teleporter count each use, so only count exits.
        if new_uses == 0 || !teleporter.is_exit {
            return;
        }
        let Some(builder) = teleporter
            .builder
            .and_then(|builder_id| self.players.get_by_entity_id(builder_id))
        else {
            return;
        };
        // The game doesn't count the builder's own teleports. The teleported player has
        // TF_COND_SELECTED_TO_TELEPORT from stepping on the entrance until after the exit
        // counted the use.
        if builder.has_cond(PlayerCondition::TF_COND_SELECTED_TO_TELEPORT) {
            return;
        }
        let builder_id = builder.user_id;
        if let Some(counts) = self.counts(builder_id, CountSource::Props) {
            counts.add(EventStat::Teleports, new_uses);
        }
    }

    fn handle_team(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        const TEAM_NUM_PROP: SendPropIdentifier = SendPropIdentifier::new("DT_Team", "m_iTeamNum");
        const TEAM_SCORE_PROP: SendPropIdentifier = SendPropIdentifier::new("DT_Team", "m_iScore");

        for prop in entity_props(entity, parser_state) {
            let value = i64::try_from(&prop.value).unwrap_or_default();
            match prop.identifier {
                TEAM_NUM_PROP => match Team::new(value) {
                    Team::Red => self.red_team_entity_id = entity.entity_index,
                    Team::Blue => self.blue_team_entity_id = entity.entity_index,
                    _ => {}
                },
                TEAM_SCORE_PROP => {
                    let score = u32::try_from(value).unwrap_or_default();
                    if entity.entity_index == self.red_team_entity_id {
                        self.red_team_score = score;
                    } else if entity.entity_index == self.blue_team_entity_id {
                        self.blue_team_score = score;
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_game_rules(&mut self, entity: &PacketEntity, parser_state: &ParserState) {
        const TEAMS_SWITCHED_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFGameRules", "m_bTeamsSwitched");

        const MATCH_GROUP_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TFGameRules", "m_nMatchGroupType");
        const ROUND_STATE_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TeamplayRoundBasedRules", "m_iRoundState");
        const WAITING_FOR_PLAYERS_PROP: SendPropIdentifier =
            SendPropIdentifier::new("DT_TeamplayRoundBasedRules", "m_bInWaitingForPlayers");
        for prop in entity_props(entity, parser_state) {
            let value = i64::try_from(&prop.value).unwrap_or_default();
            match prop.identifier {
                TEAMS_SWITCHED_PROP => self.teams_switched = value != 0,
                // ETFMatchGroup: ladder (2-4), casual (5-7) and event (8) matches are the ones for
                // which CTFGameRules::IsCompetitiveMode() holds. -1 means no matchmaking.
                MATCH_GROUP_PROP => self.match_state.matchmaking = (2..=8).contains(&value),
                ROUND_STATE_PROP => self.match_state.handle_round_state(value),
                WAITING_FOR_PLAYERS_PROP => self
                    .match_state
                    .handle_waiting_for_players(value != 0, self.demo_tick),
                _ => {}
            }
        }
    }

    fn parse_user_info(&mut self, index: usize, text: Option<&str>, data: Option<Stream>) {
        let Ok(index) = index.try_into() else {
            warn!("Index out of bounds in parse_user_info");
            return;
        };
        if let Ok(Some(user_info)) = UserInfo::parse_from_string_table(index, text, data) {
            self.update_player(user_info);
        }
    }

    fn update_player(&mut self, user_info: UserInfo) {
        if let Some(renamed) = self.players.insert_or_update_player(user_info) {
            self.add_highlight(renamed);
        }
    }

    fn handle_player_team_event(&mut self, event: &PlayerTeamEvent) {
        let Ok(team) = Team::try_from(event.team) else {
            return;
        };
        let user_id = UserId::from(event.user_id);
        let name = event.name.as_ref().to_string();

        // After a player disconnects, a game event is triggered
        // changing them to team Other.
        if team == Team::Other {
            return;
        }

        self.add_highlight(Highlight::PlayerTeamChange {
            player: HighlightPlayerSnapshot {
                user_id,
                name,
                team,
            },
            team,
        });
    }

    fn handle_player_hurt_event(&mut self, event: &PlayerHurtEvent) {
        let victim_id = UserId::from(event.user_id);
        let attacker_id = UserId::from(event.attacker);

        let Some(victim) = self.players.get(victim_id) else {
            trace!("Unknown victim with id {victim_id:?}");
            return;
        };

        let weapon = WeaponClass::from_u16(event.weapon_id).unwrap_or_default();

        // In POV demos, only record airshots performed by the local player.
        if (self.is_stv || self.players
                .get_by_entity_id(self.local_entity_id).map(|player|&player.user_id) == Some(&attacker_id)) &&
            // Victim is currently blastjumping
            victim.has_cond(PlayerCondition::TF_COND_BLASTJUMPING) &&
            victim_id != attacker_id &&
            // Only count hits with certain weapons
            matches!(
                weapon,
                WeaponClass::TF_WEAPON_ROCKETLAUNCHER |
                    WeaponClass::TF_WEAPON_ROCKETLAUNCHER_DIRECTHIT |
                    WeaponClass::TF_WEAPON_PARTICLE_CANNON | // Cow mangler
                    WeaponClass::TF_WEAPON_GRENADELAUNCHER |
                    WeaponClass::TF_WEAPON_CANNON | // Loose cannon
                    WeaponClass::TF_WEAPON_CROSSBOW
            )
        {
            self.add_highlight(Highlight::Airshot {
                attacker: self.players.snapshot_or_fallback(attacker_id),
                victim: self.players.snapshot_or_fallback(victim_id),
            });
        }
    }

    // TODO: refactor to remove the following line
    #[expect(
        clippy::too_many_lines,
        reason = "builds the kill feed entry, with a kill icon for every kind of custom kill"
    )]
    fn handle_player_death_event(&mut self, event: &PlayerDeathEvent) {
        let killer_id = UserId::from(event.attacker);
        let maybe_assister_id = if event.assister == u16::MAX {
            None
        } else {
            Some(UserId::from(event.assister))
        };
        let victim_id = UserId::from(event.user_id);
        // Nobody died in a feign death. Its victim isn't even the spy when they were disguised as
        // a teammate: `CTFGameRules::DeathNotice` names that teammate instead.
        let feign = is_feign_death(event);

        self.count_death_stats(event, killer_id, maybe_assister_id, victim_id);

        let uses_vaccinator = self.uses_vaccinator(victim_id);
        let victim_class = self
            .players
            .get(victim_id)
            .map_or(0, |victim| victim.class as u8);
        let (drop, airshot) = match self.players.get_mut(victim_id) {
            Some(victim) if !feign => {
                let flags = (
                    victim.class == Class::Medic
                        && holds_uber(
                            victim.medigun_charge.at_death(self.demo_tick),
                            uses_vaccinator,
                        ),
                    victim.has_cond(PlayerCondition::TF_COND_BLASTJUMPING),
                );
                victim.handle_life_end(self.teams_switched, self.demo_tick);
                victim.last_death_tick = Some(self.demo_tick);
                // The resource can show the charge emptied a little before the death, or dropping
                // to what a Vita-Saw keeps of it
                if victim.pending_uber.is_some_and(|pending| {
                    pending.drop == ChargeDrop::Chunk
                        && (pending.charge == 0 || vita_saw_keeps(pending.charge))
                        && ticks_between(pending.tick, self.demo_tick)
                            <= Charge::DEATH_EMPTIES_WITHIN
                }) {
                    self.disproved_ubers.extend(victim.disprove_pending_uber());
                }
                flags
            }
            _ => (false, false),
        };

        let mut kill_icon = event.weapon.as_ref();
        let mut killer_name_override: Option<String> = None;

        // Substitute the kill icon according to the kill flags, if necessary.
        if let Some(custom_kill) = CustomDamage::from_u16(event.custom_kill) {
            match custom_kill {
                CustomDamage::TF_DMG_CUSTOM_BACKSTAB => {
                    if kill_icon == "sharp_dresser" {
                        kill_icon = "sharp_dresser_backstab";
                    } else {
                        kill_icon = "backstab";
                    }
                }
                CustomDamage::TF_DMG_CUSTOM_HEADSHOT
                | CustomDamage::TF_DMG_CUSTOM_HEADSHOT_DECAPITATION => {
                    if kill_icon == "ambassador" {
                        kill_icon = "ambassador_headshot";
                    } else if kill_icon == "huntsman" {
                        kill_icon = "huntsman_headshot";
                    } else if event.player_penetrate_count > 0 {
                        kill_icon = "headshot_player_penetration";
                    } else {
                        kill_icon = "headshot";
                    }
                }
                CustomDamage::TF_DMG_CUSTOM_BURNING if killer_id == victim_id => {
                    kill_icon = "firedeath";
                }
                CustomDamage::TF_DMG_CUSTOM_BURNING_ARROW => {
                    kill_icon = "huntsman_burning";
                }
                CustomDamage::TF_DMG_CUSTOM_FLYINGBURN => {
                    kill_icon = "huntsman_flyingburn";
                }
                CustomDamage::TF_DMG_CUSTOM_PUMPKIN_BOMB => {
                    kill_icon = "pumpkindeath";
                }
                // This value is only given to custom_kill if
                // 1) The player uses a killbind to suicide or
                // 2) The player kills himself, with another
                //    player being awarded the kill because of
                //    recent damage.
                CustomDamage::TF_DMG_CUSTOM_SUICIDE => {
                    if killer_id == victim_id {
                        kill_icon = "#suicide";
                    } else {
                        kill_icon = "#assisted_suicide";
                    }
                }
                CustomDamage::TF_DMG_CUSTOM_EYEBALL_ROCKET => {
                    if killer_id == 0 {
                        killer_name_override = Some("MONOCULUS!".into());
                    }
                }
                CustomDamage::TF_DMG_CUSTOM_MERASMUS_ZAP
                | CustomDamage::TF_DMG_CUSTOM_MERASMUS_GRENADE
                | CustomDamage::TF_DMG_CUSTOM_MERASMUS_DECAPITATION
                    if killer_id == 0 =>
                {
                    killer_name_override = Some("MERASMUS!".into());
                }
                CustomDamage::TF_DMG_CUSTOM_SPELL_SKELETON if killer_id == 0 => {
                    killer_name_override = Some("SKELETON".into());
                }
                CustomDamage::TF_DMG_CUSTOM_KART => {
                    kill_icon = "bumper_kart";
                }
                CustomDamage::TF_DMG_CUSTOM_GIANT_HAMMER => {
                    kill_icon = "necro_smasher";
                }
                _ => {}
            }
        }

        // Special cases of suicides
        if killer_id == 0 || killer_id == victim_id {
            if (event.damage_bits & DamageFlag::DMG_FALL.bitmask()) != 0 {
                kill_icon = "#fall";
            }
            // Don't ask.
            if (event.damage_bits & DamageFlag::DMG_NERVEGAS.bitmask()) != 0 {
                kill_icon = "saw_kill";
            }
            if (event.damage_bits & DamageFlag::DMG_VEHICLE.bitmask()) != 0 {
                kill_icon = "vehicle";
            }
        }

        self.add_highlight(Highlight::Kill {
            killer: {
                let mut snapshot = self.players.snapshot_or_fallback(killer_id);
                if let Some(name_override) = killer_name_override {
                    snapshot.name = name_override;
                }

                snapshot
            },
            assister: maybe_assister_id
                .map(|assister_id| self.players.snapshot_or_fallback(assister_id)),
            victim: self.players.snapshot_or_fallback(victim_id),
            weapon: event.weapon.to_string(),
            kill_icon: kill_icon.to_string(),
            streak: event.kill_streak_total as usize,
            drop,
            airshot,
            feign,
            victim_class,
            item: if self.death_has_item == Some(true) {
                item_of(event.weapon_def_index)
            } else {
                None
            },
            weapon_id: event.weapon_id,
            killer_life: self
                .players
                .get(killer_id)
                .map_or(0, |killer| killer.spawns),
        });

        // Feign deaths included: the server adds them to the killer's and the assisting medic's
        // streaks as well (`IncrementStreak` in `CTFGameRules::DeathNotice`), and everyone's kill
        // feed announces them
        if event.kill_streak_total > 0 && event.kill_streak_total.is_multiple_of(5) {
            self.add_highlight(Highlight::KillStreak {
                player: self.players.snapshot_or_fallback(killer_id),
                streak: event.kill_streak_total,
            });
        }

        // Note: kill_streak_assist is only incremented when a medic gets an assist while their
        // medigun is active (which isn't always when their heal target gets a kill!)
        if event.kill_streak_assist > 0
            && event.kill_streak_assist.is_multiple_of(5)
            && let Some(assister_id) = maybe_assister_id
            && let Some(player) = self.players.snapshot(assister_id)
        {
            self.add_highlight(Highlight::KillStreak {
                player,
                streak: event.kill_streak_assist,
            });
        }

        // The kill feed says so for a feign death too, but only a real death resets a streak
        // (`CTFPlayer::Event_Killed`)
        if !feign && event.kill_streak_victim >= 10 {
            self.add_highlight(Highlight::KillStreakEnded {
                killer: self.players.snapshot_or_fallback(killer_id),
                victim: self.players.snapshot_or_fallback(victim_id),
                streak: event.kill_streak_victim,
            });
        }
    }

    /// Count the scoreboard stats of a kill. Kills and deaths themselves come from the player
    /// resource, which also covers the time before recording started, and from the events, which
    /// have the last second before a player left or the recording ended (see `scoreboard`'s
    /// module docs).
    fn count_death_stats(
        &mut self,
        event: &PlayerDeathEvent,
        killer_id: UserId,
        assister_id: Option<UserId>,
        victim_id: UserId,
    ) {
        if is_feign_death(event) {
            return;
        }

        // Kills and deaths as the game counts them, which the player resource still counts while
        // the scoreboard doesn't
        let paused = self.match_state.stats_paused();
        let tick = u32::from(self.demo_tick);
        let victim_team = self.players.get(victim_id).map(|victim| victim.team);
        if killer_id != victim_id
            && let Some(killer) = self.players.get_mut(killer_id)
        {
            let of_teammate =
                matches!(killer.team, Team::Red | Team::Blue) && victim_team == Some(killer.team);
            killer.stats.count_own_kill(of_teammate, tick);
            if paused {
                killer.stats.count_uncounted(ResourceStat::Kills);
            }
        }
        if let Some(victim) = self.players.get_mut(victim_id) {
            victim.stats.count_own_death(tick);
            if paused {
                victim.stats.count_uncounted(ResourceStat::Deaths);
            }
        }
        if paused {
            return;
        }

        if killer_id != victim_id {
            match CustomDamage::from_u16(event.custom_kill) {
                Some(
                    CustomDamage::TF_DMG_CUSTOM_HEADSHOT
                    | CustomDamage::TF_DMG_CUSTOM_HEADSHOT_DECAPITATION,
                ) => self.count_stat(killer_id, EventStat::Headshots),
                Some(CustomDamage::TF_DMG_CUSTOM_BACKSTAB) => {
                    self.count_stat(killer_id, EventStat::Backstabs);
                }
                _ => {}
            }
            if event.death_flags & DEATH_FLAG_DOMINATION != 0 {
                self.count_stat(killer_id, EventStat::Dominations);
            }
            if event.death_flags & DEATH_FLAG_REVENGE != 0 {
                self.count_stat(killer_id, EventStat::Revenges);
            }
        }

        if let Some(assister_id) = assister_id.filter(|assister_id| *assister_id != victim_id) {
            self.count_stat(assister_id, EventStat::Assists);
            if event.death_flags & DEATH_FLAG_ASSISTER_DOMINATION != 0 {
                self.count_stat(assister_id, EventStat::Dominations);
            }
            if event.death_flags & DEATH_FLAG_ASSISTER_REVENGE != 0 {
                self.count_stat(assister_id, EventStat::Revenges);
            }
        }
    }

    fn handle_crossbow_heal_event(&mut self, event: &CrossbowHealEvent) {
        // This event seems to only be present in STV demos.
        // Also, the UserIds in the event use u8s instead of u16s,
        // which will cause attribution errors.

        // TODO: reconsider if we need this at all.

        let target_id = UserId::from(u16::from(event.target));
        let healer_id = UserId::from(u16::from(event.healer));

        if let Some(target_player) = self.players.get(target_id)
            && target_player.has_cond(PlayerCondition::TF_COND_BLASTJUMPING)
        {
            self.add_highlight(Highlight::CrossbowAirshot {
                healer: self.players.snapshot_or_fallback(healer_id),
                target: self.players.snapshot_or_fallback(target_id),
            });
        }
    }

    fn handle_player_spawn_event(&mut self, event: &PlayerSpawnEvent) {
        if let Some(player) = self.players.get_mut(UserId::from(event.user_id)) {
            // A spawn ends the life before it, if no death did: a change of class or loadout in a
            // respawn room respawns the player without one (`CTFPlayer::ForceRespawn`). Over the
            // user's 975 demos, 126,416 lives ended so, 433 hours that went uncounted before.
            player.handle_life_end(self.teams_switched, self.demo_tick);
            player.class = Class::new(event.class);
            player.team = Team::new(event.team);
            player.last_spawn_tick = Some(self.demo_tick);
            player.spawns = player.spawns.saturating_add(1);
            // A new life starts without an ubercharge (the Vitasaw keeps at most 20% of one), even
            // where the medigun isn't in view to say so
            player.medigun_charge.clear();
            // A spawn empties the charge too, which the resource can show a little before it
            if player.pending_uber.is_some_and(|pending| {
                pending.drop == ChargeDrop::Chunk
                    && pending.charge == 0
                    && ticks_between(pending.tick, self.demo_tick) <= Charge::DEATH_EMPTIES_WITHIN
            }) {
                self.disproved_ubers.extend(player.disprove_pending_uber());
            }
            player.stats.handle_spawn();
        } else {
            trace!("Unknown player with user id {} spawned", event.user_id);
        }
    }

    /// `teamplay_round_stalemate` starts sudden death (`CTeamplayRoundBasedRules::SetStalemate`).
    /// The round goes on, and ends with `teamplay_round_win`. On servers without sudden death, a
    /// round that runs out of time only gets the latter, without a winner.
    fn handle_sudden_death_event(&mut self, event: &TeamPlayRoundStalemateEvent) {
        self.match_state.round = RoundState::Stalemate;
        self.add_highlight(Highlight::SuddenDeath {
            reason: event.reason,
        });
    }

    fn handle_round_start_event(&mut self, event: &TeamPlayRoundStartEvent) {
        self.add_highlight(Highlight::RoundStart {
            full_reset: event.full_reset,
        });
    }

    fn handle_round_win_event(&mut self, event: &TeamPlayRoundWinEvent) {
        let team = Team::try_from(event.team).unwrap_or_default();

        // A round that ran out of time on a server without sudden death: see
        // `handle_sudden_death_event`
        if matches!(team, Team::Red | Team::Blue) {
            self.add_highlight(Highlight::RoundWin { winner: team });
        } else {
            self.add_highlight(Highlight::RoundStalemate {
                reason: event.win_reason,
            });
        }
    }

    fn handle_round_end(&mut self) {
        self.match_state.round = RoundState::NotRunning;
        self.players
            .handle_round_end(self.current_round, u32::from(self.demo_tick));
        self.current_round += 1;
        self.players.end_lives(self.teams_switched, self.demo_tick);
    }

    fn handle_point_captured_event(&mut self, event: &TeamPlayPointCapturedEvent) {
        // No more than 8 players are recorded in the `cappers`
        // field of the teamplay_point_captured event.
        let mut cappers = Vec::with_capacity(8);

        for capper_entity_id in event.cappers.as_bytes() {
            let capper_entity_id = EntityId::from(*capper_entity_id as usize);
            self.count_stat_by_entity_id(capper_entity_id, EventStat::Captures);
            if let Some(capper) = self.players.get_by_entity_id(capper_entity_id) {
                cappers.push(capper.snapshot());
            }
        }

        self.add_highlight(Highlight::PointCaptured {
            point_name: event.cp_name.to_string(),
            capturing_team: event.team,
            cappers,
        });
    }

    fn handle_player_connect_event(&mut self, event: &PlayerConnectClientEvent) {
        self.add_highlight(Highlight::PlayerConnected {
            player: HighlightPlayerSnapshot {
                user_id: event.user_id.into(),
                name: event.name.as_ref().into(),
                team: Team::Other,
            },
        });
    }

    fn handle_player_disconnect_event(&mut self, event: &PlayerDisconnectEvent) {
        let user_id = UserId::from(event.user_id);

        self.add_highlight(Highlight::PlayerDisconnected {
            player: self.players.snapshot_or_fallback(user_id),
            reason: event.reason.to_string(),
        });

        self.players
            .player_leave(self.teams_switched, user_id, self.demo_tick);
    }
}

/// The demo analyzed by `test_parser` and `test_postcard`.
/// Set `DEMO_PATH` to analyze a different demo, e.g.
/// `DEMO_PATH=/path/to/demo.dem cargo test test_parser -- --nocapture`
#[cfg(test)]
fn test_demo_path() -> String {
    std::env::var("DEMO_PATH").unwrap_or_else(|_| crate::tests::TEST_DEMO.into())
}

#[cfg(test)]
fn parse_demo(path: &str) -> (Header, GameSummary) {
    let file = std::fs::read(path).expect("Failed to read file");
    let demo = tf_demo_parser::Demo::new(&file);
    let parser = tf_demo_parser::DemoParser::new_with_analyser(
        demo.get_stream(),
        GameDetailsAnalyzer::default(),
    );
    parser.parse().expect("Parsing failed")
}

#[test]
fn test_parser() {
    let (header, state) = parse_demo(&test_demo_path());
    println!("HEADER: {header:#?}\nSTATE: {state:#?}");
}

#[test]
fn test_names_are_kept_once_each() {
    let mut player = PlayerState {
        name: "a".into(),
        ..PlayerState::default()
    };
    for name in ["b", "a", "c", "b"] {
        player.rename(name.into());
    }
    assert_eq!(player.name, "b");
    assert_eq!(player.earlier_names, ["a", "b", "c"]);

    for i in 0..100 {
        player.rename(i.to_string());
    }
    assert_eq!(player.earlier_names.len(), MAX_NAMES);
    // The one they have last is kept among them
    let summary = player.into_summary(StatSources::default(), None);
    assert_eq!(summary.names.len(), MAX_NAMES);
    assert_eq!(summary.names.last(), Some(&"99".to_owned()));
}

#[test]
fn test_postcard() {
    let (_header, state) = parse_demo(&test_demo_path());

    let bytes = postcard::to_stdvec(&state).unwrap();
    let decoded: GameSummary = postcard::from_bytes(&bytes).unwrap();

    assert_eq!(decoded, state);
}

/// Two players of the fixture demo reconnect, and its server then sets their kills and deaths as
/// they join a team (to 521 and 265 kills, and -1 deaths): every player's kills and deaths are the
/// kill feed's since the match started, as its server's own would have been
#[test]
fn test_kills_and_deaths_of_players_who_reconnected() {
    let (_header, summary) = parse_demo(crate::tests::TEST_DEMO);
    let match_start = summary
        .highlights
        .iter()
        .find(|highlight| matches!(highlight.event, Highlight::RoundStart { .. }))
        .map(|highlight| highlight.tick)
        .unwrap();
    let player_of = |user_id: UserId| summary.aliases.get(&user_id).copied().unwrap_or(user_id);

    let mut feed: HashMap<UserId, (u32, u32)> = HashMap::new();
    for highlight in summary
        .highlights
        .iter()
        .filter(|highlight| highlight.tick >= match_start)
    {
        if let Highlight::Kill {
            killer,
            victim,
            feign: false,
            ..
        } = &highlight.event
        {
            let (killer, victim) = (player_of(killer.user_id), player_of(victim.user_id));
            if killer != victim {
                feed.entry(killer).or_default().0 += 1;
            }
            feed.entry(victim).or_default().1 += 1;
        }
    }
    let scoreboards: HashMap<&str, (u32, u32)> = summary
        .players
        .iter()
        .map(|player| {
            let scoreboard = &player.scoreboard;
            (player.name.as_str(), (scoreboard.kills, scoreboard.deaths))
        })
        .collect();
    for player in &summary.players {
        assert_eq!(
            scoreboards[player.name.as_str()],
            feed.get(&player.user_id).copied().unwrap_or_default(),
            "{}",
            player.name
        );
    }
    assert_eq!(scoreboards["lozan"], (3, 14));
    assert_eq!(scoreboards["MetroidxHunt"], (14, 12));
}

/// The scoreboard of the recording player must match the one the server kept.
/// The expected values are that player's final `m_ScoreData` in the fixture demo.
#[test]
fn test_local_player_scoreboard() {
    let (_header, summary) = parse_demo(crate::tests::TEST_DEMO);

    let local_player = summary
        .players
        .iter()
        .find(|player| player.user_id == summary.local_user_id)
        .expect("The recording player is missing");
    let scoreboard = &local_player.scoreboard;

    assert_eq!(local_player.name, "Narcha");
    assert_eq!(scoreboard.points, 28);
    assert_eq!(scoreboard.kills, 10);
    assert_eq!(scoreboard.deaths, 27);
    assert_eq!(scoreboard.assists, 10);
    assert_eq!(scoreboard.defenses, 1);
    assert_eq!(scoreboard.revenges, 1);
    assert_eq!(scoreboard.damage_dealt, 7160);
    assert_eq!(scoreboard.captures, 0);
    assert_eq!(scoreboard.ubercharges, 0);
}

#[test]
fn test_steam_id_from_steam3() {
    assert_eq!(steam_id_from_steam3("[U:1:12345]"), 76_561_197_960_278_073);
    // Bots share the steamID 0, which `find_previous_user_id` relies on
    assert_eq!(steam_id_from_steam3("BOT"), 0);
    assert_eq!(steam_id_from_steam3(""), 0);
    // Too large for an account ID, which steamid-ng 1.0 panicked on
    assert_eq!(steam_id_from_steam3("[U:1:9999999999]"), 0);
}

#[cfg(test)]
fn user_info(name: &str, user_id: u16, entity_id: u32) -> UserInfo {
    UserInfo {
        entity_id: EntityId::from(entity_id),
        player_info: tf_demo_parser::demo::data::userinfo::PlayerInfo {
            name: name.into(),
            user_id: UserId::from(user_id),
            steam_id: format!("[U:1:{user_id}]"),
            ..Default::default()
        },
    }
}

/// An analyzer whose players of `user_ids` are in the slots of their numbers, connected, and with
/// some damage this round
#[cfg(test)]
fn analyzer_with_players(user_ids: &[u16]) -> GameDetailsAnalyzer {
    let mut analyzer = GameDetailsAnalyzer::default();
    for &user_id in user_ids {
        analyzer
            .players
            .insert_or_update_player(user_info("player", user_id, u32::from(user_id)));
        analyzer
            .resource_connected
            .insert(EntityId::from(u32::from(user_id)), true);
        let player = analyzer.players.get_mut(UserId::from(user_id)).unwrap();
        player.stats.observe_resource(ResourceStat::Damage, 500, 0);
    }
    analyzer
}

/// The update of a restart, which sets the kills of the players of `user_ids` to 0
#[cfg(test)]
fn kills_reset(analyzer: &mut GameDetailsAnalyzer, user_ids: &[u16], tick: u32) {
    let props: Vec<_> = user_ids
        .iter()
        .map(|&user_id| {
            let slot = EntityId::from(u32::from(user_id));
            (ResourceProp::Stat(ResourceStat::Kills), slot, 0)
        })
        .collect();
    analyzer.demo_tick = DemoTick::from(tick);
    analyzer.detect_restart(&props);
}

/// A restart resets a player whose last death the resource hadn't shown yet: the server's
/// totals were 0, and the update sends none of theirs
#[test]
fn test_a_restart_resets_a_death_the_resource_had_not_shown() {
    let mut analyzer = analyzer_with_players(&[2, 3, 4]);
    for user_id in [2u16, 3] {
        let player = analyzer.players.get_mut(UserId::from(user_id)).unwrap();
        player.stats.observe_resource(ResourceStat::Kills, 3, 100);
    }
    let died = analyzer.players.get_mut(UserId::from(4u16)).unwrap();
    died.stats.count_own_death(200);

    kills_reset(&mut analyzer, &[2, 3], 203);
    let died = analyzer.players.get(UserId::from(4u16)).unwrap();
    let scoreboard = died.stats.scoreboard(StatSources::default());
    assert_eq!((scoreboard.deaths, scoreboard.damage_dealt), (0, 0));
}

/// A reconnected player's kills that a plugin set count among those a restart resets, though the
/// player's own are the events' alone
#[test]
fn test_a_restart_resets_kills_a_plugin_set() {
    let mut analyzer = analyzer_with_players(&[2, 3]);
    let first = analyzer.players.get_mut(UserId::from(2u16)).unwrap();
    first.stats.observe_resource(ResourceStat::Kills, 3, 100);
    let reconnected = analyzer.players.get_mut(UserId::from(3u16)).unwrap();
    reconnected.stats.start_new_session();
    reconnected
        .stats
        .observe_resource(ResourceStat::Kills, 521, 100);

    kills_reset(&mut analyzer, &[2, 3], 200);
    let first = analyzer.players.get(UserId::from(2u16)).unwrap();
    assert_eq!(
        first.stats.scoreboard(StatSources::default()).damage_dealt,
        0
    );
}

#[test]
fn test_reused_entity_slot_belongs_to_new_player() {
    let mut players = Players::default();
    players.insert_or_update_player(user_info("left early", 2, 5));
    players.insert_or_update_player(user_info("joined late", 7, 5));

    let in_slot = players
        .get_by_entity_id(EntityId::from(5u32))
        .expect("Slot 5 is occupied");
    assert_eq!(in_slot.name, "joined late");
    assert!(players.get(UserId::from(2u16)).is_some());
}

/// A POV demo has every player's spawn and death events, but their `m_lifeState` only while
/// they're in the recorder's PVS. Neither that prop turning Alive late, nor a round ending while
/// it still says dead, cuts a life short.
#[test]
fn test_playtime_of_a_player_out_of_view() {
    let tick = DemoTick::from;
    let user_id = UserId::from(2u16);

    let mut players = Players::default();
    players.insert_or_update_player(user_info("out of view", 2, 5));
    let player = players.get_mut(user_id).unwrap();
    player.class = Class::Scout;
    player.team = Team::Blue;

    // Spawned out of view while the prop said dead, in view from 20 s on, then killed
    player.last_spawn_tick = Some(tick(0));
    player.handle_life_state(PlayerLifeState::Alive, tick(1320));
    player.handle_life_end(false, tick(2000));
    player.handle_life_state(PlayerLifeState::Death, tick(2000));

    // Spawned out of view again, and still there when the round ends
    player.last_spawn_tick = Some(tick(2500));
    players.end_lives(false, tick(4000));

    let player = players.get(user_id).unwrap();
    assert_eq!(player.time_on_class[Class::Scout], 2000 + 1500);
    assert_eq!(player.time_on_team[Team::Blue], 2000 + 1500);
}

/// A respawn without a death, as a change of class or loadout in a respawn room makes, ends the
/// life before it
#[test]
fn test_playtime_of_respawns_without_a_death() {
    const SCOUT: u16 = 1;
    const MEDIC: u16 = 5;
    const BLUE: u16 = 3;

    fn spawn(analyzer: &mut GameDetailsAnalyzer, tick: u32, class: u16) {
        analyzer.demo_tick = DemoTick::from(tick);
        analyzer.handle_game_event(&GameEvent::PlayerSpawn(PlayerSpawnEvent {
            user_id: 2,
            team: BLUE,
            class,
        }));
    }

    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("switcher", 2, 5));
    spawn(&mut analyzer, 0, SCOUT);
    // Back in the respawn room as a Medic, then with another loadout
    spawn(&mut analyzer, 2000, MEDIC);
    spawn(&mut analyzer, 2500, MEDIC);
    analyzer.demo_tick = DemoTick::from(3000);
    analyzer.handle_player_death_event(&death_event(2, 0));
    // A spawn after a death has no life to end
    spawn(&mut analyzer, 3400, MEDIC);
    analyzer.players.end_lives(false, DemoTick::from(4000));

    let player = analyzer.players.get(UserId::from(2u16)).unwrap();
    assert_eq!(player.time_on_class[Class::Scout], 2000);
    assert_eq!(player.time_on_class[Class::Medic], 500 + 500 + 600);
    assert_eq!(player.time_on_team[Team::Blue], 2000 + 1000 + 600);
}

#[cfg(test)]
fn death_event(user_id: u16, death_flags: u16) -> PlayerDeathEvent {
    use tf_demo_parser::demo::data::MaybeUtf8String;

    PlayerDeathEvent {
        user_id,
        victim_ent_index: 0,
        inflictor_ent_index: 0,
        attacker: 3,
        weapon: MaybeUtf8String::default(),
        weapon_id: 0,
        damage_bits: 0,
        custom_kill: 0,
        assister: u16::MAX,
        weapon_log_class_name: MaybeUtf8String::default(),
        stun_flags: 0,
        death_flags,
        silent_kill: false,
        player_penetrate_count: 0,
        assister_fallback: MaybeUtf8String::default(),
        kill_streak_total: 0,
        kill_streak_wep: 0,
        kill_streak_assist: 0,
        kill_streak_victim: 0,
        ducks_streaked: 0,
        duck_streak_total: 0,
        duck_streak_assist: 0,
        duck_streak_victim: 0,
        rocket_jump: false,
        weapon_def_index: 0,
        crit_type: 0,
    }
}

/// A Dead Ringer's feign death leaves the spy alive and their streak running, though the kill feed
/// shows both ending
#[test]
fn test_feign_death() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("spy", 2, 5));
    let spy = analyzer.players.get_mut(UserId::from(2u16)).unwrap();
    spy.class = Class::Spy;
    spy.last_spawn_tick = Some(DemoTick::from(0));

    // Both deaths end a streak of 12, as far as the kill feed says
    analyzer.demo_tick = DemoTick::from(1000);
    analyzer.handle_player_death_event(&PlayerDeathEvent {
        kill_streak_victim: 12,
        ..death_event(2, DEATH_FLAG_FEIGN_DEATH)
    });
    analyzer.demo_tick = DemoTick::from(3000);
    analyzer.handle_player_death_event(&PlayerDeathEvent {
        kill_streak_victim: 12,
        ..death_event(2, 0)
    });

    let spy = analyzer.players.get(UserId::from(2u16)).unwrap();
    assert_eq!(spy.time_on_class[Class::Spy], 3000);

    let feign_flags: Vec<_> = analyzer
        .highlights
        .iter()
        .filter_map(|highlight| match highlight.event {
            Highlight::Kill { feign, .. } => Some(feign),
            _ => None,
        })
        .collect();
    assert_eq!(feign_flags, [true, false]);

    let streaks_ended: Vec<_> = analyzer
        .highlights
        .iter()
        .filter(|highlight| matches!(highlight.event, Highlight::KillStreakEnded { .. }))
        .map(|highlight| u32::from(highlight.tick))
        .collect();
    assert_eq!(streaks_ended, [3000]);
}

/// Only a medic dying with an ubercharge ready drops it
#[test]
fn test_drops() {
    const MEDIC: u16 = 5;
    const SOLDIER: u16 = 3;

    fn next_tick(analyzer: &mut GameDetailsAnalyzer) {
        analyzer.demo_tick = analyzer.demo_tick + 1;
    }

    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 5));
    // `charge_seen` is the medigun's charge as last seen, if it was seen in this life. Each step
    // takes a tick of its own, as it would in a demo.
    let mut live_as = |class, charge_seen: Option<f32>, deploys| {
        next_tick(&mut analyzer);
        analyzer.handle_game_event(&GameEvent::PlayerSpawn(PlayerSpawnEvent {
            user_id: 2,
            team: 2,
            class,
        }));
        if let Some(charge) = charge_seen {
            next_tick(&mut analyzer);
            let medic = analyzer.players.get_mut(UserId::from(2u16)).unwrap();
            medic.medigun_charge.update(charge, analyzer.demo_tick);
        }
        if deploys {
            next_tick(&mut analyzer);
            analyzer.handle_game_event(&GameEvent::PlayerChargeDeployed(
                PlayerChargeDeployedEvent {
                    user_id: 2,
                    target_id: 0,
                },
            ));
        }
        next_tick(&mut analyzer);
        analyzer.handle_player_death_event(&death_event(2, 0));
    };

    live_as(MEDIC, Some(1.0), false);
    // Deployed out of view: only the event says so
    live_as(MEDIC, Some(1.0), true);
    // Not full yet
    live_as(MEDIC, Some(0.6), false);
    // A full charge last seen in the previous life doesn't carry over to this one
    live_as(MEDIC, Some(1.0), false);
    live_as(MEDIC, None, false);
    // Nor to a class without a medigun
    live_as(SOLDIER, Some(1.0), false);

    let drops: Vec<_> = analyzer
        .highlights
        .iter()
        .filter_map(|highlight| match highlight.event {
            Highlight::Kill { drop, .. } => Some(drop),
            _ => None,
        })
        .collect();
    assert_eq!(drops, [true, false, false, true, false, false]);
}

/// A warm-up lasts from `m_bInWaitingForPlayers` being set until it's cleared, or the demo ends
#[test]
fn test_warm_ups() {
    let mut state = MatchState::default();
    for (tick, waiting) in [
        (0, true),
        (100, false),
        (150, false),
        (200, true),
        (250, true),
    ] {
        state.handle_waiting_for_players(waiting, DemoTick::from(tick));
    }
    let tick = DemoTick::from;
    assert_eq!(
        state.warm_ups(tick(300)),
        [tick(0)..tick(100), tick(200)..tick(301)]
    );
}

/// A kill keeps its victim's class, and the item the event names, if it names one
#[test]
fn test_kills_keep_the_class_and_item() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 5));
    analyzer.handle_game_event(&GameEvent::PlayerSpawn(PlayerSpawnEvent {
        user_id: 2,
        team: 2,
        class: Class::Medic as u16,
    }));
    let mut kill_with = |death_has_item, weapon_def_index| {
        analyzer.death_has_item = death_has_item;
        analyzer.handle_player_death_event(&PlayerDeathEvent {
            weapon_def_index,
            weapon_id: 7,
            ..death_event(2, 0)
        });
    };
    // The Black Rose
    kill_with(Some(true), 727);
    // The Bat, which is 0
    kill_with(Some(true), 0);
    // The invalid index, of a world or sentry kill
    kill_with(Some(true), 65535);
    // An event without `weapon_def_index`, which the parser reads as 0
    kill_with(Some(false), 0);

    let kills: Vec<_> = analyzer
        .highlights
        .iter()
        .filter_map(|highlight| match highlight.event {
            Highlight::Kill {
                victim_class,
                item,
                weapon_id,
                ..
            } => Some((victim_class, item, weapon_id)),
            _ => None,
        })
        .collect();
    let medic = Class::Medic as u8;
    assert_eq!(
        kills,
        [
            (medic, Some(727), 7),
            (medic, Some(0), 7),
            (medic, None, 7),
            (medic, None, 7)
        ]
    );
}

/// A kill has the number of the killer's life, by their spawns: one made after they died has that
/// of the life that ended
#[test]
fn test_kills_number_the_killers_life() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("engineer", 3, 4));
    analyzer
        .players
        .insert_or_update_player(user_info("victim", 2, 5));
    let spawn = |analyzer: &mut GameDetailsAnalyzer, user_id| {
        analyzer.handle_game_event(&GameEvent::PlayerSpawn(PlayerSpawnEvent {
            user_id,
            team: 2,
            class: Class::Engineer as u16,
        }));
    };
    // Killed by user 3, `death_event`'s attacker
    let kill = |analyzer: &mut GameDetailsAnalyzer| {
        analyzer.handle_player_death_event(&death_event(2, 0));
    };

    // Before the engineer's first spawn the demo has, then in their first life
    kill(&mut analyzer);
    spawn(&mut analyzer, 3);
    kill(&mut analyzer);
    // Their sentry's, after they died
    analyzer.handle_player_death_event(&PlayerDeathEvent {
        attacker: 2,
        ..death_event(3, 0)
    });
    kill(&mut analyzer);
    spawn(&mut analyzer, 3);
    kill(&mut analyzer);

    let lives: Vec<_> = analyzer
        .highlights
        .iter()
        .filter_map(|highlight| match &highlight.event {
            Highlight::Kill {
                killer,
                killer_life,
                ..
            } if killer.user_id == UserId::from(3u16) => Some(*killer_life),
            _ => None,
        })
        .collect();
    assert_eq!(lives, [0, 1, 1, 2]);
}

/// A name change is a line of its own, not chat
#[test]
fn test_name_change() {
    use tf_demo_parser::demo::message::usermessage::SayText2Message;

    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("new", 2, 5));
    let say = |kind, from: Option<&str>, text: &str| {
        UserMessage::SayText2(Box::new(SayText2Message {
            client: EntityId::from(5u32),
            raw: 1,
            kind,
            from: from.map(Into::into),
            text: text.into(),
        }))
    };
    analyzer.handle_usermessage(&say(ChatMessageKind::NameChange, Some("old"), "new"));
    analyzer.handle_usermessage(&say(ChatMessageKind::ChatAll, Some("new"), "gg"));

    let events: Vec<&Highlight> = analyzer
        .highlights
        .iter()
        .map(|highlight| &highlight.event)
        .collect();
    assert!(matches!(
        events.as_slice(),
        [
            Highlight::NameChange { player, old, new },
            Highlight::ChatMessage { text, .. },
        ] if player.user_id == UserId::from(2u16) && old == "old" && new == "new" && text == "gg"
    ));
}

/// Each change of name the player info shows is one highlight, whether the chat announces it
/// before or after, or not at all, as for a server's plugin's rename and a reconnect
#[test]
fn test_name_changes_from_the_player_info() {
    use tf_demo_parser::demo::{data::userinfo::PlayerInfo, message::usermessage::SayText2Message};

    let mut analyzer = GameDetailsAnalyzer::default();
    let say = |old: &str, new: &str| {
        UserMessage::SayText2(Box::new(SayText2Message {
            client: EntityId::from(5u32),
            raw: 1,
            kind: ChatMessageKind::NameChange,
            from: Some(old.into()),
            text: new.into(),
        }))
    };
    // The same player throughout, by their SteamID
    let info = |name: &str, user_id: u16| UserInfo {
        entity_id: EntityId::from(5u32),
        player_info: PlayerInfo {
            name: name.into(),
            user_id: UserId::from(user_id),
            steam_id: "[U:1:22202]".into(),
            ..Default::default()
        },
    };

    analyzer.update_player(info("a", 2));
    // As SourceTV demos have it: the line, then the player info
    analyzer.handle_usermessage(&say("a", "b"));
    analyzer.update_player(info("b", 2));
    // As POV demos have it
    analyzer.update_player(info("c", 2));
    analyzer.handle_usermessage(&say("b", "c"));
    // Two before either line comes, as a plugin's rename right after the player's own
    analyzer.update_player(info("x", 2));
    analyzer.update_player(info("y", 2));
    analyzer.handle_usermessage(&say("c", "x"));
    analyzer.handle_usermessage(&say("x", "y"));
    // A plugin's, without a line
    analyzer.update_player(info("d", 2));
    // A reconnect
    analyzer.update_player(info("e", 3));
    // Back to a name announced before
    analyzer.handle_usermessage(&say("e", "b"));
    analyzer.update_player(info("b", 3));
    // Neither changes it
    analyzer.update_player(info("b", 3));

    let changes: Vec<_> = analyzer
        .highlights
        .iter()
        .map(|highlight| match &highlight.event {
            Highlight::NameChange { player, old, new } => {
                (u16::from(player.user_id), old.as_str(), new.as_str())
            }
            event => panic!("{event:?}"),
        })
        .collect();
    assert_eq!(
        changes,
        [
            (2, "a", "b"),
            (2, "b", "c"),
            (2, "c", "x"),
            (2, "x", "y"),
            (2, "y", "d"),
            (2, "d", "e"),
            (3, "e", "b")
        ]
    );
    let (players, aliases) = std::mem::take(&mut analyzer.players).finish(
        false,
        DemoTick::from(0),
        StatSources::default(),
        None,
    );
    let [player] = &players[..] else {
        panic!("{players:?}");
    };
    assert_eq!(player.names, ["a", "b", "c", "x", "y", "d", "e"]);
    assert_eq!(
        aliases,
        HashMap::from([(UserId::from(2u16), UserId::from(3u16))])
    );
}

/// The update emptying a dead medic's medigun can arrive a few ticks before the death event
#[test]
fn test_a_death_sees_the_charge_it_emptied() {
    let tick = DemoTick::from;
    let mut charge = Charge::default();
    charge.update(1.0, tick(10));
    charge.update(0.0, tick(20));

    assert!(holds_uber(charge.at_death(tick(25)), false));
    // Too long after it to be the death's doing
    assert!(!holds_uber(charge.at_death(tick(100)), false));

    // A deployed uber empties the medigun too, but isn't a drop
    charge.update(1.0, tick(200));
    charge.deploy(tick(200));
    assert!(!holds_uber(charge.at_death(tick(201)), false));
}

/// Only a full charge is an uber, as `medic_death` has it. A serveme demo had a medic die at
/// 99.75%, which isn't a drop.
#[test]
fn test_holds_uber_is_exact() {
    assert!(holds_uber(1.0, false));
    assert!(!holds_uber(0.9975, false));
    assert!(holds_uber(0.25, true));
    assert!(!holds_uber(0.2499, true));
}

/// A full charge the player resource sends during an uber is from before it was deployed
#[test]
fn test_a_full_charge_from_the_resource_during_an_uber_is_stale() {
    let tick = DemoTick::from;
    let mut charge = Charge::default();
    charge.update_from_resource(1.0, tick(10));
    charge.deploy(tick(20));

    charge.update_from_resource(1.0, tick(25));
    assert!(!holds_uber(charge.at_death(tick(30)), false));

    // The medigun is always believed, as is the resource once the uber is over
    charge.update(1.0, tick(40));
    assert!(holds_uber(charge.at_death(tick(41)), false));
    charge.deploy(tick(100));
    charge.update_from_resource(1.0, tick(100 + Charge::UBER_TICKS + 1));
    assert!(holds_uber(charge.at_death(tick(700)), false));
}

/// Sudden death ends the round it follows rather than being a round of its own. Matchmaking
/// servers count no stats in it.
#[test]
fn test_sudden_death_is_part_of_its_round() {
    let mut analyzer = GameDetailsAnalyzer {
        match_state: MatchState {
            matchmaking: true,
            round: RoundState::Running,
            ..MatchState::default()
        },
        ..Default::default()
    };

    analyzer.handle_game_event(&GameEvent::TeamPlayRoundStalemate(
        TeamPlayRoundStalemateEvent { reason: 1 },
    ));
    assert_eq!(analyzer.current_round, 0);
    assert!(analyzer.match_state.round_in_progress());
    assert!(analyzer.match_state.stats_paused());

    analyzer.handle_game_event(&GameEvent::TeamPlayRoundWin(TeamPlayRoundWinEvent {
        team: 2,
        win_reason: 2,
        flag_cap_limit: 0,
        full_round: 1,
        round_time: 0.0,
        losing_team_num_caps: 0,
        was_sudden_death: 1,
    }));
    assert_eq!(analyzer.current_round, 1);
    assert!(!analyzer.match_state.round_in_progress());
    assert!(matches!(
        analyzer.highlights[0].event,
        Highlight::SuddenDeath { .. }
    ));
}

/// A stalemate that follows no running round is one in progress, without an event: an arena
/// round, or sudden death that was under way when the recording started
#[test]
fn test_a_stalemate_after_no_running_round_is_in_progress() {
    // gamerules_roundstate_t
    const GR_STATE_PREROUND: i64 = 3;

    let mut match_state = MatchState::default();
    match_state.handle_round_state(GR_STATE_PREROUND);
    assert!(!match_state.round_in_progress());
    match_state.handle_round_state(MatchState::GR_STATE_STALEMATE);
    assert!(match_state.round_in_progress());

    // Sudden death after a running round still waits for its event
    let mut match_state = MatchState {
        round: RoundState::Running,
        ..Default::default()
    };
    match_state.handle_round_state(MatchState::GR_STATE_STALEMATE);
    assert_eq!(match_state.round, RoundState::Running);
}

/// The fixture's server runs in tournament mode, which goes back to its warm-up once the match's
/// third and last round is over. That warm-up isn't a round in progress.
#[test]
fn test_warm_up_after_a_match_is_not_a_round() {
    let (_header, summary) = parse_demo(crate::tests::TEST_DEMO);

    assert_eq!(summary.num_rounds, 3);
}

/// A round still running when the demo ended gets a scoreboard, but the time after the last
/// round's end doesn't
#[test]
fn test_only_a_round_in_progress_gets_a_scoreboard() {
    let summary = |round_in_progress| {
        let player = PlayerState {
            present_this_round: true,
            ..Default::default()
        };

        player.into_summary(StatSources::default(), round_in_progress)
    };

    assert!(summary(Some(2)).round_scoreboards.contains_key(&2));
    assert!(summary(None).round_scoreboards.is_empty());
}

/// An `m_ScoreData` snapshot is compared about a second late, so one from a round's last second
/// is compared after the round ended: it counts in that round, not the next
#[test]
fn test_a_late_snapshot_counts_in_its_round() {
    let user_id = UserId::from(1u16);
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer.players.by_user_id.insert(
        user_id,
        PlayerState {
            connected: true,
            present_this_round: true,
            ..Default::default()
        },
    );
    let tick = DemoTick::from;

    // The last push of the payload, which only the server's value says
    analyzer.demo_tick = tick(980);
    analyzer.pending_score_data.push_back(PendingScoreData {
        tick: 980,
        user_id,
        stat: EventStat::Captures,
        value: 1,
    });
    analyzer.demo_tick = tick(1000);
    analyzer.handle_round_end();
    analyzer.apply_pending_score_data(Some(tick(1100)));

    let (players, _aliases) = std::mem::take(&mut analyzer.players).finish(
        false,
        tick(1200),
        StatSources::default(),
        Some(1),
    );
    let [player] = &players[..] else {
        panic!("one player: {players:?}")
    };
    assert_eq!(player.scoreboard.captures, 1);
    assert_eq!(player.round_scoreboards[&0].captures, 1);
    assert_eq!(player.round_scoreboards[&1].captures, 0);
}

/// A first snapshot that's behind the events, as one taken before the round's last assist, takes
/// nothing from the round it's compared after
#[test]
fn test_a_late_snapshot_behind_the_events_takes_nothing() {
    let user_id = UserId::from(1u16);
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer.players.by_user_id.insert(
        user_id,
        PlayerState {
            connected: true,
            present_this_round: true,
            ..Default::default()
        },
    );
    let tick = DemoTick::from;

    analyzer.demo_tick = tick(900);
    analyzer.count_stat(user_id, EventStat::Assists);
    // The server's value before the second assist, whose own update trails the round's end
    analyzer.demo_tick = tick(990);
    analyzer.pending_score_data.push_back(PendingScoreData {
        tick: 990,
        user_id,
        stat: EventStat::Assists,
        value: 1,
    });
    analyzer.demo_tick = tick(998);
    analyzer.count_stat(user_id, EventStat::Assists);
    analyzer.demo_tick = tick(1000);
    analyzer.handle_round_end();
    analyzer.apply_pending_score_data(Some(tick(1100)));

    let (players, _aliases) = std::mem::take(&mut analyzer.players).finish(
        false,
        tick(1200),
        StatSources::default(),
        Some(1),
    );
    let [player] = &players[..] else {
        panic!("one player: {players:?}")
    };
    assert_eq!(player.round_scoreboards[&0].assists, 2);
    assert_eq!(player.round_scoreboards[&1].assists, 0);
}

#[test]
fn test_sourcetv_relay_is_not_a_player() {
    let mut players = Players::default();
    players.insert_or_update_player(UserInfo {
        entity_id: EntityId::from(1u32),
        player_info: tf_demo_parser::demo::data::userinfo::PlayerInfo {
            name: "SourceTV".into(),
            user_id: UserId::from(2u16),
            is_hl_tv: 1,
            ..Default::default()
        },
    });

    assert!(players.get(UserId::from(2u16)).is_none());
}

/// The player resource shows an uber as a full charge starts draining, and a Vaccinator's chunk as
/// a quarter of a charge gone at once
#[test]
fn test_resource_shows_uber() {
    use ChargeDrop::{Chunk, Drain};

    assert_eq!(resource_shows_uber(100, 99), Some(Drain));
    assert_eq!(resource_shows_uber(100, 98), Some(Drain));
    // Deployed as soon as it was full, before the resource showed it
    assert_eq!(resource_shows_uber(99, 98), Some(Drain));
    // Draining further, building, a Pomson's hit, or emptied by a death
    assert_eq!(resource_shows_uber(97, 95), None);
    assert_eq!(resource_shows_uber(98, 99), None);
    assert_eq!(resource_shows_uber(100, 90), None);
    assert_eq!(resource_shows_uber(100, 0), None);
    // A chunk, from whatever charge, less what healing added meanwhile, or what a Vita-Saw keeps
    // as the medic dies, which only the death tells apart
    assert_eq!(resource_shows_uber(63, 38), Some(Chunk));
    assert_eq!(resource_shows_uber(100, 77), Some(Chunk));
    assert_eq!(resource_shows_uber(100, 60), Some(Chunk));
    // A Vaccinator's last chunk, emptying it, which only a charge of at most one chunk can be
    assert_eq!(resource_shows_uber(25, 0), Some(Chunk));
    assert_eq!(resource_shows_uber(24, 0), Some(Chunk));
    assert_eq!(resource_shows_uber(20, 0), Some(Chunk));
    assert_eq!(resource_shows_uber(19, 0), None);
    assert_eq!(resource_shows_uber(26, 0), None);
    assert_eq!(resource_shows_uber(30, 0), None);
}

/// What follows an uber the player resource seemed to show can disprove it: a drain that doesn't
/// go on, and a chunk that a death came with
#[test]
fn test_resource_ubers() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 2));
    let medic = UserId::from(2u16);
    let charges = |analyzer: &mut GameDetailsAnalyzer, tick: u32, charges: &[u8]| {
        for (offset, pair) in (0..).zip(charges.windows(2)) {
            analyzer.demo_tick = DemoTick::from(tick + offset * 7);
            if let [previous, current] = *pair {
                analyzer.resource_charge_changed(medic, previous, current);
            }
        }
    };
    let die = |analyzer: &mut GameDetailsAnalyzer, tick: u32| {
        analyzer.demo_tick = DemoTick::from(tick);
        analyzer.handle_player_death_event(&death_event(2, 0));
    };
    let spawn = |analyzer: &mut GameDetailsAnalyzer, tick: u32| {
        analyzer.demo_tick = DemoTick::from(tick);
        analyzer.handle_player_spawn_event(&PlayerSpawnEvent {
            user_id: 2,
            team: 2,
            class: Class::Medic as u16,
        });
    };

    // An uber, and one deployed as soon as the charge was full
    charges(&mut analyzer, 1000, &[100, 99, 97, 96]);
    charges(&mut analyzer, 10_000, &[98, 99, 98, 97]);
    // A Pomson's hit, then building again; an uber after it is one all the same
    charges(&mut analyzer, 20_000, &[100, 98, 99]);
    charges(&mut analyzer, 20_100, &[100, 99, 98]);
    // A Vita-Saw keeping part of a full charge, its drop shown before the death and after
    charges(&mut analyzer, 30_000, &[100, 60]);
    die(&mut analyzer, 30_003);
    die(&mut analyzer, 40_000);
    charges(&mut analyzer, 40_004, &[100, 45]);
    // A Vaccinator's chunk, which no death came with
    charges(&mut analyzer, 50_000, &[80, 55, 56]);
    die(&mut analyzer, 50_100);
    // An uber deployed as the medic died, which emptied the medigun but for what a Vita-Saw kept,
    // whose drop is no chunk
    charges(&mut analyzer, 60_000, &[100, 99, 0]);
    die(&mut analyzer, 60_005);
    charges(&mut analyzer, 70_000, &[100, 98, 45]);
    die(&mut analyzer, 70_010);
    // A Vaccinator's chunk deployed as the medic died, the resource showing it before the death
    // and after
    charges(&mut analyzer, 80_000, &[80, 55]);
    die(&mut analyzer, 80_010);
    die(&mut analyzer, 90_000);
    charges(&mut analyzer, 90_004, &[80, 52]);
    // A Vaccinator's last chunk, deployed as soon as it filled, which empties it
    charges(&mut analyzer, 100_000, &[24, 0, 1]);
    // Emptied as the medic died or spawned, which the resource shows before the event or after
    charges(&mut analyzer, 110_000, &[25, 0]);
    die(&mut analyzer, 110_010);
    die(&mut analyzer, 120_000);
    charges(&mut analyzer, 120_004, &[25, 0]);
    charges(&mut analyzer, 130_000, &[24, 0]);
    spawn(&mut analyzer, 130_005);
    spawn(&mut analyzer, 140_000);
    charges(&mut analyzer, 140_004, &[24, 0]);

    let summary = analyzer.into_output(&ParserState::new(24, |_| true, false));
    assert_eq!(
        uber_ticks(&summary),
        [
            1000, 10_007, 20_100, 50_000, 60_000, 70_000, 80_000, 90_004, 100_000
        ]
    );
}

/// Has `analyzer` read the player resource's `fields` of `slots`, as `(table, field)`
#[cfg(test)]
fn resource_fields(
    analyzer: &mut GameDetailsAnalyzer,
    slots: &[u32],
    fields: &[(&str, ResourceProp)],
) {
    for &slot in slots {
        for &(table, field) in fields {
            analyzer
                .resource_props
                .insert(resource_prop(table, slot), (field, EntityId::from(slot)));
        }
    }
}

#[cfg(test)]
fn resource_prop(table: &str, slot: u32) -> SendPropIdentifier {
    SendPropIdentifier::new(table, &format!("{slot:03}"))
}

/// An update of the player resource at `tick`, of the values `(table, slot, value)`, whose
/// fields [`resource_fields`] registered
#[cfg(test)]
fn update_resource(analyzer: &mut GameDetailsAnalyzer, tick: u32, props: &[(&str, u32, i64)]) {
    use tf_demo_parser::demo::message::packetentities::BaselineIndex;

    analyzer.demo_tick = DemoTick::from(tick);
    let props = props
        .iter()
        .map(|&(table, slot, value)| SendProp {
            index: 0,
            identifier: resource_prop(table, slot),
            value: SendPropValue::Integer(value),
        })
        .collect();
    analyzer.handle_player_resource(
        &PacketEntity {
            server_class: ClassId::from(0),
            entity_index: EntityId::from(40u32),
            props,
            in_pvs: true,
            update_type: UpdateType::Delta,
            serial_number: 0,
            delay: None,
            delta: None,
            baseline_index: BaselineIndex::default(),
        },
        &ParserState::new(24, |_| true, false),
    );
}

/// A medic leaving is no uber: the player resource keeps their slot until someone takes it, and
/// their charge falls to 0 there, which would read as a Vaccinator's last chunk, whether the update
/// saying they left comes with it or their disconnect before it
#[test]
fn test_a_medic_leaving_is_no_uber() {
    let mut analyzer = analyzer_with_players(&[2, 3, 4]);
    resource_fields(
        &mut analyzer,
        &[2, 3, 4],
        &[
            ("m_iChargeLevel", ResourceProp::ChargeLevel),
            ("m_bConnected", ResourceProp::Connected),
        ],
    );

    update_resource(
        &mut analyzer,
        1000,
        &[
            ("m_iChargeLevel", 2, 24),
            ("m_iChargeLevel", 3, 24),
            ("m_iChargeLevel", 4, 80),
        ],
    );
    // Medic 2 leaves as medic 4 deploys a chunk
    update_resource(
        &mut analyzer,
        2000,
        &[
            ("m_bConnected", 2, 0),
            ("m_iChargeLevel", 2, 0),
            ("m_iChargeLevel", 4, 55),
        ],
    );
    // Medic 3's disconnect comes before the resource's update
    analyzer
        .players
        .player_leave(false, UserId::from(3u16), DemoTick::from(3000));
    update_resource(&mut analyzer, 3005, &[("m_iChargeLevel", 3, 0)]);

    let summary = analyzer.into_output(&ParserState::new(24, |_| true, false));
    assert_eq!(uber_ticks(&summary), [2000]);
}

/// A player the player resource shows leaving, where the demo has no `player_disconnect` for
/// them, takes part in no round after it. One whose slot it shows unconnected without having
/// shown them connected, as for one still connecting as the demo begins, stays, as does one it
/// shows unconnected again, as a full update does.
#[test]
fn test_a_player_the_resource_shows_leaving_is_in_no_later_round() {
    let tick = DemoTick::from;
    let mut analyzer = analyzer_with_players(&[2, 3, 4]);
    resource_fields(
        &mut analyzer,
        &[2, 3, 4],
        &[("m_bConnected", ResourceProp::Connected)],
    );
    // Player 4 is still connecting: the resource hasn't shown them, nor sent a user ID for
    // their slot
    analyzer.resource_connected.remove(&EntityId::from(4u32));

    update_resource(
        &mut analyzer,
        500,
        &[("m_bConnected", 2, 0), ("m_bConnected", 4, 0)],
    );
    analyzer.demo_tick = tick(1000);
    analyzer.handle_round_end();
    update_resource(
        &mut analyzer,
        1500,
        &[("m_bConnected", 2, 0), ("m_bConnected", 4, 0)],
    );
    analyzer.demo_tick = tick(2000);
    analyzer.handle_round_end();

    let (players, _aliases) = std::mem::take(&mut analyzer.players).finish(
        false,
        tick(2500),
        StatSources::default(),
        Some(2),
    );
    let rounds = |user_id: u16| {
        let player = players
            .iter()
            .find(|player| player.user_id == UserId::from(user_id))
            .unwrap();
        let mut rounds: Vec<_> = player.round_scoreboards.keys().copied().collect();
        rounds.sort_unstable();
        rounds
    };
    assert_eq!(rounds(2), [0]);
    assert_eq!(rounds(3), [0, 1, 2]);
    assert_eq!(rounds(4), [0, 1, 2]);
}

/// A player who leaves without a `player_disconnect` ends their life as the player resource says
/// they left, and one who connects again doesn't carry a life on through the time they were gone
#[test]
fn test_playtime_of_a_reconnect_without_a_disconnect() {
    const SCOUT: u16 = 1;
    const BLUE: u16 = 3;

    fn spawn(analyzer: &mut GameDetailsAnalyzer, tick: u32, user_id: u16) {
        analyzer.demo_tick = DemoTick::from(tick);
        analyzer.handle_game_event(&GameEvent::PlayerSpawn(PlayerSpawnEvent {
            user_id,
            team: BLUE,
            class: SCOUT,
        }));
    }
    /// User `user_id` of the account of user 2, in slot 2
    fn connect(analyzer: &mut GameDetailsAnalyzer, user_id: u16) {
        let mut info = user_info("leaver", user_id, 2);
        info.player_info.steam_id = "[U:1:2]".into();
        analyzer.players.insert_or_update_player(info);
    }

    let mut analyzer = analyzer_with_players(&[2]);
    resource_fields(
        &mut analyzer,
        &[2],
        &[
            ("m_iUserID", ResourceProp::UserId),
            ("m_bConnected", ResourceProp::Connected),
        ],
    );
    update_resource(&mut analyzer, 0, &[("m_iUserID", 2, 2)]);
    spawn(&mut analyzer, 0, 2);
    // Gone at 1000, back at 1200, spawned at 1500
    update_resource(&mut analyzer, 1000, &[("m_bConnected", 2, 0)]);
    connect(&mut analyzer, 7);
    update_resource(
        &mut analyzer,
        1200,
        &[("m_iUserID", 2, 7), ("m_bConnected", 2, 1)],
    );
    spawn(&mut analyzer, 1500, 7);
    // Gone again and back, of which nothing said they left
    connect(&mut analyzer, 8);
    spawn(&mut analyzer, 3000, 8);
    analyzer.players.end_lives(false, DemoTick::from(3500));

    let player = analyzer.players.get(UserId::from(8u16)).unwrap();
    assert_eq!(player.time_on_class[Class::Scout], 1000 + 500);
    assert_eq!(player.time_on_team[Team::Blue], 1000 + 500);
}

/// The ticks of the ubers in the summary's highlights
#[cfg(test)]
fn uber_ticks(summary: &GameSummary) -> Vec<u32> {
    summary
        .highlights
        .iter()
        .filter(|highlight| matches!(highlight.event, Highlight::Uber { .. }))
        .map(|highlight| u32::from(highlight.tick))
        .collect()
}

/// A drop by a chunk is no uber of a medic whose medigun is known to be another than the
/// Vaccinator, though a drain is, and a chunk of one whose medigun is unknown is
#[test]
fn test_resource_chunks_need_a_vaccinator() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 2));
    let medic = UserId::from(2u16);
    let medigun_id = EntityId::from(100u32);
    let charges = |analyzer: &mut GameDetailsAnalyzer, tick: u32, charges: &[u8]| {
        for (offset, pair) in (0..).zip(charges.windows(2)) {
            analyzer.demo_tick = DemoTick::from(tick + offset * 7);
            if let [previous, current] = *pair {
                analyzer.resource_charge_changed(medic, previous, current);
            }
        }
    };
    let hold = |analyzer: &mut GameDetailsAnalyzer, item: Option<u32>| {
        analyzer.mediguns.insert(
            medigun_id,
            MedigunState {
                owner: Some(EntityId::from(2u32)),
                item,
                ..MedigunState::default()
            },
        );
        analyzer
            .medigun_by_owner
            .insert(EntityId::from(2u32), medigun_id);
    };

    // The stock Medi Gun, and the Kritzkrieg
    hold(&mut analyzer, Some(29));
    charges(&mut analyzer, 1000, &[72, 1]);
    charges(&mut analyzer, 2000, &[24, 0]);
    charges(&mut analyzer, 3000, &[100, 99, 98]);
    hold(&mut analyzer, Some(35));
    charges(&mut analyzer, 10_000, &[42, 1]);
    // An item that isn't known, and the Vaccinator
    hold(&mut analyzer, None);
    charges(&mut analyzer, 20_000, &[80, 55]);
    hold(&mut analyzer, Some(998));
    charges(&mut analyzer, 30_000, &[24, 0]);

    let summary = analyzer.into_output(&ParserState::new(24, |_| true, false));
    assert_eq!(uber_ticks(&summary), [3000, 20_000, 30_000]);
}

#[test]
fn test_vita_saw_keeps() {
    for charge in [14, 15, 16, 29, 30, 31, 44, 45, 46, 59, 60, 61] {
        assert!(vita_saw_keeps(charge), "{charge}");
    }
    for charge in [0, 1, 13, 17, 28, 32, 52, 55, 62, 75, 100] {
        assert!(!vita_saw_keeps(charge), "{charge}");
    }
}

/// A medigun the server deleted while it was out of the PVS isn't taken for its owner's next,
/// which an uber the player resource shows would otherwise be named after
#[test]
fn test_mediguns_deleted_out_of_view_are_forgotten() {
    use tf_demo_parser::demo::message::packetentities::PacketEntitiesMessage;

    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 2));
    let medigun_id = EntityId::from(100u32);
    analyzer.mediguns.insert(
        medigun_id,
        MedigunState {
            owner: Some(EntityId::from(2u32)),
            item: Some(35),
            ..MedigunState::default()
        },
    );
    analyzer
        .medigun_by_owner
        .insert(EntityId::from(2u32), medigun_id);

    let message = Message::PacketEntities(PacketEntitiesMessage {
        removed_entities: vec![EntityId::from(99u32), medigun_id],
        ..PacketEntitiesMessage::default()
    });
    analyzer.handle_message(
        &message,
        DemoTick::from(1000),
        &ParserState::new(24, |_| true, false),
    );

    assert!(analyzer.mediguns.is_empty());
    assert!(analyzer.medigun_by_owner.is_empty());
    assert!(analyzer.medigun_of(UserId::from(2u16)).is_none());
}

/// The ubers a medigun's props show count as the scoreboard's where the demo lacks the events: each
/// release of a stock medigun, and four chunks of a Vaccinator, whose release a snapshot may catch
/// too without it being an uber of its own
#[test]
fn test_medigun_props_count_ubers() {
    use tf_demo_parser::demo::message::packetentities::BaselineIndex;

    let mut analyzer = analyzer_with_players(&[2, 3]);
    for (medic, medigun_id, item) in [(2u32, 100u32, 998), (3, 101, 29)] {
        analyzer
            .players
            .get_by_entity_id_mut(EntityId::from(medic))
            .expect("the medic was added")
            .life_state = PlayerLifeState::Alive;
        let medigun_id = EntityId::from(medigun_id);
        analyzer.mediguns.insert(
            medigun_id,
            MedigunState {
                owner: Some(EntityId::from(medic)),
                item: Some(item),
                charge: Some(1.0),
                ..MedigunState::default()
            },
        );
        analyzer
            .medigun_by_owner
            .insert(EntityId::from(medic), medigun_id);
    }
    let parser_state = ParserState::new(24, |_| true, false);
    let mut update = |medigun_id: u32, tick: u32, charge: f32, released: bool| {
        let prop = |identifier: (&str, &str), value| SendProp {
            index: 0,
            identifier: SendPropIdentifier::new(identifier.0, identifier.1),
            value,
        };
        analyzer.demo_tick = DemoTick::from(tick);
        analyzer.handle_medigun(
            &PacketEntity {
                server_class: ClassId::from(0),
                entity_index: EntityId::from(medigun_id),
                props: vec![
                    prop(
                        ("DT_TFWeaponMedigunDataNonLocal", "m_flChargeLevel"),
                        SendPropValue::Float(charge),
                    ),
                    prop(
                        ("DT_WeaponMedigun", "m_bChargeRelease"),
                        SendPropValue::Integer(released.into()),
                    ),
                ],
                in_pvs: true,
                update_type: UpdateType::Delta,
                serial_number: 0,
                delay: None,
                delta: None,
                baseline_index: BaselineIndex::default(),
            },
            &parser_state,
        );
    };

    // The Vaccinator's four chunks, two of them with its release showing
    update(100, 1000, 0.75, true);
    update(100, 1100, 0.5, false);
    update(100, 1200, 0.25, true);
    update(100, 1300, 0.0, false);
    // A stock medigun's uber, released and drained
    update(101, 1000, 0.95, true);
    update(101, 1500, 0.0, false);

    let mut vaccinator = Counts::default();
    for _ in 0..4 {
        vaccinator.count_vaccinator_chunk();
    }
    let mut stock = Counts::default();
    stock.count(EventStat::Ubercharges);
    let inferred = |analyzer: &GameDetailsAnalyzer, user_id: u16| {
        analyzer
            .players
            .get(UserId::from(user_id))
            .map(|player| player.stats.inferred.clone())
    };
    assert_eq!(inferred(&analyzer, 2), Some(vaccinator));
    assert_eq!(inferred(&analyzer, 3), Some(stock));
}

/// An uber that both the medigun and the player resource show is one highlight, with the target
/// the medigun names, whichever showed it first
#[test]
fn test_ubers_seen_once() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 2));
    analyzer
        .players
        .insert_or_update_player(user_info("patient", 3, 3));
    let medigun_id = EntityId::from(100u32);
    analyzer.mediguns.insert(
        medigun_id,
        MedigunState {
            owner: Some(EntityId::from(2u32)),
            item: Some(211),
            healing_target: Some(EntityId::from(3u32)),
            ..MedigunState::default()
        },
    );
    analyzer
        .medigun_by_owner
        .insert(EntityId::from(2u32), medigun_id);

    let see = |analyzer: &mut GameDetailsAnalyzer, tick: u32, seen_by| {
        analyzer.demo_tick = DemoTick::from(tick);
        analyzer.see_uber(UserId::from(2u16), seen_by);
    };
    let medigun = SeenBy::Medigun(medigun_id);
    let resource = SeenBy::Resource {
        drop: ChargeDrop::Drain,
        charge: 99,
    };

    // In the PVS, the medigun shows it first
    see(&mut analyzer, 1000, medigun);
    see(&mut analyzer, 1005, resource);
    // Out of it, the resource does, and the medigun once it comes back into it
    see(&mut analyzer, 5000, resource);
    see(&mut analyzer, 5100, medigun);
    // The next can't come before an uber has run out
    see(&mut analyzer, 5000 + Charge::UBER_TICKS + 1, resource);

    // The Vaccinator's chunks, which come one after another
    analyzer
        .mediguns
        .get_mut(&medigun_id)
        .expect("the medigun was added")
        .item = Some(998);
    let resource = SeenBy::Resource {
        drop: ChargeDrop::Chunk,
        charge: 75,
    };
    see(&mut analyzer, 20_000, medigun);
    see(&mut analyzer, 20_003, resource);
    see(&mut analyzer, 20_040, medigun);
    see(&mut analyzer, 20_050, resource);
    // Out of the PVS, every one the resource shows, even soon after one both showed
    see(&mut analyzer, 30_000, resource);
    see(&mut analyzer, 30_030, resource);
    see(&mut analyzer, 40_000, medigun);
    see(&mut analyzer, 40_004, resource);
    see(&mut analyzer, 40_064, resource);
    // The resource first, in the same packet as the medigun
    see(&mut analyzer, 50_000, resource);
    see(&mut analyzer, 50_000, medigun);

    let ubers: Vec<_> = analyzer
        .highlights
        .iter()
        .filter_map(|highlight| match &highlight.event {
            Highlight::Uber {
                target, medigun, ..
            } => Some((
                u32::from(highlight.tick),
                target.as_ref().map(|target| u16::from(target.user_id)),
                *medigun,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        ubers,
        [
            (1000, Some(3), Some(211)),
            (5000, Some(3), Some(211)),
            (5529, None, Some(211)),
            (20_000, Some(3), Some(998)),
            (20_040, Some(3), Some(998)),
            (30_000, None, Some(998)),
            (30_030, None, Some(998)),
            (40_000, Some(3), Some(998)),
            (40_064, None, Some(998)),
            (50_000, Some(3), Some(998)),
        ]
    );
}

/// Where the demo has `player_chargedeployed`, its ubers are those of the events alone, even the
/// ones inferred before the first event
#[test]
fn test_events_replace_inferred_ubers() {
    let mut analyzer = GameDetailsAnalyzer::default();
    analyzer
        .players
        .insert_or_update_player(user_info("medic", 2, 2));
    let medic = UserId::from(2u16);

    analyzer.demo_tick = DemoTick::from(1000);
    analyzer.see_uber(
        medic,
        SeenBy::Resource {
            drop: ChargeDrop::Drain,
            charge: 99,
        },
    );
    analyzer.add_highlight(Highlight::Pause { pause: true });
    analyzer.demo_tick = DemoTick::from(1010);
    analyzer.handle_game_event(&GameEvent::PlayerChargeDeployed(
        PlayerChargeDeployedEvent {
            user_id: 2,
            target_id: 0,
        },
    ));
    analyzer.demo_tick = DemoTick::from(5000);
    analyzer.see_uber(
        medic,
        SeenBy::Resource {
            drop: ChargeDrop::Drain,
            charge: 99,
        },
    );

    let summary = analyzer.into_output(&ParserState::new(24, |_| true, false));
    let highlights: Vec<_> = summary
        .highlights
        .iter()
        .map(|highlight| (u32::from(highlight.tick), &highlight.event))
        .collect();
    assert_eq!(
        highlights,
        [
            (1000, &Highlight::Pause { pause: true }),
            (
                1010,
                &Highlight::Uber {
                    medic: HighlightPlayerSnapshot {
                        user_id: medic,
                        name: "medic".into(),
                        team: Team::Other,
                    },
                    target: None,
                    medigun: None,
                }
            ),
        ]
    );
}

/// The fixture, a POV demo on a server in tournament mode, has no `player_chargedeployed`: its
/// ubers are those the mediguns showed in the recorder's PVS, with their targets, and those the
/// player resource showed of both teams' medics
#[test]
fn test_fixture_ubers() {
    let (_header, summary) = parse_demo(crate::tests::TEST_DEMO);

    // By medic: how many, how many of them name a target, and how many the medigun
    let mut ubers: HashMap<u16, (u32, u32, u32)> = HashMap::new();
    for highlight in &summary.highlights {
        if let Highlight::Uber {
            medic,
            target,
            medigun,
        } = &highlight.event
        {
            let (count, with_target, with_medigun) =
                ubers.entry(u16::from(medic.user_id)).or_default();
            *count += 1;
            *with_target += u32::from(target.is_some());
            *with_medigun += u32::from(medigun.is_some());
        }
    }
    // Kyzo, of the other team, whose medigun made its class's static baseline, so that it came
    // into the PVS without its owner but for the parser's fix (see `VENDORED.md`), and lozan,
    // before and after he reconnected: one uber of his he deployed out of the PVS, and three
    // healing nobody
    assert_eq!(
        ubers,
        HashMap::from([(5, (17, 12, 17)), (17, (8, 4, 8)), (19, (5, 5, 5))])
    );
    let kyzo = summary
        .players
        .iter()
        .find(|player| player.user_id == UserId::from(5u16))
        .expect("Kyzo is missing");
    assert_eq!(kyzo.scoreboard.ubercharges, 17);
}
