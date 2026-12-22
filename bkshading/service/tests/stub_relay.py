#!/usr/bin/env python3
"""A tiny stdlib stub of a bkshading-relay, for the issue-1304 panel Playwright E2E.

The `bkshading` service polls each camera's relay at `GET /api/state` (-> RelayState JSON) and
forwards operator writes to `PUT /api/params` (a SetRequest JSON body). This stub answers both
WITHOUT a camera or the real relay binary, so the E2E can drive the panel end-to-end on CI:

  * GET  /api/state   -> a fixed RelayState fixture INCLUDING `caps.fNumberChoices` (issue 1304),
                         so the panel can compute the aperture +/- step.
  * PUT  /api/params   -> records the exact JSON body (what the service forwarded) and returns 200.
  * GET  /__recorded   -> the recorded PUT bodies as a JSON array (the test asserts against these).
  * POST /__state      -> merges the JSON body into the served state (shading#14: a test turns the
                         camera offline with an `offlineReason`, or reports an old relay version).
  * POST /__reset      -> serves the original fixture again (and drops a /__lag delay).
  * POST /__lag        -> `{"stateDelayMs": N}`: a `GET /api/state` copies the state when it
                         ARRIVES and answers N ms later (shading#27: a pump poll still in flight
                         while a write lands).
  * GET  /__gets       -> how many `GET /api/state` arrived so far (a test waits for a poll to
                         be in flight).
  * POST /__write      -> `{"delayMs": N, "refuse": bool, "stepAv": x}`: a `PUT /api/params`
                         answers N ms after it arrives (shading#29: the panel's lock while a write
                         is unanswered), and with `refuse` it applies nothing and answers the state
                         with every written key in `notApplied` (the camera refused it); `stepAv`
                         sets the AV one `apertureStep` moves (default APERTURE_STEP_AV); `reason`
                         (with `refuse`) names every refused key's `notAppliedReason`
                         (shading#17). Dropped by /__reset.
  * `--bluetooth`      -> shading#45: the state carries `bluetooth` (an Orange that can talk
                         Bluetooth, on USB-C, no camera address) and the stub answers the three
                         Bluetooth actions like the real relay: `POST /api/ble/pair` (needs an
                         address; the camera "shows its PIN" ~0.3 s later), `POST /api/ble/pin`
                         (`123456` pairs, any other PIN fails `rejected`), `PUT /api/transport`
                         (switches at once instead of restarting; Bluetooth without an address takes
                         the one scanned camera or answers the `several-cameras` choice).
                         A switch that restarts the relay makes `GET /api/state` answer 503 for
                         `BLE_RESTART_S` AND at least once (the real relay exits and systemd
                         starts it again; "at least once" so a poller always sees it away).
                         Since v0.2.25 (the approved connection redesign) also `POST /api/ble/scan`
                         (the cameras in range, ~0.6 s, with `inUse` + `customName`),
                         `POST /api/ble/pair {address, connect}` (a good PIN pairs; with `connect`
                         the relay then "restarts" on Bluetooth with that camera, like the real
                         relay's one-window pair-and-connect), `POST /api/ble/cancel` (the running
                         pairing ends `failed/canceled`) and `PUT /api/ble/name {address, name}`
                         (the camera names; more than 32 characters = 400 `bad-name`).
  * GET  /__ble        -> the recorded Bluetooth action bodies `[[path, body], ...]`.
  * POST /__ble        -> `{"scan": [{address, name, rssi, paired}, ...]}`: the cameras a scan finds;
                         `{"pairDelayMs": N}`: the next pair request waits N ms before the relay
                         takes it (a cancel sent in parallel would arrive first);
                         `{"rejectNoPin": true}`: the next pairing ends `failed/rejected` before
                         any PIN (the camera's Bluetooth menu closed);
                         `{"pinLate": true}`: the next PIN arrives after the relay stopped waiting
                         (409 `not-waiting-for-pin`, the phase stays as the panel last saw it).
  * `--apply-writes`   -> a PUT changes the served params (iso, kelvin, tint, shutter) and answers
                         `{"applied": n, "state": {...}}` like the real relay, so the service pushes
                         its immediate confirmation (issue 1337). An `apertureStep` of +/-1 moves
                         `apertureAv` by one fine lens step (APERTURE_STEP_AV = 0.1 AV, the
                         relay's live behaviour, shading#29; `/__write` `stepAv` changes it). Off
                         by default: the shared stub keeps its fixed fixture.
  * `--apply-aperture` -> shading#69: with `--apply-writes`, an absolute `apertureNorm` moves the
                         iris to that `fNumberChoices` entry (`apertureAv` + `apertureNorm`), as
                         the real relay's absolute write does; a preset recall reads it back.
  * GET  /tally        -> shading#69: a strih tally service `/state` (`{"pgm", "pvw",
                         "obs_connected"}`), so a service's `[tally] url` can point here.
  * POST /__tally      -> sets that tally (`{"pgm": 1}` puts cam1 in program). Dropped by /__reset.
  * `color` (shading#83) -> absent until a test puts it in with /__state (an older relay sends
                         none). With `--apply-writes` a PUT's `color` parts land in it (`reset`
                         writes the neutral values first). `POST /api/color/raw-codec` answers like
                         the real relay: it sets `color.active`, or refuses with the word given by
                         `POST /__codec {"refuse": word}`; `GET /__codec` = how many reached it.
  * `recording` (shading#87) -> absent until a test puts it in with /__state (an older relay sends
                         none, and has no `/api/record/start` and `/stop`: 404). With it the two
                         routes start and stop it like the real relay; `POST /__record {"delayMs": N,
                         "refuse": word}` makes them answer late or refuse and forgets the presses so far; `GET /__record` = the
                         presses that reached it.

Stdlib only (http.server/json/argparse), threaded so the service's concurrent poll + the browser
never block each other. Fails loudly on error (never a silent swallow, per script-failure-policy).
"""
import argparse
import copy
import json
import math
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# The RelayState fixture the service deserializes (camelCase wire, matching bkshading-proto).
# apertureNorm = 2/3 -> f-number choice index 2 (f/5.2) of 4; a "+" tap sends apertureStep 1
# (shading#6: the relay walks the lens's own steps; this stub only records the body). kelvin 5600 (+100 -> 5700), tint 0 (+1 -> 1).
STATE = {
    "online": True,
    "camera": "Blackmagic Design Pocket Cinema Camera 4K",
    "params": {
        "apertureAv": 4.78,
        "apertureNorm": 2.0 / 3.0,
        "iso": 400,
        "kelvin": 5600,
        "tint": 0,
        "shutter": 50,
        "fps100": 6000,
        "sensorFps100": 6000,
        "focusDistance": None,
        "irisRangePos": 0.5,
    },
    "caps": {
        "isoChoices": [100, 200, 400, 800],
        "fNumberChoices": [2.8, 4.0, 5.2, 8.0],
        "shutterChoices": [60, 100, 125],
        "fpsMin": 5,
        "fpsMax": 60,
        "kelvinMin": 2500,
        "kelvinMax": 10000,
    },
    "fpsSupported": True,
    "captureFps": None,
    "version": "1.7.0-dev.e2e",
    # shading#47: the display LUT on on HDMI, as e2e-config.toml expects; alerts.spec.js turns it off.
    "lut": {"displays": {"HDMI": True, "LCD": True}, "selected": None},
}


