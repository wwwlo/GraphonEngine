//! Панель «Иерархия» (этап 10b): World Outliner как в Unreal Engine —
//! приколотая справа панель с деревом объектов, поиск, прикрепление/
//! открепление drag&drop, футер с кнопками спавна (переехали из плавающего
//! окна «Объекты»).
//!
//! Иконка-переключатель в правом верхнем углу видна всегда (панель открыта
//! или нет) — клик тогглит панель.
//!
//! Дерево строится по `WorldObject.parent` (стабильные id, этап 14a;
//! неизвестный родитель и циклы — корень, как в recompute_hierarchy).
//! Выбор общий с кликом по вьюпорту (`session.selected`).

#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};

use egui::{vec2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::editor::{EditorSession, WIN_OUTLINER};
use crate::theme::{ACCENT, GHOST, NODE_COLOR};
use crate::world::{EntitySlot, World};

// ─── Палитра (согласована с content_browser) ─────────────────────────────

const ROW_H: f32 = 20.0;
const INDENT: f32 = 14.0;

/// Состояние панели «Иерархия» (живёт в EditorSession).
#[derive(Default)]
pub struct Outliner {
    /// Панель показана (Ctrl+H / иконка в правом верхнем углу).
    pub open: bool,
    /// Прикреплена правым доком (этап 29); false — плавающее окно.
    pub docked: bool,
    /// Фильтр по подстроке имени.
    search: String,
    /// Фильтр по слою (ПР2): None — все слои; Some(i) — только объекты
    /// слоя i (строка и поддерево скрыты, как при несовпадении поиска).
    layer_filter: Option<u8>,
    /// Фильтр по тегу: None — все; Some(t) — только объекты с тегом
    /// (семантика префиксов: «ai.enemy» показывает и «ai.enemy.ranged»).
    /// Как и слой, режет строку целиком, поддерево за ней тоже скрыто.
    tag_filter: Option<String>,
    /// Раскрытые узлы (по имени; при активном фильтре дерево раскрыто).
    expanded: HashSet<String>,
    /// Цель дропа текущего драга: индекс наведённой строки (кадр от panel_ui).
    drop_target: Option<u64>,
}

impl Outliner {
    /// Панель открыта и прикреплена по умолчанию — преемник всегда
    /// видимого окна «Объекты».
    pub fn new() -> Self {
        Self {
            open: true,
            docked: true,
            ..Default::default()
        }
    }

    /// Строка поиска — снапшот настроек редактора (этап 27).
    pub fn search_str(&self) -> &str {
        &self.search
    }

    /// Задать поиск (восстановление настроек, этап 27).
    pub fn set_search_str(&mut self, s: String) {
        self.search = s;
    }

    /// Раскрытые узлы дерева — сортированный список (HashSet сам по себе
    /// даёт случайный порядок; сортировка держит YAML настроек стабильным).
    pub fn expanded_vec(&self) -> Vec<String> {
        let mut v: Vec<String> = self.expanded.iter().cloned().collect();
        v.sort();
        v
    }

    /// Восстановить раскрытые узлы дерева (этап 27).
    pub fn set_expanded_vec(&mut self, v: Vec<String>) {
        self.expanded = v.into_iter().collect();
    }
}

/// Классификация меша для иконки строки.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MeshKind {
    Plane,
    Cube,
    Sphere,
    File,
}

fn mesh_kind(mesh: &str) -> MeshKind {
    match mesh {
        "plane" => MeshKind::Plane,
        "cube" => MeshKind::Cube,
        "sphere" => MeshKind::Sphere,
        _ => MeshKind::File,
    }
}

/// Узел дерева аутлайнера: объект, пустышка (этап 20), камера (35c — лист)
/// и листья этапа 39 — свет/эмиттер/частицы/декаль (вкладываются под
/// объект/пустышку). Узел «Мир» (глобальные настройки) — вне дерева,
/// постоянная первая строка.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum OutNode {
    Object(usize),
    Group(usize),
    Camera(usize),
    Light(usize),
    Emitter(usize),
    Particles(usize),
    Decal(usize),
    PostVolume(usize),
    FogVolume(usize),
}

impl OutNode {
    /// Лист иерархии: не может быть целью дропа (родителем — только
    /// объект/пустышка, репарент-валидация мира). Живёт только в тестах.
    #[cfg(test)]
    fn is_leaf(self) -> bool {
        matches!(
            self,
            OutNode::Camera(_)
                | OutNode::Light(_)
                | OutNode::Emitter(_)
                | OutNode::Particles(_)
                | OutNode::Decal(_)
                | OutNode::PostVolume(_)
                | OutNode::FogVolume(_)
        )
    }
}

/// Плоский список узлов дерева (объекты, затем пустышки).
struct FlatNode {
    node: OutNode,
    id: u64,
    parent: Option<u64>,
}

