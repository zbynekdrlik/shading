#!/usr/bin/env bash
# airuleset:script-ok source-only lib (defines functions, no top-level statements that run anything);
# sourced by scripts/bkshading-provision-sbc.sh, which carries set -euo pipefail itself -- a `set -e`
# here would change the caller's shell options (the scripts/lib convention).
#
# scripts/lib/bkshading-sbc-bluetooth.sh -- issue 1556: the handheld Orange's Bluetooth transport, the
# camera-box side of shading v0.2.24 (shading issue 45; tests/fixtures/shading_pinned_rest/CONTRACT.md,
# "Bluetooth from the panel").
#
# WHY: on a gimbal handheld the gimbal holds the camera's USB-C, so the relay drives the camera over
# Bluetooth LE (owner exception 14.12.2026). Since v0.2.24 the operator switches the Orange between USB-C
# and Bluetooth and pairs the camera from the shading panel. The relay then writes
# `BKSHADING_TRANSPORT=rest|ble` and `BKSHADING_BLE_ADDRESS=<MAC>` into /etc/bkshading/relay.env ITSELF
# (the first line of a key replaced in place, duplicates dropped, a missing key appended, every other line
# byte for byte) and exits 75 for systemd's Restart=on-failure. So relay.env has two writers:
#   - camera-box's lines = bkshading_sbc_relay_env_text (bkshading-sbc-runtime.sh), graded byte for byte;
#   - the relay's own two lines, optional, validated strictly against the contract: the transport is
#     `rest` or `ble`, the address `AA:BB:CC:DD:EE:FF` in upper-case hex (what the relay writes), no key
#     twice, and `ble` only with an address (the relay refuses to start without one).
# --install rewrites camera-box's lines and keeps a VALID set of the relay's lines (a blind rewrite put
# the Orange back on USB-C and dropped its paired camera); an invalid set is dropped, named on stderr.

# bkshading_sbc_relay_env_is_relay_line LINE -> rc 0 when LINE carries one of the relay's own keys, whatever
# its value (the key = the text before the first `=`, trimmed: the relay's own reading of the file).
bkshading_sbc_relay_env_is_relay_line() {
  local key="${1%%=*}"
  key="${key#"${key%%[![:space:]]*}"}"
  key="${key%"${key##*[![:space:]]}"}"
  case "$key" in
    BKSHADING_TRANSPORT | BKSHADING_BLE_ADDRESS) return 0 ;;
  esac
  return 1
}

# bkshading_sbc_relay_env_split TEXT -> TEXT's lines, each prefixed `relay|` (one of the relay's keys) or
# `cbx|` (any other line: camera-box's, or one nobody owns), in file order. Pure.
bkshading_sbc_relay_env_split() {
  local line
  while IFS= read -r line || [ -n "$line" ]; do
    if bkshading_sbc_relay_env_is_relay_line "$line"; then
      printf 'relay|%s\n' "$line"
    else
      printf 'cbx|%s\n' "$line"
    fi
  done <<<"$1"
}

# bkshading_sbc_relay_env_problem RELAY_LINES -> the first reason the relay's lines (one per line, as
# found) are not a valid set, or nothing (rc 0) when they are; rc 1 with the reason. Pure.
bkshading_sbc_relay_env_problem() {
  local line key seen="" ble=0 addr=0 hex='[0123456789ABCDEF][0123456789ABCDEF]'
  [ -n "$1" ] || return 0
  while IFS= read -r line; do
    key="${line%%=*}"
    # shellcheck disable=SC2254 # $hex is a bracket glob on purpose (one upper-case hex digit pair)
    case "$line" in
      BKSHADING_TRANSPORT=rest) ;;
      BKSHADING_TRANSPORT=ble) ble=1 ;;
      BKSHADING_BLE_ADDRESS=$hex:$hex:$hex:$hex:$hex:$hex) addr=1 ;;
      *)
        printf "'%s' is malformed (the contract: BKSHADING_TRANSPORT=rest|ble, BKSHADING_BLE_ADDRESS=AA:BB:CC:DD:EE:FF in upper-case hex)\n" "$line"
        return 1
        ;;
    esac
    case " $seen " in
      *" $key "*)
        printf '%s twice (one line per key)\n' "$key"
        return 1
        ;;
    esac
    seen="$seen $key"
  done <<<"$1"
  if [ "$ble" = 1 ] && [ "$addr" = 0 ]; then
    printf 'BKSHADING_TRANSPORT=ble without a BKSHADING_BLE_ADDRESS line (the relay refuses to start)\n'
    return 1
  fi
}

