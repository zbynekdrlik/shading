#!/usr/bin/env python3
"""The handheld SBC's WiFi rotate (issue 1595, owner 13.12.2026: the rig WiFi gets a new password, the
SSID stays). `scripts/bkshading-provision-sbc.sh --wifi-add` reads the new WiFi on STDIN and adds it as
a SECOND network block of /etc/wpa_supplicant/wpa_supplicant-wlan0.conf BELOW the old one (a lower
priority=, tagged id_str="bkshading-rotate-new"; supervisor ROZHODNUTÉ, ticket comment 7681103882: the
board never tries the new key before the AP switch); `--wifi-drop-old` drops the old block once the
board is COMPLETED on the tagged one and leaves the takeover's one-block shape.
The pure conf decisions (scripts/lib/bkshading-sbc-wifi-rotate.sh) are tested directly, the modes
through the provision harness of bkshading_sbc_fakes_808.py (a fake read-only root that the fake mount
really flips, a stateful wpa_cli).
"""
import hashlib
import json
import os
import pty
import shutil
import stat
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import (
    LIB,
    REPO,
    RO_OPTS,
    WIFI_PASS,
    WIFI_SSID,
    _net_state,
    _read,
    _run_provision,
    _sbc_paths,
)

ROTATE_LIB = os.path.join(REPO, "scripts", "lib", "bkshading-sbc-wifi-rotate.sh")
# low-entropy test words, never a real WiFi
NEW_PASS = "new rig words 1595"
THIRD_PASS = "third rig words 1595"


def _psk(password, ssid=WIFI_SSID):
    """IEEE 802.11i PSK = PBKDF2-HMAC-SHA1(passphrase, ssid, 4096, 32), independent of wpa_passphrase."""
    return hashlib.pbkdf2_hmac("sha1", password.encode(), ssid.encode(), 4096, 32).hex()


def _rot(fn, *args):
    """Run a rotate-lib function under the caller's set -euo pipefail; values ride as ARGUMENTS."""
    script = 'set -euo pipefail\n. "$1"\n. "$2"\nshift 2\nrc=0\n"$@" || rc=$?\nprintf "\\nRC=%s\\n" "$rc"\n'
    r = subprocess.run(["bash", "-c", script, "h", LIB, ROTATE_LIB, fn, *args], capture_output=True, text=True, check=False)
    assert r.returncode == 0 and "RC=" in r.stdout, (fn, r.stdout, r.stderr)
    out, rc = r.stdout.rsplit("\nRC=", 1)
    return int(rc.strip()), out


def _conf(*blocks, head="ctrl_interface=/run/wpa_supplicant\ncountry=SK\n"):
    return head + "".join("\nnetwork={{\n{}}}\n".format("".join(f"\t{kv}\n" for kv in b)) for b in blocks)


OLD_BLOCK = (f'ssid="{WIFI_SSID}"', "key_mgmt=WPA-PSK WPA-PSK-SHA256", "ieee80211w=1",
             'bgscan="simple:30:-65:300"', "psk=" + _psk(WIFI_PASS))
NEW_BLOCK = OLD_BLOCK[:-1] + ("psk=" + _psk(NEW_PASS),)   # the takeover's shape with the new key
TAG = 'id_str="bkshading-rotate-new"'


# ---- the pure lib ---------------------------------------------------------------------------------


def test_blocks_reads_the_takeovers_conf():
    rc, out = _rot("bkshading_sbc_wpa_conf_blocks", _conf(OLD_BLOCK))
    assert rc == 0, out
    assert out.split("\n")[0].split("\t") == ["4", "10", "0", f'"{WIFI_SSID}"', _psk(WIFI_PASS), ""]


def test_blocks_reads_a_negative_priority_and_the_rotate_tag():
    rc, out = _rot("bkshading_sbc_wpa_conf_blocks", _conf(OLD_BLOCK, NEW_BLOCK[:-1] + ("priority=-1", TAG, NEW_BLOCK[-1])))
    assert rc == 0, out
    rows = [r.split("\t") for r in out.strip().split("\n")]
    assert [(r[2], r[5]) for r in rows] == [("0", ""), ("-1", "new")]
    # another id_str is no tag; a priority must still be a whole number
    assert _rot("bkshading_sbc_wpa_conf_blocks", _conf(OLD_BLOCK + ('id_str="home"',)))[1].split("\t")[5].strip() == ""
    # a leading zero is octal to wpa_supplicant (strtol base 0): 010 is 8 there, so a decimal reading
    # here would put the new block ABOVE the old one (review round 2)
    for bad in ("priority=--1", "priority=-", "priority=1-", "priority=010", "priority=-01", "priority=00"):
        assert _rot("bkshading_sbc_wpa_conf_blocks", _conf(OLD_BLOCK + (bad,)))[0] == 1, bad
    for good in ("priority=0", "priority=-0", "priority=10", "priority=-7"):
        assert _rot("bkshading_sbc_wpa_conf_blocks", _conf(OLD_BLOCK + (good,)))[0] == 0, good
    rc, out = _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK + ("priority=010",)), WIFI_SSID, _psk(NEW_PASS))
    assert rc == 1 and "whole number" in out, out


