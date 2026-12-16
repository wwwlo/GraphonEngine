//! Окно «Расселение» (Э1+Э7): редизайн раскладки под UE Foliage Mode.
//! Инструмент-окно: показывается при активном [`Tool::Scatter`], крестик
//! возвращает инструмент выбора.
//!
//! Раскладка сверху вниз: тулбар режимов кисти → «Нанесение» (размер/
//! плотности кисти) → «Фильтры» поверхностей → сетка «Растительность»
//! (GPU-превью, счётчики, поиск, мультивыбор — кисть красит ВСЕ
//! выделенные слои) → per-mesh секции primary-выделения («Сетка»,
//! «Рисование», «Размещение», «Маска шума»). Не портировано из UE:
//! одиночная посадка/заливка кистью/лассо (инструменты), BSP, Virtual
//! Texture, Component Class, «Ландшафт»-фильтр (в GE нет класса
//! ландшафта), Density/1Kuu (у GE шт/м²).
//!
//! Слои — виртуальный список [«Трава» если есть легаси-поле] ++ слои
//! scatter-хоста выделенного объекта; выделение —
//! `session.scatter_selected`. Числа слоя (плотность/шаг/наклон/масштаб/
//! z-offset) правятся на типе слоя; «Залить объект» — провайдер filled:
//! area-weighted сэмплинг меша хоста ([`fill_layer`], детерминированный
//! сид).

use crate::content_browser::PreviewStore;
use crate::editor::brush::Tool;
use crate::editor::grass_brush::{fill_layer, GrassMode};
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
    previews: &PreviewStore,
) -> Option<egui::Rect> {
    if session.tool != Tool::Scatter {
        return None;
    }
    docked_window_ui(
        &SCATTER_SPEC,
        ui,
        session.scatter_window_open,
        session.scatter_window_docked,
        |ui| panel_body(ui, world, session, previews),
    )
}

/// Плавающая часть пары: окно с крестиком и пином. pub: смоук-бин.
pub fn float_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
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
        |ui| panel_body(ui, world, session, previews),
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
) -> Option<(graphon_render::snapshot::MaterialSnapshot, u64)> {
    let key = world.meshes.name_of(mesh).to_string();
    if let Some(mi) = crate::editor::spawn::source_material_of_ref(&key) {
        return Some(crate::editor::spawn::scatter_material_of_info(
            world, &key, &mi,
        ));
    }
    crate::editor::spawn::gem_scatter_material_of_ref(world, &key)
}

/// Плитка сетки «Растительность»: виртуальный слой (легаси-поле или слой
/// scatter-хоста) — имя, меш превью, число точек.
struct LayerEntry {
    /// Подпись тайла («Трава (поле)» / имя первого варианта +N).
    name: String,
    /// Меш превью (первый вариант типа; BLADE у легаси-поля и типов-трав).
    mesh: graphon_render::mesh::MeshId,
    /// Число точек слоя (бейдж на тайле).
    count: usize,
    /// Слой хоста; None — легаси-поле травы.
    layer: Option<usize>,
}

/// Виртуальный список слоёв выделенного объекта: [легаси-поле?] ++ слои
/// scatter-хоста — данные для сетки (без заимствований: тайлы мутируют
/// world в резолве превью).
fn layer_entries(world: &World, sel: usize) -> Vec<LayerEntry> {
    let Some(o) = world.instances.get(sel) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(g) = &o.grass {
        out.push(LayerEntry {
            name: "Трава (поле)".to_string(),
            mesh: graphon_render::mesh::MeshId::BLADE,
            count: g.points.len(),
            layer: None,
        });
    }
    if let Some(h) = &o.scatter {
        for (i, l) in h.layers.iter().enumerate() {
            let t = h.types.get(l.type_index);
            let name = t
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
            out.push(LayerEntry {
                name,
                mesh: t
                    .and_then(|t| t.variants.first().map(|v| v.mesh))
                    .unwrap_or(graphon_render::mesh::MeshId::BLADE),
                count: l.points.len(),
                layer: Some(i),
            });
        }
    }
    out
}

