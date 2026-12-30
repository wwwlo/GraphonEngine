/// Колонка «Детали» шейдер-графа (SD): аналог Details в UE Material
/// Editor — слева в окне графа. Три состояния: свойства графа (ничего
/// не выделено), одна нода («Свойства» + «Входы» + «Сведения»), несколько
/// нод (сводка + групповое удаление). Правки мутируют snarl напрямую и
/// взводят `changed` — undo берёт их из общего снимка YAML (`show_core`).
use crate::sg_texture_picker::{pick_path, Target as TextureTarget};
use crate::texture_picker::Options as TextureOptions;
use graphon_render::shader_graph::{
    self, SgCmp, SgColorBlendMode, SgKind, SgMipMode, SgNode, SgNodeKind, SgNormalSpace, SgPortVal,
    SgSamplerHint, SgSmpAniso, SgSmpFilter, SgSmpWrap, SgTexType, SgType,
};

#[cfg(test)]
mod mip_tests;
mod sampling;
use sampling::{material_texture_asset_ui, mip_mode_row};
pub(crate) use sampling::{
    mip_mode_combo, preserve_sample_mip_wires, sampler_rows_ui, FreeMipStages,
};

use crate::shader_graph_panel::PanelState;
use crate::world::World;

/// Ширина колонки «Детали» (как Details в UE — слева, фиксированная).
pub const DETAILS_WIDTH: f32 = 280.0;

/// Режимы кастомного освещения (SG12) — пин custom_lighting выходной ноды.
/// Коды едут в gbuffer2.b (×0.5), расшифровка — light.wgsl/gi_apply.wgsl.
const SHADING_MODEL_CHOICES: &[(&str, f32)] = &[
    ("Стандартный свет", 0.0),
    ("Unlit — свет в графе", 1.0),
    ("Unlit без GI", 2.0),
];

pub fn details_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    changed: &mut bool,
) {
    ui.heading("Детали");
    ui.separator();
    if panel.blackboard_open && crate::sg_blackboard::property_details_ui(ui, world, panel, changed)
    {
        return;
    }
    let selected: Vec<egui_snarl::NodeId> = panel
        .selected
        .iter()
        .map(|i| egui_snarl::NodeId(*i))
        .filter(|id| panel.snarl.get_node(*id).is_some())
        .collect();
    match selected.as_slice() {
        [] => details_graph_ui(ui, world, panel, changed),
        [one] => details_node_ui(ui, world, panel, *one, changed),
        many => details_multi_ui(ui, panel, many, changed),
    }
}

/// Нет выделения — свойства графа (в UE здесь свойства материала).
fn details_graph_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    changed: &mut bool,
) {
    egui::Grid::new("sg_details_graph")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label("Имя");
            if ui.text_edit_singleline(&mut panel.name).changed() {
                *changed = true;
            }
            ui.end_row();
            ui.label("Класс");
            let before_kind = panel.kind;
            egui::ComboBox::from_id_salt("sg_details_class")
                .selected_text(match panel.kind {
                    SgKind::Surface => "поверхность",
                    SgKind::MaterialPass => "проход материала",
                    SgKind::Glass => "стекло",
                    SgKind::Post => "пост-обработка",
                    SgKind::Sky => "небо",
                    SgKind::Compute => "вычисления",
                    SgKind::Volume => "объём",
                    SgKind::Decal => "декаль (Decal)",
                    SgKind::Function => "функция",
                    SgKind::Free => "свободный",
                    SgKind::Particle => "частицы",
                })
                .show_ui(ui, |ui| {
                    for (k, label) in [
                        (SgKind::Surface, "поверхность"),
                        (SgKind::MaterialPass, "проход материала"),
                        (SgKind::Glass, "стекло"),
                        (SgKind::Post, "пост-обработка"),
                        (SgKind::Sky, "небо"),
                        (SgKind::Compute, "вычисления"),
                        (SgKind::Volume, "объём"),
                        (SgKind::Decal, "декаль (Decal)"),
                        (SgKind::Particle, "частицы"),
                        // Свободный (SG24e-фикс): класс рукописного графа —
                        // конвертация шаблонного разрешена (entry сеется
                        // ниже); обратная смена под охраной свободных нод.
                        (SgKind::Free, "свободный (рукописный)"),
                    ] {
                        ui.selectable_value(&mut panel.kind, k, label);
                    }
                });
            // Смена класса = замена выходной ноды (у каждого свой набор
            // входов); undo накрывает общий снимок YAML при сохранении.
            let mut class_blocked = false;
            if panel.kind != before_kind {
                // SG24b: свободные ноды ссылаются на ресурсы/entry, которых
                // шаблонный класс не хранит (модель пишет их только при
                // равенстве классов) — тихая порча, поэтому блок.
                if panel.snarl.nodes().any(|n| n.kind.free_only()) {
                    panel.kind = before_kind;
                    log::warn!(
                        "смена класса заблокирована: сначала удали свободные ноды — \
                         вместе с классом Free стираются ресурсы/entry/структуры графа"
                    );
                    class_blocked = true;
                } else {
                    if before_kind == SgKind::Free {
                        log::warn!(
                            "смена класса свободного графа: ресурсы/entry/структуры не переносятся"
                        );
                    }
                    // Конвертация В свободный (SG24e-фикс): free-поля панель
                    // авторит через base (модель мержит их при равенстве
                    // классов) — без посева entry граф не сгенерится и не
                    // сохранится (валидация SG24a).
                    if panel.kind == SgKind::Free && before_kind != SgKind::Free {
                        seed_free_base(panel);
                    }
                    replace_class_output(panel);
                    *changed = true;
                }
            }
            // SG24b: постоянная подсказка — свободный граф несёт поля,
            // которых шаблонный класс не сохранит.
            if panel.kind == SgKind::Free {
                ui.end_row();
                ui.label("");
                ui.colored_label(
                    crate::sg_blackboard::WARN_AMBER,
                    "свободный граф: смена класса заблокирована, пока есть свободные ноды",
                );
                ui.end_row();
            } else if class_blocked {
                ui.colored_label(
                    crate::sg_blackboard::ERROR_RED,
                    "сначала удали свободные ноды",
                );
            }
            ui.end_row();
            ui.label("Нод");
            ui.label(panel.snarl.nodes_pos().count().to_string());
            ui.end_row();
            ui.label("Связей");
            ui.label(panel.snarl.wires().count().to_string());
            ui.end_row();
            ui.label("Параметров");
            ui.label(panel.params.len().to_string());
            ui.end_row();
        });
    let is_graph_document = panel.loaded.as_deref().is_none_or(|rel| {
        rel.is_empty()
            || rel
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gsg"))
    });
    if panel.kind == SgKind::Post && panel.open_subgraph.is_none() && is_graph_document {
        *changed |= crate::post_stage_ui::selector(ui, &mut panel.post_stage);
    }
    // Состояние растеризации (SG27f, Unity Target Settings): cull/zwrite
    // для поверхностей, +blend для стекла. Поле графа — пайплайны варианта
    // строятся с ним; смена уходит в structure_key (пересборка варианта).
    if matches!(panel.kind, SgKind::Surface | SgKind::Glass) {
        ui.add_space(6.0);
        ui.strong("Состояние");
        egui::Grid::new("sg_render_state")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("Отсечение");
                let mut cull = panel.render_state.cull;
                egui::ComboBox::from_id_salt("sg_rs_cull")
                    .selected_text(match cull {
                        shader_graph::SgCull::Off => "выключено (дефолт)",
                        shader_graph::SgCull::Back => "задние",
                        shader_graph::SgCull::Front => "передние",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut cull,
                            shader_graph::SgCull::Off,
                            "выключено (дефолт)",
                        );
                        ui.selectable_value(&mut cull, shader_graph::SgCull::Back, "задние");
                        ui.selectable_value(&mut cull, shader_graph::SgCull::Front, "передние");
                    });
                if cull != panel.render_state.cull {
                    panel.render_state.cull = cull;
                    *changed = true;
                }
                ui.end_row();
                // zwrite — только gbuffer-пас (у glass исторически выкл).
                ui.label("Экранные отражения (SSR)").on_hover_text(
                    "Отключает Screen Space Reflections только для этого шейдера. IBL, пробы и преломление сохраняются.",
                );
                *changed |= ui.checkbox(&mut panel.render_state.screen_space_reflections, "").changed();
                ui.end_row();
                if panel.kind == SgKind::Surface {
                    ui.label("Запись глубины");
                    if ui.checkbox(&mut panel.render_state.zwrite, "").changed() {
                        *changed = true;
                    }
                    ui.end_row();
                }
                if panel.kind == SgKind::Glass {
                    ui.label("Запись глубины").on_hover_text(
                        "Запись глубины цветового прохода Glass, отдельная от Glass Depth",
                    );
                    *changed |= ui
                        .checkbox(&mut panel.render_state.glass_zwrite, "")
                        .changed();
                    ui.end_row();
                    ui.label("Depth Test");
                    use shader_graph::SgGlassDepthCompare as D;
                    let old = panel.render_state.glass_depth_compare;
                    egui::ComboBox::from_id_salt("sg_glass_depth_compare")
                        .selected_text(format!("{old:?}"))
                        .show_ui(ui, |ui| {
                            for mode in [
                                D::Never,
                                D::Less,
                                D::LessEqual,
                                D::Equal,
                                D::GreaterEqual,
                                D::Greater,
                                D::NotEqual,
                                D::Always,
                            ] {
                                ui.selectable_value(
                                    &mut panel.render_state.glass_depth_compare,
                                    mode,
                                    format!("{mode:?}"),
                                );
                            }
                        });
                    *changed |= old != panel.render_state.glass_depth_compare;
                    ui.end_row();
                    ui.label("Блендинг");
                    let mut blend = panel.render_state.blend;
                    egui::ComboBox::from_id_salt("sg_rs_blend")
                        .selected_text(match blend {
                            shader_graph::SgBlend::Replace => "замена (opaque)",
                            shader_graph::SgBlend::Alpha => "альфа",
                            shader_graph::SgBlend::Additive => "аддитив",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut blend,
                                shader_graph::SgBlend::Replace,
                                "замена (opaque)",
                            );
                            ui.selectable_value(&mut blend, shader_graph::SgBlend::Alpha, "альфа");
                            ui.selectable_value(
                                &mut blend,
                                shader_graph::SgBlend::Additive,
                                "аддитив",
                            );
                        });
                    if blend != panel.render_state.blend {
                        panel.render_state.blend = blend;
                        *changed = true;
                    }
                    ui.end_row();
                }
            });
        // Проба экрана (SG50): шаги/шаг/кап марша screen_probe. Чекбокс
        // включает поле графа (None — дефолты шаблона: 16/0.12/30.72);
        // значения входят в structure_key — смена пересобирает вариант.
        if panel.kind == SgKind::Glass {
            ui.add_space(6.0);
            ui.strong("Проба экрана");
            egui::Grid::new("sg_probe")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    let mut on = panel.probe.is_some();
                    ui.label("Свои значения")
                        .on_hover_text("выкл — константы шаблона (16 шагов, шаг 0.12, кап 30.72)");
                    if ui.checkbox(&mut on, "").changed() {
                        panel.probe = on.then(shader_graph::SgProbe::default);
                        *changed = true;
                    }
                    ui.end_row();
                    if let Some(p) = panel.probe.as_mut() {
                        ui.label("Шагов");
                        if ui
                            .add(egui::DragValue::new(&mut p.steps).range(1..=256))
                            .changed()
                        {
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Начальный шаг");
                        if ui
                            .add(
                                egui::DragValue::new(&mut p.step0)
                                    .speed(0.01)
                                    .range(0.01..=2.0),
                            )
                            .changed()
                        {
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Дистанция");
                        if ui
                            .add(
                                egui::DragValue::new(&mut p.max_t)
                                    .speed(1.0)
                                    .range(1.0..=1000.0),
                            )
                            .changed()
                        {
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Уточнение").on_hover_text("Шаги бисекции луча");
                        *changed |= ui
                            .add(egui::DragValue::new(&mut p.refine_steps).range(0..=16))
                            .changed();
                        ui.end_row();
                        ui.label("Отладка оптики");
                        use graphon_render::shader_graph::SgProbeDebugView as D;
                        let before = p.debug_view;
                        let modes = [
                            (D::Off, "Выключено", "Выкл."),
                            (D::ReflectionHit, "Отражение: попадание", "Отр.: hit"),
                            (D::RefractionHit, "Преломление: попадание", "Прел.: hit"),
                            (D::ReflectionDistance, "Отражение: дистанция", "Отр.: dist"),
                            (
                                D::RefractionDistance,
                                "Преломление: дистанция",
                                "Прел.: dist",
                            ),
                        ];
                        egui::ComboBox::from_id_salt("sg_probe_debug")
                            .width(112.0)
                            .selected_text(
                                modes
                                    .iter()
                                    .find(|(mode, _, _)| *mode == before)
                                    .map_or("Выкл.", |(_, _, short)| *short),
                            )
                            .show_ui(ui, |ui| {
                                for (mode, label, _) in modes {
                                    ui.selectable_value(&mut p.debug_view, mode, label);
                                }
                            });
                        *changed |= before != p.debug_view;
                        ui.end_row();
                        ui.label("Допуск глубины");
                        *changed |= ui
                            .add(
                                egui::DragValue::new(&mut p.depth_bias)
                                    .speed(0.0001)
                                    .range(0.0..=1.0),
                            )
                            .changed();
                        ui.end_row();
                    }
                });
            if let Some(p) = panel.probe.as_mut() {
                for (title, sky, color) in [
                    (
                        "Промах отражения",
                        &mut p.reflection_miss_sky,
                        &mut p.reflection_miss_color,
                    ),
                    (
                        "Промах преломления",
                        &mut p.refraction_miss_sky,
                        &mut p.refraction_miss_color,
                    ),
                ] {
                    ui.separator();
                    ui.label(title);
                    *changed |= ui.checkbox(sky, "Использовать небо").changed();
                    ui.small("Цвет промаха (linear RGB)");
                    ui.horizontal(|ui| {
                        let width = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x)
                            / 3.0)
                            .max(40.0);
                        for (c, channel) in color.iter_mut().zip(["R ", "G ", "B "]) {
                            *changed |= ui
                                .add_sized(
                                    [width, ui.spacing().interact_size.y],
                                    egui::DragValue::new(c)
                                        .prefix(channel)
                                        .speed(0.01)
                                        .range(0.0..=100.0),
                                )
                                .changed();
                        }
                    });
                }
            }
        }
    }
    // Ресурсы свободного графа (SG24e): пользовательские текстуры/сэмплеры
    // запускают граф без реестра движка; текстурному слоту назначается имя
    // из библиотеки текстур (без назначения — белая заглушка пасса).
    if panel.kind == SgKind::Free {
        ui.add_space(6.0);
        ui.strong("Ресурсы");
        seed_free_base(panel);
        let Some(base) = panel.base.as_mut() else {
            return;
        };
        let mut spawn = None;
        let fixed_layout = graphon_render::shader_graph_universal::is_free_surface(base)
            || panel
                .snarl
                .nodes()
                .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput));
        if fixed_layout {
            ui.weak("Free Surface: layout фиксирован. Доступны только ресурсы его прохода.");
        }
        ui.add_enabled_ui(!fixed_layout, |ui| {
            egui::ComboBox::from_id_salt("sg_direct_resource_add")
                .selected_text("+ Ресурс")
                .show_ui(ui, |ui| {
                    for view in shader_graph::SgSampleView::ALL {
                        if ui.selectable_label(false, view.label()).clicked() {
                            spawn = Some(declare_free_resource(
                                &mut base.resources,
                                FreeSlot::Image(view),
                            ));
                        }
                    }
                    ui.separator();
                    for preset in shader_graph::SG_PRESETS {
                        let label = format!(
                            "Sampler: {} / {} / {}",
                            preset.filter.label(),
                            preset.wrap.label(),
                            preset.aniso.label()
                        );
                        if ui.selectable_label(false, label).clicked() {
                            spawn = Some(declare_free_resource(
                                &mut base.resources,
                                FreeSlot::Sampler(preset),
                            ));
                        }
                    }
                });
        });
        for r in base.resources.iter_mut() {
            let fixed_resource =
                r.imported || graphon_render::sg_runtime::engine_resource(&r.name).is_some();
            ui.horizontal(|ui| {
                ui.label(&r.name);
                ui.weak(format!("{:?}", r.class));
                if (r.class == shader_graph::SgResourceClass::Sampler
                    || shader_graph::SgSampleView::ALL
                        .iter()
                        .any(|v| v.resource_type().wgsl_name() == r.ty))
                    && ui
                        .small_button("→ граф")
                        .on_hover_text("Добавить узел этого ресурса")
                        .clicked()
                {
                    spawn = Some(SgNodeKind::FreeGlobal {
                        path: r.name.clone(),
                        ty: r.ty.clone(),
                    });
                }
                if fixed_resource {
                    ui.weak("ресурс прохода");
                } else if r.texture.is_empty()
                    && r.class == shader_graph::SgResourceClass::SampledTexture
                {
                    ui.weak("заглушка");
                }
            });
            if !fixed_resource && r.class == shader_graph::SgResourceClass::SampledTexture {
                use graphon_render::graph_texture::GraphImageBinding;
                let binding = GraphImageBinding::from_resource(r);
                if let Some(binding) = binding.filter(|binding| !binding.needs_attachment()) {
                    ui.horizontal(|ui| {
                        ui.label("Текстура");
                        *changed |= pick_path(
                            ui,
                            egui::Id::new(("sg_res_tex", &r.name)),
                            world,
                            &mut r.texture,
                            TextureTarget::Free(binding),
                            TextureOptions::optional("—", "— (заглушка)"),
                        );
                    });
                } else if binding.is_some() {
                    ui.weak("Depth/MSAA: нужна цель прохода, не файл текстуры.");
                } else {
                    ui.weak("Введите корректный тип текстуры, чтобы открыть список.");
                }
                // Arrays/cubes can still be assembled from individual faces.
                // Keep the explicit load: mode and target: bindings available.
                ui.horizontal(|ui| {
                    let is_array = r.ty.contains("_array") || r.ty.contains("cube");
                    ui.label(if is_array {
                        "Слои (;)"
                    } else {
                        "Путь / цель"
                    });
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut r.texture)
                            .hint_text(if is_array {
                                "путь;путь;…"
                            } else {
                                "assets/… / target:UID:имя"
                            })
                            .desired_width(150.0),
                    );
                    if edit.lost_focus() {
                        let trimmed = r.texture.trim();
                        if trimmed.len() != r.texture.len() {
                            r.texture = trimmed.to_owned();
                            *changed = true;
                        }
                    }
                    *changed |= edit.changed();
                });
            }
        }
        if let Some(kind) = spawn {
            let id = panel.snarl.nodes().map(|n| n.id).max().unwrap_or(0) + 1;
            let pos = egui::pos2(40.0 + (id % 8) as f32 * 24.0, 40.0 + (id % 6) as f32 * 24.0);
            crate::shader_graph_panel::insert_node_kind(&mut panel.snarl, id, pos, kind);
            *changed = true;
        }
    }
    ui.add_space(6.0);
    // Пресет «Unlit» (аналог Unlit Shader Graph в Unity): заменяет ноды,
    // рёбра и параметры текущего surface-графа. Как и смена класса, правка
    // откатывается общим снимком YAML при сохранении.
    if panel.kind == SgKind::Surface
        && ui
            .button("Пресет Unlit")
            .on_hover_text(
                "Заменить граф на unlit-пресет: текстура × Tint в emissive, \
                 без света и GI. Текущие ноды будут потеряны",
            )
            .clicked()
    {
        panel.apply_unlit_preset();
        *changed = true;
    }
    // Пресет «Custom Lighting» (аналог Unity Shader Graph Custom Lighting):
    // свет считается нодами графа (ламберт × тень атласа + ambient + цикл
    // точечных), движковый гасится через custom_lighting = 2.
    if panel.kind == SgKind::Surface
        && ui
            .button("Пресет Custom Lighting")
            .on_hover_text(
                "Заменить граф на custom-lighting-пресет: ламберт с тенью, \
                 ambient и циклом точечных огней. Текущие ноды будут потеряны",
            )
            .clicked()
    {
        panel.apply_custom_lighting_preset();
        *changed = true;
    }
    ui.weak("Выделите ноду — здесь появятся её свойства.");
    ui.weak("Параметры графа — колонка «Параметры» (Blackboard) справа.");
}

