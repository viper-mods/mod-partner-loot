//! Finding the player's partner: one search shared by the loot command and the slap.
//!
//! Order:
//! 1. The secondary protagonist (`NATIVE_VI_GET_SECONDARY_PLAYER_PED`, `0xDA47_D31E_9BE2_9968`),
//!    which also works when either character wears another model (Appearance Menu, Character Swap).
//! 2. The nearest ped wearing the other protagonist's model (either one if the player wears
//!    neither).
//! 3. Optionally, a friendly follower: a non-ambient ped running a follow task. Any other
//!    non-ambient ped (a mission ped, another player's character in multiplayer, an animal) is
//!    never taken: the loot command would give it tasks it can't or shouldn't run.

use viper::commands::Args;
use viper::{Game, Model, Ped, TaskKind};

/// Protagonist models (`player_story000_01` = Jason, `player_story000_00` = Lucia).
pub const JASON_MODEL: Model = Model::from_hash(0xFBF1_DAE4_1545_B75D);
pub const LUCIA_MODEL: Model = Model::from_hash(0x6B13_B6B4_3F95_9856);

/// GTA VI 1.0.2.1: the secondary protagonist ped handle.
const NATIVE_VI_GET_SECONDARY_PLAYER_PED: u64 = 0xDA47_D31E_9BE2_9968;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Jason,
    Lucia,
    /// Neither protagonist model: a swapped secondary protagonist or a follower.
    Partner,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::Jason => "Jason",
            Self::Lucia => "Lucia",
            Self::Partner => "Partner",
        }
    }

    pub fn of_model(m: Model) -> Option<Role> {
        if m == JASON_MODEL {
            Some(Role::Jason)
        } else if m == LUCIA_MODEL {
            Some(Role::Lucia)
        } else {
            None
        }
    }

    /// The other protagonist.
    pub fn other(player: Option<Role>) -> Option<Role> {
        match player {
            Some(Role::Jason) => Some(Role::Lucia),
            Some(Role::Lucia) => Some(Role::Jason),
            _ => None,
        }
    }
}

/// How far to look, and whether followers count.
#[derive(Clone, Copy, Debug)]
pub struct Search {
    /// Range for the secondary protagonist (step 1).
    pub story_range: f32,
    /// Range for the protagonist-model and follower scans (steps 2 and 3).
    pub scan_range: f32,
    /// Whether a friendly follower counts when no protagonist is near (step 3).
    pub followers: bool,
}

impl Search {
    /// The loot command: the story partner within 120 m, else anyone suitable within 60 m.
    pub const LOOT: Search = Search {
        story_range: 120.0,
        scan_range: 60.0,
        followers: true,
    };

    /// Only Jason or Lucia within `range`.
    pub const fn protagonist_within(range: f32) -> Search {
        Search {
            story_range: range,
            scan_range: range,
            followers: false,
        }
    }
}

pub struct Partner<'g> {
    pub ped: Ped<'g>,
    pub role: Role,
    /// The player's own role, from their model.
    pub player_role: Option<Role>,
    /// Found by step 3 (not a protagonist).
    pub follower: bool,
    pub distance: f32,
}

/// Alive and not dying.
pub fn is_alive(ped: &Ped<'_>) -> bool {
    ped.is_alive() && !ped.death_state().map(|d| d.is_dead()).unwrap_or(false)
}

/// Finds the partner (see the module docs).
pub fn find<'g>(g: &'g Game<'g>, s: Search) -> Option<Partner<'g>> {
    let me = g.player().ok()?;
    let my_addr = me.entity().address();
    let my_pos = me.position().ok()?;
    let player_role = me.model().ok().and_then(Role::of_model);

    // 1. The secondary protagonist.
    // SAFETY: the native takes no arguments and returns a ped handle.
    if let Some(res) = unsafe { g.call_by_hash(NATIVE_VI_GET_SECONDARY_PLAYER_PED, &Args::new(), 2) } {
        if let Some(ped) = g.entity_from_handle(res.handle()).ok().and_then(|e| e.as_ped()) {
            if ped.entity().address() != my_addr && is_alive(&ped) {
                if let Ok(pos) = ped.position() {
                    let distance = my_pos.distance(pos);
                    if distance <= s.story_range {
                        let role = ped
                            .model()
                            .ok()
                            .and_then(Role::of_model)
                            .or(Role::other(player_role))
                            .unwrap_or(Role::Partner);
                        return Some(Partner { ped, role, player_role, follower: false, distance });
                    }
                }
            }
        }
    }

    let nearby = g.nearby_peds(s.scan_range).ok()?;

    // 2. The nearest ped wearing the other protagonist's model.
    let want = Role::other(player_role);
    let mut best: Option<Partner<'g>> = None;
    for ped in &nearby {
        if ped.entity().address() == my_addr || !is_alive(ped) {
            continue;
        }
        let Some(role) = ped.model().ok().and_then(Role::of_model) else { continue };
        if want.is_some_and(|w| w != role) {
            continue;
        }
        let Ok(pos) = ped.position() else { continue };
        let distance = my_pos.distance(pos);
        if distance <= s.scan_range && best.as_ref().is_none_or(|b| distance < b.distance) {
            best = Some(Partner { ped: *ped, role, player_role, follower: false, distance });
        }
    }
    if best.is_some() || !s.followers {
        return best;
    }

    // 3. A friendly non-ambient follower that is actively following, nearest first.
    let mut best: Option<Partner<'g>> = None;
    for ped in &nearby {
        if ped.entity().address() == my_addr || !is_alive(ped) || ped.is_ambient().unwrap_or(true) {
            continue;
        }
        let following = ped
            .task_of(TaskKind::FOLLOW)
            .map(|t| t.status(g).is_active())
            .unwrap_or(false);
        if !following {
            continue;
        }
        let Ok(pos) = ped.position() else { continue };
        let distance = my_pos.distance(pos);
        if best.as_ref().is_none_or(|b| distance < b.distance) {
            best = Some(Partner { ped: *ped, role: Role::Partner, player_role, follower: true, distance });
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_pair_up() {
        assert_eq!(Role::of_model(JASON_MODEL), Some(Role::Jason));
        assert_eq!(Role::of_model(LUCIA_MODEL), Some(Role::Lucia));
        assert_eq!(Role::other(Some(Role::Jason)), Some(Role::Lucia));
        assert_eq!(Role::other(Some(Role::Lucia)), Some(Role::Jason));
        assert_eq!(Role::other(None), None);
        assert_eq!(Role::other(Some(Role::Partner)), None);
    }
}
