//! Selection-only outline. Draw in the editor overlay, never in the captured scene.
use egui::{Pos2, Rect};
use glam::{Vec3, Vec4};

use super::EditorSession;
use crate::world::World;

const CORNERS: [Vec3; 4] = [
    Vec3::new(-0.5, 0.0, -0.5),
    Vec3::new(0.5, 0.0, -0.5),
    Vec3::new(0.5, 0.0, 0.5),
    Vec3::new(-0.5, 0.0, 0.5),
];

/// Clip a homogeneous edge *before* projecting it: an edge crossing the
/// camera near plane still has a visible segment even if one end is behind us.
fn visible_edge(a: Vec4, b: Vec4, rect: Rect) -> Option<[Pos2; 2]> {
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    let distances = |p: Vec4| [p.w + p.x, p.w - p.x, p.w + p.y, p.w - p.y, p.z, p.w - p.z];
    let (mut begin, mut end) = (0.0_f32, 1.0_f32);
    for (x, y) in distances(a).into_iter().zip(distances(b)) {
        if x < 0.0 && y < 0.0 {
            return None;
        }
        if x < 0.0 {
            begin = begin.max(x / (x - y));
        } else if y < 0.0 {
            end = end.min(x / (x - y));
        }
    }
    let project = |p: Vec4| {
        if p.w <= 0.0 {
            return None;
        }
        let x = rect.left() + (p.x / p.w + 1.0) * 0.5 * rect.width();
        let y = rect.top() + (1.0 - p.y / p.w) * 0.5 * rect.height();
        (x.is_finite() && y.is_finite()).then_some(egui::pos2(x, y))
    };
    if begin > end {
        return None;
    }
    Some([project(a.lerp(b, begin))?, project(a.lerp(b, end))?])
}

pub(super) fn show(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing {
        return;
    }
    let Some(node) = session.selected_group.and_then(|i| world.groups.get(i)) else {
        return;
    };
    let Some(plane) = &node.reflection_plane else {
        return;
    };
    if !plane.bounded
        || (!world.editor_hidden.is_empty() || world.isolated.is_some())
            && !world.visible_in_editor(node.id)
    {
        return;
    }
    let Some(rect) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    if !rect.is_positive() {
        return;
    }
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(rect.width() / rect.height(), fov, near, far);
    let clip_from_local = proj * view * node.transform;
    let corners = CORNERS.map(|v| clip_from_local * v.extend(1.0));
    let painter = ctx
        .layer_painter(egui::LayerId::background())
        .with_clip_rect(rect);
    let stroke = egui::Stroke::new(1.5, crate::theme::PIN_ENTITY);
    for (i, start) in corners.iter().enumerate() {
        if let Some(edge) = visible_edge(*start, corners[(i + 1) % 4], rect) {
            painter.line_segment(edge, stroke);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editor::test_session, scene::SceneData};

    #[test]
    fn reflection_plane_overlay_clips_crossing_edges() {
        let rect = Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let a = Vec4::new(-0.5, 0.0, -1.0, 1.0);
        let b = Vec4::new(0.5, 0.0, 1.0, 1.0);
        assert_eq!(
            visible_edge(a, b, rect),
            Some([egui::pos2(110.0, 70.0), egui::pos2(160.0, 70.0)])
        );
        assert!(visible_edge(a, a, rect).is_none());
    }

    #[test]
    fn reflection_plane_overlay_follows_selection_mode_and_visibility() {
        let mut world = World::from_scene(&SceneData::empty());
        let mut session = test_session();
        session.add_reflection_plane(&mut world, (0.0, 0.0));
        let idx = session.selected_group.unwrap();
        world.groups[idx].transform = glam::Mat4::from_scale_rotation_translation(
            Vec3::new(3.0, 0.75, -2.0),
            glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            Vec3::ZERO,
        );
        world.set_free_camera(Vec3::new(2.0, 3.0, 6.0), Vec3::ZERO);
        let ctx = egui::Context::default();
        let count = |world: &World, session: &EditorSession| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 360.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show(ui, world, session));
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::LineSegment { .. }))
                .count()
        };
        assert_eq!(count(&world, &session), 4);
        session.selected_group = None;
        assert_eq!(count(&world, &session), 0);
        session.selected_group = Some(idx);
        let id = world.groups[idx].id;
        world.set_editor_hidden(id, true);
        assert_eq!(count(&world, &session), 0);
        world.set_editor_hidden(id, false);
        world.groups[idx].reflection_plane.as_mut().unwrap().bounded = false;
        assert_eq!(count(&world, &session), 0);
    }
}