/// Добавление слоя по выбранному мешу (пикер сетки): тип с материалом
/// источника + слой; новый слой становится единственным выделенным.
fn add_layer_from_pick(world: &mut World, session: &mut EditorSession, sel: usize, rel: &str) {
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
    let host = world.instances[sel]
        .scatter
        .get_or_insert_with(Default::default);
    let idx = host.types.len();
    host.types.push(crate::world::ScatterType {
        variants: vec![crate::world::ScatterVariant {
            mesh: mesh_id,
            material,
            material_asset,
        }],
        variant_weights: Vec::new(),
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
        z_offset_min: 0.0,
        z_offset_max: 0.0,
    });
    host.layers.push(crate::scene::GesScatterLayer {
        procedural_tiles: Vec::new(),
        type_index: idx,
        points: Vec::new(),
    });
    // Новый слой — единственное выделение (виртуальный индекс с гнездом
    // травы: слои 1:1 с типами, инвариант окна).
    let grass_slot = usize::from(world.instances[sel].grass.is_some());
    session.scatter_selected = vec![grass_slot + idx];
    world.touch();
}

/// Тайл сетки «Растительность»: превью меша (GPU-превью конвейера
/// контент-браузера; встроенные меши — плейсхолдер), счётчик точек поверх
/// превью, имя снизу. Клик — эксклюзивное выделение, Ctrl+клик — тоггл
/// (мультивыбор: кисть красит все выделенные слои).
#[allow(clippy::too_many_arguments)]
fn scatter_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    vi: usize,
    e: &LayerEntry,
) {
    let selected = session.scatter_selected.contains(&vi);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(80.0, 96.0), egui::Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect,
        3.0,
        if selected {
            crate::theme::ACCENT_FILL
        } else {
            egui::Color32::from_rgb(0x24, 0x26, 0x2a)
        },
    );
    let img_rect =
        egui::Rect::from_min_size(rect.min + egui::vec2(4.0, 4.0), egui::vec2(72.0, 62.0));
    // Превью — только файловые меши (тот же конвейер, что в браузере);
    // встроенные (BLADE/куб/плоскость) — глиф-плейсхолдер.
    let key = world.meshes.name_of(e.mesh).to_string();
    let painted = key.starts_with("file:")
        && crate::content_browser::mesh_thumb_resolve(ui, world, session, previews, &key)
            .is_some_and(|(id, w, h)| {
                crate::content_browser::paint_image(&p, img_rect, id, w, h);
                true
            });
    if !painted {
        crate::content_browser::paint_mesh_placeholder(&p, img_rect);
    }
    // Счётчик точек — поверх превью снизу слева (числа экземпляров в UE).
    p.text(
        img_rect.left_bottom() + egui::vec2(2.0, -2.0),
        egui::Align2::LEFT_BOTTOM,
        format!("{}", e.count),
        egui::FontId::proportional(10.0),
        egui::Color32::WHITE,
    );
    // Имя — под превью (клип тайла обрезает длинное).
    p.text(
        rect.left_bottom() + egui::vec2(4.0, -3.0),
        egui::Align2::LEFT_BOTTOM,
        e.name.clone(),
        egui::FontId::proportional(10.0),
        egui::Color32::from_gray(200),
    );
    if selected {
        p.rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(1.5, crate::theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
        if ctrl {
            if selected {
                session.scatter_selected.retain(|&i| i != vi);
            } else {
                session.scatter_selected.push(vi);
                session.scatter_selected.sort_unstable();
            }
        } else {
            session.scatter_selected = vec![vi];
        }
    }
    resp.on_hover_text(format!(
        "{} — точек: {}. Клик — выбрать, Ctrl+клик — мультивыбор",
        e.name, e.count
    ));
}

