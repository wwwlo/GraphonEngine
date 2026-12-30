//! `planar_mips` — даунсэмпл мип-цепочки зеркала (план снятия ограничений,
//! Э5): после planar_reflection (уровень 0 дописан) и до gbuffer (вода
//! сэмплит таргет фрагментом gbuffer-пасса, в т.ч. с LOD по шероховатости
//! ноды «Планарное отражение»). Блит уровня l → l+1 общим mip_blit:
//! билиней с тексельных центров = box 2×2 на уровень (тот же приём, что у
//! экранных цепочек scene_color/gi_applied перед стеклом).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let mut any = false;
    for (slot, size) in ctx.resources.planar_frame_sizes.into_iter().enumerate() {
        if size.is_none() { continue; }
        any = true;
        chain(ctx, slot);
        ctx.resources.publish_planar_slot(ctx.encoder, slot);
    }
    if !any { ctx.note_skip("no planar mip chain"); }
}

fn chain(ctx: &mut FrameContext, slot: usize) {
    let r = ctx.resources;
    let target = r.planar_target(slot);
    ctx.note_pass("planar reflect mips");
    for l in 0..target.mip_groups.len() {
        let group = &target.mip_groups[l];
        let mut down = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("planar mip downsample"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.mips[l + 1],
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
        down.set_pipeline(&ctx.resources.planar_mip_blit_pipeline);
        down.set_bind_group(0, ctx.resources.frame_group(), &[]);
        down.set_bind_group(1, group, &[]);
        down.draw(0..3, 0..1);
    }
}
