//! Оверлей запечённого навмеша (тогл ленты «Вид» → «Оверлеи» → «навмеш»):
//! заливка треугольников цветом острова + тонкие границы. Только Edit
//! (конвенция скелета/сетки/фрустумов — в Play сценические оверлеи не
//! рисуются). Рисуется первыми шейпами корневого слоя (до панелей), как
//! colliders_overlay_ui: двумя пакетными шейпами (mesh заливки + пучок
//! отрезков) — треугольников тысячи, по шейпу на треугольник тяжело.

use egui::{epaint, Color32, Pos2};
use glam::Vec3;

use crate::editor::gizmo::to_screen;
use crate::editor::EditorSession;
use crate::world::World;

// На светлой сцене прежние 46/255 и белые грани почти исчезали.
const NAVMESH_FILL_ALPHA: u8 = 112;
const NAVMESH_BORDER_ALPHA: u8 = 220;

/// Цвет острова: выбранная база + золотое сечение hue по индексу.
/// Alpha настройки масштабирует штатную прозрачность заливки.
fn island_color(base: [u8; 4], island: u32, alpha: u8) -> Color32 {
    let opacity = ((base[3] as u16 * alpha as u16) / 255) as u8;
    let mut color = egui::ecolor::Hsva::from(Color32::from_rgba_unmultiplied(
        base[0], base[1], base[2], base[3],
    ));
    color.h = (color.h + island as f32 * 0.618_034).fract();
    color.a = opacity as f32 / 255.0;
    color.into()
}

