//! The handheld camera's connection (shading#45, the owner-approved redesign of 15.12.2026,
//! `docs/mockups/ble-connection-v1.html`): the block's connection row (USB-C cable or Bluetooth +
//! the camera, connected or not), and the dialog "Spojenie kamery …" with the USB-C | Bluetooth
//! choice, the cameras in Bluetooth range, connecting a paired one, pairing an unpaired one by the
//! 6-digit code, and the operator's own camera names. The wire carries enums; every Slovak text and
//! every rule lives here (unit-tested, no DOM).

use bkshading_proto::bluetooth::{
    display_name, BleActionAnswer, BleCamera, BlePairing, BleRefusal, PairingError, PairingPhase,
    RelayBluetooth, RelayTransport, PIN_TIMEOUT_S,
};
use bkshading_proto::wire::{CameraView, Transport};

use crate::behave::block::is_online;

/// How long a finished pairing's result stays on the dialog's status line.
pub const RESULT_SHOW_MS: u64 = 10 * 60 * 1000;

/// The Bluetooth controls of `cam`: only an Orange block (`sbc-relay`) whose relay reports them
/// and can talk Bluetooth. Every other block shows nothing.
pub fn controls(cam: &CameraView) -> Option<&RelayBluetooth> {
    if cam.transport != Transport::SbcRelay {
        return None;
    }
    cam.state
        .as_ref()?
        .bluetooth
        .as_ref()
        .filter(|b| b.supported)
}

/// What the open dialog shows for its camera: the Bluetooth controls and whether the relay is
/// reachable now (`live`). While the Orange restarts after a switch (or drops off the WiFi) the
/// service has no relay state; the dialog then keeps the `last` controls it saw, waits, and lets
/// nothing be sent. `None` = nothing to show (not an Orange, or never seen with the controls).
pub fn dialog_state(
    cam: Option<&CameraView>,
    last: Option<&RelayBluetooth>,
) -> Option<(RelayBluetooth, bool)> {
    let cam = cam?;
    if let Some(b) = controls(cam) {
        return Some((b.clone(), true));
    }
    // Only a relay that does not answer is waited for; one that answers without the controls
    // (an older binary, no Bluetooth) closes the dialog.
    if cam.transport == Transport::SbcRelay && cam.state.is_none() {
        return last.map(|b| (b.clone(), false));
    }
    None
}

/// The status line while the relay does not answer (it restarts after a switch, ~10 s).
pub const AWAY_TEXT: &str = "Orange sa reštartuje alebo neodpovedá, čakám…";

// ---------------------------------------------------------------------------------------------
// The block's connection row (mockup frames A, D, D2)
// ---------------------------------------------------------------------------------------------

/// The block's connection row: the way, whether the camera link lives, and the second line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkLine {
    pub ble: bool,
    pub link: Link,
    pub sub: String,
}

/// The camera link as the operator reads it (owner 15.12.2026: after "Pripojiť" the block said
/// "odpojená" before "pripojená"; it must say it connects).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Up,
    /// A pairing runs or ended paired, or the operator just switched or paired: the relay is on
    /// its way to the camera (it restarts, then finds the camera, ~10-20 s).
    Connecting,
    Down,
}

/// How long after the operator's pairing or switch a missing link still reads "pripája sa".
pub const CONNECT_GRACE_MS: f64 = 45_000.0;

/// The link from the relay's `online`, its pairing record of the configured camera (only a
/// fresh one: the relay keeps its last record) and the panel's own last pairing or switch to
/// Bluetooth (`since`, ms on the clock `now` runs on).
pub fn link_state(online: bool, b: Option<&RelayBluetooth>, since: Option<f64>, now: f64) -> Link {
    if online {
        return Link::Up;
    }
    let Some(b) = b.filter(|b| b.transport == RelayTransport::Ble) else {
        return Link::Down;
    };
    let pairing = b
        .address
        .as_deref()
        .and_then(|a| pairing_of(b, a))
        .filter(|p| (p.age_ms as f64) < CONNECT_GRACE_MS);
    match pairing.map(|p| p.phase) {
        Some(PairingPhase::Failed) => Link::Down,
        Some(PairingPhase::Paired) => Link::Connecting,
        Some(_) if pairing.is_some_and(BlePairing::running) => Link::Connecting,
        _ if since.is_some_and(|t| now - t < CONNECT_GRACE_MS) => Link::Connecting,
        _ => Link::Down,
    }
}

