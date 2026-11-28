//! Opt-in dedicated async compute queue and its command encoding API.

use alloc::{string::String, vec::Vec};
use core::{error, fmt};

use crate::api::DeferredCommandBufferActions;
use crate::*;

/// Errors that can occur when submitting work to the async compute queue.
///
/// Additive API: the regular [`Queue::submit`] keeps reporting errors through
/// the device error scope.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum ComputeSubmitError {
    /// The resource is used from both the graphics and the compute queue, but
    /// it was not created with [`Device::create_buffer_shared`] or
    /// [`Device::create_texture_shared`]. Vulkan would require an exclusive
    /// queue-ownership transfer, which this version does not emit.
    CrossQueueSharedRequired(String),
    /// A command buffer was recorded for the other queue and cannot be
    /// submitted here.
    WrongQueueKind,
    /// Async compute is not available on this device (for example because it
    /// was not opened with [`Adapter::request_device_async_compute`]).
    NotAvailable,
    /// Any other validation or device error.
    Other(String),
}

impl ComputeSubmitError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self::Other(message.into())
    }
}

impl fmt::Display for ComputeSubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CrossQueueSharedRequired(resource) => write!(
                f,
                "resource {resource} is used across queues but was not created with \
                 `create_buffer_shared`/`create_texture_shared`"
            ),
            Self::WrongQueueKind => {
                write!(f, "command buffer was recorded for the other queue")
            }
            Self::NotAvailable => write!(f, "the device has no async compute queue"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl error::Error for ComputeSubmitError {}

/// Handle to the opt-in dedicated compute queue of a [`Device`].
///
/// Obtained from [`Device::compute_queue`]. The queue is part of the same
/// device, so resources, submission indices and [`Device::poll`] are shared
/// with the graphics [`Queue`], while execution is independent and can overlap
/// with graphics work.
///
/// Corresponds to no WebGPU concept; it is unique to the native wgpu API.
#[derive(Debug, Clone)]
pub struct ComputeQueue {
    device: Device,
}

#[cfg(send_sync)]
static_assertions::assert_impl_all!(ComputeQueue: Send, Sync);

impl ComputeQueue {
    pub(crate) fn new(device: Device) -> Self {
        Self { device }
    }

    /// Create a command encoder for compute work.
    ///
    /// The resulting [`ComputeCommandEncoder`] can only record compute passes,
    /// copies, buffer clears, timestamps and resource transitions; render
    /// passes, texture clears, surface use and acceleration-structure work are
    /// rejected.
    pub fn create_command_encoder(
        &self,
        desc: &CommandEncoderDescriptor<'_>,
    ) -> ComputeCommandEncoder {
        let inner = self.device.inner.create_compute_command_encoder(desc);
        ComputeCommandEncoder {
            inner: CommandEncoder {
                inner,
                actions: Default::default(),
            },
        }
    }

    /// Wait until all previously submitted compute work has finished.
    pub fn wait_for_idle(&self) -> Result<(), ComputeSubmitError> {
        self.device.inner.compute_wait_for_idle()
    }
}

/// A recorded compute-only command buffer.
///
/// Produced by [`ComputeCommandEncoder::finish`], consumed by
/// [`ComputeQueue::submit`].
#[derive(Debug)]
pub struct ComputeCommandBuffer {
    pub(crate) inner: CommandBuffer,
}

impl core::ops::Deref for ComputeCommandBuffer {
    type Target = CommandBuffer;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// Describes a compute submission.
///
/// Passed to [`ComputeQueue::submit`].
#[derive(Debug)]
pub struct ComputeSubmit<'a> {
    /// The compute command buffers to execute, in order.
    pub command_buffers: &'a [&'a ComputeCommandBuffer],
    /// Submission indices from either queue that must finish before this
    /// submission starts on the GPU.
    pub wait_for: &'a [SubmissionIndex],
}

/// Encodes compute-only GPU commands for a [`ComputeQueue`].
///
/// This is a restricted view of [`CommandEncoder`]: only commands that are
/// legal on a Vulkan compute-only queue family are exposed.
#[derive(Debug)]
pub struct ComputeCommandEncoder {
    inner: CommandEncoder,
}

