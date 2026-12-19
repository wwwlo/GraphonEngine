//! Explicit diagnostic copies. No staging, readback or GPU waits on the frame path.
use crate::Renderer;

impl Renderer {
    /// Create an empty diagnostic history at a later RNG/ping-pong index. This
    /// is intentionally a constructor: renumbering a live renderer is invalid.
    pub fn new_transport_reference_at(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        sample_index: u64,
    ) -> Self {
        assert_eq!(
            std::env::var("GRAPHON_TRANSPORT_DIAGNOSTICS").as_deref(),
            Ok("1")
        );
        let mut r = Self::new(device, format, size, 1.0);
        r.frame_index = sample_index;
        r
    }

    /// Consume paired GPU query keys and values after submission. Used by explicit
    /// serialized capture tools, not by normal rendering: the next UI frame report
    /// will not repeat these samples. No polling, mapping or allocation here.
    pub fn take_resolved_probe_timings(
        &mut self,
    ) -> Option<(Vec<crate::render_graph::PassKey>, Vec<f32>)> {
        let t = self.gpu_timer.as_mut()?;
        if t.last_pass_ms.is_empty() {
            return None;
        }
        Some((
            std::mem::take(&mut t.last_pass_keys),
            std::mem::take(&mut t.last_pass_ms),
        ))
    }

    /// Internal sample dimensions and the actual GPU bytes beyond its RGBA32F prefix.
    pub fn transport_sample_layout(&self) -> ((u32, u32), u64) {
        let size = self.resources.rt.size;
        let front = u64::from(size.0) * u64::from(size.1) * 16;
        (size, self.resources.pt_sample.size().saturating_sub(front))
    }

    /// Copy the current linear sample only, not the private cache tail. Submit after
    /// the frame and before rendering the next; set GRAPHON_TRANSPORT_DIAGNOSTICS=1
    /// before renderer creation. The caller owns staging and decides when to wait.
    pub fn copy_transport_sample(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        dst: &wgpu::Buffer,
    ) -> Result<(), &'static str> {
        let src = &self.resources.pt_sample;
        if !src.usage().contains(wgpu::BufferUsages::COPY_SRC) {
            return Err("diagnostic copy unavailable: enable GRAPHON_TRANSPORT_DIAGNOSTICS");
        }
        let (w, h) = self.resources.rt.size;
        let bytes = u64::from(w) * u64::from(h) * 16;
        if bytes == 0
            || bytes > src.size()
            || bytes > dst.size()
            || !dst.usage().contains(wgpu::BufferUsages::COPY_DST)
        {
            return Err("invalid transport sample copy range or destination usage");
        }
        encoder.copy_buffer_to_buffer(src, 0, dst, 0, bytes);
        Ok(())
    }
}
