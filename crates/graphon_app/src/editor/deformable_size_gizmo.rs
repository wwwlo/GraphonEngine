//! Interactive wind-volume size gizmos for authored deformables.
//! Positions are in owner-local metres; size is written to the serialized
//! scene component with a single undo entry per drag.
use super::*;
use crate::deformable_assets::SceneDeformableComponents;

#[derive(Clone)]
struct Drag {
    entity: u64,
    volume: usize,
    axis: usize,
    side: f32,
    start_extent: f32,
    start_pointer: egui::Pos2,
    screen_axis: egui::Vec2,
    pixels_per_local_metre: f32,
    before: SceneDeformableComponents,
}
fn drag_id() -> egui::Id {
    egui::Id::new("deformable_size_gizmo_drag")
}

fn setup(
    world: &World,
    session: &EditorSession,
    ctx: &egui::Context,
) -> Option<(u64, Mat4, Mat4, f32, f32, f32)> {
    if world.playing {
        return None;
    }
    let entity = session.anchor_id(world)?;
    let source = world.deformable_scene.get(&entity)?;
    if source.wind_volumes.is_empty() {
        return None;
    }
    let model = world
        .instances
        .iter()
        .find(|o| o.id == entity)
        .map(|o| o.instance.transform)
        .or_else(|| {
            world
                .groups
                .iter()
                .find(|g| g.id == entity)
                .map(|g| g.transform)
        })?;
    let screen = ctx.input(|i| i.raw.screen_rect)?;
    let ppp = ctx.pixels_per_point();
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    if w < 1. || h < 1. {
        return None;
    }
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    Some((entity, model, proj * view, w, h, ppp))
}

fn handles(
    world: &World,
    entity: u64,
    model: Mat4,
    vp: Mat4,
    w: f32,
    h: f32,
) -> Vec<(usize, usize, f32, egui::Pos2, egui::Vec2, f32)> {
    let mut result = Vec::new();
    let Some(component) = world.deformable_scene.get(&entity) else {
        return result;
    };
    let center = model.transform_point3(Vec3::ZERO);
    let Some(center_screen) = to_screen(vp, w, h, center) else {
        return result;
    };
    for (volume, wind) in component.wind_volumes.iter().enumerate() {
        for axis in 0..3 {
            let axis_world = model.transform_vector3(Vec3::from_array([
                if axis == 0 { 1. } else { 0. },
                if axis == 1 { 1. } else { 0. },
                if axis == 2 { 1. } else { 0. },
            ]));
            let Some(unit_screen) = to_screen(vp, w, h, center + axis_world) else {
                continue;
            };
            let delta = unit_screen - center_screen;
            let pixels_per_local_metre = delta.length();
            if pixels_per_local_metre < 1. {
                continue;
            }
            for side in [-1., 1.] {
                let half = wind.half_extents[axis];
                let pos = center_screen + delta * half * side;
                result.push((
                    volume,
                    axis,
                    side,
                    pos,
                    delta / pixels_per_local_metre,
                    pixels_per_local_metre,
                ));
            }
        }
    }
    result
}

pub(super) fn overlay(ctx: &egui::Context, world: &World, session: &EditorSession) {
    let Some((entity, model, vp, w, h, ppp)) = setup(world, session, ctx) else {
        return;
    };
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    if let Some(rect) = ctx.input(|i| i.raw.screen_rect) {
        painter.set_clip_rect(rect);
    }
    for (_, axis, side, point, _, _) in handles(world, entity, model, vp, w, h) {
        let color = [
            egui::Color32::from_rgb(240, 110, 110),
            egui::Color32::from_rgb(130, 216, 130),
            egui::Color32::from_rgb(125, 170, 248),
        ][axis];
        let pos = point / ppp;
        painter.rect_filled(
            egui::Rect::from_center_size(pos, egui::vec2(9., 9.)),
            1.5,
            color,
        );
        painter.text(
            pos + egui::vec2(7., -8.),
            egui::Align2::LEFT_BOTTOM,
            format!(
                "{}{}",
                ["X", "Y", "Z"][axis],
                if side < 0. { "−" } else { "+" }
            ),
            egui::FontId::proportional(11.),
            color,
        );
    }
}

pub(super) fn interact(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    if crate::editor::deformable_pin_paint::active(ctx, world, session) {
        return;
    }
    let Some((entity, model, vp, w, h, ppp)) = setup(world, session, ctx) else {
        return;
    };
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let ongoing = ctx.data(|d| d.get_temp::<Drag>(drag_id()));
    let hovered = pointer.and_then(|cursor| {
        handles(world, entity, model, vp, w, h)
            .into_iter()
            .filter(|(_, _, _, pos, _, _)| (cursor - *pos / ppp).length() <= 13.)
            .min_by(|a, b| {
                (cursor - a.3 / ppp)
                    .length_sq()
                    .total_cmp(&(cursor - b.3 / ppp).length_sq())
            })
    });
    let candidate = hovered
        .as_ref()
        .map(|h| h.3 / ppp)
        .or_else(|| ongoing.as_ref().map(|drag| drag.start_pointer));
    let Some(candidate) = candidate else {
        return;
    };
    let trap = egui::Rect::from_center_size(candidate, egui::vec2(30., 30.));
    egui::Area::new(egui::Id::new("deformable_size_gizmo"))
        .order(egui::Order::Middle)
        .fixed_pos(trap.min)
        .show(ctx, |ui| {
            let (_, response) = ui.allocate_exact_size(trap.size(), egui::Sense::drag());
            if response.drag_started() {
                if let Some((volume, axis, side, _, dir, rate)) = hovered {
                    let before = world.deformable_scene[&entity].clone();
                    let drag = Drag {
                        entity,
                        volume,
                        axis,
                        side,
                        start_extent: before.wind_volumes[volume].half_extents[axis],
                        start_pointer: pointer.unwrap_or(candidate),
                        screen_axis: dir,
                        pixels_per_local_metre: rate,
                        before,
                    };
                    ctx.data_mut(|d| d.insert_temp(drag_id(), drag));
                }
            }
            if response.dragged() {
                if let (Some(drag), Some(cursor)) =
                    (ctx.data(|d| d.get_temp::<Drag>(drag_id())), pointer)
                {
                    if drag.entity == entity {
                        let shift = ctx.input(|i| i.modifiers.shift);
                        let px_delta = (cursor - drag.start_pointer).dot(drag.screen_axis);
                        let mut extent = (drag.start_extent
                            + px_delta * ppp * drag.side / drag.pixels_per_local_metre)
                            .clamp(0.001, 1.0e6);
                        if shift {
                            extent = (extent * 10.).round() / 10.;
                            extent = extent.max(0.001);
                        }
                        if let Some(component) = world.deformable_scene.get_mut(&entity) {
                            if let Some(volume) = component.wind_volumes.get_mut(drag.volume) {
                                if volume.half_extents[drag.axis] != extent {
                                    volume.half_extents[drag.axis] = extent;
                                    world.touch();
                                }
                            }
                        }
                    }
                }
            }
            if response.drag_stopped() {
                let previous = ctx.data_mut(|d| {
                    let value = d.get_temp::<Drag>(drag_id());
                    d.remove::<Drag>(drag_id());
                    value
                });
                if let Some(drag) = previous {
                    if let Some(after) = world.deformable_scene.get(&drag.entity).cloned() {
                        if after != drag.before {
                            session.push(Command::DeformableEdit {
                                entity: drag.entity,
                                before: Some(drag.before),
                                after: Some(after),
                            });
                            world.touch();
                        }
                    }
                }
            }
        });
}
