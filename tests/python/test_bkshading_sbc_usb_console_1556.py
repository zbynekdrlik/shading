"""shading#45 (camera-box issue 1556, 15.12.2026): the handheld Orange's USB rescue console.

A lost WiFi password left the board unreachable without pulling its SD card. With `g_cdc` loaded at boot
and a getty on ttyGS0, a cable from the board's OTG port to a PC gives a login on /dev/ttyACM0 there.
  * --install writes /etc/modules-load.d/bkshading-usb-console.conf = `g_cdc` and enables
    serial-getty@ttyGS0.service (never started) inside the script's rw root window;
  * the NORMAL login prompt: the install never writes an autologin. One already on the box is left alone,
    said by --install and named as a WARNING by --check (the owner decides);
  * a board with no USB device controller (/sys/class/udc empty) is SKIPPED with a log line.
The real script runs against the board-tool fakes (bkshading_sbc_fakes_808.py).
"""
import os
import re
import sys

import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import (
    REPO,
    RO_OPTS,
    _read,
    _run_provision,
    _sbc_paths,
)

GETTY = "serial-getty@ttyGS0.service"
AUTOLOGIN = ("[Service]\nExecStart=\n"
             "ExecStart=-/sbin/agetty --autologin root --keep-baud 115200,57600,38400,9600 %I $TERM\n")


def _conf(root):
    return os.path.join(_sbc_paths(root)["modules_load"], "bkshading-usb-console.conf")


def _install(root, **kw):
    r, calls, _b = _run_provision("--install", root, **kw)
    assert r.returncode == 0, (r.stdout, r.stderr)
    return r, _read(calls).splitlines()


def _dropin(root, text, unit="serial-getty@ttyGS0.service.d", name="autologin.conf"):
    p = os.path.join(_sbc_paths(root)["unit_dir"], unit, name)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w", encoding="utf-8") as f:
        f.write(text)
    return p


def _files(root):
    """Every file --install may write, path -> text (the harness' own logs and fakes left out)."""
    out = {}
    for top in ("etc", "systemd-system"):
        for d, _dirs, names in os.walk(os.path.join(root, top)):
            for n in names:
                out[os.path.join(d, n)] = _read(os.path.join(d, n))
    return out


def test_install_writes_the_module_file_and_only_enables_the_getty(tmp_path):
    root = str(tmp_path)
    r, log = _install(root)
    assert _read(_conf(root)) == "g_cdc\n"
    assert os.stat(_conf(root)).st_mode & 0o777 == 0o644
    assert [ln for ln in log if GETTY in ln and not ln.startswith("is-enabled")] == ["enable " + GETTY], log
    assert "musb-hdrc.4.auto" in r.stdout and "/dev/ttyACM0" in r.stdout, r.stdout
    assert os.listdir(_sbc_paths(root)["modules_load"]) == ["bkshading-usb-console.conf"], "no temp file left"


def test_install_never_writes_an_autologin(tmp_path):
    root = str(tmp_path)
    _install(root)
    assert not [p for p, text in _files(root).items() if "autologin" in p + text]
    assert not os.path.exists(os.path.join(_sbc_paths(root)["unit_dir"], GETTY + ".d"))


def test_install_is_idempotent(tmp_path):
    root = str(tmp_path)
    _install(root)
    before, st = _files(root), os.stat(_conf(root))
    _install(root)
    assert _files(root) == before
    assert os.stat(_conf(root)).st_ino == st.st_ino, "an identical file is not rewritten"


def test_install_replaces_a_wrong_module_file(tmp_path):
    root = str(tmp_path)
    os.makedirs(os.path.dirname(_conf(root)))
    with open(_conf(root), "w", encoding="utf-8") as f:
        f.write("g_serial\n")
    _install(root)
    assert _read(_conf(root)) == "g_cdc\n"


def test_install_writes_only_inside_the_rw_root_window(tmp_path):
    """A board whose root cannot be made writable keeps its files: the console is not written before the
    remount. On a working one the getty is enabled before the root goes back to ro."""
    root = str(tmp_path)
    bad = os.path.join(root, "mount-fails")
    with open(bad, "w", encoding="utf-8") as f:
        f.write("#!/usr/bin/env bash\nexit 1\n")
    os.chmod(bad, 0o755)
    r, calls, _b = _run_provision("--install", root, root_opts=RO_OPTS, env_extra={"BKSHADING_SBC_MOUNT": bad})
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert not os.path.exists(_conf(root))
    assert not os.path.exists(calls) or GETTY not in _read(calls)
    r, _log = _install(root, root_opts=RO_OPTS)
    out = r.stdout
    assert out.index("remounting rw") < out.index("enabled " + GETTY) < out.index("root back to read-only"), out


def test_install_skips_a_board_without_a_device_controller(tmp_path):
    root = str(tmp_path)
    r, log = _install(root, udc=())
    assert re.search(r"SKIP: USB rescue console.*no USB device controller", r.stdout), r.stdout
    assert not os.path.exists(_conf(root))
    assert not [ln for ln in log if GETTY in ln], log
    r2, _c, _b = _run_provision("--check", root, udc=())
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    assert re.search(r"SKIP: USB rescue console.*no USB device controller", r2.stdout), r2.stdout