impl LinkLine {
    /// The row's icon: `⎓` (cable) or `ᛒ` (Bluetooth).
    pub fn icon(&self) -> &'static str {
        if self.ble {
            "ᛒ"
        } else {
            "⎓"
        }
    }
    /// The way, the row's first word.
    pub fn way(&self) -> &'static str {
        if self.ble {
            "Bluetooth"
        } else {
            "USB-C kábel"
        }
    }
    pub fn connected(&self) -> bool {
        self.link == Link::Up
    }
    /// The dot's word.
    pub fn dot(&self) -> &'static str {
        link_word(self.link)
    }
}

/// The row's tooltip; the whole row is the button opening the dialog.
pub const LINK_TITLE: &str = "Zmeniť spojenie s kamerou";

/// The second line on USB-C.
pub const USB_SUB: &str = "kábel z Orange Pi do kamery";

/// The block's connection row for an Orange whose relay reports its Bluetooth controls.
/// Whether an answered action puts the Orange on its way to the camera: a code the relay took
/// (it pairs, then restarts onto the camera) or a switch to Bluetooth that restarts it.
pub fn starts_connecting(action: Action, answer: Option<&BleActionAnswer>) -> bool {
    let Some(a) = answer.filter(|a| a.ok) else {
        return false;
    };
    match action {
        Action::Pin => true,
        Action::Switch(RelayTransport::Ble) => a.restarting,
        _ => false,
    }
}

/// The link's word, on the block and on the camera in use in the list.
pub fn link_word(link: Link) -> &'static str {
    match link {
        Link::Up => "pripojená",
        Link::Connecting => "pripája sa",
        Link::Down => "odpojená",
    }
}

/// `since` = the panel's last pairing or switch to Bluetooth on this Orange (see [`link_state`]).
pub fn link_line(cam: &CameraView, since: Option<f64>, now: f64) -> Option<LinkLine> {
    let b = controls(cam)?;
    let ble = b.transport == RelayTransport::Ble;
    let sub = if ble {
        configured_name(b).unwrap_or_else(|| "kamera nevybraná".into())
    } else {
        USB_SUB.into()
    };
    Some(LinkLine {
        ble,
        link: if ble {
            link_state(is_online(cam), Some(b), since, now)
        } else if is_online(cam) {
            Link::Up
        } else {
            Link::Down
        },
        sub,
    })
}

/// The name of the camera the relay is set up for: the operator's own, else the advertised one,
/// else its address. `None` = no camera set up.
pub fn configured_name(b: &RelayBluetooth) -> Option<String> {
    let address = b.address.as_deref()?;
    Some(
        display_name(
            b.custom_name.as_deref(),
            b.advertised_name.as_deref(),
            address,
        )
        .to_string(),
    )
}

// ---------------------------------------------------------------------------------------------
// The dialog (mockup frames B, C, C2)
// ---------------------------------------------------------------------------------------------

/// The dialog's title.
pub fn dialog_title(label: &str) -> String {
    format!("Spojenie kamery {label}")
}

pub const DIALOG_SUB: &str = "Ako sa ručný Orange Pi spája s kamerou.";
pub const RANGE_HINT: &str = "Kamera musí byť zapnutá a mať zapnutý Bluetooth.";
pub const SCAN_AGAIN: &str = "↻ Hľadať znova";
pub const SCANNING: &str = "Hľadám…";
pub const SCANNING_ROW: &str = "Hľadám ďalšie kamery…";
pub const NONE_IN_RANGE: &str =
    "Žiadna kamera v dosahu. Zapni na kamere Bluetooth (menu Setup) a daj Orange bližšie.";

