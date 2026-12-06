use alloc::{boxed::Box, sync::Arc, vec::Vec};

use wgt::BufferUses;

use crate::device::{Device, DeviceError};
use crate::{hal_label, QueueKind};

/// The pool owns only raw buffers, never an Arc<Device>. A lease remains in
/// TempResource until its encoder is discarded or its GPU submission retires.
#[derive(Default)]
pub(crate) struct ScratchPool {
    idle: parking_lot::Mutex<[Vec<(u64, Box<dyn hal::DynBuffer>)>; 2]>,
}

impl ScratchPool {
    fn take(&self, kind: QueueKind, size: u64) -> Option<(u64, Box<dyn hal::DynBuffer>)> {
        let mut idle = self.idle.lock();
        let buffers = &mut idle[kind.index()];
        let index = buffers
            .iter()
            .enumerate()
            .filter(|(_, (capacity, _))| *capacity >= size)
            .min_by_key(|(_, (capacity, _))| *capacity)
            .map(|(index, _)| index)?;
        Some(buffers.swap_remove(index))
    }

    fn recycle(&self, kind: QueueKind, size: u64, raw: Box<dyn hal::DynBuffer>, device: &Device) {
        const MAX_IDLE_BUFFERS: usize = 8;
        const MAX_IDLE_BYTES: u64 = 256 * 1024 * 1024;
        let mut idle = self.idle.lock();
        let buffers = &mut idle[kind.index()];
        let total: u64 = buffers.iter().map(|(capacity, _)| *capacity).sum();
        if buffers.len() < MAX_IDLE_BUFFERS && size <= MAX_IDLE_BYTES.saturating_sub(total) {
            buffers.push((size, raw));
        } else {
            drop(idle);
            unsafe { device.raw().destroy_buffer(raw) };
        }
    }

    pub(crate) fn dispose(&mut self, device: &dyn hal::DynDevice) {
        for buffers in self.idle.get_mut() {
            for (_, raw) in buffers.drain(..) {
                unsafe { device.destroy_buffer(raw) };
            }
        }
    }
}

#[derive(Debug)]
pub struct ScratchBuffer {
    raw: Option<Box<dyn hal::DynBuffer>>,
    size: u64,
    kind: QueueKind,
    device: Arc<Device>,
}

impl ScratchBuffer {
    pub(crate) fn new(
        device: &Arc<Device>,
        size: wgt::BufferSize,
        kind: QueueKind,
    ) -> Result<Self, DeviceError> {
        let (size, raw) = if let Some(buffer) = device.scratch_pool.take(kind, size.get()) {
            log::debug!(target: "wgpu_core::rt_refit", "scratch reused: {} bytes", buffer.0);
            buffer
        } else {
            log::debug!(target: "wgpu_core::rt_refit", "scratch allocated: {} bytes", size.get());
            let raw = unsafe {
                device
                    .raw()
                    .create_buffer(&hal::BufferDescriptor {
                        label: hal_label(Some("(wgpu) scratch buffer"), device.instance_flags),
                        size: size.get(),
                        usage: BufferUses::ACCELERATION_STRUCTURE_SCRATCH,
                        memory_flags: hal::MemoryFlags::empty(),
                    })
                    .map_err(DeviceError::from_hal)?
            };
            (size.get(), raw)
        };
        Ok(Self {
            raw: Some(raw),
            size,
            kind,
            device: device.clone(),
        })
    }

    pub(crate) fn raw(&self) -> &dyn hal::DynBuffer {
        self.raw.as_deref().unwrap()
    }
}

impl Drop for ScratchBuffer {
    fn drop(&mut self) {
        self.device.scratch_pool.recycle(
            self.kind,
            self.size,
            self.raw.take().unwrap(),
            &self.device,
        );
    }
}
