//! Stage 21 deformable scene component editor.
use super::*;
use crate::deformable_assets::{
    DeformableAttachment, SceneDeformableComponents, WindVolume,
};
use graphon_deform::{
    cloth::ClothComponent, material::DeformableMaterial,
    rods::{HairSimulationComponent, RodComponent}, soft_body::SoftBodyComponent,
};

/// Shared Inspector section for mesh and group nodes. The authoring data
/// persists through SceneData and .ges, never through an unsafe GPU pointer.
pub(crate) fn deformable_section_ui(ui: &mut egui::Ui, world: &mut World, session:&mut EditorSession, entity: u64) {
    let before = world.deformable_scene.get(&entity).cloned().unwrap_or_default();
    let mut value = before.clone();
    let mut dirty = false;
    let vertex_count=before.asset.as_ref().and_then(|r|crate::deformable_assets::load_source_asset(r,&world.assets).ok()).map(|a|a.mesh.rest_positions.len());
    section_ui(ui, "node_deformable", "Деформируемая физика", |ui| {
        if let Some(asset) = value.asset.as_ref() {
            ui.label(format!("Источник: {}", asset.path));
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
            dirty |= scalar(ui, "Плотность", &mut cloth.density, 0.01);
            dirty |= scalar(ui, "Растяжение", &mut cloth.stretch_stiffness, 1.0);
            dirty |= scalar(ui, "Изгиб", &mut cloth.bending_stiffness, 0.1);
            dirty |= scalar(ui, "Демпфирование", &mut cloth.damping, 0.005);
            dirty |= scalar(ui, "Толщина", &mut cloth.thickness, 0.001);
            dirty |= ui.checkbox(&mut cloth.self_collision, "Самоколлизии").changed();
            dirty |= ui.add(egui::DragValue::new(&mut cloth.substeps).range(1..=32)
                .prefix("Подшаги ")).changed();
            dirty |= ui.add(egui::DragValue::new(&mut cloth.iterations).range(1..=64)
                .prefix("Итерации ")).changed();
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
            ui.small(format!("Материал: {}", material.path));
        }
        let mut override_material = value.physical_material.is_some();
        if ui.checkbox(&mut override_material, "Локальный физический материал").changed() {
            value.physical_material = override_material.then(DeformableMaterial::default);
            dirty = true;
        }
        if let Some(material) = value.physical_material.as_mut() {
            dirty |= scalar(ui, "Масса/плотность", &mut material.density, 0.01);
            dirty |= scalar(ui, "Жёсткость", &mut material.stretch_stiffness, 1.0);
            dirty |= scalar(ui, "Изгиб материала", &mut material.bending_stiffness, 0.1);
            dirty |= scalar(ui, "Трение", &mut material.friction, 0.01);
        }

        ui.separator();
        ui.label("Точки крепления");
        let next_vertex=vertex_count.and_then(|n|crate::deformable_assets::next_attachment_vertex(&value,n));
        if ui.add_enabled(next_vertex.is_some(),egui::Button::new("+ Точка")).clicked() {
            let next_vertex=next_vertex.expect("enabled only with free vertex");
            value.attachments.push(DeformableAttachment {
                vertex: next_vertex, target_entity: entity, local_offset: [0.; 3], stiffness: 1.0,
            });
            dirty = true;
        }
        let mut remove = None;
        for (i, attachment) in value.attachments.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("#{i}"));
                dirty |= ui.add(egui::DragValue::new(&mut attachment.vertex).prefix("Vertex ")).changed();
                dirty |= ui.add(egui::DragValue::new(&mut attachment.target_entity)
                    .prefix("Entity ")).changed();
                dirty |= ui.add(egui::DragValue::new(&mut attachment.stiffness)
                    .speed(0.01).range(0.0..=1.0).prefix("K ")).changed();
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
        ui.label("SDF-коллайдеры");
        for collider in &mut value.colliders {
            ui.horizontal(|ui| {
                dirty |= ui.checkbox(&mut collider.enabled, "").changed();
                ui.label(collider.sdf.path.as_str());
                dirty |= ui.add(egui::DragValue::new(&mut collider.friction)
                    .speed(0.01).range(0.0..=4.0).prefix("μ ")).changed();
            });
        }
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
        match value.validate() {
            Ok(()) => {
                let after=(!value.is_empty()).then_some(value);
                match &after { Some(c)=>{world.deformable_scene.insert(entity,c.clone());},None=>{world.deformable_scene.remove(&entity);} }
                session.push(Command::DeformableEdit{entity,before:(!before.is_empty()).then_some(before),after});
                world.touch();
            }
            Err(error) => {
                ui.colored_label(egui::Color32::RED, format!("Деформация: {error}"));
            }
        }
    }
}

fn scalar(ui: &mut egui::Ui, name: &str, value: &mut f32, step: f64) -> bool {
    ui.add(egui::DragValue::new(value).speed(step).range(0.0..=1.0e9)
        .prefix(format!("{name}: "))).changed()
}
