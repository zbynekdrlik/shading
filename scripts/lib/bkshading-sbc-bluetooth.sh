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
# A third kind of line (shading#45, design 7782210354): the board's own `BKSHADING_RELAY_ID=<id>`, the id
# the relay registers under instead of the hostname (cam4-shading's hostname is handheld-1). --install keeps
# a valid one (the relay's and the service's `valid_relay_id`: 1-64 of [A-Za-z0-9._-]); an invalid or a
# repeated one is dropped with a WARNING, and the relay then registers under the hostname.
# A fourth kind (shading#45 line d): the board's power machine, `BKSHADING_MACHINE_NAME=<name>` and
# `BKSHADING_MACHINE_ADDRESSES=<IPv4,...>`, which the relay reports in GET /api/status when no
# /etc/mediabox/machine.json names one (relay/src/main.rs, relay/src/power.rs `machine_from_env`; live on
# cam3-shading 18.12.2026). --install keeps a valid set (the relay's own rule, bkshading_sbc_relay_env_machine_problem)
# and drops an invalid or repeated one with a WARNING; the id and the transport lines are judged apart.
# A fifth kind (shading#94): `BKSHADING_FOCUS_PEER=<IPv4>`, the one address besides the board itself that may
# use the relay's focus routes (the camera's cambox, where autofocus runs). --install keeps a valid one (the
# relay's own rule, `rig_ipv4`); an invalid or repeated one is dropped with a WARNING, and focus is then
# answered only for the board itself.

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

# bkshading_sbc_relay_env_is_id_line LINE -> rc 0 when LINE carries the board's relay id key
# (`BKSHADING_RELAY_ID`, the key read like bkshading_sbc_relay_env_is_relay_line), whatever its value.
bkshading_sbc_relay_env_is_id_line() {
  local key="${1%%=*}"
  key="${key#"${key%%[![:space:]]*}"}"
  key="${key%"${key##*[![:space:]]}"}"
  [ "$key" = BKSHADING_RELAY_ID ]
}

# bkshading_sbc_relay_id_ok ID -> rc 0 when ID is one the relay announces and the service accepts: 1-64
# characters of [A-Za-z0-9._-] (relay/src/register.rs and service/src/registry.rs `valid_relay_id`;
# ASCII only, so the class is read in the C locale). Pure.
bkshading_sbc_relay_id_ok() {
  local LC_ALL=C
  [ "${#1}" -ge 1 ] && [ "${#1}" -le 64 ] && [[ "$1" =~ ^[A-Za-z0-9._-]+$ ]]
}

# bkshading_sbc_relay_env_id_problem ID_LINES -> the first reason the board's relay id lines (one per line,
# as found) are not a valid set, or nothing (rc 0) when they are (none, or one valid line); rc 1 with the
# reason. The line must be exactly `BKSHADING_RELAY_ID=<id>`: no quotes, no blanks. Pure.
bkshading_sbc_relay_env_id_problem() {
  [ -n "$1" ] || return 0
  if [ "$(printf '%s\n' "$1" | wc -l)" -gt 1 ]; then
    printf 'BKSHADING_RELAY_ID twice (one line per key)\n'
    return 1
  fi
  case "$1" in
    BKSHADING_RELAY_ID=*) bkshading_sbc_relay_id_ok "${1#BKSHADING_RELAY_ID=}" && return 0 ;;
  esac
  printf "'%s' is malformed (the relay id is 1-64 characters of A-Z a-z 0-9 . _ -, as the relay and the service accept it)\n" "$1"
  return 1
}

# bkshading_sbc_relay_env_id_words ID_LINES -> the id the relay registers under, for an OK row: the id of
# a valid line, or `the hostname (no BKSHADING_RELAY_ID line)`. Pure.
bkshading_sbc_relay_env_id_words() {
  if [ -z "$1" ]; then
    printf '%s\n' 'the hostname (no BKSHADING_RELAY_ID line)'
  else
    printf '%s (BKSHADING_RELAY_ID)\n' "${1#BKSHADING_RELAY_ID=}"
  fi
}

