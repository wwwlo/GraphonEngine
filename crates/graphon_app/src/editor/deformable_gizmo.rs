//! Stage 24 interactive authoring: drag wind-volume half extents, select
//! physical attachment vertices and paint weighted Animator pins in the
//! viewport. All edits are scene-authoring data and one undo per gesture.
use super::*;
use crate::deformable_assets::{load_source_asset, SceneDeformableComponents};
use graphon_deform::animation::{BoneInfluence, BonePin};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeformablePaintMode {
    Off,
    Paint,
    Erase,
    PickAttachment(usize),
}
#[derive(Clone, Debug)]
pub(crate) struct DeformablePaintSettings {
    pub mode: DeformablePaintMode,
    pub bone: String,
    pub radius_px: f32,
    pub blend: f32,
}
impl Default for DeformablePaintSettings {
    fn default() -> Self {
        Self {
            mode: DeformablePaintMode::Off,
            bone: String::new(),
            radius_px: 24.0,
            blend: 1.0,
        }
    }
}
pub(crate) fn deformable_paint_id(entity: u64) -> egui::Id {
    egui::Id::new(("deformable_vertex_paint", entity))
}
pub(crate) fn start_attachment_picker(ctx: &egui::Context, entity: u64, index: usize) {
    let id = deformable_paint_id(entity);
    let mut settings = ctx
        .data(|d| d.get_temp::<DeformablePaintSettings>(id))
        .unwrap_or_default();
    settings.mode = DeformablePaintMode::PickAttachment(index);
    ctx.data_mut(|d| d.insert_temp(id, settings));
}

pub(crate) fn deformable_paint_controls(
    ui: &mut egui::Ui,
    world: &World,
    entity: u64,
    components: &SceneDeformableComponents,
) {
    if !components.has_simulator() {
        return;
    }
    let id = deformable_paint_id(entity);
    let mut settings = ui
        .ctx()
        .data(|d| d.get_temp::<DeformablePaintSettings>(id))
        .unwrap_or_default();
    ui.collapsing("Viewport pin painting / vertex gizmos", |ui| {
        ui.small(
            "Alt + ЛКМ: мазок / выбор вершины. Alt + Shift + ЛКМ: изменение размера Wind Volume.",
        );
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut settings.mode, DeformablePaintMode::Off, "Off");
            if components.animation.is_some() {
                ui.selectable_value(&mut settings.mode, DeformablePaintMode::Paint, "Paint");
                ui.selectable_value(&mut settings.mode, DeformablePaintMode::Erase, "Erase");
            }
        });
        if let Some(binding) = components.animation.as_ref() {
            if let Some(actor) = world
                .instances
                .iter()
                .find(|o| o.id == binding.target_entity)
            {
                if let Some(skin) = world.meshes.skin_of(actor.instance.mesh) {
                    if settings.bone.is_empty() || !skin.skeleton.names.contains(&settings.bone) {
                        settings.bone = skin.skeleton.names.first().cloned().unwrap_or_default();
                    }
                    egui::ComboBox::from_id_salt(("pin_paint_bone", entity))
                        .selected_text(&settings.bone)
                        .show_ui(ui, |ui| {
                            for name in &skin.skeleton.names {
                                ui.selectable_value(&mut settings.bone, name.clone(), name);
                            }
                        });
                }
            }
        }
        ui.add(egui::Slider::new(&mut settings.radius_px, 4.0..=96.0).text("Brush px"));
        ui.add(egui::Slider::new(&mut settings.blend, 0.01..=1.0).text("Skin blend"));
    });
    ui.ctx().data_mut(|d| d.insert_temp(id, settings));
}

