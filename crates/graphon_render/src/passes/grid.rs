//! `editor_grid` — оверлей редактора (этап 24a): сетка земли.
//!
//! Линии строит CPU каждый кадр (`build_lines`) из `snapshot.editor_grid`,
//! загрузка буфера — в `Renderer::render` (как у инстансов/частиц); пасс
//! только кодирует дро LineList. Пишем в `fogged` (Load) с read-only
//! глубиной: сетка прячется за геометрией и попадает в TAA. Стоит ДО
//! editor_outline — силуэт выделения поверх линий. В Play сетки нет:
//! App не инжектирует `editor_grid`.

use crate::stage::FrameContext;

/// Подъём линий над y=0: пол (плоскость) лежит ровно на нуле — без
/// зазора глубина спорит с ним (z-fight). 2 см неразличимы глазом.
const GRID_LIFT: f32 = 0.02;

/// Приглушённая минорная линия (линейный HDR).
const COLOR_MINOR: [f32; 3] = [0.16, 0.18, 0.21];
/// Каждая 5-я линия — мажорная.
const COLOR_MAJOR: [f32; 3] = [0.30, 0.34, 0.40];
/// Ось X — красная, ось Z — синяя (конвенция гизмо редактора).
const COLOR_AXIS_X: [f32; 3] = [1.10, 0.30, 0.24];
const COLOR_AXIS_Z: [f32; 3] = [0.28, 0.52, 1.15];

/// Строит вершины сетки (pos xyz + color rgb на вершину) в `out`.
/// `out` очищается. Линии выровнены по мировым кратным шага (не по
/// центру): сетка «стоит на месте», когда цель камеры едет.
pub fn build_lines(grid: &crate::snapshot::EditorGrid, out: &mut Vec<f32>) {
    out.clear();
    let spacing = grid.spacing.max(1e-3);
    // Число линий в каждую сторону от нуля сетки: чётное/нечётное не
    // важно — линия на 0 всегда есть (оси).
    let n = ((grid.half_extent / spacing).round() as i32).clamp(1, 4096);
    let extent = n as f32 * spacing;

    for i in -n..=n {
        let offset = i as f32 * spacing;
        let color = if i == 0 {
            COLOR_AXIS_X
        } else if i % 5 == 0 {
            COLOR_MAJOR
        } else {
            COLOR_MINOR
        };
        // Линия вдоль Z при x = offset.
        push_line(
            out,
            [grid.center[0] + offset, GRID_LIFT, grid.center[1] - extent],
            [grid.center[0] + offset, GRID_LIFT, grid.center[1] + extent],
            color,
        );
        // Линия вдоль X при z = offset; ось Z — своя пара цветов.
        let color = if i == 0 {
            COLOR_AXIS_Z
        } else if i % 5 == 0 {
            COLOR_MAJOR
        } else {
            COLOR_MINOR
        };
        push_line(
            out,
            [grid.center[0] - extent, GRID_LIFT, grid.center[1] + offset],
            [grid.center[0] + extent, GRID_LIFT, grid.center[1] + offset],
            color,
        );
    }
}

fn push_line(out: &mut Vec<f32>, a: [f32; 3], b: [f32; 3], color: [f32; 3]) {
    out.extend_from_slice(&a);
    out.extend_from_slice(&color);
    out.extend_from_slice(&b);
    out.extend_from_slice(&color);
}

/// Стадия `editor_grid`: дро подготовленного кадром буфера.
pub fn run(ctx: &mut FrameContext) {
    let Some(_) = ctx.snapshot.editor_grid else {
        ctx.note_skip("сетки нет (Play-режим)");
        return;
    };
    // Число вершин записал render() вместе с загрузкой буфера.
    let vertex_count = ctx.resources.grid_vertex_count;
    if vertex_count == 0 {
        ctx.note_skip("сетка пуста");
        return;
    }
    ctx.note_pass("editor grid");
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("editor grid"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        // Read-only depth (приём фазы 5f, как в outline): сетка за
        // геометрией скрыта, сама глубину не портит.
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.grid_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_vertex_buffer(0, ctx.resources.grid_vertex_buffer.slice(..));
    pass.draw(0..vertex_count, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::EditorGrid;

    /// f32-компоненты вершины с номером `vi` (6 на вершину).
    fn vert(v: &[f32], vi: usize) -> &[f32] {
        &v[vi * 6..vi * 6 + 6]
    }

    fn close(a: &[f32], b: &[f32; 3]) {
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-5, "{x} != {y}");
        }
    }

    #[test]
    fn grid_line_counts_match_extent() {
        let g = EditorGrid {
            center: [0.0, 0.0],
            spacing: 1.0,
            half_extent: 4.0,
        };
        let mut v = Vec::new();
        build_lines(&g, &mut v);
        // n=4: 9 линий на направление × 2 направления × 2 вершины × 6 f32.
        assert_eq!(v.len(), 9 * 2 * 2 * 6);
        // Полуразмер = n·spacing ровно (вторая вершина первой линии: z=+4).
        assert!((vert(&v, 1)[2] - 4.0).abs() < 1e-5);
        assert!(v.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn grid_axes_colored_and_lifted() {
        let g = EditorGrid {
            center: [10.0, -5.0],
            spacing: 0.5,
            half_extent: 2.0,
        };
        let mut v = Vec::new();
        build_lines(&g, &mut v);
        let n = 4i32; // half_extent/spacing
                      // Линии чередуются парами по i: на каждый i — Z-линия (вершины
                      // 4q, 4q+1) и X-линия (4q+2, 4q+3), q = i+n. Ось X — Z-линия
                      // i=0 → вершина 4n, ось Z — X-линия i=0 → вершина 4n+2.
        let axis_x_v = 4 * n as usize;
        let axis_z_v = axis_x_v + 2;
        close(&vert(&v, axis_x_v)[3..6], &COLOR_AXIS_X);
        close(&vert(&v, axis_z_v)[3..6], &COLOR_AXIS_Z);
        // Подъём над нулём — на любой вершине.
        assert!((vert(&v, axis_x_v)[1] - GRID_LIFT).abs() < 1e-6);
        assert!((vert(&v, axis_z_v)[1] - GRID_LIFT).abs() < 1e-6);
        // Выравнивание по миру, не по центру: шаг 0.5, центр (10, −5)
        // кратен — первая линия i=−n при x = 10 − 2 = 8.
        assert!((vert(&v, 0)[0] - 8.0).abs() < 1e-5);
        // Позиция оси X: линия при x = center.x (10.0).
        assert!((vert(&v, axis_x_v)[0] - 10.0).abs() < 1e-5);
        // Мажор каждые 5 минорных: при n=4 мажорных нет (i=0 — ось),
        // берём n=7: Z-линия i=5 → вершина (5+7)·4 = 48.
        let mut big = Vec::new();
        build_lines(
            &EditorGrid {
                center: [0.0, 0.0],
                spacing: 1.0,
                half_extent: 7.0,
            },
            &mut big,
        );
        close(&vert(&big, 48)[3..6], &COLOR_MAJOR);
        close(&vert(&big, 44)[3..6], &COLOR_MINOR); // Z-линия i=4 → 11·4
    }
}
