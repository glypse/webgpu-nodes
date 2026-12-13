//! The frame and frame-value blocks of one program's draws in a frame. Each draw
//! binds its own copy with a dynamic offset: a write to a buffer lands before the
//! frame's commands, so draws in one frame can't share a block that changes.

use crate::error::Error;

/// The slots of one frame of a program, written to one buffer before it's submitted.
pub struct SlotBuffer {
    block: usize,
    stride: usize,
    bytes: Vec<u8>,
    last: Option<usize>,
    buffer: Option<wgpu::Buffer>,
    capacity: u64,
    alignment: u64,
}

impl SlotBuffer {
    pub fn new(block: u32, alignment: u32) -> Self {
        let block = block as usize;
        let alignment = alignment.max(1) as usize;
        let stride = block.div_ceil(alignment).max(1) * alignment;
        Self {
            block,
            stride,
            bytes: Vec::new(),
            last: None,
            buffer: None,
            capacity: 0,
            alignment: alignment as u64,
        }
    }

    pub fn begin(&mut self) {
        self.bytes.clear();
        self.last = None;
    }

    /// The offset of a slot holding `data`, zero-padded to the block's size. Repeats
    /// the previous slot when it holds the same bytes.
    pub fn add(&mut self, data: &[u8]) -> u32 {
        let offset = self.bytes.len();
        self.bytes
            .extend_from_slice(&data[..data.len().min(self.block)]);
        self.bytes.resize(offset + self.stride, 0);
        if let Some(last) = self.last
            && self.bytes[last..last + self.stride] == self.bytes[offset..offset + self.stride]
        {
            self.bytes.truncate(offset);
            return last as u32;
        }
        self.last = Some(offset);
        offset as u32
    }

    /// Writes this frame's slots, growing the buffer when they don't fit. Returns
    /// whether the buffer was made again, which invalidates bind groups on it.
    pub fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<bool, Error> {
        let needed = self.bytes.len() as u64;
        let mut made = false;
        if self.buffer.is_none() || needed > self.capacity {
            let capacity = needed.max(self.capacity * 2).max(self.alignment);
            if capacity > device.limits().max_buffer_size {
                return Err(Error::Frame(
                    "a frame draws more passes than the device has room for".into(),
                ));
            }
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("player slots"),
                size: capacity,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.capacity = capacity;
            made = true;
        }
        if needed > 0
            && let Some(buffer) = &self.buffer
        {
            queue.write_buffer(buffer, 0, &self.bytes);
        }
        Ok(made)
    }

    /// The buffer the slots are in; `flush` makes it.
    pub fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }
}
