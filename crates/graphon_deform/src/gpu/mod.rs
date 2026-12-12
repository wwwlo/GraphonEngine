pub mod allocator;
pub mod buffers;
pub mod cage;
pub mod capabilities;
pub mod compute;
pub mod pipelines;
pub mod primitive_collision;
pub mod weights;

use capabilities::DeformableGpuCapabilities;

/// Borrows the existing renderer device and queue; never requests another adapter.
pub struct DeformableGpuState<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    capabilities: DeformableGpuCapabilities,
    weights: weights::WeightCache,
    pub pool: allocator::BufferPool<'a>,
}

impl<'a> DeformableGpuState<'a> {
    pub fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue) -> Self {
        Self {
            device,
            queue,
            capabilities: DeformableGpuCapabilities::from_device(device),
            weights: Default::default(),
            pool: allocator::BufferPool::new(device, queue, u64::MAX),
        }
    }
    pub fn from_gfx(gfx: &'a graphon_gfx::Gfx) -> Self {
        Self::new(&gfx.device, &gfx.queue)
    }
    pub fn device(&self) -> &wgpu::Device {
        self.device
    }
    pub fn queue(&self) -> &wgpu::Queue {
        self.queue
    }
    pub fn capabilities(&self) -> &DeformableGpuCapabilities {
        &self.capabilities
    }
}
pub mod simulation_buffers;
pub mod storage;

pub mod multigrid_rebuild;

pub mod dynamic_topology;

pub mod multigrid_publish;

pub mod resident_cloth;

pub mod resident_render_cage;

mod resident_animation;
