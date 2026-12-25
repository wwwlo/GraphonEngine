//! Display-domain optical distortion applied after grading and before final AA.
//! No full-resolution allocations: read one display target and write the other.
mod gpu;
pub(crate) use gpu::LensDistortionGpu;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LensDistortionSettings {
    pub enabled: bool,
    /// Positive: barrel; negative: pincushion. Zero bypasses zoom and crop as well.
    pub strength: f32,
    /// Optical center in normalized screen coordinates (top-left origin).
    pub center: [f32; 2],
    pub zoom: f32,
    /// Fit the distorted rectangle inside the source instead of showing black borders.
    pub auto_crop: bool,
}
impl Default for LensDistortionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: 0.2,
            center: [0.5; 2],
            zoom: 1.,
            auto_crop: true,
        }
    }
}
impl LensDistortionSettings {
    pub fn active(self) -> bool {
        self.enabled && self.strength.is_finite() && self.strength != 0.
    }
    fn params(self) -> [f32; 4] {
        if !self.active() {
            return [0.5, 0.5, 0., 1.];
        }
        let center = self
            .center
            .map(|c| if c.is_finite() { c.clamp(0., 1.) } else { 0.5 });
        let zoom = if self.zoom.is_finite() {
            self.zoom.clamp(1., 2.)
        } else {
            1.
        };
        let s = self.strength.clamp(-1., 1.);
        // At the furthest sensor corner (r=1), a negative radial coefficient
        // must exceed -1/3 so that the derivative 1+3*k*r^2 remains positive.
        let k = if s > 0. { 0.85 * s } else { 0.30 * s };
        let fit = if self.auto_crop { 1. + k.max(0.) } else { 1. };
        [center[0], center[1], k, 1. / (fit * zoom)]
    }
}
impl LensDistortionGpu {
    pub(crate) fn new(
        device: &wgpu::Device,
        rt: &crate::resources::RenderTargets,
        format: wgpu::TextureFormat,
    ) -> Self {
        Self::for_views(
            device,
            [&rt.intermediate, &rt.sharpened],
            crate::resources::ldr_format_of(format),
        )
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
            _ => unreachable!("optical distortion expects display color"),
        };
        let stamp = ctx.gpu_stamp("lens distortion");
        self.draw(ctx.encoder, slot, dst, stamp);
    }
}
#[cfg(test)]
mod tests;
