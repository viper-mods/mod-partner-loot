//! Loot Command: the partner scans, runs to and bags nearby cash pickups, smashed jewelry cases and
//! store valuables, then regroups.
//!
//! Mechanisms (GTA VI 1.0.2.1): `Game::nearby_objects` + `Object::is_pickup` (`PICKUP_COMPONENT`),
//! the player's `Entity::interior` and the objects' `Entity::health` for smashed or intact display
//! cases and registers;
//! `Ped::go_to` / `follow` / `face` / `turn_to` / `clear_tasks` and `TASK_CROUCH`
//! (`0x6794_53DC_5EB4_A040`) for the partner; `viper_rt::engine::delete_object` for bagged pickups
//! and `Ped::give_cash` for the payout.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use viper::commands::Args;
use viper::{Gait, Game, Object, Ped, Result, ScriptHandle, Vec3};
use viper_rt::command as raw_cmd;
use viper_rt::engine;
use viper_rt::layout::game as g_layout;

use crate::partner::{self, Partner, Role, Search};

/// Scan radius presets (metres).
pub const RADIUS_PRESETS: [f32; 4] = [20.0, 35.0, 50.0, 60.0];
const DEFAULT_RADIUS_IDX: usize = 1; // 35 m

// State machine timing and distances.
const ARRIVAL_DIST_M: f32 = 1.8;
const COUNTER_REACH_DIST_M: f32 = 3.2;
const STUCK_TIMEOUT_MS: u64 = 6_000;
const NAV_REISSUE_MS: u64 = 2_000;
const CROUCH_DELAY_MS: u64 = 300;
const CROUCH_TASK_MS: i32 = 850;
const GRAB_DURATION_MS: u64 = 1_200;
const REGROUP_DONE_DIST_M: f32 = 4.0;
const REGROUP_TIMEOUT_MS: u64 = 8_000;
const AUTO_LOOT_COOLDOWN_MS: u64 = 15_000;
const MAX_LOOTED_HISTORY: usize = 512;
const MAX_STORE_PROPS_PER_SWEEP: usize = 10;
const MAX_VERTICAL_DELTA_M: f32 = 2.2;
/// Indoors, props count only this close to the player (horizontally): a store's own counters and
/// cases, not the next building's.
const INDOOR_PROP_RANGE_M: f32 = 15.0;
/// Objects looked at per scan, nearest first.
const MAX_SCAN_OBJECTS: usize = 256;

// Store keys (unchanged from Partner Loot Command 0.1.0).
const STORE_AUTO_LOOT: &str = "partner_loot.auto_loot";
const STORE_RADIUS_IDX: &str = "partner_loot.radius_idx";
const STORE_SPEED_IDX: &str = "partner_loot.speed_idx";

/// A live world object: `(entity_address, pool_slot_and_gen)`.
type EntityKey = (usize, u32);

/// Lower = picked first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LootTier {
    /// A world pickup (`PICKUP_COMPONENT != 0`: cash bundles, money bags, heist loot).
    Pickup = 0,
    /// A damaged destructible display case or register in the player's interior.
    SmashedDisplay = 1,
    /// An intact destructible display case, register, safe or tray in the player's interior.
    StoreProp = 2,
}

impl LootTier {
    fn label(self, model_hash: u64) -> &'static str {
        match self {
            LootTier::Pickup => ["Cash Bundle", "Money Bag", "Valuable Loot"][(model_hash as usize) % 3],
            LootTier::SmashedDisplay => ["Jewelry", "Gems & Watches", "Display Case Loot"][(model_hash as usize) % 3],
            LootTier::StoreProp => ["Register Cash", "Store Valuables", "Safe / Tray Loot"][(model_hash as usize) % 3],
        }
    }

    /// Payout in dollars for this tier and object (deterministic).
    fn payout(self, model_hash: u64, slot: u32) -> u32 {
        let mix = (model_hash as u32)
            .wrapping_mul(0x9E37_79B1)
            .wrapping_add(slot.wrapping_mul(0x85EB_CA6B));
        let step = ((mix >> 12) % 13) * 50; // 0..=600 in $50 steps
        match self {
            LootTier::Pickup => 550 + step,          // $550 .. $1,150
            LootTier::SmashedDisplay => 850 + step,  // $850 .. $1,450
            LootTier::StoreProp => 350 + (step / 2), // $350 .. $650
        }
    }
}

