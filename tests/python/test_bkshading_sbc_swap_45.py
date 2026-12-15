"""shading#45: every Linux box has active swap -- the handheld board's zram swap.

The board's root is read-only and its only disk is the microSD, so --install installs a oneshot unit
(bkshading-zram-swap.service) whose generated script sizes a zram device to the RAM, clamped 2-8 GiB, at
every boot. Enable-only like the rest of --install; --check FAILs while `swapon --show` is empty.
The real script runs against the board-tool fakes (bkshading_sbc_fakes_808.py); the generated swap script
runs against fake modprobe/zramctl/mkswap/swapon on PATH.
"""
import os
import pathlib
import re
import subprocess
import sys

import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import (
    REPO,
    _read,
    _run_provision,
    _sbc_paths,
)

SWAP_LIB = os.path.join(REPO, "scripts", "lib", "bkshading-sbc-swap.sh")
UNIT = "bkshading-zram-swap.service"
SCRIPT = "bkshading-zram-swap.sh"


def _lib(body, *args):
    return subprocess.run(["bash", "-c", f'set -euo pipefail\n. "{SWAP_LIB}"\n{body}', "t", *args],
                          capture_output=True, text=True, check=False)


@pytest.mark.parametrize("kib,mib", [
    ("1015808", "2048"),    # a 1 GiB board: the 2 GiB floor
    ("2097152", "2048"),
    ("4038656", "3944"),    # a 4 GiB Orange: its RAM
    ("16777216", "8192"),   # the 8 GiB ceiling
])
def test_the_size_is_the_ram_clamped_to_2_to_8_gib(kib, mib):
    r = _lib('bkshading_sbc_swap_size_mib "$1"', kib)
    assert r.returncode == 0, r.stderr
    assert r.stdout == mib + "\n"


@pytest.mark.parametrize("kib", ["", "0", "-5", "12x", "01"])
def test_an_unreadable_ram_size_is_refused(kib):
    r = _lib('bkshading_sbc_swap_size_mib "$1"', kib)
    assert r.returncode == 1 and r.stdout == ""