/// The USB-C side's note.
pub fn usb_note(b: &RelayBluetooth) -> &'static str {
    if b.transport == RelayTransport::Ble {
        "Orange Pi sa teraz s kamerou spája cez Bluetooth. Ak je kábel z Orange Pi zapojený do \
         USB-C kamery, prepni sem."
    } else {
        "Orange Pi sa s kamerou spája USB-C káblom (kábel z Orange Pi do USB-C kamery)."
    }
}

/// The USB-C side's switch button, offered only while the Orange runs Bluetooth.
pub const TO_USB: &str = "Prepnúť na USB-C kábel";

/// The 4 signal bars from the scan's RSSI (dBm); 0 = not known (a connected camera stops
/// advertising). The camera's radio is weak: links drop at about -85 dBm.
pub fn signal_bars(rssi: Option<i16>) -> u8 {
    match rssi {
        None => 0,
        Some(r) if r >= -60 => 4,
        Some(r) if r >= -70 => 3,
        Some(r) if r >= -80 => 2,
        Some(_) => 1,
    }
}

/// The signal's tooltip.
pub fn signal_title(rssi: Option<i16>) -> String {
    match rssi {
        Some(r) => format!("signál {r} dBm"),
        None => "signál neznámy (pripojená kamera nevysiela)".into(),
    }
}

/// The camera's name in the list: the operator's own, else the advertised one, else its address.
pub fn camera_title(c: &BleCamera) -> &str {
    display_name(c.custom_name.as_deref(), Some(&c.name), &c.address)
}

/// The camera's small second line: the advertised name when a custom name hides it, then its
/// state (`link` = the block's camera link).
pub fn camera_sub(c: &BleCamera, link: Link) -> String {
    let state = if c.in_use {
        link_word(link)
    } else if c.paired {
        "spárovaná s týmto Orange"
    } else {
        "ešte nepoužitá"
    };
    let custom = c
        .custom_name
        .as_deref()
        .is_some_and(|n| !n.trim().is_empty());
    let advertised = c.name.trim();
    if custom && !advertised.is_empty() {
        format!("{advertised} · {state}")
    } else {
        state.into()
    }
}

/// The row's badge: (text, class).
pub fn badge(c: &BleCamera) -> (&'static str, &'static str) {
    if c.in_use {
        ("používa sa", "used")
    } else if c.paired {
        ("spárovaná", "paired")
    } else {
        ("nespárovaná", "unpaired")
    }
}

/// What tapping a camera row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// The camera in use with a live link: nothing to do.
    None,
    /// A paired camera: "Pripojiť" switches at once.
    Connect,
    /// An unpaired camera: the inline code step ("Spárovať a pripojiť").
    Pair,
}

/// `linked` = the block's camera link lives. A camera in use with its link down (a lost bond,
/// a camera switched off) still offers its way back, like any other camera.
pub fn row_action(c: &BleCamera, linked: bool) -> RowAction {
    if c.in_use && linked {
        RowAction::None
    } else if c.paired {
        RowAction::Connect
    } else {
        RowAction::Pair
    }
}

/// The "Pripojiť" strip's sentence; `current` = the name of the camera in use, if any.
pub fn connect_text(current: Option<&str>) -> String {
    match current {
        Some(n) => format!("Prepnúť ručný Orange Pi na túto kameru. Spojenie s {n} sa ukončí."),
        None => "Prepnúť ručný Orange Pi na túto kameru cez Bluetooth.".into(),
    }
}

