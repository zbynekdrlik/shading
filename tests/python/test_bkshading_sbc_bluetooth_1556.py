"""Issue 1556 (shading v0.2.24, shading issue 45): Bluetooth on the handheld Orange.

The relay drives the camera over Bluetooth LE through bluetoothd on the system D-Bus (the pinned
contract: "Runtime needs on the box: a Bluetooth LE adapter and `bluetoothd` (BlueZ)"). It pairs the
camera inside its OWN rw window (it remounts the read-only root rw, BlueZ writes the long term key to
/var/lib/bluetooth, then ro again), so the bond lives on the root itself (settled with shading 14.12.2026,
its rule "Bond on a read-only root"): camera-box never puts /var/lib/bluetooth on a tmpfs or an overlay
and never snapshots it. camera-box's part:
  * --install installs the `bluez` package when dpkg says it is missing (checked after apt) and enables
    bluetooth.service (enable-only, never started; the relay never restarts bluetoothd either);
  * --check grades the package, the unit enabled, and the filesystem holding /var/lib/bluetooth
    (`findmnt --target`): a tmpfs / ramfs / overlay (or an unreadable one) FAILs.
The real script runs against the board-tool fakes (bkshading_sbc_fakes_808.py): a fake dpkg-query
answers from a marker the fake apt-get creates, a fake findmnt answers FAKE_BT_FSTYPE.
"""
import os
import re
import subprocess
import sys

import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import (
    PRIVATE_MNT_NS,
    REPO,
    _read,
    _run_provision,
    _sbc_paths,
)

BT_LIB = os.path.join(REPO, "scripts", "lib", "bkshading-sbc-bluetooth.sh")
# shading#45 (design 7782210354): no private mount namespace for bluetoothd, so its StateDirectory is
# the host path the relay's rw window reaches (ProtectSystem=full kept the namespace: BondNotStored)
DROPIN = ("[Service]\nProtectSystem=no\nProtectHome=no\nPrivateTmp=no\nProtectKernelTunables=no\n"
          "ProtectControlGroups=no\n")
# The sandbox keys of bluez's own bluetooth.service (upstream src/bluetooth.service.in at 5.82, the
# Debian trixie package; the same in Ubuntu 5.72) that each give the unit a private mount namespace
# (systemd exec_needs_mount_namespace). The review of shading#45 found the first cut reset only three:
# ProtectKernelTunables and ProtectControlGroups alone keep the namespace, so the bond stays unwritable.
BLUEZ_MOUNT_NS_KEYS = ("ProtectHome", "ProtectSystem", "PrivateTmp", "ProtectKernelTunables",
                       "ProtectControlGroups")
CONTRACT = os.path.join(REPO, "docs", "CONTRACT.md")


def _log(path):
    return _read(path).splitlines() if os.path.exists(path) else []


def test_the_contract_still_asks_for_bluetoothd_and_the_bond_dir_1556():
    text = _read(CONTRACT)
    assert "`bluetoothd` (BlueZ) on the system D-Bus" in text
    assert "`/var/lib/bluetooth`" in text
    assert "The relay never restarts `bluetoothd`." in text


