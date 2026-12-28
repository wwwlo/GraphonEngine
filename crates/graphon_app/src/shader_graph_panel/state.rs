//! PanelState/NodeClipboard: загрузка/сохранение/модель/экспорт WGSL, save_open_graph (этап R9: механический вынос из shader_graph_panel.rs без изменения логики).
use super::*;

pub(super) enum SourceMode {
    Preview,
    Export,
}

/// Состояние панели (живёт в EditorSession — переживает кадры).
pub struct PanelState {
    /// Живой граф редактора (копия нод + позиции).
    pub snarl: Snarl<SgNode>,
    /// Какой ассет загружен (rel-путь; пустая строка — новый несохранённый).
    pub loaded: Option<String>,
    /// Имя из ассета (заголовок/имя файла при первом сохранении).
    pub name: String,
    /// Класс графа (набор выходных нод и семантика).
    pub kind: SgKind,
    /// Состояние растеризации (SG27f): cull/zwrite (Surface), +blend
    /// (Glass) — настройки графа, как Target Settings в Unity SG.
    pub render_state: shader_graph::SgRenderState,
    pub post_stage: shader_graph::PostStage,
    /// Настройки пробы экрана (SG50, Glass): None — дефолты шаблона.
    pub probe: Option<shader_graph::SgProbe>,
    /// Параметры графа (SG8): таблица редактируется тулбаром панели,
    /// значения дефолтов — прямо в строках.
    pub params: Vec<shader_graph::SgParam>,
    /// Legacy declarations stay linked to NamedConst readers and WGSL imports.
    /// Editing a reader changes the shared value without exposing a Blackboard table.
    pub consts: Vec<shader_graph::SgConst>,
    /// Загруженный ассет целиком (SG22e): источник free-полей
    /// (resources/entry/structs/…), которые панель не редактирует, —
    /// [`PanelState::model`] возвращает их из base, иначе сохранение
    /// стирало бы их (панель правит только ноды/params/consts).
    pub base: Option<ShaderGraph>,
    /// Kept separate from Blackboard without expanding the dock layout.
    pub stage_io_open: bool,
    pub texture_migration_notice: usize,
    pub texture_migrate_requested: bool,
    /// Показать сгенерированный WGSL.
    pub wgsl_open: bool,
    /// Показать колонку «Детали» (аналог Details в UE Material Editor).
    pub details_open: bool,
    /// Показать колонку «Blackboard» (SG22b — параметры графа как в Unity
    /// Shader Graph; заменила блок «Параметры» над холстом).
    pub blackboard_open: bool,
    /// Поиск по параметрам Blackboard (SG22b).
    pub param_search: String,
    /// Показать колонку «Ноды» (палитра: поиск + добавление на холст).
    pub palette_open: bool,
    /// Поиск по палитре нод.
    pub palette_search: String,
    /// Трансформ и рект холста прошлого кадра (пишет [`snarl_ui`]): палитра
    /// спавнит кликом в центр видимого (экран → координаты холста).
    pub canvas_view: Option<(egui::emath::TSTransform, egui::Rect)>,
    pub(crate) blackboard: crate::sg_blackboard::BlackboardState,
    /// Выделение snarl прошлого кадра (индексы NodeId; пишет [`snarl_ui`],
    /// читает [`details_ui`] — отставание на кадр незаметно).
    pub selected: Vec<usize>,
    /// Черновик правки дефолта пина (SD3): (нода, порт, буфер) —
    /// семантические выражения («in.uv») правятся через явное «✎»,
    /// буфер держит текст между кадрами.
    pub defaults_edit: Option<(u64, String, String)>,
    /// mtime .gsg на момент загрузки/сохранения (SG24c): вотчер и внешние
    /// редакторы меняют файл — панель обязана увидеть это до «Сохранить»,
    /// иначе сохранение молча откатит внешнюю правку. None — новый граф.
    pub loaded_mtime: Option<std::time::SystemTime>,
    /// Есть правки со времени загрузки/сохранения (SG24c): отличает «просто
    /// перечитать файл» от конфликта с пользовательской работой.
    pub dirty: bool,
    /// Внешняя смена .gsg при несохранённых правках (SG24c): панель
    /// показывает предупреждение и кнопку «Перечитать с диска»; снимается
    /// сохранением (оставить своё) или перечиткой (оставить чужое).
    pub conflict: bool,
    /// Открытый подграф (SG10c): snarl показывает его внутренности вместо
    /// основного списка; model() маршрутизирует видимые ноды в запись.
    pub open_subgraph: Option<u64>,
    /// Превью нод (как в Unreal/Unity): миниатюра выхода каждой вычислимой
    /// ноды в теле узла ([`crate::sg_node_preview`]).
    pub previews_on: bool,
    /// СКМ на холсте: кнопка зажата (перехват в UiPanel::on_window_event —
    /// см. frame.rs; egui события не видит, панель считает пан сама).
    pub mmb_down: bool,
    /// Позиция курсора прошлого кадра при живом СКМ-пане.
    pub mmb_last: Option<egui::Pos2>,
    /// Прямоугольник док-панели прошлого кадра: поверхность холста для
    /// DnD из браузера (drop там не съедается браузером — см.
    /// content_browser::sg_canvas_surface).
    pub dock_rect: Option<egui::Rect>,
    /// Кэш превью (текстуры по id нод) — живёт в панели, переживает кадры.
    pub node_previews: crate::sg_node_preview::NodePreviews,
    /// Буфер обмена нодами холста (копипаст как в Unity SG): ноды +
    /// внутренние рёбра + класс графа (фильтр при вставке в другой граф).
    /// Живёт вне ассета — переживает смену графа (вставка кросс-граф).
    pub clipboard: Option<NodeClipboard>,
    /// Кадр, для которого верхний холст под курсором принимает клавиши.
    pub(crate) shortcut_frame: Option<u64>,
    /// Применяется при отрисовке графа внутри снимка undo.
    pub(crate) pending_node_action: Option<(u64, NodeAction)>,
    /// Счётчик вставок подряд: позиции каждой следующей вставки смещаются
    /// дальше, чтобы вставки не ложились друг на друга.
    pub paste_count: u32,
    /// Миникарта холста (Unity SG): точки нод + рамка вьюпорта.
    pub minimap_on: bool,
    /// Пан от миникарты к следующему кадру (экранные px; применяет
    /// current_transform, как СКМ-пан).
    pub minimap_pan: Option<egui::Vec2>,
    /// Главное превью материала графа (SG27e, как main preview в Unity SG):
    /// тайл в углу холста с выбором меша.
    pub mat_preview_on: bool,
    /// Меш главного превью: сфера/плоскость/куб.
    pub preview_mesh: graphon_render::mesh::MeshId,
    /// Счётчик правок графа: в ключе превью — кадр пересчитывается после
    /// каждой структурной/значенческой правки (*changed в body_ui).
    pub mat_preview_seq: u64,
    /// Раскладка и команды над выделением не сливаются с предыдущей правкой.
    pub separate_undo_step: bool,
    /// Стек drill-down функций (волна .gsf-2): даблклик FunctionCall
    /// открывает тело .gsf в этой же панели; кадры — снапшоты вызывающих
    /// графов на момент входа.
    pub fn_drill: Vec<FnDrillFrame>,
    /// Несохранённые правки функций, покинутых drill-out'ом: rel →
    /// (модель, dirty, mtime файла на момент ухода). Восстанавливаются
    /// при повторном входе, чистятся при сохранении; внешняя смена файла
    /// (mtime разошёлся) — дисковая версия главнее кеша.
    pub fn_reentry:
        std::collections::BTreeMap<String, (ShaderGraph, bool, Option<std::time::SystemTime>)>,
}

