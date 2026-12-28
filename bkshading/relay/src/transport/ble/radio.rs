//! Whose packet goes out next (shading#83). BlueZ refuses a write to a characteristic while another
//! one runs, and the exposure and the colours write at the same time, so they take turns packet by
//! packet. An exposure packet goes before every waiting colour packet: a press waits for one packet
//! at most, never for a whole reset or a drag.

use std::sync::{Condvar, Mutex};

use super::{lock, BleLink, BleLinkError};

#[derive(Default)]
struct Turn {
    busy: bool,
    /// Exposure packets that wait.
    exposure: usize,
}

#[derive(Default)]
pub(super) struct Radio {
    turn: Mutex<Turn>,
    free: Condvar,
}

/// Gives the radio back, also when the write panicked.
struct Busy<'a>(&'a Radio);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        lock(&self.0.turn).busy = false;
        self.0.free.notify_all();
    }
}

impl Radio {
    fn wait_while(&self, mut held: impl FnMut(&Turn) -> bool, first: bool) -> Busy<'_> {
        let mut turn = lock(&self.turn);
        turn.exposure += usize::from(first);
        let mut turn = self
            .free
            .wait_while(turn, |t| held(t))
            .unwrap_or_else(|p| p.into_inner());
        turn.exposure -= usize::from(first);
        turn.busy = true;
        Busy(self)
    }

    pub fn exposure(&self, link: &dyn BleLink, packet: &[u8]) -> Result<(), BleLinkError> {
        let _busy = self.wait_while(|t| t.busy, true);
        link.write_control(packet)
    }

    /// The exposure packets that wait now.
    pub fn exposure_waiting(&self) -> usize {
        lock(&self.turn).exposure
    }

    pub fn color(&self, link: &dyn BleLink, packet: &[u8]) -> Result<(), BleLinkError> {
        let _busy = self.wait_while(|t| t.busy || t.exposure > 0, false);
        link.write_control(packet)
    }
}