# bkshading_sbc_relay_env_lines PREFIX SPLIT -> the lines of SPLIT (bkshading_sbc_relay_env_split output)
# that carry PREFIX (`relay` or `cbx`), the prefix removed. Pure.
bkshading_sbc_relay_env_lines() {
  local line
  while IFS= read -r line; do
    case "$line" in
      "$1|"*) printf '%s\n' "${line#"$1|"}" ;;
    esac
  done <<<"$2"
}

# bkshading_sbc_relay_env_foreign_lines CBX_LINES -> the lines of CBX_LINES that are not camera-box's own
# (not a line of bkshading_sbc_relay_env_text), in file order. Pure.
bkshading_sbc_relay_env_foreign_lines() {
  local line want
  want="$(bkshading_sbc_relay_env_text)"
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    grep -qxF -- "$line" <<<"$want" || printf '%s\n' "$line"
  done <<<"$1"
}

# bkshading_sbc_relay_env_words RELAY_LINES -> the relay's lines on one line, space-separated, or `none
# (USB-C, the default)`. Pure.
bkshading_sbc_relay_env_words() {
  if [ -z "$1" ]; then
    printf '%s\n' 'none (USB-C, the default)'
  else
    printf '%s\n' "$(printf '%s' "$1" | tr '\n' ' ')"
  fi
}

# bkshading_sbc_relay_env_install PATH -> write PATH = camera-box's lines + the relay's own lines found in
# the current PATH when they are a valid set (temp file + rename, 0644). An invalid set and every line
# that is neither camera-box's nor the relay's is dropped, each named on stderr. rc 1 on a write failure.
bkshading_sbc_relay_env_install() {
  local path="$1" old="" split relay foreign why line kept=""
  [ ! -r "$path" ] || old="$(<"$path")"
  split="$(bkshading_sbc_relay_env_split "$old")"
  relay="$(bkshading_sbc_relay_env_lines relay "$split")"
  foreign="$(bkshading_sbc_relay_env_foreign_lines "$(bkshading_sbc_relay_env_lines cbx "$split")")"
  while IFS= read -r line; do
    [ -z "$line" ] || echo "  NOTE: dropped a line of $path that is not camera-box's or the relay's: '$line'" >&2
  done <<<"$foreign"
  if why="$(bkshading_sbc_relay_env_problem "$relay")"; then
    kept="$relay"
  else
    echo "  WARNING: $path: $why -- dropped the relay's own lines, the Orange runs on USB-C after the reboot" >&2
    while IFS= read -r line; do
      echo "  WARNING: dropped '$line' (switch the transport again from the shading panel)" >&2
    done <<<"$relay"
  fi
  mkdir -p "$(dirname "$path")" || return 1
  { bkshading_sbc_relay_env_text && { [ -z "$kept" ] || printf '%s\n' "$kept"; }; } >"$path.new" \
    && chmod 0644 "$path.new" && mv -f "$path.new" "$path" \
    || { rm -f "$path.new"; echo "ERROR: could not write $path" >&2; return 1; }
  echo "  wrote $path (the relay registers with $(bkshading_sbc_register_url); the relay's own lines: $(bkshading_sbc_relay_env_words "$kept"))"
}

# bkshading_sbc_relay_env_check PATH -> one OK row (naming the relay's own lines), or a FAIL row per gap on
# stderr; rc 1 on any FAIL. camera-box's lines are graded byte for byte, the relay's against the contract.
bkshading_sbc_relay_env_check() {
  local path="$1" text split cbx relay foreign why line fail=0
  if [ ! -r "$path" ]; then
    echo "FAIL: $path missing or differs (the relay would not announce itself to the shading service) -- re-run --install" >&2
    return 1
  fi
  text="$(<"$path")"
  split="$(bkshading_sbc_relay_env_split "$text")"
  cbx="$(bkshading_sbc_relay_env_lines cbx "$split")"
  relay="$(bkshading_sbc_relay_env_lines relay "$split")"
  if [ "$cbx" != "$(bkshading_sbc_relay_env_text)" ]; then
    echo "FAIL: $path missing or differs (the relay would not announce itself to the shading service) -- re-run --install" >&2
    foreign="$(bkshading_sbc_relay_env_foreign_lines "$cbx")"
    while IFS= read -r line; do
      [ -z "$line" ] || echo "      not camera-box's line and not the relay's: '$line'" >&2
    done <<<"$foreign"
    fail=1
  fi
  if ! why="$(bkshading_sbc_relay_env_problem "$relay")"; then
    echo "FAIL: $path: the relay's own lines: $why -- switch the transport again from the shading panel, or re-run --install (drops them: USB-C)" >&2
    fail=1
  fi
  [ "$fail" = 0 ] || return 1
  echo "OK: $path registers the relay with $(bkshading_sbc_register_url); the relay's own lines: $(bkshading_sbc_relay_env_words "$relay")"
}