/// Кадр drill-down функции (волна .gsf-2): снапшот вызывающего графа на
/// момент входа — выход восстанавливает его через load_from.
#[derive(Clone)]
pub struct FnDrillFrame {
    /// Модель вызывающего графа (model() на момент входа).
    pub graph: ShaderGraph,
    /// rel вызывающего ассета (пусто — несохранённый граф).
    pub loaded: Option<String>,
    /// Имя вызывающего графа (текст крошки).
    pub name: String,
    /// Были ли правки у вызывающего на момент входа.
    pub dirty: bool,
    /// Точка отсчёта внешних смен вызывающего файла (SG24c).
    pub mtime: Option<std::time::SystemTime>,
    /// Открытый подграф (SG10c) на момент входа: выход возвращает вид.
    pub open_subgraph: Option<u64>,
}

/// Фрагмент графа в буфере обмена нодами: сериализация не нужна (буфер
/// живёт только внутри сессии редактора).
#[derive(Clone)]
pub struct NodeClipboard {
    /// Класс графа-источника: вставка в граф другого класса отклоняется
    /// (наборы нод классов непересекаемы — как фильтр палитры).
    pub kind: SgKind,
    pub nodes: Vec<SgNode>,
    /// Рёбра, оба конца которых в `nodes`.
    pub edges: Vec<shader_graph::SgEdge>,
    source: Option<String>,
    constants: Vec<shader_graph::SgConst>,
    texture_properties: Vec<shader_graph::SgParam>,
}

/// Спавн обычной ноды или целой Repeat-зоны. Все пути палитры/меню/DnD идут
/// через эту функцию, поэтому одиночный Repeat Input в модели не появляется.
pub(crate) fn insert_node_kind(
    snarl: &mut Snarl<SgNode>,
    next_id: u64,
    pos: egui::Pos2,
    kind: SgNodeKind,
) -> Vec<egui_snarl::NodeId> {
    if let Some((_, accs, breakable)) = kind.repeat_shape() {
        let input = snarl.insert_node(
            pos,
            SgNode::new(
                next_id,
                [pos.x, pos.y],
                SgNodeKind::RepeatInput {
                    zone: next_id,
                    accs,
                    breakable,
                },
            ),
        );
        let out_pos = pos + egui::vec2(320.0, 0.0);
        let output = snarl.insert_node(
            out_pos,
            SgNode::new(
                next_id + 1,
                [out_pos.x, out_pos.y],
                SgNodeKind::RepeatOutput {
                    zone: next_id,
                    accs,
                    breakable,
                },
            ),
        );
        return vec![input, output];
    }
    vec![snarl.insert_node(pos, SgNode::new(next_id, [pos.x, pos.y], kind))]
}

/// Дополнить выделение парными половинами Repeat-зон в текущем виде.
pub(crate) fn with_repeat_partners(snarl: &Snarl<SgNode>, ids: &[u64]) -> Vec<u64> {
    let selected: std::collections::HashSet<u64> = ids.iter().copied().collect();
    let zones: std::collections::HashSet<u64> = snarl
        .nodes()
        .filter(|node| selected.contains(&node.id))
        .filter_map(|node| node.kind.repeat_zone())
        .collect();
    let mut out = ids.to_vec();
    out.extend(
        snarl
            .nodes()
            .filter(|node| {
                node.kind
                    .repeat_zone()
                    .is_some_and(|zone| zones.contains(&zone))
            })
            .map(|node| node.id),
    );
    out.sort_unstable();
    out.dedup();
    out
}

/// Удаление по стабильным SgNode.id: Snarl NodeId сдвигается после remove.
pub(crate) fn remove_sg_nodes(snarl: &mut Snarl<SgNode>, ids: &[u64]) {
    for id in with_repeat_partners(snarl, ids) {
        if let Some((nid, _, _)) = snarl.nodes_pos_ids().find(|(_, _, node)| node.id == id) {
            snarl.remove_node(nid);
        }
    }
}

/// Контекстное «Удалить» тоже сохраняет инвариант Repeat-пары.
pub(crate) fn remove_node_and_repeat_partner(snarl: &mut Snarl<SgNode>, node: egui_snarl::NodeId) {
    if let Some(id) = snarl.get_node(node).map(|node| node.id) {
        remove_sg_nodes(snarl, &[id]);
    }
}

impl Default for PanelState {
    fn default() -> Self {
        PanelState {
            snarl: Snarl::new(),
            loaded: None,
            name: String::new(),
            kind: SgKind::Surface,
            params: Vec::new(),
            consts: Vec::new(),
            base: None,
            stage_io_open: false,
            texture_migration_notice: 0,
            texture_migrate_requested: false,
            wgsl_open: false,
            details_open: true,
            blackboard_open: true,
            param_search: String::new(),
            palette_open: false,
            palette_search: String::new(),
            canvas_view: None,
            blackboard: Default::default(),
            selected: Vec::new(),
            defaults_edit: None,
            open_subgraph: None,
            previews_on: true,
            node_previews: Default::default(),
            mmb_down: false,
            mmb_last: None,
            dock_rect: None,
            loaded_mtime: None,
            dirty: false,
            conflict: false,
            post_stage: Default::default(),
            render_state: shader_graph::SgRenderState::default(),
            probe: None,
            clipboard: None,
            shortcut_frame: None,
            pending_node_action: None,
            paste_count: 0,
            minimap_on: false,
            minimap_pan: None,
            mat_preview_on: false,
            preview_mesh: graphon_render::mesh::MeshId::SPHERE,
            mat_preview_seq: 0,
            separate_undo_step: false,
            fn_drill: Vec::new(),
            fn_reentry: std::collections::BTreeMap::new(),
        }
    }
}

