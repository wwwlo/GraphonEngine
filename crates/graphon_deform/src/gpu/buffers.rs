use super::DeformableGpuState;
use bytemuck::Pod;

pub fn padded_size(logical: u64, min_size: u64, limit: u64) -> Result<u64, &'static str> {
    let size = logical
        .max(min_size)
        .max(16)
        .checked_add(15)
        .ok_or("buffer size overflow")?
        & !15;
    if size > limit {
        return Err("buffer limit");
    }
    Ok(size)
}

fn allocate(
    gpu: &DeformableGpuState<'_>,
    label: &str,
    logical: u64,
    min_size: u64,
    usage: wgpu::BufferUsages,
    data: &[u8],
) -> Result<wgpu::Buffer, &'static str> {
    let limits = gpu.device().limits();
    let mut limit = limits.max_buffer_size;
    if usage.contains(wgpu::BufferUsages::STORAGE) {
        limit = limit.min(limits.max_storage_buffer_binding_size);
    }
    if usage.contains(wgpu::BufferUsages::UNIFORM) {
        limit = limit.min(limits.max_uniform_buffer_binding_size);
    }
    let size = padded_size(logical, min_size, limit)?;
    if data.len() as u64 > logical {
        return Err("data exceeds logical buffer size");
    }
    let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: !data.is_empty(),
    });
    if !data.is_empty() {
        {
            let mut mapped = buffer
                .slice(..)
                .get_mapped_range_mut()
                .map_err(|_| "buffer mapping failed")?;
            mapped.slice(..data.len()).copy_from_slice(data);
        }
        buffer.unmap();
    }
    Ok(buffer)
}

const STORAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE
    .union(wgpu::BufferUsages::COPY_DST)
    .union(wgpu::BufferUsages::COPY_SRC);

pub fn create_storage_buffer(
    gpu: &DeformableGpuState<'_>,
    label: &str,
    size: u64,
) -> Result<wgpu::Buffer, &'static str> {
    allocate(gpu, label, size, 16, STORAGE, &[])
}
pub fn upload_storage<T: Pod>(
    gpu: &DeformableGpuState<'_>,
    label: &str,
    data: &[T],
    vertex: bool,
) -> Result<wgpu::Buffer, &'static str> {
    let bytes = bytemuck::cast_slice(data);
    let usage = if vertex {
        STORAGE | wgpu::BufferUsages::VERTEX
    } else {
        STORAGE
    };
    allocate(
        gpu,
        label,
        bytes.len() as u64,
        std::mem::size_of::<T>() as u64,
        usage,
        bytes,
    )
}
pub fn upload_uniform<T: Pod>(
    gpu: &DeformableGpuState<'_>,
    label: &str,
    data: &T,
) -> Result<wgpu::Buffer, &'static str> {
    let bytes = bytemuck::bytes_of(data);
    allocate(
        gpu,
        label,
        bytes.len() as u64,
        16,
        wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        bytes,
    )
}
pub fn create_indirect_buffer(
    gpu: &DeformableGpuState<'_>,
    args: &super::storage::ContactDispatch,
) -> Result<wgpu::Buffer, &'static str> {
    let limit = gpu.capabilities().max_compute_workgroups_per_dimension;
    for dispatch in [args.vt, args.ee] {
        if [dispatch.x, dispatch.y, dispatch.z]
            .iter()
            .any(|v| *v > limit)
        {
            return Err("dispatch limit");
        }
    }
    allocate(
        gpu,
        "deform indirect",
        32,
        32,
        STORAGE | wgpu::BufferUsages::INDIRECT,
        bytemuck::bytes_of(args),
    )
}

/// Immutable storage after initial mapped upload; no COPY_DST usage.
pub fn upload_readonly_storage(
    gpu: &DeformableGpuState<'_>,
    label: &str,
    data: &[u8],
) -> Result<wgpu::Buffer, &'static str> {
    allocate(
        gpu,
        label,
        data.len() as u64,
        16,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        data,
    )
}
