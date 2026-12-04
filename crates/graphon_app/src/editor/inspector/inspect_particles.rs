//! Инспектор партикл-системы: общие поля ноды и все параметры эмиссии,
//! движения, цвета и рендера. Кривые и градиенты редактируются ссылками на
//! `.gecv`; превью и DnD живут непосредственно в полях «Параметров».
use super::*;

use crate::content_browser::{AssetKind, DragAsset};
use crate::curve::CurveAsset;
use crate::particles::{
    EmitterShape, GradientParam, MinMaxColor, ScalarParam, MAX_PARTICLES_PER_SYSTEM,
};
use crate::scene::GesRef;

/// Инспектор партикл-системы: рабочая копия параметров применяется одной
/// командой undo, позиция остаётся локальной относительно родителя.
pub(crate) fn inspect_particles(
    ui: &mut egui::Ui,
    world: &mut World,
    pi: usize,
    session: &mut EditorSession,
) {
    let Some(node) = world.particles.get(pi) else {
        return;
    };
    if prefab_badge_ui(ui, world, session, node.id, EntitySlot::Particles(pi)) {
        return;
    }
    refresh_particle_graph_diagnostic(world, session, pi);
    let before = world.particles[pi].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.local.w_axis.truncate();
    let mut params = before.params.clone();
    let mut tags = before.tags.clone();

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Particles(pi)), before.id);
    ui.add_space(4.0);
    section_ui(ui, "particles_pos", "Позиция", |ui| {
        if let Some(host) = attach_host_name(world, before.parent) {
            ui.small(format!("привязана к «{host}» — позиция локальная"));
        }
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    });

    let texture_names: Vec<String> = (0..world.textures.len())
        .map(|i| world.textures.name_of(i as u32).to_string())
        .filter(|n| !n.starts_with("procedural:") && n != "white")
        .collect();
    let data_texture_names: Vec<String> = (0..world.textures_data.len())
        .map(|i| world.textures_data.name_of(i as u32).to_string())
        .filter(|n| !n.starts_with("procedural:") && n != "white")
        .collect();
    let curves = &world.curves;

    section_ui(ui, "particles_emission", "Эмиссия", |ui| {
        ui.horizontal(|ui| {
            ui.label("Ёмкость");
            dirty |= ui
                .add(
                    egui::Slider::new(&mut params.capacity, 1..=MAX_PARTICLES_PER_SYSTEM)
                        .logarithmic(true),
                )
                .changed();
        });
        dirty |= drag_f32(ui, "Частиц/с", &mut params.spawn_rate, 1.0);
        dirty |= drag_u32(ui, "Выброс, шт", &mut params.burst, 1);
        dirty |= drag_f32(ui, "Длительность, с", &mut params.duration, 0.25);
        dirty |= ui.checkbox(&mut params.looping, "Цикл").changed();
        let space_before = params.space;
        egui::ComboBox::from_id_salt("particles_space")
            .selected_text(match params.space {
                crate::particles::SimSpace::World => "Мир",
                crate::particles::SimSpace::Local => "Локально",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut params.space,
                    crate::particles::SimSpace::World,
                    "Мир (следы)",
                );
                ui.selectable_value(
                    &mut params.space,
                    crate::particles::SimSpace::Local,
                    "Локально (едет с хозяином)",
                );
            });
        dirty |= params.space != space_before;
    });

    section_ui(ui, "particles_shape", "Форма", |ui| {
        let shape_before = params.shape;
        let (mut radius, mut extents, mut angle) = match params.shape {
            EmitterShape::Point => (0.15, [0.25; 3], 12.0),
            EmitterShape::Sphere { radius } => (radius, [0.25; 3], 12.0),
            EmitterShape::Box { extents } => (0.15, extents, 12.0),
            EmitterShape::Cone { radius, angle } => (radius, [0.25; 3], angle),
        };
        let mut kind = match params.shape {
            EmitterShape::Point => 0,
            EmitterShape::Sphere { .. } => 1,
            EmitterShape::Box { .. } => 2,
            EmitterShape::Cone { .. } => 3,
        };
        egui::ComboBox::from_id_salt("particles_shape")
            .selected_text(match kind {
                0 => "Точка",
                1 => "Сфера",
                2 => "Бокс",
                _ => "Конус",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut kind, 0, "Точка");
                ui.selectable_value(&mut kind, 1, "Сфера");
                ui.selectable_value(&mut kind, 2, "Бокс");
                ui.selectable_value(&mut kind, 3, "Конус");
            });
        params.shape = match kind {
            0 => EmitterShape::Point,
            1 => {
                dirty |= drag_f32(ui, "Радиус", &mut radius, 0.05);
                EmitterShape::Sphere {
                    radius: radius.max(0.001),
                }
            }
            2 => {
                let mut extents_vec = Vec3::from_array(extents);
                dirty |= drag_vec3(ui, "Размеры", &mut extents_vec, 0.05);
                extents = extents_vec.to_array();
                EmitterShape::Box { extents }
            }
            _ => {
                dirty |= drag_f32(ui, "Радиус", &mut radius, 0.05);
                dirty |= drag_f32(ui, "Угол°", &mut angle, 1.0);
                EmitterShape::Cone {
                    radius: radius.max(0.001),
                    angle: angle.clamp(1.0, 170.0),
                }
            }
        };
        dirty |= params.shape != shape_before;
    });

    section_ui(ui, "particles_motion", "Движение", |ui| {
        dirty |= curve_field(ui, session, curves, "Скорость", "spd", &mut params.speed);
        dirty |= drag_f32(ui, "Разброс", &mut params.spread, 0.02);
        params.spread = params.spread.clamp(0.0, 1.0);
        dirty |= curve_field(
            ui,
            session,
            curves,
            "Время жизни, с",
            "life",
            &mut params.lifetime,
        );
        let mut gravity = Vec3::from_array(params.gravity);
        dirty |= drag_vec3(ui, "Гравитация", &mut gravity, 0.1);
        params.gravity = gravity.to_array();
        dirty |= drag_f32(ui, "Демпфирование", &mut params.drag, 0.05);
        params.drag = params.drag.max(0.0);
    });

    closed_section_ui(
        ui,
        "particles_size_rotation",
        "Размер и вращение",
        |ui| {
            dirty |= curve_field(ui, session, curves, "Размер", "size", &mut params.size);
            dirty |= curve_field(
                ui,
                session,
                curves,
                "Размер × время",
                "sizeol",
                &mut params.size_over_lifetime,
            );
            dirty |= curve_field(
                ui,
                session,
                curves,
                "Угол, рад",
                "rot",
                &mut params.rotation,
            );
            dirty |= curve_field(
                ui,
                session,
                curves,
                "Вращение, рад/с",
                "angvel",
                &mut params.angular_velocity,
            );
            dirty |= drag_f32(ui, "Растяжка", &mut params.stretch, 0.05);
            params.stretch = params.stretch.clamp(0.0, 4.0);
        },
    );

    section_ui(ui, "particles_color", "Цвет", |ui| {
        dirty |= color_field(ui, "Стартовый", &mut params.start_color);
        dirty |= gradient_field(
            ui,
            session,
            curves,
            "По времени жизни",
            "colol",
            &mut params.color_over_lifetime,
        );
    });

    section_ui(ui, "particles_render", "Рендер", |ui| {
        let mut shader_mode = usize::from(params.material.is_some());
        let mode_before = shader_mode;
        ui.horizontal(|ui| {
            ui.label("Шейдер");
            egui::ComboBox::from_id_salt("particles_shader_mode")
                .selected_text(if shader_mode == 0 {
                    "Встроенный"
                } else {
                    "Shader Graph"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut shader_mode, 0, "Встроенный");
                    ui.selectable_value(&mut shader_mode, 1, "Shader Graph");
                });
        });
        if shader_mode != mode_before {
            params.material = (shader_mode == 1).then(String::new);
            dirty = true;
        }

        if let Some(material) = &params.material {
            let current = (!material.is_empty()).then_some(material.clone());
            let short_label = current
                .as_deref()
                .map(|p| crate::sg_blackboard::clip_middle(p.rsplit('/').next().unwrap_or(p), 26));
            let diagnostic_error = session
                .particle_graph_diagnostic
                .as_ref()
                .filter(|d| d.key.entity_id == before.id && d.key.material == params.material)
                .and_then(|d| d.error.clone());
            let graph_path = current
                .as_deref()
                .and_then(|path| world.material_asset_uid_of(path))
                .and_then(|uid| world.resolve_material_asset(uid))
                .and_then(|asset| current_particle_shader_path(world, asset.shader));
            ui.horizontal_wrapped(|ui| {
                ui.label("Материал");
                match asset_pick_ui_labeled(
                    ui,
                    egui::Id::new("particles_material_pick"),
                    &[AssetKind::Material],
                    current.as_deref(),
                    short_label.as_deref(),
                ) {
                    PickChange::Assign(path) => {
                        if let Err(e) = world.load_material_asset(&path) {
                            log::warn!("частицы «{}», материал «{path}»: {e}", before.name);
                        }
                        params.material = Some(path);
                        dirty = true;
                    }
                    PickChange::Clear => {
                        params.material = Some(String::new());
                        dirty = true;
                    }
                    PickChange::None => {}
                }
                if let Some(path) = graph_path.as_deref() {
                    open_shader_button_ui(ui, session, path);
                }
            });
            if current.is_none() {
                ui.weak("Выберите .gmat с графом класса particle");
            }
            if let Some(error) = diagnostic_error {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("⚠ {error}"))
                            .color(ui.visuals().error_fg_color),
                    )
                    .wrap(),
                );
            }
        }

        let blend_before = params.blend;
        egui::ComboBox::from_id_salt("particles_blend")
            .selected_text(match params.blend {
                crate::particles::ParticleBlend::Additive => "Аддитивный",
                crate::particles::ParticleBlend::Alpha => "Альфа",
                crate::particles::ParticleBlend::Distortion => "Искажение",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut params.blend,
                    crate::particles::ParticleBlend::Additive,
                    "Аддитивный (искры/огонь)",
                );
                ui.selectable_value(
                    &mut params.blend,
                    crate::particles::ParticleBlend::Alpha,
                    "Альфа (дым, с сортировкой)",
                );
                ui.selectable_value(
                    &mut params.blend,
                    crate::particles::ParticleBlend::Distortion,
                    "Искажение (горячий воздух)",
                );
            });
        if params.blend != blend_before {
            if params.blend != crate::particles::ParticleBlend::Alpha {
                // Скрытый флаг не должен оставаться в YAML и неожиданно
                // включиться при возврате к Alpha.
                params.alpha_hashed = false;
            }
            dirty = true;
        }
        dirty |= drag_f32(ui, "Мягкость краёв", &mut params.soft, 0.02);
        params.soft = params.soft.max(0.0);

        let tex_label = |key: &str| -> String {
            match key {
                "" => "Белый слой".into(),
                "procedural:soft" => "Мягкая точка (процедурная)".into(),
                other => other.into(),
            }
        };
        let mut chosen = params.texture.clone().unwrap_or_default();
        egui::ComboBox::from_id_salt("particles_tex")
            .selected_text(tex_label(&chosen))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut chosen, String::new(), "Белый слой");
                ui.selectable_value(
                    &mut chosen,
                    "procedural:soft".to_string(),
                    "Мягкая точка (процедурная)",
                );
                for name in &texture_names {
                    ui.selectable_value(&mut chosen, name.clone(), name);
                }
            });
        let new_tex = (!chosen.is_empty()).then_some(chosen);
        if new_tex != params.texture {
            params.texture = new_tex;
            dirty = true;
        }

        ui.horizontal(|ui| {
            ui.label("Атлас");
            dirty |= ui
                .add(egui::DragValue::new(&mut params.flipbook_tiles[0]).prefix("X "))
                .changed();
            dirty |= ui
                .add(egui::DragValue::new(&mut params.flipbook_tiles[1]).prefix("Y "))
                .changed();
        });

        let data_label = |key: &str| {
            if key.is_empty() {
                "Нет / белая".to_string()
            } else {
                crate::sg_blackboard::clip_middle(key.rsplit('/').next().unwrap_or(key), 28)
            }
        };
        let mut normal = params.normal_texture.clone().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label("Нормаль");
            egui::ComboBox::from_id_salt("particles_normal_tex")
                .selected_text(data_label(&normal))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut normal, String::new(), "Нет");
                    for name in &data_texture_names {
                        ui.selectable_value(&mut normal, name.clone(), name);
                    }
                });
        });
        let normal = (!normal.is_empty()).then_some(normal);
        if normal != params.normal_texture {
            params.normal_texture = normal;
            dirty = true;
        }
        if params.normal_texture.is_some() {
            dirty |= drag_f32(ui, "Сила нормали", &mut params.normal_strength, 0.02);
        }

        if params.blend != crate::particles::ParticleBlend::Distortion {
            let mut flow = params.flow_texture.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label("Flow map");
                egui::ComboBox::from_id_salt("particles_flow_tex")
                    .selected_text(data_label(&flow))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut flow, String::new(), "Нет");
                        for name in &data_texture_names {
                            ui.selectable_value(&mut flow, name.clone(), name);
                        }
                    });
            });
            let flow = (!flow.is_empty()).then_some(flow);
            if flow != params.flow_texture {
                params.flow_texture = flow;
                dirty = true;
            }
            if params.flow_texture.is_some() {
                dirty |= drag_f32(ui, "Сила потока", &mut params.flow_strength, 0.01);
            }
        }

        if params.blend == crate::particles::ParticleBlend::Distortion {
            let mut distortion = params.distortion_texture.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label("Маска искажения");
                egui::ComboBox::from_id_salt("particles_distortion_tex")
                    .selected_text(data_label(&distortion))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut distortion, String::new(), "Белая маска");
                        for name in &data_texture_names {
                            ui.selectable_value(&mut distortion, name.clone(), name);
                        }
                    });
            });
            dirty |= drag_f32(ui, "Сила искажения", &mut params.distortion_strength, 0.002);
            let distortion = (!distortion.is_empty()).then_some(distortion);
            if distortion != params.distortion_texture {
                params.distortion_texture = distortion;
                dirty = true;
            }
        } else {
            ui.separator();
            let hashed_active =
                params.blend == crate::particles::ParticleBlend::Alpha && params.alpha_hashed;
            if params.blend == crate::particles::ParticleBlend::Alpha {
                dirty |= ui
                    .checkbox(&mut params.alpha_hashed, "Дизеринг альфы")
                    .on_hover_text(
                        "Hashed alpha: стохастическое покрытие сглаживается TAA; глубина и векторы движения включаются автоматически",
                    )
                    .changed();
            }
            dirty |= ui
                .add_enabled(
                    !hashed_active,
                    egui::Checkbox::new(&mut params.depth_write, "Запись глубины"),
                )
                .on_hover_text(if hashed_active {
                    "Включается автоматически дизерингом альфы"
                } else {
                    "Cutout-глубина для последующих прозрачных проходов и TAA"
                })
                .changed();
            dirty |= ui
                .checkbox(&mut params.cast_shadows, "Отбрасывать тени")
                .on_hover_text("Cutout CSM и тени точечных источников")
                .changed();
            dirty |= ui
                .add_enabled(
                    !hashed_active,
                    egui::Checkbox::new(&mut params.motion_vectors, "Векторы движения"),
                )
                .on_hover_text(if hashed_active {
                    "Включаются автоматически дизерингом альфы"
                } else {
                    "Движение частицы и камеры в velocity для TAA"
                })
                .changed();
            if (params.depth_write || params.cast_shadows) && !hashed_active {
                dirty |= drag_f32(ui, "Порог альфа-среза", &mut params.alpha_cutoff, 0.01);
            }
        }
    });

    dirty |= tags_edit_section(ui, world, &mut tags);

    if dirty {
        params.clamp();
        let mut after = before.clone();
        after.name = name_edit;
        after.tags = tags;
        after.local = before.local;
        after.local.w_axis = pos.extend(1.0);
        after.params = params;
        let slot = EntitySlot::Particles(pi);
        let Some(before_v) = world.get_entity(slot) else {
            return;
        };
        if after.tags != before.tags {
            world.tag_version += 1;
        }
        world.set_entity(slot, EntityValue::Particles(after.clone()));
        world.recompute_hierarchy();
        world.touch();
        session.push_entity_edit(world, slot, before_v, EntityValue::Particles(after));
    }

    // Свежие выборы/DnD несут uid 0; резолв выполняем после применения правок,
    // чтобы рабочая копия кадра не затёрла только что полученный uid.
    resolve_curve_refs(world, session, pi);
    refresh_particle_graph_diagnostic(world, session, pi);
}

