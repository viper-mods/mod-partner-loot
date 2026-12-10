# Changelog

## v0.2.2

- **Fix: no more crash when the menu opens.** The previous release was built on a VIper menu change (text that shrinks to fit) that made the game crash with a "device removed" error whenever this mod's menu opened. The menu is back to the VIper 0.2.24 one; your keys and settings are kept (VIper 8711262f).

## v0.2.1

- Built on VIper framework 9d713180: menu text that is too long now shrinks, then ends in "…".
- New default keys, plain digit-row keys: Loot Command **7** (was Alt+L), Slap Partner **8** (was
  Alt+G). Keyboard and Mouse Settings uses Alt to switch shoulders, so the old chords also did
  that. Keys still on the old defaults (which earlier versions and the old Partner Slap mod wrote
  into their settings files) move once, in the same game; keys you set yourself stay. The menu
  shows the keys you actually have.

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