impl ComputeCommandEncoder {
    /// Begin a compute pass.
    pub fn begin_compute_pass<'encoder>(
        &'encoder mut self,
        desc: &ComputePassDescriptor<'_>,
    ) -> ComputePass<'encoder> {
        self.inner.begin_compute_pass(desc)
    }

    /// Copy data from one buffer to another.
    pub fn copy_buffer_to_buffer(
        &mut self,
        source: &Buffer,
        source_offset: BufferAddress,
        destination: &Buffer,
        destination_offset: BufferAddress,
        size: BufferAddress,
    ) {
        self.inner.copy_buffer_to_buffer(
            source,
            source_offset,
            destination,
            destination_offset,
            size,
        );
    }

    /// Copy data from a buffer to a texture.
    pub fn copy_buffer_to_texture(
        &mut self,
        source: TexelCopyBufferInfo<'_>,
        destination: TexelCopyTextureInfo<'_>,
        copy_size: Extent3d,
    ) {
        self.inner
            .copy_buffer_to_texture(source, destination, copy_size);
    }

    /// Copy data from a texture to a buffer.
    pub fn copy_texture_to_buffer(
        &mut self,
        source: TexelCopyTextureInfo<'_>,
        destination: TexelCopyBufferInfo<'_>,
        copy_size: Extent3d,
    ) {
        self.inner
            .copy_texture_to_buffer(source, destination, copy_size);
    }

    /// Copy data from one texture to another.
    pub fn copy_texture_to_texture(
        &mut self,
        source: TexelCopyTextureInfo<'_>,
        destination: TexelCopyTextureInfo<'_>,
        copy_size: Extent3d,
    ) {
        self.inner
            .copy_texture_to_texture(source, destination, copy_size);
    }

    /// Clear a buffer to zero.
    pub fn clear_buffer(
        &mut self,
        buffer: &Buffer,
        offset: BufferAddress,
        size: Option<BufferAddress>,
    ) {
        self.inner.clear_buffer(buffer, offset, size);
    }

    /// Write a timestamp into `query_set`.
    pub fn write_timestamp(&mut self, query_set: &QuerySet, query_index: u32) {
        self.inner.write_timestamp(query_set, query_index);
    }

    /// Transition resources between usage states without executing any other
    /// command.
    pub fn transition_resources<'a>(
        &mut self,
        buffer_transitions: impl Iterator<Item = wgt::BufferTransition<&'a Buffer>>,
        texture_transitions: impl Iterator<Item = wgt::TextureTransition<&'a Texture>>,
    ) {
        self.inner
            .transition_resources(buffer_transitions, texture_transitions);
    }

    /// Finish recording and return a command buffer.
    pub fn finish(self) -> ComputeCommandBuffer {
        ComputeCommandBuffer {
            inner: self.inner.finish(),
        }
    }
}

impl ComputeQueue {
    /// Submit compute command buffers, waiting for `wait_for` on the GPU first.
    ///
    /// The returned index can be passed to [`Device::poll`] and to the
    /// `wait_for` list of a later submission on either queue.
    pub fn submit(&self, submit: ComputeSubmit<'_>) -> Result<SubmissionIndex, ComputeSubmitError> {
        // Mirror `Queue::submit`: deferred actions recorded while encoding
        // (buffer mappings, on-submitted-work-done callbacks) travel with the
        // command buffer and are executed after the submission.
        let mut actions = DeferredCommandBufferActions::default();
        let inner_buffers = submit
            .command_buffers
            .iter()
            .map(|cb| {
                actions.append(&mut cb.inner.actions.lock());
                &cb.inner.buffer
            })
            .collect::<Vec<_>>();
        let wait_indices = submit
            .wait_for
            .iter()
            .map(|index| index.index)
            .collect::<Vec<_>>();

        let result = self
            .device
            .inner
            .compute_submit(&inner_buffers, &wait_indices);

        // Like `Queue::submit`, execute deferred actions regardless of the
        // submission result so user callbacks are never silently dropped.
        actions.execute_with_device(&self.device.inner);

        let index = result?;
        Ok(SubmissionIndex { index })
    }
}
