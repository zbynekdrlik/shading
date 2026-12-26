//! The small pictures of all cameras, raw (shading#109): from the share `vswitcher/previews` into
//! memory and over a socket of their own. The service asks for each picture; between two questions
//! nothing is copied, and while no service is connected not even the share is taken.

use std::convert::Infallible;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use wstack_view::card::card_share::vulkan::{ash::vk, CardError, CardPictures};
use wstack_view::card::card_share::{
    Event, Picture, PixelFormat, Reconnecting, ShareName, ShareReader, ShareSpec,
};
use wstack_view::card::Gpu;
use wstack_view::message::State;
use wstack_view::unix_ns;

use super::memory::{commands, Buffer};
use crate::raw::{Answer, RawHead, HEAD, MAX_MESSAGE};
use crate::server::{Client, Server};

/// From a share that went, or cannot be taken, to the next attempt.
const AGAIN: Duration = Duration::from_millis(500);
/// How long the card may still draw a picture that was offered; after it the one before is taken.
const DRAWN_WITHIN: Duration = Duration::from_millis(15);

/// How soon a question is seen when no picture wakes this up. Small beside a preview's third of a
/// second.
const LOOK: Duration = Duration::from_millis(20);
/// Far more than one copy takes: past it the card hangs.
const HUNG: Duration = Duration::from_secs(5);
/// The writer draws only while somebody takes its pictures, so the newest one can be from the last
/// time. One that old is not given: colours are measured in it, some time after a change.
const OLD_NS: i64 = 400_000_000;

/// Gives the share `name` on `socket` for good. `gpu` is this function's alone. An error is the
/// card's, or the socket's. A share that is not there is no error.
pub fn give_previews(gpu: &Gpu, name: &ShareName, socket: &Path) -> Result<Infallible> {
    let server =
        Server::bind(socket).with_context(|| format!("cannot listen at {}", socket.display()))?;
    // one for all connections: they are never given back
    let commands = commands(gpu)?;
    tracing::info!(share = name.as_str(), socket = %socket.display(), "previews: ready");
    loop {
        let client = server.accept().context("the socket of the previews")?;
        tracing::info!("previews: somebody takes them");
        let given = give(gpu, commands, name, &client)?;
        tracing::info!(pictures = given, "previews: nobody takes them any more");
    }
}

/// One connection of the service. Gives how many pictures it got.
fn give(gpu: &Gpu, commands: vk::CommandBuffer, name: &ShareName, client: &Client) -> Result<u64> {
    let card = gpu.card()?;
    let mut share = Reconnecting::new(name.clone(), AGAIN);
    let mut copier: Option<Copier> = None;
    let mut given = 0;
    let mut asked = false;
    // each reason is said once, not twice a second
    let mut said = None;
    let mut say = |state: State, why: Option<String>| {
        if said != Some((state, why.clone())) {
            match &why {
                Some(why) => tracing::warn!(?state, "previews: {why}"),
                None => tracing::info!(?state, "previews"),
            }
            client.send(&Answer::Status(state, why.as_deref().unwrap_or_default()));
            said = Some((state, why));
        }
    };
    while !client.gone() {
        match share.wait(LOOK) {
            Event::Connected => {
                // the pictures of the connection before are gone
                copier = None;
                let Some(reader) = share.reader_mut() else {
                    continue;
                };
                let spec = *reader.spec();
                let opened = CardPictures::open(&card, reader)
                    .map_err(unless_lost)
                    .and_then(|pictures| Copier::new(gpu, commands, &spec, pictures));
                match opened {
                    Ok(opened) => {
                        copier = Some(opened);
                        say(State::Live, None);
                    }
                    Err(Refusal::Fatal(why)) => return Err(why),
                    Err(Refusal::Now(why)) => {
                        say(State::Refused, Some(why));
                        share.connect_again();
                    }
                }
            }
            Event::Fresh | Event::Quiet => {}
            Event::Down(why) => {
                copier = None;
                say(State::NoWriter, Some(why.to_string()));
            }
        }
        asked |= client.take_wish();
        if let (true, Some(copier), Some(reader)) = (asked, &mut copier, share.reader()) {
            if copier.give(reader, client)? {
                asked = false;
                given += 1;
            }
        }
    }
    Ok(given)
}

/// Why a share is not taken.
enum Refusal {
    /// This share or this moment: another attempt may succeed.
    Now(String),
    /// The card is not usable any more.
    Fatal(anyhow::Error),
}

fn unless_lost(e: CardError) -> Refusal {
    match e {
        CardError::Vulkan {
            result: vk::Result::ERROR_DEVICE_LOST,
            ..
        } => Refusal::Fatal(anyhow!("the graphics card is lost: {e}")),
        e => Refusal::Now(e.to_string()),
    }
}

