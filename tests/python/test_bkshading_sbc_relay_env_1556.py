"""Issue 1556 (shading v0.2.24, shading issue 45): the handheld Orange switches between its camera's
USB-C and Bluetooth from the shading panel, and its RELAY writes `/etc/bkshading/relay.env` itself.

The pinned contract (tests/fixtures/shading_pinned_rest/CONTRACT.md, "Bluetooth from the panel"): a
switch sets `BKSHADING_TRANSPORT=rest|ble` and `BKSHADING_BLE_ADDRESS=<MAC>` (replaced in place or
appended, every other line byte for byte, temp file + rename), then the relay exits 75 so systemd's
`Restart=on-failure` starts it again and `EnvironmentFile=` re-reads the file.

So relay.env = camera-box's lines (`bkshading_sbc_relay_env_text`) + optionally the relay's own two:
  * `--check` passes with or without them and names them in its OK line; a malformed value, a duplicate
    key, `ble` without an address, or a line that is neither camera-box's nor the relay's FAILs, named;
  * `--install` keeps a valid set of the relay's lines (a blind rewrite put the Orange back on USB-C)
    and rewrites camera-box's; an invalid set is never carried over, and it says so.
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
    _lib_call,
    _read,
    _run_provision,
    _sbc_paths,
)

UNIT = os.path.join(REPO, "systemd", "bkshading-relay.service")
CONTRACT = os.path.join(REPO, "docs", "CONTRACT.md")
# cam5's Pocket 4K, the address of the live Bluetooth test on 14.12.2026 (shading issue 45)
ADDR = "B4:E3:F9:4B:12:08"
REGISTER_OK = "registers the relay with http://strih.lan:8770/api/relays/register"


def _relay_switch(text, transport, address=None):
    """The relay's own relay.env write, line for line as shading v0.2.24 `env_with_transport`
    (relay/src/admin/rootfs.rs): the first line of each key replaced in place, later duplicates
    dropped, a missing key appended, every other line kept byte for byte. `rest` passes no address,
    so a switch back to USB-C leaves the old address line where it was."""
    want = [("BKSHADING_TRANSPORT", transport)] + ([("BKSHADING_BLE_ADDRESS", address)] if address else [])
    done = [False] * len(want)
    out = ""
    for line in text.splitlines(keepends=True):
        key = line.split("=")[0].strip()
        idx = next((i for i, (k, _v) in enumerate(want) if k == key), None)
        if idx is None:
            out += line
        elif not done[idx]:
            done[idx] = True
            out += "{}={}".format(*want[idx]) + ("\n" if line.endswith("\n") else "")
    for i, (k, v) in enumerate(want):
        if not done[i]:
            if out and not out.endswith("\n"):
                out += "\n"
            out += f"{k}={v}\n"
    return out


def _camera_box_text():
    return _lib_call("bkshading_sbc_relay_env_text")


def _install(root):
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    return _sbc_paths(root)["relay_env"]


def _write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def _check(root):
    r, _c, _b = _run_provision("--check", root)
    return r


def test_the_fake_switch_matches_the_contracts_wording_1556():
    # the harness models the pinned contract, not a guess: the two keys, the values, the exit code
    text = _read(CONTRACT)
    assert "`BKSHADING_TRANSPORT=rest|ble`" in text
    assert "`BKSHADING_BLE_ADDRESS=<MAC>` (replaced in place or" in text
    assert "`BKSHADING_BLE_ADDRESS=AA:BB:CC:DD:EE:FF`" in text
    assert "exiting with code 75" in text
    base = "A=1\nBKSHADING_TRANSPORT=ble\nB=2\nBKSHADING_TRANSPORT=x\n"
    assert _relay_switch(base, "rest") == "A=1\nBKSHADING_TRANSPORT=rest\nB=2\n"
    assert _relay_switch("A=1", "ble", ADDR) == f"A=1\nBKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS={ADDR}\n"


def test_check_passes_with_the_relays_bluetooth_lines_and_names_them_1556(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _relay_switch(_read(env), "ble", ADDR))
    r = _check(root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    ok = [ln for ln in r.stdout.splitlines() if REGISTER_OK in ln]
    assert len(ok) == 1, r.stdout
    assert "BKSHADING_TRANSPORT=ble" in ok[0] and f"BKSHADING_BLE_ADDRESS={ADDR}" in ok[0], ok[0]


def test_check_passes_after_the_switch_back_to_usb_c_1556(tmp_path):
    # back on USB-C the relay rewrites only the transport line; the address line stays where it was
    root = str(tmp_path)
    env = _install(root)
    _write(env, _relay_switch(_relay_switch(_read(env), "ble", ADDR), "rest"))
    assert f"BKSHADING_TRANSPORT=rest\nBKSHADING_BLE_ADDRESS={ADDR}\n" in _read(env)
    r = _check(root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    ok = [ln for ln in r.stdout.splitlines() if REGISTER_OK in ln]
    assert len(ok) == 1 and "BKSHADING_TRANSPORT=rest" in ok[0], r.stdout


def test_check_without_the_relays_lines_is_unchanged_1556(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    assert _read(env) == _camera_box_text()
    r = _check(root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert REGISTER_OK in r.stdout


def test_install_keeps_the_relays_own_lines_and_rewrites_camera_boxs_1556(tmp_path):
    # the bug: --install rewrote relay.env whole, so a re-provision put the Orange back on USB-C
    # and dropped the paired camera's address
    root = str(tmp_path)
    env = _install(root)
    stale = _camera_box_text().replace("http://strih.lan:8770", "http://10.77.8.70:8770")
    _write(env, _relay_switch(stale, "ble", ADDR))
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text() + f"BKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS={ADDR}\n"
    wrote = [ln for ln in r.stdout.splitlines() if f"wrote {env}" in ln]
    assert len(wrote) == 1 and "BKSHADING_TRANSPORT=ble" in wrote[0] and ADDR in wrote[0], r.stdout
    r2 = _check(root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)


# (the lines the relay-or-a-hand appended, what the FAIL must name)
BAD = [
    (["BKSHADING_TRANSPORT=bluetooth"], "BKSHADING_TRANSPORT=bluetooth"),
    (["BKSHADING_TRANSPORT=BLE", "BKSHADING_BLE_ADDRESS=" + ADDR], "BKSHADING_TRANSPORT=BLE"),
    (["BKSHADING_TRANSPORT=ble", "BKSHADING_BLE_ADDRESS=" + ADDR.lower()], "BKSHADING_BLE_ADDRESS=" + ADDR.lower()),
    (["BKSHADING_TRANSPORT=ble", "BKSHADING_BLE_ADDRESS=B4:E3:F9:4B:12"], "BKSHADING_BLE_ADDRESS=B4:E3:F9:4B:12"),
    (["BKSHADING_TRANSPORT=ble", "BKSHADING_BLE_ADDRESS=B4-E3-F9-4B-12-08"], "BKSHADING_BLE_ADDRESS=B4-E3-F9-4B-12-08"),
    (["BKSHADING_TRANSPORT=ble", f'BKSHADING_BLE_ADDRESS="{ADDR}"'], f'BKSHADING_BLE_ADDRESS="{ADDR}"'),
    (["BKSHADING_TRANSPORT=ble"], "BKSHADING_TRANSPORT=ble without a BKSHADING_BLE_ADDRESS"),
    (["BKSHADING_TRANSPORT=ble", "BKSHADING_BLE_ADDRESS=" + ADDR, "BKSHADING_TRANSPORT=rest"], "BKSHADING_TRANSPORT twice"),
    (["FOO=bar"], "'FOO=bar'"),
    (["BKSHADING_CAMERA=10.55.0.1"], "'BKSHADING_CAMERA=10.55.0.1'"),
]


@pytest.mark.parametrize("lines,named", BAD, ids=[b[1] for b in BAD])
def test_check_fails_a_malformed_or_unknown_line_and_names_it_1556(tmp_path, lines, named):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _read(env) + "".join(ln + "\n" for ln in lines))
    r = _check(root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    fails = [ln for ln in r.stderr.splitlines() if named in ln]
    assert fails, (named, r.stderr)
    assert REGISTER_OK not in r.stdout, r.stdout


@pytest.mark.parametrize("lines,named", BAD, ids=[b[1] for b in BAD])
def test_install_never_carries_an_invalid_line_over_and_says_so_1556(tmp_path, lines, named):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _read(env) + "".join(ln + "\n" for ln in lines))
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text(), _read(env)
    for ln in lines:
        assert re.search(rf"(WARNING|NOTE): .*dropped.*{re.escape(ln)}", r.stdout + r.stderr), (ln, r.stdout, r.stderr)
    r2 = _check(root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
