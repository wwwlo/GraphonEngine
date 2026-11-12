//! Окно «Расселение» (Э1+Э7): настройки кисти расселения и слоёв
//! scatter-хоста. Инструмент-окно: показывается при активном
//! [`Tool::Scatter`], крестик возвращает инструмент выбора.
//!
//! Слои — виртуальный список [«Трава» если есть легаси-поле] ++ слои
//! scatter-хоста выделенного объекта; активный индекс —
//! `session.scatter_layer`. Числа слоя (плотность/шаг/наклон/масштаб)
//! правятся на типе слоя; «Залить объект» — провайдер filled: area-weighted
//! сэмплинг меша хоста ([`fill_layer`], детерминированный сид).

use crate::editor::brush::Tool;
use crate::editor::grass_brush::{fill_layer, BrushTarget, GrassMode};
use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_SCATTER};
use crate::world::World;

const SCATTER_SPEC: DockSpec = DockSpec {
    panel_id: "scatter_window_dock",
    side: DockSide::Right,
    panel_default: 300.0,
    panel_min: 260.0,
    win_width: 320.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_scatter", "Прикрепить «Расселение» (правый док)")),
};

/// Док-часть пары: «Расселение» прикреплено правым доком. pub: смоук-бин
/// рисует пару вне редактора.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    if session.tool != Tool::Scatter {
        return None;
    }
    docked_window_ui(
        &SCATTER_SPEC,
        ui,
        session.scatter_window_open,
        session.scatter_window_docked,
        |ui| panel_body(ui, world, session),
    )
}

/// Плавающая часть пары: окно с крестиком и пином. pub: смоук-бин.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if session.tool != Tool::Scatter {
        return;
    }
    let saved = session.float_rect_of(WIN_SCATTER);
    let out = floating_window_ui(
        &SCATTER_SPEC,
        ui,
        session.scatter_window_open,
        session.scatter_window_docked,
        WIN_SCATTER,
        saved,
        |ui| panel_body(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_SCATTER, rect);
    }
    session.scatter_window_open = out.open;
    if out.pin_dock_clicked {
        session.scatter_window_docked = true;
    }
    if !out.open {
        // Крестик — выход из инструмента (как у окна «Кисть»).
        session.tool = Tool::Select;
    }
}

/// Подпись типа в списке слоёв: «Трава» для встроенного (BLADE), иначе
/// короткое имя меша (после последнего '/'; ловушка широких ComboBox в
/// узком окне — полный ключ не нужен).
fn type_label(world: &World, mesh: graphon_render::mesh::MeshId) -> String {
    if mesh == graphon_render::mesh::MeshId::BLADE {
        return "Трава".to_string();
    }
    let key = world.meshes.name_of(mesh);
    let body = key.strip_prefix("file:").unwrap_or(key);
    body.rsplit('/').next().unwrap_or(body).to_string()
}

/// Материал сажаемого меша типа: снимок + uid общего extract-.gmat из
/// источника (паритет спавна, см. [`crate::editor::spawn::scatter_material_of_info`]).
/// glTF/blend — материал источника; .gem — sibling-.gmat по имени
/// поверхности (speedtree, см. [`crate::editor::spawn::gem_scatter_material_of_ref`]).
/// None — материала нет ни там ни там: слой фолбэкается на материал
/// хоста (в extract), трава (BLADE) материала источника не имеет.
fn source_material_of_mesh(
    world: &mut World,
    mesh: graphon_render::mesh::MeshId,
) -> Option<(
    graphon_render::snapshot::MaterialSnapshot,
    u64,
)> {
    let key = world.meshes.name_of(mesh).to_string();
    if let Some(mi) = crate::editor::spawn::source_material_of_ref(&key) {
        return Some(crate::editor::spawn::scatter_material_of_info(world, &key, &mi));
    }
    crate::editor::spawn::gem_scatter_material_of_ref(world, &key)
}

