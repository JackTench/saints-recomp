//! Each frame in flight's upload buffer: everything a frame's draws read
//! that the CPU writes, in one buffer laid out as it is filled. That covers
//! constants (bound as dynamic uniform buffers at their offsets), vertices
//! and indices (bound as vertex and index buffers) and texels (copied into images before the
//! frame draws).
//!
//! What it hands out is for writing only, and best written in order: its
//! memory is host-visible but not cached, so reading it (byte swaps in
//! place, read-modify-write) goes all the way to the GPU's memory and is
//! many times slower. Data that needs changing is changed before it is
//! copied in.
//!
//! It starts at [`INITIAL_SIZE`]. A frame that needs more skips what does
//! not fit, and the buffer is made big enough the next time that frame in
//! flight comes round.

use std::io;

use ash::vk;

use super::memory::{Buffer, MemoryTypes};

const INITIAL_SIZE: u64 = 8 << 20;

const USAGE: vk::BufferUsageFlags = vk::BufferUsageFlags::from_raw(
    vk::BufferUsageFlags::TRANSFER_SRC.as_raw()
        | vk::BufferUsageFlags::UNIFORM_BUFFER.as_raw()
        | vk::BufferUsageFlags::VERTEX_BUFFER.as_raw()
        | vk::BufferUsageFlags::INDEX_BUFFER.as_raw(),
);

pub struct Upload {
    pub buffer: Buffer,
    /// Where the next allocation starts.
    used: u64,
    /// What the frame asked for in all, fitting or not.
    wanted: u64,
}

impl Upload {
    pub fn new(device: &ash::Device, types: &MemoryTypes) -> io::Result<Upload> {
        Ok(Upload {
            buffer: Buffer::new(device, types, INITIAL_SIZE, USAGE)?,
            used: 0,
            wanted: 0,
        })
    }

    /// Starts a frame: grows the buffer if the last frame wanted more, and
    /// empties it.
    ///
    /// # Safety
    /// The GPU must be done with the frame that last used it.
    pub unsafe fn begin(&mut self, device: &ash::Device, types: &MemoryTypes) -> io::Result<()> {
        if self.wanted > self.buffer.size {
            let size = self.wanted.next_power_of_two();
            let buffer = Buffer::new(device, types, size, USAGE)?;
            // SAFETY: as the caller promises.
            unsafe { self.buffer.destroy(device) };
            self.buffer = buffer;
        }
        self.used = 0;
        self.wanted = 0;
        Ok(())
    }

    /// `len` bytes at a multiple of `align`: their offset, and the bytes to
    /// write. Fails when they do not fit this frame.
    pub fn take(&mut self, len: usize, align: u64) -> Result<(u64, &mut [u8]), String> {
        let offset = self.used.next_multiple_of(align);
        let end = offset + len as u64;
        // Counted like `used`, but past what fails to fit as well.
        self.wanted = self.wanted.next_multiple_of(align) + len as u64;
        if end > self.buffer.size {
            return Err("the frame's upload buffer is full (it grows for the next)".to_owned());
        }
        self.used = end;
        // SAFETY: the range is in the buffer, the GPU is done with it (see
        // `begin`), and nothing before `used` is handed out twice.
        Ok((offset, unsafe { self.buffer.slice(offset, len) }))
    }

    /// # Safety
    /// The GPU must be done with the buffer.
    pub unsafe fn destroy(&self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe { self.buffer.destroy(device) };
    }
}
