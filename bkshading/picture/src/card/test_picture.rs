//! Draws the moving test picture into a share, as vswitcher draws its own: for a measurement where
//! vswitcher does not run.

use std::convert::Infallible;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use wstack_view::card::card_share::vulkan::{ash::vk, CardWriter, Plane};
use wstack_view::card::card_share::{PixelFormat, ShareName, ShareSpec, MIN_SLOTS};
use wstack_view::card::Gpu;
use wstack_view::unix_ns;

use super::memory::{commands, Buffer};
use crate::pattern::{bars, panel, shift, GRAINS, PANEL, PANEL_AT, PERIOD};

/// Far more than one drawing takes: past it the card hangs.
const HUNG: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
pub struct TestPicture {
    pub width: u32,
    pub height: u32,
    /// Pictures a second.
    pub pictures: u32,
    /// The group that may read the share beside this program's own user.
    pub group: Option<u32>,
}

/// Draws into the share `name` for good, one picture at each step of the grid of Unix time. `ready`
/// is called when the first can be read.
pub fn draw(
    gpu: &Gpu,
    name: &ShareName,
    what: TestPicture,
    ready: impl FnOnce(),
) -> Result<Infallible> {
    let (width, height) = (what.width as usize, what.height as usize);
    if width < PANEL_AT.0 + PANEL.0 || height < PANEL_AT.1 + PANEL.1 {
        bail!("a test picture of {width}x{height} has no room for its number");
    }
    if what.pictures == 0 {
        bail!("no pictures a second");
    }
    let card = gpu.card()?;
    let spec = ShareSpec {
        width: what.width,
        height: what.height,
        format: PixelFormat::Rgba,
        slots: MIN_SLOTS,
    };
    let mut writer = CardWriter::bind(&card, name, &spec, what.group)
        .with_context(|| format!("cannot offer the share {}", name.as_str()))?;
    let grains = (0..GRAINS)
        .map(|grain| Buffer::new(gpu, &bars(width, height, grain)))
        .collect::<Result<Vec<_>>>()?;
    let mut turns = Vec::new();
    for _ in 0..spec.slots {
        turns.push(Turn {
            commands: commands(gpu)?,
            panel: Buffer::new(gpu, &panel(0))?,
            drawn: 0,
        });
    }
    // SAFETY: the queue was made with the device, and only this thread uses it.
    let queue = unsafe { gpu.device.get_device_queue(gpu.family, 0) };
    let step = 1_000_000_000 / i64::from(what.pictures);
    let mut slot = unix_ns() / step;
    let mut ready = Some(ready);
    let mut number = 0;
    loop {
        number += 1;
        // the next step of the grid that is still ahead: a late picture leaves some out
        slot = (slot + 1).max(unix_ns() / step);
        let due = slot * step;
        let wait = u64::try_from(due - unix_ns()).unwrap_or(0);
        std::thread::sleep(Duration::from_nanos(wait));

        let drawing = writer.begin();
        let turn = &mut turns[drawing.slot()];
        if !writer.wait_finished(turn.drawn, HUNG)? {
            bail!("the graphics card did not finish a picture in {HUNG:?}");
        }
        turn.drawn = drawing.signal();
        turn.panel.write(&panel(number));
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: the card has finished this turn's last work, seen above; everything recorded is of
        // this device, and the buffers wait for the card before they go.
        unsafe {
            gpu.device.begin_command_buffer(turn.commands, &begin)?;
            writer.record_begin(turn.commands, &drawing);
            record(
                gpu,
                turn,
                &grains[(number % GRAINS) as usize],
                &drawing.planes()[0],
                shift(number),
                width,
            );
            writer.record_end(turn.commands, &drawing, gpu.family);
            gpu.device.end_command_buffer(turn.commands)?;
        }
        let (all, signals) = ([turn.commands], [writer.timeline()]);
        let values = [drawing.signal()];
        let mut values =
            vk::TimelineSemaphoreSubmitInfo::default().signal_semaphore_values(&values);
        let submit = vk::SubmitInfo::default()
            .command_buffers(&all)
            .signal_semaphores(&signals)
            .push_next(&mut values);
        // SAFETY: as above.
        unsafe { gpu.device.queue_submit(queue, &[submit], vk::Fence::null()) }
            .context("vkQueueSubmit")?;
        writer.commit(drawing, due)?;
        if let Some(ready) = ready.take() {
            ready();
        }
    }
}

/// What one slot's drawing needs; used again once the card has finished it.
struct Turn<'a> {
    commands: vk::CommandBuffer,
    panel: Buffer<'a>,
    /// The timeline's value when the last drawing with it was done.
    drawn: u64,
}

/// The bars from `shift` on, then the panel over them.
///
/// # Safety
/// The turn's commands are being recorded, and `to` is in `GENERAL`.
unsafe fn record(gpu: &Gpu, turn: &Turn, bars: &Buffer, to: &Plane, shift: usize, row: usize) {
    let layers = vk::ImageSubresourceLayers::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .layer_count(1);
    let all = vk::BufferImageCopy::default()
        .buffer_offset(shift as u64 * 4)
        .buffer_row_length((row + PERIOD) as u32)
        .image_subresource(layers)
        .image_extent(to.extent.into());
    let over = vk::BufferImageCopy::default()
        .image_subresource(layers)
        .image_offset(vk::Offset3D {
            x: PANEL_AT.0 as i32,
            y: PANEL_AT.1 as i32,
            z: 0,
        })
        .image_extent(vk::Extent3D {
            width: PANEL.0 as u32,
            height: PANEL.1 as u32,
            depth: 1,
        });
    let first = [vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)];
    let copies = vk::PipelineStageFlags::TRANSFER;
    let general = vk::ImageLayout::GENERAL;
    // SAFETY: the caller's contract; both buffers hold what is copied out of them.
    unsafe {
        let d = &gpu.device;
        d.cmd_copy_buffer_to_image(turn.commands, bars.buffer, to.image, general, &[all]);
        let none = vk::DependencyFlags::empty();
        d.cmd_pipeline_barrier(turn.commands, copies, copies, none, &first, &[], &[]);
        let panel = turn.panel.buffer;
        d.cmd_copy_buffer_to_image(turn.commands, panel, to.image, general, &[over]);
    }
}
