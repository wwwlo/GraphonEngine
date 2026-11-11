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
            ui.add(
                egui::Slider::new(&mut grass.radius_px, 8.0..=512.0)
                    .text("Радиус, px")
                    .integer(),
            );
            ui.add(egui::Slider::new(&mut grass.paint, 0.0..=1.0).text("Плотность кисти"));
            ui.add(egui::Slider::new(&mut grass.erase, 0.0..=1.0).text("Сила стирания"));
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
        let name = world.instances[sel]
            .scatter
            .as_ref()
            .and_then(|h| h.types.get(layer.type_index))
            .map(|t| type_label(world, t.mesh))
            .unwrap_or_else(|| "?".to_string());
        labels.push(format!("Слой {i}: {name}"));
    }
    let total = labels.len();
    let target = crate::editor::grass_brush::brush_target(world, session, sel);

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
                let host = world.instances[sel].scatter.get_or_insert_with(Default::default);
                let idx = host.types.len();
                host.types.push(crate::world::ScatterType {
                    mesh: mesh_id,
                    material: None, // материал хоста, пока не выбран .gmat
                    material_asset: 0,
                    // Мешам — реже дефолта травы: штуки крупнее.
                    density: 10.0,
                    spacing: 0.5,
                    slope_max_deg: 60.0,
                    scale_min: 0.75,
                    scale_max: 1.25,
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
                    // Слайдеры типа: короткий заем (материал ниже — свой).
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
                        ui.horizontal(|ui| {
                            ui.add(egui::Slider::new(&mut ty.scale_min, 0.1..=5.0).text("Масштаб от"));
                            ui.add(egui::Slider::new(&mut ty.scale_max, 0.1..=5.0).text("до"));
                        });
                    }
                    // Материал типа: состояние — до заема, применение — после.
                    let mat_state = world.instances[sel].scatter.as_ref().and_then(|h| {
                        let ti = h.layers.get(k).map(|l| l.type_index)?;
                        h.types.get(ti).map(|t| (t.material_asset, t.material.is_some()))
                    });
                    let current = match mat_state {
                        Some((uid, _)) if uid != 0 => world
                            .material_paths
                            .get(&uid)
                            .cloned()
                            .or_else(|| Some(String::new())),
                        Some((_, true)) => Some(String::new()),
                        _ => None,
                    };
                    let label = current.as_deref().map(|s| {
                        if s.is_empty() { "(свой)".to_string() } else { s.to_string() }
                    });
                    let pick = crate::editor::inspector::asset_pick_ui_labeled(
                        ui,
                        egui::Id::new("scatter_layer_material"),
                        &[crate::content_browser::AssetKind::Material],
                        current.as_deref(),
                        label.as_deref(),
                    );
                    let mut changed = false;
                    match pick {
                        crate::editor::inspector::PickChange::Clear => {
                            if let Some(ty) = world.instances[sel].scatter.as_mut().and_then(|h| {
                                let ti = h.layers.get(k).map(|l| l.type_index)?;
                                h.types.get_mut(ti)
                            }) {
                                ty.material_asset = 0;
                                ty.material = None; // материал хоста
                            }
                            changed = true;
                        }
                        crate::editor::inspector::PickChange::Assign(rel) => {
                            let path = format!("assets/{rel}");
                            match world.load_material_asset(&path) {
                                Ok(uid) => {
                                    if let Some(ty) = world.instances[sel]
                                        .scatter
                                        .as_mut()
                                        .and_then(|h| {
                                            let ti = h.layers.get(k).map(|l| l.type_index)?;
                                            h.types.get_mut(ti)
                                        })
                                    {
                                        ty.material_asset = uid;
                                        ty.material = Some(Default::default());
                                    }
                                    changed = true;
                                }
                                Err(e) => log::warn!("материал слоя «{path}»: {e}"),
                            }
                        }
                        crate::editor::inspector::PickChange::None => {}
                    }
                    if changed {
                        world.touch();
                    }
                    ui.separator();
                    if ui
                        .button("Залить объект")
                        .on_hover_text("Расселить по поверхности меша объекта (детерминированно)")
                        .clicked()
                    {
                        fill_layer(session, world, sel, k);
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
                types: vec![crate::world::DEFAULT_GRASS_TYPE],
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
            for needle in ["Кисть", "Плотность кисти", "Сила стирания", "Слои", "Активный слой", "Плотность, шт/м²", "Шаг, м", "Макс. наклон, °", "Залить объект"] {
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