/// Проверка выбранного `.gmat → .gsg` тем же particle codegen, что у GPU.
/// Обычные правки мира не входят в ключ: naga запускается только при смене
/// графа, функций, static overrides, blend или назначенного материала.
fn refresh_particle_graph_diagnostic(
    world: &World,
    session: &mut EditorSession,
    pi: usize,
) -> bool {
    let Some(node) = world.particles.get(pi) else {
        session.particle_graph_diagnostic = None;
        return false;
    };
    let mut key = crate::editor::session::ParticleGraphDiagnosticKey {
        entity_id: node.id,
        material: node.params.material.clone(),
        material_uid: 0,
        shader: 0,
        graph_revision: world.sg_graph_revision(),
        statics_key: 0,
        blend: node.params.blend,
    };
    if let Some(path) = node.params.material.as_deref().filter(|p| !p.is_empty()) {
        if let Some(uid) = world.material_asset_uid_of(path) {
            key.material_uid = uid;
            if let Some(asset) = world.resolve_material_asset(uid) {
                key.shader = asset.shader;
                if let Some(graph) = world.shader_graphs.get(&asset.shader) {
                    key.statics_key = graphon_render::ShaderGraph::static_hash_of(
                        &graph.resolve_statics(&asset.sg_params),
                    );
                }
            }
        }
    }
    if session
        .particle_graph_diagnostic
        .as_ref()
        .is_some_and(|d| d.key == key)
    {
        return false;
    }

    let (graph_path, error) = validate_particle_material(world, pi);
    if let Some(error) = &error {
        let graph = graph_path.as_deref().unwrap_or("<граф не назначен>");
        log::warn!("частицы «{}», граф «{graph}»: {error}", node.name);
    }
    session.particle_graph_diagnostic =
        Some(crate::editor::session::ParticleGraphDiagnostic { key, error });
    true
}

