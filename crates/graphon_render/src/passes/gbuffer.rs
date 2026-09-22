//! `depth_prepass`, `gbuffer` — заполнение GBuffer.
//!
//! Раскладка — docs/RENDER_PIPELINE.md §5 (константы ниже). Ход основного
//! пасса (фаза 1): отсортированный список `Opaque`; декали — фаза 2.

use wgpu::TextureFormat;

use crate::stage::FrameContext;

/// LightBuffer — MRT0, сюда же аддитивно копится свет.
pub const LIGHT_BUFFER_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// GBuffer0..2 — RGBA8.
pub const GBUFFER_FORMATS: [TextureFormat; 3] = [
    TextureFormat::Rgba8Unorm,
    TextureFormat::Rgba8Unorm,
    TextureFormat::Rgba8Unorm,
];
/// Глубина основного прохода.
pub const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
/// Velocity-буфер — отключаемый, включается с TAA (Unigine).
pub const VELOCITY_FORMAT: TextureFormat = TextureFormat::Rg16Float;

/// Depth-only для alpha-test/сложных материалов (нативная глубина z/w —
/// точнее для раннего z-reject; Unigine «Native Depth Pre-Pass»).
pub fn run_depth_prepass(_ctx: &mut FrameContext) {
    // Фаза 2: когда появятся alpha-test материалы.
}

/// Заполнение GBuffer списком `Opaque`.
pub fn run(ctx: &mut FrameContext) {
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("gbuffer"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.light_buffer,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer0,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer1,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer2,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.velocity,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.mask,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.gbuffer_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);

    let mut current_mesh = None;
    for &(instance, mesh) in ctx.draw_order {
        let gpu = &ctx.resources.meshes[&mesh];
        if current_mesh != Some(mesh) {
            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            current_mesh = Some(mesh);
        }
        pass.set_bind_group(1, ctx.resources.object(instance), &[]);
        pass.draw_indexed(0..gpu.index_count, 0, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Раскладка GBuffer — часть спецификации (§5).
    #[test]
    fn gbuffer_layout_matches_spec() {
        assert_eq!(LIGHT_BUFFER_FORMAT, TextureFormat::Rgba16Float);
        assert_eq!(GBUFFER_FORMATS.len(), 3);
        assert!(GBUFFER_FORMATS.iter().all(|f| *f == TextureFormat::Rgba8Unorm));
        assert_eq!(DEPTH_FORMAT, TextureFormat::Depth32Float);
        assert_eq!(VELOCITY_FORMAT, TextureFormat::Rg16Float);
    }
}