pub const CONNECT: &str = "Pripojiť";
pub const PAIR_AND_CONNECT: &str = "Spárovať a pripojiť";
pub const PAIR_STEPS: [&str; 2] = [
    "Na kamere otvor menu Bluetooth.",
    "Zadaj 6-miestny kód z displeja kamery.",
];
pub const WRONG_CODE: &str = "✕ Nesprávny kód, skús znova";
pub const CODE_CHANGES: &str = "Kód sa na kamere po chvíli zmení – opíš aktuálny z displeja.";

/// The code field's digits from what was typed: digits only, at most 6.
pub fn code_digits(typed: &str) -> String {
    typed.chars().filter(char::is_ascii_digit).take(6).collect()
}

/// The pairing of `address` from the relay's view, if it is that camera's.
pub fn pairing_of<'a>(b: &'a RelayBluetooth, address: &str) -> Option<&'a BlePairing> {
    b.pairing
        .as_ref()
        .filter(|p| p.address.eq_ignore_ascii_case(address))
}

/// Whether "Spárovať a pripojiť" sends the code now: the relay waits for it and 6 digits are in.
pub fn code_sendable(p: Option<&BlePairing>, digits: &str) -> bool {
    p.is_some_and(|p| p.phase == PairingPhase::WaitingForPin) && digits.len() == 6
}

/// Whether "Spárovať a pripojiť" starts the pairing again: none runs for this camera (it failed,
/// timed out or was canceled).
pub fn pairing_restartable(p: Option<&BlePairing>) -> bool {
    !p.is_some_and(BlePairing::running) && !p.is_some_and(|p| p.phase == PairingPhase::Paired)
}

/// Whether the relay's pairing record is the one this dialog asked for `elapsed_ms` ago (its
/// phase began after the request: the relay's `ageMs` is read before the push arrives, so an
/// older record reads older than the request). A running record always is: the relay refuses a
/// second pairing while one runs. A record that ended within the push latency (~2 s) before the
/// request can read as ours; the worst then is one "busy" answer.
pub fn pairing_is_ours(p: &BlePairing, elapsed_ms: f64) -> bool {
    p.running() || (p.age_ms as f64) <= elapsed_ms
}

/// Whether the relay's record shows the pair request this dialog sent `elapsed_ms` ago has
/// reached the relay, so the dialog stops holding the request as "on its way" (`pair_requested`).
/// Only a record that began after the request counts. A RUNNING record older than it (the
/// service's cached state from an earlier pairing) is no proof: taking it cleared the hold, the
/// next snapshot showed no pairing yet, and closing the dialog then sent no cancel (CI run
/// 49770279072, shading#45).
pub fn pair_request_seen(p: &BlePairing, elapsed_ms: f64) -> bool {
    (p.age_ms as f64) <= elapsed_ms
}

/// The relay's record a row shows and acts on. While this dialog pairs the row's camera
/// (`asked`, `elapsed_ms` since the request), a record older than the request is an earlier
/// pairing's and reads as none: the row then says nothing yet instead of an old "Spárované", and
/// "Spárovať a pripojiť" can start the pairing again after a refused request instead of waiting on
/// a record that is not this one's.
pub fn own_pairing(p: Option<&BlePairing>, asked: bool, elapsed_ms: f64) -> Option<&BlePairing> {
    p.filter(|p| !asked || pairing_is_ours(p, elapsed_ms))
}

/// Whether the relay's record says the pairing this dialog asked for `elapsed_ms` ago ended
/// paired (the row then closes). A `paired` record older than the request is an earlier
/// pairing's: the relay keeps its last record, and the service's cached state can still carry the
/// previous one when the operator taps. Taking it for this tap's outcome dropped the dialog's hold
/// on the new pairing, so Zrušiť then sent no cancel and the relay's rw window stayed open (main CI
/// run 49530575682, shading#45).
pub fn paired_now(p: Option<&BlePairing>, elapsed_ms: f64) -> bool {
    p.is_some_and(|p| p.phase == PairingPhase::Paired && pairing_is_ours(p, elapsed_ms))
}