def test_install_installs_bluez_when_missing_and_only_enables_bluetooth_1556(tmp_path):
    root = str(tmp_path)
    r, calls, _b = _run_provision("--install", root, bluez_present=False)
    assert r.returncode == 0, (r.stdout, r.stderr)
    apt = _log(_sbc_paths(root)["apt_log"])
    assert "update -qq" in apt and "install -y -qq bluez" in apt, apt
    log = _log(calls)
    assert "enable bluetooth.service" in log, log
    assert not [ln for ln in log if "bluetooth" in ln and ln.split()[0] in ("start", "restart", "stop")], log
    assert not [ln for ln in log if "bluetooth" in ln and "--now" in ln], log
    r2, _c, _b2 = _run_provision("--check", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    assert "OK: bluez installed" in r2.stdout, r2.stdout
    assert "OK: bluetooth.service enabled" in r2.stdout, r2.stdout
    assert re.search(r"OK: /var/lib/bluetooth is on .*ext4", r2.stdout), r2.stdout


def _bond_dropin(root):
    return os.path.join(_sbc_paths(root)["unit_dir"], "bluetooth.service.d", "bkshading-bond-storage.conf")


def test_install_lets_bluetoothd_write_the_bond_in_the_relays_rw_window_45(tmp_path):
    # Debian's ProtectSystem=strict gives bluetoothd its own read-only mount of /var/lib/bluetooth, which the
    # relay's remount of the root does not change: the pairing ended BondNotStored (cam3-shading, 15.12.2026)
    root = str(tmp_path)
    r, calls, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(_bond_dropin(root)) == DROPIN
    assert os.stat(_bond_dropin(root)).st_mode & 0o777 == 0o644
    # the drop-in is loaded by the daemon-reload of the install, after it was written; nothing restarts
    log = _read(calls).splitlines()
    assert "daemon-reload" in log, log
    assert not [ln for ln in log if "bluetooth" in ln and ln.split()[0] in ("start", "restart", "stop")], log
    assert r.stdout.index("bkshading-bond-storage.conf") < r.stdout.index("enabled bluetooth.service")
    r2, _c2, _b2 = _run_provision("--check", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    assert re.search(r"OK: .*bkshading-bond-storage\.conf", r2.stdout), r2.stdout


def test_install_rerun_keeps_the_bond_dropin_45(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert "bkshading-bond-storage.conf already in place" in r.stdout, r.stdout
    assert _read(_bond_dropin(root)) == DROPIN


@pytest.mark.parametrize("text", [None, "[Service]\nProtectSystem=strict\n", "[Service]\nProtectSystem=full\n", ""])
def test_check_fails_without_the_bond_storage_dropin_45(tmp_path, text):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    os.remove(_bond_dropin(root))
    if text is not None:
        with open(_bond_dropin(root), "w") as fh:
            fh.write(text)
    r2, _c2, _b2 = _run_provision("--check", root)
    assert r2.returncode == 1, (r2.stdout, r2.stderr)
    assert re.search(r"FAIL: .*bkshading-bond-storage\.conf missing or differs.*re-run --install", r2.stderr), r2.stderr


def test_install_leaves_apt_alone_when_bluez_is_there_1556(tmp_path):
    root = str(tmp_path)
    r, calls, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert not os.path.exists(_sbc_paths(root)["apt_log"]), _log(_sbc_paths(root)["apt_log"])
    assert "enable bluetooth.service" in _log(calls)
    assert "bluez already installed" in r.stdout, r.stdout


def test_install_stops_when_apt_did_not_install_bluez_1556(tmp_path):
    # apt exits 0 but dpkg still says not installed: --install stops before writing the board's files
    root = str(tmp_path)
    r, calls, _b = _run_provision("--install", root, bluez_present=False,
                                  env_extra={"FAKE_APT_SKIP_BLUEZ": "1"})
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert "bluez still not installed after apt-get install" in r.stderr, r.stderr
    assert "enable bluetooth.service" not in _log(calls)
    assert not os.path.exists(_sbc_paths(root)["relay_env"])


def test_check_fails_without_bluez_1556(tmp_path):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    os.remove(_sbc_paths(root)["bluez_marker"])
    r2, _c2, _b2 = _run_provision("--check", root, bluez_present=False)
    assert r2.returncode == 1, (r2.stdout, r2.stderr)
    assert re.search(r"FAIL: bluez not installed.*re-run --install", r2.stderr), r2.stderr


def test_check_fails_when_bluetooth_service_is_not_enabled_1556(tmp_path):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    r2, _c2, _b2 = _run_provision("--check", root, disabled_units=("bluetooth.service",))
    assert r2.returncode == 1, (r2.stdout, r2.stderr)
    assert re.search(r"FAIL: bluetooth\.service not enabled \(is-enabled=disabled\).*re-run --install", r2.stderr), r2.stderr


@pytest.mark.parametrize("fstype", ["tmpfs", "overlay", "ramfs"])
def test_check_fails_a_bond_dir_that_would_die_at_the_reboot_1556(tmp_path, fstype):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    r2, _c2, _b2 = _run_provision("--check", root, env_extra={"FAKE_BT_FSTYPE": fstype})
    assert r2.returncode == 1, (r2.stdout, r2.stderr)
    assert re.search(rf"FAIL: /var/lib/bluetooth is on a {fstype} mount", r2.stderr), r2.stderr
    assert "never a tmpfs or an overlay" in r2.stderr, r2.stderr


def test_check_fails_an_unreadable_bond_dir_1556(tmp_path):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    r2, _c2, _b2 = _run_provision("--check", root, env_extra={"FAKE_BT_FSTYPE": ""})
    assert r2.returncode == 1, (r2.stdout, r2.stderr)
    assert "FAIL: /var/lib/bluetooth cannot be read" in r2.stderr, r2.stderr


@pytest.mark.parametrize("fstype,ok", [("ext4", True), ("f2fs", True), ("btrfs", True), ("tmpfs", False),
                                       ("ramfs", False), ("overlay", False), ("", False)])
def test_the_bond_dir_filesystem_decision_1556(fstype, ok):
    r = subprocess.run(["bash", "-c", 'set -euo pipefail; . "$1"; bkshading_sbc_bt_state_fs_ok "$2"', "t",
                        BT_LIB, fstype], capture_output=True, text=True, check=False)
    assert (r.returncode == 0) == ok, (fstype, r.returncode, r.stderr)


def test_the_check_reads_the_mount_holding_the_bond_dir_1556():
    # `findmnt --target` = the mount that holds the path (the root on a healthy board), never a
    # mountpoint-only read that would miss a tmpfs mounted on /var/lib
    text = _read(BT_LIB)
    assert re.search(r'-n -o FSTYPE --target "\$dir"', text), "the check must read the holding mount"
    assert "/var/lib/bluetooth" in text


def test_check_passes_when_bluetoothd_shares_the_hosts_mount_namespace_45(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert "OK: bluetoothd (pid 4242) shares the host's mount namespace" in r.stdout, r.stdout


def test_check_fails_bluetoothd_in_its_own_mount_namespace_45(tmp_path):
    # live cam4-shading 16.12.2026: the drop-in was there, bluetoothd (started on the ro root at boot)
    # still ran in its own namespace with a read-only /var/lib/bluetooth: BondNotStored
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root, bt_mnt_ns=PRIVATE_MNT_NS)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert re.search(
        r"FAIL: bluetoothd \(pid 4242\) runs in its own mount namespace \(mnt:\[4026532218\], PID 1: "
        r"mnt:\[4026531841\]\): a pairing cannot store its bond -- reboot after --install",
        r.stderr,
    ), r.stderr
    # the drop-in row itself stays OK: the namespace is the live half
    assert re.search(r"OK: .*bkshading-bond-storage\.conf", r.stdout), r.stdout


def test_check_fails_when_bluetoothd_is_not_running_45(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root, bt_mainpid="0")
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert "FAIL: bluetoothd is not running (bluetooth.service MainPID=0)" in r.stderr, r.stderr


def test_check_fails_an_unreadable_namespace_45(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root, bt_mnt_ns=None)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert "FAIL: cannot read the mount namespace of bluetoothd (pid 4242)" in r.stderr, r.stderr
    assert "run --check as root" in r.stderr, r.stderr


def test_the_check_reads_bluetoothds_main_pid_and_its_mount_namespace_45():
    text = _read(BT_LIB)
    assert '"$systemctl" show -p MainPID --value "$unit"' in text
    assert 'readlink "$proc/$pid/ns/mnt"' in text and 'readlink "$proc/1/ns/mnt"' in text


def test_the_rules_describe_the_namespace_free_dropin_45():
    sbc = _read(os.path.join(REPO, ".claude", "rules-reference", "bkshading-sbc.md"))
    assert "`ProtectSystem=no` `ProtectHome=no` `PrivateTmp=no`" in sbc
    assert "= `[Service]` `ProtectSystem=full`" not in sbc
    main = _read(os.path.join(REPO, ".claude", "rules-reference", "bkshading.md"))
    assert "StateDirectory=bluetooth" in main


def test_the_dropin_resets_every_mount_namespace_key_of_the_bluez_unit_45(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    lines = _read(_bond_dropin(root)).splitlines()
    assert lines[0] == "[Service]", lines
    for key in BLUEZ_MOUNT_NS_KEYS:
        assert f"{key}=no" in lines, (key, lines)


def test_check_without_bluez_fails_once_not_again_for_bluetoothd_45(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    os.remove(_sbc_paths(root)["bluez_marker"])
    r, _c, _b = _run_provision("--check", root, bluez_present=False, bt_mainpid="0")
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert "FAIL: bluez not installed" in r.stderr, r.stderr
    assert "bluetoothd is not running" not in r.stderr, r.stderr