/// Тело окна — общее для дока и плавающего окна. pub: смоук-бин
/// рисует тело вне редактора.
pub fn panel_body(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // ── Кисть ──
    egui::CollapsingHeader::new("Кисть")
        .id_salt("scatter_brush")
        .default_open(true)
        .show(ui, |ui| {
            let grass = &mut session.grass;
            ui.horizontal(|ui| {
                ui.label("Режим");
                ui.radio_value(&mut grass.mode, GrassMode::Paint, "Сажать");
                ui.radio_value(&mut grass.mode, GrassMode::Erase, "Вырывать");
            });
            ui.horizontal(|ui| {
                ui.label("");
                ui.radio_value(&mut grass.mode, GrassMode::Scale, "Масштаб");
                ui.radio_value(&mut grass.mode, GrassMode::Attract, "Притяжение");
            });
            if grass.mode == GrassMode::Scale {
                // Слайдер на своей строке (ловушка узкого дока).
                ui.add(
                    egui::Slider::new(&mut grass.scale_mul, 0.5..=2.0)
                        .text("Множитель масштаба"),
                );
            }
            if grass.mode == GrassMode::Attract {
                ui.label(
                    egui::RichText::new("Прилипает инстансы к поверхности хоста под ними")
                        .weak()
                        .small(),
                );
            }
            ui.add(
                egui::Slider::new(&mut grass.radius_px, 8.0..=512.0)
                    .text("Радиус, px")
                    .integer(),
            );
            ui.add(egui::Slider::new(&mut grass.paint, 0.0..=1.0).text("Плотность кисти"));
            ui.add(egui::Slider::new(&mut grass.erase, 0.0..=1.0).text("Сила стирания"));
            ui.label(
                egui::RichText::new("Ctrl+колесо над вьюпортом — радиус кисти")
                    .weak()
                    .small(),
            );
        });
    ui.add_space(2.0);

    // Нет выделения — дальше идти нечего (цель мазка — выделенный объект).
    let Some(sel) = session.selected else {
        ui.label(
            egui::RichText::new("Выделите объект-поле, ЛКМ — сажать/вырывать")
                .weak()
                .small(),
        );
        return;
    };
    if !world.instances.get(sel).map(|o| o.enabled).unwrap_or(false) {
        ui.label(egui::RichText::new("Объект выключен — расселение недоступно").weak().small());
        return;
    }
    let target = crate::editor::grass_brush::brush_target(world, session, sel);
    if matches!(session.grass.mode, GrassMode::Scale | GrassMode::Attract)
        && matches!(target, BrushTarget::Grass)
    {
        ui.label(
            egui::RichText::new("Масштаб/Притяжение работают со слоями хоста — добавьте слой")
                .weak()
                .small(),
        );
        return;
    }

    // ── Слои: виртуальный список [grass?] ++ слои scatter-хоста ──
    let grass_present = world.instances[sel].grass.is_some();
    let mut labels: Vec<String> = Vec::new();
    if grass_present {
        labels.push("Трава (поле)".to_string());
    }
    for (i, layer) in world.instances[sel]
        .scatter
        .as_ref()
        .map(|h| h.layers.iter().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .enumerate()
    {
        // Мультимеш: имя первого варианта + счётчик остальных.
        let name = world.instances[sel]
            .scatter
            .as_ref()
            .and_then(|h| h.types.get(layer.type_index))
            .map(|t| {
                let first = t
                    .variants
                    .first()
                    .map(|v| type_label(world, v.mesh))
                    .unwrap_or_else(|| "?".to_string());
                if t.variants.len() > 1 {
                    format!("{first} +{}", t.variants.len() - 1)
                } else {
                    first
                }
            })
            .unwrap_or_else(|| "?".to_string());
        labels.push(format!("Слой {i}: {name}"));
    }
    let total = labels.len();

    egui::CollapsingHeader::new("Слои")
        .id_salt("scatter_layers")
        .default_open(true)
        .show(ui, |ui| {
            if total == 0 {
                ui.label(egui::RichText::new("Слоёв нет — добавьте первый").weak().small());
            } else {
                session.scatter_layer = session.scatter_layer.min(total - 1);
                let current = labels[session.scatter_layer].clone();
                egui::ComboBox::from_id_salt("scatter_layer_pick")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for (i, l) in labels.iter().enumerate() {
                            ui.selectable_value(&mut session.scatter_layer, i, l);
                        }
                    });
            }
            ui.horizontal(|ui| {
                let can_delete = matches!(target, BrushTarget::Layer(_));
                if ui
                    .add_enabled(can_delete, egui::Button::new("－ Удалить слой"))
                    .on_hover_text("Удалить активный слой хоста")
                    .clicked()
                {
                    if let BrushTarget::Layer(k) = target {
                        if let Some(host) = world.instances[sel].scatter.as_mut() {
                            // Слои 1:1 с типами (инвариант окна): снять оба.
                            let type_index = host.layers.get(k).map(|l| l.type_index);
                            if let Some(ti) = type_index {
                                if ti < host.types.len() {
                                    host.types.remove(ti);
                                }
                            }
                            if k < host.layers.len() {
                                host.layers.remove(k);
                            }
                            if host.layers.is_empty() {
                                world.instances[sel].scatter = None;
                            }
                        }
                        world.touch();
                    }
                }
            });
            // Пикер меша нового слоя: выбор добавляет слой с типом.
            let pick = crate::editor::inspector::asset_pick_ui_labeled(
                ui,
                egui::Id::new("scatter_new_mesh"),
                &[crate::content_browser::AssetKind::Mesh],
                None,
                Some("＋ Слой: выбрать меш…"),
            );
            if let crate::editor::inspector::PickChange::Assign(rel) = pick {
                let key = format!("file:assets/{rel}");
                // Меш может ещё не быть в библиотеке (в сцене его нет) —
                // долив, как у спавна (иначе resolve_mesh даст заглушку).
                crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), &key);
                let mesh_id = crate::scene::resolve_mesh(&world.meshes, &key);
                // Материал — из источника меша (снимок + общий .gmat):
                // инстансы рисуются сажаемым мешем, материал хоста им
                // не подходит (None — материала нет ни в источнике, ни
                // sibling-.gmat рядом с мешем).
                let (material, material_asset) = source_material_of_mesh(world, mesh_id)
                    .map(|(s, uid)| (Some(s), uid))
                    .unwrap_or((None, 0));
                let host = world.instances[sel].scatter.get_or_insert_with(Default::default);
                let idx = host.types.len();
                host.types.push(crate::world::ScatterType {
                    variants: vec![crate::world::ScatterVariant {
                        mesh: mesh_id,
                        material,
                        material_asset,
                    }],
                    // Мешам — реже дефолта травы: штуки крупнее.
                    density: 10.0,
                    spacing: 0.5,
                    slope_max_deg: 60.0,
                    slope_min_deg: 0.0,
                    scale_min: 0.75,
                    scale_max: 1.25,
                    rot_init: [0.0; 3],
                    rot_range: [0.0, 180.0, 0.0],
                    align_to_normal: true,
                    brush_center_scale: 1.0,
                    brush_edge_scale: 1.0,
                    brush_scale_exp: 1.0,
                    rand_scale_offset: 0.0,
                    noise_texture: None,
                    noise_min: 1.0,
                    noise_max: 1.0,
                    noise_tile: 25.0,
                });
                host.layers.push(crate::scene::GesScatterLayer {
                    type_index: idx,
                    points: Vec::new(),
                });
                // Активный слой — новый (виртуальный индекс с гнездом травы).
                session.scatter_layer = usize::from(grass_present) + idx;
                world.touch();
            }
        });
    ui.add_space(2.0);

    // ── Активный слой: числа типа (правятся только у слоёв хоста) ──
    egui::CollapsingHeader::new("Активный слой")
        .id_salt("scatter_active")
        .default_open(true)
        .show(ui, |ui| {
            match target {
                BrushTarget::Grass => {
                    ui.label(
                        egui::RichText::new(
                            "Легаси-поле: числа общие (дефолт травы). Перенесите слой в хост — «＋ Слой».",
                        )
                        .weak()
                        .small(),
                    );
                }
                BrushTarget::Layer(k) => {
                    let points_n = world.instances[sel]
                        .scatter
                        .as_ref()
                        .and_then(|h| h.layers.get(k))
                        .map(|l| l.points.len())
                        .unwrap_or(0);
                    // Слайдеры типа: короткий заем (материал/варианты ниже —
                    // свой заем, чтобы не держать мутабельный).
                    {
                        let Some(ty) = world.instances[sel].scatter.as_mut().and_then(|h| {
                            let ti = h.layers.get(k).map(|l| l.type_index)?;
                            h.types.get_mut(ti)
                        }) else {
                            return;
                        };
                        ui.add(
                            egui::Slider::new(&mut ty.density, 0.0..=500.0).text("Плотность, шт/м²"),
                        );
                        ui.add(egui::Slider::new(&mut ty.spacing, 0.02..=3.0).text("Шаг, м"));
                        ui.add(
                            egui::Slider::new(&mut ty.slope_max_deg, 0.0..=90.0)
                                .text("Макс. наклон, °"),
                        );
                        ui.add(
                            egui::Slider::new(&mut ty.slope_min_deg, 0.0..=90.0)
                                .text("Мин. наклон, °"),
                        );
                        ui.horizontal(|ui| {
                            ui.add(egui::Slider::new(&mut ty.scale_min, 0.1..=5.0).text("Масштаб от"));
                            ui.add(egui::Slider::new(&mut ty.scale_max, 0.1..=5.0).text("до"));
                        });

                        // ── Фоллофф кисти (порт brushCenter/EdgeScale) ──
                        egui::CollapsingHeader::new("Фоллофф кисти")
                            .id_salt("scatter_falloff")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut ty.brush_center_scale, 0.1..=3.0)
                                        .text("Масштаб в центре"),
                                );
                                ui.add(
                                    egui::Slider::new(&mut ty.brush_edge_scale, 0.1..=3.0)
                                        .text("Масштаб на краю"),
                                );
                                ui.add(
                                    egui::Slider::new(&mut ty.brush_scale_exp, 0.1..=4.0)
                                        .text("Экспонента"),
                                );
                                ui.add(
                                    egui::Slider::new(&mut ty.rand_scale_offset, 0.0..=1.0)
                                        .text("Случайный разброс ±"),
                                );
                            });

                        // ── Поворот (порт initialRotation/randomRotation) ──
                        egui::CollapsingHeader::new("Поворот")
                            .id_salt("scatter_rotation")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label("Начальный °");
                                    for a in ty.rot_init.iter_mut() {
                                        ui.add(egui::DragValue::new(a).speed(1.0));
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Разброс ±°");
                                    for a in ty.rot_range.iter_mut() {
                                        ui.add(egui::DragValue::new(a).speed(1.0));
                                    }
                                });
                                ui.checkbox(&mut ty.align_to_normal, "Ориентировать по нормали");
                            });

                        // ── Маска шума (порт textureForScaling) ──
                        egui::CollapsingHeader::new("Маска шума")
                            .id_salt("scatter_noise")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label("Текстура");
                                    let mut path =
                                        ty.noise_texture.clone().unwrap_or_default();
                                    if ui.text_edit_singleline(&mut path).changed() {
                                        let trimmed = path.trim().to_string();
                                        ty.noise_texture =
                                            if trimmed.is_empty() { None } else { Some(trimmed) };
                                        // Путь сменился — кэш декода больше не тот.
                                        session.scatter_noise_cache.clear();
                                    }
                                    if ty.noise_texture.is_some() && ui.button("✕").clicked() {
                                        ty.noise_texture = None;
                                    }
                                });
                                if ty.noise_texture.is_some() {
                                    ui.add(
                                        egui::Slider::new(&mut ty.noise_tile, 1.0..=100.0)
                                            .text("Тайл, м"),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut ty.noise_min, 0.1..=3.0)
                                            .text("Масштаб от"),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut ty.noise_max, 0.1..=3.0)
                                            .text("до"),
                                    );
                                } else {
                                    ui.label(
                                        egui::RichText::new("Путь пуст — маска выключена")
                                            .weak()
                                            .small(),
                                    );
                                }
                            });
                    }
                    // ── Варианты меша (мультимеш-слой) ──
                    let type_index = world.instances[sel]
                        .scatter
                        .as_ref()
                        .and_then(|h| h.layers.get(k))
                        .map(|l| l.type_index);
                    let variants_info: Vec<graphon_render::mesh::MeshId> = type_index
                        .and_then(|ti| {
                            world.instances[sel]
                                .scatter
                                .as_ref()
                                .and_then(|h| h.types.get(ti))
                        })
                        .map(|t| t.variants.iter().map(|v| v.mesh).collect())
                        .unwrap_or_default();
                    egui::CollapsingHeader::new("Варианты меша")
                        .id_salt("scatter_variants")
                        .default_open(false)
                        .show(ui, |ui| {
                            let n = variants_info.len();
                            let mut remove_vi = None;
                            for (vi, mesh) in variants_info.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(format!("{}.", vi + 1));
                                    ui.label(type_label(world, *mesh));
                                    if ui
                                        .add_enabled(n > 1, egui::Button::new("－"))
                                        .on_hover_text("Убрать вариант (последний не убирается)")
                                        .clicked()
                                    {
                                        remove_vi = Some(vi);
                                    }
                                });
                            }
                            if let (Some(vi), Some(ti)) = (remove_vi, type_index) {
                                if let Some(t) = world.instances[sel]
                                    .scatter
                                    .as_mut()
                                    .and_then(|h| h.types.get_mut(ti))
                                {
                                    if t.variants.len() > 1 {
                                        t.variants.remove(vi);
                                        world.touch();
                                    }
                                }
                            }
                            // Пикер добавляет вариант (материал — из источника).
                            let pick = crate::editor::inspector::asset_pick_ui_labeled(
                                ui,
                                egui::Id::new("scatter_variant_mesh"),
                                &[crate::content_browser::AssetKind::Mesh],
                                None,
                                Some("＋ Вариант: выбрать меш…"),
                            );
                            if let crate::editor::inspector::PickChange::Assign(rel) = pick {
                                let key = format!("file:assets/{rel}");
                                crate::world::ensure_file_mesh(
                                    std::sync::Arc::make_mut(&mut world.meshes),
                                    &key,
                                );
                                let mesh_id = crate::scene::resolve_mesh(&world.meshes, &key);
                                let (material, material_asset) =
                                    source_material_of_mesh(world, mesh_id)
                                        .map(|(s, uid)| (Some(s), uid))
                                        .unwrap_or((None, 0));
                                if let Some(t) = type_index.and_then(|ti| {
                                    world.instances[sel]
                                        .scatter
                                        .as_mut()
                                        .and_then(|h| h.types.get_mut(ti))
                                }) {
                                    t.variants.push(crate::world::ScatterVariant {
                                        mesh: mesh_id,
                                        material,
                                        material_asset,
                                    });
                                    world.touch();
                                }
                            }
                            if variants_info.len() > 1 {
                                ui.label(
                                    egui::RichText::new(
                                        "Кисть выбирает вариант на точку (детерминированно)",
                                    )
                                    .weak()
                                    .small(),
                                );
                            }
                        });
                    // Материал назначать нечем: вариант тянет его из источника
                    // меша автоматически (снимок + общий extract-.gmat) —
                    // показываем, что подтянулось (первый вариант).
                    let mat_state = type_index.and_then(|ti| {
                        world.instances[sel].scatter.as_ref().and_then(|h| {
                            h.types.get(ti).and_then(|t| {
                                t.variants
                                    .first()
                                    .map(|v| (v.material_asset, v.material.is_some()))
                            })
                        })
                    });
                    let mat_label = match mat_state {
                        Some((uid, _)) if uid != 0 => world
                            .material_paths
                            .get(&uid)
                            .cloned()
                            .unwrap_or_else(|| "(ассет материала)".into()),
                        Some((_, true)) => "материал источника меша".to_string(),
                        _ => "материал хоста (трава / нет в источнике)".to_string(),
                    };
                    ui.label(
                        egui::RichText::new(format!("Материал: {mat_label}"))
                            .weak()
                            .small(),
                    );
                    ui.separator();
                    if ui
                        .button("Залить объект")
                        .on_hover_text("Расселить по поверхности меша объекта (детерминированно)")
                        .clicked()
                    {
                        fill_layer(session, world, sel, k);
                    }
                    if ui
                        .button("Очистить слой")
                        .on_hover_text("Убрать все точки слоя (undo — Ctrl+Z)")
                        .clicked()
                    {
                        let before = world.instances[sel]
                            .scatter
                            .as_ref()
                            .and_then(|h| h.layers.get(k))
                            .map(|l| l.points.clone())
                            .unwrap_or_default();
                        if !before.is_empty() {
                            if let Some(l) = world.instances[sel]
                                .scatter
                                .as_mut()
                                .and_then(|h| h.layers.get_mut(k))
                            {
                                l.points.clear();
                            }
                            // Команда заливки — снимки «было → пусто».
                            session.push_scatter_fill(sel, k, before, Vec::new());
                            world.touch();
                        }
                    }
                    ui.label(
                        egui::RichText::new(format!("Точек в слое: {points_n}"))
                            .weak()
                            .small(),
                    );
                }
            }
        });
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new("ЛКМ — мазок кисти; undo/redo — Ctrl+Z / Ctrl+Y")
            .weak()
            .small(),
    );
}