def test_blocks_refuses_a_conf_it_does_not_understand_and_never_prints_a_value():
    secret = "0123456789abcdef" * 4
    bad = {
        "unknown key": _conf(OLD_BLOCK + ('sae_password="x"',)),
        "quoted passphrase": _conf(OLD_BLOCK[:-1] + ('psk="plain words here"',)),
        "repeated key": _conf(OLD_BLOCK + ("ieee80211w=2",)),
        "unclosed": f"ctrl_interface=/run/wpa_supplicant\nnetwork={{\n\tssid=\"x\"\n\tpsk={secret}\n",
        "stray brace": "ctrl_interface=/run/wpa_supplicant\n}\n",
        "nested": "network={\nnetwork={\n}\n}\n",
        "no block": "ctrl_interface=/run/wpa_supplicant\ncountry=SK\n",
        "no psk": _conf(OLD_BLOCK[:-1]),
        "bad priority": _conf(OLD_BLOCK + ("priority=high",)),
        "bad ssid": _conf(('ssid=nothex',) + OLD_BLOCK[1:]),
        # review round 1: a hidden-SSID flag the new block would not carry
        "scan_ssid": _conf(OLD_BLOCK + ("scan_ssid=1",)),
        "not key=value": "ctrl_interface=/run/wpa_supplicant\nwhat is this\n",
    }
    for why, text in bad.items():
        rc, out = _rot("bkshading_sbc_wpa_conf_blocks", text.replace(_psk(WIFI_PASS), secret))
        assert rc == 1, (why, out)
        assert out.strip() and "\n" not in out.strip(), (why, out)          # ONE reason line
        for value in (secret, "plain words here", WIFI_SSID):
            assert value not in out, (why, value, out)


def test_ssid_canon_takes_a_hex_printable_ssid_for_the_quoted_one():
    hexed = WIFI_SSID.encode().hex()
    assert _rot("bkshading_sbc_wpa_ssid_canon", hexed)[1].strip() == f'"{WIFI_SSID}"'
    assert _rot("bkshading_sbc_wpa_ssid_canon", hexed.upper())[1].strip() == f'"{WIFI_SSID}"'
    assert _rot("bkshading_sbc_wpa_ssid_canon", "61ff62")[1].strip() == "61ff62"   # not printable: hex
    assert _rot("bkshading_sbc_wpa_ssid_canon", '"a b"')[1].strip() == '"a b"'


def test_add_keeps_every_old_line_and_adds_the_same_ssid_with_the_new_psk_below_it():
    """Supervisor ROZHODNUTÉ 7681103882: the new block BELOW the old one (priority one lower, so the
    supplicant never picks it while the old key works) and tagged for --wifi-drop-old."""
    old = _conf(OLD_BLOCK)
    rc, out = _rot("bkshading_sbc_wpa_rotate_add_text", old, WIFI_SSID, _psk(NEW_PASS))
    assert rc == 0, out
    assert out.startswith(old), "every old line stays, byte for byte"
    added = out[len(old):]
    assert added.splitlines() == ["", "network={", f'\tssid="{WIFI_SSID}"', "\tkey_mgmt=WPA-PSK WPA-PSK-SHA256",
                                  "\tieee80211w=1", '\tbgscan="simple:30:-65:300"', "\tpriority=-1",
                                  "\t" + TAG, "\tpsk=" + _psk(NEW_PASS), "}"]
    # two blocks for ONE SSID, told apart by the PSK and the tag; the new one has the LOWER priority
    _rc2, recs = _rot("bkshading_sbc_wpa_conf_blocks", out)
    rows = [r.split("\t") for r in recs.strip().split("\n")]
    assert [r[3] for r in rows] == [f'"{WIFI_SSID}"'] * 2
    assert [(r[2], r[4], r[5]) for r in rows] == [("0", _psk(WIFI_PASS), ""), ("-1", _psk(NEW_PASS), "new")]
    assert int(rows[1][2]) < int(rows[0][2])
    # the identity the --install re-run compares also tells them apart (by the PSK)
    ident = _rot("bkshading_sbc_wpa_conf_identity", out)[1]
    assert ident.count("network ssid=") == 2 and _psk(NEW_PASS) in ident and _psk(WIFI_PASS) in ident


