"""shading#45 line (d): `--install` dropped a board's power-machine lines from
/etc/bkshading/relay.env.

The relay names its machine in `GET /api/status` (rig-service contract v2, shading#54) from
`/etc/mediabox/machine.json`, else from relay.env's `BKSHADING_MACHINE_NAME=<name>` and
`BKSHADING_MACHINE_ADDRESSES=<comma-separated IPv4>` (bkshading/relay/src/main.rs clap env,
relay/src/power.rs `machine_from_env`, proto/src/rig.rs `machine` + `rig_address`). Live
18.12.2026, cam3-shading carries both lines; an `--install` from v0.2.34 dropped them as lines
that are "not camera-box's or the relay's".

So relay.env = camera-box's lines + an optional valid id line + an optional valid machine set +
the relay's own transport lines:
  * `--install` keeps a valid machine set (the relay's own rule: the name non-empty, every
    address a dotted-quad IPv4 that is not loopback, link-local or unspecified); an invalid set
    is dropped with a WARNING naming each line, a repeated key refuses the set, and the id and
    the transport lines stay;
  * `--check` names the machine in its OK row and FAILs an invalid set, named.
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

# cam3-shading's power-machine lines as read live 18.12.2026 (shading#45 line d)
CAM3_MACHINE = "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=10.77.9.197\n"
CAM4_ID = "BKSHADING_RELAY_ID=cam4-shading\n"
CAM4_BLE = "BKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS=0C:43:14:8F:52:89\n"
REGISTER_OK = "registers the relay with http://strih.lan:8770/api/relays/register"


def _camera_box_text():
    return _lib_call("bkshading_sbc_relay_env_text")


def _install(root):
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    return _sbc_paths(root)["relay_env"]


def _write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def _ok_row(r):
    ok = [ln for ln in r.stdout.splitlines() if REGISTER_OK in ln]
    assert len(ok) == 1, (r.stdout, r.stderr)
    return ok[0]


def _reinstall(root, env, text):
    _write(env, text)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    return r


def test_install_keeps_cam3s_machine_lines_45(tmp_path):
    # the live case: cam3-shading's two machine lines survive a re-install, nothing dropped
    root = str(tmp_path)
    env = _install(root)
    r = _reinstall(root, env, _camera_box_text() + CAM3_MACHINE)
    assert _read(env) == _camera_box_text() + CAM3_MACHINE, _read(env)
    assert "dropped" not in r.stdout + r.stderr, (r.stdout, r.stderr)
    wrote = [ln for ln in r.stdout.splitlines() if f"wrote {env}" in ln]
    assert len(wrote) == 1 and "cam3-shading (10.77.9.197)" in wrote[0], r.stdout


def test_install_keeps_machine_id_and_transport_together_in_order_45(tmp_path):
    # whatever order the lines stood in: camera-box's, the id, the machine, the transport
    root = str(tmp_path)
    env = _install(root)
    mixed = (_camera_box_text() + "BKSHADING_MACHINE_ADDRESSES=10.77.9.197\n" + CAM4_BLE
             + CAM4_ID + "BKSHADING_MACHINE_NAME=cam3-shading\n")
    _reinstall(root, env, mixed)
    assert _read(env) == _camera_box_text() + CAM4_ID + CAM3_MACHINE + CAM4_BLE, _read(env)


def test_install_keeps_a_name_without_addresses_and_several_addresses_45(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    _reinstall(root, env, _camera_box_text() + "BKSHADING_MACHINE_NAME=cam3-shading\n")
    assert _read(env) == _camera_box_text() + "BKSHADING_MACHINE_NAME=cam3-shading\n"
    two = "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=10.77.9.197, 10.76.9.197\n"
    _reinstall(root, env, _camera_box_text() + two)
    assert _read(env) == _camera_box_text() + two, _read(env)


def test_check_names_the_machine_in_its_ok_row_45(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + CAM3_MACHINE)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert "the power machine: cam3-shading (10.77.9.197)" in _ok_row(r), r.stdout


def test_check_without_machine_lines_says_none_45(tmp_path):
    root = str(tmp_path)
    _install(root)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert "the power machine: none" in _ok_row(r), r.stdout


BAD_SETS = [
    "BKSHADING_MACHINE_NAME=\n",
    "BKSHADING_MACHINE_NAME=   \n",
    'BKSHADING_MACHINE_NAME="cam3-shading"\n',
    "BKSHADING_MACHINE_NAME=cam$HOSTNAME\n",
    "BKSHADING_MACHINE_NAME=cam${X}3\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=10.77.9\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=010.77.9.197\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=10.77.9.256\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=127.0.0.1\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=169.254.3.4\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=0.0.0.0\n",
    "BKSHADING_MACHINE_NAME=cam3-shading\nBKSHADING_MACHINE_ADDRESSES=10.77.9.197,strih.lan\n",
    "BKSHADING_MACHINE_ADDRESSES=10.77.9.197\n",
]


@pytest.mark.parametrize("bad", BAD_SETS)
def test_install_drops_an_invalid_machine_set_and_keeps_the_rest_45(tmp_path, bad):
    root = str(tmp_path)
    env = _install(root)
    r = _reinstall(root, env, _camera_box_text() + CAM4_ID + bad + CAM4_BLE)
    assert _read(env) == _camera_box_text() + CAM4_ID + CAM4_BLE, _read(env)
    for line in bad.splitlines():
        assert re.search(rf"WARNING: .*dropped '{re.escape(line)}'", r.stderr), (line, r.stderr)
    r2, _c2, _b2 = _run_provision("--check", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)


@pytest.mark.parametrize("bad", BAD_SETS)
def test_check_fails_an_invalid_machine_set_45(tmp_path, bad):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + bad)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert [ln for ln in r.stderr.splitlines() if "FAIL" in ln and "power machine" in ln], r.stderr
    assert REGISTER_OK not in r.stdout, r.stdout


@pytest.mark.parametrize("key", ["BKSHADING_MACHINE_NAME", "BKSHADING_MACHINE_ADDRESSES"])
def test_a_repeated_machine_key_is_refused_45(tmp_path, key):
    root = str(tmp_path)
    env = _install(root)
    extra = f"{key}=10.77.9.198\n" if key.endswith("ADDRESSES") else f"{key}=cam3\n"
    _write(env, _camera_box_text() + CAM3_MACHINE + extra)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert re.search(rf"FAIL: .*{key} twice", r.stderr), r.stderr
    r2 = _reinstall(root, env, _camera_box_text() + CAM3_MACHINE + extra)
    assert _read(env) == _camera_box_text(), _read(env)
    for line in (CAM3_MACHINE + extra).splitlines():
        assert re.search(rf"WARNING: .*dropped '{re.escape(line)}'", r2.stderr), (line, r2.stderr)


def test_the_machine_rule_is_the_relays_45():
    # the shell rule mirrors the Rust parser it stands in for: relay.env keys, trimmed name,
    # comma split with empties skipped, Ipv4Addr minus loopback / link-local / unspecified
    repo = os.path.normpath(os.path.join(HERE, "..", ".."))
    main = _read(os.path.join(repo, "bkshading/relay/src/main.rs"))
    assert 'env = "BKSHADING_MACHINE_NAME"' in main and 'env = "BKSHADING_MACHINE_ADDRESSES"' in main
    power = _read(os.path.join(repo, "bkshading/relay/src/power.rs"))
    assert ".split(',')" in power and ".filter(|a| !a.is_empty())" in power
    rig = _read(os.path.join(repo, "bkshading/proto/src/rig.rs"))
    assert "let ip: Ipv4Addr = raw" in rig
    assert "ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()" in rig
