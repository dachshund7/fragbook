//! Reconstruction of each player's scoreboard.
//!
//! TF2 keeps scoreboard stats on the server. A demo contains only what the server sent to the
//! recording client, spread over three sources of differing completeness:
//!
//! - **`CTFPlayerResource` arrays** are sent to every client, SourceTV included, and refreshed
//!   every tenth of a second for kills and deaths, about once a second for the others. Kills,
//!   deaths and points are match totals. Damage, healing, bonus points and the support components
//!   hold the *current round* only and reset when the next round starts, so they are summed across
//!   resets ([`ResourceCounter`]).
//! - **Game events** are complete from the moment recording began, and are the only source for
//!   assists, captures, defenses, destroyed buildings, dominations, revenges, headshots,
//!   backstabs, ubercharges and teleports. They miss whatever happened before recording started,
//!   and some servers do not send `player_chargedeployed` / `player_teleported` to SourceTV, or
//!   the first to their players either.
//! - **`m_ScoreData`** (`DT_TFPlayerScoringDataExclusive` on `CTFPlayer`) holds the server's exact
//!   totals, but it is absent from SourceTV demos, and in POV demos it is only refreshed for other
//!   players when they enter the recorder's PVS. It is used to correct event counts: see
//!   [`StatTracker::observe_score_data`].
//!
//! The game's own rules for what counts are followed where a demo shows them: on Valve
//! matchmaking servers nothing outside a running round counts (humiliation, waiting for players),
//! a game restart discards everything before it, and a reconnecting player starts from 0 on the
//! server but stays one player here. See `GameDetailsAnalyzer::detect_restart` and
//! `MatchState` in the parent module.
//!
//! Kills and deaths are counted from the events too, as the game counts them, one by one
//! (`CMultiplayRules::PlayerKilled`: a kill of an enemy, minus one of a teammate, and no suicide
//! penalty in TF2; [`StatTracker::count_own_kill`]):
//!
//! - The resource shows each a few ticks before or after its event, so not one right before its
//!   player left or the recording ended. Each kill and death of the events is paired with the
//!   resource's count going up, and each kill of a teammate with its kills going down by one, and
//!   those it never showed, as the resource stopped, are added. One it didn't show within
//!   [`SHOWN_WITHIN_TICKS`], while it sent the player's other values, the events had wrong: who's a
//!   teammate goes by the teams the demo shows, which an autobalance changes without an event (a
//!   player's changes as they spawn), so a suicide the game credits to an enemy who's a teammate
//!   by then reads as a kill, where the server takes one away.
//! - A session that began in the demo, after a reconnect, has the events' alone. A server's
//!   plugins can set a player's kills and deaths, and some do for a player who reconnects (the
//!   fixture demo's server gave its two 521 and 265 kills and -1 deaths as they joined a team),
//!   and what one sets then is either the earlier session, which counts already, or wrong. Its
//!   kills are corrected as above all the same: by the kills the resource never showed, and the
//!   falls by one it showed that the events didn't have as kills of teammates. Its deaths aren't,
//!   as a death counts whoever killed, and only a plugin's change hides one: the fixture demo's
//!   server set one player's deaths from -1 to -2048 as they died.
//! - A fall to 0 of the resource's is the server resetting them, which resets the events' too: at
//!   a restart, and for a player alone at the end of waiting for players, which isn't seen as a
//!   restart when nobody else had any yet. A fall of kills from 1 is a kill of a teammate, which
//!   leaves the same as a reset of a player whose events have the 1 kill too.
//!
//! Payload escort points count as captures but are never sent to clients; they are inferred
//! from the points (see [`StatTracker::escort_captures`]).
//!
//! Known gaps: per-round values change at most once per second, so up to a second of damage or
//! healing right before a round's stats reset can be missed. Teleports inferred from props
//! include teleports of players who die while arriving, which the game doesn't count.
//!
//! The server-side definitions (`CTFGameStats`, `CTFGameRules::CalcPlayerScore`) are in
//! `src/game/{server,shared}/tf/` of Valve's Source SDK 2013 repository.

use std::cmp::Ordering;

use tf_demo_parser::demo::sendprop::SendPropIdentifier;

use super::Scoreboard;

/// A per-player array of `CTFPlayerResource` that feeds the scoreboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceStat {
    /// `m_iScore`: the player's frag count, i.e. kills. Match total.
    Kills,
    /// `m_iDeaths`. Match total.
    Deaths,
    /// `m_iTotalScore`: the points shown on the scoreboard. Match total.
    Points,
    /// `m_iDamage`. Current round.
    Damage,
    /// `m_iHealing`. Current round.
    Healing,
    /// `m_iBonusPoints`, in tenths of a scoreboard bonus point. Current round.
    BonusPoints,
    /// `m_iDamageAssist`. Current round.
    DamageAssist,
    /// `m_iHealingAssist`. Current round.
    HealingAssist,
    /// `m_iDamageBlocked`. Current round.
    DamageBlocked,
}

