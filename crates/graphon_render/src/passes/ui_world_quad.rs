//! `ui_world_quad` — квады мировых канвасов в сцене (Этап 4.10, волна
//! 4.15 — несколько).
//!
//! Текстуры бейка (`rt.ui_world[i]`, пасс `ui_world_bake`) на квадах ±0.5 в
//! плоскости XY сущности-носителя. Пишет в `gi_applied` с Load после
//! gi_apply — паритет частиц: квады попадают в объёмный туман и преломления
//! стекла; depth read-only (прозрачный).
//!
//! Матрицы НЕ читаем в VS: uniform-биндинг (1,2) на vertex-стадии этого
//! пайплайна читался нулями (frame.view_proj там же — штатно; драйверная
//! кривизна компоновки). Клип-пространство считает CPU и пишет 6 вершин
//! [clip vec4 + uv vec2] НА КАНВАС (слот 256 Б) в `ui_world_clip_buffer`
//! (порядок углов — как у particle_quad; конвенция UV: +Y квада — верх
//! канваса, v = 0.5 − y). Один render pass на все квады: группа текстуры
//! и срез VB переключаются по канвасу.

use crate::debug_view::DebugView;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.ui_world.is_empty() {
        ctx.note_skip("нет мирового канваса");
        return;
    }
    if ctx.snapshot.debug_view == DebugView::PathTrace {
        ctx.note_skip("PathTrace");
        return;
    }
    let draw: Vec<usize> = ctx
        .snapshot
        .ui_world
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.frame.verts.is_empty())
        .map(|(i, _)| i)
        .collect();
    if draw.is_empty() {
        ctx.note_skip("мировой UI пуст");
        return;
    }
    ctx.note_pass("ui world quad");

    // Клип-пространство 6 углов каждого квада: view_proj * (transform
    // сущности * масштаб габарита) * corner. Масштаб в world_size —
    // квад ±0.5.
    let vp = ctx.snapshot.camera.view_proj;
    let corners = [
        (-0.5f32, -0.5f32),
        (0.5, -0.5),
        (0.5, 0.5),
        (-0.5, -0.5),
        (0.5, 0.5),
        (-0.5, 0.5),
    ];
    let mut vb = vec![0.0f32; draw.len() * 6 * 6];
    for (slot, &i) in draw.iter().enumerate() {
        let world = &ctx.snapshot.ui_world[i];
        let model = world.transform * glam::Mat4::from_scale(glam::vec3(
            world.size[0],
            world.size[1],
            1.0,
        ));
        for (v, (cx, cy)) in corners.iter().enumerate() {
            let clip = vp * model * glam::vec4(*cx, *cy, 0.0, 1.0);
            let o = slot * 36 + v * 6;
            vb[o] = clip.x;
            vb[o + 1] = clip.y;
            vb[o + 2] = clip.z;
            vb[o + 3] = clip.w;
            vb[o + 4] = cx + 0.5;
            vb[o + 5] = 0.5 - cy;
        }
    }
    let bytes = unsafe { std::slice::from_raw_parts(vb.as_ptr().cast::<u8>(), vb.len() * 4) };
    ctx.queue
        .write_buffer(&ctx.resources.ui_world_clip_buffer, 0, bytes);

    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ui world quad"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi_applied,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        // Read-only depth (прозрачный квад; писать не нужно).
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.ui_world_quad_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for (slot, &i) in draw.iter().enumerate() {
        let Some(group) = ctx.resources.ui_world_quad_group.get(i) else {
            continue; // ensure_ui_world догонит группу следующим кадром
        };
        pass.set_bind_group(1, group, &[]);
        let start = (slot * 256) as wgpu::BufferAddress;
        pass.set_vertex_buffer(0, ctx.resources.ui_world_clip_buffer.slice(start..start + 256));
        pass.draw(0..6, 0..1);
    }
}
