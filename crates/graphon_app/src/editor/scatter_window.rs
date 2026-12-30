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
//! выбранного поля активной сцены; выделение слоёв —
//! `session.scatter_selected`. Числа слоя (плотность/шаг/наклон/масштаб/
//! z-offset) правятся на типе слоя; «Залить объект» — провайдер filled:
//! area-weighted сэмплинг выделенной геометрии ([`fill_layer`], детерминированный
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

/// Replace only the selected variant's material. Its mesh, weights and point
/// membership stay unchanged; clearing restores the original mesh material.
fn change_variant_material(
    world: &mut World,
    field: usize,
    type_index: usize,
    variant_index: usize,
    change: crate::editor::inspector::PickChange,
) -> Result<bool, String> {
    use crate::editor::inspector::PickChange;
    let Some(variant) = scatter_host(world, field)
        .and_then(|host| host.types.get(type_index))
        .and_then(|ty| ty.variants.get(variant_index))
    else {
        return Ok(false);
    };
    let (mesh, current_uid) = (variant.mesh, variant.material_asset);
    let (material, uid) = match change {
        PickChange::None => return Ok(false),
        PickChange::Assign(path) => {
            if current_uid != 0 && world.material_asset_uid_of(&path) == Some(current_uid) {
                return Ok(false);
            }
            let uid = world.load_material_asset(&path)?;
            if uid == current_uid {
                return Ok(false);
            }
            (None, uid)
        }
        PickChange::Clear => source_material_of_mesh(world, mesh)
            .map(|(snapshot, uid)| (Some(snapshot), uid))
            .unwrap_or((None, 0)),
    };
    let Some(variant) = scatter_host_mut(world, field)
        .and_then(|host| host.types.get_mut(type_index))
        .and_then(|ty| ty.variants.get_mut(variant_index))
    else {
        return Ok(false);
    };
    if variant.material_asset == uid && variant.material == material {
        return Ok(false);
    }
    variant.material_asset = uid;
    variant.material = material;
    world.touch();
    Ok(true)
}

