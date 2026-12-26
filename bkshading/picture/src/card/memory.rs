//! Memory that the CPU and the card share, and the commands for the queue that copies.

use anyhow::{Context, Result};
use wstack_view::card::card_share::vulkan::ash::vk;
use wstack_view::card::Gpu;

pub(super) fn commands(gpu: &Gpu) -> Result<vk::CommandBuffer> {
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
pub(super) struct Buffer<'a> {
    gpu: &'a Gpu,
    pub(super) buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    at: *mut u8,
    len: usize,
}

impl<'a> Buffer<'a> {
    /// For the card to read, with `bytes` in it.
    pub(super) fn new(gpu: &'a Gpu, bytes: &[u8]) -> Result<Self> {
        let usage = vk::BufferUsageFlags::TRANSFER_SRC;
        let mut buffer = Self::with(gpu, bytes.len(), usage, vk::MemoryPropertyFlags::empty())?;
        buffer.write(bytes);
        Ok(buffer)
    }

    /// For the card to write and the CPU to read, `len` bytes. In memory that is not cached the CPU
    /// would read many times slower.
    pub(super) fn back(gpu: &'a Gpu, len: usize) -> Result<Self> {
        let usage = vk::BufferUsageFlags::TRANSFER_DST;
        Self::with(gpu, len, usage, vk::MemoryPropertyFlags::HOST_CACHED)
    }

    fn with(
        gpu: &'a Gpu,
        len: usize,
        usage: vk::BufferUsageFlags,
        more: vk::MemoryPropertyFlags,
    ) -> Result<Self> {
        let info = vk::BufferCreateInfo::default()
            .size(len as u64)
            .usage(usage);
        let want =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT | more;
        // SAFETY: plain creation on a live device; every handle comes from the call before. What an
        // error leaves behind goes with the program, which ends with it.
        unsafe {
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
            Ok(Self {
                gpu,
                buffer,
                memory,
                at,
                len,
            })
        }
    }

    /// Only while no work on the card reads it.
    pub(super) fn write(&mut self, bytes: &[u8]) {
        // SAFETY: mapped for `len` bytes until the drop, and the callers waited for the card.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.len) }.copy_from_slice(bytes);
    }

    /// Only while no work on the card writes it.
    pub(super) fn read(&self) -> &[u8] {
        // SAFETY: as in `write`.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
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
