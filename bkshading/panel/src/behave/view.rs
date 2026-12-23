//! The page `/view` (shading#82), its decisions: what a picture that comes is good for, what the
//! delay is, and what the page says in Slovak when there is no picture. The browser's side is
//! `crate::view`.

use std::collections::VecDeque;

use bkshading_picture::message::{PictureHead, State};

/// Pictures given to the decoder and not back yet. With these it is behind and gets no more until it
/// has only [`DRAINED`] left; then it goes on at a new key picture, so the delay stays bounded.
const MOST_WAITING: usize = 8;
/// The same before its first picture: a new decoder needs its time (190 ms were measured on a strih),
/// and one that was flushed may need it again.
/// Half a second. It works these off too, so they are also what a slow start can cost in delay.
const MOST_AT_START: usize = 16;
/// It works on these while the key picture is on its way.
const DRAINED: usize = 2;
/// Pictures came for so long, ms, and a decoder that has some gave none back: it is replaced. Twice
/// as long after each time, so that one that is only slow gets to show something.
const STUCK_MS: f64 = 2000.0;
const MOST_DOUBLED: u32 = 3;
/// Between two pictures no more than this counts for it, ms: the stream or the page stood still.
const LONGEST_STEP_MS: f64 = 250.0;
/// No picture for so long is told, ms.
pub const STALLED_MS: f64 = 1000.0;
/// Nothing at all came for so long, ms, ...
const SILENT_MS: f64 = 6000.0;
/// ... and so many questions about the clock have no answer.
const UNANSWERED: u32 = 3;
/// A connection not made within so long is tried anew, ms: the machine was dark when it was begun,
/// and the browser would hold on to it long after the machine is back.
pub const CONNECT_MS: f64 = 5000.0;
/// A decoder that gave back so many pictures works: what failed before is forgotten.
const WORKS_AFTER: u32 = 90;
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
    /// Not this one either: the decoder is behind and is to give out all it has (`flush`).
    Drain,
    /// Not this one either, and the decoder is to be replaced by a new one.
    StartAnew,
}

/// Which pictures the decoder gets, and how many never got to the canvas.
///
/// WebCodecs gives a configured decoder's pictures back in order, and takes a key picture at any time.
/// So one that is behind leaves pictures out and keeps what it has; `reset` would only throw that away.
/// `flush` makes it give out the last ones too, which some keep until more come.
#[derive(Debug)]
pub struct Flow {
    last: Option<u64>,
    came_at: f64,
    /// The decoder has begun and has got everything since.
    going: bool,
    /// It was behind and works off what it has.
    drains: bool,
    /// So many waiting and it is behind.
    limit: usize,
    /// How many pictures this decoder gave back.
    given: u32,
    /// The same since it began, or went on after it was behind.
    since: u32,
    /// How long pictures have been coming and it gave none back, ms.
    quiet: f64,
    /// Decoders replaced since one worked.
    replaced: u32,
    lost: u64,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            last: None,
            came_at: 0.0,
            going: false,
            drains: false,
            limit: MOST_AT_START,
            given: 0,
            since: 0,
            quiet: 0.0,
            replaced: 0,
            lost: 0,
        }
    }
}

impl Flow {
    /// A picture came at `now`, while `waiting` are in the decoder.
    pub fn came(&mut self, head: &PictureHead, waiting: usize, now: f64) -> Step {
        // a number that goes back is another writer's
        if let Some(gap) = self.last.and_then(|last| head.number.checked_sub(last)) {
            self.lost += gap.saturating_sub(1);
        }
        self.last = Some(head.number);
        let step = (now - self.came_at).clamp(0.0, LONGEST_STEP_MS);
        self.came_at = now;
        self.quiet = if waiting == 0 { 0.0 } else { self.quiet + step };
        if self.quiet >= STUCK_MS * f64::from(1 << self.replaced.min(MOST_DOUBLED)) {
            self.replaced += 1;
            self.begin_again(1);
            return Step::StartAnew;
        }
        if head.key && (!self.drains || waiting <= DRAINED) {
            self.going = true;
            if std::mem::take(&mut self.drains) {
                self.limit = MOST_AT_START;
                self.since = 0;
            }
        }
        if self.going && waiting >= self.limit {
            self.going = false;
            self.drains = true;
            self.lost += 1;
            return Step::Drain;
        }
        if self.going {
            Step::Decode
        } else {
            self.lost += 1;
            Step::Skip
        }
    }