impl ResourceStat {
    const COUNT: usize = 9;

    /// Whether the array holds a match total, rather than a value for the current round
    fn is_match_total(self) -> bool {
        matches!(self, Self::Kills | Self::Deaths | Self::Points)
    }

    /// Map the name of a `CTFPlayerResource` array to the stat it holds.
    pub fn from_array_name(name: &str) -> Option<Self> {
        Some(match name {
            "m_iScore" => Self::Kills,
            "m_iDeaths" => Self::Deaths,
            "m_iTotalScore" => Self::Points,
            "m_iDamage" => Self::Damage,
            "m_iHealing" => Self::Healing,
            "m_iBonusPoints" => Self::BonusPoints,
            "m_iDamageAssist" => Self::DamageAssist,
            "m_iHealingAssist" => Self::HealingAssist,
            "m_iDamageBlocked" => Self::DamageBlocked,
            _ => return None,
        })
    }
}

/// A scoreboard stat that is counted from game events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStat {
    Assists,
    Captures,
    Defenses,
    BuildingsDestroyed,
    Dominations,
    Revenges,
    Headshots,
    Backstabs,
    Ubercharges,
    Teleports,
}

impl EventStat {
    const COUNT: usize = 10;
}

/// The props of `DT_TFPlayerScoringDataExclusive` that hold an event-counted stat
pub const SCORE_DATA_PROPS: [(SendPropIdentifier, EventStat); EventStat::COUNT] = {
    const fn prop(name: &str) -> SendPropIdentifier {
        SendPropIdentifier::new("DT_TFPlayerScoringDataExclusive", name)
    }
    [
        (prop("m_iKillAssists"), EventStat::Assists),
        (prop("m_iCaptures"), EventStat::Captures),
        (prop("m_iDefenses"), EventStat::Defenses),
        (prop("m_iBuildingsDestroyed"), EventStat::BuildingsDestroyed),
        (prop("m_iDominations"), EventStat::Dominations),
        (prop("m_iRevenge"), EventStat::Revenges),
        (prop("m_iHeadshots"), EventStat::Headshots),
        (prop("m_iBackstabs"), EventStat::Backstabs),
        (prop("m_iInvulns"), EventStat::Ubercharges),
        (prop("m_iTeleports"), EventStat::Teleports),
    ]
};

/// The Vaccinator releases its charge in chunks. The game counts an ubercharge for every
/// `weapon_medigun_resist_num_chunks` (default 4) chunks released since the medigun was last
/// reset, which happens when its owner respawns. It fires `player_chargedeployed` for each chunk.
const VACCINATOR_CHUNKS_PER_UBERCHARGE: u32 = 4;

/// Where to take ubercharges and teleports from. SourceTV demos from some servers lack the
/// `player_chargedeployed` and `player_teleported` events; for those, the counts are inferred from
/// medigun and teleporter entity props instead (counted in [`StatTracker::inferred`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StatSources {
    pub infer_ubercharges: bool,
    pub infer_teleports: bool,
    /// Whether the map is a payload map, where pushing the cart scores captures the client
    /// isn't told about (see [`StatTracker::escort_captures`])
    pub infer_escort_captures: bool,
}

/// The sum of `terms`, which stops at `u32::MAX` rather than overflowing: the values come from the
/// demo, and a damaged one can hold anything
fn saturating_sum(terms: impl IntoIterator<Item = u32>) -> u32 {
    terms.into_iter().fold(0, u32::saturating_add)
}

/// A `CTFPlayerResource` value, continued across the player's reconnects.
///
/// Per-round arrays drop to 0 when a round starts; each drop closes a segment whose last value
/// is kept. Match totals are taken as they are, as they can legitimately decrease: the frag count
/// goes down by one for a kill credited on a teammate (`CTeamplayRules::IPointsForKill`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ResourceCounter {
    closed: u32,
    current: u32,
}

impl ResourceCounter {
    fn observe(&mut self, value: u32, sum_across_drops: bool) {
        if sum_across_drops && value < self.current {
            self.closed = self.closed.saturating_add(self.current);
        }
        self.current = value;
    }

    /// Keep the current value, and count the next ones from 0
    fn close_segment(&mut self) {
        self.closed = self.closed.saturating_add(self.current);
        self.current = 0;
    }
}

/// How long the resource takes at most to show a kill or death, or its event to arrive after the
/// resource showed it: the resource sends kills and deaths every tenth of a second (its other
/// values about once a second), and an event can arrive a few ticks after the entities. Over the
/// fixture demo, each showed between 5 ticks before its event and 9 after it.
pub const SHOWN_WITHIN_TICKS: u32 = 66;

/// Changes of a count one way, which the events and the resource each have, until the other has
/// them too
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Pairing {
    /// When the events had those the resource hasn't shown yet
    unshown: Vec<u32>,
    /// How many the resource showed that the events haven't had yet, and when it last did
    ahead: u32,
    ahead_tick: u32,
}

