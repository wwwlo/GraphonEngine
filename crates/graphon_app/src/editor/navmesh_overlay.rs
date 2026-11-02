//! Оверлей запечённого навмеша (тогл ленты «Вид» → «Оверлеи» → «навмеш»):
//! заливка треугольников цветом острова + тонкие границы. Только Edit
//! (конвенция скелета/сетки/фрустумов — в Play сценические оверлеи не
//! рисуются). Рисуется первыми шейпами корневого слоя (до панелей), как
//! colliders_overlay_ui: двумя пакетными шейпами (mesh заливки + пучок
//! отрезков) — треугольников тысячи, по шейпу на треугольник тяжело.

use egui::{epaint, Color32, Pos2};

use crate::editor::gizmo::to_screen;
use crate::editor::EditorSession;
use crate::world::World;

/// Цвет острова: золотое сечение по индексу — равномерное покрытие hues.
fn island_color(island: u32, alpha: u8) -> Color32 {
    let h = (island as f32 * 0.618_034).fract();
    let (r, g, b) = hsvg::hsv_to_rgb(h * 360.0, 0.55, 0.85);
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// hsv→rgb без зависимостей (h° 0..360, s/v 0..1).
mod hsvg {
    pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
        let c = v * s;
        let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
        let m = v - c;
        let (r, g, b) = match h as i32 {
            0..=59 => (c, x, 0.0),
            60..=119 => (x, c, 0.0),
            120..=179 => (0.0, c, x),
            180..=239 => (0.0, x, c),
            240..=299 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        (
            ((r + m) * 255.0) as u8,
            ((g + m) * 255.0) as u8,
            ((b + m) * 255.0) as u8,
        )
    }
}

pub fn navmesh_overlay_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || !session.show_navmesh {
        return;
    }
    let Some(nav) = &world.navmesh else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    let Some(screen_rect) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen_rect.width() * ppp;
    let h = screen_rect.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen_rect);

    // Проекция: треугольник с любой точкой за камерой пропускается целиком
    // (тот же контракт, что у draw_world_polylines).
    let mut fill: epaint::Mesh = epaint::Mesh::default();
    // Грани — квады во втором mesh (egui 0.36 не имеет пакетных
    // line-segments; по шейпу на ребро тяжело — треугольников тысячи).
    let mut lines: epaint::Mesh = epaint::Mesh::default();
    let border_col = Color32::from_white_alpha(90);
    let push_edge = |m: &mut epaint::Mesh, a: Pos2, b: Pos2| {
        let d = b - a;
        let len = d.length();
        if len < 1e-6 {
            return;
        }
        let n = egui::vec2(-d.y, d.x) / len * 0.4;
        let base = m.vertices.len() as u32;
        for (p, q) in [(a + n, b + n), (b - n, a - n)] {
            m.vertices.push(epaint::Vertex {
                pos: p,
                uv: epaint::WHITE_UV,
                color: border_col,
            });
            m.vertices.push(epaint::Vertex {
                pos: q,
                uv: epaint::WHITE_UV,
                color: border_col,
            });
        }
        m.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };
    for t in 0..nav.face_count() {
        let face = nav.face(t);
        let island = nav.islands[t];
        let color = island_color(island, 46);
        // Грани: треугольники (v1) рисуем как есть; полигоны полимеша
        // выпуклы — веерная триангуляция от первой вершины.
        let mut pts: Vec<Pos2> = Vec::with_capacity(face.len());
        let mut ok = true;
        for &vi in face {
            match to_screen(vp, w, h, nav.verts[vi as usize]) {
                Some(s) => pts.push(s / ppp),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        for i in 1..pts.len() - 1 {
            let base = fill.vertices.len() as u32;
            for p in [pts[0], pts[i], pts[i + 1]] {
                fill.vertices.push(epaint::Vertex {
                    pos: p,
                    uv: epaint::WHITE_UV,
                    color,
                });
            }
            fill.indices
                .extend_from_slice(&[base, base + 1, base + 2]);
        }
        for i in 0..pts.len() {
            push_edge(&mut lines, pts[i], pts[(i + 1) % pts.len()]);
        }
    }
    if !fill.indices.is_empty() {
        painter.add(egui::Shape::mesh(fill));
    }
    if !lines.indices.is_empty() {
        painter.add(egui::Shape::mesh(lines));
    }
}
