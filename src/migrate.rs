//! Hotkey seeding and carrying over what the old Partner Slap mod saved.
//!
//! * `[keys]` defaults go into `mods\viper_partner_loot.toml` so the launcher's Key Bindings tab
//!   lists every action. A `slap_partner` binding the player set for the old Partner Slap mod
//!   (`mods\viper_partner_slap.toml`) is carried over instead of the default.
//! * The old Partner Slap store (`mods\viper-partner-slap\store.txt`: relationship, mutual mode,
//!   slap back, range) is copied into this mod's store under `partner_slap.*` once. Partner Loot's
//!   own settings need nothing: this mod keeps its package name, so its store is the same file.

use alloc::string::String;
use alloc::vec::Vec;

use viper::Game;
use viper_rt::config::Config;

/// The old Partner Slap package (its folder under `mods\`).
pub const OLD_SLAP_PACKAGE: &str = "viper-partner-slap";
/// Store keys the old Partner Slap mod wrote, without a prefix.
pub const OLD_SLAP_KEYS: [&str; 4] = ["relationship", "mutual_mode", "slap_back", "range_idx"];
/// Set once the old Partner Slap store was copied.
pub const MIGRATED_SLAP: &str = "migrated.partner_slap";

/// Plain digit-row keys (see `hotkeys`); Alt+L / Alt+G before 0.2.1.
pub const DEFAULT_KEY_PARTNER_LOOT: &str = "7";
pub const DEFAULT_KEY_PARTNER_REGROUP: &str = "None";
pub const DEFAULT_KEY_SLAP_PARTNER: &str = "8";

/// Adds missing `[keys]` entries to this mod's TOML text. `old_slap` is the old Partner Slap TOML,
/// whose `slap_partner` binding wins over the default unless it is the old Alt+G default. Never
/// overwrites a binding. Returns the new
/// text, or `None` if nothing was missing.
pub fn seed_keys(existing: &str, old_slap: &str) -> Option<String> {
    let (mut cfg, _) = Config::parse(existing);
    let (old, _) = Config::parse(old_slap);
    let slap = old
        .get("keys.slap_partner")
        .filter(|v| !v.trim().is_empty() && !crate::hotkeys::is_old_default("slap_partner", v))
        .unwrap_or(DEFAULT_KEY_SLAP_PARTNER);
    let mut changed = false;
    for (k, v) in [
        ("keys.partner_loot", DEFAULT_KEY_PARTNER_LOOT),
        ("keys.partner_regroup", DEFAULT_KEY_PARTNER_REGROUP),
        ("keys.slap_partner", slap),
    ] {
        if cfg.get(k).is_none() {
            cfg.set(k, v);
            changed = true;
        }
    }
    changed.then(|| cfg.to_toml())
}

/// Reads a VIper store file (`# VIper store 1`, then `key<TAB>value` lines with `\\ \t \n \r`
/// escapes). Unreadable lines are skipped.
pub fn parse_store(text: &str) -> Vec<(String, String)> {
    fn unescape(s: &str) -> Option<String> {
        let mut out = String::with_capacity(s.len());
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            out.push(match it.next()? {
                '\\' => '\\',
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                _ => return None,
            });
        }
        Some(out)
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('\t').and_then(|(k, v)| Some((unescape(k)?, unescape(v)?))) else {
            continue;
        };
        if k.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(ok, _)| *ok == k) {
            Some(e) => e.1 = v,
            None => out.push((k, v)),
        }
    }
    out
}

/// The old Partner Slap values to copy: `(new key, value)` for each known key this store lacks.
pub fn slap_values_to_copy(old: &[(String, String)], has: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (k, v) in old {
        if OLD_SLAP_KEYS.contains(&k.as_str()) {
            let new_key = alloc::format!("partner_slap.{k}");
            if !has(&new_key) {
                out.push((new_key, v.clone()));
            }
        }
    }
    out
}

/// Copies the old Partner Slap store once (when it exists). Safe to call on every start.
pub fn migrate_slap_store(g: &Game<'_>) {
    let store = g.store();
    if store.get(MIGRATED_SLAP).is_some() {
        return;
    }
    let Ok(text) = g.read_other_mod_text(OLD_SLAP_PACKAGE, "store.txt") else {
        return; // Partner Slap was never used here; check again next start.
    };
    let copy = slap_values_to_copy(&parse_store(&text), |k| store.get(k).is_some());
    for (k, v) in &copy {
        let _ = store.set(k, v);
    }
    let _ = store.set(MIGRATED_SLAP, 1);
    let _ = store.save();
    viper::log!("partner-interactions: carried over {} Partner Slap setting(s)", copy.len());
}

// --- Key bindings file next to the DLL -------------------------------------------------------------

