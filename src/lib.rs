//! Partner Interactions (`viper_partner_loot`): things to do with your partner (Lucia, Jason or a
//! friendly follower), in one menu.
//!
//! * **Loot Command** (was Partner Loot Command): the partner scans, runs to and bags nearby cash
//!   pickups, smashed jewelry cases and store valuables, then regroups. `7` to loot, regroup is
//!   unbound by default.
//! * **Slap & Relationship** (was Partner Slap): a playful slap or pat with reactions that depend on
//!   a saved 0-100 relationship score and recent tension. `8`.
//!
//! Both use one partner search (`partner`). Each part has its own on/off switch in the menu.
//! Hotkeys are rebindable in the launcher's Key Bindings tab (`mods\viper_partner_loot.toml`).
//! Settings of the old Partner Slap mod are carried over on first start (`migrate`).

#![no_std]

extern crate alloc;

mod anim;
mod hotkeys;
mod loot;
mod migrate;
mod partner;
mod slap;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Chord, Flow, Game, Key, Mod, Result, TaskId};

use loot::LootState;
use partner::Search;
use slap::SlapState;

viper::register!(register);

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The shared tick (loot state machine every tick, tension watcher every second tick).
const TICK_MS: u64 = 125;
const MENU_REFRESH_MS: u64 = 400;

const STORE_LOOT_ENABLED: &str = "partner_loot.enabled";
const STORE_SLAP_ENABLED: &str = "partner_slap.enabled";

pub struct State {
    /// The loot and slap keys as the player reads them (their bindings, else the defaults).
    keys: (String, String),
    loot_enabled: bool,
    slap_enabled: bool,
    loot: LootState,
    slap: SlapState,
    ticks: u32,
    driver: Option<TaskId>,
}

impl State {
    fn new() -> Self {
        Self {
            keys: (String::from(migrate::DEFAULT_KEY_PARTNER_LOOT), String::from(migrate::DEFAULT_KEY_SLAP_PARTNER)),
            loot_enabled: true,
            slap_enabled: true,
            loot: LootState::new(),
            slap: SlapState::new(),
            ticks: 0,
            driver: None,
        }
    }

    fn load(&mut self, g: &Game<'_>) {
        let store = g.store();
        self.loot_enabled = store.get_bool(STORE_LOOT_ENABLED).unwrap_or(true);
        self.slap_enabled = store.get_bool(STORE_SLAP_ENABLED).unwrap_or(true);
        self.loot.load(g);
        self.slap.load(g);
    }

    fn save_switches(&self, g: &Game<'_>) {
        let store = g.store();
        let _ = store.set(STORE_LOOT_ENABLED, self.loot_enabled);
        let _ = store.set(STORE_SLAP_ENABLED, self.slap_enabled);
    }

    fn set_loot_enabled(&mut self, g: &Game<'_>, on: bool) {
        self.loot_enabled = on;
        if !on {
            self.loot.stop(g);
        }
        self.save_switches(g);
    }

    fn set_slap_enabled(&mut self, g: &Game<'_>, on: bool) {
        self.slap_enabled = on;
        if !on {
            self.slap.stop(g);
        }
        self.save_switches(g);
    }
}

