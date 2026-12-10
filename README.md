# Partner Interactions

Things to do with your partner (Lucia, Jason or a friendly follower), in one menu:

- **Loot Command** (`Alt+L`): your partner scans, runs to and bags nearby cash pickups, smashed
  jewelry cases and store valuables, then regroups. Optional Auto-Loot when you rob a store,
  scan radius, jog or sprint, and a Regroup / Stop order (unbound by default).
- **Slap & Relationship** (`Alt+G`): a playful slap or pat. Your partner laughs it off on good terms
  and is annoyed (and may slap back) on bad terms. The 0-100 relationship score is saved, and drops
  when you aim at, fire near or hurt your partner.

Each part can be turned off in the menu. Hotkeys can be changed in the launcher's Key Bindings tab.
This mod replaces the separate Partner Loot Command and Partner Slap mods and keeps their settings.

A [VIper](https://github.com/viper-community/viper) mod for GTA VI. Install it from the mod store
in the VIper launcher.

## Building

```sh
rustup target add x86_64-pc-windows-msvc
cargo build --release --locked
```

The DLL is `target/x86_64-pc-windows-msvc/release/viper_partner_loot.dll`.

## Releasing

Bump `version` in `Cargo.toml`, add a `## v<version>` section to `CHANGELOG.md`, and merge the
change into `main` through a pull request. GitHub Actions builds and attests the DLL, and the
VIper marketplace publishes it after its checks. See
[docs/mod-repos.md](https://github.com/viper-community/viper/blob/main/docs/mod-repos.md).

Don't edit `.github/` or `CODEOWNERS`: they come from the VIper template.

## License

GPL-3.0-or-later. See `LICENSE`.