/// Посев free-полей base при конвертации шаблонного графа в свободный
/// (SG24e-фикс): панель правит ресурсы/entry только из base (модель
/// мержит их при равенстве классов) — без минимального entry граф
/// не сгенерится и «Сохранить» его откажет. Существующие поля не трогаем.
/// Смена класса: выходная нода старого класса уходит, спавнится выход
/// нового (позиция и id наследуются). Ключи снarla — СЛОТЫ Slab, а не
/// node.id: после загрузки файла ids идут с 1, слоты — с 0, ключ по id
/// попадал в чужой слот («invalid key» — паника на «Новом графе», подмена
/// ноды — на загруженном; поймано живым редактором 11-21).
pub(crate) fn replace_class_output(panel: &mut PanelState) {
    let old: Vec<egui_snarl::NodeId> = panel
        .snarl
        .nodes_pos_ids()
        .filter(|(_, _, n)| {
            matches!(
                n.kind,
                SgNodeKind::SurfaceOutput
                    | SgNodeKind::GlassOutput
                    | SgNodeKind::PostOutput
                    | SgNodeKind::SkyOutput
                    | SgNodeKind::ComputeOutput
                    | SgNodeKind::ParticleOutput
                    | SgNodeKind::VolumeOutput
                    | SgNodeKind::DecalOutput
                    | SgNodeKind::FunctionOutput { .. }
                    | SgNodeKind::FreeOutput { .. }
                    | SgNodeKind::FreeVertexOutput
                    // Vertex-выход (SG18b): при смене класса уходит вместе
                    // с фрагментным, взамен не спавнится (добавляется из
                    // меню).
                    | SgNodeKind::VertexOutput
            )
        })
        .map(|(idx, _, _)| idx)
        .collect();
    let pos = old
        .first()
        .and_then(|id| panel.snarl.get_node(*id))
        .map(|n| egui::Pos2::new(n.pos[0], n.pos[1]))
        .unwrap_or(egui::Pos2::new(360.0, 160.0));
    for id in old {
        panel.snarl.remove_node(id);
    }
    let out_kind = match panel.kind {
        SgKind::Surface => SgNodeKind::SurfaceOutput,
        SgKind::MaterialPass => SgNodeKind::MaterialPassOutput {
            outputs: vec![graphon_render::shader_graph::SgFnPin {
                name: "color0".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
            depth: false,
        },
        SgKind::Glass => SgNodeKind::GlassOutput,
        SgKind::Post => SgNodeKind::PostOutput,
        SgKind::Sky => SgNodeKind::SkyOutput,
        SgKind::Compute => SgNodeKind::ComputeOutput,
        SgKind::Particle => SgNodeKind::ParticleOutput,
        SgKind::Volume => SgNodeKind::VolumeOutput,
        SgKind::Decal => SgNodeKind::DecalOutput,
        SgKind::Function => SgNodeKind::FunctionOutput {
            outputs: Vec::new(),
        },
        SgKind::Free => SgNodeKind::FreeOutput {
            outputs: Vec::new(),
        },
    };
    let next_id = panel.snarl.nodes().map(|n| n.id).max().unwrap_or(0) + 1;
    panel
        .snarl
        .insert_node(pos, SgNode::new(next_id, [pos.x, pos.y], out_kind));
}

enum FreeSlot {
    Image(shader_graph::SgSampleView),
    Sampler(&'static shader_graph::SgPreset),
}

fn declare_free_resource(
    resources: &mut Vec<shader_graph::SgResource>,
    slot: FreeSlot,
) -> SgNodeKind {
    use shader_graph::{SgResource, SgResourceClass};
    let binding = (0..)
        .find(|b| !resources.iter().any(|r| r.group == 1 && r.binding == *b))
        .unwrap();
    let (name, ty, class) = match slot {
        FreeSlot::Image(v) => {
            let name = (0..)
                .map(|i| format!("sg_image_{i}"))
                .find(|n| !resources.iter().any(|r| r.name == *n))
                .unwrap();
            (
                name,
                v.resource_type().wgsl_name(),
                SgResourceClass::SampledTexture,
            )
        }
        FreeSlot::Sampler(p) => (p.name.to_owned(), "sampler", SgResourceClass::Sampler),
    };
    if !resources.iter().any(|r| r.name == name) {
        resources.push(SgResource {
            name: name.clone(),
            class,
            ty: ty.into(),
            group: 1,
            binding,
            min_size: 0,
            values: vec![],
            texture: String::new(),
            imported: false,
        });
    }
    // Imported declarations keep their actual type (including a conflicting reserved
    // preset name); never invent a different output pin for the existing resource.
    let actual = &resources
        .iter()
        .find(|r| r.name == name)
        .expect("declared above")
        .ty;
    SgNodeKind::FreeGlobal {
        path: name,
        ty: actual.clone(),
    }
}

fn seed_free_base(panel: &mut PanelState) {
    let base = panel
        .base
        .get_or_insert_with(|| graphon_render::shader_graph::ShaderGraph::code_shell(SgKind::Free));
    base.kind = SgKind::Free;
    if base.entry.is_empty() {
        base.entry = "fs_free".into();
        base.entry_param_ty = "VsOut".into();
        base.entry_result_ty = "vec4f".into();
    }
}

/// Групповое удаление из «Деталей» использует тот же инвариант Repeat-пары,
/// что Delete на холсте и контекстное меню ноды.
fn delete_selected_details(panel: &mut PanelState, selected: &[egui_snarl::NodeId]) {
    let ids: Vec<u64> = selected
        .iter()
        .filter_map(|id| panel.snarl.get_node(*id).map(|node| node.id))
        .collect();
    crate::shader_graph_panel::remove_sg_nodes(&mut panel.snarl, &ids);
    panel.selected.clear();
}

/// Несколько выделенных: сводка + групповые операции.
fn details_multi_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    selected: &[egui_snarl::NodeId],
    changed: &mut bool,
) {
    ui.label(format!("Выбрано нод: {}", selected.len()));
    let kinds: Vec<String> = selected
        .iter()
        .filter_map(|id| panel.snarl.get_node(*id))
        .map(|n| n.kind.title().to_string())
        .collect();
    ui.weak(kinds.join(", "));
    ui.add_space(6.0);
    if ui.button("Удалить выбранные").clicked() {
        delete_selected_details(panel, selected);
        *changed = true;
    }
}

/// Заголовок ноды как во вьюере snarl: параметры и переключатели — с именем.
fn node_title(kind: &SgNodeKind) -> String {
    match kind {
        SgNodeKind::ParamScalar { name }
        | SgNodeKind::ParamColor { name }
        | SgNodeKind::ParamTexture { name, .. } => format!("№ {name}"),
        SgNodeKind::StaticSwitch { name } => format!("? {name}"),
        _ => kind.title().to_string(),
    }
}

/// Подпись типа для сведений (короче, чем в палитре).
fn type_label(t: SgType) -> &'static str {
    match t {
        SgType::Scalar => "f32",
        SgType::Vec2 => "vec2",
        SgType::Vec3 => "vec3",
        SgType::Vec4 => "vec4",
        SgType::Bool => "bool",
        SgType::BoolVec2 => "bvec2",
        SgType::BoolVec3 => "bvec3",
        SgType::BoolVec4 => "bvec4",
        SgType::SamplerState => "sampler",
        SgType::Matrix4 => "mat4",
        SgType::Image(image) => image.wgsl_name(),
        SgType::Texture2DArray => "tex2darr",
        SgType::TextureAsset2D => "Texture 2D",
        SgType::TextureArrayRef => "Texture 2D Array",
    }
}

/// Строка «метка + редактор» — возвращает changed.
fn details_row(
    ui: &mut egui::Ui,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        add(ui).changed()
    })
    .inner
}

/// Тип выборки текстурной ноды (SG46e, аналог Type у Sample Texture 2D
/// Unity): Default — цвет, Normal — карта нормалей (data-массив + *2−1).
/// Смена структурна: переключает массив/распаковку в WGSL.
fn tex_type_row(ui: &mut egui::Ui, node_id: u64, ty: &mut SgTexType) -> bool {
    let current = *ty;
    details_row(ui, "Тип", |ui| {
        egui::ComboBox::from_id_salt(("sg_details_ty", node_id))
            .selected_text(current.label())
            .show_ui(ui, |ui| {
                for t in SgTexType::ALL {
                    ui.selectable_value(ty, *t, t.label());
                }
            })
            .response
    });
    *ty != current
}

