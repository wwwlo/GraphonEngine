//! Viewport pin painter for cloth simulation vertices.
//! All edits target the serialized .ges component, not GPU readback or
//! a high-resolution render-vertex index (which may differ after fracture).
use super::*;
use crate::deformable_assets::{load_source_asset, SceneDeformableComponents};

fn mode_id(entity: u64) -> egui::Id {
    egui::Id::new(("deformable_pin_paint", entity))
}
fn radius_id(entity: u64) -> egui::Id {
    egui::Id::new(("deformable_pin_radius", entity))
}
fn stroke_id(entity: u64) -> egui::Id {
    egui::Id::new(("deformable_pin_stroke", entity))
}

pub(super) fn active(ctx: &egui::Context, world: &World, session: &EditorSession) -> bool {
    let Some(entity) = session.anchor_id(world) else {
        return false;
    };
    if world.playing
        || world
            .deformable_scene
            .get(&entity)
            .is_none_or(|c| c.cloth.is_none())
    {
        return false;
    }
    ctx.data(|d| d.get_temp::<bool>(mode_id(entity)).unwrap_or(false))
}

pub(super) fn controls(ui: &mut egui::Ui, entity: u64) {
    let mode = mode_id(entity);
    let radius = radius_id(entity);
    let mut enabled = ui.ctx().data(|d| d.get_temp::<bool>(mode).unwrap_or(false));
    if ui
        .checkbox(&mut enabled, "Paint physics pins in viewport")
        .changed()
    {
        ui.ctx().data_mut(|d| d.insert_temp(mode, enabled));
    }
    if enabled {
        let mut size = ui.ctx().data(|d| d.get_temp::<f32>(radius).unwrap_or(18.));
        if ui
            .add(egui::Slider::new(&mut size, 4.0..=96.0).text("Brush radius (px)"))
            .changed()
        {
            ui.ctx().data_mut(|d| d.insert_temp(radius, size));
        }
        ui.small("ЛКМ: закрепить вершины симуляции. Shift+ЛКМ: снять. Esc: выключить.");
    }
}

pub(super) fn viewport_ui(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    if !active(ctx, world, session) {
        return;
    }
    let Some(entity) = session.anchor_id(world) else {
        return;
    };
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        ctx.data_mut(|d| d.insert_temp(mode_id(entity), false));
        return;
    }
    let Some(component) = world.deformable_scene.get(&entity) else {
        return;
    };
    let Some(reference) = component.asset.as_ref() else {
        return;
    };
    let Some(object) = world.instances.iter().find(|o| o.id == entity) else {
        return;
    };
    let model = object.instance.transform;
    // Load only while the pin paint tool is active. Always use actual
    // low-poly source physics vertices, never visual mesh vertex IDs.
    let Ok(source) = load_source_asset(reference, &world.assets) else {
        return;
    };
    let vertices = &source.mesh.rest_positions;
    if vertices.is_empty() {
        return;
    }
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    let (w, h) = (screen.width() * ppp, screen.height() * ppp);
    if w <= 0. || h <= 0. {
        return;
    }
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let radius = ctx.data(|d| d.get_temp::<f32>(radius_id(entity)).unwrap_or(18.));
    let painted = component
        .pin_vertices
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut selected = Vec::<u32>::new();
    for (index, &v) in vertices.iter().enumerate() {
        let world_pos = model.transform_point3(Vec3::from_array(v));
        let Some(pixel) = to_screen(vp, w, h, world_pos) else {
            continue;
        };
        let pos = pixel / ppp;
        if painted.contains(&(index as u32)) {
            painter.circle_filled(pos, 3., egui::Color32::from_rgb(255, 195, 82));
        }
        if let Some(cursor) = pointer {
            if pos.distance(cursor) <= radius {
                selected.push(index as u32);
                painter.circle_stroke(
                    pos,
                    4.,
                    egui::Stroke::new(1., egui::Color32::from_rgb(255, 234, 160)),
                );
            }
        }
    }
    if let Some(cursor) = pointer {
        painter.circle_stroke(
            cursor,
            radius,
            egui::Stroke::new(1.5, egui::Color32::from_rgb(255, 195, 82)),
        );
    }
    let (down, released, erase) = ctx.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.modifiers.shift,
        )
    });
    let under_panel = pointer.is_none_or(|pos| session.ui_rects.iter().any(|r| r.contains(pos)));
    let id = stroke_id(entity);
    if down && !under_panel && !selected.is_empty() {
        let started = ctx.data(|d| d.get_temp::<SceneDeformableComponents>(id).is_some());
        if !started {
            let before = world.deformable_scene[&entity].clone();
            ctx.data_mut(|d| d.insert_temp(id, before));
        }
        let current = world
            .deformable_scene
            .get_mut(&entity)
            .expect("painted deformable exists");
        let mut changed = false;
        for vertex in selected {
            // Animated pins/attachments already have explicit ownership.
            if !erase
                && (current.attachments.iter().any(|a| a.vertex == vertex)
                    || current.animation.as_ref().is_some_and(|a| {
                        a.pins.iter().any(|p| p.vertex == vertex)
                            || a.hair_roots.iter().any(|r| r.vertex == vertex)
                    }))
            {
                continue;
            }
            if erase {
                let old = current.pin_vertices.len();
                current.pin_vertices.retain(|v| *v != vertex);
                changed |= old != current.pin_vertices.len();
            } else if !current.pin_vertices.contains(&vertex) {
                current.pin_vertices.push(vertex);
                changed = true;
            }
        }
        if changed {
            current.pin_vertices.sort_unstable();
            world.touch();
        }
    }
    if released || !down {
        let before = ctx.data_mut(|d| {
            let previous = d.get_temp::<SceneDeformableComponents>(id);
            d.remove::<SceneDeformableComponents>(id);
            previous
        });
        if let (Some(before), Some(after)) = (before, world.deformable_scene.get(&entity)) {
            if before != *after {
                session.push(Command::DeformableEdit {
                    entity,
                    before: Some(before),
                    after: Some(after.clone()),
                });
                world.touch();
            }
        }
    }
}
