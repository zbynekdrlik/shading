"""shading#94: relay.env names the one address besides the board that may use the focus routes.

On a wireless camera autofocus runs on the cambox and the relay on the Orange, so the board's
relay.env carries `BKSHADING_FOCUS_PEER=<the cambox's IPv4>` (relay/src/main.rs clap env,
relay/src/http/focus.rs `focus_peer`, proto/src/rig.rs `rig_ipv4`). It is one more optional line:
  * `--install` keeps a valid one, after the machine lines and before the transport lines; an
    invalid or repeated one is dropped with a WARNING naming it, and every other line stays;
  * `--check` names it in its OK row (or says focus is only for the board itself) and FAILs an
    invalid or repeated one, named.
The real script runs against the board-tool fakes (bkshading_sbc_fakes_808.py).
"""
import os
import re
import sys

import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import (
    _lib_call,
    _read,
    _run_provision,
    _sbc_paths,
)

PEER = "BKSHADING_FOCUS_PEER=10.77.9.63\n"
CAM3_ID = "BKSHADING_RELAY_ID=cam3-shading\n"
CAM3_MACHINE = "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=10.77.9.197\n"
BLE = "BKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS=0C:43:14:8F:52:89\n"


def _camera_box_text():
    return _lib_call("bkshading_sbc_relay_env_text")


def _provision(mode, root, rc=0):
    r, _c, _b = _run_provision(mode, root)
    assert r.returncode == rc, (r.stdout, r.stderr)
    return r


@pytest.fixture
def board(tmp_path):
    """An installed board: its root and its relay.env."""
    root = str(tmp_path)
    _provision("--install", root)
    return root, _sbc_paths(root)["relay_env"]


def _write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def test_install_keeps_the_peer_with_every_other_kind_in_order_94(board):
    root, env = board
    _write(env, _camera_box_text() + PEER + BLE + CAM3_MACHINE + CAM3_ID)
    r = _provision("--install", root)
    assert _read(env) == _camera_box_text() + CAM3_ID + CAM3_MACHINE + PEER + BLE, _read(env)
    assert "dropped" not in r.stdout + r.stderr, (r.stdout, r.stderr)
    wrote = [ln for ln in r.stdout.splitlines() if f"wrote {env}" in ln]
    assert len(wrote) == 1 and "focus for: the board itself and 10.77.9.63" in wrote[0], r.stdout


def test_check_names_who_may_use_focus_94(board):
    root, env = board
    assert "focus for: the board itself only" in _provision("--check", root).stdout
    _write(env, _camera_box_text() + PEER)
    r = _provision("--check", root)
    assert "focus for: the board itself and 10.77.9.63 (BKSHADING_FOCUS_PEER)" in r.stdout, r.stdout


BAD = [
    "BKSHADING_FOCUS_PEER=",
    "BKSHADING_FOCUS_PEER=cam3",
    "BKSHADING_FOCUS_PEER=10.77.9",
    "BKSHADING_FOCUS_PEER=10.77.9.063",
    "BKSHADING_FOCUS_PEER=10.77.9.256",
    "BKSHADING_FOCUS_PEER=10.77.9.0/24",
    "BKSHADING_FOCUS_PEER=10.77.9.63,10.77.9.64",
    'BKSHADING_FOCUS_PEER="10.77.9.63"',
    "BKSHADING_FOCUS_PEER= 10.77.9.63",
    "BKSHADING_FOCUS_PEER=127.0.0.1",
    "BKSHADING_FOCUS_PEER=169.254.1.1",
    "BKSHADING_FOCUS_PEER=0.0.0.0",
    "BKSHADING_FOCUS_PEER=::1",
    "BKSHADING_FOCUS_PEER",
]


@pytest.mark.parametrize("line", BAD)
def test_a_bad_peer_fails_the_check_and_install_drops_only_it_94(board, line):
    root, env = board
    _write(env, _camera_box_text() + CAM3_ID + line + "\n" + BLE)
    r = _provision("--check", root, rc=1)
    assert [ln for ln in r.stderr.splitlines()
            if "FAIL" in ln and "the focus peer" in ln and f"'{line}'" in ln], r.stderr
    r = _provision("--install", root)
    assert _read(env) == _camera_box_text() + CAM3_ID + BLE, _read(env)
    assert re.search(rf"WARNING: dropped '{re.escape(line)}'", r.stderr), r.stderr


def test_a_repeated_peer_is_refused_and_both_are_dropped_94(board):
    root, env = board
    other = "BKSHADING_FOCUS_PEER=10.77.9.64\n"
    _write(env, _camera_box_text() + PEER + BLE + other)
    r = _provision("--check", root, rc=1)
    assert re.search(r"FAIL: .*BKSHADING_FOCUS_PEER twice", r.stderr), r.stderr
    r = _provision("--install", root)
    assert _read(env) == _camera_box_text() + BLE, _read(env)
    for line in (PEER, other):
        assert f"WARNING: dropped '{line.strip()}'" in r.stderr, r.stderr


def test_a_bad_transport_set_does_not_drop_the_peer_94(board):
    root, env = board
    _write(env, _camera_box_text() + PEER + "BKSHADING_TRANSPORT=ble\n")
    _provision("--install", root)
    assert _read(env) == _camera_box_text() + PEER, _read(env)