fn variant_material_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    field: usize,
    type_index: usize,
    variant_index: usize,
) {
    use crate::editor::inspector::{material_ref_pick_ui, PickChange};
    let Some(variant) = scatter_host(world, field)
        .and_then(|host| host.types.get(type_index))
        .and_then(|ty| ty.variants.get(variant_index))
    else {
        return;
    };
    let uid = variant.material_asset;
    let inline = variant.material.is_some();
    let current = world
        .material_paths
        .get(&uid)
        .map(|path| crate::scene::GesRef {
            uid,
            path: path.clone(),
        });
    // Keep the caption short in the narrow dock, with full path on hover.
    let change = ui
        .horizontal_wrapped(|ui| {
            ui.label("Материал варианта:");
            let (change, _) = material_ref_pick_ui(
                ui,
                egui::Id::new(("scatter_variant_material", field, type_index, variant_index)),
                &[crate::content_browser::AssetKind::Material],
                &world.assets,
                current.as_ref(),
                |path| crate::sg_blackboard::clip_middle(path, 22),
            );
            if (uid != 0 || inline)
                && ui
                    .small_button("По мешу")
                    .on_hover_text("Восстановить исходный материал меша")
                    .clicked()
            {
                PickChange::Clear
            } else {
                change
            }
        })
        .inner;
    if uid != 0 && current.is_none() {
        ui.colored_label(ui.visuals().error_fg_color, "Материал не найден");
    } else if uid == 0 {
        ui.label(
            egui::RichText::new(if inline {
                "Материал исходного меша"
            } else {
                "Материал поля"
            })
            .weak()
            .small(),
        );
    }
    match change_variant_material(world, field, type_index, variant_index, change) {
        Ok(true) => session.mark_dirty(),
        Ok(false) => {}
        Err(error) => session.add_toast(
            crate::toast::Kind::Error,
            format!("Не удалось изменить материал: {error}"),
        ),
    }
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

/// Виртуальный список слоёв сценового поля: [легаси-поле?] ++ слои
/// scatter-хоста — данные для сетки (без заимствований: тайлы мутируют
/// world в резолве превью).
fn layer_entries(world: &World, sel: usize) -> Vec<LayerEntry> {
    let Some(o) = world.scatter_carrier(sel) else {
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

fn scene_field_picker(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let scene = session
        .scene_index(session.active_scene())
        .map(|index| session.scenes[index].name.as_str())
        .unwrap_or(&world.scene_name);
    ui.add(egui::Label::new(format!("Сцена: {scene}")).truncate())
        .on_hover_text(scene);
    let Some(key) = session.active_scatter_key(world) else {
        return;
    };
    let Some(current) = world.scatter_carrier(key) else {
        return;
    };
    let fields = world.scene_scatter.iter().filter(|field| {
        session.scenes.is_empty()
            || session.scene_of_entity(field.owner.id) == Some(session.active_scene())
    });
    if fields.clone().take(2).count() == 2 {
        let mut picked = current.id;
        egui::ComboBox::from_id_salt("scatter_scene_field")
            .selected_text(format!("Поле: {}", current.name))
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                for field in fields {
                    ui.push_id(field.owner.id, |ui| {
                        ui.selectable_value(&mut picked, field.owner.id, field.owner.name.as_str());
                    });
                }
            });
        if picked != current.id {
            session.selected_scatter_field = Some(picked);
            session.scatter_selected.clear();
        }
    }
    // A migrated field may be disabled even after the surface it was painted
    // on is gone. Its render/brush visibility belongs to the field, not the surface.
    let key = session.active_scatter_key(world).unwrap_or(key);
    if let Some(carrier) = world.scatter_carrier_mut(key) {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(&mut carrier.enabled, "Поле включено")
                .on_hover_text("Показывать экземпляры поля и разрешить нанесение кистью")
                .changed();
            changed |= ui
                .checkbox(&mut carrier.instance.cast_shadows, "Отбрасывать тени")
                .on_hover_text("Экземпляры этого поля отбрасывают тени")
                .changed();
        });
        if changed {
            session.mark_dirty();
            world.touch();
        }
    }
}

fn scatter_host(world: &World, key: usize) -> Option<&crate::world::ScatterHost> {
    world.scatter_carrier(key)?.scatter.as_ref()
}

fn scatter_host_mut(world: &mut World, key: usize) -> Option<&mut crate::world::ScatterHost> {
    world.scatter_carrier_mut(key)?.scatter.as_mut()
}

/// Добавление слоя по выбранному мешу (пикер сетки): тип с материалом
/// источника + слой; новый слой становится единственным выделенным.
fn add_layer_from_pick(world: &mut World, session: &mut EditorSession, rel: &str) {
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
    let mut ty = crate::world::default_grass_type();
    ty.variants = vec![crate::world::ScatterVariant {
        mesh: mesh_id,
        material,
        material_asset,
    }];
    // Крупные меши размещаются реже встроенных травинок.
    ty.density = 10.0;
    ty.spacing = 0.5;
    ty.slope_max_deg = 60.0;
    add_scene_layer(world, session, ty);
}

fn add_scene_layer(world: &mut World, session: &mut EditorSession, ty: crate::world::ScatterType) {
    let key = session.ensure_active_scatter_key(world);
    let Some(carrier) = world.scatter_carrier_mut(key) else {
        return;
    };
    let grass_slot = usize::from(carrier.grass.is_some());
    let host = carrier.scatter.get_or_insert_with(Default::default);
    let idx = host.types.len();
    let layer_index = host.layers.len();
    host.types.push(ty);
    host.layers.push(crate::scene::GesScatterLayer {
        procedural_tiles: Vec::new(),
        type_index: idx,
        points: Vec::new(),
    });
    // В сетке легаси-поле травы (если есть) занимает первый виртуальный слот.
    session.scatter_selected = vec![grass_slot + layer_index];
    session.mark_dirty();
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
    let width = ui.available_width();
    egui::ScrollArea::vertical()
        .id_salt("scatter_scene_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width((width - ui.spacing().scroll.allocated_width()).max(120.0));
            panel_contents(ui, world, session, previews);
        });
}

