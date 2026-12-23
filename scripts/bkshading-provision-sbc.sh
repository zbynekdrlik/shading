#!/usr/bin/env bash
# scripts/bkshading-provision-sbc.sh — provision + verify the bkshading RELAY on a mini SBC/handheld.
# Extended header below `set -euo pipefail` (kept early for pre-write-script-check.sh).
set -euo pipefail
# MOVED from camera-box (shading#45, 15.12.2026). setup-device.sh, bkshading-{provision,deploy}-relay.sh and
# provisioning-scripts.md below are camera-box's; an issue number without `shading#` is camera-box's.
# ---------------------------------------------------------------------------------------------
# WHY: the LAST bkshading milestone (issue 808) — the handheld branch of the owner architecture
# (comment 5356048130 path 2, "cieľový stav"; Design v3 comment 5664682477, 14.9.2026): a camera
# plugs USB into a separately powered zero-class arm64 SBC with WiFi (the board is device-agnostic —
# a Raspberry Pi Zero 2 W, a Radxa ZERO 3W, or an Orange Pi Zero 2W — powered from the camera cage's
# V-mount 5 V USB splitter) which runs the SAME `bkshading-relay` component the camboxes run — a
# "mini-cambox without video". The strih aggregation service already understands this transport
# (`Transport::SbcRelay`, the `handheld-1` record in bkshading.example.toml, a params-only block
# with no NDI preview), but nothing PROVISIONS the relay on a bare SBC. This script does.
#
# It is the SBC counterpart of scripts/bkshading-provision-relay.sh, with two deliberate
# differences (see the design comment on issue 808):
#   (1) it REUSES systemd/bkshading-relay.service UNCHANGED — the SBC runs the same relay; and
#   (2) it writes NO CAMERA_BOX_CAPTURE_FPS env: an SBC has no camera-box appliance (no
#       camera-box.service.d drop-ins to derive from) and a handheld has no grab-rate comparison
#       (its config carries no grab_fps). The relay reports capture_fps=None and the service
#       uses its static config, never a wrong value. Its relay.env carries the register URL (owner
#       28.10.2026: the handheld announces itself to the venue shading service, which never needs this
#       board's DHCP address) + the relay's own BKSHADING_TRANSPORT/BKSHADING_BLE_ADDRESS lines, which
#       --install keeps (issue 1556, shading v0.2.24: the panel's USB-C/Bluetooth switch writes them).
#
# READ-ONLY ROOT (issue 808 slice B, owner ruling 5948648089: "the same as the camboxes"): the
# handheld is unplugged after every ~3 h use, and an abrupt power-off mid-write can corrupt the ext4
# root on its microSD. So --install also writes the read-only fstab from the ONE shared canon
# scripts/lib/ro-root.sh (the cambox root line + its five tmpfs mounts; the board's own other mounts
# kept; the original saved once to fstab.bak), makes journald volatile (the journal in RAM -- a
# single-partition SBC has no journal partition), and masks armbian-ramlog (it syncs a RAM /var/log
# back onto the root), systemd-networkd-persistent-storage and fake-hwclock-save + its timer (both
# fail on a read-only root), and writes a logrotate drop-in that keeps logrotate's state in /run.
# It all takes effect at the next reboot. An update later remounts rw, writes,
# and remounts ro: --install does that itself on a root that is already read-only, and
# scripts/bkshading-deploy-relay.sh does it when it reads a read-only root on the target.
#
# WIFI ROAM + HEAL (issue 808, design 5972548198): netplan 1.1 has no `bgscan` key, so its generated
# supplicant never roams to a stronger AP, and nothing checks that a COMPLETED link carries traffic
# (handheld-1 sat on a dead far AP after a reboot). On a board with a wl* radio, --install takes
# wlan0 over from netplan:
#   - writes /etc/wpa_supplicant/wpa_supplicant-wlan0.conf (0600) with ctrl_interface in /run, the
#     country, key_mgmt + PMF, `bgscan` (named constants in scripts/lib/bkshading-sbc-runtime.sh)
#     and the PSK as the 64-hex wpa_passphrase value. The SSID + passphrase are MIGRATED from the
#     board's own netplan WiFi YAML (read by scripts/bkshading_sbc_netplan_wifi.py); the passphrase
#     goes to wpa_passphrase on stdin, never on an argv, never printed, never into a log;
#   - writes a systemd-networkd DHCP file for wlan0 with the settings netplan generated, and a
#     Restart=on-failure drop-in for wpa_supplicant@wlan0 (Debian's unit has none);
#   - installs the heal (scripts/bkshading-wifi-heal.sh + its two libs, to /usr/local/lib/bkshading/,
#     and systemd/bkshading-wifi-heal.{service,timer}), enables systemd-networkd +
#     wpa_supplicant@wlan0 + the timer, and only THEN moves that netplan YAML aside once as
#     <file>.bak (ethernet + usb0 YAMLs stay), so a failure on the way never leaves a board with no
#     WiFi at the next boot.
# A re-run keeps an existing wpa_supplicant-wlan0.conf; a netplan WiFi YAML next to it is moved
# aside only when it migrates to that same conf, and refused when it differs. Refused (exit 1,
# nothing changed): neither a netplan WiFi YAML nor that conf; a YAML the migration cannot carry
# whole; wpa_cli/ip/ping missing. A wired box (no wl* radio) skips all of it.
#
# Idempotent (re-run just re-verifies), fail-loud (a gap exits non-zero with the exact remediation),
# ENABLE-ONLY (daemon-reload + enable, NEVER start/restart: provisioning-scripts.md; the relay's
# live verify against the camera is the post-reboot rig step).
#
# The relay BINARY must be the aarch64 build (the release's `bkshading-relay-linux-arm64`, deployed via
# `scripts/bkshading-deploy-relay.sh --arch arm64`). --check reads its ELF e_machine, so a mis-deployed
# amd64 binary is caught here, not at reboot with an opaque `Exec format error`.
#
# Usage:  scripts/bkshading-provision-sbc.sh [--check|--install]
#   --check    (default) verify gphoto2 + unit + enabled + binary present + binary is aarch64 +
#              the WiFi link is up + wpa_supplicant@wlan0 enabled + the bgscan line in its conf +
#              the heal installed and its timer enabled + the DHCP gateway answers a ping (the WiFi
#              rows are SKIPPED on a wired box with no wl* interface, e.g. a cambox) + the root
#              filesystem is read-only + the root writers (bkshading_sbc_masked_units) masked +
#              the logrotate drop-in (state in /run) in place + the journal shipped off-box
#              (issue 808: systemd-journal-upload enabled, its wrapper + drop-in current) + bluez,
#              bluetooth.service enabled, bluetoothd in the host mount ns, the bond dir, the USB rescue
#              console (issue 1556) + an active swap (shading#45); 0 if all OK, 1 + remediation.
#   --install  install gphoto2 + bluez (if missing; bluetooth.service enabled, issue 1556), install +
#              enable the (reused) relay unit (relay.env keeps the relay id, machine, focus peer +
#              transport lines), take the WiFi over from netplan + install the heal (a wl* board), write the read-only fstab +
#              volatile journald + mask the root writers + the logrotate drop-in, ship the RAM journal
#              to the venue strih (issue 808: strih.lan, the host the relay registers with) and move
#              a stale /etc/fake-hwclock.data forward from a synchronized clock;
#              the USB rescue console (g_cdc + a normal login on ttyGS0, a board with a UDC only), the
#              zram swap unit (RAM clamped 2-8 GiB, shading#45);
#              enable-only, effective at the next reboot. Refuses (exit 2) on a cambox: setup-device.sh owns a cambox's root.
#   --wifi-add / --wifi-drop-old  (issue 1595) a new rig WiFi password: add reads `SSID=` + `PASSWORD=`
#              on STDIN (never argv or a terminal) and adds a 2nd block BELOW the old one (priority one
#              lower, id_str-tagged: the old key is kept until the AP switches), drop-old drops the old
#              block once the board is COMPLETED on the tagged one. Then wpa_cli reconfigure /
#              remove_network; a refused one restores the previous conf. Rule: .claude/rules/bkshading-sbc.md.
#
# Exit codes: 0 = OK; 1 = not fully provisioned + remediation printed (or the root / the WiFi config
# could not be read); 2 = bad argument / run on a cambox.
#
# Overridable targets (for Tier-0 tests to a temp root — no root/apt/systemd needed):
#   BKSHADING_SBC_UNIT_DEST, BKSHADING_SBC_BIN, BKSHADING_SBC_GPHOTO2, BKSHADING_SBC_SYSTEMCTL,
#   BKSHADING_SBC_NET_SYSFS (the /sys/class/net root the WiFi-link --check reads; default
#   /sys/class/net), BKSHADING_SBC_FSTAB (default /etc/fstab), BKSHADING_SBC_JOURNALD_DIR
#   (default /etc/systemd/journald.conf.d), BKSHADING_SBC_FINDMNT (default findmnt),
#   BKSHADING_SBC_MOUNT (default mount), BKSHADING_SBC_PROC_MOUNTS (default /proc/mounts),
#   BKSHADING_SBC_CAMBOX_MARKER (default /usr/local/bin/camera-box -- present = a cambox).
#   WiFi: BKSHADING_SBC_NETPLAN_DIR (/etc/netplan), BKSHADING_SBC_WPA_CONF_DIR (/etc/wpa_supplicant),
#   BKSHADING_SBC_NETWORKD_DIR (/etc/systemd/network), BKSHADING_SBC_HEAL_DIR
#   (/usr/local/lib/bkshading), BKSHADING_SBC_PYTHON (python3), BKSHADING_SBC_WPA_PASSPHRASE
#   (wpa_passphrase), BKSHADING_SBC_WPA_CLI (wpa_cli), BKSHADING_SBC_IP (ip), BKSHADING_SBC_PING
#   (ping), BKSHADING_SBC_NETPLAN_OTHER_DIRS ("/run/netplan /lib/netplan", the other directories
#   netplan reads). The heal units go beside the relay unit (the directory of
#   BKSHADING_SBC_UNIT_DEST).
#   Off-box journal + clock (issue 808): BKSHADING_SBC_JU_BIN, BKSHADING_SBC_JU_SCRIPT,
#   BKSHADING_SBC_APT_GET, BKSHADING_SBC_FAKE_HWCLOCK, BKSHADING_SBC_TIMEDATECTL, BKSHADING_SBC_NOW,
#   BKSHADING_SBC_DPKG_QUERY (issue 1556), BKSHADING_SBC_PROC (/proc: bluetoothd's mount namespace, shading#45). USB console: BKSHADING_SBC_MODULES_LOAD_DIR, BKSHADING_SBC_UDC_SYSFS.
#   Swap: BKSHADING_SBC_SWAPON (swapon), BKSHADING_SBC_SWAP_DIR (/usr/local/sbin, its script).
# ---------------------------------------------------------------------------------------------

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
# shellcheck source=scripts/lib/bkshading-relay-runtime.sh
. "$HERE/lib/bkshading-relay-runtime.sh" # unit name / bin path / gphoto2 pkg — REUSED (one source of truth)
# shellcheck source=scripts/lib/bkshading-sbc-runtime.sh
. "$HERE/lib/bkshading-sbc-runtime.sh" # SBC-specific: ELF-arch check, cross target, no-env decision
# shellcheck source=scripts/lib/ro-root.sh
. "$HERE/lib/ro-root.sh" # the ONE read-only-root canon, shared with setup-device.sh STEP 18 (issue 808)
# shellcheck source=scripts/lib/bkshading-sbc-wifi-probe.sh
. "$HERE/lib/bkshading-sbc-wifi-probe.sh" # the WiFi link reads, shared with the heal (issue 808)
# shellcheck source=scripts/lib/bkshading-camera-link.sh
. "$HERE/lib/bkshading-camera-link.sh" # issue 1452: the camera's USB-C link file, shared with the camboxes
# shellcheck source=scripts/lib/bkshading-sbc-remote-log.sh
. "$HERE/lib/bkshading-sbc-remote-log.sh" # issue 808: its install/check + the boot clock file
# shellcheck source=scripts/lib/bkshading-sbc-wifi-rotate.sh
. "$HERE/lib/bkshading-sbc-wifi-rotate.sh" # issue 1595: the WiFi rotate's pure conf decisions
# shellcheck source=scripts/lib/bkshading-sbc-bluetooth.sh
. "$HERE/lib/bkshading-sbc-bluetooth.sh" # issue 1556: relay.env's two writers (shading v0.2.24)
# shellcheck source=scripts/lib/bkshading-sbc-usb-console.sh
. "$HERE/lib/bkshading-sbc-usb-console.sh" # issue 1556: a login over a USB cable when the WiFi is lost
# shellcheck source=scripts/lib/bkshading-sbc-swap.sh
. "$HERE/lib/bkshading-sbc-swap.sh" # shading#45: every Linux box has active swap (zram)

