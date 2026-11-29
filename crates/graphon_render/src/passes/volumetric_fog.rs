//! `volumetric_fog` — froxel-туман (приём Flax).
//!
//! 1) compute-рассеяние по фрокселям: солнце (с каскадными тенями), ambient
//!    и точечные света пишутся в 3D-текстуру (rgb inscatter, a экстинкция)
//!    с высотным профилем плотности; центр фрокселя джиттерится по 64
//!    фазам в хэшированном порядке, результат блендится EMA с репроецированной
//!    историей (паритетный том — ping-pong по `frame_index % 2`, см. fog_scatter.wgsl);
//! 2) фуллскрин-интеграция по лучу: march по срезам с транссмиттансом,
//!    результат (туманированная сцена) → `fogged`, вход TAA.
//!    Небо интегрируется на всю глубину — атмосферная перспектива.
//!    Выключенный туман = плотность 0: интегратор просто копирует сцену.

use crate::stage::{FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.fog_enabled {
        // Туман выключен: плотность 0 в uniform — объём пуст, интегратор
        // просто копирует сцену, TAA продолжает получать вход из `fogged`.
    }

    // Паритет кадра: scatter[parity] пишет том parity, читая другой;
    // apply[parity] читает только что записанный том.
    let parity = (ctx.frame_index % 2) as u32;
    let grid = ctx.resources.fog_grid;
    let stamp = ctx.gpu_stamp_compute("fog scatter");
    let mut compute = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fog scatter"),
            timestamp_writes: stamp,
        });
    compute.set_pipeline(&ctx.resources.fog_scatter_pipeline);
    compute.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    compute.set_bind_group(1, ctx.resources.fog_scatter_group(parity), &[]);
    compute.dispatch_workgroups(grid.0.div_ceil(4), grid.1.div_ceil(4), grid.2.div_ceil(4));
    drop(compute);

    fog_apply(ctx, parity);
}

fn fog_apply(ctx: &mut FrameContext, parity: u32) {
    let stamp = ctx.gpu_stamp("fog apply");
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("fog apply"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.fogged,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.fog_mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.fog_apply_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.fog_apply_group(parity), &[]);
    pass.draw(0..3, 0..1);
}
