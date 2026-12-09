use super::{buffers, DeformableGpuState};
use crate::solver::weights::{ModelWeights, WeightError, WeightPrecision};
use std::{path::Path, sync::Arc};
use wgpu::util::DeviceExt;

/// Device-owned shared immutable weights. Instances hold an Arc, not their own buffer.
pub struct GpuWeights {
    buffer: wgpu::Buffer,
    precision: WeightPrecision,
    checksum: [u8; 32],
}
impl GpuWeights {
    /// Load and validate the pinned model, then allocate one immutable storage
    /// buffer on an existing renderer device. This is the non-borrowing path
    /// used by persistent render-thread runtimes.
    pub fn load(
        device: &wgpu::Device,
        root: &Path,
        precision: WeightPrecision,
    ) -> Result<Arc<Self>, WeightError> {
        if precision == WeightPrecision::Fp16
            && !device.features().contains(wgpu::Features::SHADER_F16)
        {
            return Err(WeightError::Gpu("shader-f16 unavailable"));
        }
        let model = ModelWeights::load(root, precision)?;
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tinyNeDO V3 shared weights"),
            contents: model.bytes(),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });
        Ok(Arc::new(Self {
            buffer,
            precision,
            checksum: model.checksum(),
        }))
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }
    pub fn precision(&self) -> WeightPrecision {
        self.precision
    }
    pub fn checksum(&self) -> [u8; 32] {
        self.checksum
    }
}

/// One cache per device context. At most one allocation per supported precision.
/// The canonical model revision is fixed by ModelWeights.
#[derive(Default)]
pub(super) struct WeightCache {
    fp16: Option<Arc<GpuWeights>>,
    fp32: Option<Arc<GpuWeights>>,
}
impl DeformableGpuState<'_> {
    /// Select FP16 only if the existing device enabled SHADER_F16.
    pub fn shared_weights(&mut self, root: &Path) -> Result<Arc<GpuWeights>, WeightError> {
        self.shared_weights_for(
            root,
            WeightPrecision::for_device(self.capabilities().shader_f16),
        )
    }

    pub fn shared_weights_for(
        &mut self,
        root: &Path,
        precision: WeightPrecision,
    ) -> Result<Arc<GpuWeights>, WeightError> {
        if precision == WeightPrecision::Fp16 && !self.capabilities().shader_f16 {
            return Err(WeightError::Gpu("shader-f16 unavailable"));
        }
        let cached = match precision {
            WeightPrecision::Fp16 => &self.weights.fp16,
            WeightPrecision::Fp32 => &self.weights.fp32,
        };
        if let Some(weights) = cached {
            return Ok(Arc::clone(weights));
        }
        let model = ModelWeights::load(root, precision)?;
        let buffer =
            buffers::upload_readonly_storage(self, "tinyNeDO V3 shared weights", model.bytes())
                .map_err(WeightError::Gpu)?;
        let weights = Arc::new(GpuWeights {
            buffer,
            precision,
            checksum: model.checksum(),
        });
        match precision {
            WeightPrecision::Fp16 => self.weights.fp16 = Some(Arc::clone(&weights)),
            WeightPrecision::Fp32 => self.weights.fp32 = Some(Arc::clone(&weights)),
        }
        Ok(weights)
    }
}
