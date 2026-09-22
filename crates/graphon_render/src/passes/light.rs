//! `deferred_light` — накопление света в LightBuffer по GBuffer.
//!
//! Фаза 1: один фуллскрин-пасс — направленный свет с CSM-тенями (GGX) +
//! полусферный ambient + цикл до 8 точечных света. Аддитивный блендинг
//! поверх emissive, уже лежащего в LightBuffer (приём Flax).
//! Фаза 3: объёмы-сферы и кластеризация на GPU (уроки Flax/Bevy).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("deferred light"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.light_buffer,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.light_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    let parity = (ctx.frame_index % 2) as u32;
    pass.set_bind_group(1, ctx.resources.light_group(parity), &[]);
    pass.draw(0..3, 0..1);
}
