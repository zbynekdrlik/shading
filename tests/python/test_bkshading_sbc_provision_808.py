#!/usr/bin/env python3
"""bkshading SBC / handheld provisioning — the LAST milestone (issue 808).

The owner architecture (comment 5356048130 path 2, "cieľový stav"; Design v3 comment 5664682477 +
ROZHODNUTÉ 5664746806, 14.9.2026) puts a handheld camera on a separately powered zero-class arm64
SBC with WiFi — the board is device-agnostic (Raspberry Pi Zero 2 W, Radxa ZERO 3W, or Orange Pi Zero 2W — the
ordered prototype), powered from
the camera cage's V-mount 5 V USB splitter (never a power bank / PiSugar / raw 15 V D-tap). The
camera plugs USB into the SBC's host port (PTP), which runs the SAME `bkshading-relay` component the
camboxes run — a "mini-cambox without video". The strih aggregation
service ALREADY understands this (`Transport::SbcRelay`, the `handheld-1` record in
bkshading.example.toml, a params-only block with no NDI preview), but nothing provisioned the relay
on a bare SBC, CI produced NO ARM binary (a Pi cannot run the amd64 one), and the amd64 deploy
assumes a read-only root (a stock Pi OS root is read-write). This milestone closes all three:

  - `scripts/bkshading-provision-sbc.sh` (+ pure lib `scripts/lib/bkshading-sbc-runtime.sh`)
    provisions the relay on a bare SBC: gphoto2 + the REUSED `bkshading-relay.service` unit, enabled
    (enable-only, defer to reboot). It writes NO CAMERA_BOX_CAPTURE_FPS env (an SBC has no camera-box
    appliance and a handheld has no grab comparison), and its `--check` verifies the deployed binary
    is actually aarch64 (an ELF e_machine read) so a mis-deployed amd64 binary is caught here, not at
    reboot with an opaque `Exec format error`.
  - the relay for aarch64 is the shading release's `bkshading-relay-linux-arm64`.

Moved from camera-box (shading#45, 15.12.2026): the deploy-relay tests and the release-pin test stay in
camera-box with `scripts/bkshading-deploy-relay.sh` and `scripts/lib/shading-release.sh`.

Slice B of the handheld milestone (owner ruling 5948648089, main design 5971558113): the SBC root goes
READ-ONLY, the same as the camboxes. `--install` writes the read-only fstab from the ONE shared lib
`scripts/lib/ro-root.sh` (the cambox tmpfs set, the board's own other mounts kept), makes journald
volatile, masks armbian-ramlog and systemd-networkd-persistent-storage, and remounts an already-ro root rw for its own writes and back.
`--check` grades the root mode (ro = OK) and every masked root writer.

These stdlib-only structural/behavioural tests run in the `python-tests` CI job (no Rust
toolchain, no root, no apt, no real systemd — the impure ops are overridden to fakes into a temp
root). Runnable directly (`python3 tests/python/test_bkshading_sbc_provision_808.py`) or under pytest.
The WiFi takeover tests (netplan migration, supplicant conf, the WiFi --check rows) live in
test_bkshading_sbc_wifi_takeover_808.py, the WiFi heal's in test_bkshading_wifi_heal_808.py; the
provision harness and the board-tool stubs all three use live in bkshading_sbc_fakes_808.py.
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import (
    AARCH64,
    ARMBIAN_FSTAB,
    LIB,
    README,
    REPO,
    RO_OPTS,
    ROOT_UUID,
    RW_OPTS,
    SCRIPT,
    UNIT_NAME,
    X86_64,
    _fake_elf,
    _lib_call,
    _make_net_sysfs,
    _read,
    _run_provision,
    _sbc_paths,
)

RELAY_LIB = os.path.join(REPO, "scripts", "lib", "bkshading-relay-runtime.sh")
UNIT = os.path.join(REPO, "systemd", "bkshading-relay.service")
BIN_PATH = "/usr/local/bin/bkshading-relay"
CROSS_TARGET = "aarch64-unknown-linux-gnu"
ARM64_ARTIFACT = "bkshading-relay-linux-arm64"
ARM64_BUILD_PATH = "target/aarch64-unknown-linux-gnu/release/bkshading-relay"


# ---------------------------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------------------------
def _bash(lib, snippet):
    src = f'. "{lib}"\n{snippet}'
    out = subprocess.run(["bash", "-c", src], capture_output=True, text=True, check=True)
    return out.stdout.strip()


def _bash_arg(lib, func, arg=""):
    src = f'. "{lib}"\n{func} "$A1"'
    env = dict(os.environ, A1=arg)
    r = subprocess.run(["bash", "-c", src], capture_output=True, text=True, env=env, check=False)
    return r.returncode, r.stdout.strip()
ARM32 = 40


# ---------------------------------------------------------------------------------------------
# parse + executable
# ---------------------------------------------------------------------------------------------
def test_files_exist_and_parse():
    for p in (SCRIPT, LIB):
        assert os.path.isfile(p), p
        r = subprocess.run(["bash", "-n", p], capture_output=True, text=True, check=False)
        assert r.returncode == 0, f"bash -n {p}: {r.stderr}"


def test_provision_script_is_executable():
    assert os.access(SCRIPT, os.X_OK), f"{SCRIPT} must be executable"


# ---------------------------------------------------------------------------------------------
# sbc lib pure decisions
# ---------------------------------------------------------------------------------------------
def test_cross_target_is_aarch64_gnu():
    assert _bash(LIB, "bkshading_sbc_cross_target") == CROSS_TARGET


def test_no_capture_fps_env_on_sbc():
    # An SBC has no camera-box appliance to derive from, and a handheld has no grab comparison, so
    # the provision writes NO env. Pinned so a future accidental env-write is a RED test.
    assert _bash(LIB, "bkshading_sbc_writes_capture_fps_env") == "no"


def test_arch_from_machine_classifier():
    assert _bash_arg(LIB, "bkshading_sbc_arch_from_machine", "183")[1] == "aarch64"
    assert _bash_arg(LIB, "bkshading_sbc_arch_from_machine", "62")[1] == "x86-64"
    assert _bash_arg(LIB, "bkshading_sbc_arch_from_machine", "40")[1] == "arm"
    assert _bash_arg(LIB, "bkshading_sbc_arch_from_machine", "999")[1] == "unknown"
    assert _bash_arg(LIB, "bkshading_sbc_arch_from_machine", "")[1] == "unknown"


def test_arch_ok_only_aarch64():
    assert _bash_arg(LIB, "bkshading_sbc_arch_ok", "aarch64")[1] == "yes"
    assert _bash_arg(LIB, "bkshading_sbc_arch_ok", "x86-64")[1] == "no"
    assert _bash_arg(LIB, "bkshading_sbc_arch_ok", "arm")[1] == "no"
    assert _bash_arg(LIB, "bkshading_sbc_arch_ok", "unknown")[1] == "no"


def test_elf_arch_of_real_files():
    with tempfile.TemporaryDirectory() as tmp:
        aa = os.path.join(tmp, "aa")
        x86 = os.path.join(tmp, "x86")
        notelf = os.path.join(tmp, "sh")
        _fake_elf(aa, AARCH64)
        _fake_elf(x86, X86_64)
        with open(notelf, "w") as f:
            f.write("#!/bin/sh\necho hi\n")
        assert _bash_arg(LIB, "bkshading_sbc_elf_machine_from_file", aa)[1] == str(AARCH64)
        assert _bash_arg(LIB, "bkshading_sbc_elf_arch_of_file", aa)[1] == "aarch64"
        assert _bash_arg(LIB, "bkshading_sbc_elf_arch_of_file", x86)[1] == "x86-64"
        # a non-ELF file -> unknown (empty machine)
        assert _bash_arg(LIB, "bkshading_sbc_elf_machine_from_file", notelf)[1] == ""
        assert _bash_arg(LIB, "bkshading_sbc_elf_arch_of_file", notelf)[1] == "unknown"
        # a missing file -> unknown, never an error
        assert _bash_arg(LIB, "bkshading_sbc_elf_arch_of_file", os.path.join(tmp, "nope"))[1] == "unknown"


# ---------------------------------------------------------------------------------------------
# WiFi-link state classifier (pure; --check reads it) — the handheld is wireless, a cambox is wired
# ---------------------------------------------------------------------------------------------
def _wifi_state(root, glob="wl*"):
    src = f'. "{LIB}"\nbkshading_sbc_wifi_link_state "$A1" "$A2"'
    env = dict(os.environ, A1=root, A2=glob)
    r = subprocess.run(["bash", "-c", src], capture_output=True, text=True, env=env, check=False)
    return r.returncode, r.stdout.strip()


def test_wifi_link_state_up_down_none():
    with tempfile.TemporaryDirectory() as tmp:
        # a joined wireless box -> up
        up = _make_net_sysfs(os.path.join(tmp, "u"), {"wlan0": "up", "eth0": "up"})
        assert _wifi_state(up) == (0, "up")
        # a wireless box present but not associated -> down (any non-"up" operstate)
        down = _make_net_sysfs(os.path.join(tmp, "d"), {"wlan0": "down"})
        assert _wifi_state(down) == (0, "down")
        dorm = _make_net_sysfs(os.path.join(tmp, "dm"), {"wlp2s0": "dormant"})
        assert _wifi_state(dorm) == (0, "down")
        # NO wireless interface at all (a wired cambox) -> none (the --check SKIP signal), never error
        none = _make_net_sysfs(os.path.join(tmp, "n"), {"eth0": "up", "lo": "unknown"})
        assert _wifi_state(none) == (0, "none")
        # a missing sysfs root -> none, never an error
        assert _wifi_state(os.path.join(tmp, "nope")) == (0, "none")
        # two wireless ifaces, one up -> up
        two = _make_net_sysfs(os.path.join(tmp, "t"), {"wlan0": "down", "wlan1": "up"})
        assert _wifi_state(two) == (0, "up")
        # an associated interface whose driver leaves operstate "unknown" but carrier=1 (the
        # out-of-tree uwe5622 on the Orange Pi Zero 2W) counts as UP, never a false FAIL.
        unk = _make_net_sysfs(os.path.join(tmp, "u2"),
                              {"wlan0": {"operstate": "unknown", "carrier": "1"}})
        assert _wifi_state(unk) == (0, "up")
        # a genuinely-down link: operstate down AND carrier 0 -> down
        dn = _make_net_sysfs(os.path.join(tmp, "d2"),
                             {"wlan0": {"operstate": "down", "carrier": "0"}})
        assert _wifi_state(dn) == (0, "down")


def _first_wifi_iface(root, glob="wl*"):
    src = f'. "{LIB}"\nbkshading_sbc_first_wifi_iface "$A1" "$A2"'
    env = dict(os.environ, A1=root, A2=glob)
    r = subprocess.run(["bash", "-c", src], capture_output=True, text=True, env=env, check=False)
    return r.returncode, r.stdout.strip()


def test_first_wifi_iface_names_the_real_interface():
    with tempfile.TemporaryDirectory() as tmp:
        # a non-standard name (wlp2s0) is what the remediation should print, not a hard-coded wlan0
        r = _make_net_sysfs(os.path.join(tmp, "a"), {"eth0": "up", "wlp2s0": "down"})
        assert _first_wifi_iface(r) == (0, "wlp2s0")
        # no wireless iface -> empty, never an error
        r2 = _make_net_sysfs(os.path.join(tmp, "b"), {"eth0": "up"})
        assert _first_wifi_iface(r2) == (0, "")
        # missing tree -> empty, never an error
        assert _first_wifi_iface(os.path.join(tmp, "nope")) == (0, "")


def test_wifi_ssid_from_iw_parser():
    iw = (
        "Connected to aa:bb:cc:dd:ee:ff (on wlan0)\n"
        "\tSSID: rig-5g\n"
        "\tfreq: 5180\n"
    )
    assert _bash_arg(LIB, "bkshading_sbc_wifi_ssid_from_iw", iw)[1] == "rig-5g"
    # no SSID line -> empty, never an error
    assert _bash_arg(LIB, "bkshading_sbc_wifi_ssid_from_iw", "not connected")[1] == ""
    assert _bash_arg(LIB, "bkshading_sbc_wifi_ssid_from_iw", "")[1] == ""


# ---------------------------------------------------------------------------------------------
# provision script: sources both libs, reuses the relay unit, enable-only, no env
# ---------------------------------------------------------------------------------------------
def test_provision_sources_both_libs_and_reuses_relay_unit():
    with open(SCRIPT, encoding="utf-8") as f:
        s = f.read()
    assert "bkshading-relay-runtime.sh" in s, "must source the relay lib (reused unit/bin/pkg)"
    assert "bkshading-sbc-runtime.sh" in s, "must source the SBC lib (arch check / cross target)"
    assert "--check" in s and "--install" in s
    assert "gphoto2" in s, "install must reference the gphoto2 apt package"
    # the reused relay unit name comes from the relay lib (one source of truth)
    assert _bash(RELAY_LIB, "bkshading_relay_unit_name") == UNIT_NAME


def test_provision_is_enable_only():
    with open(SCRIPT, encoding="utf-8") as f:
        s = f.read()
    assert not re.search(r"\bstart\s+bkshading-relay", s), "must not systemctl-start the relay"
    assert not re.search(r"\brestart\s+bkshading-relay", s), "must not systemctl-restart the relay"
    assert "enable --now" not in s, "enable --now would live-start (not enable-only)"


def test_check_fails_with_remediation_when_unprovisioned():
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--check", root, make_bin=False)
        assert r.returncode != 0, (r.returncode, r.stdout, r.stderr)
        assert "bkshading-provision-sbc.sh --install" in (r.stdout + r.stderr)
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_then_check_end_to_end_enable_only_no_env():
    root = tempfile.mkdtemp()
    try:
        r, calls, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.returncode, r.stdout, r.stderr)
        # unit installed (the reused relay unit) + byte-matches repo
        installed_unit = os.path.join(root, "systemd-system", UNIT_NAME)
        assert os.path.isfile(installed_unit)
        with open(installed_unit) as a, open(UNIT) as b:
            assert a.read() == b.read(), "installed unit must byte-match the repo relay unit"
        # relay.env carries ONLY the register URL (owner 28.10.2026), never a capture-fps line.
        env = _read(os.path.join(root, "etc", "bkshading", "relay.env"))
        assert "BKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register\n" in env, env
        assert "CAMERA_BOX_CAPTURE_FPS" not in env, env
        # ENABLE-ONLY: daemon-reload + enable, NEVER start/restart.
        log = _read(calls)
        assert "daemon-reload" in log, log
        assert re.search(r"\benable\b", log), log
        assert "start" not in log, log
        assert "restart" not in log, log
        # a subsequent --check on the freshly provisioned temp root passes.
        r2, _c2, _b2 = _run_provision("--check", root)
        assert r2.returncode == 0, (r2.returncode, r2.stdout, r2.stderr)
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_check_fails_on_wrong_arch_binary():
    root = tempfile.mkdtemp()
    try:
        # provision fully, but with an amd64 binary deployed (the classic mistake).
        r, _c, _b = _run_provision("--install", root, bin_machine=X86_64)
        assert r.returncode == 0, (r.stdout, r.stderr)  # install warns, doesn't fail
        r2, _c2, _b2 = _run_provision("--check", root, bin_machine=X86_64)
        assert r2.returncode != 0, "an amd64 binary on the SBC must fail --check"
        assert re.search(r"aarch64|arch|arm64|x86", r2.stdout + r2.stderr, re.IGNORECASE), \
            "the failure must name the arch mismatch"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_check_skips_wifi_on_wired_box():
    # A wired box (a cambox — the reused relay unit runs there too) has no wl* interface; --check
    # must SKIP the WiFi item, never FAIL it. Provision fully with a wired-only sysfs tree.
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root, net_ifaces={"eth0": "up"})
        assert r.returncode == 0, (r.stdout, r.stderr)
        r2, _c2, _b2 = _run_provision("--check", root, net_ifaces={"eth0": "up"})
        assert r2.returncode == 0, (r2.stdout, r2.stderr)
        assert re.search(r"skip", r2.stdout + r2.stderr, re.IGNORECASE), \
            "a wired box (no wl*) must report the WiFi check SKIPPED, not FAILED"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_check_fails_when_wifi_down():
    # A wireless handheld whose WiFi is not up must FAIL --check with a join remediation — the whole
    # topology depends on the link. Everything else provisioned OK, only the link is down.
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root, net_ifaces={"wlan0": "down"})
        assert r.returncode == 0, (r.stdout, r.stderr)  # install does not gate on the live link
        r2, _c2, _b2 = _run_provision("--check", root, net_ifaces={"wlan0": "down"})
        assert r2.returncode != 0, "a down WiFi link must fail --check"
        out = r2.stdout + r2.stderr
        assert re.search(r"wifi|wl|link", out, re.IGNORECASE), "the failure must name the WiFi link"
        assert re.search(r"nmcli|ssid|join", out, re.IGNORECASE), \
            "the failure must carry a join remediation"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_unknown_arg_exits_2():
    r = subprocess.run(["bash", SCRIPT, "--bogus"], capture_output=True, text=True, check=False)
    assert r.returncode == 2, r.returncode


# ---------------------------------------------------------------------------------------------
# slice B: the read-only root, the same canon as the camboxes (ROZHODNUTÉ 5948648089)
# ---------------------------------------------------------------------------------------------
RO_LIB = os.path.join(REPO, "scripts", "lib", "ro-root.sh")


def _lib_fstab_text(original):
    src = f'. "{RO_LIB}"\nro_root_fstab_text "$U" ext4 "$ORIG"'
    r = subprocess.run(["bash", "-c", src], capture_output=True, text=True,
                       env=dict(os.environ, U=ROOT_UUID, ORIG=original), check=True)
    return r.stdout


def test_install_writes_the_ro_fstab_from_the_shared_lib():
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        paths = _sbc_paths(root)
        written = _read(paths["fstab"])
        assert written == _lib_fstab_text(ARMBIAN_FSTAB), "the fstab must be the lib's text:\n" + written
        assert f"UUID={ROOT_UUID} / ext4 ro 0 1\n" in written
        assert "tmpfs /var/cache tmpfs defaults,noatime,nosuid,nodev,mode=0755,size=512M 0 0" in written
        # the pristine original is kept once, like the cambox's fstab.bak
        assert _read(paths["fstab"] + ".bak") == ARMBIAN_FSTAB
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_rerun_keeps_the_original_backup_and_the_same_fstab():
    root = tempfile.mkdtemp()
    try:
        r1, _c, _b = _run_provision("--install", root)
        assert r1.returncode == 0, (r1.stdout, r1.stderr)
        first = _read(_sbc_paths(root)["fstab"])
        r2, _c2, _b2 = _run_provision("--install", root, root_opts=RO_OPTS)
        assert r2.returncode == 0, (r2.stdout, r2.stderr)
        assert _read(_sbc_paths(root)["fstab"]) == first, "a re-run writes the same fstab"
        assert _read(_sbc_paths(root)["fstab"] + ".bak") == ARMBIAN_FSTAB, \
            "a re-run must never overwrite the original backup with the rewritten fstab"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_keeps_a_boards_own_mount():
    pios = (
        "PARTUUID=1234abcd-01  /boot/firmware  vfat    defaults          0       2\n"
        "PARTUUID=1234abcd-02  /               ext4    defaults,noatime  0       1\n"
    )
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root, fstab_text=pios)
        assert r.returncode == 0, (r.stdout, r.stderr)
        written = _read(_sbc_paths(root)["fstab"])
        assert "PARTUUID=1234abcd-01  /boot/firmware  vfat    defaults          0       2\n" in written
        assert "PARTUUID=1234abcd-02" not in written
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_makes_journald_volatile():
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        jd = _sbc_paths(root)["journald"]
        assert not os.path.exists(os.path.join(jd, "10-persistent.conf")), \
            "the debug Storage=persistent drop-in must be removed"
        dropins = sorted(os.listdir(jd))
        assert dropins, "a volatile journald drop-in must be written"
        body = "".join(_read(os.path.join(jd, d)) for d in dropins)
        assert "[Journal]" in body and "Storage=volatile" in body, body
        assert "Storage=persistent" not in body
        # it sorts after any other drop-in, so nothing overrides it
        assert dropins[-1].startswith("99-"), dropins
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_masks_armbian_ramlog_and_stays_enable_only():
    root = tempfile.mkdtemp()
    try:
        r, calls, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        log = _read(calls)
        assert "mask armbian-ramlog.service" in log, log
        assert "start" not in log and "restart" not in log, "enable-only:\n" + log
        assert not os.path.exists(_sbc_paths(root)["mount_log"]), \
            "an rw root is never remounted (the ro fstab takes effect at reboot)"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_masks_networkd_persistent_storage_on_the_ro_root():
    # Live on handheld-1 (3.10.2026, the first boot on the read-only root): the Debian trixie
    # systemd-networkd-persistent-storage.service (`networkctl persistent-storage yes`) failed with
    # io.systemd.Network.StorageReadOnly and left the board `degraded`. networkd keeps its state in
    # /run on a read-only root, so --install masks the unit like armbian-ramlog.
    root = tempfile.mkdtemp()
    try:
        r, calls, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        log = _read(calls)
        assert "mask systemd-networkd-persistent-storage.service" in log, log
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_masks_the_fake_hwclock_save_service_and_its_timer():
    # Live on handheld-1 (3.10.2026, the second boot on the read-only root): Armbian's hourly
    # fake-hwclock-save.timer ran `fake-hwclock save`, which cannot write /etc/fake-hwclock.data on a
    # read-only root, and left the board `degraded`. The boot-time load (fake-hwclock-load) only
    # READS the file and stays; NTP sets the real time right after boot.
    root = tempfile.mkdtemp()
    try:
        r, calls, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        log = _read(calls)
        assert "mask fake-hwclock-save.service" in log, log
        assert "mask fake-hwclock-save.timer" in log, log
        assert "mask fake-hwclock-load.service" not in log, "the boot-time load only reads"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_check_requires_the_read_only_root_writers_masked():
    # --install masks the units that would write onto the read-only root; --check never looked.
    # Graded on every SBC, a WiFi handheld and a wired board alike (the root rows' rule).
    units = _lib_call("bkshading_sbc_masked_units").split()
    assert units, "the lib names the units --install masks"
    for net in ({"wlan0": "up", "eth0": "up"}, {"eth0": "up"}):
        root = tempfile.mkdtemp()
        try:
            r, _c, _b = _run_provision("--install", root, net_ifaces=net)
            assert r.returncode == 0, (net, r.stdout, r.stderr)
            r2, _c2, _b2 = _run_provision("--check", root, net_ifaces=net)
            assert r2.returncode == 0, (net, r2.stdout, r2.stderr)
            for unit in units:
                assert f"OK: {unit} masked" in r2.stdout, (net, unit, r2.stdout)
            r3, _c3, _b3 = _run_provision("--check", root, net_ifaces=net,
                                          disabled_units=("fake-hwclock-save.timer",))
            assert r3.returncode == 1, (net, r3.stdout, r3.stderr)
            assert re.search(r"FAIL: fake-hwclock-save\.timer not masked \(is-enabled=disabled\)"
                             r".*re-run --install", r3.stderr), (net, r3.stderr)
        finally:
            shutil.rmtree(root, ignore_errors=True)


def test_install_keeps_the_logrotate_state_off_the_read_only_root():
    # Live on handheld-1 (4.10.2026 00:47): Armbian's daily logrotate.service failed with
    # "error opening state file /var/lib/logrotate/status: Read-only file system" and left the board
    # `degraded`; its Armbian ExecStartPre/Post also run armbian-ramlog (masked by --install). The
    # drop-in moves the state to /run and drops the ramlog steps; --check grades it byte-for-byte.
    content = _lib_call("bkshading_sbc_logrotate_dropin_content")
    lines = [ln for ln in content.splitlines() if ln and not ln.startswith("#")]
    assert lines == ["[Service]", "ExecStartPre=", "ExecStartPost=", "ExecStart=",
                     "ExecStart=/usr/sbin/logrotate --state /run/logrotate.status /etc/logrotate.conf"], lines
    rel = _lib_call("bkshading_sbc_logrotate_dropin_path").strip()
    # zz- sorts after every letter-named drop-in, so an Armbian override.conf can never re-add the
    # ramlog steps or the old ExecStart after it (drop-ins of all dirs apply in filename order)
    assert rel == "logrotate.service.d/zz-bkshading-ro-root.conf"
    for net in ({"wlan0": "up", "eth0": "up"}, {"eth0": "up"}):
        root = tempfile.mkdtemp()
        try:
            # the first cut wrote 99-bkshading-ro-root.conf (handheld-1): a re-run removes it
            legacy = os.path.join(_sbc_paths(root)["unit_dir"], "logrotate.service.d",
                                  "99-bkshading-ro-root.conf")
            os.makedirs(os.path.dirname(legacy))
            with open(legacy, "w", encoding="utf-8") as f:
                f.write("[Service]\n")
            r, calls, _b = _run_provision("--install", root, net_ifaces=net)
            assert r.returncode == 0, (net, r.stdout, r.stderr)
            dropin = os.path.join(_sbc_paths(root)["unit_dir"], rel)
            assert _read(dropin) == content, (net, _read(dropin))
            assert not os.path.exists(legacy), "the first cut's drop-in name is gone"
            # the drop-in takes effect at once on a running board: a daemon-reload after the masks
            # and the drop-in (they are written in that order, at the end of the read-only root step)
            log = _read(calls).splitlines()
            last_mask = max(i for i, ln in enumerate(log) if ln.startswith("mask "))
            assert "daemon-reload" in log[last_mask + 1:], log
            r2, _c2, _b2 = _run_provision("--check", root, net_ifaces=net)
            assert r2.returncode == 0, (net, r2.stdout, r2.stderr)
            assert "OK: logrotate keeps its state in /run" in r2.stdout, (net, r2.stdout)
            with open(dropin, "w", encoding="utf-8") as f:
                f.write("[Service]\n")
            r3, _c3, _b3 = _run_provision("--check", root, net_ifaces=net)
            assert r3.returncode == 1, (net, r3.stdout, r3.stderr)
            assert re.search(r"FAIL: .*zz-bkshading-ro-root\.conf.*re-run --install", r3.stderr), (net, r3.stderr)
        finally:
            shutil.rmtree(root, ignore_errors=True)


def test_install_on_a_ro_root_remounts_rw_then_back_ro():
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root, root_opts=RO_OPTS)
        assert r.returncode == 0, (r.stdout, r.stderr)
        log = _read(_sbc_paths(root)["mount_log"]).splitlines()
        assert log == ["-o remount,rw /", "-o remount,ro /"], log
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_failure_on_a_ro_root_still_puts_it_back_read_only():
    # A re-run on the read-only root remounts rw for its own writes. When a step fails midway
    # (here `systemctl enable`), the EXIT trap must still remount ro -- never a root left rw.
    for fail_on in ("enable", "mask"):
        root = tempfile.mkdtemp()
        try:
            r, calls, _b = _run_provision("--install", root, root_opts=RO_OPTS,
                                          systemctl_fail_on=fail_on)
            assert r.returncode != 0, (fail_on, r.stdout, r.stderr)
            log = _read(_sbc_paths(root)["mount_log"]).splitlines()
            assert log == ["-o remount,rw /", "-o remount,ro /"], (fail_on, log)
            # the D-Bus-activated writers are stopped before the ro remount (the EBUSY class)
            assert "stop packagekit unattended-upgrades" in _read(calls), _read(calls)
        finally:
            shutil.rmtree(root, ignore_errors=True)


def test_install_refuses_an_unreadable_root():
    for opts, uuid in (("", ROOT_UUID), (RW_OPTS, "")):
        root = tempfile.mkdtemp()
        try:
            r, _calls, _b = _run_provision("--install", root, root_opts=opts, root_uuid=uuid)
            assert r.returncode == 1, (opts, uuid, r.returncode, r.stdout, r.stderr)
            assert _read(_sbc_paths(root)["fstab"]) == ARMBIAN_FSTAB, "fstab untouched"
            assert not os.path.exists(_sbc_paths(root)["fstab"] + ".bak")
        finally:
            shutil.rmtree(root, ignore_errors=True)


def test_install_refuses_on_a_cambox():
    root = tempfile.mkdtemp()
    try:
        r, calls, _b = _run_provision("--install", root, cambox=True)
        assert r.returncode == 2, (r.returncode, r.stdout, r.stderr)
        assert "setup-device.sh" in r.stderr, r.stderr
        assert _read(_sbc_paths(root)["fstab"]) == ARMBIAN_FSTAB, "a cambox fstab is never rewritten"
        assert not os.path.exists(calls), "nothing is enabled or masked on a cambox"
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_check_grades_the_root_mode():
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        ok, _c, _b = _run_provision("--check", root, root_opts=RO_OPTS)
        assert ok.returncode == 0, (ok.stdout, ok.stderr)
        assert re.search(r"OK: root filesystem is read-only", ok.stdout), ok.stdout
        rw, _c, _b = _run_provision("--check", root, root_opts=RW_OPTS)
        assert rw.returncode == 1, (rw.stdout, rw.stderr)
        assert re.search(r"FAIL: root filesystem is read-WRITE.*reboot after --install", rw.stderr), rw.stderr
        unk, _c, _b = _run_provision("--check", root, root_opts="")
        assert unk.returncode == 1, (unk.stdout, unk.stderr)
        assert re.search(r"FAIL: .*root", unk.stderr), unk.stderr
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_provision_sources_the_shared_ro_root_lib():
    assert '. "$HERE/lib/ro-root.sh"' in _read(SCRIPT)


# ---------------------------------------------------------------------------------------------
# issue 1487: the arm64 relay is the pinned release's asset
# ---------------------------------------------------------------------------------------------
def test_no_doc_or_usage_line_still_passes_the_removed_flag():
    for f in (SCRIPT, README, os.path.join(REPO, ".claude", "rules-reference", "bkshading.md"),
              os.path.join(REPO, ".claude", "rules-reference", "bkshading-sbc.md")):
        assert "--no-remount" not in _read(f), f"{f} still mentions the removed flag"


# ---------------------------------------------------------------------------------------------
# no Bluetooth; README + example config document the SBC handheld
# ---------------------------------------------------------------------------------------------
def test_no_bluetooth_outside_the_owners_handheld_exception():
    # Owner hard rule (issue 808): no Bluetooth transport. Owner EXCEPTION 14.12.2026 (shading issue 45,
    # ROZHODNUTE verbatim "V tomto pripade dame vynimku a bude mozno priopjit shading cez bluetooth.
    # Cize gimal obsadi usb. Ty obsadis bluetooth"): on the gimbal handheld the gimbal holds the
    # camera's USB-C and the relay drives the camera over Bluetooth LE (shading v0.2.20+, the panel's
    # switch since v0.2.24, issue 1556). So the handheld SBC provision may name it, only through its
    # Bluetooth lib, which cites the exception; the SBC runtime lib still may not.
    for f in (LIB,):
        text = _read(f).lower()
        for banned in ("bluetooth", "bluez", "gatt"):
            assert banned not in text, f"{f} must not mention {banned!r} (owner hard rule)"
        assert not re.search(r"\bble\b", text), f"{f} must not mention BLE (owner hard rule)"
    bt_lib = os.path.join(REPO, "scripts", "lib", "bkshading-sbc-bluetooth.sh")
    assert "owner exception 14.12.2026" in _read(bt_lib), "the Bluetooth lib must cite the owner exception"
    assert '. "$HERE/lib/bkshading-sbc-bluetooth.sh"' in _read(SCRIPT)


def test_readme_documents_sbc_handheld_image():
    txt = _read(README)
    assert "bkshading-provision-sbc.sh" in txt, "README must document the SBC provision script"
    assert "aarch64" in txt.lower() or "arm64" in txt.lower(), "README must name the ARM target"
    # Device-AGNOSTIC (the board is not finally decided, owner 14.9.2026): the README names the ROLE,
    # not one vendor. Pinned so a future re-hardcode to a single device name is a RED test.
    assert "zero-class arm64 SBC" in txt, "README must name the device-agnostic SBC class"
    # the milestone is done -> it must NOT still be listed as deferred.
    assert not re.search(r"[Dd]eferred[^\n]*SBC handheld image", txt), \
        "README must not still list the SBC image as deferred"


if __name__ == "__main__":
    fns =[v for k, v in sorted(globals().items()) if k.startswith("test_") and callable(v)]
    failed = 0
    for fn in fns:
        try:
            fn()
            print(f"ok   {fn.__name__}")
        except Exception as e:  # noqa: BLE001 - runner surfaces the failure, never swallows it
            failed += 1
            print(f"FAIL {fn.__name__}: {e}")
    print(f"\n{len(fns) - failed}/{len(fns)} passed")
    sys.exit(1 if failed else 0)


def test_check_fails_when_the_relay_env_is_missing_or_changed_808():
    # Owner 28.10.2026: the handheld announces itself to the shading service; a board whose relay.env
    # lost the register URL would silently drop out of the panel, so --check names it.
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--install", root)
        assert r.returncode == 0, (r.stdout, r.stderr)
        env = os.path.join(root, "etc", "bkshading", "relay.env")
        r_ok, _c2, _b2 = _run_provision("--check", root)
        assert r_ok.returncode == 0, (r_ok.stdout, r_ok.stderr)
        assert "registers the relay with http://strih.lan:8770/api/relays/register" in r_ok.stdout
        with open(env, "a") as f:
            f.write("BKSHADING_REGISTER_URL=http://10.77.8.70:8770/api/relays/register\n")
        r2, _c3, _b3 = _run_provision("--check", root)
        assert r2.returncode != 0
        assert "relay.env missing or differs" in r2.stderr, r2.stderr
        os.remove(env)
        r3, _c4, _b4 = _run_provision("--check", root)
        assert r3.returncode != 0
        assert "relay.env missing or differs" in r3.stderr, r3.stderr
    finally:
        shutil.rmtree(root, ignore_errors=True)