/// The dialog's pair requests whose answers have not come back. Zrušiť while one is on its way
/// owes it a cancel, sent when ITS answer arrives: two parallel requests through the service can
/// reach the relay cancel-first, and the pairing then runs (rw window open) until its PIN timeout.
/// Each request settles its own debt (a second request never clears the first one's).
#[derive(Debug, Default, Clone)]
pub struct PairRequests {
    next: u64,
    /// (request, cancel owed).
    open: Vec<(u64, bool)>,
    /// The newest request the relay took.
    last_taken: u64,
}

impl PairRequests {
    /// A pair request goes out: its number.
    pub fn start(&mut self) -> u64 {
        self.next += 1;
        self.open.push((self.next, false));
        self.next
    }

    /// Zrušiť: every request on its way owes a cancel. `true` = there was one (the cancel then
    /// goes with its answer, never now).
    pub fn cancel_all(&mut self) -> bool {
        for r in &mut self.open {
            r.1 = true;
        }
        !self.open.is_empty()
    }

    /// Request `n` was answered (`Some(true)` taken, `Some(false)` refused = nothing started,
    /// `None` = no answer): whether its cancel goes out now. A request without an answer may have
    /// started the pairing, so it cancels too, unless a NEWER request was taken: the relay runs
    /// one pairing, so that one is the newer's, and the relay's cancel ends whatever runs.
    pub fn answered(&mut self, n: u64, taken: Option<bool>) -> bool {
        let owed = self.open.iter().any(|r| r.0 == n && r.1);
        self.open.retain(|r| r.0 != n);
        if taken == Some(true) {
            self.last_taken = self.last_taken.max(n);
        }
        owed && match taken {
            Some(t) => t,
            None => self.last_taken <= n,
        }
    }

    /// Whether `n` is the newest request.
    pub fn latest(&self, n: u64) -> bool {
        self.next == n
    }
}

/// What "Spárovať a pripojiť" does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairSend {
    /// Send the 6 digits.
    Pin,
    /// Start the pairing again (the last one ended).
    Restart,
    /// Nothing yet (the button waits).
    Wait,
}

/// What "Spárovať a pripojiť" does, given the relay's pairing of this camera, the typed digits and
/// whether this dialog asked for a pairing the relay has not reported running yet (the relay's
/// state arrives with the next push, ~2 s: a second request then would only answer "busy").
pub fn pair_send(p: Option<&BlePairing>, digits: &str, requested: bool) -> PairSend {
    if code_sendable(p, digits) {
        PairSend::Pin
    } else if !requested && pairing_restartable(p) {
        PairSend::Restart
    } else {
        PairSend::Wait
    }
}

/// What "Spárovať a pripojiť" does when this dialog may already have sent a code for the relay's
/// current wait (`code_out`: sent and not refused, until the pairing restarts or the row closes).
/// A code goes ONCE per wait (shading#45, live cam4-shading 16.12.2026): the relay answers the
/// PIN at once (202) while the panel's state still reads `waiting-for-pin` until the next push
/// (~2 s), so a second tap or Enter in between sent the same code again (1.7 s apart, live) and
/// the camera refused the pairing. A restart of an ended pairing is still offered.
pub fn pair_send_once(
    p: Option<&BlePairing>,
    digits: &str,
    requested: bool,
    code_out: bool,
) -> PairSend {
    match pair_send(p, digits, requested) {
        PairSend::Pin if code_out => PairSend::Wait,
        s => s,
    }
}

/// Whether a code sent to the relay is still "out" after its answer: only a code the relay took
/// (`ok`). A refusal (`not-waiting-for-pin`, `bad-pin`) or no answer frees the button, so the
/// operator can send again; the relay refuses a second code for a wait that already has one.
pub fn code_still_out(answer: Option<&BleActionAnswer>) -> bool {
    answer.is_some_and(|a| a.ok)
}

