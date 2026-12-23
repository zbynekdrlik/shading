//! The moving test picture (shading#82): what the path from the card to the browser is measured with
//! where vswitcher does not run. RGBA, as vswitcher's picture is.
//!
//! Colour bars run to the left under a grain that is another one in each picture, as a camera's
//! noise is, so the encoder needs its whole bit rate. A panel that stands still shows the picture's
//! number: large digits for a person or a camera, and below them the same number as 32 squares,
//! white for 1, for a program.

/// The bars repeat after this many pixels, so running round is not seen.
pub const PERIOD: usize = 512;
/// How far they run from one picture to the next.
const STEP: usize = 8;

/// The panel's size and its place from the top left corner.
pub const PANEL: (usize, usize) = (800, 192);
pub const PANEL_AT: (usize, usize) = (32, 32);

const MARGIN: usize = 16;
/// The side of one of the squares.
pub const SQUARE: usize = 24;
/// The top left corner of the first square, the number's highest bit, in the panel.
pub const SQUARES_AT: (usize, usize) = (MARGIN, 152);

const DIGITS: usize = 8;
/// A dot of a digit in pixels; a digit is 5 x 7 of them and one between it and the next.
const DOT: usize = 16;
const FONT: [[u8; 7]; 10] = [
    [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
    [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
    [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
    [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
    [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
    [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
    [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
    [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
    [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
];

const BARS: [[u8; 3]; 8] = [
    [190, 190, 190],
    [190, 190, 30],
    [30, 190, 190],
    [30, 190, 30],
    [190, 30, 190],
    [190, 30, 30],
    [30, 30, 190],
    [60, 60, 60],
];

/// How many grains take turns.
pub const GRAINS: u64 = 4;

/// The bars with one of the grains, one period wider than the picture: picture `n` is the part from
/// [`shift`] on of grain `n % GRAINS`.
pub fn bars(width: usize, height: usize, grain: u64) -> Vec<u8> {
    let mut noise = 0x9e37_79b9_u32 ^ (grain as u32 + 1);
    let mut out = Vec::with_capacity((width + PERIOD) * height * 4);
    for y in 0..height {
        let row = out.len();
        let shade = 48 * y / height;
        for x in 0..PERIOD {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let grain = (noise >> 8) as usize % 17;
            let [r, g, b] = BARS[x * BARS.len() / PERIOD]
                .map(|c| (usize::from(c) + grain).saturating_sub(shade) as u8);
            out.extend([r, g, b, 255]);
        }
        for x in PERIOD..width + PERIOD {
            out.extend_from_within(row + (x - PERIOD) * 4..row + (x - PERIOD + 1) * 4);
        }
    }
    out
}

/// By how many pixels picture `number` is ahead in [`bars`].
pub fn shift(number: u64) -> usize {
    (number % (PERIOD / STEP) as u64) as usize * STEP
}

/// The panel with `number`, RGBA.
pub fn panel(number: u64) -> Vec<u8> {
    let mut dots = vec![false; PANEL.0 * PANEL.1];
    let mut fill = |x: usize, y: usize, side: usize| {
        for row in y..y + side {
            dots[row * PANEL.0 + x..][..side].fill(true);
        }
    };
    let mut rest = number;
    for place in (0..DIGITS).rev() {
        let rows = FONT[(rest % 10) as usize];
        rest /= 10;
        for (y, row) in rows.into_iter().enumerate() {
            for x in (0..5).filter(|x| row & (0x10 >> x) != 0) {
                fill(MARGIN + (place * 6 + x) * DOT, MARGIN + y * DOT, DOT);
            }
        }
    }
    for bit in (0..32).filter(|bit| number & (1 << (31 - bit)) != 0) {
        fill(SQUARES_AT.0 + bit * SQUARE, SQUARES_AT.1, SQUARE);
    }
    dots.into_iter()
        .flat_map(|on| if on { [255; 4] } else { [0, 0, 0, 255] })
        .collect()
}