UNIT_NAME="$(bkshading_relay_unit_name)"
UNIT_SRC="$REPO/systemd/$UNIT_NAME"
UNIT_DEST="${BKSHADING_SBC_UNIT_DEST:-/etc/systemd/system/$UNIT_NAME}"
RELAY_ENV="${BKSHADING_SBC_RELAY_ENV:-$(bkshading_sbc_relay_env_path)}"
RELAY_BIN="${BKSHADING_SBC_BIN:-$(bkshading_relay_bin_path)}"
GPHOTO2="${BKSHADING_SBC_GPHOTO2:-gphoto2}"
SYSTEMCTL="${BKSHADING_SBC_SYSTEMCTL:-systemctl}"
APT_PKG="$(bkshading_relay_apt_package)"
FSTAB="${BKSHADING_SBC_FSTAB:-/etc/fstab}"
JOURNALD_DIR="${BKSHADING_SBC_JOURNALD_DIR:-/etc/systemd/journald.conf.d}"
FINDMNT="${BKSHADING_SBC_FINDMNT:-findmnt}"
MOUNT="${BKSHADING_SBC_MOUNT:-mount}"
PROC_MOUNTS="${BKSHADING_SBC_PROC_MOUNTS:-/proc/mounts}"
CAMBOX_MARKER="${BKSHADING_SBC_CAMBOX_MARKER:-/usr/local/bin/camera-box}"
NET_SYSFS="${BKSHADING_SBC_NET_SYSFS:-/sys/class/net}"
UNIT_DIR="$(dirname "$UNIT_DEST")"
NETPLAN_DIR="${BKSHADING_SBC_NETPLAN_DIR:-/etc/netplan}"
WPA_CONF_DIR="${BKSHADING_SBC_WPA_CONF_DIR:-/etc/wpa_supplicant}"
NETWORKD_DIR="${BKSHADING_SBC_NETWORKD_DIR:-/etc/systemd/network}"
# issue 1452: the camera link file lands in the same networkd dir as the WiFi file.
BKSHADING_CAMERA_LINK_PATH="$NETWORKD_DIR/05-bkshading-camera.network"
HEAL_DIR="${BKSHADING_SBC_HEAL_DIR:-$(bkshading_sbc_wifi_heal_install_dir)}"
PYTHON="${BKSHADING_SBC_PYTHON:-python3}"
WPA_PASSPHRASE="${BKSHADING_SBC_WPA_PASSPHRASE:-wpa_passphrase}"
WPA_CLI="${BKSHADING_SBC_WPA_CLI:-wpa_cli}"
IP="${BKSHADING_SBC_IP:-ip}"
PING="${BKSHADING_SBC_PING:-ping}"
WPA_CONF="$WPA_CONF_DIR/$(bkshading_sbc_wpa_conf_name)"
WIFI_IFACE="$(bkshading_sbc_wifi_iface)"
# issue 808: the off-box journal + the boot clock file (scripts/lib/bkshading-sbc-remote-log.sh)
JU_BIN="${BKSHADING_SBC_JU_BIN:-$SBC_LOG_JU_BIN}"
JU_SCRIPT="${BKSHADING_SBC_JU_SCRIPT:-$SBC_LOG_UPLOAD_SCRIPT_PATH}"
JU_DROPIN="$UNIT_DIR/systemd-journal-upload.service.d/$SBC_LOG_DROPIN_NAME"
APT_GET="${BKSHADING_SBC_APT_GET:-apt-get}"
DPKG_QUERY="${BKSHADING_SBC_DPKG_QUERY:-dpkg-query}" PROC_ROOT="${BKSHADING_SBC_PROC:-/proc}" # shading#45
FAKE_HWCLOCK="${BKSHADING_SBC_FAKE_HWCLOCK:-/etc/fake-hwclock.data}"
TIMEDATECTL="${BKSHADING_SBC_TIMEDATECTL:-timedatectl}"
SWAPON="${BKSHADING_SBC_SWAPON:-swapon}" SWAP_DIR="${BKSHADING_SBC_SWAP_DIR:-/usr/local/sbin}"