/// Whether a pairing failed on a wrong code (the row turns red and the pairing restarts once, so
/// the camera shows a fresh code). Only after this dialog sent a code (`pin_sent`): the relay also
/// reports `rejected` when the camera's Bluetooth menu closed before any code, and a stale record
/// from before this dialog's request is no code of the operator's. One retry per typed code, never
/// an unattended loop of rw windows.
pub fn wrong_code(p: Option<&BlePairing>, pin_sent: bool) -> bool {
    pin_sent
        && p.is_some_and(|p| {
            p.phase == PairingPhase::Failed && p.error == Some(PairingError::Rejected)
        })
}

/// The pairing's line under the code step, or none (`pin_sent`: see [`wrong_code`], whose red
/// banner then says it).
pub fn pairing_wait_text(p: Option<&BlePairing>, pin_sent: bool) -> Option<String> {
    let p = p?;
    Some(match p.phase {
        PairingPhase::Starting => {
            "Hľadám kameru… (Bluetooth na kamere zapnutý, Orange do 30 cm od kamery)".into()
        }
        PairingPhase::WaitingForPin => {
            let left = PIN_TIMEOUT_S.saturating_sub(p.age_ms / 1000);
            format!("Kamera čaká na kód ešte {left} s.")
        }
        PairingPhase::Checking => "Overujem kód…".into(),
        PairingPhase::Paired => match p.error {
            None => "Spárované. Orange sa pripája ku kamere (reštart asi 10 sekúnd).".into(),
            Some(PairingError::Canceled) => {
                "Kamera je spárovaná, Orange ostal na doterajšom spojení (zrušené).".into()
            }
            Some(e) => format!("Spárované, ale {}", error_text(e)),
        },
        PairingPhase::Failed => match p.error {
            Some(PairingError::Rejected) if pin_sent => return None,
            e => format!("Chyba: {}", error_text(e.unwrap_or(PairingError::Other))),
        },
        PairingPhase::Unknown => "Neznámy stav párovania".into(),
    })
}

/// The status line's tone (`data-tone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Wait,
    Ok,
    Bad,
}

impl Tone {
    pub fn word(self) -> &'static str {
        match self {
            Tone::Wait => "wait",
            Tone::Ok => "ok",
            Tone::Bad => "bad",
        }
    }
}

/// The tone of [`pairing_wait_text`].
pub fn pairing_tone(p: &BlePairing) -> Tone {
    match (p.phase, p.error) {
        (PairingPhase::Paired, None) => Tone::Ok,
        (PairingPhase::Paired, Some(_)) | (PairingPhase::Failed, _) => Tone::Bad,
        _ => Tone::Wait,
    }
}

/// Why a pairing failed, in Slovak.
pub fn error_text(e: PairingError) -> &'static str {
    match e {
        PairingError::NoBluetooth => "Orange nemá zapnutý Bluetooth. Povedz technikovi.",
        PairingError::CameraNotFound => {
            "kamera sa nenašla. Zapni na kamere Bluetooth (menu Setup) a daj Orange do 30 cm od kamery."
        }
        PairingError::PinTimeout => "kód nebol zadaný včas. Skús znova.",
        PairingError::Rejected => {
            "kamera kód neprijala (zlý kód, alebo sa na kamere zavrelo menu Bluetooth). Skús znova."
        }
        PairingError::RootNotWritable => {
            "Orange nevie uložiť spárovanie na kartu. Povedz technikovi."
        }
        PairingError::RootLeftRw => "Orange zostal v režime zápisu na kartu. Povedz technikovi.",
        PairingError::BondNotStored => {
            "spárovanie sa neuložilo, po vypnutí Orange by sa stratilo. Skús znova."
        }
        PairingError::Canceled => "párovanie zrušené.",
        PairingError::NotSwitched => {
            "Orange nevie zapísať prepnutie na kartu, ostal na doterajšom spojení. Povedz technikovi."
        }
        PairingError::Other => "nečakaná chyba. Skús znova; ak to nepomôže, povedz technikovi.",
    }
}

