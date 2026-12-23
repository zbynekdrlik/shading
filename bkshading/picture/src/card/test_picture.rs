//! Draws the moving test picture into a share, as vswitcher draws its own: for a measurement where
//! vswitcher does not run.

use std::convert::Infallible;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use card_share::vulkan::{ash::vk, CardWriter, Plane};
use card_share::{PixelFormat, ShareName, ShareSpec, MIN_SLOTS};

use super::Gpu;
use crate::pattern::{bars, panel, shift, GRAINS, PANEL, PANEL_AT, PERIOD};
use crate::unix_ns;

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

fn commands(gpu: &Gpu) -> Result<vk::CommandBuffer> {
    let pool = vk::CommandPoolCreateInfo::default()
        .queue_family_index(gpu.family)
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    // SAFETY: a live device. The pool stays until the program ends, as the device does.
    unsafe {
        let pool = gpu.device.create_command_pool(&pool, None)?;
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .command_buffer_count(1);
        Ok(gpu.device.allocate_command_buffers(&info)?[0])
    }
}

/// Memory both the CPU and the card see.
struct Buffer<'a> {
    gpu: &'a Gpu,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    at: *mut u8,
    len: usize,
}

impl<'a> Buffer<'a> {
    fn new(gpu: &'a Gpu, bytes: &[u8]) -> Result<Self> {
        let info = vk::BufferCreateInfo::default()
            .size(bytes.len() as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC);
        let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        // SAFETY: plain creation on a live device; every handle comes from the call before. What an
        // error leaves behind goes with the program, which ends with it.
        let mut buffer = unsafe {
            let buffer = gpu.device.create_buffer(&info, None)?;
            let needs = gpu.device.get_buffer_memory_requirements(buffer);
            let types = gpu
                .instance
                .get_physical_device_memory_properties(gpu.physical);
            let index = (0..types.memory_type_count)
                .find(|&i| {
                    needs.memory_type_bits & (1 << i) != 0
                        && types.memory_types[i as usize].property_flags.contains(want)
                })
                .context("no memory that the CPU sees")?;
            let info = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(index);
            let memory = gpu.device.allocate_memory(&info, None)?;
            gpu.device.bind_buffer_memory(buffer, memory, 0)?;
            let flags = vk::MemoryMapFlags::empty();
            let at = gpu
                .device
                .map_memory(memory, 0, vk::WHOLE_SIZE, flags)?
                .cast();
            Self {
                gpu,
                buffer,
                memory,
                at,
                len: bytes.len(),
            }
        };
        buffer.write(bytes);
        Ok(buffer)
    }

    /// Only while no work on the card reads it.
    fn write(&mut self, bytes: &[u8]) {
        // SAFETY: mapped for `len` bytes until the drop, and the callers waited for the card.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.len) }.copy_from_slice(bytes);
    }
}

impl Drop for Buffer<'_> {
    fn drop(&mut self) {
        // SAFETY: ours alone. After an error the card may still read it, so it waits first.
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
            self.gpu.device.destroy_buffer(self.buffer, None);
            self.gpu.device.free_memory(self.memory, None);
        }
    }
}