impl PanelState {
    /// Return true only when this call successfully opened a different file.
    pub fn ensure_loaded(&mut self, rel: &str) -> bool {
        // Drill-down функции (волна .gsf-2): панель показывает тело .gsf, а
        // сессия указывает на вызывающий граф — не перезагружать. Чужой
        // файл из браузера — стек сбрасывается, грузится запрошенный.
        if !self.fn_drill.is_empty() {
            let from = self.fn_drill.last().and_then(|f| f.loaded.as_deref());
            if from == Some(rel) || self.loaded.as_deref() == Some(rel) {
                return false;
            }
            self.fn_drill.clear();
            self.fn_reentry.clear();
        }
        if self.loaded.as_deref() == Some(rel) {
            return false;
        }
        let resolved = crate::gltf::resolve_asset_path(rel);
        match std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|t| ShaderGraph::from_gsg_str(&t).map_err(|e| e.to_string()))
        {
            Ok(g) => {
                self.load_from(g, rel);
                true
            }
            Err(e) => {
                log::warn!("шейдер-граф «{rel}»: {e}");
                self.loaded = Some(rel.to_string());
                false
            }
        }
    }

    /// Новый пустой граф (редактирование без ассета).
    pub fn ensure_blank(&mut self) {
        if self.loaded.is_some() {
            return;
        }
        self.load_from(ShaderGraph::new_surface("Новый граф"), "");
    }

    /// Загрузить граф в снarl (крейт-видимо: тесты Деталей собирают графы
    /// в панель напрямую).
    pub(crate) fn load_from(&mut self, g: ShaderGraph, rel: &str) {
        self.blackboard.reset_document();
        self.load_snarl_from(&g.nodes, &g.edges);
        self.open_subgraph = None;
        self.texture_migration_notice = 0;
        self.texture_migrate_requested = false;
        self.name = g.name.clone();
        self.kind = g.kind;
        self.render_state = g.render_state;
        self.post_stage = g.post_stage;
        self.probe = g.probe;
        self.params = g.params.clone();
        self.consts = g.consts.clone();
        self.base = Some(g);
        self.loaded = Some(rel.to_string());
        // SG24c: точка отсчёта внешних смен файла; правок и конфликта нет.
        self.loaded_mtime = if rel.is_empty() {
            None
        } else {
            std::fs::metadata(crate::gltf::resolve_asset_path(rel))
                .and_then(|m| m.modified())
                .ok()
        };
        self.dirty = false;
        self.conflict = false;
    }

    /// Заменить граф пресетом «Unlit» (кнопка в «Деталях»): правка, а не
    /// загрузка — ассет/mtime/base остаются, dirty поднимается здесь.
    pub(crate) fn apply_unlit_preset(&mut self) {
        let g = ShaderGraph::new_unlit(&self.name);
        self.load_snarl_from(&g.nodes, &g.edges);
        self.open_subgraph = None;
        self.params = g.params.clone();
        self.consts = g.consts.clone();
        self.selected.clear();
        self.defaults_edit = None;
        self.dirty = true;
    }

    /// Заменить граф пресетом «Custom Lighting» (аналог Unity Shader Graph
    /// Custom Lighting): ламберт от солнца × тень + ambient + цикл точечных
    /// огней в emissive. Правка, а не загрузка — как unlit-пресет.
    pub(crate) fn apply_custom_lighting_preset(&mut self) {
        let g = ShaderGraph::new_custom_lighting(&self.name);
        self.load_snarl_from(&g.nodes, &g.edges);
        self.open_subgraph = None;
        self.params = g.params.clone();
        self.consts = g.consts.clone();
        self.selected.clear();
        self.defaults_edit = None;
        self.dirty = true;
    }

    /// Залить snarl списком нод/рёбер (основной вид или внутренности
    /// подграфа — SG10c).
    pub(crate) fn load_snarl_from(&mut self, nodes: &[SgNode], edges: &[shader_graph::SgEdge]) {
        self.pending_node_action = None;
        self.shortcut_frame = None;
        self.snarl = Snarl::new();
        for n in nodes {
            self.snarl
                .insert_node(egui::Pos2::new(n.pos[0], n.pos[1]), n.clone());
        }
        for e in edges {
            let from = match nodes.iter().position(|n| n.id == e.from_node) {
                Some(i) => OutPinId {
                    node: egui_snarl::NodeId(i),
                    output: e.from_port as usize,
                },
                None => continue,
            };
            let to = match nodes.iter().position(|n| n.id == e.to_node) {
                Some(i) => InPinId {
                    node: egui_snarl::NodeId(i),
                    input: e.to_port as usize,
                },
                None => continue,
            };
            self.snarl.connect(from, to);
        }
    }

    /// Войти в подграф (SG10c): snarl показывает внутренности записи.
    pub(crate) fn enter_subgraph(&mut self, sub: u64) {
        // Смена вида теряет snarl — текущий вид сперва коммитится в base.
        self.commit_view();
        let Some((rec_nodes, rec_edges)) = self
            .base
            .as_ref()
            .and_then(|b| b.subgraphs.iter().find(|r| r.id == sub))
            .map(|r| (r.nodes.clone(), r.edges.clone()))
        else {
            return;
        };
        self.load_snarl_from(&rec_nodes, &rec_edges);
        self.open_subgraph = Some(sub);
    }

    /// Выйти из подграфа: snarl — основной список.
    pub(crate) fn exit_subgraph(&mut self) {
        self.commit_view();
        let Some((nodes, edges)) = self
            .base
            .as_ref()
            .map(|b| (b.nodes.clone(), b.edges.clone()))
        else {
            self.open_subgraph = None;
            return;
        };
        self.load_snarl_from(&nodes, &edges);
        self.open_subgraph = None;
    }

    /// Текущий вид (основной список или запись подграфа) — в base.
    pub(crate) fn commit_view(&mut self) {
        let g = self.model();
        self.base = Some(g);
    }

    // ── Drill-down функций (волна .gsf-2) ────────────────────────────────

    /// Войти в тело функции: текущий вид — снапшот в стек, панель
    /// показывает .gsf. Несохранённые правки этой функции с прошлого визита
    /// восстанавливаются из кеша повторного входа.
    pub(crate) fn enter_function(&mut self, fg: ShaderGraph, rel: &str) {
        if self.conflict {
            return; // решение по внешней смене — до навигации
        }
        let frame = FnDrillFrame {
            graph: self.model(),
            loaded: self.loaded.clone(),
            name: self.name.clone(),
            dirty: self.dirty,
            mtime: self.loaded_mtime,
            open_subgraph: self.open_subgraph,
        };
        self.fn_drill.push(frame);
        if let Some((g, dirty, cached_mtime)) = self.fn_reentry.remove(rel) {
            // Кеш главнее, только пока файл не менялся снаружи: смена mtime
            // = внешняя правка — дисковая версия главнее несохранённых
            // правок кеша (reload() их уже чистит, это страховка).
            let cur = std::fs::metadata(crate::gltf::resolve_asset_path(rel))
                .and_then(|m| m.modified())
                .ok();
            if cur == cached_mtime {
                self.load_from(g, rel);
                self.dirty = dirty;
                return;
            }
            log::info!("функция {rel} менялась снаружи — правки кеша отброшены");
        }
        self.load_from(fg, rel);
    }

    /// Открыть тело функции .gsf в панели (даблклик по вызову / кнопка в
    /// «Деталях»): функция догружается в мир, если её ещё нет.
    pub(crate) fn enter_function_from_world(&mut self, world: &mut World, uid: u64, path: &str) {
        if self.conflict {
            return;
        }
        let uid = if uid != 0 && world.shader_functions.contains_key(&uid) {
            uid
        } else {
            world.shader_function_uid_of(path)
        };
        let uid = if uid == 0 || !world.shader_functions.contains_key(&uid) {
            match world.load_shader_function(path) {
                Ok(u) => u,
                Err(e) => {
                    log::warn!("открыть функцию «{path}»: {e}");
                    return;
                }
            }
        } else {
            uid
        };
        let Some(f) = world.shader_functions.get(&uid) else {
            return;
        };
        let (fg, rel) = (f.graph.clone(), f.rel.clone());
        self.enter_function(fg, &rel);
    }

    /// Выйти из тела функции на уровень выше: текущая функция с правками —
    /// в кеш повторного входа, кадр стека — обратно в панель.
    pub(crate) fn exit_function(&mut self) -> bool {
        let Some(frame) = self.fn_drill.pop() else {
            return false;
        };
        if self.dirty {
            if let Some(rel) = self.loaded.clone().filter(|r| !r.is_empty()) {
                let g = self.model();
                let mtime = std::fs::metadata(crate::gltf::resolve_asset_path(&rel))
                    .and_then(|m| m.modified())
                    .ok();
                self.fn_reentry.insert(rel, (g, true, mtime));
            }
        }
        self.load_from(frame.graph, frame.loaded.as_deref().unwrap_or(""));
        if let Some(sub) = frame.open_subgraph {
            self.enter_subgraph(sub);
        }
        self.dirty = frame.dirty;
        self.loaded_mtime = frame.mtime;
        true
    }

    /// Вернуться на уровень крошки `depth` (0 — исходный граф).
    pub(crate) fn exit_function_to(&mut self, depth: usize) {
        while self.fn_drill.len() > depth && self.exit_function() {}
    }

    /// Заменить модель целиком (структурные действия подграфов): base и
    /// snarl из нового графа, правка незаписана (dirty).
    pub(crate) fn replace_model(&mut self, g: ShaderGraph) {
        self.load_snarl_from(&g.nodes, &g.edges);
        self.open_subgraph = None;
        self.base = Some(g);
        self.dirty = true;
    }

    pub(crate) fn can_migrate_texture_draft(&self) -> bool {
        let raw = matches!(self.kind, SgKind::Free | SgKind::Function);
        let legal_path = self.loaded.as_deref().is_some_and(|rel| match self.kind {
            SgKind::Function => rel.ends_with(".gsf"),
            SgKind::Surface | SgKind::MaterialPass | SgKind::Free => rel.ends_with(".gsg"),
            _ => false,
        });
        if self.conflict || !legal_path {
            return false;
        }
        let candidate = |node: &SgNode| {
            matches!(node.kind, SgNodeKind::FreeCall { .. }) == raw
                && shader_graph::is_legacy_texture_candidate(&node.kind)
        };
        let source = |node: &SgNode| {
            let ty = match &node.kind {
                SgNodeKind::FreeGlobal { ty, .. } | SgNodeKind::FunctionInput { ty, .. } => ty,
                _ => return false,
            };
            let ty = shader_graph::sg_type_of_wgsl_public(ty);
            // Raw array sampling intentionally retains WGSL index clamping;
            // checked SampleImage arrays would change that ABI.
            [
                shader_graph::SgSampleView::D2,
                shader_graph::SgSampleView::D3,
                shader_graph::SgSampleView::Cube,
            ]
            .into_iter()
            .any(|view| ty == view.resource_type())
        };
        let scope_candidate = |nodes: &[SgNode], edges: &[shader_graph::SgEdge]| {
            if !raw {
                return nodes.iter().any(candidate);
            }
            edges.iter().any(|edge| {
                edge.from_port == 0
                    && edge.to_port == 0
                    && nodes
                        .iter()
                        .any(|node| node.id == edge.from_node && source(node))
                    && nodes
                        .iter()
                        .any(|node| node.id == edge.to_node && candidate(node))
            })
        };
        let active = if raw {
            self.snarl.wires().any(|(from, to)| {
                from.output == 0
                    && to.input == 0
                    && self.snarl.get_node(from.node).is_some_and(source)
                    && self.snarl.get_node(to.node).is_some_and(candidate)
            })
        } else {
            self.snarl.nodes().any(candidate)
        };
        active
            || self.base.as_ref().is_some_and(|graph| {
                (self.open_subgraph.is_some() && scope_candidate(&graph.nodes, &graph.edges))
                    || graph
                        .subgraphs
                        .iter()
                        .filter(|sub| Some(sub.id) != self.open_subgraph)
                        .any(|sub| scope_candidate(&sub.nodes, &sub.edges))
            })
    }

    /// Следующий свободный id ноды: глобально по base (основной список +
    /// все записи подграфов) и snarl — иначе спавн внутри подграфа дал бы
    /// коллизию с id основного списка.
    pub(crate) fn next_node_id(&self) -> u64 {
        let from_base = self
            .base
            .as_ref()
            .map(shader_graph::max_node_id)
            .unwrap_or(0);
        let from_snarl = self.snarl.nodes().map(|n| n.id).max().unwrap_or(0);
        from_base.max(from_snarl) + 1
    }

    /// Подграф привязан к исходному .gsg, а выход каждой стадии уникален.
    pub(crate) fn copyable_selection(&self) -> impl Iterator<Item = &egui_snarl::Node<SgNode>> {
        self.selected
            .iter()
            .filter_map(|&i| self.snarl.get_node_info(egui_snarl::NodeId(i)))
            .filter(|n| {
                !matches!(
                    n.value.kind,
                    SgNodeKind::Subgraph { .. }
                        | SgNodeKind::SurfaceOutput
                        | SgNodeKind::VolumeOutput
                        | SgNodeKind::DecalOutput
                        | SgNodeKind::MaterialPassOutput { .. }
                        | SgNodeKind::GlassOutput
                        | SgNodeKind::PostOutput
                        | SgNodeKind::SkyOutput
                        | SgNodeKind::ComputeOutput
                        | SgNodeKind::ParticleOutput
                        | SgNodeKind::VertexOutput
                        | SgNodeKind::FreeVertexOutput
                        | SgNodeKind::FunctionOutput { .. }
                        | SgNodeKind::FreeOutput { .. }
                )
            })
    }

    /// Выделенные ноды + рёбра с обоими концами в выделении как буфер.
    pub(crate) fn extract_selection(&self) -> Option<NodeClipboard> {
        let ids: Vec<u64> = self.copyable_selection().map(|n| n.value.id).collect();
        if ids.is_empty() {
            return None;
        }
        let ids = with_repeat_partners(&self.snarl, &ids);
        let in_sel = |id: u64| ids.binary_search(&id).is_ok();
        let nodes: Vec<SgNode> = self
            .snarl
            .nodes_pos()
            .filter(|(_, n)| in_sel(n.id))
            // Перетаскивание обновляет позицию в snarl, а не в SgNode.
            .map(|(pos, n)| SgNode {
                pos: [pos.x, pos.y],
                ..n.clone()
            })
            .collect();
        let edges: Vec<shader_graph::SgEdge> = self
            .snarl
            .wires()
            .filter_map(|(o, i)| {
                let (from_node, from_port) = (self.snarl.get_node(o.node)?.id, o.output as u32);
                let (to_node, to_port) = (self.snarl.get_node(i.node)?.id, i.input as u32);
                in_sel(from_node)
                    .then_some(shader_graph::SgEdge {
                        from_node,
                        from_port,
                        to_node,
                        to_port,
                    })
                    .filter(|e| in_sel(e.to_node))
            })
            .collect();
        let constants = self
            .consts
            .iter()
            .filter(|constant| {
                nodes.iter().any(|node| {
                    matches!(&node.kind, SgNodeKind::NamedConst { name, ty }
                if name == &constant.name && *ty == constant.ty)
                })
            })
            .cloned()
            .collect();
        let texture_properties = self.params.iter().filter(|property| nodes.iter().any(|node| {
            matches!(&node.kind, SgNodeKind::TextureAssetParameter { name, .. } | SgNodeKind::TextureArrayParameter { name } | SgNodeKind::ParamTexture { name, .. }
                if name == &property.name)
        })).cloned().collect();
        Some(NodeClipboard {
            kind: self.kind,
            nodes,
            edges,
            source: self.loaded.clone(),
            constants,
            texture_properties,
        })
    }

    /// Clipboard references from another graph require their declarations.
    /// Preserve any declaration already used in the destination graph.
    fn import_clipboard_bindings(
        &mut self,
        cb: &NodeClipboard,
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        fn next_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
            if !taken(name) {
                return name.into();
            }
            (2..)
                .map(|i| format!("{name}_{i}"))
                .find(|n| !taken(n))
                .unwrap()
        }
        let mut constants = HashMap::new();
        let mut properties = HashMap::new();
        if self.loaded == cb.source {
            return (constants, properties);
        }
        for source in &cb.constants {
            if self.consts.contains(source) {
                continue;
            }
            let name = next_name(&source.name, |name| {
                self.consts.iter().any(|c| c.name == name)
                    || self.params.iter().any(|p| p.name == name)
            });
            constants.insert(source.name.clone(), name.clone());
            self.consts.push(shader_graph::SgConst {
                name,
                ..source.clone()
            });
        }
        for source in &cb.texture_properties {
            if self.params.contains(source) {
                continue;
            }
            let name = next_name(&source.name, |name| {
                self.consts.iter().any(|c| c.name == name)
                    || self.params.iter().any(|p| p.name == name)
            });
            properties.insert(source.name.clone(), name.clone());
            self.params.push(shader_graph::SgParam {
                name,
                ..source.clone()
            });
        }
        (constants, properties)
    }

    /// Вставить буфер: свежие id (глобальный next_node_id — вставка внутри
    /// подграфа не должна коллидировать с основным списком), смещение
    /// позиций, внутренние рёбра; выделение переходит на вставленное.
    fn insert_clipboard(&mut self, cb: &NodeClipboard, offset: egui::Vec2) {
        debug_assert_eq!(cb.kind, self.kind);
        let (constants, properties) = self.import_clipboard_bindings(cb);
        let mut next = self.next_node_id();
        // SgNode.id → (fresh id, NodeId snarl) — рёбра шьём напрямую.
        let mut id_map: HashMap<u64, (u64, egui_snarl::NodeId)> = HashMap::new();
        self.selected.clear();
        for n in &cb.nodes {
            let fresh = next;
            next += 1;
            let mut node = n.clone();
            match &mut node.kind {
                SgNodeKind::NamedConst { name, .. } => {
                    if let Some(new_name) = constants.get(name) {
                        name.clone_from(new_name);
                    }
                }
                SgNodeKind::ParamTexture { name, .. }
                | SgNodeKind::TextureAssetParameter { name, .. }
                | SgNodeKind::TextureArrayParameter { name } => {
                    if let Some(new_name) = properties.get(name) {
                        name.clone_from(new_name);
                    }
                }
                _ => {}
            }
            node.id = fresh;
            let pos = egui::Pos2::from(n.pos) + offset;
            node.pos = pos.into();
            let nid = self.snarl.insert_node(pos, node);
            self.selected.push(nid.0);
            id_map.insert(n.id, (fresh, nid));
        }
        // Зона вставленной пары = свежий id её Input; общий zone исходного
        // буфера нельзя сохранять — он уже занят исходными нодами.
        let zone_map: HashMap<u64, u64> = cb
            .nodes
            .iter()
            .filter_map(|node| match &node.kind {
                SgNodeKind::RepeatInput { zone, .. } => {
                    id_map.get(&node.id).map(|(fresh, _)| (*zone, *fresh))
                }
                _ => None,
            })
            .collect();
        for old in &cb.nodes {
            let Some(old_zone) = old.kind.repeat_zone() else {
                continue;
            };
            let Some(&(fresh, nid)) = id_map.get(&old.id) else {
                continue;
            };
            let new_zone = zone_map.get(&old_zone).copied().unwrap_or(fresh);
            if let Some(node) = self.snarl.get_node_mut(nid) {
                node.kind.set_repeat_zone(new_zone);
            }
        }
        for e in &cb.edges {
            let Some((_, from_nid)) = id_map.get(&e.from_node) else {
                continue;
            };
            let Some((_, to_nid)) = id_map.get(&e.to_node) else {
                continue;
            };
            let _ = self.snarl.connect(
                OutPinId {
                    node: *from_nid,
                    output: e.from_port as usize,
                },
                InPinId {
                    node: *to_nid,
                    input: e.to_port as usize,
                },
            );
        }
        self.dirty = true;
    }

    fn store_clipboard(&mut self, cb: NodeClipboard) {
        self.clipboard = Some(cb);
        self.paste_count = 0;
    }

    pub(crate) fn copy_selection(&mut self) {
        if let Some(cb) = self.extract_selection() {
            self.store_clipboard(cb);
        }
    }

    /// Удаляем только то, что попало в новый буфер, включая партнёров Repeat.
    pub(crate) fn cut_selection(&mut self) -> bool {
        let Some(cb) = self.extract_selection() else {
            return false;
        };
        let ids: Vec<_> = cb.nodes.iter().map(|n| n.id).collect();
        self.store_clipboard(cb);
        self.remove_selection(&ids);
        true
    }

    pub(crate) fn can_paste(&self) -> bool {
        self.clipboard
            .as_ref()
            .is_some_and(|cb| cb.kind == self.kind)
    }

    /// Ctrl+V: вставка буфера с нарастающим смещением.
    pub(crate) fn paste_selection(&mut self) -> bool {
        if !self.can_paste() {
            return false;
        }
        let cb = self.clipboard.take().expect("совместимый буфер");
        self.paste_count += 1;
        self.insert_clipboard(&cb, egui::Vec2::splat(40.0 * self.paste_count as f32));
        self.clipboard = Some(cb);
        true
    }

    /// Ctrl+D: дубль выделения рядом (буфер обмена не трогаем).
    pub(crate) fn duplicate_selection(&mut self) -> bool {
        let Some(cb) = self.extract_selection() else {
            return false;
        };
        self.insert_clipboard(&cb, egui::Vec2::splat(40.0));
        true
    }

    /// Shift+D: верхний копируемый узел выделения (при равенстве — левый) под курсором.
    pub(crate) fn duplicate_selection_at(&mut self, cursor: egui::Pos2) -> bool {
        let Some(cb) = self.extract_selection() else {
            return false;
        };
        // Неявно добавленный напарник Repeat следует за выделением, а не задаёт якорь.
        let anchor = self
            .copyable_selection()
            .map(|n| n.pos)
            .min_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
        let Some(anchor) = anchor else { return false };
        self.insert_clipboard(&cb, cursor - anchor);
        true
    }

    /// Delete не меняет буфер обмена.
    pub(crate) fn delete_selection(&mut self) -> bool {
        let ids: Vec<u64> = self
            .selected
            .iter()
            .filter_map(|&i| self.snarl.get_node(egui_snarl::NodeId(i)).map(|n| n.id))
            .collect();
        if ids.is_empty() {
            return false;
        }
        self.remove_selection(&ids);
        true
    }

    fn remove_selection(&mut self, ids: &[u64]) {
        remove_sg_nodes(&mut self.snarl, ids);
        self.selected.clear();
        self.dirty = true;
    }

    /// Внешняя смена .gsg (SG24c): чистый snarl перечитывается молча, при
    /// несохранённых правках — конфликт (предупреждение в тулбаре, решение
    /// за пользователем). Зовётся каждый кадр показа графа.
    pub fn check_external(&mut self) {
        if self.conflict {
            return; // конфликт уже показан — ждём решения
        }
        let Some(rel) = self.loaded.as_deref().filter(|r| !r.is_empty()) else {
            return;
        };
        let Some(stamp) = self.loaded_mtime else {
            return;
        };
        let Ok(mtime) =
            std::fs::metadata(crate::gltf::resolve_asset_path(rel)).and_then(|m| m.modified())
        else {
            return;
        };
        if mtime <= stamp {
            return;
        }
        if self.dirty {
            self.conflict = true;
            log::warn!(
                "шейдер-граф «{rel}» изменён снаружи при несохранённых правках — \
                 сохрани (оставить своё) или перечитай с диска"
            );
        } else {
            log::info!("шейдер-граф «{rel}» изменён снаружи — перечитан");
            self.reload();
        }
    }

    /// Отбросить несохранённые правки (страж закрытия, «Не сохранять»):
    /// дисковая версия корневого графа главнее, drill-стек и кеш
    /// повторного входа сбрасываются; несохранённый граф (rel пуст) —
    /// свежий пустой. Нечитаемый файл — тоже пустой (правки уже
    /// отброшены решением пользователя, пустое состояние безопасно).
    pub fn discard_changes(&mut self) {
        let root = self
            .fn_drill
            .first()
            .and_then(|f| f.loaded.clone())
            .or_else(|| self.loaded.clone());
        self.fn_drill.clear();
        self.fn_reentry.clear();
        let g = root
            .as_deref()
            .filter(|r| !r.is_empty())
            .map(crate::gltf::resolve_asset_path)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| ShaderGraph::from_gsg_str(&t).ok());
        match (g, root) {
            (Some(g), Some(rel)) => self.load_from(g, &rel),
            _ => self.load_from(ShaderGraph::new_surface("Новый граф"), ""),
        }
    }

    /// Перечитать текущий .gsg с диска (SG24c) — в обход same-rel guard
    /// [`PanelState::ensure_loaded`]; сбрасывает dirty/conflict через
    /// [`PanelState::load_from`].
    pub fn reload(&mut self) {
        let Some(rel) = self.loaded.clone().filter(|r| !r.is_empty()) else {
            return;
        };
        // Дисковая версия главнее кеша повторного входа drill-down'а.
        self.fn_reentry.remove(&rel);
        let resolved = crate::gltf::resolve_asset_path(&rel);
        match std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|t| ShaderGraph::from_gsg_str(&t).map_err(|e| e.to_string()))
        {
            Ok(g) => self.load_from(g, &rel),
            Err(e) => log::warn!("перечитка «{rel}»: {e}"),
        }
    }

    /// Модель из snarl (id ноды = индекс в snarl; рёбра — wires).
    pub fn model(&self) -> ShaderGraph {
        let mut nodes: Vec<SgNode> = Vec::new();
        for (idx, (pos, n)) in self.snarl.nodes_pos().enumerate() {
            let _ = idx;
            nodes.push(SgNode {
                id: n.id,
                pos: [pos.x, pos.y],
                kind: n.kind.clone(),
                defaults: n.defaults.clone(),
                collapsed: n.collapsed,
                preview_hidden: n.preview_hidden,
            });
        }
        let mut edges: Vec<shader_graph::SgEdge> = Vec::new();
        for (from, to) in self.snarl.wires() {
            edges.push(shader_graph::SgEdge {
                from_node: node_id(&self.snarl, from.node),
                from_port: from.output as u32,
                to_node: node_id(&self.snarl, to.node),
                to_port: to.input as u32,
            });
        }
        edges.sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
        // Видимые ноды — вход в подграф (SG10c): копия для маршрутизации
        // в запись (основной список при этом берётся из base).
        let snarl_nodes = nodes.clone();
        let snarl_edges = edges.clone();
        let mut g = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: self.kind,
            name: self.name.clone(),
            params: self.params.clone(),
            consts: self.consts.clone(),
            nodes,
            edges,
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: if self.kind == SgKind::Post {
                self.post_stage
            } else {
                Default::default()
            },
            render_state: self.render_state,
            probe: self.probe,
        };
        // Ресурсы/entry/структуры свободного графа (SG20a) панель не правит —
        // модель сохраняется ЦЕЛИКОМ из загруженного ассета (SG20f; иначе
        // сохранение стирало бы ресурсы — фикс SG22e).
        if let Some(base) = &self.base {
            if base.kind == self.kind {
                g.resources = base.resources.clone();
                g.entry = base.entry.clone();
                g.entry_param_ty = base.entry_param_ty.clone();
                g.entry_result_ty = base.entry_result_ty.clone();
                g.imports = base.imports.clone();
                g.entry_workgroup = base.entry_workgroup;
                g.entry_args = base.entry_args.clone();
                g.structs = base.structs.clone();
                g.subgraphs = base.subgraphs.clone();
            }
        }
        // Имя записи = имя ноды (переименовывается в «Детали»).
        for n in &g.nodes {
            if let shader_graph::SgNodeKind::Subgraph { sub, name, .. } = &n.kind {
                if let Some(rec) = g.subgraphs.iter_mut().find(|r| r.id == *sub) {
                    rec.name = name.clone();
                }
            }
        }
        // Вход в подграф (SG10c): видимые ноды — внутренности записи,
        // основной список — из base (его snarl в этом режиме не держит).
        if let Some(sub) = self.open_subgraph {
            if let Some(base) = self.base.as_ref().filter(|b| b.kind == self.kind) {
                g.nodes = base.nodes.clone();
                g.edges = base.edges.clone();
                if let Some(rec) = g.subgraphs.iter_mut().find(|r| r.id == sub) {
                    rec.nodes = snarl_nodes;
                    rec.edges = snarl_edges;
                }
            }
        }
        g
    }

    /// Сгенерированный WGSL + ошибка (кодоген/naga). Без тел функций мира
    /// (SG24a: free-граф с FunctionCall даст ложную ошибку резолва).
    pub fn generated(&self) -> (String, Option<String>) {
        self.generated_with(&[])
    }

    /// Тела без идентификаторов применимы только к Free (по имени).
    pub fn generated_with(&self, fns: &[ShaderGraph]) -> (String, Option<String>) {
        Self::source(
            &self.model(),
            SourceMode::Preview,
            fns,
            &shader_graph::NoFnSource,
        )
    }

    /// Экспорт с подстановкой значений констант вместо слотов sg_params.
    pub fn export_source(&self) -> (String, Option<String>) {
        self.export_source_with(&[])
    }

    pub fn export_source_with(&self, fns: &[ShaderGraph]) -> (String, Option<String>) {
        Self::source(
            &self.model(),
            SourceMode::Export,
            fns,
            &shader_graph::NoFnSource,
        )
    }

    /// Free ищет функции по имени, шаблонные графы — по UID и пути, как в рендере.
    pub(super) fn source_in_world(
        g: &ShaderGraph,
        world: &World,
        mode: SourceMode,
    ) -> (String, Option<String>) {
        if g.kind == SgKind::Free {
            return Self::source(g, mode, &fn_graphs(world), &shader_graph::NoFnSource);
        }
        let entries = world.fn_frame_entries();
        Self::source(
            g,
            mode,
            &[],
            &graphon_render::snapshot::FrameFnSource(&entries),
        )
    }

    fn source(
        g: &ShaderGraph,
        mode: SourceMode,
        fns: &[ShaderGraph],
        resolver: &dyn shader_graph::SgFnSource,
    ) -> (String, Option<String>) {
        // Свободный граф (SG20a): шаблона нет — свой кодоген. С вершинной
        // стадией (SG24f) граф собирается КАК МАТЕРИАЛ (free_source_surface):
        // тело уходит в %SG% и %SG_VS% mesh.wgsl — standalone free_source
        // вершину не выражает.
        if g.kind == shader_graph::SgKind::Free {
            let has_vs = g
                .nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput));
            let src = if has_vs {
                let tpl = match shader_graph::template_for(shader_graph::SgKind::Surface) {
                    Ok((t, _)) => t.to_string(),
                    Err(reason) => return (String::new(), Some(reason)),
                };
                graphon_render::shader_graph_universal::free_source_surface(g, &tpl, fns)
            } else {
                graphon_render::shader_graph_universal::free_source(g, fns)
            };
            return match src {
                Ok(src) => {
                    let err = shader_graph::validate_wgsl(&src).err();
                    (src, err)
                }
                Err(reason) => (String::new(), Some(reason)),
            };
        }
        if g.kind == SgKind::Function {
            let reason = match mode {
                SourceMode::Preview => {
                    "у функции нет своего WGSL — тело видно в вызывающем графе (узел FunctionCall)"
                }
                SourceMode::Export => {
                    "функция экспортируется как .gsf (YAML), а не .wgsl — тело встраивается вызовом"
                }
            };
            return (String::new(), Some(reason.into()));
        }
        let (template, _) = match shader_graph::template_for(g.kind) {
            Ok(t) => t,
            Err(reason) => return (String::new(), Some(reason)),
        };
        let result = match mode {
            SourceMode::Preview => shader_graph::fragment_source_with(
                template,
                g,
                &g.resolve_statics(&Default::default()),
                resolver,
                &shader_graph::SgCustomParams::default(),
            ),
            SourceMode::Export => shader_graph::fragment_source_export(template, g, resolver),
        };
        match result {
            Ok(src) => {
                let err = shader_graph::validate_wgsl(&src).err();
                (src, err)
            }
            Err(e) => (String::new(), Some(e.to_string())),
        }
    }

    /// Записать .gsg на диск (каноническая форма) и обновить мировую копию.
    pub fn save(&mut self, world: &mut World) -> Result<String, String> {
        let g = self.model();
        // SG24a: сохраняем только то, что генерируется в валидный WGSL —
        // битый граф молча записаться не должен (он сломал бы импорт и
        // рантайм). У функции своего WGSL нет (тело встраивается вызовом) —
        // вместо кодогена проверяется сигнатура (волна .gsf-2).
        if g.kind != shader_graph::SgKind::Function {
            world.autoload_fn_deps(&g, self.loaded.as_deref().unwrap_or(&self.name));
            let (_, err) = Self::source_in_world(&g, world, SourceMode::Preview);
            if let Some(e) = err {
                return Err(format!("сохранение: граф не генерируется — {e}"));
            }
        } else if let Some(e) = fn_signature_problems(&g).into_iter().next() {
            return Err(format!("сохранение: {e}"));
        }
        let text = g.to_gsg_string().map_err(|e| e.to_string())?;
        let rel = match self.loaded.as_deref() {
            Some(rel) if !rel.is_empty() => rel.to_string(),
            _ => {
                let safe: String = self
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == '_' || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                // Несохранённый граф (SG19b): расширение по классу —
                // функция обязана уйти в .gsf, иначе загрузчик её не примет.
                if self.kind == shader_graph::SgKind::Function {
                    format!("shader_graphs/{safe}.gsf")
                } else {
                    format!("shader_graphs/{safe}.gsg")
                }
            }
        };
        let is_fn = rel_sfx(Some(&rel)) == "gsf";
        let path = crate::gltf::resolve_asset_path(&rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("каталог: {e}"))?;
        }
        std::fs::write(&path, &text).map_err(|e| format!("запись: {e}"))?;
        if is_fn {
            world.load_shader_function(&rel)?;
        } else {
            world.load_shader_graph(&rel)?;
        }
        // Свежая запись главнее кеша повторного входа drill-down'а.
        self.fn_reentry.remove(&rel);
        Ok(rel)
    }
}