impl Pairing {
    /// The events had one at `tick`. Whether the resource had shown it already.
    fn had(&mut self, tick: u32) -> bool {
        if self.ahead > 0 && tick.saturating_sub(self.ahead_tick) <= SHOWN_WITHIN_TICKS {
            self.ahead -= 1;
            true
        } else {
            self.ahead = 0;
            self.unshown.push(tick);
            false
        }
    }

    /// Pairs up to `count` that the resource showed with those the events had, and says how many
    /// it paired
    fn pair(&mut self, count: usize) -> usize {
        let paired = count.min(self.unshown.len());
        self.unshown.drain(..paired);
        paired
    }

    /// The resource showed `count` at `tick` that the events haven't had yet
    fn show(&mut self, count: usize, tick: u32) {
        if count == 0 {
            return;
        }
        // What it showed long before isn't what the events will have
        if tick.saturating_sub(self.ahead_tick) > SHOWN_WITHIN_TICKS {
            self.ahead = 0;
        }
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        self.ahead = self.ahead.saturating_add(count);
        self.ahead_tick = tick;
    }

    /// Forgets those the events had that the resource would have shown by `tick`, and says how
    /// many it forgot
    fn age(&mut self, tick: u32) -> usize {
        let before = self.unshown.len();
        self.unshown
            .retain(|&at| tick.saturating_sub(at) <= SHOWN_WITHIN_TICKS);
        before - self.unshown.len()
    }
}

/// A player's kills or deaths in a session, as the events have them
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct OwnCount {
    /// What the player has since the session began by the events: those they had, and for kills,
    /// less those the resource never showed and those it took away that the events didn't have as
    /// kills of teammates
    by_events: i64,
    /// The resource's last value, as the server sent it, negative ones included
    server: i64,
    /// The events' kills of enemies, or deaths, and the resource going up
    rises: Pairing,
    /// The events' kills of teammates, and the resource's kills going down by one
    falls: Pairing,
}

impl OwnCount {
    /// The events had one at `tick`: a kill of an enemy, or a death
    fn count(&mut self, tick: u32) {
        self.by_events += 1;
        self.rises.had(tick);
    }

    /// The events had a kill of a teammate at `tick`, which takes one away
    fn count_teamkill(&mut self, tick: u32) {
        // One the resource showed already was taken away then
        if !self.falls.had(tick) {
            self.by_events -= 1;
        }
    }

    /// The resource sent `value` at `tick`, of kills if `kills`
    fn observe(&mut self, value: i64, tick: u32, kills: bool) {
        let last = std::mem::replace(&mut self.server, value);
        let change = usize::try_from(value.abs_diff(last)).unwrap_or(usize::MAX);
        match value.cmp(&last) {
            Ordering::Greater => {
                let paired = self.rises.pair(change);
                self.rises.show(change - paired, tick);
            }
            // The server reset them. A fall of kills from 1 is a kill of a teammate, or a reset of
            // a player whose events have the 1 kill too, which leaves them 0 either way.
            Ordering::Less if value == 0 && !(kills && last == 1) => *self = Self::default(),
            Ordering::Less if kills => {
                let paired = self.falls.pair(change);
                // One the events didn't have as a teamkill: a kill of an enemy, by the teams the
                // demo shows, which the resource takes from the events by never showing it, or
                // one whose event is still to come. A fall by more is a plugin's, as deaths going
                // down are.
                if change == 1 && paired == 0 {
                    self.falls.show(1, tick);
                    self.by_events -= 1;
                }
            }
            _ => {}
        }
    }

    /// Forgets what the events had that the resource would have shown by `tick`. Of kills, the
    /// server didn't count those, which the teams the demo shows had wrong. A death counts whoever
    /// killed, and only a plugin's change hides one (see the module docs).
    fn age(&mut self, tick: u32, kills: bool) {
        let rises = i64::try_from(self.rises.age(tick)).unwrap_or(i64::MAX);
        let falls = i64::try_from(self.falls.age(tick)).unwrap_or(i64::MAX);
        if kills {
            self.by_events = self.by_events.saturating_sub(rises).saturating_add(falls);
        }
    }

    /// What the events had that the resource hasn't shown: kills or deaths, less kills of
    /// teammates
    fn unshown(&self) -> i64 {
        let count = |pairing: &Pairing| i64::try_from(pairing.unshown.len()).unwrap_or(i64::MAX);
        count(&self.rises) - count(&self.falls)
    }
}

/// The stats that `StatTracker::own` counts from the events too, in its order
const OWN_STATS: [ResourceStat; 2] = [ResourceStat::Kills, ResourceStat::Deaths];

/// Its index in `StatTracker::own`, for kills and deaths
fn own_index(stat: ResourceStat) -> Option<usize> {
    OWN_STATS.iter().position(|&own| own == stat)
}

/// Event-counted stats of one player, from one source
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Counts {
    stats: [u32; EventStat::COUNT],
    /// Vaccinator chunks released since the player last spawned
    vaccinator_chunks_this_life: u32,
}

