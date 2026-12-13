//! Панель «Иерархия» (этап 10b): World Outliner как в Unreal Engine —
//! приколотая справа панель с деревом объектов, поиск, прикрепление/
//! открепление drag&drop, футер с кнопками спавна (переехали из плавающего
//! окна «Объекты»).
//!
//! Иконка-переключатель в правом верхнем углу видна всегда (панель открыта
//! или нет) — клик тоглит панель.
//!
//! Дерево строится по `WorldObject.parent` (стабильные id, этап 14a;
//! неизвестный родитель и циклы — корень, как в recompute_hierarchy).
//! Выбор общий с кликом по вьюпорту (`session.selected`).
//!
//! Расширения: переименование по F2/двойному клику (undo одной правкой),
//! раскрытие по id (переименование больше не схлопывает ветки), глаз
//! видимости для всех типов (объекты — in-scene `enabled` с undo, прочие —
//! редакторская видимость мира), замок (выделение/драг/удаление нельзя),
//! D&D мультиселектом одной undo-записью, двойной клик — F-фокус камеры,
//! изоляция выделения (solo), автопрокрутка к выделенному.
//! Канвас .gui — объект в дереве (кнопка canvas в ленте, носитель SceneCanvas);
//! редактируется в инспекторе выделенного.

#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};

use egui::{vec2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::editor::{EditorSession, WIN_OUTLINER};
use crate::theme::{ACCENT, GHOST, NODE_COLOR};
use crate::world::{EntitySlot, EntityValue, World};

// ─── Палитра (согласована с content_browser) ─────────────────────────────

const ROW_H: f32 = 20.0;
const INDENT: f32 = 14.0;

/// Зона дропа в строке (v2): верхняя треть — вставка НАД (соседом),
/// средняя — ребёнком цели, нижняя — ПОД.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DropMode {
    Above,
    Into,
    Below,
}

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
    /// Только сущности в frustum текущей камеры вьюпорта и их предки.
    camera_visible_only: bool,
    /// Раскрытые узлы (по СТАБИЛЬНОМУ id сущности; исторический формат —
    /// по имени, мигрировал на id, чтобы переименование не схлопывало
    /// ветки и одноимённые узлы не шарили состояние).
    expanded: HashSet<u64>,
    /// Цель дропа текущего драга: id наведённой строки.
    drop_target: Option<u64>,
    /// Зона дропа в наведённой строке (v2: над/под = рядом, середина —
    /// ребёнком).
    drop_mode: Option<DropMode>,
    /// Инлайн-переименование: id редактируемой строки (F2/двойной клик).
    renaming: Option<u64>,
    /// Буфер строки переименования.
    rename_buf: String,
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

    /// Раскрытые узлы дерева — сортированный список id (HashSet сам по себе
    /// даёт случайный порядок; сортировка держит YAML настроек стабильным).
    pub fn expanded_vec(&self) -> Vec<u64> {
        let mut v: Vec<u64> = self.expanded.iter().copied().collect();
        v.sort_unstable();
        v
    }

    /// Восстановить раскрытые узлы дерева (этап 27).
    pub fn set_expanded_vec(&mut self, v: Vec<u64>) {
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
    ReflectionProbe(usize),
}