/// Структура дерева: корни + дети по индексу плоского списка. Родство по
/// стабильному id (этап 14a); сам себе родитель и цикл — корень (как в
/// recompute_hierarchy). Чистая функция — тесты гоняют её без UI.
fn build_tree(nodes: &[FlatNode]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let n = nodes.len();
    let mut index_by_id: HashMap<u64, usize> = HashMap::with_capacity(n);
    for (i, nd) in nodes.iter().enumerate() {
        index_by_id.entry(nd.id).or_insert(i);
    }
    let mut parent_of: Vec<Option<usize>> = nodes
        .iter()
        .enumerate()
        .map(|(i, nd)| {
            nd.parent
                .and_then(|p| index_by_id.get(&p).copied())
                .filter(|&pi| pi != i)
        })
        .collect();
    // Слом циклов: все УЧАСТНИКИ цикла становятся корнями (семантика
    // recompute_hierarchy). Обход по снимку — порядок не влияет.
    {
        let original = parent_of.clone();
        for i in 0..n {
            let mut visited = vec![false; n];
            visited[i] = true;
            let mut cur = original[i];
            let mut cyclic = false;
            while let Some(p) = cur {
                if visited[p] {
                    cyclic = true;
                    break;
                }
                visited[p] = true;
                cur = original[p];
            }
            if cyclic {
                parent_of[i] = None;
            }
        }
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for (i, &p) in parent_of.iter().enumerate() {
        match p {
            Some(p) => children[p].push(i),
            None => roots.push(i),
        }
    }
    (roots, children)
}

/// Видимость строки при фильтре: имя содержит подстроку (без регистра).
fn matches_filter(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

/// Фильтр по тегу: у объекта есть тег под запросом — точный или дочерний
/// (иерархическая семантика, граница по точке: «ai.enemy» ≠ «ai.enemy2»).
fn matches_tag_filter(tags: &[String], want: &str) -> bool {
    tags.iter().any(|t| crate::project::tag_matches(want, t, true))
}

/// Порядок видимых строк дерева в порядке отрисовки: DFS по корням сцен с
/// теми же тремя фильтрами, что в `draw_node` (слой, поиск, свёрнутость —
/// свёрнутое/отфильтрованное поддерево в список не попадает). Shift-клик
/// выделяет диапазон этого списка от якоря до кликнутого узла.
fn visible_order(
    world: &World,
    session: &EditorSession,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    roots: &[usize],
    scene_handles: &[u32],
    query: &str,
    searching: bool,
) -> Vec<u64> {
    let mut out = Vec::new();
    for &handle in scene_handles {
        for &r in roots {
            if session.scene_of_entity(flat[r].id) == Some(handle) {
                collect_visible(world, session, flat, children, r, query, searching, &mut out);
            }
        }
    }
    out
}

/// DFS-обход одного узла для [`visible_order`]: повторяет условия
/// раннего выхода `draw_node` (слой → поиск → запись id → рекурсия,
/// только если узел раскрыт).
fn collect_visible(
    world: &World,
    session: &EditorSession,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    fi: usize,
    query: &str,
    searching: bool,
    out: &mut Vec<u64>,
) {
    let node = flat[fi].node;
    if let (OutNode::Object(idx), Some(want)) = (node, session.outliner.layer_filter) {
        if world.instances[idx].layer != want {
            return;
        }
    }
    // Фильтр по тегу режет ВСЕ виды сущностей (теги несут и огни, и
    // камеры, и пустышки — поиск по id, как у entity_name_of).
    if let Some(want) = session.outliner.tag_filter.as_deref() {
        if !world
            .tags_of(flat[fi].id)
            .map_or(false, |tags| matches_tag_filter(tags, want))
        {
            return;
        }
    }
    let name = node_name(world, flat[fi].id);
    if !matches_filter(&name, query) {
        return;
    }
    out.push(flat[fi].id);
    if searching || session.outliner.expanded.contains(&name) {
        for &c in &children[fi] {
            collect_visible(world, session, flat, children, c, query, searching, out);
        }
    }
}

// ─── Отрисовка ───────────────────────────────────────────────────────────

const OUTLINER_SPEC: crate::editor::windows::DockSpec = crate::editor::windows::DockSpec {
    panel_id: "outliner_panel",
    side: crate::editor::windows::DockSide::Right,
    panel_default: 250.0,
    panel_min: 160.0,
    win_width: 300.0,
    win_size: Some([300.0, 420.0]),
    win_pos: Some([950.0, 200.0]),
    collapsible: false,
    pin: Some(("pin_outliner_float", "Прикрепить «Иерархию»")),
};

/// Кадр «Иерархии» из док-блока (этап 29): правый док, вызывается ДО любых
/// Areas. None — панель не прикреплена (или закрыта) и здесь не рисуется.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    crate::editor::docked_window_ui(
        &OUTLINER_SPEC,
        ui,
        session.outliner.open,
        session.outliner.docked,
        |ui| body_ui(ui, world, session),
    )
}

/// Плавающее окно «Иерархия» (этап 29) — из плавающей секции, после Areas.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_OUTLINER);
    let out = crate::editor::floating_window_ui(
        &OUTLINER_SPEC,
        ui,
        session.outliner.open,
        session.outliner.docked,
        WIN_OUTLINER,
        saved,
        |ui| body_ui(ui, world, session),
    );
    if let Some(rect) = out.shown {
        session.capture_float_rect(WIN_OUTLINER, rect);
    }
    session.outliner.open = out.open;
    if out.pin_dock_clicked {
        session.outliner.docked = true;
    }
}

