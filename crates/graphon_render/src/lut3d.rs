//! Display-referred 3D color grading. Neutral or invalid assets have no render pass.
mod cube;
mod gpu;
pub use cube::{CubeLut, MAX_CUBE_BYTES, MAX_CUBE_SIZE};
pub(crate) use gpu::Lut3dGpu;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Lut3dSettings {
    pub enabled: bool,
    /// Blend in encoded display space, 0 to 1.
    pub intensity: f32,
}
impl Default for Lut3dSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 1.,
        }
    }
}
impl Lut3dSettings {
    pub fn is_active(self) -> bool {
        self.enabled && self.intensity.is_finite() && self.intensity > 0.
    }
}

impl Lut3dGpu {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rt: &crate::resources::RenderTargets,
        format: wgpu::TextureFormat,
        asset: &CubeLut,
    ) -> Self {
        Self::for_views(
            device,
            queue,
            [&rt.intermediate, &rt.sharpened],
            crate::resources::ldr_format_of(format),
            asset,
        )
    }
    pub(crate) fn prepare(&self, queue: &wgpu::Queue, snapshot: &crate::RenderSnapshot) {
        self.set_intensity(queue, snapshot.post.lut3d.intensity);
    }
    pub(crate) fn encode(
        &self,
        ctx: &mut crate::stage::FrameContext<'_>,
        src: crate::post_chain::PostSource,
        dst: &wgpu::TextureView,
    ) {
        use crate::post_chain::PostSource;
        let slot = match src {
            PostSource::Display => 0,
            PostSource::DisplayScratch => 1,
            _ => unreachable!("3D LUT must grade the encoded display target"),
        };
        let stamp = ctx.gpu_stamp("3D color LUT");
        self.draw(ctx.encoder, slot, dst, stamp);
    }
}

#[cfg(test)]
mod tests;