impl OutNode {
    /// Слот сущности (индекс пула тот же).
    fn slot(self) -> EntitySlot {
        match self {
            OutNode::Object(i) => EntitySlot::Object(i),
            OutNode::Group(i) => EntitySlot::Group(i),
            OutNode::Camera(i) => EntitySlot::Camera(i),
            OutNode::Light(i) => EntitySlot::Light(i),
            OutNode::Emitter(i) => EntitySlot::Emitter(i),
            OutNode::Particles(i) => EntitySlot::Particles(i),
            OutNode::Decal(i) => EntitySlot::Decal(i),
            OutNode::PostVolume(i) => EntitySlot::PostVolume(i),
            OutNode::FogVolume(i) => EntitySlot::FogVolume(i),
            OutNode::ReflectionProbe(i) => EntitySlot::ReflectionProbe(i),
        }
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
/// recompute_hierarchy). Явный порядок (v2): корни и дети сортируются по
/// child_order сцены — id без записи остаются в порядке пулов. Чистая
/// функция — тесты гоняют её без UI.
fn build_tree(
    nodes: &[FlatNode],
    order: &crate::scene::HierarchyOrder,
) -> (Vec<usize>, Vec<Vec<usize>>) {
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
    // Явный порядок (v2): ранг в child_order; нет записи — стабильный
    // порядок пулов в конце.
    if !order.roots.is_empty() {
        roots.sort_by_key(|&i| crate::scene::HierarchyOrder::rank_of(&order.roots, nodes[i].id));
    }
    for (pi, kids) in children.iter_mut().enumerate() {
        if let Some(ord) = order.by_parent.get(&nodes[pi].id) {
            kids.sort_by_key(|&i| crate::scene::HierarchyOrder::rank_of(ord, nodes[i].id));
        }
    }
    (roots, children)
}

fn unresolved_reference(world: &World, value: &crate::scene::GameplayValue) -> bool {
    use crate::scene::GameplayValue;
    match value {
        GameplayValue::Entity(id) => *id != 0 && !world.entity_exists(*id),
        GameplayValue::Asset(asset) => {
            let path = asset.path.strip_prefix("assets/").unwrap_or(&asset.path);
            if asset.uid != 0 {
                world.assets.path_of(asset.uid).is_none()
            } else {
                !path.is_empty()
                    && !path.starts_with("procedural:")
                    && world.assets.uid_of(path).is_none()
            }
        }
        GameplayValue::List(items) => items.iter().any(|item| unresolved_reference(world, item)),
        GameplayValue::Object(fields) => fields
            .values()
            .any(|item| unresolved_reference(world, item)),
        _ => false,
    }
}

fn interaction_filter(world: &World, flat: &[FlatNode], query: &str) -> Option<HashSet<u64>> {
    use crate::scene::InteractionKind;
    let kind = match query {
        "@interact" | "@no-collider" | "@missing" => None,
        "@pickup" => Some(InteractionKind::Pickup),
        "@inspect" => Some(InteractionKind::Inspect),
        "@use" => Some(InteractionKind::Use),
        "@press" => Some(InteractionKind::Press),
        _ => return None,
    };
    // A matched child must stay reachable even under a non-interactive group.
    let parents: HashMap<_, _> = flat.iter().map(|n| (n.id, n.parent)).collect();
    let mut colliders = HashSet::new();
    if query == "@no-collider" {
        let targets: HashSet<_> = world
            .instances
            .iter()
            .filter(|o| o.interactable.is_some())
            .map(|o| o.id)
            .collect();
        for object in world
            .instances
            .iter()
            .filter(|o| o.physics.is_some() && !o.nav_source)
        {
            let mut current = Some(object.id);
            while let Some(id) = current {
                if !colliders.insert(id) || targets.contains(&id) {
                    break;
                }
                current = parents.get(&id).copied().flatten();
            }
        }
    }
    let mut visible = HashSet::new();
    for object in &world.instances {
        if query == "@missing" {
            if !object
                .gameplay
                .values()
                .flat_map(|fields| fields.values())
                .any(|value| unresolved_reference(world, value))
            {
                continue;
            }
        } else {
            let Some(component) = &object.interactable else {
                continue;
            };
            if colliders.contains(&object.id) || kind.is_some_and(|kind| component.kind != kind) {
                continue;
            }
        }
        let mut current = Some(object.id);
        while let Some(id) = current {
            if !visible.insert(id) {
                break;
            }
            current = parents.get(&id).copied().flatten();
        }
    }
    Some(visible)
}

/// Видимость строки при фильтре: имя содержит подстроку (без регистра).
fn matches_filter(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

/// Фильтр по тегу: у объекта есть тег под запросом — точный или дочерний
/// (иерархическая семантика, граница по точке: «ai.enemy» ≠ «ai.enemy2»).
fn matches_tag_filter(tags: &[String], want: &str) -> bool {
    tags.iter()
        .any(|t| crate::project::tag_matches(want, t, true))
}

/// Сущности, чьи мировые bounds пересекают frustum, плюс их предки. Предки
/// нужны как структурные строки: без них видимый ребёнок исчезал бы вместе
/// с невидимым корнем. Сами bounds те же, что у фокуса камеры по F.
fn camera_visible_nodes(
    world: &World,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    roots: &[usize],
    frustum: &graphon_render::passes::cull::Frustum,
) -> HashSet<u64> {
    fn collect(
        world: &World,
        flat: &[FlatNode],
        children: &[Vec<usize>],
        fi: usize,
        frustum: &graphon_render::passes::cull::Frustum,
        out: &mut HashSet<u64>,
    ) -> bool {
        let mut visible = world
            .slot_focus_bounds(flat[fi].node.slot())
            .is_some_and(|(center, radius)| frustum.contains_sphere(center, radius));
        for &child in &children[fi] {
            // Не short-circuit: обойти нужно всё поддерево.
            visible = collect(world, flat, children, child, frustum, out) || visible;
        }
        if visible {
            out.insert(flat[fi].id);
        }
        visible
    }

    let mut out = HashSet::new();
    for &root in roots {
        collect(world, flat, children, root, frustum, &mut out);
    }
    out
}

/// Имена всех сущностей по id за один проход: строки дерева читают имена
/// каждый кадр, а линейный поиск по девяти Vec-ам на строку выходил
/// O(N²) на кадр на больших сценах. У декалей имён нет — «Декаль {id}».
fn build_name_map(world: &World) -> HashMap<u64, String> {
    let mut m = HashMap::new();
    for o in &world.instances {
        m.insert(o.id, o.name.clone());
    }
    for g in &world.groups {
        m.insert(g.id, g.name.clone());
    }
    for c in &world.cameras {
        m.insert(c.id, c.name.clone());
    }
    for l in &world.lights {
        m.insert(l.id, l.name.clone());
    }
    for e in &world.emitters {
        m.insert(e.id, e.name.clone());
    }
    for p in &world.particles {
        m.insert(p.id, p.name.clone());
    }
    for d in &world.decals {
        m.insert(d.id, format!("Декаль {}", d.id));
    }
    for v in &world.post_volumes {
        m.insert(v.id, v.name.clone());
    }
    for v in &world.fog_volume_nodes {
        m.insert(v.id, v.name.clone());
    }
    for v in &world.reflection_probe_nodes {
        m.insert(v.id, v.name.clone());
    }
    m
}

/// Глубина сущности в иерархии (длина цепочки предков; visited-обход —
/// данные-цикл не зацикливает, кап 64 снят).
fn depth_of(world: &World, id: u64) -> usize {
    let mut d = 0;
    let mut cur = world.parent_of_id(id);
    let mut seen: Vec<u64> = Vec::new();
    while let Some(x) = cur {
        if seen.contains(&x) {
            break;
        }
        seen.push(x);
        d += 1;
        cur = world.parent_of_id(x);
    }
    d
}

/// Пачка переноса D&D: драгнутый узел в выделении — тащим всё выделение
/// (предки первыми: репарент родителя раньше ребёнка циклов не плодит),
/// иначе только его. Чистая функция — тесты гоняют без UI.
fn moved_ids(world: &World, session: &EditorSession, grabbed: u64) -> Vec<u64> {
    let in_selection =
        session.anchor_id(world) == Some(grabbed) || session.extra_selected.contains(&grabbed);
    if !in_selection {
        return vec![grabbed];
    }
    let mut ids: Vec<u64> = session
        .selected_entity_slots(world)
        .iter()
        .filter_map(|s| world.get_entity(*s).map(|v| v.id()))
        .filter(|id| !session.locked.contains(id))
        .collect();
    ids.sort_by_key(|id| depth_of(world, *id));
    ids
}

/// Порядок видимых строк дерева в порядке отрисовки: DFS по корням сцен с
/// теми же фильтрами, что в `draw_node` (слой, тег, камера, поиск,
/// свёрнутость — свёрнутое/отфильтрованное поддерево в список не попадает).
/// Shift-клик выделяет диапазон этого списка от якоря до кликнутого узла.
fn visible_order(
    world: &World,
    session: &EditorSession,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    roots: &[usize],
    scene_handles: &[u32],
    names: &HashMap<u64, String>,
    query: &str,
    searching: bool,
    camera_visible: Option<&HashSet<u64>>,
) -> Vec<u64> {
    let mut out = Vec::new();
    for &handle in scene_handles {
        for &r in roots {
            if session.scene_of_entity(flat[r].id) == Some(handle) {
                collect_visible(
                    world,
                    session,
                    flat,
                    children,
                    r,
                    names,
                    query,
                    searching,
                    camera_visible,
                    &mut out,
                );
            }
        }
    }
    out
}

/// DFS-обход одного узла для [`visible_order`]: повторяет условия
/// раннего выхода `draw_node` (слой → тег → камера → поиск → запись id →
/// рекурсия, только если узел раскрыт).
fn collect_visible(
    world: &World,
    session: &EditorSession,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    fi: usize,
    names: &HashMap<u64, String>,
    query: &str,
    searching: bool,
    camera_visible: Option<&HashSet<u64>>,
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
    if camera_visible.is_some_and(|visible| !visible.contains(&flat[fi].id)) {
        return;
    }
    let name = names.get(&flat[fi].id).map_or("", |s| s.as_str());
    if !matches_filter(name, query) {
        return;
    }
    out.push(flat[fi].id);
    if searching || session.outliner.expanded.contains(&flat[fi].id) {
        for &c in &children[fi] {
            collect_visible(
                world,
                session,
                flat,
                children,
                c,
                names,
                query,
                searching,
                camera_visible,
                out,
            );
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
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_OUTLINER, rect);
    }
    session.outliner.open = out.open;
    if out.pin_dock_clicked {
        session.outliner.docked = true;
    }
}

fn body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Автопрокрутка к свежему якорю: id ставит select_entity_slot, здесь
    // запоминаем rect строки и скроллим в конце того же прохода.
    let reveal_id = session.reveal_entity;
    let mut reveal_rect: Option<egui::Rect> = None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(WIN_OUTLINER).strong());
        // Индикатор изоляции: видны только выделенные и их потомки.
        if world.isolated.is_some() {
            if ui
                .small_button("⛶ изоляция")
                .on_hover_text(
                    "Изоляция выделения: видны только выделенные и их потомки. Клик — снять",
                )
                .clicked()
            {
                world.set_isolation(None);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Место под угловую иконку-переключатель и пин открепления
            // (рисуются поверх; в доке — шире).
            ui.add_space(if session.outliner.docked { 52.0 } else { 26.0 });
            ui.small(format!("{} об.", world.instances.len()));
        });
    });
    let search_resp = ui
        .add(
            egui::TextEdit::singleline(&mut session.outliner.search)
                .desired_width(ui.available_width())
                .hint_text("Имя или @interact"),
        )
        .on_hover_text(
            "@interact — все взаимодействия. По типу действия — @press, @pickup, @use, @inspect.\n@no-collider — нет коллайдера. @missing — ссылки компонентов вне сцены или реестра ассетов.",
        );
    // Delete/Ctrl+D прямо в панели (не работают, пока фокус в строке
    // поиска или идёт переименование — там клавиши у текстовых полей).
    if !search_resp.has_focus() && session.outliner.renaming.is_none() {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
            session.delete_selected(world);
        } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::D)) {
            session.duplicate_selected(world);
        }
    }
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
            });
        session.outliner.tag_filter = if cur_tag.is_empty() {
            None
        } else {
            Some(cur_tag)
        };
    });
    ui.checkbox(
        &mut session.outliner.camera_visible_only,
        "Только в камере",
    )
    .on_hover_text(
        "Показывать сущности, чьи границы попадают в камеру вьюпорта. Родители видимых сущностей сохраняются",
    );
    ui.separator();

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
    for (i, v) in world.reflection_probe_nodes.iter().enumerate() {
        flat.push(FlatNode {
            node: OutNode::ReflectionProbe(i),
            id: v.id,
            parent: v.parent,
        });
    }
    let (roots, children) = build_tree(&flat, &world.child_order);
    let camera_visible = session.outliner.camera_visible_only.then(|| {
        let (fov, near, far) = world.view_params();
        let viewport = ui.ctx().viewport_rect();
        let aspect = viewport.width() / viewport.height().max(1.0);
        let (_, view, proj) = world.camera(aspect, fov, near, far);
        let frustum = graphon_render::passes::cull::Frustum::from_view_proj(proj * view);
        camera_visible_nodes(world, &flat, &children, &roots, &frustum)
    });
    let mut query = session.outliner.search.trim().to_lowercase();
    let searching = !query.is_empty();
    let camera_visible = if let Some(mut matches) = interaction_filter(world, &flat, &query) {
        query.clear();
        if let Some(camera) = camera_visible {
            matches.retain(|id| camera.contains(id));
        }
        Some(matches)
    } else {
        camera_visible
    };
    let names = build_name_map(world);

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
        &names,
        &query,
        searching,
        camera_visible.as_ref(),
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
                                &names,
                                &mut reveal_rect,
                                reveal_id,
                                r,
                                0,
                                &query,
                                searching,
                                camera_visible.as_ref(),
                            );
                        }
                    }
                }
                // Свежий якорь встретился в кадре — прокрутка к нему
                // (scroll_to_rect безопасен: строка уже видна — не двигает).
                if reveal_id.is_some() {
                    if let Some(r) = reveal_rect {
                        ui.scroll_to_rect(r, None);
                    }
                    session.reveal_entity = None;
                }
                // Пустое место под деревом: клик — снять выделение.
                // (Дроп сюда = открепление: строка-источник получает
                // drag_stopped с drop_target = None и зовёт открепление
                // пачки в корень.)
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

