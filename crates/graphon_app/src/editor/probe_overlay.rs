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
    let has_bricks = world.probe_volumes.iter().any(|v| !v.bricks.is_empty());
    if !has_bricks {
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
        draw_box(
            &mut painter,
            vp,
            w,
            h,
            ppp,
            c,
            e,
            Color32::from_rgba_unmultiplied(120, 190, 255, 110),
        );
    }

    // Каркасы кирпичей (этап 3, адаптивные вставки): полуразмер бокса
    // кирпича = spacing·(dims−1)/2 от его origin-угла.
    for volume in &world.probe_volumes {
        if volume.bricks.is_empty() {
            continue;
        }
        let tint = if volume.bricks.len() > 1 {
            Color32::from_rgba_unmultiplied(255, 200, 90, 140)
        } else {
            Color32::from_rgba_unmultiplied(120, 190, 255, 60)
        };
        for brick in &volume.bricks {
            let min = glam::Vec3::from_array(brick.origin);
            let max = min
                + glam::Vec3::new(
                    brick.spacing[0] * (brick.dims[0] as f32 - 1.0),
                    brick.spacing[1] * (brick.dims[1] as f32 - 1.0),
                    brick.spacing[2] * (brick.dims[2] as f32 - 1.0),
                );
            draw_box(
                &mut painter,
                vp,
                w,
                h,
                ppp,
                (min + max) * 0.5,
                (max - min) * 0.5,
                tint,
            );
        }
    }

    // Боксы плотности (этап 4): пурпурный — уплотнение (mul > 0),
    // красноватый — exclusion (mul = 0, вставок внутри не будет).
    for volume in &world.probe_volumes {
        for b in &volume.density_boxes {
            let mn = glam::Vec3::from_array(b.min);
            let mx = glam::Vec3::from_array(b.max);
            let col = if b.mul <= 0.0 {
                Color32::from_rgba_unmultiplied(230, 90, 80, 130)
            } else {
                Color32::from_rgba_unmultiplied(200, 120, 255, 130)
            };
            draw_box(
                &mut painter,
                vp,
                w,
                h,
                ppp,
                (mn + mx) * 0.5,
                (mx - mn) * 0.5,
                col,
            );
        }
    }

    // Точки проб: фактические позиции (сдвинутые видно), цвет по валидности.
    for volume in &world.probe_volumes {
        for brick in &volume.bricks {
            let r = 2.0;
            for (i, pos) in brick.pos.iter().enumerate() {
                let Some(p) = to_screen(vp, w, h, glam::Vec3::from_array(*pos)) else {
                    continue;
                };
                let p = p / ppp;
                let valid = brick.valid.get(i).copied().unwrap_or(false);
                let col = if valid {
                    Color32::from_rgba_unmultiplied(90, 220, 120, 200)
                } else {
                    Color32::from_rgba_unmultiplied(230, 90, 80, 200)
                };
                painter.circle_filled(Pos2::from(p), r, col);
            }
        }
    }
}

/// Каркас проволочного бокса (центр + полуразмеры).
pub(super) fn draw_box(
    painter: &mut egui::Painter,
    vp: glam::Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    c: glam::Vec3,
    e: glam::Vec3,
    col: Color32,
) {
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
        (0, 1),
        (1, 2),
        (2, 3),
        (3, 0),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    for (a, b) in EDGES {
        let (Some(pa), Some(pb)) = (
            to_screen(vp, w, h, corners[a]),
            to_screen(vp, w, h, corners[b]),
        ) else {
            continue;
        };
        painter.line_segment([pa / ppp, pb / ppp], egui::Stroke::new(1.0, col));
    }
}
