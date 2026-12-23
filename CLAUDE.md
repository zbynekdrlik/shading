# shading

Shading (bkshading). Start with `docs/HANDOVER.md`.

## Playbook router

- crates, CI, release, contract → `.claude/rules/bkshading.md` (auto-loads on `bkshading/**`, `Cargo.toml`, CI, `scripts/release.py`, `docs/CONTRACT.md`)
- relay / handheld SBC install (moved from camera-box, #45) → `.claude/rules/bkshading-sbc.md` (auto-loads on `bkshading/relay/**`, `scripts/bkshading-provision-sbc.sh`, `scripts/bkshading-wifi-heal.sh`, `scripts/lib/bkshading-sbc-*.sh`, the SBC units and tests)
- the switcher's picture: `bkshading/picture`, the page `/view`, card tests → `.claude/rules/bkshading-picture.md`
- read-only root rw window (`scripts/lib/ro-window.sh`, `ro-root.sh`) → `.claude/rules/ro-window.md`
- Discord feedback thread → `.claude/rules/discord.md` (auto-loads on `scripts/discord_thread.py`)
- `docs/CONTRACT.md` is pinned by camera-box: a change there is a breaking change (bump, tell camera-box).
