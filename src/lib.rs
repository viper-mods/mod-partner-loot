//! Partner Loot Command (`viper_partner_loot` v0.1.0):
//! Order your active partner (Lucia, Jason, or nearest friendly follower) to autonomously
//! scan, sprint/jog to, and bag nearby cash pickups, smashed jewelry cases, and store
//! valuables while you rob a store or clear an area.
//!
//! ## Default Hotkeys (rebindable in VIper Launcher → Key Bindings or `mods/viper_partner_loot.toml`)
//! - **Mod Menu**: auto-assigned free `F5`–`F12` key by VIper Launcher
//! - **`partner_loot`** (`Alt+L`): Order partner to loot the area (auto-seeded into `[keys]`)
//! - **`partner_regroup`** (unbound by default): Order partner to stop looting and regroup
//!
//! ## Verified GTA VI 1.0.2.1 Mechanisms Used
//! - Partner discovery: `NATIVE_VI_GET_SECONDARY_PLAYER_PED` (`0xDA47_D31E_9BE2_9968`),
//!   verified protagonist model hashes (`JASON_MODEL = 0xFBF1_DAE4_1545_B75D`,
//!   `LUCIA_MODEL = 0x6B13_B6B4_3F95_9856`), plus friendly non-ambient follower fallback.
//! - Loot scanning: `Game::nearby_objects` + verified `Object::is_pickup` (`PICKUP_COMPONENT`),
//!   `Entity::interior` (`GET_INTERIOR_FROM_ENTITY`), and `Entity::health` for smashed/destructible
//!   store display cases & registers (zero guessed model hashes).
//! - Partner AI & grab motion: `Ped::go_to` (`TASK_NAV_TO_COORD`), `Ped::follow`
//!   (`TASK_FOLLOW_OFFSET`), `Ped::face` (`TASK_TURN_TO_FACE_ENTITY`), `Ped::turn_to`
//!   (`TASK_ACHIEVE_HEADING`), `TASK_CROUCH` (`0x6794_53DC_5EB4_A040`), `Ped::clear_tasks`.
//! - Pickup collection & wallet payout: `viper_rt::engine::delete_object` for world pickups +
//!   `Ped::cash` / `Ped::give_cash` (`CURRENCY_CASH` inventory transaction).

#![no_std]

extern crate alloc;

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::commands::Args;
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{
    Chord, Flow, Gait, Game, Key, Mod, Model, Object, Ped, Result, ScriptHandle, TaskId, TaskKind,
    Vec3,
};
use viper_rt::command as raw_cmd;
use viper_rt::config::Config;
use viper_rt::engine;
use viper_rt::layout::game as g_layout;
use viper_rt::sys;

viper::register!(register);

// Verified GTA VI 1.0.2.1 protagonist model hashes & secondary player ped native.
const JASON_MODEL: Model = Model::from_hash(0xFBF1_DAE4_1545_B75D);
const LUCIA_MODEL: Model = Model::from_hash(0x6B13_B6B4_3F95_9856);
const NATIVE_VI_GET_SECONDARY_PLAYER_PED: u64 = 0xDA47_D31E_9BE2_9968;

// Default `[keys]` values seeded into `mods/viper_partner_loot.toml`.
const DEFAULT_KEY_PARTNER_LOOT: &str = "Alt+L";
const DEFAULT_KEY_PARTNER_REGROUP: &str = "None";

// Menu layout constants.
const PAGE_MAIN: u32 = 0;

const ROW_LOOT_NOW: usize = 0;
const ROW_REGROUP: usize = 1;
const ROW_AUTO_LOOT: usize = 2;
const ROW_RADIUS: usize = 3;
const ROW_SPEED: usize = 4;
const ROW_STATUS: usize = 5;
const ROW_STATS: usize = 6;

// Configurable scan radius presets (metres).
const RADIUS_PRESETS: [f32; 4] = [20.0, 35.0, 50.0, 60.0];
const DEFAULT_RADIUS_IDX: usize = 1; // 35 m

// Partner discovery ranges (metres).
const PARTNER_FALLBACK_RADIUS_M: f32 = 60.0;
const STORY_PARTNER_MAX_RADIUS_M: f32 = 120.0;

// Autonomous looting state machine timing & distance thresholds.
const TICK_INTERVAL_MS: u64 = 120;
const MENU_REFRESH_MS: u64 = 400;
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

/// Unique key for a live world object: `(entity_address, pool_slot_and_gen)`.
type EntityKey = (usize, u32);

/// Classification tier for lootable world entities.
/// Lower discriminant = higher priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LootTier {
    /// Verified world pickup (`PICKUP_COMPONENT != 0`: cash bundles, money bags, heist loot).
    Pickup = 0,
    /// Damaged/smashed destructible display case or register in the player's current interior.
    SmashedDisplay = 1,
    /// Intact destructible display case, register, safe, or tray in the player's current interior.
    StoreProp = 2,
}

impl LootTier {
    fn label(self, model_hash: u64) -> &'static str {
        match self {
            LootTier::Pickup => match (model_hash as usize) % 3 {
                0 => "Cash Bundle",
                1 => "Money Bag",
                _ => "Valuable Loot",
            },
            LootTier::SmashedDisplay => match (model_hash as usize) % 3 {
                0 => "Jewelry",
                1 => "Gems & Watches",
                _ => "Display Case Loot",
            },
            LootTier::StoreProp => match (model_hash as usize) % 3 {
                0 => "Register Cash",
                1 => "Store Valuables",
                _ => "Safe / Tray Loot",
            },
        }
    }

    /// Deterministic, realistic loot payout in dollars for this tier and object identity.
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

/// Pure metadata for a candidate object in the world, decoupled from live engine pointers
/// so classification, deduplication, and priority sorting can be unit tested on the host.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CandidateInput {
    key: EntityKey,
    model_hash: u64,
    pos: Vec3,
    is_pickup: bool,
    interior: Option<u32>,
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
enum MoveSpeed {
    Jog,
    Sprint,
}

impl MoveSpeed {
    fn from_idx(idx: usize) -> Self {
        match idx {
            0 => Self::Jog,
            _ => Self::Sprint,
        }
    }