#[derive(Clone)]
struct CachedSource {
    key: String,
    rest: Vec<[f32; 3]>,
}
fn source_positions(
    ctx: &egui::Context,
    world: &World,
    entity: u64,
    components: &SceneDeformableComponents,
) -> Option<Vec<[f32; 3]>> {
    let asset = components.asset.as_ref()?;
    let key = format!("{}:{}", asset.uid, asset.path);
    let id = egui::Id::new(("deformable_authoring_rest_cache", entity));
    if let Some(cache) = ctx.data(|d| d.get_temp::<CachedSource>(id)) {
        if cache.key == key {
            return Some(cache.rest);
        }
    }
    let rest = load_source_asset(asset, &world.assets)
        .ok()?
        .mesh
        .rest_positions;
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            CachedSource {
                key,
                rest: rest.clone(),
            },
        )
    });
    Some(rest)
}
fn owner_transform(world: &World, id: u64) -> Option<glam::Mat4> {
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .map(|o| o.instance.transform)
        .or_else(|| {
            world
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.transform)
        })
}
fn project(vp: glam::Mat4, w: f32, h: f32, ppp: f32, world: glam::Vec3) -> Option<egui::Pos2> {
    to_screen(vp, w, h, world).map(|pos| pos / ppp)
}
fn viewport(ctx: &egui::Context, world: &World) -> Option<(glam::Mat4, f32, f32, f32, egui::Rect)> {
    let rect = ctx.input(|i| i.raw.screen_rect)?;
    let ppp = ctx.pixels_per_point();
    let w = rect.width() * ppp;
    let h = rect.height() * ppp;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    Some((proj * view, w, h, ppp, rect))
}

fn paint_pin(
    components: &mut SceneDeformableComponents,
    vertex: u32,
    bone: &str,
    offset: [f32; 3],
    blend: f32,
    erase: bool,
) -> bool {
    let Some(binding) = components.animation.as_mut() else {
        return false;
    };
    if erase {
        let before = binding.pins.len();
        binding.pins.retain(|p| p.vertex != vertex);
        return binding.pins.len() != before;
    }
    if bone.is_empty()
        || !blend.is_finite()
        || !(0.0..=1.0).contains(&blend)
        || blend <= 0.0
        || offset.iter().any(|v| !v.is_finite())
        || components.attachments.iter().any(|p| p.vertex == vertex)
        || binding.hair_roots.iter().any(|r| r.vertex == vertex)
    {
        return false;
    }
    let pin = BonePin {
        vertex,
        blend,
        influences: vec![BoneInfluence {
            bone: bone.to_owned(),
            offset,
            weight: 1.0,
        }],
    };
    if let Some(old) = binding.pins.iter_mut().find(|p| p.vertex == vertex) {
        if *old == pin {
            return false;
        }
        *old = pin;
    } else {
        binding.pins.push(pin);
    }
    true
}

#[derive(Clone)]
struct PaintStroke {
    entity: u64,
    before: SceneDeformableComponents,
}
#[derive(Clone)]
struct WindDrag {
    entity: u64,
    wind: usize,
    axis: usize,
    before: SceneDeformableComponents,
    start: egui::Pos2,
    axis_screen: egui::Vec2,
    pixels_per_unit: f32,
    original: f32,
}

fn finish_edit(
    world: &mut World,
    session: &mut EditorSession,
    entity: u64,
    before: SceneDeformableComponents,
) {
    let Some(after) = world.deformable_scene.get(&entity).cloned() else {
        return;
    };
    if after == before {
        return;
    }
    if let Err(error) = after.validate() {
        log::warn!("invalid viewport deformable authoring edit: {error}");
        world.deformable_scene.insert(entity, before);
        return;
    }
    session.push(Command::DeformableEdit {
        entity,
        before: Some(before),
        after: Some(after),
    });
    world.touch();
}