fn off_toast(g: &Game<'_>, part: &str) {
    let _ = g.notify(&format!("{part} is turned off. Turn it on in the Partner Interactions menu."));
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

// --- Menu -------------------------------------------------------------------------------------------

const PAGE_MAIN: u32 = 0;
const PAGE_LOOT: u32 = 1;
const PAGE_SLAP: u32 = 2;
const PAGE_RELATIONSHIP: u32 = 3;

const MAIN_PARTNER: usize = 0;
const MAIN_LOOT: usize = 1;
const MAIN_SLAP: usize = 2;

const LOOT_ENABLED: usize = 0;
const LOOT_NOW: usize = 1;
const LOOT_REGROUP: usize = 2;
const LOOT_AUTO: usize = 3;
const LOOT_RADIUS: usize = 4;
const LOOT_SPEED: usize = 5;

const SLAP_ENABLED: usize = 0;
const SLAP_NOW: usize = 1;
const SLAP_RELATIONSHIP: usize = 2;
const SLAP_MUTUAL: usize = 3;
const SLAP_BACK: usize = 4;
const SLAP_RANGE: usize = 5;

const REL_PLUS_5: usize = 0;
const REL_MINUS_5: usize = 1;
const REL_SET_GOOD: usize = 2;
const REL_SET_TENSE: usize = 3;
const REL_CLEAR_TENSION: usize = 4;

struct PartnerMenu {
    state: Rc<RefCell<State>>,
    last_refresh_ms: u64,
}

impl PartnerMenu {
    fn main_rows(&self, g: &Game<'_>) -> Vec<Row> {
        let st = self.state.borrow();
        let partner = match partner::find(g, Search::LOOT) {
            Some(p) => format!("{} ({:.0}m)", p.role.name(), p.distance),
            None => String::from("None nearby"),
        };
        let loot = if st.loot_enabled { format!("On · {}", st.loot.status_summary()) } else { String::from("Off") };
        let slap = if st.slap_enabled { format!("On · {}/100", st.slap.relationship.level) } else { String::from("Off") };
        vec![
            Row::action("Partner")
                .detail(partner)
                .description("Who both features use: your story partner (Jason or Lucia); the loot command also takes a friendly follower."),
            Row::submenu("Loot Command")
                .detail(loot)
                .description(format!("Send your partner to bag nearby cash, jewelry and store valuables ({}).", st.keys.0)),
            Row::submenu("Slap & Relationship")
                .detail(slap)
                .description(format!("Playful slap or pat with relationship-aware reactions ({}).", st.keys.1)),
        ]
    }

    fn loot_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let l = &st.loot;
        vec![
            Row::toggle("Enable Loot Command", st.loot_enabled)
                .description("Turn the loot command, its hotkeys and Auto-Loot on or off."),
            Row::action("Order Partner: Loot Area")
                .detail(st.keys.0.clone())
                .description("Send your partner to run to and bag nearby cash pickups, jewelry cases and valuables."),
            Row::action("Order Partner: Regroup / Stop")
                .description("Cancel looting and have your partner follow you again (hotkey unbound by default)."),
            Row::toggle("Auto-Loot When Robbing", l.auto_loot).description(
                "Order your partner to loot automatically when you are inside a store with a weapon drawn or a wanted level.",
            ),
            Row::action("Loot Scan Radius")
                .detail(format!("{:.0} m", l.radius()))
                .description("Cycle the scan radius: 20 m -> 35 m -> 50 m -> 60 m."),
            Row::action("Partner Move Speed")
                .detail(l.move_speed.label())
                .description("Switch how your partner moves while looting: Jog or Sprint."),
            Row::action("Status").detail(l.status_summary()).description("Partner, distance and what they are doing."),
            Row::action("Session Loot")
                .detail(format!(
                    "Items Looted: {} · Total: {}",
                    l.session_items_looted,
                    loot::format_dollars(l.session_total_cash)
                ))
                .description("Valuables bagged and cash credited this session."),
        ]
    }

    fn slap_rows(&self, g: &Game<'_>) -> Vec<Row> {
        let now = g.now_ms();
        let st = self.state.borrow();
        let s = &st.slap;
        let range = s.range();
        let partner = match slap::slap_target(g, range) {
            Some(p) => format!("{} ({:.1}m)", p.role.name(), p.distance),
            None => format!("None in {range:.1}m"),
        };
        vec![
            Row::toggle("Enable Slap & Relationship", st.slap_enabled)
                .description("Turn the slap, its hotkey and the relationship tension watcher on or off."),
            Row::action("Slap Partner Now").detail(partner).description(format!("Playfully slap your partner (or press {}).", st.keys.1)),
            Row::submenu("Relationship Level")
                .detail(format!("{}/100 ({})", s.relationship.level, s.relationship.status_label(now)))
                .description("See or adjust Jason & Lucia's relationship score."),
            Row::toggle("Mutual Mode (Jason <-> Lucia)", s.mutual_mode)
                .description("Allow both Jason -> Lucia and Lucia -> Jason."),
            Row::toggle("Bad-Terms Slap Back", s.slap_back).description("On bad terms, your partner playfully slaps back."),
            Row::action("Interaction Range")
                .detail(format!("{range:.1}m"))
                .description("Cycle the maximum partner distance (2.0m / 2.5m / 3.5m)."),
        ]
    }

    fn relationship_rows(&self, g: &Game<'_>) -> Vec<Row> {
        let now = g.now_ms();
        let st = self.state.borrow();
        let r = &st.slap.relationship;
        let status = format!("{}/100 ({})", r.level, r.status_label(now));
        vec![
            Row::action("Increase Relationship (+5)").detail(status.clone()).description("Raise the score by 5 (up to 100)."),
            Row::action("Decrease Relationship (-5)").detail(status).description("Lower the score by 5 (down to 0)."),
            Row::action("Set Good Terms (70/100)").description("Reset to good terms (70) and clear tension."),
            Row::action("Set Tense (35/100)").description("Set the score to 35/100 to see bad-terms reactions."),
            Row::action("Clear Recent Tension")
                .detail(if r.is_recently_hostile(now) { "Active" } else { "Clear" })
                .description("Clear the temporary tension from aiming or shooting near your partner."),
        ]
    }

    fn page(&self, g: &Game<'_>, id: u32) -> Page {
        match id {
            PAGE_LOOT => Page::new(PAGE_LOOT, "Loot Command", self.loot_rows()),
            PAGE_SLAP => Page::new(PAGE_SLAP, "Slap & Relationship", self.slap_rows(g)),
            PAGE_RELATIONSHIP => Page::new(PAGE_RELATIONSHIP, "Relationship Level", self.relationship_rows(g)),
            _ => Page::new(PAGE_MAIN, format!("Partner Interactions v{VERSION}"), self.main_rows(g)),
        }
    }

    fn refresh(&mut self, g: &Game<'_>, menu: &mut Menu) {
        self.last_refresh_ms = g.now_ms();
        let Some(id) = menu.page().map(|p| p.id) else { return };
        let rows = self.page(g, id).rows;
        if let Some(p) = menu.page_mut() {
            p.set_rows(rows);
        }
    }
}