MODE="${1:---check}"
case "$MODE" in
  --check | --install | --wifi-add | --wifi-drop-old) ;;
  -h | --help)
    grep -E '^# ' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "unknown argument: $MODE (use --check, --install, --wifi-add or --wifi-drop-old)" >&2
    exit 2
    ;;
esac

install_gphoto2() {
  if command -v "$GPHOTO2" >/dev/null 2>&1; then
    echo "  gphoto2 already present: $(command -v "$GPHOTO2")"
    return 0
  fi
  echo "  installing $APT_PKG (the relay's USB-PTP runtime) via apt ..."
  apt-get update -qq
  apt-get install -y -qq "$APT_PKG"
}

# The root filesystem's mount options (`findmnt`, else /proc/mounts — the setup-device.sh
# ensure_root_writable fallback); empty when neither answers.
read_root_opts() {
  "$FINDMNT" -n -o OPTIONS / 2>/dev/null || awk '$2=="/"{print $4; exit}' "$PROC_MOUNTS" 2>/dev/null || true
}

# ROOT_WAS_RO: set when --install found the root already read-only and remounted it rw for its own
# writes (a re-run after the read-only reboot); restore_root_mode then puts it back to ro.
ROOT_WAS_RO=0
restore_root_mode() {
  [ "$ROOT_WAS_RO" = 1 ] || return 0
  ROOT_WAS_RO=0
  # An apt call during the install can D-Bus-activate PackageKit, whose open database blocks the
  # ro remount with EBUSY (the setup-device.sh restore_root_mode incident) -- stop the writers first.
  "$SYSTEMCTL" stop packagekit unattended-upgrades 2>/dev/null || true
  if "$MOUNT" -o remount,ro /; then
    echo "  root back to read-only"
  else
    echo "ERROR: 'mount -o remount,ro /' failed -- the root stays read-WRITE until the next reboot" >&2
    echo "       (the read-only fstab pins it ro at boot); stop the writer and remount by hand." >&2
    return 1
  fi
}

# Write the read-only fstab (the shared canon) and the volatile journald drop-in, mask the units
# that would write onto the root, and write the logrotate drop-in (state in /run). The fstab takes
# effect at the next reboot; the masks and the drop-in after the daemon-reload at the end.
install_ro_root() {  # $1 = root UUID, $2 = root fstype
  local uuid="$1" fstype="$2" text f unit
  if [ ! -f "$FSTAB.bak" ]; then
    cp "$FSTAB" "$FSTAB.bak"
    echo "  backed up the original fstab to $FSTAB.bak"
  else
    echo "  $FSTAB.bak already exists -- keeping the original backup (re-run)"
  fi
  text="$(ro_root_fstab_text "$uuid" "$fstype" "$(cat "$FSTAB.bak")")"
  printf '%s\n' "$text" > "$FSTAB.tmp.$$"
  mv -f "$FSTAB.tmp.$$" "$FSTAB"
  echo "  wrote the read-only fstab: / ro + tmpfs $(ro_root_tmpfs_paths | tr '\n' ' ')(scripts/lib/ro-root.sh)"

  mkdir -p "$JOURNALD_DIR"
  for f in $(bkshading_sbc_stale_journald_dropins); do
    if [ -e "$JOURNALD_DIR/$f" ]; then
      rm -f "$JOURNALD_DIR/$f"
      echo "  removed the debug journald drop-in $JOURNALD_DIR/$f"
    fi
  done
  bkshading_sbc_journald_dropin_content > "$JOURNALD_DIR/$(bkshading_sbc_journald_dropin_name)"
  echo "  journald: Storage=volatile ($JOURNALD_DIR/$(bkshading_sbc_journald_dropin_name))"

  for unit in $(bkshading_sbc_masked_units); do
    "$SYSTEMCTL" mask "$unit"
    echo "  masked $unit (it would write onto the read-only root)"
  done

  mkdir -p "$(dirname "$LOGROTATE_DROPIN")"
  rm -f "$UNIT_DIR/$(bkshading_sbc_logrotate_legacy_dropin_path)"
  bkshading_sbc_logrotate_dropin_content >"$LOGROTATE_DROPIN"
  echo "  logrotate keeps its state in /run ($LOGROTATE_DROPIN)"
  # load the drop-in now: a re-run on a running board must not wait for the reboot (the masks above
  # take effect at once, so must this)
  "$SYSTEMCTL" daemon-reload
}

# --- The WiFi takeover + heal (issue 808, design 5972548198) ---
# plan_wifi READS and decides before anything changes (a refusal leaves the box untouched);
# apply_wifi writes the conf, the networkd file, the heal and the supplicant drop-in inside the rw
# window; enable_wifi enables (never starts) the units and moves the netplan WiFi YAML aside LAST,
# so a failure on the way leaves netplan's WiFi in charge at the next boot, never a board with none.
#   WIFI_PLAN: skip (no wl* radio), keep (the existing conf stays), migrate (write it from netplan)
#   WIFI_YAML: the netplan WiFi YAML to move aside ("" = none present)
#   WIFI_DHCP: the DHCP= of the networkd file ("" = keep the file already there)
#   WIFI_CONF_TEXT: the conf to write on migrate -- it holds the PSK, so it is never printed.
WIFI_PLAN=skip
WIFI_YAML=""
WIFI_DHCP=""
WIFI_CONF_TEXT=""
WIFI_SUMMARY=""
WIFI_DROPIN="$UNIT_DIR/$(bkshading_sbc_wpa_restart_dropin_path)"
LOGROTATE_DROPIN="$UNIT_DIR/$(bkshading_sbc_logrotate_dropin_path)"
WIFI_NETWORKD_FILE="$NETWORKD_DIR/$(bkshading_sbc_networkd_wifi_name)"
WIFI_HEAL_LIBS="bkshading-sbc-runtime.sh bkshading-sbc-wifi-probe.sh"
NETPLAN_OTHER_DIRS="${BKSHADING_SBC_NETPLAN_OTHER_DIRS:-/run/netplan /lib/netplan}"

wifi_refuse() {
  echo "ERROR: $1 -- nothing changed" >&2
  shift
  local line
  for line in "$@"; do echo "       $line" >&2; done
  exit 1
}

# Any netplan YAML in the directories netplan reads (/etc + the others)?
netplan_yaml_present() {
  local d
  local -a other=()
  read -r -a other <<<"$NETPLAN_OTHER_DIRS"
  for d in "$NETPLAN_DIR" "${other[@]}"; do
    if compgen -G "$d/*.yaml" >/dev/null; then return 0; fi
  done
  return 1
}

# Run the one netplan YAML reader. Fills the CALLER's locals (bash dynamic scope): rc, yaml,
# country, dhcp and the arrays ssids + passes. `set +e` inside the process substitution: the
# inherited errexit would end that subshell on a failing reader before its exit code is appended.
# The passphrase travels only through this pipe into bash variables -- never an argv, never a file.
read_netplan_wifi() {
  local i
  local -a fields=() other=()
  read -r -a other <<<"$NETPLAN_OTHER_DIRS"
  rc=3
  mapfile -d '' -t fields < <(
    set +e
    "$PYTHON" "$HERE/bkshading_sbc_netplan_wifi.py" "$NETPLAN_DIR" "$WIFI_IFACE" "${other[@]}"
    printf 'rc\0%s\0' "$?"
  )
  for ((i = 0; i + 1 < ${#fields[@]}; i += 2)); do
    case "${fields[i]}" in
      file) yaml="${fields[i + 1]}" ;;
      country) country="${fields[i + 1]}" ;;
      dhcp) dhcp="${fields[i + 1]}" ;;
      ssid) ssids+=("${fields[i + 1]}") ;;
      pass) passes+=("${fields[i + 1]}") ;;
      rc) rc="${fields[i + 1]}" ;;
    esac
  done
  fields=()
}

