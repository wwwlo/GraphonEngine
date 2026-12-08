//! Scene spline overlay + point authoring gizmos.
//!
//! Rendering happens before dock panels on the background layer. Point
//! interaction is a small late Area, matching transform/collider gizmos, so
//! editor panels remain authoritative for pointer input.

use super::*;
use crate::editor::gizmo::{push_drag_edit, snap, to_screen};

const POINT_HIT_PX: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplineHandle {
    Point(usize),
    In(usize),
    Out(usize),
}

impl SplineHandle {
    fn point(self) -> usize {
        match self {
            Self::Point(i) | Self::In(i) | Self::Out(i) => i,
        }
    }
}

pub(crate) struct SplineDrag {
    pub(crate) idx: usize,
    pub(crate) handle: SplineHandle,
    pub(crate) before: EntityValue,
    /// World-space endpoint at gesture start.
    pub(crate) world0: Vec3,
    /// Ray/drag-plane hit at capture time. Keeping this separately from
    /// world0 makes dragging relative and prevents a click-offset jump.
    pub(crate) hit0_world: Vec3,
    pub(crate) plane_normal: Vec3,
}

struct View {
    rect: egui::Rect,
    ppp: f32,
    w: f32,
    h: f32,
    vp: Mat4,
    eye: Vec3,
}

fn view(ctx: &egui::Context, world: &World) -> Option<View> {
    let ppp = ctx.pixels_per_point();
    let rect = ctx.input(|i| i.raw.screen_rect)?;
    let w = rect.width() * ppp;
    let h = rect.height() * ppp;
    if w <= 1.0 || h <= 1.0 {
        return None;
    }
    let (fov, near, far) = world.view_params();
    let (eye, view, proj) = world.camera(w / h, fov, near, far);
    Some(View {
        rect,
        ppp,
        w,
        h,
        vp: proj * view,
        eye,
    })
}

pub(crate) fn spline_overlay_ui(
    ctx: &egui::Context,
    world: &World,
    session: &EditorSession,
) {
    if world.playing {
        return;
    }
    let Some(view) = view(ctx, world) else {
        return;
    };
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(view.rect);

    for (gi, group) in world.groups.iter().enumerate() {
        if !world.visible_in_editor(group.id) {
            continue;
        }
        let Some(spline) = group.spline.as_ref() else {
            continue;
        };
        let selected = session.selected_group == Some(gi);
        let color = if selected {
            crate::theme::PIN_ENTITY
        } else {
            egui::Color32::from_rgba_unmultiplied(110, 190, 235, 150)
        };
        let stroke = egui::Stroke::new(if selected { 2.0 } else { 1.2 }, color);

        let segments = crate::spline::segment_count(spline);
        if segments > 0 {
            let count = (segments
                .saturating_mul(spline.samples_per_segment.clamp(4, 256) as usize))
                .clamp(8, 2048);
            let mut previous: Option<egui::Pos2> = None;
            for step in 0..=count {
                let u = step as f32 / count as f32;
                let screen = crate::spline::world_position_normalized(spline, group.transform, u)
                    .and_then(|position| to_screen(view.vp, view.w, view.h, position))
                    .map(|p| p / view.ppp);
                if let (Some(a), Some(b)) = (previous, screen) {
                    painter.line_segment([a, b], stroke);
                }
                previous = screen;
            }
        }

        if !selected {
            continue;
        }

        // Control points, runtime frame and Bezier handles are visible only
        // for the selected spline, keeping large levels readable.
        let frame_table = crate::spline::ArcLengthTable::build(spline, group.transform);
        let point_denominator = if spline.closed {
            spline.points.len()
        } else {
            spline.points.len().saturating_sub(1)
        };
        for (point_index, point) in spline.points.iter().enumerate() {
            let local = Vec3::from_array(point.position);
            let wp = group.transform.transform_point3(local);
            let Some(sp) = to_screen(view.vp, view.w, view.h, wp) else {
                continue;
            };
            let sp = sp / view.ppp;
            painter.circle_filled(sp, 4.0, crate::theme::PIN_ENTITY);
            painter.circle_stroke(
                sp,
                6.0,
                egui::Stroke::new(1.0, egui::Color32::WHITE),
            );

            let u = if point_denominator == 0 {
                0.0
            } else {
                point_index as f32 / point_denominator as f32
            };
            if let Some(sample) =
                frame_table.sample_normalized(spline, group.transform, u)
            {
                let axis_len = (0.55 * sample.scale.max(0.25)).min(3.0);
                for (dir, color) in [
                    (sample.tangent, crate::theme::PIN_ENTITY),
                    (sample.right, crate::theme::AXIS_X),
                    (sample.up, crate::theme::AXIS_Y),
                ] {
                    let end_world = sample.position + dir * axis_len;
                    if let Some(end) = to_screen(view.vp, view.w, view.h, end_world) {
                        painter.line_segment(
                            [sp, end / view.ppp],
                            egui::Stroke::new(1.3, color),
                        );
                    }
                }
            }

            if matches!(
                spline.interpolation,
                crate::scene::SplineInterpolation::Bezier
            ) {
                for handle in [point.in_handle, point.out_handle] {
                    let wh =
                        group.transform.transform_point3(local + Vec3::from_array(handle));
                    let Some(sh) = to_screen(view.vp, view.w, view.h, wh) else {
                        continue;
                    };
                    let sh = sh / view.ppp;
                    painter.line_segment(
                        [sp, sh],
                        egui::Stroke::new(1.0, egui::Color32::from_gray(170)),
                    );
                    painter.circle_filled(sh, 3.0, egui::Color32::from_gray(210));
                }
            }
        }
    }
}