/// Свежий реестр uid важнее rel, сохранённого при загрузке: после rename
/// папки watcher мог обновить только AssetRegistry, а не shader_graph_paths.
fn current_particle_shader_path(world: &World, uid: u64) -> Option<String> {
    world
        .assets
        .path_of(uid)
        .map(str::to_string)
        .or_else(|| world.shader_rel_of(uid))
}

/// Возвращает актуальный uid→path графа и ошибку совместимости/компиляции.
/// Пустой material — режим уже выбран, ассет ещё не назначен.
fn validate_particle_material(world: &World, pi: usize) -> (Option<String>, Option<String>) {
    use graphon_render::shader_graph::{
        fragment_source_with, validate_wgsl, SgCustomParams, PARTICLES_WGSL,
    };

    let Some(node) = world.particles.get(pi) else {
        return (None, None);
    };
    let Some(material_path) = node.params.material.as_deref().filter(|p| !p.is_empty()) else {
        return (None, None);
    };
    let Some(material_uid) = world.material_asset_uid_of(material_path) else {
        return (
            None,
            Some(format!(
                "материал «{material_path}» не загружен или не найден"
            )),
        );
    };
    let Some(material) = world.materials.get(&material_uid) else {
        return (
            None,
            Some(format!("материал «{material_path}» не загружен")),
        );
    };
    if material.shader.is_none() {
        return (
            None,
            Some(format!("в материале «{material_path}» не назначен .gsg")),
        );
    }
    let Some(asset) = world.resolve_material_asset(material_uid) else {
        return (None, Some("материал не удалось разрешить".into()));
    };
    let graph_path = current_particle_shader_path(world, asset.shader).or_else(|| {
        material
            .shader
            .as_ref()
            .map(|g| g.path.clone())
            .filter(|p| !p.is_empty())
    });
    let graph_name = graph_path.clone().unwrap_or_else(|| material_path.into());
    let Some(kind) = world.shader_kind_of(asset.shader) else {
        return (graph_path, Some(format!("граф «{graph_name}» не загружен")));
    };
    if kind != graphon_render::SgKind::Particle {
        return (
            graph_path,
            Some(format!(
                "граф «{graph_name}» имеет класс {kind:?}; нужен particle"
            )),
        );
    }
    let Some(graph) = world.shader_graphs.get(&asset.shader) else {
        return (
            graph_path,
            Some("рукописный .wgsl не поддерживает particle-хост; выберите .gsg".into()),
        );
    };
    debug_assert_eq!(graph.kind, graphon_render::SgKind::Particle);

    let mut errors = Vec::new();
    let entry = world
        .sg_frame_entries(std::iter::once((asset.shader, asset.sg_params.clone())))
        .into_iter()
        .next();
    let Some(entry) = entry else {
        errors.push("граф не попал в кадр".into());
        return (graph_path, Some(errors.join("\n")));
    };
    let fns = world.fn_frame_entries();
    match fragment_source_with(
        PARTICLES_WGSL,
        &entry.graph,
        &entry.statics,
        &graphon_render::snapshot::FrameFnSource(&fns),
        &SgCustomParams::default(),
    ) {
        Ok(source) => {
            if let Err(e) = validate_wgsl(&source) {
                errors.push(e);
            }
        }
        Err(e) => errors.push(e.to_string()),
    }
    (graph_path, (!errors.is_empty()).then(|| errors.join("\n")))
}

