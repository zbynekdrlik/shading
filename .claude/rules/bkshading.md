---
paths:
  - "bkshading/**"
  - "Cargo.toml"
  - "scripts/release.py"
  - ".github/workflows/ci.yml"
  - "docs/CONTRACT.md"
---

# bkshading — remote camera shading control (issue 808)

> **Split from camera-box (shading#1, 2.11.2026).** This repo holds the crates, their tests and the
> releases. Every `scripts/…`, `systemd/…`, `setup-*`/`verify-*`/`rig-mode.sh`/`recording-e2e.sh`
> path named below lives in **camera-box**, which deploys the pinned release, EXCEPT the handheld SBC
> install: `scripts/bkshading-provision-sbc.sh`, `scripts/bkshading-wifi-heal.sh`,
> `scripts/bkshading_sbc_netplan_wifi.py`, `scripts/lib/bkshading-sbc-*.sh`, shading's own copies of
> `ro-root.sh` / `ro-window.sh` / `bkshading-relay-runtime.sh` / `bkshading-camera-link.sh`, and
> `systemd/bkshading-relay.service` + `bkshading-wifi-heal.*` live HERE since shading#45 (15.12.2026,
> see `bkshading-sbc.md`). Issue numbers below
> are camera-box issues unless written `shading#N`. What camera-box reads from this repo is
> `docs/CONTRACT.md`; a change there is a breaking change.

A multiplatform Rust **service** (`bkshading`, runs on the strih PC — Windows first, Linux later)
that aggregates per-camera **relays** into ONE operator web panel; and a cambox/SBC **relay**
(`bkshading-relay`) that drives a Blackmagic camera through the official Blackmagic REST API over
the camera's USB-C CDC-NCM link (since v0.2.0, shading#6; before that over USB-PTP via the
`gphoto2` CLI). Shared crate `bkshading-proto` holds the wire types + the REST mapping. Owner architecture: issue 808 comments 5355836067 / 5356048130 /
5356062847 (2026-08-20).

