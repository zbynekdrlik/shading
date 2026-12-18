"""shading#45 (design comment 7782210354, root cause 2): `--install` dropped a board's own
`BKSHADING_RELAY_ID=<id>` line from /etc/bkshading/relay.env.

The relay announces itself to the venue service under `--relay-id` / `BKSHADING_RELAY_ID`, else
under the hostname (bkshading/relay/src/main.rs). cam4-shading's hostname is `handheld-1`, and
strih-pp names it `register:cam4-shading`, so after an `--install` that dropped the line the block
read unreachable. The id rule is the relay's and the service's own `valid_relay_id`
(relay/src/register.rs, service/src/registry.rs): 1-64 chars of `[A-Za-z0-9._-]`.

So relay.env = camera-box's lines + an optional valid id line + the relay's own transport lines:
  * `--install` keeps a valid id line; an invalid one is dropped with a WARNING naming it, a
    duplicate is refused (both dropped, WARNING) like the transport keys; the transport lines stay;
  * `--check` names the id in its OK row (or says the relay registers under the hostname) and FAILs
    an invalid or duplicate id line, named.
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

# cam4-shading's relay.env as read live 16.12.2026 (shading#45): hostname handheld-1
CAM4_ID = "BKSHADING_RELAY_ID=cam4-shading"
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


def test_install_keeps_cam4s_relay_id_and_its_bluetooth_lines_45(tmp_path):
    # the live case: all four lines of cam4-shading's relay.env survive a re-install
    root = str(tmp_path)
    env = _install(root)
    assert "BKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register" in _camera_box_text()
    _write(env, _camera_box_text() + CAM4_ID + "\n" + CAM4_BLE)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text() + CAM4_ID + "\n" + CAM4_BLE, _read(env)
    assert "dropped" not in r.stdout + r.stderr, (r.stdout, r.stderr)
    wrote = [ln for ln in r.stdout.splitlines() if f"wrote {env}" in ln]
    assert len(wrote) == 1 and "cam4-shading" in wrote[0], r.stdout


def test_install_keeps_the_id_wherever_it_stood_45(tmp_path):
    # the relay's own switch appends its transport lines after the id, or a hand put the id last
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + CAM4_BLE + CAM4_ID + "\n")
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text() + CAM4_ID + "\n" + CAM4_BLE, _read(env)


def test_check_names_the_relay_id_in_its_ok_row_45(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + CAM4_ID + "\n" + CAM4_BLE)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    ok = _ok_row(r)
    assert "cam4-shading" in ok and "BKSHADING_TRANSPORT=ble" in ok, ok


def test_check_without_an_id_says_the_hostname_45(tmp_path):
    root = str(tmp_path)
    _install(root)
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert "the hostname" in _ok_row(r), r.stdout


BAD_IDS = [
    "BKSHADING_RELAY_ID=",
    "BKSHADING_RELAY_ID=cam 4",
    "BKSHADING_RELAY_ID=cam4/shading",
    'BKSHADING_RELAY_ID="cam4-shading"',
    "BKSHADING_RELAY_ID=" + "a" * 65,
    "BKSHADING_RELAY_ID=kamera-č4",
]


@pytest.mark.parametrize("line", BAD_IDS)
def test_install_drops_an_invalid_id_with_a_warning_and_keeps_the_transport_45(tmp_path, line):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + line + "\n" + CAM4_BLE)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text() + CAM4_BLE, _read(env)
    assert re.search(rf"WARNING: .*dropped '{re.escape(line)}'", r.stderr), r.stderr
    r2, _c2, _b2 = _run_provision("--check", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)


@pytest.mark.parametrize("line", BAD_IDS)
def test_check_fails_an_invalid_id_and_names_it_45(tmp_path, line):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + line + "\n")
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert [ln for ln in r.stderr.splitlines() if "FAIL" in ln and line in ln], r.stderr
    assert REGISTER_OK not in r.stdout, r.stdout


def test_a_duplicate_id_is_refused_like_a_transport_key_45(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + CAM4_ID + "\n" + CAM4_BLE + "BKSHADING_RELAY_ID=handheld-1\n")
    r, _c, _b = _run_provision("--check", root)
    assert r.returncode == 1, (r.stdout, r.stderr)
    assert re.search(r"FAIL: .*BKSHADING_RELAY_ID twice", r.stderr), r.stderr
    r2, _c2, _b2 = _run_provision("--install", root)
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    assert _read(env) == _camera_box_text() + CAM4_BLE, _read(env)
    for ln in (CAM4_ID, "BKSHADING_RELAY_ID=handheld-1"):
        assert re.search(rf"WARNING: .*dropped '{re.escape(ln)}'", r2.stderr), (ln, r2.stderr)


def test_an_invalid_transport_set_does_not_drop_a_valid_id_45(tmp_path):
    root = str(tmp_path)
    env = _install(root)
    _write(env, _camera_box_text() + CAM4_ID + "\nBKSHADING_TRANSPORT=ble\n")
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text() + CAM4_ID + "\n", _read(env)


def test_the_id_rule_is_the_relays_and_the_services_45():
    # the shell rule names the same 1-64 [A-Za-z0-9._-] as both Rust `valid_relay_id`s
    repo = os.path.normpath(os.path.join(HERE, "..", ".."))
    for rel in ("bkshading/relay/src/register.rs", "bkshading/service/src/registry.rs"):
        text = _read(os.path.join(repo, rel))
        assert "(1..=64).contains(&id.len())" in text, rel
        assert "c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')" in text, rel


def test_install_keeps_an_id_of_exactly_64_characters_45(tmp_path):
    # the upper bound of `valid_relay_id` is inclusive (`(1..=64)`)
    root = str(tmp_path)
    env = _install(root)
    line = "BKSHADING_RELAY_ID=" + "a" * 64
    _write(env, _camera_box_text() + line + "\n")
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert _read(env) == _camera_box_text() + line + "\n", _read(env)