# bkshading_sbc_relay_env_is_machine_line LINE -> rc 0 when LINE carries one of the board's power-machine
# keys (`BKSHADING_MACHINE_NAME`, `BKSHADING_MACHINE_ADDRESSES`; the key read like
# bkshading_sbc_relay_env_is_relay_line), whatever its value.
bkshading_sbc_relay_env_is_machine_line() {
  local key="${1%%=*}"
  key="${key#"${key%%[![:space:]]*}"}"
  key="${key%"${key##*[![:space:]]}"}"
  case "$key" in
    BKSHADING_MACHINE_NAME | BKSHADING_MACHINE_ADDRESSES) return 0 ;;
  esac
  return 1
}

# bkshading_sbc_rig_address_ok ADDR -> rc 0 when ADDR is one the relay accepts as a rig address
# (proto/src/rig.rs `rig_address`): a dotted-quad IPv4 exactly as Rust's Ipv4Addr parses it (four decimal
# octets 0-255, no leading zero, no sign, no blank) that is not loopback (127/8), link-local (169.254/16)
# or unspecified (0.0.0.0). Pure.
bkshading_sbc_rig_address_ok() {
  local LC_ALL=C o='(0|[1-9][0-9]{0,2})' a b c d
  [[ "$1" =~ ^$o\.$o\.$o\.$o$ ]] || return 1
  a="${BASH_REMATCH[1]}" b="${BASH_REMATCH[2]}" c="${BASH_REMATCH[3]}" d="${BASH_REMATCH[4]}"
  [ "$a" -le 255 ] && [ "$b" -le 255 ] && [ "$c" -le 255 ] && [ "$d" -le 255 ] || return 1
  [ "$a" != 127 ] || return 1
  [ "$a.$b" != 169.254 ] || return 1
  [ "$1" != 0.0.0.0 ]
}

# bkshading_sbc_trim TEXT -> TEXT without leading and trailing blanks (Rust's str::trim, for ASCII; a
# Unicode blank such as NBSP the relay would trim stays, so such a line is dropped with a WARNING: the
# safe direction). Pure.
bkshading_sbc_trim() {
  local t="$1"
  t="${t#"${t%%[![:space:]]*}"}"
  printf '%s\n' "${t%"${t##*[![:space:]]}"}"
}

# bkshading_sbc_machine_addresses VALUE -> VALUE's addresses one per line, as the relay splits them
# (power.rs `machine_from_env`: split on `,`, each trimmed, empty items skipped). Pure.
bkshading_sbc_machine_addresses() {
  local item
  local -a items
  IFS=, read -r -a items <<<"$1,"
  for item in "${items[@]}"; do
    item="$(bkshading_sbc_trim "$item")"
    [ -z "$item" ] || printf '%s\n' "$item"
  done
}

# bkshading_sbc_relay_env_machine_problem MACHINE_LINES -> the first reason the board's power-machine lines
# (one per line, as found) are not a set the relay accepts, or nothing (rc 0) when they are (none, or a
# valid name with or without valid addresses); rc 1 with the reason. The relay's rule: the name non-empty
# after a trim; every address a bkshading_sbc_rig_address_ok one; a line of addresses without a name is
# refused (the relay ignores it). Each line must begin with its key and `=`, and a value with a quote, a
# backslash or a `$` is refused: systemd's EnvironmentFile rewrites those (unquoting, escapes, $VAR), so the relay would read another value.
# One line per key. Pure.
bkshading_sbc_relay_env_machine_problem() {
  local line key value addr seen="" name=0 addrs=""
  [ -n "$1" ] || return 0
  while IFS= read -r line; do
    key="${line%%=*}"
    value="${line#*=}"
    case "$line" in
      BKSHADING_MACHINE_NAME=* | BKSHADING_MACHINE_ADDRESSES=*) ;;
      *)
        printf "'%s' is malformed (the line must begin with its key and '=')\n" "$line"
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
    case "$value" in
      *[\"\'\\\$]*)
        printf "'%s' is malformed (no quotes, backslashes or \$: systemd would change the value the relay reads)\n" "$line"
        return 1
        ;;
    esac
    if [ "$key" = BKSHADING_MACHINE_NAME ]; then
      if [ -z "$(bkshading_sbc_trim "$value")" ]; then
        printf "'%s' is malformed (the machine name is empty)\n" "$line"
        return 1
      fi
      name=1
    else
      addrs="$line"
      while IFS= read -r addr; do
        [ -n "$addr" ] || continue
        if ! bkshading_sbc_rig_address_ok "$addr"; then
          printf "'%s' is malformed ('%s' is not a rig IPv4 address: the relay takes dotted-quad IPv4, never loopback, link-local or 0.0.0.0)\n" "$line" "$addr"
          return 1
        fi
      done <<<"$(bkshading_sbc_machine_addresses "$value")"
    fi
  done <<<"$1"
  if [ "$name" = 0 ] && [ -n "$addrs" ]; then
    printf 'BKSHADING_MACHINE_ADDRESSES without a BKSHADING_MACHINE_NAME line (the relay ignores it)\n'
    return 1
  fi
}