fn body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(WIN_OUTLINER).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Место под угловую иконку-переключатель и пин открепления
            // (рисуются поверх; в доке — шире).
            ui.add_space(if session.outliner.docked { 52.0 } else { 26.0 });
            ui.small(format!("{} об.", world.instances.len()));
        });
    });
    ui.add(
        egui::TextEdit::singleline(&mut session.outliner.search)
            .desired_width(ui.available_width())
            .hint_text("Фильтр…"),
    );
    // Фильтр-чип слоя (ПР2): «Все слои» или конкретный слой проекта.
    // Чужой слой скрывает строку и поддерево (как несовпадение поиска).
    ui.horizontal(|ui| {
        let mut current = session
            .outliner
            .layer_filter
            .map(|l| l as usize + 1)
            .unwrap_or(0);
        let label = if current == 0 {
            "Слой: все".to_string()
        } else {
            format!("Слой: {}", world.project.layer_label(current - 1))
        };
        egui::ComboBox::from_id_salt("outliner_layer_filter")
            .selected_text(label)
            .width(110.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut current, 0, "Все слои");
                for i in 0..crate::project::LAYER_COUNT {
                    ui.selectable_value(&mut current, i + 1, world.project.layer_label(i));
                }
            });
        session.outliner.layer_filter = if current == 0 {
            None
        } else {
            Some((current - 1) as u8)
        };
        // Фильтр-чип тега: «Все теги» или тег словаря (+системные —
        // player/viewmodel зашиты в код, в словаре могут отсутствовать).
        // Семантика префиксов: «ai.enemy» показывает и «ai.enemy.ranged».
        let mut cur_tag = session.outliner.tag_filter.clone().unwrap_or_default();
        let tag_label = if cur_tag.is_empty() {
            "Тег: все".to_string()
        } else {
            format!("Тег: {cur_tag}")
        };
        egui::ComboBox::from_id_salt("outliner_tag_filter")
            .selected_text(tag_label)
            .width(110.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cur_tag, String::new(), "Все теги");
                for t in &world.project.tags {
                    ui.selectable_value(&mut cur_tag, t.clone(), t.as_str());
                }
                for t in crate::world::SYSTEM_TAGS {
                    ui.selectable_value(&mut cur_tag, t.to_string(), t);
                }
            });
        session.outliner.tag_filter = if cur_tag.is_empty() {
            None
        } else {
            Some(cur_tag)
        };
    });
    ui.separator();

    // Футер кнопок — нижняя полоса панели (резервируется ДО дерева,
    // иначе ScrollArea выталкивает его за нижний край).
    egui::Panel::bottom("outliner_footer").show(ui, |ui| {
        ui.horizontal(|ui| {
            // Прицел спавна — центр вьюпорта (физ. px; add_* лучат через
            // точку экрана, размер берут из browser.win_px).
            let (w, h) = session.browser.win_px;
            let viewport_px = (w.max(2.0) * 0.5, h.max(2.0) * 0.5);
            if ui.button("＋Куб").clicked() {
                session.add_object(world, viewport_px, "cube");
            }
            if ui.button("＋Сфера").clicked() {
                session.add_object(world, viewport_px, "sphere");
            }
            if ui.button("＋Пол").clicked() {
                session.add_object(world, viewport_px, "plane");
            }
            // Пустышка (этап 20): transform-only носитель детей.
            if ui
                .button("＋Пустышка")
                .on_hover_text("Узел-группа: несёт детей, ничего не рисует")
                .clicked()
            {
                session.add_group(world, viewport_px);
            }
            // Камера (этап 21): игровая камера — Play рендерит из неё.
            if ui
                .button("＋Камера")
                .on_hover_text("Игровая камера: поза, проекция, поведение Play")
                .clicked()
            {
                session.add_camera(world, viewport_px);
            }
            // Свет и декаль (этап 24c): под прицелом, одна undo.
            if ui
                .button("＋Свет")
                .on_hover_text("Точечный огонь под прицелом, 1.8 м над землёй")
                .clicked()
            {
                session.add_light(world, viewport_px);
            }
            // Прожектор (36c): тот же спавн с конусом по умолчанию.
            if ui
                .button("＋Прожектор")
                .on_hover_text("Прожектор под прицелом: конус света")
                .clicked()
            {
                session.add_spot_light(world, viewport_px);
            }
            if ui
                .button("＋Декаль")
                .on_hover_text("Пятно на земле под прицелом")
                .clicked()
            {
                session.add_decal(world, viewport_px);
            }
            // Локальные вольюмы: пост (оверрайды пост-параметров) и туман
            // (сфера с цветным свечением).
            if ui
                .button("＋Пост-вольюм")
                .on_hover_text("Зона локального пост-процесса под прицелом")
                .clicked()
            {
                session.add_post_volume(world, viewport_px);
            }
            if ui
                .button("＋Туман")
                .on_hover_text("Сфера локального тумана с цветным свечением")
                .clicked()
            {
                session.add_fog_volume(world, viewport_px);
            }
            // Частицы (этап 17): «умный костёр» по умолчанию.
            if ui
                .button("＋Частицы")
                .on_hover_text("Партикл-система под прицелом")
                .clicked()
            {
                session.spawn_particles_at(
                    world,
                    viewport_px,
                    (w.max(1.0) as u32, h.max(1.0) as u32),
                );
            }
            // Звук (этап 11d): пинг по умолчанию (буфер меняется в инспекторе).
            if ui
                .button("＋Звук")
                .on_hover_text("Эмиттер звука (ping) под прицелом")
                .clicked()
            {
                session.spawn_emitter_at(
                    world,
                    viewport_px,
                    (w.max(1.0) as u32, h.max(1.0) as u32),
                    "procedural:ping",
                    "Пинг",
                );
            }
            // Тот же импорт, что в Content Browser: glTF/GLB/.blend
            // копируются в assets/ и попадают в библиотеки мира.
            if ui
                .button("📂 Импорт")
                .on_hover_text("Импорт мешей (glTF, blend) в ассеты")
                .clicked()
            {
                crate::content_browser::import_dialog(world, session);
            }
        });
        ui.horizontal(|ui| {
            // Фрустумы камер (35d) — как в Unity Scene view.
            ui.checkbox(&mut session.show_camera_frustums, "Фрустумы камер");
            let has_sel = session.selected.is_some()
                || session.selected_group.is_some()
                || session.selected_camera.is_some()
                || session.selected_light.is_some()
                || session.selected_emitter.is_some()
                || session.selected_particles.is_some()
                || session.selected_decal.is_some();
            if ui
                .add_enabled(has_sel, egui::Button::new("⧉ Дубль"))
                .on_disabled_hover_text("нет выделения")
                .clicked()
            {
                session.duplicate_selected(world);
            }
            if ui
                .add_enabled(has_sel, egui::Button::new("🗑 Удалить"))
                .on_disabled_hover_text("нет выделения")
                .clicked()
            {
                session.delete_selected(world);
            }
        });
    });

    // Единый плоский список: объекты, затем пустышки (этап 20).
    let mut flat: Vec<FlatNode> = world
        .instances
        .iter()
        .map(|o| FlatNode {
            node: OutNode::Object(0),
            id: o.id,
            parent: o.parent,
        })
        .collect();
    for i in 0..world.instances.len() {
        flat[i].node = OutNode::Object(i);
    }
    for (i, g) in world.groups.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::Group(i),
            id: g.id,
            parent: g.parent,
        });
    }
    // Камеры (35c): в общем дереве под родителями (лист иерархии).
    for (i, c) in world.cameras.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::Camera(i),
            id: c.id,
            parent: c.parent,
        });
    }
    // Листья этапа 39: свет/эмиттеры/частицы/декали — под родителями.
    for (i, l) in world.lights.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::Light(i),
            id: l.id,
            parent: l.parent,
        });
    }
    for (i, e) in world.emitters.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::Emitter(i),
            id: e.id,
            parent: e.parent,
        });
    }
    for (i, pn) in world.particles.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::Particles(i),
            id: pn.id,
            parent: pn.parent,
        });
    }
    for (i, d) in world.decals.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::Decal(i),
            id: d.id,
            parent: d.parent,
        });
    }
    for (i, v) in world.post_volumes.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::PostVolume(i),
            id: v.id,
            parent: v.parent,
        });
    }
    for (i, v) in world.fog_volume_nodes.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::FogVolume(i),
            id: v.id,
            parent: v.parent,
        });
    }
    let (roots, children) = build_tree(&flat);
    let query = session.outliner.search.trim().to_lowercase();
    let searching = !query.is_empty();

    // Вкладки сцен (мультисцена, МС-4): имя + точка грязного; клик —
    // активировать, ✕ — закрыть (последнюю не закрыть). Активная подсвечена.
    let scenes_info: Vec<(u32, String, bool, bool)> = session
        .scenes
        .iter()
        .map(|sc| {
            (
                sc.handle,
                sc.name.clone(),
                sc.dirty,
                sc.handle == session.active_scene,
            )
        })
        .collect();
    if !scenes_info.is_empty() {
        ui.horizontal_wrapped(|ui| {
            let can_close = scenes_info.len() > 1;
            for (handle, name, dirty, active) in &scenes_info {
                let label = if *dirty {
                    format!("{name} ●")
                } else {
                    name.clone()
                };
                let tab = ui
                    .selectable_label(*active, egui::RichText::new(label).strong())
                    .on_hover_text("Активная сцена: её мир-настройки и сюда идут новые сущности");
                if tab.clicked() {
                    session.set_active_scene(*handle);
                }
                if ui
                    .add_enabled(can_close, egui::Button::new("✕").small())
                    .on_hover_text("Закрыть сцену (сущности выйдут из мира)")
                    .clicked()
                {
                    session.close_scene(world, *handle);
                }
            }
        });
        ui.separator();
    }

    // Порядок видимых строк для Shift-диапазона (DFS с фильтрами draw_node).
    let scene_handles: Vec<u32> = scenes_info.iter().map(|s| s.0).collect();
    let visible = visible_order(
        world,
        session,
        &flat,
        &children,
        &roots,
        &scene_handles,
        &query,
        searching,
    );

    egui::CentralPanel::no_frame().show(ui, |ui| {
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                // Секции дерева по сценам (МС-4): «Мир» — под активной.
                for (handle, _name, _dirty, active) in &scenes_info {
                    if *active {
                        draw_world_node(ui, session);
                    }
                    for &r in &roots {
                        if session.scene_of_entity(flat[r].id) == Some(*handle) {
                            draw_node(
                                ui,
                                world,
                                session,
                                &flat,
                                &children,
                                &visible,
                                r,
                                0,
                                &query,
                                searching,
                            );
                        }
                    }
                }
                // Пустое место под деревом: клик — снять выделение.
                // (Дроп сюда = открепление: строка-источник получает
                // drag_stopped с drop_target = None и зовёт set_parent(None).)
                let resp = ui.allocate_response(vec2(ui.available_width(), 48.0), Sense::click());
                if resp.clicked() {
                    session.clear_entity_selection();
                    session.extra_selected.clear();
                }
            });
    });
}

