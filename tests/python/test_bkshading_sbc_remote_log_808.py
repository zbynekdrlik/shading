"""Issue 808: a handheld shading board ships its RAM journal to its venue strih, and its boot clock
no longer restarts at the date of its read-only reboot.

The board (cam1/cam3/cam4-shading, an arm64 SBC on a read-only root) keeps its journal in RAM only
(`Storage=volatile`), so the cause of the 28.10. PP outage died with the power cycle.
scripts/lib/bkshading-sbc-remote-log.sh:

  * the sink is `strih.lan`, the host of the relay's own register URL (moved from camera-box,
    shading#45, 15.12.2026: camera-box derived the candidates from its strih fact files, which shading
    does not copy) -- the strih of the venue the board is at, never a literal IP, never dev1;
  * a generated wrapper picks, at every start, the first sink whose journal-remote port answers and
    execs systemd-journal-upload against it (none answers = exit 1, the unit retries);
  * bkshading-provision-sbc.sh --install writes the wrapper + the upload drop-in and enables the
    uploader (never starts it); --check grades it;
  * --install refreshes /etc/fake-hwclock.data in its rw window from a synchronized clock, never
    backwards.
"""
import os
import pathlib
import socket
import subprocess
import sys
import threading

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from bkshading_sbc_fakes_808 import _run_provision, _sbc_paths

REPO = pathlib.Path(HERE).parents[1]
LIB = REPO / "scripts" / "lib" / "bkshading-sbc-remote-log.sh"
RUNTIME = REPO / "scripts" / "lib" / "bkshading-sbc-runtime.sh"
UPLOAD_SCRIPT_PATH = "/usr/local/sbin/bkshading-journal-upload.sh"
DROPIN_REL = os.path.join("systemd-journal-upload.service.d", "10-bkshading-board-upload.conf")


def _bash(body, *args, env=None):
    e = dict(os.environ)
    if env:
        e.update(env)
    src = 'set -euo pipefail\n. "$RUNTIME"\n. "$LIB"\n' + body
    return subprocess.run(["bash", "-c", src, "harness", *args], capture_output=True, text=True,
                          timeout=60, env=dict(e, LIB=str(LIB), RUNTIME=str(RUNTIME)), check=False)


# --- the sink -------------------------------------------------------------------------------------------

def test_the_sink_is_the_host_the_relay_registers_with():
    url = _bash("bkshading_sbc_register_url").stdout.strip()
    assert url == "http://strih.lan:8770/api/relays/register"
    assert _bash("bkshading_sbc_log_sink").stdout == "strih.lan\n"
    assert _bash('bkshading_sbc_log_sink "$1"', "http://10.77.9.22:8770/x").stdout == "10.77.9.22\n"


def test_the_sink_grammar_takes_an_ipv4_or_a_host_name_only():
    for ok in ("strih.lan", "10.77.9.22", "a", "strih-snv.lan"):
        assert _bash('bkshading_sbc_log_sink_ok "$1"', ok).returncode == 0, ok
    for bad in ("", "10.0.0.256", "1.2.3", "Strih.lan", "a b", "x;rm", "-x", "x.", "$(id)", "1.2.3.4.5"):
        assert _bash('bkshading_sbc_log_sink_ok "$1"', bad).returncode == 1, bad


# --- the generated wrapper ------------------------------------------------------------------------------

def _listener():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    s.listen(8)

    def accept():
        while True:
            try:
                c, _ = s.accept()
                c.close()
            except OSError:
                return
    threading.Thread(target=accept, daemon=True).start()
    return s


def _wrapper(tmp, sinks, port):
    fake_bin = tmp / "systemd-journal-upload"
    fake_bin.write_text('#!/usr/bin/env bash\nprintf "UPLOAD %s\\n" "$*"\n')
    fake_bin.chmod(0o755)
    env = {"SBC_LOG_JOURNAL_PORT": str(port), "SBC_LOG_UPLOAD_BIN": str(fake_bin)}
    r = _bash('bkshading_sbc_upload_wrapper_text "$@"', *sinks, env=env)
    assert r.returncode == 0, r.stderr
    script = tmp / "wrapper.sh"
    script.write_text(r.stdout)
    script.chmod(0o755)
    return script, r.stdout