# --check's netplan read: only WHICH YAML files netplan reads now still define wlan0 (the reader's
# --names-only mode prints no passphrase). Fills the CALLER's rc and yaml (the files, space-joined).
read_netplan_wifi_names() {
  local i
  local -a fields=() other=()
  read -r -a other <<<"$NETPLAN_OTHER_DIRS"
  rc=3
  mapfile -d '' -t fields < <(
    set +e
    "$PYTHON" "$HERE/bkshading_sbc_netplan_wifi.py" --names-only "$NETPLAN_DIR" "$WIFI_IFACE" "${other[@]}"
    printf 'rc\0%s\0' "$?"
  )
  for ((i = 0; i + 1 < ${#fields[@]}; i += 2)); do
    case "${fields[i]}" in
      file) yaml="${yaml:+$yaml }${fields[i + 1]}" ;;
      rc) rc="${fields[i + 1]}" ;;
    esac
  done
}

# The 64-hex PSK of SSID $1 + passphrase $2 into the CALLER's psk (dynamic scope). A ready 64-hex
# value is used as is (wpa_passphrase refuses that length); else the passphrase goes to wpa_passphrase
# on STDIN (it reads it there when no second argument is given), whose output echoes it in a #psk=
# comment and stays in a local variable. $3 = where the passphrase came from (for the refusal).
derive_psk() {
  local out LC_ALL=C hexd='0123456789abcdefABCDEF'
  if [[ "$2" =~ ^[${hexd}]{64}$ ]]; then
    psk="${2,,}"
    return 0
  fi
  [ -z "$(bkshading_sbc_wifi_missing_tools "$WPA_PASSPHRASE")" ] \
    || wifi_refuse "$WPA_PASSPHRASE not found" "install the wpasupplicant package, then re-run"
  out="$(printf '%s\n' "$2" | "$WPA_PASSPHRASE" "$1" 2>/dev/null || true)"
  psk="$(bkshading_sbc_psk_hex_from_wpa_passphrase "$out")"
  out=""
  [ -n "$psk" ] || wifi_refuse "wpa_passphrase derived no PSK for SSID '$1'" \
    "a WPA passphrase is 8-63 printable characters; fix it in $3"
}

# The conf the CALLER's ssids/passes/country migrate to, into WIFI_CONF_TEXT.
derive_conf_text() {
  local i psk
  local -a pairs=()
  for i in "${!ssids[@]}"; do
    derive_psk "${ssids[i]}" "${passes[i]}" "$yaml"
    pairs+=("${ssids[i]}" "$psk")
  done
  psk=""
  WIFI_CONF_TEXT="$(bkshading_sbc_wpa_conf_text "$country" "${pairs[@]}")"
}

plan_wifi() {
  local state rc=3 yaml="" country="" dhcp="" missing existing
  local -a ssids=() passes=()
  state="$(bkshading_sbc_wifi_link_state "$NET_SYSFS" 'wl*')"
  if [ "$state" = none ]; then
    WIFI_PLAN=skip
    return 0
  fi
  if [ ! -e "$NET_SYSFS/$WIFI_IFACE" ]; then
    wifi_refuse "a wireless radio is present ($(bkshading_sbc_first_wifi_iface "$NET_SYSFS" 'wl*')) but no $WIFI_IFACE" \
      "the WiFi takeover owns $WIFI_IFACE only (every candidate board names its radio $WIFI_IFACE)"
  fi
  missing="$(bkshading_sbc_wifi_missing_tools "$WPA_CLI" "$IP" "$PING")"
  if [ -n "$missing" ]; then
    wifi_refuse "${missing//$'\n'/ } not found -- the WiFi heal and --check need wpa_cli, ip and ping" \
      "install wpasupplicant (wpa_cli), iproute2 (ip) and iputils-ping (ping), then re-run --install;" \
      "on a read-only root: mount -o remount,rw / && apt-get install -y wpasupplicant iproute2 iputils-ping" \
      "&& mount -o remount,ro /"
  fi
  if netplan_yaml_present; then
    read_netplan_wifi
  fi
  case "$rc" in
    0 | 3) ;;
    2) wifi_refuse "the netplan WiFi config cannot be migrated (reason above)" \
      "split wifis.$WIFI_IFACE into its own netplan YAML (the Armbian 30-wifis-dhcp.yaml shape), or" \
      "move that YAML aside and write $WPA_CONF by hand, then re-run --install" ;;
    *) wifi_refuse "could not read the netplan YAML under $NETPLAN_DIR ($PYTHON exited $rc)" \
      "the reader needs python3 + PyYAML, which the netplan.io package depends on" ;;
  esac
  if [ "$rc" = 0 ] && { [ "${#ssids[@]}" -eq 0 ] || [ "${#ssids[@]}" -ne "${#passes[@]}" ]; }; then
    wifi_refuse "the netplan WiFi reader returned an incomplete access-point list for $WIFI_IFACE"
  fi
  WIFI_YAML="$yaml"
  if [ -n "$WIFI_YAML" ] && [ -e "$WIFI_YAML.bak" ]; then
    wifi_refuse "$WIFI_YAML defines $WIFI_IFACE again while $WIFI_YAML.bak already holds the original" \
      "netplan would run a second supplicant on $WIFI_IFACE; remove or merge one of the two by hand"
  fi
  if [ -e "$WPA_CONF" ]; then
    if [ -n "$WIFI_YAML" ]; then
      # Both define the WiFi (a re-run after an install that never moved the YAML, or a WiFi changed
      # in netplan later). Only the SAME WiFi (country + SSIDs + PSKs, never the whole text, so a
      # changed comment or lib constant is no difference) is finished; a different one is never
      # dropped. Both identities hold the PSK: compared, never printed.
      derive_conf_text
      existing="$(bkshading_sbc_wpa_conf_identity "$(<"$WPA_CONF")")"
      if [ "$existing" != "$(bkshading_sbc_wpa_conf_identity "$WIFI_CONF_TEXT")" ]; then
        existing=""
        WIFI_CONF_TEXT=""
        wifi_refuse "$WIFI_YAML still defines wifis.$WIFI_IFACE and its WiFi differs from $WPA_CONF" \
          "keep ONE by hand: move the YAML aside (the conf stays), or remove the conf (the YAML is" \
          "migrated), then re-run --install"
      fi
      existing=""
      WIFI_CONF_TEXT=""
      WIFI_DHCP="$dhcp"
    fi
    WIFI_PLAN=keep
    return 0
  fi
  if [ -z "$WIFI_YAML" ]; then
    wifi_refuse "$WIFI_IFACE has no WiFi config to migrate: no netplan YAML under $NETPLAN_DIR defines wifis.$WIFI_IFACE and $WPA_CONF does not exist" \
      "join the WiFi through netplan first (the Armbian preset $NETPLAN_DIR/30-wifis-dhcp.yaml:" \
      "wifis: $WIFI_IFACE: access-points: <SSID>: password: ...), or restore a moved-aside <file>.yaml.bak," \
      "then re-run --install"
  fi
  derive_conf_text
  passes=()
  WIFI_DHCP="$dhcp"
  WIFI_PLAN=migrate
  WIFI_SUMMARY="SSID ${ssids[*]}, country ${country:-<none in the YAML>}"
}