fn hovered_handle(
    ctx: &egui::Context,
    world: &World,
    session: &EditorSession,
    view: &View,
) -> Option<(usize, SplineHandle, egui::Pos2)> {
    if let Some(drag) = session.spline_drag.as_ref() {
        let pointer = ctx.input(|i| i.pointer.latest_pos())?;
        return Some((
            drag.idx,
            drag.handle,
            egui::pos2(pointer.x * view.ppp, pointer.y * view.ppp),
        ));
    }
    if !matches!(session.tool, crate::editor::Tool::Select) {
        return None;
    }
    let gi = session.selected_group?;
    let group = world.groups.get(gi)?;
    if session.locked.contains(&group.id) || !world.visible_in_editor(group.id) {
        return None;
    }
    let spline = group.spline.as_ref()?;
    let pointer = ctx.input(|i| i.pointer.latest_pos())?;
    let pointer = egui::pos2(pointer.x * view.ppp, pointer.y * view.ppp);
    let mut best: Option<(f32, SplineHandle, egui::Pos2)> = None;
    let mut consider = |handle: SplineHandle, world_pos: Vec3| {
        let Some(screen) = to_screen(view.vp, view.w, view.h, world_pos) else {
            return;
        };
        let distance = pointer.distance(screen);
        if distance <= POINT_HIT_PX * view.ppp
            && best.is_none_or(|(old, _, _)| distance < old)
        {
            best = Some((distance, handle, screen));
        }
    };
    for (pi, point) in spline.points.iter().enumerate() {
        let local = Vec3::from_array(point.position);
        consider(
            SplineHandle::Point(pi),
            group.transform.transform_point3(local),
        );
        if matches!(
            spline.interpolation,
            crate::scene::SplineInterpolation::Bezier
        ) {
            consider(
                SplineHandle::In(pi),
                group
                    .transform
                    .transform_point3(local + Vec3::from_array(point.in_handle)),
            );
            consider(
                SplineHandle::Out(pi),
                group
                    .transform
                    .transform_point3(local + Vec3::from_array(point.out_handle)),
            );
        }
    }
    best.map(|(_, handle, screen)| (gi, handle, screen))
}

fn ray_plane_hit(
    ro: Vec3,
    rd: Vec3,
    plane_point: Vec3,
    plane_normal: Vec3,
) -> Option<Vec3> {
    let denominator = rd.dot(plane_normal);
    if denominator.abs() <= 1e-6 {
        return None;
    }
    let t = (plane_point - ro).dot(plane_normal) / denominator;
    (t > 0.0).then_some(ro + rd * t)
}