def test_the_wrapper_uploads_to_the_first_sink_that_answers(tmp_path):
    s = _listener()
    try:
        port = s.getsockname()[1]
        script, text = _wrapper(tmp_path, ["127.0.0.2", "127.0.0.1"], port)
        r = subprocess.run(["bash", str(script)], capture_output=True, text=True, timeout=30, check=False)
    finally:
        s.close()
    assert r.returncode == 0, r.stderr
    assert f"--url=http://127.0.0.1:{port}" in r.stdout
    assert "--save-state=/run/systemd/journal-upload/state" in r.stdout
    assert "127.0.0.2" not in r.stdout.split("UPLOAD", 1)[1]
    assert text.startswith("#!/usr/bin/env bash\n")


def test_the_wrapper_resolves_a_host_name(tmp_path):
    s = _listener()
    try:
        port = s.getsockname()[1]
        script, _ = _wrapper(tmp_path, ["localhost"], port)
        r = subprocess.run(["bash", str(script)], capture_output=True, text=True, timeout=30, check=False)
    finally:
        s.close()
    assert r.returncode == 0, r.stderr
    assert f"--url=http://localhost:{port}" in r.stdout


def test_the_wrapper_with_no_sink_answering_exits_1_and_never_uploads(tmp_path):
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()  # nothing listens there
    script, _ = _wrapper(tmp_path, ["127.0.0.1", "127.0.0.2"], port)
    r = subprocess.run(["bash", str(script)], capture_output=True, text=True, timeout=30, check=False)
    assert r.returncode == 1
    assert "UPLOAD" not in r.stdout
    assert "127.0.0.1" in r.stderr and "127.0.0.2" in r.stderr


def test_the_wrapper_generator_refuses_no_or_a_bad_sink():
    for args in ([], ["10.0.0.1", "10.0.0.256"], ["strih.lan;rm"]):
        r = _bash('bkshading_sbc_upload_wrapper_text "$@"', *args)
        assert r.returncode == 1, args
        assert r.stdout == ""


def test_the_upload_dropin_runs_the_wrapper_with_its_cursor_in_run():
    board = _bash("bkshading_sbc_upload_dropin_text").stdout
    assert board.count("ExecStart=") == 2  # the reset + ours
    assert f"ExecStart={UPLOAD_SCRIPT_PATH}\n" in board
    assert "RuntimeDirectory=systemd/journal-upload\n" in board
    assert "StateDirectory=\n" in board
    assert "StartLimitIntervalSec=0\n" in board and "Restart=always\n" in board


# --- --install / --check --------------------------------------------------------------------------------

def _gen(body, *args):
    r = _bash(body, *args)
    assert r.returncode == 0, r.stderr
    return r.stdout


def test_install_writes_the_upload_wrapper_and_dropin_and_only_enables_the_uploader(tmp_path):
    root = str(tmp_path)
    r, calls, _b = _run_provision("--install", root)
    assert r.returncode == 0, r.stdout + r.stderr
    p = _sbc_paths(root)
    script = pathlib.Path(p["ju_script"])
    assert script.read_text() == _gen('bkshading_sbc_upload_wrapper_text "$1"', "strih.lan")
    assert oct(script.stat().st_mode & 0o777) == "0o755"
    dropin = pathlib.Path(p["unit_dir"]) / DROPIN_REL
    assert dropin.read_text() == _gen("bkshading_sbc_upload_dropin_text")
    log = pathlib.Path(calls).read_text().splitlines()
    assert "enable systemd-journal-upload.service" in log
    assert not [ln for ln in log if "journal-upload" in ln and ln.split()[0] in ("start", "restart")]
    assert not os.path.exists(p["apt_log"])  # the uploader is there: no apt
    assert "strih.lan:19532" in r.stdout


def test_install_installs_the_uploader_package_when_missing(tmp_path):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root, ju_present=False)
    assert r.returncode == 0, r.stdout + r.stderr
    assert "systemd-journal-remote" in pathlib.Path(_sbc_paths(root)["apt_log"]).read_text()
    # with the other packages, before the relay unit or any board file is written
    out = r.stdout
    assert out.index("systemd-journal-remote") < out.index("installed ")


