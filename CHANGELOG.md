# Changelog

## v0.2.5

- **Controller menus work alongside every other mod**: **L3 + R3** opens the newest mod's "VIper Mods" picker even when older mods are installed, and while any mod menu is open the game gets no controller or menu-key input at all (B no longer punches, D-pad up no longer opens the phone) until you let go of the buttons. Native DualSense under every runtime, LARP included (VIper 707533a1).

## v0.2.4

- Menu works with a controller (hold L3+R3 to open; VIper framework aa18256e).

## v0.2.3

- **Fix: the loot command no longer crashes the game (error 0x80000003) inside stores and
  houses.** To check which props were in your interior, the scan gave every nearby object a
  script handle. The game has a fixed number of those and never frees them, so in a room full of
  props it ran out and stopped on its own check. The scan now reads objects without handles and
  counts props on your floor within 15 m when you are indoors.
- The loot command only sends Jason, Lucia or a companion who is following you. Before, with no
  partner around it could pick any non-ambient ped: a mission character, another player's
  character in multiplayer or an animal. It also won't start while your partner is in a vehicle,
  during a cutscene or while you are down, and says why.
- **Fix: the slap now shows.** It used to pose the bones by hand, and the game's animation
  overwrote them every frame, so only the message appeared. Now it plays the game's own clips:
  you swing (a light open-hand slap), your partner flinches with a smile and nods on good terms,
  and on bad terms shakes their head or slaps back while you flinch. Key: 8 (Alt+G before 0.2.1).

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