/// Сохранить граф открытой панели (SG24a): диск + мировая копия + сброс
/// превью материал-шара (SG7d). Общая точка кнопки панели и Ctrl+S —
/// семантика «Сохранить (Ctrl+S)» в тулбаре панели обязана совпадать с
/// глобальным хоткеем.
pub fn save_open_graph(
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
    world: &mut World,
) {
    match session.shader_panel.save(world) {
        Ok(saved) => {
            log::info!("шейдер-граф сохранён: {saved}");
            session.add_toast(Kind::Success, format!("Граф сохранён: {saved}"));
            session.shader_editing = Some(saved.clone());
            // SG24c: сохранение = «оставить своё» — конфликт снят, точка
            // отсчёта внешних смен переставлена на свежую запись.
            let panel = &mut session.shader_panel;
            panel.dirty = false;
            panel.conflict = false;
            panel.loaded_mtime = std::fs::metadata(crate::gltf::resolve_asset_path(&saved))
                .and_then(|m| m.modified())
                .ok();
            // Превью материал-шара протухло (SG7d): сняв кэши, тайл
            // браузера перезапросит кадр со свежим графом.
            if let Some(uid) = world.shader_uid_of(&saved) {
                let key = format!("sgpreview:{uid}");
                session.browser.thumbs.remove(&key);
                session.browser.pending_previews.remove(&key);
                previews_lock(&previews).remove(&key);
            }
        }
        Err(e) => {
            log::warn!("сохранение графа: {e}");
            session.add_toast(Kind::Error, format!("Сохранение не удалось: {e}"));
        }
    }
}