/// Why an action was not done, in Slovak.
pub fn refusal_text(r: BleRefusal) -> &'static str {
    match r {
        BleRefusal::Busy => "Orange práve páruje, hľadá alebo prepína. Počkaj chvíľu.",
        BleRefusal::NoAddress => "Vyber kameru zo zoznamu.",
        BleRefusal::BadAddress => "Neplatná adresa kamery.",
        BleRefusal::BadPin => "Kód má 6 číslic.",
        BleRefusal::NotWaitingForPin => "Kamera teraz kód nečaká. Spusti párovanie znova.",
        BleRefusal::NoCameraFound => NONE_IN_RANGE,
        BleRefusal::SeveralCameras => {
            "Nablízku je viac kamier. Vyber, s ktorou sa má Orange spojiť."
        }
        BleRefusal::NotSupported => "Tento Orange nevie Bluetooth (alebo ho treba aktualizovať).",
        BleRefusal::RootNotWritable => {
            "Orange nevie zapísať nastavenie na kartu. Povedz technikovi."
        }
        BleRefusal::RootLeftRw => "Orange zostal v režime zápisu na kartu. Povedz technikovi.",
        BleRefusal::NotHandheld => "Bluetooth je len pre Orange na kamere s gimbalom.",
        BleRefusal::RelayUnreachable => "Orange neodpovedá.",
        BleRefusal::BadName => "Meno môže mať najviac 32 znakov.",
        BleRefusal::NamesNotWritten => "Orange nevie uložiť meno kamery. Povedz technikovi.",
        BleRefusal::ScanFailed => "Hľadanie kamier zlyhalo. Skús znova.",
        BleRefusal::RelayOff => "Relay na Orange je vypnutý (v dcontrolleri). Najprv ho tam zapni.",
        BleRefusal::ServiceOff => "Shading je vypnutý (v dcontrolleri). Najprv ho tam zapni.",
        BleRefusal::Other => "Nepodarilo sa. Skús znova.",
    }
}

/// Which action an answer belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Switch(RelayTransport),
    Pair,
    Pin,
    Scan,
    Name,
    Cancel,
}

/// The note an action's answer leaves on the dialog (none = the list or the status line says it).
/// `None` answer = it never arrived.
pub fn answer_note(action: Action, answer: Option<&BleActionAnswer>) -> Option<String> {
    let Some(a) = answer else {
        return Some("Panel sa nespojil s Orange. Skús znova.".into());
    };
    if !a.ok {
        return Some(refusal_text(a.refusal.unwrap_or(BleRefusal::Other)).to_string());
    }
    let left_rw = if a.refusal == Some(BleRefusal::RootLeftRw) {
        format!(" {}", refusal_text(BleRefusal::RootLeftRw))
    } else {
        String::new()
    };
    match action {
        Action::Switch(t) if a.restarting => {
            let to = if t == RelayTransport::Ble {
                "Bluetooth"
            } else {
                "USB-C kábel"
            };
            Some(format!(
                "Orange sa reštartuje a prejde na {to} (asi 10 sekúnd).{left_rw}"
            ))
        }
        Action::Switch(_) => Some("Orange už je takto nastavený.".into()),
        Action::Scan if a.cameras.is_empty() => Some(NONE_IN_RANGE.into()),
        Action::Name if !left_rw.is_empty() => Some(left_rw.trim().to_string()),
        Action::Pair | Action::Pin | Action::Scan | Action::Name | Action::Cancel => None,
    }
}

/// The rename field's tooltip and the pencil's.
pub const RENAME_TITLE: &str = "Premenovať kameru (meno sa uloží v Orange)";
pub const SAVE: &str = "Uložiť";
pub const CANCEL: &str = "Zrušiť";

#[cfg(test)]
#[path = "bluetooth_tests.rs"]
mod tests;
