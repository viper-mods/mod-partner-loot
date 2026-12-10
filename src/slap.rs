//! Slap & Relationship: a playful slap or pat between Jason and Lucia, with reactions that depend on
//! a saved 0-100 relationship score and on recent tension (aiming at, firing near or hurting the
//! partner).
//!
//! The animation poses the bones directly (`crSkeleton`) and drives the partner's face through
//! `FacialController`. It never hurts the partner and keeps them friendly.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::audio;
use viper::controls;
use viper::facial::{quat_from_euler, quat_mul, quat_normalize, FacialController, FacialPreset, SkeletonBufferView};
use viper::glb::bones as skel_bones;
use viper::native_mesh;
use viper::{DeathState, Flow, Game, Ped, Relationship, RelationshipGroup, Result, ScriptHandle, TaskId, TaskKind, Vec3};

use crate::partner::{self, Partner, Role, Search};
use crate::State;

/// Frontend HUD sound set and sounds.
const MENU_SOUNDS: u32 = 0xC39B_8368;
const SOUND_OK: u32 = 0x2290_93E8;
const SOUND_NO: u32 = 0x9437_2832;

const SLAP_COOLDOWN_MS: u64 = 3_000;
/// Tension after hostile or reckless actions near the partner.
const TENSION_HOSTILE_MS: u64 = 30_000;
/// Extra tension after a bad-terms slap.
const TENSION_BAD_SLAP_MS: u64 = 15_000;
/// Minimum time between tension penalties.
const TENSION_THROTTLE_MS: u64 = 5_000;
/// How close the partner must be for the tension watcher to care.
pub const WATCH_RANGE_M: f32 = 12.0;

pub const RELATIONSHIP_DEFAULT: i32 = 70;
pub const RELATIONSHIP_TENSE: i32 = 35;
const RELATIONSHIP_MIN: i32 = 0;
const RELATIONSHIP_MAX: i32 = 100;
const GOOD_TERMS_THRESHOLD: i32 = 50;
const GOOD_TERMS_DELTA: i32 = 3;
const BAD_TERMS_DELTA: i32 = -5;

/// Interaction range presets (metres).
pub const RANGE_PRESETS: [f32; 3] = [2.0, 2.5, 3.5];
const DEFAULT_RANGE_IDX: usize = 1;

// Store keys (the old Partner Slap keys, now under `partner_slap.`; see `migrate`).
const STORE_RELATIONSHIP: &str = "partner_slap.relationship";
const STORE_MUTUAL_MODE: &str = "partner_slap.mutual_mode";
const STORE_SLAP_BACK: &str = "partner_slap.slap_back";
const STORE_RANGE_IDX: &str = "partner_slap.range_idx";

// --- Rules (host-testable) --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlapOutcome {
    GoodTerms { delta: i32, new_level: i32 },
    BadTerms { delta: i32, new_level: i32 },
}

