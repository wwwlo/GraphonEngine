//! Stage 21 deformable scene component editor.
use super::*;
use crate::deformable_assets::{DeformableAttachment, SceneDeformableComponents, WindVolume};
use graphon_deform::{
    cloth::{ClothComponent, ClothPreset},
    damage::{TearingComponent, TearingMode},
    material::DeformableMaterial,
    rods::{HairSimulationComponent, RodComponent},
    soft_body::SoftBodyComponent,
};

/// Shared Inspector section for mesh and group nodes. The authoring data
/// persists through SceneData and .ges, never through an unsafe GPU pointer.
pub(crate) fn deformable_section_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    entity: u64,
) {
    let before = world
        .deformable_scene
        .get(&entity)
        .cloned()
        .unwrap_or_default();
    let mut value = before.clone();
    let mut dirty = false;
    // Keep an unconfigured component available for authoring without pushing
    // existing Inspector controls below the fold on every ordinary node.
    egui::CollapsingHeader::new(egui::RichText::new("Деформируемая физика").strong())
        .id_salt("node_deformable")
        .default_open(!value.is_empty())
        .show(ui, |ui| {
        if let Some(asset) = value.asset.as_ref() {
            ui.horizontal_wrapped(|ui| {
                crate::content_browser::reveal_button(ui, &asset.path);
                ui.label(format!("Источник: {}", asset.path));
            });
        } else {
            ui.small("Источник не назначен. Перетащите .gdf из Asset Browser на ноду.");
        }
        let current = if value.cloth.is_some() { 1u8 }
            else if value.soft_body.is_some() { 2u8 }
            else if value.rod.is_some() { 3u8 }
            else if value.hair.is_some() { 4u8 } else { 0u8 };
        let mut next = current;
        egui::ComboBox::from_id_salt(("deform_kind", entity))
            .selected_text(match current {
                1 => "Cloth", 2 => "Soft Body", 3 => "Rod", 4 => "Hair", _ => "Нет симулятора",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut next, 0, "Нет симулятора");
                if value.asset.is_some() {
                    ui.selectable_value(&mut next, 1, "Cloth");
                    ui.selectable_value(&mut next, 2, "Soft Body");
                    ui.selectable_value(&mut next, 3, "Rod");
                    ui.selectable_value(&mut next, 4, "Hair");
                }
            });
        if next != current {
            value.cloth = None;
            value.simulation_cage = Default::default();
            value.tearing = None;
            value.soft_body = None;
            value.rod = None;
            value.hair = None;
            match next {
                1 => value.cloth = Some(ClothComponent::default()),
                2 => value.soft_body = Some(SoftBodyComponent::default()),
                3 => value.rod = Some(RodComponent::default()),
                4 => value.hair = Some(HairSimulationComponent::default()),
                _ => {}
            }
            dirty = true;
        }
        if let Some(cloth) = value.cloth.as_mut() {
            let mut preset = None;
            egui::ComboBox::from_id_salt(("cloth_preset", entity))
                .selected_text("Применить материал…")
                .show_ui(ui, |ui| {
                    for (label, candidate) in [
                        ("Silk", ClothPreset::Silk),
                        ("Linen", ClothPreset::Linen),
                        ("Denim", ClothPreset::Denim),
                        ("Rubber", ClothPreset::Rubber),
                        ("Leather", ClothPreset::Leather),
                        ("Canvas", ClothPreset::Canvas),
                    ] {
                        if ui.selectable_label(false, label).clicked() {
                            preset = Some(candidate);
                        }
                    }
                });
            if let Some(preset) = preset {
                *cloth = (*cloth).with_material(preset.material());
                dirty = true;
            }
            dirty |= scalar(ui, "Плотность", &mut cloth.density, 0.01);
            dirty |= scalar(ui, "Растяжение", &mut cloth.stretch_stiffness, 1.0);
            dirty |= scalar(ui, "Изгиб", &mut cloth.bending_stiffness, 0.001);
            dirty |= scalar(ui, "Демпфирование", &mut cloth.damping, 0.005);
            dirty |= scalar(ui, "Трение", &mut cloth.friction, 0.01);
            dirty |= scalar(ui, "Толщина", &mut cloth.thickness, 0.0001);
            dirty |= scalar(ui, "Гравитация", &mut cloth.gravity, 0.1);
            dirty |= scalar(ui, "Wind Drag", &mut cloth.wind_drag, 0.01);
            dirty |= scalar(ui, "Wind Lift", &mut cloth.wind_lift, 0.01);
            dirty |= scalar(ui, "Warp", &mut cloth.warp_scale, 0.01);
            dirty |= scalar(ui, "Weft", &mut cloth.weft_scale, 0.01);
            dirty |= ui.checkbox(&mut cloth.self_collision, "Самоколлизии VT + EE").changed();
            dirty |= ui.add(egui::DragValue::new(&mut cloth.substeps).range(1..=16)
                .prefix("Подшаги ")).changed();
            dirty |= ui.add(egui::DragValue::new(&mut cloth.iterations).range(1..=64)
                .prefix("Итерации ")).changed();
            dirty |= ui.add(egui::DragValue::new(&mut cloth.cluster_size).range(1..=256)
                .prefix("Cluster ")).changed();
            dirty |= ui.checkbox(&mut cloth.weld_exact_vertices, "Exact seam weld").changed();
        }
        if value.cloth.is_some() {
            ui.collapsing("Simulation Cage", |ui| {
                ui.small("Привязка визуального меша к низкополигональной физической сетке.");
                dirty |= ui.add(
                    egui::DragValue::new(&mut value.simulation_cage.max_binding_distance)
                        .speed(0.001)
                        .range(0.0..=1.0e6)
                        .prefix("Max binding distance "),
                ).changed();
                dirty |= ui.add(
                    egui::DragValue::new(&mut value.simulation_cage.subdivision_smooth_cosine)
                        .speed(0.01)
                        .range(-1.0..=1.0)
                        .prefix("Subdivision smooth cosine "),
                ).changed();
                ui.small("Subdivision smooth cosine используется инструментом subdivide_once; Play binding использует imported visual mesh.");
                crate::editor::deformable_pin_paint::controls(ui,entity);
            });
        }
        if value.cloth.is_some() {
            let mut enabled = value.tearing.is_some();
            if ui.checkbox(&mut enabled, "Tearing / Plasticity").changed() {
                value.tearing = enabled.then(TearingComponent::default);
                dirty = true;
            }
            if let Some(tearing) = value.tearing.as_mut() {
                egui::ComboBox::from_id_salt(("tearing_mode", entity))
                    .selected_text(match tearing.mode {
                        TearingMode::ElementDeactivation => "Element Deactivation",
                        TearingMode::DynamicVertexSplit => "Dynamic Vertex Split",
                    })
                    .show_ui(ui, |ui| {
                        dirty |= ui.selectable_value(
                            &mut tearing.mode,
                            TearingMode::ElementDeactivation,
                            "Element Deactivation",
                        ).changed();
                        dirty |= ui.selectable_value(
                            &mut tearing.mode,
                            TearingMode::DynamicVertexSplit,
                            "Dynamic Vertex Split",
                        ).changed();
                    });
                dirty |= ui.checkbox(&mut tearing.enable_tearing, "Разрывы").changed();
                dirty |= ui.checkbox(&mut tearing.enable_plasticity, "Пластичность").changed();
                dirty |= scalar(ui, "Yield", &mut tearing.yield_threshold, 0.01);
                dirty |= scalar(ui, "Yield rate", &mut tearing.yield_rate, 0.1);
                dirty |= scalar(ui, "Tear", &mut tearing.tear_threshold, 0.01);
                dirty |= scalar(ui, "Weakening start", &mut tearing.weakening_start, 0.01);
                dirty |= scalar(ui, "Weakening rate", &mut tearing.weakening_rate, 0.1);
                dirty |= scalar(ui, "Min strength", &mut tearing.min_strength, 0.01);
                dirty |= ui.add(egui::DragValue::new(&mut tearing.event_capacity)
                    .range(1..=1_048_576).prefix("Events ")).changed();
                dirty |= scalar(ui, "Reserve ratio", &mut tearing.reserve_ratio, 0.05);
            }
        }
        if let Some(soft) = value.soft_body.as_mut() {
            dirty |= ui.add(egui::DragValue::new(&mut soft.material.density)
                .speed(1.0).range(0.001..=100000.0).prefix("Плотность ")).changed();
            dirty |= ui.add(egui::DragValue::new(&mut soft.material.young_modulus)
                .speed(100.0).range(0.01..=1.0e9).prefix("Модуль Юнга ")).changed();
            dirty |= ui.add(egui::DragValue::new(&mut soft.material.poisson_ratio)
                .speed(0.001).range(-0.99..=0.49).prefix("Пуассон ")).changed();
        }
        if let Some(rod) = value.rod.as_mut() {
            dirty |= scalar(ui, "Плотность", &mut rod.density, 1.0);
            dirty |= scalar(ui, "Радиус", &mut rod.radius, 0.001);
            dirty |= scalar(ui, "Растяжение", &mut rod.stretch_stiffness, 1.0);
            dirty |= scalar(ui, "Изгиб", &mut rod.bend_stiffness, 0.001);
            dirty |= scalar(ui, "Скручивание", &mut rod.twist_stiffness, 0.001);
        }
        if let Some(hair) = value.hair.as_mut() {
            dirty |= scalar(ui, "Плотность", &mut hair.rod.density, 1.0);
            dirty |= scalar(ui, "Радиус", &mut hair.rod.radius, 0.0005);
            dirty |= scalar(ui, "Изгиб", &mut hair.rod.bend_stiffness, 0.001);
            dirty |= scalar(ui, "Зазор к телу", &mut hair.body_collision_margin, 0.001);
        }
        if let Some(material) = value.material_asset.as_ref() {
            ui.horizontal_wrapped(|ui| {
                let path = world.assets.path_of(material.uid).unwrap_or(&material.path);
                crate::content_browser::reveal_ref_button(ui, path, material.uid);
                ui.small(format!("Материал: {path}"));
            });
        }
        let mut override_material = value.physical_material.is_some();
        if ui.checkbox(&mut override_material, "Локальный физический материал").changed() {
            value.physical_material = override_material.then(DeformableMaterial::default);
            dirty = true;
        }
        if let Some(material) = value.physical_material.as_mut() {
            dirty |= scalar(ui, "Масса/плотность", &mut material.density, 0.01);
            dirty |= scalar(ui, "Жёсткость", &mut material.stretch_stiffness, 1.0);
            dirty |= scalar(ui, "Изгиб материала", &mut material.bending_stiffness, 0.001);
            dirty |= scalar(ui, "Толщина материала", &mut material.thickness, 0.0001);
            dirty |= scalar(ui, "Трение", &mut material.friction, 0.01);
        }

        ui.separator();
        ui.label("Точки крепления");
        if ui.add_enabled(value.has_simulator(),egui::Button::new("+ Точка")).clicked() {
            match free_vertex(&value,world) {
                Ok(vertex)=>{value.attachments.push(DeformableAttachment {vertex,target_entity:entity,local_offset:[0.;3],stiffness:1.0});dirty=true;}
                Err(e)=>{ui.colored_label(egui::Color32::RED,e);}
            }
        }
        let mut remove = None;
        for (i, attachment) in value.attachments.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("#{i}"));
                dirty |= ui.add(egui::DragValue::new(&mut attachment.vertex).prefix("Vertex ")).changed();
                dirty |= entity_picker(ui,world,("attachment_target",entity,i),&mut attachment.target_entity,false);
                dirty |= ui.add(egui::DragValue::new(&mut attachment.stiffness)
                    .speed(0.01).range(0.0..=1.0).prefix("K ")).changed();
                if ui.small_button("Pick vertex").clicked() {
                    start_attachment_picker(ui.ctx(), entity, i);
                }
                if ui.small_button("−").clicked() { remove = Some(i); }
            });
            ui.horizontal(|ui| {
                for axis in 0..3 {
                    dirty |= ui.add(egui::DragValue::new(&mut attachment.local_offset[axis])
                        .speed(0.01).prefix(["X ", "Y ", "Z "][axis])).changed();
                }
            });
        }
        if let Some(i) = remove { value.attachments.remove(i); dirty = true; }

        ui.separator();
        animation_authoring_ui(ui,world,entity,&mut value,&mut dirty);
        deformable_paint_controls(ui,world,entity,&value);
        ui.separator();
        ui.label("SDF-коллайдеры");
        let mut remove_sdf=None;
        for (i,collider) in value.colliders.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                dirty |= ui.checkbox(&mut collider.enabled, "").changed();
                crate::content_browser::reveal_button(ui, &collider.sdf.path);
                ui.label(crate::sg_blackboard::clip_middle(&collider.sdf.path, 16))
                    .on_hover_text(&collider.sdf.path);
                dirty |= ui.add(egui::DragValue::new(&mut collider.friction)
                    .speed(0.01).range(0.0..=4.0).prefix("μ ")).changed();
                if ui.small_button("−").clicked(){remove_sdf=Some(i);}
            });
        }
        if let Some(i)=remove_sdf{value.colliders.remove(i);dirty=true;}
        if ui.button("Удалить все SDF").clicked() && !value.colliders.is_empty() {
            value.colliders.clear();
            dirty = true;
        }
        ui.small("Новый .gsdf назначается перетаскиванием из Asset Browser.");

        ui.separator();
        ui.label("Локальные поля ветра");
        if ui.button("+ Wind Volume").clicked() {
            value.wind_volumes.push(WindVolume {
                half_extents: [1.; 3], velocity: [0.; 3], turbulence: 0.0,
            });
            dirty = true;
        }
        let mut remove_wind = None;
        for (i, wind) in value.wind_volumes.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("#{i}"));
                dirty |= ui.add(egui::DragValue::new(&mut wind.turbulence)
                    .speed(0.01).range(0.0..=1000.0).prefix("Turbulence ")).changed();
                if ui.small_button("−").clicked() { remove_wind = Some(i); }
            });
            for axis in 0..3 {
                ui.horizontal(|ui| {
                    let name = ["X", "Y", "Z"][axis];
                    dirty |= ui.add(egui::DragValue::new(&mut wind.half_extents[axis])
                        .speed(0.05).range(0.001..=10000.0)
                        .prefix(format!("Размер {name} "))).changed();
                    dirty |= ui.add(egui::DragValue::new(&mut wind.velocity[axis])
                        .speed(0.05).prefix(format!("Ветер {name} "))).changed();
                });
            }
        }
        if let Some(i) = remove_wind { value.wind_volumes.remove(i); dirty = true; }
        if ui.button("Удалить компонент").clicked() && !value.is_empty() {
            value = SceneDeformableComponents::default();
            dirty = true;
        }
    });
    if dirty && value != before {
        let valid = value.validate().and_then(|_| {
            // Validate indices against the source only on actual changes to the bindings.
            if value.attachments != before.attachments
                || value.animation != before.animation
                || value.asset != before.asset
            {
                if value.has_simulator() {
                    let source = crate::deformable_assets::load_source_asset(
                        value.asset.as_ref().ok_or("Missing .gdf")?,
                        &world.assets,
                    )?;
                    let n = source.mesh.rest_positions.len();
                    if value
                        .attachments
                        .iter()
                        .map(|a| a.vertex)
                        .chain(
                            value
                                .animation
                                .iter()
                                .flat_map(|b| b.pins.iter().map(|p| p.vertex)),
                        )
                        .chain(
                            value
                                .animation
                                .iter()
                                .flat_map(|b| b.hair_roots.iter().map(|r| r.vertex)),
                        )
                        .any(|v| v as usize >= n)
                    {
                        return Err("Attachment vertex out of range".into());
                    }
                }
            }
            Ok(())
        });
        match valid {
            Ok(()) => {
                let after = (!value.is_empty()).then_some(value);
                match &after {
                    Some(c) => {
                        world.deformable_scene.insert(entity, c.clone());
                    }
                    None => {
                        world.deformable_scene.remove(&entity);
                    }
                }
                session.push(Command::DeformableEdit {
                    entity,
                    before: (!before.is_empty()).then_some(before),
                    after,
                });
                world.touch();
            }
            Err(error) => {
                ui.colored_label(egui::Color32::RED, format!("Деформация: {error}"));
            }
        }
    }
}

