# Full text of `.claude/rules/bkshading-sbc.md` (kept by `airuleset.py rules-split`)

> **Moved from camera-box (shading#45, owner 15.12.2026: "the Orange is shading's").** The handheld
> SBC's install script, its libs, units and tests live in THIS repo now; camera-box changes nothing
> there. This repo also builds the arm64 relay it installs (`bkshading-relay-linux-arm64`,
> `docs/CONTRACT.md`).
> - **Separate copies.** `scripts/lib/ro-root.sh`, `ro-window.sh`, `bkshading-relay-runtime.sh` and
>   `bkshading-camera-link.sh` are shading's OWN copies for the SBC; camera-box keeps its copies for the
>   cambox path. The two drift freely: a fix in one is NOT a fix in the other (tell camera-box when a
>   bug is in both).
> - **Stayed in camera-box (cambox-only):** `bkshading-deploy-relay.sh` + `bkshading-deploy-runtime.sh`
>   and their tests (the arm64 relay deploy), `shading-release.sh` / `shading-release-boxes.txt` (the
>   release pins), `remote-logging.sh`, `strih-box-facts.sh` + `scripts/strih-boxes/` (the strih fleet
>   facts), `setup-device.sh`, `verify-device.sh`, `test_ro_root_808.py` + its goldens,
>   `provisioning-scripts.md`. Those names below are camera-box's. An issue number without `shading#`
>   is a camera-box issue.
> - **shading#6 (v0.2.0):** the relay reaches the camera over REST on its USB-C CDC-NCM link, not
>   PTP/gphoto2 (the `05-bkshading-camera.network` file of `docs/CONTRACT.md`); the gphoto2/PTP
>   mentions below are history.
> - Tests run in CI's `python-tests` job (`pytest tests/python`, ruff 0.16.2 on `scripts tests`).


# bkshading handheld SBC — provisioning, the read-only root, the arm64 relay deploy (issue 808)

Split out of `.claude/rules/bkshading.md` (which keeps the service, relay and panel knowledge).

## SBC / handheld provisioning (the last milestone; Design v3, owner 14.9.2026)
A handheld camera runs the SAME `bkshading-relay` on **a separately powered zero-class arm64 SBC
with WiFi**: camera USB → SBC host port (PTP/gphoto2), SBC on the rig WiFi. **The board is
DEVICE-AGNOSTIC** (owner has not finally chosen — Design v3, comment 5664682477 + ROZHODNUTÉ
5664746806): a Raspberry **Pi Zero 2 W**, a **Radxa ZERO 3W**, or an **Orange Pi Zero 2W** (the
ordered prototype). **The box's power supply is the OWNER's own business (ruling 17.9.2026, #808
comment 5711321335: „napajanie si normalne ja riesim") — never a design item, never a bench item,
never a question to him.** The only electrical fact the docs state: **all candidate boards are
5 V-only — 5 V on the board's power port, never raw 15 V / D-tap.** (Background only: PTP makes the
camera the USB *device*, so the camera itself is not the box's power source.) The service already understands the
handheld (`Transport::SbcRelay`, `handheld-1..3` / `transport="sbc-relay"` in
`bkshading.example.toml`, a params-only block — no NDI preview). The box side is
`scripts/bkshading-provision-sbc.sh` (+ pure lib `scripts/lib/bkshading-sbc-runtime.sh`), mirroring
the relay/cloudflared provisioning canon but with two deliberate deltas + one gotcha:
- **Do NOT hard-code one board's port topology.** Per-board (all one USB cable to the camera + a 5 V
  feed the owner arranges): **Pi Zero 2 W** = micro-USB OTG host + a separate micro-USB 5 V power-in
  (2.4 GHz WiFi only → needs a 2.4 GHz SSID on site); **Radxa ZERO 3W** = USB3-C host + OTG-C 5 V-in
  (dual-band); **Orange Pi Zero 2W** = two USB-C (host-vs-power is revision-dependent — probe both;
  dual-band).
- **The SBC REUSES `systemd/bkshading-relay.service` UNCHANGED** (owner: "the SAME relay component")
  and writes **NO `CAMERA_BOX_CAPTURE_FPS` env** — an SBC has no camera-box appliance to derive from
  and a handheld has no grab comparison, so the unit's `EnvironmentFile=-` degrades gracefully
  (relay → `capture_fps=None` → service static config). Do NOT reuse `bkshading-provision-relay.sh`
  (its whole job is deriving that env from `camera-box.service.d` drop-ins, which an SBC lacks).
- **A `systemd/bkshading-relay.service` UNIT-FILE change never rides any binary deploy** (neither
  `bkshading-deploy-relay.sh` nor the fleet post-merge deploy touch `/etc/systemd/system/`) — it
  needs its own manual re-provision per box: `mount -o remount,rw /` → write the unit →
  `systemctl daemon-reload && systemctl restart bkshading-relay` → read back
  `systemctl show -p Restart,RestartUSec,ActiveState` → `mount -o remount,ro /`. Done live
  2026-09-04 on cam1+cam2 for the issue-1228 `Restart=on-failure`/`RestartSec=5` unit (cam2 had
  drifted on an older `Restart=always`/3 provisioning). Symptom of forgetting this: repo unit and
  `systemctl cat` disagree after a green release.
- **The SBC root goes READ-ONLY, the same as the camboxes (ROZHODNUTÉ 5948648089, design
  5971558113).** The box is unplugged after each ~3 h use; a power cut mid-write can corrupt the
  microSD root. `--install` (enable-only, effective at the next reboot):
  - writes `ro_root_fstab_text` from `scripts/lib/ro-root.sh`: the cambox root line + the cambox
    tmpfs set, the board's own other mounts kept verbatim (a Pi OS `/boot/firmware`), the original
    saved ONCE to `fstab.bak`;
  - makes journald volatile (`99-bkshading-volatile.conf`, `Storage=volatile`) after removing the
    bench-debug `10-persistent.conf`; a single-partition SBC has no journal partition;
  - masks `armbian-ramlog` and `systemd-networkd-persistent-storage` (the Debian trixie unit runs
    `networkctl persistent-storage yes`, fails `StorageReadOnly` on a ro root and leaves the board
    `degraded`; live on handheld-1, 3.10.2026 — networkd keeps its state in /run without it), and
    `fake-hwclock-save` + its hourly timer (cannot write `/etc/fake-hwclock.data`; the boot-time
    `fake-hwclock-load` only reads it and stays);
  - writes `logrotate.service.d/zz-bkshading-ro-root.conf` (zz- sorts after any letter-named
    Armbian drop-in; the first cut's `99-` name is removed) and daemon-reloads: logrotate keeps its state in
    `/run/logrotate.status` and Armbian's armbian-ramlog ExecStartPre/Post go (live 4.10.2026: the
    daily logrotate failed on `/var/lib/logrotate/status` and left the board `degraded`); `--check`
    grades it byte-for-byte. A lost state after a reboot means no time-based rotation in that boot
    (/var/log is a tmpfs anyway; size rules still apply). Since issue 1394 the `[Service]` base of
    this drop-in is the shared ro-root canon (`ro_root_logrotate_dropin_service`, the camboxes write
    the same base); the SBC adds only its two ramlog resets and its file stays byte-identical. The
    camboxes ran logrotate on a read-only root too (every 15 min since issue 679, state under
    `/var/lib`), fixed by issue 1394 (`provisioning-scripts.md`; first tracked in its comment
    5974629330);
  - on a root that is already ro (a re-run), remounts rw for its own writes and back;
  - reads the root first (an unreadable root refuses untouched) and refuses on a cambox
    (`/usr/local/bin/camera-box` present), whose root is `setup-device.sh`'s.
  `--check` grades the root: `ro` = OK, `rw` = FAIL "reboot after --install". It also grades each
  unit of `bkshading_sbc_masked_units`: `systemctl is-enabled` must print `masked` (a real masked
  unit exits 1 with that word; a unit the image does not ship reads `masked` once `mask` linked it
  to /dev/null), else FAIL "re-run --install". And it grades the logrotate drop-in byte-for-byte.
  All three root rows (root mode, masked units, logrotate drop-in) apply to every SBC, wired or WiFi.
- **ONE read-only canon for the provisioning scripts: `scripts/lib/ro-root.sh`.** `setup-device.sh`
  STEP 18 writes its root line and every tmpfs line through it, per line, because the cambox fstab
  also carries the EFI line and the issue-1309 journal-partition line between `/var/log` and
  `/var/tmp`. The cambox fstab stays byte-identical: `tests/python/test_ro_root_808.py` runs the
  lifted STEP 18 heredoc against the golden `tests/fixtures/ro_root_fstab_808/`. The root reading
  is `ro_root_mount_mode`: setup-device's `root_mount_is_readonly` calls it, verify-device.sh keeps
  its own copy (parity-pinned). Change a tmpfs line in the LIB, and only on purpose: it changes
  every cambox at its next provisioning. The image builders write through it too (issue 1400):
  `create-usb-linux.sh`'s first-boot (rw) fstab takes the canon `/var/cache` line, and
  `build-image.sh`'s overlay image the whole tmpfs set (details: `provisioning-scripts.md`).
- **The camera's USB-C link file (issue 1452).** `--install` writes `05-bkshading-camera.network`
  (`scripts/lib/bkshading-camera-link.sh`, the shading v0.2.x contract's file) into the networkd dir
  and enables systemd-networkd; `--check` row (2c) grades it byte for byte. The REST relay finds the
  camera through that link's DHCP lease. The arm64 relay's pin is the SBC hostname's
  (`scripts/shading-release-boxes.txt`): deploy with `bkshading-deploy-relay.sh --host <sbc> --box
  <hostname> --arch arm64`.
- **The SBC is never part of `deploy-fleet.sh`** (issue 1452: the fleet upgrade carries the relay
  of every CAMBOX it touches; the handheld is not in any `CAMERA_SET`). Its relay is deployed by hand.
- **Deploy uses `bkshading-deploy-relay.sh --arch arm64`.** `--arch arm64` fetches the
  `bkshading-relay-linux-arm64` asset of the pinned shading release. The remount follows the TARGET's own root
  (`bkshading_deploy_root_opts_cmd` = `findmnt -no OPTIONS /` with a `/proc/mounts` fallback, decided
  by the pure `bkshading_deploy_root_remount_action`):
  - `ro` → the `remount,rw → swap → remount,ro` cycle (every cambox, a read-only SBC);
  - `rw` → no remount (a board before its first read-only reboot);
  - anything else → refuse before the box is touched, exactly like an unreadable relay state.
  One path for cambox and SBC; the old per-deploy flag is gone (an unknown argument now).
- **CROSS-BUILD GOTCHA — only the RELAY cross-builds to aarch64 trivially; the SERVICE does NOT.**
  The relay is Rust plus ONE vendored C library, libdbus for the BLE transport (shading#45, built
  from source by `cc` with `CC_aarch64_unknown_linux_gnu`), and the rest axum/tokio/serde/clap
  (**no reqwest/rustls/ring, no libndi** on the relay
  side), so the CI `bkshading` job cross-compiles it for `aarch64-unknown-linux-gnu` with just
  `rustup target add` + the `gcc-aarch64-linux-gnu` linker + `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER`.
  Target = aarch64 (NOT armhf): every candidate board is ARMv8 (Cortex-A53) with a 64-bit stock
  image; a 32-bit `armv7-unknown-linux-gnueabihf` build is one extra matrix entry only if a legacy
  handheld needs it. **Do NOT naively add a service ARM cross-build** — the service pulls
  `ring`/`rustls` (reqwest) + the libndi FFI, which do NOT cross-link with a bare gcc linker; the
  service is Windows/amd64 only (it runs on the strih PC), so there is deliberately no service ARM
  artifact.
- **`--check` verifies the deployed relay binary is actually AArch64** (an ELF `e_machine` read via
  `od` — offset 18, 2 bytes LE, AArch64=183 / x86-64=62; pure helpers in `bkshading-sbc-runtime.sh`,
  testable with a 20-byte fake-ELF fixture) so a mis-deployed amd64 binary is caught here,
  not at reboot with an opaque `Exec format error`.
- **`--check` also verifies the WiFi link is up** — a pure `bkshading_sbc_wifi_link_state
  <sysfs-root> <iface-glob>` reads `/sys/class/net/wl*/operstate` and returns `up`/`down`/`none`
  (`BKSHADING_SBC_NET_SYSFS` injects a fake tree for tests). **`operstate` is the primary signal
  but NOT the only one — `carrier==1` also counts as up.** Some drivers (notably the **Orange Pi
  Zero 2W's out-of-tree `uwe5622`**) leave `operstate` at `"unknown"`/`"dormant"` while genuinely
  associated, so operstate-alone would false-FAIL the very prototype board; a genuinely-down link is
  `operstate down` AND no carrier. **Band-agnostic on purpose** (a
  2.4 GHz-only Pi Zero 2 W is as valid as a dual-band board — the check only proves a link, never a
  band/SSID); an optional best-effort `iw`-parsed SSID enriches the OK line (`bkshading_sbc_wifi_ssid_from_iw`,
  never gating). A **wired box with no `wl*` interface (the cambox class, which runs the SAME reused
  unit) SKIPs the WiFi check — never FAILs**; a down wireless link FAILs with a `nmcli device wifi
  connect …` join remediation (noting a 2.4 GHz-only board needs a 2.4 GHz SSID on site).
- **The WiFi belongs to `wpa_supplicant@wlan0`, roams by `bgscan` and heals a dead AP (design
  5972548198, live on handheld-1 3.10.2026).** After a read-only reboot the two strong APs rejected
  the board (they still held its PMF association), it joined the far AP at -73 dBm, got DHCP, and
  passed no traffic while `wpa_state=COMPLETED`. Two gaps: netplan 1.1 has NO `bgscan` key (its
  generated supplicant roams only on a LOST link), and nothing checks that a COMPLETED link carries
  traffic (`operstate`/carrier read `up`). `--install` on a board with a `wl*` radio:
  - MIGRATES the SSID + passphrase + `regulatory-domain` + DHCP out of the board's own netplan WiFi
    YAML (`scripts/bkshading_sbc_netplan_wifi.py`, PyYAML **BaseLoader** — every scalar stays its
    raw text like netplan's libyaml reader, so `password: 12345678` or `012345678` never becomes an
    int/octal) and writes `/etc/wpa_supplicant/wpa_supplicant-wlan0.conf` (0600): ctrl_interface in
    `/run`, `country=`, `key_mgmt`, `ieee80211w=1`, `bgscan="simple:30:-65:300"` and the 64-hex PSK.
    All values are named constants with reasons in `scripts/lib/bkshading-sbc-runtime.sh`.
  - The passphrase goes to `wpa_passphrase <ssid>` on STDIN (no second argument), never on an
    argv; its output echoes the passphrase in a `#psk="..."` comment line, which
    `bkshading_sbc_psk_hex_from_wpa_passphrase` drops (it takes only the `psk=<64 hex>` line). A
    netplan password that already IS 64 hex is used as-is (wpa_passphrase refuses that length).
    The YAML reader's stderr never carries a passphrase (a YAML parse error prints its class only:
    PyYAML's message quotes the offending line).
  - **The reader's exit code needs `set +e` INSIDE its process substitution.** The script runs
    under `set -euo pipefail`, and the `<( … )` subshell inherits errexit: a failing reader ended the
    subshell before `printf 'rc\0%s\0' "$?"` ran, so every reader failure read as "nothing to
    migrate" (review finding: with a conf present, `--install` then exited 0 and left netplan's
    wlan0 in place). Any `mapfile < <(cmd; printf rc)` pattern in a `set -e` script needs the same.
  - Writes `/etc/systemd/network/05-bkshading-wlan0.network` with the settings netplan generated
    (`05-` sorts before every `10-netplan-*` file; `DHCP=yes` for dhcp4 + dhcp6, `ipv4` for dhcp4
    alone — never a DHCPv6 the YAML did not ask for) and a `wpa_supplicant@wlan0.service.d/
    bkshading-restart.conf` drop-in (`Restart=on-failure`: Debian's unit has no `Restart=`; systemd
    brings a CRASHED supplicant back in 5 s, faster than the heal's stuck rung, which starts a
    stopped one on its next pass and reloads the driver under a hung one).
  - Installs the heal (`scripts/bkshading-wifi-heal.sh` + its two libs, mirroring the repo layout
    under `/usr/local/lib/bkshading/`, and `systemd/bkshading-wifi-heal.{service,timer}`), enables
    `systemd-networkd` + `wpa_supplicant@wlan0` + the timer, starts nothing — and only THEN moves the
    netplan WiFi YAML aside ONCE as `<file>.bak` (the `fstab.bak` pattern; it still holds the original
    passphrase, as the YAML did). A failure before the move leaves netplan's WiFi in charge at the
    next boot, never a board with no WiFi. Ethernet + usb0 YAMLs stay.
  - Refuses (exit 1, nothing changed — read before the rw remount) on: no netplan WiFi YAML AND no
    conf; a YAML that also configures other interfaces, a static address, an open/enterprise
    network or any key it would lose; two files defining wlan0; a wlan0 in `/run/netplan` or
    `/lib/netplan` that no `/etc/netplan` file of the same name shadows (netplan reads all three, the
    migration moves only `/etc` files); ANY `/run` or `/lib` file under the migrated file's own name
    (the shadowing is judged AFTER the move: once the `/etc` file is `.bak`, that file goes live —
    re-review finding, reproduced); a YAML present again while its `.bak` exists; a YAML next to an
    existing conf with a DIFFERENT WiFi (both named; the SAME WiFi — a re-run after an install that
    never got to the move — is finished). "Same" = `bkshading_sbc_wpa_conf_identity`: country +
    SSIDs + PSKs only, never the whole text, so a changed comment or lib constant is no difference;
    wpa_cli/ip/ping missing (the remediation names the remount for a read-only root). A re-run
    keeps an existing conf. A wired box skips all of it.
- **The heal** (`bkshading-wifi-heal.timer`, 20 s; `AccuracySec=1s` — the default 1 min would
  stretch the cadence): pings the DHCP default gateway read from `ip -4 route show default dev
  wlan0` (never a hard-coded address) with `-I wlan0`; a pass misses only when all 3 pings are lost.
  The pure `bkshading_sbc_wifi_heal_decide` table: not COMPLETED → none + count reset (the
  supplicant is working; each new association gets its full ~60 s for DHCP — the trade-off is
  written at the function; the STUCK rung below is the one exception to "not COMPLETED = wait");
  3 misses → `wpa_cli reassociate`; 6 → `systemctl restart
  wpa_supplicant@wlan0` + count reset. COMPLETED with no DHCP route counts as a miss (its own
  line, never "did not answer pings"). The count lives in `/run/bkshading-wifi-heal/misses`; a
  damaged count reads as 0 (decimal, never octal).
  - **The link reads are ONE probe lib** (`scripts/lib/bkshading-sbc-wifi-probe.sh`) the heal and
    `--check` share: the gateway (rc 2 = the read itself failed), the ping verdict (0 reply, 1 no
    reply, 2 no verdict — iputils exits 2 on setup errors, a missing tool reads 127), and the
    BSSID/signal/state snapshot with every `wpa_cli` call bounded by `timeout` (a wedged supplicant
    otherwise holds each call ~10 s and pushes a pass past `TimeoutStartSec`).
  - **A pass that cannot judge the link takes no action and keeps the miss count.** A missing tool,
    an `ip` failure or a ping exit other than 0/1 keeps the count, names the tool and exits 1 (the
    unit shows failed); a COMPLETED read still ends a stuck stretch first (below). The
    first draft counted a missing `ping` as a miss: a healthy link was reassociated every ~60 s and
    its supplicant restarted every ~2 min (review finding, reproduced).
  - **The after-read waits for the NEW association.** `wpa_cli reassociate` returns at once, and
    while the supplicant scans it stays COMPLETED on the OLD BSSID, so an immediate read repeats
    "before" even when the roam succeeds. A COMPLETED read counts only after the state left
    COMPLETED or the BSSID moved; otherwise the heal waits the whole 15 s settle bound (a full
    2.4 + 5 GHz scan with passive DFS channels takes ~3-8 s, so no short fixed minimum is safe). The
    test stub keeps the old BSSID for N status reads (2 and 7) to prove it.
  - One journal line per action names the BSSID + signal before and after; the first miss, and the
    first answer after misses or an action (naming that action, from `/run/.../last-action`), are
    one line each; a supplicant that does not answer (`?`) is logged as such, never as "working".
    No reboot, no ifdown.
- **`--check` rows (wl* boards only, skipped on a wired box):** `wpa_supplicant@wlan0` and
  `systemd-networkd` enabled; the conf is mode 0600 and carries the exact bgscan line (the conf
  holds the PSK: read line by line, never printed); its `ctrl_interface`/`key_mgmt`/`ieee80211w`
  match the lib (`bkshading_sbc_wpa_conf_setting_lines` — a kept conf is never rewritten, so a later
  constant change such as the SAE ruling shows here as drift); netplan defines no wlan0 any more
  (read with the reader's `--names-only` mode, which prints file names only — `--check` never loads
  a passphrase); the heal
  (script, both libs, units, the restart drop-in) installed byte-identical to this checkout + its
  timer enabled; wpa_cli/ip/ping present; the gateway answers a ping — the FAIL names the BSSID,
  signal and wpa_state, and a missing tool or a no-verdict ping is named as such, never as a dead
  gateway.
- **`key_mgmt` = `WPA-PSK WPA-PSK-SHA256`, NO SAE (main ROZHODNUTÉ 5973115530).** SAE cannot
  authenticate from the hex PSK the conf carries; wpa_supplicant 2.10 prefers SAE whenever the
  driver supports it and fails with `SAE: No password available`. `newlevel.media` advertises
  `WPA2-PSK+SAE` on every BSSID (a WPA2/WPA3 transition network), so a listed SAE could keep the
  board off it. WPA2-PSK joins a transition AP fine. Do not re-add SAE without also storing the
  passphrase (`sae_password`), which the takeover deliberately never does.
- **The STUCK rung (live 3.10.2026):** after a run of forced reassociations the out-of-tree
  uwe5622 driver answered every connect with `Association request to the driver failed`, so
  wpa_state never reached COMPLETED and the reachability rungs (which wait while the supplicant is
  "working") never acted. A supplicant restart and a link down/up did NOT help; `modprobe -r
  sprdwl_ng && modprobe sprdwl_ng` did (COMPLETED in 6 s). The pure
  `bkshading_sbc_wifi_heal_stuck_decide` decides each pass (fresh-context review round, 3.10.2026):
  - **A supplicant that does not answer (`?`) is told apart by its unit.** The heal reads
    `systemctl is-active wpa_supplicant@wlan0` only then. `inactive`/`failed` = STOPPED: it is
    started on that pass, no stuck pass, no driver reload while wlan0 is there (with wlan0 gone
    the remembered module is loaded, or reloaded, first) (the supervisor's live
    `systemctl stop` first read as hung and cost a reload). Any other word, an unreadable one
    included, = running but silent = HUNG = a stuck pass.
  - **A stuck pass** = not COMPLETED and either a driver-refused association in the supplicant
    journal since the last pass, or a hung supplicant. Plain scanning out of range is never stuck.
  - **Each journal line counts once.** The read follows `journalctl --cursor-file=/run/
    bkshading-wifi-heal/journal-cursor`; `--since -25s` only when there is no cursor yet (the old
    `--since` on every 20 s pass counted each refusal twice). A COMPLETED pass drops the cursor, so a
    later drop never reads an hour of a working stretch. A failed read counts 0 and drops the
    cursor; journalctl exits 1 on a cursor it cannot seek (live on dev1), and a kept bad cursor
    would blind the count forever. Right after the reload's `systemctl stop` the cursor moves to
    the end (`-n 1`): the old supplicant refuses until the stop returns, and none of that counts
    against the reloaded driver.
  - **After 3 stuck passes** (~60 s) the heal stops the supplicant and runs the pure
    `bkshading_sbc_wifi_heal_driver_plan`, then starts the supplicant:
    - `reload` (`modprobe -r` + load) while the module is loaded: wlan0 is there, OR
      `/sys/module/<name>` is. A loaded module WITHOUT wlan0 (a load that never brought wlan0
      back) must be unloaded first: a second `modprobe` of a loaded module does nothing, so a
      load-only plan there would leave the board off the WiFi until a reboot (review round 2, red).
      The trade-off: a probe slower than the loading pass's wlan0 wait + its start (15 + 20 s) is
      unloaded again by the next pass; the live sprdwl_ng probe took 6 s;
    - `load` alone when the module is not loaded (wlan0 and `/sys/module/<name>` gone);
    - no reload for no-modprobe / a built-in driver / an unknown module.
  - **The module name is remembered in `/run/bkshading-wifi-heal/driver-module`** whenever
    `/sys/class/net/wlan0/device/driver/module` resolves (every pass, bash `cd` + `pwd -P`). Without
    it, a reload whose load failed (wlan0 and its link gone) would read "a built-in driver" on every
    later pass until a reboot. It is used only while wlan0 is gone (a wlan0 with no module link is
    a built-in driver, whatever was remembered). A stopped supplicant with wlan0 gone gets the
    same plan (load, or reload) before its start. Both names must pass
    `bkshading_sbc_wifi_heal_module_name_ok` (no leading `-`, which modprobe would read as an option).
  - **A TERM/INT/EXIT trap (`arm_restore_trap`) is armed from the reload's stop, and on every
    start pass from its driver step (none while wlan0 is there; a `modprobe -r` when the module is
    loaded without wlan0), until the supplicant start.** A killed start pass with no driver step
    only queues the start it was making, and says so (its message names a "driver reload or
    supplicant start" and mentions loading only when there is a load). A pass ended
    there (SIGTERM at TimeoutStartSec, Ctrl-C, a command failing under errexit) loads the module,
    waits for wlan0 and QUEUES the supplicant start with `systemctl start --no-block`. A blocking
    start would hang: when the heal itself is being stopped (`systemctl stop bkshading-wifi-heal`),
    systemd runs the heal's stop job before the supplicant's start job, so the start would wait for
    this very pass. The pass then exits 143 / 130 / the failing status. Further TERM/INT run a no-op
    handler meanwhile, so a second signal cannot cut the restore short; a handler (unlike SIG_IGN)
    is not inherited by the commands the trap runs.
  - **A COMPLETED pass resets the stuck count and drops the journal cursor before the
    reachability read**, so even a pass that cannot judge reachability (exit 1) ends the stuck
    stretch.
  - **Every step is bounded** by named lib constants: wpa_cli/journalctl/is-active 3 s,
    systemctl/modprobe 20 s, the wlan0 wait 15 s, the after-read 23 s. The longest pass, a reload,
    is 133 s under `TimeoutStartSec=150`; the trap's 55 s fits `TimeoutStopSec=90`. A test computes
    both from the constants and pins the unit comment's figures.
  - **Live module facts, handheld-1 (read by the supervisor, 3.10.2026):**
    - `readlink -f /sys/class/net/wlan0/device/driver/module` = `/sys/module/sprdwl_ng`;
    - the driver is `/sys/bus/platform/drivers/unisoc_wifi`;
    - `sprdwl_ng` has refcount 0 with the supplicant stopped, so `modprobe -r` succeeds;
    - `uwe5622_bsp_sdio` is the in-use bus module, NOT what the link resolves to: never reload it;
    - the live reload via the heal logged `reload the WiFi driver sprdwl_ng ... result=ok`.
  - **Live checks:**
    - stopped: `systemctl stop wpa_supplicant@wlan0` → the next pass logs
      `start wpa_supplicant@wlan0.service on wlan0 (it was inactive; no driver reload)`;
    - hung: `systemctl kill -s STOP wpa_supplicant@wlan0` (the unit stays active, wpa_cli times
      out) → 3 stuck passes, then the reload (systemd's stop sends SIGCONT after SIGTERM, so the
      frozen process ends).
- **Do not force a BSSID with `wpa_cli bssid 0 <mac>` to test roaming unless you clear it with
  `bssid 0 00:00:00:00:00:00`** (`bssid 0 any` returns FAIL and leaves the lock). A locked network
  keeps the board on that one AP, and the heal cannot undo a lock it did not set.
- **Testing the heal:** `tests/python/test_bkshading_wifi_heal_808.py` (reachability rungs, unit
  bounds, docs pins) and `test_bkshading_wifi_heal_stuck_808.py` (the stuck rung) run the REAL script with
  PATH = a stub dir only, so a missing stub never reaches the machine's real `wpa_cli`. The stubs,
  the heal harness and the provision harness (`_run_provision`) live in
  `tests/python/bkshading_sbc_fakes_808.py`, shared with `test_bkshading_sbc_provision_808.py`
  (relay, read-only root, deploy, CI) and `test_bkshading_sbc_wifi_takeover_808.py` (netplan
  migration, supplicant conf, WiFi `--check` rows). The three were one ~2900-line file before the
  issue-808 heal review split them:
  - python stubs for `wpa_cli`/`ip`/`ping`/`systemctl` answer from a JSON state that
    `reassociate`/`restart` update: a delayed roam, a ping exit code, a hanging `wpa_cli`;
  - `systemctl` models the supplicant unit: `stop` sets it inactive (no wpa_cli answer),
    `is-active` answers. Its `start` fails while the fake wlan0 is missing. That is a
    simplification: the real unit Requires= the wlan0 device, so a real start waits on the device
    job until the caller's `timeout` kills the client, and the job stays queued. `start
    --no-block` only queues, answering 0 at once;
  - the `journalctl` stub serves lines ONLY for the exact calls the heal must make (a `--since`
    read without a cursor, a cursor read, a `-n 1` cursor-to-end), and mixes ordinary supplicant
    lines into the output. Like the real journalctl (probed on systemd 255) it fails a cursor it
    cannot seek, and its `-n 1` with a cursor present shows the ONE entry after the cursor, so the
    heal's drop of the cursor before moving it to the end is pinned;
  - the `modprobe` stub keeps the module in a fake `/sys/module/<name>`
    (`BKSHADING_WIFI_HEAL_SYSFS_MODULE`). `-r` moves that dir and `<fake sysfs>/wlan0` aside. A
    load of an unloaded module brings the dir back at once and wlan0 `iface_delay_s` later, from a
    detached process, so the wait for wlan0 is exercised. A load of a loaded module does nothing,
    like the real one. `load_no_iface` makes a driver that loads but never creates wlan0;
    `modprobe_rc` / `modprobe_load_rc` fail it;
  - `BKSHADING_WIFI_HEAL_SYSFS_NET` points the script at that fake `/sys/class/net`, where
    `wlan0/device/driver/module` links to the fake module dir; `BKSHADING_WIFI_HEAL_IFACE_WAIT_S`
    shortens the wlan0 wait for a test that waits it out;
  - symlinks to `dirname`/`mkdir`/`mv`/`rm`/`sleep`/`timeout` complete the stub dir.

  The trap tests let the modprobe stub signal the heal's bash (SIGTERM, SIGINT) right after
  `modprobe -r`. The stub finds that bash among its ancestors by its command line, never a guessed
  parent, so a mutation that drops the `timeout` wrapper cannot signal the test runner. The EXIT
  arm is driven by a `systemctl stop` stub that turns the cursor path into a directory, so the
  heal's next `rm -f` fails under errexit inside the window.

  The `wpa_passphrase` stub runs the real binary where it exists (dev1) and emulates it
  exactly elsewhere (the CI runner has none); the PSK assertion uses `hashlib.pbkdf2_hmac`
  independently, so both paths are checked against the 802.11i definition. The provision harness
  points `BKSHADING_SBC_NETPLAN_OTHER_DIRS` at temp dirs, never the test machine's own netplan.
- The physical bring-up (flash the arm64 image, headless WiFi, then deploy + `--install` + reboot)
  is the owner's/supervisor's rig step. Transports: USB-PTP (gphoto2/libusb) / USB-Eth REST, and
  Bluetooth LE ONLY on the gimbal handheld (owner exception 14.12.2026, shading v0.2.20+, issue 1556:
  the gimbal holds the camera's USB-C); a gphoto2 camera is a USB device, not a network link, so the
  netplan `enx*` CDC-NCM trap (#1155) does not touch the handheld.

## A new rig WiFi password: `--wifi-add`, then `--wifi-drop-old` (issue 1595, owner 13.12.2026)

The rig WiFi gets a new password and keeps its SSID (ticket comment 7680257934). The board must hold
the new key before the AP switches, and lose the old one after.
- **`--wifi-add`** reads `SSID=` and `PASSWORD=` lines on STDIN (the tally-wifi.conf shape; never an
  argv, never a terminal: a tty on stdin is refused). The PSK comes from `derive_psk`, shared with the
  takeover (wpa_passphrase on stdin; a ready 64-hex key as is). It adds a SECOND block for the same SSID
  BELOW the old one (supervisor ROZHODNUTÉ, ticket comment 7681103882): the new PSK, `priority=` one LOWER
  than the old block's (`-1` under the takeover's default 0; the supplicant reads a negative priority as
  a plain int) and the tag `id_str="bkshading-rotate-new"`. Every old line stays byte for byte. The
  same network again (same SSID AND PSK) changes nothing, exit 0. Refused, nothing changed:
  - a conf that already holds two networks (finish the rotate first);
  - a single block that still carries the tag;
  - an SSID that is not 1-32 bytes (wpa_passphrase does not check it, and wpa_supplicant would refuse
    the whole file);
  - a built text that does not parse again.
- **`--wifi-drop-old`** finds the new block by its tag (exactly one tagged block, else refused). It drops
  the old block only when `wpa_cli status` reads `wpa_state=COMPLETED`, `id_str=bkshading-rotate-new` and
  `id=` the tagged block's network id. The supplicant numbers blocks in file order after the add's
  reconfigure, and the SSID reads the same on both. A printable SSID must match too.
  - The kept block loses its `priority=` and `id_str=` lines: the conf is the takeover's one-block shape
    again, ready for the next rotate.
  - The running supplicant gets `remove_network <old id>`; there is no reconfigure, so the live link
    stays up. Until its next reconfigure or boot it keeps the new block's `priority=-1` and tag in memory,
    so `wpa_cli status` still shows `id_str=bkshading-rotate-new`: harmless with one network, not a
    failed drop.
  - One block = nothing to drop, exit 0.
- **Old and new are told apart by the PSK** (the add's "already there", `bkshading_sbc_wpa_conf_identity`),
  the tag and the network id, never by the SSID.
- **The pure decisions are `scripts/lib/bkshading-sbc-wifi-rotate.sh`.** `bkshading_sbc_wpa_conf_blocks`
  refuses (one reason line, never a value) anything it does not understand:
  - a block key outside ssid / psk / key_mgmt / ieee80211w / bgscan / priority / id_str, or a key
    repeated in one block (`scan_ssid` too: the new block would not carry a hidden-SSID flag);
  - a quoted psk, a priority that is not a whole number or has a leading zero (a leading `-` is fine;
    wpa_supplicant reads `010` as octal 8, review round 2), an id_str that is not quoted text, an ssid
    neither quoted nor hex;
  - a stray or nested brace, an unclosed block, no block at all.

  The drop also refuses no tag, two tags and more than two blocks. Every refusal exits 1 with nothing
  changed.
- **The write is `rotate_write`, the `--install` window:** `remount,rw` only on a ro root, a temp file
  + rename at 0600. The root is then READ back as `ro`, and only after that does `wpa_cli` run (the
  ro-window doctrine). A root left writable = exit 1, the supplicant untouched; the board reads the new
  conf at its next boot. It runs inside an `||` list, where errexit is off, so each step checks its own
  result.
- **A wpa_cli reply other than `OK` puts the previous conf back** in a second window: exit 1, nothing
  changed. wpa_supplicant keeps its old set when it refuses a conf, so the file and the running
  supplicant agree again. Never reboot into a conf the supplicant refused: the WiFi is the board's only
  link.
- **Why below (wpa_supplicant 2.10 source, not yet seen live):** `bgscan simple` hands each scan to the
  normal network selection, which takes the highest priority group first. A COMPLETED link on another
  block than the picked one is left ("different network block").
  - **Before the AP switch** the old key works: the old block is picked and the new key is tried only
    while the old block is set aside. wpa_supplicant counts any disconnect during the 4-way handshake as
    WRONG_KEY, so a transient failure (a weak-signal roam) gives the new key one attempt after a 10 s
    set-aside: about the outage one block would have had anyway, never a periodic drop.
  - **After the switch** the old key fails (WRONG_KEY). The old block is set aside
    (`CTRL-EVENT-SSID-TEMP-DISABLED`, 10 s growing to 120 s, 300 s after 50 failures) and the board joins
    with the new key. Every bgscan scan after that set-aside runs out (30 s below -65 dBm, 300 s above)
    picks the old block again: a few seconds without WiFi each time, until `--wifi-drop-old` runs.
  - The new block ABOVE the old one (the first cut) put those drops BEFORE the switch, for days and
    through events. The Design-question was ticket comment 7680653083; the supervisor's ROZHODNUTÉ is
    7681103882.
- **The block shape is ONE function,** `bkshading_sbc_wpa_network_block`; the takeover's
  `bkshading_sbc_wpa_conf_text` writes through it with the same bytes. That changed
  `bkshading-sbc-runtime.sh`, which the heal installs. A board's `--check` reads the heal as differing
  until `--install` is re-run from this checkout. That re-run keeps the conf, also in the middle of a rotate.
- **Live runbook (supervisor, per board, the rig idle):**
  1. Copy the current `scripts/` dir and re-run `--install`.
  2. Pipe the values from dev1's secret store into `--wifi-add` on the ssh session's stdin
     (`airuleset.py secret exec`, one exec per file). Never type them, never put them on an argv.
  3. After the AP switch, as soon as the board is on the new key (`wpa_cli -i wlan0 status` shows
     `wpa_state=COMPLETED` and `id_str=bkshading-rotate-new`; it is reachable between the old key's
     retries): run `--wifi-drop-old`, then `--check`. A board that was off at the switch joins with the
     new key at its power-on and gets the same step then.
- **Tests:** `tests/python/test_bkshading_sbc_wifi_rotate_1595.py`. The fakes gained:
  - `FAKE_ROOT_OPTS_FILE`: findmnt reads it and the fake mount flips it; `FAKE_MOUNT_RO_STAYS_RW=1` is a
    zero-exit ro remount that leaves the root rw;
  - wpa_cli `status` with `id` / `ssid` / `id_str` from the state, and `reconfigure` / `remove_network`
    recording the root mode they ran under;
  - `_run_provision(stdin_text=..., stdin=...)`.

## The handheld registers itself; no SBC address is ever configured (owner ruling 28.10.2026)

PP event 28.10.: handheld-1 came back on WiFi with DHCP 10.77.8.78 while strih-pp's service dialled
the fact `4=sbc-relay@10.77.8.70:8771`, so cam4 shading was dead until a hand edit. Owner: "to sa malo
pripajat na shading bridge a nie bridge na shading pc".
- **Relay:** `--register-url` / `BKSHADING_REGISTER_URL` (+ `--relay-id`, default the hostname)
  POSTs `{id, port}` every 10 s (`shading:bkshading/relay/src/register.rs`, plain HTTP over a tokio
  `TcpStream`, no client crate, so the arm64 build stays dependency-light). A failure is logged once
  per change and retried; it never stops the relay API. Cambox relays run without the flag.
- **Service:** `POST /api/relays/register` keeps the PEER address of the request + the announced
  port (`shading:bkshading/service/src/registry.rs`); a camera with `address = "register:<id>"` is reached
  through it while it is fresh (35 s), else it reads unreachable, never a guessed address. A bad id
  or port 0 answers 400. `main.rs` serves with `into_make_service_with_connect_info::<SocketAddr>()`.
- **Provisioning:** the SBC writes `/etc/bkshading/relay.env` with
  `BKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register` (`bkshading_sbc_relay_env_text`;
  `strih.lan` names the venue strih at every venue); `--check` grades those lines byte for byte.
  `STRIH_BKSHADING_RELAYS` takes `N=sbc-relay@register:<id>` (sbc-relay only); both venues name
  the one travelling handheld `register:handheld-1`.
- **relay.env has TWO writers since shading v0.2.24 (issue 1556, shading issue 45).** The panel's
  USB-C/Bluetooth switch makes the relay write `BKSHADING_TRANSPORT=rest|ble` + `BKSHADING_BLE_ADDRESS=<MAC>`
  into that file itself (first line of a key replaced in place, duplicates dropped, a missing key
  appended, temp + rename), then exit 75 for `Restart=on-failure` (pinned by
  `test_unit_restarts_the_relay_after_its_transport_switch_exit_75_issue_1556`). A switch back to
  USB-C rewrites only the transport line: `rest` + the old address is valid.
  `scripts/lib/bkshading-sbc-bluetooth.sh` splits the file by key (the text before the first `=`,
  trimmed, as the relay reads it): camera-box's lines are graded byte for byte; the relay's are
  validated strictly (`rest|ble`, the address upper-case `AA:BB:CC:DD:EE:FF` as the relay writes it, no
  key twice, `ble` only with an address: the relay refuses to start without one). `--check` names them
  in its OK row (`none (USB-C, the default)` without them) and FAILs a malformed/duplicate/unknown line,
  named. `--install` rewrites camera-box's lines and KEEPS a valid set of the relay's (a blind rewrite put
  the Orange back on USB-C and dropped its paired camera); an invalid set is dropped whole with a
  WARNING per line, any other unknown line with a NOTE. Tests: `test_bkshading_sbc_relay_env_1556.py`
  (a line-for-line model of the relay's `env_with_transport` drives the real script).
- **A board's own relay id is the third kind of relay.env line (shading#45, v0.2.34).** cam4-shading's
  hostname is `handheld-1` and its relay.env carries `BKSHADING_RELAY_ID=cam4-shading` (strih-pp names
  it `register:cam4-shading`); an `--install` that dropped it (a NOTE) made the block unreachable.
  `--install` keeps a valid `BKSHADING_RELAY_ID=<id>` line (exactly that shape: 1-64 chars of
  `[A-Za-z0-9._-]`, the relay's and the service's `valid_relay_id`), written after camera-box's lines and
  before the transport lines; an invalid one is dropped with a WARNING (the relay then registers under
  the hostname), two lines are refused like a transport key (both dropped, WARNING). The id and the
  transport set are judged apart: a bad one never drops the other. `--check`'s OK row names the id
  (`as cam4-shading (BKSHADING_RELAY_ID)`, or `as the hostname (no BKSHADING_RELAY_ID line)`) and FAILs
  a bad or repeated id, named. Tests: `test_bkshading_sbc_relay_id_45.py`.
- **The board's power machine is the fourth kind (shading#45 line d, v0.2.35).** The relay names its
  machine in `GET /api/status` from `/etc/mediabox/machine.json`, else from relay.env's
  `BKSHADING_MACHINE_NAME=<name>` + `BKSHADING_MACHINE_ADDRESSES=<IPv4,...>` (cam3-shading carries
  `cam3-shading` / `10.77.9.197`, live 18.12.2026). v0.2.34's `--install` dropped both as unknown lines
  (a NOTE). Now it keeps a valid set, written name then addresses, after the id and before the transport
  lines. Valid = the relay's own rule (`power.rs::machine_from_env` + `proto::rig::rig_address`): the
  name non-empty after a trim; addresses split on `,`, trimmed, empties skipped, each a dotted-quad IPv4
  as Rust parses it (no leading zero) and not loopback / link-local / 0.0.0.0; addresses without a
  name refused (the relay ignores them); no quote or backslash (systemd's EnvironmentFile would rewrite
  the value); one line per key. An invalid set is dropped whole with a WARNING per line; the id and the
  transport set stay. `--check`'s OK row names it (`the power machine: cam3-shading (10.77.9.197)` /
  `none (no BKSHADING_MACHINE_NAME line)`) and FAILs a bad set. Tests: `test_bkshading_sbc_machine_45.py`.
- **The board's focus peer is the fifth kind (shading#94, v0.2.49).** `BKSHADING_FOCUS_PEER=<IPv4>` = the
  cambox autofocus runs on, the one address besides the board that may use the relay's focus routes.
  `--install` keeps a valid one, after the machine and before the transport lines; an invalid, empty or
  repeated one is dropped with a WARNING (focus then only for the board itself), and `--check` FAILs it.
  Tests: `test_bkshading_sbc_focus_peer_94.py`.
- **Bluetooth on the board (issue 1556; settled with shading 14.12.2026).** The relay needs
  `bluetoothd` on the system D-Bus (its libdbus is vendored). `--install` installs `bluez` when
  `dpkg-query -W -f='${db:Status-Status}' bluez` is not `installed` (checked again after apt) and
  ENABLES `bluetooth.service` (never started, never restarted: a bond held only in memory would be
  gone). The BOND: the relay pairs inside its OWN rw window and BlueZ writes the long term key to
  `/var/lib/bluetooth/<adapter>/<camera>/info` on the root, which the read-only root then keeps (shading
  rule "Bond on a read-only root": BlueZ writes the key only at pairing time; later runtime writes fail
  harmlessly). So `/var/lib/bluetooth` is NEVER a tmpfs or an overlay and nothing snapshots or
  restores it. **Debian's unit has `ProtectSystem=strict` + `StateDirectory=bluetooth`:** systemd gives
  bluetoothd a private mount namespace and bind-mounts `/var/lib/bluetooth` into it at START, with the
  root's ro flag of that moment. Every boot starts it on the read-only root, so the relay's
  `remount,rw /` window never reaches that mount and the pairing ends `BondNotStored`
  (`store_services() ... Failed to create file`; live cam3-shading 15.12.2026, shading#45 comment
  7737833415, and cam4-shading 16.12.2026, comment 7782150870). The first drop-in, `ProtectSystem=full`,
  KEPT the namespace and with it the read-only StateDirectory mount (inside it `findmnt
  /var/lib/bluetooth` = `ro,nosuid`); a bluetoothd restart inside a rw window fixed it live, but only
  until the next boot. So since v0.2.34 (design 7782210354, approach 1) `--install` writes
  `/etc/systemd/system/bluetooth.service.d/bkshading-bond-storage.conf` = `[Service]`
  `ProtectSystem=no` `ProtectHome=no` `PrivateTmp=no` `ProtectKernelTunables=no`
  `ProtectControlGroups=no`: every key of bluez's own unit (upstream 5.82 = the Debian trixie package)
  that gives it a mount namespace, each one alone keeps it (the first cut of v0.2.34 reset only the
  first three, review finding). No namespace, StateDirectory is the plain host path, the rw window
  reaches it; a later bluez that adds another such key shows in the `--check` probe below. The sandbox is given up on a single-purpose board whose root is
  read-only anyway. Rejected: `ReadWritePaths=/var/lib/bluetooth` (the bind mount inherits the ro
  state at start the same way) and a bluetoothd restart in every pairing window (a system daemon
  restart from the relay). Written only when it differs, loaded by the install's daemon-reload,
  ACTIVE FROM THE NEXT BOOT: nothing restarts bluetoothd. A write probe from the HOST passes either
  way; only bluetoothd's own namespace tells. `--check` row (8) grades the package, the unit enabled,
  that drop-in byte for byte, the LIVE namespace (`systemctl show -p MainPID --value
  bluetooth.service`, then `readlink /proc/<pid>/ns/mnt` = `readlink /proc/1/ns/mnt`; a different one
  = FAIL "runs in its own mount namespace ... reboot after --install", MainPID 0 = FAIL "not running",
  an unreadable link = FAIL "run --check as root") and `findmnt -n -o FSTYPE --target
  /var/lib/bluetooth` (the mount HOLDING it: a tmpfs on `/var/lib` would show here, a mountpoint-only
  read would miss it): tmpfs / ramfs / overlay / nothing read = FAIL. Seams: `BKSHADING_SBC_DPKG_QUERY`,
  `BKSHADING_SBC_PROC` (the fakes' `fake-proc` tree of `ns/mnt` links, `_run_provision(bt_mainpid=,
  bt_mnt_ns=)`; their systemctl answers the MainPID); the fakes' dpkg-query answers from a marker their
  apt-get creates, findmnt `--target` answers `FAKE_BT_FSTYPE`. Tests: `test_bkshading_sbc_bluetooth_1556.py`. Live checks left to the rig step: an
  adapter (`hci0`) present, and a pairing from the panel surviving a reboot (`[LongTermKey]` in `info`).
- **The USB rescue console (shading#45; written by camera-box as its issue 1556, moved here).** A lost WiFi password needs only a
  cable from the board's OTG port to a PC: `/dev/ttyACM0` there (`picocom -b 115200 /dev/ttyACM0`, Enter)
  asks for the board's normal login. `scripts/lib/bkshading-sbc-usb-console.sh`: `--install` writes
  `/etc/modules-load.d/bkshading-usb-console.conf` = `g_cdc` and enables `serial-getty@ttyGS0.service`
  (enable-only, inside the rw root window); `--check` row (9) grades the file, the getty and the UDC.
  - **No autologin, on purpose** (camera-box's provisioning choice for the fleet, kept): a
    passwordless root on a USB port is the owner's decision. cam3-shading has a HAND-MADE one
    (15.12.2026, shading#45 comment 7731344162:
    `/etc/systemd/system/serial-getty@ttyGS0.service.d/autologin.conf` =
    `ExecStart=-/sbin/agetty --autologin root --keep-baud 115200,57600,38400,9600 %I $TERM`); it stays. One already on the box (the instance's or the `serial-getty@` template's unit or drop-in) is
    left alone: `--install` says so, `--check` names it as a WARNING, never a FAIL.
  - **Only a board with a USB device controller** (`/sys/class/udc` non-empty), else a SKIP line. The module
    file present with no controller FAILs.
  - **No conflict with the camera's port (read in sources, not on hardware):** mainline
    `sun50i-h618-orangepi-zero2w.dts` fixes `&usbotg` (the power USB-C) to `dr_mode = "peripheral"` and
    hosts the camera on `&ehci1`/`&ohci1`. The gadget's CDC-ECM `usb0` is never the camera link
    (`Driver=cdc_ncm` + vendor `1edb`). On a board whose camera sits on the OTG port itself (Pi Zero 2 W)
    this was not checked.
  - ONE legacy gadget owns a UDC: another `g_*` module loaded first (`g_ether`, `g_serial`) keeps `g_cdc` out.
  - Fixing the WiFi over the console: the root is read-only, so use `--wifi-add` (its own rw window),
    never a bare edit. Seams: `BKSHADING_SBC_MODULES_LOAD_DIR`, `BKSHADING_SBC_UDC_SYSFS`. Tests:
    `test_bkshading_sbc_usb_console_1556.py`. Left to the rig step: a cabled PC showing the login.
- **Reaching the PP handheld from dev1:** dev1's own 10.77.8.0/23 route is the SNV LAN, so go through
  strih-pp: `ssh -o ProxyCommand='sshpass -p <pw> ssh -W %h:%p newlevel@strih-pp.remote.lan' root@<ip>`.
- **The SBC journal is RAM-only** (`Storage=volatile`), so since issue 808's off-box section below it
  is SHIPPED to the venue strih; before that a pre-reboot outage left no trace (the 28.10. case).
- **The panel shows the registration** (`CameraView.registration`, `RegistrationView`: relay id, the
  announced address, `ageS` since the last announcement, `announcingS` = the unbroken streak, `fresh`).
  The streak restarts after a gap longer than the 35 s TTL, so "beží 3 min" after an outage means
  the relay (or its WiFi) came back 3 min ago. A stale entry stays on the block in red ("sa neohlásil
  N min (naposledy <ip>)"): a dead handheld is visible, not just "relay offline". The immediate
  per-camera push after a write carries the previous registration over. The relay-side uptime was
  deliberately NOT added to `RelayState` (26 struct-literal sites); the streak is the same signal.
- Tests: `relay/tests/it/register_808.rs`, `service/tests/it/relay_register_808.rs` (the real announcer
  against the real router + aggregator over sockets), `tests/it/service.rs` registry cases, the panel
  Playwright test "a handheld that registers itself..." (`e2e-register-config.toml`, port 8783).

## Swap: a zram device sized to the RAM (shading#45, airuleset rule `linux-box-swap.md`)

Every Linux box has active swap. Before the move the SBC install made none (Armbian's own
`armbian-zram-config` was the only possible source, never checked).
- **zram, not a swapfile:** the root is read-only and the only disk is the microSD; a swapfile would need
  a writable partition and would wear the card.
- `scripts/lib/bkshading-sbc-swap.sh`: `--install` writes `/usr/local/sbin/bkshading-zram-swap.sh`
  (generated; the size rule embedded by `declare -f`) and `bkshading-zram-swap.service` (oneshot,
  `RemainAfterExit`, `WantedBy=multi-user.target`, never `Before=swap.target`: that is an ordering cycle
  with a default-dependency service) and ENABLES it (enable-only: the swap comes up at the next boot).
- At each boot the script reads `MemTotal`, sizes the device to the RAM clamped 2048-8192 MiB
  (`bkshading_sbc_swap_size_mib`), takes a FREE device (`zramctl --find`, so an image's own zram swap
  keeps its device), `mkswap`, `swapon --priority 100`, and keeps the device in `/run/bkshading-zram-swap.dev`
  for `stop`. An unreadable MemTotal exits 1 (the unit fails loudly).
- **`--check` row (10)** grades the script + unit byte for byte, the unit enabled, and FAILs when
  `swapon --show --noheadings` is empty (any active swap counts). Seams: `BKSHADING_SBC_SWAPON`, and in
  the script `BKSHADING_ZRAM_MEMINFO` / `BKSHADING_ZRAM_STATE`. Tests: `test_bkshading_sbc_swap_45.py`
  (the generated script runs against fake modprobe/zramctl/mkswap/swapon). Left to the rig step: after
  the reboot `swapon --show` lists the zram device and `--check` row (10) is OK.

## The board journal goes to its venue strih; the boot clock file moves forward (issue 808, 10.11.2026)

The board's journal lives in RAM and its `/etc/fake-hwclock.data` stayed at 3.10 (the last rw boot:
`fake-hwclock-save` is masked on the ro root, so every boot started at 3.10 until timesyncd synced,
~44 s after the WiFi). Design: issue 808 comment 6755943555.
- **The sink is `strih.lan`, never a literal IP and never dev1** (shading#45, at the move). It is the host
  of the relay's own register URL (`bkshading_sbc_log_sink` = the host of `bkshading_sbc_register_url`),
  so the board logs to the strih of the venue it is AT, where its relay registers; a travelling board
  needs no re-provision (camera-box's cambox rule, its issue 1569). In camera-box the candidates came
  from its strih fact files (`remote_log_board_sink_ips`: every strih whose `STRIH_BKSHADING_RELAYS`
  names `sbc-relay@register:<board>`, an unlisted board refused); shading carries no copy of those fleet
  facts, so that lookup and its refusal are gone.
- **The wrapper.** `/usr/local/sbin/bkshading-journal-upload.sh` (`bkshading_sbc_upload_wrapper_text
  SINK...`) probes each sink's journal-remote port (19532, 3 s TCP connect; a name is resolved by bash's
  `/dev/tcp`) and execs `systemd-journal-upload --save-state=/run/... --url=http://<sink>:19532` on the
  first that answers; none = exit 1, and the drop-in's `Restart=always` (5 s) tries again. The drop-in
  `systemd-journal-upload.service.d/10-bkshading-board-upload.conf` (`bkshading_sbc_upload_dropin_text`)
  is camera-box's cambox drop-in with ExecStart = the wrapper. The exec keeps the PID, so the unit's
  watchdog sees the uploader. `SBC_LOG_UPLOAD_BIN` replaces the uploader path in the wrapper only (a
  test seam). Not verified in the real unit's sandbox by a test (the Debian trixie unit: DynamicUser,
  MemoryDenyWriteExecute, WatchdogSec=3min): the live runbook below is the proof.
- **Journal-upload only, no netconsole.** Kernel lines ride the journal (journald reads /dev/kmsg);
  the WiFi driver is out-of-tree (`sprdwl_ng`, netpoll unknown); the board's failure class is a power
  or WiFi loss, not a root medium dropping off the bus. A WiFi drop is backfilled: the uploader resumes
  from its /run cursor and sends the RAM backlog once a sink answers. A power cut loses only what was
  not yet uploaded.
- **No receiver change.** The strih's systemd-journal-remote runs `SplitMode=host`, so the board
  lands in its own `/var/log/journal/remote/remote-<board>*.journal`. The netconsole receiver
  (`camN-kernel.log`) is untouched; the board sends no UDP.
- **`--install`**: next to gphoto2 it
  apt-installs `systemd-journal-remote` when the uploader binary is missing; later it writes the
  wrapper (0755) + drop-in
  (temp + rename, only on a difference), enables `systemd-journal-upload.service` after the
  daemon-reload, never starts it.
- **The clock file** (`bkshading_sbc_clock_file_refresh`, in the rw window before the ro fstab): the
  current UTC time goes into `/etc/fake-hwclock.data` only when the file exists, `timedatectl show -p
  NTPSynchronized --value` is `yes`, the time is `YYYY-MM-DD HH:MM:SS` and later than the file (byte
  compare under `LC_ALL=C`). Never an unsynchronized or older time; never a hard fail. Recorded limit:
  the seconds before timesyncd syncs remain (no RTC, ro root); those journal entries carry the
  provisioning date but keep their boot id and monotonic time. The file is refreshed ONLY by
  `--install`, so between installs every boot starts at that install's date (less stale than 3.10,
  same limit); `--check` prints the file's date as an informational OK line, never a FAIL.
- **`--check` row (7)** (`bkshading_sbc_remote_log_check`, every SBC): the uploader binary is there,
  the wrapper and the drop-in are byte-identical to this checkout's generators, the unit is enabled. Active is NOT graded (it
  depends on the strih answering), the cambox `(ak)` bar.