/// Строка «Мир» (этап 39): выбор — якорь на глобальные настройки.
fn draw_world_node(ui: &mut egui::Ui, session: &mut EditorSession) {
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        let (ic, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
        paint_world_icon(ui.painter(), ic);
        let label = ui
            .selectable_label(session.world_selected(), "Мир")
            .on_hover_text("Глобальные настройки сцены: солнце, ambient, звук");
        if label.clicked() {
            session.select_world();
        }
    });
}

/// Рекурсивная строка узла: треугольник раскрытия, иконка типа, имя,
/// драг/дроп и контекстное меню.
fn draw_node(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    order: &[u64],
    fi: usize,
    depth: usize,
    query: &str,
    searching: bool,
) {
    let node = flat[fi].node;
    // Фильтр по слою (ПР2): объект не на выбранном слое — строка и
    // поддерево скрыты (как при несовпадении поиска).
    if let (OutNode::Object(idx), Some(want)) = (node, session.outliner.layer_filter) {
        if world.instances[idx].layer != want {
            return;
        }
    }
    // Фильтр по тегу: объекта без тега (и без дочернего) — та же скрытость.
    // Фильтр по тегу режет ВСЕ виды сущностей (теги несут и огни, и
    // камеры, и пустышки — поиск по id, как у entity_name_of).
    if let Some(want) = session.outliner.tag_filter.as_deref() {
        if !world
            .tags_of(flat[fi].id)
            .map_or(false, |tags| matches_tag_filter(tags, want))
        {
            return;
        }
    }
    // Локальные копии: дальше мир заимствуется мутабельно.
    // kind — Some только у мешей (иконка формы); у листьев — своя иконка.
    // Имя — из node_name (тот же источник, что у фильтра visible_order).
    let name = node_name(world, flat[fi].id);
    let (kind, selected, id) = match node {
        OutNode::Object(idx) => {
            let o = &world.instances[idx];
            (
                Some(mesh_kind(world.meshes.name_of(o.instance.mesh))),
                session.selected == Some(idx) || session.extra_selected.contains(&o.id),
                o.id,
            )
        }
        OutNode::Group(gi) => {
            let g = &world.groups[gi];
            (
                None,
                session.selected_group == Some(gi) || session.extra_selected.contains(&g.id),
                g.id,
            )
        }
        OutNode::Camera(ci) => {
            let c = &world.cameras[ci];
            (
                None,
                session.selected_camera == Some(ci) || session.extra_selected.contains(&c.id),
                c.id,
            )
        }
        OutNode::Light(li) => {
            let l = &world.lights[li];
            (
                None,
                session.selected_light == Some(li) || session.extra_selected.contains(&l.id),
                l.id,
            )
        }
        OutNode::Emitter(ei) => {
            let e = &world.emitters[ei];
            (
                None,
                session.selected_emitter == Some(ei) || session.extra_selected.contains(&e.id),
                e.id,
            )
        }
        OutNode::Particles(pi) => {
            let p = &world.particles[pi];
            (
                None,
                session.selected_particles == Some(pi) || session.extra_selected.contains(&p.id),
                p.id,
            )
        }
        OutNode::Decal(di) => {
            let d = &world.decals[di];
            (
                None,
                session.selected_decal == Some(di) || session.extra_selected.contains(&d.id),
                d.id,
            )
        }
        OutNode::PostVolume(vi) => {
            let v = &world.post_volumes[vi];
            (
                None,
                session.selected_post_volume == Some(vi) || session.extra_selected.contains(&v.id),
                v.id,
            )
        }
        OutNode::FogVolume(vi) => {
            let v = &world.fog_volume_nodes[vi];
            (
                None,
                session.selected_fog_volume == Some(vi) || session.extra_selected.contains(&v.id),
                v.id,
            )
        }
    };
    let has_children = !children[fi].is_empty();
    let expanded = searching || session.outliner.expanded.contains(&name);
    if !matches_filter(&name, query) {
        return;
    }

    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * INDENT);
        // Треугольник раскрытия (клик — только при наличии детей).
        let (tri, tri_resp) = ui.allocate_exact_size(vec2(12.0, ROW_H), Sense::click());
        if has_children {
            paint_triangle(ui.painter(), tri, expanded);
            if tri_resp.clicked() {
                if !session.outliner.expanded.remove(&name) {
                    session.outliner.expanded.insert(name.clone());
                }
            }
        }
        // Иконка: тип меша, камера (35c), лист этапа 39 или пустышка.
        let (ic, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
        match node {
            OutNode::Camera(_) => {
                let c = ic.center();
                ui.painter().rect_filled(
                    Rect::from_center_size(c, vec2(9.0, 7.0)),
                    1.5,
                    egui::Color32::from_rgb(0xc8, 0xcb, 0xd0),
                );
                ui.painter()
                    .circle_filled(c + vec2(6.5, 0.0), 2.5, NODE_COLOR);
            }
            OutNode::Light(_) => paint_light_icon(ui.painter(), ic),
            OutNode::Emitter(_) => paint_emitter_icon(ui.painter(), ic),
            OutNode::Particles(_) => paint_particles_icon(ui.painter(), ic),
            OutNode::Decal(_) => paint_decal_icon(ui.painter(), ic),
            OutNode::PostVolume(_) => {
                // Зона: квадрат с волной (как значок во вьюпорте).
                let c = ic.center();
                let stroke = Stroke::new(1.5, egui::Color32::from_rgb(0xe0, 0x7c, 0xc8));
                ui.painter().rect_stroke(
                    Rect::from_center_size(c, vec2(9.0, 9.0)),
                    1.5,
                    stroke,
                    StrokeKind::Inside,
                );
                ui.painter()
                    .line_segment([c + vec2(-3.0, 1.0), c + vec2(3.0, -1.0)], stroke);
            }
            OutNode::FogVolume(_) => {
                // Сфера тумана: полупрозрачный круг в ободке.
                let c = ic.center();
                let col = egui::Color32::from_rgb(0x9e, 0xc4, 0xe8);
                ui.painter().circle_filled(c, 4.5, col.gamma_multiply(0.35));
                ui.painter().circle_stroke(c, 4.5, Stroke::new(1.5, col));
            }
            _ => match kind {
                Some(k) => paint_kind(ui.painter(), ic, k),
                None => {
                    let c = ic.center();
                    ui.painter().circle_stroke(
                        c,
                        4.0,
                        Stroke::new(1.5, egui::Color32::from_rgb(0xc8, 0xcb, 0xd0)),
                    );
                }
            },
        }
        // Строка выбора. Мультивыделение: Ctrl — тогл одного узла, Shift —
        // диапазон от якоря по видимым строкам (order); без модификаторов —
        // новый якорь, мультиселект сбрасывается.
        let label = ui.selectable_label(selected, &name);
        if label.clicked() {
            let ctrl = ui.input(|i| i.modifiers.ctrl);
            let shift = ui.input(|i| i.modifiers.shift);
            if shift {
                session.select_range_to(world, order, id);
            } else if ctrl {
                session.toggle_extra_id(world, id);
            } else {
                session.select_entity_slot(match node {
                    OutNode::Object(i) => EntitySlot::Object(i),
                    OutNode::Group(i) => EntitySlot::Group(i),
                    OutNode::Camera(i) => EntitySlot::Camera(i),
                    OutNode::Light(i) => EntitySlot::Light(i),
                    OutNode::Emitter(i) => EntitySlot::Emitter(i),
                    OutNode::Particles(i) => EntitySlot::Particles(i),
                    OutNode::Decal(i) => EntitySlot::Decal(i),
                    OutNode::PostVolume(i) => EntitySlot::PostVolume(i),
                    OutNode::FogVolume(i) => EntitySlot::FogVolume(i),
                });
                session.extra_selected.clear();
            }
        }
        // Бейдж префаб-инстанса (14b): ромб перед именем связи.
        if world.link_of(id).is_some() {
            ui.label(egui::RichText::new("◈").color(ACCENT).small())
                .on_hover_text("сущность префаб-инстанса");
        }
        // Кнопки камеры (35c): ▶ — активная в Play (Main Camera), 👁 —
        // смотреть через камеру (вьюпорт Edit-режима).
        if let OutNode::Camera(ci) = node {
            let active = world.cameras[ci].active;
            if ui
                .selectable_label(active, "▶")
                .on_hover_text("Активная камера Play (Main Camera)")
                .clicked()
            {
                world.set_active_camera(if active { None } else { Some(ci) });
            }
            let viewed = world.view_camera == Some(world.cameras[ci].id);
            if ui
                .selectable_label(viewed, "👁")
                .on_hover_text("Смотреть через камеру (навигация редактора выключит)")
                .clicked()
            {
                world.view_camera = if viewed {
                    None
                } else {
                    Some(world.cameras[ci].id)
                };
            }
        }
        // Глаз видимости (этап 24c, только объекты): клик — toggle
        // enabled, undo одной командой (глаз дублируется чекбоксом
        // «Видимость» в «Параметрах»).
        if let OutNode::Object(idx) = node {
            let (eye, eye_resp) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::click());
            let visible = world.instances[idx].enabled;
            paint_eye(ui.painter(), eye, visible, eye_resp.hovered());
            if eye_resp.clicked() {
                let slot = crate::world::EntitySlot::Object(idx);
                let before_v = world.get_entity(slot);
                world.instances[idx].enabled = !visible;
                world.touch();
                if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                    session.push_entity_edit(world, slot, b, a);
                }
            }
        }
        row_drag_and_menu(ui, world, session, node, id, &label);
    });

    if expanded {
        for &c in &children[fi] {
            draw_node(
                ui,
                world,
                session,
                flat,
                children,
                order,
                c,
                depth + 1,
                query,
                searching,
            );
        }
    }
}

