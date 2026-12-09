use super::DeformableGpuState;

/// A storage buffer on the existing graphics queue. Cross-queue sharing is deferred.
pub fn create_storage_buffer(
    gpu: &DeformableGpuState<'_>,
    label: &str,
    size: u64,
) -> Result<wgpu::Buffer, &'static str> {
    let limits = gpu.capabilities();
    if size == 0
        || !size.is_multiple_of(4)
        || size > limits.max_buffer_size
        || size > limits.max_storage_buffer_binding_size
    {
        return Err("invalid storage buffer size");
    }
    Ok(gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    }))
}