/// Тело окна — общее для дока и плавающего окна. pub: смоук-бин
/// рисует тело вне редактора.
pub fn panel_body(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    // ── Тулбар режимов кисти ──
    ui.horizontal_wrapped(|ui| {
        let grass = &mut session.grass;
        for (mode, label, tip) in [
            (
                GrassMode::Paint,
                "Сажать",
                "Кисть посадки: досчёт до целевой плотности слоя (ЛКМ — мазок)",
            ),
            (
                GrassMode::Single,
                "Один",
                "Разместить один экземпляр по ЛКМ с учётом наклона и расстояния",
            ),
            (
                GrassMode::Erase,
                "Вырывать",
                "Кисть стирания: прореживание до доли «Плотность стирания»",
            ),
            (
                GrassMode::Scale,
                "Масштаб",
                "Умножить масштаб стоящих инстансов (только слои хоста)",
            ),
            (
                GrassMode::Attract,
                "Притяжение",
                "Прилипить инстансы к поверхности хоста под ними (только слои хоста)",
            ),
        ] {
            if ui
                .selectable_label(grass.mode == mode, label)
                .on_hover_text(tip)
                .clicked()
            {
                grass.mode = mode;
            }
        }
    });
    if session.grass.mode == GrassMode::Scale {
        // Слайдер на своей строке (ловушка узкого дока).
        ui.add(
            egui::Slider::new(&mut session.grass.scale_mul, 0.5..=2.0).text("Множитель масштаба"),
        );
    }
    if session.grass.mode == GrassMode::Attract {
        ui.label(
            egui::RichText::new("Прилипает инстансы к поверхности хоста под ними")
                .weak()
                .small(),
        );
    }
    ui.add_space(2.0);

    // ── Нанесение: настройки кисти ──
    egui::CollapsingHeader::new("Нанесение")
        .id_salt("scatter_apply")
        .default_open(true)
        .show(ui, |ui| {
            let grass = &mut session.grass;
            ui.checkbox(&mut grass.radius_in_meters, "Фиксированный размер в метрах");
            if grass.radius_in_meters {
                ui.add(
                    egui::Slider::new(&mut grass.radius_m, 0.02..=100.0)
                        .logarithmic(true)
                        .text("Радиус, м"),
                );
            } else {
                ui.add(
                    egui::Slider::new(&mut grass.radius_px, 8.0..=512.0)
                        .text("Размер кисти, px")
                        .integer(),
                );
            }
            // Живой мировой радиус — из прицела прошлого кадра (0 — прицел
            // не рисовался: курсор над UI/промах).
            let r = session.grass_world_radius_m;
            if r > 0.0 {
                ui.label(
                    egui::RichText::new(format!("≈ {r:.1} м в точке прицела"))
                        .weak()
                        .small(),
                );
            }
            ui.add(egui::Slider::new(&mut grass.paint, 0.0..=1.0).text("Плотность нанесения"));
            ui.add(egui::Slider::new(&mut grass.erase, 0.0..=1.0).text("Плотность стирания"));
            ui.add(egui::Slider::new(&mut grass.soft_edge, 0.0..=1.0).text("Мягкий край"));
            ui.checkbox(
                &mut grass.stop_at_density,
                "Останавливаться при достижении плотности",
            );
            ui.checkbox(
                &mut grass.keep_apart_layers,
                "Keep Apart — учитывать соседние слои",
            )
            .on_hover_text("Не сажать растения ближе максимального шага соседних слоёв");
            ui.label(
                egui::RichText::new("Ctrl+колесо над вьюпортом — радиус кисти")
                    .weak()
                    .small(),
            );
        });
    ui.add_space(2.0);

    // ── Фильтры поверхностей (UE Foliage «Фильтры») ──
    egui::CollapsingHeader::new("Фильтры")
        .id_salt("scatter_filters")
        .default_open(true)
        .show(ui, |ui| {
            let grass = &mut session.grass;
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut grass.filter_static, "Статичные сетки")
                    .on_hover_text("Красить по обычной геометрии сцены");
                ui.checkbox(&mut grass.filter_foliage, "Растительность")
                    .on_hover_text("Красить по объектам-хостам расселения");
                ui.checkbox(&mut grass.filter_transparent, "Прозрачный")
                    .on_hover_text("Красить по поверхностям с прозрачным материалом");
            });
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
        ui.label(
            egui::RichText::new("Объект выключен — расселение недоступно")
                .weak()
                .small(),
        );
        return;
    }
    // Scale/Attract — только слои хоста: подсказка не блокирует (секции
    // и сетка работают), пресс сам отсечёт неподходящие цели.
    if matches!(session.grass.mode, GrassMode::Scale | GrassMode::Attract)
        && world.instances[sel].scatter.is_none()
    {
        ui.label(
            egui::RichText::new("Масштаб/Притяжение работают со слоями хоста — добавьте слой")
                .weak()
                .small(),
        );
    }

    // ── Растительность: сетка слоёв с превью и счётчиками ──
    let grass_present = world.instances[sel].grass.is_some();
    let entries = layer_entries(world, sel);
    let total = entries.len();
    // Кламп выделения по списку (слои могли удалиться/смениться объектом).
    session.scatter_selected.retain(|&i| i < total);
    if session.scatter_selected.is_empty() && total > 0 {
        session.scatter_selected.push(0);
    }

    egui::CollapsingHeader::new("Растительность")
        .id_salt("scatter_grid")
        .default_open(true)
        .show(ui, |ui| {
            // Поиск по имени слоя.
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("🔍").weak());
                ui.text_edit_singleline(&mut session.scatter_search);
            });
            // Пикер меша нового слоя: выбор добавляет слой с типом.
            let pick = crate::editor::inspector::asset_pick_ui_labeled(
                ui,
                egui::Id::new("scatter_new_mesh"),
                &[crate::content_browser::AssetKind::Mesh],
                None,
                Some("＋ Растительность: выбрать меш…"),
            );
            if let crate::editor::inspector::PickChange::Assign(rel) = pick {
                add_layer_from_pick(world, session, sel, &rel);
            }
            if total == 0 {
                ui.label(
                    egui::RichText::new("Слоёв нет — добавьте первый")
                        .weak()
                        .small(),
                );
            } else {
                let filter = session.scatter_search.trim().to_lowercase();
                ui.horizontal_wrapped(|ui| {
                    for (vi, e) in entries.iter().enumerate() {
                        if !filter.is_empty() && !e.name.to_lowercase().contains(&filter) {
                            continue;
                        }
                        scatter_tile(ui, world, session, previews, vi, e);
                    }
                });
            }
        });
    ui.add_space(2.0);

    // ── Per-mesh секции primary-выделения (первый индекс) ──
    let Some(&primary) = session.scatter_selected.first() else {
        return;
    };
    let Some(entry) = entries.get(primary) else {
        return;
    };
    let Some(k) = entry.layer else {
        ui.label(
            egui::RichText::new(
                "Легаси-поле: числа общие (дефолт травы). Перенесите слой в хост — «＋ Растительность».",
            )
            .weak()
            .small(),
        );
        return;
    };
    let points_n = world.instances[sel]
        .scatter
        .as_ref()
        .and_then(|h| h.layers.get(k))
        .map(|l| l.points.len())
        .unwrap_or(0);
    // Число выделенных слоёв >1 — подсказка, что правится первый.
    if session.scatter_selected.len() > 1 {
        ui.label(
            egui::RichText::new(format!(
                "Выделено слоёв: {} — настройки первого («{}»)",
                session.scatter_selected.len(),
                entry.name
            ))
            .weak()
            .small(),
        );
    }

    // ── Сетка: варианты меша, материал, удаление слоя ──
    egui::CollapsingHeader::new("Сетка")
        .id_salt("scatter_mesh")
        .default_open(true)
        .show(ui, |ui| {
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
            let n = variants_info.len();
            let mut remove_vi = None;
            for (vi, mesh) in variants_info.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}.", vi + 1));
                    ui.label(type_label(world, *mesh));
                    let mut weight = type_index
                        .and_then(|ti| {
                            world.instances[sel]
                                .scatter
                                .as_ref()
                                .and_then(|h| h.types.get(ti))
                        })
                        .and_then(|t| t.variant_weights.get(vi).copied())
                        .unwrap_or(1.0);
                    if ui
                        .add(
                            egui::DragValue::new(&mut weight)
                                .speed(0.1)
                                .range(0.0..=100.0)
                                .prefix("Вес "),
                        )
                        .changed()
                    {
                        if let Some(t) = type_index.and_then(|ti| {
                            world.instances[sel]
                                .scatter
                                .as_mut()
                                .and_then(|h| h.types.get_mut(ti))
                        }) {
                            t.variant_weights.resize(t.variants.len(), 1.0);
                            t.variant_weights[vi] = weight;
                            world.touch();
                        }
                    }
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
                        if vi < t.variant_weights.len() {
                            t.variant_weights.remove(vi);
                        }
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
                crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), &key);
                let mesh_id = crate::scene::resolve_mesh(&world.meshes, &key);
                let (material, material_asset) = source_material_of_mesh(world, mesh_id)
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
                    if !t.variant_weights.is_empty() {
                        t.variant_weights.push(1.0);
                    }
                    world.touch();
                }
            }
            if variants_info.len() > 1 {
                ui.label(
                    egui::RichText::new("Кисть выбирает вариант на точку (детерминированно)")
                        .weak()
                        .small(),
                );
            }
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
            // Удаление слоя и его типа (инвариант 1:1) + починка выделения.
            if ui
                .button("－ Удалить слой")
                .on_hover_text("Удалить активный слой хоста")
                .clicked()
            {
                if let Some(host) = world.instances[sel].scatter.as_mut() {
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
                let vk = usize::from(grass_present) + k;
                session.scatter_selected.retain(|&i| i != vk);
                for i in session.scatter_selected.iter_mut() {
                    if *i > vk {
                        *i -= 1;
                    }
                }
                let remaining = total - 1;
                if session.scatter_selected.is_empty() && remaining > 0 {
                    session
                        .scatter_selected
                        .push(vk.saturating_sub(1).min(remaining - 1));
                }
                world.touch();
            }
        });
    ui.add_space(2.0);

    // ── Рисование: плотность/шаг/масштаб типа ──
    egui::CollapsingHeader::new("Рисование")
        .id_salt("scatter_paint")
        .default_open(true)
        .show(ui, |ui| {
            // Слайдеры типа: короткий заем (варианты/материал выше —
            // свой заем, чтобы не держать мутабельный).
            let Some(ty) = world.instances[sel].scatter.as_mut().and_then(|h| {
                let ti = h.layers.get(k).map(|l| l.type_index)?;
                h.types.get_mut(ti)
            }) else {
                return;
            };
            ui.add(egui::Slider::new(&mut ty.density, 0.0..=500.0).text("Плотность, шт/м²"));
            ui.add(egui::Slider::new(&mut ty.spacing, 0.02..=3.0).text("Шаг, м"));
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(&mut ty.scale_min, 0.1..=5.0).text("Масштаб от"));
                ui.add(egui::Slider::new(&mut ty.scale_max, 0.1..=5.0).text("до"));
            });

            // ── Расширенные: фоллофф кисти (порт brushCenter/EdgeScale) ──
            egui::CollapsingHeader::new("Расширенные")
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
                        egui::Slider::new(&mut ty.brush_scale_exp, 0.1..=4.0).text("Экспонента"),
                    );
                    ui.add(
                        egui::Slider::new(&mut ty.rand_scale_offset, 0.0..=1.0)
                            .text("Случайный разброс ±"),
                    );
                });
        });
    ui.add_space(2.0);

    // ── Размещение: z-offset, ориентация, поворот, наклон ──
    egui::CollapsingHeader::new("Размещение")
        .id_salt("scatter_place")
        .default_open(true)
        .show(ui, |ui| {
            let Some(ty) = world.instances[sel].scatter.as_mut().and_then(|h| {
                let ti = h.layers.get(k).map(|l| l.type_index)?;
                h.types.get_mut(ti)
            }) else {
                return;
            };
            // Z-offset (UE Z Offset): мировой сдвиг по высоте, детерминированный
            // per-point lerp в extract — правка двигает стоящие инстансы.
            ui.horizontal(|ui| {
                ui.label("Z Offset, м");
                ui.add(
                    egui::DragValue::new(&mut ty.z_offset_min)
                        .speed(0.05)
                        .range(-5.0..=5.0)
                        .prefix("Мин. "),
                );
                ui.add(
                    egui::DragValue::new(&mut ty.z_offset_max)
                        .speed(0.05)
                        .range(-5.0..=5.0)
                        .prefix("Макс. "),
                );
            });
            ui.checkbox(&mut ty.align_to_normal, "Ориентировать по нормали");
            ui.add(egui::Slider::new(&mut ty.slope_max_deg, 0.0..=90.0).text("Макс. наклон, °"));
            ui.add(egui::Slider::new(&mut ty.slope_min_deg, 0.0..=90.0).text("Мин. наклон, °"));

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
                });
        });
    ui.add_space(2.0);

    // ── Маска шума (порт textureForScaling) ──
    egui::CollapsingHeader::new("Маска шума")
        .id_salt("scatter_noise")
        .default_open(false)
        .show(ui, |ui| {
            let Some(ty) = world.instances[sel].scatter.as_mut().and_then(|h| {
                let ti = h.layers.get(k).map(|l| l.type_index)?;
                h.types.get_mut(ti)
            }) else {
                return;
            };
            ui.horizontal(|ui| {
                ui.label("Текстура");
                let mut path = ty.noise_texture.clone().unwrap_or_default();
                if ui.text_edit_singleline(&mut path).changed() {
                    let trimmed = path.trim().to_string();
                    ty.noise_texture = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    };
                    // Путь сменился — кэш декода больше не тот.
                    session.scatter_noise_cache.clear();
                }
                if ty.noise_texture.is_some() && ui.button("✕").clicked() {
                    ty.noise_texture = None;
                }
            });
            if ty.noise_texture.is_some() {
                ui.add(egui::Slider::new(&mut ty.noise_tile, 1.0..=100.0).text("Тайл, м"));
                ui.add(egui::Slider::new(&mut ty.noise_min, 0.0..=3.0).text("Множитель от"));
                ui.add(egui::Slider::new(&mut ty.noise_max, 0.0..=3.0).text("до"));
            } else {
                ui.label(
                    egui::RichText::new("Путь пуст — маска выключена")
                        .weak()
                        .small(),
                );
            }
        });
    ui.add_space(2.0);

    // Procedural GPU tiles share the existing Scatter host, presets and scene
    // save/load. Edits operate on one compact tile descriptor, not grass
    // InstanceSnapshots. Each committed edit is undoable.
    egui::CollapsingHeader::new("GPU — процедурные тайлы")
        .id_salt("scatter_procedural_tiles")
        .default_open(true)
        .show(ui, |ui| {
            let Some(host) = world.instances[sel].scatter.as_ref() else {
                return;
            };
            let Some(layer) = host.layers.get(k) else {
                return;
            };
            let before = layer.procedural_tiles.clone();
            let mut after = before.clone();
            let mut remove = None;
            let mut changed = false;
            ui.label(format!(
                "Тайлов: {} • GPU кандидатов: {}",
                after.len(),
                after
                    .iter()
                    .map(|t| u64::from(t.candidate_count))
                    .sum::<u64>()
            ));
            for (ti, tile) in after.iter_mut().enumerate() {
                ui.push_id((k, ti, tile.id), |ui| {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(format!("Tile ID: {:016x}", tile.id));
                        if ui.small_button("Удалить").clicked() {
                            remove = Some(ti);
                        }
                    });
                    changed |= ui
                        .add(egui::Slider::new(&mut tile.density, 0.0..=1.0).text("Плотность GPU"))
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("Seed");
                        changed |= ui
                            .add(egui::DragValue::new(&mut tile.seed).speed(1))
                            .changed();
                        ui.label("Количество кандидатов");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut tile.candidate_count)
                                    .speed(1)
                                    .range(0..=u32::MAX),
                            )
                            .changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label("Bounds XZ:");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut tile.bounds_min[0])
                                    .prefix("X min ")
                                    .speed(0.1),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut tile.bounds_max[0])
                                    .prefix("X max ")
                                    .speed(0.1),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut tile.bounds_min[2])
                                    .prefix("Z min ")
                                    .speed(0.1),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut tile.bounds_max[2])
                                    .prefix("Z max ")
                                    .speed(0.1),
                            )
                            .changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label("Высота Y:");
                        changed |= ui
                            .add(egui::DragValue::new(&mut tile.bounds_min[1]).speed(0.05))
                            .changed();
                        changed |= ui
                            .add(egui::DragValue::new(&mut tile.bounds_max[1]).speed(0.05))
                            .changed();
                    });
                    if changed {
                        tile.bounds_max[0] = tile.bounds_max[0].max(tile.bounds_min[0] + 0.01);
                        tile.bounds_max[2] = tile.bounds_max[2].max(tile.bounds_min[2] + 0.01);
                        tile.bounds_max[1] = tile.bounds_max[1].max(tile.bounds_min[1]);
                    }
                });
            }
            if let Some(ti) = remove {
                after.remove(ti);
                changed = true;
            }
            if ui.button("+ Создать GPU тайл").clicked() {
                let origin = world.instances[sel].instance.transform.w_axis.truncate();
                let type_index = host.layers[k].type_index;
                let kind = host.types.get(type_index);
                let width = kind.map_or(8.0, |ty| ty.noise_tile.max(1.0));
                let candidates = kind.map_or(100u32, |ty| {
                    (ty.density.max(0.0) * width * width)
                        .round()
                        .clamp(1.0, u32::MAX as f32) as u32
                });
                let mut id = crate::scene::derived_id(
                    world.instances[sel].id,
                    (k as u64 + 1) << 32 | (after.len() as u64 + 1),
                );
                while after.iter().any(|tile| tile.id == id) {
                    id = id.wrapping_add(1);
                }
                after.push(crate::scene::GesScatterTile {
                    id,
                    seed: session.grass.fill_seed as u32,
                    generation: 1,
                    candidate_count: candidates,
                    density: 1.0,
                    bounds_min: [origin.x - width * 0.5, origin.y, origin.z - width * 0.5],
                    bounds_max: [origin.x + width * 0.5, origin.y, origin.z + width * 0.5],
                    ..Default::default()
                });
                changed = true;
            }
            if changed && before != after {
                if let Some(target) = world.instances[sel]
                    .scatter
                    .as_mut()
                    .and_then(|host| host.layers.get_mut(k))
                {
                    target.procedural_tiles = after.clone();
                }
                session.push_scatter_procedural_tiles(sel, k, before, after);
                world.touch();
            }
            ui.label(
                egui::RichText::new(
                    "Тайлы сохраняются в сцене. Undo/Redo изменяет только описания GPU.\n\
                Рисование точек ниже остаётся доступным в совместимом режиме.",
                )
                .small()
                .weak(),
            );
        });
    ui.add_space(2.0);

    // ── Действия над слоем ──
    ui.checkbox(
        &mut session.grass.mask_controls_density,
        "Маска шума влияет также на плотность",
    );
    ui.horizontal(|ui| {
        ui.label("Seed:");
        ui.add(egui::DragValue::new(&mut session.grass.fill_seed).speed(1));
        ui.label("Предел:");
        ui.add(egui::DragValue::new(&mut session.grass.fill_limit).range(1..=250_000));
    });
    ui.horizontal(|ui| {
        if ui
            .button("Залить объект")
            .on_hover_text("Расселить по поверхности меша объекта (детерминированно)")
            .clicked()
        {
            fill_layer(session, world, sel, k);
        }
        if ui
            .button("Re-roll")
            .on_hover_text("Пересоздать точки с новым seed; результат можно отменить Ctrl+Z")
            .clicked()
        {
            session.grass.fill_seed = session.grass.fill_seed.wrapping_add(1);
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
    });
    ui.label(
        egui::RichText::new(format!("Точек в слое: {points_n}"))
            .weak()
            .small(),
    );
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(
            "ЛКМ — мазок кисти; Ctrl+клик в сетке — мультивыбор; undo/redo — Ctrl+Z / Ctrl+Y",
        )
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
        previews: &PreviewStore,
    ) -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(WIN.0, WIN.1),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    docked_ui(ui, world, session, previews);
                } else {
                    float_ui(ui, world, session, previews);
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
    /// сгибов: «Плотность нанесения», «Плотность, шт/м²», «Залить объект»)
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
            // Primary-выделение — слой хоста (виртуальный индекс 1 при
            // существующем легаси-поле): per-mesh секции видны.
            session.scatter_selected = vec![1];
            let previews: PreviewStore = Default::default();
            let run = |session: &mut EditorSession, world: &mut World| {
                run_texts(&ctx, docked, world, session, &previews)
            };
            // Плавающее окно: первый прогон — sizing-пасс (ловушка 3), второй —.
            let _ = run(&mut session, &mut world);
            let texts = run(&mut session, &mut world);
            for needle in [
                "Сажать",
                "Вырывать",
                "Масштаб",
                "Притяжение",
                "Нанесение",
                "Размер кисти",
                "Плотность нанесения",
                "Плотность стирания",
                "Фильтры",
                "Статичные сетки",
                "Растительность",
                "Прозрачный",
                "Сетка",
                "Рисование",
                "Размещение",
                "Z Offset",
                "Плотность, шт/м²",
                "Шаг, м",
                "Макс. наклон, °",
                "Залить объект",
                "Мин. наклон, °",
                "Расширенные",
                "Поворот",
                "Маска шума",
                "Очистить слой",
                "Точек в слое",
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
        assert_eq!(
            type_label(&world, graphon_render::mesh::MeshId::BLADE),
            "Трава"
        );
        // Процедурный куб: ключ «cube» — имя как есть.
        assert_eq!(
            type_label(&world, graphon_render::mesh::MeshId::CUBE),
            "cube"
        );
    }
}