/// Драг строки (груз = узел), подсветка цели дропа, дроп и меню.
/// Источник и цель — объект ИЛИ пустышка (этап 20).
fn row_drag_and_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    node: OutNode,
    id: u64,
    label: &egui::Response,
) {
    if label.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), node);
        session.outliner.drop_target = None;
    }

    let dragging = egui::DragAndDrop::payload::<OutNode>(ui.ctx()).map(|arc| *arc);
    if let Some(dragged) = dragging {
        // Цель дропа — только структурные узлы: листья (камера, свет,
        // звук, частицы, декаль) родителями быть не могут (39).
        let can_host = matches!(node, OutNode::Object(_) | OutNode::Group(_));
        if dragged != node && can_host && label.hovered() {
            // Единственная наведённая строка становится целью дропа.
            session.outliner.drop_target = Some(id);
            ui.painter().rect_stroke(
                label.rect,
                2.0,
                Stroke::new(2.0, ACCENT),
                StrokeKind::Inside,
            );
        }
        // Release обрабатывает СТРОКА-ИСТОЧНИК (egui держит жест на ней):
        // цель — последняя наведённая строка; мимо строк — корень.
        if dragged == node && label.drag_stopped() {
            let target = session.outliner.drop_target.take();
            egui::DragAndDrop::clear_payload(ui.ctx());
            let reparent = |world: &mut World, src: OutNode, parent: Option<u64>| {
                let res = match src {
                    OutNode::Object(i) => world.set_parent(i, parent),
                    OutNode::Group(i) => world.set_parent_group(i, parent),
                    OutNode::Camera(i) => world.set_parent_camera(i, parent),
                    OutNode::Light(i) => world.set_parent_light(i, parent),
                    OutNode::Emitter(i) => world.set_parent_emitter(i, parent),
                    OutNode::Particles(i) => world.set_parent_particles(i, parent),
                    OutNode::Decal(i) => world.set_parent_decal(i, parent),
                    OutNode::PostVolume(i) => world.set_parent_post_volume(i, parent),
        OutNode::FogVolume(i) => world.set_parent_fog_volume(i, parent),
                };
                let ok = res.is_ok();
                if let Err(e) = res {
                    log::warn!("{e}");
                }
                ok
            };
            match target {
                Some(tid) if tid != id => {
                    let target_name = node_name(world, tid);
                    let dragged_name = node_name(world, id);
                    if reparent(world, dragged, Some(tid)) {
                        log::info!("«{dragged_name}» прикреплён к «{target_name}»");
                    }
                }
                _ => {
                    // Дроп мимо строк — открепление; совпадение с самим
                    // собой — просто отмена жеста.
                    if target.is_none() {
                        let dragged_name = node_name(world, id);
                        if reparent(world, dragged, None) {
                            log::info!("«{dragged_name}» откреплён в корень");
                        }
                    }
                }
            }
        }
    }

    label.context_menu(|ui| {
        let name = node_name(world, id);
        ui.label(egui::RichText::new(format!("«{name}»")).weak());
        ui.separator();
        // Сущность префаб-инстанса (14b): прикрепления запрещены (структуру
        // шаблона не переприкрепляешь), вместо них — операции префаба.
        if let Some(link) = world.link_of(id) {
            ui.label(egui::RichText::new("◈ префаб-инстанс").weak());
            if ui.button("Вернуть ноду из префаба").clicked() {
                let slot = world.slot_of(match node {
                    OutNode::Object(_) => crate::world::EntityId::Object(id),
                    OutNode::Group(_) => crate::world::EntityId::Group(id),
                    OutNode::Camera(_) => crate::world::EntityId::Camera(id),
                    OutNode::Light(_) => crate::world::EntityId::Light(id),
                    OutNode::Emitter(_) => crate::world::EntityId::Emitter(id),
                    OutNode::Particles(_) => crate::world::EntityId::Particles(id),
                    OutNode::Decal(_) => crate::world::EntityId::Decal(id),
                    OutNode::PostVolume(_) => crate::world::EntityId::PostVolume(id),
                    OutNode::FogVolume(_) => crate::world::EntityId::FogVolume(id),
                });
                if let Some(slot) = slot {
                    session.revert_entity(world, slot);
                }
                ui.close();
            }
            if ui.button("Применить инстанс к префабу").clicked() {
                let instance = world.instance_index(link.instance_id);
                if let Some(instance) = instance {
                    session.apply_instance(world, instance);
                }
                ui.close();
            }
            if ui.button("Удалить инстанс целиком").clicked() {
                let instance = world.instance_index(link.instance_id);
                if let Some(instance) = instance {
                    session.delete_instance(world, instance);
                }
                ui.close();
            }
            return;
        }
        // Цель «прикрепить» — любое выделение (объект или пустышка).
        let sel_id = match (session.selected, session.selected_group) {
            (Some(i), _) if i < world.instances.len() => Some(world.instances[i].id),
            (None, Some(g)) if g < world.groups.len() => Some(world.groups[g].id),
            _ => None,
        };
        // Камера (35c): активная в Play и просмотр — темой меню.
        if let OutNode::Camera(ci) = node {
            let mut active = world.cameras[ci].active;
            let mut viewed = world.view_camera == Some(world.cameras[ci].id);
            if ui.checkbox(&mut active, "Активная в Play").changed() {
                world.set_active_camera(if active { Some(ci) } else { None });
            }
            if ui.checkbox(&mut viewed, "Смотреть через камеру").changed() {
                world.view_camera = if viewed { Some(id) } else { None };
            }
            ui.separator();
        }
        let parent_now = match node {
            OutNode::Object(i) => world.instances[i].parent,
            OutNode::Group(i) => world.groups[i].parent,
            OutNode::Camera(i) => world.cameras[i].parent,
            OutNode::Light(i) => world.lights[i].parent,
            OutNode::Emitter(i) => world.emitters[i].parent,
            OutNode::Particles(i) => world.particles[i].parent,
            OutNode::Decal(i) => world.decals[i].parent,
            OutNode::PostVolume(i) => world.post_volumes[i].parent,
            OutNode::FogVolume(i) => world.fog_volume_nodes[i].parent,
        };
        if ui
            .add_enabled(
                sel_id.is_some() && sel_id != Some(id),
                egui::Button::new("Прикрепить к выделенному"),
            )
            .clicked()
        {
            if reparent_node(world, node, sel_id) {
                log::info!("«{name}» прикреплён к выделенному");
            }
            ui.close();
        }
        if ui
            .add_enabled(
                parent_now.is_some(),
                egui::Button::new("Открепить (в корень)"),
            )
            .clicked()
        {
            if reparent_node(world, node, None) {
                log::info!("«{name}» откреплён в корень");
            }
            ui.close();
        }
    });
}