    /// The decoder gave a picture back and has `left` more. Gives whether to ask for a key picture.
    pub fn gave_back(&mut self, left: usize) -> bool {
        self.quiet = 0.0;
        self.given = self.given.saturating_add(1);
        self.since = self.since.saturating_add(1);
        if self.works() {
            self.replaced = 0;
        }
        // what came during its start may still wait, but it has to become less, and soon be gone
        let start = if self.since >= WORKS_AFTER {
            0
        } else {
            left + 2
        };
        self.limit = self.limit.min(MOST_WAITING.max(start));
        self.drains && left <= DRAINED
    }

    /// Whether this decoder has shown that it works.
    pub fn works(&self) -> bool {
        self.given >= WORKS_AFTER
    }

    /// There is a new decoder, for the key picture that has just come. So many pictures were in the
    /// one before.
    pub fn new_decoder(&mut self, in_it: usize) {
        self.lost += in_it as u64;
        self.drains = false;
        self.limit = MOST_AT_START;
        self.given = 0;
        self.since = 0;
        self.quiet = 0.0;
    }

    /// The decoder is gone too: the next one starts at a key picture.
    pub fn begin_again(&mut self, in_it: usize) {
        self.going = false;
        self.new_decoder(in_it);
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
        assert_eq!(flow.came(&head(5, false), 0, 0.0), Step::Skip);
        assert_eq!(flow.came(&head(6, true), 0, 0.0), Step::Decode);
        assert_eq!(flow.came(&head(7, false), 0, 0.0), Step::Decode);
        assert_eq!(flow.lost(), 1);
        // three never came
        assert_eq!(flow.came(&head(11, true), 0, 0.0), Step::Decode);
        assert_eq!(flow.lost(), 4);
        // another decoder for the key picture that has just come
        flow.new_decoder(1);
        assert_eq!(flow.came(&head(12, false), 0, 0.0), Step::Decode);
        flow.begin_again(1);
        assert_eq!(flow.came(&head(13, false), 0, 0.0), Step::Skip);
        assert_eq!(flow.came(&head(14, true), 0, 0.0), Step::Decode);
        assert_eq!(flow.lost(), 7);
        // another writer counts from the beginning
        assert_eq!(flow.came(&head(1, true), 0, 0.0), Step::Decode);
        assert_eq!(flow.came(&head(2, false), 0, 0.0), Step::Decode);
        assert_eq!(flow.lost(), 7);
    }

    /// What a page saw in a time with a certain decoder.
    #[derive(Debug, Default)]
    struct Seen {
        shown: usize,
        restarts: usize,
        lost: u64,
        /// The longest way through the decoder, ms, and the longest time without a picture.
        delay: u32,
        still: u32,
        /// The longest way in the second half of the time.
        late: u32,
    }

    /// How the decoders of a machine are. Times in ms.
    #[derive(Debug, Clone, Copy, Default)]
    struct Machine {
        /// Before the first picture, and for every one.
        start: u32,
        each: u32,
        /// So many last ones it holds back until more come or it is flushed.
        kept: usize,
        /// It needs its start again after a flush.
        starts_again: bool,
        /// Once, after five seconds, it stands still for so long.
        hangs: u32,
    }

    fn machine(start: u32, each: u32) -> Machine {
        Machine {
            start,
            each,
            ..Machine::default()
        }
    }

