//! shading#45 (live cam4-shading 16.12.2026): one pairing got two `POST /api/ble/pin` 1.7 s
//! apart, both answered 202, the second replaced the first and the camera refused. A PIN is
//! taken once per wait: a second one while the first is still queued is refused 409
//! `not-waiting-for-pin` and the queued PIN stays. The slot is driven directly here (no wait
//! thread), so the "still queued" moment is deterministic.

use super::*;

struct RwRoot;

impl RootFs for RwRoot {
    fn mode(&self) -> Result<rootfs::RootMode, String> {
        Ok(rootfs::RootMode::Rw)
    }
    fn remount(&self, _mode: rootfs::RootMode) -> Result<(), String> {
        Ok(())
    }
}

fn waiting_admin() -> BleAdmin {
    let admin = BleAdmin::new(RelayTransport::Ble, None, None, Arc::new(RwRoot));
    {
        let mut g = admin.shared.lock();
        g.gen = 1;
        g.pairing = Some(PairingRec {
            gen: 1,
            phase: PairingPhase::WaitingForPin,
            address: "B4:E3:F9:4B:12:08".into(),
            error: None,
            since: Instant::now(),
        });
    }
    admin
}

fn send(admin: &BleAdmin, pin: &str) -> (u16, Option<BleRefusal>) {
    let (s, a) = admin.pin(&BlePinRequest { pin: pin.into() });
    (s, a.refusal)
}

#[test]
fn a_second_pin_while_one_is_queued_is_refused_and_never_replaces_it_45() {
    let admin = waiting_admin();
    assert_eq!(send(&admin, "654321"), (202, None));
    assert_eq!(
        send(&admin, "123456"),
        (409, Some(BleRefusal::NotWaitingForPin))
    );
    assert_eq!(
        admin.shared.lock().pin,
        Some(654_321),
        "the first PIN stays queued"
    );
    // The same code twice (a double tap) is refused the same way.
    assert_eq!(
        send(&admin, "654321"),
        (409, Some(BleRefusal::NotWaitingForPin))
    );
    assert_eq!(admin.shared.lock().pin, Some(654_321));
}

#[test]
fn a_pin_after_the_wait_took_one_is_refused_45() {
    let admin = waiting_admin();
    assert_eq!(send(&admin, "654321"), (202, None));
    // What PinGate::wait does when it takes the PIN, under the same lock.
    {
        let mut g = admin.shared.lock();
        assert_eq!(g.pin.take(), Some(654_321));
        if let Some(p) = g.pairing.as_mut() {
            p.phase = PairingPhase::Checking;
        }
    }
    assert_eq!(
        send(&admin, "123456"),
        (409, Some(BleRefusal::NotWaitingForPin))
    );
    assert_eq!(
        admin.shared.lock().pin,
        None,
        "nothing queued behind the taken PIN"
    );
}