#[cfg(test)]
mod tests {
    use super::super::test_session;
    use super::*;

    const WIN: (f32, f32) = (1600.0, 900.0);

    /// Прогон кадра с окном: возвращает тексты шейпов (страж egui-layout-guard).
    fn run_texts(
        ctx: &egui::Context,
        docked: bool,
        world: &mut World,
        session: &mut EditorSession,
    ) -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(WIN.0, WIN.1),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    docked_ui(ui, world, session);
                } else {
                    float_ui(ui, world, session);
                }
            });
        });
        full.textures_delta.clear();
        full.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Страж окна «Расселение»: док и плавающее — опорные подписи (снизу
    /// сгибов: «Плотность, шт/м²», «Сила стирания», «Залить объект»)
    /// присутствуют в кадре.
    #[test]
    fn scatter_window_visible_headless_both_variants() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut session = test_session();
            session.tool = Tool::Scatter;
            session.scatter_window_open = true;
            session.scatter_window_docked = docked;
            let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
            // Хост со слоем «трава» + легаси-поле: полный список контента.
            world.instances[0].scatter = Some(crate::world::ScatterHost {
                types: vec![crate::world::default_grass_type()],
                layers: vec![Default::default()],
            });
            world.instances[0].grass = Some(Default::default());
            session.selected = Some(0);
            // Активная цель — слой хоста (виртуальный индекс 1 при
            // существующем легаси-поле): секция чисел и заливки видна.
            session.scatter_layer = 1;
            let run = |session: &mut EditorSession, world: &mut World| {
                run_texts(&ctx, docked, world, session)
            };
            // Плавающее окно: первый прогон — sizing-пасс (ловушка 3), второй —.
            let _ = run(&mut session, &mut world);
            let texts = run(&mut session, &mut world);
            for needle in [
                "Кисть",
                "Плотность кисти",
                "Сила стирания",
                "Слои",
                "Активный слой",
                "Плотность, шт/м²",
                "Шаг, м",
                "Макс. наклон, °",
                "Залить объект",
                "Мин. наклон, °",
                "Фоллофф кисти",
                "Поворот",
                "Маска шума",
                "Варианты меша",
                "Очистить слой",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: контент «{needle}» пропал из кадра"
                );
            }
        }
    }

    /// Подпись типа слоя — короткая (широкий ключ меша не раздувает окно,
    /// ловушка 2а): ключ библиотеки «file:assets/models/rocks/big_rock.gem»
    /// → «big_rock.gem».
    #[test]
    fn type_label_is_short() {
        let world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        assert_eq!(type_label(&world, graphon_render::mesh::MeshId::BLADE), "Трава");
        // Процедурный куб: ключ «cube» — имя как есть.
        assert_eq!(type_label(&world, graphon_render::mesh::MeshId::CUBE), "cube");
    }
}