def test_add_is_idempotent_and_a_third_network_is_refused():
    once = _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK), WIFI_SSID, _psk(NEW_PASS))[1]
    assert _rot("bkshading_sbc_wpa_rotate_add_text", once, WIFI_SSID, _psk(NEW_PASS)) == (3, "")
    # the PSK in upper case is the same key
    assert _rot("bkshading_sbc_wpa_rotate_add_text", once, WIFI_SSID, _psk(NEW_PASS).upper())[0] == 3
    # the OLD network itself is "already there" too: nothing to add
    assert _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK), WIFI_SSID, _psk(WIFI_PASS)) == (3, "")
    rc, out = _rot("bkshading_sbc_wpa_rotate_add_text", once, WIFI_SSID, _psk(THIRD_PASS))
    assert rc == 1 and "2 networks" in out and "--wifi-drop-old" in out, out
    assert _psk(THIRD_PASS) not in out


def test_add_puts_the_new_block_below_a_hand_set_old_priority():
    rc, out = _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK + ("priority=7",)), WIFI_SSID, _psk(NEW_PASS))
    assert rc == 0 and "\tpriority=6\n" in out, out


def test_add_refuses_a_single_block_that_still_carries_the_rotate_tag():
    rc, out = _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK + (TAG,)), WIFI_SSID, _psk(NEW_PASS))
    assert rc == 1 and "still carries the rotate tag" in out and "remount,rw" in out, out


STATUS_NEW = (f"bssid=92:0d:ab:03:67:07\nssid={WIFI_SSID}\nid=1\nid_str=bkshading-rotate-new\nwpa_state=COMPLETED\n")


def _two():
    return _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK), WIFI_SSID, _psk(NEW_PASS))[1]


def test_drop_keeps_only_the_new_network_once_the_board_is_on_the_tagged_block():
    two = _two()
    rc, out = _rot("bkshading_sbc_wpa_rotate_drop_text", two, STATUS_NEW)
    assert rc == 0, out
    old_id, text = out.split("\n", 1)
    assert old_id == "0"
    # the takeover's one-block shape again, with the new key: no priority, no tag
    assert text == _conf(NEW_BLOCK), text
    assert _rot("bkshading_sbc_wpa_rotate_drop_text", text, STATUS_NEW)[0] == 3   # one network: nothing to drop


def test_drop_refuses_while_the_board_is_not_completed_on_the_new_id():
    two = _two()
    for status in (STATUS_NEW.replace("id=1\nid_str=bkshading-rotate-new\n", "id=0\n"),  # still on the old key
                   STATUS_NEW.replace("id=1", "id=0"),                       # the tag on another network id
                   STATUS_NEW.replace("bkshading-rotate-new", "home"),       # another id_str
                   STATUS_NEW.replace("COMPLETED", "4WAY_HANDSHAKE"),        # the new key being tried
                   STATUS_NEW.replace(f"ssid={WIFI_SSID}", "ssid=other"),  # another WiFi on id 1
                   ""):                                                      # no supplicant answered
        rc, out = _rot("bkshading_sbc_wpa_rotate_drop_text", two, status)
        assert rc == 1, (status, out)
        assert _psk(NEW_PASS) not in out and _psk(WIFI_PASS) not in out


def test_drop_refuses_without_exactly_one_tagged_block_and_more_than_two_networks():
    untagged = _conf(OLD_BLOCK, NEW_BLOCK[:-1] + ("priority=-1", NEW_BLOCK[-1]))
    rc, out = _rot("bkshading_sbc_wpa_rotate_drop_text", untagged, STATUS_NEW)
    assert rc == 1 and "id_str" in out, out
    both = _conf(OLD_BLOCK + (TAG,), NEW_BLOCK[:-1] + ("priority=-1", TAG, NEW_BLOCK[-1]))
    rc, out = _rot("bkshading_sbc_wpa_rotate_drop_text", both, STATUS_NEW)
    assert rc == 1 and "id_str" in out, out
    three = _conf(OLD_BLOCK, OLD_BLOCK + ("priority=1",), OLD_BLOCK + ("priority=2",))
    assert _rot("bkshading_sbc_wpa_rotate_drop_text", three, STATUS_NEW)[0] == 1