/// Пространство выходной нормали (SG46e, аналог Space; влияет только при
/// Тип=Normal): Tangent — как есть, World — TBN вершинных тангентов,
/// View — мировая, повёрнутая frame.view.
fn normal_space_row(ui: &mut egui::Ui, node_id: u64, space: &mut SgNormalSpace) -> bool {
    let current = *space;
    details_row(ui, "Пространство", |ui| {
        egui::ComboBox::from_id_salt(("sg_details_space", node_id))
            .selected_text(current.label())
            .show_ui(ui, |ui| {
                for s in SgNormalSpace::ALL {
                    ui.selectable_value(space, *s, s.label());
                }
            })
            .response
    });
    *space != current
}

/// Repeat имеет компактные порты: у Input стабилен index=0, у Output —
/// result_k=k; Continue сохраняется только при неизменной форме.
fn prune_repeat_wires(
    snarl: &mut egui_snarl::Snarl<SgNode>,
    idx: egui_snarl::NodeId,
    input: bool,
    n_old: u32,
    n_new: u32,
    b_old: bool,
    b_new: bool,
) {
    let n_keep = n_old.min(n_new) as usize;
    let n_same = n_old == n_new;
    let stale: Vec<(egui_snarl::OutPinId, egui_snarl::InPinId)> = snarl
        .wires()
        .filter(|(from, to)| {
            if input {
                if to.node == idx {
                    to.input > n_keep
                } else if from.node == idx {
                    from.output > n_keep
                } else {
                    false
                }
            } else if to.node == idx {
                to.input >= n_keep && !(n_same && b_old && b_new && to.input == n_old as usize)
            } else if from.node == idx {
                from.output >= n_keep
            } else {
                false
            }
        })
        .collect();
    for (from, to) in stale {
        snarl.disconnect(from, to);
    }
}

/// Применить форму ко всей Repeat-паре и только затем снять мёртвые рёбра.
fn apply_repeat_shape(
    snarl: &mut egui_snarl::Snarl<SgNode>,
    zone: u64,
    n_old: u32,
    n_new: u32,
    b_old: bool,
    b_new: bool,
) {
    let halves: Vec<(egui_snarl::NodeId, bool)> = snarl
        .nodes_pos_ids()
        .filter(|(_, _, node)| node.kind.repeat_zone() == Some(zone))
        .map(|(id, _, node)| (id, matches!(node.kind, SgNodeKind::RepeatInput { .. })))
        .collect();
    for (half, input) in halves {
        if let Some(node) = snarl.get_node_mut(half) {
            match &mut node.kind {
                SgNodeKind::RepeatInput {
                    accs, breakable, ..
                }
                | SgNodeKind::RepeatOutput {
                    accs, breakable, ..
                } => {
                    *accs = n_new;
                    *breakable = b_new;
                }
                _ => {}
            }
        }
        prune_repeat_wires(snarl, half, input, n_old, n_new, b_old, b_new);
    }
}