    /// A page for so many `seconds`: 30 pictures a second, a key picture 60 ms after it is asked for.
    fn watch(seconds: u32, machine: Machine) -> Seen {
        let Machine {
            start, each, kept, ..
        } = machine;
        let mut flow = Flow::default();
        let mut seen = Seen::default();
        let mut decoder: VecDeque<u32> = VecDeque::new();
        let (mut ready, mut made, mut flushed) = (0, false, false);
        let (mut key_at, mut number, mut last) = (Some(0), 0, 0);
        for now in 0..seconds * 1000 {
            if now == 5000 {
                ready += machine.hangs;
            }
            if decoder.len() > (if flushed { 0 } else { kept }) && now >= ready {
                let came = decoder.pop_front().unwrap();
                seen.shown += 1;
                seen.delay = seen.delay.max(now - came);
                if now >= seconds * 500 {
                    seen.late = seen.late.max(now - came);
                }
                seen.still = seen.still.max(now - last);
                last = now;
                ready = now + each;
                if flow.gave_back(decoder.len()) {
                    key_at = Some(now + 60);
                }
            }
            if now % 33 != 0 {
                continue;
            }
            number += 1;
            let key = key_at.is_some_and(|at| now >= at);
            if key {
                key_at = None;
            }
            match flow.came(&head(number, key), decoder.len(), f64::from(now)) {
                Step::Decode => {
                    if !made || (std::mem::take(&mut flushed) && machine.starts_again) {
                        (made, ready) = (true, now + start + each);
                    } else if decoder.is_empty() {
                        ready = ready.max(now + each);
                    }
                    decoder.push_back(now);
                }
                Step::Skip => {}
                Step::Drain => flushed = true,
                Step::StartAnew => {
                    seen.restarts += 1;
                    flow.begin_again(decoder.len());
                    decoder.clear();
                    made = false;
                    key_at = Some(now + 60);
                }
            }
        }
        seen.lost = flow.lost();
        seen
    }

    #[test]
    fn a_decoder_that_starts_slowly_is_waited_for() {
        for start in [190, 300, 450] {
            let seen = watch(20, machine(start, 15));
            assert_eq!((seen.restarts, seen.lost), (0, 0), "{start}: {seen:?}");
        }
        // longer, and it leaves some out once
        let seen = watch(20, machine(1500, 15));
        assert!(seen.restarts == 0 && seen.lost < 60, "{seen:?}");
        // one that just keeps up gets rid of what its start has cost
        let seen = watch(20, machine(500, 33));
        assert!(seen.restarts == 0 && seen.late < 350, "{seen:?}");
    }

    #[test]
    fn a_decoder_that_is_too_slow_shows_what_it_can() {
        // it can do 10 a second
        for kept in [0, 4] {
            let seen = watch(
                20,
                Machine {
                    kept,
                    ..machine(300, 100)
                },
            );
            assert_eq!(seen.restarts, 0, "{seen:?}");
            assert!(seen.shown >= 160, "{seen:?}");
            assert!(seen.delay < 1500 && seen.still < 500, "{seen:?}");
        }
        // four a second after a slow start
        let seen = watch(20, machine(900, 250));
        assert_eq!(seen.restarts, 0, "{seen:?}");
        assert!(seen.delay < 5000 && seen.late < 3500, "{seen:?}");
    }

    #[test]
    fn a_decoder_that_hung_once_is_as_before() {
        for start in [190, 400] {
            let seen = watch(
                20,
                Machine {
                    starts_again: true,
                    hangs: 600,
                    ..machine(start, 15)
                },
            );
            assert_eq!(seen.restarts, 0, "{start}: {seen:?}");
            assert!(seen.lost > 0 && seen.lost < 40, "{start}: {seen:?}");
            assert!(seen.late < 50, "{start}: {seen:?}");
        }
    }

    #[test]
    fn a_decoder_that_gives_nothing_back_is_replaced_ever_more_rarely() {
        let never = watch(60, machine(1_000_000, 0));
        assert!((3..=5).contains(&never.restarts), "{never:?}");
        // so one that needs long gets its time (a hardware one twice, then the page takes the software)
        let late = watch(60, machine(5000, 15));
        assert!(late.restarts <= 2 && late.shown > 1000, "{late:?}");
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
