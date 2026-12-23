//! The page `/view` (shading#82), its decisions: what a picture that comes is good for, what the
//! delay is, and what the page says in Slovak when there is no picture. The browser's side is
//! `crate::view`.

use std::collections::VecDeque;

use bkshading_picture::message::{PictureHead, State};

/// Pictures given to the decoder and not back yet. More than these and it does not keep up: it
/// starts anew at a key picture instead of showing the past.
pub const MOST_WAITING: usize = 8;
/// No picture for so long is told, ms.
pub const STALLED_MS: f64 = 1000.0;
/// Nothing at all came for so long, ms, ...
const SILENT_MS: f64 = 6000.0;
/// ... and so many questions about the clock have no answer.
const UNANSWERED: u32 = 3;
/// A connection not made within so long is tried anew, ms: the machine was dark when it was begun,
/// and the browser would hold on to it long after the machine is back.
pub const CONNECT_MS: f64 = 5000.0;
/// A hardware decoder that gave back so many pictures works: what failed before is forgotten.
pub const WORKS_AFTER: u32 = 90;
/// The numbers are of this many last pictures (3 s).
const RECENT: usize = 90;
/// Answers about the clock that count: with one every 2 s it follows a clock that drifts.
const CLOCK_ANSWERS: usize = 15;

/// How the service's clock and the page's own stand to each other.
///
/// The answer was made somewhere between the question and its arrival, so the middle is at most half
/// of that time wrong. The quickest of the last answers is taken.
#[derive(Debug, Default)]
pub struct Clock {
    /// (there and back in ms, the service's Unix ms at the page's 0)
    answers: VecDeque<(f64, f64)>,
}

impl Clock {
    /// Asked at `asked` and answered at `now`, both the page's `performance.now()`.
    pub fn answered(&mut self, asked: f64, now: f64, unix_ns: i64) {
        if self.answers.len() == CLOCK_ANSWERS {
            self.answers.pop_front();
        }
        let zero = unix_ns as f64 / 1e6 - (asked + now) / 2.0;
        self.answers.push_back((now - asked, zero));
    }

    fn best(&self) -> Option<(f64, f64)> {
        self.answers
            .iter()
            .copied()
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// The service's Unix time in ms at `now`.
    pub fn unix_ms(&self, now: f64) -> Option<f64> {
        self.best().map(|(_, zero)| zero + now)
    }

    /// At most so many ms wrong.
    pub fn error_ms(&self) -> Option<f64> {
        self.best().map(|(round, _)| round / 2.0)
    }
}

/// What to do with a picture that came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Decode,
    /// It cannot be decoded: what it builds on was not.
    Skip,
}

/// Which pictures the decoder gets, and how many never got to the canvas.
#[derive(Debug, Default)]
pub struct Flow {
    last: Option<u64>,
    /// The decoder has begun and has got everything since.
    going: bool,
    lost: u64,
}

impl Flow {
    pub fn came(&mut self, head: &PictureHead) -> Step {
        // a number that goes back is another writer's
        if let Some(gap) = self.last.and_then(|last| head.number.checked_sub(last)) {
            self.lost += gap.saturating_sub(1);
        }
        self.last = Some(head.number);
        self.going |= head.key;
        if self.going {
            Step::Decode
        } else {
            self.lost += 1;
            Step::Skip
        }
    }

    /// So many pictures are in a decoder that gives them back no more.
    pub fn lose(&mut self, in_it: usize) {
        self.lost += in_it as u64;
    }

    /// The decoder is gone too: the next one starts at a key picture.
    pub fn begin_again(&mut self, in_it: usize) {
        self.going = false;
        self.lose(in_it);
    }

    pub fn lost(&self) -> u64 {
        self.lost
    }
}