// ─── Поля кривых и градиентов (пикеры .gecv) ─────────────────────────────

/// Секция, свёрнутая до первого открытия — как в прежнем редакторе частиц.
fn closed_section_ui(
    ui: &mut egui::Ui,
    id_salt: &str,
    title: &str,
    body: impl FnOnce(&mut egui::Ui),
) {
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(id_salt)
        .default_open(false)
        .show(ui, body);
}

/// Исход строки выбора ассета: обновление внутри (Changed), просьба
/// открепить (Clear) или тишина.
enum AssetRowOutcome {
    Unchanged,
    Changed,
    Clear,
}

/// Скалярное поле частицы: константа/пара — inline-числа, ключевые кривые —
/// только ссылкой на .gecv. DnD файла из браузера на превью назначает ассет.
fn curve_field(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    curves: &std::collections::HashMap<u64, CurveAsset>,
    label: &str,
    id: &str,
    p: &mut ScalarParam,
) -> bool {
    let mut dirty = false;
    ui.label(label);
    let mut mode = match p {
        ScalarParam::Const(_) => 0u8,
        ScalarParam::Between(_, _) => 1,
        _ => 2,
    };
    let mode_before = mode;
    egui::ComboBox::from_id_salt((id, "mode"))
        .selected_text(match mode {
            0 => "Константа",
            1 => "Между min-макс",
            _ => "Ассет .gecv",
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut mode, 0, "Константа");
            ui.selectable_value(&mut mode, 1, "Между min-макс");
            ui.selectable_value(&mut mode, 2, "Ассет .gecv");
        });
    if mode != mode_before {
        *p = match (mode, &*p) {
            (0, ScalarParam::Between(a, b)) => ScalarParam::constant((*a + *b) * 0.5),
            (0, ScalarParam::Asset { .. }) => ScalarParam::constant(1.0),
            (1, ScalarParam::Const(v)) => ScalarParam::between(*v, *v),
            (1, _) => ScalarParam::between(1.0, 1.5),
            _ => ScalarParam::Asset {
                asset: GesRef {
                    uid: 0,
                    path: String::new(),
                },
            },
        };
        dirty = true;
    }
    match p {
        ScalarParam::Const(v) => {
            let mut val = *v;
            let mut to_pair = false;
            ui.horizontal(|ui| {
                dirty |= ui.add(egui::DragValue::new(&mut val).speed(0.05)).changed();
                to_pair = ui
                    .small_button("±")
                    .on_hover_text("В пару min-макс")
                    .clicked();
            });
            if *v != val {
                *v = val;
                dirty = true;
            }
            if to_pair {
                *p = ScalarParam::between(val, val);
                dirty = true;
            }
        }
        ScalarParam::Between(a, b) => {
            let (mut lo, mut hi) = (*a, *b);
            let mut to_const = false;
            ui.horizontal(|ui| {
                dirty |= drag_f32(ui, "мин", &mut lo, 0.05);
                dirty |= drag_f32(ui, "макс", &mut hi, 0.05);
                to_const = ui
                    .small_button("±")
                    .on_hover_text("В константу (среднее)")
                    .clicked();
            });
            if (*a, *b) != (lo, hi) {
                *a = lo;
                *b = hi;
                dirty = true;
            }
            if to_const {
                *p = ScalarParam::constant((lo + hi) * 0.5);
                dirty = true;
            }
        }
        ScalarParam::Asset { asset } => match asset_row(ui, session, curves, id, asset, true) {
            AssetRowOutcome::Changed => dirty = true,
            AssetRowOutcome::Clear => {
                *p = ScalarParam::constant(1.0);
                dirty = true;
            }
            AssetRowOutcome::Unchanged => {}
        },
        _ => {
            ui.label("inline-ключи мигрируют в .gecv при загрузке сцены");
        }
    }
    dirty
}