/// Начать инлайн-переименование строки (F2/пункт меню).
fn start_rename(world: &World, session: &mut EditorSession, id: u64) {
    let Some(slot) = EditorSession::entity_slot_of_id(world, id) else {
        return;
    };
    session.outliner.renaming = Some(id);
    session.outliner.rename_buf = world.entity_name(slot);
}

/// Коммит переименования: непустое и изменённое имя пишется через снимки
/// get/push_entity_edit (undo одной правкой) + грязная сцена. У декалей
/// имён нет — коммит игнорируется.
fn commit_rename(world: &mut World, session: &mut EditorSession, id: u64) {
    session.outliner.renaming = None;
    let name = session.outliner.rename_buf.trim().to_string();
    if name.is_empty() {
        return;
    }
    let Some(slot) = EditorSession::entity_slot_of_id(world, id) else {
        return;
    };
    if world.entity_name(slot) == name {
        return;
    }
    let Some(mut value) = world.get_entity(slot) else {
        return;
    };
    match &mut value {
        EntityValue::Object(v) => v.name = name.clone(),
        EntityValue::Group(v) => v.name = name.clone(),
        EntityValue::Camera(v) => v.name = name.clone(),
        EntityValue::Light(v) => v.name = name.clone(),
        EntityValue::Emitter(v) => v.name = name.clone(),
        EntityValue::Particles(v) => v.name = name.clone(),
        EntityValue::PostVolume(v) => v.name = name.clone(),
        EntityValue::FogVolume(v) => v.name = name.clone(),
        EntityValue::ReflectionProbe(v) => v.name = name.clone(),
        EntityValue::Decal(_) => return,
    }
    let before = world.get_entity(slot).expect("сущность жива");
    world.set_entity(slot, value);
    world.touch();
    let after = world.get_entity(slot).expect("сущность жива");
    session.push_entity_edit(world, slot, before, after);
    log::info!("переименовано в «{name}»");
}