def _wheel(value):
    return dict.fromkeys(("red", "green", "blue", "luma"), value)


# shading#83: the corrector at its neutral values.
NEUTRAL_COLOR = {
    "lift": _wheel(0.0),
    "gamma": _wheel(0.0),
    "gain": _wheel(1.0),
    "offset": _wheel(0.0),
    "contrast": {"adjust": 1.0, "pivot": 0.5},
    "hue": 0.0,
    "saturation": 1.0,
    "lumaMix": 1.0,
}

_codec_refuse = None
_codec_calls = 0
_recorded = []
_record_presses = []
_record_delay_ms = 0
_record_refuse = None
_lock = threading.Lock()
_state = copy.deepcopy(STATE)
_state_delay_ms = 0
_write_delay_ms = 0
_write_refuse = False
_write_reason = None
_step_av = None
_gets = 0
_apply_writes = False
_apply_aperture = False
TALLY = {"pgm": 0, "pvw": 0, "obs_connected": True}
_tally = dict(TALLY)
_bluetooth = False
_ble_recorded = []
# Two Pockets in range by default: a paired 4K (strong) and an unpaired 6K (weaker).
BLE_SCAN = [
    {"address": "B4:E3:F9:4B:12:08", "name": "Pocket Cinema Camera 4K", "rssi": -55, "paired": True},
    {"address": "7C:9E:BD:00:11:22", "name": "Pocket Cinema Camera 6K", "rssi": -72, "paired": False},
]
# The operator's camera names (`PUT /api/ble/name`), address -> name.
_ble_names = {}
# How long a scan takes (the panel shows "Hľadám…" meanwhile).
BLE_SCAN_S = 0.6
_ble_scan = copy.deepcopy(BLE_SCAN)
BLE_STATE = {"transport": "rest", "address": None, "supported": True, "pairing": None}
GOOD_PIN = "123456"
# How long the relay is away after a switch (the real one exits 75, systemd restarts it in ~5 s).
BLE_RESTART_S = 3.0
_ble_down_until = 0.0
# A restart window not yet seen by any `GET /api/state`.
_ble_down_unseen = False
_ble_pin_late = False
# Bumped by `/__reset`: a pairing timer from before it does nothing.
_ble_gen = 0
# The next pair request waits this long before it is taken (`POST /__ble {"pairDelayMs": N}`).
_ble_pair_delay_ms = 0
# The next pairing is refused before any PIN (`POST /__ble {"rejectNoPin": true}`).
_ble_reject_no_pin = False
# The running pairing was started with `connect` (pair-and-connect).
_ble_connect = False
# When the stub set the pairing's phase (monotonic s): the served `ageMs` grows from it like the
# real relay's (`admin.rs`, `since.elapsed()`). None = a record put in by `/__state` keeps its own
# `ageMs`. A record that never aged read as brand new in the next test, so the panel took the
# previous test's `paired` for its own tap's outcome (shading#45, CI run 49530575682).
_ble_phase_at = None


