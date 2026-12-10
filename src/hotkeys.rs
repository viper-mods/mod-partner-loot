//! Default hotkeys, and the one-time move of keys still on an old default.
//!
//! Earlier versions put their default keys into `mods\\viper_partner_loot.toml` (seeded on start, saved by a settings
//! page, or carried over from a mod this one replaced), so such a key looks like the player's own
//! and a new default would never reach them. [`migrate`] moves exactly those old defaults to
//! today's once and records that in `[mod] keys_version`; every other binding stays as it is.
//!
//! Defaults are plain keys that neither Keyboard and Mouse Settings, the game, VIper nor another
//! store mod uses: no Ctrl / Shift / Alt chord (Keyboard and Mouse Settings binds Ctrl = dive,
//! Shift = sprint, Alt = switch shoulder, so a chord also pressed a game action).

#![allow(dead_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viper::{Game, Mod};
use viper_rt::config::Config;
use viper_rt::keys::{parse_bindings, Chord};

/// `[mod] keys_version` once the keys have been moved.
pub const KEYS_VERSION: u32 = 1;

/// Per action: the values an earlier version wrote as defaults, and its default from now on.
pub const MOVES: &[(&str, &[&str], &str)] = &[
    ("partner_loot", &["Alt+L"], "7"),
    ("slap_partner", &["Alt+G"], "8"),
];

/// Whether `value` binds exactly the keys of `old` (so `alt+v` matches `Alt+V`).
fn same_binding(value: &str, old: &str) -> bool {
    match (parse_bindings(value), parse_bindings(old)) {
        (Ok(a), Ok(b)) => !a.is_empty() && a == b,
        _ => false,
    }
}

/// Whether `value` is one of the defaults earlier versions wrote for `action` (for a key carried
/// over from another mod's file, which [`migrate`] never sees).
pub fn is_old_default(action: &str, value: &str) -> bool {
    MOVES.iter().any(|(a, olds, _)| *a == action && olds.iter().any(|o| same_binding(value, o)))
}

/// Moves keys still on an old default to the new one, once. Returns the new config text when
/// anything changed (`None`: leave the file alone).
pub fn migrate(text: &str) -> Option<String> {
    let (mut cfg, _) = Config::parse(text);
    let done = cfg.get("mod.keys_version").and_then(|v| v.trim().trim_matches('"').parse::<u32>().ok()).unwrap_or(0);
    if done >= KEYS_VERSION {
        return None;
    }
    for (action, olds, new) in MOVES {
        let key = format!("keys.{action}");
        if cfg.get(&key).is_some_and(|v| olds.iter().any(|old| same_binding(v, old))) {
            cfg.set(&key, new);
        }
    }
    cfg.set("mod.keys_version", &KEYS_VERSION.to_string());
    Some(cfg.to_toml())
}

/// The binding an action has from now on, when it differs from the one this start's bindings were
/// read from (`None` otherwise).
///
/// The launcher embeds the config into the game when it starts it, before this mod runs, so this
/// start's keys come from the file as it was then. A key [`migrate`] has just moved would stay on
/// its old default until the next start; with the binding returned here the action is registered
/// on its new key at once.
pub fn moved_binding(embedded: Option<&str>, now: Option<&str>) -> Option<Vec<Chord>> {
    let (was, now) = (embedded?.trim(), now?.trim());
    if was.eq_ignore_ascii_case(now) {
        return None;
    }
    parse_bindings(now).ok()
}

/// `action`'s binding from now on: the migrated file's, else the one this start was given.
pub fn key_now<'a>(m: &'a Mod, cfg: Option<&'a Config>, action: &str) -> Option<&'a str> {
    match cfg {
        Some(c) => c.get(&format!("keys.{action}")),
        None => m.key_setting(action),
    }
}

