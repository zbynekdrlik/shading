//! The service's place and the program's, for a measurement and for the tests.
//!
//! - `film measure SOCKET PICTURES`: watch the program and print what its pictures cost.
//! - `film record SOCKET PICTURES FILE`: write them down.
//! - `film replay FILE SOCKET`: be the program without a card: the film's pictures round and round,
//!   30 a second, with numbers that go on and with the time of now. Only its first is a key picture,
//!   so it begins again when one is asked for.
//!
//! A film is the socket's own bytes: each message behind its length.

#[cfg(unix)]
mod film {
    use std::path::Path;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use bkshading_picture::codec;
    use bkshading_picture::message::{Message, PictureHead, State};
    use bkshading_picture::reader::connect;
    use bkshading_picture::server::Server;

    type Outcome = Result<(), Box<dyn std::error::Error>>;

    fn unix_ns() -> i64 {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.expect("after 1970").as_nanos() as i64
    }

    pub fn run(args: &[&str]) -> Outcome {
        match args {
            ["measure", socket, count] => watch(socket, count.parse()?, None),
            ["record", socket, count, file] => watch(socket, count.parse()?, Some(file)),
            ["replay", file, socket] => replay(file, socket),
            _ => Err(
                "film measure SOCKET PICTURES | record SOCKET PICTURES FILE | replay FILE SOCKET"
                    .into(),
            ),
        }
    }

    #[tokio::main(flavor = "current_thread")]
    async fn watch(socket: &str, count: usize, file: Option<&str>) -> Outcome {
        let (mut messages, _asks) = connect(Path::new(socket)).await?;
        let (mut encoded, mut arrived, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
        let (mut film, mut last, mut missed) = (Vec::new(), None::<PictureHead>, 0);
        let mut first_ns = 0;
        while sizes.len() < count {
            let message = messages.next().await?;
            let now = unix_ns();
            let (head, stream) = match Message::decode(&message)? {
                Message::Picture(head, stream) => (head, stream),
                other => {
                    println!("{other:?}");
                    continue;
                }
            };
            match last {
                None => {
                    let codec = codec::string(head.codec, stream).unwrap_or_default();
                    println!("{codec}, {}x{}", head.width, head.height);
                    println!("first picture: {} bytes", stream.len());
                    first_ns = head.grid_ns;
                }
                Some(last) => missed += head.number - last.number - 1,
            }
            last = Some(head);
            encoded.push(head.encoded_ns - head.grid_ns);
            arrived.push(now - head.encoded_ns);
            sizes.push(stream.len());
            if file.is_some() {
                film.extend((message.len() as u32).to_le_bytes());
                film.extend_from_slice(&message);
            }
        }
        if let Some(file) = file {
            std::fs::write(file, film)?;
        }
        let seconds = last.map_or(0, |l| l.grid_ns - first_ns) as f64 / 1e9;
        let bits = sizes.iter().skip(1).sum::<usize>() as f64 * 8.0;
        println!(
            "{count} pictures, {missed} missed, {:.1} Mbit/s",
            bits / seconds / 1e6
        );
        show("from the grid to the packet", encoded);
        show("from the packet to this end of the socket", arrived);
        Ok(())
    }

    fn show(what: &str, mut times: Vec<i64>) {
        times.sort_unstable();
        let at = |per_mille: usize| times[(times.len() - 1) * per_mille / 1000] as f64 / 1e6;
        let (p50, p99, max) = (at(500), at(990), at(1000));
        println!("{what}: p50 {p50:.2} p99 {p99:.2} max {max:.2} ms");
    }

    fn replay(file: &str, socket: &str) -> Outcome {
        let bytes = std::fs::read(file)?;
        let mut film = Vec::new();
        let mut rest = &bytes[..];
        while let Some((length, more)) = rest.split_first_chunk::<4>() {
            let (message, after) = more
                .split_at_checked(u32::from_le_bytes(*length) as usize)
                .ok_or("the film is cut off")?;
            if let Message::Picture(head, stream) = Message::decode(message)? {
                film.push((head, stream));
            }
            rest = after;
        }
        if !film.first().is_some_and(|(head, _)| head.key) {
            return Err("the film does not begin with a key picture".into());
        }
        let server = Server::bind(Path::new(socket))?;
        println!("{} pictures", film.len());
        loop {
            let client = server.accept()?;
            client.send(&Message::Status(State::Live, ""));
            let start = Instant::now();
            let mut at = 0;
            for n in 0u32.. {
                let due = start + Duration::from_secs(1) * n / 30;
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                if client.gone() {
                    break;
                }
                if at == film.len() || client.take_key_wish() {
                    at = 0;
                }
                let (head, stream) = film[at];
                at += 1;
                let now = unix_ns();
                let head = PictureHead {
                    number: u64::from(n) + 1,
                    grid_ns: now - (head.encoded_ns - head.grid_ns),
                    encoded_ns: now,
                    ..head
                };
                client.send(&Message::Picture(head, stream));
            }
        }
    }
}

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    film::run(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

#[cfg(not(unix))]
fn main() {}
