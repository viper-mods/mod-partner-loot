//! Playing the game's own animation clips on a ped (GTA VI 1.0.2.1).
//!
//! `PLAY_ENTITY_SCRIPTED_ANIM` (`0xB818_030E_885E_113A`) takes the ped and a 0x90-byte argument
//! block (the layout Paired Anim Player uses); `PLAY_FACIAL_ANIM` (`0x5363_FF12_1E19_A357`) takes
//! the ped, the clip hash and the dictionary hash. Dictionaries are loaded with
//! `Game::request_asset` first: a clip of a dictionary that isn't in memory is never played.
//!
//! Every dictionary and clip name here was read from the game's own loaded dictionaries (their
//! clip lists), so none of them is a guess.

use viper::commands::Args;
use viper::{Asset, Game, Ped};
use viper_rt::hash::joaat;

const NATIVE_PLAY_ENTITY_SCRIPTED_ANIM: u64 = 0xB818_030E_885E_113A;
const NATIVE_PLAY_FACIAL_ANIM: u64 = 0x5363_FF12_1E19_A357;

/// One clip of one dictionary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub dict: &'static str,
    pub clip: &'static str,
}

const fn clip(dict: &'static str, clip: &'static str) -> Clip {
    Clip { dict, clip }
}

const SLAP_MALE: &str = "gameplay@melee@unarmed@chr_base_male@escalation@slap";
const SLAP_FEMALE: &str = "gameplay@melee@unarmed@chr_base_female@escalation@slap";
const HIT_REACTS: &str = "gameplay@melee@unarmed@hit_reacts@stationary";
const GESTURES: &str = "gameplay@gestures@common";
const FACE_LUCIA: &str = "face@face_human@lucia@oneshots";
const FACE_JASON: &str = "face@face_human@jason@oneshots";

/// A light open-hand slap (male and female sets).
pub const SWING_MALE: Clip = clip(SLAP_MALE, "slap_d2_light_v1");
pub const SWING_FEMALE: Clip = clip(SLAP_FEMALE, "slap_d2_light_lhand_v1");
/// A light flinch from a hit at the front.
pub const FLINCH: Clip = clip(HIT_REACTS, "hit_from_front_head_impact_front_light_v1");
pub const NOD: Clip = clip(GESTURES, "agg_nod_001");
pub const HEADSHAKE: Clip = clip(GESTURES, "frustr_headshake_001");
pub const FACE_LUCIA_FLIRTY: Clip = clip(FACE_LUCIA, "lu_os_flirtyhigh_02");
pub const FACE_JASON_FLIRTY: Clip = clip(FACE_JASON, "ja_os_flirtyhigh_02");

/// Every dictionary the slap uses (requested together, held while the mod runs).
pub const DICTS: [&str; 6] = [SLAP_MALE, SLAP_FEMALE, HIT_REACTS, GESTURES, FACE_LUCIA, FACE_JASON];

/// Asks for `dict` and says whether it is in memory. `false` too if the game has no such
/// dictionary.
pub fn ensure_loaded(g: &Game<'_>, dict: &str) -> bool {
    g.request_asset(Asset::anim_dict(dict)).unwrap_or(false)
}

/// The argument block of `PLAY_ENTITY_SCRIPTED_ANIM`: dictionary and clip hashes, phase, rate,
/// weight, filter, blend in/out, duration, flags (unaligned at +0x2C), priority, start phase.
#[repr(C, align(16))]
struct ScriptedAnimArgs([u8; 0x90]);

impl ScriptedAnimArgs {
    fn new(dict: u32, clip: u32) -> Self {
        let mut b = [0u8; 0x90];
        let mut put = |off: usize, v: [u8; 4]| b[off..off + 4].copy_from_slice(&v);
        put(0x08, dict.to_le_bytes());
        put(0x0C, clip.to_le_bytes());
        put(0x10, 0.0f32.to_le_bytes()); // phase
        put(0x14, 1.0f32.to_le_bytes()); // rate
        put(0x18, 1.0f32.to_le_bytes()); // weight
        put(0x20, 8.0f32.to_le_bytes()); // blend in
        put(0x24, (-8.0f32).to_le_bytes()); // blend out
        put(0x28, (-1i32).to_le_bytes()); // whole clip
        // Flags (+0x2C, u64) 0: plays once, not looped. Priority and start phase 0.
        Self(b)
    }
}

/// Plays `c` once on `ped`. `false` (and nothing played) when the dictionary isn't loaded, the
/// ped has no handle or the command is missing.
pub fn play(g: &Game<'_>, ped: &Ped<'_>, c: Clip) -> bool {
    if !ensure_loaded(g, c.dict) || !crate::partner::is_alive(ped) {
        return false;
    }
    let Ok(h) = ped.handle() else { return false };
    let block = ScriptedAnimArgs::new(joaat(c.dict), joaat(c.clip));
    let mut a = Args::new();
    a.handle(h).ptr(&block as *const ScriptedAnimArgs);
    // SAFETY: (Handle ped, *const args) as the command reads them; `block` outlives the call.
    unsafe { g.call_by_hash(NATIVE_PLAY_ENTITY_SCRIPTED_ANIM, &a, 0) }.is_some()
}

/// Plays the facial clip `c` once on `ped` (same conditions as [`play`]).
pub fn play_facial(g: &Game<'_>, ped: &Ped<'_>, c: Clip) -> bool {
    if !ensure_loaded(g, c.dict) || !crate::partner::is_alive(ped) {
        return false;
    }
    let Ok(h) = ped.handle() else { return false };
    let mut a = Args::new();
    a.handle(h).u32(joaat(c.clip)).u32(joaat(c.dict));
    // SAFETY: (Handle ped, u32 clip, u32 dict) as the command reads them.
    unsafe { g.call_by_hash(NATIVE_PLAY_FACIAL_ANIM, &a, 0) }.is_some()
}
