---
paths:
  - "bkshading/relay/**"
  - "scripts/bkshading-provision-sbc.sh"
  - "scripts/bkshading-wifi-heal.sh"
  - "scripts/bkshading_sbc_netplan_wifi.py"
  - "scripts/lib/bkshading-sbc-*.sh"
  - "scripts/lib/bkshading-relay-runtime.sh"
  - "scripts/lib/bkshading-camera-link.sh"
  - "scripts/lib/ro-root.sh"
  - "systemd/bkshading-relay.service"
  - "systemd/bkshading-wifi-heal.*"
  - "tests/python/bkshading_sbc_fakes_808.py"
  - "tests/python/test_bkshading_sbc_*.py"
  - "tests/python/test_bkshading_wifi_heal*.py"
---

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

The full text of this rule is in `.claude/rules-reference/bkshading-sbc.md`, which is not loaded automatically: before you change this area, grep that file for the topic, or take the line number from the index, and read that section there.

## Index of the full text (line number: section)

- 23: bkshading handheld SBC — provisioning, the read-only root, the arm64 relay deploy (issue 808)
  - 27: SBC / handheld provisioning (the last milestone; Design v3, owner 14.9.2026)
    - 41: Do NOT hard-code one board's port topology.
    - 46: The SBC REUSES `systemd/bkshading-relay.service` UNCHANGED
    - 51: A `systemd/bkshading-relay.service` UNIT-FILE change never rides any binary deploy
    - 59: The SBC root goes READ-ONLY, the same as the camboxes (ROZHODNUTÉ 5948648089, design 5971558113).
    - 91: ONE read-only canon for the provisioning scripts: `scripts/lib/ro-root.sh`.
    - 101: The camera's USB-C link file (issue 1452).
    - 107: The SBC is never part of `deploy-fleet.sh`
    - 109: Deploy uses `bkshading-deploy-relay.sh --arch arm64`.
    - 117: CROSS-BUILD GOTCHA — only the RELAY cross-builds to aarch64 trivially; the SERVICE does NOT.
    - 129: `--check` verifies the deployed relay binary is actually AArch64
    - 133: `--check` also verifies the WiFi link is up
    - 145: The WiFi belongs to `wpa_supplicant@wlan0`, roams by `bgscan` and heals a dead AP (design 5972548198, live on handheld-1 3.10.2026).
    - 192: **The heal** (`bkshading-wifi-heal.timer`, 20 s; `AccuracySec=1s` — the default 1 min would stretch the cadence): pings the DHCP default…
    - 222: `--check` rows (wl* boards only, skipped on a wired box):
    - 233: `key_mgmt` = `WPA-PSK WPA-PSK-SHA256`, NO SAE (main ROZHODNUTÉ 5973115530).
    - 239: The STUCK rung (live 3.10.2026):
    - 309: Do not force a BSSID with `wpa_cli bssid 0 <mac>` to test roaming unless you clear it with `bssid 0 00:00:00:00:00:00`
    - 312: **Testing the heal:** `tests/python/test_bkshading_wifi_heal_808.py` (reachability rungs, unit bounds, docs pins) and…
    - 353: The physical bring-up (flash the arm64 image, headless WiFi, then deploy + `--install` + reboot) is the owner's/supervisor's rig step.
  - 359: A new rig WiFi password: `--wifi-add`, then `--wifi-drop-old` (issue 1595, owner 13.12.2026)
    - 363: **`--wifi-add`** reads `SSID=` and `PASSWORD=` lines on STDIN (the tally-wifi.conf shape; never an argv, never a terminal: a tty on stdin…
    - 375: **`--wifi-drop-old`** finds the new block by its tag (exactly one tagged block, else refused).
    - 386: Old and new are told apart by the PSK
    - 388: The pure decisions are `scripts/lib/bkshading-sbc-wifi-rotate.sh`.
    - 399: The write is `rotate_write`, the `--install` window:
    - 404: A wpa_cli reply other than `OK` puts the previous conf back
    - 408: Why below (wpa_supplicant 2.10 source, not yet seen live):
    - 422: The block shape is ONE function,
    - 426: Live runbook (supervisor, per board, the rig idle):
    - 434: **Tests:** `tests/python/test_bkshading_sbc_wifi_rotate_1595.py`.
  - 441: The handheld registers itself; no SBC address is ever configured (owner ruling 28.10.2026)
    - 446: **Relay:** `--register-url` / `BKSHADING_REGISTER_URL` (+ `--relay-id`, default the hostname) POSTs `{id, port}` every 10 s…
    - 450: **Service:** `POST /api/relays/register` keeps the PEER address of the request + the announced port…
    - 454: **Provisioning:** the SBC writes `/etc/bkshading/relay.env` with `BKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register`…
    - 459: relay.env has TWO writers since shading v0.2.24 (issue 1556, shading issue 45).
    - 474: A board's own relay id is the third kind of relay.env line (shading#45, v0.2.34).
    - 484: The board's power machine is the fourth kind (shading#45 line d, v0.2.35).
    - 496: The board's focus peer is the fifth kind (shading#94, v0.2.49).
    - 501: Bluetooth on the board (issue 1556; settled with shading 14.12.2026).
    - 539: The USB rescue console (shading#45; written by camera-box as its issue 1556, moved here).
    - 561: Reaching the PP handheld from dev1:
    - 563: The SBC journal is RAM-only
    - 565: The panel shows the registration
    - 572: Tests: `relay/tests/it/register_808.rs`, `service/tests/it/relay_register_808.rs` (the real announcer against the real router + aggregator over…
  - 576: Swap: a zram device sized to the RAM (shading#45, airuleset rule `linux-box-swap.md`)
  - 596: The board journal goes to its venue strih; the boot clock file moves forward (issue 808, 10.11.2026)
    - 601: The sink is `strih.lan`, never a literal IP and never dev1
    - 608: **The wrapper.** `/usr/local/sbin/bkshading-journal-upload.sh` (`bkshading_sbc_upload_wrapper_text SINK...`) probes each sink's…
    - 617: Journal-upload only, no netconsole.
    - 622: **No receiver change.** The strih's systemd-journal-remote runs `SplitMode=host`, so the board lands in its own…
    - 625: **`--install`**: next to gphoto2 it apt-installs `systemd-journal-remote` when the uploader binary is missing; later it writes the wrapper…
    - 630: **The clock file** (`bkshading_sbc_clock_file_refresh`, in the rw window before the ro fstab): the current UTC time goes into…
    - 638: **`--check` row (7)** (`bkshading_sbc_remote_log_check`, every SBC): the uploader binary is there, the wrapper and the drop-in are…
    - 641: The lib is `scripts/lib/bkshading-sbc-remote-log.sh`; `bkshading-provision-sbc.sh` gains one call per step.
    - 647: Live runbook (supervisor, a board after this change)
    - 668: Supervisor bench checklist (run when the prototype board arrives — the HARDWARE half, UNVERIFIED in code lanes)
      - 670: ~~PD / power-role listener on the camera's USB-C port~~ — **DROPPED (owner ruling 17.9.2026): the box's power supply is the owner's…
      - 673: `gphoto2 --auto-detect` on the real board
      - 675: **WiFi join** — the board is on the rig WiFi SSID; on a **2.4 GHz-only** board bring up a 2.4 GHz SSID on site first.
      - 677: Per-board port/power probe
      - 681: **End-to-end** — deploy the aarch64 relay, `--install`, reboot, add the `handheld-N` record, and confirm the strih `bkshading` service sees…
      - 683: Read-only root (the final bench step, owner ruling 5948648089)
      - 697: WiFi roam + heal (design 5972548198)

<!-- rules-split 713b40ed 42da86f1 7c25885e 9ce6bc9e 561ce70b 06fa467c 6e902811 ae1c5115 9718b16f edc3b814 ab0f3b77 2ec8fe6f 87245233 75814247 20fc34d7 adbe014e 4c12cc56 7ac43c57 ee6ae16d e344669f 39eb5861 2a6f3c6e 1078cc92 f99c878e 2fe77d83 360c85af f5da1e32 183d7c28 b6350d7d 95571467 09299187 89295c22 -->

## Newest sections, in full

# bkshading handheld SBC — provisioning, the read-only root, the arm64 relay deploy (issue 808)

## Swap: a zram device sized to the RAM (shading#45, airuleset rule `linux-box-swap.md`)

[… the earlier parts of this section are in the reference file]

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
