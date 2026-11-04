//! Оверлей объёмов световых проб (APV этап 2, мультивольюмы; тогл ленты
//! «Вид» → «Оверлеи» → «пробы»): каркасы боксов сеток всех вольюмов +
//! точки проб (валидные — зелёные, невалидные/починенные dilation —
//! красные; сдвинутые валидацией видны по фактическим позициям). Только
//! Edit (конвенция оверлеев редактора — в Play сценические оверлеи не
//! рисуются). Рисуется первыми шейпами корневого слоя, как navmesh/
//! colliders оверлеи.

use egui::{Color32, Pos2};

use crate::editor::gizmo::to_screen;
use crate::editor::EditorSession;
use crate::world::World;

pub fn probe_overlay_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || !session.show_probes {
        return;
    }
    let has_volume = world
        .probe_volumes
        .iter()
        .any(|v| v.data.is_some());
    if world.probe_volumes.is_empty() || !has_volume {
        return;
    }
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

    // Каркас бокса каждого вольюма (по авторской геометрии сетки).
    for volume in &world.probe_volumes {
        let c = glam::Vec3::from_array(volume.volume.center);
        let e = glam::Vec3::from_array(volume.volume.size) * 0.5;
        let corners = [
            c + glam::Vec3::new(-e.x, -e.y, -e.z),
            c + glam::Vec3::new(e.x, -e.y, -e.z),
            c + glam::Vec3::new(e.x, -e.y, e.z),
            c + glam::Vec3::new(-e.x, -e.y, e.z),
            c + glam::Vec3::new(-e.x, e.y, -e.z),
            c + glam::Vec3::new(e.x, e.y, -e.z),
            c + glam::Vec3::new(e.x, e.y, e.z),
            c + glam::Vec3::new(-e.x, e.y, e.z),
        ];
        const EDGES: [(usize, usize); 12] = [
            (0, 1), (1, 2), (2, 3), (3, 0),
            (4, 5), (5, 6), (6, 7), (7, 4),
            (0, 4), (1, 5), (2, 6), (3, 7),
        ];
        let col = Color32::from_rgba_unmultiplied(120, 190, 255, 110);
        for (a, b) in EDGES {
            let (Some(pa), Some(pb)) = (
                to_screen(vp, w, h, corners[a]),
                to_screen(vp, w, h, corners[b]),
            ) else {
                continue;
            };
            painter.line_segment(
                [pa / ppp, pb / ppp],
                egui::Stroke::new(1.0, col),
            );
        }
    }

    // Точки проб: фактические позиции (сдвинутые видно), цвет по валидности.
    for volume in &world.probe_volumes {
        let Some(data) = &volume.data else {
            continue;
        };
        let r = 2.0;
        for (i, pos) in data.pos.iter().enumerate() {
            let Some(p) = to_screen(vp, w, h, glam::Vec3::from_array(*pos)) else {
                continue;
            };
            let p = p / ppp;
            let valid = data.valid.get(i).copied().unwrap_or(false);
            let col = if valid {
                Color32::from_rgba_unmultiplied(90, 220, 120, 200)
            } else {
                Color32::from_rgba_unmultiplied(230, 90, 80, 200)
            };
            painter.circle_filled(Pos2::from(p), r, col);
        }
    }
}
