# Changelog

## v0.2.0

- Now **Partner Interactions**: Partner Loot Command and Partner Slap in one mod, with one menu
  (sections "Loot Command" and "Slap & Relationship"). Partner Slap is no longer a separate mod.
- Each part has its own on/off switch in the menu; switching one off also turns off its hotkeys
  (and Auto-Loot or the tension watcher).
- Hotkeys are unchanged and don't collide: `Alt+L` loot, regroup unbound, `Alt+G` slap. Partner
  Slap's own menu key is gone (one menu now).
- Settings carry over: Partner Loot's settings stay as they were. Partner Slap's relationship score,
  Mutual Mode, Slap Back and range are copied on first start, and a custom Partner Slap hotkey is
  kept in the Key Bindings file.
- One partner search for both parts. The loot command now picks the nearest Jason or Lucia rather
  than the first one found, and names a model-swapped story partner as Jason or Lucia.

## v0.1.0

- First release built from this repository (moved out of the VIper monorepo, where it was
  `mods/examples/partner-loot`). Same behaviour as the store's v0.1.0.