fn point_segment_distance(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= 1e-8 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn hovered_curve(
    ctx: &egui::Context,
    world: &World,
    session: &EditorSession,
    view: &View,
) -> Option<(usize, egui::Pos2)> {
    if !matches!(session.tool, crate::editor::Tool::Select) {
        return None;
    }
    let pointer = ctx.input(|i| i.pointer.latest_pos())?;
    let pointer_px = egui::pos2(pointer.x * view.ppp, pointer.y * view.ppp);
    let threshold = 7.0 * view.ppp;
    let mut best: Option<(f32, usize, egui::Pos2)> = None;

    for (gi, group) in world.groups.iter().enumerate() {
        if session.locked.contains(&group.id) || !world.visible_in_editor(group.id) {
            continue;
        }
        let Some(spline) = group.spline.as_ref() else {
            continue;
        };
        let segments = crate::spline::segment_count(spline);
        if segments == 0 {
            continue;
        }
        let count = (segments
            .saturating_mul(spline.samples_per_segment.clamp(4, 256) as usize))
            .clamp(8, 1024);
        let mut previous: Option<egui::Pos2> = None;
        for step in 0..=count {
            let u = step as f32 / count as f32;
            let current = crate::spline::world_position_normalized(spline, group.transform, u)
                .and_then(|position| to_screen(view.vp, view.w, view.h, position));
            if let (Some(a), Some(b)) = (previous, current) {
                let d = point_segment_distance(pointer_px, a, b);
                if d <= threshold && best.is_none_or(|(old, _, _)| d < old) {
                    // Visual trap follows the pointer rather than a sampled
                    // vertex, so selection feels continuous along the path.
                    best = Some((d, gi, pointer_px));
                }
            }
            previous = current;
        }
    }
    best.map(|(_, gi, p)| (gi, p))
}

/// Late point interaction. Drag plane faces the camera and is frozen at the
/// start of a gesture, so arbitrary rotated spline groups remain editable.
pub(crate) fn spline_interact_ui(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
) {
    if world.playing {
        session.spline_drag = None;
        return;
    }
    let Some(view) = view(ctx, world) else {
        return;
    };

    // Selected control points/Bezier handles win over the curve itself.
    let hit = hovered_handle(ctx, world, session, &view);
    if hit.is_none() {
        let Some((gi, projected)) = hovered_curve(ctx, world, session, &view) else {
            return;
        };
        let center = projected / view.ppp;
        let trap = egui::Rect::from_center_size(center, egui::vec2(24.0, 24.0));
        egui::Area::new(egui::Id::new("editor_spline_curve_pick"))
            .order(egui::Order::Middle)
            .fixed_pos(trap.min)
            .show(ctx, |ui| {
                let (_, response) =
                    ui.allocate_exact_size(trap.size(), egui::Sense::click());
                if response.clicked() {
                    session.select_entity_slot(world, EntitySlot::Group(gi));
                    session.extra_selected.clear();
                }
                if response.hovered() {
                    response.on_hover_text("Spline: выбрать");
                }
            });
        return;
    }
    let (gi, handle, projected) = hit.expect("проверено выше");

    let center = ctx
        .input(|i| i.pointer.latest_pos())
        .unwrap_or(projected / view.ppp);
    let trap = egui::Rect::from_center_size(center, egui::vec2(30.0, 30.0));

    egui::Area::new(egui::Id::new("editor_spline_drag"))
        .order(egui::Order::Middle)
        .fixed_pos(trap.min)
        .show(ctx, |ui| {
            let (_, response) =
                ui.allocate_exact_size(trap.size(), egui::Sense::click_and_drag());

            if response.clicked() {
                session.select_entity_slot(world, EntitySlot::Group(gi));
            }

            if response.drag_started() {
                let Some(before) = world.get_entity(EntitySlot::Group(gi)) else {
                    return;
                };
                let Some(group) = world.groups.get(gi) else {
                    return;
                };
                let Some(point) = group
                    .spline
                    .as_ref()
                    .and_then(|spline| spline.points.get(handle.point()))
                else {
                    return;
                };
                let local = Vec3::from_array(point.position)
                    + match handle {
                        SplineHandle::Point(_) => Vec3::ZERO,
                        SplineHandle::In(_) => Vec3::from_array(point.in_handle),
                        SplineHandle::Out(_) => Vec3::from_array(point.out_handle),
                    };
                let world0 = group.transform.transform_point3(local);
                let mut plane_normal = (view.eye - world0).normalize_or_zero();
                if plane_normal.length_squared() < 0.5 {
                    plane_normal = Vec3::Z;
                }
                let hit0_world = ctx
                    .input(|i| i.pointer.latest_pos())
                    .and_then(|pointer| {
                        let (fov, near, far) = world.view_params();
                        let (ro, rd) = world.screen_ray(
                            (pointer.x * view.ppp, pointer.y * view.ppp),
                            (view.w as u32, view.h as u32),
                            fov,
                            near,
                            far,
                        );
                        ray_plane_hit(ro, rd, world0, plane_normal)
                    })
                    .unwrap_or(world0);
                session.spline_drag = Some(SplineDrag {
                    idx: gi,
                    handle,
                    before,
                    world0,
                    hit0_world,
                    plane_normal,
                });
            }

            if response.dragged() {
                let Some(pointer) = ctx.input(|i| i.pointer.latest_pos()) else {
                    return;
                };
                let Some(drag) = session.spline_drag.as_ref() else {
                    return;
                };
                let idx = drag.idx;
                let handle = drag.handle;
                let world0 = drag.world0;
                let hit0_world = drag.hit0_world;
                let plane_normal = drag.plane_normal;
                let ctrl = ctx.input(|i| i.modifiers.ctrl);
                let grid_step = session.grid_step;
                let point = (pointer.x * view.ppp, pointer.y * view.ppp);
                let (fov, near, far) = world.view_params();
                let (ro, rd) =
                    world.screen_ray(point, (view.w as u32, view.h as u32), fov, near, far);
                if let Some(hit) = ray_plane_hit(ro, rd, world0, plane_normal) {
                    let delta = hit - hit0_world;
                    let delta = Vec3::new(
                        snap(delta.x, ctrl, grid_step),
                        snap(delta.y, ctrl, grid_step),
                        snap(delta.z, ctrl, grid_step),
                    );
                    let target_world = world0 + delta;
                    let mut changed = false;
                    if let Some(group) = world.groups.get_mut(idx) {
                        if group.transform.determinant().abs() <= 1e-8 {
                            return;
                        }
                        let local_from_world = group.transform.inverse();
                        let local_hit = local_from_world.transform_point3(target_world);
                        if !local_hit.is_finite() {
                            return;
                        }
                        if let Some(spline) = group.spline.as_mut() {
                            if let Some(control) = spline.points.get_mut(handle.point()) {
                                match handle {
                                    SplineHandle::Point(_) => {
                                        control.position = local_hit.to_array();
                                    }
                                    SplineHandle::In(_) => {
                                        control.in_handle =
                                            (local_hit - Vec3::from_array(control.position))
                                                .to_array();
                                    }
                                    SplineHandle::Out(_) => {
                                        control.out_handle =
                                            (local_hit - Vec3::from_array(control.position))
                                                .to_array();
                                    }
                                }
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        world.touch();
                    }
                }
            }

            if response.drag_stopped() {
                if let Some(drag) = session.spline_drag.take() {
                    push_drag_edit(
                        session,
                        world,
                        EntitySlot::Group(drag.idx),
                        drag.before,
                    );
                }
            }

            if response.hovered() && session.spline_drag.is_none() {
                response.on_hover_text(match handle {
                    SplineHandle::Point(_) => "Spline point: drag — перемещение; Ctrl — сетка",
                    SplineHandle::In(_) => "Bezier handle in: drag; Ctrl — сетка",
                    SplineHandle::Out(_) => "Bezier handle out: drag; Ctrl — сетка",
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_plane_hit_is_relative_drag_basis() {
        let plane_point = Vec3::new(1.0, 2.0, 3.0);
        let hit = ray_plane_hit(
            Vec3::new(1.0, 2.0, 10.0),
            -Vec3::Z,
            plane_point,
            Vec3::Z,
        )
        .unwrap();
        assert!(hit.abs_diff_eq(plane_point, 1e-6));
        assert!(ray_plane_hit(Vec3::ZERO, Vec3::X, plane_point, Vec3::Z).is_none());
    }

    #[test]
    fn point_segment_hit_distance_is_stable() {
        let a = egui::pos2(0.0, 0.0);
        let b = egui::pos2(10.0, 0.0);
        assert!((point_segment_distance(egui::pos2(5.0, 3.0), a, b) - 3.0).abs() < 1e-6);
        assert!((point_segment_distance(egui::pos2(-2.0, 0.0), a, b) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn spline_overlay_emits_curve_for_selected_group() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.groups.push(GroupNode {
            id: 7001,
            name: "Spline".into(),
            spline: Some(crate::scene::SceneSpline::default()),
            ..Default::default()
        });
        world.set_free_camera(Vec3::new(3.0, 5.0, 10.0), Vec3::new(3.0, 0.0, 0.0));
        let mut session = crate::editor::test_session();
        session.selected_group = Some(0);
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        let mut output = ctx.run_ui(raw, |ctx| spline_overlay_ui(ctx, &world, &session));
        output.textures_delta.clear();
        assert!(
            !output.shapes.is_empty(),
            "spline overlay should emit visible geometry"
        );
    }
}