/// Одна выделенная нода: «Свойства», «Входы» (дефолты неприсоединённых
/// пинов — SD3), «Сведения».
fn details_node_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    idx: egui_snarl::NodeId,
    changed: &mut bool,
) {
    // Глобальные параметры (42e) — имена для пикера ноды ParamGlobal.
    let global_names: Vec<String> = world
        .custom_params
        .global
        .iter()
        .map(|p| p.name.clone())
        .collect();
    // Массивы-параметры (42f) — имена для пикера ноды ParamArray.
    let array_names: Vec<String> = panel
        .params
        .iter()
        .filter(|p| p.count.is_some())
        .map(|p| p.name.clone())
        .collect();
    let Some(node) = panel.snarl.get_node(idx) else {
        return;
    };
    let title = node_title(&node.kind);
    let plain = node.kind.title();
    let renamed = title != plain;
    let node_id = node.id;
    let output_count = node.kind.output_count();
    let explicit_only = matches!(node.kind, SgNodeKind::SampleImage { .. })
        && FreeMipStages::for_panel(panel).explicit_only(idx);
    // Имена параметров по типам — до мутабельного заимствования snarl
    // (узлы Param*/StaticSwitch ссылаются только на существующие имена).
    let param_names = |f: &dyn Fn(&shader_graph::SgParam) -> bool| -> Vec<String> {
        panel
            .params
            .iter()
            .filter(|p| f(p))
            .map(|p| p.name.clone())
            .collect()
    };
    // SG22a: списки по типам — нода-чтение offered только свои.
    let by_ty =
        |ty: shader_graph::SgParamType| -> Vec<String> { param_names(&|p| p.default.ty() == ty) };
    // Описание параметра (SG28) для подсказки на пикере в «Детали».
    let param_desc = |name: &str| -> Option<&str> {
        panel
            .params
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.desc.as_deref())
    };
    let scalar_params = by_ty(shader_graph::SgParamType::Scalar);
    let int_params = by_ty(shader_graph::SgParamType::Int);
    let bool_params = by_ty(shader_graph::SgParamType::Bool);
    let vec2_params = by_ty(shader_graph::SgParamType::Vec2);
    let vec3_params = by_ty(shader_graph::SgParamType::Vec3);
    let color_params = by_ty(shader_graph::SgParamType::Color);
    let asset_params = param_names(&|p| {
        !p.is_static && p.count.is_none() && p.default.ty() == shader_graph::SgParamType::Texture
    });
    let texture_params = by_ty(shader_graph::SgParamType::Texture);
    let static_params = param_names(&|p| p.is_static);

    ui.strong(title);
    if renamed {
        ui.weak(plain);
    }
    ui.separator();

    // ── Свойства ── (функциональные ноды (SG19b) и свободные (SG24b) —
    // ниже, своими блоками)
    let is_function_node = matches!(
        panel.snarl.get_node(idx).map(|n| &n.kind),
        Some(
            SgNodeKind::FunctionCall { .. }
                | SgNodeKind::FunctionInput { .. }
                | SgNodeKind::FunctionOutput { .. }
        )
    );
    let is_free_node = panel
        .snarl
        .get_node(idx)
        .is_some_and(|n| n.kind.free_only());
    // SG25: структурная правка цикла (каналы/cont) из «Свойств» —
    // применяется после закрытия заёма snarl снятием мёртвых рёбер.
    let mut repeat_shape: Option<(u64, u32, u32, bool, bool)> = None;
    let mut sample_mip_before = None;
    egui::CollapsingHeader::new("Свойства")
        .id_salt(("sg_details_props", node_id))
        .default_open(true)
        .show(ui, |ui| {
            let Some(node) = panel.snarl.get_node_mut(idx) else {
                return;
            };
            if let Some(mip) = node.kind.mip_mode_mut() {
                let previous = *mip;
                if mip_mode_row(ui, node_id, mip, explicit_only) {
                    sample_mip_before = Some(previous);
                    *changed = true;
                }
            }
            if is_function_node || is_free_node {
                return;
            }
            let has_mip = node.kind.mip_mode_mut().is_some();
            match &mut node.kind {
                SgNodeKind::ConstantScalar { value } => {
                    if details_row(ui, "Значение", |ui| {
                        ui.add(egui::DragValue::new(value).speed(0.05))
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::LiteralConstant { value } => {
                    let integers = crate::sg_blackboard::int_like(value.ty());
                    *changed |= crate::sg_blackboard::param_value_ui(
                        ui, egui::Id::new(("sg_node_literal", node_id)), value,
                        None, None, integers, None, false,
                    );
                }
                SgNodeKind::NamedConst { name, ty } => {
                    if let Some(constant) = panel.consts.iter_mut().find(|c| c.name == *name && c.ty == *ty) {
                        ui.weak("Общее значение для всех нод с этим именем");
                        *changed |= crate::sg_blackboard::param_value_ui(
                            ui, egui::Id::new(("sg_legacy_literal", node_id)), &mut constant.value,
                            None, None, crate::sg_blackboard::int_like(*ty), None, false,
                        );
                    } else {
                        ui.colored_label(crate::sg_blackboard::WARN_AMBER, "Константа не объявлена в этом графе");
                    }
                }
                SgNodeKind::MaterialPassOutput { outputs, depth } => {
                    if ui.checkbox(depth, "frag depth").changed() {
                        *changed = true;
                    }
                    ui.horizontal(|ui| {
                        if ui.button("＋ color-пин").clicked() {
                            outputs.push(graphon_render::shader_graph::SgFnPin {
                                name: format!("color{}", outputs.len()),
                                ty: "vec4f".into(),
                                default: String::new(),
                            });
                            *changed = true;
                        }
                        if outputs.len() > 1 && ui.button("− color-пин").clicked() {
                            outputs.pop();
                            *changed = true;
                        }
                    });
                    ui.weak(format!(
                        "{} color-пинов; targets pass-list задаёт .gmat",
                        outputs.len()
                    ));
                }
                SgNodeKind::PassTargetRead { name, access } => {
                    if details_row(ui, "Цель", |ui| ui.text_edit_singleline(name)) {
                        *changed = true;
                    }
                    if details_row(ui, "Чтение", |ui| {
                        egui::ComboBox::from_id_salt("pass_read_access")
                            .selected_text(match access {
                                graphon_render::shader_graph::SgPassReadAccess::Sample => "sample",
                                graphon_render::shader_graph::SgPassReadAccess::Load => "load",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    access,
                                    graphon_render::shader_graph::SgPassReadAccess::Sample,
                                    "sample",
                                );
                                ui.selectable_value(
                                    access,
                                    graphon_render::shader_graph::SgPassReadAccess::Load,
                                    "load",
                                );
                            })
                            .response
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::ConstantColor { value } => {
                    // egui-пикер в u8; храним линейный f32 (как в теле ноды).
                    let mut srgb = [
                        (value[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                        (value[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                        (value[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                    ];
                    if details_row(ui, "Цвет", |ui| ui.color_edit_button_srgb(&mut srgb)) {
                        let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                        *value = [lin(srgb[0]), lin(srgb[1]), lin(srgb[2])];
                        *changed = true;
                    }
                }
                // Градиент (SG26d): ключи [r,g,b,a,t] в «Деталях» — цвет как
                // у ConstantColor (линейное хранение), α/t — DragValue;
                // список сортируется по t, минимум 2 ключа.
                SgNodeKind::Gradient { keys } => {
                    let mut sort = false;
                    let mut remove = None;
                    for i in 0..keys.len() {
                        ui.horizontal(|ui| {
                            ui.weak(format!("Ключ {}", i + 1));
                            let mut srgb = [
                                (keys[i][0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (keys[i][1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (keys[i][2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                            ];
                            if ui.color_edit_button_srgb(&mut srgb).changed() {
                                let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                                keys[i][0] = lin(srgb[0]);
                                keys[i][1] = lin(srgb[1]);
                                keys[i][2] = lin(srgb[2]);
                                *changed = true;
                            }
                            if details_row(ui, "α", |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut keys[i][3])
                                        .speed(0.02)
                                        .range(0.0..=1.0),
                                )
                            }) {
                                *changed = true;
                            }
                            if details_row(ui, "t", |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut keys[i][4])
                                        .speed(0.01)
                                        .range(0.0..=1.0),
                                )
                            }) {
                                *changed = true;
                                sort = true;
                            }
                            if keys.len() > 2 && ui.small_button("✖").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        keys.remove(i);
                        *changed = true;
                    }
                    if keys.len() < shader_graph::MAX_GRADIENT_KEYS
                        && ui.button("Добавить ключ").clicked()
                    {
                        let t = keys.last().map(|k| (k[4] + 0.25).min(1.0)).unwrap_or(1.0);
                        keys.push([1.0, 1.0, 1.0, 1.0, t]);
                        *changed = true;
                        sort = true;
                    }
                    if sort {
                        keys.sort_by(|a, b| a[4].total_cmp(&b[4]));
                    }
                }
                SgNodeKind::ConstantVec2 { value } => {
                    if details_row(ui, "X", |ui| {
                        ui.add(egui::DragValue::new(&mut value[0]).speed(0.05))
                    }) {
                        *changed = true;
                    }
                    if details_row(ui, "Y", |ui| {
                        ui.add(egui::DragValue::new(&mut value[1]).speed(0.05))
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::ConstantTexture {
                    path,
                    clamp,
                    sampler,
                    ty,
                    space,
                    ..
                } => {
                    let picked = ui.horizontal(|ui| {
                        ui.label("Текстура");
                        pick_path(
                            ui,
                            egui::Id::new(("sg_details_tex", node_id)),
                            world,
                            path,
                            if *ty == SgTexType::Normal { TextureTarget::Normal } else { TextureTarget::Color },
                            TextureOptions::optional("—", "Снять назначение"),
                        )
                    }).inner;
                    *changed |= picked;
                    // SG26e: ClampToEdge вместо Repeat — выбор сэмплера
                    // статический (пересборка варианта при смене).
                    if details_row(ui, "Кламп UV", |ui| ui.checkbox(clamp, "ClampToEdge")) {
                        *changed = true;
                    }
                    // Хинт сэмплинга ноды (SG28b): пресет без ноды SamplerState.
                    if sampler_hint_rows_ui(ui, node_id, sampler) {
                        *changed = true;
                    }
                    // Тип/пространство (SG46e): Normal — запекание в
                    // DATA-библиотеку + распаковка; space — только при Normal.
                    if tex_type_row(ui, node_id, ty) {
                        crate::sg_texture_picker::request_literal_texture(ui.ctx(), world, path, *ty == SgTexType::Normal);
                        *changed = true;
                    }
                    if normal_space_row(ui, node_id, space) {
                        *changed = true;
                    }
                    let key = path.trim();
                    if !picked && !key.is_empty() && !world.texture_registered(key) {
                        ui.colored_label(
                            crate::sg_blackboard::WARN_AMBER,
                            "не удалось загрузить текстуру — белый слой",
                        );
                    }
                }
                SgNodeKind::BakedTexture { layer, .. } => {
                    // Запечённый слой: назначается запеканием (SG7a).
                    ui.horizontal(|ui| {
                        ui.label("Слой");
                        ui.weak(format!("{layer} (запечён)"));
                    });
                }
                // New material Triplanar nodes use the common Texture2D
                // resource port. Existing literals stay editable for fallback
                // compatibility when migration cannot establish equivalence.
                SgNodeKind::TriplanarTexture { path, clamp, sampler, .. } => {
                    let typed = matches!(panel.kind, SgKind::Surface | SgKind::MaterialPass) && path.is_empty();
                    let picked = if typed {
                        ui.weak("Подключите Texture 2D")
                            .on_hover_text("Вход texture. Без провода используется альбедо материала.");
                        false
                    } else {
                        let picked = ui.horizontal(|ui| {
                            ui.label("Текстура");
                            pick_path(
                                ui,
                                egui::Id::new(("sg_details_tex", node_id)),
                                world,
                                path,
                                TextureTarget::Color,
                                TextureOptions::optional("альбедо материала", "Альбедо материала"),
                            )
                        }).inner;
                        *changed |= picked;
                        picked
                    };
                    // Пустой путь = альбедо-слой материала, как у SampleTexture.
                    if details_row(ui, "Кламп UV", |ui| ui.checkbox(clamp, "ClampToEdge")) {
                        *changed = true;
                    }
                    if sampler_hint_rows_ui(ui, node_id, sampler) {
                        *changed = true;
                    }
                    let key = path.trim();
                    if !picked && !key.is_empty() && !world.texture_registered(key) {
                        ui.colored_label(
                            crate::sg_blackboard::WARN_AMBER,
                            "не удалось загрузить текстуру — маджента-слой",
                        );
                    }
                }
                SgNodeKind::TriplanarBaked { layer, .. } => {
                    ui.horizontal(|ui| {
                        ui.label("Слой");
                        ui.weak(format!("{layer} (запечён)"));
                    });
                }
                // Файловое окружение — .exr/.hdr equirect из проекта.
                SgNodeKind::SampleCubemap { path } => {
                    let picked = ui.horizontal(|ui| {
                        ui.label("Окружение");
                        pick_path(
                            ui,
                            egui::Id::new(("sg_details_env", node_id)),
                            world,
                            path,
                            TextureTarget::Environment,
                            TextureOptions::optional("—", "Снять назначение"),
                        )
                    }).inner;
                    *changed |= picked;
                    let key = path.trim();
                    if !key.is_empty() && !crate::sg_texture_picker::is_environment_asset(key) {
                        ui.colored_label(crate::sg_blackboard::WARN_AMBER, "Окружение должно быть .exr или .hdr");
                    } else if !picked && !key.is_empty() && world.sg_envs.borrow().id_of(key).is_none() {
                        ui.weak("загрузится при первом кадре (.exr/.hdr)");
                    }
                }
                SgNodeKind::BakedCubemap { layer } => {
                    ui.horizontal(|ui| {
                        ui.label("Слой");
                        ui.weak(format!("{layer} (запечён)"));
                    });
                }
                SgNodeKind::RepeatInput {
                    zone,
                    accs,
                    breakable,
                }
                | SgNodeKind::RepeatOutput {
                    zone,
                    accs,
                    breakable,
                } => {
                    let n_old = (*accs).clamp(1, shader_graph::MAX_LOOP_ACCS);
                    let b_old = *breakable;
                    let mut n_new = n_old;
                    let mut b_new = b_old;
                    let mut shape_changed = false;
                    if details_row(ui, "Состояния", |ui| {
                        ui.add(
                            egui::DragValue::new(&mut n_new).range(1..=shader_graph::MAX_LOOP_ACCS),
                        )
                    }) {
                        shape_changed = true;
                    }
                    if details_row(ui, "Continue", |ui| {
                        ui.add(egui::Checkbox::without_text(&mut b_new))
                    }) {
                        shape_changed = true;
                    }
                    if shape_changed {
                        repeat_shape = Some((*zone, n_old, n_new, b_old, b_new));
                        *accs = n_new;
                        *breakable = b_new;
                        *changed = true;
                    }
                }
                SgNodeKind::Compare { op } => {
                    if details_row(ui, "Операция", |ui| {
                        egui::ComboBox::from_id_salt(("sg_details_cmp", node_id))
                            .selected_text(op.op_label())
                            .show_ui(ui, |ui| {
                                for (o, label) in [
                                    (SgCmp::Less, "<"),
                                    (SgCmp::LessEqual, "<="),
                                    (SgCmp::Greater, ">"),
                                    (SgCmp::GreaterEqual, ">="),
                                    (SgCmp::Equal, "="),
                                    (SgCmp::NotEqual, "≠"),
                                ] {
                                    ui.selectable_value(op, o, label);
                                }
                            })
                            .response
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::Swizzle { mask } => {
                    if details_row(ui, "Маска", |ui| {
                        ui.add_sized(
                            [72.0, 18.0],
                            egui::TextEdit::singleline(mask).hint_text("xyz"),
                        )
                    }) {
                        *changed = true;
                    }
                    let ok = !mask.is_empty()
                        && mask.chars().count() <= 4
                        && mask.chars().all(|c| matches!(c, 'x' | 'y' | 'z' | 'w'));
                    if !ok {
                        ui.colored_label(
                            crate::sg_blackboard::WARN_AMBER,
                            "маска: 1–4 символа xyzw",
                        );
                    }
                }
                SgNodeKind::ParamScalar { name } => {
                    if param_combo(ui, node_id, name, &scalar_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamInt { name } => {
                    if param_combo(ui, node_id, name, &int_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamBool { name } => {
                    if param_combo(ui, node_id, name, &bool_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamVec2 { name } => {
                    if param_combo(ui, node_id, name, &vec2_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamVec3 { name } => {
                    if param_combo(ui, node_id, name, &vec3_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamColor { name } => {
                    if param_combo(ui, node_id, name, &color_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamArray { name } => {
                    // Имя массива-параметра (42f): параметр с count.
                    if param_combo(ui, node_id, name, &array_names, None) {
                        *changed = true;
                    }
                    if name.is_empty() {
                        ui.colored_label(
                            crate::sg_blackboard::WARN_AMBER,
                            "выбери параметр с массивом (Blackboard → массив)",
                        );
                    }
                }
                SgNodeKind::ParamGlobal { name } => {
                    // Имя из глобального набора «Мир → Кастомные параметры»
                    // (42e): пустое — ошибка варианта (слово не резолвится).
                    if param_combo(ui, node_id, name, &global_names, None) {
                        *changed = true;
                    }
                    if name.is_empty() {
                        ui.colored_label(
                            crate::sg_blackboard::WARN_AMBER,
                            "выбери параметр глобального набора",
                        );
                    }
                }
                SgNodeKind::ParamTexture { name, clamp, .. } => {
                    if param_combo(ui, node_id, name, &texture_params, param_desc(name)) {
                        *changed = true;
                    }
                    // Хинт декларации параметра (SG28): виден, правится в
                    // Blackboard; приоритет — ребро SamplerState, затем хинт.
                    if let Some(h) = panel
                        .params
                        .iter()
                        .find(|p| p.name == *name)
                        .and_then(|p| p.sampler)
                    {
                        let preset = match h.preset_name() {
                            Some(n) => n.to_string(),
                            None => format!(
                                "{}/{}/{} — вне таблицы пресетов",
                                h.filter.label(),
                                h.wrap.label(),
                                h.aniso.label()
                            ),
                        };
                        ui.weak(format!("сэмплер параметра: {preset}"))
                            .on_hover_text(
                                "задан в декларации параметра (Blackboard); действует, \
                                 пока к порту «sampler» не подключён SamplerState",
                            );
                    }
                    // SG26e: ClampToEdge вместо Repeat — см. ConstantTexture.
                    if details_row(ui, "Кламп UV", |ui| ui.checkbox(clamp, "ClampToEdge")) {
                        *changed = true;
                    }
                }
                SgNodeKind::TextureAsset2D { path, role } => {
                    *changed |= material_texture_asset_ui(ui, node_id, world, path, role, false);
                }
                SgNodeKind::TextureArrayAsset { path, role } => {
                    *changed |= material_texture_asset_ui(ui, node_id, world, path, role, true);
                }
                SgNodeKind::TextureAssetParameter { name, .. }
                | SgNodeKind::TextureArrayParameter { name } => {
                    if param_combo(ui,node_id,name,&asset_params,param_desc(name)) { *changed = true; }
                    ui.weak("Использует тот же параметр Blackboard и оверрайды материала.");
                }
                SgNodeKind::SampleTexture { ty, space, .. } => {
                    // Тип/пространство (SG46e): Normal — слот нормал-карты
                    // материала (params3.x) + распаковка.
                    if tex_type_row(ui, node_id, ty) {
                        *changed = true;
                    }
                    if normal_space_row(ui, node_id, space) {
                        *changed = true;
                    }
                }
                SgNodeKind::SamplerState {
                    filter,
                    wrap,
                    aniso,
                } => {
                    *changed |= sampler_rows_ui(ui, egui::Id::new(("sg_details_smp", node_id)),
                        filter, wrap, aniso, false);
                    ui.weak("Статический пресет — как у Unity Sampler State.");
                }
                SgNodeKind::BlendColor { mode } => {
                    // Режим наложения (SG44): структурное поле — смена
                    // пересобирает вариант (нода целиком в structure_key).
                    if details_row(ui, "Режим", |ui| {
                        egui::ComboBox::from_id_salt(("sg_details_blend_mode", node_id))
                            .selected_text(mode.label())
                            .show_ui(ui, |ui| {
                                for m in SgColorBlendMode::ALL {
                                    ui.selectable_value(mode, *m, m.label());
                                }
                            })
                            .response
                    }) {
                        *changed = true;
                    }
                    ui.weak("Формула на RGB; альфа выхода — от base.");
                }
                SgNodeKind::StaticSwitch { name } => {
                    if param_combo(ui, node_id, name, &static_params, param_desc(name)) {
                        *changed = true;
                    }
                }
                SgNodeKind::Branch => {
                    ui.weak(
                        "Ленивое if/else: then при истинном cond, иначе else. Общие предки и условие вычисляются до ветвления; V1 — без discard/сайд-эффектов и матриц.",
                    );
                }
                _ if has_mip => {}
                _ => {
                    ui.weak("нет свойств");
                }
            }
        });

    if let Some(previous) = sample_mip_before {
        preserve_sample_mip_wires(&mut panel.snarl, idx, previous);
    }

    // ── Функции (SG19b): вызов/вход/выход ──
    match panel.snarl.get_node(idx).map(|n| n.kind.clone()) {
        Some(SgNodeKind::FunctionCall { .. }) => {
            egui::CollapsingHeader::new("Свойства функции")
                .id_salt(("sg_details_fn", node_id))
                .default_open(true)
                .show(ui, |ui| {
                    function_call_ui(ui, world, panel, idx, node_id, changed);
                });
        }
        Some(SgNodeKind::FunctionInput { .. }) => {
            egui::CollapsingHeader::new("Аргумент функции")
                .id_salt(("sg_details_fnin", node_id))
                .default_open(true)
                .show(ui, |ui| {
                    let Some(node) = panel.snarl.get_node_mut(idx) else {
                        return;
                    };
                    let SgNodeKind::FunctionInput { name, ty, default } = &mut node.kind else {
                        return;
                    };
                    if function_input_ui(ui, node_id, name, ty, default) {
                        *changed = true;
                    }
                });
        }
        Some(SgNodeKind::FunctionOutput { .. }) => {
            egui::CollapsingHeader::new("Выходные пины")
                .id_salt(("sg_details_fnout", node_id))
                .default_open(true)
                .show(ui, |ui| {
                    let Some(node) = panel.snarl.get_node_mut(idx) else {
                        return;
                    };
                    let SgNodeKind::FunctionOutput { outputs } = &mut node.kind else {
                        return;
                    };
                    if function_output_ui(ui, node_id, outputs) {
                        *changed = true;
                    }
                });
        }
        // Custom WGSL (волна 5.2): код, входы, тип выхода — как у свободных
        // нод, правка в «Детали».
        Some(SgNodeKind::CustomExpr { .. }) => {
            egui::CollapsingHeader::new("Custom WGSL")
                .id_salt(("sg_details_custom", node_id))
                .default_open(true)
                .show(ui, |ui| {
                    custom_expr_ui(ui, panel, idx, node_id, changed);
                });
        }
        // Свободные ноды (SG24b): выходные пины и тела — правятся здесь
        // (имена/типы/пути/аргументы), на холсте — только чтение.
        Some(SgNodeKind::FreeOutput { .. }) => {
            egui::CollapsingHeader::new("Выходные пины")
                .id_salt(("sg_details_freeout", node_id))
                .default_open(true)
                .show(ui, |ui| {
                    let Some(node) = panel.snarl.get_node_mut(idx) else {
                        return;
                    };
                    let SgNodeKind::FreeOutput { outputs } = &mut node.kind else {
                        return;
                    };
                    if function_output_ui(ui, node_id, outputs) {
                        *changed = true;
                    }
                });
        }
        // Подграф (SG10c): имя ноды (и записи) правится здесь; пины
        // зафиксированы сворачиванием.
        Some(SgNodeKind::Subgraph { .. }) => {
            egui::CollapsingHeader::new("Подграф")
                .id_salt(("sg_details_subgraph", node_id))
                .default_open(true)
                .show(ui, |ui| {
                    let Some(node) = panel.snarl.get_node_mut(idx) else {
                        return;
                    };
                    let SgNodeKind::Subgraph { name, .. } = &mut node.kind else {
                        return;
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(name)
                                .hint_text("имя подграфа")
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        *changed = true;
                    }
                    ui.weak("пины зафиксированы сворачиванием; новые границы — расформировать и свернуть заново");
                });
        }
        Some(k) if k.free_only() => {
            free_node_ui(ui, panel, idx, node_id, changed);
        }
        _ => {}
    }

    if let Some((zone, n_old, n_new, b_old, b_new)) = repeat_shape {
        apply_repeat_shape(&mut panel.snarl, zone, n_old, n_new, b_old, b_new);
    }

    // ── Входы: подключение или редактируемый дефолт (аналог Default
    // Value в UE) ──
    let inputs = panel.snarl[idx].kind.inputs();
    if !inputs.is_empty() {
        egui::CollapsingHeader::new(format!("Входы ({})", inputs.len()))
            .id_salt(("sg_details_inputs", node_id))
            .default_open(true)
            .show(ui, |ui| {
                // Черновик правки чужой ноды больше не нужен.
                if matches!(&panel.defaults_edit, Some((n, _, _)) if *n != node_id) {
                    panel.defaults_edit = None;
                }
                let connected: std::collections::HashSet<usize> = panel
                    .snarl
                    .wires()
                    .filter(|(_, to)| to.node == idx)
                    .map(|(_, to)| to.input)
                    .collect();
                let repeat_kind = panel.snarl.get_node(idx).map(|node| node.kind.clone());
                let mut node = panel.snarl.get_node_mut(idx);
                for (i, port) in inputs.iter().enumerate() {
                    let label = match &repeat_kind {
                        Some(SgNodeKind::RepeatInput { .. }) if i == 0 => "Iterations".into(),
                        Some(SgNodeKind::RepeatInput { .. }) => {
                            let k = i - 1;
                            if k == 0 {
                                "Initial".into()
                            } else {
                                format!("Initial_{k}")
                            }
                        }
                        Some(SgNodeKind::RepeatOutput {
                            accs, breakable, ..
                        }) if *breakable && i == *accs as usize => "Continue".into(),
                        Some(SgNodeKind::RepeatOutput { .. }) => {
                            if i == 0 {
                                "Next".into()
                            } else {
                                format!("Next_{i}")
                            }
                        }
                        Some(
                            SgNodeKind::SampleTextureArray { .. } | SgNodeKind::SampleImage { .. },
                        ) if port.name == "index" || port.name == "array_index" => {
                            "Array Index".into()
                        }
                        _ => port.name.clone(),
                    };
                    ui.horizontal(|ui| {
                        if connected.contains(&i) {
                            ui.label(label);
                            ui.weak(type_label(port.ty));
                            ui.weak("подключено");
                        } else if let Some(n) = node.as_deref_mut() {
                            let enum_choices = if matches!(n.kind, SgNodeKind::SurfaceOutput)
                                && port.name == "custom_lighting"
                            {
                                Some(SHADING_MODEL_CHOICES)
                            } else {
                                None
                            };
                            pin_default_ui(
                                ui,
                                &mut n.defaults,
                                &mut panel.defaults_edit,
                                port,
                                &label,
                                node_id,
                                changed,
                                enum_choices,
                            );
                        }
                    });
                }
            });
    }

    // ── Сведения ──
    egui::CollapsingHeader::new("Сведения")
        .id_salt(("sg_details_info", node_id))
        .default_open(false)
        .show(ui, |ui| {
            egui::Grid::new(("sg_details_info_grid", node_id))
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("ID");
                    ui.label(node_id.to_string());
                    ui.end_row();
                    ui.label("Выходов");
                    ui.label(output_count.to_string());
                    ui.end_row();
                });
        });
}

/// Выбор имени параметра для узлов-параметров и переключателей: только
/// существующие имена (чужое — «не объявлен» в кодогене). Возвращает changed.
/// Хинт сэмплинга ноды ConstantTexture (SG28b): чекбокс включения + ряды
/// «Фильтр»/«Адрес UV»/«Анизотропия» (как у ноды SamplerState) + имя
/// пресета/предупреждение о невалидной комбинации. true — изменено.
fn sampler_hint_rows_ui(ui: &mut egui::Ui, node_id: u64, hint: &mut Option<SgSamplerHint>) -> bool {
    let mut changed = false;
    if details_row(ui, "Сэмплер", |ui| {
        let mut on = hint.is_some();
        let r = ui.checkbox(&mut on, "пресет").on_hover_text(
            "пресет сэмплинга на ноде — без ноды SamplerState; подключённое \
                 к порту «sampler» ребро сильнее хинта",
        );
        if on != hint.is_some() {
            *hint = on.then(SgSamplerHint::default);
            changed = true;
        }
        r
    }) {
        changed = true;
    }
    if let Some(h) = hint {
        changed |= sampler_rows_ui(
            ui,
            egui::Id::new(("sg_details_hint", node_id)),
            &mut h.filter,
            &mut h.wrap,
            &mut h.aniso,
            false,
        );
        match h.preset_name() {
            Some(name) => ui
                .weak(name)
                .on_hover_text("невалидная комбинация даст ошибку компиляции графа"),
            None => ui.colored_label(crate::sg_blackboard::ERROR_RED, "⚠ вне таблицы пресетов"),
        };
    }
    changed
}

fn param_combo(
    ui: &mut egui::Ui,
    node_id: u64,
    name: &mut String,
    options: &[String],
    desc: Option<&str>,
) -> bool {
    let mut changed = false;
    let resp = egui::ComboBox::from_id_salt(("sg_details_param", node_id))
        .selected_text(name.clone())
        .show_ui(ui, |ui| {
            for candidate in options {
                if ui
                    .selectable_value(name, candidate.clone(), candidate)
                    .changed()
                {
                    changed = true;
                }
            }
        });
    // Описание параметра (SG28) — подсказкой на пикере, как в инспекторе.
    if let Some(d) = desc {
        resp.response.on_hover_text(d);
    }
    changed
}

/// WGSL-литерал дефолта: скаляр или vecNf(...) — то, что можно отдать
/// типизированному редактору. Остальное («in.uv», «object.params.x») —
/// семантическое выражение, правится текстом.
#[derive(Debug, PartialEq)]
enum Lit {
    Scalar(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
}

fn parse_literal(expr: &str) -> Option<Lit> {
    let t = expr.trim();
    if let Ok(v) = t.parse::<f32>() {
        return Some(Lit::Scalar(v));
    }
    let (head, rest) = t.split_once('(')?;
    let width = match head.trim() {
        "vec2f" | "vec2<f32>" => 2,
        "vec3f" | "vec3<f32>" => 3,
        "vec4f" | "vec4<f32>" => 4,
        _ => return None,
    };
    let inner = rest.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != width {
        return None;
    }
    let vals: Vec<f32> = parts
        .iter()
        .map(|p| p.parse::<f32>().ok())
        .collect::<Option<_>>()?;
    Some(match width {
        2 => Lit::Vec2([vals[0], vals[1]]),
        3 => Lit::Vec3([vals[0], vals[1], vals[2]]),
        _ => Lit::Vec4([vals[0], vals[1], vals[2], vals[3]]),
    })
}

/// f32 → WGSL-литерал с точкой (требование float-литерала WGSL).
fn fmt_f32_edit(v: f32) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    let mut s = format!("{v:.4}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.push('0');
        }
    }
    if s == "-0.0" {
        s = "0.0".into();
    }
    s
}

impl Lit {
    fn to_wgsl(&self) -> String {
        match self {
            Lit::Scalar(v) => fmt_f32_edit(*v),
            Lit::Vec2(v) => format!("vec2f({}, {})", fmt_f32_edit(v[0]), fmt_f32_edit(v[1])),
            Lit::Vec3(v) => format!(
                "vec3f({}, {}, {})",
                fmt_f32_edit(v[0]),
                fmt_f32_edit(v[1]),
                fmt_f32_edit(v[2])
            ),
            Lit::Vec4(v) => format!(
                "vec4f({}, {}, {}, {})",
                fmt_f32_edit(v[0]),
                fmt_f32_edit(v[1]),
                fmt_f32_edit(v[2]),
                fmt_f32_edit(v[3])
            ),
        }
    }
}

/// Редактор дефолта неприсоединённого пина (SD3): литералы — типизированные
/// поля, семантика («in.uv») — «✎» и текстовый буфер; «•» — переопределён,
/// «⟳» возвращает статический дефолт портовой таблицы. `defaults` и `edit`
/// — раздельные поля панели/ноды: вызов идёт под живым заимствованием ноды.
/// `enum_choices` — перечислимый скаляр (shading model): дропдаун вместо
/// числа — коды 0/1/2 суть контракт light-пасса (SG12), не величины.
fn pin_default_ui(
    ui: &mut egui::Ui,
    defaults: &mut std::collections::BTreeMap<String, String>,
    edit: &mut Option<(u64, String, String)>,
    port: &SgPortVal,
    label: &str,
    node_id: u64,
    changed: &mut bool,
    enum_choices: Option<&'static [(&'static str, f32)]>,
) {
    ui.label(label);
    ui.weak(type_label(port.ty));
    let overridden = defaults.contains_key(port.name.as_str());
    if overridden {
        ui.colored_label(crate::sg_blackboard::WARN_AMBER, "•")
            .on_hover_text("переопределён — «⟳» вернёт статический дефолт");
    }
    let effective = defaults
        .get(port.name.as_str())
        .cloned()
        .unwrap_or_else(|| port.default.to_string());
    let editing = matches!(
        edit,
        Some((n, p, _)) if *n == node_id && *p == port.name
    );

    if editing {
        if let Some((_, _, buf)) = edit {
            let resp = ui.add_sized([140.0, 18.0], egui::TextEdit::singleline(buf));
            if resp.changed() {
                defaults.insert(port.name.to_string(), buf.clone());
                *changed = true;
            }
        }
    } else {
        match (port.ty, parse_literal(&effective)) {
            (SgType::Scalar, Some(Lit::Scalar(v))) => {
                if let Some(choices) = enum_choices {
                    let selected = choices
                        .iter()
                        .position(|(_, code)| (*code - v).abs() < 0.25);
                    egui::ComboBox::from_id_salt(("sg_details_enum", node_id, port.name.as_str()))
                        .selected_text(selected.map(|i| choices[i].0).unwrap_or("выражение"))
                        .show_ui(ui, |ui| {
                            for (i, (label, code)) in choices.iter().enumerate() {
                                if ui.selectable_label(selected == Some(i), *label).clicked() {
                                    defaults.insert(
                                        port.name.to_string(),
                                        Lit::Scalar(*code).to_wgsl(),
                                    );
                                    *changed = true;
                                }
                            }
                        });
                } else {
                    let mut v = v;
                    if ui.add(egui::DragValue::new(&mut v).speed(0.05)).changed() {
                        defaults.insert(port.name.to_string(), Lit::Scalar(v).to_wgsl());
                        *changed = true;
                    }
                }
            }
            (SgType::Vec2, Some(Lit::Vec2(mut v))) => {
                let a = ui.add_sized([44.0, 18.0], egui::DragValue::new(&mut v[0]).speed(0.05));
                let b = ui.add_sized([44.0, 18.0], egui::DragValue::new(&mut v[1]).speed(0.05));
                if a.changed() || b.changed() {
                    defaults.insert(port.name.to_string(), Lit::Vec2(v).to_wgsl());
                    *changed = true;
                }
            }
            (SgType::Vec3, Some(Lit::Vec3(mut v))) => {
                let changed3 = [
                    ui.add_sized([40.0, 18.0], egui::DragValue::new(&mut v[0]).speed(0.05)),
                    ui.add_sized([40.0, 18.0], egui::DragValue::new(&mut v[1]).speed(0.05)),
                    ui.add_sized([40.0, 18.0], egui::DragValue::new(&mut v[2]).speed(0.05)),
                ]
                .iter()
                .any(|r| r.changed());
                if changed3 {
                    defaults.insert(port.name.to_string(), Lit::Vec3(v).to_wgsl());
                    *changed = true;
                }
            }
            (SgType::Vec4, Some(Lit::Vec4(mut v))) => {
                let changed4 = [
                    ui.add_sized([36.0, 18.0], egui::DragValue::new(&mut v[0]).speed(0.05)),
                    ui.add_sized([36.0, 18.0], egui::DragValue::new(&mut v[1]).speed(0.05)),
                    ui.add_sized([36.0, 18.0], egui::DragValue::new(&mut v[2]).speed(0.05)),
                    ui.add_sized([36.0, 18.0], egui::DragValue::new(&mut v[3]).speed(0.05)),
                ]
                .iter()
                .any(|r| r.changed());
                if changed4 {
                    defaults.insert(port.name.to_string(), Lit::Vec4(v).to_wgsl());
                    *changed = true;
                }
            }
            (SgType::Bool, _) if effective == "true" || effective == "false" => {
                let mut b = effective == "true";
                if ui.checkbox(&mut b, "").changed() {
                    defaults.insert(port.name.to_string(), b.to_string());
                    *changed = true;
                }
            }
            _ => {
                // Семантическое выражение: показать и дать переопределить.
                ui.weak(&effective);
                if ui
                    .small_button("✎")
                    .on_hover_text("переопределить выражение на этой ноде")
                    .clicked()
                {
                    *edit = Some((node_id, port.name.to_string(), effective.clone()));
                }
            }
        }
    }
    if overridden
        && ui
            .small_button("⟳")
            .on_hover_text("вернуть статический дефолт")
            .clicked()
    {
        defaults.remove(port.name.as_str());
        if editing {
            *edit = None;
        }
        *changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::shader_graph::ShaderGraph;

    #[test]
    fn sample_texture_asset_pin_survives_mip_changes_undo_and_redo() {
        let scratch =
            std::env::temp_dir().join(format!("ge_sample_texture_mip_{}.gsg", std::process::id()));
        let rel = scratch.to_str().unwrap().replace('\\', "/");
        let mut world = crate::world::World::new();
        let mut session = crate::editor::test_session();
        let panel = &mut session.shader_panel;
        panel.ensure_blank();
        panel.loaded = Some(rel.clone());
        session.shader_editing = Some(rel.clone());
        let src = panel.snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(
                72,
                [0.; 2],
                SgNodeKind::TextureAsset2D {
                    path: "textures/map.ktx2".into(),
                    role: graphon_render::shader_graph::SgTextureObj::MaterialData,
                },
            ),
        );
        let dst = panel.snarl.insert_node(
            egui::pos2(150., 0.),
            SgNode::new(
                73,
                [150., 0.],
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Standard,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ),
        );
        panel.snarl.connect(
            egui_snarl::OutPinId {
                node: src,
                output: 0,
            },
            egui_snarl::InPinId {
                node: dst,
                input: 2,
            },
        );
        let port = |p: &PanelState| {
            let g = p.model();
            let found: Vec<_> = g
                .edges
                .iter()
                .filter(|x| x.from_node == 72 && x.to_node == 73)
                .collect();
            assert_eq!(found.len(), 1);
            found[0].to_port
        };
        let initial = panel.model().to_gsg_string().unwrap();
        std::fs::write(&scratch, &initial).unwrap();
        let change = |panel: &mut PanelState, mip| {
            let before = panel.model().to_gsg_string().unwrap();
            let previous = panel.snarl[dst].kind.mip_mode();
            let SgNodeKind::SampleTexture { mip: value, .. } = &mut panel.snarl[dst].kind else {
                unreachable!()
            };
            *value = mip;
            preserve_sample_mip_wires(&mut panel.snarl, dst, previous);
            (before, panel.model().to_gsg_string().unwrap())
        };
        let (before, after) = change(&mut session.shader_panel, SgMipMode::Gradient);
        assert_eq!(port(&session.shader_panel), 4);
        session.push_shader_graph_step(rel.clone(), before, after);
        let (before, after) = change(&mut session.shader_panel, SgMipMode::Standard);
        assert_eq!(port(&session.shader_panel), 2);
        session.push_shader_graph_step(rel, before, after);
        session.undo(&mut world);
        assert_eq!(port(&session.shader_panel), 4);
        session.undo(&mut world);
        assert_eq!(port(&session.shader_panel), 2);
        session.redo(&mut world);
        assert_eq!(port(&session.shader_panel), 4);
        session.redo(&mut world);
        assert_eq!(port(&session.shader_panel), 2);
        let _ = std::fs::remove_file(scratch.with_extension("gsg.meta"));
        std::fs::remove_file(scratch).unwrap();
    }
    #[test]
    fn parse_literals() {
        assert_eq!(parse_literal("0.5"), Some(Lit::Scalar(0.5)));
        assert_eq!(parse_literal(" -1.25 "), Some(Lit::Scalar(-1.25)));
        assert_eq!(parse_literal("2"), Some(Lit::Scalar(2.0)));
        assert_eq!(
            parse_literal("vec2f(1.0, 0.0)"),
            Some(Lit::Vec2([1.0, 0.0]))
        );
        assert_eq!(
            parse_literal("vec3<f32>(0.0, 0.0, 1.0)"),
            Some(Lit::Vec3([0.0, 0.0, 1.0]))
        );
        // Семантика — не литерал.
        assert_eq!(parse_literal("in.uv"), None);
        assert_eq!(parse_literal("object.params.x"), None);
        assert_eq!(parse_literal("sg_albedo * object.params.z"), None);
        // Чужая арность/тип — не литерал.
        assert_eq!(parse_literal("vec2f(1.0, 2.0, 3.0)"), None);
        assert_eq!(parse_literal("vec9f(1.0)"), None);
    }

    #[test]
    fn format_has_wgsl_decimal_point() {
        assert_eq!(fmt_f32_edit(0.5), "0.5");
        assert_eq!(fmt_f32_edit(1.0), "1.0");
        assert_eq!(fmt_f32_edit(2.0), "2.0");
        assert_eq!(fmt_f32_edit(-0.0), "0.0");
        assert_eq!(fmt_f32_edit(f32::NAN), "0.0");
        // Round-trip литерала.
        for v in [0.5, 1.0, -2.25, 3.125] {
            assert_eq!(parse_literal(&fmt_f32_edit(v)), Some(Lit::Scalar(v)));
        }
        assert_eq!(
            parse_literal(&Lit::Vec3([0.0, 1.0, 0.25]).to_wgsl()),
            Some(Lit::Vec3([0.0, 1.0, 0.25]))
        );
    }

    #[test]
    fn repeat_shape_updates_both_halves_and_prunes_shifted_wires() {
        let mut snarl = egui_snarl::Snarl::new();
        let pair = crate::shader_graph_panel::insert_node_kind(
            &mut snarl,
            10,
            egui::Pos2::ZERO,
            SgNodeKind::RepeatInput {
                zone: 0,
                accs: 2,
                breakable: true,
            },
        );
        let source = snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(20, [0.0; 2], SgNodeKind::ConstantScalar { value: 1.0 }),
        );
        let consumer =
            snarl.insert_node(egui::Pos2::ZERO, SgNode::new(21, [0.0; 2], SgNodeKind::Add));
        let connect = |snarl: &mut egui_snarl::Snarl<SgNode>,
                       from: egui_snarl::NodeId,
                       from_port: usize,
                       to: egui_snarl::NodeId,
                       to_port: usize| {
            assert!(snarl.connect(
                egui_snarl::OutPinId {
                    node: from,
                    output: from_port,
                },
                egui_snarl::InPinId {
                    node: to,
                    input: to_port,
                },
            ));
        };
        // Стабильный Index → Next 0 должен пережить сужение.
        connect(&mut snarl, pair[0], 0, pair[1], 0);
        connect(&mut snarl, source, 0, pair[0], 2); // Initial 1
        connect(&mut snarl, pair[0], 2, pair[1], 1); // State 1 → Next 1
        connect(&mut snarl, source, 0, pair[1], 2); // Continue
        connect(&mut snarl, pair[1], 1, consumer, 0); // Result 1
        apply_repeat_shape(&mut snarl, 10, 2, 1, true, false);
        assert!(snarl
            .nodes()
            .filter(|node| node.kind.repeat_zone().is_some())
            .all(|node| node.kind.repeat_shape() == Some((10, 1, false))));
        assert_eq!(snarl.wires().count(), 1, "остался только Index → Next 0");
    }

    #[test]
    fn repeat_multi_details_delete_removes_whole_zone() {
        let mut panel = PanelState::default();
        let pair = crate::shader_graph_panel::insert_node_kind(
            &mut panel.snarl,
            10,
            egui::Pos2::ZERO,
            SgNodeKind::RepeatInput {
                zone: 0,
                accs: 1,
                breakable: false,
            },
        );
        let other = panel
            .snarl
            .insert_node(egui::Pos2::ZERO, SgNode::new(20, [0.0; 2], SgNodeKind::Add));
        delete_selected_details(&mut panel, &[pair[0], other]);
        assert_eq!(panel.snarl.nodes().count(), 0);
        assert!(panel.selected.is_empty());
    }

    #[test]
    fn repeat_details_use_canvas_port_labels() {
        let mut panel = PanelState::default();
        let pair = crate::shader_graph_panel::insert_node_kind(
            &mut panel.snarl,
            10,
            egui::Pos2::ZERO,
            SgNodeKind::RepeatInput {
                zone: 0,
                accs: 2,
                breakable: true,
            },
        );
        panel.selected = vec![pair[1].0];
        let text = frame_texts(&details_frame(&mut panel));
        for label in ["Next", "Next_1", "Continue"] {
            assert!(text.contains(label), "нет «{label}»: {text}");
        }
        assert!(!text.contains("body"), "сырое имя порта видно: {text}");
    }

    #[test]
    fn environment_asset_filter_accepts_only_hdr_sources() {
        assert!(crate::sg_texture_picker::is_environment_asset(
            "textures/HDRI/studio.exr"
        ));
        assert!(crate::sg_texture_picker::is_environment_asset(
            "assets/textures/HDRI/STUDIO.HDR"
        ));
        assert!(!crate::sg_texture_picker::is_environment_asset(
            "textures/HDRI/studio.png"
        ));
        assert!(!crate::sg_texture_picker::is_environment_asset(
            "textures/HDRI/studio.ktx2"
        ));
        assert!(!crate::sg_texture_picker::is_environment_asset(
            "procedural:sky"
        ));
    }

    /// Весь текст кадра (галлеи) — для ассертов на видимые надписи.
    fn frame_texts(full: &egui::FullOutput) -> String {
        let mut s = String::new();
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                s.push_str(&t.galley.job.text);
                s.push('\n');
            }
        }
        s
    }

    /// Headless-кадр «Детали» (паттерн icons.rs: чистый Context, ppp=1).
    fn details_frame(panel: &mut PanelState) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        let mut world = World::new();
        let mut changed = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                details_ui(ui, &mut world, panel, &mut changed);
            });
        });
        // Контракт egui 0.36: TexturesDelta с неприменёнными изменениями
        // паникует в Drop — рендерера в тесте нет.
        full.textures_delta.clear();
        assert!(!changed, "рендер не должен мутировать состояние");
        full
    }

    /// Два состояния колонки: без выделения — свойства графа; выделен
    /// выход пустого графа — свойства, входы с дефолтами (семантика и
    /// литералы) и сведения.
    #[test]
    fn details_ui_renders_graph_and_selected_node() {
        let mut panel = PanelState::default();
        panel.ensure_blank();

        let t = frame_texts(&details_frame(&mut panel));
        assert!(t.contains("Выделите ноду"), "подсказка графа: {t}");
        assert!(t.contains("Класс"), "сетка свойств графа: {t}");

        assert!(t.contains("Экранные отражения (SSR)"), "SSR control not visible: {t}");

        panel.selected = vec![0];
        let t = frame_texts(&details_frame(&mut panel));
        assert!(t.contains("Поверхность (выход)"), "заголовок ноды: {t}");
        let inputs = graphon_render::shader_graph::SgNodeKind::SurfaceOutput.inputs();
        assert!(
            t.contains(&format!("Входы ({})", inputs.len())),
            "секция входов: {t}"
        );
        for input in inputs {
            assert!(t.contains(&input.name), "missing input {}: {t}", input.name);
        }
        assert!(
            t.contains("✎"),
            "семантические дефолты — правка по «✎»: {t}"
        );
        assert!(t.contains("Сведения"), "сведения: {t}");
        // normal = "vec3f(0.0, 0.0, 1.0)" — литерал: типизированные поля.
        assert!(t.contains("vec3"), "подпись типа входа: {t}");
    }

    /// SG24b: «Детали» свободного графа — секция пинов FreeOutput (та же
    /// правка имени/типа, что у FunctionOutput), тела свободных нод и
    /// подсказка о блоке смены класса в свойствах графа.
    #[test]
    fn sg24b_free_details_sections() {
        let mut panel = PanelState::default();
        let mut g = ShaderGraph::code_shell(SgKind::Free);
        g.name = "свободный".into();
        g.entry = "fs_free".into();
        g.nodes.push(SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FreeIn {
                name: "uv".into(),
                ty: "vec2f".into(),
            },
        ));
        g.nodes.push(SgNode::new(
            2,
            [80.0, 40.0],
            SgNodeKind::FreeCall {
                name: "textureSampleLevel".into(),
                args: 2,
            },
        ));
        g.nodes.push(SgNode::new(
            3,
            [120.0, 40.0],
            SgNodeKind::FreeOutput {
                outputs: vec![SgFnPin {
                    name: "color".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ));
        panel.load_from(g, "");

        // Без выделения — свойства графа с подсказкой блока смены класса.
        let t = frame_texts(&details_frame(&mut panel));
        assert!(
            t.contains("смена класса заблокирована"),
            "нет подсказки Free-класса: {t}"
        );

        // FreeOutput — секция «Выходные пины» с пином color.
        panel.selected = vec![2];
        let t = frame_texts(&details_frame(&mut panel));
        assert!(t.contains("Выходные пины"), "секция пинов: {t}");
        assert!(t.contains("color"), "имя пина: {t}");
        assert!(t.contains("+ пин"), "добавление пина: {t}");

        // FreeIn — тело с полем входа.
        panel.selected = vec![0];
        let t = frame_texts(&details_frame(&mut panel));
        assert!(t.contains("Свободная нода"), "секция тела: {t}");
        assert!(t.contains("Поле входа"), "поле входа: {t}");
        assert!(t.contains("эмиссия: in.uv"), "эмиссия: {t}");

        // FreeCall — имя функции и число аргументов.
        panel.selected = vec![1];
        let t = frame_texts(&details_frame(&mut panel));
        assert!(t.contains("Аргументов"), "аргументы вызова: {t}");
        assert!(t.contains("textureSampleLevel"), "имя функции: {t}");
    }

    /// SG24e-фикс: конвертация шаблонного графа в свободный — посев entry
    /// в base делает граф генерируемым (иначе «Сохранить» отказал бы).
    #[test]
    fn sg24e_convert_to_free_seeds_entry() {
        let mut panel = PanelState::default();
        panel.ensure_blank(); // surface с SurfaceOutput
        assert_eq!(panel.kind, SgKind::Surface);
        // Как клик по «свободный (рукописный)» в «Детали».
        panel.kind = SgKind::Free;
        seed_free_base(&mut panel);
        let m = panel.model();
        assert_eq!(m.kind, SgKind::Free);
        assert_eq!(m.entry, "fs_free");
        assert_eq!(m.entry_param_ty, "VsOut");
        assert_eq!(m.entry_result_ty, "vec4f");
        // Повторная конвертация (или Free→шаблон→Free) не затирает поля.
        seed_free_base(&mut panel);
        assert_eq!(panel.base.as_ref().unwrap().entry, "fs_free");
    }

    /// SG24e: секция «Ресурсы» в свойствах свободного графа — таблица
    /// с классом и заглушкой у неназначенной пользовательской текстуры.
    #[test]
    fn sg24e_resources_section_renders() {
        let mut panel = PanelState::default();
        let mut g = ShaderGraph::code_shell(SgKind::Free);
        g.name = "свободный".into();
        g.entry = "fs_free".into();
        g.resources.push(shader_graph::SgResource {
            name: "my_tex".into(),
            class: shader_graph::SgResourceClass::SampledTexture,
            ty: "texture_2d<f32>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        });
        panel.load_from(g, "");
        let t = frame_texts(&details_frame(&mut panel));
        assert!(t.contains("Ресурсы"), "секция ресурсов: {t}");
        assert!(t.contains("my_tex"), "имя ресурса: {t}");
        assert!(t.contains("заглушка"), "признак заглушки: {t}");
        assert!(
            t.contains("→ граф"),
            "resource must be spawnable in the real inspector: {t}"
        );
    }

    #[test]
    fn p0_sample_image_resource_inspector_declares_views_and_reuses_gpu_presets() {
        use shader_graph::SgSampleView as V;
        let mut resources = Vec::new();
        for (binding, v) in V::ALL.into_iter().enumerate() {
            let k = declare_free_resource(&mut resources, FreeSlot::Image(v));
            assert_eq!(k.outputs(), [v.resource_type()]);
            assert_eq!(resources[binding].binding, binding as u32);
            assert_eq!(resources[binding].group, 1);
        }
        let p = &shader_graph::SG_PRESETS[0];
        for _ in 0..2 {
            let k = declare_free_resource(&mut resources, FreeSlot::Sampler(p));
            assert_eq!(k.outputs(), [SgType::SamplerState]);
        }
        assert_eq!(
            resources.len(),
            6,
            "repeated sampler preset shares one binding"
        );
        assert!(graphon_render::sg_runtime::resolve_resources(&resources).is_ok());
    }

    /// SG24b: сжатие тела свободной ноды (аргументы вызова) отрезает
    /// рёбра в исчезнувшие порты — иначе модель получила бы битое ребро.
    #[test]
    fn sg24b_shrink_ports_drops_stale_wires() {
        let mut panel = PanelState::default();
        let mut g = ShaderGraph::code_shell(SgKind::Free);
        g.entry = "fs".into();
        g.nodes.push(SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ));
        g.nodes.push(SgNode::new(
            3,
            [80.0, 0.0],
            SgNodeKind::FreeCall {
                name: "min".into(),
                args: 2,
            },
        ));
        panel.load_from(g, "");
        let call = egui_snarl::NodeId(1);
        for port in [0usize, 1] {
            panel.snarl.connect(
                egui_snarl::OutPinId {
                    node: egui_snarl::NodeId(0),
                    output: 0,
                },
                egui_snarl::InPinId {
                    node: call,
                    input: port,
                },
            );
        }
        assert_eq!(panel.snarl.wires().count(), 2);
        // Правка args 2→1 (как в free_node_ui) + отрезание устаревших.
        if let Some(node) = panel.snarl.get_node_mut(call) {
            if let SgNodeKind::FreeCall { args, .. } = &mut node.kind {
                *args = 1;
            }
        }
        let inputs = panel.snarl.get_node(call).unwrap().kind.inputs().len();
        drop_stale_input_wires(&mut panel, call, inputs);
        assert_eq!(panel.snarl.wires().count(), 1, "ребро в a1 обязано уйти");
    }

    /// Мульти-выход Custom WGSL: удаление выхода перецепляет провода —
    /// рёбра хвоста съезжают за пином на -1, удалённый порт отвязан
    /// (механика remove_output_pin, канон-ассерты fn_output_pin_swap…).
    #[test]
    fn custom_remove_output_rewires_tail() {
        use graphon_render::shader_graph::SgFnPin;
        let mut panel = PanelState::default();
        let mut g = ShaderGraph::new_function("outs");
        g.nodes.push(SgNode::new(
            2,
            [20.0, 40.0],
            SgNodeKind::CustomExpr {
                code: "let {a} = 1.0; let {b} = 2.0;".into(),
                inputs: vec![],
                outputs: vec![
                    SgFnPin {
                        name: "a".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "b".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
                out_ty: String::new(),
            },
        ));
        panel.load_from(g, "shader_graphs/functions/outs.gsf");
        let custom = panel
            .snarl
            .nodes_pos_ids()
            .find(|(_, _, n)| matches!(n.kind, SgNodeKind::CustomExpr { .. }))
            .map(|(idx, _, _)| idx)
            .unwrap();
        let out_node = panel
            .snarl
            .nodes_pos_ids()
            .find(|(_, _, n)| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
            .map(|(idx, _, _)| idx)
            .unwrap();
        // a (порт 0) → FunctionOutput порт 0; b (порт 1) → порт 1.
        for port in [0usize, 1] {
            panel.snarl.connect(
                egui_snarl::OutPinId {
                    node: custom,
                    output: port,
                },
                egui_snarl::InPinId {
                    node: out_node,
                    input: port,
                },
            );
        }
        assert_eq!(panel.snarl.wires().count(), 2);
        custom_remove_output(&mut panel, custom, 0);
        assert_eq!(
            panel.snarl.wires().count(),
            1,
            "провод удалённого порта отвязан"
        );
        let (o, i) = panel.snarl.wires().next().unwrap();
        assert_eq!(o.node, custom);
        assert_eq!(o.output, 0, "хвост «b» съехал с порта 1 на 0");
        assert_eq!(i.input, 1, "потребительский порт не трогается");
        let m = panel.model();
        let outs = m
            .nodes
            .iter()
            .find_map(|n| match &n.kind {
                SgNodeKind::CustomExpr { outputs, .. } => Some(outputs),
                _ => None,
            })
            .unwrap();
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].name, "b", "оставшийся пин — «b»");
    }

    /// Смена класса: удаление старого выхода по СЛОТУ снarla, не по node.id.
    /// Регрессия «invalid key» — краш живого редактора (11-21: «Новый граф»
    /// → класс «функция»): у свежего шелла единственная нода id=1 живёт в
    /// слоте 0, ключ по id бил в пустой слот. На загруженном графе ключ по
    /// id удалял ЧУЖУЮ ноду (сдвиг на 1 между ids и слотами).
    #[test]
    fn class_change_output_removal_uses_snarl_slots() {
        // 1) Новый граф: смена Surface → Function не паникует.
        let mut panel = PanelState::default();
        panel.load_from(ShaderGraph::new_surface("новый"), "");
        panel.kind = SgKind::Function;
        replace_class_output(&mut panel);
        assert!(
            panel
                .snarl
                .nodes()
                .any(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. })),
            "выход функции заспавнен"
        );
        assert!(
            !panel
                .snarl
                .nodes()
                .any(|n| matches!(n.kind, SgNodeKind::SurfaceOutput)),
            "старый выход ушёл"
        );
        // 2) Загруженный граф из 3 нод (ids 1..3, слоты 0..2): посторонние
        // ноды целы, новый выход — id max+1.
        let mut g = ShaderGraph::new_surface("загруженный");
        g.nodes.push(SgNode::new(
            2,
            [40.0, 40.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ));
        g.nodes.push(SgNode::new(
            3,
            [80.0, 40.0],
            SgNodeKind::ConstantScalar { value: 2.0 },
        ));
        let mut panel2 = PanelState::default();
        panel2.load_from(g, "");
        panel2.kind = SgKind::Function;
        replace_class_output(&mut panel2);
        let mut ids: Vec<u64> = panel2.snarl.nodes().map(|n| n.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![2, 3, 4], "константы целы, выход — id 4");
        assert!(
            panel2
                .snarl
                .nodes()
                .any(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. })),
            "выход функции на месте"
        );

        // Particle доступен при смене класса нового/существующего графа.
        panel2.kind = SgKind::Particle;
        replace_class_output(&mut panel2);
        assert!(panel2
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::ParticleOutput)));
        assert!(!panel2
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. })));
    }
}

// ─── Функции (SG19b): «Детали» вызова/входа/выхода ──────────────────────

use graphon_render::shader_graph::SgFnPin;

/// Выбор функции для вызова + обновление снапшота сигнатуры.
#[allow(clippy::too_many_arguments)]
fn function_call_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    idx: egui_snarl::NodeId,
    node_id: u64,
    changed: &mut bool,
) {
    let Some(node) = panel.snarl.get_node(idx) else {
        return;
    };
    let SgNodeKind::FunctionCall {
        name, uid, path, ..
    } = node.kind.clone()
    else {
        return;
    };
    let (_name, uid, path) = (name.clone(), uid, path.clone());
    let fns = world.shader_function_list();
    if fns.is_empty() {
        ui.weak("библиотека функций пуста (shader_graphs/functions/*.gsf)");
        return;
    }
    let current = fns
        .iter()
        .position(|(_, u, _)| *u == uid && uid != 0)
        .or_else(|| fns.iter().position(|(_, _, p)| p == &path));
    ui.horizontal(|ui| {
        ui.label("Функция");
        if let Some(i) = current {
            crate::content_browser::reveal_button(ui, &fns[i].2);
        }
    });
    let mut selected = current.unwrap_or(usize::MAX);
    egui::ComboBox::from_id_salt(("sg_fn_pick", node_id))
        .selected_text(
            fns.get(selected)
                .map(|(n, _, p)| format!("{n} ({p})"))
                .unwrap_or_else(|| "<не выбрана>".into()),
        )
        .show_ui(ui, |ui| {
            for (i, (n, u, p)) in fns.iter().enumerate() {
                if ui
                    .selectable_label(selected == i, format!("{n} ({p})"))
                    .clicked()
                {
                    selected = i;
                    if let Some(fg) = world.shader_functions.get(u) {
                        let (new_args, new_rets) = fn_signature_of(&fg.graph);
                        apply_signature(panel, idx, n, *u, p, new_args, new_rets);
                        *changed = true;
                    }
                }
            }
        });
    if ui
        .button("Открыть функцию")
        .on_hover_text("тело .gsf в этой панели (даблклик по ноде — то же)")
        .clicked()
    {
        panel.enter_function_from_world(world, uid, &path);
    }
    if ui.button("Обновить сигнатуру").clicked() {
        let rel = if !path.is_empty() {
            path.clone()
        } else {
            String::new()
        };
        let target = fns
            .iter()
            .find(|(_, u, p)| *u == uid || (!rel.is_empty() && p == &rel))
            .map(|(_, u, p)| (*u, p.clone()));
        if let Some((u, p)) = target {
            if world.load_shader_function(&p).is_ok() {
                if let Some(fg) = world.shader_functions.get(&u) {
                    let (new_args, new_rets) = fn_signature_of(&fg.graph);
                    let fname = fg.graph.name.clone();
                    apply_signature(panel, idx, &fname, u, &p, new_args, new_rets);
                    *changed = true;
                }
            }
        }
    }
}

/// Редактор Custom WGSL (волна 5.2): код (многострочно, `let {имя}` —
/// объявление выхода), входы и выходы (имя/тип/✕/＋). Удаление входа
/// перецепляет рёбра съехавших входных портов, удаления выхода — выходных
/// (порты — индексные, имена — ключи подстановки; переордера нет — порты
/// растут порядком добавления).
fn custom_expr_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    idx: egui_snarl::NodeId,
    node_id: u64,
    changed: &mut bool,
) {
    let mut remove_in: Option<usize> = None;
    let mut remove_out: Option<usize> = None;
    let code_edit = {
        let Some(node) = panel.snarl.get_node_mut(idx) else {
            return;
        };
        let SgNodeKind::CustomExpr {
            code,
            inputs,
            outputs,
            ..
        } = &mut node.kind
        else {
            return;
        };
        let mut c = false;
        ui.label("Код (WGSL; let {имя} — выход; {имя} — подстановка входа)");
        c |= ui
            .add(
                egui::TextEdit::multiline(code)
                    .desired_rows(3)
                    .desired_width(260.0)
                    .code_editor(),
            )
            .changed();
        ui.label("Выходы:");
        for (i, p) in outputs.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                c |= ui.text_edit_singleline(&mut p.name).changed();
                c |= type_combo(egui::Id::new(("sg_cust_out_ty", node_id, i)), ui, &mut p.ty);
                if ui.button("✕").on_hover_text("убрать выход").clicked() {
                    remove_out = Some(i);
                }
            });
        }
        ui.label("Входы:");
        for (i, p) in inputs.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                c |= ui.text_edit_singleline(&mut p.name).changed();
                c |= type_combo(egui::Id::new(("sg_cust_in_ty", node_id, i)), ui, &mut p.ty);
                if ui.button("✕").on_hover_text("убрать вход").clicked() {
                    remove_in = Some(i);
                }
            });
        }
        c
    };
    if code_edit {
        *changed = true;
    }
    if let Some(i) = remove_out {
        custom_remove_output(panel, idx, i);
        *changed = true;
    }
    if let Some(i) = remove_in {
        custom_remove_input(panel, idx, i);
        *changed = true;
    }
    if ui.button("+ выход").clicked() {
        if let Some(node) = panel.snarl.get_node_mut(idx) {
            if let SgNodeKind::CustomExpr { outputs, .. } = &mut node.kind {
                outputs.push(SgFnPin {
                    name: format!("out{}", outputs.len() + 1),
                    ty: "vec3f".into(),
                    default: String::new(),
                });
            }
        }
        *changed = true;
    }
    if ui.button("+ вход").clicked() {
        if let Some(node) = panel.snarl.get_node_mut(idx) {
            if let SgNodeKind::CustomExpr { inputs, .. } = &mut node.kind {
                inputs.push(SgFnPin {
                    name: format!("in{}", inputs.len() + 1),
                    ty: "vec3f".into(),
                    default: String::new(),
                });
            }
        }
        *changed = true;
    }
}

/// Удаление выхода Custom WGSL: рёбра после порта съезжают на -1, сам
/// порт отвязывается (механика remove_output_pin; порты — индексные).
fn custom_remove_output(panel: &mut PanelState, idx: egui_snarl::NodeId, port: usize) {
    let wires: Vec<(egui_snarl::OutPinId, egui_snarl::InPinId)> = panel
        .snarl
        .wires()
        .filter(|(o, _)| o.node == idx && o.output >= port)
        .collect();
    for (o, i) in wires {
        panel.snarl.disconnect(o, i);
        if o.output > port {
            panel.snarl.connect(
                egui_snarl::OutPinId {
                    node: idx,
                    output: o.output - 1,
                },
                i,
            );
        }
    }
    if let Some(n) = panel.snarl.get_node_mut(idx) {
        if let SgNodeKind::CustomExpr { outputs, .. } = &mut n.kind {
            if port < outputs.len() {
                outputs.remove(port);
            }
        }
    }
}

/// Удаление входа Custom WGSL: рёбра после порта съезжают на -1, сам
/// порт отвязывается (механика remove_output_pin, но для входов ноды).
fn custom_remove_input(panel: &mut PanelState, idx: egui_snarl::NodeId, port: usize) {
    let wires: Vec<(egui_snarl::OutPinId, egui_snarl::InPinId)> = panel
        .snarl
        .wires()
        .filter(|(_, i)| i.node == idx && i.input >= port)
        .collect();
    for (o, i) in wires {
        panel.snarl.disconnect(o, i);
        if i.input > port {
            panel.snarl.connect(
                o,
                egui_snarl::InPinId {
                    node: idx,
                    input: i.input - 1,
                },
            );
        }
    }
    if let Some(n) = panel.snarl.get_node_mut(idx) {
        if let SgNodeKind::CustomExpr { inputs, .. } = &mut n.kind {
            if port < inputs.len() {
                inputs.remove(port);
            }
        }
    }
}

/// (входы, выходы) функции из её FunctionInput/FunctionOutput нод.
/// pub(crate): палитра/дроп .gsf спавнят FunctionCall сразу со снапшотом
/// сигнатуры (не через «Детали»). Канон порядка аргументов — возрастание
/// id нод, тот же, что у кодогена (fn_def): иначе пины вызова разъезжаются
/// с параметрами fn.
pub(crate) fn fn_signature_of(
    fg: &graphon_render::shader_graph::ShaderGraph,
) -> (Vec<SgFnPin>, Vec<SgFnPin>) {
    let mut args: Vec<(u64, SgFnPin)> = fg
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            graphon_render::shader_graph::SgNodeKind::FunctionInput { name, ty, default } => {
                Some((
                    n.id,
                    SgFnPin {
                        name: name.clone(),
                        ty: ty.clone(),
                        default: default.clone(),
                    },
                ))
            }
            _ => None,
        })
        .collect();
    args.sort_by_key(|(id, _)| *id);
    let args = args.into_iter().map(|(_, p)| p).collect();
    let rets = fg
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            graphon_render::shader_graph::SgNodeKind::FunctionOutput { outputs } => {
                Some(outputs.clone())
            }
            _ => None,
        })
        .next()
        .unwrap_or_default();
    (args, rets)
}

/// Переписать пины вызова; рёбра за пределами новой сигнатуры — отвязать.
#[allow(clippy::too_many_arguments)]
fn apply_signature(
    panel: &mut PanelState,
    idx: egui_snarl::NodeId,
    name: &str,
    uid: u64,
    path: &str,
    args: Vec<SgFnPin>,
    rets: Vec<SgFnPin>,
) {
    let args_n = args.len();
    let rets_n = rets.len();
    let (args_c, rets_c) = (args.clone(), rets.clone());
    if let Some(node) = panel.snarl.get_node_mut(idx) {
        node.kind = graphon_render::shader_graph::SgNodeKind::FunctionCall {
            name: name.to_string(),
            uid,
            path: path.to_string(),
            args: args_c,
            rets: rets_c,
        };
    }
    // Отвязать входы сверх нового числа и выходы сверх нового числа.
    let stale_in: Vec<egui_snarl::InPinId> = panel
        .snarl
        .wires()
        .filter(|(_, to)| to.node == idx && to.input as usize >= args_n)
        .map(|(_, to)| to)
        .collect();
    for to in stale_in {
        let srcs: Vec<egui_snarl::OutPinId> = panel
            .snarl
            .wires()
            .filter(|(_f, t)| t == &to)
            .map(|(f, _)| f)
            .collect::<Vec<_>>();
        for src in srcs {
            panel.snarl.disconnect(src, to);
        }
    }
    let stale_out: Vec<egui_snarl::OutPinId> = panel
        .snarl
        .wires()
        .filter(|(from, _)| from.node == idx && from.output as usize >= rets_n)
        .map(|(from, _)| from)
        .collect();
    for from in stale_out {
        let remotes: Vec<egui_snarl::InPinId> = panel
            .snarl
            .wires()
            .filter(|(f, _)| f == &from)
            .map(|(_, t)| t)
            .collect();
        for t in remotes {
            panel.snarl.disconnect(from, t);
        }
    }
    // Снапшот дефолтов несуществующих портов больше не нужен.
    if let Some(node) = panel.snarl.get_node_mut(idx) {
        node.defaults
            .retain(|k, _| args.iter().any(|a| &a.name == k) || rets.iter().any(|r| &r.name == k));
    }
}

/// Редактор аргумента функции: имя/тип/дефолт.
fn function_input_ui(
    ui: &mut egui::Ui,
    node_id: u64,
    name: &mut String,
    ty: &mut String,
    default: &mut String,
) -> bool {
    let mut changed = false;
    egui::Grid::new(("sg_fnin", node_id)).show(ui, |ui| {
        ui.label("Имя");
        if ui.text_edit_singleline(name).changed() {
            changed = true;
        }
        ui.end_row();
        ui.label("Тип");
        if function_type_combo(egui::Id::new(("sg_fnty", node_id)), ui, ty) {
            changed = true;
        }
        ui.end_row();
        ui.label("Дефолт");
        if fn_default_edit(ui, egui::Id::new(("sg_fndef", node_id)), name, ty, default) {
            changed = true;
        }
        ui.end_row();
    });
    changed
}

/// Правка дефолта fn-пина с типизированной подсказкой (волна 5.1):
/// vec3f/vec4f с именем-цветом (color/tint/цвет) — color-виджет (парс
/// «vec3f(r, g, b[, a])» ↔ запись); нераспознанный текст и прочие типы —
/// текстовое поле как раньше. Слайдеров нет: у fn-пинов нет источника
/// диапазона. Возвращает changed.
pub(crate) fn fn_default_edit(
    ui: &mut egui::Ui,
    salt: egui::Id,
    name: &str,
    ty: &str,
    default: &mut String,
) -> bool {
    let lc = name.to_lowercase();
    let colorish = (ty == "vec3f" || ty == "vec4f")
        && (lc.contains("color") || lc.contains("tint") || lc.contains("цвет"));
    let Some(mut c) = (if colorish {
        parse_wgsl_color(default, ty)
    } else {
        None
    }) else {
        return ui
            .add_sized([140.0, 18.0], egui::TextEdit::singleline(default))
            .changed();
    };
    ui.push_id(salt, |ui| {
        let changed = crate::sg_blackboard::color_edit_linear(ui, &mut c);
        if changed {
            *default = write_wgsl_color(c, ty);
        }
        changed
    })
    .inner
}

/// «vec3f(r, g, b)» / «vec4f(r, g, b, a)» → [f32; 4] (vec3f: альфа 1).
/// Не распознано (произвольное WGSL-выражение) — None.
fn parse_wgsl_color(s: &str, ty: &str) -> Option<[f32; 4]> {
    let prefix = if ty == "vec4f" { "vec4f(" } else { "vec3f(" };
    let inner = s.trim().strip_prefix(prefix)?.strip_suffix(')')?;
    let mut it = inner.split(',').map(|x| x.trim().parse::<f32>().ok());
    let r = it.next()??;
    let g = it.next()??;
    let b = it.next()??;
    let a = if ty == "vec4f" { it.next()?? } else { 1.0 };
    if it.next().is_some() {
        return None;
    }
    Some([r, g, b, a])
}

/// [f32; 4] → канонический литерал цвета (vec3f без альфы).
fn write_wgsl_color(c: [f32; 4], ty: &str) -> String {
    if ty == "vec4f" {
        format!("vec4f({:.4}, {:.4}, {:.4}, {:.4})", c[0], c[1], c[2], c[3])
    } else {
        format!("vec3f({:.4}, {:.4}, {:.4})", c[0], c[1], c[2])
    }
}

/// Редактор пинов выхода функции: список (имя, тип) + добавление/удаление.
fn function_output_ui(ui: &mut egui::Ui, node_id: u64, outputs: &mut Vec<SgFnPin>) -> bool {
    let mut changed = false;
    let mut remove: Option<usize> = None;
    for (i, pin) in outputs.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            if ui.text_edit_singleline(&mut pin.name).changed() {
                changed = true;
            }
            if function_output_type_combo(egui::Id::new(("sg_fnout", node_id, i)), ui, &mut pin.ty)
            {
                changed = true;
            }
            if ui.button("✕").on_hover_text("убрать пин").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        outputs.remove(i);
        changed = true;
    }
    if ui.button("+ пин").clicked() {
        outputs.push(SgFnPin {
            name: format!("out{}", outputs.len()),
            ty: "vec3f".into(),
            default: String::new(),
        });
        changed = true;
    }
    changed
}