# --- bluetoothd on the board + the bond on the read-only root (issue 1556) ---
# The relay talks to bluetoothd over the system D-Bus (its libdbus is vendored, no libdbus package), so
# the board needs the `bluez` package and bluetooth.service enabled. The relay pairs inside its OWN rw
# window (remount rw, BlueZ writes the long term key to /var/lib/bluetooth/<adapter>/<camera>/info, remount
# ro; shading .claude/rules/bkshading.md "Bond on a read-only root"), so the bond lives on the root itself
# and the read-only root keeps it. /var/lib/bluetooth must therefore never be a tmpfs or an overlay (the
# bond would die at the reboot), and camera-box never snapshots or restores it. Neither camera-box nor the
# relay restarts bluetoothd (a bond held only in memory would be gone); --install only enables the unit.
bkshading_sbc_bluez_package() { printf '%s\n' bluez; }
bkshading_sbc_bluetooth_unit() { printf '%s\n' bluetooth.service; }
bkshading_sbc_bluetooth_state_dir() { printf '%s\n' /var/lib/bluetooth; }

# Debian's bluetooth.service has ProtectSystem=strict: bluetoothd then holds its own read-only bind mount
# of /var/lib/bluetooth in a private mount namespace, which the relay's `mount -o remount,rw /` window
# never reaches, so the pairing ends BondNotStored (shading#45, live-proven on cam3-shading 15.12.2026).
# `full` keeps /usr, /boot and /etc read-only for it but gives /var no mount of its own. A write probe from
# the host passes either way; only one inside bluetoothd's namespace (`nsenter -t <pid> -m`) proves it.
bkshading_sbc_bluetooth_dropin_path() { printf '%s\n' bluetooth.service.d/bkshading-bond-storage.conf; }
bkshading_sbc_bluetooth_dropin_text() { printf '%s\n' '[Service]' 'ProtectSystem=full'; }

# bkshading_sbc_bluez_installed DPKG_QUERY -> rc 0 when dpkg says the bluez package is installed.
bkshading_sbc_bluez_installed() {
  # shellcheck disable=SC2016 # ${db:Status-Status} is dpkg-query's own field syntax, not a shell expansion
  [ "$("$1" -W -f='${db:Status-Status}' "$(bkshading_sbc_bluez_package)" 2>/dev/null || true)" = installed ]
}

# bkshading_sbc_bt_state_fs_ok FSTYPE -> rc 0 when a filesystem of FSTYPE keeps a bond across a reboot (the
# root's own ext4/f2fs/...), rc 1 for a RAM or overlay filesystem, or nothing read. Pure.
bkshading_sbc_bt_state_fs_ok() {
  case "${1:-}" in
    "" | tmpfs | ramfs | overlay | overlayfs | aufs) return 1 ;;
  esac
  return 0
}