apply_wifi() {
  local f
  if [ "$WIFI_PLAN" = skip ]; then
    echo "  no wireless interface (a wired box) -- WiFi takeover + heal skipped"
    return 0
  fi
  if [ "$WIFI_PLAN" = migrate ]; then
    mkdir -p "$WPA_CONF_DIR"
    (
      umask 077
      printf '%s\n' "$WIFI_CONF_TEXT" >"$WPA_CONF.tmp.$$"
    )
    chmod 0600 "$WPA_CONF.tmp.$$"
    mv -f "$WPA_CONF.tmp.$$" "$WPA_CONF"
    WIFI_CONF_TEXT=""
    echo "  wrote $WPA_CONF (0600; $WIFI_SUMMARY; $(bkshading_sbc_bgscan_line); the wpa_passphrase-derived PSK)"
  else
    echo "  $WPA_CONF already exists -- kept (a re-run never rewrites it)"
  fi
  mkdir -p "$NETWORKD_DIR"
  if [ -n "$WIFI_DHCP" ] || [ ! -e "$WIFI_NETWORKD_FILE" ]; then
    bkshading_sbc_networkd_wifi_content "${WIFI_DHCP:-yes}" >"$WIFI_NETWORKD_FILE"
    echo "  wrote $WIFI_NETWORKD_FILE (DHCP=${WIFI_DHCP:-yes} on $WIFI_IFACE, as netplan generated it)"
  else
    echo "  $WIFI_NETWORKD_FILE already exists and no netplan WiFi YAML is left -- kept"
  fi

  mkdir -p "$HEAL_DIR/lib" "$UNIT_DIR" "$(dirname "$WIFI_DROPIN")"
  install -m 0755 "$HERE/$(bkshading_sbc_wifi_heal_script_name)" "$HEAL_DIR/$(bkshading_sbc_wifi_heal_script_name)"
  for f in $WIFI_HEAL_LIBS; do
    install -m 0644 "$HERE/lib/$f" "$HEAL_DIR/lib/$f"
  done
  for f in $(bkshading_sbc_wifi_heal_units); do
    install -m 0644 "$REPO/systemd/$f" "$UNIT_DIR/$f"
  done
  bkshading_sbc_wpa_restart_dropin_content >"$WIFI_DROPIN"
  echo "  installed the WiFi heal: $HEAL_DIR/$(bkshading_sbc_wifi_heal_script_name) + $(bkshading_sbc_wifi_heal_units | tr '\n' ' ')+ $WIFI_DROPIN"
}

enable_wifi() {
  [ "$WIFI_PLAN" != skip ] || return 0
  "$SYSTEMCTL" enable systemd-networkd.service
  "$SYSTEMCTL" enable "$(bkshading_sbc_wpa_unit)"
  "$SYSTEMCTL" enable "$(bkshading_sbc_wifi_heal_timer)"
  echo "  enabled systemd-networkd + $(bkshading_sbc_wpa_unit) + $(bkshading_sbc_wifi_heal_timer) (NOT started -- reboot to take effect)"
  # LAST: only now netplan stops running a supplicant on wlan0 at the next boot.
  if [ -n "$WIFI_YAML" ]; then
    mv "$WIFI_YAML" "$WIFI_YAML.bak"
    echo "  moved the netplan WiFi YAML aside: $WIFI_YAML -> $WIFI_YAML.bak (netplan runs no supplicant on $WIFI_IFACE now)"
  fi
}

do_install() {
  local opts mode uuid fstype
  echo "[bkshading-provision-sbc] --install (enable-only; takes effect on next reboot)"
  # A cambox's read-only root is setup-device.sh STEP 18's (EFI + journal-partition lines this
  # script does not write); never rewrite it from here.
  if [ -e "$CAMBOX_MARKER" ]; then
    echo "ERROR: $CAMBOX_MARKER exists -- this is a cambox, not a handheld SBC. Its root and relay are" >&2
    echo "       setup-device.sh's (scripts/bkshading-provision-relay.sh for the relay alone)." >&2
    exit 2
  fi
  # Read everything the read-only fstab needs BEFORE changing anything: an unreadable root refuses
  # with the box untouched.
  opts="$(read_root_opts)"
  mode="$(ro_root_mount_mode "$opts")"
  if [ "$mode" = unknown ]; then
    echo "ERROR: could not read the root mount options (findmnt -n -o OPTIONS / = '${opts}') -- nothing changed" >&2
    exit 1
  fi
  uuid="$("$FINDMNT" -n -o UUID / 2>/dev/null || true)"
  fstype="$("$FINDMNT" -n -o FSTYPE / 2>/dev/null || true)"
  if [ -z "$uuid" ] || [ -z "$fstype" ]; then
    echo "ERROR: could not read the root UUID/fstype (findmnt: UUID='${uuid}' FSTYPE='${fstype}') -- nothing changed" >&2
    exit 1
  fi
  # The WiFi takeover is read and decided here too, so a board with no WiFi config to migrate is
  # refused before the root is remounted or any file is written.
  plan_wifi
  if [ "$mode" = ro ]; then
    echo "  root is read-only (a re-run after the read-only reboot) -- remounting rw for the install"
    "$MOUNT" -o remount,rw / || { echo "ERROR: 'mount -o remount,rw /' failed -- nothing changed" >&2; exit 1; }
    ROOT_WAS_RO=1
    trap 'restore_root_mode || true' EXIT
  fi

  install_gphoto2
  bkshading_sbc_journal_upload_package "$JU_BIN" "$APT_GET" || exit 1
  bkshading_sbc_bluetooth_install "$APT_GET" "$SYSTEMCTL" "$DPKG_QUERY" "$UNIT_DIR" || exit 1 # issue 1556

  # An SBC writes NO CAMERA_BOX_CAPTURE_FPS env (no appliance to derive from; a handheld has no grab
  # comparison). The predicate is the single source of truth; if it ever flips, this branch is where
  # the capture-fps line would go. relay.env itself carries only the register URL (below).
  if [ "$(bkshading_sbc_writes_capture_fps_env)" = "yes" ]; then
    echo "  WARNING: SBC capture-fps env is enabled but this script has no derive path" >&2
  else
    echo "  no capture-fps env on an SBC (handheld has no grab comparison; unit degrades gracefully)"
  fi

  mkdir -p "$(dirname "$UNIT_DEST")"
  install -m 0644 "$UNIT_SRC" "$UNIT_DEST"
  echo "  installed $UNIT_DEST (reused relay unit)"

  # issue 808 (owner 28.10.2026): the relay announces itself to the venue shading service, so the
  # service never needs this board's DHCP address. issue 1556: the relay's own transport lines stay.
  bkshading_sbc_relay_env_install "$RELAY_ENV" || exit 1

  # issue 1452 (shading#6): the camera's USB-C network link (the REST relay finds the camera through its
  # DHCP lease). Written only when it differs; systemd-networkd enabled, nothing started.
  BKSHADING_CAMERA_LINK_SYSTEMCTL="$SYSTEMCTL" bkshading_camera_link_install >/dev/null \
    || { echo "ERROR: the camera link file could not be written (above)" >&2; exit 1; }
  echo "  camera link file $(bkshading_camera_link_network_path) in place (issue 1452)"

  apply_wifi
  bkshading_sbc_remote_log_install "$JU_SCRIPT" "$JU_DROPIN" "$JU_BIN" || exit 1
  bkshading_sbc_usb_console_install "$SYSTEMCTL" "$UNIT_DIR" || exit 1 # issue 1556
  bkshading_sbc_swap_install "$SWAP_DIR" "$UNIT_DIR" "$SYSTEMCTL" || exit 1 # shading#45

  # ENABLE-ONLY: never start/restart the relay here (provisioning-scripts.md) — reboot / the
  # post-reboot verify brings it live.
  "$SYSTEMCTL" daemon-reload
  "$SYSTEMCTL" enable "$UNIT_NAME"
  echo "  enabled $UNIT_NAME (NOT started -- reboot to take effect)"
  "$SYSTEMCTL" enable systemd-journal-upload.service
  echo "  enabled systemd-journal-upload.service (NOT started -- reboot to take effect)"
  enable_wifi

  if [ ! -x "$RELAY_BIN" ]; then
    echo "  WARNING: relay binary not present/executable at $RELAY_BIN -- deploy the aarch64" >&2
    echo "           bkshading-relay there (camera-box's scripts/bkshading-deploy-relay.sh --arch arm64" >&2
    echo "           --host <sbc>) before reboot." >&2
  elif [ "$(bkshading_sbc_arch_ok "$(bkshading_sbc_elf_arch_of_file "$RELAY_BIN")")" != "yes" ]; then
    echo "  WARNING: relay binary at $RELAY_BIN is not aarch64 (found: $(bkshading_sbc_elf_arch_of_file "$RELAY_BIN")) --" >&2
    echo "           deploy the arm64 build (bkshading-relay-linux-arm64), not the amd64 one." >&2
  fi

  bkshading_sbc_clock_file_refresh "$FAKE_HWCLOCK" "$TIMEDATECTL"
  install_ro_root "$uuid" "$fstype"
  restore_root_mode || exit 1
  echo "install done. Reboot the board to bring the relay up on a read-only root, then verify with:"
  echo "  scripts/bkshading-provision-sbc.sh --check"
}