- The lib is `scripts/lib/bkshading-sbc-remote-log.sh`; `bkshading-provision-sbc.sh` gains one call
  per step. Tests: `tests/python/test_bkshading_sbc_remote_log_808.py` (the sink and its grammar, the
  wrapper run against a real loopback listener, `--install`/`--check` through `_run_provision`, the
  clock rules). The fakes default to an uploader binary present (`ju_present=False` = the apt branch),
  a fake `timedatectl` (`FAKE_NTP_SYNC`) and `apt-get`.

### Live runbook (supervisor, a board after this change)

The boards: `cam1-shading` (ex handheld-2, PP fact; not yet installed), `cam3-shading` (SNV, was
`cam2-shading` until issue 1556 moved it to cam3; 10.77.9.189 on 2.11.), `cam4-shading` (ex handheld-1, the travelling one; PP 10.77.8.78 on 28.10.,
reached from dev1 only through strih-pp, see above). For each, with the rig idle:
1. The venue strih receiver is up: on the strih `ss -ltnp | grep ':19532 '` names systemd
   (setup-strih step 16k; verify-strih item 46).
2. Copy the CURRENT `scripts/` dir of THIS repo to the board, run
   `scripts/bkshading-provision-sbc.sh --install` as root (it remounts the ro root rw and back). Read
   the `the board journal ships to the venue strih: strih.lan:19532` and the `boot clock file`
   lines (on a synced board: `moved from '2026-10-03 ...' to '<now>'`).