# bkshading_sbc_bluetooth_install APT_GET SYSTEMCTL DPKG_QUERY UNIT_DIR -> install bluez when dpkg says it is
# missing (and check it is there after apt), write the bond-storage drop-in under UNIT_DIR, then enable
# bluetooth.service (enable-only, never started: the caller's daemon-reload and the reboot load the
# drop-in). rc 1 + a named stderr line on a failure. The caller runs it in its rw window, before any board
# file is written.
bkshading_sbc_bluetooth_install() {
  local apt_get="$1" systemctl="$2" dpkg="$3" dropin="$4/" pkg unit
  dropin+="$(bkshading_sbc_bluetooth_dropin_path)"
  pkg="$(bkshading_sbc_bluez_package)"
  unit="$(bkshading_sbc_bluetooth_unit)"
  if bkshading_sbc_bluez_installed "$dpkg"; then
    echo "  $pkg already installed (bluetoothd, for the relay's Bluetooth transport)"
  else
    echo "  installing $pkg (bluetoothd, for the relay's Bluetooth transport) via apt ..."
    "$apt_get" update -qq || { echo "ERROR: apt-get update failed -- $pkg is not installed" >&2; return 1; }
    "$apt_get" install -y -qq "$pkg" || { echo "ERROR: apt-get install $pkg failed" >&2; return 1; }
    bkshading_sbc_bluez_installed "$dpkg" \
      || { echo "ERROR: $pkg still not installed after apt-get install (dpkg-query)" >&2; return 1; }
  fi
  if [ "$(cat "$dropin" 2>/dev/null || true)" = "$(bkshading_sbc_bluetooth_dropin_text)" ]; then
    echo "  $dropin already in place"
  else
    # `mv -T`: a directory in the file's place is an error, never a file moved into it
    { mkdir -p "${dropin%/*}" && bkshading_sbc_bluetooth_dropin_text >"$dropin.new" \
      && chmod 0644 "$dropin.new" && mv -fT "$dropin.new" "$dropin"; } \
      || { rm -f "$dropin.new"; echo "ERROR: could not write $dropin" >&2; return 1; }
    echo "  wrote $dropin (ProtectSystem=full: bluetoothd can store a bond in the relay's rw window)"
  fi
  "$systemctl" enable "$unit" || { echo "ERROR: systemctl enable $unit failed" >&2; return 1; }
  echo "  enabled $unit (NOT started -- reboot to take effect; the relay pairs through it)"
}

# bkshading_sbc_bluetooth_check SYSTEMCTL DPKG_QUERY FINDMNT UNIT_DIR -> an OK row, or a FAIL row on stderr,
# for each of: bluez installed, bluetooth.service enabled, the bond-storage drop-in byte-identical, the
# mount holding /var/lib/bluetooth (`findmnt --target`)
# keeps a bond across a reboot. rc 1 on any FAIL. bluetoothd's ACTIVE state is not graded (enable-only; the
# relay's RelayState.bluetooth.supported shows it live).
bkshading_sbc_bluetooth_check() {
  local systemctl="$1" dpkg="$2" findmnt="$3" dropin="$4/" pkg unit dir en fs fail=0
  dropin+="$(bkshading_sbc_bluetooth_dropin_path)"
  pkg="$(bkshading_sbc_bluez_package)"
  unit="$(bkshading_sbc_bluetooth_unit)"
  dir="$(bkshading_sbc_bluetooth_state_dir)"
  if bkshading_sbc_bluez_installed "$dpkg"; then
    echo "OK: $pkg installed (bluetoothd, for the relay's Bluetooth transport)"
  else
    echo "FAIL: $pkg not installed (the relay's Bluetooth transport needs bluetoothd) -- re-run --install" >&2
    fail=1
  fi
  en="$("$systemctl" is-enabled "$unit" 2>/dev/null || true)"
  if [ "$en" = enabled ]; then
    echo "OK: $unit enabled"
  else
    echo "FAIL: $unit not enabled (is-enabled=${en:-<none>}) -- re-run --install" >&2
    fail=1
  fi
  if [ "$(cat "$dropin" 2>/dev/null || true)" = "$(bkshading_sbc_bluetooth_dropin_text)" ]; then
    echo "OK: $dropin (bluetoothd can store a bond in the relay's rw window)"
  else
    echo "FAIL: $dropin missing or differs (bluetoothd could not store the camera's bond) -- re-run --install" >&2
    fail=1
  fi
  fs="$("$findmnt" -n -o FSTYPE --target "$dir" 2>/dev/null || true)"
  if bkshading_sbc_bt_state_fs_ok "$fs"; then
    echo "OK: $dir is on $fs (a Bluetooth bond the relay pairs survives the reboot)"
  elif [ -z "$fs" ]; then
    echo "FAIL: $dir cannot be read (findmnt --target answered nothing; bluez creates it) -- re-run --install" >&2
    fail=1
  else
    echo "FAIL: $dir is on a $fs mount -- the camera's Bluetooth bond would die at the reboot; it stays on" >&2
    echo "      the read-only root (the relay pairs in its own rw window), never a tmpfs or an overlay" >&2
    fail=1
  fi
  return "$fail"
}
