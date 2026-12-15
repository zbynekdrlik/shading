#!/usr/bin/env bash
# scripts/lib/bkshading-sbc-wifi-rotate.sh — the handheld SBC's WiFi rotate (issue 1595): a new rig
# WiFi password reaches the shading boards while the old one still carries them.
#
# Owner 13.12.2026: the rig WiFi gets a new password; the SSID stays (relayed fact, ticket comment
# 7680257934). `bkshading-provision-sbc.sh --wifi-add` adds the new network as a SECOND block of
# /etc/wpa_supplicant/wpa_supplicant-wlan0.conf BELOW the old one: `priority=` one lower and the tag
# `id_str="bkshading-rotate-new"` (supervisor ROZHODNUTÉ, ticket comment 7681103882). The supplicant
# picks the highest priority group first, so the board tries the new key only while the old block is
# set aside (a failed 4-way handshake: before the switch only a transient one); after the AP switch the
# old key fails and the board joins with the new one. `--wifi-drop-old` removes
# the old block once the board is COMPLETED on the tagged one, and leaves the takeover's one-block shape
# (no priority, no tag). This lib holds the pure decisions: it parses the conf, refuses one it does not
# understand, and builds the new text by editing the old one. The script does the rw window, the write
# and the wpa_cli calls.
#
# Old and new are told apart by the PSK (the SSID is the same), the tag and the network id the
# supplicant gives each block in file order after the add's reconfigure; never by the SSID alone.
#
# Every function that handles the conf text holds PSKs: it walks the text with parameter expansion
# only (no here-string, no pipe), so the text is never written anywhere, and the caller captures what
# it prints and never prints it. A refusal line carries line numbers and keys, never a value.
#
# Source-only: defines functions, performs no side effects, and deliberately does NOT
# `set -euo pipefail` (that would leak into the sourcing shell — ci-testing-gotchas.md). Needs
# scripts/lib/bkshading-sbc-runtime.sh sourced first (the block shape, the SSID value, wpa_field).
# airuleset:script-ok source-only lib — set -euo pipefail would leak into the sourcing shell (ci-testing-gotchas)

# The keys a network block may carry for the rotate to understand it: what the takeover and the rotate
# write. Any other key (an sae_password, an EAP identity, a WEP key, a hidden-SSID scan_ssid the new
# block would not carry) is refused, never guessed at.
bkshading_sbc_wpa_rotate_block_keys() { printf '%s\n' ssid psk key_mgmt ieee80211w bgscan priority id_str; }

# The id_str the rotate tags the new block with; `wpa_cli status` shows it while the board is on it.
bkshading_sbc_wpa_rotate_tag() { printf '%s\n' bkshading-rotate-new; }