# bkshading_sbc_relay_env_machine_ordered MACHINE_LINES -> a valid set's lines in their written order:
# the name, then the addresses. Pure.
bkshading_sbc_relay_env_machine_ordered() {
  local line
  while IFS= read -r line; do
    case "$line" in BKSHADING_MACHINE_NAME=*) printf '%s\n' "$line" ;; esac
  done <<<"$1"
  while IFS= read -r line; do
    case "$line" in BKSHADING_MACHINE_ADDRESSES=*) printf '%s\n' "$line" ;; esac
  done <<<"$1"
}

# bkshading_sbc_relay_env_machine_words MACHINE_LINES -> the machine of a valid set for an OK row:
# `<name> (<addr>, ...)`, `<name> (no addresses)`, or `none (no BKSHADING_MACHINE_NAME line)`. Pure.
bkshading_sbc_relay_env_machine_words() {
  local line name="" list=""
  while IFS= read -r line; do
    case "$line" in
      BKSHADING_MACHINE_NAME=*) name="$(bkshading_sbc_trim "${line#*=}")" ;;
      BKSHADING_MACHINE_ADDRESSES=*) list="$(bkshading_sbc_machine_addresses "${line#*=}" | paste -sd, - | sed 's/,/, /g')" ;;
    esac
  done <<<"$1"
  if [ -z "$name" ]; then
    printf '%s\n' 'none (no BKSHADING_MACHINE_NAME line)'
  else
    printf '%s (%s)\n' "$name" "${list:-no addresses}"
  fi
}

# bkshading_sbc_relay_env_is_focus_line LINE -> rc 0 when LINE carries the focus peer key
# (`BKSHADING_FOCUS_PEER`, the key read like bkshading_sbc_relay_env_is_relay_line), whatever its value.
bkshading_sbc_relay_env_is_focus_line() {
  [ "$(bkshading_sbc_trim "${1%%=*}")" = BKSHADING_FOCUS_PEER ]
}

# bkshading_sbc_relay_env_focus_problem FOCUS_LINES -> the first reason the board's focus peer lines (one
# per line, as found) are not a valid set, or nothing (rc 0) when they are (none, or one valid line); rc 1
# with the reason. The line must be exactly `BKSHADING_FOCUS_PEER=<IPv4>`: no quotes, no blanks. Pure.
bkshading_sbc_relay_env_focus_problem() {
  [ -n "$1" ] || return 0
  if [ "$(printf '%s\n' "$1" | wc -l)" -gt 1 ]; then
    printf 'BKSHADING_FOCUS_PEER twice (one line per key)\n'
    return 1
  fi
  case "$1" in
    BKSHADING_FOCUS_PEER=*) bkshading_sbc_rig_address_ok "${1#BKSHADING_FOCUS_PEER=}" && return 0 ;;
  esac
  printf "'%s' is malformed (the focus peer is one dotted-quad IPv4, never loopback, link-local or 0.0.0.0)\n" "$1"
  return 1
}

