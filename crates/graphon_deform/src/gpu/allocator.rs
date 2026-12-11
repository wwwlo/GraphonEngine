//! Whole-buffer pool for the graphics queue. Retire only after the last submission.
use super::buffers::padded_size;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryStats {
    pub live_bytes: u64,
    pub free_bytes: u64,
    pub pending_bytes: u64,
    pub peak_bytes: u64,
    pub allocations: u64,
    pub reuses: u64,
}
impl MemoryStats {
    pub fn reserved_bytes(self) -> u64 {
        self.live_bytes + self.free_bytes + self.pending_bytes
    }
}

pub struct PooledBuffer {
    buffer: wgpu::Buffer,
    logical_size: u64,
    /// Late-grown scene/contact buffers bypass the original pool budget.
    pool_tracked: bool,
}
impl PooledBuffer {
    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }
    pub fn logical_size(&self) -> u64 {
        self.logical_size
    }
    pub fn capacity(&self) -> u64 {
        self.buffer.size()
    }

    /// Recreate an isolated stream when scene collider counts grow at Play.
    /// No old content is copied: the complete collision scene is uploaded again.
    pub fn allocate_scene_stream(
        device: &wgpu::Device,
        label: &str,
        logical_size: u64,
        usage: wgpu::BufferUsages,
    ) -> Result<Self, &'static str> {
        let limits = device.limits();
        let limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size as u64);
        let size = padded_size(logical_size, 16, limit)?;
        Ok(Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            }),
            logical_size,
            pool_tracked: false,
        })
    }
}
struct Pending {
    buffer: PooledBuffer,
    done: Arc<AtomicBool>,
}

/// Borrowed device/queue prevent accidentally recycling across devices.
/// The caller must not retain bind groups or encode future uses after retiring a buffer.
pub struct BufferPool<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    free: Vec<PooledBuffer>,
    pending: Vec<Pending>,
    stats: MemoryStats,
    budget: u64,
}
impl<'a> BufferPool<'a> {
    pub fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue, budget: u64) -> Self {
        Self {
            device,
            queue,
            free: Vec::new(),
            pending: Vec::new(),
            stats: MemoryStats::default(),
            budget,
        }
    }
    pub fn stats(&self) -> MemoryStats {
        self.stats
    }
    pub fn queue(&self) -> &'a wgpu::Queue {
        self.queue
    }
    pub fn limits(&self) -> wgpu::Limits {
        self.device.limits()
    }
    pub fn collect(&mut self) {
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].done.load(Ordering::Acquire) {
                let b = self.pending.swap_remove(i).buffer;
                self.stats.pending_bytes -= b.capacity();
                self.stats.free_bytes += b.capacity();
                self.free.push(b);
            } else {
                i += 1;
            }
        }
    }
    pub fn trim(&mut self) {
        self.collect();
        self.free.clear();
        self.stats.free_bytes = 0;
    }
    pub fn acquire(
        &mut self,
        label: &str,
        logical: u64,
        usage: wgpu::BufferUsages,
    ) -> Result<PooledBuffer, &'static str> {
        if !usage.contains(wgpu::BufferUsages::COPY_DST) {
            return Err("pool requires COPY_DST");
        }
        let limits = self.device.limits();
        let mut limit = limits.max_buffer_size;
        if usage.contains(wgpu::BufferUsages::STORAGE) {
            limit = limit.min(limits.max_storage_buffer_binding_size);
        }
        if usage.contains(wgpu::BufferUsages::UNIFORM) {
            limit = limit.min(limits.max_uniform_buffer_binding_size);
        }
        let size = padded_size(logical, 16, limit)?;
        self.collect();
        if let Some((i, _)) = self
            .free
            .iter()
            .enumerate()
            .filter(|(_, b)| b.buffer.usage() == usage && b.capacity() >= size)
            .min_by_key(|(_, b)| b.capacity())
        {
            let mut b = self.free.swap_remove(i);
            self.stats.free_bytes -= b.capacity();
            self.stats.live_bytes += b.capacity();
            self.stats.reuses += 1;
            b.logical_size = logical;
            return Ok(b);
        }
        if self
            .stats
            .reserved_bytes()
            .checked_add(size)
            .is_none_or(|v| v > self.budget)
        {
            self.trim();
        }
        if self
            .stats
            .reserved_bytes()
            .checked_add(size)
            .is_none_or(|v| v > self.budget)
        {
            return Err("GPU pool budget exceeded");
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        });
        self.stats.live_bytes += size;
        self.stats.allocations += 1;
        self.stats.peak_bytes = self.stats.peak_bytes.max(self.stats.reserved_bytes());
        Ok(PooledBuffer {
            buffer,
            logical_size: logical,
            pool_tracked: true,
        })
    }
    /// Call after all commands referencing these buffers have been submitted, never before.
    /// Completion callbacks are driven by normal device polling / queue submission.
    pub fn retire(&mut self, buffers: impl IntoIterator<Item = PooledBuffer>) {
        let done = Arc::new(AtomicBool::new(false));
        for buffer in buffers {
            if !buffer.pool_tracked {
                // Created by allocate_scene_stream after the original pool
                // allocation. Dropping its handle is safe after submission.
                continue;
            }
            self.stats.live_bytes -= buffer.capacity();
            self.stats.pending_bytes += buffer.capacity();
            self.pending.push(Pending {
                buffer,
                done: Arc::clone(&done),
            });
        }
        self.queue
            .on_submitted_work_done(move || done.store(true, Ordering::Release));
    }
}