impl MenuHandler for PartnerMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        self.last_refresh_ms = g.now_ms();
        Ok(self.page(g, PAGE_MAIN))
    }

    fn tick(&mut self, g: &Game<'_>, menu: &mut Menu) {
        if g.now_ms().saturating_sub(self.last_refresh_ms) >= MENU_REFRESH_MS {
            self.refresh(g, menu);
        }
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let s = Rc::clone(&self.state);
        match event {
            Event::Selected { page: PAGE_MAIN, row: MAIN_LOOT } => {
                menu.push(self.page(g, PAGE_LOOT));
                return Ok(());
            }
            Event::Selected { page: PAGE_MAIN, row: MAIN_SLAP } => {
                menu.push(self.page(g, PAGE_SLAP));
                return Ok(());
            }
            Event::Selected { page: PAGE_MAIN, row: MAIN_PARTNER } => {}

            // Loot Command.
            Event::Toggled { page: PAGE_LOOT, row: LOOT_ENABLED, on } => s.borrow_mut().set_loot_enabled(g, on),
            Event::Selected { page: PAGE_LOOT, row: LOOT_NOW } => {
                let mut st = s.borrow_mut();
                if st.loot_enabled {
                    loot::order_loot(g, &mut st.loot, false)?;
                } else {
                    off_toast(g, "Loot Command");
                }
            }
            Event::Selected { page: PAGE_LOOT, row: LOOT_REGROUP } => {
                let mut st = s.borrow_mut();
                if st.loot_enabled {
                    loot::order_regroup(g, &mut st.loot, None)?;
                } else {
                    off_toast(g, "Loot Command");
                }
            }
            Event::Toggled { page: PAGE_LOOT, row: LOOT_AUTO, on } => {
                let mut st = s.borrow_mut();
                st.loot.auto_loot = on;
                st.loot.save(g);
            }
            Event::Selected { page: PAGE_LOOT, row: LOOT_RADIUS } => {
                let mut st = s.borrow_mut();
                st.loot.cycle_radius();
                st.loot.save(g);
            }
            Event::Selected { page: PAGE_LOOT, row: LOOT_SPEED } => {
                let mut st = s.borrow_mut();
                st.loot.toggle_speed();
                st.loot.save(g);
            }

            // Slap & Relationship.
            Event::Toggled { page: PAGE_SLAP, row: SLAP_ENABLED, on } => s.borrow_mut().set_slap_enabled(g, on),
            Event::Selected { page: PAGE_SLAP, row: SLAP_NOW } => {
                let enabled = s.borrow().slap_enabled;
                if enabled {
                    slap::trigger(g, &s)?;
                } else {
                    off_toast(g, "Slap & Relationship");
                }
            }
            Event::Selected { page: PAGE_SLAP, row: SLAP_RELATIONSHIP } => {
                menu.push(self.page(g, PAGE_RELATIONSHIP));
                return Ok(());
            }
            Event::Toggled { page: PAGE_SLAP, row: SLAP_MUTUAL, on } => {
                let mut st = s.borrow_mut();
                st.slap.mutual_mode = on;
                st.slap.save(g);
            }
            Event::Toggled { page: PAGE_SLAP, row: SLAP_BACK, on } => {
                let mut st = s.borrow_mut();
                st.slap.slap_back = on;
                st.slap.save(g);
            }
            Event::Selected { page: PAGE_SLAP, row: SLAP_RANGE } => {
                let mut st = s.borrow_mut();
                st.slap.cycle_range();
                st.slap.save(g);
            }

            // Relationship Level.
            Event::Selected { page: PAGE_RELATIONSHIP, row } => {
                let msg = {
                    let mut st = s.borrow_mut();
                    let r = &mut st.slap.relationship;
                    let msg = match row {
                        REL_PLUS_5 => format!("Relationship: {}/100", r.adjust(5)),
                        REL_MINUS_5 => format!("Relationship: {}/100", r.adjust(-5)),
                        REL_SET_GOOD => {
                            r.set_level(slap::RELATIONSHIP_DEFAULT);
                            r.clear_tension();
                            format!("Relationship set to {}/100 (Good Terms)", slap::RELATIONSHIP_DEFAULT)
                        }
                        REL_SET_TENSE => format!("Relationship set to {}/100 (Tense)", r.set_level(slap::RELATIONSHIP_TENSE)),
                        REL_CLEAR_TENSION => {
                            r.clear_tension();
                            String::from("Recent tension cleared")
                        }
                        _ => return Ok(()),
                    };
                    st.slap.save(g);
                    msg
                };
                let _ = g.notify(&msg);
            }
            _ => return Ok(()),
        }
        self.refresh(g, menu);
        Ok(())
    }
}