/// One writer's pictures, and the way of one into memory.
struct Copier<'a> {
    gpu: &'a Gpu,
    pictures: CardPictures,
    head: RawHead,
    extent: vk::Extent3D,
    commands: vk::CommandBuffer,
    done: vk::Fence,
    memory: Buffer<'a>,
}

impl<'a> Copier<'a> {
    fn new(
        gpu: &'a Gpu,
        commands: vk::CommandBuffer,
        spec: &ShareSpec,
        pictures: CardPictures,
    ) -> Result<Self, Refusal> {
        if spec.format != PixelFormat::Rgba {
            return Err(Refusal::Now(format!("{:?} instead of RGBA", spec.format)));
        }
        let size = |side| u16::try_from(side).map_err(|_| Refusal::Now("too large".into()));
        let head = RawHead {
            width: size(spec.width)?,
            height: size(spec.height)?,
            number: 0,
            grid_ns: 0,
        };
        if head.pixels() + HEAD > MAX_MESSAGE {
            return Err(Refusal::Now("too large".into()));
        }
        let made = || -> Result<_> {
            let memory = Buffer::back(gpu, head.pixels())?;
            // SAFETY: a live device; destroyed with this.
            let done = unsafe {
                gpu.device
                    .create_fence(&vk::FenceCreateInfo::default(), None)?
            };
            Ok((memory, done))
        };
        let (memory, done) = made().map_err(Refusal::Fatal)?;
        Ok(Self {
            gpu,
            pictures,
            head,
            extent: vk::Extent3D {
                width: spec.width,
                height: spec.height,
                depth: 1,
            },
            commands,
            done,
            memory,
        })
    }

    /// Gives the newest picture if there is a new one; says whether it did.
    fn give(&mut self, share: &ShareReader, client: &Client) -> Result<bool> {
        let newest = self.pictures.newest_finished(share, DRAWN_WITHIN);
        let newest = newest.map_err(|e| anyhow!("the graphics card failed: {e}"))?;
        let new = |p: &Picture| p.number > self.head.number && unix_ns() - p.grid_ns < OLD_NS;
        let Some(picture) = newest.filter(new) else {
            return Ok(false);
        };
        self.copy(&picture)?;
        if !share.still_valid(&picture) {
            // the writer came round meanwhile: the next one
            return Ok(false);
        }
        self.head.number = picture.number;
        self.head.grid_ns = picture.grid_ns;
        client.send(&Answer::Picture(self.head, self.memory.read()));
        Ok(true)
    }

    fn copy(&mut self, picture: &Picture) -> Result<()> {
        let d = &self.gpu.device;
        let planes = self.pictures.planes(picture);
        let plane = planes.first().context("a picture without its image")?;
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let all = vk::BufferImageCopy::default()
            .image_subresource(layers)
            .image_extent(self.extent);
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        let copies = vk::PipelineStageFlags::TRANSFER;
        let to_cpu = [vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)];
        // SAFETY: the card has finished this one's last work, waited for below; the picture is of
        // this device and is acquired once; the queue is this thread's alone, for `gpu` is.
        unsafe {
            d.begin_command_buffer(self.commands, &begin)?;
            let read = vk::AccessFlags::TRANSFER_READ;
            let family = self.gpu.family;
            self.pictures
                .record_acquire(self.commands, picture, family, copies, read);
            let general = vk::ImageLayout::GENERAL;
            d.cmd_copy_image_to_buffer(
                self.commands,
                plane.image,
                general,
                self.memory.buffer,
                &[all],
            );
            let host = vk::PipelineStageFlags::HOST;
            let none = vk::DependencyFlags::empty();
            d.cmd_pipeline_barrier(self.commands, copies, host, none, &to_cpu, &[], &[]);
            d.end_command_buffer(self.commands)?;
            let queue = d.get_device_queue(family, 0);
            let commands = [self.commands];
            let submit = [vk::SubmitInfo::default().command_buffers(&commands)];
            d.reset_fences(&[self.done])?;
            d.queue_submit(queue, &submit, self.done)
                .context("vkQueueSubmit")?;
            d.wait_for_fences(&[self.done], true, HUNG.as_nanos() as u64)
                .context("the graphics card did not finish a copy")?;
        }
        Ok(())
    }
}

impl Drop for Copier<'_> {
    fn drop(&mut self) {
        // SAFETY: ours alone. After an error the card may still use it, so it waits first.
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
            self.gpu.device.destroy_fence(self.done, None);
        }
    }
}
