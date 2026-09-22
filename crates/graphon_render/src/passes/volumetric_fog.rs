//! `volumetric_fog` — froxel-туман (приём Flax).
//!
//! 1) compute-рассеяние по фрокселям: солнце (с каскадными тенями), ambient
//!    и точечные света пишутся в 3D-текстуру (rgb inscatter, a экстинкция)
//!    с высотным профилем плотности;
//! 2) фуллскрин-интеграция по лучу: march по срезам с транссмиттансом,
//!    результат (туманированная сцена) → `fogged`, вход TAA.
//!    Небо интегрируется на всю глубину — атмосферная перспектива.
//!    Выключенный туман = плотность 0: интегратор просто копирует сцену.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.fog_enabled {
        // Туман выключен: плотность 0 в uniform — объём пуст, интегратор
        // просто копирует сцену, TAA продолжает получать вход из `fogged`.
    }

    let grid = ctx.resources.fog_grid;
    let mut compute = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("fog scatter"),
        timestamp_writes: None,
    });
    compute.set_pipeline(&ctx.resources.fog_scatter_pipeline);
    compute.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    compute.set_bind_group(1, ctx.resources.fog_scatter_group(), &[]);
    compute.dispatch_workgroups(
        grid.0.div_ceil(4),
        grid.1.div_ceil(4),
        grid.2.div_ceil(4),
    );
    drop(compute);

    fog_apply(ctx);
}

fn fog_apply(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("fog apply"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.fog_apply_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.fog_apply_group(), &[]);
    pass.draw(0..3, 0..1);
}
