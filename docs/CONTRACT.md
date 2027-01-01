# shading ↔ camera-box contract

shading owns the bkshading code, its tests and its releases. camera-box pins a release, deploys it
to the boxes and runs the whole-system gates (shading#1, agreed 2.11.2026, the intercom model).
Everything below is what camera-box reads. Changing any of it is a breaking change: bump the
version, update this file, and tell camera-box before the release.

Tests that pin this contract here: `bkshading/relay/tests/it/contract.rs`,
`bkshading/service/tests/it/check_config.rs`, `tests/python/test_release.py`.

## Releases

- A release is the GitHub Release `vX.Y.Z` of `zbynekdrlik/shading`, where `X.Y.Z` is
  `[workspace.package].version` in `Cargo.toml`. All crates carry that one version.
- It is published only by the `release` job of CI, on a push to `main`, after every gate passed
  (`bkshading`, `bkshading-windows`, `coverage`, `python-tests`). The tag points at that commit.
- **Published assets never change.** A re-run leaves a complete release alone; a partial release
  fails the job and is fixed by hand. Pin a tag and a sha256, never `latest`.
- A tag always points at the commit whose gates built its assets: a `main` push whose version is
  already tagged on another commit fails instead of releasing.
- Assets, each with a `<asset>.sha256` in `sha256sum` format (`<hex>  <asset>`):

| Asset | Content | Runs on |
|---|---|---|
| `bkshading-relay-linux-amd64` | relay binary, x86-64 ELF | camboxes |
| `bkshading-relay-linux-arm64` | relay binary, AArch64 ELF | handheld SBC |
| `bkshading-service-linux-amd64.tar.gz` | `bkshading-service/bkshading` (executable) + `bkshading-service/web/` | strih (Linux) |
| `bkshading-service-windows-amd64.exe` | service binary, PE | Windows strih PC, if any still runs it |
| `bkshading-picture-linux-amd64.tar.gz` | `bkshading-picture/bkshading-picture` (executable) + `bkshading-picture/bkshading-picture.service`; since shading#82, additive | strih (Linux) with an NVIDIA card and vswitcher, optional |

The panel web assets are also embedded in the service binary; `web/` is a copy, not needed at
runtime.

The Linux binaries are built on Ubuntu 24.04 and link dynamically against its glibc: none needs more
than GLIBC_2.39, and CI refuses one that does. A box with an older glibc cannot run them. The service
of some releases before 1.5.0 (1.3.1 and 1.4.0 among them) needs GLIBC_2.43 (shading#133).

## Relay (`bkshading-relay`)

- **Version:** `bkshading-relay --version` prints exactly one line, `bkshading-relay X.Y.Z`. The
  last word is the version (camera-box `scripts/lib/bkshading-relay-version.sh`).
- **Listen:** `0.0.0.0:8771` by default (`--bind`). HTTP routes: `GET /api/state`,
  `PUT /api/params`, `GET /api/detect`, `GET /healthz` (since v0.2.24 also the Bluetooth
  controls, since v0.2.40 `PUT` / `GET /api/focus` and `GET /api/focus-assist`, all below).
- **Install path:** camera-box installs it as `/usr/local/bin/bkshading-relay` and owns the unit
  (`systemd/bkshading-relay.service` stays in camera-box).
- **Environment** (camera-box writes it into the `relay.env` the unit loads):
  - `BKSHADING_REGISTER_URL`, `BKSHADING_RELAY_ID` — announce the relay to the service
    (`--register-url`, `--relay-id`).
  - `CAMERA_BOX_CAPTURE_FPS` — the box's grab rate, reported to the service.
  - `BKSHADING_RELAY_MIN_READ_INTERVAL_MS` — tunes the camera read floor (default 10 000 ms; it
    can never be switched off).
  - `BKSHADING_FOCUS_PEER` — optional, since v0.2.49 (`--focus-peer`, shading#94): the one IPv4
    address besides the box itself that may use the focus routes (below).
  - `BKSHADING_CAMERA` — optional fixed camera address `host[:port]` (`--camera`); unset = find
    the camera on its `cdc_ncm` link (below).
- **Bluetooth LE transport (since v0.2.20, shading#45, additive; owner exception 14.12.2026: the
  gimbal handheld ONLY).** The default stays REST (`--transport rest`); nothing changes for a
  cambox or a USB handheld, and a relay.env without the keys below behaves exactly as before.
  - `BKSHADING_TRANSPORT=ble` (`--transport ble`) + `BKSHADING_BLE_ADDRESS=AA:BB:CC:DD:EE:FF`
    (`--ble-address`): the relay drives the camera over the Blackmagic Camera Control BLE service
    instead of its USB-C (the gimbal holds that port). `--transport ble` without an address refuses
    to start.
  - Runtime needs on the box: a Bluetooth LE adapter and `bluetoothd` (BlueZ) on the system D-Bus.
    libdbus is linked statically (vendored), so the binary needs no `libdbus` package.
  - One-time pairing, as root on the box, with the camera's Setup > Bluetooth menu open:
    `bkshading-relay ble-pair --ble-address <MAC>` (type the 6-digit PIN the camera shows, or
    `--pin-file <path>` and write the digits there). `bkshading-relay ble-scan` lists Blackmagic
    cameras in range. The bond is BlueZ's (`/var/lib/bluetooth`), so a read-only root needs that
    directory writable or the pairing done before the root goes read-only.
  - The HTTP API, `RelayState` and the `notApplied`/`notAppliedReason`/`outsideChanges` meanings
    are unchanged (no new field in v0.2.20; v0.2.24 adds the Bluetooth controls below). Over BLE: `offlineReason` is `no-camera-link` while the link is
    down; a failed GATT write answers 502 `x-bkshading-reason: camera-not-answering`; `fps` is
    read-only (`caps.fpsChoices` is `[]`, an `fps` SET answers 422); `irisRangePos` is `null`;
    the camera does not echo a write, so since v0.2.21 a SET answers 200 at once with the written
    values (unconfirmed); the camera's next state dump (a Bluetooth reconnect, ~2 s after the
    writes, at most once per 10 s) confirms them, and a value it did not take shows as an `outsideChanges` entry from the
    written value (the existing meaning: a read differs from the relay's last write). A SET waits
    (at most 8 s) while such a reconnect is in progress. v0.2.20 answered 502
    `camera-not-answering` when no dump came (on the real camera: always);
    `apertureStep` is one step of the lens's own aperture ordinal.
  - `--version` and every other flag are unchanged; the subcommands are new.
- **Bluetooth from the panel (since v0.2.24, shading#45, additive).** The operator switches an
  Orange between USB-C and Bluetooth and pairs the camera by typing its PIN in the panel; no
  terminal step. New relay routes: `POST /api/ble/pair` (`{"address"?}`), `POST /api/ble/pin`
  (`{"pin":"123456"}`), `PUT /api/transport` (`{"transport":"rest"|"ble","bleAddress"?}`); each
  answers `{ok, refusal?, cameras[], restarting}`. `RelayState.bluetooth` (new, `null` from an
  older relay): `{transport, address, supported, pairing: {phase, address, error, ageMs} | null}`.
  The service forwards them at `POST /api/cameras/<id>/ble/pair`, `.../ble/pin` and
  `PUT /api/cameras/<id>/transport`, only for an `sbc-relay` camera. What it means for the box:
  - **The relay itself remounts the read-only root** (`mount -o remount,rw /` .. `remount,ro`,
    `findmnt -no OPTIONS /` read back) for a pairing (BlueZ writes the bond to
    `/var/lib/bluetooth` only then) and for a transport switch. It runs as root (the unit already
    does). A root it could not make ro again is an ERROR in its journal and `root-left-rw` in the
    answer.
  - **The relay writes `/etc/bkshading/relay.env`**: a switch sets `BKSHADING_TRANSPORT=rest|ble`
    and `BKSHADING_BLE_ADDRESS=<MAC>` (replaced in place or appended), every other line byte for
    byte, through a temp file + rename. A provisioning check that grades relay.env byte for byte
    must accept those two lines.
  - **A switch restarts the relay by exiting with code 75** after its answer: the unit must stay
    `Restart=on-failure` (or `always`) and load relay.env with `EnvironmentFile=`, which systemd
    re-reads at every start. A unit without a restart on failure leaves the relay stopped.
  - The relay never restarts `bluetoothd`.
  - **A cambox serves none of this:** a relay on a box with `/usr/local/bin/camera-box` has no
    Bluetooth routes (404) and reports `"bluetooth": null`; it never remounts that root nor writes
    its relay.env. Only the handheld Orange does.
- **The connection dialog (since v0.2.25, shading#45, additive).** New relay routes:
  `POST /api/ble/scan` (the Blackmagic cameras in range, ~6 s), `POST /api/ble/cancel` (ends a
  running pairing, always 200) and `PUT /api/ble/name` (`{"address":"AA:..","name":"cam5"}`, an
  empty name removes it, at most 32 characters). `POST /api/ble/pair` takes an optional
  `"connect": true` (the relay switches to that camera in the same rw window once paired and
  restarts like a switch). `cameras[]` entries gain `rssi`, `paired`, `connected`, `inUse`,
  `customName`; `RelayState.bluetooth` gains `customName` + `advertisedName`; a pairing can end
  `failed` with error `canceled`, or `paired` with `canceled` / `not-switched` (bonded, the relay
  did not switch). A failed scan answers 500 with the new refusal `scan-failed`. The service forwards them at `.../ble/scan`, `.../ble/cancel`
  and `PUT .../ble/name`. What it means for the box:
  - **The relay writes `/etc/bkshading/ble-names.json`** (the operator's camera names, a JSON
    object MAC -> name) in the same rw/ro remount window, temp file + rename. A provisioning check
    must leave that file alone; a missing file = no names.
- **Camera transport (since v0.2.0, shading#6 — breaking).** The relay no longer uses `gphoto2`
  or PTP. It drives the camera through the official Blackmagic REST API, over the camera's own
  USB-C network link (CDC-NCM, Camera OS 9.x), with no authentication:
  `http://<camera>:80/control/api/v1/<endpoint>`.
  - `gphoto2` is no longer a runtime dependency of the relay, and the `--gphoto2` flag is gone. A
    unit that passes it fails to start; camera-box's unit does not pass it.
  - **Finding the camera.** By default the relay looks at every network interface whose kernel
    driver is `cdc_ncm` (the kernel names it `enx<mac>`) on a Blackmagic USB device (vendor id
    `1edb`; a 2.5G dongle or a tethered phone on the same driver is skipped). It takes the DHCP
    server address from systemd-networkd's lease `/run/systemd/netif/leases/<ifindex>`
    (`SERVER_ADDRESS`, else `ROUTER`). Without a lease file it falls back to the other host of the
    link's own /30 (`ip -4 -o addr show dev <iface>`). The camera is that DHCP server: it hands the box one address of a /30 (cam5:
    camera `172.25.77.161`, box `.162`).
  - **Confirming and naming it (v0.2.2).** `GET system/product` names the camera when the firmware
    serves it. Otherwise (the Pocket 6K at fw 8.6 answers 404) the camera is confirmed by `GET
    lens/iris` 200 carrying a real `apertureStop`, else `GET /system` 204 (or a 2xx with an empty or
    JSON body; an HTML page is not a camera). A 500 or 503 from `system/product` is not taken as
    "not served": the next read probes again. A camera found this way is named by the USB product string of the
    vendor-1edb device behind the link (`Pocket Cinema Camera 6K`), else "Blackmagic camera".
  - **Camera-side prerequisite:** the camera serves REST only with **Blackmagic Camera Setup →
    Network access → "Web media manager" enabled** (live on the 6K at fw 8.6). Without it the link
    comes up and DHCP works, but nothing answers HTTP, and the relay reads the camera offline.
  - **Override.** `BKSHADING_CAMERA=<host[:port]>` (or `--camera`) skips discovery and uses that
    address.
- **The camera link — camera-box installs this `.network` file** on every box that runs the relay
  (camboxes and the handheld SBC). It must be on the box and `systemd-networkd` enabled for
  discovery to work. The link comes up DOWN and NetworkManager leaves it unmanaged; networkd
  brings it up. Leases live in `/run`, so the read-only root is fine.
  - DHCP only: no default route, no DNS, no NTP, nothing else from the camera, and the box never
    waits for the link at boot.
  - The `05-` prefix sorts it before netplan's `10-netplan-*` files. No other netplan, networkd or
    NetworkManager match on `enx*` may claim this link (camera-box's issue-1155 netplan trap).
  - It matches the driver AND Blackmagic's USB vendor id. A `Driver=cdc_ncm` match alone would
    also claim a cdc_ncm uplink (an RTL8156 2.5G dongle, a dock) and strip its route and DNS.

```ini
# /etc/systemd/network/05-bkshading-camera.network
# shading#6: the Blackmagic camera's USB-C network link (CDC-NCM). The camera is the DHCP server
# of a /30; the bkshading relay reads its address from this link's lease.
[Match]
Driver=cdc_ncm
Property=ID_VENDOR_ID=1edb

[Link]
RequiredForOnline=no

[Network]
DHCP=ipv4
LinkLocalAddressing=no
IPv6AcceptRA=no

[DHCPv4]
UseRoutes=no
UseGateway=no
UseDNS=no
UseNTP=no
UseHostname=no
UseDomains=no
```

- **REST endpoints.** The relay uses these endpoints, and camera-box's E2E test-camera step should
  read and set the camera through the same ones while the relay is stopped; the gphoto2 keys are
  gone. Field names are Blackmagic's (`RESTAPIforBlackmagicCameras.pdf`).

| Endpoint | JSON | Relay use | Was (gphoto2) |
|---|---|---|---|
| `system/product` | `{deviceName, productName, softwareVersion}` | read: proves a camera answers; `productName` is the reported model | `--auto-detect` |
| `video/iso` | `{iso}` | read + set | `iso` |
| `video/supportedISOs` | `{supportedISOs: [int]}` | read (the ISO choices) | `iso` choices |
| `video/shutter` | `{shutterSpeed}` (1/N s) or `{shutterAngle}` (degrees × 100) | read + set, in the unit the camera reports | `d002` (angle × 100) |
| `video/supportedShutters` | `{shutterSpeeds}` or `{shutterAngles}` | read (the shutter choices) | — |
| `video/whiteBalance` | `{whiteBalance}` (Kelvin) | read + set | `d004` |
| `video/whiteBalance/description` | `{whiteBalance: {min, max}}` | read (the Kelvin range) | `d004` range |
| `video/whiteBalance/doAuto` | no body | set (`autoWb: true`) | — |
| `video/whiteBalanceTint` | `{whiteBalanceTint}` | read + set | `d005` |
| `lens/iris` | `{apertureStop, normalised, apertureNumber, continuousApertureAutoExposure}` | read + set, **set `apertureStop` only** (the other two answer 204 and do not move the iris, live on cam5); `normalised` is read as `params.irisRangePos` (v0.2.3) | `f-number` / `0x5007` |
| `lens/iris/description` | `{controllable, apertureStop: {min, max}}` | read (the aperture grid's ends) | `f-number` choices |
| `lens/focus` | `{normalised}` (0..1) | read; set only through the relay's `PUT /api/focus` (v0.2.40, shading#74), never by `PUT /api/params` | `d003` |
| `lens/zoom` | `{focalLength, normalised}` | read only (v0.2.5): `focalLength` keys what the relay learns about the lens's aperture steps; a body without it is fine. Also read for `GET /api/focus-assist` (v0.2.41, shading#74) | — |
| `system/format` | `{codec, frameRate, offSpeedFrameRate, min/maxOffSpeedFrameRate, recordResolution, …}` | read; set `{codec, frameRate, recordResolution, sensorResolution}` = the camera's own values (one it does not report is left out) with the new rate (v0.2.43, shading#79; before that `{frameRate}` alone, which the Pocket 4K refuses), never `offSpeedEnabled`. Its `offSpeedEnabled` is also read for `GET /api/focus-assist` (v0.2.42, shading#77) | `d006` / `d007` |
| `system/supportedFormats` | `{supportedFormats: [{codecs, frameRates, recordResolution}]}` | read (the settable frame rates) | `d006` choices |
| `colorCorrection/{lift,gamma,gain,offset}` | `{red, green, blue, luma}` | read + set (v0.2.44, shading#83), only the given fields | — |
| `colorCorrection/contrast` | `{pivot, adjust}` | read + set (v0.2.44, shading#83) | — |
| `colorCorrection/color` | `{hue, saturation}` | read + set (v0.2.44, shading#83) | — |
| `colorCorrection/lumaContribution` | `{lumaContribution}` | read + set (v0.2.44, shading#83) | — |
| `transports/0/record` | `{recording}` | read right before a switch to Blackmagic RAW (v0.2.44, shading#83), and at the read floor (v0.2.48, shading#87); `POST` without a body starts a recording, `PUT {recording}` only where the POST answers 404 or 405 (v0.2.48) | — |
| `transports/0/stop` | no body | `POST` stops the recording (v0.2.48, shading#87) | — |
| `media/workingset` | `{workingset: [null \| {activeDisk, volume, deviceName, remainingRecordTime, remainingSpace, totalSpace}]}` | read only, with the recording state (v0.2.48, shading#87) | — |
| `monitoring/display` | `{displays: [name]}` | read only: once per camera link for the displays whose LUT state is read (v0.2.31, shading#47), and once more, repeated until it names a display or is not served, for `GET /api/focus-assist` (v0.2.40, shading#74) | — |
| `monitoring/{display}/focusAssist` | `{enabled}` | read only, and only for `GET /api/focus-assist` (v0.2.40, shading#74); the name percent-encoded | — |
| `monitoring/{display}/displayLUT` | `{enabled}` | read only (v0.2.31, shading#47): whether the display LUT is applied on that output; the name percent-encoded | — |
| `presets/active` | — | NOT read since v0.2.32: a preset is not a LUT (owner 16.12.2026, shading#47). v0.2.31 read it | — |

- **What changes for a reader of `GET /api/state`:**
  - `params.focusDistance` (the raw PTP `d003`) is always `null` now. The focus position is the
    new `params.focusNorm` (`lens/focus normalised`, 0..1, read only).
    - camera-box's issue-1238 preflight prints its `d003=` line only when `focusDistance` is
      present, so it prints nothing until it reads `focusNorm` instead.
  - `params.apertureAv` is always the camera's TRUE f-stop (`lens/iris apertureStop`). The
    display shows it as it is.
  - **New field `params.irisRangePos` (v0.2.3, additive, read only).** It is `lens/iris
    normalised`: the iris's place in the lens's own range, a number from 0 to 1.
    - `0` = the iris is wide open (the lens's smallest f-number at the current zoom). `1` = the
      iris is fully closed. Values between are fractional. A camera value outside 0..1 is clamped.
    - `null` when the camera does not give `normalised`.
    - It is the lens's ends even when the firmware has no `lens/iris/description` (Pocket 6K at
      fw 8.6). Live on cam3 at 24 mm, wide open: `{"apertureStop":4.0,"normalised":0.0}`. A
      variable-aperture zoom moves its wide end with the focal length, and `normalised` follows it.
    - The relay never writes it: a `normalised` write answers 204 and does not move the iris.
    - An older relay does not send it. A reader that does not know it ignores it.
    - **v0.2.5 (additive meaning, same field):** it also reads `0` / `1` while the iris sits on an
      end the relay LEARNED at the current focal length (below, `apertureStep`), even when the
      camera's `normalised` says otherwise. The Pocket 4K measures `normalised` against the
      `lens/iris/description` range, so at a zoom's wide end it never reaches 0 (cam5 at 108 mm:
      0.0387 at its widest 4.4, description min 4.1). Away from a learned end it is the camera's
      value as before. A reader that treats 0 / 1 as "at that end" needs no change.
    - The panel disables `-` at `0` and `+` at `1`, and a slider release past a reached end sends
      nothing.
  - **New field `offlineReason` (v0.2.6, shading#14, additive).** Why the relay cannot reach its
    camera this cycle, so the panel can tell the operator what to switch on. Every other key keeps
    its name and meaning.
    - `null` while `online` is true, or when the relay cannot tell. A relay older than 0.2.6 does
      not send it (a reader that does not know it ignores it).
    - `"no-camera-link"`: the box has no Blackmagic `cdc_ncm` link (no `enx` interface of vendor
      `1edb`): the camera is off, not on USB, or the cable is out.
    - `"camera-not-answering"`: a link (or the `BKSHADING_CAMERA` address) is there, but no camera
      answers HTTP: no DHCP address yet, connection refused or timed out, or a 5xx (500/503) on a
      probe while the camera boots; also a camera that stopped answering mid-read.
    - `"rest-off"`: something answers HTTP at the camera's address, but not the REST API: a
      redirect (307), 404 on `system/product`, `lens/iris` and `/system`, or a web page; also a camera
      found before whose every read endpoint now answers that way. This is **Web media manager
      OFF** (live on PP cam7: 307, then 404).
    - Values may be added later; a reader must treat an unknown value as "offline, reason
      unknown".
  - **New field `outsideChanges` (v0.2.19, shading#46, additive).** The camera values that
    changed with NO write of this relay in between (something outside shading moved them: the
    camera body, a Bluetooth app, ATEM camera control). A list, oldest first, at most 10, kept for
    the relay's lifetime; `[]` when nothing changed that way. Each entry is
    `{"key", "from", "to", "atMs", "ageMs"}`:
    - `key`: `aperture` (f-number, two decimals), `iso`, `shutter` (denominator, 100 = 1/100 s),
      `kelvin` or `tint`. ND and gain are not read. A reader must ignore a key it does not know.
    - `from` / `to`: numbers; `from` is the relay's last write read-back or last read, `to` the
      value the camera reported instead.
    - `atMs`: when the relay read it, Unix milliseconds on the relay box's wall clock. A handheld
      SBC has no RTC: before NTP this can be days off.
    - `ageMs`: how long ago, in milliseconds, when the relay read the state that carries it (the
      relay's monotonic clock, right even when its wall clock is not; as old as that read). Prefer
      it to `atMs` for display. Optional for a reader (`null` = not sent).
    - Each new entry is also one WARN journal line:
      `camera value changed outside shading key=<key> from=<from> to=<to>`.
    - Compared on every plain read (every ~10 s, the read floor); a write's read-back and a read
      during a write are never compared, and a failed write leaves no value to compare with. A
      value a read-back may have read before it settled (the iris after a press or an absolute
      iris write without the iris wait; kelvin and tint after an auto white balance; the shutter
      after a frame-rate write) is taken quietly by the next read. The f-number is compared with
      a 0.05 tolerance. A value the read does not report keeps its last value, so a change made
      while the camera was unreadable is reported when it is back.
    - An older relay does not send it. A reader that does not know it ignores it.
  - **New field `lut` (v0.2.31, shading#47, additive).** The camera's display LUT state:
    `{"displays": {"<name>": <bool>}, "selected": <int> | null, "unread": ["<name>"]}` (`unread` only when not empty), or
    `null` when the camera tells nothing (offline, a firmware that answers 404 to every LUT
    endpoint) and from an older relay.
    - REST: `displays` = `monitoring/{display}/displayLUT` `enabled` per name of
      `monitoring/display` (a display whose read failed is in `unread`, never `false`). A camera that does not answer at all ends the LUT read at once: the
      displays not read yet are `unread`. No REST endpoint names WHICH LUT is loaded, so two different LUTs that
      are both enabled read the same.
    - Bluetooth (the gimbal handheld): one display `ble` from 1.15 Display LUT
      `[selected, enabled]`; it is `true` only when enabled AND a LUT is selected (selected 0 =
      none). `selected` is that index (0 none, 1 custom, 2 film to video, 3 film to extended
      video).
    - v0.2.31 also sent `"preset"` (the active `.cset`); v0.2.32 removed it because a preset is not
      a LUT (owner 16.12.2026). A reader ignores it when an older relay still sends it.
    - Read on every plain read (the read floor, ~10 s); the display list once per camera link.
      A write's answer carries the last read state (no LUT GET on the write path). A change is
      one INFO journal line `camera display LUT state`.
    - A reader that does not know it ignores it.
  - `caps.fNumberChoices` is NOT the lens's steps. It is only the positions the absolute aperture
    slider writes: the nominal 1/3-stop marks between the ends of `lens/iris/description` (the
    first and last entries are those ends). The camera snaps such a write to its nearest own step.
    - Lens steps depend on the lens AND the zoom. cam5 at 108 mm lands on 4.4 4.8 5.2 5.6 6.2
      6.7 7.3 8.0 while its description says min 4.1. The PP 6K has 1/6 steps near open (2.8
      2.9 3.1 3.2 3.3 3.5). No grid can list them, so +/- never step this grid: see
      `apertureStep` below.
    - `params.apertureNorm` is the slider position nearest the true f-stop.
  - `caps.fpsChoices` are the frame rates the camera lists for its current codec and resolution,
    × 100 (`"23.98"` = 2398).
  - `params.sensorFps100` is the off-speed rate (`offSpeedFrameRate` × 100).
  - `camera` is the product name (`Blackmagic Pocket Cinema Camera 4K`). It was the gphoto2
    `--auto-detect` model.
- **Not every firmware serves every endpoint.** Every capability endpoint is optional. One the
  firmware does not serve (404/501) is logged once at INFO. Any other failure (a 500 while
  booting, a body that does not decode) is logged every cycle, and is never taken for "not served".
  The relay falls back to:
  - ISO: the standard Pocket list 100 .. 25600 in 1/3 steps;
  - shutter: the standard denominators no faster than the frame rate;
  - white balance: 2500 .. 10000 K;
  - lens range: unknown.
    - The absolute slider uses f/2.8 .. f/22, widened to every f-stop the lens has reported on
      this link.
    - A slider position past the real end of the lens may be refused with 400. The relay reports
      that as `notApplied: apertureNorm`, not as an error.
    - For `apertureStep`, the iris's `irisRangePos` (`lens/iris normalised`) gives the ends first:
      a press toward the end the iris is at is `notApplied` at once, with no probe (v0.2.3). A
      camera without `normalised` still probes: a press the iris does not follow means the end of
      the lens, and a probe the camera refuses with 400 is the end of the lens too; since v0.2.5
      both report `notApplied: apertureStep`. With a KNOWN range, a 400 is a refused write (502),
      as before.

  What two bodies serve, read live:

| Endpoint | Pocket 4K fw 9.8 (SNV cam5) | Pocket 6K fw 8.6 (SNV cam3) |
|---|---|---|
| `system/product` | 200 | **404** |
| `system` | — | 204 |
| `lens/iris`, `lens/focus`, `lens/zoom` | 200 | 200 |
| `lens/iris/description` | 200 | **404** |
| `video/iso`, `video/whiteBalance`, `video/whiteBalanceTint` | 200 (PUT landed live) | 200 |
| `video/shutter`, `video/gain` | manual | 200 |
| `video/supportedISOs`, `video/supportedShutters` | manual | **404** |
| `video/whiteBalance/description`, `video/shutter/description` | manual | **404** |
| `system/format`, `system/supportedFormats` | 200 (PUT landed live) | 200 |
| `video/ndFilter`, `system/supportedCodecFormats`, `system/supportedVideoFormats` | manual | **501** |

  "manual" = documented, not read live on that body. The 6K's own `/control/documentation.html`
  lists only the paths it serves.

- **Verified live vs. from the manual.** `system/product`, `lens/iris` GET and PUT
  `{apertureStop}`, `lens/zoom` and `lens/focus` were read on cam5 (Pocket 4K, fw 9.8). The 6K at
  fw 8.6 (cam3) answered every endpoint in the table above, and the iris walk landed on each of
  its 1/6-stop steps. The following come from Blackmagic's manual and are UNVERIFIED on a camera until the
  first live run:
  - `doAuto` (its read-back may still show the Kelvin from before auto WB finished);
  - `PUT video/shutter`;
  - the `supportedFormats` / `supportedShutters` shapes;
  - systemd-networkd's lease path on the box;
  - the `Property=ID_VENDOR_ID` match (`1edb` itself was read live).
- **What changes for a writer of `PUT /api/params`:**
  - **New field `apertureStep` (v0.2.1, additive).** Its SIGN is the direction (`1` = a larger
    f-number, `-1` = smaller); the size is ignored. It moves the aperture by exactly ONE of the
    lens's own steps.
    - The relay reads the TRUE current f-stop and writes a target 1/16 stop away.
    - It waits up to 0.5 s for the iris (1.2 s before v0.2.5; live, the iris reads back moved
      within 340 ms on the 4K and ~220 ms on the 6K). If the iris has not moved, it widens the target by
      another 1/16 stop, until the iris lands on a different f-stop or the target reaches the
      `lens/iris/description` min or max.
    - The increment is smaller than half of two adjacent native gaps, so the first landing is
      always the next native step: none is skipped, on a 1/3- or 1/6-stop lens, at any zoom.
    - **At a reported end (v0.2.3):** when `lens/iris normalised` says the iris is already at the
      end the press heads for (`-1` at `0`, `+1` at `1`, within 0.001), the relay writes NOTHING
      and answers at once with `notApplied: ["apertureStep"]` and the same f-stop.
    - At the end of the lens found by probing (the target reached the description min/max, six
      dead probes or a 400 without a description) a press answers with the same f-stop. That is
      not an error. **Since v0.2.5 it is `notApplied: ["apertureStep"]`** (before, it was quiet,
      and the panel got no feedback).
    - **Learned per focal length (v0.2.5, additive).** The relay reads `lens/zoom focalLength` with
      each press's start and remembers, per focal length, every f-stop it saw, the pairs of stops
      a walk proved adjacent, and the ends it found. A press whose next stop is such a proven
      neighbour (no other known stop between them) writes that stop directly: ONE PUT, about
      0.4 s. If the iris does not take it, the relay walks the lens as above. A press toward a
      learned end is refused at once with `notApplied: ["apertureStep"]` and no PUT, and
      `irisRangePos` reads 0 / 1 there. Another focal length has its own memory; a camera without
      `lens/zoom` shares one (a zoom change it cannot see is then caught only by a stop read
      between two remembered neighbours, or a direct write that lands elsewhere). The memory is
      cleared whenever the camera link drops.
    - An iris that follows none of up to 6 probes with range left, or a lens whose description
      says `controllable: false`, is reported as `notApplied: ["apertureStep"]`. A
      `controllable: false` lens is not probed at all.
    - **Cost (v0.2.5):** each probe the iris does not follow waits 0.5 s; the landing about
      0.4 s. cam5 at 108 mm 5.2 -> 5.6 is about 1 s, 4.4 -> 5.2 about 2 s, a known neighbour about
      0.4 s; its zoom-shifted end (4.4 against a description min of 4.1) about 2 s the first time
      and at once after. The worst case is an iris that follows nothing: 6 waits, about 3 s.
    - **Queued presses:** a caller is answered right after its OWN press (worst about 4.5 s: an
      earlier absolute iris write waited out, then 6 dead probes), or once its drain has run 6 s.
      SETs still queued then run IN ORDER on a background drain that keeps the gate shut. So the
      service's 10 s write client never waits on a later press. Their results, `notApplied`
      included, reach the panel through `/api/state`.
    - An older relay ignores the field.
  - `apertureNorm` stays the absolute slider write. It snaps to the lens, which is fine for a
    drag.
  - **The answer shape:**
    - `200 {"applied": <number of camera PUTs>, "state": <RelayState>}`. `state` is read back
      from the camera after the writes (after ~1 s when the iris was written with
      `apertureNorm`), and its `notApplied` lists the keys the camera did not take (`apertureNorm`,
      `apertureStep`, `iso`, `shutter`, `kelvin`, `tint`, `fps`).
    - `202 {"queued": true}` when the SET queued behind a write in flight. It is applied in order
      by that write; the next `/api/state` shows it.
    - `422 <text starting "fps-not-settable:">` for an `fps` the camera does not list. Nothing was
      written.
    - `502 <text>` when the camera is offline, did not answer, or refused a write. The text names
      the request that failed (the PUT as sent, or the `GET system/format` a frame-rate write starts
      with) and the camera's own status and body.
  - **New, additive (v0.2.14, shading#17): why a write was not applied.** Every key above keeps
    its name, status and text.
    - **State field `notAppliedReason`:** an object with the same keys as `notApplied`, each with
      a reason; `{}` when nothing was refused. A relay older than 0.2.14 does not send it (a reader
      that does not know it ignores it). Values: `"lens-end"` (the iris is at the end of the lens
      this press heads for), `"not-controllable"` (the lens says `controllable: false`),
      `"iris-not-following"` (the iris followed no probe with range left: auto exposure or a manual
      lens), `"out-of-range"` (the camera refused a slider position as out of range),
      `"camera-kept-value"` (the camera answered the write but reads back another value).
    - **Header `x-bkshading-reason` on a failed `PUT /api/params`** (the 422 / 502 answers):
      `"not-in-choices"` (the 422 `fps-not-settable`), `"camera-refused"` (the camera's own
      non-2xx; then also `x-bkshading-camera-status: <its status>`), `"camera-not-answering"` (no
      answer from the camera), `"camera-offline"` (no camera found, nothing written). A failure
      the relay cannot classify (e.g. an answer it cannot decode) carries no header.
    - Values may be added later; a reader must treat an unknown value as "not applied, reason
      unknown".
  - `fps` is accepted only for a rate in `caps.fpsChoices`; any other value answers 422
    `fps-not-settable`.
  - `autoWb: true` now runs the camera's auto white balance.
  - A camera that refuses a write (e.g. 403 while auto exposure owns the iris) answers 502 with
    the camera's own status and text.
- **Colour corrector (since v0.2.44, shading#83, additive).** No existing key, status or asset
  changes; nothing for camera-box to change beyond the pin.
  - **State field `color`:** `{lift, gamma, gain, offset: {red, green, blue, luma}, contrast:
    {adjust, pivot}, hue, saturation, lumaMix, active}`. A part the camera does not serve is `null`.
    **The whole field is `null` or absent** when the camera serves none of it (404/501), over Bluetooth
    when it reports none of it (before v1.6.0 always), while the camera is offline, and from an older
    relay. `active`: `true` = the camera's codec is Blackmagic RAW, so the values show in the
    picture; `false` = another codec, which stores the values and ignores them; `null` = the codec
    is not known.
  - Read at the read floor after the exposure read is done, never in it, and with the next state
    after a lost camera link or a value that could not be read back. A part that could not be
    read keeps its last value.
  - **`PUT /api/params` key `color`:** the same shape, every field optional, plus `reset: true` =
    everything neutral first. One camera `PUT` per touched resource, with only the given fields. It
    does not wait for the exposure writes and they do not wait for it. Ranges: lift -2..2, gamma
    -4..4, gain 0..16, offset -8..8, contrast `adjust` 0..2 and `pivot` 0..1, `hue` -1..1,
    `saturation` 0..2, `lumaMix` 0..1.
    - A value outside them answers 422 and nothing of the request is written, header
      `x-bkshading-reason: not-in-choices`; so does a colour-only write over Bluetooth that names nothing
      the camera reports.
    - A value the camera reads back differently lists `color` in `notApplied` (reason
      `camera-kept-value`). A camera that refuses or does not answer fails a colour-only write with
      502 as for any key; next to exposure values, which are written, it is `notApplied: color`.
    - It is never listed in `outsideChanges`.
    - **Over Bluetooth (since v1.6.0, additive):** the parts the camera reported on this link, `null`
      for the others; `active` from the codec it reports, else `null`. Of a write only the reported
      parts go out; another one it names is `notApplied: color` (`not-in-choices`), also next to
      exposure values. A written value shows at once, unconfirmed; the camera's next state dump
      (within about a minute, a few minutes while colours are written without a pause) corrects it,
      with no `notApplied`.
      Writes that wait for the radio are put together, the later value of each part wins.
  - **`POST /api/color/raw-codec`** (no body): switches the camera to a Blackmagic RAW codec it
    lists for its current resolution, sensor area and frame rate (12:1 when offered) and changes nothing else of
    the format. Never a side effect of a colour write: it costs a few HDMI frames. Always 200:
    `{"ok": true, "codec": "BRaw:12_1", "state": {…}}` (also when it already was on one), or
    `{"ok": false, "refusal": <word>}`. Every word means the relay saw no switch; only after
    `camera-not-answering` may the camera still have made it (the next state tells). Words:
    `recording`, `recording-unknown` (the camera does not say whether it records),
    `no-raw-codec`, `camera-refused`, `camera-kept-codec`, `camera-not-answering`,
    `camera-offline`, `not-supported` (Bluetooth), `relay-off`. The relay does not know the tally;
    the service adds that rule. More words may come: read an unknown one as "not switched".
- **Recording on the camera's card (since v0.2.48, shading#87, additive).** No existing key, status or
  asset changes; nothing for camera-box to change beyond the pin. The relay never starts or stops a
  recording on its own.
  - **State field `recording`:** `{state: "recording"|"idle", card: {name, remainingSeconds,
    remainingBytes, totalBytes} | null, noCard}`. `card` is the one the camera writes to, else the first
    one; a number the camera does not give is `null`. `noCard: true` = the camera lists its slots and
    all are empty; `card: null` with `noCard: false` = it does not say. **The whole field is `null` or
    absent when nobody knows whether the camera records:** not served (404/501), not answering twice in a
    row, offline, Bluetooth, an older relay. Read `null` as "unknown", never as "idle".
  - Read at its own read floor (10 s), also while writes go on.
  - **`POST /api/record/start`** and **`POST /api/record/stop`** (no body). Always 200: `{"ok": true,
    "state": {…}}` only after the camera itself said that it records (or stopped), else `{"ok": false,
    "refusal": <word>, "cameraStatus"?, "state"?: {…}}`. Words: `already-recording`, `not-recording`,
    `no-card`, `card-full` (every card in the camera; both checked before anything is sent),
    `camera-refused` (with `cameraStatus`), `camera-did-not-follow`, `camera-not-answering`,
    `camera-offline`, `not-supported`, `bluetooth`, `busy`, `relay-off`. After `camera-not-answering`
    the camera may still have done it; the next state tells. An answer may take up to 20 s. More words may
    come: read an unknown one as "not done".
  - A start waits up to 2 s for a codec or frame-rate change under way, and none begins during a start.
    A stop waits for neither. The codec switch stays refused while the camera records.
- **Focus for autofocus: `PUT` / `GET /api/focus`, `GET /api/focus-assist` (since
  v0.2.40, shading#74, additive).** Agreed with autofocus. autofocus sets only focus, shading everything else.
  - **Only for the box itself (loopback) and one allowed address.** Any other client gets 403,
    because the relay's API has no login on the rig LAN.
    - The allowed address (since v0.2.49, additive, shading#94) is `BKSHADING_FOCUS_PEER` in
      relay.env: on a wireless camera autofocus runs on the cambox and the relay on the Orange.
      One IPv4 address, not loopback, link-local or 0.0.0.0. Not set or empty, or not such an address
      (one WARN, the relay still starts) = the box itself only.
    - It is compared with the peer of the connection. No header counts, so a client behind a
      proxy or NAT is the proxy.
    - shading's Orange install keeps a valid line and its `--check` shows it. A provisioning check
      that grades relay.env byte for byte must accept it.
  - `PUT /api/focus {"normalised": x}`, `x` a number from 0 to 1. The relay sends it to the camera
    (`PUT lens/focus`) and answers as soon as the camera does: no settle wait, no read-back.
    - 200 `{"superseded": false, "normalised": x, "waitedMs": a, "cameraMs": b}`: sent. `waitedMs` =
      from the relay receiving it to sending it, `cameraMs` = the camera's answer; whole
      milliseconds.
    - 200 `{"superseded": true}`: a newer value replaced it before it was sent. One value goes to
      the camera at a time, and while it does only the newest waiting one is kept. The replaced
      caller is answered at once.
  - `GET /api/focus` answers 200 `{"normalised": x, "cameraMs": b}` from one direct camera read,
    without the read floor. Requests that arrive while that read runs share its answer, so a
    read that began before another client's PUT can still give the older position. While the
    lens moves the camera reports intermediate positions (read live on cam5 by autofocus).
  - `GET /api/focus-assist` answers 200 `{"displays": {"LCD": true, "HDMI": false},
    "unread": [], "focalLength": 162, "offSpeed": false}`:
    whether focus assist (peaking) is on, per display the camera lists in `monitoring/display`. No
    read floor; requests that arrive while a read runs share it. The list is read once while the
    camera is known, then each display with its own request. **A display in `unread` was not read:
    its state is not known, never "off".** The displays are
    read one after another, so a camera that answers nothing takes up to 300 ms per display (plus
    300 ms for the list) to answer; a client needs a longer timeout than that. A request that joins
    a running read can get a value read before it, up to one whole answer time old. The
    relay never writes focus assist.
    - **A camera without a display list** (404/501 for `monitoring/display`: the Pocket 6K)
      answers 200 `{"displays": {}, "unread": ["*"], "focalLength": 24, "offSpeed": false}` since
      v0.2.49 (additive, shading#94; 501 before). **`"*"` = no display could be read: its focus
      assist is not known, never "off".** The missing list is asked for once while the camera is
      known. `focalLength` and `offSpeed` are as below, so both can be `null` when the camera
      does not answer; 501 only when it serves neither of them. Any other failure of the list is
      502 as before.
    - `focalLength` (since v0.2.41, additive): the current focal length in whole mm from
      `lens/zoom`, read after the displays (up to 300 ms more). `null` = not known this time (not
      served, no answer, no usable number), never a zoom change; it never fails the answer and is
      never named in `unread`.
    - `offSpeed` (since v0.2.42, additive, shading#77): `system/format offSpeedEnabled`, toggled by
      the camera's HFR button; `true` or `false`, read last (up to 300 ms more). `null` = not known
      this time (not served, an error, no answer, no usable field), so compare only with the last
      known value. It is a state, not a press counter: two presses between two reads are not seen.
      It never fails the answer and is never named in `unread`. The relay never writes
      `offSpeedEnabled`, and the camera keeps it when the operator aligns the frame rate (measured
      on cam5, on and off).
  - None of the three waits for a shading write (an iris press), for a state read or for each
    other.
  - The camera gets 300 ms per request. A value that waited longer than 300 ms is dropped, never sent.
  - Errors, all JSON `{"error": text}`:

| Status | Meaning |
|---|---|
| 403 | the client is neither this box itself nor the allowed address |
| 422 | `normalised` is missing, not a number or outside 0..1, or the body is not JSON or over 1 KiB |
| 501 | the relay drives its camera over Bluetooth; for focus-assist also a camera that does not serve it (404/501 for every display it lists, or for the display list, `lens/zoom` and `system/format` together) |
| 503 | nothing was sent: no camera is known (yet), the value waited over 300 ms, or the relay is switched off |
| 502 | the camera refused or did not answer within 300 ms; for focus-assist: the display list or every display in it could not be read |
| 500 | the relay itself failed |

  - After a 502 "no answer" the camera may still have taken the value.
  - A focus failure never drops the camera, and a focus request never looks for one. A state read or
    a shading write the camera does not answer drops it; then all three answer 503 until the
    relay has found the camera again: at its start, at the next `GET /api/state` that reads the
    camera, at `GET /api/detect`, or at a shading write.
  - `PUT /api/params` still has no focus field, and `params.focusNorm` in `GET /api/state` keeps the
    read floor.
  - Journal: one WARN when commands, reads or focus-assist reads start failing (a camera without a
    display list is no failure: one INFO when it is found) and one INFO
    when they work again, plus one INFO
    summary per minute of use: counts of commands and reads, and the median and maximum `cameraMs`
    and `waitedMs` of the commands that were sent. Failed and dropped commands are only counted,
    not timed. Each command is logged at debug only.
- **Rig-service contract v2: the status and the on/off (since v0.2.28, shading#54, additive).**
  dcontroller's contract (`zbynekdrlik/dcontroller` `docs/rig-service-contract.md`) §1.1, §2, §3
  and §5. Two NEW routes; `GET /api/state` (`RelayState`), `PUT /api/params` and every other route
  keep their shape and meaning.
  - `GET /api/status` answers `{app: "bkshading-relay", version, run_id, contract: 2, health:
    "ok"|"warn", problems: [text], machine?: {name, addresses}, state: "on"|"off", switchable}`.
    It reads no camera.
  - **The machine** comes from `/etc/mediabox/machine.json` (`{name, venue, addresses}`, written
    by mediabox, camera-box#1602) when it is there (`--machine-file` moves it), else from relay.env:
    the NEW optional keys `BKSHADING_MACHINE_NAME` (`--machine-name`) and
    `BKSHADING_MACHINE_ADDRESSES` (comma-separated IPv4, `--machine-addresses`). The relay never
    derives the name from its hostname: with neither, `machine` is left out and `health` is
    `warn` with a problem naming both sources. A provisioning check that grades relay.env byte for
    byte must accept those two keys when camera-box writes them.
  - `PUT /api/state` `{"state": "on"|"off"}` answers 202 + the status read back; 400
    `{"error"}` for a bad body, a relay that is not switchable, or a Bluetooth pairing / switch
    in progress; 409 `{"error"}` while another change runs (nothing queues); 500 `{"error"}`
    when the state could not be saved (nothing changed). No token: the rig LAN is the trust
    boundary, as for every other route. Every applied change is one INFO journal line
    `relay state changed caller=<peer> from=<s> to=<s>`.
  - **Off** = no camera traffic: `GET /api/state` answers `online: false` with the NEW
    `offlineReason` value `"relay-off"` (the existing "values may be added" rule) without a camera
    read; `PUT /api/params` answers `502` with the NEW `x-bkshading-reason: relay-off`, nothing
    written; `GET /api/detect` answers `{"camera": null}`; the Bluetooth link is released; the
    Bluetooth pairing, scan and transport switch answer 409 with the NEW refusal `relay-off`; the
    relay stops announcing itself to the service (`BKSHADING_REGISTER_URL`). The API stays up.
  - **Off survives a restart and a reboot on the handheld Orange only:** the relay writes the NEW
    file `/etc/bkshading/relay-state.json` (`{"state":"off"}`; missing = on; `--state-file`
    moves it) inside the same rw/ro remount window as `ble-names.json`. A provisioning check must
    leave that file alone. **A cambox relay is never switchable** (`switchable: false`, a PUT
    answers 400): its read-only root and its lifecycle belong to camera-box (`rig-mode.sh`, the
    box's machine service), and an off a reboot forgets would break the contract.
- **Read-only root.** The relay writes nothing to disk at runtime, so it runs on a read-only root.
  The deploy procedure stays camera-box's (`scripts/bkshading-deploy-relay.sh`): rig-busy gated,
  stop a running relay before the swap, stage then atomic `mv`, close the root read-only through
  camera-box's `ro_window_close_cmds`, start the relay again only if it ran before, and leave it
  stopped if the root did not close. A release changes none of that.

## Service (`bkshading`)

- **Version:** `bkshading --version` prints `bkshading X.Y.Z`.
- **Listen:** `0.0.0.0:8770` by default (config `bind`, or `--bind`). Health probes use a route the
  service serves: `GET /api/version` (never `/api/state`, which is the relay's).
- **Config check:** `bkshading --check-config <file>` loads the file exactly as a start would. It
  prints `ok: <N> cameras` and exits 0, or exits non-zero with the file path and the reason on
  stderr. It starts nothing and binds no port. camera-box runs it from the pinned release on its
  generated strih seed (`strih_bkshading_config_text`).
  - An unknown table is ignored, not refused: a misspelled `[[cameras]]` (the table is
    `[[camera]]`) loads as `ok: 0 cameras`. Compare the printed count, not only the exit code.
- **Relay registration:** `POST /api/relays/register` — a relay announces itself with its id
  (`register:<id>` addresses in the config).

- **`CameraView.control` (v0.2.6, shading#14, additive, `GET /api/cameras` and `/ws`).** Whether
  the panel can control the block: `ok`, `relay-unreachable` (no answer from the relay: no fresh
  registration and the address / `fallback_address` does not answer), `relay-too-old` (the relay
  answers, its camera is offline and its version is below 0.2.0, the REST transport; pp-cam4 ran
  0.1.2), `no-camera-link`, `camera-not-answering`, `rest-off` (the relay's `offlineReason`), or
  `camera-offline` (an offline relay that gives no reason). The panel shows a warning badge for
  anything but `ok`; tapping it opens a Slovak popup with the cause and the step to take.

- **`CameraView.relayRefused` (v0.2.17, shading#39, additive, bool).** `true` when the relay's
  address refused the connection: something answers there, but no relay listens (a rejecting
  firewall looks the same). `control` stays `relay-unreachable`, and its set of values does not
  change. It is only known while there is an address to dial: a fresh registration (about 35 s
  after the last announcement), a fixed address or a `fallback_address`. Otherwise `false`. Not measured on
  Windows, where a refused connect may outlast the poll timeout and read as `false`.
- **`CameraView.address` (v0.2.11, shading#28, additive).** The address the service dials while
  the camera has no fresh registration: the config `address`, or a `register:<id>` camera's
  `fallback_address`; `null` when there is none. The panel's status line shows
  `<address> · bez ohlásenia` for a relay that never announced, `—` without an address.
- **`CameraView.tally` (v0.2.11, shading#25, additive).** `"pgm"` while the camera is LIVE in
  program, `"pvw"` while it is in preview, `null` otherwise (no tally source, OBS not connected,
  the tally service not answering). The panel tints the PGM card red with a PGM badge and edges
  the PVW card green.
- **Service config `[tally] url` (v0.2.11, shading#25, optional).** The strih tally service's
  state endpoint (camera-box#1417): `url = "http://127.0.0.1:9240/state"`. The service polls it
  every 300 ms and reads `pgm`, `pvw` (camera numbers, 0 = none; `camN` <- N) and
  `obs_connected`; other fields are ignored. Absent or empty = no tally, no error, no log lines.
  A poll error or `obs_connected: false` clears the tally (logged once per transition).
  camera-box: the strih seed (`strih_bkshading_config_text`) adds this table on boxes that run
  `strih-tally.service`. `--check-config` loads it like any other table.
- **Service config `[venue] live_url` (v1.4.0, shading#129, optional).** The address of Companion's
  custom variable `live`, answered as plain text
  (`http://companion.lan:8000/api/custom-variable/live/value`), asked once a second with `GET` and never
  written. Anything but `0` = live: the automatic grader writes nothing to any camera by itself (a person's
  `POST /api/grade/reassess`, below, or a change of scene with `sceneLook`, opens that for a moment; the exposure ride, off by default, goes on). `0` = it works on
  all of them, also in program. Without an answer the last value counts, before the first one it is
  live. Since v1.14.0 the colours stay locked for 10 minutes after it was live for at least a minute; `live` in
  `/api/grade` is `false` then. Without the table it holds cameras that are, or may be, in program or preview.
  **For camera-box:** the strih seed must add this table, else the automatic writes to cameras that are
  not shown also during a service. At the start the log says `venue: asking Companion whether it is live`.
  Any other key in `[venue]` is refused, also by `--check-config`. A service before 1.4.0 ignores the table.
- **Service config `[venue] stream_url` (v1.9.1, shading#141, optional, only beside `live_url`).** The status of the
  venue's restreamer (`http://stream-snv.lan:8910/api/status`, in Poprad `stream-pp.lan`), asked once a second with
  `GET`; only its `event_live` is read. `live` is a person's key that nothing puts back, so: while an event goes
  out it is live whatever the key says; when the key says live and nothing has gone out for 30 minutes, it is a forgotten LIVE OFF
  and not live. Without an answer, or without the field, the key alone counts.
  **For camera-box's seed:** services 1.4.0 to 1.9.0 refuse the whole config with this key.
- **Service config `[venue] scene_url` (v1.7.0, shading#136, optional).** The address of Companion's custom
  variable `scena`, the word of the scene key pressed last, as plain text
  (`http://companion.lan:8000/api/custom-variable/scena/value`), asked once a second with `GET` and never
  written: a `POST` to that address changes the whole rig. It changes nothing on any camera, unless `sceneLook` (since
  v1.8.0, off by default, `PUT /api/grade` below) is on. An unknown word is
  no error (`other`), without an answer the scene is not known. Without the key nobody asks and the panel shows nothing.
  **For camera-box's seed:** services 1.4.0 to 1.6.x refuse the whole config with this key ("unknown field"), so
  add it only together with the pin to 1.7.0, and take it out before going back to an older one.
- **Service config `[venue] lights_url` (v1.9.0, shading#136, optional).** The address of BlinderKitten's read-only
  interface for the stage lights (zbynekdrlik/blinderkitten#45; SNV: `http://songs-snv.lan:42010/api/lights`), asked
  once a second with `GET`. It decides nothing: the lights are shown in the panel and recorded. No answer,
  a zone with `live: false`, an unknown one, a `null` or another shape is no error, those lights are then not known. At most 64 KB
  of an answer are read. Without the key nobody asks and the panel shows nothing; it shows them only with `scene_url` too.
  **For camera-box's seed:** services 1.4.0 to 1.8.x refuse the whole config with this key ("unknown field"), so
  add it only together with the pin to 1.9.0, and take it out before going back to an older one.
- **The file `bkshading-situation.jsonl` (v1.7.0, shading#136)** lies beside `bkshading-grade.json`, also where
  `--grade-file` moves that; with it `bkshading-situation.jsonl.1`, the one before, each at most 32 MB. Nothing to
  provision, nothing reads it, it can be deleted at any time. One JSON object per line, numbers and fixed
  words only, no picture and no look's name; only the scene's word is kept as Companion says it (at most 40 letters):
  - every line: `atMs` (service wall clock, of the look or press it comes from: a write is a moment later), `on` (why there is a line), `scene` (`{word, kind}`, `null` = not known),
    `live` (as in `GET /api/grade`), `tally` (`{pgm, pvw}`, `null` = no tally), `lights` (v1.9.0, as in
    `GET /api/grade`, only with `lights_url`);
  - `on` `start` (with `version`), `scene`, `live`, `tally` without a `camera`: a change at the venue;
  - `on` `lights` without a `camera` (v1.9.0): since the last line without a camera a zone's strength moved by 0.1, it
    was lit or went dark (0.05), a lit one has clearly another colour or white, or it became known or unknown. Alone at
    most one a second;
  - `on` `look` without a `camera` (v1.8.0): the change of scene began a new look at the colours (`sceneLook`); its writes are
    `step` lines as for a press;
  - `on` `status`, `tally`, `decision`, `time` (every 5 s with a face) with a `camera`: `onAir`, `preview`, `mode`,
    `strength`, `status`, `scope` (`all`, `colours`, `nothing`: what it might move), `advice`, `ride`, `values`
    (exposure, white balance and corrector, from before the step), `faces` (who found the face: `own`, `autofocus`), `skin`, `target`, `picture`, `changes` (what it decided);
  - `on` `step`, `applied`, `undone`, `restored`, `matched`, `failed`, `hand`, `ride` (a whole movement of the exposure ride, not its
    steps: from what the camera had to what was sent last; none when that is the same within 0.0015)
    with a `camera`: `onAir` and `changes`, what was written, or changed by a hand.

- **The service's own HTTPS, config `[tls]` (v0.2.18, shading#41, optional, additive).** Without
  `[tls]` nothing changes: no HTTPS listener, no ACME client, and `GET /api/cameras` / `/ws` carry
  no `tls` key (the pre-0.2.18 shape byte for byte). With it, the service ALSO serves the same
  router (panel, `/api/*`, `/ws`) over TLS on `port` (default 443) on the `bind` address, while
  `bind` (`:8770`) keeps serving plain HTTP. The certificate is Let's Encrypt's, got by DNS-01
  through the Cloudflare DNS API and renewed in the service (30 days before its end, no
  restart). Since 1.2.1 the shared part `wstack-https` does that. Keys:
  ```toml
  [tls]
  name = "shading.newlevel.media"      # required: the certificate's one DNS name
  token_file = "/etc/bkshading/cloudflare-token"  # required: Zone > DNS > Edit on the zone
  # port = 443                         # the HTTPS port
  # data_dir = "/var/lib/bkshading"    # the certificate and the ACME account, in `tls/`
  ```
  Unknown keys in `[tls]` are refused, as are a name that nobody can own and `port = 0`
  (`--check-config` reports them). **Changed in 1.2.1 (shading#120):** the keys `email`,
  `acme_directory` and `propagation_s` are gone and therefore refused. A certificate that an older
  release left as `tls/cert.pem` + `tls/key.pem` is taken over at the first start into
  `tls/certificate.sealed` (mode 600), and the two files are removed.
  - **camera-box must provide:** the unit's `AmbientCapabilities=CAP_NET_BIND_SERVICE` (port 443
    as a non-root user); `data_dir` existing and writable by the service's user (the service
    creates `tls/` inside; the key and the account are written mode 600); the token file owned by
    the service's user with mode **600**. A missing file or one that holds no token means no ACME attempt (looked
    again every 5 min); with any other mode it is not read until the service is restarted. The
    reason is in `tls.lastError` once a new certificate is due.
  - The mode checks (token 600, key and account written 600) apply on Unix only. On Windows the
    token file is not mode-checked and the default `data_dir` does not exist: set `data_dir` and
    protect both with the folder's ACL (the strih boxes run Linux).
  - A taken or forbidden port costs HTTPS only (retried every 30 s, `tls.lastError` names it);
    plain HTTP is never affected. While there is no certificate the port refuses every handshake
    (`tls.serving` false).
- **`Aggregate.tls` (v0.2.18, shading#41, additive, `GET /api/cameras` and `/ws`).** Present only
  with `[tls]`: `{"name", "serving", "notAfter", "lastError"}` — the name, whether the HTTPS
  listener serves a certificate now, its end (Unix seconds, `null` before one) and the reason HTTPS
  is not right (a taken port first, then why there is no certificate or no newer one; `null` when
  all is well). `lastAttempt` is gone since 1.2.1. The panel shows it as one Slovak line in the top
  bar.
- **`Aggregate.view` (shading#82, additive, `GET /api/cameras` and `/ws`).** Present only with
  `[vswitcher]`: `{"secureUrl"}` — the address of the page `/view` at the `[tls]` name, `null` without
  `[tls]`. The panel shows the key that opens the page only when it is there.
- **Service config `expected_shutter` (v0.2.19, shading#47, optional, additive).** The shutter a
  camera must run, as a denominator (`100` = 1/100 s): `expected_shutter = 100` in a `[[camera]]`
  block, or top-level (before the first table) as the venue-wide value; a camera's own key wins.
  Absent = that camera is not checked. `0` or a negative value is refused at load
  (`--check-config` reports it). The binary has no built-in value; the example config
  (`bkshading.example.toml`) carries `expected_shutter = 100`, the owner's value for both venues
  (16.12.2026), and a visiting camera takes the venue-wide value too. Since v0.2.30 an unchecked camera is a
  `GET /api/status` problem (`shutter check off for <id>: no expected_shutter in the service
  config`, health `warn`) and a WARN line at start, so an unarmed check is never silent.
- **`CameraView.expectedShutter` + `CameraView.shutterMismatch` (v0.2.19, shading#47, additive,
  `GET /api/cameras` and `/ws`).** `expectedShutter` is the value the camera is checked against (since
  v0.2.51 the panel's choice may replace the venue-wide key, see `/api/settings`; `null` without one); `shutterMismatch` is `true` when the camera's read `state.params.shutter` differs
  from it (`false` when either is unknown). The panel shows a red Slovak alert
  (`Uzávierka 1/60 — má byť 1/100`); the service logs one WARN when a camera enters the mismatch
  and one INFO when it matches again (also when the camera goes offline). `expected_shutter`
  must stand above the first table: under `[preview]` or `[tally]` it belongs to that table and
  is ignored; the service logs `shutter check: expected 1/N` or `off` per camera at start.
  `CameraView.state.outsideChanges` is the relay's field (shading#46) passed through; the panel
  shows the newest one in the card with its age (`pred 3 min`).
- **The venue's settings (since v0.2.51, shading#98, additive).** The venue-wide shutter can be chosen in the
  panel, without a restart. The shutter a camera is checked against is its OWN `expected_shutter` in the
  config, else the value chosen in the panel, else the config's venue-wide `expected_shutter`.
  - `GET /api/settings` -> `{"expectedShutter": 60 | null, "source": "panel" | "config" | "none",
    "ownCameras": ["cam7"]}`: the venue's value (`null` = not checked), who set it, and the cameras whose own
    key wins over it.
  - `PUT /api/settings {"expectedShutter": 60 | null}` -> 200, the same fields plus `caller` and `previous`
    (the value before). A body without the key, or a value that is not a positive integer or `null`, is 200
    `{"error": "malformed"}` and stores nothing; a failed file write is 500 `{"error": "write"}` and changes
    nothing. A taken change is pushed over `/ws` at once (`expectedShutter`, `shutterMismatch`) and logged with
    the caller, the old and the new value. It writes to no camera.
  - Stored in `bkshading-settings.json` beside `--layout-file` (else beside `--config`; `--settings-file`
    overrides; with none of the three, or while the file cannot be read, in memory only). It outlives a restart and WINS over a later change of
    the config's venue-wide value.
  - A camera left unchecked by the panel's `null` is a `GET /api/status` problem (`shutter check off for <id>:
    switched off in the panel`, health `warn`), like one the config never armed.
  - **camera-box:** nothing to change. A rig check that expects a certain shutter reads
    `CameraView.expectedShutter`, not the config file.
- **A camera's colours after a power cycle (since v0.2.52, shading#100, additive).** A camera forgets its colour
  corrector when it is switched off. The service keeps the last one of each camera in `bkshading-colors.json`
  beside `--layout-file` (else beside `--config`; `--colors-file` overrides) and writes it back when the same
  model reads neutral for 3 s without a colour write of shading; at most 3 tries until the camera was away. It
  writes nothing but the corrector. **camera-box:** nothing to change; a tool that sets the corrector to neutral
  past the service sees it undone, so it goes through `PUT /api/cameras/<id>/params`.
- **Service config `autofocus` (since v0.2.49, shading#90, optional, additive).** In a `[[camera]]` block:
  `autofocus = "http://cam5.lan:8797"`, the autofocus service of THAT camera, `http://<host>:<port>` and
  nothing more (another scheme, a path or a password is refused at load, `--check-config` reports it). The
  skin helper and the grader then take the faces from its `GET /api/faces?always=true`, asked about twice a
  second and only while they measure that camera; so long the finding runs there also while autofocus is
  switched off. Absent, or while it is silent, does not look (no pictures, a fixed area) or is not
  understood = the service looks for the faces itself, as before.
  - **camera-box:** the strih seed (`strih_bkshading_config_text`) adds the key for each camera whose box
    runs autofocus (today cam5). The host is the box that grabs the camera's video. It is NOT derived from
    `address`: a wireless camera's relay runs on another machine. An older service ignores the key.
    autofocus must be 0.9.4 or newer: an older one does not say that a square is only the place where the
    face was a moment ago, so the colour could be read from the backdrop.
- **Service config `expected_display_lut` (v0.2.31, shading#47, optional, additive).** Whether the
  display LUT must be on or off, per display the camera names: `expected_display_lut = { HDMI =
  true }` in a `[[camera]]` block, or top-level (before the first table) as the venue-wide table;
  a camera's own table wins WHOLE (`{}` = this camera is not checked). `ble` names the Bluetooth
  handheld's 1.15. Names match without case; an empty name or two names that differ only in case
  are refused at load. Absent = not checked, and that IS a `GET /api/status` problem
  (`display LUT check off for <id>: ...`, health `warn`) plus a WARN at start, the same as
  `expected_shutter`: an unarmed safety check must be visible. A deliberate `{}` is off by choice
  (INFO at start, no problem). The binary and the example config carry no value.
- **`CameraView.expectedDisplayLut` + `CameraView.lutMismatch` (v0.2.31, shading#47, additive,
  `GET /api/cameras` and `/ws`).** `expectedDisplayLut` is the effective table (`{}` without
  one); `lutMismatch` is `true` when a display of it reads the other state in `state.lut.displays`
  (`false` when the state, the display or the expectation is unknown). The panel shows a red
  Slovak alert (`LUT na HDMI vypnutá — má byť zapnutá`) and the read state in the SYS pane; the
  service logs one WARN when a camera enters the mismatch and one INFO when it ends ("as
  expected again" only when every expected display read its expected state, else "no longer
  known"). An expected display the camera does not report at all (neither read nor `unread`: a
  misspelt name, `HDMI` on a Bluetooth relay) is never checked; the service logs one WARN naming it
  and what the camera reports. A name with spaces around it is refused at load.
- **A failed `PUT /api/cameras/<id>/params` names its reason (v0.2.14, shading#17, additive).**
  The answer stays `502 <text>`; it now carries the relay's `x-bkshading-reason` (and
  `x-bkshading-camera-status`) header, or `x-bkshading-reason: relay-unreachable` when the relay
  itself cannot be reached or is not registered. The relay's word is passed on as sent (a value
  newer than this service included). `CameraView.state.notAppliedReason` is the relay's field
  passed through. A relay older than 0.2.14 gives no header and no field.
- **NDI preview receivers run only while someone watches (v0.2.14, shading#19).** The service
  connects a camera's NDI preview receiver only while a viewer was seen within 10 s: a
  `GET /api/cameras/<id>/preview.jpg` of a camera that has an `ndi_preview`, or the new
  `POST /api/preview/viewer` (answers `204`; a VISIBLE panel calls it every 2 s). One viewer wakes
  EVERY camera's receiver (one stamp for the service). With nobody watching the receivers
  disconnect (no NDI decode, ~0 % CPU). So `CameraView.previewLive` is now `true` only while
  some client watches any preview; a tool that reads `previewLive` must first fetch a preview (or
  call the viewer route) and wait a few seconds. The panel fetches nothing while its
  page is `hidden`. **camera-box:** the strih kiosk app (`bkshading_panel_app.py`, WebKitGTK) must
  hide its WebView on GTK `visibility-notify-event` `fully-obscured` and show it on
  `unobscured` / `partially-obscured`: WebKitGTK alone reports a window under OBS as visible, so
  without it the kiosk behind OBS keeps the receivers connected.
- **Rig-service contract v2: the status and the on/off (since v0.2.28, shading#54, additive).**
  Two NEW routes on the service's port (8770); every existing route keeps its shape.
  - `GET /api/status` answers `{app: "bkshading", version, run_id, contract: 2, health, problems,
    machine?: {name, addresses}, state, switchable}`. It polls no relay.
  - **The machine** comes from `/etc/mediabox/machine.json` when it is there (`--machine-file`
    moves it), else from the NEW optional config table `[machine]` (`name = "strih-snv"`,
    `addresses = ["10.77.8.10"]`, an optional `venue` as in machine.json; any other key is
    refused at load, so `--check-config` catches a typo). Neither = no `machine`, `health: warn`.
  - `PUT /api/state` answers as on the relay (202 / 400 / 409 / 500, INFO line `service state
    changed caller=<peer> from=<s> to=<s>`). The state lives in the NEW file `bkshading-state.json` next to
    `--layout-file`, else next to `--config` (`--state-file` moves it; since v0.2.29: v0.2.28
    put it next to `--config`, which a non-root unit cannot write); a service started without
    any of the three is not switchable. The file is written only by a PUT.
  - **Off** = the service polls no relay (pump and `GET /api/cameras`), polls no tally, holds no
    NDI preview receiver, and refuses the panel's writes (`PUT /api/cameras/<id>/params` answers
    `409` with `x-bkshading-reason: service-off`) and Bluetooth actions (409, refusal
    `service-off`) before they reach a relay. `Aggregate` (`/api/cameras`, `/ws`) carries the NEW
    `off: true` while off and has no `off` key while on (the old shape byte for byte); the panel
    says it in its bar. A switched-off relay keeps `CameraView.control: camera-offline` (no new
    `ControlStatus` value); the panel reads the relay's `offlineReason: relay-off` for its text.
    While off, `previewLive` is `false` for every camera.
- **The panel's per-control usage log (since v0.2.31, shading#43, additive; the fleet rule
  airuleset#1450).** Two NEW routes on the service's port; every existing route keeps its shape.
  - Trust: like `POST /api/relays/register`, `POST /api/usage` has no authentication; the service
    port is reachable only on the venue LAN. A LAN host can fill the log to its caps (then real
    uses are refused as `full` until the 400-day prune); the caps bound the disk, not the trust.
  - `POST /api/usage` takes the panel's batch `{"events": [{page, control, cam, kind, ts, day,
    automation}]}` (read as JSON whatever the content type) and answers 200 `{stored, persisted}`,
    or 200 `{"error": "malformed"|"too-many"|"invalid"|"full"}` for a refused batch (`full`:
    10 000 distinct controls or a 64 MiB file).
  - Since v0.2.33 (shading#44 review): a body over 64 KiB is refused with 200
    `{"error": "too-large"}` unread, and one client stores at most 500 uses a minute (the panel's
    own outage queue, so its replay always fits); the rest of a batch is dropped and counted
    (`{stored, persisted, dropped}`), with ONE WARN per minute that dropped any (written at the
    next post of any client). A client is the peer's IP, or, for a peer on the service's own host
    (the Cloudflare tunnel's `cloudflared`), the IP in its `CF-Connecting-IP` header.
  - `GET /api/usage` answers `{retentionDays: 400, controls: [{page, control, cam, count, days,
    first, last}]}`: the operators' uses per control, most used first. `?include=automation`
    adds `automation: [...]`, the uses of a page under automation (Playwright), kept apart.
  - The NEW file `bkshading-usage.jsonl` (one event per line) lives next to `--layout-file`, else
    next to `--config` (`--usage-file` moves it); without any of the three the log is in memory
    only. Lines older than 400 days are dropped when the service starts and once a day after. For camera-box: the
    strih unit's state directory gets one more file the service writes; nothing to provision.
- **The panel's page-lifecycle log (since v0.2.33, shading#44, additive).** Two NEW routes on the
  service's port; every existing route keeps its shape. No file, nothing for camera-box to provision.
  - `POST /api/panel/lifecycle` takes `{"panel": <random page id>, "ageMs": <page age at send>,
    "events": [{kind, ageMs, seq?, stalledMs?, wallGapMs?}]}` (read as JSON whatever the content
    type; `kind` one of `start`, `visible`, `hidden`, `ws-open`, `ws-closed`, `freeze`, `resume`,
    `pagehide`, `stall`, `sleep`; a word the service does not know is kept as sent, only
    `[a-z0-9-]`, at most 32 characters). `seq` is the event's number on its page (from 1); an
    event whose (client, panel, seq) the service already stored is skipped (a resend), `seq`
    absent or 0 is never skipped. `stalledMs` / `wallGapMs` are a `stall`'s or `sleep`'s gap between two clock
    ticks on the page's monotonic clock and on the wall clock (`sleep` = the wall clock moved
    more than 10 s further than the monotonic one: the machine was suspended, or its clock set).
  - It answers 200 `{stored}` (+ `duplicates`, `dropped` when any), or 200
    `{"error": "malformed"|"too-many"|"invalid"|"too-large"}`. No authentication, like
    `POST /api/usage` (the venue LAN is the trust boundary): a body over 64 KiB is `too-large`
    unread, and one client (as for `/api/usage`) gets at most 200 journal lines a minute
    (events and refusals; 200 = the largest batch the panel sends); the rest is dropped and
    counted (`dropped`), with ONE WARN per minute that dropped any (written at the next post).
    `sleep` relies on the browser's monotonic clock standing still in a suspend: true for Chrome
    on Linux and macOS, UNVERIFIED on Windows (there a suspend may read as `stall`, or nothing
    for a hidden page).
  - The service writes ONE INFO line per event to its log (journal on strih): `panel lifecycle
    panel=<id> client=<ip> event=<kind> seq=<n> age_ms=<n> [stalled_ms=<n> wall_gap_ms=<n>]
    ago_ms=<n>`.
  - `GET /api/panel/lifecycle` answers `{kept: 200, events: [{atMs, receivedMs, panel, client,
    kind, ageMs, seq?, stalledMs?, wallGapMs?}]}`, the last 200 events in memory, in arrival
    order (gone at restart; a beacon can overtake a send in flight, `atMs` is the event's own
    time).
- **Named panels in `GET /api/status` (since v0.2.38, shading#68, additive;
  contract stays 2; requested by dcontroller#294).**
  - A panel opened with `?panel=<name>` keeps the name in its browser (`localStorage`
    `shading.panel`; lower case `[a-z0-9-]`, 32 characters; `?panel=` alone forgets it).
  - `POST /api/preview/viewer` now carries a body `{"panel": <page id>, "name"?: <name>,
    "visible": bool, "wsOpen": bool}`, sent every 2 s while the page is visible and once at every
    visibility change; still `204`. A visible beat, or an older panel's empty body, counts as a
    preview viewer exactly as before. Lifecycle batches carry the optional `name` too (and its
    INFO line `name=<name>`, `-` without one).
  - NEW `GET /api/panels` answers `{panels: [{panel, name?, client, ageMs, visible, wsOpen,
    live}]}`: every page heard in the last 10 minutes (memory only, at most 64, at most 8 per
    client), most recent first, kept per (client, page): another host posting a page's id makes
    its own entry. `live` = a beat younger than 10 s from a visible page.
  - `GET /api/status` gains `panels: {<name>: {live}}`: NAMED panels only (several pages of
    one name: live if any is). Always
    present on the service (`{}` when nothing is named); the relay's `/api/status` has no
    `panels`. A reader checks `panels.grading-pp.live`; a missing key = not live.
  - **Gone since v1.12.0 (shading#82):** the watch of the panel machine's OBS, that is the key
    `panels.<name>.obs` and the config's `[[panel]]` tables. The notebook in Poprad works without OBS.
    A config that still has such a table loads, the table does nothing.
- **Each camera's control in `GET /api/status` (since v0.2.39, shading#72, additive; contract
  stays 2; requested by dcontroller#294).**
  - The service's `GET /api/status` gains `cameras: {<camera id>: {control}}`, one entry per camera
    `GET /api/cameras` lists, `control` the SAME word as that camera's `CameraView.control` (`ok`,
    `relay-unreachable`, `relay-too-old`, `no-camera-link`, `camera-not-answering`, `rest-off`,
    `camera-offline`). Read from the service's latest aggregate (refreshed every ~2 s while on), so
    the route still polls no relay and may lag `/api/cameras` (a fresh poll) by up to one ~2 s
    cycle. With `state: off` nothing is polled and every camera reads `relay-unreachable`: compare
    `control` only while `state` is `on`. Always present on the service (`{}` with no listed camera); the relay's
    `/api/status` has no `cameras`. A visiting camera that has not announced itself is not listed,
    so it has no key: a reader treats a missing key as not `ok`.
  - `health` and `problems` do not change with a camera's control (a camera off between events is
    no fault of the service); the reader decides which cameras an event needs and compares their
    `control` with `ok`.
  - **`cameras.<id>.problems` (since v1.13.0, shading#155, additive; contract stays 2; requested by
    dcontroller#454).** `[text]`, always present: `[]` at `ok`, else one short Slovak sentence that
    names the device at that camera (cambox or Orange) and what to switch on or plug in, for example
    `kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu`. For people: show it, never
    compare it, the wording may change; `control` stays the word to decide by. A camera switched off
    and a cable not plugged in look the same to the relay, so one sentence names both. With
    `state: off` every camera says that shading is switched off, and no device is blamed.
  - camera-box: nothing to change (no pinned key or asset changed); pin v0.2.39 when the strihs
    should report it.
- **Shading presets (since v0.2.38, shading#69, additive).** Service<->panel only; four NEW routes,
  every existing route keeps its shape.
  - `GET /api/presets` -> `{presets: [{name, savedAtMs, cameras: {<id>: {fNumber?, iso?,
    shutter?, kelvin?, tint?}}}]}`. `PUT /api/presets/<name>` saves the CURRENT values of every
    camera the service sees online (a camera not reporting is left out and named in `missing`)
    -> `{saved, overwritten, missing}`. `DELETE /api/presets/<name>` -> `{deleted}`.
    `POST /api/presets/<name>/recall {all: bool, cameras: [ids], confirmPgm: [ids],
    onlyAperture: bool}` (the body read as JSON whatever its content type, at most 64 cameras)
    writes each target camera its OWN stored values through `PUT /api/params` on its relay (the
    same write as a panel press) -> `{preset, results: [{id, outcome:
    applied|partial|skipped|failed, skip?, skipped?: [{key: "aperture", reason:
    pgm|tally-unknown|no-grid}], notApplied?, apertureRounded?: {stored, written}, reason?}]}`.
    A camera in PGM (tally) gets everything but its aperture unless `confirmPgm` names it; while
    a configured `[tally]` is failing or has lost OBS, EVERY camera's aperture waits for
    `confirmPgm` (`tally-unknown`). `onlyAperture` writes the iris alone (the panel's confirm).
    The f-number goes onto the camera's nearest listed stop; another stop than the stored one is
    `partial` with `apertureRounded`. A refusal is 200 `{"error": "invalid-name"|"not-found"|
    "full"|"no-values"|"no-targets"|"malformed"}`; a failed file write 500 `{"error": "write"}`.
  - The NEW file `bkshading-presets.json` lives next to `--layout-file`, else next to `--config`
    (`--presets-file` moves it; none of the three = memory only). For camera-box: the strih unit's
    state directory gets one more file the service writes; nothing to provision.
  - Since v1.10.0 (shading#146, additive) a recall takes `lookFrom: <id>`: every target gets the
    stored `color` of that one camera and nothing else. A preset without colours of it answers
    200 `{"error": "no-look"}`.
- **Colour wheels (since v0.2.44, shading#83, additive).** Service<->panel only.
  - `CameraView.state.color` and the `color` key of `PUT /api/cameras/<id>/params` are the relay's,
    passed through.
  - NEW route `POST /api/cameras/<id>/raw-codec` -> the relay's `/api/color/raw-codec` answer. It
    sends nothing and answers `in-program` for a camera in PGM, and `tally-unknown` while a
    configured `[tally]` is failing or has lost OBS. Further words of its own: `relay-unreachable`,
    `service-off`; a relay older than 0.2.44 is `not-supported`.
    `relay-unreachable` is also a relay that did not answer within 10 s: the switch may still have
    been made, the next state tells. An unknown camera is 404.
  - A preset's camera values gain `color` (the corrector without `active`; absent in a preset saved
    before, which then leaves the colour alone). A recall writes it with the camera's other values;
    in PGM it is written, only the aperture waits. A camera that reports no `color` now gets
    `skipped: [{key: "color", reason: "no-corrector"}]`.
- **Skin helper (since v0.2.45, shading#85, additive).** Service<->panel only; three NEW routes,
  every existing route keeps its shape, the relay is not involved.
  - `GET /api/cameras/<id>/skin` -> `{status, reading?: {hue, saturation, brightness}, target?:
    {hue, saturation}, proposal?: {from: {kelvin, tint}, to: {kelvin, tint}}, reference?: {camera,
    hue, saturation, savedAtMs}, faces?: "autofocus"|"own", face?: {x, y, width, height}}`. `faces`
    (since v0.2.49, shading#90, additive) = who found the face, the camera's autofocus or the service itself;
    absent when nothing was measured in the last seconds. `face` (since v0.2.49, additive) = where the face
    of the last measurement is, also when its skin could not be read: the top left corner and the size in
    parts of the picture, 0 to 1, cut at its edges; absent without a face,
    or when nothing was measured for 4 s. `status`: `no-picture`, `no-face`, `face-too-small`, `too-dark`,
    `overexposed`, `coloured-light`, `measuring`, `good`, `proposal` (the only one with a
    `proposal`), `no-white-balance`, `at-limit`, `failed`. `hue` is in degrees on the Rec.709
    vectorscope, `saturation` the distance from grey over the luma. **The question itself is the
    demand:** a camera is measured, at most once a second, for 4 s after it; without it nothing is
    measured and the face detector is not even loaded. Frames themselves still need a preview
    viewer (shading#19), so this route alone answers `no-picture`. An unknown camera is 404.
  - `PUT /api/skin/reference {"camera": <id>}` stores the skin the service measures on that camera
    now as the venue's reference -> `{reference}`; a refusal is 200 `{"error":
    "no-reading"|"coloured-light"|"unknown-camera"|"malformed"|"too-large"}`, a failed file write 500 `{"error":
    "write"}`. `DELETE /api/skin/reference` removes it -> `{reference: null}`.
  - The service never writes a proposal: the panel does, through `PUT /api/cameras/<id>/params`.
  - The NEW file `bkshading-skin.json` lives beside `bkshading-presets.json` by the same rule
    (`--skin-file` moves it). For camera-box: one more file in the strih unit's state directory,
    nothing to provision.
- **New field `params.focalMm` (v0.2.46, shading#90, additive, read only).** The focal length in whole mm,
  `null` when the camera does not give it. The relay read it already for its lens memory.
- **Automatic grader (since v0.2.46, shading#90, additive).** Service<->panel only; NEW routes, every
  existing route keeps its shape. **New behaviour for camera-box:** with a camera on `auto` the
  service itself writes `kelvin`, `tint` and `color` through the relay's `PUT /api/params`, with no panel
  open. **Since v1.4.0 (shading#129)** it writes nothing but the exposure ride (below) by itself while the venue is live (`[venue]`; without that
  table: to no camera in program or preview), and only small steps else. It never writes `apertureNorm`, `apertureStep`, `iso`, `shutter`,
  `fps`, `autoWb` or the codec. Every camera is `off` until somebody switches it on.
  - `GET /api/cameras/<id>/grade` -> `{mode: "off"|"propose"|"auto", look, strength: 0..100, status,
    onAir: true|false|null, corrector: true|false|null, advice?: "more-light"|"less-light"|"clipped", reading?,
    target?: {hue, saturation, brightness}, picture?, proposal?: [{key, from, to}], undo?: [...],
    log: [{atMs, event, onAir, changes?}], faces?: "autofocus"|"own", face?, ride?}`. `faces` and `face`
    as with the skin helper (since v0.2.49). `status`: `off`, `in-look`,
    `correcting`, `locked` (since v1.4.0: it would change something, but not while live), `ready` (since v1.11.0, `propose` only: nobody has asked for a suggestion), `proposal`, `at-limit`, `not-helping`, `measuring`, `changing`,
    `no-picture`, `no-face`, `face-too-small`, `too-dark`, `overexposed`, `coloured-light`,
    `camera-offline`, `no-white-balance`, `write-failed`, `service-off`, `no-look`, `failed`. `key`:
    `kelvin`, `tint`, `contrast.adjust`, `contrast.pivot`, `hue`, `saturation`, `lumaMix`,
    `<wheel>.<red|green|blue|luma>`, in a `hand` line also `codec`. `event`: `step`, `applied`, `undone`,
    `restored`, `matched`, `hand`, `set`, `failed`.
    `onAir: null` = the tally cannot tell, and it is treated as on air.
    `picture` = `{black, middle, white, clippedBlack, clippedWhite, saturation, shadows, midtones,
    highlights}`. In `propose` the question is the demand, as with the skin helper.
  - `PUT /api/cameras/<id>/grade {mode?, look?, strength?, ride?}` -> the same report.
  - **Since v1.11.0 (shading#152)** `propose` suggests nothing by itself. `POST /api/cameras/<id>/grade/suggest`
    -> the same report; the search goes on while somebody asks for the report. What it finds (`proposal`, or `in-look`, `at-limit`,
    `not-helping`, `no-white-balance`) stays until it is applied, the look changes or the next `suggest`; ten minutes after the
    last question it is gone. `apply` writes it also when the camera's values have changed since.
  - `POST /api/cameras/<id>/grade/apply|undo|stop {"confirm": bool}` -> the same report. `apply` may
    carry `proposal` (the list that was on the screen); with another one now it is `nothing-to-do`. For a camera
    in program, or when the tally cannot tell that ANOTHER camera is, they need `confirm: true`. `stop`
    switches the grader off before anything else, also when the write of the look is then refused. `stop`
    and `undo` send every value of the look / from before, also those the last reading shows as right; when
    the relay answers `notApplied` they send it once more, then `not-written`.
  - `GET /api/grade` -> `{cameras: {<id>: {mode, status}}, reassess: {state, possible, undo}, sceneLook, venue?}`, only cameras
    not `off`; `reassess` since v1.4.0. `venue` since v1.7.0 (shading#136), only with `[venue] scene_url`:
    `{scene: {word, kind} | null, live: bool | null}`; `scene` `null` = Companion does not answer. `live` is what the lock counts: the last answer (with `stream_url` as said there), `true` before the
    first one and while the service is off, `null` without `live_url`. An empty
    `word` = no scene was pressed yet. `kind`: `singing`, `speech`, `film`, `collection`, `pause`, `other`.
    `lights` since v1.9.0, only with `lights_url`: by zone (`pastor`, `worship`, `backlight`, `backgroundBars`,
    `backgroundPars`, `beams`) `{strength, colour?, kelvin?, flashing?}`; `strength` 0 to 1 is the mean of 2 s of what the
    desk sends, `colour` `[r, g, b]` with the brightest part 1 (absent for a white light, and for one that is dark at this moment), `flashing` only when `true`. A zone that is not known is absent,
    `{}` = none is known.
  - **New in v1.4.0 (shading#130), the exposure ride:** `ride: true` in the `PUT` makes the service follow the
    brightness of the face on that camera within about a second, by default off, only in `auto`. **It is the one
    thing that writes by itself while the venue is live, also in program:** `color.gamma.luma` and the
    `color.saturation` that belongs to it, at most twenty small steps a second (0.18 of the wheel a second; before v1.9.2 ten, and 0.055), at most
    0.15 above and 0.12 below where the wheel stood when it was switched on. `ride` in the report, absent when off
    or not in `auto`: `steady`, `moving`, `holding` (no face to go by), `stopped` (somebody else changed the
    wheel's luma, also with a preset; `ride: true` starts it again from there, and changes nothing while it runs), `iso-up`, `iso-down` (the end of its range: change
    the ISO or the iris). A change of ISO, iris or shutter does not stop it. Such a camera is read at the preview's own
    rate, also with no viewer; it needs at least 3 pictures a second. Switch and starting value are kept in
    `bkshading-grade.json` (`ride: {rest, stopped}`).
  - **New in v1.4.0:** `POST /api/grade/reassess` (no body, so a Companion button can send it; no `confirm`,
    the press is meant for cameras on air) opens the lock for all cameras on `auto` together: 5 s of
    measuring (up to 40 s until a face is sure, 15 s before v1.14.0; what was seen before the press counts no more), then small steps of `kelvin`, `tint` and `saturation` to the
    common goal, locked again there or 60 s after the press. `POST /api/grade/reassess/undo` ends one that
    has sent no step yet; else, also in the middle of the steps, it writes the three values from before to every
    camera that took part, over whatever a hand set since and also to one switched `off` since. The way back
    ends when nothing is locked any more, when no camera is on `auto` and when the service is switched off. Both answer like `GET /api/grade`, or `nothing-to-do`
    when no camera on `auto` is locked (or nothing to take back), `undo` also `not-written` (ask again).
    `state`: `idle`, `measuring`, `moving`, `done`, `timeout`, `coloured-light`, `no-face`, `undone`, `not-undone`. The way
    back is lost with a restart of the service.
  - **New in v1.8.0 (shading#136):** `PUT /api/grade {"sceneLook": bool}` -> the same as `GET /api/grade`; kept in
    `bkshading-grade.json`, `false` at first. When it is on, a change of the scene begins a `reassess` by itself, once
    per scene, only while the venue is live and the colours are locked (without `live_url` it counts as live, and a
    camera is locked by the tally): when the `kind` becomes another one, `singing` or `speech`, and has stood for 5 s
    (one that goes back sooner was no change), as soon as a camera on `auto` stands on a sure face and none says
    `coloured-light`, at most 10 minutes after the change (3 before v1.14.0). The first scene known after a start is no change, and
    neither is the same kind after Companion was silent, or a change from before the venue is live. One that wrote
    nothing is tried again within the 10 minutes, 20 s after its end; one that wrote, a person's `POST
    /api/grade/reassess` (also up to 5 s before the change) and an `undo` use the scene's look up. Another kind, or no
    answer from Companion, ends the waiting. `reassess/undo` takes it back as after a press. `false` also ends one
    that a change of scene began, where it is; it can still be taken back.
  - **Changed in v1.14.0 (shading#136):** the scene `kazen` begins one also after another word of the kind `speech`;
    other speech after it does not. It begins 35 s after the change at the earliest and, with several cameras on
    `auto`, once two of them are sure. One that found every camera right uses the scene's look up too. A person who
    moves no longer holds it up: while the colours are locked or looked at anew, the middle of the last minute's skin
    colours counts, and it moves the kelvin and not the tint.
  - **Changed in v1.8.0:** a `reassess` that sent no step is no way back and leaves the one from before it.
  - **Changed in v1.8.0:** a face darker than 0.35 with a saturation over 0.39 and a hue under 127 is `coloured-light` too, in the
    grader and in the skin helper: only the coloured light of the stage is on it.
  - `GET /api/looks`, `PUT /api/looks/<name> {"camera": <id>}`, `DELETE /api/looks/<name>` ->
    `{looks: [{name, builtin, camera?, savedAtMs?}]}`. `DELETE` with `{"camera": <id>}` moves that camera
    to `film-warm` first; a look another graded camera uses is `in-use`. `film-warm`, `natural` and (since v0.2.49)
    `live` are built in.
  - A refusal is 200 `{"error": <word>}`: `malformed`, `unknown-look`, `no-preview`, `on-air`,
    `maybe-on-air`, `nothing-to-do`, `not-written`, `no-reading`, `coloured-light`, `no-values`,
    `invalid-name`, `full`, `in-use`, `unknown-camera` (in a body), `too-large`; an unknown camera in
    the address is 404, a failed file write 500 `{"error": "write"}`.
  - **Changed in v1.3.0:** nothing pauses `auto` any more (gone: status `paused`, `pausedBy`, `resume`, events
    `paused` and `resumed`). After a change of `kelvin`, `tint`, `color` or the codec from anywhere else it logs
    `hand`, measures afresh and goes on, so such a value does not last on a camera on `auto` (since v1.4.0 a saturation does, as the
    most the grader sets, until another one by hand, a look chosen or saved, another strength or `stop`; field
    `saturation` of the camera in `bkshading-grade.json`; one set while the mode is not `auto` is only where the grader
    begins); aperture, ISO and
    shutter are never touched. Only `mode` or `stop` switches it off. As before, a `PUT .../params` that only
    repeats the camera's `kelvin`, `tint`, `iso` or `shutter` is answered `{"ok": true}` and not sent to the relay
    while `auto` runs.
  - **New in v1.3.0:** all cameras on `auto` share one white balance: their look's own kelvin and tint plus one
    common shift, which moves only when at least two of them see a face and all of those ask for the same side. A
    camera that is alone on `auto` follows its own picture.
  - A camera on `auto` keeps its preview receiver running with no viewer, one picture per 900 ms (every one with the exposure ride).
  - The NEW file `bkshading-grade.json` lives beside `bkshading-presets.json` by the same rule
    (`--grade-file` moves it). For camera-box: one more file in the strih unit's state directory,
    nothing to provision.
- **Colour chart (since v0.2.47, shading#86, additive).** Service<->panel only; NEW routes, every existing
  route keeps its shape. Matches the cameras to a reference camera with a ColorChecker Classic. Nothing
  here runs by itself. A press of `apply` or `undo` writes `kelvin`, `tint` and `color` through the
  relay's `PUT /api/params`, never `apertureNorm`, `apertureStep`, `iso`, `shutter`, `fps`, `autoWb` or
  the codec.
  - `GET /api/cameras/<id>/chart` -> `{status, role: "first"|"reference"|"other", taken, needed, takenMs?,
    corners?: [[x, y] x 4], patches?: [[r, g, b] x 24], goal?: [...], ignored?: [patch], reference?:
    {camera, takenMs}, referenceMoved, error?: {mean, worst}, expected?: {mean, worst}, proposal?: [{key,
    from, to}], limited, advice?: "more-light"|"less-light", fits, keeps, match?: {reference, savedMs,
    expected}, undo, automatic, onAir, corrector}`. `status`: `idle`, `reading`, `read`, `changed` (the
    camera's values are others now), `no-picture`, `not-found`, `not-a-chart`, `several`, `too-small`,
    `tilted`, `overexposed`, `too-dark`, `uneven-light`, `covered`, `moving`. Errors are CIE 1976 Delta E;
    places are parts of the picture, colours 0 to 1.
  - `GET /api/cameras/<id>/chart.jpg` -> the picture of the last reading (204 = none).
  - `POST /api/cameras/<id>/chart/read {"corners"?: [[x, y] x 4]}` starts a reading. With `corners` (the
    middles of the four corner patches, any order) the pictures of the last reading are read there.
  - `POST /api/cameras/<id>/chart/reference|apply|undo|forget {"confirm"?, "proposal"?}` -> the same report.
    `apply` and `undo` need `confirm: true` on air, as with the grader; `apply` carries the proposal that
    was on the screen. `forget` on the reference camera forgets every match; the way back stays. `fits` = near enough
    with nothing to write; `keeps` = and `apply` would store that as the match. `undo` is refused while the
    grader is on `auto`.
  - A refusal is 200 `{"error": <word>}` with the grader's words. A write appears in the grader's log as
    `event: "matched"` (new) or `undone`.
  - A match is an offset the grader puts under every look of that camera.
  - A reading (at most 15 s) needs no viewer. It is taken in vswitcher's picture where a camera's preview
    comes from there (since v1.1.0, shading#116). Else the NDI receiver of that camera runs at full
    bandwidth for it instead of the proxy.
  - The NEW file `bkshading-chart.json` lives beside `bkshading-presets.json` by the same rule (`--chart-file`
    moves it). For camera-box: one more file in the strih unit's state directory, nothing to provision.
- **Recording on the cameras' cards (since v0.2.48, shading#87, additive).** Every existing route keeps its
  shape. These two routes are also meant for a Stream Deck or any other client on the rig LAN.
  - `POST /api/record/start {"cameras"?: [id]}` and `POST /api/record/stop {"cameras"?: [id], "confirm":
    true}`. Without `cameras` (or with an empty body on a start) they are for every camera: a start for
    those shown on the panel, a stop for those that say whether they record and those that should, hidden
    ones too. One camera = a list
    with its id. **A stop without `confirm: true` does nothing** (`{"error": "confirm"}`): a client sends
    it on the second press.
  - Answer, 200, when the last camera is done (up to 20 s, and as long again when a camera first has to
    finish the opposite press): `{"press": "start"|"stop", "ok": bool, "cameras": [{"id", "ok",
    "refusal"?, "cameraStatus"?}]}`. `ok` of a camera = it records (or does not) now, also when it did
    so before. `ok` of the answer = no camera failed, and a start needs one that records. The relay's words, and
    `relay-unreachable`, `relay-too-old` (older than 0.2.48), `service-off`, `unknown-camera`, and two
    that are no failure: `hidden` and `bluetooth` (left out). The cameras run side by side; a slow one
    holds up neither the others nor their state on `/ws`. The same press again while it runs shares its
    outcome and sends nothing. A caller that hangs up stops nothing.
  - A press that is not understood does nothing: 200 `{"error": "malformed"|"confirm"|"too-large"}`. An
    unknown key, an empty list or a bad id never means "every camera".
  - **`cameras[].record`** in `GET /api/cameras` and `/ws`: `{wanted, expected, working: "start"|"stop"|null,
    elapsedSeconds, atLeast, alarm}`, beside the camera's own word in `cameras[].state.recording`.
    `wanted` = the last press asked for it; `expected` = that, or it recorded when it was last heard.
    `atLeast` = nobody saw it begin, so it records at least this long.
    `alarm`: `not-recording`, `no-card`, `card-full` (it should record and does not), `silent` (it should,
    or did, and for 6 s nothing says whether it does), `card-low` (it records and less than 15 minutes are
    left). Read an unknown word as an alarm.
  - `wanted` stays until a stop, also for a camera whose start failed. It ends as well when the camera is
    reached over Bluetooth, where recording is not driven. A restart starts and stops nothing.
  - The NEW file `bkshading-record.json` lives beside `bkshading-presets.json` by the same rule
    (`--record-file` moves it). For camera-box: one more file in the strih unit's state directory, nothing
    to provision.

- **Service config `[vswitcher]` (shading#82, optional, additive).** The page `/view` shows the picture
  that vswitcher draws for shading on the strih's graphics card. Without the table nothing changes: no
  route, no task, and everything under `/api/view/` stays a 404.
  ```toml
  [vswitcher]
  address = "http://127.0.0.1:8780"    # required: vswitcher's API on this strih, http://<host>:<port>
  # picture_socket = "/run/bkshading-picture/picture.sock"   # the default
  # big_picture_socket = "/run/bkshading-picture/big.sock"   # the default, since v1.12.0 (shading#150)
  # previews_socket = "/run/bkshading-picture/previews.sock" # the default, since shading#109
  ```
  Another key in the table, or an `address` that is more than host and port, is refused at load
  (`--check-config` reports it). The service connects to the socket only while a page is open and the
  service is on. A missing socket or program is no error of the service: the page says so, and the
  service tries again each second. `GET /api/view/ws` (WebSocket, binary), `GET /api/view/layout`
  (WebSocket, JSON) and `POST /api/view/command` are between the page and the service of one release,
  not an interface for others.
  - **A narrow line (since v1.2.0, shading#118).** The page says for each picture that it has come (`S` and
    the picture's number, `u64` little endian; number 0 once at the start). When the answers come late, the
    service leaves pictures out and gives that viewer a smaller stream of 24, 16, 10 or 6 Mbit/s, and
    tries the larger one again later. Other viewers keep theirs. A client that does not answer gets the
    whole stream, however late.
  - The page also changes the layout of that picture. For it the service is a client of vswitcher's API
    (`<address>/api/v1/ws`, client name `shading`), connected only while a page is open and the service
    is on. It passes on only the commands `divide`, `field` and `false-color` for the view `shading`,
    with checked values: no page reaches another command of vswitcher.
  - **Since v1.3.1 (shading#126)** the picture's way is the shared part `wstack-view`; its bytes are the same,
    so a program, a service and an open page of v1.2.0 or newer go on with each other. A page that is hidden for
    ten seconds lets go of the picture, and takes it again when it is seen.
  - **The large picture (since v1.12.0, shading#150, additive).** The page `/view-big` shows one source at
    1920x1080, in a window of its own beside the multiview. It is vswitcher's view `shading-big` (share
    `vswitcher/shading-big`), which vswitcher has from 1.13.0; with an older one the page says so. It goes the
    same way as the multiview, by `/api/view-big/ws`, `/api/view-big/layout` and `/api/view-big/command`, with a
    connection to vswitcher of its own while such a page is open. Of its commands only `field` and
    `false-color` pass, on that view alone. vswitcher keeps the choice.
  - **The sound of the program (since v1.12.0, shading#148, additive).** The page `/view` has a key for it, off
    when the page opens. The service takes it from `<address>/api/v1/listen/program` of vswitcher (from 1.13.0;
    with an older one the page says so) and gives it on at `/api/view/listen`, with one connection to vswitcher
    for all pages, only while one listens.
  - A browser decodes the picture only on a secure page, so `/view` needs the `[tls]` name; at the bare
    IP it says that https is needed. The layout can be changed there too.

  - **The previews of the panel (since v0.2.59, shading#109, additive).** With the table the previews,
    the skin helper and the automatic grader take a camera from vswitcher's picture of all
    cameras (share `vswitcher/previews`) instead of over NDI. Where a camera is in it, and whether it
    delivers, says `previews` and `sources` of vswitcher's state; the camera's id there is the first
    word of its `ndi_preview` in small letters (`CAM5 (usb)` = `cam5`). Over NDI, as without the table,
    comes a camera that is not in that picture, and every camera while there is none: no program, no
    share (OBS cuts), an older vswitcher. It changes over by itself in both directions. Until v1.0.1 the
    camera of a chart reading came over NDI as well, for its few seconds. A camera that
    vswitcher calls `lost` or `off` has no preview (`previewLive` false). For it the service is
    connected to vswitcher and to the socket while somebody watches a preview or a camera is on
    `auto`, and lets go 5 s after.
  - **Cameras without NDI (since v1.1.0, shading#116, additive).** `ndi = false` in `[preview]` (default
    `true`) says that the cameras of this venue send no NDI. The service then never looks for it: a
    camera comes from vswitcher's picture or has no preview, and the panel says that only vswitcher
    gives previews instead of waiting for the camera. `ndi_preview` stays in the config, it names the
    camera. Accepted only with `[vswitcher]`. The panel learns it from `Aggregate.view.onlyPreviews`
    (`true`, absent otherwise).

## Picture program (`bkshading-picture`, shading#82, optional, additive)

Takes vswitcher's picture `vswitcher/shading` from the graphics card, encodes it there and gives it to
the service. A process of its own, so the card's driver is never in the service. Without it, and
without `[vswitcher]`, everything is as before; it needs installing only on a strih that shows `/view`.

- **Version:** `bkshading-picture --version` prints `bkshading-picture X.Y.Z`, the service's release. Install
  both from one release: when their messages differ, `/view` shows no picture and the service's log
  says that the other side speaks another format.
- **Install path:** `/usr/local/bin/bkshading-picture`, and the unit from the same tarball,
  `bkshading-picture.service` (a system unit). Options go into `/etc/bkshading/picture.env` as
  `OPTIONS=...` (optional; `bkshading-picture serve --help`): `--codec h264|hevc` (H.264),
  `--bit-rate` in Mbit/s (60, at most 120), `--frame-rate` (30), `--share` (`vswitcher/shading`),
  `--previews-share` (`vswitcher/previews`), `--previews-socket` (`previews.sock` beside `--socket`).
- **The previews' picture (since v0.2.59, shading#109):** the same process gives the share
  `vswitcher/previews` raw, one picture for each question, on `/run/bkshading-picture/previews.sock`.
  Nothing more has to be installed or allowed for it.
- **The small stream (since v1.2.0, shading#118):** the same process encodes the shading picture a second
  time, with at most 24 Mbit/s, on `picture-small.sock` beside `--socket`, only while a viewer's line does
  not carry the whole stream. Install program and service together: a service from v1.2.0 with an older
  program has nothing for such a viewer. Nothing else has to be installed or allowed for it.
- **The large picture (since v1.12.0, shading#150):** the same process encodes the share
  `vswitcher/shading-big` (`--big-share`) on `big.sock` beside `--socket` (`--big-socket`), with the same
  options as the multiview, only while somebody watches it. A vswitcher without that share is no fault:
  the program waits for it. Nothing else has to be installed or allowed for it.
- **camera-box must provide:**
  - the system user and group `bkshading-picture`, which the unit runs as;
  - the **service's** user in the group `bkshading-picture`: the socket
    `/run/bkshading-picture/picture.sock` is mode 660 in a directory of mode 750 that the unit makes;
  - reading vswitcher's share: vswitcher's engine runs with `--share-group <group>`, and a drop-in for
    this unit says `SupplementaryGroups=<group>`. The folder `/run/vstack/share` is vswitcher's;
  - an NVIDIA card with its Vulkan driver, usable by that user.
- **What it does when something is missing:** no share, or vswitcher restarts = it waits and connects
  again, also with another picture size. No usable card, or a card that fails = it exits with 1 and a
  message that begins `Error: the graphics card`, and the unit starts it again after 2 s. While no page is
  open it holds the socket and does no work on the card.
- **For a measurement without vswitcher:** `bkshading-picture test-picture --share bkshading/test`
  draws a moving picture with a running number, and `--share bkshading/test` in `OPTIONS` shows it.
  Never let it draw into vswitcher's own share.

## Not shading's

camera-box keeps the deploy and provisioning layer: every `scripts/bkshading-*` script and lib,
the `systemd/bkshading-*` units (except `bkshading-picture.service`, which comes in its tarball), the rig gates (`bkshading-e2e-pause.sh`, the preflight, the
relay mode switch), `deploy-fleet.sh`, the SBC flash script and the strih seed generator.