/// One picture on the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    /// From the grid to the finished stream, on the service's machine.
    pub card_ms: f64,
    /// From there to the page; `None` until the clocks are compared.
    pub way_ms: Option<f64>,
    /// From there to the canvas.
    pub decode_ms: f64,
    pub bytes: usize,
    /// `performance.now()` when it was drawn.
    pub at: f64,
}

impl Drawn {
    pub fn new(head: &PictureHead, bytes: usize, came: f64, at: f64, clock: &Clock) -> Self {
        Self {
            card_ms: (head.encoded_ns - head.grid_ns) as f64 / 1e6,
            way_ms: clock
                .unix_ms(came)
                .map(|unix| unix - head.encoded_ns as f64 / 1e6),
            decode_ms: at - came,
            bytes,
            at,
        }
    }

    /// From the grid to the canvas.
    pub fn delay_ms(&self) -> Option<f64> {
        self.way_ms.map(|way| self.card_ms + way + self.decode_ms)
    }
}

/// The last pictures drawn.
#[derive(Debug, Default)]
pub struct Recent(VecDeque<Drawn>);

/// The numbers the page shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Numbers {
    /// The middle and the longest delay.
    pub delay: Option<(f64, f64)>,
    pub card_ms: f64,
    pub way_ms: Option<f64>,
    pub decode_ms: f64,
    pub per_second: f64,
    pub mbit: f64,
}

impl Recent {
    pub fn drew(&mut self, drawn: Drawn) {
        if self.0.len() == RECENT {
            self.0.pop_front();
        }
        self.0.push_back(drawn);
    }

    pub fn last_at(&self) -> Option<f64> {
        self.0.back().map(|d| d.at)
    }

    /// `None` without two pictures.
    pub fn numbers(&self) -> Option<Numbers> {
        let (first, last) = (self.0.front()?, self.0.back()?);
        let seconds = (last.at - first.at) / 1000.0;
        if seconds <= 0.0 {
            return None;
        }
        let delays = self.sorted(Drawn::delay_ms);
        let middle = |of: Vec<f64>| of.get(of.len() / 2).copied();
        let bytes: usize = self.0.iter().skip(1).map(|d| d.bytes).sum();
        Some(Numbers {
            delay: delays
                .last()
                .copied()
                .map(|longest| (delays[delays.len() / 2], longest)),
            card_ms: middle(self.sorted(|d| Some(d.card_ms)))?,
            way_ms: middle(self.sorted(|d| d.way_ms)),
            decode_ms: middle(self.sorted(|d| Some(d.decode_ms)))?,
            per_second: (self.0.len() - 1) as f64 / seconds,
            mbit: bytes as f64 * 8.0 / 1e6 / seconds,
        })
    }

    fn sorted(&self, of: impl Fn(&Drawn) -> Option<f64>) -> Vec<f64> {
        let mut all: Vec<f64> = self.0.iter().filter_map(of).collect();
        all.sort_by(f64::total_cmp);
        all
    }
}

/// Whether the service is gone and its machine could not say so. A page in the background asks rarely,
/// so the time alone says nothing.
pub fn is_silent(heard_ago: f64, unanswered: u32) -> bool {
    heard_ago >= SILENT_MS && unanswered >= UNANSWERED
}

/// How the page's socket stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Open,
    /// The service does not answer.
    Lost,
    /// The service answers and has no picture to give: no `[vswitcher]` in its config.
    NotSetUp,
}

/// What decodes the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoder {
    /// Nothing came to decode yet.
    None,
    Hardware,
    Software,
    /// The browser cannot decode this codec.
    Unsupported,
}

/// All that decides whether the page must say something.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    /// The page is https, or of this machine: only there a browser gives a page its decoder.
    pub secure: bool,
    pub webcodecs: bool,
    /// The service is of another release than this page.
    pub other_format: bool,
    pub link: Link,
    pub state: State,
    pub decoder: Decoder,
    /// How long ago the last picture was drawn, ms.
    pub drawn_ago: Option<f64>,
}