/// Рекурсивная строка узла: треугольник раскрытия, иконка типа, имя
/// (или инлайн-переименование), глаз/замок, драг/дроп и контекстное меню.
#[allow(clippy::too_many_arguments)]
fn draw_node(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    flat: &[FlatNode],
    children: &[Vec<usize>],
    order: &[u64],
    names: &HashMap<u64, String>,
    reveal_rect: &mut Option<egui::Rect>,
    reveal_id: Option<u64>,
    fi: usize,
    depth: usize,
    query: &str,
    searching: bool,
    camera_visible: Option<&HashSet<u64>>,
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
    if camera_visible.is_some_and(|visible| !visible.contains(&flat[fi].id)) {
        return;
    }
    // Локальные копии: дальше мир заимствуется мутабельно.
    // kind — Some только у мешей (иконка формы); у листьев — своя иконка.
    // Имя — из карты кадра (тот же источник, что у фильтра visible_order).
    let id = flat[fi].id;
    let name = names
        .get(&id)
        .cloned()
        .unwrap_or_else(|| format!("id {id}"));
    let locked = session.locked.contains(&id);
    let (kind, selected) = match node {
        OutNode::Object(idx) => {
            let o = &world.instances[idx];
            (
                Some(mesh_kind(world.meshes.name_of(o.instance.mesh))),
                session.selected == Some(idx) || session.extra_selected.contains(&o.id),
            )
        }
        OutNode::Group(gi) => {
            let g = &world.groups[gi];
            (
                None,
                session.selected_group == Some(gi) || session.extra_selected.contains(&g.id),
            )
        }
        OutNode::Camera(ci) => {
            let c = &world.cameras[ci];
            (
                None,
                session.selected_camera == Some(ci) || session.extra_selected.contains(&c.id),
            )
        }
        OutNode::Light(li) => {
            let l = &world.lights[li];
            (
                None,
                session.selected_light == Some(li) || session.extra_selected.contains(&l.id),
            )
        }
        OutNode::Emitter(ei) => {
            let e = &world.emitters[ei];
            (
                None,
                session.selected_emitter == Some(ei) || session.extra_selected.contains(&e.id),
            )
        }
        OutNode::Particles(pi) => {
            let p = &world.particles[pi];
            (
                None,
                session.selected_particles == Some(pi) || session.extra_selected.contains(&p.id),
            )
        }
        OutNode::Decal(di) => {
            let d = &world.decals[di];
            (
                None,
                session.selected_decal == Some(di) || session.extra_selected.contains(&d.id),
            )
        }
        OutNode::PostVolume(vi) => {
            let v = &world.post_volumes[vi];
            (
                None,
                session.selected_post_volume == Some(vi) || session.extra_selected.contains(&v.id),
            )
        }
        OutNode::FogVolume(vi) => {
            let v = &world.fog_volume_nodes[vi];
            (
                None,
                session.selected_fog_volume == Some(vi) || session.extra_selected.contains(&v.id),
            )
        }
        OutNode::ReflectionProbe(vi) => {
            let v = &world.reflection_probe_nodes[vi];
            (
                None,
                session.selected_reflection_probe == Some(vi)
                    || session.extra_selected.contains(&v.id),
            )
        }
    };
    let has_children = !children[fi].is_empty();
    let expanded = searching || session.outliner.expanded.contains(&id);
    if !matches_filter(&name, query) {
        return;
    }

    let row = ui.horizontal(|ui| {
        ui.add_space(depth as f32 * INDENT);
        // Треугольник раскрытия (клик — только при наличии детей).
        let (tri, tri_resp) = ui.allocate_exact_size(vec2(12.0, ROW_H), Sense::click());
        if has_children {
            paint_triangle(ui.painter(), tri, expanded);
            if tri_resp.clicked() {
                if !session.outliner.expanded.remove(&id) {
                    session.outliner.expanded.insert(id);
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
            OutNode::ReflectionProbe(_) => {
                // Проба отражений: круг-зеркало с бликом-диагональю.
                let c = ic.center();
                let col = egui::Color32::from_rgb(0x8e, 0xd8, 0xd2);
                ui.painter().circle_stroke(c, 4.5, Stroke::new(1.5, col));
                ui.painter().line_segment(
                    [c + vec2(-2.5, 2.5), c + vec2(2.5, -2.5)],
                    Stroke::new(1.5, col),
                );
            }
            // Scene-level spline: миниатюрная кривая с контрольными точками.
            OutNode::Group(gi) if world.groups.get(gi).is_some_and(|g| g.spline.is_some()) => {
                let c = ic.center();
                let col = egui::Color32::from_rgb(0x72, 0xc7, 0xee);
                let a = c + vec2(-5.0, 3.0);
                let b = c + vec2(-1.5, -2.5);
                let d = c + vec2(5.0, -1.0);
                ui.painter().line_segment([a, b], Stroke::new(1.5, col));
                ui.painter().line_segment([b, d], Stroke::new(1.5, col));
                for p in [a, b, d] {
                    ui.painter().circle_filled(p, 1.8, col);
                }
            }
            // Канвас (носитель SceneCanvas): рамка с линией титула —
            // читается как свой тип, а не безликая пустышка.
            OutNode::Group(gi) if world.groups.get(gi).is_some_and(|g| g.canvas.is_some()) => {
                let c = ic.center();
                ui.painter().rect_stroke(
                    Rect::from_center_size(c, vec2(10.0, 8.0)),
                    1.0,
                    Stroke::new(1.5, egui::Color32::from_rgb(0x7c, 0xc8, 0xe0)),
                    StrokeKind::Inside,
                );
                ui.painter().line_segment(
                    [c + vec2(-5.0, -2.0), c + vec2(5.0, -2.0)],
                    Stroke::new(1.5, egui::Color32::from_rgb(0x7c, 0xc8, 0xe0)),
                );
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
        // Имя: инлайн-переименование (F2/двойной клик) или строка выбора.
        // Мультивыделение: Ctrl — тогл одного узла, Shift — диапазон от
        // якоря по видимым строкам (order); без модификаторов — новый
        // якорь, мультиселект сбрасывается. Замкнутые строки кликов не
        // видят (имя приглушено, выделение/фокус недоступны).
        if session.outliner.renaming == Some(id) {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut session.outliner.rename_buf)
                    .desired_width((ui.available_width() - 20.0).max(80.0)),
            );
            if resp.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                commit_rename(world, session, id);
            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                session.outliner.renaming = None;
            }
        } else {
            let text = if locked {
                egui::RichText::new(&name).color(crate::theme::ICON_FAINT)
            } else {
                egui::RichText::new(&name)
            };
            let label = ui.selectable_label(selected, text);
            // F2 по наведённой строке — переименование (как в Unity).
            if label.hovered() && ui.input(|i| i.key_pressed(egui::Key::F2)) && !world.playing {
                start_rename(world, session, id);
            }
            if !locked && label.clicked() {
                let ctrl = ui.input(|i| i.modifiers.ctrl);
                let shift = ui.input(|i| i.modifiers.shift);
                if shift {
                    session.select_range_to(world, order, id);
                } else if ctrl {
                    session.toggle_extra_id(world, id);
                } else {
                    session.select_entity_slot(world, node.slot());
                    session.extra_selected.clear();
                }
            }
            // Двойной клик — F-фокус камеры на выделение (якорь — строка).
            if !locked && !world.playing && label.double_clicked() {
                session.select_entity_slot(world, node.slot());
                session.extra_selected.clear();
                if let Some((c, r)) = session.selection_focus_bounds(world) {
                    world.focus_camera_on(c, r.max(0.5));
                    world.view_camera = None;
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
            // Глаз видимости (ВСЕ типы): объекты тоглят in-scene `enabled`
            // (undo одной командой, дублирует чекбокс «Видимость» в
            // «Параметрах»); прочие — редакторскую видимость мира (без
            // undo, как Scene Visibility в Unity). Скрытый предок скрывает
            // поддерево — проверка каскадом в visible_in_editor.
            let (eye, eye_resp) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::click());
            let visible = match node {
                OutNode::Object(idx) => world.instances[idx].enabled,
                _ => !world.editor_hidden.contains(&id),
            };
            paint_eye(ui.painter(), eye, visible, eye_resp.hovered());
            if eye_resp.clicked() {
                match node {
                    OutNode::Object(idx) => {
                        let slot = crate::world::EntitySlot::Object(idx);
                        let before_v = world.get_entity(slot);
                        world.instances[idx].enabled = !visible;
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                    }
                    _ => world.set_editor_hidden(id, visible),
                }
            }
            // Замок: выделение/драг/удаление недоступны (как в Unity).
            // Редакторская настройка — в историю и грязную сцену не пишет.
            let (lck, lck_resp) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::click());
            paint_lock(ui.painter(), lck, locked, lck_resp.hovered());
            if lck_resp.clicked() {
                if !session.locked.insert(id) {
                    session.locked.remove(&id);
                }
            }
            row_drag_and_menu(ui, world, session, node, id, &label, names);
        }
    });
    if reveal_id == Some(id) {
        *reveal_rect = Some(row.response.rect);
    }

    if expanded {
        for &c in &children[fi] {
            draw_node(
                ui,
                world,
                session,
                flat,
                children,
                order,
                names,
                reveal_rect,
                reveal_id,
                c,
                depth + 1,
                query,
                searching,
                camera_visible,
            );
        }
    }
}

/// Драг строки (груз = узел), подсветка цели дропа, дроп и меню.
/// Источник и цель — сущность ЛЮБОГО типа (v2); верх/низ строки —
/// перестановка рядом, середина — ребёнок. Драгнутый узел из выделения
/// тащит ВСЁ выделение одной undo-записью (moved_ids).
fn row_drag_and_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    node: OutNode,
    id: u64,
    label: &egui::Response,
    names: &HashMap<u64, String>,
) {
    // Замкнутая строка драг не начинает (мoved_ids тоже фильтрует —
    // двойная страховка на случай замка посреди жеста).
    if !session.locked.contains(&id) && label.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), node);
        session.outliner.drop_target = None;
    }

    if let Some(drag) = egui::DragAndDrop::payload::<crate::content_browser::DragAsset>(ui.ctx()) {
        let slot = node.slot();
        let valid = crate::content_browser::slot_accepts(drag.kind, slot);
        let name = world.entity_name(slot);
        let action = if valid {
            format!("Назначить «{}» → {name}", drag.label)
        } else {
            format!(
                "{} нельзя назначить «{name}»",
                crate::content_browser::kind_name(drag.kind)
            )
        };
        crate::content_browser::register_asset_drop_preview(
            ui,
            crate::content_browser::AssetDropPreview {
                target: crate::content_browser::AssetDropTarget::Entity(id),
                rect: label.rect,
                action,
                valid,
                count: 1,
            },
        );
    }

    let dragging = egui::DragAndDrop::payload::<OutNode>(ui.ctx()).map(|arc| *arc);
    if let Some(dragged) = dragging {
        // v2: цель дропа — строка ЛЮБОГО типа (родителем может быть любая
        // сущность). Верх/низ строки — перестановка рядом, середина — ребёнок.
        if dragged != node && label.hovered() {
            let mode = match label.hover_pos() {
                Some(p) => drop_mode_of(label.rect, p.y),
                None => DropMode::Into,
            };
            // Единственная наведённая строка становится целью дропа.
            session.outliner.drop_target = Some(id);
            session.outliner.drop_mode = Some(mode);
            match mode {
                DropMode::Into => {
                    ui.painter().rect_stroke(
                        label.rect,
                        2.0,
                        Stroke::new(2.0, ACCENT),
                        StrokeKind::Inside,
                    );
                }
                m => {
                    let y = match m {
                        DropMode::Above => label.rect.top(),
                        _ => label.rect.bottom(),
                    };
                    ui.painter().line_segment(
                        [
                            egui::pos2(label.rect.left(), y),
                            egui::pos2(label.rect.right(), y),
                        ],
                        Stroke::new(2.0, ACCENT),
                    );
                }
            }
        }
        // Release обрабатывает СТРОКА-ИСТОЧНИК (egui держит жест на ней):
        // цель — последняя наведённая строка; мимо строк — корень.
        // Пачка: драгнутый в выделении — переносим всё выделение.
        if dragged == node && label.drag_stopped() {
            let target = session.outliner.drop_target.take();
            let mode = session.outliner.drop_mode.take();
            egui::DragAndDrop::clear_payload(ui.ctx());
            let ids = moved_ids(world, session, id);
            match target {
                Some(tid) if tid != id => {
                    drop_at(
                        world,
                        session,
                        &ids,
                        tid,
                        mode.unwrap_or(DropMode::Into),
                        names,
                    );
                }
                _ => {
                    // Дроп мимо строк — открепление пачки в корень;
                    // совпадение с самим собой — просто отмена жеста.
                    if target.is_none() {
                        reparent_many(world, session, &ids, None, names);
                    }
                }
            }
        }
    }

    label.context_menu(|ui| {
        let name = names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("id {id}"));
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
                    OutNode::ReflectionProbe(_) => crate::world::EntityId::ReflectionProbe(id),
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
        // Переименование (F2) — кроме декалей, у них имён нет.
        if !matches!(node, OutNode::Decal(_)) && ui.button("Переименовать (F2)").clicked()
        {
            start_rename(world, session, id);
            ui.close();
        }
        // Замок: выделение/драг/удаление недоступны (как в Unity).
        let mut locked = session.locked.contains(&id);
        if ui
            .checkbox(&mut locked, "Заблокировано")
            .on_hover_text("Блокирует выделение, перенос и удаление сущности")
            .changed()
        {
            if locked {
                session.locked.insert(id);
            } else {
                session.locked.remove(&id);
            }
        }
        // Изоляция выделения (solo): видны только выделенные и их потомки.
        let sel_ids: Vec<u64> = session
            .selected_entity_slots(world)
            .iter()
            .filter_map(|s| world.get_entity(*s).map(|v| v.id()))
            .collect();
        if ui
            .add_enabled(
                !sel_ids.is_empty(),
                egui::Button::new("Изолировать выделенное"),
            )
            .on_hover_text("Показать только выделенные и их потомков (повтор — снять)")
            .clicked()
        {
            world.set_isolation(Some(&sel_ids));
            ui.close();
        }
        if world.isolated.is_some() && ui.button("Снять изоляцию").clicked() {
            world.set_isolation(None);
            ui.close();
        }
        ui.separator();
        // Цель «прикрепить» — якорь выделения ЛЮБОЙ сущности (v2: родителем
        // может быть любой тип).
        let sel_id = session.anchor_id(world);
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
            OutNode::ReflectionProbe(i) => world.reflection_probe_nodes[i].parent,
        };
        if ui
            .add_enabled(
                sel_id.is_some() && sel_id != Some(id),
                egui::Button::new("Прикрепить к выделенному"),
            )
            .clicked()
        {
            // Одной undo-записью (репарентинг раньше в историю не писался).
            reparent_many(world, session, &[id], sel_id, names);
            ui.close();
        }
        if ui
            .add_enabled(
                parent_now.is_some(),
                egui::Button::new("Открепить (в корень)"),
            )
            .clicked()
        {
            reparent_many(world, session, &[id], None, names);
            ui.close();
        }
    });
}