/// Градиент по времени жизни: None — «не трогает цвет», иначе ссылка на
/// .gecv-градиент (пикер как у скалярных полей).
fn gradient_field(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    curves: &std::collections::HashMap<u64, CurveAsset>,
    label: &str,
    id: &str,
    g: &mut Option<GradientParam>,
) -> bool {
    let mut dirty = false;
    ui.label(label);
    let mut mode: u8 = if matches!(g, Some(GradientParam::Asset { .. })) {
        1
    } else {
        0
    };
    let mode_before = mode;
    egui::ComboBox::from_id_salt((id, "mode"))
        .selected_text(if mode == 0 {
            "Нет (белый)"
        } else {
            "Ассет .gecv"
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut mode, 0, "Нет (белый)");
            ui.selectable_value(&mut mode, 1, "Ассет .gecv");
        });
    if mode != mode_before {
        *g = if mode == 1 {
            Some(GradientParam::Asset {
                asset: GesRef {
                    uid: 0,
                    path: String::new(),
                },
            })
        } else {
            None
        };
        dirty = true;
    }
    if let Some(GradientParam::Asset { asset }) = g {
        match asset_row(ui, session, curves, id, asset, false) {
            AssetRowOutcome::Changed => dirty = true,
            AssetRowOutcome::Clear => {
                *g = None;
                dirty = true;
            }
            AssetRowOutcome::Unchanged => {}
        }
    }
    dirty
}