def test_check_names_the_age_of_the_boot_clock_file(tmp_path):
    root = str(tmp_path)
    p = _sbc_paths(root)
    _run_provision("--install", root)
    os.makedirs(os.path.dirname(p["fake_hwclock"]), exist_ok=True)
    pathlib.Path(p["fake_hwclock"]).write_text("2026-10-03 06:12:01\n")
    r, _c, _b = _run_provision("--check", root)
    assert "boot clock file" in r.stdout and "2026-10-03 06:12:01" in r.stdout
    assert "refreshed only by --install" in r.stdout


def test_check_grades_the_off_box_journal(tmp_path):
    root = str(tmp_path)
    r, _c, _b = _run_provision("--install", root)
    assert r.returncode == 0, r.stderr
    r2, _c2, _b2 = _run_provision("--check", root)
    assert "OK: the board journal ships off-box" in r2.stdout, r2.stdout + r2.stderr
    p = _sbc_paths(root)
    os.remove(p["ju_script"])
    r3, _c3, _b3 = _run_provision("--check", root)
    assert r3.returncode == 1
    assert "FAIL" in r3.stderr and "bkshading-journal-upload.sh" in r3.stderr
    r4, _c4, _b4 = _run_provision("--install", root)
    assert r4.returncode == 0
    (pathlib.Path(p["unit_dir"]) / DROPIN_REL).write_text("[Service]\n")
    r5, _c5, _b5 = _run_provision("--check", root)
    assert r5.returncode == 1 and DROPIN_REL.split("/")[-1] in r5.stderr
    os.remove(p["ju_bin"])
    r6, _c6, _b6 = _run_provision("--check", root, ju_present=False)
    assert r6.returncode == 1 and "systemd-journal-upload" in r6.stderr


def test_check_fails_an_uploader_that_is_not_enabled(tmp_path):
    root = str(tmp_path)
    _run_provision("--install", root)
    r, _c, _b = _run_provision("--check", root, disabled_units=("systemd-journal-upload.service",))
    assert r.returncode == 1
    assert "systemd-journal-upload.service" in r.stderr and "not enabled" in r.stderr


# --- the boot clock file --------------------------------------------------------------------------------

def _clock_run(tmp_path, before, sync, now):
    root = str(tmp_path)
    p = _sbc_paths(root)
    if before is not None:
        os.makedirs(os.path.dirname(p["fake_hwclock"]), exist_ok=True)
        pathlib.Path(p["fake_hwclock"]).write_text(before + "\n")
    r, _c, _b = _run_provision("--install", root,
                               env_extra={"FAKE_NTP_SYNC": sync, "BKSHADING_SBC_NOW": now})
    assert r.returncode == 0, r.stdout + r.stderr
    path = pathlib.Path(p["fake_hwclock"])
    return r, (path.read_text() if path.exists() else None)


def test_install_moves_a_stale_clock_file_forward_from_a_synchronized_clock(tmp_path):
    r, text = _clock_run(tmp_path, "2026-10-03 06:12:01", "yes", "2026-11-10 12:00:00")
    assert text == "2026-11-10 12:00:00\n"
    assert "2026-10-03 06:12:01" in r.stdout and "2026-11-10 12:00:00" in r.stdout


def test_install_never_writes_an_unsynchronized_clock(tmp_path):
    r, text = _clock_run(tmp_path, "2026-10-03 06:12:01", "no", "2026-11-10 12:00:00")
    assert text == "2026-10-03 06:12:01\n"
    assert "not synchronized" in r.stdout


def test_install_never_moves_the_clock_file_backwards(tmp_path):
    _r, text = _clock_run(tmp_path, "2026-12-01 00:00:00", "yes", "2026-11-10 12:00:00")
    assert text == "2026-12-01 00:00:00\n"


def test_install_creates_no_clock_file_on_a_board_without_fake_hwclock(tmp_path):
    _r, text = _clock_run(tmp_path, None, "yes", "2026-11-10 12:00:00")
    assert text is None


def test_a_malformed_clock_value_is_never_written(tmp_path):
    _r, text = _clock_run(tmp_path, "2026-10-03 06:12:01", "yes", "2026-11-10;rm")
    assert text == "2026-10-03 06:12:01\n"


def test_the_provision_script_stays_within_its_line_budget():
    n = len((REPO / "scripts" / "bkshading-provision-sbc.sh").read_text().splitlines())
    assert n <= 1000, n