#[cfg(not(test))]
mod files {
    use alloc::string::String;
    use alloc::vec::Vec;
    use viper_rt::sys;

    fn parent_dir(dir: &[u16]) -> Option<Vec<u16>> {
        let mut len = dir.len();
        while len > 0 && (dir[len - 1] == b'\\' as u16 || dir[len - 1] == b'/' as u16) {
            len -= 1;
        }
        if len == 0 {
            return None;
        }
        let cut = dir[..len].iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)?;
        Some(dir[..=cut].to_vec())
    }

    fn read_text(base: &[u16], rel: &str) -> String {
        sys::read_file(&sys::WidePath::join(&[base], rel), 64 * 1024)
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default()
    }

    fn seed_in(base: &[u16]) {
        if base.is_empty() || sys::file_attributes(&sys::WidePath::join(&[base], "mods")).is_none() {
            return;
        }
        let existing = read_text(base, "mods\\viper_partner_loot.toml");
        let old_slap = read_text(base, "mods\\viper_partner_slap.toml");
        if let Some(updated) = super::seed_keys(&existing, &old_slap) {
            let _ = sys::write_file_atomic(&sys::WidePath::join(&[base], "mods\\viper_partner_loot.toml"), updated.as_bytes());
        }
    }

    /// Seeds the game folder's `mods\viper_partner_loot.toml`, and the parent folder's when the
    /// DLL is installed there too.
    pub fn seed_key_bindings() {
        let dir = sys::exe_dir();
        if dir.is_empty() {
            return;
        }
        seed_in(&dir);
        if let Some(parent) = parent_dir(&dir) {
            if sys::file_attributes(&sys::WidePath::join(&[&parent], "mods\\viper_partner_loot.dll")).is_some() {
                seed_in(&parent);
            }
        }
    }
}

#[cfg(not(test))]
pub use files::seed_key_bindings;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_seeded_without_overwriting() {
        let seeded = seed_keys("[keys]\nmenu = \"F8\"\n", "").expect("missing keys");
        let (cfg, _) = Config::parse(&seeded);
        assert_eq!(cfg.get("keys.menu"), Some("F8"));
        assert_eq!(cfg.get("keys.partner_loot"), Some("7"));
        assert_eq!(cfg.get("keys.partner_regroup"), Some("None"));
        assert_eq!(cfg.get("keys.slap_partner"), Some("8"));
        assert!(seed_keys(&seeded, "").is_none());

        let custom = "[keys]\nmenu = \"F9\"\npartner_loot = \"Ctrl+L\"\n";
        let (cfg2, _) = Config::parse(&seed_keys(custom, "").expect("missing keys"));
        assert_eq!(cfg2.get("keys.partner_loot"), Some("Ctrl+L"));
        assert_eq!(cfg2.get("keys.menu"), Some("F9"));
    }

    #[test]
    fn old_slap_binding_is_carried_over() {
        let old = "[keys]\nmenu = \"F7\"\nslap_partner = \"Ctrl+G\"\n";
        let (cfg, _) = Config::parse(&seed_keys("", old).expect("missing keys"));
        assert_eq!(cfg.get("keys.slap_partner"), Some("Ctrl+G"));
        // The old menu key is not taken: this mod has one menu.
        assert_eq!(cfg.get("keys.menu"), None);
        // A binding already in this mod's file wins.
        let mine = "[keys]\nslap_partner = \"Alt+H\"\n";
        let (cfg2, _) = Config::parse(&seed_keys(mine, old).expect("missing keys"));
        assert_eq!(cfg2.get("keys.slap_partner"), Some("Alt+H"));
        // Partner Slap's own default is not carried over: the new default applies.
        let (cfg3, _) = Config::parse(&seed_keys("", "[keys]\nslap_partner = \"Alt+G\"\n").expect("missing keys"));
        assert_eq!(cfg3.get("keys.slap_partner"), Some("8"));
    }

    #[test]
    fn old_slap_store_is_parsed_and_copied() {
        let text = "# VIper store 1\nrelationship\t82\nmutual_mode\tfalse\nslap_back\ttrue\nrange_idx\t2\nother\tx\nbad line\nrelationship\t85\n";
        let parsed = parse_store(text);
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0], (String::from("relationship"), String::from("85")));
        let copy = slap_values_to_copy(&parsed, |k| k == "partner_slap.slap_back");
        let keys: Vec<&str> = copy.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["partner_slap.relationship", "partner_slap.mutual_mode", "partner_slap.range_idx"]);
        assert_eq!(copy[1].1, "false");
        assert_eq!(parse_store("a\\tb\tc\\nd\n")[0], (String::from("a\tb"), String::from("c\nd")));
    }
}