/// Пикер .gecv-ассета: превью-стрип (клик — редактор кривой, цель DnD из
/// браузера), под ним ComboBox файлов проекта + «✎» (редактор) + «⏏»
/// (открепить). Две строки не обрезают кнопки в узком доке «Параметров».
fn asset_row(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    curves: &std::collections::HashMap<u64, CurveAsset>,
    id_salt: &str,
    asset: &mut GesRef,
    expect_curve: bool,
) -> AssetRowOutcome {
    let mut outcome = AssetRowOutcome::Unchanged;
    let rel_owned = (!asset.path.is_empty()).then(|| asset.path.clone());
    let resolved = if rel_owned.is_some() {
        curves.get(&asset.uid)
    } else {
        None
    };
    ui.vertical(|ui| {
        let (resp, painter) = ui.allocate_painter(egui::vec2(120.0, 34.0), egui::Sense::click());
        paint_asset_strip(
            &painter,
            resp.rect,
            rel_owned.as_deref(),
            resolved,
            expect_curve,
        );
        let resp = resp.on_hover_text(match rel_owned.as_deref() {
            Some(r) => format!(
                "{r}\nклик — открыть в редакторе кривой · бросьте .gecv из браузера, чтобы заменить"
            ),
            None => "Выберите .gecv в списке или бросьте файл из браузера".to_string(),
        });
        if let Some(drag) = egui::DragAndDrop::payload::<DragAsset>(ui.ctx()) {
            if drag.kind == AssetKind::Curve {
                let over = ui
                    .input(|i| i.pointer.latest_pos())
                    .is_some_and(|pos| resp.rect.contains(pos));
                if over {
                    ui.painter().rect_stroke(
                        resp.rect,
                        2.0,
                        egui::Stroke::new(2.0, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if ui.input(|i| i.pointer.any_released()) {
                        *asset = GesRef {
                            uid: 0,
                            path: drag.rel.clone(),
                        };
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        outcome = AssetRowOutcome::Changed;
                    }
                }
            }
        }
        if resp.clicked() {
            if let Some(r) = &rel_owned {
                session.curve_editing = Some(r.clone());
                session.curve_editor_open = true;
            }
        }
        ui.horizontal_wrapped(|ui| {
            // Обход диска — только пока список открыт; длинный путь сокращаем.
            let label = rel_owned
                .as_deref()
                .map(|r| crate::sg_blackboard::clip_middle(r.rsplit('/').next().unwrap_or(r), 20));
            match asset_pick_ui_labeled(
                ui,
                egui::Id::new((id_salt, "pick")),
                &[AssetKind::Curve],
                rel_owned.as_deref(),
                label.as_deref(),
            ) {
                PickChange::Assign(new_rel) => {
                    *asset = GesRef {
                        uid: 0,
                        path: new_rel,
                    };
                    outcome = AssetRowOutcome::Changed;
                }
                PickChange::Clear => {
                    *asset = GesRef {
                        uid: 0,
                        path: String::new(),
                    };
                    outcome = AssetRowOutcome::Changed;
                }
                PickChange::None => {}
            }
            if ui
                .small_button("✎")
                .on_hover_text("Открыть ассет в редакторе кривой")
                .clicked()
                && rel_owned.is_some()
            {
                session.curve_editing = rel_owned.clone();
                session.curve_editor_open = true;
            }
            if ui
                .small_button("⏏")
                .on_hover_text("Убрать ассет (нейтральное значение)")
                .clicked()
            {
                outcome = AssetRowOutcome::Clear;
            }
        });
    });
    outcome
}

/// Превью-стрип ассета: полилиния кривой по bake_lut или цветная полоса
/// градиента; бейдж показывает несоответствие вида ассета полю.
fn paint_asset_strip(
    p: &egui::Painter,
    rect: egui::Rect,
    rel: Option<&str>,
    resolved: Option<&CurveAsset>,
    expect_curve: bool,
) {
    use egui::Align2;
    p.rect_filled(rect, 2.0, egui::Color32::from_gray(22));
    let text = |p: &egui::Painter, s: &str, col: egui::Color32| {
        let _ = p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            s,
            egui::FontId::proportional(10.5),
            col,
        );
    };
    match (resolved, expect_curve) {
        (Some(CurveAsset::Curve { curve }), true) => {
            let lut = curve.bake_lut();
            let (mut mn, mut mx) = (f32::MAX, f32::MIN);
            for v in &lut {
                mn = mn.min(*v);
                mx = mx.max(*v);
            }
            let span = (mx - mn).max(1e-4);
            let pts: Vec<egui::Pos2> = lut
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let f = (*v - mn) / span;
                    egui::pos2(
                        rect.left() + i as f32 / (lut.len() - 1) as f32 * rect.width(),
                        rect.bottom() - f * rect.height(),
                    )
                })
                .collect();
            p.add(egui::Shape::line(
                pts,
                egui::Stroke::new(1.4, crate::theme::ACCENT),
            ));
        }
        (Some(CurveAsset::Gradient { gradient }), false) => {
            const N: usize = 24;
            for i in 0..N {
                let t = i as f32 / (N - 1) as f32;
                let c = gradient.eval(t);
                let col = egui::Color32::from_rgba_unmultiplied(
                    (srgb(c[0]) * 255.0) as u8,
                    (srgb(c[1]) * 255.0) as u8,
                    (srgb(c[2]) * 255.0) as u8,
                    (c[3].clamp(0.0, 1.0) * 255.0) as u8,
                );
                let x0 = rect.left() + rect.width() * i as f32 / N as f32;
                p.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, rect.top()),
                        egui::pos2(x0 + rect.width() / N as f32 + 1.0, rect.bottom()),
                    ),
                    0.0,
                    col,
                );
            }
        }
        (Some(_), _) => text(p, "⚠ другой вид ассета", egui::Color32::YELLOW),
        (None, _) => match rel {
            Some(_) => text(p, "⚠ нет в библиотеке", egui::Color32::YELLOW),
            None => text(
                p,
                "выберите или бросьте .gecv",
                egui::Color32::from_gray(110),
            ),
        },
    }
    p.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(80)),
        egui::StrokeKind::Inside,
    );
}