fn scalar(ui: &mut egui::Ui, name: &str, value: &mut f32, step: f64) -> bool {
    ui.add(
        egui::DragValue::new(value)
            .speed(step)
            .range(0.0..=1.0e9)
            .prefix(format!("{name}: ")),
    )
    .changed()
}

fn free_vertex(value: &SceneDeformableComponents, world: &World) -> Result<u32, String> {
    let source = crate::deformable_assets::load_source_asset(
        value.asset.as_ref().ok_or("Missing .gdf")?,
        &world.assets,
    )?;
    crate::deformable_assets::next_attachment_vertex(value, source.mesh.rest_positions.len())
        .ok_or_else(|| "No free attachment vertices".into())
}

fn entity_picker(
    ui: &mut egui::Ui,
    world: &World,
    id: impl std::hash::Hash + std::fmt::Debug,
    target: &mut u64,
    skinned: bool,
) -> bool {
    let old = *target;
    let label = world
        .instances
        .iter()
        .find(|o| o.id == *target)
        .map(|o| o.name.as_str())
        .or_else(|| {
            world
                .groups
                .iter()
                .find(|g| g.id == *target)
                .map(|g| g.name.as_str())
        })
        .unwrap_or("Missing entity");
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .show_ui(ui, |ui| {
            for o in &world.instances {
                if !skinned || world.meshes.skin_of(o.instance.mesh).is_some() {
                    ui.selectable_value(target, o.id, format!("{} (#{} )", o.name, o.id));
                }
            }
            if !skinned {
                for g in &world.groups {
                    ui.selectable_value(target, g.id, format!("{} (#{} )", g.name, g.id));
                }
            }
        });
    old != *target
}