def test_install_writes_the_unit_and_script_and_only_enables_the_unit(tmp_path):
    root = str(tmp_path)
    r, calls, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    p = _sbc_paths(root)
    script = os.path.join(root, "usr", "local", "sbin", SCRIPT)
    assert _read(script) == _lib("bkshading_sbc_swap_script_text").stdout
    assert os.stat(script).st_mode & 0o777 == 0o755
    unit = _read(os.path.join(p["unit_dir"], UNIT))
    assert f"ExecStart={script} start\n" in unit and "WantedBy=multi-user.target\n" in unit
    log = _read(calls).splitlines()
    assert f"enable {UNIT}" in log, log
    assert not [ln for ln in log if UNIT in ln and ln.split()[0] in ("start", "restart")], log
    r2, _c2, _b2 = _run_provision("--check", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    assert "OK: swap active: /dev/zram0" in r2.stdout, r2.stdout


def test_check_fails_without_active_swap(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root, swap_active=False)
    assert r.returncode == 1
    assert "FAIL: no active swap (swapon --show is empty)" in r.stderr, r.stderr


def test_check_fails_a_missing_or_changed_swap_unit(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    unit = os.path.join(_sbc_paths(root)["unit_dir"], UNIT)
    with open(unit, "a") as f:
        f.write("# edited\n")
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 1 and re.search(r"FAIL: zram swap .* missing or differs", r.stderr), r.stderr
    os.remove(unit)
    r2, _c2, _b2 = _run_provision("--check", root)
    assert r2.returncode == 1 and "zram swap" in r2.stderr


def test_check_fails_a_swap_unit_that_is_not_enabled(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root, disabled_units=(UNIT,))
    assert r.returncode == 1
    assert f"FAIL: {UNIT} not enabled" in r.stderr, r.stderr


# --- the generated script on the board ------------------------------------------------------------------

def _board(tmp_path, mem_kib):
    """The generated script + fakes of the four tools it runs; each fake logs its argv."""
    bindir = tmp_path / "bin"
    bindir.mkdir()
    log = tmp_path / "tools.log"
    for tool, out in (("modprobe", ""), ("zramctl", "/dev/zram1"), ("mkswap", ""), ("swapon", ""),
                      ("swapoff", "")):
        f = bindir / tool
        f.write_text(f'#!/usr/bin/env bash\nprintf "{tool} %s\\n" "$*" >> "{log}"\n'
                     + (f'[ "$1" = --find ] && echo {out}\n' if out else "") + "exit 0\n")
        f.chmod(0o755)
    meminfo = tmp_path / "meminfo"
    meminfo.write_text(f"MemTotal:       {mem_kib} kB\nMemFree:         100000 kB\n")
    script = tmp_path / SCRIPT
    script.write_text(_lib("bkshading_sbc_swap_script_text").stdout)
    script.chmod(0o755)
    env = dict(os.environ, PATH=f"{bindir}:{os.environ['PATH']}", BKSHADING_ZRAM_MEMINFO=str(meminfo),
               BKSHADING_ZRAM_STATE=str(tmp_path / "state"))
    return script, log, env


def test_the_script_turns_on_a_zram_swap_sized_to_the_ram(tmp_path):
    script, log, env = _board(tmp_path, 4038656)
    r = subprocess.run([str(script), "start"], capture_output=True, text=True, env=env, check=False)
    assert r.returncode == 0, r.stderr
    assert pathlib.Path(log).read_text().splitlines() == [
        "swapon --show --noheadings",
        "modprobe zram",
        "zramctl --find --size 3944M",
        "mkswap /dev/zram1",
        "swapon --priority 100 /dev/zram1",
    ]
    assert (tmp_path / "state").read_text() == "/dev/zram1\n"
    r2 = subprocess.run([str(script), "stop"], capture_output=True, text=True, env=env, check=False)
    assert r2.returncode == 0, r2.stderr
    assert pathlib.Path(log).read_text().splitlines()[-2:] == ["swapoff /dev/zram1", "zramctl --reset /dev/zram1"]
    assert not (tmp_path / "state").exists()


def test_the_script_fails_loudly_on_an_unreadable_ram_size(tmp_path):
    script, log, env = _board(tmp_path, "")
    r = subprocess.run([str(script), "start"], capture_output=True, text=True, env=env, check=False)
    assert r.returncode == 1
    assert "MemTotal" in r.stderr
    assert not pathlib.Path(log).exists()


# --- PR #59 review: an image that already has a swap (Armbian's armbian-zram-config) ------------------

def test_the_script_adopts_a_swap_the_image_already_made(tmp_path):
    script, log, env = _board(tmp_path, 4038656)
    swapon = tmp_path / "bin" / "swapon"
    swapon.write_text(f'#!/usr/bin/env bash\nprintf "swapon %s\\n" "$*" >> "{log}"\n'
                      '[ "$1" = --show ] && echo "/dev/zram0 partition 1.9G 0B 5"\nexit 0\n')
    r = subprocess.run([str(script), "start"], capture_output=True, text=True, env=env, check=False)
    assert r.returncode == 0, r.stderr
    assert pathlib.Path(log).read_text().splitlines() == ["swapon --show --noheadings"]
    assert "already active" in r.stdout, r.stdout
    assert not (tmp_path / "state").exists()


def test_the_unit_runs_after_the_images_own_zram():
    unit = _lib('bkshading_sbc_swap_unit_text /usr/local/sbin/x').stdout
    assert re.search(r"^After=.*armbian-zram-config\.service", unit, re.MULTILINE), unit


def test_check_fails_a_swap_unit_that_failed(tmp_path):
    root = str(tmp_path)
    assert _run_provision("--install", root)[0].returncode == 0
    r, _c, _b = _run_provision("--check", root, failed_units=(UNIT,))
    assert r.returncode == 1
    assert f"FAIL: {UNIT} failed" in r.stderr, r.stderr