/// Why there is no picture: a word for tests and the sentence. `None` while pictures come.
pub fn notice(f: &Facts) -> Option<(&'static str, &'static str)> {
    let told = match f.state {
        State::Starting => Some(("starting", "Čakám na obraz…")),
        State::NoProgram => Some((
            "no-program",
            "Na strižni nebeží program, ktorý obraz posiela (bkshading-picture).",
        )),
        State::NoWriter => Some((
            "no-writer",
            "Strižňa teraz obraz netvorí: vswitcher nebeží alebo ho nemá zapnutý.",
        )),
        State::Refused => Some((
            "refused",
            "Obraz na strižni je, ale nedá sa prevziať z grafickej karty.",
        )),
        State::ServiceOff => Some(("service-off", "Shading je vypnutý, preto nejde ani obraz.")),
        State::Live => None,
    };
    Some(match (f.link, told) {
        _ if !f.secure => (
            "insecure",
            "Táto stránka nie je otvorená cez https, a tak na nej prehliadač obraz nedekóduje. \
             Otvor ju na adrese, ktorá začína https://",
        ),
        _ if !f.webcodecs => (
            "no-webcodecs",
            "Tento prehliadač nevie obraz dekódovať (nemá WebCodecs). Otvor stránku v Chrome.",
        ),
        _ if f.other_format => (
            "other-release",
            "Služba má inú verziu ako táto stránka. Načítaj stránku znova.",
        ),
        (Link::Connecting, _) => ("connecting", "Pripájam sa…"),
        (Link::Lost, _) => ("no-service", "Bez spojenia so službou. Skúšam znova…"),
        (Link::NotSetUp, _) => (
            "not-set-up",
            "Táto služba nemá nastavený obraz zo strižne (vswitcher).",
        ),
        (Link::Open, Some(told)) => told,
        (Link::Open, None) if f.decoder == Decoder::Unsupported => (
            "codec",
            "Tento prehliadač nevie dekódovať formát, v ktorom obraz chodí. Otvor stránku v Chrome.",
        ),
        (Link::Open, None) => match f.drawn_ago {
            Some(ago) if ago < STALLED_MS => return None,
            Some(_) => ("stalled", "Obraz stojí, nové snímky nechodia."),
            None => ("starting", "Čakám na obraz…"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_picture::message::Codec;

    fn head(number: u64, key: bool) -> PictureHead {
        PictureHead {
            key,
            codec: Codec::H264,
            width: 64,
            height: 64,
            number,
            grid_ns: 1_000_000_000,
            encoded_ns: 1_010_000_000,
        }
    }

    #[test]
    fn the_quickest_answer_sets_the_clock() {
        let mut clock = Clock::default();
        assert_eq!(clock.unix_ms(5.0), None);
        // slow on the way back: 40 ms there and back, asked when the service had 1000 ms
        clock.answered(0.0, 40.0, 1_001_000_000);
        assert_eq!(clock.error_ms(), Some(20.0));
        // the service's clock is 1000 ms ahead of the page's
        clock.answered(100.0, 102.0, 1_101_000_000);
        assert_eq!(clock.unix_ms(200.0), Some(1200.0));
        assert_eq!(clock.error_ms(), Some(1.0));
        // worse ones do not move it, until it is old
        for n in 1..=CLOCK_ANSWERS {
            let asked = 1000.0 * n as f64;
            clock.answered(asked, asked + 4.0, (asked as i64 + 1012) * 1_000_000);
        }
        assert_eq!(clock.unix_ms(0.0), Some(1010.0));
    }

    #[test]
    fn decoding_starts_at_a_key_picture_and_what_is_not_shown_is_counted() {
        let mut flow = Flow::default();
        assert_eq!(flow.came(&head(5, false)), Step::Skip);
        assert_eq!(flow.came(&head(6, true)), Step::Decode);
        assert_eq!(flow.came(&head(7, false)), Step::Decode);
        assert_eq!(flow.lost(), 1);
        // three never came
        assert_eq!(flow.came(&head(11, true)), Step::Decode);
        assert_eq!(flow.lost(), 4);
        // another decoder for the key picture that has just come
        flow.lose(1);
        assert_eq!(flow.came(&head(12, false)), Step::Decode);
        flow.begin_again(1);
        assert_eq!(flow.came(&head(13, false)), Step::Skip);
        assert_eq!(flow.came(&head(14, true)), Step::Decode);
        assert_eq!(flow.lost(), 7);
        // another writer counts from the beginning
        assert_eq!(flow.came(&head(1, true)), Step::Decode);
        assert_eq!(flow.came(&head(2, false)), Step::Decode);
        assert_eq!(flow.lost(), 7);
    }

    #[test]
    fn the_delay_is_split_into_card_way_and_decoder() {
        let mut clock = Clock::default();
        let one =
            |clock: &Clock, came| Drawn::new(&head(1, true), 125_000, came, came + 5.0, clock);
        assert_eq!(one(&clock, 0.0).delay_ms(), None);
        // the page's 0 is the service's 1000 ms
        clock.answered(0.0, 0.0, 1_000_000_000);
        let drawn = one(&clock, 13.0);
        assert_eq!((drawn.card_ms, drawn.way_ms), (10.0, Some(3.0)));
        assert_eq!(drawn.delay_ms(), Some(18.0));

        let mut recent = Recent::default();
        assert_eq!(recent.numbers(), None);
        for n in 0..200 {
            let late = if n == 150 { 40.0 } else { 0.0 };
            recent.drew(Drawn {
                way_ms: Some(3.0 + late),
                at: f64::from(n) * 40.0,
                ..drawn
            });
        }
        let n = recent.numbers().unwrap();
        assert_eq!(n.delay, Some((18.0, 58.0)));
        assert_eq!((n.card_ms, n.way_ms, n.decode_ms), (10.0, Some(3.0), 5.0));
        assert!((n.per_second - 25.0).abs() < 1e-9 && (n.mbit - 25.0).abs() < 1e-9);
    }

    #[test]
    fn a_service_is_silent_when_it_was_asked_and_time_went_by() {
        assert!(is_silent(6000.0, 3));
        assert!(!is_silent(5999.0, 24), "it was asked quickly");
        assert!(!is_silent(60_000.0, 1), "a page in the background");
    }

    #[test]
    fn the_page_says_why_there_is_no_picture() {
        let live = Facts {
            secure: true,
            webcodecs: true,
            other_format: false,
            link: Link::Open,
            state: State::Live,
            decoder: Decoder::Hardware,
            drawn_ago: Some(30.0),
        };
        assert_eq!(notice(&live), None);
        let word = |f: Facts| notice(&f).unwrap().0;
        let link = |link| Facts { link, ..live };
        let state = |state| Facts { state, ..live };
        assert_eq!(word(link(Link::Lost)), "no-service");
        assert_eq!(word(link(Link::NotSetUp)), "not-set-up");
        assert_eq!(word(state(State::NoWriter)), "no-writer");
        assert_eq!(word(state(State::NoProgram)), "no-program");
        assert_eq!(word(state(State::Refused)), "refused");
        assert_eq!(word(state(State::ServiceOff)), "service-off");
        assert_eq!(
            word(Facts {
                drawn_ago: Some(STALLED_MS),
                ..live
            }),
            "stalled"
        );
        assert_eq!(
            word(Facts {
                decoder: Decoder::Unsupported,
                drawn_ago: None,
                ..live
            }),
            "codec"
        );
        // a page that is not secure has no decoder either, and https is what helps
        assert_eq!(
            word(Facts {
                secure: false,
                webcodecs: false,
                link: Link::Lost,
                ..live
            }),
            "insecure"
        );
    }
}
