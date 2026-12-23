use bkshading_picture::pattern::{self, bars, panel, shift, PANEL, PERIOD, SQUARE, SQUARES_AT};

/// As a program reads it from a picture: the middle of each square.
fn squares(panel: &[u8]) -> u32 {
    (0..32).fold(0, |number, bit| {
        let x = SQUARES_AT.0 + bit * SQUARE + SQUARE / 2;
        let y = SQUARES_AT.1 + SQUARE / 2;
        number << 1 | u32::from(panel[(y * PANEL.0 + x) * 4] > 127)
    })
}

#[test]
fn the_squares_say_the_number() {
    for number in [0, 1, 1234, 0x8000_0001, u64::from(u32::MAX)] {
        let panel = panel(number);
        assert_eq!(panel.len(), PANEL.0 * PANEL.1 * 4);
        assert_eq!(u64::from(squares(&panel)), number);
    }
    // the digits are another part of the panel, and differ too
    let above = |n| panel(n)[..SQUARES_AT.1 * PANEL.0 * 4].to_vec();
    for number in 0..10 {
        assert_ne!(above(number), above(number + 1), "{number}");
    }
}

/// The part of the bars a picture shows runs on without a jump when it comes round.
#[test]
fn the_bars_run_round() {
    let (width, height) = (64, 3);
    let bars = bars(width, height, 1);
    let row = (width + PERIOD) * 4;
    assert_eq!(bars.len(), row * height);
    assert_eq!(bars[..width * 4], bars[PERIOD * 4..row]);
    assert_ne!(
        bars,
        pattern::bars(width, height, 2),
        "each grain is another"
    );
    assert_eq!((shift(0), shift(1), shift(63), shift(64)), (0, 8, 504, 0));
}