/// Sutherland–Hodgman по near-plane. Полигоны полимеша выпуклы, поэтому
/// одной плоскости достаточно и итоговый контур остаётся выпуклым.
fn clip_polygon_near(points: &[Vec3], eye: Vec3, forward: Vec3, near: f32, output: &mut Vec<Vec3>) {
    output.clear();
    if points.is_empty() {
        return;
    }
    let forward = forward.normalize_or_zero();
    if !forward.is_finite() || forward.length_squared() < 0.5 {
        return;
    }
    let depth = |point: Vec3| (point - eye).dot(forward) - near;
    let mut previous = points[points.len() - 1];
    let mut previous_depth = depth(previous);
    for &current in points {
        let current_depth = depth(current);
        let current_inside = current_depth >= 0.0;
        let previous_inside = previous_depth >= 0.0;
        if current_inside != previous_inside {
            let t = previous_depth / (previous_depth - current_depth);
            output.push(previous.lerp(current, t));
        }
        if current_inside {
            output.push(current);
        }
        previous = current;
        previous_depth = current_depth;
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
    let (eye, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    // Третья СТРОКА view-матрицы содержит -forward; третья колонка —
    // смешанные коэффициенты базиса и для мирового направления не подходит.
    let forward = -Vec3::new(view.x_axis.z, view.y_axis.z, view.z_axis.z);
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen_rect);

    // Полигон с вершиной за камерой не пропадает целиком: сначала режем его
    // near-plane, затем проецируем уже видимый контур.
    let mut fill: epaint::Mesh = epaint::Mesh::default();
    // Грани — квады во втором mesh (egui 0.36 не имеет пакетных
    // line-segments; по шейпу на ребро тяжело — треугольников тысячи).
    let mut lines: epaint::Mesh = epaint::Mesh::default();
    let push_edge = |m: &mut epaint::Mesh, a: Pos2, b: Pos2, border_col: Color32| {
        let d = b - a;
        let len = d.length();
        if len < 1e-6 {
            return;
        }
        let n = egui::vec2(-d.y, d.x) / len * 0.6;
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
    let mut world_face = Vec::new();
    let mut clipped = Vec::new();
    let mut pts = Vec::new();
    for t in 0..nav.face_count() {
        let face = nav.face(t);
        let island = nav.islands[t];
        let color = island_color(session.navmesh_color, island, NAVMESH_FILL_ALPHA);
        let border_col = island_color(session.navmesh_color, island, NAVMESH_BORDER_ALPHA);
        // Грани: треугольники (v1) рисуем как есть; полигоны полимеша
        // выпуклы — веерная триангуляция от первой вершины.
        world_face.clear();
        world_face.extend(face.iter().map(|&vi| nav.verts[vi as usize]));
        clip_polygon_near(&world_face, eye, forward, near, &mut clipped);
        if clipped.len() < 3 {
            continue;
        }
        pts.clear();
        let mut ok = true;
        for &point in &clipped {
            match to_screen(vp, w, h, point) {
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
            fill.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
        for i in 0..pts.len() {
            push_edge(&mut lines, pts[i], pts[(i + 1) % pts.len()], border_col);
        }
    }
    if !fill.indices.is_empty() {
        painter.add(egui::Shape::mesh(fill));
    }
    if !lines.indices.is_empty() {
        painter.add(egui::Shape::mesh(lines));
    }

    // Авторские прыжковые связи — поверх заливки; стрелка показывает
    // направление A*, двунаправленная связь получает два наконечника.
    let link_color = crate::theme::PIN_ENTITY;
    for link in &nav.links {
        let Some(a) = to_screen(vp, w, h, glam::Vec3::from_array(link.start)) else {
            continue;
        };
        let Some(b) = to_screen(vp, w, h, glam::Vec3::from_array(link.end)) else {
            continue;
        };
        let a = a / ppp;
        let b = b / ppp;
        let stroke = egui::Stroke::new(1.8, link_color);
        painter.line_segment([a, b], stroke);
        painter.circle_filled(a, 2.5, link_color);
        painter.circle_filled(b, 2.5, link_color);
        draw_arrowhead(&painter, a, b, link_color);
        if link.bidirectional {
            draw_arrowhead(&painter, b, a, link_color);
        }
    }
}

fn draw_arrowhead(painter: &egui::Painter, from: Pos2, to: Pos2, color: Color32) {
    let direction = (to - from).normalized();
    if !direction.is_finite() || direction.length_sq() < 0.5 {
        return;
    }
    let normal = egui::vec2(-direction.y, direction.x);
    let stroke = egui::Stroke::new(1.8, color);
    for side in [-1.0, 1.0] {
        painter.line_segment([to, to - direction * 8.0 + normal * (3.5 * side)], stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navmesh_overlay_draws_off_mesh_link_direction() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.set_free_camera(glam::Vec3::new(5.0, 5.0, 5.0), glam::Vec3::ZERO);
        let triangles = [[
            glam::Vec3::new(-2.0, 0.0, -2.0),
            glam::Vec3::new(-2.0, 0.0, 2.0),
            glam::Vec3::new(2.0, 0.0, 2.0),
        ]];
        let mut nav = crate::nav::bake(&triangles, &crate::nav::NavBakeConfig::default()).unwrap();
        nav.links.push(crate::nav::NavOffMeshLink {
            start: [-1.0, 0.0, 0.0],
            end: [1.0, 0.0, 1.0],
            cost: 1.0,
            bidirectional: false,
        });
        world.set_navmesh(nav, "nav/test.genav".into());
        let session = crate::editor::test_session();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| navmesh_overlay_ui(ctx, &world, &session));
        full.textures_delta.clear();
        let line_segments = full
            .shapes
            .iter()
            .filter(|clipped| matches!(clipped.shape, egui::Shape::LineSegment { .. }))
            .count();
        assert!(
            line_segments >= 3,
            "связь и два штриха направления должны быть в кадре: {line_segments}"
        );
        let (fov, near, far) = world.view_params();
        let (_, view, proj) = world.camera(1280.0 / 720.0, fov, near, far);
        let vp = proj * view;
        let a = to_screen(vp, 1280.0, 720.0, Vec3::new(-1.0, 0.0, 0.0)).unwrap();
        let b = to_screen(vp, 1280.0, 720.0, Vec3::new(1.0, 0.0, 1.0)).unwrap();
        let arrow_at_end = full.shapes.iter().any(|clipped| {
            let egui::Shape::LineSegment { points, .. } = &clipped.shape else {
                return false;
            };
            let matches = |from: Pos2, to: Pos2| to.distance(b) < 0.01 && from.distance(a) > 0.01;
            matches(points[0], points[1]) || matches(points[1], points[0])
        });
        assert!(arrow_at_end, "наконечник должен быть у конца связи");
    }

    #[test]
    fn navmesh_overlay_clips_face_at_camera_near_plane() {
        let eye = Vec3::new(0.0, 1.0, 1.0);
        let forward = (Vec3::ZERO - eye).normalize();
        let triangle = [
            Vec3::new(-2.0, 0.0, -2.0),
            Vec3::new(-2.0, 0.0, 2.0),
            Vec3::new(2.0, 0.0, 2.0),
        ];
        assert!(triangle
            .iter()
            .any(|&point| { (point - eye).dot(forward) < 0.1 }));
        let mut clipped = Vec::new();
        clip_polygon_near(&triangle, eye, forward, 0.1, &mut clipped);
        assert!(clipped.len() >= 3, "видимый контур: {clipped:?}");
        for &point in &clipped {
            assert!((point - eye).dot(forward) >= 0.1 - 1e-5);
        }
        let mut hidden = Vec::new();
        clip_polygon_near(&triangle, eye, -forward, 0.1, &mut hidden);
        assert!(hidden.is_empty(), "грань за near-plane должна исчезнуть");

        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.set_free_camera(eye, Vec3::ZERO);
        let nav = crate::nav::bake(&[triangle], &crate::nav::NavBakeConfig::default()).unwrap();
        world.set_navmesh(nav, "nav/test.genav".into());
        assert!(world.navmesh.as_ref().unwrap().face_count() > 0);
        let (fov, near, far) = world.view_params();
        let (actual_eye, view, proj) = world.camera(1280.0 / 720.0, fov, near, far);
        assert_eq!(actual_eye, eye);
        let actual_forward = -Vec3::new(view.x_axis.z, view.y_axis.z, view.z_axis.z);
        assert!(
            actual_forward.distance(forward) < 1e-5,
            "{actual_forward} vs {forward}"
        );
        for &point in &clipped {
            assert!(
                to_screen(proj * view, 1280.0, 720.0, point).is_some(),
                "точка после клиппинга не проецируется: {point}"
            );
        }
        let session = crate::editor::test_session();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| navmesh_overlay_ui(ctx, &world, &session));
        full.textures_delta.clear();
        let meshes = full
            .shapes
            .iter()
            .filter(|clipped| matches!(clipped.shape, egui::Shape::Mesh(_)))
            .count();
        assert!(meshes > 0, "частично видимая грань не должна исчезать");
    }

    #[test]
    fn navmesh_color_controls_base_hue_and_opacity() {
        let base = crate::editor_settings::default_navmesh_color();
        let default = island_color(base, 0, 255);
        assert_eq!(default.to_srgba_unmultiplied(), [217, 97, 97, 255]);
        assert_eq!(island_color(base, 0, 46).a(), 46);

        let custom = island_color([60, 120, 220, 255], 0, 46);
        let rgba = custom.to_srgba_unmultiplied();
        for (actual, expected) in rgba[..3].iter().zip([60, 120, 220]) {
            assert!(
                (*actual as i16 - expected).abs() <= 2,
                "premultiplied alpha rounding: {rgba:?}"
            );
        }
        assert_eq!(rgba[3], 46);
        assert_eq!(island_color([60, 120, 220, 128], 0, 46).a(), 23);

        let other_island = island_color([60, 120, 220, 255], 1, 46);
        assert_ne!(
            custom.to_srgba_unmultiplied()[..3],
            other_island.to_srgba_unmultiplied()[..3]
        );
        assert_eq!(other_island.a(), 46);
    }
}