# --- The WiFi rotate (issue 1595, owner 13.12.2026: the rig WiFi gets a new password, the SSID stays) ---
# The pure lib decides (scripts/lib/bkshading-sbc-wifi-rotate.sh); this reads, writes inside the rw
# window and touches the running supplicant only AFTER the root is read-only again (ro-window.md).

# The new WiFi into the CALLER's ssid + pass, from `SSID=` / `PASSWORD=` lines on STDIN (the
# tally-wifi.conf shape): never an argv, never a terminal (a typed password would show on the screen).
read_rotate_stdin() {
  local line
  [ ! -t 0 ] || wifi_refuse "--wifi-add reads the new WiFi on stdin, never from a terminal" \
    "pipe in SSID=<name> and PASSWORD=<passphrase> lines (dev1: airuleset.py secret exec)"
  while IFS= read -r line || [ -n "$line" ]; do
    line="${line%$'\r'}"
    case "$line" in
      SSID=*) ssid="${line#SSID=}" ;;
      PASSWORD=*) pass="${line#PASSWORD=}" ;;
    esac
  done
  line=""
  [ -n "$ssid" ] && [ -n "$pass" ] || wifi_refuse "stdin carried no SSID= line or no PASSWORD= line"
}

# Write conf text $1 (0600, temp + rename) in the --install rw window, then READ the root back. Returns
# 2 = the root could not be made writable (nothing written), 3 = the write failed, 1 = the root stays
# writable (said on stderr). The caller touches the running supplicant only on 0.
rotate_write() {
  local opts mode
  opts="$(read_root_opts)"
  mode="$(ro_root_mount_mode "$opts")"
  [ "$mode" != unknown ] || return 2
  if [ "$mode" = ro ]; then
    "$MOUNT" -o remount,rw / || return 2
    ROOT_WAS_RO=1
    trap 'restore_root_mode || true' EXIT
  fi
  # called in an `||` list, so errexit is off in here: every step checks its own result
  (umask 077 && printf '%s\n' "$1" >"$WPA_CONF.tmp.$$") && chmod 0600 "$WPA_CONF.tmp.$$" \
    && mv -f "$WPA_CONF.tmp.$$" "$WPA_CONF" || return 3
  [ "$mode" = ro ] || return 0
  trap - EXIT
  restore_root_mode || return 1
  opts="$(read_root_opts)"
  [ "$(ro_root_mount_mode "$opts")" = ro ] && return 0
  echo "ERROR: the root is not read-only after the remount ('$opts')" >&2
  return 1
}

do_wifi_rotate() {  # $1 = add | drop-old
  local step="$1" text prev out rc=0 status reply cmd old_id="" ssid="" pass="" psk=""
  local wpa=(timeout "$(bkshading_sbc_wifi_tool_timeout_s)" "$WPA_CLI" -p "$(bkshading_sbc_wpa_ctrl_dir)" -i "$WIFI_IFACE")
  echo "[bkshading-provision-sbc] --wifi-$step (issue 1595: the rig WiFi's new password beside the old one)"
  if [ -e "$CAMBOX_MARKER" ]; then
    echo "ERROR: $CAMBOX_MARKER exists -- a cambox is wired, it has no WiFi to rotate" >&2
    exit 2
  fi
  [ -z "$(bkshading_sbc_wifi_missing_tools "$WPA_CLI")" ] || wifi_refuse "$WPA_CLI not found -- the rotate needs wpa_cli"
  [ -r "$WPA_CONF" ] || wifi_refuse "$WPA_CONF missing or unreadable -- run --install first (it takes the WiFi over)"
  text="$(<"$WPA_CONF")" # holds the PSKs: compared and edited, never printed
  prev="$text"
  if [ "$step" = add ]; then
    read_rotate_stdin
    derive_psk "$ssid" "$pass" "the PASSWORD= line"
    pass=""
    out="$(bkshading_sbc_wpa_rotate_add_text "$text" "$ssid" "$psk")" || rc=$?
    psk=""
  else
    status="$("${wpa[@]}" status 2>/dev/null || true)"
    out="$(bkshading_sbc_wpa_rotate_drop_text "$text" "$status")" || rc=$?
    if [ "$rc" = 0 ]; then
      old_id="${out%%$'\n'*}"
      out="${out#*$'\n'}"
    fi
  fi
  text=""
  case "$rc" in
    0) ;;
    3)
      if [ "$step" = add ]; then echo "OK: $WPA_CONF already holds that network -- nothing changed"; else
        echo "OK: $WPA_CONF holds one network -- nothing to drop, nothing changed"; fi
      exit 0
      ;;
    1) wifi_refuse "$WPA_CONF: $out" ;;
    *) wifi_refuse "$WPA_CONF: the rotate lib returned $rc" ;; # never print its output: it may hold PSKs
  esac
  rc=0
  rotate_write "$out" || rc=$?
  out=""
  case "$rc" in
    0) ;;
    2) wifi_refuse "the root mode could not be read, or 'mount -o remount,rw /' failed" ;;
    3) echo "ERROR: writing $WPA_CONF failed -- the running supplicant was not touched" >&2; exit 1 ;;
    *) echo "ERROR: the running supplicant was not touched; the board reads the new $WPA_CONF at its next boot" >&2; exit 1 ;;
  esac
  if [ "$step" = add ]; then
    echo "  wrote $WPA_CONF (0600): the new network for SSID '$ssid' below the old one (a lower priority, tagged)"
    cmd=reconfigure
  else
    echo "  wrote $WPA_CONF (0600): the old network (id $old_id) dropped, the new one kept"
    cmd="remove_network $old_id"
  fi
  # shellcheck disable=SC2086 # cmd = the wpa_cli command and its argument, two words on purpose
  reply="$("${wpa[@]}" $cmd 2>&1 || true)"
  if [ "$reply" != OK ]; then
    # the supplicant keeps its old set when it refuses a conf: put the old text back, never a reboot into it
    echo "ERROR: 'wpa_cli $cmd' answered '${reply:-nothing}' -- restoring the previous $WPA_CONF" >&2
    rc=0
    rotate_write "$prev" || rc=$?
    prev=""
    [ "$rc" = 0 ] || { echo "ERROR: restoring it failed (rc $rc; 1 = restored, the root stays writable): check $WPA_CONF before any reboot" >&2; exit 1; }
    echo "       the previous conf is back -- nothing changed (after a timed-out wpa_cli: 'wpa_cli -i $WIFI_IFACE reconfigure')" >&2
    exit 1
  fi
  prev=""
  if [ "$step" = add ]; then
    echo "OK: the supplicant re-read its conf: the board keeps the old key until the AP switches, then joins with"
    echo "    the new one; run --wifi-drop-old once 'wpa_cli -i $WIFI_IFACE status' shows id_str=$(bkshading_sbc_wpa_rotate_tag)"
  else
    echo "OK: the old network is gone from the conf and from the running supplicant"
  fi
}