**Rust integration tests (shading#88):** a new test file goes to `<crate>/tests/it/<file>.rs` with a
`mod <file>;` line in `tests/it/main.rs` (one program per crate; without the line it never runs,
`tests/python/test_rust_test_layout.py` checks). Run one file with `cargo test -p <crate> --test it
<file>::`. They share ONE process: only a test that installs a tracing subscriber or changes the
environment or the working directory stays directly under `tests/`, with the reason in its header
(today `focus_log_74.rs`, `lifecycle_44.rs`).

The full text of this rule is in `.claude/rules-reference/bkshading.md`, which is not loaded automatically: before you change this area, grep that file for the topic, or take the line number from the index, and read that section there.

## Index of the full text (line number: section)

- 23: Non-negotiables (owner decisions)
- 80: Relay transport = Blackmagic REST over the camera's USB-C link (shading#6, v0.2.0)
  - 81: **The link.** Camera OS 9.x enumerates CDC-NCM next to PTP; the kernel names it `enx<mac>` (driver `cdc_ncm`).
  - 85: **Finding it** (`transport/discover.rs`): every interface whose `device/driver` symlink ends in `cdc_ncm` AND whose `device/../idVendor` is…
  - 93: **The client** (`transport/rest.rs`): hand-written HTTP/1.1 over std `TcpStream` (the register path's no-client-crate rule, arm64 build…
  - 101: **Field facts** (Blackmagic's `RESTAPIforBlackmagicCameras.pdf` + live cam5): - only `PUT lens/iris {"apertureStop": x}` moves the iris…
  - 111: **Pure half** (`proto/src/rest.rs` types + paths, `proto/src/read.rs` assembly + `plan_writes`), tested in `proto/tests/it/rest_read_6.rs`.
  - 115: Aperture +/- = `apertureStep`, the relay walks the LENS (shading#6 v0.2.1, live cam5).
  - 166: **Writes:** `submit` plans on the cached read's basis inside the floor (else one real read), drains the FIFO, then does ONE full read-back…
  - 184: Not every firmware serves every endpoint (v0.2.2, live 6K fw 8.6 = SNV cam3).
  - 207: The lens's ends come from `lens/iris normalised` (v0.2.3, live cam3 6K fw 8.6 at 24 mm: `{"apertureStop":4.0,"normalised":0.0}` wide open).
  - 222: **Decoding:** integer fields go through a lenient int (`400.0` reads as 400), and fields the relay does not use are not declared, so one…
- 225: Focus for autofocus: `PUT` / `GET /api/focus` (shading#74, v0.2.40)
- 257: Why a camera cannot be controlled — relay `offlineReason`, service `control`, panel popup (shading#14, v0.2.6)
- 319: Bluetooth LE transport — the gimbal handheld only (shading#45, v0.2.20)
  - 322: acceptance are open on #45.
  - 323: **Protocol** = the Blackmagic Camera Control Protocol (`BlackmagicCameraControl.pdf`, pp. 96-110, UUIDs verified there): header `[dest…
  - 327: **Pure half** (`proto/src/ccp.rs` codec + UUIDs, `proto/src/ble_read.rs` model -> `RelayState` + `plan_ble_writes`), tested with the doc's…
  - 329: Live facts (supervisor, Pocket 4K + Orange, #45 comment 7700327131):
  - 335: Live test of v0.2.20 (comment 7701821769, v0.2.21 fix):
  - 343: **Session** `relay/src/transport/ble.rs` (`BleSession`, `BleSink`, trait `BleLink`): the state is whatever the camera reported (assign or…
  - 399: **Mapping choices** (Anchors-confirmed comment 7699658079 on #45): aperture +/- = offset +-1 on 0.4 (ordinal; if the hardware test shows…
  - 405: The lens's ends over BLE are LEARNED (shading#45 line e, v0.2.35; live cam4 18.12.2026: three "-" at f/4.0 wide open changed nothing and…
  - 437: **BlueZ link** `relay/src/transport/ble/bluez.rs` (feature `ble`, default on): `bluer` 0.17 + `dbus` with `vendored` (libdbus from source…
  - 452: Bond on a read-only root (live 14.12.2026, v0.2.23).
  - 474: Web pairing + the USB-C/Bluetooth switch from the panel (v0.2.24, owner ROZHODNUTÉ 14.12.2026: "vo webke zadáme heslo a bežíme").
  - 528: The connection redesign (v0.2.25, owner-approved mockup `docs/mockups/ble-connection-v1.html`, ROZHODNUTÉ 15.12.2026 on #45).
  - 596: **Write op (v0.2.22):** the camera drops a GATT write WITHOUT response (bluer's default `WriteOp::Command`); `write_control` sends…
  - 598: **Tests** `relay/tests/it/ble_transport_45.rs`: a fake camera behind `BleLink` (the only replaced part) that behaves like the live one…
- 610: Values changed outside shading + the expected-shutter alert (shading#46, shading#47, v0.2.19)
- 695: The panel: Leptos CSR at /, ARRANGE, the venue layout (shading#16 v0.2.7, switch + theme shading#24 v0.2.10)
  - 698: Since v0.2.10 the Leptos panel is the ONLY panel, at `/`
  - 706: Theme v4b + version D (shading#24, design CLOSED with the PP operators in Discord 'Grading NEW', normative mockup…
  - 761: **Crate `bkshading/panel`:** `behave/` = pure rules, natively tested (`cargo test -p bkshading-panel`): `steppers.rs` + `holds.rs` (six…
  - 768: Stepper press lifecycle (shading#29, v0.2.12, Marcel: "optimistic + debounce + value update").
  - 790: The optimistic aperture guess is ONE FINE lens step, never the next menu stop (shading#29, v0.2.13, live PP cam6 on v0.2.12: "+" from f/3.2…
  - 811: The service embeds `bkshading/panel/dist/` with rust-embed
  - 818: **No wasm-opt** (`data-wasm-opt="0"`): Trunk's binaryen (v131) refuses current rustc output with "Fatal: error validating input". fohmixer…
  - 820: **The venue layout** (`proto/src/layout.rs`, `service/src/layout.rs`): `LayoutDoc {rev, order, hidden}` in `bkshading-layout.json` next to…
  - 830: ARRANGE (`Arrange` Off / On{rev, base, edit} / Saving):
  - 834: **E2E** (`service/tests/e2e`): `panel-next.spec.js` = the old `panel.spec.js` scenarios on `/` (Uzávierka/FPS/Auto WB live in the SYS pane…
  - 844: **Release check:** `grep -c 'data-testid="load-error"' bkshading` > 0 proves the real dist (not the placeholder) was embedded; since v0.2.10 the…
  - 846: The aperture grid's ends are NOT the lens's (shading#22, PP cam1, 18.11.2026, v0.2.9).
  - 854: A removed block must not wake its own view (live PP panic, 18.11.2026, v0.2.8).
  - 866: Local E2E in a worktree (v0.2.35):
  - 871: CI renders the bar in DejaVu Sans, wider than dev1's Noto Sans (shading#69, v0.2.38):
  - 878: Local E2E binary gotcha (v0.2.10):
  - 883: **E2E gotchas:** a synthetic `visibilitychange` must be dispatched with `{bubbles: true}` (the real one bubbles; the app listens on…
- 889: Per-control usage log (shading#43, v0.2.31, fleet rule airuleset#1450)
- 911: Panel page-lifecycle log (shading#44, v0.2.33)
- 975: Presets — a whole scene, recalled per camera (shading#69, v0.2.38)
- 1006: Colour wheels (shading#83, v0.2.44)
- 1021: Skin helper (shading#85, v0.2.45)
- 1042: Automatic grader (shading#90, v0.2.46)
- 1117: Colour chart (shading#86, v0.2.47)
- 1142: Panel presence + the panel machine's OBS (shading#68, v0.2.38)
- 1178: Each camera's control in `/api/status` (shading#72, v0.2.39)
- 1191: Workspace, version and release (shading#1)
- 1238: Verifying a NEW crate
- 1257: M1 done / M2+ deferred
- 1268: M2 — live camera preview (issue 808, `bkshading/service/src/preview/**`)
  - 1280: The appliance ALREADY has the NDI recv pattern at `src/ndi.rs`
  - 1285: **jpeg-encoder 0.7**: `Encoder::new(w, quality) -> Encoder` (NOT a Result); `encode(self, &[u8], width: u16, height: u16, ColorType::Rgb)…
  - 1288: **FFI init E0505 trap**: inline `*lib.get::<Fn>(...)?` calls INSIDE a struct literal keep their Symbol temporaries alive to the END of the…
  - 1293: FFI `#[repr(C)]` dead_code
  - 1296: The feature-gated path gets its OWN CI step: `cargo clippy -p bkshading --features ndi --all-targets -- -D warnings` (libloading is a…
  - 1298: Decimation runs on a MONOTONIC `Instant` (not wall clock — immune to an NTP backward step); the store's `updated_ms` stays wall clock…
  - 1300: Never build a frame the decimator drops (shading#3).
  - 1316: `Closes #N` in a dev commit closes the ticket at merge, before camera-box deploys.
  - 1319: NDI preview SNAPSHOT mode — one receiver per tick (shading#44, v0.2.36, v0.2.37)
  - 1373: NDI receivers run only while someone watches (shading#19, v0.2.14)
  - 1405: A preview is shown only while its frame is FRESH — 204, `previewLive`, no frozen frame (issue 808, 3.10.2026)
  - 1447: M2 follow-up — cross-platform libndi discovery + provisioning (issue 1157)
- 1508: Camera fps ↔ box grab-mode sync (issue 809)
  - 1517: proto: `FpsSync {Unknown,Synced,Mismatch}` + pure `FpsSync::classify(camera_fps100, grab_fps)` (kebab-case wire…
  - 1519: service: `CameraConfig.grab_fps: Option<i64>` (per-camera box grab mode, `60` for cam1); the aggregator computes `fps_sync` in the pure…
  - 1521: web panel: shows the grab fps, a mismatch warning, and an EXPLICIT per-camera "align to grab" button that issues the existing…
  - 1526: The sync compares the PROJECT fps (d006), NOT the off-speed fps (d007): d006 is exactly what the align write changes and what the camera's…
  - 1529: `grab_fps` is a plain integer for now (the rig is integer-genlock 60).
  - 1534: d006 = the PROJECT fps, d007 = the OFF-SPEED fps, on every BMPCC in the fleet (issue 1402, 4.10.2026)
- 1616: Relay focus-distance exposure + the honest focus/exposure-MODE constraint (issue 1238)
- 1673: SBC / handheld provisioning → `.claude/rules/bkshading-sbc.md`
- 1680: Service DEPLOY path onto strih (Windows) — issue 808 (repeatable, mirrors the relay canon)
  - 1682: Retired default (issue 1317 part 3):
- 1726: Service DEPLOY path onto strih (Linux notebook strih-snv) — issue 1353 (the post-M4 sibling of the Windows path)
- 1785: E2E harness must PAUSE the relay on the two measurement-critical camboxes (issue 808, live evidence)
  - 1799: The fix is `scripts/lib/bkshading-e2e-pause.sh`
  - 1807: Do not conflate this with the M3 preflight check
  - 1810: This is deliberately its OWN, dedicated ssh call — never spliced into the existing `CAMBOX_PARALLEL_*` device-restore group
  - 1816: The CANCELLED-run case — a persistent ON-BOX marker, not just the in-memory was-active var (issue 1278)
- 1869: The relay lifecycle is EVENT-ONLY on the rig — `rig-mode.sh test` stops+disables it, `event` starts it (issue 1311)
- 1905: Relay polling is BUS-FRIENDLY — a min-interval floor, never gphoto2-per-poll (issue 1229, P0)
  - 1907: The relay MUST NOT shell out to `gphoto2` on every `GET /api/state`.
  - 1916: The doctrine (the chosen fix — approach 1 of the ticket, and the owner's "kadencia ≥10 s idle" half):
  - 1945: Coalesce the read into ONE multi `--get-config` USB session — the residual per-read footprint fix (issue 1229 CODE lane, 2026-09-03)
    - 1960: Owner ruling 2026-09-03 (webterm): the PHYSICAL USB2 step is IMPOSSIBLE and the ticket is a CODE lane.
- 2020: A manual interim `systemctl stop bkshading-relay` is NEVER auto-restored — not even by `Restart=on-failure` (issue 1228 TERM-origin finding)
- 2074: E2E `[0/8]` camera pre-run auto-check reads `/api/state` — shutter+iso+aperture, NOT focus/exposure-MODE (issue 808 shutter half + issue…
- 2115: The fleet upgrade carries the relay (issue 1452)
- 2122: NEVER deploy OR restart a cambox relay during production — the deploy tool is now rig-busy gated (2026-09-13 escalation, issue 1229)
- 2157: Every cambox gets the relay from setup-device; the relay deploy stops, restores and fails loud (issue 808, 25.9.2026)
  - 2159: **The finding:** the 24.9 M.2 re-provisioning of cam1-4 left NO relay on them (no unit, no binary, no gphoto2).
    - 2166: **ONE install body:** `scripts/lib/bkshading-relay-provision.sh` (gphoto2 + env derived from the camera-box drop-ins + unit + optional…
    - 2175: setup-device enable-state follows `--rig-mode` (default `test`):
    - 2184: The relay binary on a gh-less cambox:
    - 2190: **verify-device `(ao)`** grades binary + byte-matching unit + env + gphoto2 + the mode's enable-state.
    - 2196: The deploy's relay state:
    - 2203: Every exit after the box is touched restores it:
    - 2218: The ro remount is checked
    - 2233: Run resolution is ONE shared resolver:
- 2283: Panel +/- step buttons — aperture is a CHOICE step, K/tint are linear (issue 1304)
- 2319: Installable web app (PWA) — manifest + no-cache SW + embedded icons (issue 1305)
- 2399: Clona `f/—`: off-grid aperture from `gphoto2 --summary` (issue 1306)
- 2431: Relay + service LOGGING is on by default, and gphoto2 shell-outs are BOUNDED (issue 1309, 15.9.2026)
- 2471: Service redeploy on strih: the installer's start dies with the ssh session — relaunch via the keep-alive task (16.9.2026)
- 2476: Immediate control responsiveness — write-burst session + optimistic panel (issue 1337, 17.9.2026)
  - 2486: Layer 1 — relay write-burst session (`bkshading/relay/src/burst.rs` + `transport.rs`)
  - 2515: Layer 2 — service dedicated write client + immediate WS push (`aggregator.rs` + `http.rs`)
  - 2522: A pump snapshot never rolls back a write's confirmation (shading#27, v0.2.11)
  - 2537: Layer 3 — optimistic panel + step-from-real-value (`web/app.js`)
  - 2562: Standing rules that DID NOT change
  - 2571: Rig acceptance (supervisor, relay half OUTSIDE production, EVENT mode)
- 2580: Aperture writes converge onto the request; a moved iris is never "ignored" (issue 1452, 19.10.2026)
- 2656: Panel Playwright E2E gotchas — the PWA service worker defeats `page.route`, and 4xx/5xx fixtures are console errors (issue 1343, 18.9.2026)
- 2686: The service's own HTTPS — `[tls]`, in-process ACME, `Aggregate.tls` (shading#41, v0.2.18)
- 2711: Rig-service contract v2: `GET /api/status`, `PUT /api/state` (shading#54, v0.2.28)
- 2748: The PP grading notebook `win-grading-pp` (shading#44)
- 2760: Recording on the cameras' cards: what no real camera has shown yet, unknown is never idle (shading#87, v0.2.48)

<!-- rules-split 7c80cf63 2bd1a956 ffbffdd8 a3d8ae03 9ce6bc9e 7ede7e6f 3d0a1c93 eff5ee34 74e1a845 9515a611 75a0d478 4892d0c3 addc05f2 42b55aa9 b8036db9 e25d6d6f 66018eb2 7b04f41e c534445a 60e114dc 359fd641 7194cc4d -->

## Newest sections, in full

## The service's own HTTPS — `[tls]`, in-process ACME, `Aggregate.tls` (shading#41, v0.2.18)

[… the earlier parts of this section are in the reference file]

- **Panel**: `behave::tls::tls_line` (Slovak, tooltip = the line + the English reason). The line
  shrinks with an ellipsis and hides <= 1000 px with `.ver`: an unshrinkable line scrolled the page
  sideways at 1100 px (theme.spec.js checks 1920..1000).
- **Commit-message gotcha:** the design-gate hook reads EVERY `#N` in a commit message as a ticket
  of THIS repo — write foreign refs without the hash ("airuleset 1414"), or the commit is blocked.
- **PR-body gotcha:** a sentence like "this PR does not close #N" CLOSES #N at merge (GitHub
  reads "close #N" whatever comes before it). For a partial ticket write "Part of #N" only.
- **cargo deny** runs in CI (`deny` job, needed by `release`) from `deny.toml`; ignored advisories
  are unmaintained-only, each with its reason. Run `cargo deny --locked check` before pushing a
  dependency change.

## Rig-service contract v2: `GET /api/status`, `PUT /api/state` (shading#54, v0.2.28)
- Both services speak dcontroller's contract (`docs/rig-service-contract.md` in dcontroller) §1.1,
  §2, §3, §5. The wire shape lives ONCE in `bkshading-proto::rig` (`RigStatus`, `PowerSwitch`,
  `resolve_machine`, `parse_state`); each crate only does its own file I/O (`relay/src/power.rs`,
  `service/src/power.rs`). §1.2-1.4 (config/schema/sources) and §4 (machine service) are NOT done.
- Machine: `/etc/mediabox/machine.json` wins, else relay.env `BKSHADING_MACHINE_NAME` +
  `BKSHADING_MACHINE_ADDRESSES` / service `[machine]`. Never the hostname; none = no `machine` +
  `health: warn`. The file is read per status call (mediabox may write it later).
- Off gates live where every path passes: relay = the HTTP handlers (`/api/state` answers
  `offlineReason: relay-off` with no camera read, `/api/params` 502 `relay-off`, BLE pair/scan/
  transport 409 `relay-off`), the BLE link via `RelayPower::set_link` + `GatedLink` (a pairing's
  resume cannot reconnect an off relay), `register::run`'s `active` closure. Service = the pump
  (`continue` while off), `Aggregator::snapshot_timed` (no poll, `Aggregate.off`), `forward_set` /
  `forward_ble`, `tally::run`, `PreviewStore::set_suspended`.
- Persistence: service `bkshading-state.json` next to `--layout-file`, else `--config` (none =
  not switchable). v0.2.28 used `--config`'s directory: the strih units run as `newlevel` with
  a root-owned `/etc/bkshading`, so every live switch-off answered 500 "Permission denied"
  (strih-pp 15.12.2026). Test a PUT /api/state on a real unit, not only in a temp dir;
  Orange `/etc/bkshading/relay-state.json` in a `with_rw_root` window; **cambox never switchable**
  (camera-box owns its root + lifecycle). Decision + rejected alternatives: shading#54 design
  comment. A relay.env line was rejected: camera-box grades relay.env byte for byte.
- **Off is checked under the channel's lock, not only at the pump tick:** `publish_snapshot` and
  `push_camera_update` drop a view polled while on once the switch reads off (a poll in flight
  at the PUT would otherwise overwrite the off view, and the parked pump never corrects it). The
  relay's BLE pair / scan / transport RESERVE `busy` through `BleAdmin`'s start gate
  (`StartGate` = `RelayPower::while_on`, set by `RelayApi::router`), so an off cannot land between
  the on-check and `busy`; the action itself runs outside the gate, so a `PUT /api/state` during
  it gets the contract's 400 and a second action `busy` at once (review findings, PR 58). The
  tally loop resets its tracker on `ServicePower::flips()`, not on a sampled state.
- A switched-off relay maps to `ControlStatus::CameraOffline` (shading#39: never a new value); the
  panel's `info_of` picks "Relay na Orange je vypnutý" from `state.offlineReason == relay-off`.
- `PUT /api/state` caller = `ConnectInfo` peer: the relay `main` now serves with
  `into_make_service_with_connect_info`; a test router without it logs `caller=unknown`.
- Tests: `relay/tests/it/rig_status_54.rs` (fake camera `seen()` count proves no read while off),
  `service/tests/it/rig_status_54.rs` (counting stub relay + tally), panel E2E `theme.spec.js`
  "switched off in dcontroller".

## The PP grading notebook `win-grading-pp` (shading#44)
- OBS there runs with `SaveProjectors=false`: the operator opens the projectors by hand. After any
  OBS restart (driver install, a TDR re-test) reopen BOTH: Program fullscreen on the BenQ PD2500Q
  (right-click the Program view, "Otvoriť programový projektor", the BenQ entry) and a windowed
  Program projector top-middle. Close OBS gracefully with WM_CLOSE on its main window (it sits
  minimised off-frame; `CloseMainWindow` hits a projector). A forced kill restarts cleanly with
  `--disable-shutdown-check` (no safe-mode prompt).
- `MoveWindow` from the fleet Shell takes unscaled pixels: the display scale is 125 %, so
  divide the snapshot's screen coordinates by 1.25.
- The collection's NDI sources come in PP/SNV pairs (each scene holds both venues' variant), so at
  one venue the other's receivers search. They are not dead: never delete them.