/// Имя узла по id (любая сущность) — для логов и меню.
fn node_name(world: &World, id: u64) -> String {
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .map(|o| o.name.clone())
        .or_else(|| {
            world
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.name.clone())
        })
        .or_else(|| {
            world
                .cameras
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone())
        })
        .or_else(|| {
            world
                .lights
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.name.clone())
        })
        .or_else(|| {
            world
                .emitters
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.name.clone())
        })
        .or_else(|| {
            world
                .particles
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
        })
        .or_else(|| {
            world
                .decals
                .iter()
                .find(|d| d.id == id)
                .map(|_| format!("Декаль {id}"))
        })
        .or_else(|| {
            world
                .post_volumes
                .iter()
                .find(|v| v.id == id)
                .map(|v| v.name.clone())
        })
        .or_else(|| {
            world
                .fog_volume_nodes
                .iter()
                .find(|v| v.id == id)
                .map(|v| v.name.clone())
        })
        .unwrap_or_else(|| format!("id {id}"))
}

/// Прикрепить узел к родителю-id (или в корень) по его виду.
fn reparent_node(world: &mut World, src: OutNode, parent: Option<u64>) -> bool {
    let res = match src {
        OutNode::Object(i) => world.set_parent(i, parent),
        OutNode::Group(i) => world.set_parent_group(i, parent),
        OutNode::Camera(i) => world.set_parent_camera(i, parent),
        OutNode::Light(i) => world.set_parent_light(i, parent),
        OutNode::Emitter(i) => world.set_parent_emitter(i, parent),
        OutNode::Particles(i) => world.set_parent_particles(i, parent),
        OutNode::Decal(i) => world.set_parent_decal(i, parent),
        OutNode::PostVolume(i) => world.set_parent_post_volume(i, parent),
        OutNode::FogVolume(i) => world.set_parent_fog_volume(i, parent),
    };
    if let Err(e) = res {
        log::warn!("{e}");
        return false;
    }
    true
}

/// Дроп на пустое место убран отдельным обработчиком: строка-источник
/// получает drag_stopped в любом случае (egui держит жест на ней) и при
/// drop_target = None открепляет объект в корень.

// ─── Иконки (рисование, как в content_browser) ───────────────────────────

fn paint_triangle(p: &egui::Painter, rect: Rect, open: bool) {
    let c = rect.center();
    let pts: Vec<Pos2> = if open {
        vec![
            egui::pos2(c.x - 4.0, c.y - 2.5),
            egui::pos2(c.x + 4.0, c.y - 2.5),
            egui::pos2(c.x, c.y + 3.5),
        ]
    } else {
        vec![
            egui::pos2(c.x - 2.5, c.y - 4.0),
            egui::pos2(c.x + 3.5, c.y),
            egui::pos2(c.x - 2.5, c.y + 4.0),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, GHOST, Stroke::NONE));
}

/// Мини-иконка иерархии (вкладка «Иерархии» на правой рельсе, rails.rs):
/// корень + два потомка на линиях-связях.
pub(crate) fn paint_hierarchy_icon(p: &egui::Painter, rect: Rect, active: bool) {
    let c = |x: f32, y: f32| egui::pos2(rect.left() + x, rect.top() + y);
    let color = if active { ACCENT } else { GHOST };
    p.add(egui::Shape::line_segment(
        [c(11.0, 9.0), c(11.0, 12.0)],
        Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c(6.0, 12.0), c(16.0, 12.0)],
        Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c(6.0, 12.0), c(6.0, 13.5)],
        Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c(16.0, 12.0), c(16.0, 13.5)],
        Stroke::new(1.5, color),
    ));
    p.rect_filled(
        Rect::from_center_size(c(11.0, 6.0), Vec2::splat(6.0)),
        1.0,
        color,
    );
    p.rect_filled(
        Rect::from_center_size(c(6.0, 16.0), Vec2::splat(5.0)),
        1.0,
        color,
    );
    p.rect_filled(
        Rect::from_center_size(c(16.0, 16.0), Vec2::splat(5.0)),
        1.0,
        color,
    );
}