impl SlapOutcome {
    fn is_good(self) -> bool {
        matches!(self, Self::GoodTerms { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelationshipState {
    pub level: i32,
    tension_until_ms: u64,
    last_tension_penalty_ms: u64,
}

impl Default for RelationshipState {
    fn default() -> Self {
        Self::new(RELATIONSHIP_DEFAULT)
    }
}

impl RelationshipState {
    fn new(level: i32) -> Self {
        Self { level: level.clamp(RELATIONSHIP_MIN, RELATIONSHIP_MAX), tension_until_ms: 0, last_tension_penalty_ms: 0 }
    }

    pub fn is_recently_hostile(&self, now_ms: u64) -> bool {
        now_ms < self.tension_until_ms
    }

    fn is_good_terms(&self, now_ms: u64) -> bool {
        self.level >= GOOD_TERMS_THRESHOLD && !self.is_recently_hostile(now_ms)
    }

    pub fn status_label(&self, now_ms: u64) -> &'static str {
        if self.is_recently_hostile(now_ms) {
            "Tense (Recent Hostility)"
        } else if self.level >= GOOD_TERMS_THRESHOLD {
            "Good Terms"
        } else {
            "Tense"
        }
    }

    pub fn adjust(&mut self, delta: i32) -> i32 {
        self.level = (self.level + delta).clamp(RELATIONSHIP_MIN, RELATIONSHIP_MAX);
        self.level
    }

    pub fn set_level(&mut self, value: i32) -> i32 {
        self.level = value.clamp(RELATIONSHIP_MIN, RELATIONSHIP_MAX);
        self.level
    }

    pub fn clear_tension(&mut self) {
        self.tension_until_ms = 0;
    }

    /// A hostile or reckless act near the partner. Returns whether a penalty was applied (at most
    /// one per [`TENSION_THROTTLE_MS`]).
    fn record_hostility(&mut self, now_ms: u64, penalty: i32) -> bool {
        self.tension_until_ms = self.tension_until_ms.max(now_ms.saturating_add(TENSION_HOSTILE_MS));
        if self.last_tension_penalty_ms == 0 || now_ms.saturating_sub(self.last_tension_penalty_ms) >= TENSION_THROTTLE_MS {
            self.last_tension_penalty_ms = now_ms;
            if penalty > 0 {
                self.adjust(-penalty);
            }
            return true;
        }
        false
    }

    fn apply_slap(&mut self, now_ms: u64) -> SlapOutcome {
        if self.is_good_terms(now_ms) {
            SlapOutcome::GoodTerms { delta: GOOD_TERMS_DELTA, new_level: self.adjust(GOOD_TERMS_DELTA) }
        } else {
            let new_level = self.adjust(BAD_TERMS_DELTA);
            self.tension_until_ms = self.tension_until_ms.max(now_ms.saturating_add(TENSION_BAD_SLAP_MS));
            SlapOutcome::BadTerms { delta: BAD_TERMS_DELTA, new_level }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CooldownState {
    last_trigger_ms: Option<u64>,
}

impl CooldownState {
    fn try_trigger(&mut self, now_ms: u64, cooldown_ms: u64) -> core::result::Result<(), u64> {
        let rem = match self.last_trigger_ms {
            Some(last) => cooldown_ms.saturating_sub(now_ms.saturating_sub(last)),
            None => 0,
        };
        if rem > 0 {
            return Err(rem);
        }
        self.last_trigger_ms = Some(now_ms);
        Ok(())
    }
}

/// With `mutual_mode` off, only Jason (or a swapped player) slaps Lucia.
fn is_pair_allowed(player_role: Option<Role>, partner_role: Role, mutual_mode: bool) -> bool {
    mutual_mode || !matches!((player_role, partner_role), (Some(Role::Lucia), _) | (_, Role::Jason))
}

fn format_slap_toast(partner_role: Role, outcome: SlapOutcome, slap_back_enabled: bool, flavor_idx: usize) -> String {
    let who = partner_role.name();
    match outcome {
        SlapOutcome::GoodTerms { delta, new_level } => {
            let verb = match partner_role {
                Role::Lucia => ["laughed!", "smirked and winked!", "loved the attention!"][flavor_idx % 3],
                Role::Jason => ["smirked!", "chuckled!", "grinned back!"][flavor_idx % 3],
                Role::Partner => ["laughed!", "smirked!", "grinned back!"][flavor_idx % 3],
            };
            format!("{who} {verb} Relationship: {new_level}/100 (+{delta})")
        }
        SlapOutcome::BadTerms { delta, new_level } => {
            let verb = if slap_back_enabled {
                ["wasn't having it and slapped back!", "swatted your hand away!"][flavor_idx % 2]
            } else {
                ["wasn't having it!", "gave you a cold glare!"][flavor_idx % 2]
            };
            format!("{who} {verb} Relationship: {new_level}/100 ({delta})")
        }
    }
}

fn is_player_facing_pos(player_pos: Vec3, player_heading_rad: f32, target_pos: Vec3) -> bool {
    let dx = target_pos.x - player_pos.x;
    let dy = target_pos.y - player_pos.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 0.001 {
        return true;
    }
    let fwd = viper_rt::math::forward(player_heading_rad);
    let dot = fwd.x * dx + fwd.y * dy;
    // Within a 45 degree cone in front of the player.
    dot > 0.0 && (dot * dot) >= 0.5 * len_sq
}

// --- Animation --------------------------------------------------------------------------------------

/// Fractional part of a non-negative `f32` (no `fmodf` in `no_std`).
fn frac01(x: f32) -> f32 {
    let c = if x < 0.0 { 0.0 } else { x };
    c - (c as i32 as f32)
}

/// Smooth `0 -> 1 -> 0` over `[0, 1]`.
fn smooth_pulse(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    let s = 4.0 * c * (1.0 - c);
    s * s * (3.0 - 2.0 * s)
}

/// Adds a local Euler rotation (radians) to one bone; returns its index.
fn add_bone_euler(view: &mut SkeletonBufferView, skel: usize, bone_id: u32, pitch: f32, yaw: f32, roll: f32) -> Option<usize> {
    let idx = native_mesh::skeleton_bone_index(skel, bone_id)?;
    if idx < 0 {
        return None;
    }
    let bone_idx = idx as usize;
    let slot = view.bone_to_slot(bone_idx)?;
    let mut local = view.read_local(slot)?;
    local.rot = quat_normalize(quat_mul(local.rot, quat_from_euler(pitch, yaw, roll)));
    view.write_local(slot, local).then_some(bone_idx)
}

/// Poses bones on `ped` and propagates them. `rots`: `(bone, pitch, yaw, roll)`.
fn pose(ped: &Ped<'_>, rots: &[(u32, f32, f32, f32)]) {
    let skel = native_mesh::ped_skeleton(ped);
    if skel == 0 {
        return;
    }
    // SAFETY: `skel` is the live skeleton of `ped`.
    let Some(mut view) = (unsafe { SkeletonBufferView::from_skeleton(skel) }) else { return };
    let dirty: Vec<usize> = rots
        .iter()
        .filter_map(|&(bone, p, y, r)| add_bone_euler(&mut view, skel, bone, p, y, r))
        .collect();
    if !dirty.is_empty() {
        view.propagate_bones(&dirty);
    }
}

/// The player's right-arm slap or pat at phase `t` in `0..=1`.
fn pose_slap_swing(ped: &Ped<'_>, t: f32) {
    let env = smooth_pulse(t);
    if env < 0.01 {
        return;
    }
    // Wind-up (t < 0.35), forward pat, recovery.
    let swing = if t < 0.35 { -0.35 * smooth_pulse(t / 0.35) } else { smooth_pulse((t - 0.35) / 0.65) };
    pose(
        ped,
        &[
            (skel_bones::SKEL_SPINE2, 0.0, 0.12 * swing, 0.0),
            (skel_bones::SKEL_SPINE3, 0.06 * env, 0.16 * swing, 0.0),
            (skel_bones::SKEL_R_UPPER_ARM, 0.55 * env, 0.75 * swing, -0.25 * env),
            (skel_bones::SKEL_R_FOREARM, 0.30 * env, 0.45 * swing, 0.0),
            (skel_bones::SKEL_R_HAND, 0.25 * swing, 0.0, 0.15 * env),
        ],
    );
}

/// The partner's reaction at `elapsed_s` (about 1.25 s): a laughing nod on good terms, an annoyed
/// head-shake and optional slap-back on bad terms.
fn pose_partner_reaction(ped: &Ped<'_>, elapsed_s: f32, good_terms: bool, slap_back: bool) {
    let mut rots: Vec<(u32, f32, f32, f32)> = Vec::with_capacity(4);
    if good_terms {
        let t = ((elapsed_s - 0.18) / 1.02).clamp(0.0, 1.0);
        let env = smooth_pulse(t);
        if env > 0.01 {
            let nod = smooth_pulse(frac01(t * 2.0)) * 0.26 * env;
            rots.push((skel_bones::SKEL_SPINE3, -0.06 * env, 0.0, 0.05 * env));
            rots.push((skel_bones::SKEL_HEAD, nod, 0.10 * env, 0.14 * env));
        }
    } else {
        let t = ((elapsed_s - 0.18) / 1.12).clamp(0.0, 1.0);
        let env = smooth_pulse(t);
        if env > 0.01 {
            let phase = frac01(t * 3.0);
            let dir = if phase < 0.5 { smooth_pulse(phase * 2.0) } else { -smooth_pulse((phase - 0.5) * 2.0) };
            rots.push((skel_bones::SKEL_HEAD, -0.08 * env, 0.34 * dir * env, 0.0));
        }
        if slap_back && (0.45..=0.95).contains(&elapsed_s) {
            let senv = smooth_pulse((elapsed_s - 0.45) / 0.50);
            if senv > 0.01 {
                rots.push((skel_bones::SKEL_R_UPPER_ARM, 0.50 * senv, 0.70 * senv, -0.20 * senv));
                rots.push((skel_bones::SKEL_R_FOREARM, 0.28 * senv, 0.42 * senv, 0.0));
            }
        }
    }
    if !rots.is_empty() {
        pose(ped, &rots);
    }
}

struct ActiveSequence {
    started_ms: u64,
    duration_ms: u64,
    partner: Option<ScriptHandle>,
    good_terms: bool,
    slap_back: bool,
    slap_back_sfx_played: bool,
    facial: FacialController,
}

// --- State ------------------------------------------------------------------------------------------

pub struct SlapState {
    pub relationship: RelationshipState,
    cooldown: CooldownState,
    pub mutual_mode: bool,
    pub slap_back: bool,
    pub range_idx: usize,
    flavor_counter: usize,
    last_partner_addr: usize,
    last_partner_health: Option<i32>,
    last_player_fired_ms: u32,
    active_seq: Option<ActiveSequence>,
    pub anim_task: Option<TaskId>,
}

impl SlapState {
    pub fn new() -> Self {
        Self {
            relationship: RelationshipState::default(),
            cooldown: CooldownState::default(),
            mutual_mode: true,
            slap_back: true,
            range_idx: DEFAULT_RANGE_IDX,
            flavor_counter: 0,
            last_partner_addr: 0,
            last_partner_health: None,
            last_player_fired_ms: 0,
            active_seq: None,
            anim_task: None,
        }
    }

    pub fn range(&self) -> f32 {
        RANGE_PRESETS[self.range_idx % RANGE_PRESETS.len()]
    }

    pub fn cycle_range(&mut self) {
        self.range_idx = (self.range_idx + 1) % RANGE_PRESETS.len();
    }

    pub fn load(&mut self, g: &Game<'_>) {
        let store = g.store();
        if let Some(v) = store.get_i64(STORE_RELATIONSHIP) {
            self.relationship.set_level(v.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        }
        if let Some(v) = store.get_bool(STORE_MUTUAL_MODE) {
            self.mutual_mode = v;
        }
        if let Some(v) = store.get_bool(STORE_SLAP_BACK) {
            self.slap_back = v;
        }
        if let Some(v) = store.get_i64(STORE_RANGE_IDX) {
            if v >= 0 && (v as usize) < RANGE_PRESETS.len() {
                self.range_idx = v as usize;
            }
        }
    }

    pub fn save(&self, g: &Game<'_>) {
        let store = g.store();
        let _ = store.set(STORE_RELATIONSHIP, self.relationship.level);
        let _ = store.set(STORE_MUTUAL_MODE, self.mutual_mode);
        let _ = store.set(STORE_SLAP_BACK, self.slap_back);
        let _ = store.set(STORE_RANGE_IDX, self.range_idx);
    }

    /// Ends a running animation (feature off, mod unloading).
    pub fn stop(&mut self, g: &Game<'_>) {
        if let Some(id) = self.anim_task.take() {
            g.cancel(id);
        }
        self.active_seq = None;
    }
}

// --- Slap -------------------------------------------------------------------------------------------

fn is_ped_in_combat(g: &Game<'_>, ped: &Ped<'_>) -> bool {
    ped.task_of(TaskKind::FIGHT).map(|t| t.status(g).is_active()).unwrap_or(false)
}

/// The partner the slap would target right now.
pub fn slap_target<'g>(g: &'g Game<'g>, range: f32) -> Option<Partner<'g>> {
    partner::find(g, Search::protagonist_within(range))
}

pub fn trigger(g: &Game<'_>, state: &Rc<RefCell<State>>) -> Result<()> {
    let now = g.now_ms();
    if g.cutscene_active() {
        let _ = g.notify("Partner Slap: unavailable during a cutscene.");
        return Ok(());
    }
    let me = g.player()?;
    if !me.is_alive() || me.death_state().unwrap_or(DeathState::Alive) != DeathState::Alive {
        return Ok(());
    }
    if me.vehicle()?.is_some() {
        let _ = g.notify("Partner Slap: step out of the vehicle first.");
        return Ok(());
    }
    let (range, mutual_mode) = {
        let st = state.borrow();
        (st.slap.range(), st.slap.mutual_mode)
    };
    let Some(partner) = slap_target(g, range) else {
        let _ = g.notify(&format!("Partner Slap: no partner within {range:.1}m."));
        return Ok(());
    };
    if !is_pair_allowed(partner.player_role, partner.role, mutual_mode) {
        let _ = g.notify("Partner Slap: enable Mutual Mode to slap Jason as Lucia.");
        return Ok(());
    }
    if partner.ped.vehicle()?.is_some() {
        let _ = g.notify(&format!("Partner Slap: {} is inside a vehicle.", partner.role.name()));
        return Ok(());
    }

    // Not during combat or while aiming or shooting.
    let player_ped = me.entity().as_ped();
    let player_in_combat = player_ped.as_ref().is_some_and(|p| is_ped_in_combat(g, p));
    let armed_and_aiming = player_ped.as_ref().and_then(|p| p.is_armed().ok()).unwrap_or(false)
        && (controls::pressed(g, controls::AIM) || controls::pressed(g, controls::ATTACK));
    if player_in_combat || is_ped_in_combat(g, &partner.ped) || armed_and_aiming {
        let _ = g.notify("Partner Slap: not while in combat!");
        return Ok(());
    }

    let (outcome, slap_back, flavor_idx) = {
        let mut st = state.borrow_mut();
        let slap = &mut st.slap;
        if let Err(rem_ms) = slap.cooldown.try_trigger(now, SLAP_COOLDOWN_MS) {
            let _ = g.notify(&format!("Partner Slap: cooldown ({}s)...", rem_ms.div_ceil(1000)));
            return Ok(());
        }
        let outcome = slap.relationship.apply_slap(now);
        let flavor_idx = slap.flavor_counter;
        slap.flavor_counter = slap.flavor_counter.wrapping_add(1);
        slap.save(g);
        (outcome, slap.slap_back, flavor_idx)
    };

    // Keep the partner friendly: same group, companions, no fight task.
    let _ = partner.ped.set_relationship_group(RelationshipGroup::PLAYER);
    let _ = g.set_relationship_both(RelationshipGroup::PLAYER, RelationshipGroup::PLAYER, Relationship::Companion);
    if let Ok(t) = partner.ped.task_of(TaskKind::FIGHT) {
        if t.status(g).is_active() {
            t.cancel(g);
        }
    }
    if let Some(ref p_ped) = player_ped {
        let _ = p_ped.face(&partner.ped.entity(), Some(900));
    }
    let _ = partner.ped.face(&me.entity(), Some(1400));

    let mut facial = FacialController::new();
    facial.enabled = true;
    facial.set_preset(match (outcome.is_good(), partner.role) {
        (true, Role::Jason) => FacialPreset::Smirk,
        (true, _) => FacialPreset::Happy,
        (false, _) => FacialPreset::Angry,
    });

    let _ = audio::play_frontend(g, MENU_SOUNDS, if outcome.is_good() { SOUND_OK } else { SOUND_NO });
    let toast = format_slap_toast(partner.role, outcome, slap_back, flavor_idx);
    let _ = g.notify(&toast);
    viper::log!("partner-slap: {toast}");

    state.borrow_mut().slap.active_seq = Some(ActiveSequence {
        started_ms: now,
        duration_ms: if outcome.is_good() { 1_250 } else { 1_350 },
        partner: partner.ped.handle().ok(),
        good_terms: outcome.is_good(),
        slap_back,
        slap_back_sfx_played: false,
        facial,
    });
    ensure_anim_loop(g, state);
    Ok(())
}

fn ensure_anim_loop(g: &Game<'_>, state: &Rc<RefCell<State>>) {
    if state.borrow().slap.anim_task.is_some() {
        return;
    }
    let st_cl = Rc::clone(state);
    let id = g.every(25, move |g| {
        let now = g.now_ms();
        let mut st = st_cl.borrow_mut();
        let slap = &mut st.slap;
        let Some(seq) = slap.active_seq.as_mut() else {
            slap.anim_task = None;
            return Ok(Flow::Stop);
        };
        let elapsed_ms = now.saturating_sub(seq.started_ms);
        if elapsed_ms >= seq.duration_ms || g.cutscene_active() {
            slap.active_seq = None;
            slap.anim_task = None;
            return Ok(Flow::Stop);
        }
        let elapsed_s = elapsed_ms as f32 * 0.001;

        // The player's swing over the first 0.48 s.
        if elapsed_s <= 0.48 {
            if let Some(p_ped) = g.player().ok().and_then(|me| me.entity().as_ped()) {
                pose_slap_swing(&p_ped, elapsed_s / 0.48);
            }
        }

        // The partner's body and face.
        if let Some(partner) = seq.partner.and_then(|h| g.ped_from_handle(h)).filter(|p| p.is_alive()) {
            pose_partner_reaction(&partner, elapsed_s, seq.good_terms, seq.slap_back);
            seq.facial.pose.intensity = smooth_pulse(elapsed_s / (seq.duration_ms as f32 * 0.001));
            let _ = seq.facial.apply_to_ped(&partner, elapsed_s);
            // Second cue when the partner slaps back (about 0.68 s).
            if !seq.good_terms && seq.slap_back && !seq.slap_back_sfx_played && elapsed_ms >= 680 {
                seq.slap_back_sfx_played = true;
                let _ = audio::play_frontend(g, MENU_SOUNDS, SOUND_NO);
                if let Ok(me) = g.player() {
                    let _ = partner.face(&me.entity(), Some(800));
                }
            }
        }
        Ok(Flow::Continue)
    });
    state.borrow_mut().slap.anim_task = Some(id);
}

// --- Tension watcher --------------------------------------------------------------------------------

/// Watches for aiming at, firing near or hurting the partner. `found` is the driver's partner
/// search result; only Jason or Lucia within [`WATCH_RANGE_M`] counts.
pub fn watch(g: &Game<'_>, st: &mut SlapState, found: Option<&Partner<'_>>) {
    if g.cutscene_active() {
        return;
    }
    let Ok(me) = g.player() else { return };
    if !me.is_alive() {
        return;
    }
    let Some(partner) = found.filter(|p| !p.follower && p.distance <= WATCH_RANGE_M) else {
        st.last_partner_addr = 0;
        st.last_partner_health = None;
        return;
    };
    let now = g.now_ms();
    let partner_addr = partner.ped.entity().address();
    let partner_hp = partner.ped.health().ok();
    let mut changed = false;

    // 1. The partner lost health while the player was right next to them.
    if st.last_partner_addr == partner_addr {
        if let (Some(prev), Some(cur)) = (st.last_partner_health, partner_hp) {
            if cur < prev && partner.distance <= 3.5 {
                changed |= st.relationship.record_hostility(now, 5);
            }
        }
    }
    st.last_partner_addr = partner_addr;
    st.last_partner_health = partner_hp;

    if let Some(p_ped) = me.entity().as_ped() {
        // 2. The player fired close to the partner.
        if let Ok(fired) = p_ped.last_fired_ms() {
            if fired != 0 && fired != st.last_player_fired_ms {
                st.last_player_fired_ms = fired;
                if partner.distance <= 8.0 {
                    changed |= st.relationship.record_hostility(now, 3);
                }
            }
        }
        // 3. The player aims a weapon at the partner.
        if p_ped.is_armed().unwrap_or(false) && controls::pressed(g, controls::AIM) {
            if let (Ok(mp), Ok(mh), Ok(pp)) = (me.position(), me.heading(), partner.ped.position()) {
                if is_player_facing_pos(mp, mh, pp) {
                    changed |= st.relationship.record_hostility(now, 2);
                }
            }
        }
    }
    if changed {
        st.save(g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_terms_slap_strengthens_and_caps_at_100() {
        let mut rel = RelationshipState::default();
        assert_eq!(rel.apply_slap(1_000), SlapOutcome::GoodTerms { delta: 3, new_level: 73 });
        rel.set_level(99);
        assert_eq!(rel.apply_slap(5_000), SlapOutcome::GoodTerms { delta: 3, new_level: 100 });
    }

    #[test]
    fn bad_terms_slap_damages_and_floors_at_0() {
        let mut rel = RelationshipState::new(47);
        assert_eq!(rel.apply_slap(1_000), SlapOutcome::BadTerms { delta: -5, new_level: 42 });
        assert!(rel.is_recently_hostile(1_000));
        rel.set_level(3);
        assert_eq!(rel.apply_slap(20_000), SlapOutcome::BadTerms { delta: -5, new_level: 0 });
    }

    #[test]
    fn recent_hostility_overrides_good_terms_until_expired() {
        let mut rel = RelationshipState::new(85);
        assert!(rel.record_hostility(10_000, 3));
        assert_eq!(rel.level, 82);
        assert!(!rel.is_good_terms(15_000));
        assert!(!rel.record_hostility(12_000, 3)); // throttled
        assert_eq!(rel.level, 82);
        assert_eq!(rel.apply_slap(20_000), SlapOutcome::BadTerms { delta: -5, new_level: 77 });
        assert!(rel.is_good_terms(50_000));
        assert_eq!(rel.apply_slap(50_000), SlapOutcome::GoodTerms { delta: 3, new_level: 80 });
    }

    #[test]
    fn cooldown_is_three_seconds() {
        let mut cd = CooldownState::default();
        assert_eq!(cd.try_trigger(1_000, SLAP_COOLDOWN_MS), Ok(()));
        assert_eq!(cd.try_trigger(2_200, SLAP_COOLDOWN_MS), Err(1_800));
        assert_eq!(cd.try_trigger(3_999, SLAP_COOLDOWN_MS), Err(1));
        assert_eq!(cd.try_trigger(4_000, SLAP_COOLDOWN_MS), Ok(()));
    }

    #[test]
    fn mutual_mode_gates_lucia_to_jason() {
        assert!(is_pair_allowed(Some(Role::Jason), Role::Lucia, false));
        assert!(!is_pair_allowed(Some(Role::Lucia), Role::Jason, false));
        assert!(!is_pair_allowed(None, Role::Jason, false));
        assert!(is_pair_allowed(None, Role::Partner, false));
        assert!(is_pair_allowed(Some(Role::Lucia), Role::Jason, true));
    }

    #[test]
    fn toasts_name_the_partner_and_score() {
        let good = SlapOutcome::GoodTerms { delta: 3, new_level: 73 };
        assert_eq!(format_slap_toast(Role::Lucia, good, true, 0), "Lucia laughed! Relationship: 73/100 (+3)");
        assert_eq!(format_slap_toast(Role::Jason, good, true, 0), "Jason smirked! Relationship: 73/100 (+3)");
        let bad = SlapOutcome::BadTerms { delta: -5, new_level: 42 };
        assert_eq!(format_slap_toast(Role::Lucia, bad, false, 0), "Lucia wasn't having it! Relationship: 42/100 (-5)");
    }

    #[test]
    fn facing_cone() {
        let o = Vec3::new(0.0, 0.0, 0.0);
        assert!(is_player_facing_pos(o, 0.0, Vec3::new(0.0, 5.0, 0.0)));
        assert!(!is_player_facing_pos(o, 0.0, Vec3::new(0.0, -5.0, 0.0)));
    }
}
