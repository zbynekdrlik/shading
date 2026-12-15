#!/usr/bin/env bash
# airuleset:script-ok source-only lib (defines functions, no top-level statements that run anything);
# sourced by scripts/bkshading-provision-sbc.sh, which carries set -euo pipefail itself -- a `set -e`
# here would change the caller's shell options (the scripts/lib convention).
#
# scripts/lib/bkshading-sbc-usb-console.sh -- shading#45 (camera-box issue 1556, 15.12.2026): the handheld
# Orange's USB rescue console. Written by camera-box, moved to shading with the SBC install.
#
# WHY: the board's only way in is ssh over its WiFi, so a lost WiFi password meant pulling the SD card.
# With `g_cdc` (the kernel's CDC-ACM + CDC-ECM gadget) loaded at boot and a getty on its ttyGS0, a cable
# from the board's OTG port to a PC gives a login on /dev/ttyACM0 there.
#
# The getty is Debian's serial-getty@ as shipped: the NORMAL login prompt. The install never writes an
# autologin (a passwordless root on a USB port is the owner's decision, not a provisioning default); one
# already on the box is left alone and named.
#
# The gadget takes a USB DEVICE controller only (/sys/class/udc). On the Orange Pi Zero 2W that is the
# power/OTG port (musb, fixed `dr_mode = "peripheral"`); the camera sits on the other port's own host
# controller (EHCI/OHCI 1). The gadget's network side, `usb0`, is never the camera link: that file
# matches Driver=cdc_ncm of vendor 1edb (scripts/lib/bkshading-camera-link.sh).
#
# Test seams: BKSHADING_SBC_MODULES_LOAD_DIR (/etc/modules-load.d), BKSHADING_SBC_UDC_SYSFS (/sys/class/udc).

bkshading_sbc_usb_console_module() { printf '%s\n' g_cdc; }
bkshading_sbc_usb_console_unit() { printf '%s\n' serial-getty@ttyGS0.service; }
bkshading_sbc_usb_console_conf() {
  printf '%s\n' "${BKSHADING_SBC_MODULES_LOAD_DIR:-/etc/modules-load.d}/bkshading-usb-console.conf"
}

# bkshading_sbc_usb_console_udcs -> the board's USB device controllers on one line, or nothing.
bkshading_sbc_usb_console_udcs() {
  local d names=""
  for d in "${BKSHADING_SBC_UDC_SYSFS:-/sys/class/udc}"/*; do
    [ ! -e "$d" ] || names="${names:+$names }${d##*/}"
  done
  printf '%s\n' "$names"
}

# bkshading_sbc_usb_console_conf_ok -> rc 0 when the modules-load.d file is ours.
bkshading_sbc_usb_console_conf_ok() {
  local conf
  conf="$(bkshading_sbc_usb_console_conf)"
  [ -f "$conf" ] && [ "$(<"$conf")" = "$(bkshading_sbc_usb_console_module)" ]
}