/// Репарентинг одной сущности по слоту (валидация мира; false — отказ).
fn reparent_slot(world: &mut World, slot: EntitySlot, parent: Option<u64>) -> bool {
    let res = match slot {
        EntitySlot::Object(i) => world.set_parent(i, parent),
        EntitySlot::Group(i) => world.set_parent_group(i, parent),
        EntitySlot::Camera(i) => world.set_parent_camera(i, parent),
        EntitySlot::Light(i) => world.set_parent_light(i, parent),
        EntitySlot::Emitter(i) => world.set_parent_emitter(i, parent),
        EntitySlot::Particles(i) => world.set_parent_particles(i, parent),
        EntitySlot::Decal(i) => world.set_parent_decal(i, parent),
        EntitySlot::PostVolume(i) => world.set_parent_post_volume(i, parent),
        EntitySlot::FogVolume(i) => world.set_parent_fog_volume(i, parent),
        EntitySlot::ReflectionProbe(i) => world.set_parent_reflection_probe(i, parent),
    };
    if let Err(e) = res {
        log::warn!("{e}");
        return false;
    }
    true
}

/// Репарентинг пачки: снимки до/после, правки БЕЗ записи в историю
/// (композиция с порядком детей — см. drop_at). Отказавшие (префаб-инстансы,
/// циклы) — пропуск с логом, как в одиночном пути.
fn reparent_collect(
    world: &mut World,
    ids: &[u64],
    parent: Option<u64>,
) -> Vec<(EntitySlot, EntityValue, EntityValue)> {
    let mut edits: Vec<(EntitySlot, EntityValue, EntityValue)> = Vec::new();
    for &moved in ids {
        let Some(slot) = EditorSession::entity_slot_of_id(world, moved) else {
            continue;
        };
        let Some(before) = world.get_entity(slot) else {
            continue;
        };
        if !reparent_slot(world, slot, parent) {
            continue;
        }
        let Some(after) = world.get_entity(slot) else {
            continue;
        };
        edits.push((slot, before, after));
    }
    edits
}

/// Репарентинг пачки одной undo-записью (push_multi_edit → Batch).
fn reparent_many(
    world: &mut World,
    session: &mut EditorSession,
    ids: &[u64],
    parent: Option<u64>,
    names: &HashMap<u64, String>,
) {
    let edits = reparent_collect(world, ids, parent);
    if edits.is_empty() {
        return;
    }
    let target_name = parent
        .and_then(|tid| names.get(&tid).cloned())
        .unwrap_or_else(|| "корень".to_string());
    log::info!("прикреплено {} узлов к «{target_name}»", edits.len());
    session.push_multi_edit(world, &edits);
}

/// Дроп пачки на строку-цель (v2): Into — ребёнком цели; Above/Below —
/// соседом рядом (родитель цели сохраняется; у корня — в корень). Если
/// родитель пачки не менялся — чистый реордер одной Command::ChildOrder;
/// при смене родителя репарент и порядок едят одной undo-записью.
fn drop_at(
    world: &mut World,
    session: &mut EditorSession,
    ids: &[u64],
    tid: u64,
    mode: DropMode,
    names: &HashMap<u64, String>,
) {
    let moved: Vec<u64> = ids.iter().copied().filter(|x| *x != tid).collect();
    if moved.is_empty() {
        return;
    }
    match mode {
        DropMode::Into => reparent_many(world, session, &moved, Some(tid), names),
        DropMode::Above | DropMode::Below => {
            let parent = world.parent_of_id(tid);
            let before = world.resolved_child_order(parent);
            // Чистый реордер: вся пачка уже у родителя цели.
            let edits = if moved.iter().all(|x| world.parent_of_id(*x) == parent) {
                Vec::new()
            } else {
                reparent_collect(world, &moved, parent)
            };
            // Новый порядок: пачка убирается из списка и вставляется
            // над/под целью.
            let mut after = before.clone();
            after.retain(|id| !moved.contains(id));
            let pos = after.iter().position(|x| *x == tid).unwrap_or(after.len());
            let at = match mode {
                DropMode::Above => pos,
                _ => pos + 1,
            };
            for (k, id) in moved.iter().enumerate() {
                after.insert((at + k).min(after.len()), *id);
            }
            if before == after {
                return;
            }
            // Порядок применяется в мир сразу (команда — запись для undo/redo).
            match parent {
                Some(p) => {
                    world.child_order.by_parent.insert(p, after.clone());
                }
                None => {
                    world.child_order.roots = after.clone();
                }
            }
            world.touch();
            let target_name = names
                .get(&tid)
                .cloned()
                .unwrap_or_else(|| format!("id {tid}"));
            log::info!("переставлено {} узлов у «{target_name}»", moved.len());
            session.push_multi_edit_with_order(
                world,
                &edits,
                crate::editor::Command::ChildOrder {
                    parent,
                    before,
                    after,
                },
            );
        }
    }
}

