//! `surface_flash` — вспышка полигонов поверхности (клик по строке в
//! «Поверхностях» инспектора): подсветка на 5 с, последние 2 с — линейное
//! затухание (интенсивность считает App в цвете uniform).
//!
//! CPU-треугольники LOD0 поверхности в локальных координатах меша льются
//! в буфер один раз на вспышку (stage.rs, адрес Arc); матрица объекта и
//! цвет с затуханием — маленьким uniform каждый кадр, вспышка едет за
//! объектом. Пишем в `fogged` (Load) аддитивно по rgb с read-only
//! глубиной LessEqual + bias: совпадает с полигонами меша, за геометрией
//! скрыта. Стоит до editor_grid/outline и TAA — сглаживается ею же.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    // Число вершин записал render() вместе с заливкой; 0 — вспышки нет.
    let vertex_count = ctx.resources.surface_flash_vertex_count;
    if vertex_count == 0 {
        ctx.note_skip("вспышки нет");
        return;
    }
    ctx.note_pass("surface flash");
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("surface flash"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.surface_flash_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, &ctx.resources.surface_flash_group, &[]);
    pass.set_vertex_buffer(0, ctx.resources.surface_flash_vertex_buffer.slice(..));
    pass.draw(0..vertex_count, 0..1);
}