/// What the scan needs to know about one object, without engine pointers (host-testable).
///
/// There is no interior per object: asking the game for an object's interior gives the object a
/// script handle, and handles are never freed. A store holds hundreds of props, the game's
/// script handle pool ran out and the game stopped on its assert (0x80000003). Indoors, a prop
/// counts when it is on the player's floor and within [`INDOOR_PROP_RANGE_M`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct CandidateInput {
    key: EntityKey,
    model_hash: u64,
    pos: Vec3,
    is_pickup: bool,
    health: f32,
    max_health: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LootTarget {
    key: EntityKey,
    model_hash: u64,
    pos: Vec3,
    tier: LootTier,
    payout: u32,
    dist_from_partner: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveSpeed {
    Jog,
    Sprint,
}

impl MoveSpeed {
    fn from_idx(idx: usize) -> Self {
        if idx == 0 { Self::Jog } else { Self::Sprint }
    }
    fn as_idx(self) -> usize {
        match self {
            Self::Jog => 0,
            Self::Sprint => 1,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Jog => "Jog",
            Self::Sprint => "Sprint",
        }
    }
    fn gait(self) -> Gait {
        match self {
            Self::Jog => Gait::Run,
            Self::Sprint => Gait::Sprint,
        }
    }
    fn toggle(self) -> Self {
        match self {
            Self::Jog => Self::Sprint,
            Self::Sprint => Self::Jog,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PartnerInfo {
    handle: ScriptHandle,
    pub role: Role,
    pub distance: f32,
}

impl PartnerInfo {
    fn of(p: &Partner<'_>) -> Option<Self> {
        Some(Self { handle: p.ped.handle().ok()?, role: p.role, distance: p.distance })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    MovingToTarget { target: LootTarget, started_ms: u64, last_reissue_ms: u64 },
    Grabbing { target: LootTarget, started_ms: u64, crouched: bool, cash_before: u32 },
    Regrouping { started_ms: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MoveProgress {
    KeepMoving,
    ReissueNav,
    Arrived,
    TimedOutReachable,
    TimedOutSkip,
}

/// Has the partner arrived, does the nav task need reissuing, or did it time out?
fn evaluate_move_progress(dist_m: f32, elapsed_ms: u64, since_reissue_ms: u64) -> MoveProgress {
    if dist_m <= ARRIVAL_DIST_M {
        return MoveProgress::Arrived;
    }
    if elapsed_ms >= STUCK_TIMEOUT_MS {
        return if dist_m <= COUNTER_REACH_DIST_M { MoveProgress::TimedOutReachable } else { MoveProgress::TimedOutSkip };
    }
    if since_reissue_ms >= NAV_REISSUE_MS {
        return MoveProgress::ReissueNav;
    }
    MoveProgress::KeepMoving
}

/// One object as a [`LootTarget`], or `None` if looted, out of range, on another floor or not loot.
fn classify_loot_candidate(
    cand: &CandidateInput,
    player_pos: Vec3,
    partner_pos: Vec3,
    player_interior: Option<u32>,
    scan_radius: f32,
    looted: &BTreeSet<EntityKey>,
) -> Option<LootTarget> {
    if looted.contains(&cand.key) || !cand.pos.is_finite() || player_pos.distance(cand.pos) > scan_radius {
        return None;
    }
    let tier = if cand.is_pickup {
        LootTier::Pickup
    } else {
        // Outdoors: real pickups only, never street props.
        player_interior?;
        // Inside: only destructible props near the player and on the same floor.
        let (dx, dy) = (cand.pos.x - player_pos.x, cand.pos.y - player_pos.y);
        if dx * dx + dy * dy > INDOOR_PROP_RANGE_M * INDOOR_PROP_RANGE_M
            || (cand.pos.z - player_pos.z).abs() > MAX_VERTICAL_DELTA_M
        {
            return None;
        }
        if cand.max_health > 0.0 && cand.health < cand.max_health {
            LootTier::SmashedDisplay
        } else if cand.max_health > 0.0 && cand.max_health <= 1000.0 {
            LootTier::StoreProp
        } else {
            return None;
        }
    };
    Some(LootTarget {
        key: cand.key,
        model_hash: cand.model_hash,
        pos: cand.pos,
        tier,
        payout: tier.payout(cand.model_hash, cand.key.1),
        dist_from_partner: partner_pos.distance(cand.pos),
    })
}

/// Filters and orders the targets: pickups, then smashed displays, then store props (at most
/// [`MAX_STORE_PROPS_PER_SWEEP`]), each closest to the partner first.
fn build_loot_queue(
    candidates: &[CandidateInput],
    player_pos: Vec3,
    partner_pos: Vec3,
    player_interior: Option<u32>,
    scan_radius: f32,
    looted: &BTreeSet<EntityKey>,
) -> Vec<LootTarget> {
    let mut out: Vec<LootTarget> = candidates
        .iter()
        .filter_map(|c| classify_loot_candidate(c, player_pos, partner_pos, player_interior, scan_radius, looted))
        .collect();
    out.sort_by(|a, b| a.tier.cmp(&b.tier).then_with(|| a.dist_from_partner.total_cmp(&b.dist_from_partner)));
    let mut store_props_kept = 0usize;
    out.retain(|t| {
        if t.tier == LootTier::StoreProp {
            if store_props_kept >= MAX_STORE_PROPS_PER_SWEEP {
                return false;
            }
            store_props_kept += 1;
        }
        true
    });
    out
}

/// `1250` -> `"$1,250"`.
pub fn format_dollars(amount: u64) -> String {
    let digits = format!("{amount}");
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3 + 1);
    out.push('$');
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// RAGE heading (radians, 0 = +Y north, counter-clockwise) from `from` toward `to`.
fn heading_toward(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    if dx * dx + dy * dy < 1e-6 {
        return 0.0;
    }
    atan2_approx(-dx, dy)
}

/// `atan2(y, x)` without libm (error under 0.005 rad).
fn atan2_approx(y: f32, x: f32) -> f32 {
    use core::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    if x == 0.0 {
        return if y > 0.0 {
            FRAC_PI_2
        } else if y < 0.0 {
            -FRAC_PI_2
        } else {
            0.0
        };
    }
    let (abs_y, abs_x) = (y.abs(), x.abs());
    let (a, base) = if abs_x >= abs_y {
        let z = abs_y / abs_x;
        (z * (FRAC_PI_4 + 0.273 * (1.0 - z)), 0.0)
    } else {
        let z = abs_x / abs_y;
        (-(z * (FRAC_PI_4 + 0.273 * (1.0 - z))), FRAC_PI_2)
    };
    let ang = base + a;
    if x >= 0.0 {
        if y >= 0.0 { ang } else { -ang }
    } else if y >= 0.0 {
        PI - ang
    } else {
        ang - PI
    }
}

// --- State ------------------------------------------------------------------------------------------

pub struct LootState {
    pub auto_loot: bool,
    pub radius_idx: usize,
    pub move_speed: MoveSpeed,

    phase: Phase,
    pub active_partner: Option<PartnerInfo>,
    remaining_targets: usize,

    looted_keys: BTreeSet<EntityKey>,
    looted_order: Vec<EntityKey>,

    pub session_items_looted: u32,
    pub session_total_cash: u64,

    last_auto_trigger_ms: u64,
}

impl LootState {
    pub fn new() -> Self {
        Self {
            auto_loot: false,
            radius_idx: DEFAULT_RADIUS_IDX,
            move_speed: MoveSpeed::Sprint,
            phase: Phase::Idle,
            active_partner: None,
            remaining_targets: 0,
            looted_keys: BTreeSet::new(),
            looted_order: Vec::new(),
            session_items_looted: 0,
            session_total_cash: 0,
            last_auto_trigger_ms: 0,
        }
    }

    pub fn radius(&self) -> f32 {
        RADIUS_PRESETS[self.radius_idx.min(RADIUS_PRESETS.len() - 1)]
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }

    pub fn load(&mut self, g: &Game<'_>) {
        let store = g.store();
        if let Some(v) = store.get_bool(STORE_AUTO_LOOT) {
            self.auto_loot = v;
        }
        if let Some(v) = store.get_i64(STORE_RADIUS_IDX) {
            if v >= 0 && (v as usize) < RADIUS_PRESETS.len() {
                self.radius_idx = v as usize;
            }
        }
        if let Some(v) = store.get_i64(STORE_SPEED_IDX) {
            if v == 0 || v == 1 {
                self.move_speed = MoveSpeed::from_idx(v as usize);
            }
        }
    }

    pub fn save(&self, g: &Game<'_>) {
        let store = g.store();
        let _ = store.set(STORE_AUTO_LOOT, self.auto_loot);
        let _ = store.set(STORE_RADIUS_IDX, self.radius_idx as i64);
        let _ = store.set(STORE_SPEED_IDX, self.move_speed.as_idx() as i64);
    }

    pub fn cycle_radius(&mut self) {
        self.radius_idx = (self.radius_idx + 1) % RADIUS_PRESETS.len();
    }

    pub fn toggle_speed(&mut self) {
        self.move_speed = self.move_speed.toggle();
    }

    fn mark_looted(&mut self, key: EntityKey) {
        if self.looted_keys.insert(key) {
            self.looted_order.push(key);
            if self.looted_order.len() > MAX_LOOTED_HISTORY {
                let oldest = self.looted_order.remove(0);
                self.looted_keys.remove(&oldest);
            }
        }
    }

    /// "Lucia (12m) · Looting (3 left)".
    pub fn status_summary(&self) -> String {
        let partner_str = match self.active_partner {
            Some(p) => format!("{} ({:.0}m)", p.role.name(), p.distance),
            None => String::from("None nearby"),
        };
        let phase_str = match self.phase {
            Phase::Idle => String::from("Idle"),
            Phase::MovingToTarget { .. } | Phase::Grabbing { .. } => {
                format!("Looting ({} left)", self.remaining_targets.max(1))
            }
            Phase::Regrouping { .. } => String::from("Regrouping"),
        };
        format!("{partner_str} · {phase_str}")
    }

    /// Stops whatever the partner is doing for us (feature turned off, mod unloading).
    pub fn stop(&mut self, g: &Game<'_>) {
        if !self.is_idle() {
            if let Some(ped) = self.active_partner.and_then(|i| g.ped_from_handle(i.handle)) {
                let _ = ped.clear_tasks();
            }
        }
        self.phase = Phase::Idle;
        self.remaining_targets = 0;
    }
}

// --- Engine side ------------------------------------------------------------------------------------

/// `TASK_CROUCH` (`0x6794_53DC_5EB4_A040`).
fn issue_crouch_task(ped: &Ped<'_>, duration_ms: i32) {
    if let Ok(h) = ped.handle() {
        let mut a = Args::new();
        a.handle(h).i32(duration_ms);
        // SAFETY: `(Handle ped, i32 ms)` matches the `TASK_CROUCH` layout.
        unsafe { raw_cmd::call(&g_layout::TASK_CROUCH, &a, 0) };
    }
}

/// The loot partner and its info.
fn discover<'g>(g: &'g Game<'g>) -> Option<(Ped<'g>, PartnerInfo)> {
    let p = partner::find(g, Search::LOOT)?;
    Some((p.ped, PartnerInfo::of(&p)?))
}

/// Nearby loot around the player, in the order to collect it.
fn scan_loot_targets(g: &Game<'_>, partner_pos: Vec3, scan_radius: f32, looted: &BTreeSet<EntityKey>) -> Vec<LootTarget> {
    let Ok(me) = g.player() else { return Vec::new() };
    let Ok(player_pos) = me.position() else { return Vec::new() };
    let player_interior = me.interior().ok().flatten();
    let Ok(objects) = g.nearby_objects(scan_radius) else { return Vec::new() };

    // Engine reads only: nothing here may give an object a script handle (see `CandidateInput`).
    let mut candidates = Vec::with_capacity(objects.len().min(MAX_SCAN_OBJECTS));
    for obj in objects.into_iter().take(MAX_SCAN_OBJECTS) {
        if !obj.is_alive() {
            continue;
        }
        let Ok(pos) = obj.position() else { continue };
        let is_pickup = obj.is_pickup().unwrap_or(false);
        let (health, max_health) = obj.health().unwrap_or((0.0, 0.0));
        candidates.push(CandidateInput {
            key: (obj.address(), obj.slot()),
            model_hash: obj.model().map(|m| m.hash()).unwrap_or(0),
            pos,
            is_pickup,
            health,
            max_health,
        });
    }
    build_loot_queue(&candidates, player_pos, partner_pos, player_interior, scan_radius, looted)
}

/// The live world object for `key`, if it still exists.
fn find_live_object<'g>(g: &'g Game<'g>, key: EntityKey) -> Option<Object<'g>> {
    g.objects().into_iter().find(|o| o.address() == key.0 && o.slot() == key.1 && o.is_alive())
}

/// Why the partner can't be sent right now, if so: tasks given to a ped in a vehicle, during a
/// cutscene or while the player is down are refused or fight the game's own.
fn cannot_loot(g: &Game<'_>, partner: &Ped<'_>) -> Option<&'static str> {
    if g.cutscene_active() {
        return Some("a cutscene is playing");
    }
    if !g.player().map(|me| me.is_alive()).unwrap_or(false) {
        return Some("you are down");
    }
    if !partner::is_alive(partner) {
        return Some("they are down");
    }
    if partner.vehicle().map(|v| v.is_some()).unwrap_or(true) {
        return Some("they are in a vehicle");
    }
    None
}

/// Sends the partner to loot the area.
pub fn order_loot(g: &Game<'_>, st: &mut LootState, silent_if_empty: bool) -> Result<()> {
    let Some((partner, info)) = discover(g) else {
        st.active_partner = None;
        if !silent_if_empty {
            let _ = g.notify("No partner found nearby (within 60 m)");
        }
        return Ok(());
    };
    if let Some(why) = cannot_loot(g, &partner) {
        if !silent_if_empty {
            let _ = g.notify(&format!("{} can't loot right now: {why}", info.role.name()));
        }
        return Ok(());
    }
    let Ok(partner_pos) = partner.position() else { return Ok(()) };
    st.active_partner = Some(info);

    let queue = scan_loot_targets(g, partner_pos, st.radius(), &st.looted_keys);
    let Some(&first) = queue.first() else {
        st.remaining_targets = 0;
        if !silent_if_empty {
            let _ = g.notify(&format!("No unlooted valuables within {:.0} m", st.radius()));
        }
        return Ok(());
    };
    let count = queue.len();
    let now = g.now_ms();
    let _ = partner.clear_tasks();
    let _ = partner.go_to(first.pos, st.move_speed.gait());
    st.remaining_targets = count;
    st.phase = Phase::MovingToTarget { target: first, started_ms: now, last_reissue_ms: now };

    let plural = if count == 1 { "target" } else { "targets" };
    let _ = g.notify(&format!("{} is looting the area ({count} {plural})...", info.role.name()));
    viper::log!("partner-loot: {} started looting ({count} targets within {:.0}m)", info.role.name(), st.radius());
    Ok(())
}

/// Stops looting and has the partner follow the player again.
pub fn order_regroup(g: &Game<'_>, st: &mut LootState, reason_toast: Option<&str>) -> Result<()> {
    let pair = st
        .active_partner
        .and_then(|info| g.ped_from_handle(info.handle).filter(|p| p.is_alive()).map(|p| (p, info)))
        .or_else(|| discover(g));
    st.remaining_targets = 0;
    let Some((partner, info)) = pair else {
        st.phase = Phase::Idle;
        st.active_partner = None;
        let _ = g.notify(reason_toast.unwrap_or("No partner found nearby"));
        return Ok(());
    };
    st.active_partner = Some(info);
    let me = g.player()?;
    let _ = partner.clear_tasks();
    let _ = partner.follow(&me.entity(), Vec3::new(-1.5, -1.5, 0.0), st.move_speed.gait(), Some(15_000));
    st.phase = Phase::Regrouping { started_ms: g.now_ms() };
    match reason_toast {
        Some(msg) => {
            let _ = g.notify(msg);
        }
        None => {
            let _ = g.notify(&format!("{} regrouping!", info.role.name()));
        }
    }
    Ok(())
}

/// Next closest target, or regroup when the area is clear.
fn advance_to_next_target(g: &Game<'_>, st: &mut LootState, partner: &Ped<'_>, info: PartnerInfo) {
    let Ok(partner_pos) = partner.position() else {
        st.phase = Phase::Idle;
        return;
    };
    let queue = scan_loot_targets(g, partner_pos, st.radius(), &st.looted_keys);
    if let Some(&next) = queue.first() {
        let now = g.now_ms();
        let _ = partner.clear_tasks();
        let _ = partner.go_to(next.pos, st.move_speed.gait());
        st.remaining_targets = queue.len();
        st.phase = Phase::MovingToTarget { target: next, started_ms: now, last_reissue_ms: now };
    } else {
        let msg = format!("Area cleared — {} regrouping!", info.role.name());
        let _ = order_regroup(g, st, Some(&msg));
    }
}

/// Face the target, crouch, grab (about 1.2 s).
fn begin_grab_sequence(g: &Game<'_>, st: &mut LootState, partner: &Ped<'_>, target: LootTarget) {
    let _ = partner.clear_tasks();
    // A heading, not the object: facing an entity would give it a script handle.
    if let Ok(p_pos) = partner.position() {
        let _ = partner.turn_to(heading_toward(p_pos, target.pos), Some(450));
    }
    let cash_before = g.player().ok().and_then(|me| me.cash().ok()).unwrap_or(0);
    st.phase = Phase::Grabbing { target, started_ms: g.now_ms(), crouched: false, cash_before };
}

/// Bags the target: removes a pickup, credits the wallet, moves on.
fn finish_grab_target(g: &Game<'_>, st: &mut LootState, partner: &Ped<'_>, info: PartnerInfo, target: LootTarget, cash_before: u32) {
    st.mark_looted(target.key);
    if target.tier == LootTier::Pickup {
        if let Some(obj) = find_live_object(g, target.key) {
            if obj.is_pickup().unwrap_or(false) {
                // SAFETY: `find_live_object` found the object live in the object pool.
                unsafe { engine::delete_object(obj.address()) };
            }
        }
    }
    // Pay out unless the game already credited the cash.
    let mut credited = target.payout;
    if let Ok(me) = g.player() {
        let cash_after = me.cash().unwrap_or(cash_before);
        if cash_after > cash_before {
            credited = cash_after - cash_before;
        } else if let Err(e) = me.give_cash(target.payout) {
            viper::log!("partner-loot: wallet credit skipped: {e}");
        }
    }
    st.session_items_looted = st.session_items_looted.saturating_add(1);
    st.session_total_cash = st.session_total_cash.saturating_add(credited as u64);
    let _ = g.notify(&format!(
        "{} grabbed {} (+{})",
        info.role.name(),
        target.tier.label(target.model_hash),
        format_dollars(credited as u64)
    ));
    advance_to_next_target(g, st, partner, info);
}

/// One step of the state machine. `found` is the partner search result when the driver ran one this
/// tick (it does whenever this state is idle).
pub fn tick(g: &Game<'_>, st: &mut LootState, found: Option<&Partner<'_>>) {
    let now = g.now_ms();
    let Ok(me) = g.player() else { return };
    let Ok(my_pos) = me.position() else { return };

    let active = if st.is_idle() {
        let pair = found.and_then(|p| Some((p.ped, PartnerInfo::of(p)?)));
        st.active_partner = pair.map(|(_, info)| info);
        pair
    } else {
        let existing = st.active_partner.and_then(|mut info| {
            let ped = g.ped_from_handle(info.handle)?;
            if !partner::is_alive(&ped) {
                return None;
            }
            if let Ok(pos) = ped.position() {
                info.distance = my_pos.distance(pos);
            }
            Some((ped, info))
        });
        let existing = existing.filter(|(ped, _)| ped.vehicle().map(|v| v.is_none()).unwrap_or(false));
        if existing.is_none() {
            st.phase = Phase::Idle;
            st.remaining_targets = 0;
            st.active_partner = None;
            let _ = g.notify("Partner unavailable — looting stopped");
            return;
        }
        st.active_partner = existing.map(|(_, info)| info);
        existing
    };

    match st.phase {
        Phase::Idle => {
            if st.auto_loot && active.is_some() && now.saturating_sub(st.last_auto_trigger_ms) >= AUTO_LOOT_COOLDOWN_MS {
                let in_interior = me.interior().ok().flatten().is_some();
                let armed_or_wanted = me.is_armed().unwrap_or(false) || me.wanted_level().unwrap_or(0) > 0;
                if in_interior && armed_or_wanted {
                    st.last_auto_trigger_ms = now;
                    let _ = order_loot(g, st, true);
                }
            }
        }
        Phase::MovingToTarget { target, started_ms, last_reissue_ms } => {
            let Some((partner, info)) = active else {
                st.phase = Phase::Idle;
                return;
            };
            let Ok(partner_pos) = partner.position() else {
                st.phase = Phase::Idle;
                return;
            };
            // The player picked it up first.
            if target.tier == LootTier::Pickup && find_live_object(g, target.key).is_none() {
                st.mark_looted(target.key);
                advance_to_next_target(g, st, &partner, info);
                return;
            }
            let dist = partner_pos.distance(target.pos);
            let elapsed = now.saturating_sub(started_ms);
            match evaluate_move_progress(dist, elapsed, now.saturating_sub(last_reissue_ms)) {
                MoveProgress::Arrived | MoveProgress::TimedOutReachable => begin_grab_sequence(g, st, &partner, target),
                MoveProgress::TimedOutSkip => {
                    viper::log!(
                        "partner-loot: skipping blocked target at ({:.1}, {:.1}, {:.1}) after {elapsed}ms (dist={dist:.1}m)",
                        target.pos.x,
                        target.pos.y,
                        target.pos.z
                    );
                    st.mark_looted(target.key);
                    advance_to_next_target(g, st, &partner, info);
                }
                MoveProgress::ReissueNav => {
                    let _ = partner.go_to(target.pos, st.move_speed.gait());
                    st.phase = Phase::MovingToTarget { target, started_ms, last_reissue_ms: now };
                }
                MoveProgress::KeepMoving => {}
            }
        }
        Phase::Grabbing { target, started_ms, crouched, cash_before } => {
            let Some((partner, info)) = active else {
                st.phase = Phase::Idle;
                return;
            };
            let elapsed = now.saturating_sub(started_ms);
            if !crouched && elapsed >= CROUCH_DELAY_MS {
                issue_crouch_task(&partner, CROUCH_TASK_MS);
                st.phase = Phase::Grabbing { target, started_ms, crouched: true, cash_before };
            } else if elapsed >= GRAB_DURATION_MS {
                finish_grab_target(g, st, &partner, info, target, cash_before);
            }
        }
        Phase::Regrouping { started_ms } => {
            let Some((_, info)) = active else {
                st.phase = Phase::Idle;
                return;
            };
            if info.distance <= REGROUP_DONE_DIST_M || now.saturating_sub(started_ms) >= REGROUP_TIMEOUT_MS {
                st.phase = Phase::Idle;
                st.remaining_targets = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn cand(addr: usize, slot: u32, x: f32, y: f32, z: f32, is_pickup: bool, health: f32, max_health: f32) -> CandidateInput {
        CandidateInput {
            key: (addr, slot),
            model_hash: (addr as u64) ^ 0xDEAD_BEEF,
            pos: Vec3::new(x, y, z),
            is_pickup,
            health,
            max_health,
        }
    }

    #[test]
    fn pickups_then_smashed_then_props() {
        let player = Vec3::new(0.0, 0.0, 10.0);
        let partner = Vec3::new(1.0, 0.0, 10.0);
        let interior = Some(42);
        let looted = BTreeSet::new();
        let candidates = [
            cand(0x100, 1, 16.0, 0.0, 10.0, true, 0.0, 0.0),
            cand(0x101, 2, 5.0, 0.0, 10.0, true, 0.0, 0.0),
            cand(0x200, 3, 3.0, 0.0, 10.0, false, 25.0, 100.0),
            cand(0x300, 4, 2.5, 0.0, 10.0, false, 100.0, 100.0),
            cand(0x400, 5, 2.0, 0.0, 10.0, false, 0.0, 0.0), // static prop
            cand(0x500, 6, 2.0, 0.0, 13.5, false, 50.0, 100.0), // other floor
            cand(0x600, 7, 20.0, 0.0, 10.0, false, 50.0, 100.0), // prop beyond the store
            cand(0x700, 8, 40.0, 0.0, 10.0, true, 0.0, 0.0), // out of range
        ];
        let q = build_loot_queue(&candidates, player, partner, interior, 35.0, &looted);
        let keys: Vec<EntityKey> = q.iter().map(|t| t.key).collect();
        assert_eq!(keys, [(0x101, 2), (0x100, 1), (0x200, 3), (0x300, 4)]);
        assert_eq!(q[2].tier, LootTier::SmashedDisplay);
        assert_eq!(q[3].tier, LootTier::StoreProp);
    }

    #[test]
    fn outdoors_only_targets_real_pickups() {
        let player = Vec3::new(0.0, 0.0, 10.0);
        let candidates = [
            cand(0x100, 1, 5.0, 0.0, 10.0, true, 0.0, 0.0),
            cand(0x200, 2, 3.0, 0.0, 10.0, false, 10.0, 100.0),
        ];
        let q = build_loot_queue(&candidates, player, player, None, 35.0, &BTreeSet::new());
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].tier, LootTier::Pickup);
    }

    #[test]
    fn looted_history_dedups_and_is_bounded() {
        let mut st = LootState::new();
        st.mark_looted((0x10, 1));
        st.mark_looted((0x10, 1));
        assert_eq!(st.looted_keys.len(), 1);
        for i in 0..(MAX_LOOTED_HISTORY + 10) {
            st.mark_looted((0x1000 + i, i as u32));
        }
        assert_eq!(st.looted_keys.len(), MAX_LOOTED_HISTORY);
        assert_eq!(st.looted_order.len(), MAX_LOOTED_HISTORY);
        assert!(!st.looted_keys.contains(&(0x10, 1)));
    }

    #[test]
    fn move_progress() {
        assert_eq!(evaluate_move_progress(1.5, 500, 500), MoveProgress::Arrived);
        assert_eq!(evaluate_move_progress(5.0, 1_000, 1_000), MoveProgress::KeepMoving);
        assert_eq!(evaluate_move_progress(5.0, 2_500, 2_100), MoveProgress::ReissueNav);
        assert_eq!(evaluate_move_progress(2.6, STUCK_TIMEOUT_MS, 500), MoveProgress::TimedOutReachable);
        assert_eq!(evaluate_move_progress(7.5, STUCK_TIMEOUT_MS, 500), MoveProgress::TimedOutSkip);
    }

    #[test]
    fn dollars_and_payouts() {
        assert_eq!(format_dollars(0), "$0");
        assert_eq!(format_dollars(1_250), "$1,250");
        assert_eq!(format_dollars(1_000_000), "$1,000,000");
        assert!((550..=1_150).contains(&LootTier::Pickup.payout(0x1234_5678, 7)));
        assert!((850..=1_450).contains(&LootTier::SmashedDisplay.payout(0x1234_5678, 7)));
        assert!((350..=650).contains(&LootTier::StoreProp.payout(0x1234_5678, 7)));
    }

    #[test]
    fn heading_points_at_target() {
        let h = heading_toward(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 5.0, 0.0));
        assert!(h.abs() < 0.01);
        let w = heading_toward(Vec3::new(0.0, 0.0, 0.0), Vec3::new(-5.0, 0.0, 0.0));
        assert!((w - core::f32::consts::FRAC_PI_2).abs() < 0.01);
    }
}