impl Counts {
    pub fn count(&mut self, stat: EventStat) {
        self.add(stat, 1);
    }

    pub fn add(&mut self, stat: EventStat, amount: u32) {
        let count = &mut self.stats[stat as usize];
        *count = count.saturating_add(amount);
    }

    /// Count a released Vaccinator chunk
    pub fn count_vaccinator_chunk(&mut self) {
        self.vaccinator_chunks_this_life += 1;
        if self
            .vaccinator_chunks_this_life
            .is_multiple_of(VACCINATOR_CHUNKS_PER_UBERCHARGE)
        {
            self.count(EventStat::Ubercharges);
        }
    }

    fn get(&self, stat: EventStat) -> u32 {
        self.stats[stat as usize]
    }
}

/// All stat sources of one player, accumulated over the demo.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StatTracker {
    resource: [ResourceCounter; ResourceStat::COUNT],
    /// Resource values the scoreboard doesn't count: on matchmaking servers, kills and deaths
    /// outside a running round (see [`StatTracker::count_uncounted`])
    uncounted: [u32; ResourceStat::COUNT],
    /// Counted from game events
    pub events: Counts,
    /// Inferred from entity props, for demos without the events (see [`StatSources`])
    pub inferred: Counts,
    /// Largest `server value - event count` seen in a `m_ScoreData` snapshot.
    deficits: [Option<i64>; EventStat::COUNT],
    /// Whether the player already had points when the recording started, so their stats from
    /// before it are missing from the events (until the game restarts)
    missed_stats_before_recording: bool,
    /// The session's kills and deaths by the events, by [`own_index`] (see the module docs)
    own: [OwnCount; OWN_STATS.len()],
    /// Whether the session's kills and deaths are the events' alone, rather than at least the
    /// resource's: one that began in the demo, after a reconnect
    own_only: bool,
}

impl StatTracker {
    /// A value of the resource, as the server sent it at `tick`
    pub fn observe_resource(&mut self, stat: ResourceStat, value: i64, tick: u32) {
        if let Some(own) = self.own_mut(stat) {
            own.observe(value, tick, stat == ResourceStat::Kills);
        }
        // The resource sends each player's values together
        for (own, stat) in self.own.iter_mut().zip(OWN_STATS) {
            own.age(tick, stat == ResourceStat::Kills);
        }
        let value = u32::try_from(value).unwrap_or_default();
        self.resource[stat as usize].observe(value, !stat.is_match_total());
    }

    /// A value of the first `CTFPlayerResource` update of the demo, which has every value: what
    /// the player had when the recording started, which the events didn't have. Later updates
    /// can't tell: a player who joins during the demo only shows up with their first point,
    /// because values equal to the baseline (0) aren't sent.
    pub fn observe_first_update(&mut self, stat: ResourceStat, value: i64) {
        if stat == ResourceStat::Points {
            self.missed_stats_before_recording = value > 0;
        }
        if let Some(own) = self.own_mut(stat) {
            own.server = value;
        }
    }

    /// The session's count of `stat` by the events, for kills and deaths
    fn own_mut(&mut self, stat: ResourceStat) -> Option<&mut OwnCount> {
        own_index(stat).and_then(|own| self.own.get_mut(own))
    }

    /// The player made a kill at `tick`, of an enemy, or of a teammate, which takes a kill away,
    /// as `CTeamplayRules::IPointsForKill` has it. A suicide isn't one: TF2 has no
    /// `UseSuicidePenalty`. Whether the scoreboard counts it or not, as the resource does.
    pub fn count_own_kill(&mut self, of_teammate: bool, tick: u32) {
        let Some(kills) = self.own_mut(ResourceStat::Kills) else {
            return;
        };
        if of_teammate {
            kills.count_teamkill(tick);
        } else {
            kills.count(tick);
        }
    }

    /// The player died at `tick`, whether the scoreboard counts it or not, as the resource does
    pub fn count_own_death(&mut self, tick: u32) {
        if let Some(deaths) = self.own_mut(ResourceStat::Deaths) {
            deaths.count(tick);
        }
    }

    /// A stat in the current session, as the resource last showed it: the server's, which
    /// `GameDetailsAnalyzer::detect_restart` sees it reset
    pub fn resource_value(&self, stat: ResourceStat) -> u32 {
        self.resource[stat as usize].current
    }

    /// A stat in the current session, as the scoreboard has it. Kills and deaths are the events'
    /// when the session takes them alone, else the resource's and those of the events it didn't
    /// show yet.
    fn current_resource(&self, stat: ResourceStat) -> u32 {
        let resource = self.resource_value(stat);
        let count = match own_index(stat).and_then(|own| self.own.get(own)) {
            Some(own) if self.own_only => own.by_events,
            Some(own) => i64::from(resource).saturating_add(own.unshown()),
            None => return resource,
        };
        u32::try_from(count.max(0)).unwrap_or(u32::MAX)
    }