# --check rows for the WiFi takeover + heal (issue 808). $1 = the WiFi link state of row (5).
# Prints one OK/FAIL row each; returns 1 when any row FAILs. The link reads go through
# scripts/lib/bkshading-sbc-wifi-probe.sh, the same functions the heal uses.
check_wifi_takeover() {
  local fail=0 unit en want line found=0 f mode missing gw snap bssid rssi wstate setting
  local rc=3 yaml=""
  local -a stale=() settings=() drift=()
  if [ "${1:-}" = none ]; then
    echo "OK: no wireless interface -- the wpa_supplicant, bgscan, heal and gateway rows are skipped"
    return 0
  fi
  # wpa_supplicant@wlan0 owns the WiFi, and systemd-networkd runs its DHCP.
  for unit in "$(bkshading_sbc_wpa_unit)" systemd-networkd.service; do
    en="$("$SYSTEMCTL" is-enabled "$unit" 2>/dev/null || true)"
    if [ "$en" = enabled ]; then
      echo "OK: $unit enabled"
    else
      echo "FAIL: $unit not enabled (is-enabled=${en:-<none>}) -- re-run --install" >&2
      fail=1
    fi
  done
  # its conf is 0600 (it holds the PSK) and carries the background scan (read line by line, never
  # printed).
  want="$(bkshading_sbc_bgscan_line)"
  mapfile -t settings < <(bkshading_sbc_wpa_conf_setting_lines)
  drift=("${settings[@]}")
  if [ -r "$WPA_CONF" ]; then
    mode="$(stat -c %a "$WPA_CONF" 2>/dev/null || true)"
    if [ "$mode" != 600 ]; then
      echo "FAIL: $WPA_CONF is mode ${mode:-?} -- it holds the PSK and must be 0600 (chmod 0600 $WPA_CONF)" >&2
      fail=1
    fi
    while IFS= read -r line || [ -n "$line" ]; do
      line="${line#"${line%%[![:space:]]*}"}"
      if [ "$line" = "$want" ]; then found=1; fi
      for f in "${!drift[@]}"; do
        if [ "$line" = "${drift[f]}" ]; then unset 'drift[f]'; fi
      done
    done <"$WPA_CONF"
    if [ "$found" = 1 ]; then
      echo "OK: $WPA_CONF carries $want"
    else
      echo "FAIL: $WPA_CONF has no $want line -- the supplicant never roams to a stronger AP;" >&2
      echo "      add that line to its network block (or move the conf aside, restore the netplan WiFi YAML from its .bak, and re-run --install)" >&2
      fail=1
    fi
    # the non-secret settings match this lib: a conf kept from before a constant changed drifts.
    if [ "${#drift[@]}" -eq 0 ]; then
      echo "OK: $WPA_CONF settings match the lib (${settings[*]%%=*})"
    else
      for setting in "${drift[@]}"; do
        echo "FAIL: $WPA_CONF lacks the lib's $setting -- the conf predates a change of that setting;" >&2
      done
      echo "      on a read-only root run 'mount -o remount,rw /' first, then move the conf aside, move the netplan WiFi YAML" >&2
      echo "      back from its .bak, re-run --install (it migrates again), and 'mount -o remount,ro /' (or reboot)" >&2
      fail=1
    fi
  else
    echo "FAIL: $WPA_CONF missing or unreadable -- re-run --install" >&2
    fail=1
  fi
  # netplan no longer runs its own supplicant on wlan0 (two on one radio fight over it).
  if netplan_yaml_present; then
    read_netplan_wifi_names
  fi
  case "$rc" in
    3) echo "OK: netplan defines no $WIFI_IFACE (the WiFi is $(bkshading_sbc_wpa_unit)'s)" ;;
    0)
      echo "FAIL: netplan still defines $WIFI_IFACE in $yaml -- a second supplicant would run on it; re-run --install" >&2
      fail=1
      ;;
    *)
      echo "FAIL: the netplan YAML could not be read cleanly for $WIFI_IFACE (reader exit $rc, reason above)" >&2
      fail=1
      ;;
  esac
  # the heal is installed (byte-identical to this checkout, the supplicant restart drop-in included)
  # and its timer enabled.
  for f in $(bkshading_sbc_wifi_heal_units); do
    cmp -s "$REPO/systemd/$f" "$UNIT_DIR/$f" || stale+=("$UNIT_DIR/$f")
  done
  cmp -s "$HERE/$(bkshading_sbc_wifi_heal_script_name)" "$HEAL_DIR/$(bkshading_sbc_wifi_heal_script_name)" \
    || stale+=("$HEAL_DIR/$(bkshading_sbc_wifi_heal_script_name)")
  for f in $WIFI_HEAL_LIBS; do
    cmp -s "$HERE/lib/$f" "$HEAL_DIR/lib/$f" || stale+=("$HEAL_DIR/lib/$f")
  done
  if [ ! -r "$WIFI_DROPIN" ] || [ "$(<"$WIFI_DROPIN")" != "$(bkshading_sbc_wpa_restart_dropin_content)" ]; then
    stale+=("$WIFI_DROPIN")
  fi
  en="$("$SYSTEMCTL" is-enabled "$(bkshading_sbc_wifi_heal_timer)" 2>/dev/null || true)"
  if [ "${#stale[@]}" -eq 0 ] && [ "$en" = enabled ]; then
    echo "OK: WiFi heal installed + $(bkshading_sbc_wifi_heal_timer) enabled"
  else
    [ "${#stale[@]}" -eq 0 ] || echo "FAIL: WiFi heal missing or differs from this checkout: ${stale[*]} -- re-run --install" >&2
    [ "$en" = enabled ] || echo "FAIL: $(bkshading_sbc_wifi_heal_timer) not enabled (is-enabled=${en:-<none>}) -- re-run --install" >&2
    fail=1
  fi
  # the DHCP default gateway answers over the WiFi (a COMPLETED link on a dead AP reads "up" above).
  missing="$(bkshading_sbc_wifi_missing_tools "$WPA_CLI" "$IP" "$PING")"
  if [ -n "$missing" ]; then
    echo "FAIL: ${missing//$'\n'/ } not found -- the gateway row and the heal need wpa_cli, ip and ping" >&2
    return 1
  fi
  snap="$(bkshading_sbc_wifi_snapshot "$WPA_CLI" "$(bkshading_sbc_wpa_ctrl_dir)" "$WIFI_IFACE" "$(bkshading_sbc_wifi_tool_timeout_s)")"
  read -r bssid rssi wstate <<<"$snap"
  if ! gw="$(bkshading_sbc_wifi_gateway "$IP" "$WIFI_IFACE")"; then
    echo "FAIL: '$IP -4 route show default dev $WIFI_IFACE' failed -- the gateway cannot be read" >&2
    fail=1
  elif [ -z "$gw" ]; then
    echo "FAIL: no DHCP default gateway on $WIFI_IFACE (bssid=$bssid signal=$rssi dBm wpa_state=$wstate)" >&2
    fail=1
  elif bkshading_sbc_wifi_ping "$PING" "$WIFI_IFACE" "$gw" "$(bkshading_sbc_wifi_heal_ping_count)" "$(bkshading_sbc_wifi_heal_ping_timeout_s)"; then
    echo "OK: gateway $gw answers a ping on $WIFI_IFACE (bssid=$bssid signal=$rssi dBm)"
  elif [ "$BKSHADING_SBC_WIFI_PING_RC" = 1 ]; then
    echo "FAIL: gateway $gw does not answer a ping on $WIFI_IFACE (bssid=$bssid signal=$rssi dBm wpa_state=$wstate)" >&2
    echo "      the heal timer reassociates after $(bkshading_sbc_wifi_heal_miss_limit) misses; to force it now: wpa_cli -i $WIFI_IFACE reassociate" >&2
    fail=1
  else
    echo "FAIL: '$PING' to gateway $gw failed with exit $BKSHADING_SBC_WIFI_PING_RC (no verdict, not a lost reply)" >&2
    fail=1
  fi
  return "$fail"
}