/// Иконка типа меша в строке дерева.
/// Глаз видимости (этап 24c): открытый — объект рисуется, перечёркнутый
/// и тусклый — скрыт. Ховер подсвечивает.
fn paint_eye(p: &egui::Painter, rect: Rect, visible: bool, hovered: bool) {
    let c = rect.center();
    // Ховер — самый яркий; открытый глаз читается средним серым, скрытый —
    // тусклым нарочно, но не ниже 3:1 (состояние «не видно» тоже заметно).
    let color = if hovered {
        crate::theme::TEXT_STRONG
    } else if visible {
        egui::Color32::from_rgb(0x9a, 0xa0, 0xa8)
    } else {
        crate::theme::ICON_FAINT
    };
    // Контур глаза — миндалевидный силуэт из двух дуг: упрощение —
    // окружность + зрачок; скрытый перечёркивается диагональю.
    p.circle_stroke(c, 5.0, Stroke::new(1.3, color));
    if visible {
        p.circle_filled(c, 2.0, color);
    } else {
        p.line_segment(
            [
                egui::pos2(c.x - 5.0, c.y + 4.0),
                egui::pos2(c.x + 5.0, c.y - 4.0),
            ],
            Stroke::new(1.3, color),
        );
    }
}

/// Иконка узла «Мир» (39): круг с меридианом — глобальные настройки сцены.
fn paint_world_icon(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let color = crate::theme::ICON_WORLD;
    p.circle_stroke(c, 5.5, Stroke::new(1.4, color));
    p.add(egui::Shape::line_segment(
        [egui::pos2(c.x - 5.5, c.y), egui::pos2(c.x + 5.5, c.y)],
        Stroke::new(1.1, color),
    ));
    p.add(egui::Shape::line_segment(
        [egui::pos2(c.x, c.y - 5.5), egui::pos2(c.x, c.y + 5.5)],
        Stroke::new(1.1, color),
    ));
}

/// Иконка света (26/39): жёлтая точка с четырьмя лучами.
fn paint_light_icon(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let color = crate::theme::ICON_LIGHT;
    p.circle_filled(c, 2.2, color);
    for (dx, dy) in [(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)] {
        p.add(egui::Shape::line_segment(
            [
                egui::pos2(c.x + dx * 3.4, c.y + dy * 3.4),
                egui::pos2(c.x + dx * 5.8, c.y + dy * 5.8),
            ],
            Stroke::new(1.2, color),
        ));
    }
}

/// Иконка эмиттера звука (39): треугольник-динамик с дугой.
fn paint_emitter_icon(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let color = egui::Color32::from_rgb(0x9a, 0xd0, 0x9a);
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 5.0, c.y - 2.0),
            egui::pos2(c.x - 1.0, c.y - 2.0),
            egui::pos2(c.x + 2.0, c.y - 5.0),
            egui::pos2(c.x + 2.0, c.y + 5.0),
            egui::pos2(c.x - 1.0, c.y + 2.0),
            egui::pos2(c.x - 5.0, c.y + 2.0),
        ],
        color,
        Stroke::NONE,
    ));
    p.add(egui::Shape::line_segment(
        [
            egui::pos2(c.x + 4.5, c.y - 3.0),
            egui::pos2(c.x + 4.5, c.y + 3.0),
        ],
        Stroke::new(1.2, color),
    ));
}

/// Иконка частиц (39): три точки-искры.
fn paint_particles_icon(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let color = egui::Color32::from_rgb(0xe8, 0xa0, 0x60);
    p.circle_filled(c + vec2(-3.0, 2.5), 1.8, color);
    p.circle_filled(c + vec2(3.0, 2.0), 1.4, color);
    p.circle_filled(c + vec2(0.0, -3.0), 1.6, color);
}

/// Иконка декали (39): лежащий ромб-пятно.
fn paint_decal_icon(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x, c.y - 3.5),
            egui::pos2(c.x + 5.5, c.y),
            egui::pos2(c.x, c.y + 3.5),
            egui::pos2(c.x - 5.5, c.y),
        ],
        egui::Color32::from_rgb(0xc8, 0xa0, 0xd0),
        Stroke::NONE,
    ));
}