# bkshading_sbc_usb_console_autologins UNIT_DIR -> the files under UNIT_DIR that give the ttyGS0 getty an
# agetty autologin (`--autologin` / `-a`), one per line: the instance's and the serial-getty@ template's
# own unit files and drop-ins. A comment line never counts.
bkshading_sbc_usb_console_autologins() {
  local f unit
  unit="$(bkshading_sbc_usb_console_unit)"
  for f in "$1/$unit" "$1/$unit.d"/*.conf "$1/serial-getty@.service" "$1/serial-getty@.service.d"/*.conf; do
    [ -f "$f" ] || continue
    if awk '!/^[ \t]*[#;]/ && /--autologin|agetty.*[ \t]-a([ \t]|$)/ { hit = 1 } END { exit !hit }' "$f"; then
      printf '%s\n' "$f"
    fi
  done
}

# bkshading_sbc_usb_console_warn_autologin UNIT_DIR TAIL -> one WARNING line on stderr per such file.
bkshading_sbc_usb_console_warn_autologin() {
  local f
  while IFS= read -r f; do
    [ -z "$f" ] || echo "WARNING: $f logs in on the USB console without a password -- $2" >&2
  done <<<"$(bkshading_sbc_usb_console_autologins "$1")"
}

# bkshading_sbc_usb_console_install SYSTEMCTL UNIT_DIR -> write the modules-load.d file when it differs
# (temp file + rename, 0644) and enable the getty (enable-only: both take effect at the next boot). A board
# without a USB device controller is skipped, nothing written. rc 1 + a named stderr line on a failure. The
# caller runs it inside its rw root window.
bkshading_sbc_usb_console_install() {
  local systemctl="$1" unit_dir="$2" conf unit udcs
  conf="$(bkshading_sbc_usb_console_conf)"
  unit="$(bkshading_sbc_usb_console_unit)"
  udcs="$(bkshading_sbc_usb_console_udcs)"
  if [ -z "$udcs" ]; then
    echo "  SKIP: USB rescue console -- this board has no USB device controller (/sys/class/udc is empty)"
    return 0
  fi
  if bkshading_sbc_usb_console_conf_ok; then
    echo "  $conf already loads $(bkshading_sbc_usb_console_module)"
  else
    # `mv -T`: a directory in the file's place is an error, never a file moved into it
    { mkdir -p "${conf%/*}" && bkshading_sbc_usb_console_module >"$conf.new" \
      && chmod 0644 "$conf.new" && mv -fT "$conf.new" "$conf"; } \
      || { rm -f "$conf.new"; echo "ERROR: could not write $conf" >&2; return 1; }
    echo "  wrote $conf ($(bkshading_sbc_usb_console_module) at boot)"
  fi
  "$systemctl" enable "$unit" || { echo "ERROR: systemctl enable $unit failed" >&2; return 1; }
  echo "  enabled $unit (NOT started -- reboot to take effect): the board's OTG port ($udcs) cabled to a PC"
  echo "    gives a login on /dev/ttyACM0 there"
  bkshading_sbc_usb_console_warn_autologin "$unit_dir" "left as it is (the install never writes one; the owner decides)"
}

# bkshading_sbc_usb_console_check SYSTEMCTL UNIT_DIR -> an OK row, or a FAIL row on stderr, for each of: the
# USB device controller, the modules-load.d file, the getty enabled; rc 1 on any FAIL. An autologin is a
# WARNING, never a FAIL. A board with no controller and no module file is a SKIP row; with the file there
# the console was provisioned and cannot work, so it FAILs.
bkshading_sbc_usb_console_check() {
  local systemctl="$1" unit_dir="$2" conf unit udcs en fail=0
  conf="$(bkshading_sbc_usb_console_conf)"
  unit="$(bkshading_sbc_usb_console_unit)"
  udcs="$(bkshading_sbc_usb_console_udcs)"
  if [ -z "$udcs" ]; then
    if [ ! -e "$conf" ]; then
      echo "SKIP: USB rescue console -- this board has no USB device controller (/sys/class/udc is empty)"
      return 0
    fi
    echo "FAIL: USB rescue console provisioned, but this board has no USB device controller (/sys/class/udc is" >&2
    echo "      empty) -- check the OTG port's dr_mode in the device tree, or remove $conf and disable $unit" >&2
    return 1
  fi
  echo "OK: USB device controller present ($udcs)"
  if bkshading_sbc_usb_console_conf_ok; then
    echo "OK: $conf loads $(bkshading_sbc_usb_console_module) at boot (the USB rescue console)"
  else
    echo "FAIL: $conf missing or differs (no USB rescue console after a reboot) -- re-run --install" >&2
    fail=1
  fi
  en="$("$systemctl" is-enabled "$unit" 2>/dev/null || true)"
  if [ "$en" = enabled ]; then
    echo "OK: $unit enabled (the login on the USB rescue console)"
  else
    echo "FAIL: $unit not enabled (is-enabled=${en:-<none>}) -- re-run --install" >&2
    fail=1
  fi
  # The file and the enabled getty say "after a boot"; the gadget module says "now" (another g_* gadget
  # can hold the controller). Not loaded = a WARNING: right after --install it loads only at the next boot.
  if [ -d "${BKSHADING_SBC_GADGET_MODULE_DIR:-/sys/module/$(bkshading_sbc_usb_console_module)}" ]; then
    echo "OK: $(bkshading_sbc_usb_console_module) loaded (the USB rescue console runs this boot)"
  else
    echo "WARNING: $(bkshading_sbc_usb_console_module) is not loaded this boot -- no USB rescue console until a" \
      "reboot loads it (or another USB gadget holds the controller: ls /sys/kernel/config/usb_gadget, lsmod)"
  fi
  bkshading_sbc_usb_console_warn_autologin "$unit_dir" "the owner decides whether it stays"
  return "$fail"
}