def test_the_takeovers_conf_text_is_unchanged_by_the_shared_block():
    """bkshading_sbc_wpa_conf_text now writes its blocks through bkshading_sbc_wpa_network_block: no
    priority line for the takeover's single block, the bytes as before."""
    r = subprocess.run(["bash", "-c", '. "$1"; bkshading_sbc_wpa_conf_text SK "$2" "$3"', "h", LIB, WIFI_SSID,
                        _psk(WIFI_PASS)], capture_output=True, text=True, check=True)
    assert r.stdout.endswith(_conf(OLD_BLOCK, head=""))
    assert "priority" not in r.stdout


# ---- the modes on a (fake) board ------------------------------------------------------------------


def _board():
    """A board after --install (the takeover's one-block conf) and its read-only reboot: the fake mount
    flips FAKE_ROOT_OPTS_FILE, so the root really reads rw inside the window and ro after it."""
    root = tempfile.mkdtemp()
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, (r.stdout, r.stderr)
    opts = os.path.join(root, "root-opts")
    with open(opts, "w") as f:
        f.write(RO_OPTS + "\n")
    return root, {"FAKE_ROOT_OPTS_FILE": opts}


def _wifi(ssid=WIFI_SSID, password=NEW_PASS):
    return f"SSID={ssid}\nPASSWORD={password}\n"


def _state(root):
    with open(_sbc_paths(root)["net_state"]) as f:
        return json.load(f)


def _mounts(root):
    p = _sbc_paths(root)["mount_log"]
    return _read(p).splitlines() if os.path.exists(p) else []


