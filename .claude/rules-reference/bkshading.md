# Full text of `.claude/rules/bkshading.md` (kept by `airuleset.py rules-split`)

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

## Non-negotiables (owner decisions)
- **Transports are USB-relay / SBC-relay / ethernet-REST ONLY — NEVER Bluetooth, with ONE owner
  exception: the GIMBAL HANDHELD only (owner 14.12.2026, shading#45: "gimbal obsadí usb, ty
  obsadíš bluetooth").** There the gimbal focuses the camera over its USB-C, so the handheld SBC's
  relay runs `--transport ble` (section "Bluetooth LE transport" below). Every other camera, cambox
  or handheld, stays on USB; never extend BLE to another camera without a new owner ruling. The
  dev2 MVP's BLE path stays dead (the new transport is a fresh implementation).
- Camera list is config-driven (`bkshading/service/bkshading.example.toml`): a camera is a record
  (id, transport, address, optional `ndi_preview`). **A camera with no `ndi_preview` renders a
  params-only block** (no preview). M2 delivers the LIVE preview (JPEG over HTTP; see M2 section).
- **The panel lists the box's OWN venue cameras (`STRIH_CAMERAS`; owner 26.10.2026: "ale v pp urcite
  nie je 7 kamier!!!" -- strih-snv 2 3 5, strih-pp 1 4 6 7; all seven only at a joint event, issue
  1431), one block per cambox (owner ruling 5977504457).** A handheld SBC is
  never its own block: it drives the block of the cambox its video reaches (`sbc-relay` + its
  address; the block keeps `CAMN (usb)` + `grab_fps`). The strih seed `strih_bkshading_config_text`
  renders it from the box facts `STRIH_CAMERAS` + `STRIH_BKSHADING_RELAYS` (`none` |
  `N=<transport>@<host>:<port>` overrides of the default `cambox-relay` at `camN.lan:8771`, N one of
  the box's cameras; strih-pp lists its four by IP, `camN.lan` does not resolve there). The seed is
  written only when the file is absent, so a live box is brought to it by hand (strih-pp 26.10.2026). Tests: `tests/python/test_bkshading_relays_fact_808.py`.
- **Issue 1431 (joint event: `strih.lan` is the ONE switch): every cambox relay registers itself, and
  both strih boxes declare all seven cameras.** The cambox relay.env carries
  `BKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register` + `BKSHADING_RELAY_ID=camN`
  (`bkshading_relay_env_file_content FPS RELAY_ID`; the unit is UNCHANGED because the SBC reuses it).
  The service's camera list is static and its preview workers start from it at boot, so a registration
  alone cannot add a camera: the seed lists the venue cameras first as `address = "register:camN"` +
  `fallback_address = <the literal relay>` (used while no fresh registration exists: an older relay
  binary, a relay that has not announced yet), then the other venue's cameras with `visiting = true`.
  A visiting block is left out of the panel (and not polled) until its relay, or since v0.2.17 the
  cambox with its id, has announced itself once (`aggregator::camera_listed`), and stays (red, stale) after, so a normal event still shows only the
  venue's cameras (the 26.10. ruling). A visiting block must name `register:<id>` (refused at load).
  A handheld override (`N=sbc-relay@...`) is written as before, no fallback. Live boxes keep their
  hand-made `bkshading.toml` until it is re-seeded by hand (the seed is written only when absent).
  verify-device `(ao)` FAILs a relay.env without the two lines. The visiting set is the union of every
  strih fact file's `STRIH_CAMERAS` (`strih_box_fleet_cameras`), never a literal range. Known limits:
  - **Registration is unauthenticated** (the issue-808 design), so with register-first any LAN host that
    POSTs `id=camN` redirects that camera's polls and writes until the real relay announces again. The
    rig LAN is the trust boundary, as it already was for the handheld.
  - **A visiting camera controlled by an Orange names the Orange (owner 30.11.2026, shading#39):** on
    strih-snv, visiting cam1 and cam4 are `sbc-relay` `register:cam1-shading` / `register:cam4-shading`;
    cam6 and cam7 stay on `register:camN`. Each Orange has its own id (its hostname), so the old
    "always the cambox relay" rule (one travelling `handheld-1`) is gone. With `register:camN` the
    panel polls the cambox, which has no camera on USB, and shows `no-camera-link` while the Orange
    works. Since v0.2.17 the block is listed once the Orange OR the cambox with the camera's id
    (`camN`) has registered since the service start, so with the Orange off it stays and says
    "Orange nie je online" (the cambox is presence only, never the control path). Before v0.2.17 it
    vanished, so strih-snv ran `visiting = false` for cam1/cam4 at the 30.11. joint event.
  - **Preview workers run for every declared camera**, visiting ones included (they start from the static
    list at boot); an absent NDI source only backs off, as for any offline camera.
- **Relay transport = the Blackmagic REST API (shading#6, owner 9.11.2026: "preco chces ostavat
  pri nejakom gphoto riadeni?!?").** gphoto2/PTP is gone; see the next section. `transport.rs` is
  the session; `transport/rest.rs` (HTTP client), `transport/discover.rs` (finding the camera) and
  `transport/reads.rs` (env parsers + clock) are its children. New code goes into a child module.
- **Every gphoto2/PTP section below this file's REST section is HISTORY** (issues 1229, 1238,
  1306, 1337, 1371, 1402, 1452): the reasoning about the shared xHCI bus, the read floor and the
  FIFO gate still holds; the gphoto2 keys, the `--shell`, the paced reads and the 0x5007 settle no
  longer exist in the code.

## Relay transport = Blackmagic REST over the camera's USB-C link (shading#6, v0.2.0)
- **The link.** Camera OS 9.x enumerates CDC-NCM next to PTP; the kernel names it `enx<mac>`
  (driver `cdc_ncm`). It comes up DOWN. camera-box installs `05-bkshading-camera.network`
  (`Driver=cdc_ncm`, DHCPv4, no routes/DNS, `RequiredForOnline=no`; the text is in
  `docs/CONTRACT.md`). The camera is the DHCP server of a /30 (cam5: camera `.161`, box `.162`).
- **Finding it** (`transport/discover.rs`): every interface whose `device/driver` symlink ends in
  `cdc_ncm` AND whose `device/../idVendor` is Blackmagic's `1edb` (never by name: RTL8156 dongles
  and phones use cdc_ncm too), its `ifindex`, then networkd's lease
  `/run/systemd/netif/leases/<ifindex>` -> `SERVER_ADDRESS` (else `ROUTER`); without a lease, the
  /30 peer of the box's own address (`ip -4 -o addr`). The lease file is networkd's internal
  state, not an API. `GET system/product`
  confirms. `--camera`/`BKSHADING_CAMERA` pins an address. The found link is kept until a read
  fails. Tests point `DiscoverPaths` at a fake sysfs + lease tree.
- **The client** (`transport/rest.rs`): hand-written HTTP/1.1 over std `TcpStream` (the register
  path's no-client-crate rule, arm64 build stays light), one 1 s deadline per
  request, Content-Length / chunked / read-to-close bodies, 1 MB cap. A transport failure ends a
  read cycle (offline); a non-2xx or undecodable answer only leaves that endpoint `None`.
- **One connection, used again** (shading#103, v0.2.54). A Pocket 4K's web server stopped after about
  a million connections (12 a second for 22 h; the cause is a suspicion) and only its power switch
  brought it back. Never make a second `RestClient::new` for a known camera: `with_timeout` shares
  the pool. `connections` / `requests` in the read cycle's log line say how it goes.
- **Field facts** (Blackmagic's `RESTAPIforBlackmagicCameras.pdf` + live cam5):
  - only `PUT lens/iris {"apertureStop": x}` moves the iris; `apertureNumber`/`normalised` writes
    answer 204 and do nothing. The camera snaps to the lens step; read back after ~1 s
    (`APERTURE_READBACK_DELAY_MS`);
  - `video/shutter` answers `shutterSpeed` (1/N) OR `shutterAngle` (degrees x100, 18000 = 180),
    per the camera's setup; write the same unit back (the exact listed angle for a listed denom);
  - `system/format frameRate` is a STRING (`"23.98"`, `"24"`, `"59.94"`); a write sends the
    camera's own string from `system/supportedFormats` for the current codec + resolution. The PUT
    needs `codec`, `recordResolution` and `sensorResolution` too, else 400 "Invalid format" (#79);
  - `lens/focus` gives `normalised` only (wire `focusNorm`); `focusDistance` (PTP d003) stays `null`.
- **Pure half** (`proto/src/rest.rs` types + paths, `proto/src/read.rs` assembly + `plan_writes`),
  tested in `proto/tests/it/rest_read_6.rs`. **Relay half** tested in `relay/tests/it/rest_camera_6.rs`
  against `relay/tests/it/support/` — an axum fake camera on its own runtime thread, the ONLY
  replaced part.
- **Aperture +/- = `apertureStep`, the relay walks the LENS (shading#6 v0.2.1, live cam5).** Lens
  steps depend on lens AND zoom: cam5 at 108 mm lands on 4.4 5.2 5.6 6.2 6.7 7.3 8.0 (re-read
  10.11.2026: no 4.8 at 108 mm, writes of 4.6/4.8 stay 4.4; the earlier 4.8 was another zoom) while
  `lens/iris/description` says min 4.1; the PP 6K has 1/6 steps (2.8 2.9 3.1 3.2 3.3 3.5). A
  nominal grid (v0.2.0) skipped 4.8 and 6.7 (camera-box#1452 again). So:
  - the panel's +/- send `{apertureStep: ±1}` and show a GUESSED fine lens step (shading#29 v0.2.13,
    `steppers::aperture_next`) until a push shows an f-stop different from the one at the press;
    then the display is the true `apertureStop`, which may differ from the guess;
  - `CameraSession::step_iris`: GET the TRUE f-stop, PUT a target `APERTURE_PROBE_STOPS` (1/16
    stop) away (`mapping::aperture_probe_target`), wait `IRIS_PROBE_WAIT_MS` (0.5 s since 0.2.5) for the iris,
    widen by 1/16 until it lands elsewhere or the target hits the description range;
  - never-skip rule: the camera snaps to the NEAREST step, so an increment below half of two
    adjacent native gaps can never pass the next step. Smallest live gap ~0.09 stop -> 1/16 (0.0625)
    is safe, 1/12 would be borderline. Pinned by `a_probe_increment_never_crosses_past_the_next_
    native_step_6` (proto) and the fake-lens walks `one_press_is_the_next_step_of_*` (relay,
    `support::zoom_third_stop_lens` / `sixth_stop_lens`);
  - `fNumberChoices` is ONLY the absolute slider's positions (nominal 1/3 marks between the
    description ends); never present it as the lens's steps;
  - cost: one `IRIS_PROBE_WAIT_MS` wait per probe the iris does not follow. 0.2.1-0.2.4 waited
    1.2 s (cam5 at 108 mm 4.2-5.9 s per press, live 10.11.2026). Measured then: a GET after a
    PUT lens/iris reads the moved `apertureStop` within <= 340 ms (4K) / ~220 ms (6K), so 0.2.5
    waits 500 ms. Shorten the wait, never the increment (a probe written while the iris is still
    travelling can skip; a probe that lands is waited out until two reads agree);
  - an iris that follows none of `MAX_DEAD_APERTURE_PROBES` (6) probes with range left, or
    `controllable: false`, reports `notApplied: ["apertureStep"]`. Reaching the end (the range end,
    6 dead probes or a 400 without a range) reports it too since 0.2.5 (it was quiet);
  - **learned ladder + ends per focal length (0.2.5, `transport/lens_memory.rs`).** Each press
    also GETs `lens/zoom` (`rest::ZOOM`, `focalLength` rounded to mm = the `FocalKey`; 404 = key
    `None`, any other failure = memory unused that press). A probe walk's landing proves
    (start, landing) ADJACENT (never-skip); a later press whose next stop is a proven neighbour
    with NO known stop between them writes it directly (`step_to_known`: one PUT; no move = forget
    the pair and walk; a landing elsewhere = forget that focal length). A press that reaches the
    end records it (`note_end`); a press toward a learned end is refused with zero PUTs, and
    `read_now` (`apply_lens_memory`) reports `irisRangePos` 0 / 1 on a learned end, because the 4K
    measures `normalised` against the description (cam5 108 mm: 0.0387 at its widest 4.4, never
    0). A stop read past a learned end drops it; a stop read inside a proven pair breaks the pair.
    Cleared in `forget_link`. Known limit: a camera without `lens/zoom` shares one key, so a zoom
    change it cannot see is caught only by a read inside a pair or a direct write landing
    elsewhere. Tests: `relay/tests/it/lens_memory_6.rs` (`support::pocket_4k_zoom_108mm`:
    ladder 4.4 5.2 5.6 6.2 6.7 7.3 8.0 .., `IrisPosition::FromRange`, `focal_length`, 300 ms
    latency) + the unit tests in `lens_memory.rs`;
  - an absolute `apertureNorm` earlier in the same round is waited out before a step reads its start;
  - `submit` takes `&Arc<Self>`: a caller is answered after its OWN press (worst ~4.5 s since
    0.2.5), or past
    `DRAIN_ANSWER_BUDGET_MS` (6 s); the rest of the FIFO continues on a background drain
    (`std::thread::Builder`, the gate stays shut; a spawn failure aborts the queue, never wedges it),
    so queued presses never push the service's 10 s write client over. Step refusals go into the
    state before it is cached, so a background drain's refusal still reaches the panel;
  - the panel holds a press `STEP_HOLD_MS` (8 s) and flags `apertureStep` like `apertureNorm`;
  - the fake camera's `iris_latency` models a travelling iris; the service forwards a typed
    `SetRequest`, so absent fields reach the stub as `null` (assert `!= null`, not `in`).
- **Writes:** `submit` plans on the cached read's basis inside the floor (else one real read),
  drains the FIFO, then does ONE full read-back that is the PUT answer and the new cache;
  `notApplied` from it (a moved iris is never flagged). The gate stays shut through the read-back
  (`SetQueue::pop_pending` while writing, `finish` after): a SET that arrives during it is written
  in a second round, never inside the first round's read-back.
  - A cached basis is used only while younger than `WRITE_BASIS_MAX_AGE_MS` (2 s), so a change
    on the camera body just before a click is seen.
  - A drain older than `DRAIN_SETTLE_BUDGET_MS` (4 s) reads back without the 1 s iris wait:
    steady clicking adds rounds, and the first PUT must answer inside the service's 10 s
    write-client timeout.
  - A read-back that finds the camera offline drops (and logs) the late SETs instead of writing
    them through the dropped link.
  - Timing tests sync on the fake's recorded PUT (`wait_for_put`), never on a guessed sleep.
    A SET meant to arrive DURING the read-back must wait for the read-back's first GET
    (`gets_of` grows): the drain pops pending SETs after each write, before the read-back, so a
    SET sent right after `wait_for_put` can join the first round on a loaded runner (shading#14,
    PR run 43714798063).
    Every fake delay stays under `REST_TIMEOUT` (1 s), or the client times out.
- **Not every firmware serves every endpoint (v0.2.2, live 6K fw 8.6 = SNV cam3).** That body
  answers 404 to `system/product`, `video/supportedISOs`, `video/supportedShutters`,
  `video/whiteBalance/description`, `lens/iris/description`, `video/shutter/description` and 501 to
  `video/ndFilter`, `system/supportedCodecFormats`, `system/supportedVideoFormats`; `/system` = 204.
  REST is served at all only with Camera Setup → Network access → **Web media manager** on.
  - Detection (`CameraSession::probe_camera`): `system/product`, else `lens/iris` 200, else
    `/system` 2xx; the name falls back to the USB product string (`CameraLink.usb_product`,
    `device/../product`), else `FALLBACK_CAMERA_MODEL`.
  - Every capability endpoint is optional; `read_all` returns the missing ones and
    `note_missing` logs each ONCE at INFO (`reported_missing`). Defaults: `POCKET_ISO_CHOICES`,
    `shutter_choices_for_fps`, Kelvin 2500-10000, slider `DEFAULT_APERTURE_RANGE` widened to the
    reported f-stop.
  - Only 404/501 = "not served" (`not_served`, logged once; the once-set resets with the link). A
    500/503/undecodable body is a failure: WARN every cycle, and a 503 `system/product` never falls
    back to a default name (the next detect probes again). `lens/iris` confirms only with a real
    `apertureStop` (`Iris` decodes `{}`), `/system` only as 204 or a 2xx with an empty/JSON body.
  - No lens range (`WriteBasis.aperture_range = None`): an `apertureStep` that 6 probes do not move
    is the END of the lens (quiet, not `notApplied`); a probe answered 400 is the end too. With a
    known range a 400 stays a refused write. The slider grid is `DEFAULT_APERTURE_RANGE` widened
    STICKY to every f-stop the link has seen (`seen_stops`, `widen_slider_grid`: caps grid, slider
    position and write basis stay one grid); a slider write 400 = `notApplied: apertureNorm`.
  - Test profile `support::pocket_6k_fw86()` carries the exact 404/501 set and the lens's live
    1/6-stop steps (4.0 .. 11.0 at 24 mm); `NetTree::usb_product` writes the USB product string.
- **The lens's ends come from `lens/iris normalised` (v0.2.3, live cam3 6K fw 8.6 at 24 mm:
  `{"apertureStop":4.0,"normalised":0.0}` wide open).** It is the iris's place in the lens range
  (0 wide open, 1 closed; follows a zoom's moving wide end), wire `params.irisRangePos`
  (`mapping::iris_range_pos`, clamped, `null` when absent). Read only: a `normalised` WRITE is
  ignored by the camera.
  - `step_iris` reads it with the start f-stop (`read_iris_position`); `mapping::iris_at_end`
    (`IRIS_END_EPS` 1e-3) toward that end -> `notApplied: apertureStep` at once, ZERO probes. This
    replaced the fw-8.6 "6 dead probes = the end, quiet" (~7.7 s, then the panel snapped back).
    Without `normalised` the old probing path stays.
  - Panel (`app.js`): `irisRangePos`/`apertureNorm` on the block dataset; `-` disabled at 0, `+` at
    1 (titled); a slider release whose target f-number lies past a reached end sends nothing and
    the slider goes back to the camera's `apertureNorm`. Fake: `support::IrisPosition::FromLens`
    (log-stop position between `lens_stops` ends, on `pocket_6k_fw86`); default cams keep the fixed
    live cam5 value 0.3158 (never an end).
  - The closed-end `normalised` = 1.0 is from the camera YAML, not yet read live (shading#6).
- **Decoding:** integer fields go through a lenient int (`400.0` reads as 400), and fields the
  relay does not use are not declared, so one odd value cannot fail a whole endpoint.

## Focus for autofocus: `PUT` / `GET /api/focus` (shading#74, v0.2.40)
autofocus runs on the relay's own box, or on the cambox (#94), up to ~10x/s; the contract (shape,
statuses) is in `docs/CONTRACT.md`.
- `transport/focus.rs` `FocusLane` (routes: `http/focus.rs`). **It must never wait on a lock held
  across camera IO:** not `SetQueue` (an iris press), not `read_cache` (a read cycle), not the `link`
  mutex (held while PROBING). So it has its own copy of the known camera address, set in `link()`
  and cleared in `forget_link()`, both under the link lock. A `try_lock` on `link` would also fail
  during another thread's short clone = a false 503. New session code that swaps the link must
  call `focus.set_camera` too.
- One PUT runs, one waits, a newer one replaces the waiting one (`NewestSlot`, pure). The lane runs
  in its own task: a caller that hangs up never leaves the slot taken.
- A focus timeout (300 ms) never calls `forget_link`; a state read or a shading write with no answer
  (1 s) does, and then focus answers 503 until `link()` finds the camera again.
- `GET /api/focus-assist` (`transport/focus/assist.rs`): peaking per display, polled ~2/s, because the
  cameraman's peaking button switches autofocus. The display list hangs on the lane's known camera
  (`Known.displays`, a `OnceLock` behind an `Arc`), so a newly found camera starts without one and a
  read begun on the old camera cannot fill it. Kept: a list with a name, or "none served" (#94). A failed display goes
  into `unread` (no list: `"*"`), never `false`: with the button's logic a false "off" would start autofocus.
  `focalLength` (v0.2.41, `lens/zoom`, last request) is only a help: any failure is `null`, never an error.
  `offSpeed` (v0.2.42, #77, `system/format offSpeedEnabled`, the HFR button) the same; both go through `read_help`.
- Never put focus into `SetRequest`. The old "a focus write during a take is unsafe" (issue 1238) had
  no technical reason behind it: it was a precaution against moving a live focus by accident.
- The peer check (loopback or `BKSHADING_FOCUS_PEER`) needs `ConnectInfo`: a router served without
  `into_make_service_with_connect_info` answers every focus request 403.
- Tests `relay/tests/it/focus_74.rs` (and `focus_94.rs`): the fake camera's `hold` (`"PUT /lens/focus"`) answers only when
  the test releases it, and one poll of a `put()` future = "it waits in the lane now"; with
  `with_rest_timeout` / `with_focus_limits` no test depends on a runner's speed. The log levels are
  pinned in `relay/tests/focus_log_74.rs` (its own binary with ONE global subscriber, because the
  camera call logs from a blocking thread; paused tokio time for the minute summary).
- UNVERIFIED until the cam5 test on #74: 10 PUT/s + 2 focus-assist/s for 5 min next to the grabber, and the camera's own
  latency while it serves an iris write or a read cycle.

## Why a camera cannot be controlled — relay `offlineReason`, service `control`, panel popup (shading#14, v0.2.6)
PP 15.11.2026: cam4 showed a live preview but no control, and nothing said why. Three layers, each
knowing a part:
- **Relay** (`transport/offline.rs`, pure): `RelayState.offlineReason` (additive, `null` online).
  `CameraSession::link()` returns `Err(OfflineReason)`: no Blackmagic `cdc_ncm` link =
  `no-camera-link`; a link without DHCP address, a transport failure or a 5xx (booting) =
  `camera-not-answering`; any other non-2xx (307 on PP cam7 with Web media manager OFF, 404 on all
  three probes) or a non-JSON 2xx = `rest-off`; a 5xx on the final `/system` probe stays
  `camera-not-answering` (a 6K booting). Several addresses: `lookup_reason()` (rest-off wins). A
  read failing after a link was found = `camera-not-answering`; a read on a held link where NOT ONE
  endpoint answered (`lost_rest_reason`, Web media manager switched off mid-session) drops the link
  and reports `rest-off` — before 0.2.6 such a camera stayed "online" with every value empty. `OfflineReason` has
  `#[serde(other)] Unknown`, so a newer relay value never breaks an older service's parse.
- **Service** (`proto/src/control.rs`, pure): `CameraView.control` = `control_status(state)`:
  no answer = `relay-unreachable`; online = `ok` (even an old relay); offline + version below
  `MIN_REST_RELAY_VERSION` 0.2.0 = `relay-too-old` (pp-cam4 0.1.2); else the relay's reason, or
  `camera-offline` when it gives none (0.2.0-0.2.5).
- **Never add a `ControlStatus` value (shading#39, PR 40 review).** It has no serde fallback, so a
  page still open from the older release drops the WHOLE push and all its cameras freeze (it
  reconnects after a service restart but does not reload). New detail = a new `CameraView` field
  with `#[serde(default)]`. `relayRefused` (v0.2.17): the relay port REFUSED the connection
  (`aggregator::connection_refused`; e.g. cam2 in camera-box TEST mode), panel `info_of` ->
  "V camboxe nebeží relay" / "Na Orange nebeží relay". Seen only with an address to dial: without a
  `fallback_address` that is ~35 s after the last announcement, so the offline texts keep "alebo na
  ňom nebeží relay". Never dial the expired address (DHCP may have reused it). Linux only. A new
  view field the write push sets must also be copied in `merge_fresher`.
- **Panel** (`behave/control_info.rs`, one `<dialog id="control-info">`; the JS panel's
  `CONTROL_INFO` until v0.2.10): the warning `data-role="control-warn"` is an overlay OUTSIDE
  `.panes`, because a disabled card's panes get `pointer-events: none`. The Slovak texts live only in the panel (the wire carries enums). An open
  popup follows the push for its block (`dlg.dataset.cameraId`): refilled, closed when `ok`.
  **Wording (owner 27.11.2026, v0.2.16):** `info_for(status, transport)` names the device at the
  camera, the Orange (`sbc-relay`) or the cambox: "Orange nie je online", "Orange nemá USB-C do
  kamery", "Cambox nie je online", "Kamera nie je pripojená do camboxu" (a reasonless
  `camera-offline` reads as the missing USB-C). NEVER the words "Web media manager" in a panel text
  (nobody understands it, a unit test sweeps every text): `rest-off` = "Kamera nemá povolené
  riadenie", switched on once from a notebook on the camera's USB-C. No live WMM-off test (the owner
  will not run it, once-in-5-years new-camera case).
- Tests: `relay/tests/it/offline_reason_14.rs`, `proto/tests/it/control_14.rs`,
  `service/tests/it/control_14.rs`, the contract pin in `relay/tests/it/contract.rs`, Playwright
  "... Slovak popup per cause" (fixtures) and "the real service turns a relay's offline reason ..."
  (the stub relay's `POST /__state` / `POST /__reset`; always reset in `finally`, the stub is shared).
- **The per-key reason for `notApplied` (shading#17, v0.2.14):** `RelayState.notAppliedReason`
  `{key: NotAppliedReason}` (kebab-case, `#[serde(other)] Unknown`), filled where the relay
  refuses (`DrainLog::refuse` at each site: `lens-end`, `not-controllable`, `iris-not-following`,
  `out-of-range`) and `camera-kept-value` for a key only the read-back comparison found. A failed
  `PUT /api/params` keeps its status + text and adds `x-bkshading-reason` (+
  `x-bkshading-camera-status`), classified in `relay/src/http.rs::set_error_reason` from the
  error CHAIN: write errors are built with `rest::camera_err(e, msg)` (`anyhow::Error::new(e)
  .context(msg)`: `to_string()` stays the old pinned text, `downcast_ref::<RestError>()` still
  finds the cause), "no camera" is the `rest::CameraOffline` type; anything unclassified sends NO
  header (never a guessed reason). The service passes the relay's word through as sent
  (`aggregator::ForwardError`, token-checked), or `relay-unreachable`. Panel: Slovak only in
  `behave/refusal.rs`; the refused value's tooltip + the header note when a refusal flash starts
  (`new_refusal_note`) or a PUT fails with a reason. A 502-with-header path has no E2E (Chromium
  logs 5xx); the lens-end path does (`stepper-lock.spec.js`, the stub's `/__write {reason}`).
  Live check (19.11.2026, PP cam7): the reason comes from the RELAY, so the cambox relay must be
  >= 0.2.14 too (camera-box deploys relays separately from the service; PP ran 0.2.9). At a
  known lens end the panel's button is already disabled ("Objektív je na najotvorenejšej
  clone"), so drive the refusal with one `PUT /api/cameras/camN/params {"apertureStep":-1}` from
  the page: `notAppliedReason {apertureStep: lens-end}` and the f-number tooltip show for ~1.5 s
  (the header note needs a refused press of the panel itself). Never on the PGM camera (tally).

## Bluetooth LE transport — the gimbal handheld only (shading#45, v0.2.20)
Owner exception 14.12.2026 (ROZHODNUTÉ on shading#45): the gimbal drives focus over the camera's
USB-C, so that ONE handheld's Orange Pi relay talks to the camera over Bluetooth LE. Hardware test
+ acceptance are open on #45.
- **Protocol** = the Blackmagic Camera Control Protocol (`BlackmagicCameraControl.pdf`, pp. 96-110,
  UUIDs verified there): header `[dest, len, cmd 0, 0]` + `[category, param, type, op]` + data,
  padded to 32 bits (padding not in `len`), max 64 B. fixed16 = signed 5.11 (x2048). Write the
  Outgoing characteristic (encrypted = needs the bond), read the Incoming one's notifications.
- **Pure half** (`proto/src/ccp.rs` codec + UUIDs, `proto/src/ble_read.rs` model -> `RelayState`
  + `plan_ble_writes`), tested with the doc's byte vectors in `proto/tests/it/ble_ccp_45.rs`.
- **Live facts (supervisor, Pocket 4K + Orange, #45 comment 7700327131):** UUIDs confirmed;
  pairing = BlueZ KeyboardDisplay agent, RequestPasskey, the camera shows 6 digits, then trust; the
  WB write `ff 08 00 00 01 02 02 00 <kelvin i16 LE> <tint i16 LE>` works. Subscribing to Incoming
  Camera Control makes the camera send its WHOLE state, each packet with **op 2** (reserved in the
  PDF; `ccp::Operation::Report`), e.g. shutter `01 0c 03 02 64 00 00 00`. The camera does **NOT
  echo a write** (nothing within 4 s of a WB write). Its radio is weak: links drop at about -85 dBm.
- **Live test of v0.2.20 (comment 7701821769, v0.2.21 fix):** the camera sends its whole state
  ONLY on a NEW connection. A re-subscribe (notify off/on) on a live link sends nothing but the 9.0
  battery packets, writing the device name triggers nothing, and BlueZ keeps the link up after the
  relay exits, so v0.2.20 came up online with all params null and would have answered every SET
  502. The camera does NOT echo the relay's writes but DOES push a change made by another
  controller (REST PUT, its menu) as op 2. Dump contents: 1.2 WB, 1.14 ISO, 1.7, 1.8, 1.15 Display
  LUT `[index, enabled]` (index 1 = custom; BLE cannot name the custom LUT), 12.x metadata, 9.x
  battery.
- **Session** `relay/src/transport/ble.rs` (`BleSession`, `BleSink`, trait `BleLink`): the state is
  whatever the camera reported (assign or op 2; an offset is never a value), or what the relay
  wrote, so a read never touches the radio. A link is online only after a shading value was reported.
  - **A fresh dump = a reconnect** (`BleLink::request_state`; BlueZ: `Device::disconnect`, then
    connect + subscribe at once, no backoff, no RSSI scan, and no `BleSink::disconnected`: the panel
    keeps the last values while it runs). `BleSession::maintain` (a 250 ms thread in `main.rs`)
    decides when (`dump_due`): `BLE_DUMP_AFTER_WRITE_MS` (10 s since v0.2.36, was 2 s) after the
    last write of a burst, ONLY while a write since the last request has no report at all
    (`Pending.early` counts as a report), at most once per `min_reconnect_gap` (10 s),
    `BLE_DUMP_PERIOD_MS` (45 s) otherwise, `no_state_retry` (10 s) after a link up that brought no
    shading value; never while a reconnect, a dump or a write is in progress, and NO reconnect of any
    kind (periodic included) within `after_write` of the last write (shading#45 line e2, live cam4
    v0.2.35: the confirm-reconnect ~2 s after each press took ~7.5 s and the next press waited for
    it, `waited_ms=5513`, although the camera had reported the aperture over the open link within
    46-225 ms); the gap counts from the last reconnect OR link up. A reconnect not back in
    `refresh_stale` (60 s, above BlueZ's summed disconnect + connect + services bounds; a failed
    connect reports the link lost at once anyway) = offline. A SET on a link with no shading value
    yet answers 502 `camera-offline` (nothing to plan on).
  - **Online = a shading value reported** (`ble_has_shading_state`: aperture, ISO, shutter or WB),
    never a non-empty model: the camera sends its 9.x battery packets even on a link with no dump.
  - **A SET writes and answers at once:** each written value goes into the model
    (`BleWrite::assumed`: assigns only; an aperture step and auto WB have no known result until the
    dump) and is `pending` ("written, unconfirmed"). The answer's `notApplied` names only keys the
    plan could not write (a tint with no known Kelvin). The next report of that parameter resolves
    it in the log: confirmed / "the camera reports another value than the relay's Bluetooth write
    (not applied, or another controller changed it since)" (WARN) /
    aperture put on the lens's step; never reported in `pending_max` (90 s) = WARN. A value the
    camera did not take surfaces as an `outsideChanges` entry from the WRITTEN value (the drift
    baseline is rebased on the written values; the wire meaning "a read differs from the relay's
    last write"). Aperture writes and auto WB are `Unsettled` (the lens snaps, WB settles), AND
    while such a write is pending `LinkState::drift_view` leaves that value out of every compare
    and rebase (the service reads every ~2 s: the stale or assumed value would otherwise become the
    baseline the dump then "changes"); so they never read as outside changes, and a kept aperture
    shows only as the panel value. A step at the
    lens end is no longer reported `lens-end` at once (unknown before the dump).
  - **A SET waits (bounded `BLE_WRITE_WAIT_MS` 8 s) only while a reconnect is in progress** (the
    link is down then). It never waits for a state dump to go quiet (shading#45 line e, v0.2.35:
    live cam4 every press waited the whole 8 s, `waited_ms=8000`, because the camera keeps sending
    packets after its dump and 150 ms of quiet never came). Instead, while a dump watch is open, the
    dump's FIRST report of a parameter the relay wrote AFTER that dump started is dropped
    (`LinkState::stale_dump_report`, `DumpWatch.seen`): it is the pre-write value (no echo); a later
    report of it in the same watch is another controller's push and is applied (review finding:
    dropping every report lost such pushes while a chattering watch stayed open). A dump watch also ends
    `BLE_DUMP_MAX_MS` (2 s) after its link up, quiet or not (`BleTiming.dump_max`; review round 2:
    no reconnect may start while a watch is open, so an endless one blocked every confirming and
    periodic dump). A SET on a NEW link (it came up with no values, `DumpWatch.fresh`) waits for that
    dump (bounded) so it never plans on half of it; any other dump is never waited for. A new link with no
    shading value yet waits for its first dump (bounded) instead of a 502. The
    link down = 502 `camera-offline` "nothing written"; a link gone after part of the writes =
    `LostAfterWrite` (502 `camera-offline`, never "nothing written"); a refused GATT write = 502
    `camera-not-answering`. `BleLinkError::NoState` is gone (nothing waits for state).
  - Logs: the reconnect reason, `reconnect_ms` at link up, "camera state dump received" (reason,
    packets, params, ms) or "no state dump", each pending write's resolution.
  - UNVERIFIED on the camera (supervisor's retest): how long a reconnect takes (the write wait and
    the panel's stale window depend on it), and that a dump on every reconnect is complete.
  - Drift: plain reads are compared, a read during the relay's own write is not (`in_flight`).
- **Mapping choices** (Anchors-confirmed comment 7699658079 on #45): aperture +/- = offset +-1 on
  0.4 (ordinal; if the hardware test shows the camera ignores it, fall back to a probe walk on 0.2),
  absolute aperture = 0.2 (AV) of the grid choice, ISO 1.14, shutter 1.12 or 1.11 by whichever the
  camera last reported, WB 1.2 `[kelvin, tint]` (tint alone repeats the camera's kelvin), auto WB
  1.3. fps (1.9) read-only: no choices, a SET is 422. Focus 0.0 read-only. ND 1.16 logged, not on
  the wire. `irisRangePos` from 0.3 stays unused (0.3's meaning unverified). Colours (group 8, shading#83, v1.6.0): `ble/color.rs`; whether a Pocket reports group 8 is UNVERIFIED, a part it never reported is not offered. BlueZ refuses a write while another one runs, so every packet goes through `ble/radio.rs`. A colour write asks for no confirm-reconnect.
- **The lens's ends over BLE are LEARNED (shading#45 line e, v0.2.35; live cam4 18.12.2026: three
  "-" at f/4.0 wide open changed nothing and the panel never showed "min").** The session keeps a
  `LensMemory` (the REST relay's `transport/lens_memory.rs`, keyed by the 0.7 zoom mm, else one key)
  in `LinkState`. An aperture step's `Pending.step` holds its direction + the f-number before it (the
  first of same-way steps before a report; mixed directions = unknown); when the camera's report
  shows the SAME f-number (centi-stop) it is an `end_candidate`, and a SECOND such step the same way
  at the same stop learns the end (`note_end`): one dead step alone may be a write the camera ignored
  (review finding, v0.2.35: it locked the button for the whole link); any other stop clears it. Every reported f-number is a `note_stop` (a stop
  past an end drops it: zoom, the body's dial). `state_of` sets `irisRangePos` 0 / 1 on a learned end
  (the panel already gates on it); a step toward a learned end writes no packet and answers
  `notApplied: apertureStep` + `lens-end`. Cleared with the link (`forget_camera`). The first press
  at the end still goes out.
  **The camera reports an aperture write over the open link (live cam4 18.12.2026, 46-225 ms), and
  the FIRST report can still carry the stop from before the move** (a + at f/4.0 read "did not move"
  at age_ms=46, the iris landed on 4.4; two such + presses at the wide end would have learned a
  false CLOSED end). Since v0.2.36 (line e2) a report of the START stop counts as "did not move"
  only from a dump that began after the write or after `BLE_IRIS_SETTLE_MS` (1 s); earlier it
  marks the step `Pending.early` and waits: another stop = moved, none by the settle = `maintain`
  judges it unmoved. So an end is learned ~1 s after the press, with no reconnect, and a step the
  camera reported never asks for a confirm-reconnect. The same early rule holds for an ABSOLUTE
  aperture write (the slider; `Pending.from` = the stop the camera last reported before the first
  pending aperture write): resolved by the stale report, the write's pending state ended and the
  landing read as an outside change (review of e2). `pending_max` counts only for a write a
  reconnect request already covered (a long burst would otherwise expire an unreported WB/ISO write
  with no dump ever asked). The rules live in `transport/ble/judge.rs` (`resolve_pending`,
  `settle_early_aperture`, `expire_pending`, `dump_due`; split for ble.rs's size budget). Residual:
  an unreported write still gets its ~7.5 s confirm-reconnect 10 s after the last press, and the
  periodic one comes once the writes are quiet; a press inside either waits and logs
  `a SET waited for the Bluetooth reconnect` with `reconnect_reason`. The fake's `FakeCam::report_fnumber` is that
  open-link report. UNVERIFIED live: whether ISO/shutter/WB writes are reported too (if so they skip
  the reconnect; the log `Bluetooth write confirmed by the camera age_ms=` tells). Tests: `relay/tests/it/ble_iris_end_45.rs` (the fake camera is the shared
  `relay/tests/it/ble_cam_fake/`; its `chatter` keeps packets coming after the dump, as live).
- **BlueZ link** `relay/src/transport/ble/bluez.rs` (feature `ble`, default on): `bluer` 0.17 +
  `dbus` with `vendored` (libdbus from source; the aarch64 cross-build needs only
  `CC_aarch64_unknown_linux_gnu`/`AR_…`, CI checks the binary has no `libdbus` NEEDED). Reconnect
  with backoff 3 s doubling to 30 s, reset only after a link that stayed up `STABLE_LINK` (30 s): a
  link flapping at the range edge keeps backing off. One WARN per new reason with the attempt count
  and the RSSI from a bounded 2 s scan after the failure (BlueZ knows a device's RSSI only from a
  scan; "unknown (camera not heard ...)" otherwise). `connect_once` DISCONNECTS a link BlueZ still
  holds from before (a relay restart) before connecting, so every link up is a new connection with
  a dump; a disconnect is bounded (5 s). A dump request left over from the previous link is drained
  at link up. The BLE deps are
  `[target.'cfg(target_os = "linux")'.dependencies]` and the code `cfg(all(feature = "ble",
  target_os = "linux"))`: the Windows CI job `cargo check`s the relay with default features and
  libdbus-sys refuses Windows ("Unsupported platform", PR #49 first run). `write_control` blocks on the runtime handle, so it must
  be called from `spawn_blocking` (the HTTP handlers already are). `ble-pair` registers a BlueZ
  agent whose passkey comes from stdin or `--pin-file`, then trusts the camera.
- **Bond on a read-only root (live 14.12.2026, v0.2.23).** BlueZ writes the long term key ONLY
  at the moment of pairing (`store_longtermkey`); later events (trust, connect) never rewrite it,
  although bluetoothd keeps it in memory. Paired on the Orange's ro root, the bond lived only
  until the next reboot (`/var/lib/bluetooth/<adapter>/` held just `settings`; journal
  `store_services() Unable set contents`). Pair inside a rw window: stop the relay,
  `mount -o remount,rw /`, `bluetoothctl remove <cam>`, `ble-pair`, `remount,ro`, start. After
  that the runtime writes fail harmlessly and the key stays. `ble-pair` refuses an unwritable
  `/var/lib/bluetooth/<adapter>` BEFORE asking the PIN and fails after pairing unless the device
  `info` has a `[LongTermKey]` `Key=` (`bond_stored`). Never restart bluetoothd on a box whose
  bond is only in memory: the bond is gone. Pairing needs the Orange within ~30 cm of the camera.
  **The rw window must reach bluetoothd's own view of the root (shading#45, v0.2.34).** Debian's
  unit (`ProtectSystem=strict` + `StateDirectory=bluetooth`) bind-mounts `/var/lib/bluetooth` into
  bluetoothd's private mount namespace at START with the root's ro flag; every boot starts it on the
  ro root, so the relay's host `remount,rw /` never reached that mount and the pairing ended
  `BondNotStored` (`store_services() ... Failed to create file`), also with the first drop-in
  `ProtectSystem=full` (namespace kept; inside it `findmnt /var/lib/bluetooth` = `ro,nosuid`). The SBC
  install's drop-in now resets every mount-namespace key of bluez's unit (`ProtectSystem`,
  `ProtectHome`, `PrivateTmp`, `ProtectKernelTunables`, `ProtectControlGroups` = `no`; no namespace, active
  from the next boot, never a restart from `--install`), and `--check` row (8) compares bluetoothd's
  `/proc/<pid>/ns/mnt` with PID 1's (`bkshading-sbc.md`). After `--install` a board pairs only after
  its reboot. A bluetoothd restart inside a rw window also works (live 16.12.2026) but is not the
  design: never on a box whose bond is only in memory.
- **Web pairing + the USB-C/Bluetooth switch from the panel (v0.2.24, owner ROZHODNUTÉ
  14.12.2026: "vo webke zadáme heslo a bežíme").** No terminal ritual any more:
  - **Relay** `relay/src/admin.rs` (`BleAdmin`) + `relay/src/admin/rootfs.rs` (the seam):
    `POST /api/ble/pair` (202, a thread runs the job), `POST /api/ble/pin` (the operator's 6 digits
    through `PinGate`, a Condvar with the `pin_timeout` 120 s), `PUT /api/transport`. Every answer
    is `BleActionAnswer {ok, refusal?, cameras, restarting}`; the progress is `RelayState.bluetooth`
    (`RelayBluetooth`, additive, `null` from an older relay; `pairing.phase` kebab-case, every
    enum `#[serde(other)]`). A pairing pauses the BLE link (`LinkPause`, a `watch` the BlueZ
    loop selects on; only when the relay runs `ble`), removes the old bond (`remove_device`),
    pairs and checks `bond_stored`, all inside `with_rw_root` (`RootFs`: `findmnt -no OPTIONS /`
    read back, `mount -o remount,rw|ro /`, ro retried 5x; a root left rw = ERROR log +
    `root-left-rw`). An already-rw root is not remounted (and so not closed). A panic inside the
    window closes it first (`catch_unwind`, then `resume_unwind`); `PairGuard` resumes the link,
    frees `busy` and marks the pairing `failed/other` if the job's thread unwinds.
  - **A cambox serves NO admin routes** (`admin::admin_allowed`: `/usr/local/bin/camera-box`
    present = off; its API is unauthenticated on the rig LAN, and its root/relay.env belong to
    camera-box). The pure halves of the BlueZ glue are `admin::pair_outcome` (a withheld PIN =
    `pin-timeout`, never `rejected`) and `admin::cameras_in_range` (only devices with an RSSI,
    i.e. heard during the running discovery, or `connected`: BlueZ keeps a link after the relay
    exits and a connected camera stops advertising; connected first, then strongest). The pairing glue lives in
    `transport/ble/bluez/pair.rs`; a pause also interrupts a connect in progress.
  - **The switch** writes `BKSHADING_TRANSPORT` + `BKSHADING_BLE_ADDRESS` into
    `/etc/bkshading/relay.env` in the same rw window (`env_with_transport`: first matching line
    replaced, duplicates dropped, every other byte kept; temp + rename keeping the mode), then the
    relay **exits 75 ~700 ms after its answer** so `Restart=on-failure` restarts it and systemd
    re-reads the env file (one source of truth). Rejected: re-exec (runs from an in-memory env
    and keeps a replaced binary's deleted inode). A clean exit would NOT restart. No address in
    the request = a 6 s scan: one camera = take it, none = 200 `no-camera-found`, several = 200
    `several-cameras` + the list (200 on purpose: Chromium logs every 4xx as a console error).
    The switch stays `busy` after a restarting answer: nothing may start in the ~700 ms before
    the exit.
  - **Service** `Aggregator::forward_ble` forwards only for an `sbc-relay` camera (else 409
    `not-handheld`, nothing sent), with its own `BLE_ACTION_TIMEOUT` 30 s (a scan + the rw window
    outrun the 10 s write client), 502 `relay-unreachable` / `other` otherwise. The panel's answer
    (`http::ble_answer`) is ALWAYS 200 + the typed answer, the relay's status in
    `x-bkshading-relay-status`: a busy relay or a late PIN is an outcome, not a console error.
  - **Panel** `behave/bluetooth.rs` (rules + every Slovak text, unit-tested; a sweep keeps
    "Web media manager" out), `components/bluetooth.rs` (ONE `<dialog id="ble">`), the block's
    `data-role="ble-open"` button at the end of `.reg` (outside `.panes`: an unpaired Orange is
    offline and its panes get `pointer-events: none`). An Orange on Bluetooth with
    `no-camera-link`/`camera-offline` says "Orange nemá Bluetooth spojenie s kamerou", never the
    USB-C text (`control_info.rs`). While the relay restarts after a switch the service has no
    state for it: the dialog keeps the last controls it saw (`dialog_state`), says
    "Orange sa reštartuje alebo neodpovedá, čakám…" and disables every action.
  - **Tests:** `relay/tests/it/ble_admin_45.rs` (fake root, radio, link; relay.env in a temp dir;
    the real HTTP routes), `service/tests/it/bluetooth_45.rs`, `proto/tests/it/bluetooth_45.rs`, E2E
    `bluetooth.spec.js` on its OWN stub (`stub_relay.py --bluetooth`, :8778) + service (:8779,
    `e2e-ble-config.toml`). The stub answers `/api/state` 503 for 3 s after a restarting switch
    (so a post-switch wait needs 10 s: 3 s away + a 2 s poll) and `POST /__ble {"pinLate": true}`
    answers the next PIN 409 `not-waiting-for-pin`. The 503 window lasts 3 s AND until one poll
    saw it (`_ble_down_unseen`), so the away text is always observed. Ports 8780-8799 and 8810-8819 are taken on dev1 by other listeners:
    pick a free port with `ss -ltn` before adding an E2E instance. The service types an absent
    field as `null`, so the stub sees `{"address": null}` for a pair without an address.
  - UNVERIFIED in code: the live pairing on the Orange (main session, cam3-shading).
- **The connection redesign (v0.2.25, owner-approved mockup `docs/mockups/ble-connection-v1.html`,
  ROZHODNUTÉ 15.12.2026 on #45).** The block's `.reg` button is gone; the block has its own
  fixed-height connection row `button.link` (`data-role="ble-open"`, `behave::bluetooth::link_line`:
  way, `.dot` pripojená/odpojená, camera name or "kábel z Orange Pi do kamery") outside `.panes`.
  The dialog "Spojenie kamery camN": a USB-C kábel | Bluetooth radiogroup; Bluetooth scans at once
  (`POST /api/ble/scan`, "Hľadám…" + a dashed row) and lists the cameras in range (signal bars from
  RSSI, badge používa sa / spárovaná / nespárovaná, in-use first). A paired row opens "Pripojiť" (=
  the transport switch with that address); an unpaired row STARTS the pairing on tap
  (`POST /api/ble/pair {address, connect: true}`) and shows the 6 code boxes (an invisible input
  laid over them). The relay pairs AND switches in ONE rw window (`admin/pairjob.rs`,
  `Paired::{Only,Switched,SwitchFailed}`; the same camera already in use = no restart). A wrong
  code turns the row red and the panel starts the pairing again ONCE per typed code (the camera
  shows a fresh code). Zrušiť / closing the dialog sends `POST /api/ble/cancel`, also right after
  the tap before the relay's state arrived: in `starting`/`waiting-for-pin` the pairing ends
  `failed/canceled` and the rw window closes at once (bluer's dropped `Device::pair` future sends
  BlueZ `CancelPairing`); in `checking` the bond may still be stored, but the job does NOT switch
  (`paired` + error `canceled`, no restart).
  - **`rejected` is a wrong code only after this dialog sent one** (`wrong_code(p, pin_sent)`): the
    relay also reports `rejected` when the camera's menu closed before any code, and an old record
    is nobody's code. Without that guard the panel re-paired in an unattended loop, a rw window
    every few seconds (review finding, 15.12.2026).
  - **"Spárovať a pripojiť" waits for the relay's state** (`pair_send`, `Ui.pair_requested`): the
    state reaches the panel only with the next ~2 s push, and a second pairing in between answers
    `busy`. The request is answered by a record that runs or whose `ageMs` is younger than the
    request (`pairing_is_ours`): a pairing that failed between two pushes is never seen running.
  - `paired` with an error never promises the restart (`not-switched` = relay.env not written,
    `canceled`, `root-left-rw`). A failed scan is `scan-failed` (500), not `not-supported`. Every
    action frees `busy` through `BusyGuard` (a panic included); only a restarting switch keeps it.
  - **Zrušiť while the pair request is in flight waits for its answer** (`behave::bluetooth::PairRequests`,
    one debt per request, sent by `net::ble_action` to the camera the request went to, so a closed
    dialog or another camera never loses it):
    two parallel requests through the service can reach the relay cancel-first, and the pairing
    then runs (rw window open) until its 120 s PIN timeout. A PIN after a cancel is refused 409.
  - **One code per wait (v0.2.34, live cam4-shading 16.12.2026: two PIN posts 1.7 s apart, both
    202, the camera refused).** There was no auto-send and no Enter handler: the relay answers the
    PIN at once while the panel's cached state reads `waiting-for-pin` until the next push (~2 s),
    so the button was live again. `pair_send_once` + `Ui.code_out` hold the button from the send
    until the relay REFUSES the code (`code_still_out`: a refusal or no answer frees it), the
    pairing restarts (`pair()`) or the row closes. The relay's `BleAdmin::pin` refuses 409
    `not-waiting-for-pin` (+ a named WARN) a PIN while one is queued for the wait, and one after the
    wait took its PIN (the phase is `checking`); the queued PIN is never replaced. Tests:
    `relay/src/admin/pin_tests.rs`, `behave/bluetooth_tests.rs`, E2E "the code goes to the Orange
    once…" (the stub records every PIN post) and "a code the Orange refused can be sent again".
    `pin_sent` counts only a PIN the relay took. A request with no answer cancels only if no newer
    one was taken (the relay's cancel ends whatever runs). Known: tapping the SAME unpaired row
    again while its first request is on its way cancels the first and the second answers `busy`;
    a third tap pairs.
  - **A `paired` record older than the tap is not this tap's outcome** (`paired_now`, main CI run
    49530575682): the relay keeps its last record and the service's cached state can carry the
    previous one for a poll (2 s). The row closes only on a `paired` younger than the request
    (`pairing_is_ours`); before, an old one cleared `pairing_for` and Zrušiť sent no cancel. While
    the dialog pairs a row, the row reads an older record as none (`own_pairing`): no old
    "Spárované" text, and "Spárovať a pripojiť" can restart after a refused request. The
    stub ages its records like the relay (`_ble_phase_at`); `/__state` with a `bluetooth.pairing`
    keeps the injected `ageMs` (E2E "a pairing record from before the tap…").
  - **Stub gotcha:** `stub_relay.py`'s pairing timers carry the `/__reset` generation
    (`_ble_gen`). A timer of the previous test firing after the reset wrote a pairing with
    `address: null`, the service could not parse the state and the next test saw the relay
    "unreachable" (only when run after another test, never alone).
  - **Camera names** (owner addition 15.12.2026): the BLE MAC stays the key; the name lives on the
    relay in `/etc/bkshading/ble-names.json` (`admin/names.rs`, written in the rw/ro window,
    survives reboots), `PUT /api/ble/name`. `proto::bluetooth::display_name` = custom, else the
    advertised name, else the MAC; the advertised name stays as the row's second line. The relay
    learns the configured camera's advertised name at start (thread "ble-name") and at each scan.
  - Tests: `relay/tests/it/ble_connection_45.rs` (shared fakes in `relay/tests/it/ble_fakes/`),
    `service/tests/it/bluetooth_45.rs` (scan/name/cancel through both real routers), panel
    `behave/bluetooth_tests.rs`, E2E `bluetooth.spec.js` (9 tests; `POST /__ble` knobs `pairDelayMs`, `rejectNoPin`, `pinLate`; the stub scan takes 0.6 s, a
    pair with `connect` restarts the stub into Bluetooth after the right PIN `123456`).
- **Write op (v0.2.22):** the camera drops a GATT write WITHOUT response (bluer's default
  `WriteOp::Command`); `write_control` sends `WriteOp::Request` (`control_write_request`).
- **Tests** `relay/tests/it/ble_transport_45.rs`: a fake camera behind `BleLink` (the only replaced
  part) that behaves like the live one: `request_state` = a reconnect (link up after a delay, then
  the dump, generated at link up), a kept link with no dump, no echo, an auto WB that settles, a
  write that fails halfway, a link gone mid-SET, a reconnect that never returns or brings no dump;
  the test clock is `pump` / `pump_until` (calls `maintain`; waits on the fake's finished-dump
  count, never a fixed sleep for a dump, so a loaded runner does not flake). `relay/tests/it/ble_live_camera_45.rs` pins the live
  facts of comment 7701821769 (no dump without a new connection, no echo, pushed outside changes).
  The `write_gen` read race (a read whose snapshot predates a whole write) is not reached by any
  deterministic test. A link is online only after a
  shading value was reported (`ble_has_shading_state`). CI also runs the relay `--no-default-features` (REST
  only) clippy + tests.

## Values changed outside shading + the expected-shutter alert (shading#46, shading#47, v0.2.19)
12.12.2026 SNV cam6: iris f/4.0 -> f/3.7 and ISO 1250 -> 1000 with ZERO relay PUTs (a camera-side
writer, unknown). Nothing logged it; the panel just "jumped". The rig has NO ATEM and the
Bluetooth app was not connected (owner 16.12.2026) - never offer those as causes again.
- **Relay** `transport/drift.rs` (pure `DriftTracker`, a leaf `Mutex` in `CameraSession`): a PLAIN
  read is compared with the baseline (`observe`), a write's `read_back` only re-bases (`rebase`),
  a `read_state` read while `SetQueue::in_flight()` is NOT compared (the relay's own half-done
  write), the drain's write-error path `forget()`s the baseline BEFORE `disarm_and_abort` opens the
  gate, and a read-back drops the baseline of a value it may have read unsettled (`Unsettled`):
  aperture after ANY `apertureStep` (a walk can end on an unagreed read) or an absolute iris write
  without the iris wait (`settle && aperture_readback_delay_ms > 0` -- a 0 ms delay never waits),
  kelvin+tint after auto WB (the body settles after the PUT answer), shutter after an fps write
  (shutter-angle mode). The f-number compare uses `iris_moved` (0.05), never exact. `write_basis`'s refresh read
  IS compared (it runs before the drain's first write). A key the read does not report keeps its
  baseline (a change during an outage is reported when it is back). WARN line
  `camera value changed outside shading key=… from=… to=…`; `RelayState.outsideChanges` (last 10,
  `{key, from, to, atMs, ageMs}`; `ageMs` is the relay's MONOTONIC age at the read, because the
  Orange SBC has no RTC and its wall clock can be days off before NTP -- the panel shows the age
  `pred 3 min`, the `atMs` clock only for a change without `ageMs`). Watched: aperture (f-number at 2 decimals), iso,
  shutter, kelvin, tint. ND and gain are NOT read by the relay at all.
- **Service** `expected_shutter` per `[[camera]]` or top-level (venue default;
  must be > 0). `CameraView.expectedShutter` + `shutterMismatch` (pure
  `wire::shutter_mismatch`, both values known), copied in `merge_fresher` (derived from the relay
  state). `monitor::shutter_alert_transitions` = one WARN in, one INFO out. No built-in value: the
  owner decides it per venue (#47) -- owner 16.12.2026: `expected_shutter = 100` at both venues.
  LESSON (12.12.2026 event): the alert shipped in v0.2.19 but neither strih config armed it, so
  the wrong shutter still went on air unseen. An opt-in safety check needs a visible "off" state:
  since v0.2.30 `ServiceConfig::shutter_check_problems` puts every unchecked camera on
  `/api/status` (health `warn`) and logs a WARN at start. Arm a new venue's config in the same
  deploy.
  Since v0.2.51 (shading#98) the panel's stored choice (`service/src/settings.rs`) wins over the venue-wide
  key, so editing the TOML of a venue that once chose in the panel changes nothing: `GET /api/settings`
  names the `source`. `camera_view` alone knows only the camera's own key; `Aggregator::judge` adds the
  venue's before every publish.
- **Panel** `behave/alerts.rs` + one ALWAYS-present `.alerts` line above `.foot` (no layout shift):
  red `Uzávierka 1/60 — má byť 1/100`, amber `Zmenené mimo shadingu pred 3 min: ISO 1250 → 1000`
  (every kept change in the tooltip). The line adds 26 units to every card (the approved v4d
  card is that much taller; it moves nothing between pushes). E2E `alerts.spec.js`; the
  stub relay's `/__state` replaces `params` WHOLE (spread the current params when changing one).
  `e2e-config.toml` sets `expected_shutter = 50` = the stub's shutter.
- **The display-LUT alert (shading#47 LUT half, v0.2.31; the shutter half above).** No REST
  endpoint names WHICH LUT is loaded: only `monitoring/{display}/displayLUT {enabled}` per name of
  `monitoring/display`. **A preset (`presets/active`, a `.cset`) is NOT a LUT: never read, shown or
  described as one** (owner 13.12. and again, angry, 16.12.2026; v0.2.31 shipped it in the LUT state
  and the SYS line, v0.2.32 removed it). So the check is "LUT on/off per display", `expected_display_lut = { HDMI = true }`.
  - Relay `transport/lut.rs` (`LutReader`): the display list once per link (a not-served list cached
    empty, other failures retried), the per-display GETs on every PLAIN read
    (`read_state` only). `read_back` and `write_basis` call `carry_lut` instead (the reader's
    `last` state of THIS link; `forget` clears it and bumps a generation, so a read that started on
    the old link stores nothing), so the write path sends no LUT GET. The LUT read runs while
    `read_state` holds the read cache a write waits on: a `RestError::Transport` ends it at once
    (one 1 s timeout, never one per display). A failed display is `unread`, never
    missing. `read_lut`/`carry_lut` live in `transport/lut.rs` (an `impl CameraSession` in the
    child module): `transport.rs` is over budget. `RelayState.lut` (additive). BLE:
    `ble_read::ble_lut` from 1.15 `[selected, enabled]`, display `ble`, on only when both are
    non-zero.
  - Service: the camera's own table wins WHOLE (`{}` opts out), names compare without case,
    `lut_mismatch` needs the display read. A camera with NO table at all IS a `/api/status`
    problem + start WARN, like the shutter (`lut_check_problems`, review of v0.2.31: the 12.12.
    lesson); a deliberate `{}` is off by choice (INFO, no problem). The example config carries it
    commented out (the venue's LUT state is the owner's to state), so a strih reads `warn` until armed.
    `merge_fresher` copies `lut_mismatch`. `monitor::lut_alert_transitions` (state
    `LutAlerts`) = one WARN / one INFO; the INFO says "as expected again" only on
    `lut::lut_matches` (every expected display read right), else "no longer known". An expected
    display the camera does not report at all (`lut::missing_displays`: neither read nor unread)
    gets its own WARN, so a misspelt name never leaves a silently dead check.
  - Panel: a second red span `data-role="lut-alert"` in the same `.alerts` line, and the read-only
    `data-role="lut-info"` line in the SYS pane under Auto WB (fixed line box: the pane switch moves
    nothing).
    Since v0.2.35 (owner 18.12.2026: "operator potrebuje vidiet nazov lut ktora je zapnuta") the
    line is ALWAYS a text: Bluetooth `LUT: Film to Video, zapnutá` (`proto::lut::BleLutKind`, the
    camera menu's names for 2/3, `vlastná` for Custom, `žiadna` for None, an unknown number `č. N`),
    REST `LUT: HDMI zapnutá` (REST sends no LUT name), no state `LUT: nevie zistiť`. Never a custom
    LUT file name: neither path sends one (ROZHODNUTÉ on #47, closed). Tests `proto/tests/it/lut_47.rs`, `relay/tests/it/lut_47.rs` (the fake camera's
    `displays`/`display_lut`/`preset` (served to prove the relay never asks for it), and `down` = every request 503, a camera gone mid-session on
    the SAME session; a display name is percent-encoded), the BLE case in
    `relay/tests/it/ble_live_camera_45.rs`, `service/tests/it/lut_alert_47.rs`, two `alerts.spec.js` tests
    (the stub STATE carries `lut` HDMI on, `e2e-config.toml` expects it).
- An f-number that moves with `focalMm` (same read or the next one) is the zoom, not a hand: re-based
  quietly (shading#97, v0.2.50).
- Tests: `relay/tests/it/outside_change_46.rs` (fake camera; a 1 ms read floor makes every
  `read_state` real; the fake applies a PUT only AFTER its `put_delay`, so an in-flight read needs
  TWO PUTs -- iso fast, kelvin delayed -- and an unsettled read-back needs `iris_latency`; each
  guard mutation-checked), the unit tests in `drift.rs`, `service/tests/it/shutter_alert_47.rs`.

## The panel: Leptos CSR at /, ARRANGE, the venue layout (shading#16 v0.2.7, switch + theme shading#24 v0.2.10)
Owner decision A (15.11.2026): the panel is rebuilt on fohmixer-ui's stack (Leptos 0.7.8 CSR, Trunk,
the house app stack airuleset#1333); mockup `docs/mockups/arrange-v1.html` approved as is.
- **Since v0.2.10 the Leptos panel is the ONLY panel, at `/`** (owner 18.11.2026: "zbytočne mať
  dva"). `service/web/` is gone entirely (the dist carries manifest, `sw.js`, `icons/`); Trunk
  `public_url = "/"`; the router serves `/` + `/*path` from `PanelAssets` (a path without a dot =
  the page; an unknown `api/...` stays 404), and `/next`, `/next/`, `/next/*` answer **308 to `/`**
  (old bookmarks and apps installed from /next/). The release tarball's `bkshading-service/web/`
  is now a COPY of the panel dist (`release.py WEB_DIR` = `bkshading/panel/dist`; the `release`
  job downloads `panel-dist`), so `docs/CONTRACT.md` ("web/ is a copy, not needed at runtime")
  stayed unchanged. Manifest and `sw.js` use RELATIVE paths.
- **Theme v4b + version D (shading#24, design CLOSED with the PP operators in Discord 'Grading NEW',
  normative mockup `docs/mockups/theme-v4d.html`; its predecessor theme-v4b.html was deleted):**
  - Tokens on `:root` (dark, the default) and `:root[data-mode="light"]` (muted grey-blue, no pure
    white). Values 26/500/letter-spacing 1px/`--val`; the 1.5 px black outline is `--outline`
    (`none` in light) on `.mid .val` and the +/- glyphs. System font (the Barlow/JetBrains files
    are deleted).
  - `behave/look.rs` = `CardLayout {Grid,Five,Row}` + `ThemeMode`; `store/look_io.rs` reads/writes
    `localStorage` `shading.layout` / `shading.mode` (every access fallible: blocked storage =
    defaults + a log line) and puts `data-layout`/`data-mode` on `<html>`.
  - **Card sizing lives in ONE section of `style.css`** ("Card sizing (version D)"): `--card-min`
    250 ("5" keeps 5 whole cards down to 1366 px), `--card-max` 460 (8 fit a 4K screen), `--gap` 14; grid = `repeat(4, clamp(min, (100vw-32-3gap)/4, max))` (2
    under 1340 px), five = `clamp(min, (100vw-16-5gap)/5 + 0.1px, max)` (the 6th starts just past
    the edge), row = `clamp(min, (100vw-32-4gap)/4.3333, max)`; no scroll snap. In-card sizes are
    `calc(var(--s) * N)` with `.cam > * { --s: calc(100cqw / 367) }` (N = the v4b px at a 367 px
    card) — set on the CHILDREN, since cqw on `.cam` itself measures the page. 1-2 px borders, the
    outline and the slider internals stay fixed; so does the card's own 14 px corner.
  - Card: `.head` (number, name, state on one centre), `.reg` ALWAYS present (one line, ellipsis,
    `user-select: text`; `registration_short` = `relay · addr · ↻ 2s · ▲ 1h08m`, stale `↻ 10m ⚠`,
    long sentence in the tooltip), `.rows` (relative) with the #14 warning as an ABSOLUTE overlay
    button, the EXP/SYS tablist (`Row::pane()`; both panes `grid-area: 1/1`, toggled by
    `visibility`), `.foot` = the fps-vs-grab line at a fixed height. Every line is always present,
    so pushes, warnings, tally and pane switches move nothing.
  - Row: `.endbox` (relative) > `button.step` + `span.endlab` (sibling overlay `min`/`max`,
    `data-role="dec-end"`/`"inc-end"`) shown when `Gate.end` (off at a RANGE END, never for an
    unknown value / missing steps). The value (`role="button"`) toggles `.row.open` and the hidden
    slider (`<role>-slider`); `behave/slider.rs` = the old JS panel's slider writes on RELEASE only:
    clona index over `fNumberChoices` -> `apertureNorm = idx/(n-1)` (refused toward a reached
    `irisRangePos` end), ISO/uzávierka/FPS index -> absolute choice, biely bod 50 K grain / tint ->
    absolute; held as a Value hold under the row's key; a release on the shown value writes nothing.
  - Phone (< 700 px, version D): the bar is title + connection + `☰` (`data-role="menu-key"`,
    `aria-controls="top-menu"`); `.menu` holds the hidden chip, `↺`, both pills and `⇄` (labelled
    "⇄ ARRANGE" by `::after`) as an absolute overlay under the sticky bar; above 700 px `.menu` is
    `display: contents`, so the desktop bar is unchanged. WebKit: run `theme.spec.js` with
    `@playwright/test@1.58.2` in a scratch dir (its webkit-2248 is in `/opt/ms-playwright`; the
    repo's 1.49.1 wants webkit-2104) and `PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright`; WebKit
    reports `user-select` only as `webkitUserSelect`.
  - **Tally (shading#25, v0.2.11):** `CameraView.tally` `"pgm"|"pvw"|null` ->
    `behave::block::tally_badge` -> `.cam.pgm` (red border + tint + PGM badge) / `.cam.pvw` (green
    border + PVW badge), `data-tally`, badge `data-role="tally"` in `.head` after the name; the 2 px
    border is always there. Service: `service/src/tally.rs` polls `[tally] url` (absent/empty = off,
    no log) every 300 ms (1 s timeout), `TallyTracker` logs once per health transition (live / OBS
    away / failed) plus each cut; the tally lives in the `Aggregator` (`set_tally`/`tally`) so every
    `snapshot` (pump AND `GET /api/cameras`) carries it; the task republishes with
    `send_modify(apply_tally)`, the pump re-applies `agg.tally()` INSIDE its `send_modify`, and
    `aggregate_with_camera_update` carries the slot's tally over. `camN` <- N only for an id that is
    exactly `cam<digits>` (`tally_number`), never `handheld-1`. Tests `service/tests/it/tally_25.rs`
    (stub axum tally server on port 0), theme.spec.js "the PGM/PVW tally follows the push".
  - **The status line `.reg` is never empty (shading#28, v0.2.11):** `behave::block::status_line` =
    the registration short form, else `CameraView.address` (additive; `aggregator::static_address`:
    the plain address, or a `register:` camera's `fallback_address`) + ` · bez ohlásenia`, else `—`.
    `.reg` has an explicit `line-height` + `height` (border-box: 18 + the 10 padding): the ↻/▲
    glyphs come from a fallback font with a taller line box on the operators' devices, so a line
    whose height follows its content shifts the controls there even though dev1's Chromium measures
    every variant equal (35.9 px). Any one-line slot whose text can contain symbols: give it an
    explicit line box.
- **Crate `bkshading/panel`:** `behave/` = pure rules, natively tested (`cargo test -p bkshading-panel`):
  `steppers.rs` + `holds.rs` (six steppers, ends, optimistic hold: value hold 4 s ends on a push showing
  the target; aperture STEP hold 8 s ends on a push showing a DIFFERENT f-stop than at the press; the
  shading#29 lock below), `arrange_drag.rs` +
  `arrange_edit.rs`, `control_info.rs` (the #14 Slovak texts live only here), `preview.rs`, `block.rs`;
  `store/` = signals + `conn.rs` rules + `net.rs` browser IO; `components/` render. New logic goes into
  `behave/` with a test, never straight into a component.
- **Stepper press lifecycle (shading#29, v0.2.12, Marcel: "optimistic + debounce + value update").**
  A press shows the expected value at once (aperture: `aperture_next`, ONE FINE lens step, see the
  v0.2.13 bullet below). The hold is `pending` until the service ANSWERS the
  PUT (`net::put_param` returns the status -> `WriteAnswer::of` -> `Steppers::answered`; the slider's
  `apertureNorm` maps to the aperture row). While pending, or within `DEBOUNCE_MS` (300) of the last
  accepted press, `Holds::accepts` refuses a press of that row (both +/-); the buttons are NOT
  disabled (no visual change, `aria-busy` only) and the bar `data-role="<role>-pending"` runs under the
  value (absolute in `.mid`, no layout shift). A 2xx ends the lock + bar but NOT the hold: the target
  still beats a stale pump snapshot (shading#27; never end a hold at the HTTP answer). A newer view
  with `notApplied`, a non-2xx / no answer, or the timeout of a still-UNANSWERED hold reverts and sets
  `.val.flash` for `FLASH_MS`; an answered hold that times out settles quietly. Every hold carries
  its write's id (`Press.id`, `send(.., write)`, `answered(key, id, ..)`): a late answer of an older
  write never unlocks a newer press; Auto WB and the fps align button send id 0 (no hold). A
  `notApplied` the view at the press already showed (an earlier write's, still in the relay state)
  refuses only after this write's answer. The slider checks only the lock, never the 300 ms guard.
  The aperture guess is only TEXT (`value: None`): the next press builds on the camera's f-stop.
  A 502 path has no E2E on purpose: Chromium logs every 5xx resource as a console error. E2E:
  `stepper-lock.spec.js` on the :8786/:8787 pair; the stub's `POST /__write {delayMs, refuse}` delays
  the PUT answer (sleep outside the stub lock, so polls keep answering) or answers the state with the
  written keys in `notApplied`. "a second press after a fast answer but within 300 ms" is the one
  E2E only the guard passes (verified: DEBOUNCE_MS 0 -> 2 writes). A row at a range end has its button disabled by the GATE (ISO 800 =
  the stub's last choice), so a lock test that clicks both buttons uses kelvin.
- **The optimistic aperture guess is ONE FINE lens step, never the next menu stop (shading#29,
  v0.2.13, live PP cam6 on v0.2.12: "+" from f/3.2 showed f/3.5, then the confirmed f/3.3 = a
  forward-then-back flicker).** The `fNumberChoices` grid (1/3-stop menu: 2.8 3.2 3.5 ...) is NOT the
  step grid: the relay's `apertureStep` moves the lens's own fine step (~0.1 AV: 3.2 -> 3.3,
  3.7 -> 3.8). `aperture_next(f, grid, dir, step_av)` = `2^((AV ± step)/2)` with AV = `2 log2 f`,
  stopped ON the grid's next entry in `dir` if the step would pass it (never jump a menu stop).
  `step_av` is learned per block (= per camera) in `Steppers::row_view`: an aperture Step hold that
  ends on a NEWER, non-refused view (a different f-stop text, or the 8 s timeout of a step too small
  to change the `{:.1}` text) teaches `|AV_after − AV_at_press|` along the press
  (`learned_aperture_step`, clamped `APERTURE_STEP_AV_RANGE` 0.03..0.4); before any, 0.1 AV
  (`APERTURE_STEP_AV_DEFAULT`). The lens-end gating (`irisRangePos`) is unchanged. E2E:
  `stepper-lock.spec.js` "the aperture guess equals the confirmed value" (the stub's `--apply-writes`
  moves `apertureAv` by 0.1 per `apertureStep`; every sampled value is the start or a landing) and
  "... learns the camera's own step" (`POST /__write {stepAv: 0.15}`). A landing AGAINST the press
  (iris turned on the body) teaches nothing; the basis (`StepBasis`: write id, AV at the press, dir)
  is tied to the hold's write id.
  General lesson: a menu/choice list a camera reports is a SLIDER grid, never proof of the step a
  relative write moves; derive an optimistic guess from the step the device actually moved.
  E2E gotcha (CI run 44429212413): an in-page `setInterval` value sampler must record the CURRENT
  text synchronously at start (`startFnumSampler`), or a click right after `page.evaluate` beats
  the first tick on a slow runner and the start value is missing.
- **The service embeds `bkshading/panel/dist/` with rust-embed** (`http::PanelAssets`, `panel_file`:
  hashed files immutable, the rest `no-cache`). The folder must exist to compile: build it
  (`cd bkshading/panel && trunk build --release`) or `mkdir -p bkshading/panel/dist && echo placeholder
  > bkshading/panel/dist/index.html`. A debug build reads the files from disk at runtime, a release
  build embeds them. CI: the `panel` job builds + checks the dist and uploads `panel-dist`;
  `bkshading` and `bkshading-windows` download it first; `coverage` uses a placeholder and
  `--exclude bkshading-panel` (fohmixer's pattern).
- **No wasm-opt** (`data-wasm-opt="0"`): Trunk's binaryen (v131) refuses current rustc output with
  "Fatal: error validating input". fohmixer runs without it too. CI pins `trunk@0.21.14`.
- **The venue layout** (`proto/src/layout.rs`, `service/src/layout.rs`): `LayoutDoc {rev, order,
  hidden}` in `bkshading-layout.json` next to `--config` (`--layout-file` overrides; no config =
  memory only, WARN), atomic tmp+rename, a broken file is moved to `<file>.bad` and number order is
  used. `GET`/`PUT /api/layout` (200 `{rev}`; a refusal is 200 `{"error":"stale"|"invalid"}` since v0.2.10,
  was 409/422 — Chromium logs every 4xx as a console error; 500 `write`; the panel reads the outcome
  from the body, `behave::arrange_drag::save_answer`); `/ws` sends
  `{"type":"layout",...}` on connect BEFORE the first state and after every save. Ids the config does
  not list are kept in the document (a visiting camera keeps its place). A camera new to the config
  lands after the last placed id with a lower number (`effective_order`). Hiding is panel-only: the
  service still polls a hidden camera. Service<->panel only: `docs/CONTRACT.md` is untouched.
- **ARRANGE (`Arrange` Off / On{rev, base, edit} / Saving):** "Bez zmeny" compares the edit with the
  edit the mode STARTED from (which already holds new cameras), never with the stored doc. While
  Saving a `/ws` layout push is ignored: the PUT answer ends the mode (the push of the save can come
  first). On a 200 the panel applies the saved doc at once.
- **E2E** (`service/tests/e2e`): `panel-next.spec.js` = the old `panel.spec.js` scenarios on `/`
  (Uzávierka/FPS/Auto WB live in the SYS pane: click `[data-role="pane-sys"]` first);
  `theme.spec.js` = shading#24 (pill widths at 1920/4000/1280 px, scaling ratio, mode + outline,
  persistence, blocked storage, EXP/SYS height, value slider, the aperture slider's lens-end guard,
  the min/max overlay geometry, no layout shift), fixtures of N cameras through `shadingPush`;
  `arrange.spec.js` against a 3-camera instance (`e2e-arrange-config.toml`, :8784); the
  registration instance (:8785). Every instance gets a
  fresh `--layout-file` in the temp dir. Fixtures go in through `window.shadingPush(msg)` (the panel's
  own entry for a `/ws` message; wait for it with `waitForFunction`). Local run without a release
  build: `BKSHADING_BIN=target/debug/bkshading npx playwright test` (debug rust-embed reads `dist/`).
- **Release check:** `grep -c 'data-testid="load-error"' bkshading` > 0 proves the real dist (not the
  placeholder) was embedded; since v0.2.10 the tarball's `web/` holds the same dist.
- **The aperture grid's ends are NOT the lens's (shading#22, PP cam1, 18.11.2026, v0.2.9).** A camera
  without `lens/iris/description` (Pocket 6K G2 at PP: 404) gets the default grid 2.8..22, widened
  only after the relay has SEEN a wider stop on that link (`widen_slider_grid`, reset by a relay
  restart). The lens opened to f/1.75, but both panels disabled "−" on the grid's first entry, so
  the operator saw f/2.8 as the end while the Stream Deck (no grid gate) went to 1.75. Rule: with
  `irisRangePos` (the camera's own `normalised`), ONLY it gates the aperture +/- (`aperture_gates`,
  `refreshStepDisabled`); the grid bounds gate only without it. A live end check must walk to the
  REAL lens end, not stop at the first grid entry or near the current stop.
- **A removed block must not wake its own view (live PP panic, 18.11.2026, v0.2.8).** An ARRANGE
  save that hid cam4 (NDI preview live) panicked the app: `Preview`'s `on_cleanup` called
  `frame.placeholder()`, whose signal WRITES scheduled the view's closures to re-run after the block's
  signals were disposed ("Tried to access a reactive value that has already been disposed", then
  "RefCell already borrowed" for every later task). Rules: `on_cleanup` releases resources (timers,
  aborts, object URLs, the `<img>` `src`) and never writes a signal; view closures and handlers that
  can outlive the block read with `try_`; a removed `<img>` keeps no `src` (a late `load` would hit a
  listener Leptos already dropped: "closure invoked ... after being dropped"). CI did not catch it:
  only a block with a SHOWN frame (`ready` + `url` set) has anything to write at cleanup, and the
  E2E fixtures had no live frame at hide. Regression: `panel-next.spec.js` "a preview image whose
  load event lands after its block was hidden". Locate a WASM panic with a DEBUG panel build
  (`trunk build`, no `--release`): the message then names the access and the definition `file:line`.
- **Local E2E in a worktree (v0.2.35):** a lane worktree has no `node_modules`; symlink the main
  checkout's (`ln -s <main>/bkshading/service/tests/e2e/node_modules`) and build the panel dist
  (`trunk build --release --locked`) + `cargo build -p bkshading` first. `.gitignore` says
  `node_modules` (no slash) since then: `node_modules/` matched only a directory, and a symlink
  slipped into a commit (03ad558, untracked in b44d7fd).
- **CI renders the bar in DejaVu Sans, wider than dev1's Noto Sans (shading#69, v0.2.38):** a new
  bar control passed locally and overflowed CI's 701/1001 px checks by 47 px
  (`theme.spec.js` "the top bar never scrolls"). Reproduce locally: a `fonts.conf` that includes
  `/etc/fonts/fonts.conf` and prepends `DejaVu Sans` for `sans-serif`/`system-ui`/`Noto Sans`,
  then `FONTCONFIG_FILE=<it> npx playwright test theme.spec.js` (same 47 px). The bar is full at
  701 px: a new bar control must be icon-sized there (the presets key is the star alone below
  1340 px).
- **Local E2E binary gotcha (v0.2.10):** `cargo test -p bkshading --no-default-features` REBUILDS
  `target/debug/bkshading` WITHOUT `ndi`, whose preview source is the animated TEST PATTERN: the
  preview instance (:8782) then reports `previewLive` and serves frames, and "a preview camera with
  no NDI feed shows the placeholder" fails. Run `cargo build -p bkshading` (default features) right
  before `BKSHADING_BIN=target/debug/bkshading npx playwright test`.
- **E2E gotchas:** a synthetic `visibilitychange` must be dispatched with `{bubbles: true}` (the real
  one bubbles; the app listens on `window`). Chromium logs ANY 4xx/5xx resource as a console
  error, which is why a refused `PUT /api/layout` answers 200 with its refusal (v0.2.10); the stale
  test asserts a fully clean console. A click on a control under the
  ARRANGE cover must go through `page.mouse.click(x, y)` (a locator click fails actionability).

## Per-control usage log (shading#43, v0.2.31, fleet rule airuleset#1450)
- **A new control needs only its own `data-role`** (on itself or an ancestor that is NOT the card
  `camera-block`); no recording code. `store/usage_io.rs` = ONE capture-phase `click`+`change`
  listener on the document; the rules (which event counts, the queue) are `behave/usage.rs`; the
  wire types, checks and summary are `proto/src/usage.rs`; the store is `service/src/usage.rs`.
  A form field counts on `change` only (never twice, never its value: the PIN boxes are inputs).
  A pointer-gesture-only element opts in with `data-usage` (the ARRANGE cover).
- `usage.spec.js` fails any element of `CONTROL_SELECTOR` without its own `data-role`. The page
  publishes the selector on `<html data-usage-controls>` and the E2E reads it from there: never
  copy the selector into JS.
- **sendBeacon sends `text/plain`**: `POST /api/usage` reads the body as a `String` and parses JSON
  itself (an axum `Json` extractor would 415 the beacon). Refusals answer 200 `{"error":…}`.
- Playwright traffic is `navigator.webdriver` = automation: `GET /api/usage` leaves it out,
  `?include=automation` shows it apart. An E2E that waits for the 5 s flush polls the endpoint;
  a beacon check does the use AND the hide in ONE `page.evaluate` (else the periodic flush can take
  the use first) and filters `resourceType() === "ping"`.
- The file `bkshading-usage.jsonl` sits beside `--layout-file` (`power::service_file_path`, shared
  with the state file); each E2E instance gets its own `--usage-file`. Bounded: 10 000 rows /
  64 MiB (`full`), 400-day prune at start and daily.
- Live window: none recorded (design decision on #43); the card carries `data-tally` if the owner
  later wants "used while on PGM".

## Panel page-lifecycle log (shading#44, v0.2.33)
Why: 12.12.2026 the grading notebook's panel went silent at 17:09:35 (no request at all) and Chrome
keeps no log, so hidden vs frozen vs socket-down could not be told apart.
- Wire `proto/src/lifecycle.rs`, rules `panel/src/behave/lifecycle.rs` (queue, `StallWatch`, page
  id), glue `panel/src/store/lifecycle_io.rs` (started in `app.rs` BEFORE `net::start`; `net.rs`
  calls `lifecycle_io::socket(open)` from the socket's open/close), service `service/src/lifecycle.rs`.
- Read it: `journalctl -u bkshading-service | grep "panel lifecycle"` (one INFO line per event,
  `ago_ms` = how long before the receive it happened) or `GET /api/panel/lifecycle` (last 200,
  memory only). The page's id is on `<html data-panel-id>`; random per page load.
- A queued event is placed on the service clock by the batch's `ageMs` (page age at send):
  `atMs = received - (batch.ageMs - event.ageMs)`. Events made while the service is unreachable
  are kept (100, newest win) and sent with the next send (retry every 5 s, one send at a time,
  aborted after 10 s so a half-open link cannot hold the queue); hidden / freeze / pagehide go by
  `sendBeacon` (text/plain, read as a String like `/api/usage`). GET lists in ARRIVAL order (a
  beacon can overtake a send in flight); `atMs` is the event's own time.
- **Each event is delivered once (review of #44).** A send whose answer got lost is sent again, and
  a beacon also carries the batch of a POST still in flight (`LifecycleQueue::beacon_events`: a
  freeze or pagehide while a POST hangs must not lose it). So every event has its page's `seq`
  (from 1) and the service stores a (client, panel, seq) once (`service/src/lifecycle.rs`, 512
  seqs per key, 256 keys; the client is in the key because the GET lists panel ids and another
  LAN host must not silence a live panel by posting its seqs first). `seq` 0 (an older panel) is
  never deduplicated. No AbortController or no abort timer = no send (the events stay queued): a
  POST is never sent without its 10 s abort.
- **Unauthenticated posts are bounded** (`service/src/client_budget.rs`, both `/api/panel/lifecycle`
  and `/api/usage`): a body over 64 KiB = 200 `{"error":"too-large"}` unread (`http::capped_body`,
  the `Body` extractor + `to_bytes` with a limit, never `DefaultBodyLimit`, whose 413 Chromium logs
  as a console error); per client per minute, lifecycle 200 lines (events + refusal WARNs) and
  usage 500 rows = each the largest batch the panel itself sends (`proto::*::MAX_BATCH_EVENTS`), so
  the panel's own replay after an outage is never cut (a 120 cap would have lost 380 queued uses
  for good: the panel does not resend `dropped`). The extra is dropped and counted; the window's
  end logs ONE WARN with the count, seen at the next post of any client. The client
  (`client_budget::client_of`) is the peer IP, or for a LOOPBACK peer (cloudflared on the strih)
  the IP in `CF-Connecting-IP`; a LAN peer's header is ignored. Without that every remote panel
  shared the tunnel's one budget. E2E note: every Playwright page is 127.0.0.1 with no header.
- `ws-closed` only for a socket that had opened (`behave::lifecycle::socket_event`): a failed
  reconnect attempt every 15 s during an outage would push the events that explain it out of
  the 100-event queue.
- The tick (`conn::TICK_MS`) gap is measured on BOTH clocks (`StallWatch::tick(perf_now,
  Date.now)`) and reported as observed, never a guessed cause: `sleep` = the wall clock moved more
  than 10 s further than the monotonic one (the monotonic clock stops while the machine is
  suspended; also a wall clock set forward), reported whatever the visibility; else `stall` = a
  tick more than 10 s late on the monotonic clock on a page that stayed VISIBLE. Both carry
  `stalledMs` (monotonic gap) + `wallGapMs`. A gap with a hidden moment is never a stall: Chrome
  throttles hidden timers to 1/min on purpose and that would flood the 200-event list.
  UNVERIFIED on Windows: `sleep` needs `performance.now()` to stand still in a suspend (true on
  Linux/macOS Chrome); if Windows Chrome's clock runs on, a visible notebook's sleep reads `stall`
  (with `wallGapMs` ~ `stalledMs`) and a hidden one's nothing.
- A kind word the service does not know (a newer panel) is kept as sent (`LifecycleKind::Other`,
  cleaned to `[a-z0-9-]`, 32 chars: it goes into a journal line), never `unknown`.
- Not the usage log: `/api/usage` means "a person operated a control" (counted, 400-day file).
- E2E `lifecycle.spec.js`: `page.routeWebSocket(/\/ws$/, ws => ws.connectToServer())` keeps the
  real service and lets the test `close()` the page side = a socket drop; the panel reconnects
  after 1 s. Freeze/resume are synthetic `Event("freeze")`/`Event("resume")` on `document`: CDP
  `Page.setWebLifecycleState {state: "frozen"}` does nothing to a visible page (headless Chromium
  is always visible; probed 16.12.2026).
  - Stall / sleep: an init script adds a test-set offset to `Performance.prototype.now` and
    `Date.now` (wasm-bindgen reads both at call time); +20 s on both = stall, +1 h on the wall
    clock only = sleep. Wait until `performance.now() > 1500` first (the watch needs two ticks).
    NOT `page.clock`: with it installed the page's time did not flow between the test's own polls
    (probed 16.12.2026), so no tick ran.
  - The outage: `route.abort("aborted")` on the normal POSTs (`resourceType() === "fetch"`);
    Chromium logs nothing for it, while a 503 or `abort("failed")` logs "Failed to load resource"
    (probed 16.12.2026), which the console gate would rightly fail.

## Presets — a whole scene, recalled per camera (shading#69, v0.2.38)
Owner ROZHODNUTÉ 18.12.2026: one name stores every camera's iris/ISO/shutter/kelvin+tint; a recall
goes onto one camera, all, or the cameras selected on the cards, each camera getting ITS OWN values.
- Pure rules `proto/src/preset.rs` (save capture from the live aggregate, `plan_recall`, the PGM
  rule, result lines' data); store `service/src/presets.rs` (`bkshading-presets.json` beside the
  layout file, `--presets-file`, atomic write, broken file -> `.bad`); routes in `http.rs`
  (`/api/presets`, `/:name`, `/:name/recall`), every refusal 200 `{error}`.
- The SERVICE captures the values (its own `live` aggregate), never the panel. The aperture is
  stored as the f-number and mapped at the RECALL onto the camera's current `fNumberChoices`
  (nearest listed stop: the relay's absolute write accepts only listed stops; a fine off-list stop
  lands on the nearest listed one). A new `SetRequest` field for exact f-numbers was rejected: it
  changes the relay contract and an older relay would silently drop the aperture.
- Recall = `forward_set` + `push_camera_update` per camera (a panel press), cameras in parallel
  (handlers in `service/src/http/presets.rs`, a child of `http.rs`, which is at its size budget).
  A camera with `tally: pgm` gets everything but `apertureNorm` unless `confirmPgm` names it;
  a CONFIGURED tally that is failing / lost OBS = `TallyKnowledge::Unknown` = every iris held
  (`tally-unknown`; review: the on-air camera must never move on an unknown tally); offline /
  not in the preset / unknown = `skipped` + why, never an error for the others. The panel's
  confirm sends `onlyAperture` and merges its answer into the shown recall (`merge_results`).
  A recall body is read as text (`capped_body`): a bad body is 200 `malformed`, never 4xx.
  New wire enums carry `#[serde(other)] Unknown` (the ControlStatus lesson).
- Panel: selection = `Store.selected` (per page, block order, `behave::presets::toggle`), the
  card's `data-role="select"` toggle (fixed slot at the head's start: no layout shift), the
  `Presety` header key and ONE `<dialog id="presets">` (`components/presets.rs`); every Slovak
  text in `behave/presets.rs`. An empty name is refused in the panel (a `PUT /api/presets/` would
  404 = a console error).
- E2E `presets.spec.js`: three stubs `--apply-writes --apply-aperture` (:8772-8774, an absolute
  `apertureNorm` moves the stub's iris) + service :8775 whose `[tally] url` is the first stub's
  NEW `/tally` (`POST /__tally {"pgm": N}`). Delete leftover presets in `beforeEach`: the file
  lives in the run's layout dir across tests.

## Colour wheels (shading#83, v0.2.44)
- **The corrector acts only with a `BRaw:*` codec** (cam5, 22.12.2026); with ProRes the camera takes
  and reads back every value and the picture stays the same. "The write landed" proves nothing about
  the picture: look at `color.active`.
- **A power cycle empties the corrector**, kelvin and tint stay (cam3, 23.12.2026). `service/src/keep.rs` gives
  the last colours back since v0.2.52 (shading#100), so neutral wheels set past the service (curl to a relay or
  the camera) do not stay: reset them through the service.
- The switch of the codec disturbs the HDMI output for a few frames, so it is only ever the
  operator's own press (`POST …/raw-codec`), never a side effect of a colour write.
- The panel's wheels are deliberately slow (owner, 23.12.2026): a rim of 0.1 or 0.2, the point at half
  the pace of the hand (`panel/src/behave/color.rs`). A value beyond the rim shows at the rim and a drag
  goes on from the value itself. Extremes go in as typed numbers.
- E2E `wheels.spec.js` runs on the presets instance (:8775); the stub serves `color` only after a
  test puts it in with `/__state`, so the other specs have no "Farby" button.

## Skin helper (shading#85, v0.2.45)
- **A wrong kelvin and a person's own colour cannot be told apart from one face:** kelvin moves
  mostly the saturation, and one reading fits a warm picture of one person and a greenish one of
  another. So without a reference the helper says "v bežnom rozsahu", not "v poriadku": on test
  portraits even 7000 K instead of 4500 K can pass. The stored reference finds it.
- Hence the half pull to `propose::MIDDLE`: with the skin's own saturation as the target the whole
  kelvin error went into the tint. Do not narrow `NEAR_LINE` instead: well graded portraits lie up
  to 0.0375 from the line, and rosy people would be pushed to yellow.
  `NEAR_REFERENCE` stays above the noise of single readings (0.0124 on cam5).
- The camera's response (`propose::PER_MIRED`, `PER_TINT`) was measured on white LED strips with
  Film + the HDMI LUT on cam5; another LUT needs a new measurement if proposals crawl or overshoot.
- The measurement runs in the preview worker's own thread on the frame before the JPEG. The open
  sheet's GET is the demand: a new reader of that route makes the service measure. Frames need a
  preview viewer as well (shading#19); alone the route answers `no-picture`. With `autofocus` in the config the faces come from there (`skin/autofocus.rs`, #90); before autofocus 0.9.4 its answer has no `held` (a remembered place is read as a face) and no `ageMs` (stopped pictures read as an empty stage). The square in the sheet (`face`, additive) is the last measurement's, up to a second behind the picture.
- Never commit a frame of the rig with a person: the repo is public. Fixtures are NASA portraits.
- E2E `skin.spec.js` (:8777, stubs :8776 and :8789) runs a second binary built with
  `--no-default-features` (`BKSHADING_PICTURE_BIN`), whose `ndi_preview = "picture:<file>"` shows a
  PPM file; the spec plays the camera and rewrites the file after every white balance write.
  Locally: `cargo build -p bkshading --no-default-features`, copy `target/debug/bkshading` away,
  then build the default one for `BKSHADING_BIN`.

## Automatic grader (shading#90, v0.2.46)
- **The corrector's answer is measured on cam5 only** (`grade/control.rs`, `mod answer`, tables on
  shading#90). Another camera, LUT or codec may answer differently: the simulations in
  `tests/it/grade_90.rs` hold for half to twice of it.
- A look's skin, brightness and black must be READ in that look with a person before the camera. The
  first `film-warm` had a computed one (0.175 for a real 0.215): the grader went past the good picture
  and stopped with `not-helping`.
- Trying a new grader on the live camera without a deploy: run a second service on dev1 with only that
  camera in its config (port 8779, `address` = the relay itself, the strih's tally url). `PUT /api/looks`
  answers `no-reading` until somebody also fetches `preview.jpg`.
- People differ in HUE (a child stood 10 degrees from the adult on cam5, 23.12.2026): with the look's own
  tint the hue stays the person's up to `PERSON_HUE`; kelvin follows the strength of the colour. So a
  tint turned wrong is brought back to the look's own, never to one person's skin.
- One face cannot tell a person's own colour from a wrong kelvin (see the skin helper), so the
  protection is the narrow range around the look (`MIRED_LIMIT`), not a better reading.
- **The goal is the professional look (`live`), never a picture of the moment** (owner, 27.12.2026). Do not
  save what the cameras show now as a look, or as a reference, to make a complaint go away.
- **While the venue is live the colours of ALL cameras are locked** (owner, 27.12.2026, shading#90; every
  write is seen as a flicker). `run::locked` decides, once before the decision and again right before the
  write. `[venue] live_url` = Companion's variable `live`, read only; only a plain `0` is not live. No
  answer = the last value, none yet = live. Without `[venue]` a camera is held in program, in preview,
  without a tally and at program 0. Do not bring back corrections of the colour while live, not for a red
  face in the shadow either (shading#129): that is the exposure's work (shading#130).
- **The scene** (`[venue] scene_url`, shading#136) is shown and recorded, and with `sceneLook` on (off at first) its
  change begins one "Prehodnotiť farby" by itself (`grade/scene_look.rs`). `tests/it/recordings_136.rs` plays the
  recordings of 27.12.2026 through it as numbers: what a camera ALONE does. In SNV the three share one white, which one
  camera's face does not move. A look that ends in `timeout` is nearer to the look, not in it. Companion is asked
  with `GET` only: a `POST` to `/api/custom-variable/<name>/value` sets the variable and the whole rig follows. `live`
  and the scene are asked apart, so that a slow scene never holds the lock up.
- **The stage lights** (`[venue] lights_url`, shading#136) are recorded and shown and decide nothing: the strength is
  what the desk sends, not the light on a face. What the numbers mean comes from the record of a real service first.
- `grade/situation.rs` (the record, `bkshading-situation.jsonl`) only watches. What `ytfast` and `ytslow` mean nobody has said
  yet (`other` in `proto/src/scene.rs`).
- "Prehodnotiť farby" (`grade/reassess.rs`) opens that lock for all cameras together for at most a minute, and
  only for white, tint and saturation. A coloured light that begins while the white steps go is seen only
  once they pause: every write starts the readings again.
- The steps are small (`STEP`: 100 K, gamma 0.02, saturation 0.015): the camera can be cut to a second later.
  Only a proposal, written by a person's press, goes the whole way at once.
- A raised gamma is not made up for by saturation (`wanted_saturation`): that put the knob at 1.359 for a look
  of 1.213, and the preacher in the shadow was red on air.
- A saturation set by hand is kept in `bkshading-grade.json` as the most the grader sets, until another hand, a
  chosen or saved look, another strength or a `stop`. A hand's 1.0 went back to 1.395 before that.
- camera-box's rig test writes every camera's CURRENT kelvin through the params route each few seconds
  (`scripts/e2e-load/shading.sh`), also on a camera with the automatic on: a repeated value is not sent on
  while the automatic runs, it would undo a step.
- For a person's press on air = everything except "the tally says that another camera is": tally off or
  lost, program 0 (a scene that is not one camera) and a handheld all count as on air.
- **The exposure ride** (shading#130, `grade/ride.rs` pure, `grade/ride_run.rs` IO, a task of its own every
  100 ms): while its switch is on it alone moves the gamma luma, live too, and the stage FACE leaves that to it.
  Its values come from the prototype that ran on air on cam5 (27.12.2026, shading#130); an answer within 1 s
  costs up to 0.09 of brightness for a head turned away for 1.5 s. In the dark it makes good only a part, on
  purpose (owner). A steady face stays as much as 0.07 (0.045 when too dark) off: that is what keeps it still.
- The ride needs three pictures in 1.1 s, so `[preview] fps` under 3 makes it hold. It reads `face_light`, not
  the skin's own reading: 0.086 lower, and good with a box up to a second old. A warm background counts as skin.
- Whoever writes gamma luma or saturation besides must be known to the ride, else its value is a hand's: a hand
  on the wheel stops it for good, one on the saturation leaves that alone. `run::write` tells it (`regraded`);
  a person's colour goes through `ride_run::hand`, which holds the write turn meanwhile.
- `run::automatic_step` and the ride are the only writes without a person's confirmation. Do not make it public or
  give it a route: `grade/apply`, `undo` and `stop` go through `allowed`.
- **Nothing pauses the automatic** (owner, 26.12.2026: "when I have it on auto, I want it on auto"). A hand's
  change is seen by its value (`Known::foreign`), logged, and the grader measures afresh. Do not bring a
  pause or a "resume" button back.
- **One white for all cameras on `auto`** (`grade/white.rs`). Steering each camera to the skin it reads gave
  three whites on one white sweater (4500, 5600, 4900 K, SNV 26.12.2026): at the same white the same man reads
  hue 117, 114 and 123. So kelvin moves only by what at least two cameras agree on.
- A write's values are saved to `bkshading-grade.json` before they go out, so a service that dies in
  between does not take its own write for a hand's at the next start.
- While people or lights take turns only the error they SHARE is corrected (`control.rs`, `shared`), until
  one of them stays three times the longest gap (at most 5 minutes). So "it does not follow this
  speaker" in a dialogue is the rule, not a fault.
- The picture's saturation and the colour of its dark and bright parts are shown and logged only:
  they follow the backdrop.
- E2E `grade.spec.js` shares the skin helper's instance and `skin-cameras.js`. On dev1 port 8780
  belongs to another project: run a copy of `service/tests` with the 87xx ports changed.

## Colour chart (shading#86, v0.2.47)
- `service/src/chart/`: `find` (where), `read` (the patches, or a plain reason), `fit` + `solve` (pure
  numbers), `watch` (a reading's few seconds), `store`, `run` (the presses). A match reaches the grader
  in ONE place: `Look::on_camera(strength, offset)`; `Look::without(offset)` is its reverse for a saved look.
- **The published patch values only find the chart and notice wrong readings.** The goal is always the
  reference camera's reading, so another edition of the chart or a film look does not matter.
- **One press goes `solve::PART` (0.85) of the way** and a second reading finishes: the response of the
  corrector and the HDMI LUT are not measured, only modelled (Film gen 5 for the greys, then the curve
  read off the reference's own greys). Measured constants replace the model after the first real chart.
- **Three wheels cannot undo a colour that leaks between channels** (another sensor's matrix). In the
  simulation 2.0 to 2.7 mean Delta E stay for a strongly different sensor; the panel then says it gets no
  nearer. That is the limit of the corrector, not a fault of the solver.
- **What the full picture costs:** camera-box senders on the closed SDK serve no proxy (see the preview section), so where a
  preview runs the full stream runs already. A reading adds five searches on one core in the preview
  worker's thread (1080p, busy stage: 0.6 to 1.7 s each in a DEBUG build on dev1, not measured in release),
  about 85 MB while the finer second pass runs, and up to 31 MB for 2 minutes when nothing was found.
  With a sender that has a proxy the receiver is reopened twice, at most 15 s.
- `ChartWatch` is not the demand of the skin helper: only a press of "read" starts it, nothing polls it alive.
- A camera on `auto` keeps moving its colours, so its reading goes `changed`; the panel says to stop it.
- A reading needs no full-size picture (shading#116, measured with drawn charts 25.12.2026): the camera's
  960x540 field of `vswitcher/previews` gives the same errors (mean 0.001) down to the same chart, about 14
  camera pixels between patches, because each pixel is a mean. So no share and no NDI only for the chart.
- Tests draw their charts (`tests/it/chart_pictures/mod.rs`, `tests/e2e/chart.spec.js`). Never commit a photo
  of a stage or with a person.

## Panel presence + the panel machine's OBS (shading#68, v0.2.38)
dcontroller#294 readiness: "is the PP grading notebook's panel open and its OBS live?".
- `?panel=<name>` -> `localStorage shading.panel` (`behave/presence.rs`, `store/presence_io.rs`,
  `<html data-panel-name>`); sent in the `POST /api/preview/viewer` beat body (`PanelBeat`) and in
  lifecycle batches (`name`). The beat goes every 2 s ONLY while visible (shading#19's E2E: a hidden
  page stays quiet) plus once at every visibility change, so a hide is seen at once.
- Service `presence.rs` (64 pages, 8 per client, keyed by client + page id like the lifecycle
  log: another LAN host cannot hide or evict a named panel; 10 min forget, memory only),
  `GET /api/panels`, `/api/status`
  `panels.<name>.live` (= beat < 10 s AND visible; named pages only). `RigStatus.panels` is
  `Option` (relay: absent); `RigStatus` lost its `Eq` (f64 inside).
- OBS: `[[panel]] name/obs_url/obs_password_file` -> `service/src/obs.rs`, one task per panel,
  ONE kept obs-websocket v5 connection (tokio-tungstenite, already in the tree via axum) asking
  `GetStats` + `GetVideoSettings` every 2 s; reconnect after 5 s. Password read at each connect,
  never logged/answered (a group/world-readable file = one WARN at start). Every send and
  read is bounded (3 s). `obs.live` = answer < 10 s AND activeFps >= 0.9 x video fps. Auth math
  unit-tested against the protocol doc's Hello example (expected value computed with Python
  hashlib); `service/tests/it/presence_68.rs` runs a fake v5 server (auth, 4009 close, slow fps).
- Enabling obs-websocket on the notebook and provisioning the password file is the main
  session's rig step (fleet), not code. Done live 18.12.2026 (PP, `win-grading-pp`), the recipe:
  - NO OBS restart: fleet's desktop tools (`Click`/`ClickElement`) drive OBS's own dialog
    `Nástroje → Serverové nastavenia WebSocket` → `Vygenerovať heslo`, tick `Zapnúť WebSocket
    server`, `OK`; obs-websocket starts at once and saves its `config.json`. A file edit needs a
    restart and OBS forgets its projectors (SaveProjectors=false), so prefer the dialog.
  - The password never enters a transcript: a one-shot TCP listener on the notebook (PowerShell
    `TcpListener`, answers ONE connection from the strih's IP, 90 s, reads `server_password` from
    `C:\Users\drlik\AppData\Roaming\obs-studio\plugin_config\obs-websocket\config.json`), the strih
    reads it with `exec 3<>/dev/tcp/<nb>/<port>` into `/etc/bkshading/obs-<name>.pass`
    (`install -m 600 -o newlevel`). Temp firewall rule + script removed after. The fleet Shell's
    `Start-Process -WindowStyle Hidden` DOES run it (a second foreground run fails "address in use").
  - Windows firewall: inbound TCP 4455 only from the strih IPs ("bkshading OBS websocket (strih)").
  - Naming the operator's panel: its Chrome app ("Profile 1") has no address bar; launch
    `chrome.exe --profile-directory="Profile 1" --app=https://shadingpp.newlevel.media/?panel=<name>`
    once (localStorage is per origin, so the name sticks), close that window, `F5` the operator's
    own app window. Check `GET /api/panels` shows the name on the reloaded page.

## Each camera's control in `/api/status` (shading#72, v0.2.39)
dcontroller#294 readiness: "which cameras of this event cannot be shaded?".
- `RigStatus.cameras` = `proto::control::status_cameras(&state.live.borrow().cameras)` in
  `http.rs::status_now`: COPIED from the pump's latest aggregate, never re-derived, so it is the
  same word as `/api/cameras` and `/api/status` still polls no relay (it may trail `/api/cameras`
  by one ~2 s pump cycle; while off every camera reads `relay-unreachable`). `health`/`problems`
  never follow a camera's control (ticket: a camera off between events is no fault).
- A new per-camera status field goes the same way: a `CameraView` value copied in `status_now`,
  never a second derivation or an `agg.snapshot()` (that polls every relay per status request).
- Test gotcha: an HTTP test asserting `health: ok` must arm every config check (`[machine]`,
  `expected_shutter`, `expected_display_lut = {}`), else `check_problems` makes it `warn`
  (`service/tests/it/status_cameras_72.rs`).

## Workspace, version and release (shading#1)
- Root `Cargo.toml` is a pure workspace: `members = ["bkshading/proto","bkshading/relay","bkshading/service","bkshading/panel"]`,
  `resolver = "2"`, camera-box's release profile (lto, codegen-units 1, strip). No root package.
- **ONE version:** `[workspace.package].version`; every crate has `version.workspace = true`, so
  `CARGO_PKG_VERSION` (panel DOM, `/api/version`, `RelayState.version`, `--version`) moves with one
  edit. The line started at 0.1.0 here (camera-box was at 1.8.6). Bump it FIRST on `dev`; the PR
  gate (`release.py version-check origin/main`) needs dev strictly above main.
- `Cargo.lock` is committed (camera-box never had one) and every CI cargo build/test is `--locked`.
- **Release = a push to `main`:** the `release` job needs every gate, then `scripts/release.py stage`
  (asset machine check, names, `.sha256`) + `publish` (GitHub Release `v<version>` at the commit).
  Published assets never change: a complete release is left alone on a re-run, a partial one fails.
  A tag `v<version>` already on another commit fails the job (forgotten bump; `gh release create`
  ignores `--target` for an existing tag).
  Asset names, `--version` shape, relay keys and `--check-config` are the camera-box contract
  (`docs/CONTRACT.md`), pinned by `relay/tests/it/contract.rs`, `service/tests/it/check_config.rs`,
  `tests/python/test_release.py`.
- CI jobs: `bkshading` (fmt, both clippy configs, both test configs, release builds, panel
  Playwright E2E, aarch64 relay cross-build, `--version` contract), `bkshading-windows` (check +
  release exe), `coverage` (`cargo llvm-cov nextest --fail-under-lines`, 71 = first run 73.98 % minus 2; ratchet up only), `python-tests` (ruff 0.16.2
  + pytest; carries the Rust toolchain for the `cargo metadata` version test), `version-check` (PRs).
- **`cargo deny` goes red on a NEW RustSec advisory with no change of ours** (PR #48, 14.12.2026:
  RUSTSEC-2026-0649 serde_json < 1.0.157). Fix = `cargo update -p <crate>` (lockfile only) in the
  same PR. Run `cargo deny --locked check` locally before the push (installed on dev1); it is the
  one gate the build and test runs cannot predict.
- **`gh pr edit` / `gh pr merge` fail here** with "GraphQL: Projects (classic) is being deprecated"
  (14.12.2026) and change nothing: edit the body with `gh api -X PATCH
  repos/zbynekdrlik/shading/pulls/N -F body=@file`, merge with `gh api -X PUT
  repos/zbynekdrlik/shading/pulls/N/merge -f merge_method=merge`.
- **ruff in CI is pinned (0.16.2, no project config = its defaults).** Those defaults include
  `EXE001`: a `.py` with a shebang must be executable (`chmod +x`), and `PLW1510`: every
  `subprocess.run` names `check=`. Run `ruff check scripts tests` locally before pushing.
- **Release binaries link against the runner's glibc** (`ubuntu-latest`): v0.1.0 relay needs
  GLIBC_2.39, service GLIBC_2.34 (`objdump -T <bin> | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1`).
  camera-box's old CI had the same floor. A runner image change can raise it: re-read it per release.
- The strih seed test (`service/tests/it/service.rs` `both_strih_seeds_load_in_the_service_1431`) reads
  `service/tests/fixtures/strih-*-seed.toml`, a snapshot of camera-box's
  `strih_bkshading_config_text` at camera-box 390ae50, with cam3 corrected by hand on 10.11.2026.
  **SNV mapping (owner 26.11.2026, shading#37, correcting his 10.11. ruling):** cam2's camera USB
  goes straight into the CAM2 cambox (`cambox-relay` `register:cam2`); the Orange handheld SBC is
  cam3's (`sbc-relay` `register:cam3-shading`, it first announced as `cam2-shading`). PP: cam1 and
  cam4 on their Oranges (`cam1-shading`, `cam4-shading`). An earlier seed had cam3 on
  `sbc-relay@register:cam4-shading`, so the live panel showed
  cam3 offline while its cambox relay ran and announced itself as `cam3`. A camera shown offline
  with a running relay: compare `/api/cameras` `registration` against the relay's
  `BKSHADING_RELAY_ID`. camera-box checks its live seed with
  `bkshading --check-config` from the pinned release.

## Verifying a NEW crate
1. Python static tests under `tests/python/test_bkshading_*.py` (stdlib + `yaml`) — validate the
   web-UI structure + config schema. The `python-tests` CI job runs ruff, then pytest over
   `tests/python`.
   NOTE: a python static webui test CANNOT catch a CSS/JS runtime bug — the M1 review found an
   author `.block-preview{display:flex}` beating the UA `[hidden]` rule (params-only block still
   showed its preview); that needs a real Playwright E2E against a running service (M2).
2. axum 0.8 routes are `{id}` and `{*path}`, and an extractor in an `Option` works for few types: take
   `Result<ConnectInfo<_>, ExtensionRejection>`. clippy `-D warnings` traps (a never-read struct field
   fails `dead_code`; and since Rust 1.98, `chunks_exact(N)` with a CONSTANT N is a clippy-deny lint — use index math or
   `slice::as_chunks::<N>().0`; the main crate was fixed in dev `052da4c5d`;
   `Option::map_or(<bool literal>, |x| …)` trips `unnecessary_map_or` (clippy `style`, stable
   1.84) — use `is_none_or`/`is_some_and` instead, issue 1157; a two-comparison bound check
   `x > a && x <= b` (e.g. a sanity-cap on an env value) trips `manual_range_contains` (clippy
   `style`) — use `(a+1..=b).contains(&x)` / `(a..=b).contains(&x)`, issue 1229). These clippy traps bite HARDEST
   in the `#[cfg(feature = "ndi")]` code (`ndi_source.rs`): it compiles ONLY under
   `--features ndi`, so a `-D warnings` lint there is invisible to a default-feature check.
   Hand-audit feature-gated code against this list before pushing.

## M1 done / M2+ deferred
Done: the 3 crates + workspace/CI wiring, the 4+4 responsive web panel skeleton (version in the DOM,
version-on-dashboard), config-driven camera list, relay read+write logic unit-tested with a fake
runner; ONE workspace-inherited crate version across all four crates (#1154). M2 DONE: live NDI preview (below). SBC/handheld provisioning DONE (below). ALSO DONE since: WS push of the aggregate
(`/ws` watch pump); cloudflare password-protected remote (NOT tailscale — owner decision); relay
provisioning incl. `gphoto2` runtime + the CAMERA_BOX_CAPTURE_FPS env (LIVE on cam2 since
2026-08-22, camera not yet cabled); CI artifacts + `bkshading-deploy-relay.sh`; the reconnect-safe
process-shared NDI runtime (below). Still deferred: automating the E2E camera pre-run shutter
checklist (meaningful once the camera is physically cabled to the relay box).


## M2 — live camera preview (issue 808, `bkshading/service/src/preview/**`)
Owner architecture: the cambox publishes ONE NDI stream (strih OBS + this service both consume it);
the service subscribes to the NDI **low-bandwidth** variant, decimates to ~3 fps, JPEG-encodes, and
serves the latest frame at `GET /api/cameras/<id>/preview.jpg`; the web UI fetches it a few
times a second while the feed is live (next bullet list). Structure: a `PreviewSource` trait behind which the **default stub** (test pattern,
CI-safe, no libndi) and a `#[cfg(feature="ndi")]` real receiver live; pure CI-tested stages
(`frame`/`pattern`/`decimate`/`encode`/`convert`/`store`) + runtime glue (`source`/`worker` — one OS
thread per camera, NOT tokio, since NDI capture is a blocking FFI call). Feature `ndi` is OFF by
default + UNVERIFIED against a live source (follow-up #1157: verify + provision libndi on the strih
service). Delivery is JPEG-over-HTTP, NOT presenter's gstreamer→webrtcsink (WHEP) — WebRTC is too
heavy + CI-unverifiable for a ~3 fps shading preview; only the minimal "NDI recv → per-frame" idea
was reused.
- **The appliance ALREADY has the NDI recv pattern at `src/ndi.rs`** (`NdiReceiver::connect` +
  `capture_frame`, `recv_create_v3` with a `bandwidth` field, `recv_capture_v3`,
  `recv_free_video_v2`). The real preview receiver mirrors it VERBATIM (safest for an untestable
  path), only swapping bandwidth `HIGHEST`(100) → `LOWEST`(0). Do NOT depend on the appliance root
  crate from a member (pulls the whole heavy appliance tree) — copy the minimal recv FFI instead.
- **jpeg-encoder 0.7**: `Encoder::new(w, quality) -> Encoder` (NOT a Result); `encode(self, &[u8],
  width: u16, height: u16, ColorType::Rgb) -> Result` (consumes self). Pure Rust, default `std`
  only (no simd/C) → cross-compiles to Windows/ARM.
- **FFI init E0505 trap**: inline `*lib.get::<Fn>(...)?` calls INSIDE a struct literal keep their
  Symbol temporaries alive to the END of the statement, so moving the `Library` into the last field
  (`_library: lib`) fails with E0505 (borrowed). Deref-copy each fn pointer into its OWN `let` FIRST
  (each `?` temp ends at its statement — fn pointers are Copy), THEN build the struct moving `lib`
  last. (`src/ndi.rs` dodges it by binding Symbols to `let`s; the inline form does not.)
- **FFI `#[repr(C)]` dead_code**: a private field never read (e.g. `p_url_address`, most of the
  recv video-frame struct) trips `dead_code` under `-D warnings` — annotate the struct
  `#[allow(dead_code)]` (the appliance made its fields `pub` instead, which is also exempt).
- The feature-gated path gets its OWN CI step: `cargo clippy -p bkshading --features ndi
  --all-targets -- -D warnings` (libloading is a RUNTIME load, so it compiles without libndi).
- Decimation runs on a MONOTONIC `Instant` (not wall clock — immune to an NTP backward step); the
  store's `updated_ms` stays wall clock (`store::wall_clock_ms`), the clock freshness is judged on.
- **Never build a frame the decimator drops (shading#3).** v0.1.0 copied + RGB-converted every
  60 fps NDI frame, then kept 3 fps: ~20 % of a core per live camera, ~95 % total on strih-snv,
  next to OBS. The rules since v0.1.2:
  - A source asks the worker's `keep` AT FRAME ARRIVAL (`next_frame(timeout, keep)`), and only
    for a frame it can build (`frame_usable`). Asking before the blocking capture drifts the fps.
  - `Decimator::is_due` at arrival; `mark_emitted` after the ENCODE ATTEMPT, success or not. A
    slot spent on a frame never built starves; a slot not spent on a failed encode runs 60 fps.
  - `run_source` calls `decim.reset()`: each connection has its own clock from 0. A stamp from
    the old clock froze the preview for as long as the old connection ran (bug since issue 808).
  - NDI glue lives in `capture_frame` behind the private `NdiRecv` trait; tests use a fake
    receiver whose `free` poisons the buffer (catches free-before-copy).
  - Lost link (frame type 4): wait 200 ms, rebuild after 3 s without video (`LostLink`); any
    no-frame return can end the window.
  - Logs: every recurring failure goes through the camera's `RepeatGate` (set of texts, kept
    across reconnects, cleared by a stored frame): one warning per streak. Unusable frame shapes
    warn once per source per process. Never log per frame.
- `Closes #N` in a dev commit closes the ticket at merge, before camera-box deploys. Reopen it
  and close with the live read from camera-box.

### NDI preview SNAPSHOT mode — one receiver per tick (shading#44, v0.2.36, v0.2.37)
Senders on nstack (SNV cameras since 25.12.2026) serve a 640x360 proxy at the full rate: 30.7 Mbit/s
per kept receiver, ~2.5 with one per tick, so the mode stays (shading#112). Trial of a new nstack:
put it as `libndi.so.6` where `NDI_RUNTIME_DIR_V6` points; the log then names its version. A preview
without a viewer parks after 10 s, so a check that asks more rarely gets 204 each time.
camera-box's vcapture senders on the closed SDK (uncompressed UYVY) serve NO proxy stream, so
`NDIlib_recv_bandwidth_lowest` is the full 1080p60 stream (~60 Mbit/s per camera; strih-pp
18.12.2026: service on 1872 vs off 1640 Mbit/s rx, the senders blocked 37-62 ms, cam6/cam7 lost
frames). The decimator only saved the conversion: a CONNECTED receiver is sent every frame.
- **`NDIlib_recv_connect(recv, NULL)` does NOT stop the sender (live strih-pp 18.12.2026,
  v0.2.36, systemd IPAccounting on the service, fps 1):** ingress started at 60-84 Mbit/s and
  ramped within ~2 min back to the continuous ~245 Mbit/s, whatever `Processing.NDI.Recv.h` says
  about a NULL connect. Measure such a change with IPAccounting over >= 3 min, never a 30 s window.
- **Since v0.2.37 a receiver exists only for its tick:** `NdiPreviewSource::connect` finds the
  source ONCE and keeps an owned descriptor (name + URL CStrings; no find per tick); at each tick
  `NdiRecv::open` = `NDIlib_recv_create_v3` from it, one kept frame (freed first), then
  `NdiRecv::close` = `NDIlib_recv_destroy`. Between ticks the handle is null (`SdkRecv.receiver`
  borrows the source's handle; `capture` never passes a null instance to the SDK). `Drop` destroys
  only a live handle; every error path closes before returning.
- `preview/snapshot.rs` `SnapshotGate` (pure): starts with NO receiver; ticks sit on a grid of the
  process-wide clock (`ndi_source.rs` `PROCESS_EPOCH`), `k * period + phase`, the phase per source
  from `stagger_phase(stagger_slot(name), period)` (slot = the NDI name's first-build index, kept
  across rebuilds; golden-ratio sequence: 4 at 1 s = 0, 618, 236, 854 ms), so the cameras never
  create their receivers at the same instant. A receiver slower
  than the period is followed by the next at once (no backlog); the one after it lands on the
  next grid point again, so two kept frames can be only ~one create latency apart (the average
  stays <= fps, one kept frame per receiver). `Wait(ms)` is bounded by the
  capture timeout (the worker checks its viewer between calls).
- **In snapshot mode the tick's first USABLE frame is kept whatever the worker's decimator says**
  (`snapshot_frame`'s `tick_keep`: `keep()` is still called for the worker's arrival stamp). The
  decimator measures from frame ARRIVAL, so a tick whose receiver answered a few ms faster than the
  last one's read "not due" and kept the receiver (the full stream) alive another frame (the
  real-decimator test saw it at 4 of 6 ticks). An unusable frame leaves the receiver for the next.
- The source builder gets the camera's `PreviewConfig` (`SourceBuilder = fn(&str, &PreviewConfig)`).
- A receiver with no kept frame for `LOST_REBUILD_AFTER_MS` (3 s, `SnapshotGate::stalled`) is
  destroyed and the source ends with an error, so the worker rebuilds it (a fresh find).
- `[preview] snapshot = false` (default true) = the v0.2.35 continuous receiver (created at the
  first call, kept), a rollback without a release.
- The step lives in `preview/ndi_snapshot.rs` (`snapshot_frame`, a child module of
  `ndi_source.rs`, which sits near the ~1000-line budget).
- Logs: `NDI preview source found, snapshot mode ...` at build (+ an INFO when the source has no
  URL: each create resolves the name); `first NDI preview snapshot after a reconnect (receiver
  created at the tick) connect_to_frame_ms=` (INFO once per source, from the 2nd tick: the live
  create-to-frame latency), later ones at debug; a WARN once per source when a receiver needed a
  whole tick period or more to its frame (receivers back to back); **once a minute per source**
  `NDI preview snapshot minute ... receivers_created= frames_kept= receivers_alive_ms= duty_pct=`
  (`MinuteStats`/`MinuteReport`). Equal counts only prove one receiver per kept frame; `duty_pct`
  (share of the minute some receiver was alive; a lost or stalled receiver counts too, in the
  minute it ended) is what the sender's bandwidth follows (100 = the continuous pull). UNVERIFIED live: the senders' cost of a receiver
  create per tick (camera-box re-measures send blocking) and the create latency.
- Tests: `snapshot.rs` unit tests (grid, phase, stagger, minute stats), the `_44` cases in
  `ndi_source_tests.rs` (the fake logs create/destroy, tracks `open`, fails a create on request;
  `snapshot_ticks_with_the_workers_real_decimator_44` asserts no receiver alive between ticks).

### NDI receivers run only while someone watches (shading#19, v0.2.14)
Live strih-pp (v0.2.13, no operator): service 22-23 % of a core = the four NDI receivers (the SDK
decodes the 60 fps proxy, ~5-6 % each, kept frames or not); kiosk WebKit 8-9 % fetching previews
behind OBS (WebKitGTK reports an obscured window `visible`).
- `PreviewStore::on_demand(PREVIEW_DEMAND_MS = 10 s)` holds ONE viewer stamp for the service (a
  visible panel shows every camera): a `preview.jpg` fetch of a camera WITH `ndi_preview`, or
  `POST /api/preview/viewer` (204). `PreviewStore::new()` = always wanted (tools, older tests).
  A wall clock stepped back moves the stamp to the new time (never stretches the window).
- `worker::cycle` builds no source without a viewer; `run_source` checks `wanted` before every
  capture and returns `parked`; a parked worker polls every `PREVIEW_DEMAND_POLL_MS` (250).
  "parked"/"resumed" are logged once per TRANSITION through the camera's `RepeatGate`
  (`park()`/`resume()`), never per cycle; a session that parks inside `cycle` counts too.
- Panel: `behave::preview::tick_action(live, connected, visible, busy)`; a hidden page fetches
  nothing and shows the placeholder (no frozen frame on return). `net::start` posts the viewer
  call every `VIEWER_MS` (2 s) while visible and at once on `visibilitychange` to visible.
- `previewLive` is true only while some client watches (CONTRACT). The kiosk app (camera-box)
  must hide its WebView on GTK `visibility-notify-event` `fully-obscured`, or the kiosk behind
  OBS stays a viewer.
- Since v0.2.15 (shading#34) the receiver requests `UYVY_BGRA` (value 1): the SDK hands over
  its native 4:2:2 instead of converting all 60 frames a second to BGRX (live strih-pp probe, per
  receiver capturing every frame: UYVY 4.5 % vs BGRX 5.9-6.5 % of a core). `convert::uyvy_to_rgb`
  is **video-range BT.709 with repeated chroma**, because that is what the SDK's own BGRX of the
  640x360 proxy is (A/B on the same frame: BT.709 MAE 1.6, BT.601 video 2.4, the old full-range
  BT.601 15.5 with black lifted to RGB 16; interpolated chroma 2.0). An alpha source still
  arrives BGRA. Re-check with a raw-frame probe (python/ctypes `recv_create_v3`, color_format 0
  then 1, the same source back to back) whenever the SDK or the cambox encoder changes. At night
  the cameras show near-black: judge the matrix on a colourful UYVY source (`STREAM-PP (stream)`),
  the range on a camera. Raw frames leave strih-pp by a short `python3 -m http.server` (curl from
  dev1 on 10.76.8.202), not through MCP base64.
- E2E: override `Document.prototype.visibilityState` in an init script and dispatch
  `visibilitychange` (panel-next.spec.js "a visible panel announces its viewer...").

### A preview is shown only while its frame is FRESH — 204, `previewLive`, no frozen frame (issue 808, 3.10.2026)
The panel used to reload an `<img>` at 3 Hz against an endpoint that answered `503` until a frame
existed: with cam1 powered off after a production, Chromium logged a console error every ~1.6 s.
And the store kept the LAST frame forever (nobody clears it when the NDI feed ends), so a stopped
feed stayed on screen frozen as if live.
- **Freshness is a READ decision, never a store clear.** `PreviewFrame::is_fresh(now_ms,
  max_age_ms)` / `PreviewStore::get_fresh` / `is_live`; the raw frame stays for diagnostics.
- **The bound** is `PreviewConfig::max_frame_age_ms()` = max(`PREVIEW_MAX_AGE_FLOOR_MS` 3000,
  `PREVIEW_MAX_AGE_FRAME_PERIODS` 5 × the decimator period, 2 × `capture_timeout_ms`). At the
  defaults the 3 s floor wins. A backward wall-clock step reads as age 0 (live), never an underflow.
- **The endpoint never answers 4xx/5xx for a known camera.** The pure `http::preview_response`:
  - a fresh frame → `200 image/jpeg`;
  - no frame, a stale frame, or a camera without `ndi_preview` → `204 No Content`;
  - an unknown camera id → `404`, the only error status.
  Every known-camera answer is `no-store`. Chromium logs every 4xx/5xx resource load as a console
  error (the E2E gotcha below), so a non-error "no picture" status is the only console-clean shape.
- **`CameraView.preview_live` (`previewLive`, serde default false) gates the panel.** The pump and
  `/api/cameras` read it from the store after the relay polls. `camera_view(cam, state,
  preview_live)` stays pure and never reports a params-only camera live. The issue-1337 immediate
  per-camera push carries the current view's flag over, since the relay does not know the preview.
- **The panel loader** (`web/app.js` `refreshPreviews` / `loadPreview` / `showPreviewPlaceholder`):
  - fetch only while `previewLive` AND the panel has contact (`isConnected`);
  - `fetch(no-store)` → blob → object URL, revoking the previous one; one request in flight per block;
  - a 204 / a failed fetch / a push that turns the feed off → the placeholder, with the `<img>` src
    attribute REMOVED (fires no error event) and the URL revoked.
  - one `AbortController` per block: a fetch is aborted after `PREVIEW_FETCH_TIMEOUT_MS` (2 s) and
    whenever the block drops to its placeholder (an aborted fetch logs nothing in Chromium), and a
    frame that arrives after contact was lost is not painted. A fetch that only TIMED OUT, on a
    feed still live with contact, keeps a frame painted less than `PREVIEW_KEEP_ON_TIMEOUT_MS` (3 s)
    ago (stamped with the monotonic `performance.now()`), so one slow request never flashes "obraz
    sa zastavil", and the freeze stays bounded. `panel.spec.js` pins both: a route that holds the
    first request 8 s (a second must arrive within 6 s, polled every 100 ms -- the default
    `expect.poll` intervals stop before the deadline), and a stall after a frame (the frame survives
    the first timeout, the stopped placeholder follows).
  The placeholder says "NDI preview — čakám…" before any frame and "NDI preview — obraz sa
  zastavil, čakám…" after a live feed stopped. Never point an `<img>` straight at a polled
  endpoint that can answer 4xx/5xx again.
- **A live/stale flip is logged once.** `monitor::preview_transitions` (the issue-1309
  `reach_transitions` model) gives the pump one info line per preview camera that went stale or
  came back, and one for a camera first seen without a frame. A stopped feed leaves the worker on
  quiet capture timeouts, so without it nothing reaches the service log.

### M2 follow-up — cross-platform libndi discovery + provisioning (issue 1157)
The M2 receiver copied `src/ndi.rs`'s `NdiLib::load()` VERBATIM, which is Linux-only (`libndi.so*`
+ `/usr/lib/ndi` etc.). But the SERVICE ships to the strih PC (Windows first), where the NDI
runtime is `Processing.NDI.Lib.x64.dll` at `C:\Program Files\NDI\NDI 6 Tools\Runtime\` (documented
in-repo at `scripts/bundle-state-server.py::DEFAULT_NDI_RUNTIME_DLL`) — so `--features ndi` could
never load on its own ship target.
- **Discovery is now a PURE, default-feature module** `bkshading/service/src/preview/ndi_paths.rs`
  (unit-tested WITHOUT libndi, mirroring the `convert.rs` split): `NdiOs {Linux,Windows,Macos}`
  as an INPUT (not `cfg!`) so every OS's candidate set is tested on the Linux runner. The
  `NdiLib::load_uncached()` loader (reached only via the process-shared `NdiLib::shared()`)
  now consumes `ndi_search_candidates(current_ndi_os(), |k| std::env::var(k).ok())` (env dirs →
  per-OS well-known dirs → bare-name dynamic-linker fallback) instead of a hard-coded Linux list.
  Tests live in `service/tests/it/preview.rs` (run in the default-feature `bkshading` CI test).
- **CI compiles + verifies the feature on BOTH ship targets.** Since issue 1157 made `ndi` the
  DEFAULT service build (below), the PLAIN default-feature steps carry the real-ndi coverage: the
  `bkshading` job's `cargo clippy/test -p bkshading` compile+run the ndi path on Linux, and
  `bkshading-windows`'s `cargo check -p bkshading` compiles it on the strih Windows target. The two
  previously-explicit `--features ndi` clippy/test steps were REPURPOSED to `--no-default-features`
  so the stub (libndi-free) path stays proven and can't bit-rot; the RELEASE/deploy builds keep
  `--features ndi` written explicitly (it now equals the default, kept for intent/deploy-shape
  clarity + to satisfy `test_bkshading_deploy_relay_808.py`). `test_bkshading_ndi_default_1157.py`
  pins the default-includes-ndi decision + the `--no-default-features` CI coverage (tomllib + yaml,
  no cargo).
- **Provisioning/verify:** `scripts/bkshading-provision-ndi.sh` (+ source-only pure helper
  `scripts/lib/bkshading-ndi-runtime.sh`) — idempotent, fail-loud, enable-only. Linux `--check`
  verifies discovery / `--install` delegates to `vendor/distroav/CI/libndi-get.sh`; Windows reports
  the documented DLL path. `tests/python/test_bkshading_ndi_provision_1157.py` cross-checks the shell
  dirs/names + the Windows DLL AGAINST `ndi_paths.rs` so the two lists cannot drift.
- **STILL the rig-verify half (supervisor, live):** run the strih service `--features ndi` against a
  live cambox NDI source + confirm the 4+4 preview updates, and confirm the 1 remaining M2 SDK
  deferral (full FourCC coverage of the real low-bandwidth stream). The refcounting one —
  per-source init/destroy across a reconnect — is RESOLVED IN CODE (issue 808, 2026-08-23):
  `preview/shared_runtime.rs` is a pure default-feature keep-alive slot (`SharedRuntime<T>`,
  const-init static; load-once for the process lifetime, failed load never cached) and
  `ndi_source.rs` acquires the runtime ONLY through `NdiLib::shared()` — a per-connect load
  would let one camera's reconnect run the process-GLOBAL `NDIlib_destroy()` under every other
  live receiver (the worker drops its source before every backoff). Deliberately keep-alive, NOT
  a destroy-on-last-drop Weak pool: with a single preview camera the worker's drop-before-backoff
  would otherwise cycle full SDK destroy→init every ~2 s while the feed is down. Structural pins +
  behavior tests live in `service/tests/it/preview.rs` (default features).
  The 3rd — the color-format meaning vs the installed header — is
  RESOLVED (#808 SBC lane): value 0 is `BGRX_BGRA` per `Processing.NDI.Recv.h`, so the misnamed
  constant was renamed `COLOR_FORMAT_UYVY_BGRA` → `COLOR_FORMAT_BGRX_BGRA` (behaviour unchanged; since
  shading#34 the request IS `UYVY_BGRA` = 1, on purpose; the
  same harmless mislabel still stands in the main display path `src/ndi.rs`, a separate subsystem).
  Task 4 (make `--features ndi` the default build, or keep opt-in) is RESOLVED — owner decision
  2026-08-24 (issue 1157 comment 5393834171, možnosť 1; features-default-on rule): **`ndi` is now
  the DEFAULT bkshading service build** (`bkshading/service/Cargo.toml` `[features] default =
  ["ndi"]`). The appliance crate is byte-untouched (separate workspace member; appliance CI runs
  cargo at the root without `--workspace`/`-p bkshading`). libloading stays an optional dep
  activated by the default feature — a RUNTIME dynamic load, so the default build still compiles on
  CI with no libndi. **Graceful degrade on a libndi-less host:** with ndi default,
  `source::build_default_source` always builds the real `NdiPreviewSource` (never a stub fallback);
  a missing runtime bails from `ndi_source::load_uncached()` with a platform-neutral message
  (`"NDI runtime not found (install the NDI SDK / NDI Tools, or set NDI_RUNTIME_DIR_V6); ..."`),
  and `worker::run_forever` logs it as a `tracing::warn!` (cam+source+error) then backs off and
  retries forever — fail-loud, non-crashing, no silent stub. **libndi provisioning on the strih
  service host + the live end-to-end verify against a cambox NDI source remain the supervisor's rig
  steps.**


## Camera fps ↔ box grab-mode sync (issue 809)
The camera FRAME-RATE get/set ALREADY EXISTS from M1 — do NOT add a new message pair. It flows
through the general shading path: `ShadingParams.fps100` (PROJECT fps = d006, already x100) +
`sensor_fps100` (OFF-SPEED fps = d007 x100) on the GET side, and `SetRequest.fps` →
`read::plan_writes` → gphoto2 `d006 = fps*100` (a listed choice only) on the SET side; the relay
reads d006/d007 in `read_state`, `RelayState.fps_supported` reports whether d006 is exposed and
`CameraCaps.fps_choices` carries its choice list. The d006/d007 meaning was swapped until issue 1402
(next subsection). #809 added only the grab-mode SYNC LAYER on top of that (duplicating the get/set
would break the one-source-of-truth the owner flagged in the MVP):
- proto: `FpsSync {Unknown,Synced,Mismatch}` + pure `FpsSync::classify(camera_fps100, grab_fps)`
  (kebab-case wire: `"unknown"/"synced"/"mismatch"`); `CameraView` gains `grab_fps` + `fps_sync`.
- service: `CameraConfig.grab_fps: Option<i64>` (per-camera box grab mode, `60` for cam1); the
  aggregator computes `fps_sync` in the pure `camera_view` (CI-tested in `service/tests/it/service.rs`).
- web panel: shows the grab fps, a mismatch warning, and an EXPLICIT per-camera "align to grab"
  button that issues the existing `SetRequest.fps`. NEVER an auto-write — a camera-side format
  change can interrupt recording (owner constraint); the button lives only in the click handler,
  never in `updateBlock` (which runs every poll). Test `test_app_js_align_button_...` pins that.
  Since issue 1402 the button is offered only when `CameraView.fpsAlignSettable` is set (below).
- The sync compares the PROJECT fps (d006), NOT the off-speed fps (d007): d006 is exactly what the
  align write changes and what the camera's HDMI output follows; `sensor_fps100` stays an off-speed
  diagnostic.
- `grab_fps` is a plain integer for now (the rig is integer-genlock 60). A fractional NTSC grab
  (59.94/29.97) would classify Mismatch against an integer and needs a new representation — deferred
  scope, not a bug. Deriving grab from the box's live capture_fps (vs a static config field) is the
  follow-up.

### d006 = the PROJECT fps, d007 = the OFF-SPEED fps, on every BMPCC in the fleet (issue 1402, 4.10.2026)
The owner saw cam3 (the Pocket 6K on handheld-1) show `fps 50.00` and the issue-809 warning
`kamera 50.00 ≠ grab 60` with the "Zosúladiť s grab (60)" button, while the camera ran 60. The MVP
mapping had the two frame-rate properties swapped. Live `gphoto2 --get-config d006 --get-config d007`
on both bodies:

| body | d006 (MENU, x100) | d007 (RANGE 5..60, plain) |
|---|---|---|
| Pocket 6K, handheld-1 (cam3 block) | Current 6000 | Current 50 |
| Pocket 4K, cam1 | Current 6000 | Current 60 |

Both list the same d006 choices `8, 2398, 2400, 2500, 2997, 3000, 5000, 5994`. `8` is a non-rate
entry, and **the current `6000` is NOT a choice**. The swap stayed invisible while both properties
read the same rate. The old fps-test fixtures (d006 `2500`, d007 `25`) read the same either way
round, so the proto `mapping.rs` fixtures and the relay `FakeRunner` now carry DIFFERENT currents
(project 25.00, off-speed 50). `relay/tests/burst_1337.rs` keeps 2500/25: no fps test reads it.

- **The ONE shared mapping (`bkshading/proto`), per the main's design 5979166692:**
  - `fps100` = d006 Current. It drives the shutter angle <-> denominator conversion and the
    issue-809 comparison. No d006 → `None`, never the off-speed rate; the conversion then runs at
    `DEFAULT_FPS100` for that cycle.
  - `sensorFps100` = d007 Current x100, a diagnostic only.
  - `caps.fpsChoices` = the d006 list verbatim (`parse_fps100_choices`, the `8` kept).
  - `caps.fpsMin`/`fpsMax` stay the off-speed d007 RANGE bounds.
  - `RawConfigs.project_fps` holds the d006 block and `sensor_fps` the d007 block. `read_raw`
    destructures them from `CORE_CONFIG_KEYS` order.
- **`fps_settable(choices, wanted_fps100)`** (`mapping.rs`) = d006 present AND `wanted` is EXACTLY a
  listed choice. It is the one rule behind both the relay's write and the service's offer.
- **The `fps` write sets d006 to exactly `fps*100`, only for a listed choice.** Anything else, `60`
  included, makes `plan_writes` refuse the WHOLE request with the named `FpsNotSettable` error
  (`fps-not-settable: fps 60 (6000 x100) is not one of the camera's d006 project-fps choices [8,
  2398, …] …`) before anything is planned. It is never rounded to a neighbour (`5994`) and never
  redirected to d007.
  - The relay answers it **422** (`http::set_error_status`); a gphoto2 failure stays 502. The
    service logs the relay body and answers the panel 502.
  - A refused SET inside an open write-burst keeps the burst plan; one that would have OPENED the
    burst drops the basis read for it.
  - It never drops other clients' queued SETs (only a real camera error aborts the FIFO).
- **The project fps goes first; the shutter angle converts at the rate the camera then runs**
  (review rounds 1-2). `plan_writes` plans d006 BEFORE every other value. `d002` is the shutter
  ANGLE, so a `shutter` in the same request converts at the new rate and arrives while the camera
  already runs it. An accepted `fps` write also updates the write-burst plan's `fps100` for the
  rest of the burst. Whether a BMPCC keeps the angle or the speed across a rate change is NOT
  verified; with d006 first it does not matter.
- **The panel offers "Zosúladiť s grab" only when `CameraView.fpsAlignSettable`** (`fpsAlignSettable`,
  serde default false). The service sets it from the same `fps_settable` with `grab*100` and the
  relay's `caps.fpsChoices`. With the camera at 6000 and the grab at 60 there is no mismatch, so no
  button. A camera at 50.00 against a 60 grab warns but gets no button, because 6000 is not a
  choice: the 60 project rate is set on the camera itself, by design (approach 3 of the design, a
  raw unlisted write, is refused until a bench test proves it). An older relay without `fpsChoices`
  never gets the button.
- **Tests** (both real choice lists, the 6000-not-listed case, the `8` entry, and every integer fps
  0..=240 → only 24/25/30/50 written):
  - `proto/tests/fps_d006_1402.rs`;
  - the 1402 cases in `relay/tests/relay.rs` and `service/tests/it/service.rs`;
  - the panel Playwright test `the align-to-grab button is offered only for a grab the camera lists`;
  - `test_app_js_align_button_offered_only_for_a_listed_grab_1402`.
- **The E2E test-camera step follows the same mapping** (issue 1402 follow-up, design 5991648511):
  `scripts/camera_test_settings.py` (issue 1371) reads `d006` (x100) as its project fps, for the
  shutter `1/N s` LOG line only (never set), and no longer reads `d007`. A production-exposure
  snapshot saved before the switch carries a whole-fps `context.d007`, read only when `d006` is
  absent (LEGACY). Detail: `.claude/rules/camera-test-settings.md`.
- **Deploy + read-back (supervisor; any order is safe):**
  - Why any order is safe: a new relay refuses a `60` write from an old panel (422), and a new
    service offers no button to an old relay (no `fpsChoices`).
  - Every relay deploy is rig-busy gated and restores the relay's previous state.
  1. **handheld-1 (cam3 block)**: `scripts/bkshading-deploy-relay.sh --host <handheld-1> --arch arm64`
     (the arm64 SBC path, `bkshading-sbc.md`). Read back
     `curl -s http://handheld-1.lan:8771/api/state`: `params.fps100 = 6000`,
     `params.sensorFps100 = 5000`, `caps.fpsChoices = [8,2398,2400,2500,2997,3000,5000,5994]`.
  2. **cam1, cam2 cambox relays**: `scripts/bkshading-deploy-relay.sh --host <cam>`, only outside a
     production and NEVER while an E2E holds the rig lease (read
     `http://10.77.9.200:8890/rig-lease.json` first; no relay touch while it is held). In rig TEST mode
     the relay on the source box and cam2 is stopped+disabled (issue 1311), and the deploy keeps it
     stopped. Read cam1 back when its relay runs (EVENT mode, outside a production):
     `params.fps100 = 6000`, `params.sensorFps100 = 6000`.
  3. **The service on strih-snv**: the issue-1353 path (the `bkshading-service-linux-amd64` artifact,
     `setup-strih.sh` step 16c or the binary placed by hand, `systemctl restart bkshading-service`).
     Then check `/api/version` and the panel DOM version. The cam3 block shows `fps 60.00`, no
     `kamera … ≠ grab` warning and no "Zosúladiť s grab" button.


## Relay focus-distance exposure + the honest focus/exposure-MODE constraint (issue 1238)
The relay's `/api/state` now reports the camera's **manual focus DISTANCE** as
`ShadingParams.focus_distance: Option<i64>` (camelCase `focusDistance`), read from gphoto2
`d003` (`FOCUS_DISTANCE_KEY` in `transport.rs`), parsed by the existing pure `current_i64` in
`read.rs::params_and_caps`. It rides the SAME issue-1229 coalesced/min-interval-floored read
cycle as the seven shading keys (one extra `--get-config` per throttled read — never a
per-request read, never a second cadence) and is read **best-effort** (`get_config(...).
unwrap_or_default()`): unlike the core exposure trio (iso/f-number/d002 use `?`), a missing
`d003` degrades to `None` and must NOT suppress the essential shading state. READ-ONLY by
design — never in `SetRequest`/`plan_writes` (a precaution; since v0.2.40 autofocus
has its own route, shading#74). Wire
compat: `#[serde(default)]` (missing → `None`) + no `deny_unknown_fields` (an older reader
ignores the new key), so relay/service/panel interoperate across versions with no other edit.

- **The BMPCC PTP space exposes NO focus-MODE (AF/MF) selector and NO auto/manual
  exposure-MODE (program) selector — this is a hardware fact, not a gap in our code.** Verified
  against the authoritative TalOrg BMPCC-over-PTP control-point list
  (https://www.tal.org/tutorials/blackmagic-pocket-cinema-camera-usb-control-over-ptp) + the MVP
  `mapping.rs` "Verified PTP facts". The documented properties are `iso`, `f-number`, and
  `d001`(unknown RANGE 30–5000), `d002`(shutter angle), **`d003`(manual focus DISTANCE)**,
  `d004`(WB Kelvin), `d005`(tint), `d006`(PROJECT fps x100, MENU), `d007`(OFF-SPEED fps,
  RANGE 5..60) — this list, taken from the MVP mapping, had d006/d007 swapped until issue 1402
  corrected it from live reads of both bodies,
  `d008`(unknown MENU 2/0), `d009`(unknown ro 0), `d00a`(unknown ro 0). The standard PTP
  `focusmode`(0x500A)/`expprogram`(0x500E) are absent. So `d003` distance is the ONLY honest
  focus signal — its presence confirms manual focus control is reachable, and a value that is
  STABLE across reads is a no-AF-hunt proxy; there is no honest way to report a focus/exposure
  MODE flag. **Cache caveat for the consumer (issue 1229):** two `/api/state` samples within the
  relay's `min_read_interval_ms` floor (default 10 s) return the SAME cached snapshot and
  `RelayState` has no read-timestamp/cycle id, so a stability-based no-hunt check MUST space its
  samples further apart than the floor (or add a `readAtMs`/cycle field to `RelayState` first) —
  a naive "changed between two quick polls?" check would always read "stable".
- **Do NOT fabricate a `focusMode`/`exposureMode` field.** An explicit absent field with this
  documented meaning beats a permanently-`null` field reading a key the BMPCC does not implement,
  and asserting `d008 = exposure mode` (or any undiscovered d-code) without the live camera is the
  fabrication the LOUD-UNKNOWN doctrine bans.
- **Rig-discovery follow-up (supervisor step, needs the live-cabled BMPCC):** `d001`/`d008`/
  `d009`/`d00a` are undiscovered and MIGHT hold a mode flag. To identify one: `gphoto2
  --get-config d001` (…d008/d009/d00a) while toggling the camera's Auto Exposure / focus menu and
  observing which value changes. If a mode d-code is found, add it exactly like `focus_distance`
  (a new `RawConfigs` field + `FOCUS_DISTANCE_KEY`-style const + a `ShadingParams` field, read
  best-effort). Until then, no mode field exists — by design.
- **Consumer wiring landed (issue 1238, follow-up lane).** The issue-1237 `[0/8]` preflight
  (`scripts/lib/bkshading-preflight.sh`) now reads `params.focusDistance` via
  `bkshading_preflight_state_focus_distance` and, when the relay reports a value this cycle,
  prints ONE new informational REPORT-ONLY line (`bkshading_preflight_focus_distance_message`,
  `d003=<value>`) — never phrased as satisfying the #220 "FOCUS: MANUAL" checklist item, since
  presence only confirms manual focus control is reachable (the stability-across-reads no-hunt
  proxy above still needs samples spaced beyond the issue-1229 read floor; the preflight's single
  `curl` per E2E run does not attempt that). Absent/null `focusDistance` prints nothing new — the
  behavior from before this ticket is preserved exactly. The honest
  `bkshading_preflight_focus_note_message` NOTE (FOCUS-MODE / auto-manual EXPOSURE-MODE are
  hardware-unexposed) is printed UNCONDITIONALLY either way — a present distance never makes the
  MODE knowable. Live BMPCC verification of the printed `d003=` value against the physical lens
  ring is a supervisor rig step (needs the camera cabled to a relay box), not a code-lane task.


## SBC / handheld provisioning → `.claude/rules/bkshading-sbc.md`
The handheld SBC (the device-agnostic zero-class arm64 board, the reused relay unit, the read-only
root from the shared `scripts/lib/ro-root.sh` canon, the arm64 relay deploy that reads the target's
root, the supervisor bench checklist) lives in its own rule. It auto-loads on the SBC scripts,
`scripts/lib/ro-root.sh` and the relay deploy.


## Service DEPLOY path onto strih (Windows) — issue 808 (repeatable, mirrors the relay canon)

**Retired default (issue 1317 part 3):** the Windows strih PC this section targets is GONE (M4
cut-over); the service now runs on the Linux strih-snv as a systemd unit (the issue-1353 section
below). `bkshading-deploy-service.sh` therefore has NO default `--host` (it used to be 10.77.9.202,
now strih-snv's address) and refuses a linux-genlock fleet address via `obs_fleet_refuse_linux_target`,
naming `setup-strih.sh` step 16c. It stays usable for an explicit Windows box.

The `bkshading-windows` CI job release-builds + uploads the deployable service as
`bkshading-windows-amd64` (`target/release/bkshading.exe`). The repeatable deploy of THAT onto strih
is `scripts/bkshading-deploy-service.sh` (dev1 orchestrator) + `scripts/bkshading-install-service.ps1`
(on-box installer) + the pure-invariant lib `scripts/lib/bkshading-deploy-service-runtime.sh` — the
ONE source of truth for the artifact name, exe, install dir (`C:\bkshading`), config filename, task
name (`bkshading-service`), port (`8770` == `config.rs` `default_bind`), and keep-alive cadence, so
CI / the .sh / the .ps1 cannot drift (`tests/python/test_bkshading_deploy_service_808.py` cross-checks).

- **Transport = the recordings-retention style:** `scp -O` the exe + config seed + installer to the
  box, then run the installer via `powershell -NoProfile -ExecutionPolicy Bypass -File` — NEVER a
  nested `powershell -Command` over ssh. DRY-RUN is the DEFAULT for BOTH the `.sh` and the `.ps1`;
  `--execute` / `-Execute` performs the mutating half. The `.sh` DRY-RUN touches nothing remote.
- **Keep-alive, NOT Task Scheduler RestartCount:** Task Scheduler has no real Restart=on-failure for
  a long-lived process, so the installer registers ONE task with two triggers (AtLogOn + a repetition
  every N min) whose action re-runs the DEPLOYED installer `-KeepAlive -Execute` — the idempotent
  check-and-relaunch idiom (obs-self-heal / avsync-keepalive, `.claude/rules/avsync-monitoring.md`).
  The `-KeepAlive` pass matches the running service by its EXACT `ExecutablePath` (never a bare
  process name — the avsync gotcha) and relaunches via `Start-Process ... --config <toml>` if absent.
- **Config is seeded ONLY IF absent** (`bkshading.example.toml` -> `bkshading.toml`) — a redeploy
  never clobbers an operator-tuned config. The service config carries NO credential (pure camera
  list + bind + `[preview]`), so nothing secret is ever written by the deploy. The `.ps1` is pure
  ASCII (scp'd → non-UTF-8 codepage on the box, `.claude/rules/recordings-retention.md`).
- **Two verify gotchas hardened by the #808 review (reusable for ANY Windows-service deploy here):**
  (1) the port check must confirm the LISTENER'S OWNER, not just that *something* listens — resolve
  `(Get-NetTCPConnection -LocalPort N -State Listen).OwningProcess` → that process's `ExecutablePath`
  and require it be the DEPLOYED exe; a bare "port N is Listening" false-greens when a stale/foreign
  instance (e.g. the manual `C:\stage-bkshading` from #1157) holds the port while the new exe fails to
  bind. Pair it with an install-time **by-NAME** stop (migration off the manual stage) while the
  steady-state keep-alive pass keeps the EXACT-path match. (2) byte-verify the scp'd exe:
  local `sha256sum` vs remote `certutil -hashfile <path> SHA256` (line 2 is the hash — strip
  whitespace, lowercase; empty side = mismatch), mirroring the relay sibling — a truncated scp is
  otherwise caught only by scp's exit code.
- **UNVERIFIED (supervisor rig step):** the LIVE `--execute` install against strih (scp +
  `Register-ScheduledTask` + `:8770` verify) + confirming the panel is up — done from a session with
  win-strih MCP / rig access, not an isolated worktree lane. This complements the deferred libndi
  provisioning + live NDI-preview verify already noted above.


## Service DEPLOY path onto strih (Linux notebook strih-snv) — issue 1353 (the post-M4 sibling of the Windows path)

Post-M4 the notebook IS the strih, so the service is PROVISIONED (not "deployed" ad-hoc) as a systemd
unit — the `setup-strih.sh` / `verify-strih.sh` / `strih-provision.sh` machinery, not a bespoke
orchestrator. The `bkshading` **Linux** CI job (`.github/workflows/ci.yml`, "bkshading service + relay
(issue 808)") uploads `bkshading-service-linux-amd64` (the service binary + `bkshading/service/web/`,
staged into one flat dir), the artifact NAME single-sourced in `scripts/lib/strih-provision.sh`
**`strih_bkshading_artifact_name`** (the strih sibling of the Windows `bkshading-windows-amd64` canon).
Pieces: three pure printers (`strih_bkshading_artifact_name` / `strih_bkshading_unit_text` /
`strih_bkshading_config_text`), the committed `systemd/bkshading-service.service` (byte-identical to
the printer — parity-tested), `setup-strih.sh` step **"16c"** (lettered, TOTAL_STEPS stays 17), and
`verify-strih.sh` item 31. Tests: `tests/strih_provision_pure_functions.rs` (source-and-call + anchors).

- **The panel web assets are EMBEDDED in the binary** (since v0.2.10 the Leptos dist via rust-embed
  `http::PanelAssets`; before it `include_str!("../web/index.html")` …), so the service is
  SELF-CONTAINED — the unit + verify depend only on the binary + its `:8770` listener + `/api/version`,
  never a filesystem `web/`. This is why the Windows canon ships `bkshading.exe` ALONE. The Linux
  artifact + install still carry `web/` beside the binary (design wording) as a panel-source copy, but
  do NOT assume it is required at runtime, and do not add a unit dependency on it.
- **NO cambox relay repoint is needed to migrate the service to another strih.** The SERVICE still
  connects OUT to each relay on :8771. Since issue 1431 the cambox relay also ANNOUNCES itself to
  `strih.lan` (its relay.env carries `CAMERA_BOX_CAPTURE_FPS`, `BKSHADING_REGISTER_URL` and
  `BKSHADING_RELAY_ID`), so the address the service dials comes from that registration, else the
  block's `fallback_address`. Moving the service host means pointing the `strih.lan` record at it,
  nothing on the boxes.
- **Config seeded ONLY IF absent** (`[ ! -f /etc/bkshading/bkshading.toml ]`, the `projector.json`
  precedent) from `strih_bkshading_config_text` (pinned from the canonical
  `bkshading/service/bkshading.example.toml` — the schema the Windows config was itself seeded from,
  since a live read of `C:\bkshading\bkshading.toml` needs the Windows PC ON). No secret in the config.
- **`systemctl enable` ONLY — never start from the installer** (the SUPERVISOR deploys the running
  service; the Windows service is the fallback until the owner accepts). So **`verify-strih.sh` must
  NOT hard-FAIL an enabled-but-INACTIVE unit** — grade it like the `intercom-hub`/`janus` enable-only
  items (report-only `note` on inactive; the unit-file ABSENT is a hard FAIL; an ACTIVE unit is
  asserted HARD). The active check is the same "confirm the LISTENER'S OWNER" rule as Windows: the
  `:8770` owner (via `ss -tlnp`) must be the `bkshading` binary AND `/api/version` must answer.
- **GOTCHA — `/api/state` is the RELAY's endpoint, not the SERVICE's** (live 23.9.2026): the relay
  (cambox `:8771`) and the intercom hub (`:8790`) serve `GET /api/state`; the service router
  (`bkshading/service/src/http.rs`) serves `/api/version`, `/api/cameras`, the panel assets and `/ws`,
  so `:8770/api/state` is 404. verify item 31 first probed `/api/state` and graded a healthy running
  service FAIL "silent"; `tests/strih_provision_pure_functions.rs` now parses the router and requires
  the probed path to be one of its routes. Any new service health probe: pick a route from the router.
- **GOTCHA — the `ss -tlnp` owner-extraction trailing-quote trap** (`strih_bkshading_listener_owner`):
  `grep -oE 'users:\(\("[^"]+"'` captures the CLOSING quote too (`users:(("bkshading"`), so a naive
  `sed -E 's/.*\("//'` leaves `bkshading"` and `[ owner = bkshading ]` is ALWAYS false — a healthy
  service graded unhealthy (it fails SAFE, never false-green, but the active-health check becomes
  unpassable). The parse MUST capture-group: `sed -E 's/.*\("([^"]+)".*/\1/'`. It is a pure fn so it
  has a regression test; any similar `users:((...))` owner parse needs the capture group.
- **Artifact fetch in step 16c:** a pre-staged dir override `STRIH_LX_BKSHADING_SRC` (the step-4
  `STRIH_LX_BUNDLE_SRC` precedent) is tried first, else `GH_TOKEN` fetches the artifact via the GitHub
  **artifacts API** (list `?name=<art>` → `archive_download_url` → curl the zip → `python3 zipfile`
  extract); a token WITHOUT `actions:read` → empty URL → warn (supervisor pre-stages or places the
  binary). The install is robust to any zip nesting (`find -type f -name bkshading` / `-type d -name
  web`). The bundle-state step-9 curl+`GH_TOKEN` is the raw-FILE precedent; a CI artifact needs the
  artifacts API, not the raw endpoint.
- **UNVERIFIED (supervisor rig steps):** the LIVE `setup-strih.sh` run on strih-snv (10.77.9.202) +
  `verify-strih.sh` green + STARTING the service (`systemctl start bkshading-service`) + the owner's
  panel acceptance on `http://strih.lan:8770/` (development = one camera on cam1) with the PC off.


## E2E harness must PAUSE the relay on the two measurement-critical camboxes (issue 808, live evidence)

The relay is a fleet-standby service — owner directive: it runs on EVERY cambox so any camera can
be shaded on demand — but its gphoto2 USB-PTP polling causally degrades the E2E harness's own
measurement quality on the two boxes it needs to trust most: the SOURCE camera (USB-bus
contention with the physical camera's Cam Link 4K capture device — cam1 measured 58.3-58.9 fps vs
a healthy 60.0, confirmed by stop/start isolation) and cam2/painter (a 3-core box already running
camera-box RT + the painter, where the extra CPU/jitter correlates with worse dual-QR window
quality — 2/2 clean relay-off vs 4/5 over-tolerance relay-on). Evidence: issue 808 comments
2026-08-29T09:59:31Z / 2026-08-29T15:54:47Z. If you ever see a mysteriously degraded/dropped-frame
E2E run and a camera happens to be physically cabled to a cambox at the time, check
`systemctl is-active bkshading-relay` on the SOURCE box and cam2 first — it is a known, already-
mitigated contention source, not a mystery regression in camera-box/genlock code.

- **The fix is `scripts/lib/bkshading-e2e-pause.sh`** (mirrors the sibling
  `bkshading-preflight.sh` split: pure remote-text builders + a fail-safe pure parser + two thin
  ssh orchestrators). `scripts/recording-e2e.sh` pauses (`systemctl stop`) the relay on the
  run-resolved `$CAM1_IP` (the SOURCE camera, whichever of cam1/cam3/cam4/cam5/cam6 was selected)
  and `$PAINTER_IP` (cam2) right after the existing `bkshading_preflight_report` call, recording
  each box's PRIOR active state; `cleanup()` restores it at the very end, but ONLY on a box where
  the pause step found it genuinely active beforehand — a box the operator deliberately silenced
  (e.g. via the interim manual `systemctl stop`) is never woken back up by a run.
- **Do not conflate this with the M3 preflight check** (`scripts/lib/bkshading-preflight.sh`,
  automated shutter-checklist WARNING) — that reads the camera's state; this pauses the relay
  process entirely, and both run back-to-back at `[0/8]`.
- **This is deliberately its OWN, dedicated ssh call — never spliced into the existing
  `CAMBOX_PARALLEL_*` device-restore group** in `cleanup()` (`cambox_parallel_retry_failed`'s own
  retry command is camera-box-specific and would be wrong to apply to a bkshading-relay-only
  restore). It runs LAST in `cleanup()`, after the `#684`-class FINAL camera-box.service verify,
  so this non-safety-critical restore never delays the safety-critical device-restore phase.

### The CANCELLED-run case — a persistent ON-BOX marker, not just the in-memory was-active var (issue 1278)

**The pause/restore pair above has a gap the runner's own kill semantics create: a CANCELLED (`gh
run cancel`) or otherwise KILLED run never reaches its restore call at all.** `_bksh_was_active`
(and the `$BKSH_PAUSE_*_WAS_ACTIVE` vars that carry it) live ONLY in the memory of the ONE
`recording-e2e.sh` process running that attempt — the runner kills the process tree SECONDS after
a cancel, while `cleanup()`'s own device-restore phase (which must run BEFORE the bkshading
restore, per the ordering rule above) takes MINUTES. Live incident (2026-09-02, run 33640143227):
attempt 2's `[0/8]` pause found the relay active on cam1+cam2 and stopped it, was cancelled with
no `[cleanup]` line ever printed; attempt 3's OWN pause then found the unit already `inactive`
(from attempt 2's stop) with no way to know that was OUR doing, read the fail-safe default
was-active=0, and — correctly per its OWN inputs — left it stopped. Net: both boxes sat silently
shading-dead for 76 minutes until a human noticed and ran `systemctl start` by hand.

- **The fix: a persistent marker file ON THE BOX**, `/run/bkshading-e2e-paused` (tmpfs — writable
  even on the cambox's read-only rootfs; vanishes on reboot, after which the `enabled` relay unit
  starts on its own anyway). ONE source of truth: `bkshading_e2e_pause_marker_path` (default
  `/run/bkshading-e2e-paused`, overridable via `BKSHADING_E2E_PAUSE_MARKER` for testing),
  consumed by BOTH `bkshading_e2e_pause_stop_cmds` and `bkshading_e2e_pause_restore_cmds`.
- **`bkshading_e2e_pause_stop_cmds` now treats EITHER `systemctl is-active` OR an already-existing
  marker file as was-active=1** — a marker still on disk means a PRIOR run paused the relay and
  never got to restore it, so THIS run must (and does) report was-active=1 and takes over the
  restore obligation. When was-active becomes 1, the marker is written BEFORE `systemctl stop` —
  so a run killed between the write and the stop still leaves the marker behind for the next run.
- **`bkshading_e2e_pause_restore_cmds`'s "1" branch clears the marker ONLY in the SUCCESS path**,
  after `systemctl is-active` has actually confirmed the relay came back up — the pre-existing
  WARNING/failure branch (unit never comes back active) deliberately LEAVES the marker in place,
  so a genuinely-failed restore is retried by a LATER run's pause step (or a future watchdog)
  instead of the marker being lost and the relay staying silently dead forever. The "0" (no-op)
  branch is untouched — an operator's deliberate manual stop, WITH NO UNRESOLVED E2E-CAUSED
  MARKER ON THE BOX (unit already inactive, no marker), is still never woken back up by a run,
  exactly the pre-existing #808 guarantee. **Precision caveat (review finding):** the marker
  itself can't distinguish "we still owe a restore" from "the operator separately silenced it in
  that same window" — if an earlier CANCELLED run's marker is still on disk when an operator
  independently `systemctl stop`s the relay by hand, the NEXT run's restore will re-activate it
  against that fresh manual intent (a narrow coincidence-window residual, not a regression: the
  pre-1278 code had no better answer here either — it just silently left the relay broken).
- **No `scripts/recording-e2e.sh` edit at all** — the whole fix lives in the sourced lib (the #675
  pattern); both existing anchored call sites (the `[0/8]` pause + both cleanup/temp-trap restore
  calls) stay byte-identical. Tests: `tests/harness_bkshading_e2e_pause_808.rs` — pure builder/
  parser assertions for the marker existence-check + write-before-stop ordering + marker-clearing-
  only-on-success, PLUS two full functional simulations (a fake `systemctl` + a fake unit-state
  file, driven through the REAL stop_cmds/restore_cmds/parse_state) reproducing the exact live
  incident sequence (pause→cancel→pause-again reads was-active=1 via the marker→restore succeeds→
  marker cleared) and its negative companion (no marker + already-inactive unit stays was-active=0,
  restore stays a no-op, no marker ever created).
- **Not done here (optional per the ticket, not required for the fix): a dev1 watchdog that
  notices a stale marker with no live E2E run holding the rig lease and restores it proactively.**
  The marker alone already closes the 76-minute silent-dead window down to "the NEXT E2E run" —
  a watchdog would shrink it further for the case where no E2E runs again soon, but is deliberately
  out of scope for this fix (the ticket names it optional).


## The relay lifecycle is EVENT-ONLY on the rig — `rig-mode.sh test` stops+disables it, `event` starts it (issue 1311)

**Two boot sticks died in 24h (cam1 13.9., cam2 14.9.) on exactly the two boxes with a shading
camera on the SAME USB3 root hub as the boot stick** (issue 1309/1311 Finding 1/2): a consumer
896 mA SanDisk + a 512 mA Cam Link grabber + a 144 mA+ BMPCC PTP camera share one mini-PC 5 V rail,
and every relay start/stop is a PTP-session power change on that hub. Owner ruling
(14.9.2026): „nie nemas nic co by moholo odpalit disk skusat" — pursue it PASSIVELY, and remove
the software provocations. During DEVELOPMENT the shading panel is not needed, so the relay has no
business running (and polling the shared bus) while measurements run.

- **`rig-mode.sh test` STOPS + DISABLES `bkshading-relay`; `rig-mode.sh event` ENABLES + STARTS it**
  — via `scripts/lib/bkshading-relay-mode.sh` (`bkshading_relay_mode_apply <test|event> <cam_pw>
  <label=ip>…`), an additive sourced-helper call in `do_test`/`do_event` (no anchored `rig-mode.sh`
  line edited, the additive pattern). The roster is DERIVED, not a literal list: the same two boxes
  the issue-808 E2E pause + `EVENT_ASSERT_TARGETS` use — the resolved source box
  (`${RIG_SOURCE_BOX}=$RIG_SOURCE_IP`) + `cam2=$PAINTER_IP`. The unit name is the ONE source of
  truth `bkshading_relay_unit_name` (from `bkshading-relay-runtime.sh`). Every systemctl line is
  `|| true`-tolerant and the ssh loop tries every box. A box whose state did not land (unreachable,
  persist not landed, or since issue 1407 a root that did not close read-only) makes the apply
  return non-zero, and rig-mode RECORDS that rc: it warns by name, runs every remaining step of the
  switch (EVENT's burn-OFF, mapping and contract; TEST's painter steps) and exits non-zero at the
  end, naming the box and its writers (the issue-868 pattern, `.claude/rules/ro-window.md`).
- **This makes the issue-808 E2E pause/restore a TRUE no-op in TEST mode:** with the relay already
  stopped+disabled, `bkshading_e2e_pause_stop_cmds` reads `systemctl is-active`=false AND (in steady
  state) no `/run/bkshading-e2e-paused` marker → `was-active=0` → `bkshading_e2e_pause_restore_cmds`
  takes its `true # leave it stopped` branch → toggles nothing. No change to
  `bkshading-e2e-pause.sh` was needed; verify that path STAYS a no-op if either lib changes.
- **It also removes the issue-1229 gphoto2 polling noise from every measurement** — the bus-friendly
  min-interval floor below still applies while the relay IS running (EVENT mode), but development
  runs no longer pay any relay bus traffic at all.
- **Distinct from the deploy/ops gate below** ("NEVER deploy OR restart a cambox relay during
  production"): that is a rig-busy gate on the DEPLOY TOOL; this is the relay's steady-state
  lifecycle on the TEST/EVENT switch. Both point the same way — the relay is a broadcast-time
  service, not a development-time one.


## Relay polling is BUS-FRIENDLY — a min-interval floor, never gphoto2-per-poll (issue 1229, P0)

**The relay MUST NOT shell out to `gphoto2` on every `GET /api/state`.** Root cause of the #1229
production freeze: `read_state()` used to do one `gphoto2 --auto-detect` + seven `--get-config` =
**8 fresh USB-PTP sessions (open/enumerate/close) per poll**, and the service pump
(`service/src/main.rs`, `LIVE_PUSH_INTERVAL_MS = 2000`) polls every relay's `/api/state` every 2 s
UNCONDITIONALLY. On cam1 the BMPCC (PTP) and the ezcap CAM LINK 4K grabber hang on the SAME
4-port xHCI SuperSpeed bus, so that per-poll PTP traffic disturbed the grabber's isochronous UVC
stream — capture 60→55 fps within 6 s of relay start, then the #663 capture-rate self-heal
USB-reset every 600 s cooldown = ~10 s frozen picture, ~6× live during production 30.8.

**The doctrine (the chosen fix — approach 1 of the ticket, and the owner's "kadencia ≥10 s idle"
half):** `CameraSession` serves `/api/state` from a `read_cache` gated by a **min-interval floor**
(`DEFAULT_MIN_READ_INTERVAL_MS = 10_000`, env `BKSHADING_RELAY_MIN_READ_INTERVAL_MS` TUNES it but
can never disable it — 0/negative/junk falls back to the default; features-default-on). Key points:
- The floor caps the READ RATE regardless of how hard the service polls: a poll within the floor of
  the last real read is served from cache with ZERO gphoto2 / ZERO USB traffic. So even with a
  panel open (service pumping every 2 s) the shared bus sees **at most one PTP session per floor**.
- **The cache `Mutex` is held ACROSS the blocking read on purpose** — a burst of concurrent
  `/api/state` requests coalesces to ONE real read (the others get the cache). Serializing gphoto2
  access to the single USB camera is itself correct: concurrent gphoto2 processes on one device
  would contend on the very bus this protects.
- **Writes (`apply`/`SetRequest`) stay per-invocation** (user-initiated + rare) and INVALIDATE the
  cache on success, so the next poll reflects the change instead of a stale cache for up to a floor.
- **Testability seam:** pure `read_is_fresh(read_at_ms, now_ms, floor_ms)` + a `MonoClock` trait
  (`InstantClock` prod, `FakeClock` in `tests/relay.rs`) let the floor be tested via the
  fake runner with an injected clock (count gphoto2 spawns under a burst / after floor-expiry /
  after a write) — no real sleeps, no camera.
- **REJECTED alternative — a persistent `gphoto2 --shell` session** (approach 2): it only cuts
  per-read RÉŽIU (re-enumeration), NOT the FREQUENCY of control traffic (the actual root), and
  brings its own failure class (shell wedge, camera-unplug holding a dead session, fragile
  stdin/stdout parsing needing detect+restart). The `Gphoto2Runner` trait seam keeps it as a
  possible future 2nd impl, but the floor solves the root far more simply/safely.
- **Cross-ref issue 1228 (relay `Restart=` lifecycle) — STILL BLOCKED even after this floor merged
  (status 2026-08-30):** this fix does NOT touch the systemd unit. The floor IS merged + live-verified
  on cam1 (17-30 min, 0× capture-rate self-heal, 0× USB reset), but issue 1229's OWN live-verify comment
  found a documented residual — occasional capture dips (54.5-58.5 fps, well below the 60.0 baseline
  but NOT enough to re-trip self-heal) still correlate with individual gphoto2 PTP transactions
  colliding with the grabber's isochronous stream on the shared xHCI bus. **SUPERSEDED 2026-09-03
  (owner ruling, webterm):** the PHYSICAL USB2 step is IMPOSSIBLE — the cam1 mini PC has a SINGLE
  xHCI controller (see the "Coalesce the read into ONE multi `--get-config` USB session" subsection
  below), so #1229 became a CODE lane and the residual is now attacked by coalescing the per-read
  gphoto2 sessions (9 → 3), not by re-cabling. **1228 unblocks only once 1229 actually closes** (or
  the owner explicitly says otherwise) — do NOT add `Restart=on-failure` just because a floor/coalesce
  merged; re-check `gh issue view 1229` state/labels before touching the unit.
- **Complementary idle lever (owner's "poll len on-demand keď je panel otvorený" half, NOT done
  here):** the service could poll relays only while a WS/panel client is connected, for TRUE-zero
  idle. It lives in a different crate (service, ships to Windows/strih) with WS-lifecycle
  subtleties (stale-on-reconnect, immediate-refresh) → a separate focused PR + rig-verify. The
  floor already bounds the worst case (1 read/floor even with a panel open — the case that matters
  during live shading), so it is deferred, not dropped; file it with evidence if live-verify shows
  the residual idle burst still disturbs capture.

### Coalesce the read into ONE multi `--get-config` USB session — the residual per-read footprint fix (issue 1229 CODE lane, 2026-09-03)

**Owner ruling 2026-09-03 (webterm): the PHYSICAL USB2 step is IMPOSSIBLE and the ticket is a CODE
lane.** The cam1 mini PC has a SINGLE xHCI controller (confirmed live `lsusb -t`: Bus 002, one
4-port SuperSpeed root hub, carrying the grabber's isochronous UVC stream AND the BMPCC PTP camera
AND a `uas` mass-storage SSD together), so moving the BMPCC cable to "another port" isolates
nothing — every USB device on the box shares the one controller. Disabling shading on cam1 is also
rejected (owner wants shading working WHILE grabbing). So the residual (documented above: freezes
GONE with the floor — 0× self-heal live — but ~5 % of 5 s windows still dip <58.5 fps, min ~51.8,
each dip correlating with a gphoto2 read) is closed by a CODE reduction of the per-read footprint,
NOT a physical or lifecycle change.

- **The fix: a batched `Gphoto2Runner::get_config_many(&[&str])` on top of the floor.** A real read
  used to fire NINE separate `gphoto2` processes (1 `--auto-detect` + 8 `--get-config`), each a
  full USB open/enumerate/close cycle — and re-enumeration (interface claim + PTP OpenSession) is
  the part that most disturbs the grabber's isochronous stream. `Gphoto2Cli::get_config_many` now
  reads the SEVEN core shading keys (`CORE_CONFIG_KEYS`) in ONE `gphoto2 --get-config k1
  --get-config k2 …` process (ONE USB session for all seven), splitting the combined stdout back
  into per-key blocks by `END`-line boundaries (`split_config_blocks`, positional map, fail-safe
  `None` on a block/key count mismatch → the read degrades to offline, never a mis-assigned block).
  `read_raw()` is now detect (1) + core batch (1) + best-effort `d003` kept SEPARATE (1) = **3 USB
  sessions per read, down from 9.** DEFAULT-ON (no toggle — features-default-on); the floor still
  caps the read RATE, this cuts the per-read enumeration COUNT.
- **`d003` stays its own call, NEVER folded into the batch** — a camera that does not answer `d003`
  would abort a batched core read (gphoto2 errors the whole invocation), wrongly degrading the
  essential shading state to offline. Best-effort `d003` alone can fail harmlessly (→ `None`).
- **Tests:** the batch/session count is proven by a `SessionCountingRunner` (one read ≤ 3 sessions;
  RED at 9 on the pre-fix path), `split_config_blocks`/`build_get_config_many_args` are pure and
  unit-tested, and a `CoalescingFakeRunner` (join stdout → split, mirroring the
  real `Gphoto2Cli`) proves a coalesced read yields byte-identical state to the per-key path.
- **The `--auto-detect` runs once, not per cycle (issue 1371, 14.10.2026).** It enumerates EVERY
  USB device on the box, and on cam5 (BMPCC + Cam Link on bus 4) the per-cycle sweep pushed the
  camera-box capture phase tracker into a re-seed ~45 % of the time (relay stopped ~14 %).
  `CameraSession::camera_for_read` keeps the detected model; `forget_detected` drops it when a read
  fails, so the next cycle detects again. A steady read is 2 sessions (core batch + d003/summary),
  3 at the first read and after a failure. The floor tests count the core `get_config_many` batch
  as their read-cycle proxy (the detect no longer marks every cycle).
- **Reads go through ONE persistent, PACED `gphoto2 --shell` (issue 1371, 14.10.2026).** cam5 measured:
  usbmon showed one CLI read cycle = ~250 BMPCC transfers in two 4-6 ms bursts (`gphoto2 --debug`:
  Open session, Device info, Storage IDs, Object handles = the card listing, 7x property desc, Close
  session); during each burst the Cam Link on the same root port fell +3..+16 ms behind, its frame
  timestamps stepped late and camera-box re-seeded its capture phase ~7x/min. One shell reading one
  key every 120 ms brought it to the no-relay baseline (~2/min). `uvcvideo hwtimestamps=1` did NOT
  help (no usable device clock on the Cam Link). So `read_raw` sends `PACED_READ_KEYS` (the 7 core
  keys + `5007` + `d003`) through `Gphoto2Shell::get_config` (reads to `END`; a `***` line =
  `Ok(None)`, best-effort for `5007`/`d003`, an error for a core key), `READ_PACING_MS` (100) apart;
  a cycle takes ~1 s, under the service's 1.5 s poll timeout. `5007` is the raw F-Number MENU
  (`Current: 400` = f/4.00), `RawConfigs.fnumber_raw`, preferred over the `--summary` raw, so the
  summary dump is gone from the paced path. The shell lives in `BurstSession.shell`, opened by the
  first read, shared with write bursts, NOT closed at the burst idle-close. Any shell error / wedge
  kills it and THAT cycle reads over the CLI (`read_raw_cli`, unchanged); the next cycle opens a
  fresh one. With no gphoto2 binary configured (the fake-runner tests) every read is the CLI path.
  Tests: `bkshading/relay/tests/paced_read_1371.rs` (a fake `gphoto2 --shell` script). The E2E
  test-camera step refuses while the relay is active, so the held session never meets it.
- **What is NOT reduced (deferred, not dropped):** the residual "one 3-session read/floor can still occasionally clip the
  isochronous stream" is bounded far lower but not provably zero on a single shared controller — the
  final clean-watch A/B (relay-on steady vs off) is a supervisor live-verify step (blocked in this
  lane by an in-progress E2E, which itself pauses the relay). If that watch still shows dips, the
  next levers are the service-side on-demand poll (idle lever above) and inter-call pacing — both
  strictly after coalesce, which removes the most sessions for the least risk.


## A manual interim `systemctl stop bkshading-relay` is NEVER auto-restored — not even by `Restart=on-failure` (issue 1228 TERM-origin finding)

**Root cause of the 29.8.-30.8. cam1 incident (relay found dead a full day after it was stopped):**
NOT `bkshading-deploy-relay.sh`'s own stop→start (that always re-starts what it stops, and the
deploy at 06:22-06:33 UTC on 29.8 was 3+ hours before the observed TERM). The actual cause was a
**manual interim mitigation** — `systemctl stop bkshading-relay` run by hand on cam1 at
`2026-08-29T09:56:25Z` while investigating the SAME gphoto2/USB-bus contention issue 1229 later
fixed properly (issue 808 comment `2026-08-29T09:59:31Z`, 3 minutes after the TERM: *"relay STOP:
captured 59.8-60.0 fps... Mitigácia TERAZ: bkshading-relay na cam1 STOPNUTÝ"*). `systemctl stop`
sends `SIGTERM` to the main process — exactly the journal's `code=killed, signal=TERM`. The unit was
left `enabled` (comes back only on a REBOOT) and nobody manually restarted it, so it stayed dead
until the owner tried to use shading the next day.

**The lesson generalizes past this one incident: a DELIBERATE `systemctl stop` is never
auto-recovered by `Restart=on-failure`, by design — and neither is ANY OTHER SIGTERM, regardless of
who sent it.** Two independent systemd mechanisms both point the same way here: (1) systemd
suppresses `Restart=` entirely when a stop was requested by the service manager itself
(`systemctl stop`/`systemctl restart`, e.g. the deploy flow), and (2) separately, systemd treats
SIGHUP/SIGINT/**SIGTERM**/SIGPIPE as a CLEAN exit by default (same as exit code 0) for the purpose
of `Restart=on-failure`'s own "was this a failure?" check — so even a SIGTERM from a source OTHER
than the manager (a stray `kill -TERM`, some other tool) still would not trigger a restart under
`on-failure`. Issue 1228's `Restart=` code lane has now LANDED (`systemd/bkshading-relay.service`:
`Restart=always`/`RestartSec=3` → `Restart=on-failure`/`RestartSec=5`) — the precondition (issue
1229's USB2 topology question) was settled once the owner ruled the physical re-cabling step
impossible (single xHCI controller), so today's topology already IS the target one. As predicted
here, it **only** protects against a genuine unexpected crash — a non-zero exit, an operation
timeout, a watchdog failure, or termination by a signal OTHER than the four "clean" ones above
(SIGSEGV, SIGABRT, SIGKILL/OOM-kill) — it does NOT bring back a relay that was deliberately
silenced as an interim mitigation (correct behavior: an operator's deliberate stop should stay off
until they undo it), and it does NOT change the deploy stop→start flow either (both `always` and
`on-failure` already skip a manager-requested stop, and `on-failure` additionally treats SIGTERM as
clean regardless of origin). **Any interim "stop this on box X while we investigate" mitigation
still needs its OWN explicit tracking** (a ticket comment naming which boxes were stopped + a
reminder to restore them) — the harness-managed pause (`bkshading-e2e-pause.sh`, above) only covers
stops the E2E harness ITSELF performs; it has no visibility into an ad-hoc manual stop done directly
on the rig.

**Why this "SIGTERM is always clean" fact applies cleanly to `bkshading-relay` specifically —
verified against its own source, not just systemd theory (issue 1228 review-fix follow-up):**
`bkshading/relay/src/main.rs` only installs `tokio::signal::ctrl_c()` (SIGINT / Ctrl-C) for graceful
shutdown — it registers **no SIGTERM handler at all**. So a SIGTERM (from `systemctl stop`, the
deploy flow, or a stray external `kill -TERM`) is never intercepted; it kills the process via the
raw OS default, which is exactly the `code=killed, signal=TERM` shape the 29.8 incident's journal
showed, and exactly systemd's "clean exit" case (confirmed from this box's own local
`man systemd.service` "Table 1. Exit causes and the effect of the Restart= settings" — `on-failure`
has NO entry for the "Clean exit code or signal" row). **This does NOT contradict
`imag-obs-supervision.md`'s opposite-sounding claim** ("an external `pkill -TERM` … STILL triggers
`Restart=on-failure`") — that is about a DIFFERENT process (OBS) that DOES install its own signal
handling and exits via a controlled-but-non-zero path (or crashes) in response, which lands in the
table's "Unclean exit code" / "Unclean signal" rows instead. The generalizable rule: whether a raw
SIGTERM is "clean" (no restart) or "unclean" (restart) under `on-failure` depends on **whether the
specific binary catches the signal and how it exits in response** — never assume either way without
checking that binary's own signal handling, the way this was checked here.

## E2E `[0/8]` camera pre-run auto-check reads `/api/state` — shutter+iso+aperture, NOT focus/exposure-MODE (issue 808 shutter half + issue 1237 exposure half)

`scripts/lib/bkshading-preflight.sh` (wired at `recording-e2e.sh:650`, `bkshading_preflight_report
"$CAMERA_NAME" "$CAM1_IP"`, tested by `tests/harness_bkshading_preflight_808.rs`) automates the
`#220` CAMERA PRE-RUN checklist by reading the relay's `GET /api/state` — ONE `curl -fsS`, served
from the relay's issue-1229 read-floor cache (never a direct gphoto2 call). It is REPORT-ONLY
(always `return 0`, WARN never abort — owner M3 decision).

- **What is measurable from `/api/state`, and what is NOT.** `RelayState`/`ShadingParams`
  (`bkshading/proto/src/wire.rs`) + the relay read plan (`relay/src/transport.rs` reads only
  `iso, f-number, d002, d004/d005, d006/d007`) expose SHUTTER (`params.shutter`, a DENOMINATOR —
  500 == 1/500s, LARGER = faster), ISO/gain (`params.iso`), and APERTURE (`params.apertureAv`).
  There is **NO focus-mode field and NO auto/manual exposure-MODE field.** So the shutter check
  (issue 808) and the exposure-VALUES-readable check (iso+aperture, issue 1237) are real; manual
  FOCUS and auto/manual EXPOSURE MODE are genuinely unreadable → surfaced as a report-only
  `bkshading_preflight_focus_note_message` NOTE (LOUD-UNKNOWN, never a fabricated pass); issue 1238
  additionally wired an informational `bkshading_preflight_focus_distance_message` line for the one
  honest focus signal that IS readable (manual focus DISTANCE, d003) — see the "Relay
  focus-distance exposure" section above. **Do NOT let an OK line claim "exposure fixed /
  satisfied automatically" — presence of a value ≠ a fixed MODE; a BMPCC in auto still reports
  concrete iso/f-number.** (The exposure OK line was caught doing exactly this in review.)
- **Report-only python3-safety pattern (reuse for any python3-backed preflight lib).** The JSON
  extractors are python3 one-liners. Under the caller's `set -euo pipefail`, a bare
  `x="$(py_extractor "$raw")"` will ABORT the whole E2E if python3 is missing/crashes — the exact
  opposite of a report-only check. Guard it: a LOUD-BY-NAME `command -v python3 || { NOTE; return
  0; }` gate at the top of the orchestrator + `|| true` on every python3-backed substitution (a
  transient failure degrades to EMPTY → a report-only warn, never a crash). The extractors treat a
  JSON bool as ABSENT (`not isinstance(v, bool)` — python bool is an int subclass) and print EMPTY
  on a non-dict body / non-dict `params` / null (never a fabricated value).
- **Extending it is anchor-safe by construction.** New behavior goes into the LIB
  (`bkshading_preflight_report` + pure fns) — `recording-e2e.sh`'s one call line stays
  byte-identical, so the #675 anchor sweep is trivially clean. Keep the classifier's decision the
  single source of truth for a WARN's named parameter (pass the STATUS into the message, don't
  re-derive the missing set from the values in two places).
- **Its ENFORCING sibling (issue 1371) is a different step: do not merge them.** This preflight
  runs BEFORE the relay pause and only WARNS from `/api/state`. `scripts/lib/camera-test-settings.sh`
  runs AFTER the pause, talks gphoto2 directly (the relay is stopped), SETS `iso` + `d002` to
  `scripts/camera-test-baseline.json`, and aborts on a read-back MISMATCH. It uses the relay's own
  key names, pinned by pytest against `CORE_CONFIG_KEYS` + `plan_writes`, so renaming a relay key
  breaks that test first. See `.claude/rules/camera-test-settings.md`.

## The fleet upgrade carries the relay (issue 1452)

`scripts/deploy-fleet.sh` deploys the relay of the SAME CI run on every cambox that has one, through
`bkshading-deploy-relay.sh` itself, names a relay failure in FAILED and prints each box's camera-box
+ relay version; `rig-dev-handover-check.sh` FORGOTs a relay older than camera-box. The relay deploy
accepts a rig lease held by the caller's own run. Detail: `.claude/rules/fleet-relay-upgrade.md`.

## NEVER deploy OR restart a cambox relay during production — the deploy tool is now rig-busy gated (2026-09-13 escalation, issue 1229)

**The 2026-09-13 escalation, past the capture-dip class this ticket started on:** deploying the
relay to cam1 (`scripts/bkshading-deploy-relay.sh`-style scp/mv-over-running + `systemctl restart
bkshading-relay`) DURING a live production recording did not merely dip the capture rate — it
fork-WEDGED the whole box. ssh, the `linux-cam1` MCP agent, and `gphoto2 --auto-detect` all
reset/timed out while the box still pinged and the already-running relay still answered HTTP;
recovery needed an owner power-cycle (no remote reboot path to a cambox). The gphoto2 PTP polling
sharing the single xHCI controller with the grabber is dangerous UNDER PRODUCTION LOAD beyond the
capture drop — it cascades into stuck D-state gphoto2 processes and fork-exhaustion of the box.

**The doctrine (both halves now enforced in the deploy tool):**

- **Every bkshading relay deploy/restart is gated on rig-not-busy.** `bkshading-deploy-relay.sh`
  runs a rig-busy PREFLIGHT before its first cambox ssh/scp, reusing the ONE shared guard
  `recording-e2e.sh` uses — `stray_session_check_assert HERE STRIH STREAM WHAT` (→ `obs_phase2.py
  rig-busy-check`; NEVER a duplicated per-box WS loop, see `rig-mutation-broadcast-guard.md`). It
  REFUSES (non-zero, naming what is streaming) when strih/stream are broadcasting, and fail-OPENs
  (WARN + proceed) ONLY when NO box is readable — never blocks on a transient read error.
  `--force-live` (logged loudly) is the SUPERVISOR-ONLY override for a genuine idle-rig-but-guard-
  unavailable case; a normal deploy never passes it. Env `STRIH_HOST`/`STREAM_HOST` (default
  10.77.9.202/.204) + `OBS_PASSWORD` mirror `rig-busy-gate.sh`; `BKSHADING_DEPLOY_OBS_PHASE2_DIR`
  is a test seam pointing the guard at a fake `obs_phase2.py`. The gate applies to EVERY
  deploy including a handheld SBC (`--arch arm64`), which shares no xHCI bus with the rig — this is
  a deliberate conservative default (a handheld camera may itself be in use during a broadcast);
  pass `--force-live` for a genuinely off-rig handheld deploy.
- **SUPERSEDED 25.9.2026 (issue 808, see the section below): the deploy now STOPS an active relay
  before the swap and starts it again after, restoring its previous state.** It used to leave the
  running relay on the old (deleted-but-open) inode, which made the final `remount,ro` fail
  "busy" and left cam6/cam7 read-WRITE. The ETXTBSY-safe stage + atomic `mv -f`
  (`<dest>.deploy.<pid>`) stays. The deploy never STARTS a relay that was stopped, and it is still
  rig-busy gated, so the stop/start only happens on an idle rig. (The relay `Restart=on-failure`
  lifecycle is issue 1228, unchanged — this deploy touches no systemd unit.)


## Every cambox gets the relay from setup-device; the relay deploy stops, restores and fails loud (issue 808, 25.9.2026)

**The finding:** the 24.9 M.2 re-provisioning of cam1-4 left NO relay on them (no unit, no binary,
no gphoto2). Only the separate `bkshading-provision-relay.sh` installed it, and `verify-device.sh`
`(am)` grades a missing relay `na`, so nothing noticed. Separately, `bkshading-deploy-relay.sh`
swapped the binary under a RUNNING relay: the process kept the deleted-but-open inode, the final
`remount,ro` failed "busy", the script swallowed it (`2>/dev/null; true || true`), printed OK, and
the root stayed read-WRITE (cam6/cam7).

- **ONE install body:** `scripts/lib/bkshading-relay-provision.sh` (gphoto2 + env derived from the
  camera-box drop-ins + unit + optional binary + `enable` OR `disable`, literal is-enabled
  read-back, never a start). Both `bkshading-provision-relay.sh` (CLI) and `setup-device.sh`
  `[bkshading-relay]` source it. Never copy the body back into a script. The CLI takes
  `--rig-mode test|event` too (hostname = the box, `BKSHADING_RELAY_DEVICE_NAME` overrides) and
  `--check` grades the same enable-state. On a ROSTER box (source box / cam2) the CLI REFUSES
  (exit 2) without `--rig-mode` or `CAMERA_BOX_RIG_MODE` -- the answer differs per mode, and a
  guessed `test` during an event would disable the broadcast relay; any other box is `enabled` in
  both modes, so no mode is needed there.
- **setup-device enable-state follows `--rig-mode` (default `test`):** TEST = the relay roster (the
  source box from `camera_source_box` + cam2, the SAME two boxes `rig-mode.sh` stops+disables)
  installed DISABLED, every other box enabled; EVENT = enabled. The default is `test` because it is
  the development steady state AND the passive issue-1311 direction; `rig-mode.sh event` enables +
  starts it. The pure decision is `bkshading_relay_expected_enable_state` (ONE table for setup and
  verify; an unresolvable source box outside EVENT = `unknown` for every box -> setup installs
  disabled + records it, verify fails). The painter box comes from `bkshading_relay_roster_painter_box`.
  A re-provision in TEST only DISABLES a running relay, never stops it: a stop is itself a PTP power
  change, and `rig-mode.sh test` owns the relay lifecycle.
- **The relay binary on a gh-less cambox:** `setup-device.sh --relay-binary <path|url>` (the
  `--probe-binary` idiom; `bkshading_relay_provision_binary_plan` decides, the lib's
  `bkshading_relay_provision_fetch_binary` carries it out). With gh + GH_TOKEN it downloads
  `bkshading-linux-amd64` from the SAME ci.yml run STEP 3 used, else the newest one carrying it.
  No source = a RECORDED `RELAY_PROBLEM` (the unit/env/gphoto2 still go in), and STEP 19 refuses
  Setup Complete — never an abort before the ro fstab.
- **verify-device `(ao)`** grades binary + byte-matching unit + env + gphoto2 + the mode's
  enable-state. The mode is `CAMERA_BOX_RIG_MODE=test|event` (the SAME env setup-device reads), else read off cam2's painter state
  (`rig_mode_state_probe_remote_snippet`); only a roster box needs it, and an unreadable mode FAILs
  for one. It sits after `(am)` and BEFORE `(an)`: the `(an)` block is sliced to `(q)` and EXECUTED
  by `tests/python/test_ndi_discovery_1342.py`, so a new block between `(an)` and `(q)` runs inside
  that test and fails it.
- **The deploy's relay state:** read `systemctl is-active` first. An unreadable read (ssh failure /
  empty) REFUSES before touching the box -- never taken for "not running".
  `bkshading_deploy_restore_action` = `start` for `active|activating|reloading` (the unit is
  Restart=on-failure, so `activating (auto-restart)` would otherwise relaunch the old inode mid-swap),
  `none` otherwise. A running relay is stopped BEFORE the rw remount and started AFTER the ro
  remount. A byte-verify failure leaves it stopped, loudly, never running unverified bytes.
  `bkshading_deploy_should_start` stays `no`.
- **Every exit after the box is touched restores it:** `finish_once` (ro remount + relay restore,
  exactly once; `BOX_DIRTY` clears only AFTER it returned) runs on each explicit failure path AND
  from an EXIT trap (INT/TERM/HUP -> exit 130/143/129), so a Ctrl-C mid-scp still leaves the root ro
  and the relay in its previous state. The trap turns errexit off, ignores further signals and
  guards every write (`echo ... >&2 2>/dev/null` -- NOT `{ echo >&2; } 2>/dev/null`, which silences
  it), so a HUP'd terminal whose stderr writes all fail still restores. A signal INSIDE the restore
  (`FINISHING=1`) RE-RUNS it (finish_box is idempotent: remount,ro on an ro root and start on an
  active unit are no-ops) and asks for a hand check (`findmnt` / `is-active`) only if the re-run
  fails too. `trap ''` alone does NOT make that re-run Ctrl-C-proof: sshpass installs its own
  handlers and forwards SIGINT to ssh, so the trap runs the re-run's ssh under `setsid -w`
  (`RESTORE_SESSION`), out of the terminal's process group. The test for it needs a fake sshpass
  that handles + forwards SIGINT -- with an empty prefix, the inherited SIG_IGN hides the bug.
  Consequence: the re-run restore can only be stopped with SIGKILL. That is bounded (ConnectTimeout
  10, ServerAlive ~30 s, the one verified ro close; the Type=simple unit's `start` returns at once).
  `ssh_box`/`scp_box` carry ServerAliveInterval so a dead connection cannot postpone the restore.
- **The ro remount is checked** -- since issue 1407 through the ONE shared verified close
  (`ro_window_close_cmds`, `scripts/lib/ro-window.sh`, `.claude/rules/ro-window.md`), run on the box
  in ONE ssh call, no retry. The root mode is READ (never the mount exit code alone); a root left
  writable prints the box's FAIL lines: the writers (`fuser -vm /` filtered to ACCESS `F`, never a
  `head -n 40` cut) and the deleted-but-open holders (`ro_window_holder_probe_cmd`: `lsof +L1`, or --
  a cambox has no lsof -- the same columns built from /proc), then one summary line
  (`ro_window_holders`), and exit non-zero. **A failed close starts nothing: the relay is left
  STOPPED and says so** (issue 1407 reversed the old "the relay restore still runs").
  The /proc fallback must scan `/proc/<pid>/exe` (a replaced RUNNING binary -- the 25.9. incident --
  is held there, lsof `txt`) and `/proc/<pid>/maps` (`mem`), not only `fd/*`; its PROC_ROOT argument
  lets a test plant a fake tree (substituted with bash `${body//__PROC__/$root}`, never sed). It
  drops `/memfd:`, `/dev/shm/`, `/SYSV` noise (always "(deleted)", never holds /) so it cannot crowd
  the real holder out of the 40-line cap, and turns spaces in a process name into `_` so the lsof
  columns hold. The close exits only 0 or 1, so any other rc (ssh 255, sshpass 5/6) is reported
  as an ssh failure, not a busy mount.
- **Run resolution is ONE shared resolver:** `scripts/lib/ci-run-resolve.sh`
  `ci_run_latest_success REPO BRANCH WORKFLOW ARTIFACT [LIMIT=100]`, used by the relay deploy,
  `deploy-fleet.sh`, the setup-device relay `latest` plan and (since #1394) setup-device STEP 3 /
  STEP 3b's camera-box + probe-tools lookups and the strih service deploy
  (`bkshading-deploy-service.sh`). The relay still follows the SAME run STEP 3 picked.
  - **Contract: the workflow runs on EVERY push of the branch** (no `paths:` filter). ci.yml does.
    A path-filtered workflow (linux-genlock.yml) leaves most heads with no run, which the resolver
    reads as a stale listing and refuses -- so `setup-imag.sh`'s linux-genlock lookup keeps its own
    query, and the parity-align libs stay commit-scoped (`--commit <sha>`). Never point this
    resolver at a path-filtered workflow.
  - **It anchors on the branch HEAD (#1394).** The 30.9.2026 recurrence: a relay deploy to
    cam4-cam7 got the 4.9. run 33857572305 while the main head 1f7e6569b had its own success run
    36687519583. The filtered runs listing itself was STALE (newest success 15.9., artifact
    expired), and the same query read correctly a minute later, so no client-side sort can fix it:
    the run is absent from the payload. The resolver reads the head sha from the branch REF
    (`gh api repos/R/branches/B --jq .commit.sha`, strongly consistent), then the head commit's own
    runs (`gh run list --commit <head>`); a success carrying the artifact is the pick, logged
    `head-anchored`. The branch listing is read ONLY when that lookup has no run for the head (the
    stale check) or the head's run is not usable (the fallback), so a listing hiccup never refuses
    a build already known good.
  - **No run for the head in the head lookup NOR the branch listing = a stale listing.** It
    re-reads both `CI_RUN_RESOLVE_RETRIES` times (default 3, `CI_RUN_RESOLVE_RETRY_S` 10 s between,
    the sleep injectable via `CI_RUN_RESOLVE_SLEEP`), then fails loud naming the head, "stale GitHub
    listing" and `pass --run <id>`. ci.yml runs on every push to dev and main, so a head with no run
    anywhere is a stale listing or a run seconds from being created -- never a reason to deploy an
    older build silently.
  - **The head's run queued / in progress / failed / without the artifact:** the older-success walk
    (success newest first by createdAt, client-side, NO server-side `--status` filter, artifact
    present + non-expired), with ONE loud `FALLING BACK` line naming the head's state and the
    fallback run's id, date and sha.
  - **The walk only uses a listing read that itself holds a run of the head** (review round 1). A
    listing without one is the stale set even when the head lookup already shows the head's run in
    flight -- walking it redeployed the 4.9. run in the review's replay. It is re-read within the
    same retry budget, then refused; a listing from an earlier read is never walked.
  - **Fail loud, never a fallback:** a gh error on the head read (or a head that is not a 40-hex
    sha), on the head's run lookup, on the listing, or an UNREADABLE artifact list
    (`ci_run_has_artifact` rc 2).
  - Every JSON step goes through gh's BUILT-IN `--jq` (`ci_run_newest_success_filter`,
    `ci_run_rows_of_sha_filter`, `ci_run_listing_filter`): a cambox has gh but no jq.
  - Tests: `tests/python/test_ci_run_resolve_1394.py` (a fake gh that replays listing SNAPSHOTS, so a
    stale-then-fresh listing is a real case, plus a fake sleep; it also runs setup-device's own call
    lines against the fake gh on PATH) and the issue-808 cases in
    `tests/python/test_bkshading_relay_gaps_808.py`. A fake gh for this lib must answer the branch
    head with a full 40-hex sha and filter `run list --commit`. `CI_RUN_RESOLVE_RETRIES` is read as
    decimal (`08` is a count, never octal).
  - setup-device's old inline `gh run list --status success --limit 1 -q '.[0].databaseId // empty'`
    was pinned by `tests/setup_device_fleet_binary_ndi.rs` + `setup_device_provisioning_defects_1066.rs`;
    those tests now pin the lib call and the ABSENCE of `--status success`. The `no successful CI run
    found on branch` fail wording stays (`setup_device_provisioner_hardening.rs` pins it).

## Panel +/- step buttons — aperture is a CHOICE step, K/tint are linear (issue 1304)

The operator panel's three sliders (clona/biely bod/tint) each gained a `-`/`+` step button pair
(`data-role="<role>-dec"/"-inc"`, `.step-btn` in a `.slider-row`), for precise stepping where a
drag is imprecise. The three step semantics DIFFER and are not interchangeable:
- **Aperture = ONE f-number CHOICE, not a fixed norm delta.** The panel needs the choice COUNT to
  compute the step, which the M1 `CameraCaps` did not carry. Added an ADDITIVE
  `CameraCaps.fnumber_choices: Vec<f64>` (camelCase `fNumberChoices`, `#[serde(default)]`), filled
  by `read.rs::params_and_caps` from the SAME `parse_choices(&raw.fnumber)` RADIO list via
  `parse_fnumber` — so the panel's `idx = round(norm*(n-1))`, `idx' = clamp(idx±1, 0, n-1)`,
  `apertureNorm = idx'/(n-1)` round-trips EXACTLY through the relay's `norm_to_choice_index`
  (round-half-up) over the identical list. **`Eq` was dropped from `CameraCaps`** — `Vec<f64>` has
  no total order; only `PartialEq` was ever used (the `RelayState` whole-state `assert_eq!` tests
  need only `PartialEq`), and nothing bounds `CameraCaps: Eq`. When the relay sends no choices
  (older relay → empty `Vec` via serde default), the panel DISABLES the aperture ± with a title —
  never a fabricated step.
- **Biely bod = ±100 K, tint = ±1**, clamped to the slider's own min/max; the button `disabled`s
  at a bound. `refreshStepDisabled(el)` (called each poll AND after each step) drives the disabled
  state; the choices are stored on the block dataset (`el.dataset.fnumberChoices`), the SAME
  pattern as issue 809's `grabFps`.
- **One tap = one PUT, NO auto-repeat on hold** — the issue 1229 USB-PTP shared-bus doctrine (one
  write = one gphoto2 session). The step handlers (`stepAperture`/`stepLinear`) are plain CLICK
  handlers with NO `setInterval`/`setTimeout` — pinned by `test_app_js_step_handlers_have_no_repeat_timer_1304`.
- **Server-truth preserved:** each tap reads the slider's CURRENT (last server) value, steps it,
  sets the slider locally so a quick second tap builds on it, and sends the ABSOLUTE value; labels
  re-sync from the next WS push. The existing `interacting` pointerdown/up guard + `guard()`
  wrapper are respected exactly like the slider `change` handlers.
- **Playwright E2E** (`bkshading/service/tests/e2e/`, wired into the `bkshading` CI job): the
  JUST-BUILT service runs against a stdlib stub relay (`bkshading/service/tests/stub_relay.py`,
  serving `/api/state` with `fNumberChoices` + recording PUT `/api/params` bodies). Playwright's
  `webServer` array manages BOTH the stub and the service; the spec clicks +/- on clona/K/tint and
  asserts the forwarded absolute PUT bodies + a clean console. Chromium only, one spec (small CI
  budget). `npm install` (no committed lockfile), then `npx playwright
  install --with-deps chromium`.


## Installable web app (PWA) — manifest + no-cache SW + embedded icons (issue 1305)

The panel is installable as a windowed web app (own icon in the Windows dock, no browser chrome):
- **Since v0.2.10 (shading#16's switch) these live in the panel:** `bkshading/panel/manifest.webmanifest`
  (RELATIVE `start_url`/`scope` `./`, icons `icons/…`), `bkshading/panel/sw.js`, `bkshading/panel/icons/`
  (generator `bkshading/panel/gen-icons.py`, output byte-identical to the old one), copied by Trunk
  into the embedded dist; the `/manifest.webmanifest` / `/sw.js` / `/icon-*.png` routes and the
  `include_bytes!` below are gone. The original issue-1305 layout, for history:
- **Static assets in `bkshading/service/web/`:** `manifest.webmanifest` (name/short_name, `lang
  "sk"`, `start_url`/`scope` `/`, `display "standalone"`, dark `#14171c` bg/theme, icons 192+512
  with BOTH `purpose "any"` and `"maskable"` entries), `sw.js`, `icon-192.png`/`icon-512.png`,
  `favicon.svg`. `index.html` links `rel="manifest"`, `meta theme-color`, `rel="icon"` (svg+png),
  `apple-touch-icon`; `app.js` registers the SW guarded on `"serviceWorker" in navigator`
  (insecure-origin LAN page → API undefined → no-op, clean console; `.catch(()=>{})` swallows any
  error).
- **The SW does NO caching — server-truth.** `sw.js` is install/activate + a pure `fetch(event.
  request)` passthrough; it exists ONLY to meet the browser's PWA-install requirement. NEVER add
  the Cache Storage API (a cache would risk a stale UI/state) — pinned by the python + Rust tests
  asserting `caches` is absent.
- **Icons are generated deterministically by a committed stdlib script** `web/gen-icons.py`
  (zlib/struct PNG writer + the SVG, NO Pillow, no new dependency) — an aperture/lens glyph inside
  the central ~60% so the icons are maskable-safe. Re-run it after a palette/glyph change; output
  is byte-deterministic. The PNGs are committed (small: ~2 KB / ~5.5 KB) and EMBEDDED via
  `include_bytes!`/`include_str!` in `http.rs` (self-contained binary, same model as the HTML/JS).
- **Routes in `http.rs`:** `/manifest.webmanifest` (`application/manifest+json`), `/sw.js`
  (`text/javascript; charset=utf-8` + a `Service-Worker-Allowed: /` header so the SW controls the
  whole origin), `/icon-192.png` + `/icon-512.png` (`image/png`), `/favicon.svg` (`image/svg+xml`).
  Each is served via a pure `*_asset()` helper + a `*_CONTENT_TYPE` const (mirrors `rendered_index`),
  so the service route tests pin the payload + content-type WITHOUT standing up an HTTP server
  (the codebase has no tower dev-dep).
- **Secure-context fact (for the owner):** Chrome/Edge offer a PWA install ONLY on HTTPS or
  `localhost`. So: (a) on the strih PC itself, `http://localhost:8770` gives the FULL install; (b)
  on another PC over plain-HTTP LAN (`http://strih.lan:8770`) the browser gives no install prompt —
  use Edge "Apps → Install this site as an app" / Chrome "Cast, save and share → Install page as
  app" to create a windowed shortcut (icon + name come from this change) — this stays a FALLBACK;
  (c) a full PWA from any LAN device = the **LAN HTTPS front** (below), the PRIMARY path. Do NOT
  add self-signed HTTPS to the service (an untrusted cert is still an insecure context).

### LAN HTTPS front — PRIMARY full-PWA path (issue 808, owner ruling 17.9.2026)

The owner ruled 17.9.2026: HTTPS **áno, ale cez lokálnu sieť, nie cez internet** — a trusted-cert
HTTPS origin, but traffic stays on the LAN, never through the internet. So the full PWA install
from any LAN PC/mobile now comes from a **dev1 nginx TLS reverse proxy on a PUBLIC DNS NAME that
resolves to dev1's PRIVATE LAN IP** — never the cloudflared tunnel.

- **Topology:** browser (strih/stream/mobile on the LAN) → DNS `shading.newlevel.media` =
  `10.77.9.200` (dev1 LAN, **DNS-only / not proxied**) → dev1 nginx `:443` (Let's Encrypt cert via
  DNS-01) → `http://strih.lan:8770` (the bkshading panel). Traffic never leaves the LAN; the
  internet is used **only** for the DNS lookup and the ACME cert renewal (the rig on an event has
  mobile data for those).
- **Reproduce it on dev1:** `scripts/dev1-shading-https-install.sh --install` (idempotent) and
  `--check` (report-only: packages, DNS answer, cert presence, nginx site enabled + `nginx -t`,
  `curl` 200 on the manifest). The committed nginx site is `scripts/nginx/shading.newlevel.media.conf`
  (== the lib's default render — a drift-guard test pins the equality). The pure decisions (site
  render, certbot argv, deploy hook, cloudflare.ini, --check verdict) live in
  `scripts/lib/shading-https.sh` and are tested by `tests/python/test_shading_https_install_808.py`.
  Flags: `--hostname` / `--upstream` / `--lan-ip` / `--email` (live defaults baked in), `--dry-run`
  (rehearse the DNS record step). The installer needs privilege for `/etc` writes; the owner/
  supervisor runs it on dev1 (never a lane worker).
- **Cloudflare pieces (dev1, NOT committed):** the DNS A record is created via the airuleset
  `cli_cloudflare_dns` API client (zone token `~/.secrets/cloudflare-newlevel`); the certbot DNS-01
  credentials live in `/etc/letsencrypt/cloudflare.ini` (root:600, token copied from that secret
  file — NEVER printed, NEVER committed); `certbot.timer` renews and the deploy hook
  `/etc/letsencrypt/renewal-hooks/deploy/nginx-reload.sh` reloads nginx.
- **GOTCHA — negative DNS cache:** never query the public name BEFORE the A record exists. A failed
  lookup poisons resolver negative caches for the zone SOA minimum (**1800 s**). `--install` creates
  the record FIRST; run `--check` (which queries) only after.
- **GOTCHA — h2 vs WebSocket:** the panel pushes live state over WS, and browsers speak WS over
  **HTTP/1.1** (the proxy uses `proxy_http_version 1.1` + `Upgrade`/`Connection` passthrough; the
  supervisor's live dev1 stand-up confirmed `/ws` → 101). Over HTTP/2 the `Upgrade` handshake is
  rejected 400 — so a raw `curl --http2` WS
  probe returns 400 while a real browser (which negotiates 1.1 for the WS) works. Test WS with an
  HTTP/1.1 client, not `curl` over h2. nginx 1.24 has NO `http2 on;` directive — the http2 flag rides
  on `listen 443 ssl http2;`.
- **Rejected alternative — cloudflared tunnel** (`scripts/bkshading-provision-cloudflared.sh`, kept
  for reference): the owner rejected any internet path 17.9.2026 (every request would leave the LAN
  and come back). The provisioning script + its systemd unit stay in the repo as the optional
  alternative, but the LAN HTTPS front above is the canonical path.


## Clona `f/—`: off-grid aperture from `gphoto2 --summary` (issue 1306)

The panel showed `f/—` for clona (dead slider) on BOTH online cameras. Root cause: libgphoto2's
`_get_FNumber` sets the `f-number` RADIO `Current:` ONLY when the raw value exactly matches an
enumerated choice; both lenses sit open BELOW the camera's first enumerated stop (cam1 f/4.0 vs enum
from f/4.5, cam2 f/2.0 vs enum from f/2.6), so `gphoto2 --get-config f-number` prints
`Current: (null)` → `parse_fnumber` fails → `aperture_av`/`aperture_norm` = `None`. The ONLY honest
current-aperture signal is the `gphoto2 --summary` line `F-Number(0x5007) … value: f/4 (400)`
(raw = PTP F-Number x100).

- **`--summary` folds into the EXISTING best-effort `d003` session — never a new USB session.**
  `Gphoto2Runner::get_focus_and_summary` runs `gphoto2 --get-config d003 --summary` (ONE process),
  and `split_focus_and_summary` splits the stdout at the FIRST `END` line (block = d003, remainder =
  summary). Per-read session count stays 3 (detect + core batch + this) — the issue 1229 doctrine.
  The default trait impl (test fakes) reads d003 alone with an empty summary; the real `Gphoto2Cli`
  overrides it. `RawConfigs` gained a `summary` field (empty → the pre-1306 RADIO-`Current:` path).
- **`params_and_caps`:** when `Current:` is missing/`(null)`, `aperture_av = fnumber_to_av(raw/100)`
  and `aperture_norm` = the NEAREST enumerated choice (`nearest_choice_norm`); an exact `Current:`
  still maps to its exact position. Pure parser `parse_summary_fnumber_raw` (fail-safe → `None`).
- **Junk-choice filter is in the ONE canonical list.** `parse_fnumber_labels` now also drops any
  choice below `MIN_VALID_FNUMBER` (0.5) — the gphoto2 placeholders `f/0`/`f/0.2` — so the grid used
  for read-norm, write (`plan_writes`), AND `CameraCaps.fNumberChoices` is consistent and a near-0
  step can never write `f/0`. Threshold 0.5 keeps a genuine `f/0.95` lens.
- **Consequence for the #1304 +/- step (off-grid state):** the recovered `aperture_norm` is 0, so
  `refreshStepDisabled` disables "−" (idx 0) while "+" moves to the first/next enumerated choice —
  the camera exposes no smaller f-number than its first enumerated stop over PTP. No panel change
  was needed; the existing bound-disable logic produces this by construction.
- **Tests:** the proto+relay tests pin the pure aperture selection + parsers (cam1 →
  `av=2·log2(4)`, norm 0, `[4.5,4.8,5.6]`; cam2 → `av=2·log2(2)`, norm 0, `[2.6,2.8,3.2]`; the
  clean-list `f/5.2` case still norm 2/3).


## Relay + service LOGGING is on by default, and gphoto2 shell-outs are BOUNDED (issue 1309, 15.9.2026)

The 2026-09-13/15 half-dead-cambox class lands right after bkshading-relay activity, and each time
it was undiagnosable: the relay emitted ZERO journal lines on a RUNNING unit (`journalctl -u
bkshading-relay -b` = 0 — its subscriber defaulted to info but nothing logged per command), and the
strih service logged NOTHING for a `PUT /api/params` while spamming `WARN relay unreachable` every
2 s (365 KB/run). The 15.9. escalation was "shading crashol po dvoch zdvihnutiach clony" — two
aperture SETs = two gphoto2 shell-outs. The fix makes the whole chain reconstructible + bounded:

- **The relay logs EVERY gphoto2 command at info through ONE centralised seam** `Gphoto2Cli::run`
  (`bkshading/relay/src/transport.rs`): kind (detect/read/set), param + value, the exact argv, rc,
  duration_ms, and on failure the stderr tail — one structured line per command. Startup logs the
  camera-detect result; `note_online_transition` logs one line per camera online/offline FLIP. The
  `Gphoto2Runner` TRAIT is deliberately untouched (the logging + timeout live only in the real
  `Gphoto2Cli`), so every fake-runner unit test stays green in shape. Reads stay cached (issue 1229),
  so info volume is ~3 lines per real read cycle (once per 10 s floor), never per-poll.
- **gphoto2 shell-outs are BOUNDED.** `run_with_timeout` gives every command a hard 8 s timeout
  (`GPHOTO2_TIMEOUT`) that KILLS + reaps the child (stdout/stderr drained on threads so a large
  output can't deadlock the wait) — a gphoto2 hung on a busy USB-PTP device can no longer hold the
  serialized camera lock forever. SET and READ already serialise through the one `read_cache` mutex
  (no parallel fork); on top of that a pure single-flight `SetQueue` (`bkshading-proto`) coalesces a
  burst of SETs latest-wins: the first runs, concurrent SETs fold into `pending`, the in-flight
  worker drains the coalesced latest — so "raising the aperture twice" NEVER forks a second gphoto2.
  `apply()` is unchanged (existing `apply(&req)==count` tests stay green); the HTTP handler calls the
  new `submit()`, which returns `Applied(n)` or `Coalesced` (`202 {"coalesced":true}`).
- **The service logs every `PUT /api/params`** (`forward_set`: id/params/status/latency_ms, error
  body on failure), and the per-poll `relay unreachable` WARN is DOWNGRADED to `debug`; reachability
  is now logged ONCE per transition (`monitor::reach_transitions`, mirroring `fps_alert_transitions`)
  + a 5-min heartbeat count in the pump — so a chronic-down relay is visible without the spam.
- **verify-device `(am)`** HARD-FAILs a box that RUNS the relay if the LIVE unit's `TasksMax` > 512
  (the #1309 blast-radius ceiling, already in the unit) OR an ACTIVE relay emits zero info journal
  lines this boot (an old binary predating info-by-default logging). Relay absent = `na`;
  disabled/inactive (the TEST-mode default per the lifecycle section above) skips the log assertion.
  Pure `relay_blast_radius_verdict`/`relay_tasksmax_within_ceiling`, inserted BEFORE `(q)`.
- **rig-dev-handover-check** gains a `shading` item (`rig_dev_handover_decision.py` + a read-only
  per-cambox ssh+curl probe in the orchestrator): SHADING-ON (enabled+active+online) = OK,
  SHADING-DEAD (enabled but crashed) = FORGOT (the crash class), SHADING-OFF (disabled = the dev
  default) / SHADING-NO-CAMERA / SHADING-UNREACHABLE = neutral → UNKNOWN. So "shading is off on
  cam1" is reported, never discovered, and an all-disabled dev fleet never false-forgots.

## Service redeploy on strih: the installer's start dies with the ssh session — relaunch via the keep-alive task (16.9.2026)

`scripts/bkshading-deploy-service.sh --execute` copies the exe, registers the `bkshading-service` keep-alive task and starts the service from the ssh session; Windows OpenSSH tears that process down at disconnect (the same job-object physics as OBS-over-ssh, issue 859), so 60 s later there is no process and no `:8770` listener while the script printed `OK … Listening`. Recovery = `schtasks /run /tn bkshading-service` over ssh (session-agnostic; the task launches the exe detached) → `keep-alive: bkshading service was not running - relaunched`; verify from dev1 with `curl :8770/api/version`. The relay on a cambox is unaffected (systemd unit). Followup for the script: start via the task, verify from a SECOND connection.


## Immediate control responsiveness — write-burst session + optimistic panel (issue 1337, 17.9.2026)

Owner complaint during live shading: every panel click had a ~1-3 s response and the confirmation
number lagged 2-3 s, and the clona (aperture) would not move from the first click. Root cause: the
relay ran a full `read_raw()` (3 gphoto2 spawns) BEFORE every write + one `--set-config` spawn per
param (~4 processes/click ≈ 1 s); the service `forward_set` shared the 1.5 s poll `reqwest` client
so a ~1 s write timed out mid-apply (no confirmation → the owner re-clicked); the panel dropped the
whole push while `interacting` and had no optimistic echo; and the aperture step read the off-grid
slider norm (0) instead of the real f-number. Fixed across THREE layers, each unit-tested:

### Layer 1 — relay write-burst session (`bkshading/relay/src/burst.rs` + `transport.rs`)
- A persistent `gphoto2 --shell` child (`Gphoto2Shell`) is used ONLY inside a WRITE BURST: opened on
  the first set, kept warm across a burst of clicks, closed after `WRITE_SESSION_IDLE_MS` (5 s) idle.
  Inside a burst each write is planned from the f-number choices read ONCE at burst open (NO
  pre-write read), and applied through the shell — so a click moves the camera in ~150 ms (an
  aperture click then also settles its 0x5007 read-back, issue 1452 below).
- **It is a best-effort OPTIMISATION with a hard CLI FALLBACK.** Any shell error, or no completion
  within `WRITE_SESSION_WEDGE_MS` (3 s), KILLS the child and falls the write back to a per-invocation
  CLI `--set-config` (bounded by the existing 8 s `GPHOTO2_TIMEOUT`). So correctness NEVER depends on
  the shell — a broken/slow shell just always uses the CLI path (still pre-read-free). This is why
  re-introducing the shell here is safe even though issue 1229 REJECTED it for READS: the kill
  boundary + CLI fallback are the whole safety story, and the read path is untouched (still
  per-invocation CLI, floored — the issue-1229 quiet-bus doctrine resumes the moment the burst closes).
- **The `--shell` command grammar (`set-config key=value`) + prompt shape are UNVERIFIED against a
  live camera** — a lane has no gphoto2/camera. The fallback makes that acceptable; the
  supervisor's rig acceptance (below) confirms/tunes the shell speedup. The PURE pieces (the
  `burst_step` state machine, `burst_idle_expired`, the shell-line classifiers, `project_shading`,
  the FIFO `SetQueue`) ARE tested (`tests/burst_1337.rs` incl. a fake `gphoto2 --shell` script).
- **Wedge watchdog:** the shell read is bounded by `WRITE_SESSION_WEDGE_MS` via a reader-thread +
  `recv_timeout` (the `wedge-watchdog-pattern.md` idea — a bounded kill boundary, never an unbounded
  block); the camera lock is never held across an unbounded wait.
- **`SetQueue` is FIFO, not latest-wins coalesce (issue 1309 → 1337):** 20 rapid clicks become 20
  in-order camera moves (the shell makes that fast), still single-flight (never a second parallel
  gphoto2). `read_state` serves cache while the shell owns the camera and does ONE authoritative read
  at burst idle-close; ALL camera access stays serialized (read-cache lock + the new burst lock, lock
  order read_cache→burst, `submit` never nests read_cache under burst → no deadlock).
- `PUT /api/params` now returns `{"applied":n,"state":{...}}` — the projected resulting state (pure
  `project_shading`) so the service can push an immediate confirmation.

### Layer 2 — service dedicated write client + immediate WS push (`aggregator.rs` + `http.rs`)
- `forward_set` uses a DEDICATED write client (1 s connect, 10 s total) — the 1.5 s poll client
  timed out mid-write. After a successful write the service pushes an IMMEDIATE per-camera
  confirmation over the WS (pure `aggregate_with_camera_update` — rebuilds ONLY the target camera's
  view, no fleet re-poll), instead of waiting up to 2 s for the pump tick. The publish handle is
  shared (`Arc<watch::Sender>`) between the pump and `set_params`.

### A pump snapshot never rolls back a write's confirmation (shading#27, v0.2.11)
Live PP cam6 (v0.2.10): a press showed f/3.8, flicked back to f/3.7 ~0.9 s later, settled at the
next pump tick. The pump's relay polls can START before a write and END after its confirmation
push. Rule: `Aggregator::note_write_done` (stamped in `forward_set` only when the relay answered
with its post-write state), `snapshot_timed` returns `polled_from` (taken before the polls), and the
pump publishes `merge_fresher(current, snapshot, polled_from, last_writes)`: a camera written after
`polled_from` keeps its current view. Every writer of `live_tx` uses `send_modify` (the merge must
read the view it replaces under the channel lock; a borrow-then-send can still overwrite a
confirmation landing in between). Never add a `live_tx.send(...)` of a freshly built aggregate.
E2E `fresh-view.spec.js`: its OWN stub relay (:8786, `--apply-writes`) + service (:8787), the stub's
`POST /__lag {"stateDelayMs":1000}` copies the state when a GET arrives and answers later, the test
waits on `GET /__gets` for the pump poll to be in flight, presses ISO + and samples every 100 ms
(pre-fix: 800 x10, 400 x19, 800). A test needing "a poll in flight" needs a stub no other instance
polls.

### Layer 3 — optimistic panel + step-from-real-value (`web/app.js`)
- A click shows its new value immediately as `.pending` (accent + italic), reconciled by the next
  push. `render()` no longer drops the whole push while interacting (that hid every confirmation
  during a click sequence — the number lag); a dragged slider stays protected by the
  `document.activeElement` check in `updateBlock` (never a whole-push drop).
- **ISO + uzávierka share the aperture-style `−`/index-slider/`+` stepper (addendum #1337, owner:
  "selektory na iso ako samostatné tlačidlá je blbosť, daj to ako ostatné" + "uzávierka tiež").**
  The rows of per-value choice buttons (`renderButtonGroup`, `.btn-group`) are GONE — one control
  per parameter, no second way to set it. `ISO_STEPPER`/`SHUTTER_STEPPER` configs drive a shared
  `stepEnum(el, id, cfg, dir)`: it steps ONE enumerated choice from the camera's REAL current value
  (`dataset.isoVal`/`dataset.shutterVal`) via the SAME `stepChoice` (both `iso_choices` and
  `shutter_choices_for_fps` are ASCENDING `Vec<i64>`, so the ascending semantics apply directly),
  then PUTs the ABSOLUTE value (`{iso: v}` / `{shutter: v}`) — NOT a norm (that stays aperture-only).
  The slider is an INDEX (`0..n-1`) over `caps.isoChoices`/`caps.shutterChoices`; `updateBlock`
  positions it via `nearestIndex` (off-grid tolerant) and reconciles the optimistic `.pending` echo.
  Removing the button rebuild retired the write-only `interacting` flag (sliders were already
  `activeElement`-guarded). Pinned by `test_bkshading_webui.py` (steppers present, no `btn-group`,
  `stepEnum` uses `stepChoice`, absolute PUT) + the panel Playwright E2E (ISO 400→800, shutter
  50→60 off-grid onto the grid).
- Aperture stepping uses a JS `stepChoice` MIRROR of the proto `mapping::step_choice`, stepping from
  the camera's REAL current f-number (`dataset.apertureFnum` from `apertureAv`) — an off-grid lens
  (cam1 f/4.0 below the first stop 4.5; cam3 f/3.36) moves ONTO the grid on the first tap instead of
  the pre-fix idx-0 nearest-snap +1. `step_choice` is the pure Rust spec, JS-mirror-pinned by a node
  parity check + `test_bkshading_webui.py`.

### Standing rules that DID NOT change
- **One tap = one PUT, no auto-repeat on hold** (the issue-1229 USB-PTP shared-bus doctrine).
- **The relay is stopped+disabled in `rig-mode.sh test`, started in `event`** (issue 1311) — the
  burst only runs while the relay is live (EVENT mode), so development runs pay no relay bus traffic.
- **NEVER deploy OR restart a cambox relay during production** (the rig-busy-gated deploy + the
  rig-idle-only restart, above). Deploy ORDER for this change: the SERVICE lands on strih anytime
  (owner 17.9.: shading during a live show is allowed), the RELAY lands on the camboxes only OUTSIDE
  production and its restart is a separate rig-idle supervisor step.

### Rig acceptance (supervisor, relay half OUTSIDE production, EVENT mode)
Deploy service → strih (anytime) + relay → camboxes (outside production only), start the relay, then:
set `duration_ms` ≤ 150 ms per set in a burst (relay log); click → confirmed number ≤ 1 s; 20 rapid
clicks = 20 moves (since issue 1452 an APERTURE click that ends a run also settles its 0x5007
read-back, ~0.9-2 s, so for aperture judge the run, not each click: see the 1452 section); cam1
grabber `Streaming: sent/captured` flat during a 60 s burst (issue-1229 metric); no `gphoto2` process 5 s after the burst (`pgrep gphoto2` empty). The `--shell` speedup
itself is UNVERIFIED in code lanes — if the shell path never completes it silently uses the CLI
(still pre-read-free, ~1 set/spawn), which the rig step confirms/tunes.

## Aperture writes converge onto the request; a moved iris is never "ignored" (issue 1452, 19.10.2026)

Live on three bodies (issue 1452 comments 6262112518 / 6262566110): cam6 (Pocket 6K, fw 8.1) moves
its iris on a 0x5007 write but lands ONE listed step PAST the request (f/4.0 -> f/4.5 -> f/4.8);
cam5 (Pocket 4K, fw 9.8) asked for its lowest listed value lands the lens's own wide-open stop
outside its list; cam7 (Pocket 6K, fw 8.6) ACKs and ignores every write. Values between listed ones
are refused on every body (`Invalid Device Prop Format`), so the owner's fine 1/8-stop grid is not
reachable over USB-PTP.

- **Pure decisions in `bkshading/proto/src/aperture.rs`** (std-only):
  `aperture_correction` (overshoot past the request in the direction of the write -> ONE listed
  step back; landed on the request, no move, undershoot, off the list, unknown start, or a list end
  -> none), `aperture_settle` (two equal reads away from the start, or the read bound),
  `aperture_moved` (ANY settled landing away from the start, raw values, so an off-list landing
  counts and a write corrected back onto its start still moved), `not_applied_after_aperture_motion`
  (a moved write drops `apertureNorm`), `fnumber_raw_from_block` (the ONE 0x5007 parser, read.rs
  uses it too).
- **Relay half in `transport` child modules** (`transport/aperture_converge.rs`,
  `transport/burst_apply.rs`): a child reaches the private `BurstSession` without widening it.
  transport.rs is over its size budget, so new burst logic goes into a child, never into
  transport.rs. After a burst SET that wrote `f-number`, the relay reads 0x5007 through the burst's
  OPEN shell every `APERTURE_SETTLE_POLL_MS` (300) up to `APERTURE_SETTLE_MAX_READS` (5), makes at
  most ONE correcting write, settles again. A single click to the listed value the iris already
  holds is not read back (a run's last click always is, below). A write that fell back to the CLI
  has no read-back (no new gphoto2 process per read, issue 1229) and is reported as before.
- **A run of queued aperture clicks settles ONCE, at its last click.** The FIFO drain answers the
  first click's PUT only after the whole run, and the service write client gives up at 10 s, so a
  click with another aperture click already queued behind it (`SetQueue::has_pending_aperture`,
  peeked under the burst lock: order burst -> set_queue, as `submit`) skips its read-back and leaves
  its "before" in `BurstSession.aperture_run_start` and its request in `aperture_run_last_request`.
  The run's last click (`ApertureStart.run_last_request`) is ALWAYS read back, even when it asks for
  the run's starting value; it judges the overshoot direction from the run's previous request (where
  the iris was heading), its settle needs two equal reads (no measured pre-write position inside a
  run), and its landings are compared with the run's start for the moved/ignored report. Known
  limits: the queue peek cannot see that a queued aperture SET will be refused (a combined
  `{apertureNorm, fps}` with an unlisted fps — the panel never sends one), which leaves the run
  unmeasured and flagged as before; each queued write still pays the 300 ms shell quiet gap, so
  ~30 queued clicks still reach the 10 s write-client limit (unchanged by this ticket); a run whose
  last click repeats the previous request (a repeated absolute Stream Deck press) has no direction
  to judge an overshoot by, so it is not corrected (the report stays honest: moved, real value).
- **A status read never waits on a settle.** One settle costs the 300 ms write quiet gap plus 2-5
  shell reads 300 ms apart: ~0.9 s on a moving body, ~1.8-2 s on cam7 (the full bound), ~2 s with
  a correction — past the service's 1.5 s poll timeout (the panel would show the relay offline).
  `read_state` therefore try-locks the burst; on `WouldBlock` it answers `busy_burst_state`: the
  `CameraSession.live_projection` the drain publishes (`publish_projection`: the projection, else
  the burst-open state) after the open read, after the writes, after the settle, on every error
  path, cleared at idle-close; else the last cached read; else offline (only on the very first
  burst after a relay start, before any read filled the cache). It is a leaf lock. Any NEW long step
  inside the burst drain must publish before it starts.
- **Report:** `BurstSession.aperture_raw` (seeded from the burst-open read via
  `read::current_fnumber_x100`, then each settled landing) is the next write's "before";
  `aperture_moved` of the LAST aperture write is taken at the idle-close. A moved write is not in
  `notApplied`; the projection shows the settled landing (`aperture::landed_aperture`) and the
  idle-close read carries the camera's own value. No wire field was added (`apertureLanded` in the
  design was optional: the params already carry the real value).
- **Tests:** `proto/tests/aperture_converge_1452.rs` (the decision table, the one-step bound swept
  over every position) and `relay/tests/aperture_converge_1452.rs` (a STATEFUL fake `gphoto2 --shell`
  whose 0x5007 moves like cam6 / cam7 / an up-and-down overshooter / a shell that dies on the
  read-back, driven through the real `CameraSession` burst; `with_aperture_settle_poll_ms` shortens
  the poll; one test spawns the write on a thread and times a concurrent `read_state`, another
  queues a second click behind the first and expects one settle for the run).
- **Open with the main (not decided in the lane):** no correction when the overshoot lands on the
  first/last listed value (the design's table); an off-list START (cam1 at f/4.0 below its 4.5
  grid) has no index, so it is never corrected (a raw-value direction would cover it); a correction
  that overshoots back onto the START reports "moved" with the iris where it began (synthetic so
  far: cam6 lands exactly on downward writes).
- **Live acceptance (supervisor, outside production, rig-busy gated):** deploy the relay to
  cam5/cam6/cam7 (`scripts/bkshading-deploy-relay.sh`), then on cam6 4.0 -> request 4.5: lands 4.5
  (relay log `aperture write overshot; one correcting step back`), or shows 4.8 without the red
  flag; cam7 still flagged; a SET of the value the iris already holds (Stream Deck absolute) does
  not move it (the no-read-back skip assumes so); during a 3-click aperture run the panel stays
  online and the run settles once, on the LAST request (not paused at an earlier click's landing:
  the run's settle has no start value to wait away from); a quick + then - run back to the start
  value ends on it. The 300 ms poll is unverified against a real iris's travel
  time: if a real overshoot reads as "not moved", raise the poll, never the read count first.

## Panel Playwright E2E gotchas — the PWA service worker defeats `page.route`, and 4xx/5xx fixtures are console errors (issue 1343, 18.9.2026)

- **`sw.js` (issue 1305) is a passthrough SW that `clients.claim()`s the page on activate. From that
  moment the page's fetches run THROUGH the SW and Playwright's `page.route()` no longer intercepts
  them** — an offline test that routes `/api/*` sees its first poll intercepted and every later poll
  answered by the real service (CI run 35388393361: the banner never showed, the fixture got
  overwritten). `panel.spec.js` neutralises the registration in a `test.beforeEach` init script
  (`navigator.serviceWorker.register` → a never-settling promise, silent). NOT Playwright's
  `serviceWorkers: "block"` — it logs a "Service Worker registration blocked by Playwright" console
  WARNING that trips the zero-console gate.
- **Chromium logs EVERY 4xx/5xx resource load as a console error** ("Failed to load resource: the
  server responded with a status of 503"), exactly like `route.abort()`'s `net::ERR_FAILED`. An
  "unreachable service" fixture that must keep the console clean answers `200` with a NON-JSON body;
  the poll's `r.json()` throw takes the same offline path as a real failure.
- (Pre-v0.2.10, the old JS panel.) Reproduce a panel E2E locally with ZERO builds: `python3 -m http.server 8799 --directory
  bkshading/service/web` + the Playwright MCP `browser_run_code_unsafe` with the test's own init
  script + route (the banner logic, routes and console gate all run without the Rust service).
  Or run the spec itself: `npm install @playwright/test@1.58.2` in a scratch dir (its chromium
  revision 1208 is already cached on dev1), copy `panel.spec.js` + `fixtures/` there, and give it a
  config whose only webServer is that static server; set `PREVIEW_SVC_BASE_URL` for the preview
  tests. Run the same spec against the pre-fix `web/` (exported from git) to see it RED.
- **The preview tests use a SECOND service instance** (issue 808): `e2e-preview-config.toml` on
  `:8782`, one camera WITH `ndi_preview` whose feed is absent (CI's `--features ndi` build loads no
  libndi). The issue-1304 tests keep their one params-only camera on `:8780`. A second camera in the
  shared config would make their unscoped `[data-role="aperture-inc"]` locators match two blocks
  (strict-mode violation). The preview spec addresses `:8782` by absolute URL.
- **A JPEG fixture trips the staging secret scanner** (`block-sensitive-staging.sh` reads its bytes
  as a high-entropy blob), whether inlined as base64 or committed as a binary file. It is not a
  secret: stage it with `# airuleset:secret-ok <what it is>` on the `git add`.

## The service's own HTTPS — `[tls]`, in-process ACME, `Aggregate.tls` (shading#41, v0.2.18)
The airuleset #1414 standard (fohmixer-hub #17 ported): one name on LAN and internet; on the LAN
the router CNAMEs it to the strih, which serves TLS itself. strih-snv has no `[tls]`: its page goes
through the tunnel. Since 1.2.1 (shading#120) the certificate is the shared part's, `wstack-https`
(a fault or a wish goes to zbynekdrlik/wstack); ours are `service/src/tls.rs` (token file's mode, the
certificate of an older release, `TlsState`) and `service/src/https.rs` (listener). Contract:
`docs/CONTRACT.md` "The service's own HTTPS".
- **axum stays 0.7, so our axum-server is 0.7.3**; wstack brings 0.8 beside it. With axum 0.8
  `wstack_https::serve` could replace `https.rs`. Never pull `aws-lc-rs`: everything on `ring`.
- **Without `[tls]` nothing runs**: `Aggregate.tls` is `skip_serializing_if = None`, so
  `/api/cameras` keeps `{cameras, version}` (pinned by `tests/it/tls_41.rs`).
- **`tls.serving` = a certificate AND a live server task.** `main.rs` makes the `TlsState` and
  `agg.set_tls` BEFORE the first snapshot, so the first `/ws` push already carries `tls`.
- **Tests never reach Let's Encrypt**: a stored certificate with 90 days left and no token.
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

## Recording on the cameras' cards (shading#87, v0.2.48)
- The panel shows NOTHING about recording (owner, 23.12.2026): only the API, for Companion.
- Known only from cam5's swagger and answers without a card (22.12.2026). NOT seen on a real camera: a start
  over REST at all, how long `recording` lags behind it (the relay allows 3 s), whether HDMI stays
  undisturbed, `workingset` with a card in it, how a full card reads, a 6K's firmware 8.6.
- Unknown is its own state everywhere: `recording: null` is never shown as idle. The relay drops a value at the
  second failed read and asks again every 2 s; the service alarms after 6 s of silence of a camera that should record or did.
- The record lane has its own read floor on purpose: each write's read-back renews the exposure cache, so with
  the grader or a drag running a read hung on it would not come for minutes.
- A start's outcome is judged by the read-back alone, also when its POST got no answer. What was asked for is in the
  service (`RecordBook`), written before the relay is asked; the alarm comes from comparing the two.
- A press ends in ONE publish with the relay's state (`Aggregator::finish_record`): ending it first and
  publishing the state after would show an alarm on every start.
- `GET /api/cameras` must not teach the book anything (`Learn::Nobody`): its polls are not merged with the
  last write, so an old "idle" would reset the running time.