/// Early overlay, below all editor panels. Source vertices are cached and
/// only requested while a tool is enabled; no per-frame .gdf file reads.
pub(crate) fn deformable_authoring_overlay_ui(
    ctx: &egui::Context,
    world: &World,
    session: &EditorSession,
) {
    if world.playing {
        return;
    }
    let Some(entity) = session.anchor_id(world) else {
        return;
    };
    let Some(components) = world.deformable_scene.get(&entity) else {
        return;
    };
    let Some(model) = owner_transform(world, entity) else {
        return;
    };
    let Some((vp, w, h, ppp, rect)) = viewport(ctx, world) else {
        return;
    };
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(rect);
    // Wind handles represent *local* half-extents, including owner rotation
    // and nonuniform scale, rather than a world-space size approximation.
    for (wind_id, wind) in components.wind_volumes.iter().enumerate() {
        let center = model.transform_point3(glam::Vec3::ZERO);
        for axis in 0..3 {
            let mut local = glam::Vec3::ZERO;
            local[axis] = wind.half_extents[axis];
            let end = model.transform_point3(local);
            if let (Some(a), Some(b)) =
                (project(vp, w, h, ppp, center), project(vp, w, h, ppp, end))
            {
                painter.line_segment([a, b], egui::Stroke::new(1.5, crate::theme::AXIS_X));
                painter.circle_filled(
                    b,
                    5.0,
                    match axis {
                        0 => crate::theme::AXIS_X,
                        1 => crate::theme::AXIS_Y,
                        _ => crate::theme::AXIS_Z,
                    },
                );
                painter.text(
                    b + egui::vec2(7.0, -6.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!("W{}:{}", wind_id, ["X", "Y", "Z"][axis]),
                    egui::FontId::proportional(10.0),
                    egui::Color32::WHITE,
                );
            }
        }
    }
    let settings = ctx
        .data(|d| d.get_temp::<DeformablePaintSettings>(deformable_paint_id(entity)))
        .unwrap_or_default();
    if settings.mode == DeformablePaintMode::Off {
        return;
    }
    let Some(points) = source_positions(ctx, world, entity, components) else {
        return;
    };
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    if let Some(p) = pointer {
        painter.circle_stroke(
            p,
            settings.radius_px,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(255, 190, 80)),
        );
    }
    let mut drawn = 0usize;
    for (index, point) in points.iter().enumerate() {
        // Keep thousands of offscreen vertices from exhausting the UI draw list.
        let world_pos = model.transform_point3(glam::Vec3::from_array(*point));
        let Some(screen) = project(vp, w, h, ppp, world_pos) else {
            continue;
        };
        if !rect.contains(screen) {
            continue;
        }
        if pointer.is_some_and(|p| p.distance(screen) <= settings.radius_px) {
            painter.circle_filled(screen, 3.0, egui::Color32::YELLOW);
            painter.text(
                screen + egui::vec2(5.0, -4.0),
                egui::Align2::LEFT_BOTTOM,
                index.to_string(),
                egui::FontId::proportional(10.0),
                egui::Color32::YELLOW,
            );
            drawn += 1;
            if drawn >= 256 {
                break;
            }
        }
    }
}