/// Ленивый резолв ссылок .gecv выбранной системы. Провалившиеся пути
/// помечаются в сессии, чтобы не дёргать диск и не спамить warn каждый кадр.
fn resolve_curve_refs(world: &mut World, session: &mut EditorSession, idx: usize) {
    let needs: Vec<(&'static str, String)> = {
        let p = &world.particles[idx].params;
        let mut v: Vec<(&'static str, String)> = Vec::new();
        p.for_each_curve_asset(|name, asset| {
            if (asset.uid == 0 || !world.curves.contains_key(&asset.uid)) && !asset.path.is_empty()
            {
                v.push((name, asset.path.clone()));
            }
        });
        v
    };
    for (field, path) in needs {
        if session.curve_load_failed.contains(&path) {
            continue;
        }
        match world.load_curve_asset(&path) {
            Ok(uid) => {
                if world.particles[idx].params.set_curve_uid(field, uid) {
                    world.touch();
                }
            }
            Err(e) => {
                log::warn!("кривая «{path}»: {e}");
                session.curve_load_failed.insert(path);
            }
        }
    }
}

/// Стартовый цвет: константа или «между двумя» (color-picker'ы RGBA).
fn color_field(ui: &mut egui::Ui, label: &str, color: &mut MinMaxColor) -> bool {
    let mut dirty = false;
    ui.label(label);
    match color {
        MinMaxColor::Single(c) => {
            dirty |= color_rgba(ui, c);
            if ui
                .small_button("±")
                .on_hover_text("В пару цветов")
                .clicked()
            {
                *color = MinMaxColor::Two(*c, *c);
                dirty = true;
            }
        }
        MinMaxColor::Two(a, b) => {
            ui.label("мин");
            dirty |= color_rgba(ui, a);
            ui.label("макс");
            dirty |= color_rgba(ui, b);
            if ui.small_button("±").on_hover_text("В один цвет").clicked() {
                *color = MinMaxColor::Single(*a);
                dirty = true;
            }
        }
    }
    dirty
}

/// RGBA color-picker (линейное хранение ↔ sRGB отображение, как у огней).
/// pub(crate): реиспользуется окном «Кисть» и редактором градиента .gecv.
pub(crate) fn color_rgba(ui: &mut egui::Ui, rgba: &mut [f32; 4]) -> bool {
    let mut c = egui::Color32::from_rgba_unmultiplied(
        (srgb(rgba[0]) * 255.0) as u8,
        (srgb(rgba[1]) * 255.0) as u8,
        (srgb(rgba[2]) * 255.0) as u8,
        (rgba[3].clamp(0.0, 1.0) * 255.0) as u8,
    );
    if ui.color_edit_button_srgba(&mut c).changed() {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        *rgba = [
            lin(r as f32 / 255.0),
            lin(g as f32 / 255.0),
            lin(b as f32 / 255.0),
            a as f32 / 255.0,
        ];
        return true;
    }
    false
}

fn drag_u32(ui: &mut egui::Ui, label: &str, value: &mut u32, speed: u32) -> bool {
    ui.add(
        egui::DragValue::new(value)
            .speed(speed as f64)
            .prefix(format!("{label} ")),
    )
    .changed()
}

fn srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn lin(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_convert_round_trip() {
        for i in 0..=16 {
            let lin_v = i as f32 / 16.0;
            let back = super::lin(super::srgb(lin_v));
            assert!((back - lin_v).abs() < 1.0 / 255.0, "{lin_v} → {back}");
        }
    }

    /// Пустой градиент — непрозрачный белый: нейтральный цвет не ломает
    /// эффект, пока автор не добавил ключи.
    #[test]
    fn default_gradient_is_white() {
        let g = crate::particles::ColorGradient::default();
        assert_eq!(g.eval(0.5), [1.0; 4]);
    }

    #[test]
    fn particle_graph_diagnostic_validates_class_and_codegen() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.particles.push(crate::world::ParticlesNode {
            id: 33,
            name: "Дымовой тест".into(),
            tags: Vec::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            params: crate::particles::ParticleParams {
                material: Some("materials/particle.gmat".into()),
                ..Default::default()
            },
        });
        world.shader_graphs.insert(
            11,
            graphon_render::ShaderGraph::new_particle("particle-test"),
        );
        world
            .shader_graph_paths
            .insert(11, "shader_graphs/particle.gsg".into());
        world.materials.insert(
            22,
            crate::graphon_material::GraphonMaterial {
                shader: Some(GesRef {
                    uid: 11,
                    path: "shader_graphs/stale_name.gsg".into(),
                }),
                ..Default::default()
            },
        );
        world
            .material_paths
            .insert(22, "materials/particle.gmat".into());
        let mut session = crate::editor::test_session();

        assert!(super::refresh_particle_graph_diagnostic(
            &world,
            &mut session,
            0
        ));
        assert_eq!(
            session
                .particle_graph_diagnostic
                .as_ref()
                .and_then(|d| d.error.as_deref()),
            None
        );
        world.assets = crate::asset_ids::AssetRegistry::from_uids(
            "entries:\n- rel: shader_graphs/moved/particle.gsg\n  uid: 11\n",
        )
        .unwrap();
        let (current_path, error) = super::validate_particle_material(&world, 0);
        assert!(error.is_none());
        assert_eq!(
            current_path.as_deref(),
            Some("shader_graphs/moved/particle.gsg"),
            "UID-реестр после rename важнее протухшего path"
        );
        world.touch();
        assert!(
            !super::refresh_particle_graph_diagnostic(&world, &mut session, 0),
            "обычная правка мира не пересобирает WGSL"
        );

        world.shader_graphs.get_mut(&11).unwrap().kind = graphon_render::SgKind::Surface;
        world.invalidate_sg_identity_cache();
        super::refresh_particle_graph_diagnostic(&world, &mut session, 0);
        let error = session
            .particle_graph_diagnostic
            .as_ref()
            .and_then(|d| d.error.as_deref())
            .unwrap();
        assert!(error.contains("нужен particle"), "{error}");
        assert!(
            error.contains("shader_graphs/moved/particle.gsg"),
            "{error}"
        );

        let graph = world.shader_graphs.get_mut(&11).unwrap();
        graph.kind = graphon_render::SgKind::Particle;
        graph.nodes.push(graphon_render::SgNode::new(
            2,
            [0.0, 0.0],
            graphon_render::SgNodeKind::WorldPos,
        ));
        graph.edges.push(graphon_render::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        world.invalidate_sg_identity_cache();
        super::refresh_particle_graph_diagnostic(&world, &mut session, 0);
        assert!(
            session
                .particle_graph_diagnostic
                .as_ref()
                .and_then(|d| d.error.as_deref())
                .is_some_and(|e| e.contains("узел 2")),
            "{:?}",
            session.particle_graph_diagnostic
        );
    }
}