    /// The player reconnected. The server starts their stats from 0 again,
    /// in what is to us the same player, and the events count their kills and deaths alone.
    pub fn start_new_session(&mut self) {
        for stat in OWN_STATS {
            self.resource[stat as usize].current = self.current_resource(stat);
        }
        for counter in &mut self.resource {
            counter.close_segment();
        }
        self.own = Default::default();
        self.own_only = true;
    }

    /// The server reset the player's stats, for example when the game restarts after
    /// waiting for players. Nothing from before counts any more.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The player spawned: their medigun's chunk count starts over
    pub fn handle_spawn(&mut self) {
        self.events.vaccinator_chunks_this_life = 0;
        self.inferred.vaccinator_chunks_this_life = 0;
    }

    /// Record a resource value increase the game doesn't count on the scoreboard.
    ///
    /// On matchmaking servers, `CTFGameStats::IncrementStat` ignores everything that happens
    /// outside a running round (humiliation after a round win, waiting for players), while the
    /// frag and death counts in `CTFPlayerResource` still go up.
    pub fn count_uncounted(&mut self, stat: ResourceStat) {
        self.uncounted[stat as usize] += 1;
    }

    /// Record the server's value of an event-counted stat, from a `m_ScoreData` snapshot.
    ///
    /// The difference to the event count is what the events missed: stats from before recording
    /// started, and points the client is never told about, like payload escort points (which
    /// count as captures). The largest difference seen is kept, because snapshots trail the
    /// events by a few ticks and so only ever *under*state the difference.
    pub fn observe_score_data(&mut self, stat: EventStat, server_value: u32) {
        let deficit = i64::from(server_value) - i64::from(self.events.get(stat));
        let slot = &mut self.deficits[stat as usize];
        *slot = Some(slot.map_or(deficit, |old| old.max(deficit)));
    }

    /// [`Self::observe_score_data`] for stats saved at the end of a round, with a snapshot from
    /// before it that was compared after: it raises the correction, but never makes it negative.
    ///
    /// A first snapshot below the event count (one whose update trails an event of the round's
    /// last ticks) would set a negative one, which the live stats heal with the next snapshot, but
    /// saved stats never see another; the round would lose the event to the one after.
    pub fn observe_score_data_after_the_end(&mut self, stat: EventStat, server_value: u32) {
        let deficit = i64::from(server_value) - i64::from(self.events.get(stat));
        let slot = &mut self.deficits[stat as usize];
        *slot = Some(slot.map_or(deficit.max(0), |old| old.max(deficit)));
    }

    fn resource(&self, stat: ResourceStat) -> u32 {
        self.resource[stat as usize]
            .closed
            .saturating_add(self.current_resource(stat))
            .saturating_sub(self.uncounted[stat as usize])
    }

    fn event(&self, stat: EventStat, sources: StatSources) -> u32 {
        match stat {
            EventStat::Ubercharges if sources.infer_ubercharges => self.inferred.get(stat),
            EventStat::Teleports if sources.infer_teleports => self.inferred.get(stat),
            _ => {
                let count = i64::from(self.events.get(stat));
                let corrected = count + self.deficits[stat as usize].unwrap_or(0);

                u32::try_from(corrected.max(0)).unwrap_or(u32::MAX)
            }
        }
    }

    /// Captures from pushing the payload cart, which the client is never told about
    /// (`player_escort_score` isn't networked), inferred from the points.
    ///
    /// Points are a fixed function of the other stats (`CTFGameRules::CalcPlayerScore`), each
    /// term rounded down separately. Whatever the other stats don't explain was scored by pushing
    /// the cart, at 2 points per capture. Rounding down keeps a stat that is short by one point
    /// (e.g. damage from the last second of a round) from adding a capture. Only valid if all of
    /// the player's stats were recorded; points from before the demo would count as captures.
    fn escort_captures(&self, scoreboard: &Scoreboard) -> u32 {
        let per_600 = |stat| self.resource(stat) / 600;
        let explained = saturating_sum([
            scoreboard.kills,
            scoreboard.captures.saturating_mul(2),
            scoreboard.defenses,
            scoreboard.buildings_destroyed,
            scoreboard.headshots / 2,
            scoreboard.backstabs,
            scoreboard.assists / 2,
            scoreboard.teleports / 2,
            scoreboard.ubercharges,
            scoreboard.revenges,
            scoreboard.bonus_points,
            per_600(ResourceStat::Healing),
            per_600(ResourceStat::Damage),
            per_600(ResourceStat::DamageAssist),
            per_600(ResourceStat::HealingAssist),
            per_600(ResourceStat::DamageBlocked),
        ]);

        scoreboard.points.saturating_sub(explained) / 2
    }

    pub fn scoreboard(&self, sources: StatSources) -> Scoreboard {
        let mut scoreboard = self.counted_scoreboard(sources);

        if sources.infer_escort_captures && !self.missed_stats_before_recording {
            scoreboard.captures = scoreboard
                .captures
                .saturating_add(self.escort_captures(&scoreboard));
        }

        scoreboard
    }