/// Расширение rel-пути графа (SG19b): .gsf — функция.
pub(crate) fn rel_sfx(rel: Option<&str>) -> &str {
    rel.and_then(|r| r.rsplit('.').next()).unwrap_or("")
}

/// Проблемы сигнатуры .gsf (волна 2): ровно один FunctionOutput, имена
/// входов/выходов — идентификаторы WGSL без дублей. Полный контракт
/// (зарезервированные слова, занятость глобалами) проверяет кодоген
/// вызывающего графа; здесь — гейт до записи файла.
pub(crate) fn fn_signature_problems(g: &ShaderGraph) -> Vec<String> {
    let mut problems = Vec::new();
    let out_n = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
        .count();
    if out_n != 1 {
        problems.push(format!("функция: выходных нод {out_n}, ждётся 1"));
    }
    let valid = |s: &str| match s.chars().next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    };
    let mut args: Vec<&str> = Vec::new();
    for n in &g.nodes {
        if let SgNodeKind::FunctionInput { name, .. } = &n.kind {
            if !valid(name) {
                problems.push(format!("аргумент «{name}»: не идентификатор WGSL"));
            }
            if args.contains(&name.as_str()) {
                problems.push(format!("дубль имени аргумента: «{name}»"));
            }
            args.push(name);
        }
    }
    let rets: &[shader_graph::SgFnPin] = g
        .nodes
        .iter()
        .find_map(|n| match &n.kind {
            SgNodeKind::FunctionOutput { outputs } => Some(outputs.as_slice()),
            _ => None,
        })
        .unwrap_or(&[]);
    let mut outs: Vec<&str> = Vec::new();
    for p in rets {
        if !valid(&p.name) {
            problems.push(format!("выход «{}»: не идентификатор WGSL", p.name));
        }
        if outs.contains(&p.name.as_str()) {
            problems.push(format!("дубль имени выхода: «{}»", p.name));
        }
        outs.push(&p.name);
    }
    problems
}