/// Late interaction after dock panes: Alt+LMB paints/picks vertices;
/// Alt+Shift+LMB drags a Wind Volume handle. A complete gesture is one Undo.
pub(crate) fn deformable_authoring_interact_ui(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
) {
    let stroke_key = egui::Id::new("deformable_authoring_stroke");
    let wind_key = egui::Id::new("deformable_authoring_wind_drag");
    let mut stroke = ctx
        .data(|d| d.get_temp::<Option<PaintStroke>>(stroke_key))
        .flatten();
    let mut drag = ctx
        .data(|d| d.get_temp::<Option<WindDrag>>(wind_key))
        .flatten();
    if world.playing {
        ctx.data_mut(|d| {
            d.insert_temp(stroke_key, None::<PaintStroke>);
            d.insert_temp(wind_key, None::<WindDrag>);
        });
        return;
    }
    let (pressed, down, released, alt, shift, pointer) = ctx.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.modifiers.alt,
            i.modifiers.shift,
            i.pointer.interact_pos(),
        )
    });
    let Some((vp, w, h, ppp, rect)) = viewport(ctx, world) else {
        return;
    };
    if let Some(active) = drag.take() {
        if down {
            if let Some(p) = pointer {
                let pixels = (p - active.start).dot(active.axis_screen);
                let half_extent = (active.original + pixels / active.pixels_per_unit).max(0.001);
                if let Some(components) = world.deformable_scene.get_mut(&active.entity) {
                    if let Some(wind) = components.wind_volumes.get_mut(active.wind) {
                        if wind.half_extents[active.axis] != half_extent {
                            wind.half_extents[active.axis] = half_extent;
                            world.touch();
                        }
                    }
                }
            }
            drag = Some(active);
        } else {
            finish_edit(world, session, active.entity, active.before);
        }
    } else if let Some(active) = stroke.take() {
        if !down || released {
            finish_edit(world, session, active.entity, active.before);
        } else {
            stroke = Some(active);
        }
    }
    // The full-screen egui root is not an editor window: block gestures
    // only over actual floating panes/popups, not over the scene viewport.
    let over_windows = pointer.is_some_and(|p| pointer_over_egui_area_for_dnd(ctx, p));
    if !down || !alt || !pressed || over_windows {
        // Continue a painting stroke below only if the button remains down.
    } else if let (Some(entity), Some(p)) = (session.anchor_id(world), pointer) {
        let settings = ctx
            .data(|d| d.get_temp::<DeformablePaintSettings>(deformable_paint_id(entity)))
            .unwrap_or_default();
        let model = owner_transform(world, entity);
        if shift {
            if let (Some(model), Some(components)) = (model, world.deformable_scene.get(&entity)) {
                let mut best: Option<(f32, WindDrag)> = None;
                for (wind_id, wind) in components.wind_volumes.iter().enumerate() {
                    let center = model.transform_point3(glam::Vec3::ZERO);
                    for axis in 0..3 {
                        let mut local = glam::Vec3::ZERO;
                        local[axis] = wind.half_extents[axis];
                        let end = model.transform_point3(local);
                        if let (Some(c), Some(e)) =
                            (project(vp, w, h, ppp, center), project(vp, w, h, ppp, end))
                        {
                            let delta = e - c;
                            let px = delta.length() / wind.half_extents[axis];
                            let distance = p.distance(e);
                            if px > 1e-3
                                && distance <= 12.0
                                && best.as_ref().is_none_or(|(d, _)| distance < *d)
                            {
                                best = Some((
                                    distance,
                                    WindDrag {
                                        entity,
                                        wind: wind_id,
                                        axis,
                                        before: components.clone(),
                                        start: p,
                                        axis_screen: delta / delta.length(),
                                        pixels_per_unit: px,
                                        original: wind.half_extents[axis],
                                    },
                                ));
                            }
                        }
                    }
                }
                drag = best.map(|(_, drag)| drag);
            }
        } else if settings.mode != DeformablePaintMode::Off {
            if let (Some(model), Some(components)) =
                (model, world.deformable_scene.get(&entity).cloned())
            {
                if let Some(points) = source_positions(ctx, world, entity, &components) {
                    let nearest = points
                        .iter()
                        .enumerate()
                        .filter_map(|(i, point)| {
                            let pos = model.transform_point3(glam::Vec3::from_array(*point));
                            let screen = project(vp, w, h, ppp, pos)?;
                            rect.contains(screen)
                                .then_some((i as u32, p.distance(screen)))
                        })
                        .filter(|(_, dist)| *dist <= settings.radius_px)
                        .min_by(|a, b| a.1.total_cmp(&b.1));
                    if let DeformablePaintMode::PickAttachment(index) = settings.mode {
                        if let Some((vertex, _)) = nearest {
                            let mut after = components.clone();
                            let occupied = after
                                .attachments
                                .iter()
                                .enumerate()
                                .any(|(i, a)| i != index && a.vertex == vertex)
                                || after.animation.as_ref().is_some_and(|a| {
                                    a.pins.iter().any(|p| p.vertex == vertex)
                                        || a.hair_roots.iter().any(|r| r.vertex == vertex)
                                });
                            if !occupied {
                                if let Some(attach) = after.attachments.get_mut(index) {
                                    attach.vertex = vertex;
                                    world.deformable_scene.insert(entity, after);
                                    finish_edit(world, session, entity, components);
                                }
                            }
                        }
                        let mut settings = settings;
                        settings.mode = DeformablePaintMode::Off;
                        ctx.data_mut(|d| d.insert_temp(deformable_paint_id(entity), settings));
                    } else if nearest.is_some() {
                        stroke = Some(PaintStroke {
                            entity,
                            before: components,
                        });
                    }
                }
            }
        }
    }

    // Stamp the active paint/erase stroke each frame along the pointer path.
    if down {
        if let (Some(active), Some(p)) = (&stroke, pointer) {
            let entity = active.entity;
            let settings = ctx
                .data(|d| d.get_temp::<DeformablePaintSettings>(deformable_paint_id(entity)))
                .unwrap_or_default();
            if matches!(
                settings.mode,
                DeformablePaintMode::Paint | DeformablePaintMode::Erase
            ) {
                let Some(before) = world.deformable_scene.get(&entity).cloned() else {
                    return;
                };
                let Some(model) = owner_transform(world, entity) else {
                    return;
                };
                let Some(points) = source_positions(ctx, world, entity, &before) else {
                    return;
                };
                let erase = settings.mode == DeformablePaintMode::Erase;
                let mut after = before.clone();
                let transform = before.animation.as_ref().and_then(|b| {
                    let actor = world.instances.iter().find(|o| o.id == b.target_entity)?;
                    let skin = world.meshes.skin_of(actor.instance.mesh)?;
                    let joint = skin
                        .skeleton
                        .names
                        .iter()
                        .position(|n| n == &settings.bone)?;
                    let bind = *skin.skeleton.inverse_binds.get(joint)?;
                    let to_actor = actor.instance.transform.inverse() * model;
                    (bind * to_actor).is_finite().then_some(bind * to_actor)
                });
                if erase || transform.is_some() {
                    for (i, &local) in points.iter().enumerate() {
                        let Some(screen) = project(
                            vp,
                            w,
                            h,
                            ppp,
                            model.transform_point3(glam::Vec3::from_array(local)),
                        ) else {
                            continue;
                        };
                        if !rect.contains(screen) {
                            continue;
                        }
                        let dist = p.distance(screen);
                        if dist > settings.radius_px {
                            continue;
                        }
                        let blend =
                            (settings.blend * (1.0 - dist / settings.radius_px)).clamp(0.0, 1.0);
                        let offset = transform.map_or([0.; 3], |t| {
                            t.transform_point3(glam::Vec3::from_array(local)).to_array()
                        });
                        paint_pin(&mut after, i as u32, &settings.bone, offset, blend, erase);
                    }
                }
                if after != before {
                    world.deformable_scene.insert(entity, after);
                    world.touch();
                }
            }
        }
    }
    ctx.data_mut(|d| {
        d.insert_temp(stroke_key, stroke);
        d.insert_temp(wind_key, drag);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pin_brush_replaces_weight_and_erase_preserves_other_components() {
        let mut source = SceneDeformableComponents::default();
        source.animation = Some(graphon_deform::animation::AnimationBinding {
            target_entity: 7,
            pins: Vec::new(),
            capsules: Vec::new(),
            hair_roots: Vec::new(),
        });
        assert!(paint_pin(
            &mut source,
            3,
            "spine",
            [0.1, 0., 0.],
            0.4,
            false
        ));
        assert_eq!(source.animation.as_ref().unwrap().pins[0].blend, 0.4);
        assert!(paint_pin(&mut source, 3, "head", [0., 1., 0.], 1.0, false));
        assert_eq!(source.animation.as_ref().unwrap().pins.len(), 1);
        assert!(paint_pin(&mut source, 3, "", [0.; 3], 0.0, true));
        assert!(source.animation.as_ref().unwrap().pins.is_empty());
    }
}
