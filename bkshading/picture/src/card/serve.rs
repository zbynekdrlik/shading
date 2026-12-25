//! From the share to the socket. Nothing is taken or encoded while no service is connected.

use std::convert::Infallible;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use card_encode::vulkan::{CardEncoder, EncodeDevice, EncodeError, Packets};
use card_encode::{FrameRate, Profile, Settings, Use};
use card_share::vulkan::{ash::vk, CardDevice, CardError, CardPictures};
use card_share::{Event, Reconnecting, ShareName, ShareSpec};

use super::Gpu;
use crate::message::{Codec, Message, PictureHead, State};
use crate::server::{Client, Server};
use crate::unix_ns;

/// From a share that went, or cannot be taken, to the next attempt.
pub(super) const AGAIN: Duration = Duration::from_millis(500);
/// How long the card may still draw a picture that was offered; after it the one before is taken.
pub(super) const DRAWN_WITHIN: Duration = Duration::from_millis(15);
/// Key pictures are large: no more than two a second, however many viewers ask.
const KEY_PAUSE: Duration = Duration::from_millis(500);

/// How the picture is encoded. Its size and format are the share's.
#[derive(Debug, Clone, Copy)]
pub struct Encoding {
    pub codec: Codec,
    /// Bits a second, the most when the service asks for a rate.
    pub rate: u32,
    /// Pictures a second, as the writer draws them: the rate is shared out by it.
    pub pictures: u32,
}

impl Encoding {
    fn settings(&self, share: &ShareSpec) -> Settings {
        Settings {
            profile: match self.codec {
                Codec::H264 => Profile::H264High,
                Codec::H265 => Profile::H265Main,
            },
            input: share.format,
            width: share.width,
            height: share.height,
            frame_rate: FrameRate {
                pictures: self.pictures,
                seconds: 1,
            },
            rate: self.rate,
            highest_rate: self.rate,
            purpose: Use::Live,
        }
    }
}

/// Serves the share `name` on `socket` for good. An error is the card's, or the socket's: the
/// program ends with it and systemd starts it again. A share that is not there is no error.
pub fn serve(gpu: &Gpu, name: &ShareName, socket: &Path, encoding: Encoding) -> Result<Infallible> {
    let card = gpu.card()?;
    // SAFETY: the device was made with what `Requirements` says, is never destroyed, and this is its
    // only `EncodeDevice`; nothing else in this program submits to its queues.
    let encoders = unsafe { EncodeDevice::new(&gpu.instance, gpu.physical, &gpu.device, 0) }
        .map_err(|e| anyhow!("the graphics card cannot encode: {e}"))?;
    let server =
        Server::bind(socket).with_context(|| format!("cannot listen at {}", socket.display()))?;
    tracing::info!(card = %gpu.name, share = name.as_str(), socket = %socket.display(), ?encoding,
        "ready, waiting for the service");
    loop {
        let client = server.accept().context("the socket")?;
        tracing::info!("somebody watches");
        let watched = Watch {
            card: &card,
            encoders: &encoders,
            encoding,
            client: &client,
        }
        .run(name)?;
        tracing::info!(pictures = watched, "nobody watches any more");
    }
}

/// One connection of the service.
struct Watch<'a> {
    card: &'a CardDevice,
    encoders: &'a EncodeDevice,
    encoding: Encoding,
    client: &'a Client,
}

impl Watch<'_> {
    /// Gives how many pictures were encoded.
    fn run(&self, name: &ShareName) -> Result<u64> {
        let mut share = Reconnecting::new(name.clone(), AGAIN);
        let mut stream: Option<Stream> = None;
        let mut encoded = 0;
        // each reason is said once, not twice a second
        let mut said = None;
        while !self.client.gone() {
            match share.wait(Duration::from_millis(100)) {
                Event::Connected => {
                    // the pictures of the connection before are gone
                    stream = None;
                    let Some(reader) = share.reader_mut() else {
                        continue;
                    };
                    let spec = *reader.spec();
                    let opened = CardPictures::open(self.card, reader)
                        .map_err(unless_lost)
                        .and_then(|pictures| Stream::open(self, &spec, pictures));
                    match opened {
                        Ok(opened) => {
                            tracing::info!(?spec, "encoding");
                            stream = Some(opened);
                            said = None;
                            self.client.send(&Message::Status(State::Live, ""));
                        }
                        Err(Refusal::Fatal(why)) => return Err(why),
                        Err(Refusal::Now(why)) => {
                            self.say(&mut said, State::Refused, why);
                            share.connect_again();
                            continue;
                        }
                    }
                }
                Event::Fresh => {}
                Event::Quiet => continue,
                Event::Down(why) => {
                    stream = None;
                    self.say(&mut said, State::NoWriter, why.to_string());
                    continue;
                }
            }
            if let (Some(stream), Some(reader)) = (&mut stream, share.reader()) {
                encoded += u64::from(stream.encode(reader, self.client)?);
            }
        }
        Ok(encoded)
    }

    fn say(&self, said: &mut Option<String>, state: State, why: String) {
        if said.as_ref() != Some(&why) {
            tracing::warn!(?state, "{why}");
            self.client.send(&Message::Status(state, &why));
            *said = Some(why);
        }
    }
}

/// Why a share cannot be encoded.
pub(super) enum Refusal {
    /// This share or this moment: another attempt may succeed.
    Now(String),
    /// The card is not usable any more.
    Fatal(anyhow::Error),
}