/// Графы функций мира (SG24a): free_source резолвит FunctionCall по имени
/// графа — кодогену панели нужны тела всех загруженных .gsf.
pub(crate) fn fn_graphs(world: &World) -> Vec<ShaderGraph> {
    world
        .shader_functions
        .values()
        .map(|f| f.graph.clone())
        .collect()
}

/// Экспорт сгенерированного WGSL (SG14c): рядом с .gsg появляется
/// <stem>.wgsl — его можно править текстом и импортировать обратно
/// («Импорт как граф»). Для несохранённого графа — ошибка.
pub(crate) fn export_wgsl(panel: &PanelState, world: &mut World) -> Result<String, String> {
    let rel = panel
        .loaded
        .as_deref()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "экспорт: сначала сохрани .gsg (Ctrl+S)".to_string())?;
    let graph = panel.model();
    world.autoload_fn_deps(&graph, rel);
    let (src, err) = PanelState::source_in_world(&graph, world, SourceMode::Export);
    if let Some(e) = err {
        return Err(format!("экспорт: граф не генерируется — {e}"));
    }
    let path = crate::gltf::resolve_asset_path(rel).with_extension("wgsl");
    std::fs::write(&path, &src).map_err(|e| format!("экспорт: {e}"))?;
    let wgsl_rel = path
        .strip_prefix(crate::asset_ids::ASSETS_ROOT)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| rel.replace(".gsg", ".wgsl"));
    Ok(wgsl_rel)
}