/// Opaque WGSL texture/sampler handles are legal arguments but cannot be returned.
/// Material descriptors are ordinary values and may travel in either direction.
const VALUE_PIN_TYPES: &[&str] = &[
    "f32", "vec2f", "vec3f", "vec4f", "bool", "i32", "u32", "mat4x4f",
];
const MATERIAL_PIN_TYPES: &[&str] = &["Texture2D", "Texture2DArray"];
const FILTERING_GPU_PIN_TYPES: &[&str] = &[
    "sampler",
    "texture_2d<f32>",
    "texture_2d_array<f32>",
    "texture_3d<f32>",
    "texture_cube<f32>",
    "texture_cube_array<f32>",
];

pub(crate) fn function_type_combo(id: egui::Id, ui: &mut egui::Ui, ty: &mut String) -> bool {
    pin_type_combo(
        id,
        ui,
        ty,
        VALUE_PIN_TYPES
            .iter()
            .chain(MATERIAL_PIN_TYPES)
            .chain(FILTERING_GPU_PIN_TYPES),
    )
}

pub(crate) fn function_output_type_combo(id: egui::Id, ui: &mut egui::Ui, ty: &mut String) -> bool {
    pin_type_combo(id, ui, ty, VALUE_PIN_TYPES.iter().chain(MATERIAL_PIN_TYPES))
}