fn panel_contents(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    scene_field_picker(ui, world, session);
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
                "Умножить масштаб стоящих инстансов (слои сцены)",
            ),
            (
                GrassMode::Attract,
                "Притяжение",
                "Прилипить инстансы к поверхности под ними (слои сцены)",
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
            egui::RichText::new("Прилипает инстансы к поверхности под ними")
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
                    .on_hover_text(
                        "Красить по геометрии, которую фильтр кисти распознал как растительность",
                    );
                ui.checkbox(&mut grass.filter_transparent, "Прозрачный")
                    .on_hover_text("Красить по поверхностям с прозрачным материалом");
            });
        });
    ui.add_space(2.0);

    let field_key = session.active_scatter_key(world);
    let entries = field_key.map_or_else(Vec::new, |key| layer_entries(world, key));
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
                add_layer_from_pick(world, session, &rel);
            }
            if ui
                .button("＋ Трава")
                .on_hover_text("Добавить слой встроенной травы в сцену")
                .clicked()
            {
                add_scene_layer(world, session, crate::world::default_grass_type());
            }
            if total == 0 {
                ui.label(
                    egui::RichText::new(
                        "Слоёв нет: выберите меш или начните рисовать встроенную траву",
                    )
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
    let Some(sel) = field_key else { return };
    let grass_present = world
        .scatter_carrier(sel)
        .is_some_and(|o| o.grass.is_some());
    let Some(&primary) = session.scatter_selected.first() else {
        return;
    };
    let Some(entry) = entries.get(primary) else {
        return;
    };
    let Some(k) = entry.layer else {
        ui.label(
            egui::RichText::new(
                "Легаси-поле: числа общие (дефолт травы). Для отдельных настроек добавьте новый слой в сцену.",
            )
            .weak()
            .small(),
        );
        return;
    };
    let points_n = scatter_host(world, sel)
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

    let mut removed_layer = false;
    // ── Сетка: варианты меша, материал, удаление слоя ──
    egui::CollapsingHeader::new("Сетка")
        .id_salt("scatter_mesh")
        .default_open(true)
        .show(ui, |ui| {
            let type_index = scatter_host(world, sel)
                .and_then(|h| h.layers.get(k))
                .map(|l| l.type_index);
            let variants_info: Vec<graphon_render::mesh::MeshId> = type_index
                .and_then(|ti| scatter_host(world, sel).and_then(|h| h.types.get(ti)))
                .map(|t| t.variants.iter().map(|v| v.mesh).collect())
                .unwrap_or_default();
            let n = variants_info.len();
            let mut remove_vi = None;
            for (vi, mesh) in variants_info.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}.", vi + 1));
                    ui.label(type_label(world, *mesh));
                    let mut weight = type_index
                        .and_then(|ti| scatter_host(world, sel).and_then(|h| h.types.get(ti)))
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
                            scatter_host_mut(world, sel).and_then(|h| h.types.get_mut(ti))
                        }) {
                            t.variant_weights.resize(t.variants.len(), 1.0);
                            t.variant_weights[vi] = weight;
                            session.mark_dirty();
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
                if let Some(ti) = type_index {
                    variant_material_ui(ui, world, session, sel, ti, vi);
                }
            }
            if let (Some(vi), Some(ti)) = (remove_vi, type_index) {
                if let Some(host) = scatter_host_mut(world, sel) {
                    if let Some(t) = host.types.get_mut(ti).filter(|t| t.variants.len() > 1) {
                        t.variants.remove(vi);
                        if vi < t.variant_weights.len() {
                            t.variant_weights.remove(vi);
                        }
                        for layer in host.layers.iter_mut().filter(|l| l.type_index == ti) {
                            for point in &mut layer.points {
                                let v = point.variant as usize;
                                if v == vi {
                                    point.variant = 0;
                                } else if v > vi {
                                    point.variant -= 1;
                                }
                            }
                        }
                        session.mark_dirty();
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
                if let Some(t) = type_index
                    .and_then(|ti| scatter_host_mut(world, sel).and_then(|h| h.types.get_mut(ti)))
                {
                    t.variants.push(crate::world::ScatterVariant {
                        mesh: mesh_id,
                        material,
                        material_asset,
                    });
                    if !t.variant_weights.is_empty() {
                        t.variant_weights.push(1.0);
                    }
                    session.mark_dirty();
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
            // Удаляем тип только после его последнего слоя.
            if ui
                .button("－ Удалить слой")
                .on_hover_text("Удалить активный слой сцены")
                .clicked()
            {
                if let Some(host) = scatter_host_mut(world, sel) {
                    let removed = host.layers.remove(k).type_index;
                    if removed < host.types.len()
                        && !host.layers.iter().any(|l| l.type_index == removed)
                    {
                        host.types.remove(removed);
                        for layer in &mut host.layers {
                            if layer.type_index > removed {
                                layer.type_index -= 1;
                            }
                        }
                    }
                }
                if let Some(carrier) = world.scatter_carrier_mut(sel) {
                    if carrier
                        .scatter
                        .as_ref()
                        .is_some_and(|host| host.layers.is_empty())
                    {
                        carrier.scatter = None;
                    }
                }
                removed_layer = true;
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
                session.mark_dirty();
                world.touch();
            }
        });
    ui.add_space(2.0);

    if removed_layer {
        return;
    }
    let mut type_changed = false;
    // ── Рисование: плотность/шаг/масштаб типа ──
    egui::CollapsingHeader::new("Рисование")
        .id_salt("scatter_paint")
        .default_open(true)
        .show(ui, |ui| {
            // Слайдеры типа: короткий заем (варианты/материал выше —
            // свой заем, чтобы не держать мутабельный).
            let Some(ty) = scatter_host_mut(world, sel).and_then(|h| {
                let ti = h.layers.get(k).map(|l| l.type_index)?;
                h.types.get_mut(ti)
            }) else {
                return;
            };
            type_changed |= ui
                .add(egui::Slider::new(&mut ty.density, 0.0..=500.0).text("Плотность, шт/м²"))
                .changed();
            type_changed |= ui
                .add(egui::Slider::new(&mut ty.spacing, 0.02..=3.0).text("Шаг, м"))
                .changed();
            ui.horizontal(|ui| {
                type_changed |= ui
                    .add(egui::Slider::new(&mut ty.scale_min, 0.1..=5.0).text("Масштаб от"))
                    .changed();
                type_changed |= ui
                    .add(egui::Slider::new(&mut ty.scale_max, 0.1..=5.0).text("до"))
                    .changed();
            });

            // ── Расширенные: фоллофф кисти (порт brushCenter/EdgeScale) ──
            egui::CollapsingHeader::new("Расширенные")
                .id_salt("scatter_falloff")
                .default_open(false)
                .show(ui, |ui| {
                    type_changed |= ui
                        .add(
                            egui::Slider::new(&mut ty.brush_center_scale, 0.1..=3.0)
                                .text("Масштаб в центре"),
                        )
                        .changed();
                    type_changed |= ui
                        .add(
                            egui::Slider::new(&mut ty.brush_edge_scale, 0.1..=3.0)
                                .text("Масштаб на краю"),
                        )
                        .changed();
                    type_changed |= ui
                        .add(
                            egui::Slider::new(&mut ty.brush_scale_exp, 0.1..=4.0)
                                .text("Экспонента"),
                        )
                        .changed();
                    type_changed |= ui
                        .add(
                            egui::Slider::new(&mut ty.rand_scale_offset, 0.0..=1.0)
                                .text("Случайный разброс ±"),
                        )
                        .changed();
                });
        });
    ui.add_space(2.0);

    // ── Размещение: z-offset, ориентация, поворот, наклон ──
    egui::CollapsingHeader::new("Размещение")
        .id_salt("scatter_place")
        .default_open(true)
        .show(ui, |ui| {
            let Some(ty) = scatter_host_mut(world, sel).and_then(|h| {
                let ti = h.layers.get(k).map(|l| l.type_index)?;
                h.types.get_mut(ti)
            }) else {
                return;
            };
            // Z-offset (UE Z Offset): мировой сдвиг по высоте, детерминированный
            // per-point lerp в extract — правка двигает стоящие инстансы.
            ui.horizontal(|ui| {
                ui.label("Z Offset, м");
                type_changed |= ui
                    .add(
                        egui::DragValue::new(&mut ty.z_offset_min)
                            .speed(0.05)
                            .range(-5.0..=5.0)
                            .prefix("Мин. "),
                    )
                    .changed();
                type_changed |= ui
                    .add(
                        egui::DragValue::new(&mut ty.z_offset_max)
                            .speed(0.05)
                            .range(-5.0..=5.0)
                            .prefix("Макс. "),
                    )
                    .changed();
            });
            type_changed |= ui
                .checkbox(&mut ty.align_to_normal, "Ориентировать по нормали")
                .changed();
            type_changed |= ui
                .add(egui::Slider::new(&mut ty.slope_max_deg, 0.0..=90.0).text("Макс. наклон, °"))
                .changed();
            type_changed |= ui
                .add(egui::Slider::new(&mut ty.slope_min_deg, 0.0..=90.0).text("Мин. наклон, °"))
                .changed();

            // ── Поворот (порт initialRotation/randomRotation) ──
            egui::CollapsingHeader::new("Поворот")
                .id_salt("scatter_rotation")
                .default_open(false)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Начальный °");
                        for a in ty.rot_init.iter_mut() {
                            type_changed |= ui.add(egui::DragValue::new(a).speed(1.0)).changed();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Разброс ±°");
                        for a in ty.rot_range.iter_mut() {
                            type_changed |= ui.add(egui::DragValue::new(a).speed(1.0)).changed();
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
            let Some(ty) = scatter_host_mut(world, sel).and_then(|h| {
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
                    type_changed = true;
                    ty.noise_texture = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    };
                    // Путь сменился — кэш декода больше не тот.
                    session.scatter_noise_cache.clear();
                }
                if ty.noise_texture.is_some() && ui.button("✕").clicked() {
                    type_changed = true;
                    ty.noise_texture = None;
                    session.scatter_noise_cache.clear();
                }
            });
            if ty.noise_texture.is_some() {
                type_changed |= ui
                    .add(egui::Slider::new(&mut ty.noise_tile, 1.0..=100.0).text("Тайл, м"))
                    .changed();
                type_changed |= ui
                    .add(egui::Slider::new(&mut ty.noise_min, 0.0..=3.0).text("Множитель от"))
                    .changed();
                type_changed |= ui
                    .add(egui::Slider::new(&mut ty.noise_max, 0.0..=3.0).text("до"))
                    .changed();
            } else {
                ui.label(
                    egui::RichText::new("Путь пуст — маска выключена")
                        .weak()
                        .small(),
                );
            }
        });
    ui.add_space(2.0);

    if type_changed {
        session.mark_dirty();
        world.touch();
    }

    // Procedural GPU tiles share scene-owned scatter layers, presets and scene
    // save/load. Edits operate on one compact tile descriptor, not grass
    // InstanceSnapshots. Each committed edit is undoable.
    egui::CollapsingHeader::new("GPU — процедурные тайлы")
        .id_salt("scatter_procedural_tiles")
        .default_open(true)
        .show(ui, |ui| {
            let Some(host) = scatter_host(world, sel) else {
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
                let origin = session
                    .selected
                    .and_then(|i| world.instances.get(i))
                    .map_or(glam::Vec3::ZERO, |o| o.instance.transform.w_axis.truncate());
                let type_index = host.layers[k].type_index;
                let kind = host.types.get(type_index);
                let width = kind.map_or(8.0, |ty| ty.noise_tile.max(1.0));
                let candidates = kind.map_or(100u32, |ty| {
                    (ty.density.max(0.0) * width * width)
                        .round()
                        .clamp(1.0, u32::MAX as f32) as u32
                });
                let mut id = crate::scene::derived_id(
                    world.scatter_carrier(sel).expect("active scene field").id,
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
                if let Some(target) =
                    scatter_host_mut(world, sel).and_then(|host| host.layers.get_mut(k))
                {
                    target.procedural_tiles = after.clone();
                }
                session.push_scatter_procedural_tiles(sel, k, before, after);
                world.touch();
            }
            ui.label(
                egui::RichText::new(
                    "Тайлы сохраняются в сцене. Undo/Redo изменяет только описания GPU.\n\
                Точки кисти принадлежат сцене независимо от тайлов.",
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
    let can_fill = world.scatter_carrier(sel).is_some_and(|o| o.enabled)
        && session
            .selected
            .and_then(|i| world.instances.get(i))
            .is_some_and(|o| o.enabled);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(can_fill, egui::Button::new("Залить объект"))
            .on_disabled_hover_text(
                "Выделите объект, по поверхности которого нужно распределить экземпляры",
            )
            .on_hover_text("Расселить по поверхности меша объекта (детерминированно)")
            .clicked()
        {
            fill_layer(session, world, sel, k);
        }
        if ui
            .add_enabled(can_fill, egui::Button::new("Re-roll"))
            .on_disabled_hover_text("Сначала выделите поверхность для заливки")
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
            let before = scatter_host(world, sel)
                .and_then(|h| h.layers.get(k))
                .map(|l| l.points.clone())
                .unwrap_or_default();
            if !before.is_empty() {
                if let Some(l) = scatter_host_mut(world, sel).and_then(|h| h.layers.get_mut(k)) {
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

    struct PanelHarness {
        ctx: egui::Context,
        world: World,
        session: EditorSession,
        previews: PreviewStore,
        scale: f32,
        now: f64,
    }

    impl PanelHarness {
        fn new(docked: bool, scale: f32) -> Self {
            let scene = crate::scene::SceneData::demo();
            let world = World::from_scene(&scene);
            let mut session = test_session();
            session.open_scene_scatter();
            session.scatter_window_docked = docked;
            session.reset_scenes("scenes/demo.ges".into(), &scene, &world);
            Self {
                ctx: egui::Context::default(),
                world,
                session,
                previews: Default::default(),
                scale,
                now: 0.0,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
            self.now += 0.1;
            let screen =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0) / self.scale);
            let mut raw = egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(self.now),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(self.scale);
            let mut output = self.ctx.run_ui(raw, |ui| {
                if self.session.scatter_window_docked {
                    docked_ui(ui, &mut self.world, &mut self.session, &self.previews);
                } else {
                    float_ui(ui, &mut self.world, &mut self.session, &self.previews);
                }
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|s| {
                    let egui::epaint::Shape::Text(t) = &s.shape else {
                        return None;
                    };
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    (s.clip_rect
                        .intersect(screen)
                        .expand(1.0)
                        .contains_rect(rect))
                    .then(|| (t.galley.job.text.clone(), rect))
                })
                .collect()
        }

        /// Test only text inside the actual screen and clip. Wheel through the real dock
        /// or window instead of accepting shapes outside a truncated panel.
        fn settled_labels(&mut self) -> Vec<(String, egui::Rect)> {
            // New content changes the scrollbar and window bounds. Wheel also animates
            // the offset on subsequent frames; a click must not chase a moving label.
            for _ in 0..8 {
                self.frame(vec![]);
            }
            self.frame(vec![])
        }

        fn reveal(&mut self, target: &str) -> egui::Pos2 {
            let mut labels = self.settled_labels();
            for direction in [-1.0, 1.0] {
                for _ in 0..22 {
                    if let Some((_, rect)) = labels.iter().find(|(t, _)| t.contains(target)) {
                        return rect.center();
                    }
                    let pointer = labels
                        .iter()
                        .find(|(t, _)| t != WIN_SCATTER)
                        .expect("visible scatter body")
                        .1
                        .center();
                    self.frame(vec![egui::Event::PointerMoved(pointer)]);
                    self.frame(vec![egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, direction * 112.0),
                        modifiers: egui::Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                    }]);
                    labels = self.settled_labels();
                }
            }
            panic!(
                "inaccessible {target}, dock={}, scale={}: {labels:?}",
                self.session.scatter_window_docked, self.scale
            );
        }

        fn click(&mut self, label: &str) {
            let mut pos = self.reveal(label);
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            // Re-read the on-screen position after hover. UI interaction is routed
            // using the prior frame's widget rects in egui.
            pos = self.reveal(label);
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.frame(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
        }
    }

    #[test]
    fn scatter_window_visible_headless_both_variants() {
        for docked in [true, false] {
            for scale in [1.0, 2.0] {
                let mut h = PanelHarness::new(docked, scale);
                let object_count = h.world.instances.len();
                for _ in 0..4 {
                    h.frame(vec![]);
                }
                h.reveal("Сцена:");
                h.reveal("Слоёв нет");
                assert!(h.session.selected.is_none());
                assert!(h.world.scene_scatter.is_empty());
                assert!(
                    !h.session.is_dirty(),
                    "opening the tool must not edit the scene"
                );
                h.click("＋ Трава");
                let key = h
                    .session
                    .active_scatter_key(&h.world)
                    .expect("created scene field");
                assert_eq!(scatter_host(&h.world, key).unwrap().layers.len(), 1);
                h.click("Поле включено");
                assert!(
                    !h.world.scatter_carrier(key).unwrap().enabled,
                    "enabled click, dock={docked}, scale={scale}"
                );
                h.click("Поле включено");
                h.click("Отбрасывать тени");
                assert!(
                    !h.world.scatter_carrier(key).unwrap().instance.cast_shadows,
                    "shadow click, dock={docked}, scale={scale}"
                );
                assert!(h.session.is_dirty());
                assert!(h.session.selected.is_none());
                assert_eq!(h.world.instances.len(), object_count);
                assert!(h
                    .world
                    .instances
                    .iter()
                    .all(|o| o.grass.is_none() && o.scatter.is_none()));
                for needle in [
                    "Нанесение",
                    "Статичные сетки",
                    "Растительность",
                    "Сетка",
                    "Материал варианта:",
                    "Плотность, шт/м²",
                    "Размещение",
                    "Маска шума",
                    "GPU — процедурные тайлы",
                    "Залить объект",
                    "Очистить слой",
                    "Точек в слое",
                ] {
                    h.reveal(needle);
                }
            }
        }
    }

    #[test]
    fn variant_material_change_preserves_points_and_other_variants() {
        use crate::editor::inspector::PickChange;
        let mut h = PanelHarness::new(true, 1.0);
        add_scene_layer(
            &mut h.world,
            &mut h.session,
            crate::world::default_grass_type(),
        );
        let key = h.session.active_scatter_key(&h.world).unwrap();
        let points = vec![
            crate::scene::GesGrassPoint {
                pos: [0., 0., 0.],
                normal: [0., 1., 0.],
                scale: 1.,
                variant: 0,
            },
            crate::scene::GesGrassPoint {
                pos: [1., 0., 0.],
                normal: [0., 1., 0.],
                scale: 1.,
                variant: 1,
            },
        ];
        {
            let host = scatter_host_mut(&mut h.world, key).unwrap();
            let second = host.types[0].variants[0].clone();
            host.types[0].variants.push(second);
            host.types[0].variant_weights = vec![0.3, 0.7];
            host.layers[0].points = points.clone();
        }
        let temp = std::env::temp_dir().join(format!(
            "graphon-scatter-material-{}",
            crate::scene::new_scene_id()
        ));
        std::fs::create_dir(&temp).unwrap();
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Temp(temp.clone());
        let file = temp.join("variant.gmat");
        let mut mat = crate::graphon_material::GraphonMaterial::new("scatter test");
        mat.albedo = [0.2, 0.4, 0.6];
        std::fs::write(&file, mat.to_gmat_string().unwrap()).unwrap();
        let path = file.to_string_lossy().into_owned();
        assert!(
            change_variant_material(&mut h.world, key, 0, 1, PickChange::Assign(path.clone()))
                .unwrap()
        );
        let host = scatter_host(&h.world, key).unwrap();
        let uid = host.types[0].variants[1].material_asset;
        assert_ne!(uid, 0);
        assert_eq!(host.types[0].variants[0].material_asset, 0);
        assert_eq!(host.layers[0].points, points);
        assert_eq!(host.types[0].variant_weights, vec![0.3, 0.7]);
        let snapshot = h.world.extract(1.0, 55.0, 0.1, 200.0);
        assert!(snapshot
            .instances
            .iter()
            .any(|i| i.material.material_asset == uid
                && i.material.albedo == glam::Vec3::new(0.2, 0.4, 0.6)));
        let fields = crate::scene::SceneData::authored_scatter_fields(&h.world);
        let authored = fields[0].owner.scatter.as_ref().unwrap();
        assert_eq!(authored.layers[0].points, points);
        assert_eq!(
            authored.types[0].variants[1]
                .material
                .as_ref()
                .unwrap()
                .material
                .as_deref(),
            h.world.material_paths.get(&uid).map(String::as_str)
        );
        assert!(
            !change_variant_material(&mut h.world, key, 0, 1, PickChange::Assign(path)).unwrap()
        );
        assert!(change_variant_material(
            &mut h.world,
            key,
            0,
            1,
            PickChange::Assign(temp.join("missing.gmat").to_string_lossy().into_owned())
        )
        .is_err());
        assert_eq!(
            scatter_host(&h.world, key).unwrap().types[0].variants[1].material_asset,
            uid
        );
        assert!(change_variant_material(&mut h.world, key, 0, 1, PickChange::Clear).unwrap());
        let host = scatter_host(&h.world, key).unwrap();
        assert_eq!(host.types[0].variants[1].material_asset, 0);
        assert_eq!(host.layers[0].points, points);
    }

    #[test]
    fn palette_field_picker_is_scoped_to_active_scene() {
        let mut h = PanelHarness::new(true, 1.0);
        let first = h.session.ensure_active_scatter_key(&mut h.world);
        h.world.scatter_carrier_mut(first).unwrap().name = "Участок A".into();
        let second = h.world.new_scatter_field();
        let field = h.world.scatter_carrier_mut(second).unwrap();
        field.name = "Участок Б".into();
        h.session.register_scene_entities(&[field.id]);
        let other = h.world.new_scatter_field();
        let excluded = h.world.scatter_carrier_mut(other).unwrap();
        excluded.name = "Соседняя сцена".into();
        h.session.push_scene(
            "other.ges".into(),
            crate::scene::SceneData::demo(),
            vec![excluded.id],
        );
        for _ in 0..4 {
            h.frame(vec![]);
        }
        h.click("Поле: Участок A");
        let labels = h.frame(vec![]);
        assert!(!labels.iter().any(|(t, _)| t == "Соседняя сцена"));
        h.click("Участок Б");
        assert_eq!(h.session.active_scatter_key(&h.world), Some(second));
        assert!(h.session.selected.is_none());
        assert!(
            !h.session.is_dirty(),
            "switching palettes is not a scene edit"
        );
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