fn paint_kind(p: &egui::Painter, rect: Rect, kind: MeshKind) {
    let c = rect.center();
    match kind {
        // Плоскость: лежащий ромб.
        MeshKind::Plane => p.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(c.x, c.y - 3.0),
                egui::pos2(c.x + 5.0, c.y),
                egui::pos2(c.x, c.y + 3.0),
                egui::pos2(c.x - 5.0, c.y),
            ],
            NODE_COLOR,
            Stroke::NONE,
        )),
        // Куб: квадрат.
        MeshKind::Cube => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(8.0)), 1.0, NODE_COLOR)
        }
        // Сфера: круг.
        MeshKind::Sphere => p.circle_filled(c, 4.5, NODE_COLOR),
        // Файл: светлый документ.
        MeshKind::File => p.rect_filled(
            Rect::from_center_size(c, vec2(7.0, 9.0)),
            1.0,
            Color32::from_rgb(0xe8, 0xe8, 0xe4),
        ),
    };
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(name: &str, id: u64, parent: Option<u64>) -> crate::world::WorldObject {
        use crate::world::MeshInstance;
        use graphon_render::mesh::MeshId;
        use graphon_render::snapshot::MaterialSnapshot;
        let t = glam::Mat4::IDENTITY;
        crate::world::WorldObject {
            id,
            name: name.to_string(),
            parent,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: t,
            physics: None,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: MeshId::CUBE,
                transform: t,
                prev_transform: t,
                material: MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        }
    }

    /// Плоский список раскладывается в дерево: дети под родителями, корни
    /// в порядке следования.
    #[test]
    fn build_tree_groups_children() {
        let objs = vec![
            obj("Пол", 1, None),
            obj("Родитель", 2, None),
            obj("Ребёнок", 3, Some(2)),
            obj("Внук", 4, Some(3)),
            obj("Сирота", 5, Some(999)),
        ];
        let nodes: Vec<FlatNode> = objs
            .iter()
            .map(|o| FlatNode {
                node: OutNode::Object(0),
                id: o.id,
                parent: o.parent,
            })
            .collect();
        let (roots, children) = build_tree(&nodes);
        assert_eq!(roots, vec![0, 1, 4], "сирота — корень");
        assert_eq!(children[1], vec![2]);
        assert_eq!(children[2], vec![3]);
        assert!(children[0].is_empty());
    }

    /// Сам себе родитель и цикл A→B→A — корни (без паник и вечно висящих
    /// узлов).
    #[test]
    fn build_tree_breaks_cycles() {
        let objs = vec![
            obj("A", 1, Some(1)), // сам себе родитель
            obj("B", 2, Some(3)), // цикл B→C→B
            obj("C", 3, Some(2)),
            obj("D", 4, None),
        ];
        // Оба участника цикла B→C→B становятся корнями (как в recompute).
        let nodes: Vec<FlatNode> = objs
            .iter()
            .map(|o| FlatNode {
                node: OutNode::Object(0),
                id: o.id,
                parent: o.parent,
            })
            .collect();
        let (roots, children) = build_tree(&nodes);
        assert_eq!(roots, vec![0, 1, 2, 3]);
        assert!(children.iter().all(|c| c.is_empty()));
    }

    /// Переименование не ломает дерево: родство по id, не по имени.
    #[test]
    fn build_tree_survives_renames() {
        let mut objs = vec![obj("Родитель", 1, None), obj("Ребёнок", 2, Some(1))];
        objs[0].name = "Другое имя".into();
        let nodes: Vec<FlatNode> = objs
            .iter()
            .map(|o| FlatNode {
                node: OutNode::Object(0),
                id: o.id,
                parent: o.parent,
            })
            .collect();
        let (roots, children) = build_tree(&nodes);
        assert_eq!(roots, vec![0]);
        assert_eq!(children[0], vec![1]);
    }

    /// Фильтр: подстрока без учёта регистра; пустой фильтр пропускает всех.
    #[test]
    fn filter_matches_substring() {
        assert!(matches_filter("Глиняный куб", ""));
        assert!(matches_filter("Глиняный куб", "куб"));
        assert!(matches_filter("ГЛИНЯНЫЙ КУБ", "глин"));
        assert!(!matches_filter("Синяя сфера", "куб"));
    }

    /// Листья (39) строятся в дереве как дети: свет под объектом виден,
    /// сирота — в корнях; листья помечены is_leaf (не цель дропа).
    #[test]
    fn build_tree_includes_leaves() {
        let nodes = vec![
            FlatNode {
                node: OutNode::Object(0),
                id: 1,
                parent: None,
            },
            FlatNode {
                node: OutNode::Light(0),
                id: 2,
                parent: Some(1),
            },
            FlatNode {
                node: OutNode::Emitter(0),
                id: 3,
                parent: Some(999),
            },
            FlatNode {
                node: OutNode::Decal(0),
                id: 4,
                parent: Some(1),
            },
        ];
        let (roots, children) = build_tree(&nodes);
        assert_eq!(roots, vec![0, 2], "сирота-эмиттер — корень");
        assert_eq!(children[0], vec![1, 3], "свет и декаль под объектом");
        assert!(OutNode::Light(0).is_leaf() && OutNode::Decal(0).is_leaf());
        assert!(!OutNode::Object(0).is_leaf() && !OutNode::Group(0).is_leaf());
    }

    /// Страж (egui-layout-guard), оба варианта пары — док и плавающее
    /// окно. Мультисцена (МС-4): вкладки обеих сцен над деревом, узел
    /// «Мир» и корневой объект активной сцены — в кадре. Плавающий
    /// вариант прогреваем кадром (первый прогон — sizing-пасс).
    #[test]
    fn scene_tabs_visible_headless_both_variants() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.outliner.open = true;
            session.outliner.docked = docked;
            // Вторая сцена набора — вкладки должны показать обе.
            let mut second = crate::scene::SceneData::empty();
            second.name = "Сцена B".into();
            session.push_scene("b.ges".into(), second, vec![424_242]);
            let ctx = egui::Context::default();
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        super::body_ui(ui, &mut world, &mut session);
                    });
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            for needle in ["Демо-сцена фазы 1", "Сцена B", "Мир", "Тег: все"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
            // Корень демо-сцены (объект) в кадре — дерево не пустое.
            assert!(
                texts.iter().any(|t| t.contains("Пол") || t.contains("Глиняный")),
                "док={docked}: объекты дерева не видны: {texts:?}"
            );
        }
    }

    /// Порядок видимых строк для Shift-диапазона: DFS с вложенностью
    /// (свёрнутый корень прячет поддерево), фильтр поиска режет
    /// несовпавшие поддеревья, фильтр слоя скрывает чужие слои.
    #[test]
    fn visible_order_dfs_collapse_layer_search() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let ids: Vec<u64> = world.instances.iter().map(|o| o.id).collect();
        let names: Vec<String> = world.instances.iter().map(|o| o.name.clone()).collect();
        assert!(ids.len() >= 5, "в демо достаточно объектов");
        // Цепочка 0 → 1 → 2, остальные — корни; у объекта 3 свой слой.
        world.set_parent(1, Some(ids[0]));
        world.set_parent(2, Some(ids[1]));
        world.instances[3].layer = 7;

        let mut flat: Vec<FlatNode> = world
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| FlatNode {
                node: OutNode::Object(i),
                id: o.id,
                parent: o.parent,
            })
            .collect();
        let (mut roots, children) = build_tree(&flat);
        let handles = vec![crate::editor::test_session().active_scene()];

        // Всё раскрыто: DFS даёт ids в исходном порядке (дети 1,2 внутри 0).
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        assert_eq!(order, ids, "DFS раскрытого дерева = порядок instances");

        // Свёрнутый корень 0 (его имени нет в expanded): 1 и 2 пропадают.
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names[1..].iter().cloned());
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        let mut expect: Vec<u64> = ids.clone();
        expect.retain(|id| *id != ids[1] && *id != ids[2]);
        assert_eq!(order, expect, "свёрнутое поддерево не в списке");

        // Поиск: несовпавшие узлы и их поддеревья скрыты; searching раскрывает.
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        let q = names[4].to_lowercase();
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, &q, true);
        assert_eq!(order, vec![ids[4]], "только совпавший узел");

        // Фильтр слоя: чужой слой скрывает узел ЦЕЛИКОМ (поддерево тоже).
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        session.outliner.layer_filter = Some(7);
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        assert_eq!(order, vec![ids[3]], "только объект слоя 7");

        // Фильтр тега: «ai.enemy» видит и дочерний «ai.enemy.ranged»
        // (иерархическая семантика), «ai.enemy2» — не матчится.
        world.instances[4].tags = vec!["ai.enemy.ranged".into()];
        world.instances[0].tags = vec!["player".into()];
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        session.outliner.tag_filter = Some("ai.enemy".into());
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        assert_eq!(order, vec![ids[4]], "префикс захватил дочерний тег");

        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        session.outliner.tag_filter = Some("ai.enemy2".into());
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        assert!(
            order.is_empty(),
            "граница по точке: ai.enemy2 не матчится: {order:?}"
        );

        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        session.outliner.tag_filter = Some("player".into());
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        assert_eq!(order, vec![ids[0]], "системный тег фильтрует");

        // Свет с тегом проходит фильтр — теги на всех видах сущностей.
        // Берём огонь демо-сцены: чужой id регистр сцены отсечёт
        // (scene_of_entity — свет в списке не появится).
        world.lights[0].tags = vec!["boss".into()];
        let light_id = world.lights[0].id;
        flat.push(FlatNode {
            node: OutNode::Light(0),
            id: light_id,
            parent: None,
        });
        roots.push(flat.len() - 1);
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(names.iter().cloned());
        session.outliner.tag_filter = Some("boss".into());
        let order =
            visible_order(&world, &session, &flat, &children, &roots, &handles, "", false);
        assert_eq!(order, vec![light_id], "фильтр видит свет с тегом");
    }

    /// Классификация мешей для иконок: процедурные по имени, остальное —
    /// файл.
    #[test]
    fn mesh_kind_by_name() {
        assert_eq!(mesh_kind("plane"), MeshKind::Plane);
        assert_eq!(mesh_kind("cube"), MeshKind::Cube);
        assert_eq!(mesh_kind("sphere"), MeshKind::Sphere);
        assert_eq!(
            mesh_kind("file:assets/meshes/crystal.gltf#Crystal"),
            MeshKind::File
        );
    }
}