fn vector(ui: &mut egui::Ui, label: &str, value: &mut [f32; 3]) -> bool {
    let mut dirty = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (i, x) in value.iter_mut().enumerate() {
            dirty |= ui
                .add(
                    egui::DragValue::new(x)
                        .speed(0.01)
                        .prefix(["X ", "Y ", "Z "][i]),
                )
                .changed();
        }
    });
    dirty
}

fn bone_picker(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    bone: &mut String,
    names: &[String],
) -> bool {
    let before = bone.clone();
    egui::ComboBox::from_id_salt(id)
        .selected_text(bone.as_str())
        .show_ui(ui, |ui| {
            for name in names {
                ui.selectable_value(bone, name.clone(), name.as_str());
            }
        });
    *bone != before
}

fn animation_authoring_ui(
    ui: &mut egui::Ui,
    world: &World,
    entity: u64,
    value: &mut SceneDeformableComponents,
    dirty: &mut bool,
) {
    use graphon_deform::animation::{
        AnimationBinding, BoneCapsule, BoneInfluence, BonePin, HairRoot,
    };
    ui.label("Animator bindings");
    let actor = world
        .instances
        .iter()
        .find(|o| o.id == entity && world.meshes.skin_of(o.instance.mesh).is_some())
        .or_else(|| {
            world
                .instances
                .iter()
                .find(|o| world.meshes.skin_of(o.instance.mesh).is_some())
        });
    let mut enabled = value.animation.is_some();
    if ui
        .add_enabled(
            value.has_simulator() && (enabled || actor.is_some()),
            egui::Checkbox::new(&mut enabled, "Bind Animator"),
        )
        .changed()
    {
        value.animation = if enabled {
            actor.map(|o| AnimationBinding {
                target_entity: o.id,
                pins: vec![],
                capsules: vec![],
                hair_roots: vec![],
            })
        } else {
            None
        };
        *dirty = true;
    }
    let Some(binding) = value.animation.as_ref() else {
        return;
    };
    let mut target = binding.target_entity;
    if entity_picker(ui, world, ("anim_target", entity), &mut target, true) {
        // Keep authored names/offsets when retargeting. The user can fix
        // missing names using the new skeleton's picker.
        let b = value.animation.as_mut().unwrap();
        b.target_entity = target;
        *dirty = true;
    }
    let names = world
        .instances
        .iter()
        .find(|o| o.id == target)
        .and_then(|o| world.meshes.skin_of(o.instance.mesh))
        .map(|s| s.skeleton.names.as_slice())
        .unwrap_or(&[]);
    let Some(first) = names.first() else {
        ui.small("No skeleton available");
        return;
    };
    if ui.button("+ Bone Pin").clicked() {
        match free_vertex(value, world) {
            Ok(vertex) => {
                value.animation.as_mut().unwrap().pins.push(BonePin {
                    vertex,
                    blend: 1.0,
                    influences: vec![BoneInfluence {
                        bone: first.clone(),
                        offset: [0.; 3],
                        weight: 1.0,
                    }],
                });
                *dirty = true;
            }
            Err(e) => {
                ui.colored_label(egui::Color32::RED, e);
            }
        }
    }
    if ui
        .add_enabled(
            value.animation.as_ref().unwrap().capsules.len() < 32,
            egui::Button::new("+ Bone Capsule"),
        )
        .clicked()
    {
        value
            .animation
            .as_mut()
            .unwrap()
            .capsules
            .push(BoneCapsule {
                bone: first.clone(),
                start: [0.; 3],
                end: [0., 0.2, 0.],
                radius: 0.05,
            });
        *dirty = true;
    }
    if ui
        .add_enabled(
            value.hair.is_some() || value.rod.is_some(),
            egui::Button::new("+ Hair / Rod Root"),
        )
        .clicked()
    {
        let result = (|| -> Result<(u32, u32), String> {
            let source = crate::deformable_assets::load_source_asset(
                value.asset.as_ref().ok_or("Missing .gdf")?,
                &world.assets,
            )?;
            let graphon_deform::topology::DeformableTopology::Segments(segments) =
                &source.mesh.topology
            else {
                return Err("Rod topology required".into());
            };
            let used: std::collections::BTreeSet<u32> = value
                .attachments
                .iter()
                .map(|a| a.vertex)
                .chain(
                    value
                        .animation
                        .iter()
                        .flat_map(|a| a.pins.iter().map(|p| p.vertex)),
                )
                .chain(
                    value
                        .animation
                        .iter()
                        .flat_map(|a| a.hair_roots.iter().map(|r| r.vertex)),
                )
                .collect();
            // The authored chain starts at a vertex with no incoming edge.
            let ends: std::collections::BTreeSet<u32> = segments.iter().map(|e| e[1]).collect();
            segments
                .iter()
                .enumerate()
                .find(|(_, s)| !ends.contains(&s[0]) && !used.contains(&s[0]))
                .map(|(i, s)| (s[0], i as u32))
                .ok_or_else(|| "No unused rod roots".into())
        })();
        match result {
            Ok((vertex, segment)) => {
                value.animation.as_mut().unwrap().hair_roots.push(HairRoot {
                    vertex,
                    segment,
                    bone: first.clone(),
                    offset: [0.; 3],
                    director: [1., 0., 0.],
                });
                *dirty = true;
            }
            Err(e) => {
                ui.colored_label(egui::Color32::RED, e);
            }
        }
    }
    let root_radius_id = egui::Id::new(("hair_root_bind_radius", entity));
    let mut root_radius = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(root_radius_id))
        .unwrap_or(0.5);
    if value.hair.is_some() || value.rod.is_some() {
        ui.add(egui::Slider::new(&mut root_radius, 0.01..=5.0).text("Auto-root bind radius"));
        ui.ctx()
            .data_mut(|d| d.insert_temp(root_radius_id, root_radius));
    }
    if ui
        .add_enabled(
            value.hair.is_some() || value.rod.is_some(),
            egui::Button::new("Auto-bind Hair Roots (Skin)"),
        )
        .clicked()
    {
        let map_roots = (|| -> Result<Vec<HairRoot>, String> {
            let source = crate::deformable_assets::load_source_asset(
                value.asset.as_ref().ok_or("Missing .gdf")?,
                &world.assets,
            )?;
            let graphon_deform::topology::DeformableTopology::Segments(segments) =
                &source.mesh.topology
            else {
                return Err("Rod topology required".into());
            };
            let owner_world = world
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
                })
                .ok_or("Deformable owner not found")?;
            let actor = world
                .instances
                .iter()
                .find(|o| o.id == target)
                .ok_or("Target actor missing")?;
            let skin = world
                .meshes
                .skin_of(actor.instance.mesh)
                .ok_or("Target actor has no skin")?;
            let actor_mesh = world.meshes.asset(actor.instance.mesh);
            let rod_to_actor = actor.instance.transform.inverse() * owner_world;
            if !rod_to_actor.is_finite() {
                return Err("Invalid actor/rod transform".into());
            }
            let rod_positions = source
                .mesh
                .rest_positions
                .iter()
                .map(|&p| {
                    rod_to_actor
                        .transform_point3(glam::Vec3::from_array(p))
                        .to_array()
                })
                .collect::<Vec<_>>();
            let skin_positions = actor_mesh
                .cpu
                .vertices
                .iter()
                .map(|v| [v[0], v[1], v[2]])
                .collect::<Vec<_>>();
            graphon_deform::animation::auto_hair_roots_from_skin(
                segments,
                &rod_positions,
                &skin_positions,
                &skin.joints,
                &skin.weights,
                &skin.skeleton.names,
                &skin.skeleton.inverse_binds,
                root_radius,
            )
        })();
        match map_roots {
            Ok(roots) => {
                let b = value.animation.as_mut().unwrap();
                // Preserve artist-authored pins and roots when generating the
                // missing chains; never write duplicate source vertices.
                let used: std::collections::BTreeSet<u32> = value
                    .attachments
                    .iter()
                    .map(|a| a.vertex)
                    .chain(b.pins.iter().map(|p| p.vertex))
                    .chain(b.hair_roots.iter().map(|r| r.vertex))
                    .collect();
                for root in roots.into_iter().filter(|r| !used.contains(&r.vertex)) {
                    b.hair_roots.push(root);
                    *dirty = true;
                }
            }
            Err(error) => {
                ui.colored_label(egui::Color32::RED, error);
            }
        }
    }
    let b = value.animation.as_mut().unwrap();
    let mut remove = None;
    for (i, p) in b.pins.iter_mut().enumerate() {
        ui.push_id(("bone_pin", entity, i), |ui| {
            ui.horizontal(|ui| {
                *dirty |= ui
                    .add(egui::DragValue::new(&mut p.vertex).prefix("Vertex "))
                    .changed();
                *dirty |= ui
                    .add(egui::Slider::new(&mut p.blend, 0.0..=1.0).text("Blend"))
                    .changed();
                if ui.small_button("−").clicked() {
                    remove = Some(i);
                }
            });
            let mut drop_influence = None;
            for (j, influence) in p.influences.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    *dirty |= bone_picker(ui, ("bone", j), &mut influence.bone, names);
                    *dirty |= ui
                        .add(
                            egui::DragValue::new(&mut influence.weight)
                                .speed(0.01)
                                .range(0.0001..=1.0)
                                .prefix("Weight "),
                        )
                        .changed();
                    if ui.small_button("−").clicked() {
                        drop_influence = Some(j);
                    }
                });
                *dirty |= vector(ui, "Offset", &mut influence.offset);
            }
            if let Some(j) = drop_influence.filter(|_| p.influences.len() > 1) {
                p.influences.remove(j);
                *dirty = true;
            }
            if ui
                .add_enabled(p.influences.len() < 4, egui::Button::new("+ Influence"))
                .clicked()
            {
                p.influences.push(BoneInfluence {
                    bone: first.clone(),
                    offset: [0.; 3],
                    weight: 1.0,
                });
                *dirty = true;
            }
        });
    }
    if let Some(i) = remove {
        b.pins.remove(i);
        *dirty = true;
    }
    let mut remove = None;
    for (i, c) in b.capsules.iter_mut().enumerate() {
        ui.push_id(("bone_capsule", entity, i), |ui| {
            ui.horizontal(|ui| {
                *dirty |= bone_picker(ui, "bone", &mut c.bone, names);
                *dirty |= ui
                    .add(
                        egui::DragValue::new(&mut c.radius)
                            .range(0.001..=100.0)
                            .speed(0.005)
                            .prefix("Radius "),
                    )
                    .changed();
                if ui.small_button("−").clicked() {
                    remove = Some(i);
                }
            });
            *dirty |= vector(ui, "Start", &mut c.start);
            *dirty |= vector(ui, "End", &mut c.end);
        });
    }
    if let Some(i) = remove {
        b.capsules.remove(i);
        *dirty = true;
    }
    let mut remove = None;
    for (i, r) in b.hair_roots.iter_mut().enumerate() {
        ui.push_id(("hair_root", entity, i), |ui| {
            ui.horizontal(|ui| {
                *dirty |= ui
                    .add(egui::DragValue::new(&mut r.vertex).prefix("Root "))
                    .changed();
                *dirty |= ui
                    .add(egui::DragValue::new(&mut r.segment).prefix("Segment "))
                    .changed();
                if ui.small_button("−").clicked() {
                    remove = Some(i);
                }
            });
            *dirty |= bone_picker(ui, "bone", &mut r.bone, names);
            *dirty |= vector(ui, "Offset", &mut r.offset);
            *dirty |= vector(ui, "Director", &mut r.director);
        });
    }
    if let Some(i) = remove {
        b.hair_roots.remove(i);
        *dirty = true;
    }
}