pub(super) fn unless_lost(e: CardError) -> Refusal {
    match e {
        CardError::Vulkan {
            result: vk::Result::ERROR_DEVICE_LOST,
            ..
        } => Refusal::Fatal(anyhow!("the graphics card is lost: {e}")),
        e => Refusal::Now(e.to_string()),
    }
}

/// One writer's pictures and their encoder.
struct Stream {
    pictures: CardPictures,
    /// `None` only while this is dropped.
    encoder: Option<CardEncoder>,
    /// The writer's number of each picture encoded; the packets come in the same order.
    numbers: Sender<u64>,
    /// Sends the packets. It ends after the encoder has.
    sender: Option<JoinHandle<Result<(), EncodeError>>>,
    last: u64,
    key_wanted: bool,
    last_key: Instant,
    /// The most bits a second, and the last the service asked for.
    highest: u32,
    rate: Option<u32>,
}

impl Stream {
    fn open(watch: &Watch, spec: &ShareSpec, pictures: CardPictures) -> Result<Self, Refusal> {
        let size = |side| u16::try_from(side).map_err(|_| Refusal::Now("too large".into()));
        let (width, height) = (size(spec.width)?, size(spec.height)?);
        let settings = watch.encoding.settings(spec);
        let (encoder, packets) =
            CardEncoder::new(watch.encoders, settings).map_err(|e| match e {
                EncodeError::DeviceLost => {
                    Refusal::Fatal(anyhow!("the graphics card is lost: {e}"))
                }
                e => Refusal::Now(e.to_string()),
            })?;
        let head = PictureHead {
            key: false,
            codec: watch.encoding.codec,
            width,
            height,
            number: 0,
            grid_ns: 0,
            encoded_ns: 0,
        };
        let client = watch.client.clone();
        let (numbers, theirs) = channel();
        let sender = std::thread::Builder::new()
            .name("packets".into())
            .spawn(move || send(packets, &theirs, head, &client))
            .map_err(|e| Refusal::Fatal(e.into()))?;
        Ok(Self {
            pictures,
            encoder: Some(encoder),
            numbers,
            sender: Some(sender),
            last: 0,
            key_wanted: false,
            last_key: Instant::now(),
            highest: watch.encoding.rate,
            rate: None,
        })
    }

    /// Encodes the newest picture unless it was already; says whether it did.
    fn encode(&mut self, share: &card_share::ShareReader, client: &Client) -> Result<bool> {
        let newest = self.pictures.newest_finished(share, DRAWN_WITHIN);
        let newest = newest.map_err(|e| anyhow!("the graphics card failed: {e}"))?;
        let Some(picture) = newest.filter(|p| p.number > self.last) else {
            return Ok(false);
        };
        if self.last_key.elapsed() >= KEY_PAUSE && client.take_key_wish() {
            self.key_wanted = true;
        }
        let Some(encoder) = &mut self.encoder else {
            return Ok(false);
        };
        let rate = client.rate();
        if rate != self.rate {
            self.rate = rate;
            let bits = rate.unwrap_or(self.highest).min(self.highest);
            let set = encoder.set_rate(bits);
            set.map_err(|e| anyhow!("the graphics card failed: {e}"))?;
            tracing::info!(bits, "another bit rate");
        }
        // SAFETY: the pictures were opened on the encoder's device, each is handed over once and to
        // this encoder alone, and nothing else here acquires one.
        let taken =
            unsafe { encoder.encode_shared(&self.pictures, share, &picture, self.key_wanted) };
        self.last = picture.number;
        match taken {
            Ok(Some(_)) => {
                // when the thread has ended, the next picture's error says why
                let _ = self.numbers.send(picture.number);
                if self.key_wanted {
                    self.key_wanted = false;
                    self.last_key = Instant::now();
                }
                Ok(true)
            }
            // drawn over meanwhile, or the service is behind: this one is left out of the stream
            Ok(None) | Err(EncodeError::PacketsWait) => Ok(false),
            Err(EncodeError::NobodyTakes) => {
                let ended = self.sender.take().map(JoinHandle::join);
                match ended {
                    Some(Ok(Err(why))) => bail!("the graphics card failed: {why}"),
                    other => bail!("the thread that sends has ended: {other:?}"),
                }
            }
            Err(e) => bail!("the graphics card failed: {e}"),
        }
    }
}

impl Drop for Stream {
    /// Nothing of this stream may be sent once the next one has begun.
    fn drop(&mut self) {
        self.encoder = None;
        if let Some(Err(e)) = self.sender.take().map(JoinHandle::join) {
            tracing::error!("the thread that sends panicked: {e:?}");
        }
    }
}

/// Sends the encoder's packets until it ends.
fn send(
    mut packets: Packets,
    numbers: &Receiver<u64>,
    head: PictureHead,
    client: &Client,
) -> Result<(), EncodeError> {
    loop {
        let packet = match packets.next_packet(Duration::from_secs(1)) {
            Ok(Some(packet)) => packet,
            Ok(None) => continue,
            Err(EncodeError::Ended) => return Ok(()),
            Err(e) => return Err(e),
        };
        let encoded_ns = unix_ns();
        let Ok(number) = numbers.recv() else {
            return Ok(());
        };
        let head = PictureHead {
            key: packet.key,
            number,
            grid_ns: packet.grid_ns,
            encoded_ns,
            ..head
        };
        client.send(&Message::Picture(head, &packet.data));
    }
}