def _ble_set_phase(phase, error=None, address=None):
    """Under _lock: the pairing's new phase (of `address`, else of the running pairing's camera)."""
    global _ble_phase_at
    _ble_phase_at = time.monotonic()
    old = _state["bluetooth"]["pairing"]
    if address is None:
        address = old["address"] if old else _state["bluetooth"]["address"]
    _state["bluetooth"]["pairing"] = {
        "phase": phase,
        "address": address,
        "error": error,
        "ageMs": 0,
    }


def _ble_restart_window():
    """Under _lock: the relay exits and systemd starts it again (no state for BLE_RESTART_S)."""
    global _ble_down_until, _ble_down_unseen
    _ble_down_until = time.monotonic() + BLE_RESTART_S
    _ble_down_unseen = True


def _ble_bluetooth_view():
    """Under _lock: the served `bluetooth` block with the configured camera's names."""
    bt = copy.deepcopy(_state["bluetooth"])
    if bt.get("pairing") and _ble_phase_at is not None:
        bt["pairing"]["ageMs"] = int((time.monotonic() - _ble_phase_at) * 1000)
    address = bt.get("address")
    bt["customName"] = _ble_names.get(address) if address else None
    bt["advertisedName"] = next((c["name"] for c in _ble_scan if c["address"] == address), None)
    return bt


def _ble_later(delay_s, phase, error=None, after=None):
    """The camera's side of a pairing, a moment later (a daemon timer); `after` runs under the
    same lock once the phase is set. A timer from before a `/__reset` (another test's pairing)
    does nothing."""
    gen = _ble_gen

    def run():
        with _lock:
            if gen != _ble_gen:
                return  # reset meanwhile
            running = _state["bluetooth"]["pairing"]
            if running is None:
                return
            if running["phase"] == "failed" and running["error"] == "canceled":
                return  # canceled meanwhile
            _ble_set_phase(phase, error)
            if after:
                after()

    t = threading.Timer(delay_s, run)
    t.daemon = True
    t.start()