3. Start it once without a reboot: `systemctl start systemd-journal-upload`, then
   `journalctl -u systemd-journal-upload -n 5` shows `bkshading-journal-upload: uploading to <strih ip>:19532`.
   (A reboot does the same; the unit is enabled.)
4. On the venue strih: `ls -l /var/log/journal/remote/ | grep <board>` shows a `remote-<board>*.journal`
   within a minute; `journalctl --file '/var/log/journal/remote/remote-<board>*.journal' -n 20` reads the
   board's lines (the relay's register lines, the WiFi heal).
5. `scripts/bkshading-provision-sbc.sh --check` on the board: row (7) OK, exit 0.
6. After the next reboot `cat /etc/fake-hwclock.data` = the install time, and `journalctl -b` on the
   strih file starts at that date instead of 3.10.

### Supervisor bench checklist (run when the prototype board arrives — the HARDWARE half, UNVERIFIED in code lanes)
The code lane ships the provisioning + `--check`; these live-hardware steps are the supervisor's:
1. ~~PD / power-role listener on the camera's USB-C port~~ — **DROPPED (owner ruling 17.9.2026):
   the box's power supply is the owner's business; nothing about power is measured, designed or
   asked.** The board arrives powered by whatever the owner arranged (5 V on its power port).
2. **`gphoto2 --auto-detect` on the real board** — the camera enumerates on the SBC's USB host port
   and PTP control works (the relay's transport).
3. **WiFi join** — the board is on the rig WiFi SSID; on a **2.4 GHz-only** board bring up a 2.4 GHz
   SSID on site first. Then `scripts/bkshading-provision-sbc.sh --check` reports the link `up`.
4. **Per-board port/power probe** — **Orange Pi Zero 2W:** which USB-C is host vs power is
   **revision-dependent — probe both**; its WiFi driver is **out-of-tree (`uwe5622`)**, so verify
   `wl*` comes up on the vendor/Armbian image **before** `--install`. **Radxa ZERO 3W:** USB3-C =
   host, OTG-C = 5 V-in. **Pi Zero 2 W:** micro-USB OTG = host, separate micro-USB = 5 V-in.
5. **End-to-end** — deploy the aarch64 relay, `--install`, reboot, add the `handheld-N` record, and
   confirm the strih `bkshading` service sees the handheld live (params-only block).
6. **Read-only root (the final bench step, owner ruling 5948648089)** — copy the current `scripts/`
   dir (the new `lib/ro-root.sh` comes with it), rerun `--install` and reboot the board. Then:
   - `findmnt -no OPTIONS /` starts with `ro`;
   - `systemctl --failed` is empty;
   - `--check` is all OK (the root row included);
   - the relay reads the camera and a kelvin write round-trips;
   - a relay redeploy logs `root on <host>: ro -> remount rw for the swap, back to ro after`.
   A unit that writes `/var/lib` at start fails on a ro root (`provisioning-scripts.md`, the
   `StateDirectory=` section): fix it in the SBC provisioning, never by leaving the root rw.
   The microSD card is an ordinary brand A1 card, never an endurance card (ruling 5948648089:
   ~3 h of use a week, so wear is no argument).
   The tmpfs sizes are caps, not reservations, but the 512M `/var/cache` cap equals all the RAM of
   a 512 MB board (Pi Zero 2 W): an `apt-get` on such a board can run it out of memory. Run apt on
   the 2 GB Orange Pi without worry; on a 512 MB board, keep apt runs small (one package).
7. **WiFi roam + heal (design 5972548198)** — copy the current `scripts/` dir, rerun `--install`
   (it migrates the netplan WiFi, moves `30-wifis-dhcp.yaml` to `.bak`) and reboot. Then:
   - `ls /run/netplan/` has no `wpa-wlan0.conf`; `systemctl is-active wpa_supplicant@wlan0`;
     `systemctl cat wpa_supplicant@wlan0` shows the `bkshading-restart.conf` drop-in;
     `systemctl list-timers bkshading-wifi-heal.timer` shows a 20 s cadence;
   - `wpa_cli -i wlan0 status` = COMPLETED on the strong AP; `--check` is all OK (the gateway row
     names the BSSID + signal); `systemctl --failed` is empty;
   - **forced bad AP:** `wpa_cli -i wlan0 bssid 0 <far-bssid>` + `wpa_cli -i wlan0 reassociate` →
     the board sits on the far AP (about -73 dBm). Then clear the lock with
     `wpa_cli -i wlan0 bssid 0 00:00:00:00:00:00` (`bssid 0 any` FAILs and keeps it): within about
     30-60 s bgscan (30 s scans below -65 dBm) roams back to the strong AP —
     `journalctl -u wpa_supplicant@wlan0` shows the new `CTRL-EVENT-CONNECTED`, `wpa_cli status`
     the strong BSSID;
   - **the heal acts on an unreachable gateway:** drop only the pings to the gateway, leaving the
     association COMPLETED — `nft add table inet healtest; nft add chain inet healtest out '{ type
     filter hook output priority 0; }'; nft add rule inet healtest out ip daddr <gw> icmp type
     echo-request drop`. `journalctl -u bkshading-wifi-heal -f`: a miss line, about 60 s later the
     `wpa_cli reassociate` line with BSSID/signal before and after, about 60 s after that the
     `systemctl restart wpa_supplicant@wlan0` line. `nft delete table inet healtest` → the next
     pass logs `answers again` (or nothing after a restart reset the count) and `--check` is OK.