def test_install_skips_a_kernel_without_the_udc_class(tmp_path):
    root = str(tmp_path)
    r, _log = _install(root, env_extra={"BKSHADING_SBC_UDC_SYSFS": os.path.join(root, "nowhere")})
    assert "SKIP: USB rescue console" in r.stdout, r.stdout
    assert not os.path.exists(_conf(root))


def test_install_stops_when_the_module_file_cannot_be_written(tmp_path):
    root = str(tmp_path)
    os.makedirs(_conf(root))  # a directory in the file's place
    open(os.path.join(_conf(root), "x"), "w").close()
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert "could not write" in r.stderr and "bkshading-usb-console.conf" in r.stderr, r.stderr


def test_check_grades_all_three(tmp_path):
    root = str(tmp_path)
    _install(root)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert re.search(r"OK: .*bkshading-usb-console\.conf loads g_cdc", r.stdout), r.stdout
    assert re.search(r"OK: serial-getty@ttyGS0\.service enabled", r.stdout), r.stdout
    assert re.search(r"OK: USB device controller present \(musb-hdrc\.4\.auto\)", r.stdout), r.stdout
    assert "autologin" not in r.stdout + r.stderr


@pytest.mark.parametrize("text", [None, "g_serial\n", ""])
def test_check_fails_a_missing_or_changed_module_file(tmp_path, text):
    root = str(tmp_path)
    _install(root)
    os.remove(_conf(root))
    if text is not None:
        with open(_conf(root), "w", encoding="utf-8") as f:
            f.write(text)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert re.search(r"FAIL: .*bkshading-usb-console\.conf missing or differs.*re-run --install", r.stderr), r.stderr


def test_check_fails_a_getty_that_is_not_enabled(tmp_path):
    root = str(tmp_path)
    _install(root)
    r, _c, _b = _run_provision("--check", root, disabled_units=(GETTY,))
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert re.search(r"FAIL: serial-getty@ttyGS0\.service not enabled \(is-enabled=disabled\).*re-run --install",
                     r.stderr), r.stderr


def test_check_fails_a_provisioned_console_whose_controller_is_gone(tmp_path):
    root = str(tmp_path)
    _install(root)
    r, _c, _b = _run_provision("--check", root, udc=())
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert re.search(r"FAIL: USB rescue console.*no USB device controller", r.stderr), r.stderr


@pytest.mark.parametrize("unit,name,text", [
    ("serial-getty@ttyGS0.service.d", "autologin.conf", AUTOLOGIN),
    ("serial-getty@.service.d", "override.conf", AUTOLOGIN),  # every serial getty, ttyGS0 included
    ("serial-getty@ttyGS0.service.d", "x.conf", "[Service]\nExecStart=\nExecStart=-/sbin/agetty -a root %I\n"),
    ("serial-getty@ttyGS0.service.d", "y.conf",
     "[Service]\nExecStart=\nExecStart=-/sbin/agetty \\\n  --autologin root %I\n"),
])
def test_an_autologin_on_the_box_is_left_and_named(tmp_path, unit, name, text):
    root = str(tmp_path)
    p = _dropin(root, text, unit, name)
    r, _log = _install(root)
    assert _read(p) == text, "--install never touches it"
    assert re.search(rf"WARNING: .*{re.escape(p)}.*without a password.*left as it is", r.stderr), r.stderr
    r2, _c, _b = _run_provision("--check", root)
    assert r2.returncode == 0, "a WARNING, not a FAIL: the owner decides"
    assert re.search(rf"WARNING: .*{re.escape(p)}.*without a password", r2.stderr), r2.stderr


@pytest.mark.parametrize("text", [
    "# --autologin was here\n[Service]\nRestartSec=1\n",
    "[Service]\nExecStart=\nExecStart=-/sbin/agetty -o '-- \\\\u' --keep-baud 115200 - $TERM\n",
])
def test_a_drop_in_without_an_autologin_is_no_warning(tmp_path, text):
    root = str(tmp_path)
    _dropin(root, text, name="other.conf")
    r, _log = _install(root)
    r2, _c, _b = _run_provision("--check", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    assert "without a password" not in r.stderr + r2.stderr


def test_the_gadgets_usb0_is_never_the_camera_link():
    """g_cdc adds a CDC-ECM `usb0` on the board. The camera link file claims cdc_ncm of vendor 1edb only."""
    text = _read(os.path.join(REPO, "scripts", "lib", "bkshading-camera-link.sh"))
    match = text.split("[Match]\n", 1)[1].split("\n\n", 1)[0]
    assert match.splitlines() == ["Driver=cdc_ncm", "Property=ID_VENDOR_ID=1edb"]


# --- PR #59 review: the module file + an enabled getty do not prove the gadget runs this boot ---------

def test_check_warns_when_the_gadget_is_not_loaded_this_boot(tmp_path):
    root = str(tmp_path)
    _install(root)
    missing = os.path.join(root, "sys-module-g_cdc")
    r, _c, _b = _run_provision("--check", root, env_extra={"BKSHADING_SBC_GADGET_MODULE_DIR": missing})
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert "WARNING: g_cdc is not loaded this boot" in r.stdout, r.stdout
    os.makedirs(missing)
    r2, _c2, _b2 = _run_provision("--check", root, env_extra={"BKSHADING_SBC_GADGET_MODULE_DIR": missing})
    assert "OK: g_cdc loaded" in r2.stdout, r2.stdout