/// Registers `action` on `default` (or the player's binding), or, when the one-time key move has
/// just changed its key, on the new key at once: under a name used only for this start, since the
/// config this start was given still binds `action` itself to the old key. That name is never
/// written anywhere, so the config and Key Bindings only ever see `action`.
pub fn action_now<F>(m: &mut Mod, cfg: Option<&Config>, action: &str, default: Chord, run: F)
where
    F: FnMut(&Game<'_>) -> viper::Result<()> + 'static,
{
    let now = cfg.and_then(|c| c.get(&format!("keys.{action}")));
    match moved_binding(m.key_setting(action), now) {
        Some(chords) => {
            viper::log!(
                "partner-loot: `{action}` moved from {} to {} (the old default)",
                m.key_setting(action).unwrap_or("").trim(),
                now.unwrap_or("").trim()
            );
            m.action(&format!("{action}_moved"), chords, run);
        }
        None => {
            m.action(action, default, run);
        }
    }
}

/// A key name as the player reads it: `Num /` for `NumpadDivide`, `Num 7` for `Numpad7`.
pub fn pretty_key(name: &str) -> String {
    let n = name.trim();
    let lower = n.to_ascii_lowercase();
    let rest = lower.strip_prefix("numpad").or_else(|| lower.strip_prefix("num"));
    if let Some(rest) = rest {
        let sym = match rest {
            "divide" | "slash" => "/",
            "multiply" | "star" => "*",
            "subtract" | "minus" => "-",
            "add" | "plus" => "+",
            "decimal" | "dot" => ".",
            d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => d,
            _ => return n.to_string(),
        };
        return format!("Num {sym}");
    }
    n.to_string()
}

/// A `[keys]` entry as text for the player: the default when unset, "no key" when unbound, else
/// the first of its keys.
pub fn key_label(raw: Option<&str>, default: &str) -> String {
    let v = raw.map(str::trim).unwrap_or(default);
    let first = v.split(',').next().unwrap_or("").trim();
    if first.is_empty() || first.eq_ignore_ascii_case("none") {
        "no key".to_string()
    } else {
        pretty_key(first)
    }
}

// ---------------------------------------------------------------------------------------------
// The file
// ---------------------------------------------------------------------------------------------

#[cfg(not(test))]
mod file {
    use alloc::string::String;
    use alloc::vec::Vec;

    use viper_rt::config::Config;
    use viper_rt::sys::{self, WidePath};

    const TOML_REL: &str = "mods\\viper_partner_loot.toml";
    const MAX: usize = 64 * 1024;

    /// The game folder, and the folder above when the game runs from a `.viper-rt-*` folder
    /// inside it.
    fn base_dirs() -> Vec<String> {
        let mut dir = viper::files::game_folder();
        while dir.ends_with('\\') || dir.ends_with('/') {
            dir.pop();
        }
        let mut out = Vec::new();
        if dir.is_empty() {
            return out;
        }
        let parent = dir.rsplit_once(['\\', '/']).map(|(p, leaf)| (String::from(p), leaf.to_ascii_lowercase()));
        out.push(dir);
        if let Some((p, leaf)) = parent {
            if leaf.starts_with(".viper-rt-") && !p.is_empty() {
                out.push(p);
            }
        }
        out
    }

    fn path(base: &str) -> WidePath {
        WidePath::join(&[], &alloc::format!("{base}\\{TOML_REL}"))
    }

    /// Runs [`super::migrate`] on the config in each base folder that has one, and returns the
    /// first one afterwards (the game folder's, which the launcher writes).
    pub fn load_and_migrate() -> Option<Config> {
        let mut first = None;
        for base in base_dirs() {
            let p = path(&base);
            let Some(text) = sys::read_file(&p, MAX).and_then(|b| String::from_utf8(b).ok()) else { continue };
            let text = match super::migrate(&text) {
                Some(new) => {
                    if !sys::write_file_atomic(&p, new.as_bytes()) {
                        viper::log!("partner-loot: could not write {TOML_REL}");
                    }
                    new
                }
                None => text,
            };
            first.get_or_insert(text);
        }
        first.map(|t| Config::parse(&t).0)
    }
}

#[cfg(not(test))]
pub use file::load_and_migrate;

/// Host tests have no game folder.
#[cfg(test)]
pub fn load_and_migrate() -> Option<Config> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_of(text: &str) -> Config {
        Config::parse(text).0
    }

    #[test]
    fn old_defaults_move_once_and_other_keys_stay() {
        let mut old = String::from("[keys]\nmenu = \"F7\"\n");
        for (action, olds, _) in MOVES {
            if let Some(o) = olds.first() {
                old.push_str(&format!("{action} = \"{}\"\n", o.to_ascii_lowercase()));
            }
        }
        old.push_str("\n[mod]\nsome_setting = true\n");
        let text = migrate(&old).expect("moved");
        let cfg = cfg_of(&text);
        let was = cfg_of(&old);
        for (action, olds, new) in MOVES {
            let k = format!("keys.{action}");
            if olds.is_empty() {
                continue;
            }
            assert_eq!(cfg.get(&k), Some(*new), "{action}");
            assert_eq!(moved_binding(was.get(&k), cfg.get(&k)), Some(parse_bindings(new).unwrap()), "{action} binds now");
        }
        assert_eq!(cfg.get("keys.menu"), Some("F7"), "the menu key is the launcher's");
        assert_eq!(cfg.get("mod.some_setting"), Some("true"), "other settings stay");
        assert_eq!(migrate(&text), None, "it runs once");
        assert_eq!(moved_binding(cfg.get("keys.menu"), cfg.get("keys.menu")), None);
    }

    #[test]
    fn keys_the_player_chose_stay() {
        let mut custom = String::from("[keys]\n");
        for (action, _, _) in MOVES {
            custom.push_str(&format!("{action} = \"Ctrl+Numpad0, F2\"\n"));
        }
        let cfg = cfg_of(&migrate(&custom).unwrap());
        for (action, _, _) in MOVES {
            assert_eq!(cfg.get(&format!("keys.{action}")), Some("Ctrl+Numpad0, F2"));
        }
        // Missing keys stay missing (the compiled defaults apply).
        let cfg = cfg_of(&migrate("[mod]\nx = 1\n").unwrap());
        for (action, _, _) in MOVES {
            assert_eq!(cfg.get(&format!("keys.{action}")), None);
        }
        // Once moved, picking an old default again is the player's choice.
        if let Some((action, olds, _)) = MOVES.iter().find(|m| !m.1.is_empty()) {
            let chosen = format!("[keys]\n{action} = \"{}\"\n\n[mod]\nkeys_version = \"{KEYS_VERSION}\"\n", olds[0]);
            assert_eq!(migrate(&chosen), None);
        }
    }

    #[test]
    fn new_defaults_are_plain_keys() {
        for (action, _, new) in MOVES {
            for c in parse_bindings(new).unwrap() {
                assert!(!c.ctrl && !c.shift && !c.alt, "{action} default {new} is a chord");
            }
        }
    }

    #[test]
    fn labels_read_well() {
        assert_eq!(key_label(Some("NumpadDivide"), "1"), "Num /");
        assert_eq!(key_label(Some("Numpad7, F2"), "1"), "Num 7");
        assert_eq!(key_label(None, "NumpadAdd"), "Num +");
        assert_eq!(key_label(Some("none"), "1"), "no key");
        assert_eq!(key_label(Some("Pause"), "1"), "Pause");
    }
}