# The canonical form of an `ssid=` value: the form bkshading_sbc_wpa_ssid_value writes for those bytes
# (quoted printable ASCII without a double quote, else lower-case hex), so a hand-written hex value of
# a printable SSID compares equal to the quoted one. The value must already be valid (the parser checks).
bkshading_sbc_wpa_ssid_canon() {
  local v="${1:-}" hex i b text=""
  if [ "${v:0:1}" = '"' ]; then
    v="${v#\"}"
    bkshading_sbc_wpa_ssid_value "${v%\"}"
    return 0
  fi
  hex="${v,,}"
  for ((i = 0; i < ${#hex}; i += 2)); do
    b=$((16#${hex:i:2}))
    if [ "$b" -lt 32 ] || [ "$b" -gt 126 ] || [ "$b" -eq 34 ]; then
      printf '%s\n' "$hex"
      return 0
    fi
    text+="$(printf '%b' "\\x${hex:i:2}")"
  done
  printf '"%s"\n' "$text"
}

# Is $1 a valid `ssid=` value: a quoted SSID of 1-32 bytes, or 2-64 even hex digits (1-32 bytes)?
bkshading_sbc_wpa_rotate_ssid_ok() {
  local LC_ALL=C v="${1:-}" hexd='0123456789abcdefABCDEF'
  if [[ "$v" =~ ^\"([^\"]+)\"$ ]]; then
    [ "${#BASH_REMATCH[1]}" -le 32 ]
    return
  fi
  [[ "$v" =~ ^[${hexd}]+$ ]] && [ $((${#v} % 2)) -eq 0 ] && [ "${#v}" -le 64 ]
}

# One field (1-based) of a record of bkshading_sbc_wpa_conf_blocks (TAB-separated).
bkshading_sbc_wpa_rotate_field() {
  local rec="${1:-}" n="${2:-1}" i
  for ((i = 1; i < n; i++)); do rec="${rec#*$'\t'}"; done
  printf '%s\n' "${rec%%$'\t'*}"
}

# bkshading_sbc_wpa_conf_blocks TEXT -> one TAB-separated record per network block, in file order:
#   <line of `network={`> <line of `}`> <priority, 0 when absent, may be negative> <canonical ssid>
#   <psk, lower-case> <`new` when id_str is the rotate's tag, else empty>
# rc 1 + ONE reason line when the conf is not one the rotate understands: a line that is not a comment,
# a `key=value` or a block brace; a block inside a block or a `}` outside one; an unknown or repeated key
# in a block; an ssid that is neither quoted (1-32 bytes) nor hex; a psk that is not 64 hex (a quoted
# passphrase is not rotated); a priority that is not a whole number or has a leading zero (wpa_supplicant
# reads 010 as octal 8, so a decimal reading here could put the new block above the old one); an id_str
# that is not a quoted
# text; a block without ssid or psk; an unclosed block; no block at all.
bkshading_sbc_wpa_conf_blocks() {
  local LC_ALL=C text="${1:-}" line n=0 in_net=0 start=0 key val ssid="" psk="" prio="" tag="" seen="" out=""
  local keys lower='abcdefghijklmnopqrstuvwxyz' digit='0123456789' nonzero='123456789' hexd='0123456789abcdefABCDEF'
  keys=" $(bkshading_sbc_wpa_rotate_block_keys | tr '\n' ' ')"
  while [ -n "$text" ]; do
    line="${text%%$'\n'*}"
    if [ "$line" = "$text" ]; then text=""; else text="${text#*$'\n'}"; fi
    n=$((n + 1))
    line="${line%$'\r'}"
    line="${line#"${line%%[![:space:]]*}"}"
    line="${line%"${line##*[![:space:]]}"}"
    case "$line" in
      "" | "#"*) continue ;;
      "network={")
        if [ "$in_net" = 1 ]; then printf 'line %d: a network block opens inside another one\n' "$n"; return 1; fi
        in_net=1 start=$n ssid="" psk="" prio="" tag="" seen=" "
        ;;
      "}")
        if [ "$in_net" = 0 ]; then printf 'line %d: a closing brace outside a network block\n' "$n"; return 1; fi
        if [ -z "$ssid" ] || [ -z "$psk" ]; then
          printf 'the network block at line %d has no ssid or no psk\n' "$start"
          return 1
        fi
        out+="$start"$'\t'"$n"$'\t'"${prio:-0}"$'\t'"$ssid"$'\t'"$psk"$'\t'"$tag"$'\n'
        in_net=0
        ;;
      *=*)
        key="${line%%=*}"
        val="${line#*=}"
        if [ "$in_net" = 0 ]; then
          if ! [[ "$key" =~ ^[${lower}${digit}_]+$ ]]; then printf 'line %d: not a setting the rotate understands\n' "$n"; return 1; fi
          continue
        fi
        if [[ "$keys" != *" $key "* ]]; then
          printf "line %d: the key '%s' in a network block (the rotate understands%s)\n" "$n" "$key" "${keys% }"
          return 1
        fi
        if [[ "$seen" == *" $key "* ]]; then printf "line %d: '%s' twice in one network block\n" "$n" "$key"; return 1; fi
        seen+="$key "
        case "$key" in
          ssid)
            if ! bkshading_sbc_wpa_rotate_ssid_ok "$val"; then printf 'line %d: an ssid that is neither quoted nor hex\n' "$n"; return 1; fi
            ssid="$(bkshading_sbc_wpa_ssid_canon "$val")"
            ;;
          psk)
            if ! [[ "$val" =~ ^[${hexd}]{64}$ ]]; then
              printf 'line %d: a psk that is not the 64-hex key (a quoted passphrase is not rotated)\n' "$n"
              return 1
            fi
            psk="${val,,}"
            ;;
          priority)
            if ! [[ "$val" =~ ^-?(0|[${nonzero}][${digit}]{0,5})$ ]]; then
              printf 'line %d: a priority that is not a whole number without a leading zero\n' "$n"
              return 1
            fi
            if [ "${val:0:1}" = - ]; then prio=$((-10#${val#-})); else prio=$((10#$val)); fi
            ;;
          id_str)
            if ! [[ "$val" =~ ^\"[^\"]*\"$ ]]; then printf 'line %d: an id_str that is not a quoted text\n' "$n"; return 1; fi
            if [ "$val" = "\"$(bkshading_sbc_wpa_rotate_tag)\"" ]; then tag=new; fi
            ;;
        esac
        ;;
      *)
        printf 'line %d: not a setting the rotate understands\n' "$n"
        return 1
        ;;
    esac
  done
  if [ "$in_net" = 1 ]; then printf 'the network block at line %d is never closed\n' "$start"; return 1; fi
  if [ -z "$out" ]; then printf 'no network block\n'; return 1; fi
  printf '%s' "$out"
}

# bkshading_sbc_wpa_rotate_add_text TEXT SSID PSK -> one of:
#   rc 0: the conf with the new network added after the old one as its own block, priority = the old
#         one's - 1 and the rotate tag, every old line kept;
#   rc 3: nothing (that network, the same SSID AND the same PSK, is already a block of the conf);
#   rc 1: ONE refusal line (a conf the rotate does not understand, one that already holds two networks
#         (a rotate under way), a single block that still carries the tag, an SSID wpa_supplicant
#         cannot read, or a result the parser would not read back).
# The PSK arrives as a function argument, which never reaches a process's argv.
bkshading_sbc_wpa_rotate_add_text() {
  local text="${1:-}" ssid="${2:-}" psk="${3,,}" recs rec want n=0 prio=0 tag="" out
  recs="$(bkshading_sbc_wpa_conf_blocks "$text")" || { printf '%s\n' "$recs"; return 1; }
  want="$(bkshading_sbc_wpa_ssid_value "$ssid")"
  if ! bkshading_sbc_wpa_rotate_ssid_ok "$want"; then printf 'the new SSID is not 1-32 bytes\n'; return 1; fi
  while [ -n "$recs" ]; do
    rec="${recs%%$'\n'*}"
    if [ "$rec" = "$recs" ]; then recs=""; else recs="${recs#*$'\n'}"; fi
    n=$((n + 1))
    if [ "$(bkshading_sbc_wpa_rotate_field "$rec" 4)" = "$want" ] \
      && [ "$(bkshading_sbc_wpa_rotate_field "$rec" 5)" = "$psk" ]; then
      return 3
    fi
    prio="$(bkshading_sbc_wpa_rotate_field "$rec" 3)"
    tag="$(bkshading_sbc_wpa_rotate_field "$rec" 6)"
  done
  if [ "$n" -ne 1 ]; then
    printf 'it holds %d networks: a rotate is under way -- finish it with --wifi-drop-old once the board is on the new one\n' "$n"
    return 1
  fi
  if [ "$tag" = new ]; then
    printf 'its only block still carries the rotate tag (id_str="%s"): remove that line by hand (mount -o remount,rw / first, remount,ro after), then run again\n' \
      "$(bkshading_sbc_wpa_rotate_tag)"
    return 1
  fi
  out="$(printf '%s\n' "${text%$'\n'}"
    bkshading_sbc_wpa_network_block "$ssid" "$psk" "$((prio - 1))" "$(bkshading_sbc_wpa_rotate_tag)")"
  bkshading_sbc_wpa_rotate_readable "$out" || return 1
  printf '%s\n' "$out"
}

# The text the rotate writes must parse again (a last guard before the rw window): prints the refusal
# and returns 1 otherwise. Never prints the text.
bkshading_sbc_wpa_rotate_readable() {
  local why
  why="$(bkshading_sbc_wpa_conf_blocks "${1:-}")" && return 0
  printf 'the result would not read back (%s)\n' "${why%%$'\t'*}"
  return 1
}

# bkshading_sbc_wpa_rotate_drop_text TEXT STATUS -> line 1 = the OLD block's network id, then the conf
# without the old block (and the blank line right before it) and without the kept block's priority= and
# id_str= lines, the takeover's one-block shape (rc 0); nothing (rc 3: one network, nothing to drop); or
# ONE refusal line (rc 1). The new network is the ONE block tagged id_str="bkshading-rotate-new" (what
# --wifi-add writes); STATUS (`wpa_cli status`) must read wpa_state=COMPLETED, that id_str and the tagged
# block's network id, which the supplicant numbers in file order (the SSID reads the same on both when
# only the password changed). A printable SSID must match too.
bkshading_sbc_wpa_rotate_drop_text() {
  local text="${1:-}" status="${2:-}" recs r0 r1 rec t0 t1 new old state id st_ssid want old_from old_to
  local keep_from keep_to line key n=0 out=""
  recs="$(bkshading_sbc_wpa_conf_blocks "$text")" || { printf '%s\n' "$recs"; return 1; }
  # one record per line, no trailing newline (the command substitution strips it)
  r0="${recs%%$'\n'*}"
  if [ "$r0" = "$recs" ]; then return 3; fi
  recs="${recs#*$'\n'}"
  r1="${recs%%$'\n'*}"
  if [ "$r1" != "$recs" ]; then printf 'it holds more than two networks -- drop the extra ones by hand\n'; return 1; fi
  t0="$(bkshading_sbc_wpa_rotate_field "$r0" 6)"
  t1="$(bkshading_sbc_wpa_rotate_field "$r1" 6)"
  if [ "$t0$t1" != new ]; then
    printf 'it needs exactly one block tagged id_str="%s" (the new one --wifi-add wrote)\n' "$(bkshading_sbc_wpa_rotate_tag)"
    return 1
  fi
  if [ "$t1" = new ]; then new=1 old=0; else new=0 old=1; fi
  state="$(bkshading_sbc_wpa_field "$status" wpa_state)"
  id="$(bkshading_sbc_wpa_field "$status" id)"
  if [ "$state" != COMPLETED ] || [ "$id" != "$new" ] \
    || [ "$(bkshading_sbc_wpa_field "$status" id_str)" != "$(bkshading_sbc_wpa_rotate_tag)" ]; then
    printf 'the board is not on the new network yet (wpa_state=%s id=%s id_str=%s; the new network is id %s) -- run again once it is\n' \
      "${state:-?}" "${id:-?}" "$(bkshading_sbc_wpa_field "$status" id_str)" "$new"
    return 1
  fi
  if [ "$new" = 1 ]; then want="$(bkshading_sbc_wpa_rotate_field "$r1" 4)"; else want="$(bkshading_sbc_wpa_rotate_field "$r0" 4)"; fi
  st_ssid="$(bkshading_sbc_wpa_field "$status" ssid)"
  if [ "${want:0:1}" = '"' ] && [[ "$want" != *\\* ]] && [ "\"$st_ssid\"" != "$want" ]; then
    printf "wpa_cli reads ssid '%s' on network id %s, the new block's is %s\n" "$st_ssid" "$new" "$want"
    return 1
  fi
  if [ "$old" = 1 ]; then rec="$r1"; else rec="$r0"; fi
  old_from="$(bkshading_sbc_wpa_rotate_field "$rec" 1)"
  old_to="$(bkshading_sbc_wpa_rotate_field "$rec" 2)"
  if [ "$new" = 1 ]; then rec="$r1"; else rec="$r0"; fi
  keep_from="$(bkshading_sbc_wpa_rotate_field "$rec" 1)"
  keep_to="$(bkshading_sbc_wpa_rotate_field "$rec" 2)"
  while [ -n "$text" ]; do
    line="${text%%$'\n'*}"
    if [ "$line" = "$text" ]; then text=""; else text="${text#*$'\n'}"; fi
    n=$((n + 1))
    if [ "$n" -ge "$old_from" ] && [ "$n" -le "$old_to" ]; then continue; fi
    if [ "$n" -eq $((old_from - 1)) ] && [ -z "${line//[[:space:]]/}" ]; then continue; fi
    if [ "$n" -gt "$keep_from" ] && [ "$n" -lt "$keep_to" ]; then
      key="${line#"${line%%[![:space:]]*}"}"
      key="${key%%=*}"
      if [ "$key" = priority ] || [ "$key" = id_str ]; then continue; fi
    fi
    out+="$line"$'\n'
  done
  bkshading_sbc_wpa_rotate_readable "$out" || return 1
  printf '%s\n%s' "$old" "$out"
}