# bkshading_sbc_relay_env_focus_words FOCUS_LINES -> who may use the focus routes, for an OK row: the
# address of a valid line, or `the board itself only (no BKSHADING_FOCUS_PEER line)`. Pure.
bkshading_sbc_relay_env_focus_words() {
  if [ -z "$1" ]; then
    printf '%s\n' 'the board itself only (no BKSHADING_FOCUS_PEER line)'
  else
    printf 'the board itself and %s (BKSHADING_FOCUS_PEER)\n' "${1#BKSHADING_FOCUS_PEER=}"
  fi
}

# bkshading_sbc_relay_env_split TEXT -> TEXT's lines, each prefixed `relay|` (one of the relay's keys),
# `id|` (the board's relay id), `machine|` (the board's power machine), `focus|` (the board's focus peer)
# or `cbx|` (any other line:
# camera-box's, or one nobody owns), in file order. Pure.
bkshading_sbc_relay_env_split() {
  local line
  while IFS= read -r line || [ -n "$line" ]; do
    if bkshading_sbc_relay_env_is_relay_line "$line"; then
      printf 'relay|%s\n' "$line"
    elif bkshading_sbc_relay_env_is_id_line "$line"; then
      printf 'id|%s\n' "$line"
    elif bkshading_sbc_relay_env_is_machine_line "$line"; then
      printf 'machine|%s\n' "$line"
    elif bkshading_sbc_relay_env_is_focus_line "$line"; then
      printf 'focus|%s\n' "$line"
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
# that carry PREFIX (`relay`, `id`, `machine`, `focus` or `cbx`), the prefix removed. Pure.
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

# bkshading_sbc_relay_env_install PATH -> write PATH = camera-box's lines + the board's relay id line, its
# power-machine lines (name, then addresses), its focus peer line and the relay's own lines found in the
# current PATH, each kept when valid (temp file + rename, 0644): each set is judged apart, a bad one never
# drops another. An invalid set and every line that is none of these kinds is dropped, each named on
# stderr. rc 1 on a write failure.
bkshading_sbc_relay_env_install() {
  local path="$1" old="" split relay id machine focus foreign why line
  local kept="" kept_id="" kept_machine="" kept_focus=""
  [ ! -r "$path" ] || old="$(<"$path")"
  split="$(bkshading_sbc_relay_env_split "$old")"
  relay="$(bkshading_sbc_relay_env_lines relay "$split")"
  id="$(bkshading_sbc_relay_env_lines id "$split")"
  machine="$(bkshading_sbc_relay_env_lines machine "$split")"
  focus="$(bkshading_sbc_relay_env_lines focus "$split")"
  foreign="$(bkshading_sbc_relay_env_foreign_lines "$(bkshading_sbc_relay_env_lines cbx "$split")")"
  while IFS= read -r line; do
    [ -z "$line" ] || echo "  NOTE: dropped a line of $path that is not camera-box's or the relay's: '$line'" >&2
  done <<<"$foreign"
  if why="$(bkshading_sbc_relay_env_id_problem "$id")"; then
    kept_id="$id"
  else
    echo "  WARNING: $path: $why -- dropped the relay id, the relay registers under the hostname after the reboot" >&2
    while IFS= read -r line; do
      echo "  WARNING: dropped '$line' (write a valid BKSHADING_RELAY_ID line back by hand if the board needs its own id)" >&2
    done <<<"$id"
  fi
  if why="$(bkshading_sbc_relay_env_machine_problem "$machine")"; then
    kept_machine="$(bkshading_sbc_relay_env_machine_ordered "$machine")"
  else
    echo "  WARNING: $path: $why -- dropped the power-machine lines, the relay names no machine from relay.env after the reboot" >&2
    while IFS= read -r line; do
      echo "  WARNING: dropped '$line' (write valid BKSHADING_MACHINE_NAME / BKSHADING_MACHINE_ADDRESSES lines back by hand if the board needs them)" >&2
    done <<<"$machine"
  fi
  if why="$(bkshading_sbc_relay_env_focus_problem "$focus")"; then
    kept_focus="$focus"
  else
    echo "  WARNING: $path: $why -- dropped the focus peer, the relay answers focus only for the board itself after the reboot" >&2
    while IFS= read -r line; do
      echo "  WARNING: dropped '$line' (write a valid BKSHADING_FOCUS_PEER line back by hand if autofocus runs on another box)" >&2
    done <<<"$focus"
  fi
  if why="$(bkshading_sbc_relay_env_problem "$relay")"; then
    kept="$relay"
  else
    echo "  WARNING: $path: $why -- dropped the relay's own lines, the Orange runs on USB-C after the reboot" >&2
    while IFS= read -r line; do
      echo "  WARNING: dropped '$line' (switch the transport again from the shading panel)" >&2
    done <<<"$relay"
  fi
  mkdir -p "$(dirname "$path")" || return 1
  { bkshading_sbc_relay_env_text && { [ -z "$kept_id" ] || printf '%s\n' "$kept_id"; } \
    && { [ -z "$kept_machine" ] || printf '%s\n' "$kept_machine"; } \
    && { [ -z "$kept_focus" ] || printf '%s\n' "$kept_focus"; } \
    && { [ -z "$kept" ] || printf '%s\n' "$kept"; }; } >"$path.new" \
    && chmod 0644 "$path.new" && mv -f "$path.new" "$path" \
    || { rm -f "$path.new"; echo "ERROR: could not write $path" >&2; return 1; }
  echo "  wrote $path (the relay registers with $(bkshading_sbc_register_url) as $(bkshading_sbc_relay_env_id_words "$kept_id"); the power machine: $(bkshading_sbc_relay_env_machine_words "$kept_machine"); focus for: $(bkshading_sbc_relay_env_focus_words "$kept_focus"); the relay's own lines: $(bkshading_sbc_relay_env_words "$kept"))"
}

# bkshading_sbc_relay_env_check PATH -> one OK row (naming the relay id, the power machine, the focus peer and the relay's
# own lines), or a FAIL row per gap on stderr; rc 1 on any FAIL. camera-box's lines are graded byte for byte,
# the others against the contract.
bkshading_sbc_relay_env_check() {
  local path="$1" text split cbx relay id machine focus foreign why line fail=0
  if [ ! -r "$path" ]; then
    echo "FAIL: $path missing or differs (the relay would not announce itself to the shading service) -- re-run --install" >&2
    return 1
  fi
  text="$(<"$path")"
  split="$(bkshading_sbc_relay_env_split "$text")"
  cbx="$(bkshading_sbc_relay_env_lines cbx "$split")"
  relay="$(bkshading_sbc_relay_env_lines relay "$split")"
  id="$(bkshading_sbc_relay_env_lines id "$split")"
  machine="$(bkshading_sbc_relay_env_lines machine "$split")"
  focus="$(bkshading_sbc_relay_env_lines focus "$split")"
  if [ "$cbx" != "$(bkshading_sbc_relay_env_text)" ]; then
    echo "FAIL: $path missing or differs (the relay would not announce itself to the shading service) -- re-run --install" >&2
    foreign="$(bkshading_sbc_relay_env_foreign_lines "$cbx")"
    while IFS= read -r line; do
      [ -z "$line" ] || echo "      not camera-box's line and not the relay's: '$line'" >&2
    done <<<"$foreign"
    fail=1
  fi
  if ! why="$(bkshading_sbc_relay_env_id_problem "$id")"; then
    echo "FAIL: $path: the relay id: $why -- fix the line by hand, or re-run --install (drops it: the relay registers under the hostname)" >&2
    fail=1
  fi
  if ! why="$(bkshading_sbc_relay_env_machine_problem "$machine")"; then
    echo "FAIL: $path: the power machine: $why -- fix the lines by hand, or re-run --install (drops them: no machine from relay.env)" >&2
    fail=1
  fi
  if ! why="$(bkshading_sbc_relay_env_focus_problem "$focus")"; then
    echo "FAIL: $path: the focus peer: $why -- fix the line by hand, or re-run --install (drops it: focus only for the board itself)" >&2
    fail=1
  fi
  if ! why="$(bkshading_sbc_relay_env_problem "$relay")"; then
    echo "FAIL: $path: the relay's own lines: $why -- switch the transport again from the shading panel, or re-run --install (drops them: USB-C)" >&2
    fail=1
  fi
  [ "$fail" = 0 ] || return 1
  echo "OK: $path registers the relay with $(bkshading_sbc_register_url) as $(bkshading_sbc_relay_env_id_words "$id"); the power machine: $(bkshading_sbc_relay_env_machine_words "$machine"); focus for: $(bkshading_sbc_relay_env_focus_words "$focus"); the relay's own lines: $(bkshading_sbc_relay_env_words "$relay")"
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

# Debian's bluetooth.service has ProtectSystem=strict + StateDirectory=bluetooth: systemd gives bluetoothd a
# private mount namespace and bind-mounts /var/lib/bluetooth into it at START, with the root's ro flag of
# that moment. Every boot starts it on the read-only root, so the relay's `mount -o remount,rw /` window
# never reaches that mount and the pairing ends BondNotStored (`store_services() ... Failed to create
# file`; shading#45, live cam3-shading 15.12. and cam4-shading 16.12.2026). The first drop-in
# (`ProtectSystem=full`) kept the namespace and with it the read-only StateDirectory mount: inside it
# `findmnt /var/lib/bluetooth` read `ro,nosuid`. So the drop-in removes the namespace altogether
# (design 7782210354, approach 1): every key of bluez's unit that gives it a mount namespace is reset
# (upstream bluetooth.service 5.82, the Debian trixie package: ProtectHome, ProtectSystem, PrivateTmp,
# ProtectKernelTunables, ProtectControlGroups -- each alone keeps the namespace), and StateDirectory is
# then the plain host path the rw window reaches. The board's root is read-only anyway; the sandbox is
# given up on a single-purpose appliance. A bluez that adds another such key shows in --check's probe. A write probe from the host passes either way; only
# bluetoothd's own mount namespace (--check: the same as PID 1's) proves it.
bkshading_sbc_bluetooth_dropin_path() { printf '%s\n' bluetooth.service.d/bkshading-bond-storage.conf; }
bkshading_sbc_bluetooth_dropin_text() {
  printf '%s\n' '[Service]' 'ProtectSystem=no' 'ProtectHome=no' 'PrivateTmp=no' 'ProtectKernelTunables=no' \
    'ProtectControlGroups=no'
}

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
    echo "  wrote $dropin (no private mount namespace for bluetoothd: it stores a bond in the relay's rw window; active from the next boot, bluetoothd is not restarted)"
  fi
  "$systemctl" enable "$unit" || { echo "ERROR: systemctl enable $unit failed" >&2; return 1; }
  echo "  enabled $unit (NOT started -- reboot to take effect; the relay pairs through it)"
}

# bkshading_sbc_bluetooth_ns_row SYSTEMCTL PROC -> the live half of row (8) (shading#45): bluetoothd runs
# (MainPID of bluetooth.service) in the HOST's mount namespace (`readlink PROC/<pid>/ns/mnt` = PID 1's),
# so a pairing in the relay's rw window can store its bond. An OK row, or a FAIL row on stderr + rc 1:
# bluetoothd not running, its namespace unreadable (--check runs as root), or its own namespace (the
# drop-in is not active yet: reboot after --install). PROC is /proc, a fake tree in the tests.
bkshading_sbc_bluetooth_ns_row() {
  local systemctl="$1" proc="$2" unit pid own init
  unit="$(bkshading_sbc_bluetooth_unit)"
  pid="$("$systemctl" show -p MainPID --value "$unit" 2>/dev/null || true)"
  if ! [[ "$pid" =~ ^[0-9]+$ ]] || [ "$pid" = 0 ]; then
    echo "FAIL: bluetoothd is not running ($unit MainPID=${pid:-<none>}) -- the relay's Bluetooth needs it; reboot (the unit is enabled)" >&2
    return 1
  fi
  own="$(readlink "$proc/$pid/ns/mnt" 2>/dev/null || true)"
  init="$(readlink "$proc/1/ns/mnt" 2>/dev/null || true)"
  if [ -z "$own" ] || [ -z "$init" ]; then
    echo "FAIL: cannot read the mount namespace of bluetoothd (pid $pid) or PID 1 under $proc -- run --check as root" >&2
    return 1
  fi
  if [ "$own" != "$init" ]; then
    echo "FAIL: bluetoothd (pid $pid) runs in its own mount namespace ($own, PID 1: $init): a pairing cannot store its bond -- reboot after --install" >&2
    return 1
  fi
  echo "OK: bluetoothd (pid $pid) shares the host's mount namespace (a pairing stores its bond in the relay's rw window)"
}

# bkshading_sbc_bluetooth_check SYSTEMCTL DPKG_QUERY FINDMNT UNIT_DIR PROC -> an OK row, or a FAIL row on
# stderr, for each of: bluez installed, bluetooth.service enabled, the bond-storage drop-in
# byte-identical, bluetoothd running in the host's mount namespace (bkshading_sbc_bluetooth_ns_row), the
# mount holding /var/lib/bluetooth (`findmnt --target`) keeps a bond across a reboot. rc 1 on any FAIL.
bkshading_sbc_bluetooth_check() {
  local systemctl="$1" dpkg="$2" findmnt="$3" dropin="$4/" proc="$5" pkg unit dir en fs fail=0
  dropin+="$(bkshading_sbc_bluetooth_dropin_path)"
  pkg="$(bkshading_sbc_bluez_package)"
  unit="$(bkshading_sbc_bluetooth_unit)"
  dir="$(bkshading_sbc_bluetooth_state_dir)"
  local bluez=1
  if bkshading_sbc_bluez_installed "$dpkg"; then
    echo "OK: $pkg installed (bluetoothd, for the relay's Bluetooth transport)"
  else
    echo "FAIL: $pkg not installed (the relay's Bluetooth transport needs bluetoothd) -- re-run --install" >&2
    fail=1 bluez=0
  fi
  en="$("$systemctl" is-enabled "$unit" 2>/dev/null || true)"
  if [ "$en" = enabled ]; then
    echo "OK: $unit enabled"
  else
    echo "FAIL: $unit not enabled (is-enabled=${en:-<none>}) -- re-run --install" >&2
    fail=1
  fi
  if [ "$(cat "$dropin" 2>/dev/null || true)" = "$(bkshading_sbc_bluetooth_dropin_text)" ]; then
    echo "OK: $dropin (no private mount namespace for bluetoothd)"
  else
    echo "FAIL: $dropin missing or differs (bluetoothd could not store the camera's bond) -- re-run --install" >&2
    fail=1
  fi
  # no bluez = no bluetoothd: the package row already FAILed, no second FAIL for the same cause
  [ "$bluez" = 0 ] || bkshading_sbc_bluetooth_ns_row "$systemctl" "$proc" || fail=1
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