    fn as_idx(self) -> usize {
        match self {
            Self::Jog => 0,
            Self::Sprint => 1,
        }
    }

    fn label(self) -> &'static str {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartnerIdentity {
    Lucia,
    Jason,
    Follower,
}

impl PartnerIdentity {
    fn name(self) -> &'static str {
        match self {
            Self::Lucia => "Lucia",
            Self::Jason => "Jason",
            Self::Follower => "Partner",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PartnerInfo {
    handle: ScriptHandle,
    identity: PartnerIdentity,
    distance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PartnerPhase {
    Idle,
    MovingToTarget {
        target: LootTarget,
        started_ms: u64,
        last_reissue_ms: u64,
    },
    Grabbing {
        target: LootTarget,
        started_ms: u64,
        crouched: bool,
        cash_before: u32,
    },
    Regrouping {
        started_ms: u64,
    },
}

/// Pure decision returned when evaluating a partner's movement progress toward a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MoveProgress {
    KeepMoving,
    ReissueNav,
    Arrived,
    TimedOutReachable,
    TimedOutSkip,
}

/// Evaluates whether the partner has arrived, needs a nav reissue, or timed out while moving.
fn evaluate_move_progress(
    dist_m: f32,
    elapsed_ms: u64,
    since_reissue_ms: u64,
) -> MoveProgress {
    if dist_m <= ARRIVAL_DIST_M {
        return MoveProgress::Arrived;
    }
    if elapsed_ms >= STUCK_TIMEOUT_MS {
        if dist_m <= COUNTER_REACH_DIST_M {
            return MoveProgress::TimedOutReachable;
        }
        return MoveProgress::TimedOutSkip;
    }
    if since_reissue_ms >= NAV_REISSUE_MS {
        return MoveProgress::ReissueNav;
    }
    MoveProgress::KeepMoving
}

/// Classifies a single world object into a [`LootTarget`], returning `None` if it is already
/// looted, outside the scan radius, on another floor, or not a valid lootable object.
fn classify_loot_candidate(
    cand: &CandidateInput,
    player_pos: Vec3,
    partner_pos: Vec3,
    player_interior: Option<u32>,
    scan_radius: f32,
    looted: &BTreeSet<EntityKey>,
) -> Option<LootTarget> {
    if looted.contains(&cand.key) {
        return None;
    }
    if !cand.pos.is_finite() {
        return None;
    }
    let dist_from_player = player_pos.distance(cand.pos);
    if dist_from_player > scan_radius {
        return None;
    }

    let tier = if cand.is_pickup {
        LootTier::Pickup
    } else if let Some(p_int) = player_interior {
        // Inside a store/building: only target destructible props in the SAME interior and floor.
        if cand.interior != Some(p_int) {
            return None;
        }
        let dz = (cand.pos.z - player_pos.z).abs();
        if dz > MAX_VERTICAL_DELTA_M {
            return None;
        }
        if cand.max_health > 0.0 && cand.health < cand.max_health {
            LootTier::SmashedDisplay
        } else if cand.max_health > 0.0 && cand.max_health <= 1000.0 {
            LootTier::StoreProp
        } else {
            return None;
        }
    } else {
        // Outdoors: only target real world pickups so we never loot street props/barrels.
        return None;
    };

    let dist_from_partner = partner_pos.distance(cand.pos);
    let payout = tier.payout(cand.model_hash, cand.key.1);

    Some(LootTarget {
        key: cand.key,
        model_hash: cand.model_hash,
        pos: cand.pos,
        tier,
        payout,
        dist_from_partner,
    })
}

/// Filters, deduplicates, prioritizes, and caps candidate loot targets.
/// Priority order: `Pickup` > `SmashedDisplay` > `StoreProp`, then closest to partner first.
fn build_loot_queue(
    candidates: &[CandidateInput],
    player_pos: Vec3,
    partner_pos: Vec3,
    player_interior: Option<u32>,
    scan_radius: f32,
    looted: &BTreeSet<EntityKey>,
) -> Vec<LootTarget> {
    let mut out = Vec::new();
    let mut store_props_kept = 0usize;

    for cand in candidates {
        if let Some(target) = classify_loot_candidate(
            cand,
            player_pos,
            partner_pos,
            player_interior,
            scan_radius,
            looted,
        ) {
            out.push(target);
        }
    }

    out.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then_with(|| a.dist_from_partner.total_cmp(&b.dist_from_partner))
    });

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

/// Formats a dollar amount with thousands commas (e.g. `1250` -> `"$1,250"`).
fn format_dollars(amount: u64) -> String {
    let digits = format!("{amount}");
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3 + 1);
    out.push('$');
    for (i, &b) in bytes.iter().enumerate() {
        let rem = bytes.len() - i;
        if i > 0 && rem % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Computes RAGE heading (radians, 0 = +Y north, CCW positive) from `from` toward `to`.
fn heading_toward(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    if dx * dx + dy * dy < 1e-6 {
        return 0.0;
    }
    // Approximate atan2(-dx, dy) without libm.
    atan2_approx(-dx, dy)
}

/// Accurate minimax `atan2(y, x)` approximation in `no_std` (max error < 0.005 rad).
fn atan2_approx(y: f32, x: f32) -> f32 {
    use core::f32::consts::{FRAC_PI_2, PI};
    if x == 0.0 {
        return if y > 0.0 {
            FRAC_PI_2
        } else if y < 0.0 {
            -FRAC_PI_2
        } else {
            0.0
        };
    }
    let abs_y = y.abs();
    let abs_x = x.abs();
    let (a, base) = if abs_x >= abs_y {
        let z = abs_y / abs_x;
        let t = z * (core::f32::consts::FRAC_PI_4 + 0.273 * (1.0 - z));
        (t, 0.0)
    } else {
        let z = abs_x / abs_y;
        let t = z * (core::f32::consts::FRAC_PI_4 + 0.273 * (1.0 - z));
        (-t, FRAC_PI_2)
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

// ---------------------------------------------------------------------------
// VIper Launcher Key Bindings TOML seeding
// ---------------------------------------------------------------------------

/// Seeds any missing partner-loot `[keys]` entries into `mods/viper_partner_loot.toml`
/// so VIper Launcher's Key Bindings tab displays `partner_loot = "Alt+L"` and
/// `partner_regroup = "None"` alongside `menu`. Never overwrites existing user bindings.
fn seed_missing_keybindings_toml(existing: &str) -> Option<String> {
    let (mut cfg, _) = Config::parse(existing);
    let mut changed = false;
    for (k, default_val) in [
        ("keys.partner_loot", DEFAULT_KEY_PARTNER_LOOT),
        ("keys.partner_regroup", DEFAULT_KEY_PARTNER_REGROUP),
    ] {
        if cfg.get(k).is_none() {
            cfg.set(k, default_val);
            changed = true;
        }
    }
    changed.then(|| cfg.to_toml())
}

fn parent_wide_dir(dir: &[u16]) -> Option<Vec<u16>> {
    let mut len = dir.len();
    while len > 0 && (dir[len - 1] == b'\\' as u16 || dir[len - 1] == b'/' as u16) {
        len -= 1;
    }
    if len == 0 {
        return None;
    }
    let cut = dir[..len]
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)?;
    Some(dir[..=cut].to_vec())
}

fn seed_keybindings_in_dir(base_dir: &[u16]) {
    if base_dir.is_empty() {
        return;
    }
    let mods_dir = sys::WidePath::join(&[base_dir], "mods");
    if sys::file_attributes(&mods_dir).is_none() {
        return;
    }
    let toml_path = sys::WidePath::join(&[base_dir], "mods\\viper_partner_loot.toml");
    let existing = sys::read_file(&toml_path, 64 * 1024)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    if let Some(updated) = seed_missing_keybindings_toml(&existing) {
        let _ = sys::write_file_atomic(&toml_path, updated.as_bytes());
    }
}

fn ensure_launcher_keybindings_seeded() {
    let dir = sys::exe_dir();
    if dir.is_empty() {
        return;
    }
    seed_keybindings_in_dir(&dir);
    if let Some(parent) = parent_wide_dir(&dir) {
        let parent_dll = sys::WidePath::join(&[&parent], "mods\\viper_partner_loot.dll");
        if sys::file_attributes(&parent_dll).is_some() {
            seed_keybindings_in_dir(&parent);
        }
    }
}

// ---------------------------------------------------------------------------
// Live Mod State & Engine Helpers
// ---------------------------------------------------------------------------

struct State {
    auto_loot: bool,
    radius_idx: usize,
    move_speed: MoveSpeed,

    phase: PartnerPhase,
    active_partner: Option<PartnerInfo>,
    remaining_targets: usize,

    looted_keys: BTreeSet<EntityKey>,
    looted_order: Vec<EntityKey>,

    session_items_looted: u32,
    session_total_cash: u64,

    last_auto_trigger_ms: u64,
    last_menu_refresh_ms: u64,
    tick_task: Option<TaskId>,
}

impl State {
    fn new() -> Self {
        Self {
            auto_loot: false,
            radius_idx: DEFAULT_RADIUS_IDX,
            move_speed: MoveSpeed::Sprint,
            phase: PartnerPhase::Idle,
            active_partner: None,
            remaining_targets: 0,
            looted_keys: BTreeSet::new(),
            looted_order: Vec::new(),
            session_items_looted: 0,
            session_total_cash: 0,
            last_auto_trigger_ms: 0,
            last_menu_refresh_ms: 0,
            tick_task: None,
        }
    }

    fn radius(&self) -> f32 {
        RADIUS_PRESETS[self.radius_idx.min(RADIUS_PRESETS.len() - 1)]
    }

    fn load_settings(&mut self, g: &Game<'_>) {
        let store = g.store();
        if let Some(v) = store.get_bool("partner_loot.auto_loot") {
            self.auto_loot = v;
        }
        if let Some(v) = store.get_i64("partner_loot.radius_idx") {
            if v >= 0 && (v as usize) < RADIUS_PRESETS.len() {
                self.radius_idx = v as usize;
            }
        }
        if let Some(v) = store.get_i64("partner_loot.speed_idx") {
            if v >= 0 && v <= 1 {
                self.move_speed = MoveSpeed::from_idx(v as usize);
            }
        }
    }

    fn save_settings(&self, g: &Game<'_>) {
        let store = g.store();
        let _ = store.set("partner_loot.auto_loot", self.auto_loot);
        let _ = store.set("partner_loot.radius_idx", self.radius_idx as i64);
        let _ = store.set("partner_loot.speed_idx", self.move_speed.as_idx() as i64);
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

    fn status_summary(&self) -> String {
        let partner_str = match self.active_partner {
            Some(p) => format!("{} ({:.0}m)", p.identity.name(), p.distance),
            None => String::from("None nearby"),
        };
        let phase_str = match self.phase {
            PartnerPhase::Idle => String::from("Idle"),
            PartnerPhase::MovingToTarget { .. } | PartnerPhase::Grabbing { .. } => {
                format!("Looting ({} left)", self.remaining_targets.max(1))
            }
            PartnerPhase::Regrouping { .. } => String::from("Regrouping"),
        };
        format!("{partner_str} · {phase_str}")
    }
}

/// Invokes the verified GTA VI `TASK_CROUCH` command (`0x6794_53DC_5EB4_A040`).
fn issue_crouch_task(ped: &Ped<'_>, duration_ms: i32) {
    if let Ok(h) = ped.handle() {
        let mut a = Args::new();
        a.handle(h).i32(duration_ms);
        // SAFETY: `(Handle ped, i32 ms)` matches verified `TASK_CROUCH` layout.
        unsafe { raw_cmd::call(&g_layout::TASK_CROUCH, &a, 0) };
    }
}

/// Resolves the active partner ped:
/// 1. Secondary protagonist native (`NATIVE_VI_GET_SECONDARY_PLAYER_PED`) within 120m.
/// 2. Opposite protagonist model (`LUCIA_MODEL` / `JASON_MODEL`) in nearby peds within 60m.
/// 3. Nearest friendly non-ambient follower ped within 60m.
fn discover_partner<'g>(g: &'g Game<'g>) -> Option<(Ped<'g>, PartnerInfo)> {
    let me = g.player().ok()?;
    let my_addr = me.entity().address();
    let my_pos = me.position().ok()?;
    let my_model = me.model().ok();

    let ped_alive = |ped: &Ped<'_>| -> bool {
        ped.is_alive() && !ped.death_state().map(|d| d.is_dead()).unwrap_or(false)
    };

    let identity_of = |ped: &Ped<'_>| -> PartnerIdentity {
        match ped.model().ok() {
            Some(m) if m == LUCIA_MODEL => PartnerIdentity::Lucia,
            Some(m) if m == JASON_MODEL => PartnerIdentity::Jason,
            _ => PartnerIdentity::Follower,
        }
    };

    // 1. Secondary protagonist native (Jason <-> Lucia).
    if let Some(res) = unsafe { g.call_by_hash(NATIVE_VI_GET_SECONDARY_PLAYER_PED, &Args::new(), 2) } {
        let h = res.handle();
        if let Ok(ent) = g.entity_from_handle(h) {
            if let Some(ped) = ent.as_ped() {
                if ped.entity().address() != my_addr && ped_alive(&ped) {
                    if let Ok(pos) = ped.position() {
                        let dist = my_pos.distance(pos);
                        if dist <= STORY_PARTNER_MAX_RADIUS_M {
                            if let Ok(handle) = ped.handle() {
                                let info = PartnerInfo {
                                    handle,
                                    identity: identity_of(&ped),
                                    distance: dist,
                                };
                                return Some((ped, info));
                            }
                        }
                    }
                }
            }
        }
    }

    let nearby = g.nearby_peds(PARTNER_FALLBACK_RADIUS_M).ok()?;

    // 2. Opposite protagonist model in the ped pool within 60m.
    let preferred_model = match my_model {
        Some(m) if m == JASON_MODEL => Some(LUCIA_MODEL),
        Some(m) if m == LUCIA_MODEL => Some(JASON_MODEL),
        _ => None,
    };
    for ped in &nearby {
        if ped.entity().address() == my_addr || !ped_alive(ped) {
            continue;
        }
        let m = ped.model().ok();
        let is_story_partner = match preferred_model {
            Some(pref) => m == Some(pref),
            None => m == Some(LUCIA_MODEL) || m == Some(JASON_MODEL),
        };
        if is_story_partner {
            if let (Ok(pos), Ok(handle)) = (ped.position(), ped.handle()) {
                let info = PartnerInfo {
                    handle,
                    identity: identity_of(ped),
                    distance: my_pos.distance(pos),
                };
                return Some((*ped, info));
            }
        }
    }

    // 3. Nearest friendly non-ambient follower (actively following or non-ambient companion).
    let mut fallback_non_ambient: Option<(Ped<'g>, PartnerInfo)> = None;
    for ped in &nearby {
        if ped.entity().address() == my_addr || !ped_alive(ped) {
            continue;
        }
        if ped.is_ambient().unwrap_or(true) {
            continue;
        }
        let Ok(pos) = ped.position() else { continue };
        let Ok(handle) = ped.handle() else { continue };
        let info = PartnerInfo {
            handle,
            identity: PartnerIdentity::Follower,
            distance: my_pos.distance(pos),
        };
        let is_following = ped
            .task_of(TaskKind::FOLLOW)
            .map(|t| t.status(g).is_active())
            .unwrap_or(false);
        if is_following {
            return Some((*ped, info));
        }
        if fallback_non_ambient.is_none() {
            fallback_non_ambient = Some((*ped, info));
        }
    }

    fallback_non_ambient
}

/// Scans nearby world objects around the player and returns a prioritized loot queue.
fn scan_loot_targets(
    g: &Game<'_>,
    partner_pos: Vec3,
    scan_radius: f32,
    looted: &BTreeSet<EntityKey>,
) -> Vec<LootTarget> {
    let Ok(me) = g.player() else {
        return Vec::new();
    };
    let Ok(player_pos) = me.position() else {
        return Vec::new();
    };
    let player_interior = me.interior().ok().flatten();
    let Ok(objects) = g.nearby_objects(scan_radius) else {
        return Vec::new();
    };

    let mut candidates = Vec::with_capacity(objects.len().min(64));
    for obj in objects {
        let Ok(pos) = obj.position() else { continue };
        let is_pickup = obj.is_pickup().unwrap_or(false);
        let model_hash = obj.model().map(|m| m.hash()).unwrap_or(0);
        let (health, max_health) = obj.health().unwrap_or((0.0, 0.0));
        let interior = if !is_pickup && player_interior.is_some() {
            obj.interior().ok().flatten()
        } else {
            None
        };
        candidates.push(CandidateInput {
            key: (obj.address(), obj.slot()),
            model_hash,
            pos,
            is_pickup,
            interior,
            health,
            max_health,
        });
    }

    build_loot_queue(
        &candidates,
        player_pos,
        partner_pos,
        player_interior,
        scan_radius,
        looted,
    )
}

/// Finds a live world `Object` matching `key`, if it still exists.
fn find_live_object<'g>(g: &'g Game<'g>, key: EntityKey) -> Option<Object<'g>> {
    g.objects()
        .into_iter()
        .find(|o| o.address() == key.0 && o.slot() == key.1 && o.is_alive())
}

/// Commands the partner to begin looting the area immediately.
fn order_partner_loot(g: &Game<'_>, st: &mut State, silent_if_empty: bool) -> Result<()> {
    let Some((partner, info)) = discover_partner(g) else {
        st.active_partner = None;
        if !silent_if_empty {
            let _ = g.notify("No partner found nearby (within 60 m)");
        }
        return Ok(());
    };
    let partner_pos = partner.position()?;
    st.active_partner = Some(info);

    let queue = scan_loot_targets(g, partner_pos, st.radius(), &st.looted_keys);
    if queue.is_empty() {
        st.remaining_targets = 0;
        if !silent_if_empty {
            let _ = g.notify(&format!(
                "No unlooted valuables within {:.0} m",
                st.radius()
            ));
        }
        return Ok(());
    }

    let first = queue[0];
    let count = queue.len();
    let now = g.now_ms();

    let _ = partner.clear_tasks();
    let _ = partner.go_to(first.pos, st.move_speed.gait());

    st.remaining_targets = count;
    st.phase = PartnerPhase::MovingToTarget {
        target: first,
        started_ms: now,
        last_reissue_ms: now,
    };

    let plural = if count == 1 { "target" } else { "targets" };
    let _ = g.notify(&format!(
        "{} is looting the area ({} {})...",
        info.identity.name(),
        count,
        plural
    ));
    viper::log!(
        "partner-loot: {} started looting ({} targets within {:.0}m)",
        info.identity.name(),
        count,
        st.radius()
    );
    Ok(())
}

/// Orders the partner to stop looting and regroup with the player.
fn order_partner_regroup(g: &Game<'_>, st: &mut State, reason_toast: Option<&str>) -> Result<()> {
    let partner_pair = st
        .active_partner
        .and_then(|info| {
            g.ped_from_handle(info.handle)
                .filter(|p| p.is_alive())
                .map(|p| (p, info))
        })
        .or_else(|| discover_partner(g));

    st.remaining_targets = 0;
    let Some((partner, info)) = partner_pair else {
        st.phase = PartnerPhase::Idle;
        st.active_partner = None;
        if let Some(msg) = reason_toast {
            let _ = g.notify(msg);
        } else {
            let _ = g.notify("No partner found nearby");
        }
        return Ok(());
    };

    st.active_partner = Some(info);
    let me = g.player()?;
    let _ = partner.clear_tasks();
    let _ = partner.follow(
        &me.entity(),
        Vec3::new(-1.5, -1.5, 0.0),
        st.move_speed.gait(),
        Some(15_000),
    );
    st.phase = PartnerPhase::Regrouping {
        started_ms: g.now_ms(),
    };

    if let Some(msg) = reason_toast {
        let _ = g.notify(msg);
    } else {
        let _ = g.notify(&format!("{} regrouping!", info.identity.name()));
    }
    Ok(())
}

/// Advances the partner to the next closest unlooted target, or regroups if the area is clear.
fn advance_to_next_target(g: &Game<'_>, st: &mut State, partner: &Ped<'_>, info: PartnerInfo) {
    let Ok(partner_pos) = partner.position() else {
        st.phase = PartnerPhase::Idle;
        return;
    };
    let queue = scan_loot_targets(g, partner_pos, st.radius(), &st.looted_keys);
    if let Some(&next) = queue.first() {
        let now = g.now_ms();
        let _ = partner.clear_tasks();
        let _ = partner.go_to(next.pos, st.move_speed.gait());
        st.remaining_targets = queue.len();
        st.phase = PartnerPhase::MovingToTarget {
            target: next,
            started_ms: now,
            last_reissue_ms: now,
        };
    } else {
        let msg = format!("Area cleared — {} regrouping!", info.identity.name());
        let _ = order_partner_regroup(g, st, Some(&msg));
    }
}

/// Transitions from moving to the ~1.2s face + crouch grab sequence.
fn begin_grab_sequence(g: &Game<'_>, st: &mut State, partner: &Ped<'_>, target: LootTarget) {
    let now = g.now_ms();
    let _ = partner.clear_tasks();

    if let Some(obj) = find_live_object(g, target.key) {
        let _ = partner.face(&obj.entity(), Some(450));
    } else if let Ok(p_pos) = partner.position() {
        let _ = partner.turn_to(heading_toward(p_pos, target.pos), Some(450));
    }

    let cash_before = g.player().ok().and_then(|me| me.cash().ok()).unwrap_or(0);
    st.phase = PartnerPhase::Grabbing {
        target,
        started_ms: now,
        crouched: false,
        cash_before,
    };
}

/// Finishes collecting a target, removes pickup if applicable, credits wallet, and moves on.
fn finish_grab_target(
    g: &Game<'_>,
    st: &mut State,
    partner: &Ped<'_>,
    info: PartnerInfo,
    target: LootTarget,
    cash_before: u32,
) {
    st.mark_looted(target.key);

    // If this was a live world pickup, remove it cleanly when the partner bags it.
    if target.tier == LootTier::Pickup {
        if let Some(obj) = find_live_object(g, target.key) {
            if obj.is_pickup().unwrap_or(false) {
                // SAFETY: `find_live_object` verified the object is live in the object pool.
                unsafe { engine::delete_object(obj.address()) };
            }
        }
    }

    // Credit wallet payout if the game did not already auto-credit cash natively.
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

    let label = target.tier.label(target.model_hash);
    let _ = g.notify(&format!(
        "{} grabbed {} (+{})",
        info.identity.name(),
        label,
        format_dollars(credited as u64)
    ));

    advance_to_next_target(g, st, partner, info);
}

/// Main background state machine tick (runs every `TICK_INTERVAL_MS`).
fn tick_state(g: &Game<'_>, st: &mut State) {
    let now = g.now_ms();
    let Ok(me) = g.player() else {
        return;
    };
    let Ok(my_pos) = me.position() else {
        return;
    };

    // Refresh live partner discovery / distance.
    let active = match st.phase {
        PartnerPhase::Idle => {
            let found = discover_partner(g);
            st.active_partner = found.map(|(_, info)| info);
            found
        }
        _ => {
            let existing = st.active_partner.and_then(|mut info| {
                let ped = g.ped_from_handle(info.handle)?;
                if !ped.is_alive() || ped.death_state().map(|d| d.is_dead()).unwrap_or(false) {
                    return None;
                }
                if let Ok(pos) = ped.position() {
                    info.distance = my_pos.distance(pos);
                }
                Some((ped, info))
            });
            match existing {
                Some(pair) => {
                    st.active_partner = Some(pair.1);
                    Some(pair)
                }
                None => {
                    st.phase = PartnerPhase::Idle;
                    st.remaining_targets = 0;
                    st.active_partner = None;
                    let _ = g.notify("Partner unavailable — looting stopped");
                    return;
                }
            }
        }
    };

    match st.phase {
        PartnerPhase::Idle => {
            if st.auto_loot
                && active.is_some()
                && now.saturating_sub(st.last_auto_trigger_ms) >= AUTO_LOOT_COOLDOWN_MS
            {
                let in_interior = me.interior().ok().flatten().is_some();
                let armed_or_wanted =
                    me.is_armed().unwrap_or(false) || me.wanted_level().unwrap_or(0) > 0;
                if in_interior && armed_or_wanted {
                    st.last_auto_trigger_ms = now;
                    let _ = order_partner_loot(g, st, true);
                }
            }
        }

        PartnerPhase::MovingToTarget {
            target,
            started_ms,
            last_reissue_ms,
        } => {
            let Some((partner, info)) = active else {
                st.phase = PartnerPhase::Idle;
                return;
            };
            let Ok(partner_pos) = partner.position() else {
                st.phase = PartnerPhase::Idle;
                return;
            };

            // If a pickup was already collected by the player while the partner was en route, advance.
            if target.tier == LootTier::Pickup && find_live_object(g, target.key).is_none() {
                st.mark_looted(target.key);
                advance_to_next_target(g, st, &partner, info);
                return;
            }

            let dist = partner_pos.distance(target.pos);
            let elapsed = now.saturating_sub(started_ms);
            let since_reissue = now.saturating_sub(last_reissue_ms);

            match evaluate_move_progress(dist, elapsed, since_reissue) {
                MoveProgress::Arrived | MoveProgress::TimedOutReachable => {
                    begin_grab_sequence(g, st, &partner, target);
                }
                MoveProgress::TimedOutSkip => {
                    viper::log!(
                        "partner-loot: skipping blocked target at ({:.1}, {:.1}, {:.1}) after {}ms (dist={:.1}m)",
                        target.pos.x,
                        target.pos.y,
                        target.pos.z,
                        elapsed,
                        dist
                    );
                    st.mark_looted(target.key);
                    advance_to_next_target(g, st, &partner, info);
                }
                MoveProgress::ReissueNav => {
                    let _ = partner.go_to(target.pos, st.move_speed.gait());
                    st.phase = PartnerPhase::MovingToTarget {
                        target,
                        started_ms,
                        last_reissue_ms: now,
                    };
                }
                MoveProgress::KeepMoving => {}
            }
        }

        PartnerPhase::Grabbing {
            target,
            started_ms,
            crouched,
            cash_before,
        } => {
            let Some((partner, info)) = active else {
                st.phase = PartnerPhase::Idle;
                return;
            };
            let elapsed = now.saturating_sub(started_ms);

            if !crouched && elapsed >= CROUCH_DELAY_MS {
                issue_crouch_task(&partner, CROUCH_TASK_MS);
                st.phase = PartnerPhase::Grabbing {
                    target,
                    started_ms,
                    crouched: true,
                    cash_before,
                };
            } else if elapsed >= GRAB_DURATION_MS {
                finish_grab_target(g, st, &partner, info, target, cash_before);
            }
        }

        PartnerPhase::Regrouping { started_ms } => {
            let Some((_, info)) = active else {
                st.phase = PartnerPhase::Idle;
                return;
            };
            if info.distance <= REGROUP_DONE_DIST_M
                || now.saturating_sub(started_ms) >= REGROUP_TIMEOUT_MS
            {
                st.phase = PartnerPhase::Idle;
                st.remaining_targets = 0;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// In-Game Menu (`Partner Loot Command v0.1.0`)
// ---------------------------------------------------------------------------

struct LootMenu {
    state: Rc<RefCell<State>>,
}

impl LootMenu {
    fn build_main(&self, g: &Game<'_>) -> Page {
        let mut st = self.state.borrow_mut();
        st.last_menu_refresh_ms = g.now_ms();
        if matches!(st.phase, PartnerPhase::Idle) {
            st.active_partner = discover_partner(g).map(|(_, info)| info);
        }

        let radius_m = st.radius();
        let status_str = st.status_summary();
        let stats_str = format!(
            "Items Looted: {} · Total: {}",
            st.session_items_looted,
            format_dollars(st.session_total_cash)
        );

        let rows = vec![
            Row::action("Order Partner: Loot Area")
                .detail("Alt+L")
                .description(
                    "Send your partner to sprint/jog to and bag nearby cash pickups, jewelry cases, and valuables",
                ),
            Row::action("Order Partner: Regroup / Stop")
                .description("Cancel active looting and have your partner follow you again"),
            Row::toggle("Auto-Loot When Robbing", st.auto_loot).description(
                "Automatically order your partner to loot when you are inside a store with a weapon drawn or wanted level active",
            ),
            Row::action("Loot Scan Radius")
                .detail(format!("{radius_m:.0} m"))
                .description("Cycle scan radius: 20 m -> 35 m -> 50 m -> 60 m"),
            Row::action("Partner Move Speed")
                .detail(st.move_speed.label())
                .description("Switch partner movement speed while looting: Jog or Sprint"),
            Row::action("Status")
                .detail(status_str)
                .description("Live partner discovery, distance, and current looting state"),
            Row::action("Session Loot")
                .detail(stats_str)
                .description("Total valuables bagged and cash credited this session"),
        ];

        Page::new(PAGE_MAIN, "Partner Loot Command v0.1.0", rows)
    }

    fn refresh_main(&self, g: &Game<'_>, menu: &mut Menu) {
        let refreshed = self.build_main(g);
        if let Some(p) = menu.page_mut() {
            if p.id == PAGE_MAIN {
                p.title = refreshed.title;
                p.set_rows(refreshed.rows);
            }
        }
    }
}

impl MenuHandler for LootMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        Ok(self.build_main(g))
    }

    fn tick(&mut self, g: &Game<'_>, menu: &mut Menu) {
        let should_refresh = {
            let st = self.state.borrow();
            g.now_ms().saturating_sub(st.last_menu_refresh_ms) >= MENU_REFRESH_MS
        };
        if !should_refresh {
            return;
        }
        if menu.page().is_some_and(|p| p.id == PAGE_MAIN) {
            self.refresh_main(g, menu);
        }
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        match event {
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_LOOT_NOW,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    order_partner_loot(g, &mut st, false)?;
                }
                self.refresh_main(g, menu);
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_REGROUP,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    order_partner_regroup(g, &mut st, None)?;
                }
                self.refresh_main(g, menu);
            }
            Event::Toggled {
                page: PAGE_MAIN,
                row: ROW_AUTO_LOOT,
                on,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.auto_loot = on;
                    st.save_settings(g);
                }
                self.refresh_main(g, menu);
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_RADIUS,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.radius_idx = (st.radius_idx + 1) % RADIUS_PRESETS.len();
                    st.save_settings(g);
                }
                self.refresh_main(g, menu);
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_SPEED,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    st.move_speed = st.move_speed.toggle();
                    st.save_settings(g);
                }
                self.refresh_main(g, menu);
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_STATUS | ROW_STATS,
            } => {
                self.refresh_main(g, menu);
            }
            _ => {}
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Mod Entry Point
// ---------------------------------------------------------------------------

fn register(m: &mut Mod) {
    m.description(
        "Order your partner (Lucia, Jason, or friendly follower) to autonomously loot nearby cash pickups, smashed jewelry cases, and store valuables.",
    );

    let state = Rc::new(RefCell::new(State::new()));

    // Standardized Mod Menu button (auto-assigned free F5–F12 key by VIper Launcher).
    m.mod_menu(LootMenu {
        state: state.clone(),
    });

    // Primary hotkey: Alt+L (auto-seeded into mods/viper_partner_loot.toml [keys]).
    {
        let st_rc = state.clone();
        m.action("partner_loot", Chord::new(Key::L).alt(), move |g| {
            let mut st = st_rc.borrow_mut();
            order_partner_loot(g, &mut st, false)
        });
    }

    // Regroup / Stop action (unbound by default; rebindable in Key Bindings).
    {
        let st_rc = state.clone();
        m.action("partner_regroup", Key::None, move |g| {
            let mut st = st_rc.borrow_mut();
            order_partner_regroup(g, &mut st, None)
        });
    }

    // Startup: seed TOML keybindings, load persisted settings, and start state machine loop.
    {
        let st_rc = state.clone();
        m.on_start(move |g| {
            ensure_launcher_keybindings_seeded();
            {
                let mut st = st_rc.borrow_mut();
                st.load_settings(g);
            }
            let tick_rc = st_rc.clone();
            let id = g.every(TICK_INTERVAL_MS, move |g| {
                let mut st = tick_rc.borrow_mut();
                tick_state(g, &mut st);
                Ok(Flow::Continue)
            });
            st_rc.borrow_mut().tick_task = Some(id);
            viper::log!("partner-loot: v0.1.0 ready (default hotkey Alt+L)");
            Ok(())
        });
    }

    // Hot-reload cleanup: stop repeating task and release partner tasks if mid-loot.
    {
        let st_rc = state;
        m.on_unload(move |g| {
            let mut st = st_rc.borrow_mut();
            if let Some(id) = st.tick_task.take() {
                g.cancel(id);
            }
            if !matches!(st.phase, PartnerPhase::Idle) {
                if let Some(info) = st.active_partner {
                    if let Some(ped) = g.ped_from_handle(info.handle) {
                        let _ = ped.clear_tasks();
                    }
                }
                st.phase = PartnerPhase::Idle;
            }
            Ok(())
        });
    }
}

// ---------------------------------------------------------------------------
// Host Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(
        addr: usize,
        slot: u32,
        x: f32,
        y: f32,
        z: f32,
        is_pickup: bool,
        interior: Option<u32>,
        health: f32,
        max_health: f32,
    ) -> CandidateInput {
        CandidateInput {
            key: (addr, slot),
            model_hash: (addr as u64) ^ 0xDEAD_BEEF,
            pos: Vec3::new(x, y, z),
            is_pickup,
            interior,
            health,
            max_health,
        }
    }

    #[test]
    fn loot_classification_and_priority_orders_pickups_then_smashed_then_props() {
        let player = Vec3::new(0.0, 0.0, 10.0);
        let partner = Vec3::new(1.0, 0.0, 10.0);
        let interior = Some(42);
        let looted = BTreeSet::new();

        let candidates = [
            // Farther pickup (15m from partner)
            cand(0x100, 1, 16.0, 0.0, 10.0, true, interior, 0.0, 0.0),
            // Closer pickup (4m from partner)
            cand(0x101, 2, 5.0, 0.0, 10.0, true, interior, 0.0, 0.0),
            // Smashed jewelry case (2m from partner)
            cand(0x200, 3, 3.0, 0.0, 10.0, false, interior, 25.0, 100.0),
            // Intact store register (1.5m from partner)
            cand(0x300, 4, 2.5, 0.0, 10.0, false, interior, 100.0, 100.0),
            // Static wall / architectural prop (max_health == 0) -> must be ignored
            cand(0x400, 5, 2.0, 0.0, 10.0, false, interior, 0.0, 0.0),
            // Ceiling chandelier (dz = 3.5m > 2.2m) -> must be ignored
            cand(0x500, 6, 2.0, 0.0, 13.5, false, interior, 50.0, 100.0),
            // Prop in a different interior -> must be ignored
            cand(0x600, 7, 2.0, 0.0, 10.0, false, Some(99), 50.0, 100.0),
            // Out of scan radius (40m > 35m) -> must be ignored
            cand(0x700, 8, 40.0, 0.0, 10.0, true, interior, 0.0, 0.0),
        ];

        let queue = build_loot_queue(&candidates, player, partner, interior, 35.0, &looted);
        assert_eq!(queue.len(), 4);
        assert_eq!(queue[0].key, (0x101, 2)); // closest Pickup
        assert_eq!(queue[0].tier, LootTier::Pickup);
        assert_eq!(queue[1].key, (0x100, 1)); // farther Pickup
        assert_eq!(queue[1].tier, LootTier::Pickup);
        assert_eq!(queue[2].key, (0x200, 3)); // SmashedDisplay
        assert_eq!(queue[2].tier, LootTier::SmashedDisplay);
        assert_eq!(queue[3].key, (0x300, 4)); // StoreProp
        assert_eq!(queue[3].tier, LootTier::StoreProp);
    }

    #[test]
    fn outdoors_only_targets_real_pickups() {
        let player = Vec3::new(0.0, 0.0, 10.0);
        let partner = Vec3::new(2.0, 0.0, 10.0);
        let looted = BTreeSet::new();

        let candidates = [
            cand(0x100, 1, 5.0, 0.0, 10.0, true, None, 0.0, 0.0),
            cand(0x200, 2, 3.0, 0.0, 10.0, false, None, 10.0, 100.0),
            cand(0x300, 3, 2.5, 0.0, 10.0, false, None, 100.0, 100.0),
        ];

        let queue = build_loot_queue(&candidates, player, partner, None, 35.0, &looted);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].key, (0x100, 1));
        assert_eq!(queue[0].tier, LootTier::Pickup);
    }

    #[test]
    fn already_looted_deduplication_prevents_revisiting_and_bounds_history() {
        let player = Vec3::new(0.0, 0.0, 10.0);
        let partner = Vec3::new(0.0, 0.0, 10.0);
        let mut st = State::new();

        let c1 = cand(0x10, 1, 3.0, 0.0, 10.0, true, None, 0.0, 0.0);
        let c2 = cand(0x20, 2, 6.0, 0.0, 10.0, true, None, 0.0, 0.0);

        let q1 = build_loot_queue(&[c1, c2], player, partner, None, 35.0, &st.looted_keys);
        assert_eq!(q1.len(), 2);
        assert_eq!(q1[0].key, (0x10, 1));

        st.mark_looted((0x10, 1));
        // Marking the same key twice is idempotent.
        st.mark_looted((0x10, 1));
        assert_eq!(st.looted_keys.len(), 1);
        assert_eq!(st.looted_order.len(), 1);

        let q2 = build_loot_queue(&[c1, c2], player, partner, None, 35.0, &st.looted_keys);
        assert_eq!(q2.len(), 1);
        assert_eq!(q2[0].key, (0x20, 2));

        // Verify history cap evicts oldest keys cleanly.
        for i in 0..(MAX_LOOTED_HISTORY + 10) {
            st.mark_looted((0x1000 + i, i as u32));
        }
        assert_eq!(st.looted_keys.len(), MAX_LOOTED_HISTORY);
        assert_eq!(st.looted_order.len(), MAX_LOOTED_HISTORY);
        assert!(!st.looted_keys.contains(&(0x10, 1)));
    }

    #[test]
    fn stuck_timeout_advancement_handles_arrival_counter_reach_and_skip() {
        // Within arrival threshold -> Arrived immediately.
        assert_eq!(evaluate_move_progress(1.5, 500, 500), MoveProgress::Arrived);
        assert_eq!(evaluate_move_progress(1.8, 0, 0), MoveProgress::Arrived);

        // Moving normally before reissue interval -> KeepMoving.
        assert_eq!(
            evaluate_move_progress(5.0, 1_000, 1_000),
            MoveProgress::KeepMoving
        );

        // Past nav reissue interval -> ReissueNav.
        assert_eq!(
            evaluate_move_progress(5.0, 2_500, 2_100),
            MoveProgress::ReissueNav
        );

        // Stuck timeout right next to a jewelry counter (<= 3.2m) -> still grabs it!
        assert_eq!(
            evaluate_move_progress(2.6, STUCK_TIMEOUT_MS, 500),
            MoveProgress::TimedOutReachable
        );

        // Stuck timeout far away (> 3.2m, blocked by wall/door) -> skip and advance!
        assert_eq!(
            evaluate_move_progress(7.5, STUCK_TIMEOUT_MS, 500),
            MoveProgress::TimedOutSkip
        );
    }

    #[test]
    fn toml_keybind_seeding_adds_alt_l_and_preserves_existing_bindings() {
        // Fresh TOML with only menu key -> seeds partner_loot = "Alt+L" and partner_regroup = "None".
        let seeded = seed_missing_keybindings_toml("[keys]\nmenu = \"F8\"\n")
            .expect("expected missing partner_loot keys to be seeded");
        let (cfg, _) = Config::parse(&seeded);
        assert_eq!(cfg.get("keys.menu"), Some("F8"));
        assert_eq!(cfg.get("keys.partner_loot"), Some("Alt+L"));
        assert_eq!(cfg.get("keys.partner_regroup"), Some("None"));

        // Running again on already-seeded TOML is a no-op.
        assert!(seed_missing_keybindings_toml(&seeded).is_none());

        // Custom user rebind is preserved while missing keys are still seeded.
        let custom = "[keys]\nmenu = \"F9\"\npartner_loot = \"Ctrl+L\"\n";
        let updated = seed_missing_keybindings_toml(custom)
            .expect("expected missing partner_regroup to be seeded");
        let (cfg2, _) = Config::parse(&updated);
        assert_eq!(cfg2.get("keys.menu"), Some("F9"));
        assert_eq!(cfg2.get("keys.partner_loot"), Some("Ctrl+L"));
        assert_eq!(cfg2.get("keys.partner_regroup"), Some("None"));
    }

    #[test]
    fn format_dollars_and_tier_payouts_are_valid() {
        assert_eq!(format_dollars(0), "$0");
        assert_eq!(format_dollars(850), "$850");
        assert_eq!(format_dollars(1_250), "$1,250");
        assert_eq!(format_dollars(1_000_000), "$1,000,000");

        let p_pickup = LootTier::Pickup.payout(0x1234_5678, 7);
        assert!((550..=1_150).contains(&p_pickup));
        let p_smashed = LootTier::SmashedDisplay.payout(0x1234_5678, 7);
        assert!((850..=1_450).contains(&p_smashed));
        let p_prop = LootTier::StoreProp.payout(0x1234_5678, 7);
        assert!((350..=650).contains(&p_prop));
    }
}