    /// The scoreboard from the stats that were observed, without inferred escort captures
    fn counted_scoreboard(&self, sources: StatSources) -> Scoreboard {
        let bonus = self.resource(ResourceStat::BonusPoints);

        Scoreboard {
            points: self.resource(ResourceStat::Points),
            kills: self.resource(ResourceStat::Kills),
            assists: self.event(EventStat::Assists, sources),
            deaths: self.resource(ResourceStat::Deaths),
            buildings_destroyed: self.event(EventStat::BuildingsDestroyed, sources),
            captures: self.event(EventStat::Captures, sources),
            defenses: self.event(EventStat::Defenses, sources),
            dominations: self.event(EventStat::Dominations, sources),
            revenges: self.event(EventStat::Revenges, sources),
            ubercharges: self.event(EventStat::Ubercharges, sources),
            headshots: self.event(EventStat::Headshots, sources),
            teleports: self.event(EventStat::Teleports, sources),
            healing: self.resource(ResourceStat::Healing),
            backstabs: self.event(EventStat::Backstabs, sources),
            // The scoreboard shows bonus points divided by TF_SCORE_BONUS_POINT_DIVISOR,
            // and support is CTFGameRules::CalcPlayerSupportScore.
            bonus_points: bonus / 10,
            support: saturating_sum([
                self.resource(ResourceStat::DamageAssist),
                self.resource(ResourceStat::HealingAssist),
                self.resource(ResourceStat::DamageBlocked),
                bonus.saturating_mul(25),
            ]),
            damage_dealt: self.resource(ResourceStat::Damage),
        }
    }
}