def test_wifi_add_adds_the_same_ssid_with_the_new_key_and_reconfigures_after_the_ro_close():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        before = _read(paths["wpa_conf"])
        os.remove(paths["mount_log"]) if os.path.exists(paths["mount_log"]) else None
        r, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r.returncode == 0, (r.stdout, r.stderr)
        conf = _read(paths["wpa_conf"])
        assert conf.startswith(before.rstrip("\n")), "the old block stays, byte for byte"
        assert conf.count(f'ssid="{WIFI_SSID}"') == 2
        assert "psk=" + _psk(WIFI_PASS) in conf and "psk=" + _psk(NEW_PASS) in conf
        assert conf.index("psk=" + _psk(WIFI_PASS)) < conf.index("priority=-1") < conf.index(TAG) \
            < conf.index("psk=" + _psk(NEW_PASS))
        assert stat.S_IMODE(os.stat(paths["wpa_conf"]).st_mode) == 0o600
        assert _mounts(root) == ["-o remount,rw /", "-o remount,ro /"]
        # the running supplicant is told only AFTER the root is read-only again (the ro-window doctrine)
        assert _state(root)["reconfigured"] == [RO_OPTS], _state(root)
        assert "run --wifi-drop-old" in r.stdout and "keeps the old key until the AP switches" in r.stdout
        # never the passphrase or a PSK in the output; the passphrase never on an argv
        for secret in (NEW_PASS, _psk(NEW_PASS), _psk(WIFI_PASS)):
            assert secret not in r.stdout and secret not in r.stderr
        assert NEW_PASS not in _read(paths["tool_log"])
        assert f"wpa_passphrase {WIFI_SSID}\n" in _read(paths["tool_log"])
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_add_rerun_with_the_same_network_changes_nothing():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        r1, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r1.returncode == 0, (r1.stdout, r1.stderr)
        conf1 = _read(paths["wpa_conf"])
        os.remove(paths["mount_log"])
        r2, _c2, _b2 = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r2.returncode == 0, (r2.stdout, r2.stderr)
        assert "already holds that network -- nothing changed" in r2.stdout
        assert _read(paths["wpa_conf"]) == conf1 and _mounts(root) == []
        assert "reconfigured" not in _state(root)   # the harness writes a fresh state per run
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_add_refusals_change_nothing():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        r1, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r1.returncode == 0, (r1.stdout, r1.stderr)
        conf1 = _read(paths["wpa_conf"])
        os.remove(paths["mount_log"])
        cases = {
            "a third network": _wifi(password=THIRD_PASS),
            "no PASSWORD line": f"SSID={WIFI_SSID}\n",
            "no SSID line": f"PASSWORD={NEW_PASS}\n",
            "a passphrase too short": _wifi(password="short"),
        }
        for why, text in cases.items():
            r, _c2, _b2 = _run_provision("--wifi-add", root, env_extra=env, stdin_text=text)
            assert r.returncode == 1, (why, r.stdout, r.stderr)
            assert "nothing changed" in r.stderr, (why, r.stderr)
            assert _read(paths["wpa_conf"]) == conf1 and _mounts(root) == [], why
            assert "reconfigured" not in _state(root), why
            for secret in (THIRD_PASS, NEW_PASS, "short"):
                assert secret not in r.stdout + r.stderr, (why, secret)
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_add_refuses_a_terminal_and_a_conf_it_does_not_understand():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        master, slave = pty.openpty()
        try:
            r, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin=slave)
        finally:
            os.close(master)
            os.close(slave)
        assert r.returncode == 1 and "never from a terminal" in r.stderr, (r.stdout, r.stderr)
        with open(paths["wpa_conf"], "a") as f:
            f.write(f"\nnetwork={{\n\tssid=\"x\"\n\teap=PEAP\n\tpsk={_psk(NEW_PASS)}\n}}\n")
        before = _read(paths["wpa_conf"])
        r2, _c2, _b2 = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r2.returncode == 1 and "the key 'eap'" in r2.stderr, (r2.stdout, r2.stderr)
        assert _read(paths["wpa_conf"]) == before and _mounts(root) == []
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_add_takes_a_ready_64_hex_key_as_is():
    root, env = _board()
    try:
        key = _psk(NEW_PASS).upper()
        os.remove(_sbc_paths(root)["tool_log"])   # the --install's own wpa_passphrase call
        r, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi(password=key))
        assert r.returncode == 0, (r.stdout, r.stderr)
        assert "psk=" + key.lower() in _read(_sbc_paths(root)["wpa_conf"])
        assert "wpa_passphrase" not in _read(_sbc_paths(root)["tool_log"])   # a ready key derives nothing
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_add_never_touches_the_supplicant_when_the_root_stays_writable():
    root, env = _board()
    try:
        env["FAKE_MOUNT_RO_STAYS_RW"] = "1"   # a zero-exit ro remount that leaves the root rw
        r, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r.returncode == 1 and "not read-only after the remount" in r.stderr, (r.stdout, r.stderr)
        assert "reconfigured" not in _state(root)
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_a_supplicant_that_does_not_take_the_conf_gets_the_previous_one_back():
    """Review round 1: a conf the running supplicant refuses (reconfigure FAIL) must not stay on disk:
    the board would boot into a supplicant that cannot start, on its only link. The previous text goes
    back in a second rw window, and nothing has changed."""
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        before = _read(paths["wpa_conf"])
        r, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi(),
                                   net_state=_net_state(reconfigure_reply="FAIL"))
        assert r.returncode == 1 and "answered 'FAIL'" in r.stderr, (r.stdout, r.stderr)
        assert "the previous conf is back" in r.stderr and "nothing changed" in r.stderr, r.stderr
        assert _read(paths["wpa_conf"]) == before
        assert stat.S_IMODE(os.stat(paths["wpa_conf"]).st_mode) == 0o600
        assert _mounts(root) == ["-o remount,rw /", "-o remount,ro /"] * 2
        assert "reboot" not in r.stderr
        for secret in (NEW_PASS, _psk(NEW_PASS), _psk(WIFI_PASS)):
            assert secret not in r.stdout + r.stderr
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_a_refused_remove_network_gets_the_two_network_conf_back():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        r1, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r1.returncode == 0, (r1.stdout, r1.stderr)
        two = _read(paths["wpa_conf"])
        r2, _c2, _b2 = _run_provision("--wifi-drop-old", root, env_extra=env,
                                      net_state=_net_state(network_id=1, id_str="bkshading-rotate-new",
                                                           remove_reply="FAIL"))
        assert r2.returncode == 1 and "the previous conf is back" in r2.stderr, (r2.stdout, r2.stderr)
        assert _read(paths["wpa_conf"]) == two
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_add_refuses_an_ssid_wpa_supplicant_cannot_read():
    """Review round 1: a 33-byte SSID passed wpa_passphrase and produced a conf the supplicant (and the
    rotate's own parser) refuses."""
    rc, out = _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK), "s" * 33, _psk(NEW_PASS, "s" * 33))
    assert rc == 1 and "1-32 bytes" in out, out
    assert _rot("bkshading_sbc_wpa_rotate_add_text", _conf(OLD_BLOCK), "s" * 32, _psk(NEW_PASS, "s" * 32))[0] == 0
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        before = _read(paths["wpa_conf"])
        os.remove(paths["mount_log"]) if os.path.exists(paths["mount_log"]) else None
        r, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi(ssid="s" * 33))
        assert r.returncode == 1 and "1-32 bytes" in r.stderr and "nothing changed" in r.stderr, r.stderr
        assert _read(paths["wpa_conf"]) == before and _mounts(root) == []
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_wifi_drop_old_after_the_board_joined_the_new_key():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        r1, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r1.returncode == 0, (r1.stdout, r1.stderr)
        os.remove(paths["mount_log"])
        # still on the old key (network id 0): refused, nothing changed
        two = _read(paths["wpa_conf"])
        r2, _c2, _b2 = _run_provision("--wifi-drop-old", root, env_extra=env, net_state=_net_state(network_id=0))
        assert r2.returncode == 1 and "not on the new network yet" in r2.stderr, (r2.stdout, r2.stderr)
        assert _read(paths["wpa_conf"]) == two and _mounts(root) == []
        # COMPLETED on the new key (id 1, the tag): the old block goes, from the file and the supplicant
        r3, _c3, _b3 = _run_provision("--wifi-drop-old", root, env_extra=env,
                                      net_state=_net_state(network_id=1, id_str="bkshading-rotate-new"))
        assert r3.returncode == 0, (r3.stdout, r3.stderr)
        conf = _read(paths["wpa_conf"])
        assert "psk=" + _psk(WIFI_PASS) not in conf and "psk=" + _psk(NEW_PASS) in conf
        assert conf.count("network={") == 1 and stat.S_IMODE(os.stat(paths["wpa_conf"]).st_mode) == 0o600
        assert "priority" not in conf and "id_str" not in conf, "the takeover's shape again"
        assert _mounts(root) == ["-o remount,rw /", "-o remount,ro /"]
        assert _state(root)["removed"] == [["0", RO_OPTS]], _state(root)
        assert "reconfigured" not in _state(root), "the live link is not dropped: remove_network only"
        for secret in (_psk(NEW_PASS), _psk(WIFI_PASS)):
            assert secret not in r3.stdout + r3.stderr
        # a re-run: one network, nothing to drop
        os.remove(paths["mount_log"])
        r4, _c4, _b4 = _run_provision("--wifi-drop-old", root, env_extra=env, net_state=_net_state(network_id=0))
        assert r4.returncode == 0 and "nothing to drop" in r4.stdout, (r4.stdout, r4.stderr)
        assert _mounts(root) == []
        # the board still passes the WiFi conf rows of --check
        ok, _c5, _b5 = _run_provision("--check", root)
        assert "OK: {} carries {}".format(paths["wpa_conf"], 'bgscan="simple:30:-65:300"') in ok.stdout, ok.stdout
        assert "settings match the lib" in ok.stdout, ok.stdout
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_install_rerun_keeps_a_conf_in_the_middle_of_a_rotate():
    root, env = _board()
    try:
        paths = _sbc_paths(root)
        r1, _c, _b = _run_provision("--wifi-add", root, env_extra=env, stdin_text=_wifi())
        assert r1.returncode == 0, (r1.stdout, r1.stderr)
        two = _read(paths["wpa_conf"])
        r2, _c2, _b2 = _run_provision("--install", root, env_extra=env)
        assert r2.returncode == 0, (r2.stdout, r2.stderr)
        assert _read(paths["wpa_conf"]) == two and "already exists -- kept" in r2.stdout
    finally:
        shutil.rmtree(root, ignore_errors=True)


def test_the_rotate_modes_refuse_on_a_cambox_and_name_themselves_in_the_usage():
    root = tempfile.mkdtemp()
    try:
        r, _c, _b = _run_provision("--wifi-add", root, cambox=True, stdin_text=_wifi())
        assert r.returncode == 2 and "cambox" in r.stderr, (r.stdout, r.stderr)
        bad, _c2, _b2 = _run_provision("--wifi-rotate", root)
        assert bad.returncode == 2 and "--wifi-add or --wifi-drop-old" in bad.stderr
    finally:
        shutil.rmtree(root, ignore_errors=True)
