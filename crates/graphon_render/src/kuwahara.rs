//! Edge-preserving, four-quadrant Kuwahara filter in display-encoded RGB.
mod gpu;
pub(crate) use gpu::KuwaharaGpu;

/// Radius in *internal display* pixels. Legacy scenes neither allocate nor run this effect.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct KuwaharaSettings {
    pub enabled: bool,
    pub radius: u32,
    pub strength: f32,
}
impl Default for KuwaharaSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 4,
            strength: 1.,
        }
    }
}
impl KuwaharaSettings {
    pub const MAX_RADIUS: u32 = 8;
    pub fn active(self) -> bool {
        self.enabled && self.radius > 0 && self.strength.is_finite() && self.strength > 0.
    }
    fn params(self) -> (u32, f32) {
        (
            self.radius.clamp(1, Self::MAX_RADIUS),
            if self.active() {
                self.strength.min(1.)
            } else {
                0.
            },
        )
    }
}

impl KuwaharaGpu {
    pub(crate) fn try_new(
        device: &wgpu::Device,
        rt: &crate::resources::RenderTargets,
        target: wgpu::TextureFormat,
    ) -> Option<Self> {
        let format = crate::resources::ldr_format_of(target);
        Self::supported(format, &device.limits(), rt.size)
            .then(|| Self::for_views(device, [&rt.intermediate, &rt.sharpened], format, rt.size))
    }

    fn supported(format: wgpu::TextureFormat, limits: &wgpu::Limits, size: (u32, u32)) -> bool {
        use wgpu::TextureFormat::{Bgra8Unorm, Rgb10a2Unorm, Rgba8Unorm};
        matches!(format, Rgba8Unorm | Bgra8Unorm | Rgb10a2Unorm)
            && limits.max_compute_workgroup_storage_size >= 16384
            && limits.max_compute_invocations_per_workgroup >= 256
            && limits.max_compute_workgroup_size_x >= 16
            && limits.max_compute_workgroup_size_y >= 16
            && limits.max_storage_textures_per_shader_stage >= 1
            && size.0 > 0
            && size.1 > 0
            && size.0.max(size.1).div_ceil(16) <= limits.max_compute_workgroups_per_dimension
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
            _ => unreachable!("Kuwahara requires display color"),
        };
        let filter = ctx.gpu_stamp_compute("kuwahara filter");
        let resolve = ctx.gpu_stamp("kuwahara resolve");
        self.draw(ctx.encoder, slot, dst, filter, resolve);
    }
}
#[cfg(test)]
mod tests;