// --- Entry point ------------------------------------------------------------------------------------

fn register(m: &mut Mod) {
    m.author("VIper Community");
    m.description(
        "Partner Interactions: order your partner to loot nearby cash and valuables, and playfully slap or pat them with relationship-aware reactions.",
    );
    let state = Rc::new(RefCell::new(State::new()));

    m.mod_menu(PartnerMenu { state: Rc::clone(&state), last_refresh_ms: 0 });

    // The one-time move off the old Alt+L / Alt+G defaults runs before the keys are bound, so a
    // moved key works from this start on.
    let keys = hotkeys::load_and_migrate();
    {
        let label = |a: &str, d: &str| hotkeys::key_label(hotkeys::key_now(m, keys.as_ref(), a), d);
        state.borrow_mut().keys =
            (label("partner_loot", migrate::DEFAULT_KEY_PARTNER_LOOT), label("slap_partner", migrate::DEFAULT_KEY_SLAP_PARTNER));
    }

    let s = Rc::clone(&state);
    hotkeys::action_now(m, keys.as_ref(), "partner_loot", Chord::new(Key::D7), move |g| {
        let mut st = s.borrow_mut();
        if !st.loot_enabled {
            off_toast(g, "Loot Command");
            return Ok(());
        }
        loot::order_loot(g, &mut st.loot, false)
    });

    let s = Rc::clone(&state);
    m.action("partner_regroup", Key::None, move |g| {
        let mut st = s.borrow_mut();
        if !st.loot_enabled {
            off_toast(g, "Loot Command");
            return Ok(());
        }
        loot::order_regroup(g, &mut st.loot, None)
    });

    let s = Rc::clone(&state);
    hotkeys::action_now(m, keys.as_ref(), "slap_partner", Chord::new(Key::D8), move |g| {
        let enabled = s.borrow().slap_enabled;
        if !enabled {
            off_toast(g, "Slap & Relationship");
            return Ok(());
        }
        slap::trigger(g, &s)
    });

    let s = Rc::clone(&state);
    m.on_start(move |g| {
        #[cfg(not(test))]
        migrate::seed_key_bindings();
        migrate::migrate_slap_store(g);
        {
            let mut st = s.borrow_mut();
            st.load(g);
            if let Some(old) = st.driver.take() {
                g.cancel(old);
            }
        }
        let rc = Rc::clone(&s);
        let id = g.every(TICK_MS, move |g| {
            let mut guard = rc.borrow_mut();
            let st = &mut *guard;
            st.ticks = st.ticks.wrapping_add(1);
            let watch_due = st.slap_enabled && st.ticks.is_multiple_of(2);
            let loot_idle = st.loot_enabled && st.loot.is_idle();
            // One partner search per tick, shared by both parts.
            let found = if loot_idle || watch_due { partner::find(g, Search::LOOT) } else { None };
            if st.loot_enabled {
                loot::tick(g, &mut st.loot, found.as_ref());
            }
            if watch_due {
                slap::watch(g, &mut st.slap, found.as_ref());
            }
            Ok(Flow::Continue)
        });
        let mut st = s.borrow_mut();
        st.driver = Some(id);
        viper::log!(
            "partner-interactions v{VERSION} ready (loot {}, slap {}, relationship {}/100)",
            on_off(st.loot_enabled),
            on_off(st.slap_enabled),
            st.slap.relationship.level
        );
        Ok(())
    });

    m.on_unload(move |g| {
        let mut st = state.borrow_mut();
        if let Some(id) = st.driver.take() {
            g.cancel(id);
        }
        st.loot.stop(g);
        st.slap.stop(g);
        st.slap.save(g);
        Ok(())
    });
}