do_check() {
  local rc=0 en arch
  # (1) relay binary present -- FIRST, so an unprovisioned SBC fails deterministically before we
  #     touch gphoto2 / systemctl.
  if [ -x "$RELAY_BIN" ]; then
    echo "OK: relay binary $RELAY_BIN"
    # (1b) and it must be the aarch64 build -- a mis-deployed amd64 binary would die at reboot with
    #      an opaque "Exec format error"; catch it here.
    arch="$(bkshading_sbc_elf_arch_of_file "$RELAY_BIN")"
    if [ "$(bkshading_sbc_arch_ok "$arch")" = "yes" ]; then
      echo "OK: relay binary is aarch64"
    else
      echo "FAIL: relay binary $RELAY_BIN is not aarch64 (found: $arch) -- deploy the arm64 build" >&2
      rc=1
    fi
  else
    echo "FAIL: relay binary missing/non-executable at $RELAY_BIN" >&2
    rc=1
  fi
  # (2) systemd unit installed AND byte-matches the repo unit (the SAME reused relay unit).
  if [ -f "$UNIT_DEST" ]; then
    if cmp -s "$UNIT_SRC" "$UNIT_DEST"; then
      echo "OK: unit installed $UNIT_DEST"
    else
      echo "FAIL: installed unit $UNIT_DEST differs from repo $UNIT_SRC (re-run --install)" >&2
      rc=1
    fi
  else
    echo "FAIL: unit not installed at $UNIT_DEST" >&2
    rc=1
  fi
  # (2b) the relay env announces the relay to the venue shading service (issue 808, owner 28.10.2026)
  #      + the relay's own transport lines, valid or absent (issue 1556, shading v0.2.24).
  bkshading_sbc_relay_env_check "$RELAY_ENV" || rc=1
  # (2c) issue 1452: the camera's USB-C link file is the shading contract's (the REST relay finds the
  #      camera through its DHCP lease on that link).
  if [ "$(sha256sum "$(bkshading_camera_link_network_path)" 2>/dev/null | cut -d' ' -f1)" = "$(bkshading_camera_link_sha)" ]; then
    echo "OK: camera link file $(bkshading_camera_link_network_path)"
  else
    echo "FAIL: camera link file $(bkshading_camera_link_network_path) missing or differs from the shading contract (issue 1452) -- re-run --install" >&2
    rc=1
  fi
  # (3) gphoto2 runtime present.
  if command -v "$GPHOTO2" >/dev/null 2>&1; then
    echo "OK: gphoto2 ($(command -v "$GPHOTO2"))"
  else
    echo "FAIL: gphoto2 not installed (the relay's USB-PTP transport)" >&2
    rc=1
  fi
  # (4) unit enabled (reboot-survival; live runtime state is the post-reboot rig verify).
  en="$("$SYSTEMCTL" is-enabled "$UNIT_NAME" 2>/dev/null || true)"
  if [ "$en" = "enabled" ]; then
    echo "OK: unit enabled"
  else
    echo "FAIL: unit not enabled (is-enabled=${en:-<none>})" >&2
    rc=1
  fi
  # (5) WiFi link -- the handheld SBC is wireless and the whole topology depends on it. A WIRED box
  #     (the cambox class, which runs the SAME reused relay unit) has no wl* interface and this check
  #     is SKIPPED, never FAILed. Band-agnostic: a 2.4 GHz-only board is fine, we only require a link.
  local net_root wifi ssid _if wlif
  net_root="${BKSHADING_SBC_NET_SYSFS:-/sys/class/net}"
  wifi="$(bkshading_sbc_wifi_link_state "$net_root" 'wl*')"
  case "$wifi" in
    none)
      echo "OK: no wireless interface (wired box, e.g. a cambox) -- WiFi link check skipped"
      ;;
    up)
      ssid=""
      if command -v iw >/dev/null 2>&1; then
        # best-effort SSID for the OK line; never gates. Try each wl* iface until one reports one.
        for _if in "$net_root"/wl*; do
          [ -e "$_if" ] || continue
          ssid="$(bkshading_sbc_wifi_ssid_from_iw "$(iw dev "$(basename "$_if")" link 2>/dev/null || true)")"
          [ -n "$ssid" ] && break
        done
      fi
      if [ -n "$ssid" ]; then
        echo "OK: WiFi link up (SSID: $ssid)"
      else
        echo "OK: WiFi link up"
      fi
      ;;
    *)
      wlif="$(bkshading_sbc_first_wifi_iface "$net_root" 'wl*')"
      echo "FAIL: WiFi link is down (a wl* interface is present but has no up link / carrier) -- join the rig WiFi, e.g.:" >&2
      echo "        nmcli device wifi connect '<RIG_SSID>' password '<PSK>' ifname ${wlif:-wlan0}" >&2
      echo "        (a 2.4 GHz-only board needs a 2.4 GHz SSID on site; band is not asserted here)" >&2
      rc=1
      ;;
  esac
  # (5b) the WiFi is wpa_supplicant's own, roams (bgscan) and heals (issue 808) -- wl* boards only.
  check_wifi_takeover "$wifi" || rc=1

  # (6) the root filesystem is read-only (issue 808 slice B) -- the same first-token reading as
  #     the cambox root_mount_is_readonly. An rw root means the read-only fstab is not live yet.
  local opts mode
  opts="$(read_root_opts)"
  mode="$(ro_root_mount_mode "$opts")"
  case "$mode" in
    ro) echo "OK: root filesystem is read-only (${opts%%,*})" ;;
    rw)
      echo "FAIL: root filesystem is read-WRITE (${opts}) -- reboot after --install (the read-only fstab takes effect at boot)" >&2
      rc=1
      ;;
    *)
      echo "FAIL: could not read the root mount options (findmnt -n -o OPTIONS / = '${opts}')" >&2
      rc=1
      ;;
  esac
  # (6b) the units that would write onto the read-only root are masked (the root rows' rule: every
  #      SBC, wired or WiFi). `is-enabled` prints "masked" (and exits 1) for a masked unit, also for
  #      one the image does not ship (`mask` links it to /dev/null all the same).
  local unit
  for unit in $(bkshading_sbc_masked_units); do
    en="$("$SYSTEMCTL" is-enabled "$unit" 2>/dev/null || true)"
    if [ "$en" = masked ]; then
      echo "OK: $unit masked"
    else
      echo "FAIL: $unit not masked (is-enabled=${en:-<none>}) -- it would write onto the read-only root; re-run --install" >&2
      rc=1
    fi
  done
  # (6c) logrotate keeps its state off the read-only root (the drop-in --install writes)
  if [ -r "$LOGROTATE_DROPIN" ] && [ "$(<"$LOGROTATE_DROPIN")" = "$(bkshading_sbc_logrotate_dropin_content)" ]; then
    echo "OK: logrotate keeps its state in /run ($LOGROTATE_DROPIN)"
  else
    echo "FAIL: $LOGROTATE_DROPIN missing or differs -- logrotate would fail on the read-only root; re-run --install" >&2
    rc=1
  fi
  # (7) issue 808: the RAM journal ships to the venue strih (every SBC, wired or WiFi)
  bkshading_sbc_remote_log_check "$JU_SCRIPT" "$JU_DROPIN" "$JU_BIN" "$SYSTEMCTL" || rc=1
  bkshading_sbc_clock_file_note "$FAKE_HWCLOCK"
  # (8) issue 1556: bluetoothd for the relay's Bluetooth transport + the bond kept by the ro root
  bkshading_sbc_bluetooth_check "$SYSTEMCTL" "$DPKG_QUERY" "$FINDMNT" "$UNIT_DIR" "$PROC_ROOT" || rc=1
  # (9) issue 1556: the USB rescue console (skipped on a board with no USB device controller)
  bkshading_sbc_usb_console_check "$SYSTEMCTL" "$UNIT_DIR" || rc=1
  bkshading_sbc_swap_check "$SWAP_DIR" "$UNIT_DIR" "$SYSTEMCTL" "$SWAPON" || rc=1 # (10) shading#45: swap

  if [ "$rc" -ne 0 ]; then
    cat >&2 <<MSG
bkshading relay NOT fully provisioned on this SBC. Fix:
  scripts/bkshading-provision-sbc.sh --install   # gphoto2 + bluez + relay unit + WiFi roam/heal + read-only root; enable (defer to reboot)
Then deploy the aarch64 bkshading-relay binary to $RELAY_BIN and reboot:
  camera-box: scripts/bkshading-deploy-relay.sh --arch arm64 --host <sbc-ip>
MSG
  else
    echo "OK: bkshading relay fully provisioned on this SBC (live after reboot / already running)."
  fi
  return "$rc"
}

case "$MODE" in
  --install) do_install ;;
  --check) do_check ;;
  --wifi-add) do_wifi_rotate add ;;
  --wifi-drop-old) do_wifi_rotate drop-old ;;
esac
