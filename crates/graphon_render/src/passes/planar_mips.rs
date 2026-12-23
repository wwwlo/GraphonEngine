//! `planar_mips` — даунсэмпл мип-цепочки зеркала (план снятия ограничений,
//! Э5): после planar_reflection (уровень 0 дописан) и до gbuffer (вода
//! сэмплит таргет фрагментом gbuffer-пасса, в т.ч. с LOD по шероховатости
//! ноды «Планарное отражение»). Блит уровня l → l+1 общим mip_blit:
//! билиней с тексельных центров = box 2×2 на уровень (тот же приём, что у
//! экранных цепочек scene_color/gi_applied перед стеклом).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.planar.enabled {
        ctx.note_skip("planar выключен");
        return;
    }
    if !matches!(
        ctx.snapshot.debug_view.scene_view(),
        crate::debug_view::DebugView::Final | crate::debug_view::DebugView::PlanarReflection
    ) {
        ctx.note_skip("не Final-вид");
        return;
    }
    if ctx.resources.planar_reflect_mip_groups.is_empty() {
        ctx.note_skip("одноуровневая цепочка");
        return;
    }
    ctx.note_pass("planar reflect mips");
    for l in 0..ctx.resources.planar_reflect_mip_groups.len() {
        let group = &ctx.resources.planar_reflect_mip_groups[l];
        let mut down = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("planar mip downsample"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.planar_reflect_mips[l + 1],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        down.set_pipeline(&ctx.resources.mip_blit_pipeline);
        down.set_bind_group(0, ctx.resources.frame_group(), &[]);
        down.set_bind_group(1, group, &[]);
        down.draw(0..3, 0..1);
    }
}