/// Зона дропа по вертикали строки: верхняя треть — НАД, нижняя — ПОД,
/// середина — ребёнком.
fn drop_mode_of(rect: egui::Rect, y: f32) -> DropMode {
    let t = ((y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
    if t < 0.34 {
        DropMode::Above
    } else if t > 0.66 {
        DropMode::Below
    } else {
        DropMode::Into
    }
}

/// Дроп на пустое место убран отдельным обработчиком: строка-источник
/// получает drag_stopped в любом случае (egui держит жест на ней) и при
/// drop_target = None открепляет пачку в корень.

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

/// Иконка замка: закрытый — корпус + дужка над ним; открытый — дужка
/// сдвинута вправо-вверх (читается как «открыто»). Тусклая, как глаз.
fn paint_lock(p: &egui::Painter, rect: Rect, locked: bool, hovered: bool) {
    let c = rect.center();
    let color = if hovered {
        crate::theme::TEXT_STRONG
    } else if locked {
        egui::Color32::from_rgb(0x9a, 0xa0, 0xa8)
    } else {
        crate::theme::ICON_FAINT
    };
    let body = Rect::from_center_size(c + vec2(0.0, 1.5), vec2(8.0, 6.0));
    p.rect_filled(body, 1.0, color);
    if locked {
        // Дужка: ободок квадрата над корпусом (низ перекрыт корпусом).
        p.rect_stroke(
            Rect::from_center_size(c + vec2(0.0, -3.0), vec2(6.0, 6.0)),
            3.0,
            Stroke::new(1.4, color),
            StrokeKind::Inside,
        );
    } else {
        // Открытая дужка — сдвинута вправо, как у открытого замка.
        p.rect_stroke(
            Rect::from_center_size(c + vec2(3.5, -3.5), vec2(6.0, 6.0)),
            3.0,
            Stroke::new(1.4, color),
            StrokeKind::Inside,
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
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id,
            name: name.to_string(),
            parent,
            tags: Vec::new(),
            layer: 0,
            local: t,
            physics: None,
            ragdoll: false,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            canvas: None,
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
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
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
        let (roots, children) = build_tree(&nodes, &Default::default());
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
        let (roots, children) = build_tree(&nodes, &Default::default());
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
        let (roots, children) = build_tree(&nodes, &Default::default());
        assert_eq!(roots, vec![0]);
        assert_eq!(children[0], vec![1]);
    }

    /// Фильтр: подстрока без учёта регистра; пустой фильтр пропускает всех.
    #[test]
    fn escape_outliner_interaction_filter_keeps_ancestors_and_action_kind() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.instances = vec![
            obj("root", 1, None),
            obj("child", 2, Some(1)),
            obj("other", 3, None),
        ];
        world.instances[1].interactable = Some(crate::scene::Interactable {
            kind: crate::scene::InteractionKind::Pickup,
            ..Default::default()
        });
        world.instances[2].interactable = Some(Default::default());
        let flat: Vec<_> = world
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| FlatNode {
                node: OutNode::Object(i),
                id: o.id,
                parent: o.parent,
            })
            .collect();
        assert_eq!(
            interaction_filter(&world, &flat, "@pickup"),
            Some(HashSet::from([1, 2]))
        );
        assert_eq!(
            interaction_filter(&world, &flat, "@interact"),
            Some(HashSet::from([1, 2, 3]))
        );
        assert_eq!(
            interaction_filter(&world, &flat, "@press"),
            Some(HashSet::from([3]))
        );
        assert!(interaction_filter(&world, &flat, "child").is_none());
        world.instances[1].physics = None;
        assert!(interaction_filter(&world, &flat, "@no-collider")
            .unwrap()
            .contains(&2));
        world.instances[1]
            .gameplay
            .entry("custom".into())
            .or_default()
            .insert(
                "links".into(),
                crate::scene::GameplayValue::List(vec![crate::scene::GameplayValue::Entity(
                    u64::MAX,
                )]),
            );
        assert_eq!(
            interaction_filter(&world, &flat, "@missing"),
            Some(HashSet::from([1, 2]))
        );
    }

    #[test]
    fn filter_matches_substring() {
        assert!(matches_filter("Глиняный куб", ""));
        assert!(matches_filter("Глиняный куб", "куб"));
        assert!(matches_filter("ГЛИНЯНЫЙ КУБ", "глин"));
        assert!(!matches_filter("Синяя сфера", "куб"));
    }

    /// Листья (39) строятся в дереве как дети: свет под объектом виден,
    /// сирота — в корнях (v2: листья тоже принимают дроп — is_leaf снят).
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
        let (roots, children) = build_tree(&nodes, &Default::default());
        assert_eq!(roots, vec![0, 2], "сирота-эмиттер — корень");
        assert_eq!(children[0], vec![1, 3], "свет и декаль под объектом");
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
            for needle in [
                "Демо-сцена фазы 1",
                "Сцена B",
                "Мир",
                "Тег: все",
                "Только в камере",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
            // Корень демо-сцены (объект) в кадре — дерево не пустое.
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("Пол") || t.contains("Глиняный")),
                "док={docked}: объекты дерева не видны: {texts:?}"
            );
        }
    }

    /// Страж новых колонок (глаз/замок — painter-фигуры, в текстах их нет;
    /// опора — подписи фильтров и индикатор изоляции + оверлей
    /// переименования с именем сущности). Оба варианта пары.
    #[test]
    fn columns_rename_overlay_isolation_visible_both_variants() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let first_id = world.instances[0].id;
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.outliner.open = true;
            session.outliner.docked = docked;
            // Индикатор изоляции + инлайн-переименование первой строки.
            world.set_isolation(Some(&[first_id]));
            session.outliner.renaming = Some(first_id);
            session.outliner.rename_buf = world.entity_name(crate::world::EntitySlot::Object(0));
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
            for needle in ["⛶ изоляция", "Слой: все"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал: {texts:?}"
                );
            }
            // Буфер переименования (имя первого объекта) в кадре — оверлей
            // TextEdit нарисовался вместо label.
            let name = session.outliner.rename_buf.clone();
            assert!(
                texts.iter().any(|t| t.contains(&name)),
                "док={docked}: оверлей переименования не виден: {texts:?}"
            );
            session.outliner.renaming = None;
            world.set_isolation(None);
        }
    }

    /// Порядок видимых строк для Shift-диапазона: DFS с вложенностью
    /// (свёрнутый корень прячет поддерево), фильтр поиска режет
    /// несовпавшие поддеревья, фильтр слоя скрывает чужие слои. Раскрытие —
    /// по id (переименование не схлопывает ветки).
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

        let names_map = build_name_map(&world);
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
        let (mut roots, children) = build_tree(&flat, &Default::default());
        let handles = vec![crate::editor::test_session().active_scene()];

        // Всё раскрыто: DFS даёт ids в исходном порядке (дети 1,2 внутри 0).
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids.iter().copied());
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        assert_eq!(order, ids, "DFS раскрытого дерева = порядок instances");

        // Свёрнутый корень 0 (его id нет в expanded): 1 и 2 пропадают.
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids[1..].iter().copied());
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        let mut expect: Vec<u64> = ids.clone();
        expect.retain(|id| *id != ids[1] && *id != ids[2]);
        assert_eq!(order, expect, "свёрнутое поддерево не в списке");

        // Переименование НЕ схлопывает раскрытие: имя поменялось, id тот же.
        world.instances[0].name = format!("{} переименован", names[0]);
        let names_map = build_name_map(&world);
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        assert_eq!(order, expect, "раскрытие по id пережило переименование");

        // Поиск: несовпавшие узлы и их поддеревья скрыты; searching раскрывает.
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids.iter().copied());
        let q = names[4].to_lowercase();
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, &q, true, None,
        );
        assert_eq!(order, vec![ids[4]], "только совпавший узел");

        // Фильтр слоя: чужой слой скрывает узел ЦЕЛИКОМ (поддерево тоже).
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids.iter().copied());
        session.outliner.layer_filter = Some(7);
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        assert_eq!(order, vec![ids[3]], "только объект слоя 7");

        // Фильтр тега: «ai.enemy» видит и дочерний «ai.enemy.ranged»
        // (иерархическая семантика), «ai.enemy2» — не матчится.
        world.instances[4].tags = vec!["ai.enemy.ranged".into()];
        world.instances[0].tags = vec!["player".into()];
        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids.iter().copied());
        session.outliner.tag_filter = Some("ai.enemy".into());
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        assert_eq!(order, vec![ids[4]], "префикс захватил дочерний тег");

        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids.iter().copied());
        session.outliner.tag_filter = Some("ai.enemy2".into());
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        assert!(
            order.is_empty(),
            "граница по точке: ai.enemy2 не матчится: {order:?}"
        );

        let mut session = crate::editor::test_session();
        session.outliner.expanded.extend(ids.iter().copied());
        session.outliner.tag_filter = Some("player".into());
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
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
        session.outliner.expanded.extend(ids.iter().copied());
        session.outliner.tag_filter = Some("boss".into());
        let order = visible_order(
            &world, &session, &flat, &children, &roots, &handles, &names_map, "", false, None,
        );
        assert_eq!(order, vec![light_id], "фильтр видит свет с тегом");
    }

    /// Фильтр камеры отсекает дальние объекты по bounding-сфере, сохраняет
    /// пересекающие frustum даже при центре снаружи и оставляет предков
    /// видимых потомков. Тот же набор ограничивает Shift-диапазон.
    #[test]
    fn camera_filter_uses_bounds_and_keeps_ancestors() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.set_free_camera(glam::Vec3::new(0.0, 0.0, 5.0), glam::Vec3::ZERO);
        let ids: Vec<u64> = world.instances.iter().take(4).map(|o| o.id).collect();
        world.instances[0].parent = None;
        world.instances[1].parent = Some(ids[0]);
        world.instances[2].parent = None;
        world.instances[3].parent = None;
        world.instances[0].instance.transform =
            glam::Mat4::from_translation(glam::Vec3::new(100.0, 0.0, 0.0));
        world.instances[1].instance.transform = glam::Mat4::IDENTITY;
        world.instances[2].instance.transform =
            glam::Mat4::from_translation(glam::Vec3::new(-100.0, 0.0, 0.0));
        world.instances[3].instance.transform = glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::splat(2.0),
            glam::Quat::IDENTITY,
            glam::Vec3::new(5.0, 0.0, 0.0),
        );

        let flat: Vec<FlatNode> = world
            .instances
            .iter()
            .take(4)
            .enumerate()
            .map(|(i, o)| FlatNode {
                node: OutNode::Object(i),
                id: o.id,
                parent: o.parent,
            })
            .collect();
        let (roots, children) = build_tree(&flat, &Default::default());
        let (fov, near, far) = world.view_params();
        let (_, view, proj) = world.camera(16.0 / 9.0, fov, near, far);
        let frustum = graphon_render::passes::cull::Frustum::from_view_proj(proj * view);
        assert!(
            !frustum.contains_sphere(glam::Vec3::new(5.0, 0.0, 0.0), 0.0),
            "центр краевого объекта действительно за frustum"
        );

        let visible = camera_visible_nodes(&world, &flat, &children, &roots, &frustum);
        assert!(visible.contains(&ids[0]), "предок видимого ребёнка");
        assert!(visible.contains(&ids[1]), "ребёнок в центре камеры");
        assert!(!visible.contains(&ids[2]), "дальний объект отсечён");
        assert!(
            visible.contains(&ids[3]),
            "bounding-сфера пересекает боковую плоскость"
        );

        let names = build_name_map(&world);
        let handles = vec![crate::editor::test_session().active_scene()];
        let mut session = crate::editor::test_session();
        session.outliner.expanded.insert(ids[0]);
        let order = visible_order(
            &world,
            &session,
            &flat,
            &children,
            &roots,
            &handles,
            &names,
            "",
            false,
            Some(&visible),
        );
        assert_eq!(order, vec![ids[0], ids[1], ids[3]]);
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

    /// Переименование через снимки: имя меняется, история получает одну
    /// правку, undo возвращает прежнее. Группы тоже переименовываются.
    #[test]
    fn rename_commits_through_entity_edit() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let id = world.instances[0].id;
        let old = world.instances[0].name.clone();
        session.outliner.rename_buf = "Новое имя".into();
        commit_rename(&mut world, &mut session, id);
        assert_eq!(world.instances[0].name, "Новое имя");
        assert_eq!(session.outliner.renaming, None, "оверлей закрыт");
        assert!(!session.undo.is_empty(), "правка в истории");
        session.undo(&mut world);
        assert_eq!(world.instances[0].name, old, "undo вернул имя");

        // Пустой буфер — отмена без правки.
        session.outliner.rename_buf = "   ".into();
        let hist = session.undo.len();
        commit_rename(&mut world, &mut session, id);
        assert_eq!(session.undo.len(), hist, "пустое имя не пишется");

        // Пустышка — тот же путь.
        session.add_group(&mut world, (10.0, 10.0));
        let gid = world.groups.last().unwrap().id;
        session.outliner.rename_buf = "Корень уровня".into();
        commit_rename(&mut world, &mut session, gid);
        assert_eq!(world.groups.last().unwrap().name, "Корень уровня");
    }

    /// Пачка D&D: драгнутый вне выделения — только он; в выделении —
    /// всё выделение, предки первыми.
    #[test]
    fn moved_ids_orders_ancestors_first() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let ids: Vec<u64> = world.instances.iter().map(|o| o.id).collect();
        world.set_parent(1, Some(ids[0]));
        world.set_parent(2, Some(ids[1]));

        // Вне выделения — один.
        let v = moved_ids(&world, &session, ids[2]);
        assert_eq!(v, vec![ids[2]], "вне выделения — сам узел");

        // Якорь + мультиселект: ребёнок в выделении — пачка с предком.
        session.select_entity_slot(&world, EntitySlot::Object(1));
        session.toggle_extra_id(&world, ids[2]);
        let v = moved_ids(&world, &session, ids[2]);
        assert_eq!(
            v,
            vec![ids[1], ids[2]],
            "предок первым, потом ребёнок: {v:?}"
        );
    }

    /// Мульти-репарентинг одной undo-записью: оба узла под целью, undo
    /// возвращает прежних родителей разом.
    #[test]
    fn reparent_many_batches_undo() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let ids: Vec<u64> = world.instances.iter().map(|o| o.id).collect();
        // Цель — пустышка.
        session.add_group(&mut world, (10.0, 10.0));
        let gid = world.groups.last().unwrap().id;
        let names = build_name_map(&world);
        let hist = session.undo.len();

        reparent_many(
            &mut world,
            &mut session,
            &[ids[0], ids[1]],
            Some(gid),
            &names,
        );
        assert_eq!(world.instances[0].parent, Some(gid));
        assert_eq!(world.instances[1].parent, Some(gid));
        assert_eq!(session.undo.len(), hist + 1, "одна Batch-запись");

        session.undo(&mut world);
        assert_eq!(world.instances[0].parent, None, "undo разом");
        assert_eq!(world.instances[1].parent, None, "undo разом");
    }

    /// Замок: select_entity_slot отказывает, toggle_extra_id игнорирует,
    /// delete_selected не удаляет замкнутый якорь.
    #[test]
    fn locked_blocks_selection_and_delete() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let id = world.instances[0].id;
        session.locked.insert(id);
        session.select_entity_slot(&world, EntitySlot::Object(0));
        assert_eq!(session.selected, None, "замкнутый якорь не ставится");
        session.toggle_extra_id(&world, id);
        assert!(session.extra_selected.is_empty(), "в мультиселект не идёт");
        // Программный выбор + замок после него — удаление отказывает.
        session.locked.remove(&id);
        session.select_entity_slot(&world, EntitySlot::Object(0));
        session.locked.insert(id);
        let n = world.instances.len();
        session.delete_selected(&mut world);
        assert_eq!(world.instances.len(), n, "замкнутый не удалён");
    }

    /// «＋Canvas»: пустышка-носитель SceneCanvas (screen, doc пустой — .gui
    /// назначается в инспекторе выделенного), одна undo-запись, выделение на
    /// новой сущности, undo убирает её.
    #[test]
    fn add_canvas_spawns_canvas_group() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let n = world.groups.len();
        let hist = session.undo.len();

        session.add_canvas(&mut world, (10.0, 10.0));

        assert_eq!(world.groups.len(), n + 1, "группа-носитель добавлена");
        let g = world.groups.last().unwrap();
        assert!(g.name.starts_with("Canvas"), "имя «Canvas N»: {:?}", g.name);
        let canvas = g.canvas.as_ref().expect("компонент SceneCanvas");
        assert!(canvas.doc.is_empty(), "doc назначается вручную");
        assert_eq!(session.undo.len(), hist + 1, "одна undo-запись");
        assert_eq!(
            session.selected_group,
            Some(world.groups.len() - 1),
            "свежий Canvas выделен"
        );
        session.undo(&mut world);
        assert_eq!(world.groups.len(), n, "undo убрал canvas-группу");
    }

    /// Create → Physics: пресет создаёт реальный BodyParams и остаётся
    /// одной структурной undo-командой.
    #[test]
    fn create_physics_preset_is_single_undo() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let n = world.instances.len();
        let hist = session.undo.len();

        session.add_physics_primitive(
            &mut world,
            (10.0, 10.0),
            "sphere",
            graphon_physics::BodyKind::Dynamic,
            graphon_physics::ColliderKind::Sphere,
            false,
            "Dynamic Sphere",
        );

        assert_eq!(world.instances.len(), n + 1);
        let object = world.instances.last().unwrap();
        let physics = object.physics.expect("BodyParams");
        assert_eq!(physics.kind, graphon_physics::BodyKind::Dynamic);
        assert_eq!(physics.collider, graphon_physics::ColliderKind::Sphere);
        assert!(!physics.sensor);
        assert!(object.name.starts_with("Dynamic Sphere"));
        assert_eq!(session.undo.len(), hist + 1, "preset = один undo-шаг");

        session.undo(&mut world);
        assert_eq!(world.instances.len(), n, "undo снимает весь preset");
        session.redo(&mut world);
        let object = world.instances.last().expect("redo вернул preset");
        assert_eq!(
            object.physics.expect("physics after redo").collider,
            graphon_physics::ColliderKind::Sphere
        );
    }

    /// Trigger использует штатный sensor-флаг, NavMesh source — nav_source,
    /// Scatter/Foliage — реальный ScatterHost с типом и слоем.
    #[test]
    fn create_authoring_presets_store_runtime_components() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();

        session.add_trigger_volume(&mut world, (10.0, 10.0));
        let trigger = world.instances.last().unwrap();
        let p = trigger.physics.expect("trigger physics");
        assert!(p.sensor);
        assert_eq!(p.kind, graphon_physics::BodyKind::Static);
        assert_eq!(p.collider, graphon_physics::ColliderKind::Box);

        session.add_navmesh_source(&mut world, (10.0, 10.0), "plane");
        let nav = world.instances.last().unwrap();
        assert!(nav.nav_source);
        assert!(nav.physics.is_none());
        assert!(session.navmesh_window_open);

        session.add_scatter_host(&mut world, (10.0, 10.0));
        let scatter = world
            .instances
            .last()
            .unwrap()
            .scatter
            .as_ref()
            .expect("ScatterHost");
        assert_eq!(scatter.types.len(), 1);
        assert_eq!(scatter.layers.len(), 1);
        assert_eq!(session.tool, crate::editor::Tool::Scatter);
        assert!(session.scatter_window_open);

        let probe_count = world.probe_volumes.len();
        session.add_probe_volume(&mut world);
        assert_eq!(world.probe_volumes.len(), probe_count + 1);
        assert!(session.selected_world, "APV открывается через узел «Мир»");

        session.add_cinematic_camera(&mut world, (10.0, 10.0));
        assert!(world
            .cameras
            .last()
            .unwrap()
            .name
            .starts_with("Cinematic Camera"));
        assert!(session.sequence_open);

        session.add_camera_target(&mut world, (10.0, 10.0));
        assert!(world
            .groups
            .last()
            .unwrap()
            .name
            .starts_with("Camera Target"));

        let groups = world.groups.len();
        let history = session.undo.len();
        session.add_spline(&mut world, (10.0, 10.0));
        assert_eq!(world.groups.len(), groups + 1);
        let spline_group = world.groups.last().unwrap();
        assert!(spline_group.name.starts_with("Spline"));
        assert_eq!(spline_group.spline.as_ref().unwrap().points.len(), 3);
        assert!(world.spline_length(spline_group.id).unwrap() > 5.9);
        assert_eq!(
            session.undo.len(),
            history + 1,
            "Spline preset = один undo-шаг"
        );
        assert_eq!(session.selected_group, Some(world.groups.len() - 1));
        session.undo(&mut world);
        assert_eq!(world.groups.len(), groups);
        session.redo(&mut world);
        assert!(world.groups.last().unwrap().spline.is_some());
    }

    /// Спавн reflection-пробы (план «отражения объектами сцены»): нода
    /// добавляется, выделяется, undo/redo снимает/возвращает.
    #[test]
    fn add_reflection_probe_spawns_node() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let n = world.reflection_probe_nodes.len();
        let hist = session.undo.len();

        session.add_reflection_probe(&mut world, (10.0, 10.0));

        assert_eq!(world.reflection_probe_nodes.len(), n + 1, "проба добавлена");
        let v = world.reflection_probe_nodes.last().unwrap();
        assert!(v.name.starts_with("Проба отражений"), "имя: {:?}", v.name);
        assert_eq!(session.undo.len(), hist + 1, "одна undo-запись");
        assert_eq!(
            session.selected_reflection_probe,
            Some(world.reflection_probe_nodes.len() - 1),
            "свежая проба выделена"
        );
        session.undo(&mut world);
        assert_eq!(world.reflection_probe_nodes.len(), n, "undo убрал пробу");
        session.redo(&mut world);
        assert_eq!(
            world.reflection_probe_nodes.len(),
            n + 1,
            "redo вернул пробу"
        );
    }

    /// Редакторская видимость: скрытый огонь невидим, скрытая пустышка
    /// каскадом прячет ребёнка-объект, изоляция держит выделенных
    /// (+потомков) и прячет остальных.
    #[test]
    fn view_filter_hidden_cascade_isolation() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let ids: Vec<u64> = world.instances.iter().map(|o| o.id).collect();
        let light_id = world.lights[0].id;

        // Скрытый свет невидим (visible_in_editor — единая точка чтения).
        assert!(world.visible_in_editor(light_id));
        world.set_editor_hidden(light_id, true);
        assert!(!world.visible_in_editor(light_id));
        world.set_editor_hidden(light_id, false);
        assert!(world.visible_in_editor(light_id));

        // Скрытая пустышка каскадом прячет дочерний объект.
        session_add_group(&mut world);
        let gid = world.groups.last().unwrap().id;
        world.set_parent(0, Some(gid)).expect("прикрепление");
        assert!(world.visible_in_editor(ids[0]));
        world.set_editor_hidden(gid, true);
        assert!(!world.visible_in_editor(ids[0]), "каскад от предка");
        world.set_editor_hidden(gid, false);
        assert!(world.visible_in_editor(ids[0]));

        // Изоляция: выделенный + потомок видны, чужие корни — нет.
        world.set_parent(1, Some(ids[0])).expect("прикрепление");
        world.set_isolation(Some(&[ids[0]]));
        assert!(world.visible_in_editor(ids[0]));
        assert!(world.visible_in_editor(ids[1]), "потомок в keep");
        assert!(!world.visible_in_editor(ids[2]), "чужой корень скрыт");
        world.set_isolation(None);
        assert!(world.visible_in_editor(ids[2]), "снятие изоляции");
    }

    /// Хелпер теста: пустышка напрямую в мир (без сессии — шорткат).
    fn session_add_group(world: &mut World) {
        let t = glam::Mat4::IDENTITY;
        world.groups.push(crate::world::GroupNode {
            id: crate::scene::new_scene_id(),
            name: "Группа теста".into(),
            parent: None,
            local: t,
            transform: t,
            prev_transform: t,
            tags: Vec::new(),
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: None,
            spline: None,
        });
        world.recompute_hierarchy();
    }

    /// Явный порядок (v2): дети родителя сортируются по child_order —
    /// свет (пул позже объектов) с явным рангом раньше объекта; без записи
    /// — фолбэк, порядок плоского списка.
    #[test]
    fn build_tree_orders_children_by_child_order() {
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
                node: OutNode::Object(1),
                id: 3,
                parent: Some(1),
            },
        ];
        let mut order = crate::scene::HierarchyOrder::default();
        order.by_parent.insert(1, vec![3, 2]);
        let (roots, children) = build_tree(&nodes, &order);
        assert_eq!(roots, vec![0]);
        assert_eq!(children[0], vec![2, 1], "объект(id3) раньше света(id2)");
        let (roots, children) = build_tree(&nodes, &Default::default());
        assert_eq!(children[0], vec![1, 2], "фолбэк — порядок плоского списка");
    }

    /// Дроп «над строкой» (v2): чистый реордер корней — одна запись
    /// ChildOrder; undo возвращает фактический порядок, redo применяет.
    #[test]
    fn drop_at_reorders_roots_and_undoes() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let root_a = world
            .instances
            .iter()
            .find(|o| o.parent.is_none())
            .unwrap()
            .id;
        // Последний корень: перенос первого «над ним» точно меняет список.
        let root_b = world
            .instances
            .iter()
            .filter(|o| o.parent.is_none())
            .last()
            .unwrap()
            .id;
        assert_ne!(root_a, root_b);
        let names = build_name_map(&world);
        let before = world.resolved_child_order(None);
        let hist = session.undo.len();

        drop_at(
            &mut world,
            &mut session,
            &[root_a],
            root_b,
            DropMode::Above,
            &names,
        );

        let after = world.resolved_child_order(None);
        let ia = after.iter().position(|x| *x == root_a).expect("A в списке");
        let ib = after.iter().position(|x| *x == root_b).expect("B в списке");
        assert_eq!(ia + 1, ib, "A встал над B");
        assert_eq!(session.undo.len(), hist + 1, "одна запись истории");

        session.undo(&mut world);
        assert_eq!(
            world.resolved_child_order(None),
            before,
            "undo вернул прежний порядок"
        );
        session.redo(&mut world);
        let after = world.resolved_child_order(None);
        let ia = after.iter().position(|x| *x == root_a).unwrap();
        let ib = after.iter().position(|x| *x == root_b).unwrap();
        assert_eq!(ia + 1, ib, "redo вернул перестановку");
    }

    /// Дроп «над» при смене родителя (v2): репарент + порядок одной
    /// undo-записью (Batch), undo возвращает разом.
    #[test]
    fn drop_at_cross_parent_single_undo() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        session.add_group(&mut world, (10.0, 10.0));
        let gid = world.groups.last().unwrap().id;
        let root_a = world
            .instances
            .iter()
            .find(|o| o.parent.is_none())
            .unwrap()
            .id;
        let a_idx = world.instances.iter().position(|o| o.id == root_a).unwrap();
        // Ребёнок группы — цель дропа.
        world.set_parent(1, Some(gid)).expect("объект под группой");
        let child_id = world.instances[1].id;
        let names = build_name_map(&world);
        let hist = session.undo.len();

        drop_at(
            &mut world,
            &mut session,
            &[root_a],
            child_id,
            DropMode::Above,
            &names,
        );

        assert_eq!(
            world.instances[a_idx].parent,
            Some(gid),
            "репарент под группу"
        );
        assert_eq!(
            world.resolved_child_order(Some(gid)).first(),
            Some(&root_a),
            "встал над прежним ребёнком"
        );
        assert_eq!(
            session.undo.len(),
            hist + 1,
            "репарент+порядок одной записью"
        );

        session.undo(&mut world);
        assert_eq!(
            world.instances[a_idx].parent, None,
            "undo вернул корень разом"
        );
    }
}