fn type_combo(id: egui::Id, ui: &mut egui::Ui, ty: &mut String) -> bool {
    // Preserve the existing generic/custom port options; they don't carry descriptors.
    pin_type_combo(
        id,
        ui,
        ty,
        VALUE_PIN_TYPES
            .iter()
            .chain(&["sampler", "texture_2d_array<f32>"]),
    )
}

fn pin_type_combo<'a>(
    id: egui::Id,
    ui: &mut egui::Ui,
    ty: &mut String,
    types: impl Iterator<Item = &'a &'a str>,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .height(440.0)
        .selected_text(ty.clone())
        .show_ui(ui, |ui| {
            for t in types {
                if ui.selectable_label(ty == t, *t).clicked() {
                    *ty = (*t).to_string();
                    changed = true;
                }
            }
        });
    changed
}

/// Редактор тела свободной ноды (SG24b): поле входа, ресурс, вызов,
/// доступ, запись. Единственное место правки — «Детали»; тела тех нод,
/// где правка меняет число портов (аргументы вызова, дырки пути, тип
/// записи), после себя отрезают рёбра в исчезнувшие порты.
fn free_node_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    idx: egui_snarl::NodeId,
    node_id: u64,
    changed: &mut bool,
) {
    let mut ports_dirty = false;
    egui::CollapsingHeader::new("Свободная нода")
        .id_salt(("sg_details_free", node_id))
        .default_open(true)
        .show(ui, |ui| {
            let Some(node) = panel.snarl.get_node_mut(idx) else {
                return;
            };
            match &mut node.kind {
                SgNodeKind::FreeIn { name, ty } => {
                    egui::Grid::new(("sg_free_in", node_id)).show(ui, |ui| {
                        ui.label("Поле входа");
                        if ui
                            .add_sized(
                                [140.0, 18.0],
                                egui::TextEdit::singleline(name).hint_text("uv (без «in.»)"),
                            )
                            .changed()
                        {
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Тип");
                        if type_combo(egui::Id::new(("sg_free_in_ty", node_id)), ui, ty) {
                            *changed = true;
                        }
                        ui.end_row();
                    });
                    ui.weak(format!("эмиссия: in.{name}"));
                }
                SgNodeKind::FreeGlobal { path, ty } => {
                    egui::Grid::new(("sg_free_global", node_id)).show(ui, |ui| {
                        ui.label("Путь");
                        if ui
                            .add_sized(
                                [140.0, 18.0],
                                egui::TextEdit::singleline(path).hint_text("frame.camera_pos"),
                            )
                            .changed()
                        {
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Тип");
                        if type_combo(egui::Id::new(("sg_free_global_ty", node_id)), ui, ty) {
                            *changed = true;
                        }
                        ui.end_row();
                    });
                }
                SgNodeKind::FreeCall { name, args } => {
                    egui::Grid::new(("sg_free_call", node_id)).show(ui, |ui| {
                        ui.label("Функция");
                        if ui
                            .add_sized(
                                [140.0, 18.0],
                                egui::TextEdit::singleline(name).hint_text("textureSampleLevel"),
                            )
                            .changed()
                        {
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Аргументов");
                        if ui.add(egui::DragValue::new(args).range(0..=8)).changed() {
                            ports_dirty = true;
                            *changed = true;
                        }
                        ui.end_row();
                    });
                    ui.weak("типы аргументов проверяет naga на компиляции");
                }
                SgNodeKind::FreeAccess { path } => {
                    ui.label("Путь (индексы — дырки {0}, {1}…)");
                    if ui
                        .add_sized(
                            [230.0, 18.0],
                            egui::TextEdit::singleline(path)
                                .hint_text("point_lights[{0}].pos_radius"),
                        )
                        .changed()
                    {
                        ports_dirty = true;
                        *changed = true;
                    }
                }
                SgNodeKind::FreeStore { path, texture } => {
                    egui::Grid::new(("sg_free_store", node_id)).show(ui, |ui| {
                        ui.label("Цель");
                        if ui
                            .add_sized(
                                [140.0, 18.0],
                                egui::TextEdit::singleline(path).hint_text("data"),
                            )
                            .changed()
                        {
                            ports_dirty = true;
                            *changed = true;
                        }
                        ui.end_row();
                        ui.label("Форма");
                        if ui.checkbox(texture, "текстура (textureStore)").changed() {
                            ports_dirty = true;
                            *changed = true;
                        }
                        ui.end_row();
                    });
                    ui.weak("последний порт v — записываемое значение");
                }
                _ => {}
            }
        });
    if ports_dirty {
        if let Some(n) = panel.snarl.get_node(idx).map(|nd| nd.kind.inputs().len()) {
            drop_stale_input_wires(panel, idx, n);
        }
    }
}

/// Отрезать рёбра, ведущие в порты за новым числом входов (SG24b):
/// snarl хранит рёбра по индексам портов — после сжатия они дали бы
/// битое ребро в модели (BadEdge на кодогене).
fn drop_stale_input_wires(panel: &mut PanelState, idx: egui_snarl::NodeId, new_count: usize) {
    let stale: Vec<(egui_snarl::OutPinId, egui_snarl::InPinId)> = panel
        .snarl
        .wires()
        .filter(|(_, to)| to.node == idx && to.input >= new_count)
        .collect();
    for (from, to) in stale {
        panel.snarl.disconnect(from, to);
    }
}

/// Волна 5.1: парс/запись дефолта-цвета fn-пина; произвольное
/// WGSL-выражение не распознаётся (возвращается текстовому полю).
#[test]
fn wgsl_color_default_parse_write_roundtrip() {
    let c = parse_wgsl_color("vec3f(0.2, 0.4, 0.8)", "vec3f").expect("vec3f парсится");
    assert!((c[0] - 0.2).abs() < 1e-5 && (c[2] - 0.8).abs() < 1e-5);
    assert!((c[3] - 1.0).abs() < 1e-5, "vec3f: альфа 1");
    let c4 = parse_wgsl_color("vec4f(0.1, 0.2, 0.3, 0.5)", "vec4f").expect("vec4f парсится");
    assert!((c4[3] - 0.5).abs() < 1e-5);
    // Запись → канонический литерал того же типа.
    let s = write_wgsl_color(c4, "vec4f");
    assert_eq!(parse_wgsl_color(&s, "vec4f"), Some(c4), "roundtrip");
    assert!(s.starts_with("vec4f("), "{s}");
    let s3 = write_wgsl_color(c, "vec3f");
    assert!(
        s3.starts_with("vec3f(") && s3.matches(',').count() == 2,
        "vec3f: три канала: {s3}"
    );
    // Произвольное выражение — None (остаётся текстовое поле).
    assert_eq!(parse_wgsl_color("vec3f(tint) ", "vec3f"), None);
    assert_eq!(parse_wgsl_color("0.5", "vec3f"), None);
}