impl Scoreboard {
    /// The stats gained since `earlier`, a scoreboard of the same player taken before this one.
    pub(crate) fn since(&self, earlier: &Self) -> Self {
        Self {
            points: self.points.saturating_sub(earlier.points),
            kills: self.kills.saturating_sub(earlier.kills),
            assists: self.assists.saturating_sub(earlier.assists),
            deaths: self.deaths.saturating_sub(earlier.deaths),
            buildings_destroyed: self
                .buildings_destroyed
                .saturating_sub(earlier.buildings_destroyed),
            captures: self.captures.saturating_sub(earlier.captures),
            defenses: self.defenses.saturating_sub(earlier.defenses),
            dominations: self.dominations.saturating_sub(earlier.dominations),
            revenges: self.revenges.saturating_sub(earlier.revenges),
            ubercharges: self.ubercharges.saturating_sub(earlier.ubercharges),
            headshots: self.headshots.saturating_sub(earlier.headshots),
            teleports: self.teleports.saturating_sub(earlier.teleports),
            healing: self.healing.saturating_sub(earlier.healing),
            backstabs: self.backstabs.saturating_sub(earlier.backstabs),
            bonus_points: self.bonus_points.saturating_sub(earlier.bonus_points),
            support: self.support.saturating_sub(earlier.support),
            damage_dealt: self.damage_dealt.saturating_sub(earlier.damage_dealt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_round_resource_values_are_summed_across_resets() {
        let mut stats = StatTracker::default();

        for damage in [0, 120, 574, 0, 69, 300] {
            stats.observe_resource(ResourceStat::Damage, damage, 0);
        }

        assert_eq!(stats.scoreboard(StatSources::default()).damage_dealt, 874);
    }

    #[test]
    fn kills_and_deaths_are_the_resources_and_what_it_never_showed() {
        let mut stats = StatTracker::default();
        // What the player had when the recording started
        for (stat, value) in [(ResourceStat::Kills, 5), (ResourceStat::Deaths, 2)] {
            stats.observe_first_update(stat, value);
            stats.observe_resource(stat, value, 0);
        }
        // The resource a few ticks after an event, and a few before one
        stats.count_own_kill(false, 100);
        stats.observe_resource(ResourceStat::Kills, 6, 104);
        stats.observe_resource(ResourceStat::Deaths, 3, 200);
        stats.count_own_death(205);
        // A teammate's suicide credited to the player as an enemy's, of which the server takes a
        // kill away, and which the resource never shows while it sends the player's other values
        stats.observe_resource(ResourceStat::Kills, 5, 296);
        stats.count_own_kill(false, 300);
        stats.observe_resource(ResourceStat::Damage, 900, 400);
        // Right before they left, or the recording ended
        stats.count_own_death(500);

        let scoreboard = stats.scoreboard(StatSources::default());
        assert_eq!((scoreboard.kills, scoreboard.deaths), (5, 4));
    }

    #[test]
    fn a_session_that_began_in_the_demo_has_the_events_kills_and_deaths() {
        let mut stats = StatTracker::default();
        stats.observe_resource(ResourceStat::Kills, 10, 0);
        stats.observe_resource(ResourceStat::Deaths, 4, 0);
        // Died, and timed out before the resource showed it
        stats.count_own_death(100);

        stats.start_new_session();
        // What a plugin set as the player joined a team
        stats.observe_resource(ResourceStat::Kills, 521, 200);
        stats.observe_resource(ResourceStat::Deaths, -1, 200);
        stats.count_own_kill(false, 300);
        stats.count_own_kill(false, 400);
        stats.observe_resource(ResourceStat::Kills, 523, 404);
        // From -1 to 0 is a death, not the server resetting them
        stats.count_own_death(500);
        stats.observe_resource(ResourceStat::Deaths, 0, 504);
        // A teammate's death takes a kill away
        stats.count_own_kill(true, 600);
        stats.observe_resource(ResourceStat::Kills, 522, 604);
        // As the resource would, while the scoreboard doesn't count
        stats.count_own_kill(false, 700);
        stats.observe_resource(ResourceStat::Kills, 523, 704);
        stats.count_uncounted(ResourceStat::Kills);
        let scoreboard = stats.scoreboard(StatSources::default());
        assert_eq!((scoreboard.kills, scoreboard.deaths), (10 + 1, 4 + 1 + 1));

        // The server resetting them, as the end of waiting for players does when nobody else had
        // any
        stats.count_own_death(800);
        stats.observe_resource(ResourceStat::Deaths, 1, 804);
        stats.observe_resource(ResourceStat::Deaths, 0, 900);
        stats.count_own_death(1000);
        assert_eq!(stats.scoreboard(StatSources::default()).deaths, 4 + 1 + 1);

        // After a restart, which sets everyone's to 0, the resource has them again
        stats.reset();
        stats.count_own_kill(false, 1100);
        stats.observe_resource(ResourceStat::Kills, 1, 1102);
        stats.observe_resource(ResourceStat::Kills, 2, 1200);
        stats.count_own_kill(false, 1203);
        assert_eq!(stats.scoreboard(StatSources::default()).kills, 2);
    }

    /// The player's kills, by the events, the resource showing each 4 ticks later
    fn kills_at(stats: &mut StatTracker, ticks: impl IntoIterator<Item = u32>) {
        for (kills, tick) in (1..).zip(ticks) {
            stats.count_own_kill(false, tick);
            stats.observe_resource(ResourceStat::Kills, kills, tick + 4);
        }
    }

    /// The same for a player in their first session, and for one who reconnected, whose kills
    /// are the events' alone
    #[test]
    fn a_kill_of_a_teammate_takes_one_away_whichever_comes_first() {
        for reconnected in [false, true] {
            let mut stats = StatTracker::default();
            if reconnected {
                stats.start_new_session();
            }
            kills_at(&mut stats, [100]);
            // The resource first: from 1 to 0 isn't the server resetting them
            stats.observe_resource(ResourceStat::Kills, 0, 200);
            stats.count_own_kill(true, 203);
            stats.count_own_kill(false, 300);
            stats.observe_resource(ResourceStat::Kills, 1, 304);
            assert_eq!(stats.scoreboard(StatSources::default()).kills, 1);

            // The event first
            stats.count_own_kill(true, 400);
            stats.observe_resource(ResourceStat::Kills, 0, 404);
            stats.count_own_kill(false, 500);
            stats.observe_resource(ResourceStat::Kills, 1, 504);
            stats.observe_resource(ResourceStat::Damage, 900, 600);
            assert_eq!(
                stats.scoreboard(StatSources::default()).kills,
                1,
                "{reconnected}"
            );
        }
    }

    #[test]
    fn a_kill_the_server_took_away_is_taken_away_whatever_the_events_say() {
        for reconnected in [false, true] {
            let mut stats = StatTracker::default();
            if reconnected {
                stats.start_new_session();
            }
            kills_at(&mut stats, [100, 200, 300]);
            // Autobalanced without an event, the player is credited with the suicide of an enemy
            // who's a teammate by then: the events have a kill, and the server takes one away
            stats.count_own_kill(false, 400);
            stats.observe_resource(ResourceStat::Kills, 2, 404);
            // The resource sends the player's other values, and never shows the kill
            stats.observe_resource(ResourceStat::Damage, 900, 500);
            assert_eq!(
                stats.scoreboard(StatSources::default()).kills,
                2,
                "{reconnected}"
            );

            // The resource first
            stats.observe_resource(ResourceStat::Kills, 1, 600);
            stats.count_own_kill(false, 603);
            stats.observe_resource(ResourceStat::Damage, 1000, 700);
            assert_eq!(
                stats.scoreboard(StatSources::default()).kills,
                1,
                "{reconnected}"
            );
        }
    }

    #[test]
    fn score_data_adds_what_events_missed() {
        let mut stats = StatTracker::default();

        // Recording started after the player had already captured twice.
        stats.observe_score_data(EventStat::Captures, 2);
        stats.events.count(EventStat::Captures);
        stats.observe_score_data(EventStat::Captures, 3);
        stats.events.count(EventStat::Captures);

        assert_eq!(stats.scoreboard(StatSources::default()).captures, 4);
    }

    #[test]
    fn lagging_score_data_does_not_lower_the_count() {
        let mut stats = StatTracker::default();

        stats.events.count(EventStat::Backstabs);
        stats.observe_score_data(EventStat::Backstabs, 1);
        stats.events.count(EventStat::Backstabs);
        // The snapshot was taken before the server processed the second backstab.
        stats.observe_score_data(EventStat::Backstabs, 1);

        assert_eq!(stats.scoreboard(StatSources::default()).backstabs, 2);
    }

    #[test]
    fn vaccinator_chunks_count_as_a_quarter_ubercharge() {
        let mut stats = StatTracker::default();
        stats.events.count(EventStat::Ubercharges);
        for _ in 0..9 {
            stats.events.count_vaccinator_chunk();
        }

        assert_eq!(stats.scoreboard(StatSources::default()).ubercharges, 1 + 2);
    }

    #[test]
    fn vaccinator_chunks_are_counted_per_life() {
        let mut stats = StatTracker::default();
        for _ in 0..3 {
            stats.events.count_vaccinator_chunk();
        }
        stats.handle_spawn();
        for _ in 0..3 {
            stats.events.count_vaccinator_chunk();
        }

        assert_eq!(stats.scoreboard(StatSources::default()).ubercharges, 0);
    }

    #[test]
    fn a_kill_credited_on_a_teammate_lowers_kills() {
        let mut stats = StatTracker::default();
        stats.observe_resource(ResourceStat::Kills, 11, 0);
        stats.observe_resource(ResourceStat::Kills, 10, 0);

        assert_eq!(stats.scoreboard(StatSources::default()).kills, 10);
    }

    #[test]
    fn a_new_session_adds_to_the_previous_one() {
        let mut stats = StatTracker::default();
        stats.observe_resource(ResourceStat::Points, 10, 0);
        stats.start_new_session();
        stats.observe_resource(ResourceStat::Points, 0, 0);
        stats.observe_resource(ResourceStat::Points, 4, 0);

        assert_eq!(stats.scoreboard(StatSources::default()).points, 14);
    }

    #[test]
    fn uncounted_kills_and_deaths_are_subtracted() {
        let mut stats = StatTracker::default();
        stats.observe_resource(ResourceStat::Kills, 20, 0);
        stats.observe_resource(ResourceStat::Deaths, 5, 0);
        for _ in 0..3 {
            stats.count_uncounted(ResourceStat::Kills);
        }
        stats.count_uncounted(ResourceStat::Deaths);

        let scoreboard = stats.scoreboard(StatSources::default());

        assert_eq!(scoreboard.kills, 17);
        assert_eq!(scoreboard.deaths, 4);
    }

    #[test]
    fn escort_captures_are_inferred_from_points() {
        let mut stats = StatTracker::default();
        for (stat, value) in [
            (ResourceStat::Kills, 10),
            (ResourceStat::Damage, 4321),
            // 10 for kills, 7 for damage, 1 for the capture below, 3 x 2 for escort points
            (ResourceStat::Points, 10 + 7 + 2 + 6),
        ] {
            stats.observe_resource(stat, value, 0);
        }
        stats.events.count(EventStat::Captures);

        let payload = StatSources {
            infer_escort_captures: true,
            ..StatSources::default()
        };

        assert_eq!(stats.scoreboard(StatSources::default()).captures, 1);
        assert_eq!(stats.scoreboard(payload).captures, 1 + 3);
    }

    #[test]
    fn escort_captures_need_the_whole_match_recorded() {
        let mut stats = StatTracker::default();
        // The player already had points when recording started
        stats.observe_first_update(ResourceStat::Points, 30);
        stats.observe_resource(ResourceStat::Points, 30, 0);

        let payload = StatSources {
            infer_escort_captures: true,
            ..StatSources::default()
        };

        assert_eq!(stats.scoreboard(payload).captures, 0);
    }

    #[test]
    fn inferred_counts_are_used_only_when_requested() {
        let mut stats = StatTracker::default();
        stats.events.count(EventStat::Ubercharges);
        stats.inferred.add(EventStat::Ubercharges, 3);

        let inferred = StatSources {
            infer_ubercharges: true,
            ..StatSources::default()
        };

        assert_eq!(stats.scoreboard(StatSources::default()).ubercharges, 1);
        assert_eq!(stats.scoreboard(inferred).ubercharges, 3);
    }

    #[test]
    fn bonus_points_and_support_follow_the_game_formulas() {
        let mut stats = StatTracker::default();
        stats.observe_resource(ResourceStat::BonusPoints, 45, 0);
        stats.observe_resource(ResourceStat::DamageAssist, 100, 0);
        stats.observe_resource(ResourceStat::HealingAssist, 20, 0);
        stats.observe_resource(ResourceStat::DamageBlocked, 3, 0);

        let scoreboard = stats.scoreboard(StatSources::default());

        assert_eq!(scoreboard.bonus_points, 4);
        assert_eq!(scoreboard.support, 100 + 20 + 3 + 45 * 25);
    }
}