# The params a PUT may change when --apply-writes is on.
def _write_color(change):
    """Lands a PUT's `color` in the served state."""
    color = _state["color"]
    if change.get("reset"):
        color.update(copy.deepcopy(NEUTRAL_COLOR))
    for key, value in change.items():
        if key == "reset":
            continue
        if isinstance(value, dict):
            color[key].update(value)
        else:
            color[key] = value


_WRITABLE = ("iso", "kelvin", "tint", "shutter")
# The AV one `apertureStep` moves under --apply-writes: the lens's fine step (shading#29).
APERTURE_STEP_AV = 0.1


def _initial_state():
    """The fixture, with the Bluetooth controls when the stub runs with --bluetooth."""
    st = copy.deepcopy(STATE)
    if _bluetooth:
        st["bluetooth"] = copy.deepcopy(BLE_STATE)
    return st


class Handler(BaseHTTPRequestHandler):
    def _json(self, code, obj):
        body = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        global _gets, _ble_down_unseen
        if self.path == "/api/state":
            with _lock:
                if _ble_down_unseen or time.monotonic() < _ble_down_until:
                    _ble_down_unseen = False
                    self._json(503, {"error": "relay restarting (stub)"})
                    return
                _gets += 1
                snap = copy.deepcopy(_state)
                if _bluetooth:
                    snap["bluetooth"] = _ble_bluetooth_view()
                delay_ms = _state_delay_ms
            if delay_ms:
                time.sleep(delay_ms / 1000.0)
            self._json(200, snap)
        elif self.path == "/tally":
            with _lock:
                self._json(200, dict(_tally))
        elif self.path == "/__codec":
            with _lock:
                self._json(200, _codec_calls)
        elif self.path == "/__record":
            with _lock:
                self._json(200, list(_record_presses))
        elif self.path == "/__gets":
            with _lock:
                self._json(200, {"gets": _gets})
        elif self.path == "/__ble":
            with _lock:
                self._json(200, list(_ble_recorded))
        elif self.path == "/__recorded":
            with _lock:
                self._json(200, list(_recorded))
        else:
            self._json(404, {"error": "not found", "path": self.path})

    def _record(self, press):
        """`POST /api/record/<press>`: always 200 with a RecordAnswer, like the real relay."""
        with _lock:
            if _state.get("recording") is None:
                self._json(404, {"error": "an older relay (stub)"})
                return
            _record_presses.append(press)
            delay_ms, refuse = _record_delay_ms, _record_refuse
        if delay_ms:
            time.sleep(delay_ms / 1000.0)
        with _lock:
            want = "recording" if press == "start" else "idle"
            recording = _state["recording"]
            if refuse is None and press == "start" and recording.get("noCard"):
                refuse = "no-card"
            if refuse is None and recording["state"] == want:
                refuse = "already-recording" if press == "start" else "not-recording"
            if refuse is None:
                recording["state"] = want
                self._json(200, {"ok": True, "state": _state})
            else:
                self._json(200, {"ok": False, "refusal": refuse, "state": _state})

    def _body(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        return json.loads(raw.decode("utf-8"))  # loud on malformed JSON

    def _ble_pair(self, body):
        global _ble_connect, _ble_reject_no_pin, _ble_pair_delay_ms
        with _lock:
            delay = _ble_pair_delay_ms
            _ble_pair_delay_ms = 0
        time.sleep(delay / 1000)  # outside the lock: polls and a parallel cancel go on
        with _lock:
            _ble_recorded.append(["/api/ble/pair", body])
            bt = _state["bluetooth"]
            running = bt["pairing"] and bt["pairing"]["phase"] in ("starting", "waiting-for-pin", "checking")
            if running:
                self._json(409, {"ok": False, "refusal": "busy"})
                return
            address = (body.get("address") or bt["address"] or "").upper()
            if not address:
                self._json(409, {"ok": False, "refusal": "no-address"})
                return
            _ble_connect = bool(body.get("connect"))
            _ble_set_phase("starting", address=address)
            reject = _ble_reject_no_pin
            _ble_reject_no_pin = False
        if reject:
            _ble_later(0.3, "failed", "rejected")
        else:
            _ble_later(0.3, "waiting-for-pin")
        self._json(202, {"ok": True})

    def _ble_cancel(self, body):
        with _lock:
            _ble_recorded.append(["/api/ble/cancel", body])
            p = _state["bluetooth"]["pairing"]
            if p and p["phase"] in ("starting", "waiting-for-pin"):
                _ble_set_phase("failed", "canceled")
        self._json(200, {"ok": True})

    def _ble_scan_route(self, body):
        with _lock:
            _ble_recorded.append(["/api/ble/scan", body])
        time.sleep(BLE_SCAN_S)  # outside the lock: the state polls keep answering
        with _lock:
            bt = _state["bluetooth"]
            cams = []
            for c in _ble_scan:
                c = dict(c)
                c.setdefault("rssi", None)
                c.setdefault("paired", False)
                c["connected"] = False
                c["inUse"] = bt["transport"] == "ble" and bt["address"] == c["address"]
                c["customName"] = _ble_names.get(c["address"])
                cams.append(c)
            cams.sort(key=lambda c: not c["inUse"])
            self._json(200, {"ok": True, "cameras": cams})

    def _ble_name(self, body):
        with _lock:
            _ble_recorded.append(["/api/ble/name", body])
            name = str(body.get("name", "")).strip()
            if len(name) > 32:
                self._json(400, {"ok": False, "refusal": "bad-name"})
                return
            address = str(body.get("address", "")).upper()
            if name:
                _ble_names[address] = name
            else:
                _ble_names.pop(address, None)
            self._json(200, {"ok": True})

    def _ble_pin(self, body):
        global _ble_pin_late
        with _lock:
            _ble_recorded.append(["/api/ble/pin", body])
            if _ble_pin_late:
                _ble_pin_late = False
                self._json(409, {"ok": False, "refusal": "not-waiting-for-pin"})
                return
            pairing = _state["bluetooth"]["pairing"]
            if not pairing or pairing["phase"] != "waiting-for-pin":
                self._json(409, {"ok": False, "refusal": "not-waiting-for-pin"})
                return
            good = str(body.get("pin", "")).replace(" ", "") == GOOD_PIN
            _ble_set_phase("checking")
            address = pairing["address"]
            connect = _ble_connect

        def paired():
            """Under _lock: the camera is paired; pair-and-connect switches and restarts."""
            for c in _ble_scan:
                if c["address"] == address:
                    c["paired"] = True
            bt = _state["bluetooth"]
            if connect and not (bt["transport"] == "ble" and bt["address"] == address):
                bt["transport"] = "ble"
                bt["address"] = address
                _ble_restart_window()

        if good:
            _ble_later(0.3, "paired", None, paired)
        else:
            _ble_later(0.3, "failed", "rejected")
        self._json(202, {"ok": True})

    def _ble_restarting(self):
        """Under _lock: the relay goes away for BLE_RESTART_S and answers the switch."""
        global _ble_down_until, _ble_down_unseen
        _ble_down_until = time.monotonic() + BLE_RESTART_S
        _ble_down_unseen = True
        self._json(200, {"ok": True, "restarting": True})

    def _ble_transport(self, body):
        with _lock:
            _ble_recorded.append(["/api/transport", body])
            bt = _state["bluetooth"]
            transport = body.get("transport")
            if transport == "rest":
                changed = bt["transport"] != "rest"
                bt["transport"] = "rest"
                if changed:
                    self._ble_restarting()
                else:
                    self._json(200, {"ok": True, "restarting": False})
                return
            address = body.get("bleAddress")
            if not address:
                if len(_ble_scan) == 0:
                    self._json(200, {"ok": False, "refusal": "no-camera-found"})
                    return
                if len(_ble_scan) > 1:
                    self._json(200, {"ok": False, "refusal": "several-cameras", "cameras": _ble_scan})
                    return
                address = _ble_scan[0]["address"]
            bt["transport"] = "ble"
            bt["address"] = address.upper()
            self._ble_restarting()

    def do_POST(self):
        global _state, _state_delay_ms, _write_delay_ms, _write_refuse, _write_reason, _step_av
        global _ble_down_until, _ble_down_unseen, _ble_pin_late, _ble_reject_no_pin, _ble_pair_delay_ms
        global _ble_gen, _ble_phase_at
        global _codec_refuse, _codec_calls
        global _record_delay_ms, _record_refuse
        if _bluetooth and self.path == "/api/ble/pair":
            self._ble_pair(self._body())
        elif _bluetooth and self.path == "/api/ble/pin":
            self._ble_pin(self._body())
        elif _bluetooth and self.path == "/api/ble/cancel":
            self._ble_cancel(self._body())
        elif _bluetooth and self.path == "/api/ble/scan":
            self._ble_scan_route(self._body())
        elif self.path == "/__ble":
            body = self._body()
            with _lock:
                if "scan" in body:
                    _ble_scan[:] = body["scan"]
                if "pinLate" in body:
                    _ble_pin_late = bool(body["pinLate"])
                if "pairDelayMs" in body:
                    _ble_pair_delay_ms = int(body["pairDelayMs"])
                if "rejectNoPin" in body:
                    _ble_reject_no_pin = bool(body["rejectNoPin"])
                self._json(200, {"scan": _ble_scan, "pinLate": _ble_pin_late})
        elif self.path == "/api/color/raw-codec":
            with _lock:
                _codec_calls += 1
                if _codec_refuse is not None:
                    self._json(200, {"ok": False, "refusal": _codec_refuse})
                    return
                _state["color"]["active"] = True
                self._json(200, {"ok": True, "codec": "BRaw:12_1", "state": _state})
        elif self.path in ("/api/record/start", "/api/record/stop"):
            self._body()
            self._record(self.path.rsplit("/", 1)[1])
        elif self.path == "/__record":
            body = self._body()
            with _lock:
                _record_delay_ms = int(body.get("delayMs", 0))
                _record_refuse = body.get("refuse")
                _record_presses.clear()
                self._json(200, {"delayMs": _record_delay_ms, "refuse": _record_refuse})
        elif self.path == "/__codec":
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length).decode("utf-8"))  # loud on malformed JSON
            with _lock:
                _codec_refuse = body["refuse"]
                self._json(200, {"refuse": _codec_refuse})
        elif self.path == "/__state":
            length = int(self.headers.get("Content-Length", "0"))
            patch = json.loads(self.rfile.read(length).decode("utf-8"))  # loud on malformed JSON
            with _lock:
                _state.update(patch)
                if "bluetooth" in patch:
                    _ble_phase_at = None
                self._json(200, _state)
        elif self.path == "/__tally":
            length = int(self.headers.get("Content-Length", "0"))
            patch = json.loads(self.rfile.read(length).decode("utf-8"))  # loud on malformed JSON
            with _lock:
                _tally.update(patch)
                self._json(200, dict(_tally))
        elif self.path == "/__reset":
            with _lock:
                _tally.clear()
                _tally.update(TALLY)
                _state = _initial_state()
                _ble_recorded.clear()
                _ble_scan[:] = copy.deepcopy(BLE_SCAN)
                _ble_names.clear()
                _ble_down_until = 0.0
                _ble_down_unseen = False
                _ble_pin_late = False
                _ble_reject_no_pin = False
                _ble_pair_delay_ms = 0
                _ble_phase_at = None
                _ble_gen += 1
                _state_delay_ms = 0
                _write_delay_ms = 0
                _write_refuse = False
                _write_reason = None
                _step_av = None
                _codec_refuse = None
                _codec_calls = 0
                _record_presses.clear()
                _record_delay_ms = 0
                _record_refuse = None
                self._json(200, _state)
        elif self.path == "/__lag":
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length).decode("utf-8"))  # loud on malformed JSON
            with _lock:
                _state_delay_ms = int(body["stateDelayMs"])
                self._json(200, {"stateDelayMs": _state_delay_ms})
        elif self.path == "/__write":
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length).decode("utf-8"))  # loud on malformed JSON
            with _lock:
                _write_delay_ms = int(body.get("delayMs", 0))
                _write_refuse = bool(body.get("refuse", False))
                _write_reason = body.get("reason")
                _step_av = float(body["stepAv"]) if body.get("stepAv") is not None else None
                self._json(
                    200,
                    {
                        "delayMs": _write_delay_ms,
                        "refuse": _write_refuse,
                        "reason": _write_reason,
                        "stepAv": _step_av,
                    },
                )
        else:
            self._json(404, {"error": "not found", "path": self.path})

    def do_PUT(self):
        if _bluetooth and self.path == "/api/transport":
            self._ble_transport(self._body())
            return
        if _bluetooth and self.path == "/api/ble/name":
            self._ble_name(self._body())
            return
        if self.path == "/api/params":
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length) if length else b"{}"
            body = json.loads(raw.decode("utf-8"))  # loud on malformed JSON
            with _lock:
                _recorded.append(body)
                delay_ms = _write_delay_ms
                refuse = _write_refuse
                reason = _write_reason
            # Outside the lock: the service's state polls keep answering meanwhile.
            if delay_ms:
                time.sleep(delay_ms / 1000.0)
            with _lock:
                if refuse:
                    answer = copy.deepcopy(_state)
                    answer["notApplied"] = [k for k, v in body.items() if v is not None]
                    if reason is not None:
                        answer["notAppliedReason"] = {k: reason for k in answer["notApplied"]}
                    self._json(200, {"applied": 0, "state": answer})
                    return
                if not _apply_writes:
                    self._json(200, {"ok": True})
                    return
                applied = 0
                for key in _WRITABLE:
                    if body.get(key) is not None:
                        _state["params"][key] = body[key]
                        applied += 1
                if body.get("color") is not None and _state.get("color") is not None:
                    _write_color(body["color"])
                    applied += 1
                norm = body.get("apertureNorm")
                if _apply_aperture and norm is not None:
                    grid = _state["caps"]["fNumberChoices"]
                    idx = max(0, min(len(grid) - 1, round(norm * (len(grid) - 1))))
                    f = grid[idx]
                    _state["params"]["apertureAv"] = round(2 * math.log2(f), 6)
                    _state["params"]["apertureNorm"] = idx / (len(grid) - 1)
                    applied += 1
                step = body.get("apertureStep")
                if step is not None:
                    sign = 1 if step > 0 else -1
                    step_av = APERTURE_STEP_AV if _step_av is None else _step_av
                    av = _state["params"]["apertureAv"] + sign * step_av
                    _state["params"]["apertureAv"] = round(av, 6)
                    applied += 1
                self._json(200, {"applied": applied, "state": _state})
        else:
            self._json(404, {"error": "not found", "path": self.path})

    def log_message(self, *_args):
        pass  # quiet: the E2E orchestrator owns the logs


def main():
    ap = argparse.ArgumentParser(description="bkshading stub relay for the issue-1304 panel E2E")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--apply-writes", action="store_true", help="a PUT changes the served params")
    ap.add_argument("--bluetooth", action="store_true", help="an Orange with the Bluetooth controls")
    ap.add_argument(
        "--apply-aperture", action="store_true", help="an apertureNorm write moves the iris"
    )
    args = ap.parse_args()
    global _apply_writes, _apply_aperture, _bluetooth, _state
    _apply_writes = args.apply_writes
    _apply_aperture = args.apply_aperture
    _bluetooth = args.bluetooth
    _state = _initial_state()
    server = ThreadingHTTPServer((args.host, args.port), Handler)
    print(f"stub relay listening on http://{args.host}:{args.port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
