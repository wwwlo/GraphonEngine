//! Редактор шейдер-графов (этап SG6): плавающее окно на egui-snarl.
//!
//! Модель графа — [`ShaderGraph`] (graphon_render); snarl хранит живую копию
//! нод и позиции. После каждого кадра модель пересобирается из snarl;
//! структурные правки пишутся в undo снапшотами YAML-текста .gsg
//! (Command::ShaderGraph, цепочка сливается по rel). Запись на диск —
//! кнопка «Сохранить».

use egui_snarl::ui::{AnyPins, PinInfo, PinWireInfo, SnarlPin, SnarlStyle, SnarlViewer, WireStyle};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};
use std::collections::HashMap;

use graphon_render::shader_graph::{
    self, SgCmp, SgFold, SgKind, SgNode, SgNodeKind, SgParamType, SgPortVal, SgType, ShaderGraph,
};

use crate::editor::windows::{DockSide, DockSpec};
use crate::editor::EditorSession;
use crate::toast::Kind;
use crate::world::World;

use crate::content_browser::previews_lock;

const SHADER_SPEC: DockSpec = DockSpec {
    panel_id: "shader_graph_dock",
    side: DockSide::Bottom,
    panel_default: 380.0,
    panel_min: 220.0,
    win_width: 920.0,
    win_size: Some([920.0, 640.0]),
    win_pos: None,
    collapsible: true,
    pin: Some(("pin_shader_graph", "Прикрепить «Шейдер-граф» (нижний док)")),
};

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
    /// Параметры графа (SG8): таблица редактируется тулбаром панели,
    /// значения дефолтов — прямо в строках.
    pub params: Vec<shader_graph::SgParam>,
    /// Константы графа (SG22e): секция «Константы» Blackboard, запекаются
    /// в шапку WGSL; читаются нодами NamedConst.
    pub consts: Vec<shader_graph::SgConst>,
    /// Загруженный ассет целиком (SG22e): источник free-полей
    /// (resources/entry/structs/…), которые панель не редактирует, —
    /// [`PanelState::model`] возвращает их из base, иначе сохранение
    /// стирало бы их (панель правит только ноды/params/consts).
    pub base: Option<ShaderGraph>,
    /// Имя константы с неподтверждённым удалением (SG22e).
    pub const_confirm_remove: Option<String>,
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
    /// Имя параметра с неподтверждённым удалением (SG22b): при живых
    /// нодах-чтениях первый клик по ✕ запрашивает подтверждение.
    pub param_confirm_remove: Option<String>,
    /// Выделение snarl прошлого кадра (индексы NodeId; пишет [`snarl_ui`],
    /// читает [`details_ui`] — отставание на кадр незаметно).
    pub selected: Vec<usize>,
    /// Черновик правки дефолта пина (SD3): (нода, порт, буфер) —
    /// семантические выражения («in.uv») правятся через явное «✎»,
    /// буфер держит текст между кадрами.
    pub defaults_edit: Option<(u64, String, String)>,
    /// Режим инстанса (SG17c): rel открытого .gsm. Snarl держит
    /// родительский граф (только WGSL-просмотр); None — обычный режим.
    pub instance_loaded: Option<String>,
    /// Рабочая копия .gsm: правится таблицей оверрайдов, пишется кнопкой
    /// «Сохранить» (undo — Command::MaterialInstance по снапшотам текста).
    pub instance: Option<crate::material_instance::MaterialInstance>,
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
    /// Показать холст родителя в режиме инстанса (SG17c-хвост, read-only).
    pub canvas_open: bool,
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
            const_confirm_remove: None,
            wgsl_open: false,
            details_open: true,
            blackboard_open: true,
            param_search: String::new(),
            palette_open: true,
            palette_search: String::new(),
            canvas_view: None,
            param_confirm_remove: None,
            selected: Vec::new(),
            defaults_edit: None,
            open_subgraph: None,
            canvas_open: true,
            previews_on: true,
            node_previews: Default::default(),
            mmb_down: false,
            mmb_last: None,
            dock_rect: None,
            instance_loaded: None,
            instance: None,
            loaded_mtime: None,
            dirty: false,
            conflict: false,
            render_state: shader_graph::SgRenderState::default(),
            clipboard: None,
            paste_count: 0,
            minimap_on: true,
            minimap_pan: None,
            mat_preview_on: false,
            preview_mesh: graphon_render::mesh::MeshId::SPHERE,
            mat_preview_seq: 0,
        }
    }
}

impl PanelState {
    /// Загрузить ассет в редактор (если ещё не он).
    pub fn ensure_loaded(&mut self, rel: &str) {
        if self.loaded.as_deref() == Some(rel) {
            return;
        }
        let resolved = crate::gltf::resolve_asset_path(rel);
        match std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|t| ShaderGraph::from_gsg_str(&t).map_err(|e| e.to_string()))
        {
            Ok(g) => self.load_from(g, rel),
            Err(e) => {
                log::warn!("шейдер-граф «{rel}»: {e}");
                self.loaded = Some(rel.to_string());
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
        self.load_snarl_from(&g.nodes, &g.edges);
        self.open_subgraph = None;
        self.name = g.name.clone();
        self.kind = g.kind;
        self.render_state = g.render_state;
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
        // Граф вытесняет режим инстанса (SG17c).
        self.instance_loaded = None;
        self.instance = None;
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
    fn load_snarl_from(&mut self, nodes: &[SgNode], edges: &[shader_graph::SgEdge]) {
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
    fn commit_view(&mut self) {
        let g = self.model();
        self.base = Some(g);
    }

    /// Заменить модель целиком (структурные действия подграфов): base и
    /// snarl из нового графа, правка незаписана (dirty).
    fn replace_model(&mut self, g: ShaderGraph) {
        self.load_snarl_from(&g.nodes, &g.edges);
        self.open_subgraph = None;
        self.base = Some(g);
        self.dirty = true;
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

    /// Выделенные ноды + рёбра с обоими концами в выделении как буфер.
    /// Ноды-подграфы не путешествуют (их записи остаются в исходном .gsg).
    fn extract_selection(&self) -> Option<NodeClipboard> {
        let ids: Vec<u64> = self
            .selected
            .iter()
            .filter_map(|&i| self.snarl.get_node(egui_snarl::NodeId(i)).map(|n| n.id))
            .collect();
        if ids.is_empty() {
            return None;
        }
        let nodes: Vec<SgNode> = self
            .snarl
            .nodes()
            .filter(|n| ids.contains(&n.id))
            .filter(|n| !matches!(n.kind, SgNodeKind::Subgraph { .. }))
            .cloned()
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let in_sel = |id: u64| ids.contains(&id);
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
        Some(NodeClipboard {
            kind: self.kind,
            nodes,
            edges,
        })
    }

    /// Вставить буфер: свежие id (глобальный next_node_id — вставка внутри
    /// подграфа не должна коллидировать с основным списком), смещение
    /// позиций, внутренние рёбра; выделение переходит на вставленное.
    fn insert_clipboard(&mut self, cb: &NodeClipboard, offset: f32) {
        if cb.kind != self.kind {
            log::warn!(
                "вставка нод: класс буфера {:?} ≠ классу графа {:?} — пропуск",
                cb.kind,
                self.kind
            );
            return;
        }
        let mut next = self.next_node_id();
        // SgNode.id → (fresh id, NodeId snarl) — рёбра шьём напрямую.
        let mut id_map: HashMap<u64, (u64, egui_snarl::NodeId)> = HashMap::new();
        for n in &cb.nodes {
            let fresh = next;
            next += 1;
            let mut node = n.clone();
            node.id = fresh;
            node.pos = [n.pos[0] + offset, n.pos[1] + offset];
            let pos = egui::pos2(node.pos[0], node.pos[1]);
            let nid = self.snarl.insert_node(pos, node);
            id_map.insert(n.id, (fresh, nid));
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
        self.selected = id_map.values().map(|(_, nid)| nid.0).collect();
        self.dirty = true;
    }

    /// Ctrl+C над холстом: выделение → буфер (режим инстанса — read-only,
    /// копия допустима).
    pub(crate) fn copy_selection(&mut self) {
        if let Some(cb) = self.extract_selection() {
            self.clipboard = Some(cb);
            self.paste_count = 0;
        }
    }

    /// Ctrl+V: вставка буфера со нарастающим смещением.
    pub(crate) fn paste_selection(&mut self) {
        if self.instance_loaded.is_some() {
            return;
        }
        let Some(cb) = self.clipboard.clone() else {
            return;
        };
        self.paste_count += 1;
        self.insert_clipboard(&cb, 40.0 * self.paste_count as f32);
    }

    /// Ctrl+D: дубль выделения рядом (буфер обмена не трогаем).
    pub(crate) fn duplicate_selection(&mut self) {
        if self.instance_loaded.is_some() {
            return;
        }
        let Some(cb) = self.extract_selection() else {
            return;
        };
        self.insert_clipboard(&cb, 40.0);
    }

    /// Delete над холстом: удалить выделенные ноды. Удаление строго по
    /// SgNode.id с поиском свежего NodeId на каждую итерацию: NodeId —
    /// плоский индекс Vec и сдвигается при remove_node.
    pub(crate) fn delete_selection(&mut self) {
        if self.instance_loaded.is_some() {
            return;
        }
        let ids: Vec<u64> = self
            .selected
            .iter()
            .filter_map(|&i| self.snarl.get_node(egui_snarl::NodeId(i)).map(|n| n.id))
            .collect();
        for id in ids {
            if let Some((nid, _, _)) = self.snarl.nodes_pos_ids().find(|(_, _, n)| n.id == id) {
                self.snarl.remove_node(nid);
            }
        }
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

    /// Перечитать текущий .gsg с диска (SG24c) — в обход same-rel guard
    /// [`PanelState::ensure_loaded`]; сбрасывает dirty/conflict через
    /// [`PanelState::load_from`].
    pub fn reload(&mut self) {
        let Some(rel) = self.loaded.clone().filter(|r| !r.is_empty()) else {
            return;
        };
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
            render_state: self.render_state,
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

    /// То же с телами функций (SG24a): free_source резолвит FunctionCall
    /// по имени графа — панели нужен список графов .gsf из мира.
    pub fn generated_with(&self, fns: &[ShaderGraph]) -> (String, Option<String>) {
        let g = self.model();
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
                graphon_render::shader_graph_universal::free_source_surface(&g, &tpl)
            } else {
                graphon_render::shader_graph_universal::free_source(&g, fns)
            };
            return match src {
                Ok(src) => {
                    let err = shader_graph::validate_wgsl(&src).err();
                    (src, err)
                }
                Err(reason) => (String::new(), Some(reason)),
            };
        }
        // Функция (SG19) сама не рендерится: тело встраивается в вызывающий
        // граф через FunctionCall (раньше здесь паниковал template_for).
        if g.kind == shader_graph::SgKind::Function {
            return (
                String::new(),
                Some(
                    "у функции нет своего WGSL — тело видно в вызывающем графе (узел FunctionCall)"
                        .into(),
                ),
            );
        }
        let (template, _) = match shader_graph::template_for(g.kind) {
            Ok(t) => t,
            Err(reason) => return (String::new(), Some(reason)),
        };
        match shader_graph::fragment_source(template, Some(&g)) {
            Ok(src) => {
                let err = shader_graph::validate_wgsl(&src).err();
                (src, err)
            }
            Err(e) => (String::new(), Some(e.to_string())),
        }
    }

    /// WGSL для экспорта в рукописный шейдер (SG17a): константы-слоты
    /// инлайнятся литералами — сырой шейдер получает нулевую страницу
    /// sg_params, чтения страницы дали бы нули (и ломают реверс-импорт).
    pub fn export_source(&self) -> (String, Option<String>) {
        self.export_source_with(&[])
    }

    /// Экспорт с телами функций (SG24a): свободный граф экспортится своим
    /// кодогеном `free_source` (константы остаются декларациями —
    /// реимпорт их подхватывает), у функции своего WGSL нет. С вершинной
    /// стадией (SG24f) экспорт — сборка материала (тело в %SG_VS%).
    pub fn export_source_with(&self, fns: &[ShaderGraph]) -> (String, Option<String>) {
        let g = self.model();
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
                graphon_render::shader_graph_universal::free_source_surface(&g, &tpl)
            } else {
                graphon_render::shader_graph_universal::free_source(&g, fns)
            };
            return match src {
                Ok(src) => {
                    let err = shader_graph::validate_wgsl(&src).err();
                    (src, err)
                }
                Err(reason) => (String::new(), Some(reason)),
            };
        }
        if g.kind == shader_graph::SgKind::Function {
            return (
                String::new(),
                Some(
                    "функция экспортируется как .gsf (YAML), а не .wgsl — тело встраивается вызовом"
                        .into(),
                ),
            );
        }
        let (template, _) = match shader_graph::template_for(g.kind) {
            Ok(t) => t,
            Err(reason) => return (String::new(), Some(reason)),
        };
        match shader_graph::fragment_source_export(template, &g, &shader_graph::NoFnSource) {
            Ok(src) => {
                let err = shader_graph::validate_wgsl(&src).err();
                (src, err)
            }
            Err(e) => (String::new(), Some(e.to_string())),
        }
    }

    /// Записать .gsg на диск (каноническая форма) и обновить мировую копию.
    pub fn save(&self, world: &mut World) -> Result<String, String> {
        let g = self.model();
        // SG24a: сохраняем только то, что генерируется в валидный WGSL —
        // битый граф молча записаться не должен (он сломал бы импорт и
        // рантайм). У функции своего WGSL нет (тело встраивается вызовом).
        if g.kind != shader_graph::SgKind::Function {
            let fns = fn_graphs(world);
            let (_, err) = self.generated_with(&fns);
            if let Some(e) = err {
                return Err(format!("сохранение: граф не генерируется — {e}"));
            }
        }
        let text = g.to_gsg_string().map_err(|e| e.to_string())?;
        let is_fn = rel_sfx(self.loaded.as_deref()) == "gsf";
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
                format!("shader_graphs/{safe}.gsg")
            }
        };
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
    // Режим инстанса (SG17c): панель держит РОДИТЕЛЬСКИЙ .gsg — глобальный
    // Ctrl+S обязан писать .gsm (та же семантика, что у кнопки «Сохранить»),
    // иначе молча перезаписывался бы родитель.
    if let Some(rel) = session.shader_panel.instance_loaded.clone() {
        save_instance(world, session, previews, &rel);
        return;
    }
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
fn rel_sfx(rel: Option<&str>) -> &str {
    rel.and_then(|r| r.rsplit('.').next()).unwrap_or("")
}

/// Графы функций мира (SG24a): free_source резолвит FunctionCall по имени
/// графа — кодогену панели нужны тела всех загруженных .gsf.
fn fn_graphs(world: &World) -> Vec<ShaderGraph> {
    world
        .shader_functions
        .values()
        .map(|f| f.graph.clone())
        .collect()
}

/// Экспорт сгенерированного WGSL (SG14c): рядом с .gsg появляется
/// <stem>.wgsl — его можно править текстом и импортировать обратно
/// («Импорт как граф»). Для несохранённого графа — ошибка.
fn export_wgsl(panel: &PanelState, fns: &[ShaderGraph]) -> Result<String, String> {
    let rel = panel
        .loaded
        .as_deref()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "экспорт: сначала сохрани .gsg (Ctrl+S)".to_string())?;
    let (src, err) = panel.export_source_with(fns);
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

fn node_id(snarl: &Snarl<SgNode>, idx: egui_snarl::NodeId) -> u64 {
    snarl.get_node(idx).map(|n| n.id).unwrap_or(0)
}

/// Цвет пина по типу (скаляр — серый, векторы — теплее, булевы — фиолетовые).
/// Палитра общая с визуальным скриптом — theme::PIN_*.
fn pin_color(t: SgType) -> egui::Color32 {
    match t {
        SgType::Scalar => crate::theme::PIN_SCALAR,
        SgType::Vec2 => crate::theme::PIN_VEC2,
        SgType::Vec3 => crate::theme::PIN_VEC3,
        SgType::Vec4 => crate::theme::PIN_VEC4,
        SgType::Bool => crate::theme::PIN_BOOLV,
        SgType::BoolVec2 => crate::theme::PIN_BOOLV2,
        SgType::BoolVec3 => crate::theme::PIN_BOOLV3,
        SgType::BoolVec4 => crate::theme::PIN_BOOLV4,
    }
}

fn pin_info(t: SgType) -> PinInfo {
    PinInfo::circle().with_fill(pin_color(t))
}

/// Пин ноды графа: обычный круг либо пин рерута (кольцо на конце провода).
/// Обёртка нужна, потому что `show_input`/`show_output` возвращают один
/// конкретный тип `impl SnarlPin`.
enum SgPin {
    Info(PinInfo),
    Reroute(ReroutePin),
}

impl SnarlPin for SgPin {
    fn draw(
        self,
        snarl_style: &SnarlStyle,
        style: &egui::Style,
        rect: egui::Rect,
        painter: &egui::Painter,
    ) -> PinWireInfo {
        match self {
            SgPin::Info(info) => info.draw(snarl_style, style, rect, painter),
            SgPin::Reroute(dot) => dot.draw(rect, painter),
        }
    }
}

/// Пин рерута Unity-стиля: тёмное кольцо со светлой точкой на конце
/// провода (цвет типа несёт сам провод). Хит-зоны пинов — левая (вход)
/// и правая (выход) половины ноды и не пересекаются: бросок провода на
/// капсулу ловит вход, перетаскивание от неё — выход.
struct ReroutePin {
    color: egui::Color32,
    /// Сторона ноды: вход слева — +1, выход справа — −1. Выход ещё и
    /// подмалёвывает светлую правую половину капсулы (рисование пинов идёт
    /// поверх рамки ноды). Центр пина — центр ячейки: ±SNARL_PIN_SIZE/2 от
    /// середины ноды (шаг колонок = пин, зазор между колонками ужат до нуля).
    side: f32,
}

impl ReroutePin {
    fn draw(self, rect: egui::Rect, painter: &egui::Painter) -> PinWireInfo {
        // snarl подсвечивает пин, растягивая хит-рект в 1.2 раза — по этому
        // и ловим наведение (в спокойном состоянии он равен SNARL_PIN_SIZE).
        let hovered = rect.width() > crate::theme::SNARL_PIN_SIZE as f32 + 0.5;
        let pin = crate::theme::SNARL_PIN_SIZE as f32;
        let center = rect.center();
        if self.side < 0.0 {
            // Правая половина капсулы: квадрат пина, прижатый к выходу
            // (скруглён справа, как рамка ноды). Центр ячейки не зависит от
            // hover-растяжения хит-ректа.
            painter.add(egui::Shape::Rect(egui::epaint::RectShape::filled(
                egui::Rect::from_center_size(center, egui::vec2(pin, pin)),
                egui::CornerRadius {
                    ne: 5,
                    se: 5,
                    ..Default::default()
                },
                crate::theme::REROUTE_RIGHT,
            )));
        }
        let (ring, radius, dot) = if hovered {
            (crate::theme::ACCENT, 3.8, 1.4)
        } else {
            (crate::theme::REROUTE_RING, 3.2, 1.1)
        };
        painter.circle(
            center,
            radius,
            crate::theme::REROUTE_PIN_FILL,
            egui::Stroke::new(1.1, ring),
        );
        painter.circle_filled(center, dot, crate::theme::REROUTE_DOT);
        PinWireInfo {
            color: self.color,
            style: WireStyle::default(),
        }
    }
}

fn reroute_pin(color: egui::Color32, side: f32) -> SgPin {
    SgPin::Reroute(ReroutePin { color, side })
}

/// Тип, текущий на входе рерута: определяет ребро (источник может быть
/// рерутом — рекурсия по цепочке); без ребра — скаляр-заглушка.
fn reroute_in_type(snarl: &Snarl<SgNode>, node: egui_snarl::NodeId) -> SgType {
    let Some(src) = snarl
        .in_pin(InPinId { node, input: 0 })
        .remotes
        .iter()
        .next()
        .copied()
    else {
        return SgType::Scalar;
    };
    match snarl.get_node(src.node).map(|n| &n.kind) {
        Some(SgNodeKind::Reroute) => reroute_in_type(snarl, src.node),
        Some(_) => out_type(&snarl[src.node], src.output as u32),
        None => SgType::Scalar,
    }
}

fn is_reroute(snarl: &Snarl<SgNode>, node: egui_snarl::NodeId) -> bool {
    snarl
        .get_node(node)
        .is_some_and(|n| matches!(n.kind, SgNodeKind::Reroute))
}

/// Подпись выходного пина: snarl в RTL-строке выхода ставит виджет так, что
/// он вылезает за правое ребро ноды и обрезается («ou» вместо «out»). Позиция
/// привязана к правому краю строки явно (запас под пин — icon_width), размер
/// галлеи попадает в замер строки, чтобы колонка могла расти.
pub(crate) fn pin_label(ui: &mut egui::Ui, name: &str) {
    let font_id = egui::TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font_id, ui.visuals().text_color());
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    // Пин сидит у правого ребра (Inside-размещение, размер SNARL_PIN_SIZE);
    // подпись правым краем — за его диаметр плюс зазор.
    let inset = crate::theme::SNARL_PIN_SIZE + 3.0;
    let pos = egui::pos2(ui.max_rect().right() - inset - galley.size().x, rect.top());
    ui.painter().galley(pos, galley, egui::Color32::TRANSPARENT);
}

/// Категория ноды для цвета шапки (стиль Amplify Shader Editor). Группы
/// повторяют разделы палитры «Ноды» (NODE_MENU) — цвет на холсте подсказывает,
/// где нода ищется в палитре. Полный match: новая нода не соберётся, пока не
/// получит цвет сознательно.
fn node_category(kind: &SgNodeKind) -> crate::theme::SnarlCat {
    use crate::theme::SnarlCat as C;
    match kind {
        // Выход (master-нода ASE — зелёная).
        SgNodeKind::SurfaceOutput
        | SgNodeKind::GlassOutput
        | SgNodeKind::PostOutput
        | SgNodeKind::SkyOutput
        | SgNodeKind::ComputeOutput
        | SgNodeKind::VertexOutput
        | SgNodeKind::FreeVertexOutput
        | SgNodeKind::FunctionOutput { .. }
        | SgNodeKind::FreeOutput { .. } => C::Master,
        // Константы — фиолет.
        SgNodeKind::ConstantScalar { .. }
        | SgNodeKind::ConstantColor { .. }
        | SgNodeKind::ConstantVec2 { .. }
        | SgNodeKind::NamedConst { .. }
        | SgNodeKind::Gradient { .. } => C::Const,
        // Параметры (графа, материала, статические) — сирень.
        SgNodeKind::ParamScalar { .. }
        | SgNodeKind::ParamColor { .. }
        | SgNodeKind::ParamInt { .. }
        | SgNodeKind::ParamBool { .. }
        | SgNodeKind::ParamVec2 { .. }
        | SgNodeKind::ParamVec3 { .. }
        | SgNodeKind::ParamTexture { .. }
        | SgNodeKind::StaticSwitch { .. }
        | SgNodeKind::EnumSwitch { .. }
        | SgNodeKind::SurfaceParameters { .. }
        | SgNodeKind::MaterialParameters { .. } => C::Param,
        // Текстуры и экран — охра.
        SgNodeKind::SampleTexture
        | SgNodeKind::SampleTextureLayer
        | SgNodeKind::MaterialLayer
        | SgNodeKind::ConstantTexture { .. }
        | SgNodeKind::BakedTexture { .. }
        | SgNodeKind::SampleCubemap { .. }
        | SgNodeKind::BakedCubemap { .. }
        | SgNodeKind::SampleNormal
        | SgNodeKind::SampleTextureLevel
        | SgNodeKind::TextureLoad
        | SgNodeKind::TextureDimensions => C::Texture,
        // Логика — кирпич.
        SgNodeKind::Compare { .. }
        | SgNodeKind::Select
        | SgNodeKind::And
        | SgNodeKind::Or
        | SgNodeKind::Not
        | SgNodeKind::Any
        | SgNodeKind::All
        | SgNodeKind::Discard => C::Logic,
        // Циклы, функции, свободные вызовы/записи, подграфы — олива.
        SgNodeKind::Loop { .. }
        | SgNodeKind::FunctionCall { .. }
        | SgNodeKind::FreeCall { .. }
        | SgNodeKind::FreeAccess { .. }
        | SgNodeKind::FreeStore { .. }
        | SgNodeKind::Atomic { .. }
        | SgNodeKind::WorkgroupBarrier
        | SgNodeKind::WorkgroupVar { .. }
        | SgNodeKind::Subgraph { .. }
        | SgNodeKind::SubIn { .. }
        | SgNodeKind::SubOut { .. } => C::Flow,
        // Рерут — служебная нода компоновки, шапки не имеет (серый).
        SgNodeKind::Reroute => C::Default,
        // Заметка (SG27a): шапка красится цветом самой ноды — категория
        // только для палитры/пикера.
        SgNodeKind::StickyNote { .. } => C::Note,
        // Входы, освещение, хелперы движка, compute-чтения — бирюза.
        SgNodeKind::Uv
        | SgNodeKind::WorldPos
        | SgNodeKind::Normal
        | SgNodeKind::TangentWorld
        | SgNodeKind::ScreenPosition
        | SgNodeKind::ViewDirection
        | SgNodeKind::BitangentWorld
        | SgNodeKind::Time
        | SgNodeKind::ObjectAlbedo
        | SgNodeKind::ObjectRoughness
        | SgNodeKind::ObjectMetalness
        | SgNodeKind::ObjectEmissive
        | SgNodeKind::VertexPosition
        | SgNodeKind::VertexNormal
        | SgNodeKind::VertexTangent
        | SgNodeKind::VertexColor
        | SgNodeKind::VaryingOut { .. }
        | SgNodeKind::VaryingIn { .. }
        | SgNodeKind::SkyDir
        | SgNodeKind::SceneColor
        | SgNodeKind::SceneDepth
        | SgNodeKind::SunDirection
        | SgNodeKind::SunColor
        | SgNodeKind::AmbientSky
        | SgNodeKind::AmbientGround
        | SgNodeKind::CameraPos
        | SgNodeKind::FovTan
        | SgNodeKind::CameraAspect
        | SgNodeKind::LinearDepth
        | SgNodeKind::NumPointLights
        | SgNodeKind::PointLightByIndex
        | SgNodeKind::ShadowAtten
        | SgNodeKind::WorldFromDepth
        | SgNodeKind::ViewFromDepth
        | SgNodeKind::ProjectToUv
        | SgNodeKind::EdgeFade
        | SgNodeKind::Hash12
        | SgNodeKind::SkyRadiance
        | SgNodeKind::OctDecode
        | SgNodeKind::OctNormalWorld
        | SgNodeKind::PointLightFalloff
        | SgNodeKind::FresnelSchlickVec
        | SgNodeKind::AcesTonemap
        | SgNodeKind::Grade
        | SgNodeKind::Vignette
        | SgNodeKind::PixelCoord
        | SgNodeKind::DepthLoad
        | SgNodeKind::Gbuffer1Load
        | SgNodeKind::PyramidLoad
        | SgNodeKind::TextureLevels
        | SgNodeKind::ChainLoad
        | SgNodeKind::FreeIn { .. }
        | SgNodeKind::FreeGlobal { .. }
        | SgNodeKind::FunctionInput { .. } => C::Input,
        // Математика и векторная сборка — синяя.
        SgNodeKind::Add
        | SgNodeKind::Subtract
        | SgNodeKind::Multiply
        | SgNodeKind::Divide
        | SgNodeKind::Min
        | SgNodeKind::Max
        | SgNodeKind::Power
        | SgNodeKind::Lerp
        | SgNodeKind::SmoothStep
        | SgNodeKind::Remap
        | SgNodeKind::Clamp
        | SgNodeKind::Sqrt
        | SgNodeKind::Exp
        | SgNodeKind::Exp2
        | SgNodeKind::Log
        | SgNodeKind::Log2
        | SgNodeKind::InverseSqrt
        | SgNodeKind::Sign
        | SgNodeKind::Ceil
        | SgNodeKind::Round
        | SgNodeKind::Trunc
        | SgNodeKind::Mod
        | SgNodeKind::Atan
        | SgNodeKind::Atan2
        | SgNodeKind::Asin
        | SgNodeKind::Acos
        | SgNodeKind::Distance
        | SgNodeKind::Rem
        | SgNodeKind::BitAnd
        | SgNodeKind::BitOr
        | SgNodeKind::BitXor
        | SgNodeKind::ShiftLeft
        | SgNodeKind::ShiftRight
        | SgNodeKind::BitwiseNot
        | SgNodeKind::Dpdx
        | SgNodeKind::Dpdy
        | SgNodeKind::Fwidth
        | SgNodeKind::Luminance
        | SgNodeKind::OneMinus
        | SgNodeKind::Saturate
        | SgNodeKind::Abs
        | SgNodeKind::Fract
        | SgNodeKind::Floor
        | SgNodeKind::Sin
        | SgNodeKind::Cos
        | SgNodeKind::Tan
        | SgNodeKind::Normalize
        | SgNodeKind::Length
        | SgNodeKind::Step
        | SgNodeKind::Dot
        | SgNodeKind::Cross
        | SgNodeKind::Reflect
        | SgNodeKind::Fresnel
        | SgNodeKind::TangentNormalToWorld
        | SgNodeKind::SplitVec2
        | SgNodeKind::SplitVec3
        | SgNodeKind::SplitVec4
        | SgNodeKind::CombineVec2
        | SgNodeKind::CombineVec3
        | SgNodeKind::CombineVec4
        | SgNodeKind::Swizzle { .. }
        | SgNodeKind::Cast { .. }
        | SgNodeKind::Bitcast { .. }
        | SgNodeKind::MatTranspose
        | SgNodeKind::MatDeterminant
        // UV-трансформы и прочие (SG26): математика — UV-семья в палитре
        // выделена своей категорией, но отдельного цвета нет (синяя).
        | SgNodeKind::TilingAndOffset
        | SgNodeKind::Rotate
        | SgNodeKind::PolarCoordinates
        | SgNodeKind::Twirl
        | SgNodeKind::Spherize
        | SgNodeKind::Flipbook
        | SgNodeKind::Refract
        | SgNodeKind::IsNaN
        | SgNodeKind::IsInfinite
        | SgNodeKind::RandomRange
        | SgNodeKind::SawtoothWave
        | SgNodeKind::SquareWave
        | SgNodeKind::TriangleWave
        | SgNodeKind::ParallaxOffset => C::Math,
    }
}

/// Тип выхода ноды (для окраски пина; полиморфные — скаляр).
fn out_type(node: &SgNode, port: u32) -> SgType {
    match &node.kind {
        SgNodeKind::ConstantScalar { .. } => SgType::Scalar,
        SgNodeKind::ConstantColor { .. } => SgType::Vec3,
        SgNodeKind::ConstantVec2 { .. } => SgType::Vec2,
        // Ширина выхода свизла = длина маски (валидность — на кодогене).
        SgNodeKind::Swizzle { mask } => SgType::from_width(
            mask.chars()
                .filter(|c| c.is_ascii_alphabetic())
                .count()
                .max(1),
        ),
        _ => node
            .kind
            .outputs()
            .get(port as usize)
            .copied()
            .unwrap_or(SgType::Scalar),
    }
}

fn is_polymorphic(kind: &SgNodeKind) -> bool {
    matches!(
        kind,
        SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max
            | SgNodeKind::Power
            | SgNodeKind::Lerp
            | SgNodeKind::SmoothStep
            | SgNodeKind::Remap
            | SgNodeKind::Clamp
            | SgNodeKind::Sqrt
            | SgNodeKind::Exp
            | SgNodeKind::Exp2
            | SgNodeKind::Log
            | SgNodeKind::Log2
            | SgNodeKind::InverseSqrt
            | SgNodeKind::Sign
            | SgNodeKind::Ceil
            | SgNodeKind::Round
            | SgNodeKind::Trunc
            | SgNodeKind::Mod
            | SgNodeKind::Atan
            | SgNodeKind::Atan2
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::Distance
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Normalize
            | SgNodeKind::Length
            | SgNodeKind::Step
            | SgNodeKind::Dot
            | SgNodeKind::Reflect
            | SgNodeKind::Fresnel
            // Рерут принимает любой тип на вход (проводит как есть).
            | SgNodeKind::Reroute
    )
}

/// События структурных правок из колбэков вьюера.
#[derive(Default)]
struct Events {
    changed: bool,
    /// Отложенное действие подграфа (SG10c): применяет snarl_ui, у которой
    /// есть &mut PanelState (вьюер панель не видит).
    action: Option<PendingAction>,
}

/// Структурное действие над подграфами из меню ноды.
#[derive(Debug)]
enum PendingAction {
    /// Свернуть выделение (ids нод) в подграф с именем.
    Collapse { ids: Vec<u64>, name: String },
    /// Войти в подграф (показать внутренности записи).
    Expand { sub: u64 },
    /// Расформировать подграф (внутренности — в основной список).
    Dissolve { sub: u64 },
}

/// Совместимость провода out→in: общая логика `connect` и авто-подключения
/// ноды, созданной из брошенного провода (первый совместимый порт).
fn port_match(snarl: &Snarl<SgNode>, from: &OutPin, to: &InPin) -> bool {
    let (want, target_poly, target_swizzle, target_reroute) = match snarl.get_node(to.id.node) {
        Some(n) => (
            n.kind
                .inputs()
                .get(to.id.input as usize)
                .map(|p: &SgPortVal| p.ty)
                .unwrap_or(SgType::Scalar),
            is_polymorphic(&n.kind),
            matches!(n.kind, SgNodeKind::Swizzle { .. }),
            matches!(n.kind, SgNodeKind::Reroute),
        ),
        None => return false,
    };
    let got = match snarl.get_node(from.id.node) {
        // Рерут как источник: фактический тип за ним (ребро решает).
        Some(n) if matches!(n.kind, SgNodeKind::Reroute) => reroute_in_type(snarl, from.id.node),
        Some(n) => out_type(n, from.id.output as u32),
        None => SgType::Scalar,
    };
    // Bool со float не смешивается вовсе (SG13b): даже на полиморфный
    // вход — иначе кодоген дал бы vecNf(bool). Свизл принимает любой
    // float-вектор (объявлен vec2 ради дефолта). Рерут проводит любой
    // тип: несовместимость честно покажет кодоген у потребителя.
    if target_reroute {
        true
    } else if got.is_bool() || want.is_bool() {
        got == want
    } else if target_swizzle {
        matches!(got, SgType::Vec2 | SgType::Vec3 | SgType::Vec4)
    } else {
        target_poly
            || got == want
            || got == SgType::Scalar
            || want == SgType::Scalar
            // Float-векторы разной ширины — как в Blender: сужение
            // срезает хвост, расширение добивает нулями (конвертацию
            // делает кодоген, coerce_vector).
            || (matches!(got, SgType::Vec2 | SgType::Vec3 | SgType::Vec4)
                && matches!(want, SgType::Vec2 | SgType::Vec3 | SgType::Vec4))
    }
}

/// Первый совместимый вход ноды `node` для провода из `src` — авто-подключение
/// ноды из брошенного провода (провод тянули ИЗ выхода). Порт — usize:
/// id пинов snarl usize, домен портов GE (u32) конвертирует вызывающий.
fn first_compatible_input(
    snarl: &Snarl<SgNode>,
    node: egui_snarl::NodeId,
    src: OutPinId,
) -> Option<usize> {
    let inputs = snarl.get_node(node)?.kind.inputs();
    let out_pin = snarl.out_pin(src);
    (0..inputs.len())
        .find(|&i| port_match(snarl, &out_pin, &snarl.in_pin(InPinId { node, input: i })))
}

/// Первый совместимый выход ноды `node` для провода во вход `dst` —
/// авто-подключение ноды из брошенного провода (провод тянули ИЗ входа).
fn first_compatible_output(
    snarl: &Snarl<SgNode>,
    node: egui_snarl::NodeId,
    dst: InPinId,
) -> Option<usize> {
    let outputs = snarl.get_node(node)?.kind.outputs();
    let in_pin = snarl.in_pin(dst);
    (0..outputs.len())
        .find(|&o| port_match(snarl, &snarl.out_pin(OutPinId { node, output: o }), &in_pin))
}

/// Операции выравнивания/распределения выделенных нод (подменю холста,
/// как в Unity SG).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AlignOp {
    Left,
    Right,
    Top,
    Bottom,
    CenterH,
    CenterV,
    DistributeH,
    DistributeV,
}

impl AlignOp {
    /// Подписи подменю в порядке показа.
    const ALL: &[(&str, AlignOp)] = &[
        ("По левому краю", AlignOp::Left),
        ("По правому краю", AlignOp::Right),
        ("По верхнему краю", AlignOp::Top),
        ("По нижнему краю", AlignOp::Bottom),
        ("Центр по горизонтали", AlignOp::CenterH),
        ("Центр по вертикали", AlignOp::CenterV),
        ("Распределить по горизонтали", AlignOp::DistributeH),
        ("Распределить по вертикали", AlignOp::DistributeV),
    ];
}

/// Новые позиции для align/distribute. Выравнивание — по позициям нод
/// (рамки нод примерно одной ширины, как в Blender); распределение —
/// равные промежутки между соседними по оси (крайние неподвижны).
fn align_positions(positions: &[(u64, egui::Pos2)], op: AlignOp) -> Vec<(u64, egui::Pos2)> {
    let mut out: Vec<(u64, egui::Pos2)> = positions.to_vec();
    if positions.len() < 2 {
        return out;
    }
    let (mut xs, mut ys): (Vec<f32>, Vec<f32>) = (Vec::new(), Vec::new());
    for (_, p) in positions {
        xs.push(p.x);
        ys.push(p.y);
    }
    let set_x = |out: &mut Vec<(u64, egui::Pos2)>, f: &dyn Fn(f32, f32, usize, f32) -> f32| {
        let min = xs.iter().copied().fold(f32::INFINITY, f32::min);
        let max = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let n = xs.len();
        let span = max - min;
        // Порядок распределения — по возрастанию x (stable sort).
        let mut order: Vec<usize> = (0..out.len()).collect();
        order.sort_by(|&a, &b| out[a].1.x.partial_cmp(&out[b].1.x).unwrap());
        for (rank, idx) in order.into_iter().enumerate() {
            out[idx].1.x = f(min, span, n, rank as f32);
        }
    };
    match op {
        AlignOp::Left => {
            let x = xs.iter().copied().fold(f32::INFINITY, f32::min);
            for (_, p) in &mut out {
                p.x = x;
            }
        }
        AlignOp::Right => {
            let x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            for (_, p) in &mut out {
                p.x = x;
            }
        }
        AlignOp::Top => {
            let y = ys.iter().copied().fold(f32::INFINITY, f32::min);
            for (_, p) in &mut out {
                p.y = y;
            }
        }
        AlignOp::Bottom => {
            let y = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            for (_, p) in &mut out {
                p.y = y;
            }
        }
        AlignOp::CenterH => {
            let mean = xs.iter().sum::<f32>() / xs.len() as f32;
            for (_, p) in &mut out {
                p.x = mean;
            }
        }
        AlignOp::CenterV => {
            let mean = ys.iter().sum::<f32>() / ys.len() as f32;
            for (_, p) in &mut out {
                p.y = mean;
            }
        }
        AlignOp::DistributeH => {
            set_x(&mut out, &|min, span, n, rank| {
                min + span * rank / (n - 1) as f32
            });
        }
        AlignOp::DistributeV => {
            let min = ys.iter().copied().fold(f32::INFINITY, f32::min);
            let max = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let n = ys.len();
            let span = max - min;
            let mut order: Vec<usize> = (0..out.len()).collect();
            order.sort_by(|&a, &b| out[a].1.y.partial_cmp(&out[b].1.y).unwrap());
            for (rank, idx) in order.into_iter().enumerate() {
                out[idx].1.y = min + span * rank as f32 / (n - 1) as f32;
            }
        }
    }
    out
}

/// Раскладка миникарты (SG27b): равномерный масштаб (мм-пиксель на единицу
/// графа) + смещение; содержимое центрируется в рамке с воздухом вокруг,
/// чтобы вьюпорт за край не упирался.
struct MinimapFit {
    /// Мм-пикселей на единицу графа.
    scale: f32,
    /// mm = graph * scale + offset.
    offset: egui::Vec2,
}

fn minimap_fit(bounds: egui::Rect, mm: egui::Rect, pad: f32) -> MinimapFit {
    let inner = mm.shrink(pad);
    // Воздух вокруг содержимого — вьюпорт и точки не прилипают к краю.
    let content = bounds.expand(30.0);
    let scale =
        (inner.width() / content.width().max(1.0)).min(inner.height() / content.height().max(1.0));
    let used = content.size() * scale;
    let center_shift = (inner.size() - used) * 0.5;
    MinimapFit {
        scale,
        offset: inner.min.to_vec2() + center_shift - content.min.to_vec2() * scale,
    }
}

impl MinimapFit {
    fn to_mm(&self, p: egui::Pos2) -> egui::Pos2 {
        p * self.scale + self.offset
    }
}

/// Миникарта холста (Unity SG): точки нод + рамка видимой области; клик
/// центрирует вид на точке, драг тащит вид (пан следующего кадра).
/// Панорамирование вида — не правка графа: в read-only режиме (.gsm)
/// работает.
fn draw_minimap(
    ui: &egui::Ui,
    panel: &mut PanelState,
    snarl_rect: egui::Rect,
    t_view: egui::emath::TSTransform,
    node_rects: &HashMap<u64, egui::Rect>,
) {
    let mm = egui::Rect::from_min_size(
        egui::pos2(snarl_rect.right() - 190.0, snarl_rect.bottom() - 130.0),
        egui::vec2(180.0, 120.0),
    )
    .intersect(snarl_rect);
    if !mm.is_positive() {
        return;
    }
    let resp = ui.interact(
        mm,
        ui.id().with("sg_minimap"),
        egui::Sense::click_and_drag(),
    );
    // Rect'ы нод — экранные (final_node_rect); переводим в граф-координаты.
    let nodes: Vec<egui::Rect> = node_rects
        .values()
        .map(|r| egui::Rect::from_min_size(t_view.inverse() * r.min, r.size() / t_view.scaling))
        .collect();
    let mut bounds = egui::Rect::NOTHING;
    for r in &nodes {
        bounds = bounds.union(*r);
    }
    let has_content = bounds.is_positive();
    let fit = has_content.then(|| minimap_fit(bounds, mm, 6.0));
    let painter = ui.painter().with_clip_rect(snarl_rect);
    painter.rect_filled(mm, 5, egui::Color32::from_black_alpha(150));
    painter.rect_stroke(
        mm,
        5,
        if resp.hovered() {
            egui::Stroke::new(1.5, crate::theme::ACCENT)
        } else {
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(40))
        },
        egui::StrokeKind::Inside,
    );
    let Some(fit) = fit else {
        return;
    };
    for r in &nodes {
        let r_mm = egui::Rect::from_min_size(fit.to_mm(r.min), r.size() * fit.scale);
        painter.rect_filled(r_mm, 1.5, egui::Color32::from_white_alpha(90));
    }
    // Рамка видимой области холста (обратный трансформ её углов).
    let vis = t_view.inverse() * snarl_rect;
    let v_mm = egui::Rect::from_min_size(fit.to_mm(vis.min), vis.size() * fit.scale);
    painter.rect_stroke(
        v_mm,
        2.0,
        egui::Stroke::new(1.5, crate::theme::ACCENT),
        egui::StrokeKind::Inside,
    );
    // Ввод: клик центрирует вид на точке, драг тащит его.
    let to_graph = |p: egui::Pos2| (p.to_vec2() - fit.offset) / fit.scale;
    let delta_graph = if resp.dragged() {
        Some(resp.drag_delta() / fit.scale)
    } else if resp.clicked() {
        let target = resp.interact_pointer_pos().map(to_graph);
        let center_now = to_graph(t_view.inverse() * snarl_rect.center());
        target.map(|t| t - center_now)
    } else {
        None
    };
    if let Some(d) = delta_graph {
        panel.minimap_pan = Some(-d * t_view.scaling);
    }
}

/// Меши главного превью (SG27e) — выбор в оверлее холста.
const PREVIEW_MESHES: &[(&str, graphon_render::mesh::MeshId)] = &[
    ("Сфера", graphon_render::mesh::MeshId::SPHERE),
    ("Плоскость", graphon_render::mesh::MeshId::PLANE),
    ("Куб", graphon_render::mesh::MeshId::CUBE),
];

/// Главное превью материала графа (SG27e, как main preview в Unity SG):
/// живой граф панели (model()) — несохранённые правки видны; ключ несёт
/// счётчик правок (mat_preview_seq) — кадр пересчитывается после каждой
/// правки. Оверлей в правом верхнем углу холста, layout не трогает.
fn draw_mat_preview(
    ui: &mut egui::Ui,
    world: &World,
    panel: &mut PanelState,
    browser: &mut crate::content_browser::Browser,
    previews: &crate::content_browser::PreviewStore,
    snarl_rect: egui::Rect,
) {
    let uid = panel
        .loaded
        .as_deref()
        .filter(|r| !r.is_empty())
        .and_then(|r| world.shader_uid_of(r));
    let Some(uid) = uid else {
        return; // новый несохранённый граф — uid не резолвится
    };
    let w = 172.0;
    let rect = egui::Rect::from_min_size(
        egui::pos2(snarl_rect.right() - w - 8.0, snarl_rect.top() + 8.0),
        egui::vec2(w, 200.0),
    )
    .intersect(snarl_rect);
    if !rect.is_positive() {
        return;
    }
    ui.painter().with_clip_rect(snarl_rect).rect_filled(
        rect,
        6,
        egui::Color32::from_black_alpha(150),
    );
    let mesh = panel.preview_mesh;
    let seq = panel.mat_preview_seq;
    let g = panel.model();
    let request = Some(crate::content_browser::SgPreviewRequest {
        uid,
        key: format!("sgpreview:{uid}:edit:{}:{seq}", mesh.0),
        graph: g,
        mesh,
        overrides: Default::default(),
    });
    // scope_builder (а не allocate_new_ui): не трогаем раскладку холста.
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(6.0)), |ui| {
        let selected = PREVIEW_MESHES
            .iter()
            .find(|(.., id)| *id == mesh)
            .map(|(l, _)| *l)
            .unwrap_or("?");
        egui::ComboBox::from_id_salt("sg_mat_preview_mesh")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (label, id) in PREVIEW_MESHES {
                    ui.selectable_value(&mut panel.preview_mesh, *id, *label);
                }
            });
        if let Some((id, pw, ph)) =
            crate::content_browser::preview_tile_id(ui, world, browser, previews, request)
        {
            let (r, _) = ui.allocate_exact_size(egui::vec2(160.0, 160.0), egui::Sense::hover());
            crate::content_browser::paint_image(ui.painter(), r, id, pw, ph);
        } else {
            // Кадр печётся — ячейка под тайл, чтобы оверлей не прыгал.
            ui.allocate_exact_size(egui::vec2(160.0, 160.0), egui::Sense::hover());
        }
    });
}

/// Вьюер snarl: пины из портовой таблицы, палитра в контекстном меню.
/// `textures` — имена слоёв библиотеки (подсказка ConstantTexture, SG7a).
struct GraphViewer<'a> {
    events: &'a mut Events,
    kind: SgKind,
    textures: &'a [String],
    params: &'a [shader_graph::SgParam],
    /// Кастомные параметры проекта (42a): снапшот пинов ноды
    /// «Параметры поверхности» на момент создания (из layout'а «Мира»).
    custom: Vec<shader_graph::SgFnPin>,
    /// Материальный набор (42b) — для «Параметров материала».
    custom_material: Vec<shader_graph::SgFnPin>,
    /// Текущая трансформация холста (SG22c): снarl сообщает её вьюеру
    /// после pan/zoom — переводит точку дропа из экрана в координаты графа.
    transform: egui::emath::TSTransform,
    /// Сдвиг вьюпорта холста с прошлого кадра: to_global хранится в
    /// экранных координатах — при переносе окна или смене раскладки колонок
    /// холст уезжает, а трансформ оставался бы на месте экрана (ноды
    /// «отрывались» от окна). current_transform добавляет дельту к
    /// трансформу до его сохранения и отрисовки.
    viewport_shift: egui::Vec2,
    /// Следующий свободный id ноды (SG10c): глобальный по base+записям —
    /// спавн внутри подграфа не должен коллидировать с основным списком.
    next_id: u64,
    /// Выделение снarla в id нод (SG10c): «Свернуть в подграф» из меню.
    selected: Vec<u64>,
    /// Только чтение (SG17c-хвост): холст в режиме инстанса — правки
    /// (рёбра, меню, спавн) игнорируются, граф правится в своём окне.
    read_only: bool,
    /// Колесо без Ctrl над холстом (snarl_ui съедает скролл): (фактор,
    /// курсор) — current_transform зумит к курсору после pan/zoom snarl.
    pending_zoom: Option<(f32, egui::Pos2)>,
    /// Кэш превью нод (панельный; обновляется в snarl_ui до show).
    previews: &'a mut crate::sg_node_preview::NodePreviews,
    /// Пан СКМ этого кадра (экранные px; применяется в current_transform).
    pending_pan: egui::Vec2,
    /// Превью включены (тулбар панели).
    previews_on: bool,
    /// Позиции пинов этого кадра (экран): (выход?, id ноды, порт) → центр
    /// ячейки пина. Концы проводов snarl — центры тех же ячеек (ui.rs:
    /// PinResponse.pos = r.rect.center()) — хит-тест даблклика по проводу.
    pin_pos: HashMap<(bool, u64, u32), egui::Pos2>,
    /// Итоговые rect'ы нод кадра (final_node_rect) — отсечка даблклика по
    /// ноде от даблклика по проводу под ней.
    node_rects: HashMap<u64, egui::Rect>,
}

impl<'a> GraphViewer<'a> {
    /// Запомнить центр ячейки пина (экран): у пустых ячеек рерута —
    /// позиция мини-ноды (трансформ прошлого кадра, для хит-теста хватит).
    fn record_pin_pos(
        &mut self,
        snarl: &Snarl<SgNode>,
        pin_node: egui_snarl::NodeId,
        is_out: bool,
        port: u32,
        ui: &egui::Ui,
    ) {
        let Some(sg) = snarl.get_node(pin_node).map(|n| n.id) else {
            return;
        };
        let center = if ui.min_rect().is_positive() {
            ui.min_rect().center()
        } else {
            snarl
                .get_node_info(pin_node)
                .map(|n| self.transform * (n.pos + egui::vec2(10.0, 5.0)))
                .unwrap_or(egui::Pos2::ZERO)
        };
        self.pin_pos.insert((is_out, sg, port), center);
    }
}

impl<'a> SnarlViewer<SgNode> for GraphViewer<'a> {
    fn title(&mut self, node: &SgNode) -> String {
        // Параметры (SG8/SG22a) — с именем: узлов-параметров может быть много.
        match &node.kind {
            SgNodeKind::ParamScalar { name }
            | SgNodeKind::ParamInt { name }
            | SgNodeKind::ParamBool { name }
            | SgNodeKind::ParamVec2 { name }
            | SgNodeKind::ParamVec3 { name }
            | SgNodeKind::ParamColor { name }
            | SgNodeKind::ParamTexture { name, .. } => return format!("№ {name}"),
            SgNodeKind::StaticSwitch { name } => return format!("? {name}"),
            SgNodeKind::EnumSwitch { name, cases } => {
                return format!("≡ {name} ({} вариантов)", cases.len())
            }
            _ => {}
        }
        node.kind.title().to_string()
    }

    // SG22c: снarl сообщает актуальную трансформацию (после pan/zoom) —
    // она переводит точку дропа из Blackboard в координаты холста.
    fn current_transform(
        &mut self,
        to_global: &mut egui::emath::TSTransform,
        _snarl: &mut Snarl<SgNode>,
    ) {
        // Компенсация сдвига вьюпорта (перенос окна, ресайз дока, колонки):
        // egui-snarl зовёт это ДО set_to_global — патч попадает и в
        // хранимый трансформ, и в отрисовку этого кадра.
        to_global.translation += self.viewport_shift + self.pending_pan;
        // Колесо без Ctrl — зум к курсору: тот же приём, что в
        // Scene::register_pan_and_zoom (перехваченный в snarl_ui скролл
        // pan уже не сдвинет). Кламп — дефолт snarl (стиль не задаёт).
        if let Some((factor, pointer)) = self.pending_zoom.take() {
            let pointer_in_scene = to_global.inverse() * pointer;
            *to_global = *to_global
                * egui::emath::TSTransform::from_translation(pointer_in_scene.to_vec2())
                * egui::emath::TSTransform::from_scaling(factor)
                * egui::emath::TSTransform::from_translation(-pointer_in_scene.to_vec2());
            to_global.scaling = to_global.scaling.clamp(0.2, 2.0);
        }
        self.transform = *to_global;
    }

    // ASE-стиль: шапка — цветная полоса по категории ноды (theme::SnarlCat),
    // скругление только сверху — низ стыкуется с телом ноды.
    // Рерут (капсула Unity) шапки не имеет.
    fn header_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) -> egui::Frame {
        if is_reroute(snarl, node) {
            return egui::Frame::NONE;
        }
        // Заметка (SG27a): шапка — приглушённый цвет самого стикера.
        if let Some(SgNodeKind::StickyNote { color, .. }) = snarl.get_node(node).map(|n| &n.kind) {
            let base = egui::Color32::from_rgba_unmultiplied(color[0], color[1], color[2], 0xFF);
            let dim = |c: u8| (c as f32 * 0.72) as u8;
            return default
                .fill(egui::Color32::from_rgb(
                    dim(base.r()),
                    dim(base.g()),
                    dim(base.b()),
                ))
                .corner_radius(egui::CornerRadius {
                    nw: 6,
                    ne: 6,
                    sw: 0,
                    se: 0,
                });
        }
        let cat = snarl
            .get_node(node)
            .map(|n| node_category(&n.kind))
            .unwrap_or(crate::theme::SnarlCat::Default);
        default
            .fill(crate::theme::snarl_header_fill(cat))
            .corner_radius(egui::CornerRadius {
                nw: 6,
                ne: 6,
                sw: 0,
                se: 0,
            })
    }

    // Рерут Unity-стиля: рамка = тёмная левая половина капсулы (правую
    // подмалёвывает выходной пин), радиус 5 при высоте ноды в один пин
    // (10px) даёт форму капсулы.
    fn node_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) -> egui::Frame {
        if is_reroute(snarl, node) {
            return egui::Frame::NONE
                .fill(crate::theme::REROUTE_LEFT)
                .corner_radius(5);
        }
        // Заметка (SG27a): подложка — цвет стикера, скругление со всех
        // сторон (шапка стыкуется тем же радиусом сверху).
        if let Some(SgNodeKind::StickyNote { color, .. }) = snarl.get_node(node).map(|n| &n.kind) {
            let base = egui::Color32::from_rgba_unmultiplied(color[0], color[1], color[2], 0xFF);
            return default
                .fill(egui::Color32::from_rgb(base.r(), base.g(), base.b()))
                .corner_radius(6);
        }
        default
    }

    // Рерут: сжимаем зазор между колонками пинов до нуля, чтобы точки
    // входа/выхода стояли вплотную к центру (круг точки накрывает оба
    // конца провода).
    fn has_node_style(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) -> bool {
        is_reroute(snarl, node)
    }

    fn apply_node_style(
        &mut self,
        style: &mut egui::Style,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) {
        if is_reroute(snarl, node) {
            style.spacing.item_spacing.x = 0.0;
        }
    }

    // Заголовок — белый жирный (ASE); шапка задаёт минимальную ширину ноды
    // (как в Blender — узлы примерно одной ширины). При наведении светлеет
    // именно полоса шапки: короткий сдержанный отклик (принципы
    // transitions-dev — ~0.1с, малая амплитуда; аниматор egui сам просит
    // репейнт до завершения).
    fn show_header(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        // Рерут — точка без шапки: ни заголовка, ни треугольника сворачивания.
        if is_reroute(snarl, node) {
            return;
        }
        ui.set_min_width(crate::theme::SNARL_NODE_MIN_WIDTH);
        let title = self.title(&snarl[node]);
        ui.label(
            egui::RichText::new(title)
                .strong()
                .color(egui::Color32::WHITE),
        );
        // Занятая полоса (min_rect), не весь max_rect ноды.
        let band = ui.min_rect();
        // Шеврон сворачивания тела — в правом углу шапки (как в Unity).
        // Состояние — SgNode.collapsed (едет в .gsg), не snarl.open:
        // раскладка нод переживает перезагрузку. Шеврон ПОСЛЕ заголовка:
        // allocate_rect продвигает курсор egui — до label он сдвигал
        // заголовок вправо, и у крайних узких нод заголовок вылетал за
        // клип (regress chain_out, пойман смоком free_example). Клик —
        // сворачивание; драг шапки (перенос ноды) мимо шеврона не глотается.
        let chev_rect = egui::Rect::from_min_size(
            egui::pos2(band.right() - 15.0, band.top() + 1.0),
            egui::vec2(14.0, 15.0),
        );
        let resp = ui.allocate_rect(chev_rect, egui::Sense::click());
        if resp.clicked() {
            if let Some(n) = snarl.get_node_mut(node) {
                n.collapsed = !n.collapsed;
            }
        }
        let collapsed = snarl[node].collapsed;
        let cx = chev_rect.center().x;
        let cy = chev_rect.center().y;
        let pts = if collapsed {
            // ► (свёрнуто — развернуть)
            vec![
                egui::pos2(cx - 2.0, cy - 3.5),
                egui::pos2(cx + 2.0, cy - 3.5),
                egui::pos2(cx, cy + 3.5),
            ]
        } else {
            // ▼ (развёрнуто — свернуть)
            vec![
                egui::pos2(cx - 3.5, cy - 2.0),
                egui::pos2(cx + 3.5, cy - 2.0),
                egui::pos2(cx, cy + 2.0),
            ]
        };
        let tri_color = if resp.hovered() {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_white_alpha(190)
        };
        ui.painter().add(egui::Shape::convex_polygon(
            pts,
            tri_color,
            egui::Stroke::NONE,
        ));
        let hovered = ui.rect_contains_pointer(band);
        let t =
            ui.ctx()
                .animate_value_with_time(ui.id().with("hover"), u8::from(hovered) as f32, 0.1);
        if t > 0.01 {
            ui.painter()
                .rect_filled(band, 0.0, egui::Color32::from_white_alpha((t * 12.0) as u8));
        }
    }

    fn inputs(&mut self, node: &SgNode) -> usize {
        node.kind.inputs().len()
    }

    fn outputs(&mut self, node: &SgNode) -> usize {
        node.kind.output_count()
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) -> impl SnarlPin + 'static {
        // Рерут: без подписи, кольцо на конце провода (цвет типа несёт провод).
        if is_reroute(snarl, pin.id.node) {
            let ty = reroute_in_type(snarl, pin.id.node);
            self.record_pin_pos(snarl, pin.id.node, false, pin.id.input as u32, ui);
            return reroute_pin(pin_color(ty), 1.0);
        }
        let node_kind = snarl.get_node(pin.id.node).map(|n| n.kind.clone());
        let port = node_kind
            .as_ref()
            .and_then(|k| k.inputs().get(pin.id.input as usize).cloned());
        let ty = port.as_ref().map(|p| p.ty).unwrap_or(SgType::Scalar);
        let name = port.map(|p| p.name).unwrap_or_else(|| "?".to_string());
        ui.label(egui::RichText::new(name).small());
        self.record_pin_pos(snarl, pin.id.node, false, pin.id.input as u32, ui);
        SgPin::Info(pin_info(ty))
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) -> impl SnarlPin + 'static {
        // Рерут: пин без подписи; цвет = тип на входе ноды (уйдёт в провод).
        if is_reroute(snarl, pin.id.node) {
            let ty = reroute_in_type(snarl, pin.id.node);
            self.record_pin_pos(snarl, pin.id.node, true, pin.id.output as u32, ui);
            return reroute_pin(pin_color(ty), -1.0);
        }
        let (name, ty) = match snarl.get_node(pin.id.node) {
            Some(node) => (
                match &node.kind {
                    SgNodeKind::SampleTexture
                    | SgNodeKind::ConstantTexture { .. }
                    | SgNodeKind::BakedTexture { .. }
                    | SgNodeKind::ParamTexture { .. } => ["rgb", "a"][pin.id.output as usize % 2],
                    SgNodeKind::SplitVec2 => ["x", "y"][pin.id.output as usize % 2],
                    SgNodeKind::SplitVec3 => ["x", "y", "z"][pin.id.output as usize % 3],
                    SgNodeKind::SplitVec4 => ["x", "y", "z", "w"][pin.id.output as usize % 4],
                    // SG12/SG25: у цикла — результаты каналов, индекс и
                    // feedback prev (значения начала итерации).
                    SgNodeKind::Loop { accs, .. } => {
                        const OUTS: [&str; 8] = [
                            "out", "out_1", "out_2", "out_3", "out_4", "out_5", "out_6", "out_7",
                        ];
                        const PREVS: [&str; 8] = [
                            "prev_0", "prev_1", "prev_2", "prev_3", "prev_4", "prev_5", "prev_6",
                            "prev_7",
                        ];
                        let n =
                            (*accs).clamp(1, graphon_render::shader_graph::MAX_LOOP_ACCS) as usize;
                        let p = pin.id.output as usize;
                        if p < n {
                            OUTS[p]
                        } else if p == n {
                            "i"
                        } else {
                            PREVS[(p - n - 1).min(7)]
                        }
                    }
                    SgNodeKind::PointLightByIndex => {
                        ["pos", "radius", "color"][pin.id.output as usize % 3]
                    }
                    // Кастомные параметры (42a/42b): built-in слова, затем —
                    // имена параметров снапшота.
                    SgNodeKind::SurfaceParameters { params }
                    | SgNodeKind::MaterialParameters { params } => {
                        const BUILTINS: [&str; 4] =
                            ["object_id", "surface_index", "instance", "material_slot"];
                        BUILTINS
                            .get(pin.id.output as usize)
                            .copied()
                            .or_else(|| {
                                params
                                    .get(pin.id.output as usize - BUILTINS.len())
                                    .map(|p| p.name.as_str())
                            })
                            .unwrap_or("?")
                    }
                    _ => "out",
                },
                out_type(node, pin.id.output as u32),
            ),
            None => ("?", SgType::Scalar),
        };
        // Подпись выхода не рисуется (решение: пин самодостаточен, надпись
        // «out» на узких нодах вечно упиралась в кружок).
        let _ = name;
        self.record_pin_pos(snarl, pin.id.node, true, pin.id.output as u32, ui);
        SgPin::Info(pin_info(ty))
    }

    /// Прямоугольники нод кадра — отсечка даблклика по проводу под нодой.
    fn final_node_rect(
        &mut self,
        node: egui_snarl::NodeId,
        rect: egui::Rect,
        _ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        if let Some(n) = snarl.get_node(node) {
            self.node_rects.insert(n.id, rect);
        }
    }

    fn has_body(&mut self, node: &SgNode) -> bool {
        // Шеврон шапки: тело свернуто целиком (инлайн-редакторы + превью).
        if node.collapsed {
            return false;
        }
        // Превью (Unreal/Unity): тело есть и у нод без инлайн-редактора;
        // при preview_hidden — строка возврата миниатюры.
        self.previews_on && crate::sg_node_preview::previewable(&node.kind)
            || matches!(
                node.kind,
                SgNodeKind::ConstantScalar { .. }
                    | SgNodeKind::ConstantColor { .. }
                    | SgNodeKind::ConstantTexture { .. }
                    | SgNodeKind::Loop { .. }
                    | SgNodeKind::Compare { .. }
                    | SgNodeKind::Swizzle { .. }
                    | SgNodeKind::StickyNote { .. }
                    | SgNodeKind::VaryingOut { .. }
                    | SgNodeKind::VaryingIn { .. }
            )
    }

    fn show_body(
        &mut self,
        node_id: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        let Some(node) = snarl.get_node_mut(node_id) else {
            return;
        };
        match &mut node.kind {
            SgNodeKind::VaryingOut { name, ty } | SgNodeKind::VaryingIn { name, ty } => {
                // Кастомный интерполятор (SG27g): имя — ASCII-идентификатор
                // WGSL (поле sg_v_<имя> в VsOut), тип — float-семейство.
                let mut edited = false;
                ui.horizontal(|ui| {
                    edited |= ui
                        .add_sized(
                            [90.0, 18.0],
                            egui::TextEdit::singleline(name).hint_text("имя"),
                        )
                        .changed();
                    egui::ComboBox::from_id_salt(("sg_vty", node_id))
                        .selected_text(match *ty {
                            SgType::Scalar => "f32",
                            SgType::Vec2 => "vec2f",
                            SgType::Vec3 => "vec3f",
                            SgType::Vec4 => "vec4f",
                            other => other.wgsl_name(),
                        })
                        .show_ui(ui, |ui| {
                            for t in [SgType::Scalar, SgType::Vec2, SgType::Vec3, SgType::Vec4] {
                                edited |= ui
                                    .selectable_value(
                                        ty,
                                        t,
                                        match t {
                                            SgType::Scalar => "f32",
                                            SgType::Vec2 => "vec2f",
                                            SgType::Vec3 => "vec3f",
                                            SgType::Vec4 => "vec4f",
                                            _ => unreachable!(),
                                        },
                                    )
                                    .changed();
                            }
                        });
                });
                if edited {
                    self.events.changed = true;
                }
            }
            SgNodeKind::StickyNote { title, text, color } => {
                // Карточка фиксированной ширины: TextEdit в Ui ноды с
                // max_rect(EVERYTHING) тянул бы available_width бесконечно.
                let w = 240.0;
                let mut edited = false;
                ui.allocate_ui_with_layout(
                    egui::vec2(w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        edited |= ui
                            .add_sized(
                                [w, 20.0],
                                egui::TextEdit::singleline(title).hint_text("Заголовок"),
                            )
                            .changed();
                        edited |= ui
                            .add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(6)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Текст заметки…"),
                            )
                            .changed();
                        let mut c = egui::Color32::from_rgba_unmultiplied(
                            color[0], color[1], color[2], 0xFF,
                        );
                        ui.horizontal(|ui| {
                            edited |= ui.color_edit_button_srgba(&mut c).changed();
                            ui.label(egui::RichText::new("цвет подложки").small());
                        });
                        *color = c.to_array();
                    },
                );
                if edited {
                    self.events.changed = true;
                }
            }
            SgNodeKind::ConstantScalar { value } => {
                ui.add(egui::DragValue::new(value).speed(0.05));
            }
            SgNodeKind::ConstantColor { value } => {
                // egui-пикер в u8; храним линейный f32 (как в Детали).
                let mut srgb = [
                    (value[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                    (value[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                    (value[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                ];
                if ui.color_edit_button_srgb(&mut srgb).changed() {
                    let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                    *value = [lin(srgb[0]), lin(srgb[1]), lin(srgb[2])];
                }
            }
            SgNodeKind::ConstantTexture { path, .. } => {
                // Ключ библиотеки («assets/textures/x.png»); запекается в
                // слой при сборке кадра (SG7a). Нет в библиотеке — белый.
                ui.add_sized(
                    [120.0, 18.0],
                    egui::TextEdit::singleline(path).hint_text("assets/textures/x.png"),
                );
                let key = path.trim();
                let found = key.is_empty() || self.textures.iter().any(|n| n == key);
                if !found {
                    ui.colored_label(
                        crate::sg_blackboard::WARN_AMBER,
                        "нет в библиотеке — белый слой",
                    );
                }
            }
            SgNodeKind::Loop { fold, .. } => {
                // Операция свёртки цикла (SG12; Set — SG25): сумма /
                // минимум / максимум / замена. Каналы и предикат cont —
                // в «Детали» (структурная правка).
                egui::ComboBox::from_id_salt(("sg_fold", node_id))
                    .selected_text(fold.label())
                    .show_ui(ui, |ui| {
                        for f in SgFold::ALL {
                            ui.selectable_value(fold, *f, f.label());
                        }
                    });
            }
            SgNodeKind::Swizzle { mask } => {
                // Маска свизла (SG13c): 1–4 символа xyzw; каждый индекс
                // обязан быть в пределах ширины входа — это кодоген знает
                // точнее, здесь только форма.
                ui.add_sized(
                    [72.0, 18.0],
                    egui::TextEdit::singleline(mask).hint_text("xyz"),
                );
                let ok = !mask.is_empty()
                    && mask.chars().count() <= 4
                    && mask.chars().all(|c| matches!(c, 'x' | 'y' | 'z' | 'w'));
                if !ok {
                    ui.colored_label(crate::sg_blackboard::WARN_AMBER, "маска: 1–4 символа xyzw");
                }
            }
            SgNodeKind::Compare { op } => {
                // Операция сравнения (SG13b).
                egui::ComboBox::from_id_salt(("sg_cmp", node_id))
                    .selected_text(op.op_label())
                    .show_ui(ui, |ui| {
                        for o in SgCmp::ALL {
                            ui.selectable_value(op, *o, o.op_label());
                        }
                    });
            }
            _ => {}
        }
        // Превью ноды (Unreal/Unity): миниатюра выхода под инлайн-редактором.
        // Видимость — preview_shown: явный выбор пользователя (Some) либо
        // видовой дефолт (развёрнуты только текстуры и текстурные самплы).
        // Кнопка «▲» над ней скрывает превью ОТДЕЛЬНО от тела (едет в .gsg);
        // вместо скрытого — строка с «▼» возвращает миниатюру.
        if self.previews_on && crate::sg_node_preview::previewable(&node.kind) {
            if !crate::sg_node_preview::preview_shown(node) {
                // Размер строго фиксированный: тело ноды живёт в Ui с
                // max_rect(Rect::EVERYTHING) — available_width() бесконечен,
                // и строка «во всю ширину» раздувала ноду до бесконечности.
                let (btn, resp) =
                    ui.allocate_exact_size(egui::vec2(24.0, 12.0), egui::Sense::click());
                if resp.clicked() {
                    node.preview_hidden = Some(false);
                }
                paint_chevron(ui, btn, false, resp.hovered());
            } else {
                let prect = crate::sg_node_preview::draw(ui, self.previews, node.id);
                let btn = egui::Rect::from_center_size(
                    egui::pos2(prect.center().x, prect.top() + 6.0),
                    egui::vec2(22.0, 11.0),
                );
                // allocate ПОСЛЕ картинки — egui отдаёт клик верхнему виджету.
                let resp = ui.allocate_rect(btn, egui::Sense::click());
                if resp.hovered() {
                    ui.painter()
                        .rect_filled(btn, 3.0, egui::Color32::from_black_alpha(140));
                }
                if resp.clicked() {
                    node.preview_hidden = Some(true);
                }
                paint_chevron(ui, btn, true, resp.hovered());
            }
        }
    }

    /// Валидация коннекта: тип выхода — скаляр либо совпадает с типом входа;
    /// входы полиморфных нод принимают любой тип. Один вход — одно ребро
    /// (прежние вытесняются).
    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        if !port_match(snarl, from, to) {
            return;
        }
        let old: Vec<OutPinId> = to.remotes.iter().copied().collect();
        for r in old {
            snarl.disconnect(r, to.id);
        }
        snarl.connect(from.id, to.id);
        self.events.changed = true;
    }
    fn disconnect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        snarl.disconnect(from.id, to.id);
        self.events.changed = true;
    }

    /// ПКМ по фону холста включает меню добавления (show_graph_menu ниже):
    /// без этого хука egui-snarl меню не открывает. Над нодой не
    /// перехватываем — там своё меню (has_node_menu), иначе всплывут оба.
    /// pos здесь экранный (raw interact_pos), как и rect'ы нод из
    /// final_node_rect — сравниваем напрямую.
    fn has_graph_menu(&mut self, pos: egui::Pos2, _snarl: &mut Snarl<SgNode>) -> bool {
        if self.read_only {
            return false;
        }
        !self.node_rects.values().any(|r| r.contains(pos))
    }

    /// Палитра нод: правый клик по фону, категории.
    fn show_graph_menu(&mut self, pos: egui::Pos2, ui: &mut egui::Ui, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        ui.set_min_width(150.0);
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = self.next_id;
        let mut spawn: Option<SgNodeKind> = None;
        let mut align_op: Option<AlignOp> = None;
        // Выравнивание/распределение выделенного (как в Unity SG).
        if self.selected.len() >= 2 {
            ui.menu_button("Выравнивание", |ui| {
                for (label, op) in AlignOp::ALL {
                    if ui.button(*label).clicked() {
                        align_op = Some(*op);
                        ui.close();
                    }
                }
            });
            ui.separator();
        }
        // Список общий с палитрой «Ноды» (sg_palette): класс-фильтр внутри
        // билдера — меню и колонка не разъезжаются.
        let cats = crate::sg_palette::spawnable_categories(
            self.kind,
            self.params,
            &self.custom,
            &self.custom_material,
        );
        for (category, kinds) in &cats {
            ui.menu_button(*category, |ui| {
                for k in kinds {
                    if ui.button(k.title()).clicked() {
                        spawn = Some(k.clone());
                    }
                }
            });
        }
        if let Some(op) = align_op {
            let positions: Vec<(u64, egui::Pos2)> = self
                .selected
                .iter()
                .filter_map(|&id| {
                    snarl
                        .nodes_pos_ids()
                        .find(|(_, _, n)| n.id == id)
                        .map(|(_, p, _)| (id, p))
                })
                .collect();
            for (id, p) in align_positions(&positions, op) {
                if let Some((nid, _, _)) = snarl.nodes_pos_ids().find(|(_, _, n)| n.id == id) {
                    if let Some(info) = snarl.get_node_info_mut(nid) {
                        info.pos = p;
                    }
                }
            }
            self.events.changed = true;
        }
        if let Some(kind) = spawn {
            snarl.insert_node(pos, SgNode::new(next_id, [pos.x, pos.y], kind));
            self.events.changed = true;
        }
    }

    /// Брошенный провод на пустом холсте (как в Unity SG): открываем меню
    /// добавления ноды.
    fn has_dropped_wire_menu(&mut self, _src_pins: AnyPins, _snarl: &mut Snarl<SgNode>) -> bool {
        !self.read_only
    }

    /// Новая нода из брошенного провода автоматически подключается к
    /// освобождённому пину: провод из выхода → первый совместимый вход
    /// новой ноды; провод из входа → первый совместимый выход.
    fn show_dropped_wire_menu(
        &mut self,
        pos: egui::Pos2,
        ui: &mut egui::Ui,
        src_pins: AnyPins,
        snarl: &mut Snarl<SgNode>,
    ) {
        if self.read_only {
            return;
        }
        ui.set_min_width(150.0);
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = self.next_id;
        let mut spawn: Option<SgNodeKind> = None;
        // Список общий с палитрой «Ноды» и ПКМ-меню: класс-фильтр внутри
        // билдера — меню не разъезжаются.
        let cats = crate::sg_palette::spawnable_categories(
            self.kind,
            self.params,
            &self.custom,
            &self.custom_material,
        );
        for (category, kinds) in &cats {
            ui.menu_button(*category, |ui| {
                for k in kinds {
                    if ui.button(k.title()).clicked() {
                        spawn = Some(k.clone());
                    }
                }
            });
        }
        let Some(kind) = spawn else {
            return;
        };
        let node = snarl.insert_node(pos, SgNode::new(next_id, [pos.x, pos.y], kind));
        // Драг — один провод: берём первый пин источника.
        match src_pins {
            AnyPins::Out(src) => {
                if let Some(&src) = src.first() {
                    if let Some(input) = first_compatible_input(snarl, node, src) {
                        let out_pin = snarl.out_pin(src);
                        let in_pin = snarl.in_pin(InPinId { node, input });
                        self.connect(&out_pin, &in_pin, snarl);
                    }
                }
            }
            AnyPins::In(src) => {
                if let Some(&dst) = src.first() {
                    if let Some(output) = first_compatible_output(snarl, node, dst) {
                        let out_pin = snarl.out_pin(OutPinId { node, output });
                        let in_pin = snarl.in_pin(dst);
                        self.connect(&out_pin, &in_pin, snarl);
                    }
                }
            }
        }
        self.events.changed = true;
    }

    fn has_node_menu(&mut self, _node: &SgNode) -> bool {
        !self.read_only
    }

    fn show_node_menu(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        let node_id = snarl.get_node(node).map(|n| n.id);
        let kind = snarl.get_node(node).map(|n| n.kind.clone());
        match kind.as_ref() {
            // Нода-подграф: вход (просмотр внутренностей) и расформировать.
            Some(SgNodeKind::Subgraph { sub, .. }) => {
                if ui
                    .button("Раскрыть (войти)")
                    .on_hover_text("показать внутренности; правки пишутся в запись подграфа")
                    .clicked()
                {
                    ui.close();
                    self.events.action = Some(PendingAction::Expand { sub: *sub });
                }
                if ui
                    .button("Расформировать")
                    .on_hover_text("вернуть ноды в основной список и удалить подграф")
                    .clicked()
                {
                    ui.close();
                    self.events.action = Some(PendingAction::Dissolve { sub: *sub });
                }
            }
            _ => {
                // Свернуть выделение (+ эта нода) в подграф: границы —
                // перерезанные рёбра; проверка видов — как в collapse.
                let mut ids = self.selected.clone();
                if let Some(id) = node_id {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                ids.sort_unstable();
                ids.dedup();
                let by_id = |id: u64| snarl.nodes().find(|n| n.id == id).map(|n| &n.kind);
                let ok = !ids.is_empty()
                    && ids
                        .iter()
                        .all(|id| by_id(*id).is_some_and(shader_graph::collapsible));
                let btn = ui.add_enabled(ok, egui::Button::new("Свернуть в подграф"));
                if ok && btn.clicked() {
                    ui.close();
                    let count = snarl
                        .nodes()
                        .filter(|n| matches!(n.kind, SgNodeKind::Subgraph { .. }))
                        .count();
                    self.events.action = Some(PendingAction::Collapse {
                        ids,
                        name: format!("Подграф {}", count + 1),
                    });
                } else if !ok {
                    btn.on_disabled_hover_text(
                        "выделение пусто либо содержит выходную ноду, вершинную стадию или подграф",
                    );
                }
            }
        }
        ui.separator();
        if ui.button("Удалить").clicked() {
            ui.close();
            snarl.remove_node(node);
            self.events.changed = true;
        }
    }
}

/// Показ окна из плавающей секции (этап 29): ветка дока рисуется в
/// док-блоке ([`docked_ui`]), здесь — только плавающий режим. Окно с
/// выбором ассета — без загруженного .gsg редактор закрывается.
pub fn show(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
) {
    if !(session.shader_editor_open && !session.shader_editor_docked) {
        return;
    }
    show_core(ui, world, session, previews, false);
}

/// Ветка дока из док-блока (этап 29): нижний док с холстом snarl.
/// None — не прикреплён (или закрыт) и здесь не рисуется.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
) -> Option<egui::Rect> {
    if !(session.shader_editor_open && session.shader_editor_docked) {
        return None;
    }
    show_core(ui, world, session, previews, true)
}

/// Общее ядро: пре-логика загрузки, контейнер (док/окно), пост-логика
/// сохранения и undo. Возвращает прямоугольник панели в доке (для пина
/// открепления).
/// Общий скелет окна SG-панели (R2): плавающее/прикреплённое окно, пин
/// док/ундок, синхронизация open-флага. Тело получает `&mut EditorSession`
/// параметром — chrome и тело не спорят за заёмы сессии. Возвращает
/// прямоугольник показанного окна (для раскладки редактора).
fn sg_window_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    docked: bool,
    title: &str,
    body: impl FnOnce(&mut egui::Ui, &mut EditorSession),
) -> Option<egui::Rect> {
    let mut open = session.shader_editor_open;
    let dock_rect = if docked {
        crate::editor::docked_window_ui(&SHADER_SPEC, ui, true, true, |ui| body(ui, session))
    } else {
        let saved = session.float_rect_of(title);
        let out = crate::editor::floating_window_ui(
            &SHADER_SPEC,
            ui,
            open,
            false,
            title.to_string(),
            saved,
            |ui| body(ui, session),
        );
        open = out.open;
        if out.pin_dock_clicked {
            session.shader_editor_docked = true;
        }
        out.shown
    };
    session.shader_editor_open = open;
    dock_rect
}

fn show_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
    docked: bool,
) -> Option<egui::Rect> {
    let Some(rel) = session.shader_editing.clone() else {
        session.shader_editor_open = false;
        return None;
    };
    // Материал-инстанс (SG17c): отдельное ядро — таблица оверрайдов
    // поверх read-only родительского графа.
    if rel.ends_with(".gsm") {
        return show_instance_core(ui, world, session, previews, docked, &rel);
    }
    // Материал-ассет (.gmat, SG22i): отдельное ядро — редактор материала
    // (параметры/текстуры/PBR), как Material Editor в UE по двойному клику.
    if rel.ends_with(".gmat") {
        return show_material_core(ui, world, session, docked, &rel);
    }
    if rel.is_empty() {
        session.shader_panel.ensure_blank();
    } else {
        session.shader_panel.ensure_loaded(&rel);
        // SG24c: внешняя смена .gsg — раньше «Сохранить»: чистый snarl
        // перечитывается, правки пользователя дают конфликт с решением.
        session.shader_panel.check_external();
    }
    let title = format!(
        "{} — {}",
        crate::editor::WIN_SHADER_GRAPH,
        session.shader_panel.name
    );
    // Снимок «до» кадра — на случай структурной правки в нём.
    let before = session
        .shader_panel
        .model()
        .to_gsg_string()
        .unwrap_or_default();
    let mut changed = false;
    let mut save_requested = false;

    let dock_rect = sg_window_ui(ui, session, docked, &title, |ui, session| {
        body_ui(
            ui,
            world,
            &mut session.shader_panel,
            &mut session.browser,
            previews,
            &mut changed,
            &mut save_requested,
        )
    });
    if !docked {
        if let Some(rect) = dock_rect {
            session.capture_float_rect(&title, rect);
        }
    } else {
        // DnD из браузера: drop_payload сверяет релиз с этим rect (панель
        // рисуется ниже браузера — важен rect прошлого кадра, см.
        // sg_canvas_surface в content_browser).
        session.shader_panel.dock_rect = dock_rect;
    }
    if save_requested {
        save_open_graph(session, previews, world);
    }
    if changed && session.shader_editor_open {
        // SG24c: правка панели — аргумент для конфликта при внешней смене.
        session.shader_panel.dirty = true;
        // SG27e: главное превью материала пересчитывается по счётчику правок.
        session.shader_panel.mat_preview_seq += 1;
        let after = session
            .shader_panel
            .model()
            .to_gsg_string()
            .unwrap_or_default();
        session.push_shader_graph(rel.clone(), before, after);
    }
    dock_rect
}

// ─── Режим инстанса (SG17c) ─────────────────────────────────────────────

/// Ядро панели в режиме .gsm: рабочая копия инстанса + таблица оверрайдов
/// поверх родительского графа. Граф read-only — правки параметров пишутся
/// в .gsm кнопкой «Сохранить» (undo — Command::MaterialInstance).
fn show_instance_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
    docked: bool,
    rel: &str,
) -> Option<egui::Rect> {
    // Рабочая копия перечитывается при смене ассета; диск — истина в момент
    // открытия (как ensure_loaded у графа; resync после undo — при
    // переоткрытии).
    if session.shader_panel.instance_loaded.as_deref() != Some(rel) {
        let loaded = world
            .load_material_instance(rel)
            .ok()
            .and_then(|uid| world.material_instances.get(&uid).cloned());
        match loaded {
            Some(inst) => {
                session.shader_panel.instance = Some(inst);
                session.shader_panel.instance_loaded = Some(rel.to_string());
            }
            None => {
                log::warn!("материал-инстанс «{rel}»: не читается");
                session.shader_editing = None;
                return None;
            }
        }
    }
    let panel = &mut session.shader_panel;
    let Some(inst) = panel.instance.clone() else {
        return None;
    };
    // Родительский граф в snarl — источник params и холста.
    if panel.loaded.as_deref() != Some(inst.parent.path.as_str()) {
        panel.ensure_loaded(&inst.parent.path);
    }
    // Холст инстанса — основной список: вход в подграф из прошлого
    // состояния панели сбрасывается (из read-only записи не выйти).
    if panel.open_subgraph.is_some() {
        panel.exit_subgraph();
    }
    let name = inst.name.clone();
    let parent_rel = inst.parent.path.clone();

    let mut save_requested = false;
    let mut open_parent = false;
    let title = format!("{} — {} (.gsm)", crate::editor::WIN_SHADER_GRAPH, name);
    let dock_rect = sg_window_ui(ui, session, docked, &title, |ui, session| {
        instance_body_ui(
            ui,
            InstanceBody {
                world,
                browser: &mut session.browser,
                previews,
                panel: &mut session.shader_panel,
                inst: &inst,
            },
            &mut save_requested,
            &mut open_parent,
        )
    });
    if open_parent {
        session.shader_editing = Some(parent_rel);
    }
    if save_requested {
        save_instance(world, session, previews, rel);
    }
    dock_rect
}

/// Режим материала (.gmat, SG22i): рабочая копия берётся из мира каждый
/// кадр, правки пишутся в ассет сразу (файл + мир + undo — цикл
/// `save_material_asset` инспектора, 43). Двойной клик в браузере.
fn show_material_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    docked: bool,
    rel: &str,
) -> Option<egui::Rect> {
    let uid = match world.material_asset_uid_of(rel) {
        Some(u) => Some(u),
        None => world.load_material_asset(rel).ok(),
    };
    let Some(uid) = uid.filter(|u| world.materials.contains_key(u)) else {
        log::warn!("материал «{rel}»: не читается");
        session.shader_editing = None;
        return None;
    };
    let mut mat = world.materials[&uid].clone();
    let name = mat.name.clone();
    let parent_rel = mat
        .shader
        .as_ref()
        .map(|g| g.path.clone())
        .unwrap_or_default();

    let mut open_parent = false;
    let title = format!("{} — {} (материал)", crate::editor::WIN_SHADER_GRAPH, name);
    let dock_rect = sg_window_ui(ui, session, docked, &title, |ui, session| {
        material_body_ui(ui, world, session, rel, &mut mat, &mut open_parent)
    });
    if open_parent && !parent_rel.is_empty() {
        // Граф материала — в редакторе графа (SG22h: живой список
        // параметров в этом окне материала).
        session.shader_editing = Some(parent_rel);
    }
    dock_rect
}

/// Тело режима материала: шапка (шейдер + «Открыть граф»), параметры
/// графа (оверрайды материала «•»/сброс), слоты текстур, PBR-строки.
fn material_body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    mat: &mut crate::graphon_material::GraphonMaterial,
    open_parent: &mut bool,
) {
    ui.horizontal(|ui| {
        let shader_path = mat
            .shader
            .as_ref()
            .map(|g| g.path.clone())
            .unwrap_or_else(|| "(дефолтная PBR)".into());
        ui.label(format!("Шейдер: {shader_path}"));
        if !shader_path.is_empty() && ui.button("Открыть граф →").clicked() {
            *open_parent = true;
        }
    });
    ui.separator();

    // Параметры графа: корень цепочки шейдера (как в инстанс-таблице).
    let shader_uid = mat.shader.as_ref().and_then(|g| {
        if g.uid != 0 && world.shader_graphs.contains_key(&g.uid) {
            Some(g.uid)
        } else {
            world
                .shader_uid_of(&g.path)
                .or_else(|| world.material_instance_uid_of(&g.path))
        }
    });
    let root_uid = match shader_uid {
        // Обычный граф resolve_material не резолвит (это не цепочка .gsm) —
        // фолбэк на сам uid.
        Some(u) => {
            Some(
                world
                    .resolve_material(u)
                    .map_or(u, |r| if r.root_uid != 0 { r.root_uid } else { u }),
            )
        }
        None => None,
    };
    let graph_params: Vec<_> = root_uid
        .and_then(|r| world.shader_graphs.get(&r))
        .map(|g| g.params.iter().filter(|p| p.exposed).cloned().collect())
        .unwrap_or_default();
    if !graph_params.is_empty() {
        ui.strong("Параметры графа");
        let tex_names: Vec<String> = world.texture_names();
        let mut dirty_params = false;
        for p in &graph_params {
            let overridden = mat.sg_params.contains_key(&p.name);
            let mut value = mat
                .sg_params
                .get(&p.name)
                .cloned()
                .unwrap_or_else(|| p.default.clone());
            ui.horizontal(|ui| {
                ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
                ui.label(&p.name);
                // SG22b: общий редактор значений (все типы + слайдер).
                if crate::sg_blackboard::param_value_ui(
                    ui,
                    egui::Id::new("gmat_param").with(&p.name),
                    &mut value,
                    &tex_names,
                    p.range,
                    false,
                    p.options.as_deref(),
                ) {
                    mat.sg_params.insert(p.name.clone(), value);
                    dirty_params = true;
                }
                if overridden && ui.small_button("сброс").clicked() {
                    mat.sg_params.remove(&p.name);
                    dirty_params = true;
                }
            });
        }
        if dirty_params {
            crate::editor::inspector::save_material_asset(world, session, rel, mat.clone());
        }
        ui.separator();
    }

    // Текстуры и PBR — те же строки, что в инспекторе (43/44d).
    let mut dirty = crate::editor::inspector::gmat_texture_rows_ui(ui, world, mat);
    dirty |= crate::editor::inspector::gmat_rows_ui(ui, mat);
    if dirty {
        crate::editor::inspector::save_material_asset(world, session, rel, mat.clone());
    }
}

/// Данные тела инстанса (R4): источники таблицы оверрайдов одним пакетом.
struct InstanceBody<'a> {
    world: &'a mut World,
    browser: &'a mut crate::content_browser::Browser,
    previews: &'a crate::content_browser::PreviewStore,
    panel: &'a mut PanelState,
    inst: &'a crate::material_instance::MaterialInstance,
}

/// Тело режима инстанса: шапка (родитель, открыть граф, сохранить, WGSL) +
/// таблица оверрайдов параметров корневого графа.
fn instance_body_ui(
    ui: &mut egui::Ui,
    cx: InstanceBody<'_>,
    save_requested: &mut bool,
    open_parent: &mut bool,
) {
    let InstanceBody {
        world,
        browser,
        previews,
        panel,
        inst,
    } = cx;
    ui.horizontal(|ui| {
        ui.label(format!("Родитель: {}", inst.parent.path));
        if ui
            .button("Открыть граф →")
            .on_hover_text("Править родительский .gsg в редакторе графа")
            .clicked()
        {
            *open_parent = true;
        }
        ui.separator();
        if ui.button("Сохранить (Ctrl+S)").clicked() {
            *save_requested = true;
        }
        ui.toggle_value(&mut panel.canvas_open, "Холст")
            .on_hover_text("Холст родительского графа — только чтение (правки в его окне)");
        ui.toggle_value(&mut panel.wgsl_open, "WGSL");
    });
    ui.separator();
    // Холст родителя read-only (SG17c-хвост): видеть граф, который
    // переопределяет инстанс; правки (рёбра/меню/дропы) вьюер игнорирует.
    // Высота ограничена: snarl занимает доступную ячейку целиком, без
    // потолка он выталкивает таблицу параметров за клип окна.
    if panel.canvas_open {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_height(300.0);
            ui.set_max_height(300.0);
            ui.set_min_width(ui.available_width());
            let mut ro_changed = false;
            snarl_ui(ui, world, panel, browser, previews, &mut ro_changed);
        });
        ui.separator();
    }

    // Параметры корневого графа + унаследованные значения (корневые
    // дефолты ← цепочка выше родителя; сам инстанс в цепочку не входит).
    let parent_uid = world.shader_uid_of(&inst.parent.path);
    let resolved = parent_uid.and_then(|u| world.resolve_material(u));
    let root_uid = match &resolved {
        Some(r) => (r.root_uid != 0).then_some(r.root_uid),
        None => parent_uid,
    };
    let graph_params: Vec<shader_graph::SgParam> = match root_uid {
        Some(r) => world
            .shader_graphs
            .get(&r)
            .map(|g| g.params.iter().filter(|p| p.exposed).cloned().collect())
            .unwrap_or_default(),
        None => panel.params.iter().filter(|p| p.exposed).cloned().collect(),
    };
    let mut inherited: std::collections::BTreeMap<String, shader_graph::SgParamValue> =
        match root_uid {
            Some(r) => world
                .shader_graphs
                .get(&r)
                .map(|g| {
                    g.params
                        .iter()
                        .map(|p| (p.name.clone(), p.default.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            None => panel
                .params
                .iter()
                .map(|p| (p.name.clone(), p.default.clone()))
                .collect(),
        };
    if let Some(r) = &resolved {
        for (k, v) in &r.merged {
            inherited.insert(k.clone(), v.clone());
        }
    }
    let tex_names: Vec<String> = world.texture_names();

    // Превью-шар (SG22j): корень цепочки + мерж (родитель ← сам инстанс),
    // ключ sgpreview:{root}:{хэш} — как тайл браузера; запрос идёт в
    // рендер-поток один раз, кадр приходит в previews.
    {
        let mut ov = resolved
            .as_ref()
            .map(|r| r.merged.clone())
            .unwrap_or_default();
        for (k, v) in &inst.params {
            ov.insert(k.clone(), v.clone());
        }
        let request = root_uid.and_then(|r| {
            world.shader_graphs.get(&r).cloned().map(|g| {
                let oh = crate::world::sg_overrides_hash(&ov);
                crate::content_browser::SgPreviewRequest {
                    uid: r,
                    key: format!("sgpreview:{r}:{oh}"),
                    graph: g,
                    mesh: graphon_render::mesh::MeshId::SPHERE,
                    overrides: ov.clone(),
                }
            })
        });
        if let Some((id, w, h)) =
            crate::content_browser::preview_tile_id(ui, world, browser, previews, request)
        {
            // Превью в окне инстанса крупнее тайла браузера (SG17c-хвост).
            let side = 160.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            crate::content_browser::paint_image(ui.painter(), rect, id, w, h);
        }
    }

    let unknown = world.unknown_instance_params(inst);
    if graph_params.is_empty() {
        if !unknown.is_empty() {
            ui.colored_label(
                crate::sg_blackboard::WARN_ORANGE,
                format!(
                    "Чужие параметры ({}): {} — у корневого графа параметров нет, рантайм не читает",
                    unknown.len(),
                    unknown.join(", ")
                ),
            );
        }
        ui.colored_label(
            crate::sg_blackboard::WARN_SOFT,
            "У родительского графа нет параметров (или он не загружен)",
        );
        return;
    }
    // WGSL родителя — до мутирующего займа instance (замыкание ScrollArea
    // читает panel иначе); fns — резолв FunctionCall свободного графа.
    let wgsl = panel.wgsl_open.then(|| {
        let fns = fn_graphs(world);
        panel.generated_with(&fns)
    });
    let Some(inst) = panel.instance.as_mut() else {
        return;
    };
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("gsm_params_grid")
            .num_columns(4)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for p in &graph_params {
                    let overridden = inst.params.contains_key(&p.name);
                    if overridden {
                        ui.label("•");
                    } else {
                        ui.label(" ");
                    }
                    ui.label(if p.is_static {
                        format!("{} (стат)", p.name)
                    } else {
                        p.name.clone()
                    });
                    let mut current = inst
                        .params
                        .get(&p.name)
                        .cloned()
                        .or_else(|| inherited.get(&p.name).cloned())
                        .unwrap_or_else(|| p.default.clone());
                    // SG22b: общий редактор значений (все типы + слайдер).
                    if crate::sg_blackboard::param_value_ui(
                        ui,
                        egui::Id::new("gsm_param").with(&p.name),
                        &mut current,
                        &tex_names,
                        p.range,
                        false,
                        p.options.as_deref(),
                    ) {
                        inst.params.insert(p.name.clone(), current);
                    }
                    if overridden
                        && ui
                            .button("⟳")
                            .on_hover_text("Убрать оверрайд (значение родителя)")
                            .clicked()
                    {
                        inst.params.remove(&p.name);
                    } else if !overridden {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });
        ui.label(
            "• — оверрайд инстанса; без маркера — значение родителя (правка создаёт оверрайд).",
        )
        .on_hover_text("Слои: дефолты корневого .gsg < цепочка .gsm < оверрайды сущности");
        // Чужие параметры (SG22j): оверрайды, которых нет у корневого
        // графа — рантайм их не читает; чистка прямо в таблице.
        if !unknown.is_empty() {
            ui.separator();
            ui.colored_label(
                crate::sg_blackboard::WARN_ORANGE,
                format!(
                    "Чужие параметры ({}) — нет у корневого графа:",
                    unknown.len()
                ),
            );
            for name in &unknown {
                ui.horizontal(|ui| {
                    ui.label(name);
                    if ui
                        .small_button("✕")
                        .on_hover_text("Убрать из .gsm (рантайм не читает)")
                        .clicked()
                    {
                        inst.params.remove(name);
                    }
                });
            }
            if ui.small_button("Убрать все").clicked() {
                for name in &unknown {
                    inst.params.remove(name);
                }
            }
        }
        if let Some((src, err)) = &wgsl {
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.monospace(egui::RichText::new(src).small());
                });
            if let Some(e) = err {
                ui.colored_label(crate::sg_blackboard::ERROR_RED, e);
            }
        }
    });
}

/// Сохранить .gsm: канонический текст на диск, перезагрузка мира, undo
/// (снапшоты до/после), инвалидация превью инстанса.
fn save_instance(
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
    rel: &str,
) {
    let Some(inst) = session.shader_panel.instance.clone() else {
        return;
    };
    let Ok(after) = inst.to_gsm_string() else {
        return;
    };
    let path = crate::gltf::resolve_asset_path(rel);
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    if after == before {
        log::info!("материал-инстанс {rel}: без изменений");
        return;
    }
    if let Err(e) = std::fs::write(&path, &after) {
        log::warn!("запись {rel}: {e}");
        return;
    }
    if let Err(e) = world.load_material_instance(rel) {
        log::warn!("{e}");
    }
    session.push_material_instance(rel.to_string(), before, after);
    // Превью инстанса (ключ с хэшем оверрайдов) протухло.
    if let Some(uid) = world.material_instance_uid_of(rel) {
        let prefix = format!("sgpreview:{uid}:");
        session
            .browser
            .thumbs
            .retain(|k, _| !k.starts_with(&prefix));
        session
            .browser
            .pending_previews
            .retain(|k| !k.starts_with(&prefix));
        let stale: Vec<String> = previews
            .lock()
            .unwrap()
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in stale {
            crate::content_browser::previews_lock(&previews).remove(&k);
        }
    }
    log::info!("материал-инстанс сохранён: {rel}");
}

/// Тело редактора — общее для дока и плавающего окна (этап 29).
/// Раскладка как в UE Material Editor + Unity Shader Graph: колонка
/// «Детали» слева (тоггл), холст по центру, «Blackboard» справа (SG22b,
/// тоггл) — вместо блока «Параметры» над холстом.
/// Вставить ноду-рерут в разрыв провода (даблклик по соединению):
/// провод out→in переподключается через «Перенаправить» в точке g
/// (координаты графа). None — провода не было.
fn insert_reroute_in_wire(
    snarl: &mut Snarl<SgNode>,
    next_id: u64,
    out: egui_snarl::OutPinId,
    inp: egui_snarl::InPinId,
    g: egui::Pos2,
) -> Option<u64> {
    if !snarl.disconnect(out, inp) {
        return None;
    }
    let node = SgNode::new(next_id, [g.x - 9.0, g.y - 9.0], SgNodeKind::Reroute);
    let nid = snarl.insert_node(g, node);
    let _ = snarl.connect(
        out,
        egui_snarl::InPinId {
            node: nid,
            input: 0,
        },
    );
    let _ = snarl.connect(
        egui_snarl::OutPinId {
            node: nid,
            output: 0,
        },
        inp,
    );
    Some(next_id)
}

/// Расстояние точки до отрезка (хит-тест провода по хорде).
fn dist_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 == 0.0 {
        return (p - a).length();
    }
    let t = (((p - a).dot(ab) / len2).clamp(0.0, 1.0)) as f32;
    (a + ab * t).distance(p)
}

/// Маленький треугольник-шеврон (кнопки сворачивания превью, стиль шапки).
fn paint_chevron(ui: &mut egui::Ui, rect: egui::Rect, up: bool, hovered: bool) {
    let c = rect.center();
    let pts = if up {
        // ▲ (свернуть превью)
        vec![
            egui::pos2(c.x - 3.5, c.y + 1.5),
            egui::pos2(c.x + 3.5, c.y + 1.5),
            egui::pos2(c.x, c.y - 2.5),
        ]
    } else {
        // ▼ (вернуть превью)
        vec![
            egui::pos2(c.x - 3.5, c.y - 1.5),
            egui::pos2(c.x + 3.5, c.y - 1.5),
            egui::pos2(c.x, c.y + 2.5),
        ]
    };
    let color = if hovered {
        egui::Color32::WHITE
    } else {
        egui::Color32::from_white_alpha(170)
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

fn body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    browser: &mut crate::content_browser::Browser,
    previews: &crate::content_browser::PreviewStore,
    changed: &mut bool,
    save_requested: &mut bool,
) {
    // SG10c: вход в подграф — крошка с возвратом (правки кадра пишутся
    // в запись через model()).
    if let Some(sub) = panel.open_subgraph {
        let name = panel
            .base
            .as_ref()
            .and_then(|b| b.subgraphs.iter().find(|r| r.id == sub))
            .map(|r| r.name.clone())
            .unwrap_or_else(|| "?".into());
        ui.horizontal(|ui| {
            if ui.button("← Основной граф").clicked() {
                panel.exit_subgraph();
            }
            ui.label(format!("▣ подграф «{name}»"));
        });
        ui.separator();
    }
    ui.horizontal(|ui| {
        ui.label("Имя:");
        if ui.text_edit_singleline(&mut panel.name).changed() {
            *changed = true;
        }
        ui.separator();
        if ui.button("Сохранить (Ctrl+S)").clicked() {
            *save_requested = true;
        }
        // SG24c: файл меняли снаружи при несохранённых правках — выбор за
        // пользователем; сохранение оставляет версию панели.
        if panel.conflict {
            ui.colored_label(
                crate::sg_blackboard::ERROR_RED,
                "файл изменён снаружи при несохранённых правках",
            );
            if ui
                .button("Перечитать с диска")
                .on_hover_text("отбросить правки панели и загрузить файл (правки будут потеряны)")
                .clicked()
            {
                panel.reload();
            }
        }
        ui.toggle_value(&mut panel.details_open, "Детали")
            .on_hover_text("Панель свойств выделенной ноды (как Details в Unreal)");
        ui.toggle_value(&mut panel.blackboard_open, "Параметры")
            .on_hover_text("Blackboard — параметры графа, как в Unity Shader Graph (SG22)");
        ui.toggle_value(&mut panel.palette_open, "Ноды")
            .on_hover_text(
                "Палитра нод: клик — добавить в центре холста, перетаскивание — в точку дропа",
            );
        ui.toggle_value(&mut panel.previews_on, "Превью")
            .on_hover_text(
                "Миниатюра выхода каждой ноды в её теле (как в Unreal/Unity). \
             Ноды с движковыми входами (кадр, солнце, экран) — штриховка",
            );
        ui.toggle_value(&mut panel.minimap_on, "Миникарта")
            .on_hover_text("Обзорная карта холста с рамкой видимой области (как в Unity SG)");
        ui.toggle_value(&mut panel.mat_preview_on, "Материал")
            .on_hover_text(
                "Главное превью материала графа (как main preview в Unity SG): \
                 тайл в углу холста, меш — сфера/плоскость/куб",
            );
        ui.toggle_value(&mut panel.wgsl_open, "WGSL");
        if ui
            .button("Экспорт в .wgsl")
            .on_hover_text("Сохранить сгенерированный WGSL рядом с .gsg (SG14: цикл граф ↔ код)")
            .clicked()
        {
            let fns = fn_graphs(world);
            match export_wgsl(panel, &fns) {
                Ok(rel) => log::info!("экспорт: {rel}"),
                Err(e) => log::warn!("{e}"),
            }
        }
    });
    // Превью compute-графа (П.2): dispatch в 256² по хэшу кода — правка
    // графа меняет хэш и даёт перерендер. Движковые ресурсы честно
    // отказывают (причина в логе), тайл просто не показывается.
    if panel
        .base
        .as_ref()
        .is_some_and(|g| g.kind == SgKind::Free && g.entry_workgroup[0] > 0)
    {
        let fns = fn_graphs(world);
        let (src, gen_err) = panel.generated_with(&fns);
        if gen_err.is_none() {
            let uid = panel
                .loaded
                .as_deref()
                .and_then(|rel| world.shader_uid_of(rel));
            if let Some(uid) = uid {
                let request = crate::content_browser::SgComputePreviewRequest {
                    uid,
                    key: format!(
                        "sgcompute:{uid}:{:x}",
                        graphon_render::hash::fnv1a(src.as_bytes())
                    ),
                    graph: panel.model(),
                };
                if let Some((id, w, h)) = crate::content_browser::compute_preview_tile_id(
                    ui,
                    browser,
                    previews,
                    Some(request),
                ) {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(160.0, 160.0), egui::Sense::hover());
                    crate::content_browser::paint_image(ui.painter(), rect, id, w, h);
                }
            }
        }
    }
    if panel.wgsl_open {
        let fns = fn_graphs(world);
        let (src, err) = panel.generated_with(&fns);
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                ui.monospace(egui::RichText::new(src).small());
            });
        if let Some(e) = err {
            ui.colored_label(crate::sg_blackboard::ERROR_RED, e);
        }
        ui.separator();
    }
    ui.horizontal_top(|ui| {
        // ScrollArea-колонки обязаны быть vertical с явными ширинами и
        // внутренним ui.vertical — иначе содержимое ложится в одну строку
        // (поймано смоуком и пробом раскладки; max_width обязателен: длинные
        // подписи иначе растянут колонку и сдавят холст).
        if panel.details_open {
            let width = crate::sg_details::DETAILS_WIDTH;
            egui::ScrollArea::vertical()
                .id_salt("sg_details")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        crate::sg_details::details_ui(ui, world, panel, changed);
                    });
                });
            ui.separator();
        }
        // Холст не должен съедать всю строку: когда открыты колонки справа
        // (Blackboard, палитра «Ноды»), оставляем им место. Резерв — не
        // только ширина колонок: сепаратор + межвиджетные отступы egui
        // добавляют ~12–16 px, и если их не учесть, контент каждый кадр на
        // пару пикселей шире окна — окно дорастает, снarl снова заполняет
        // «доступное» — петля бесконечного растягивания вправо (поймано
        // пробом 8 кадров, +6 px/кадр). Щедрый запас возвращает устойчивую
        // точку покоя.
        let right_w = if panel.blackboard_open {
            crate::sg_blackboard::BLACKBOARD_WIDTH
        } else {
            0.0
        } + if panel.palette_open {
            crate::sg_palette::PALETTE_WIDTH
        } else {
            0.0
        };
        // Каждая правая колонка после холста добавляет свой сепаратор с
        // отступами (~14–17 px): слак -24 покрывал один, вторая колонка
        // требует ещё столько же (иначе снова петля роста).
        let slack = if panel.blackboard_open && panel.palette_open {
            48.0
        } else {
            24.0
        };
        ui.vertical(|ui| {
            if right_w > 0.0 {
                ui.set_max_width((ui.available_width() - right_w - slack).max(220.0));
            }
            snarl_ui(ui, world, panel, browser, previews, changed);
        });
        if panel.blackboard_open {
            ui.separator();
            let width = crate::sg_blackboard::BLACKBOARD_WIDTH;
            egui::ScrollArea::vertical()
                .id_salt("sg_blackboard")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        crate::sg_blackboard::blackboard_ui(ui, world, panel, changed);
                    });
                });
        }
        if panel.palette_open {
            ui.separator();
            let width = crate::sg_palette::PALETTE_WIDTH;
            egui::ScrollArea::vertical()
                .id_salt("sg_palette")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        crate::sg_palette::palette_ui(ui, world, panel, changed);
                    });
                });
        }
    });
}

/// Дельта «якоря» холста с прошлого кадра (+ запись текущего): якорь —
/// clip-прямоугольник Ui тела ОКНА (вызов передаёт `ui.clip_rect().min`).
/// Трансформ снarla хранится в egui-data в ЭКРАННЫХ координатах — при
/// переносе плавающего окна ноды оставались бы на месте экрана («отрывались»
/// от окна). Якорь именно окна, а не вьюпорта холста: смена раскладки
/// колонок (закрытие «Деталей») тоже сдвигает вьюпорт холста, но окно
/// стоит — там компенсация не нужна. Ключ — тот же persistent id, что у
/// снarla, плюс суффикс.
pub(crate) fn snarl_viewport_shift(
    ui: &egui::Ui,
    salt: &str,
    anchor_min: egui::Pos2,
) -> egui::Vec2 {
    let key = ui.make_persistent_id(salt).with("viewport_min");
    let prev = ui.ctx().data(|d| d.get_temp::<egui::Pos2>(key));
    ui.ctx().data_mut(|d| d.insert_temp(key, anchor_min));
    prev.map_or(egui::Vec2::ZERO, |prev| anchor_min - prev)
}

/// Холст snarl (общий для раскладок): рендер + снимок выделения в
/// `panel.selected` для колонки «Детали» (читает egui temp data снarla
/// по тому же persistent id — выражение повторяет вызов `Snarl::show`).
fn snarl_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    browser: &mut crate::content_browser::Browser,
    previews: &crate::content_browser::PreviewStore,
    changed: &mut bool,
) {
    // Драг ноды не должен выделять текст (как в Blender): выбор текста на
    // холсте выключен; egui сам гасит уже активное выделение, когда флаги
    // выключены. Дети (ноды, шапки, пины) наследуют стиль.
    ui.style_mut().interaction.selectable_labels = false;
    ui.style_mut().interaction.multi_widget_text_select = false;
    let style = crate::theme::snarl_style();
    let mut events = Events::default();
    let tex_names: Vec<String> = world.texture_names();
    // Холст инстанса (SG17c-хвост) — только чтение: правки графа делаются
    // в его собственном окне.
    let read_only = panel.instance_loaded.is_some();
    // Snarl::show не отдаёт Response — область холста берём до отрисовки
    // (снarl заполняет всё доступное место своей ячейки).
    let snarl_rect = ui.available_rect_before_wrap();
    // Колесо без Ctrl над холстом — зум (как в Blender): скролл съедается
    // здесь (InputState::smooth_scroll_delta — документированный канал
    // потребления), фактор применит current_transform после pan/zoom
    // snarl. Ctrl-скролл зумит нативно, не трогаем (иначе двойной зум).
    let mut pending_zoom = None;
    if snarl_rect.contains(
        ui.input(|i| i.pointer.latest_pos())
            .unwrap_or(egui::Pos2::ZERO),
    ) {
        ui.input_mut(|i| {
            let scroll = i.smooth_scroll_delta;
            if scroll.y != 0.0 && !i.modifiers.ctrl {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
                let pointer = i.pointer.latest_pos().unwrap_or(egui::Pos2::ZERO);
                // Скорость egui для скролл-зума: scroll_zoom_speed = 1/200.
                pending_zoom = Some(((scroll.y / 200.0).exp(), pointer));
            }
        });
    }
    // Пан СКМ (перехват в UiPanel::on_window_event): egui кнопки не видит,
    // ноды драг не забирают; дельта — от позиции прошлого кадра.
    let mut pending_pan = if panel.mmb_down {
        let p = ui.input(|i| i.pointer.latest_pos());
        let d = panel
            .mmb_last
            .zip(p)
            .map_or(egui::Vec2::ZERO, |(l, p)| p - l);
        panel.mmb_last = p;
        d
    } else {
        egui::Vec2::ZERO
    };
    // Пан от миникарты (клик/драг по ней): тот же канал, что у СКМ.
    if let Some(p) = panel.minimap_pan.take() {
        pending_pan += p;
    }
    // Превью нод (Unreal/Unity): пересчёт кэша до show — вьюер только
    // рисует готовые текстуры. Время — часы egui: графы с нодой «Время»
    // оживают тиками (TIME_REFRESH внутри кэша).
    let preview_graph = crate::sg_node_preview::EvalGraph::from_snarl(&panel.snarl);
    let preview_env = crate::sg_node_preview::EvalEnv {
        params: &panel.params,
        consts: &panel.consts,
        layer_paths: &tex_names,
        time: ui.input(|i| i.time) as f32,
    };
    panel
        .node_previews
        .update(ui.ctx(), &preview_graph, &preview_env, panel.previews_on);
    let mut viewer = GraphViewer {
        events: &mut events,
        kind: panel.kind,
        textures: &tex_names,
        params: &panel.params,
        custom: crate::sg_palette::snapshot_pins(&world.custom_params.surface),
        custom_material: crate::sg_palette::snapshot_pins(&world.custom_params.material),
        transform: egui::emath::TSTransform::IDENTITY,
        // Якорь — clip тела окна (едет с окном при переносе, стоит при
        // смене раскладки колонок) — см. snarl_viewport_shift.
        viewport_shift: snarl_viewport_shift(ui, "shader_graph", ui.clip_rect().min),
        next_id: panel.next_node_id(),
        read_only,
        pending_zoom,
        // Выделение прошлого кадра (индексы) → id нод: меню «Свернуть в
        // подграф» работает по выделению (отставание на кадр незаметно).
        selected: panel
            .selected
            .iter()
            .filter_map(|i| panel.snarl.get_node(egui_snarl::NodeId(*i)).map(|n| n.id))
            .collect(),
        previews: &mut panel.node_previews,
        previews_on: panel.previews_on,
        pending_pan,
        pin_pos: HashMap::new(),
        node_rects: HashMap::new(),
    };
    panel.snarl.show(&mut viewer, &style, "shader_graph", ui);
    panel.selected =
        egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("shader_graph"), ui.ctx())
            .into_iter()
            .map(|n| n.0)
            .collect();
    // Палитра («Ноды») спавнит кликом в центр видимого: трансформ после
    // show валиден (им же пользуется дроп ниже), рект снят до отрисовки.
    panel.canvas_view = Some((viewer.transform, snarl_rect));
    // Трансформ/пины/rect'ы живёт в копиях: заимствование previews вьюером
    // кончается здесь, ниже панель мутабельно читает next_node_id/snarl.
    let viewer_transform = viewer.transform;
    let pin_pos = std::mem::take(&mut viewer.pin_pos);
    let node_rects = std::mem::take(&mut viewer.node_rects);
    // ── Копипаст/удаление нод (Unity SG) ──
    // Только когда фокус клавиатуры не в текстовом поле (поиск, заголовок
    // заметки, дефолт пина) — иначе Ctrl+C/V и Delete принадлежат тексту,
    // и указатель над холстом. Глобальные Ctrl+C/V/D и Delete сцены на
    // уровне App глушатся, пока панель открыта (как Ctrl+S).
    if !ui.ctx().egui_wants_keyboard_input()
        && snarl_rect.contains(
            ui.input(|i| i.pointer.latest_pos())
                .unwrap_or(egui::Pos2::ZERO),
        )
    {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let plain = !ctrl && !ui.input(|i| i.modifiers.shift) && !ui.input(|i| i.modifiers.alt);
        let pressed = |k: egui::Key| ui.input(|i| i.key_pressed(k));
        if ctrl && pressed(egui::Key::C) {
            panel.copy_selection();
        } else if ctrl && pressed(egui::Key::V) {
            panel.paste_selection();
            *changed = true;
        } else if ctrl && pressed(egui::Key::D) {
            panel.duplicate_selection();
            *changed = true;
        } else if plain && pressed(egui::Key::Delete) {
            panel.delete_selection();
            *changed = true;
        }
    }
    // Миникарта холста (Unity SG) — поверх, после всей обработки холста.
    if panel.minimap_on {
        draw_minimap(ui, panel, snarl_rect, viewer_transform, &node_rects);
    }
    // Главное превью материала (Unity SG main preview, SG27e).
    if panel.mat_preview_on {
        draw_mat_preview(ui, world, panel, browser, previews, snarl_rect);
    }
    // ── Рерут Unity-стиля: ЛКМ-драг за точку двигает ноду ──
    // Пины рерута тянут новый провод, а отобрать чужой драг у egui нельзя —
    // оверлей регистрируется ПОСЛЕ show в под-слое snarl (в слое побеждает
    // последний виджет под курсором) и забирает драг центра себе. Дроп
    // провода на пин не страдает: contains_pointer послойный, не поштучный.
    let Some((t_view, _)) = panel.canvas_view else {
        unreachable!("canvas_view присвоен строкой выше")
    };
    {
        let snarl_id = ui.make_persistent_id("shader_graph");
        let layer = egui::LayerId::new(ui.layer_id().order, snarl_id);
        let overlay = ui.new_child(
            egui::UiBuilder::new()
                .layer_id(layer)
                .max_rect(egui::Rect::EVERYTHING),
        );
        let reroutes: Vec<(egui_snarl::NodeId, egui::Pos2)> = panel
            .snarl
            .nodes_pos_ids()
            .filter(|(_, _, n)| matches!(n.kind, SgNodeKind::Reroute))
            .map(|(nid, pos, _)| (nid, pos))
            .collect();
        // Слой snarl хранит виджеты в ЛОКАЛЬНЫХ (графовых) координатах
        // (хит-тест переводит курсор в пространство слоя) — и прямоугольник
        // захвата, и рисование тоже в локальных; drag_delta у egui уже
        // локальный (им же snarl двигает ноды).
        for (nid, pos) in reroutes {
            // pos — угол капсулы рерута (нода = 2 пина вширь, 1 ввысоту);
            // центр = +(10, 5).
            let c = pos + egui::vec2(10.0, 5.0);
            let grab = egui::vec2(26.0, 26.0) / t_view.scaling;
            let rect = egui::Rect::from_center_size(c, grab);
            let r = overlay.interact(
                rect,
                egui::Id::new(("sg_reroute_grab", nid)),
                egui::Sense::click_and_drag(),
            );
            if r.hovered() || r.dragged() {
                // Подсветка — обводка капсулы (под пальцем вся нода, не точка).
                overlay.painter().rect_stroke(
                    egui::Rect::from_min_size(pos, egui::vec2(20.0, 10.0)).expand(2.5),
                    7.0,
                    egui::Stroke::new(1.5 / t_view.scaling, crate::theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            if r.dragged_by(egui::PointerButton::Primary) {
                if let Some(n) = panel.snarl.get_node_info_mut(nid) {
                    n.pos += r.drag_delta();
                }
                *changed = true;
            }
        }
        // ── Даблклик по проводу: вставить «Перенаправить» в разрыв ──
        // (как в Unity). Хит — по хорде между пинами (позиции записаны
        // вьюером); под нодой вставки нет (даблклик по ноде — не вставка).
        if !read_only
            && ui.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
            })
        {
            if let Some(p) = ui
                .input(|i| i.pointer.interact_pos())
                .filter(|p| snarl_rect.contains(*p) && node_rects.values().all(|r| !r.contains(*p)))
            {
                let sg_id = |n: egui_snarl::NodeId| panel.snarl.get_node(n).map(|nd| nd.id);
                let mut best: Option<(f32, egui_snarl::OutPinId, egui_snarl::InPinId)> = None;
                for (out, inp) in panel.snarl.wires().collect::<Vec<_>>() {
                    let (Some(from_sg), Some(to_sg)) = (sg_id(out.node), sg_id(inp.node)) else {
                        continue;
                    };
                    let (Some(&a), Some(&b)) = (
                        pin_pos.get(&(true, from_sg, out.output as u32)),
                        pin_pos.get(&(false, to_sg, inp.input as u32)),
                    ) else {
                        continue;
                    };
                    // shortcut: хит по хорде, дуга сильного изгиба промахивается — заменить на кривую при жалобах
                    let d = dist_to_segment(p, a, b);
                    if d <= 10.0 && best.is_none_or(|(bd, ..)| d < bd) {
                        best = Some((d, out, inp));
                    }
                }
                if let Some((_, out, inp)) = best {
                    let g = t_view.inverse() * p;
                    let id = panel.next_node_id();
                    if insert_reroute_in_wire(&mut panel.snarl, id, out, inp, g).is_some() {
                        *changed = true;
                    }
                }
            }
        }
    }
    // SG22c: дроп параметра из Blackboard — нода-чтение в точке отпускания
    // (экран → координаты холста через трансформацию снarla).
    // SG22e: то же для констант — нода NamedConst.
    let mut drag: Option<(bool, String, SgParamType)> = None; // (константа?, имя, тип)
    if egui::DragAndDrop::has_payload_of_type::<crate::sg_blackboard::DragParam>(ui.ctx()) {
        if let Some(p) =
            egui::DragAndDrop::payload::<crate::sg_blackboard::DragParam>(ui.ctx()).as_deref()
        {
            drag = Some((false, p.name.clone(), p.ty));
        }
    } else if egui::DragAndDrop::has_payload_of_type::<crate::sg_blackboard::DragConst>(ui.ctx()) {
        if let Some(p) =
            egui::DragAndDrop::payload::<crate::sg_blackboard::DragConst>(ui.ctx()).as_deref()
        {
            drag = Some((true, p.name.clone(), p.ty));
        }
    }
    // SG22g: вход стадии — спавн ноды соответствующего вида (kind уже
    // легален классу: строки секции отфильтрованы).
    let mut drag_stage: Option<SgNodeKind> = None;
    if drag.is_none()
        && egui::DragAndDrop::has_payload_of_type::<crate::sg_blackboard::DragStageNode>(ui.ctx())
    {
        if let Some(p) =
            egui::DragAndDrop::payload::<crate::sg_blackboard::DragStageNode>(ui.ctx()).as_deref()
        {
            drag_stage = Some(p.kind.clone());
        }
    }
    if let Some(stage_kind) = drag_stage.filter(|_| !read_only) {
        let released = ui.input(|i| i.pointer.any_released());
        let pos = ui.input(|i| i.pointer.latest_pos());
        if released {
            let over = pos.is_some_and(|p| snarl_rect.contains(p));
            if over {
                let p = pos.unwrap();
                let snarl_pos = viewer_transform.inverse() * p;
                let next_id = panel.next_node_id();
                panel.snarl.insert_node(
                    snarl_pos,
                    SgNode::new(next_id, [snarl_pos.x, snarl_pos.y], stage_kind),
                );
                *changed = true;
            }
            egui::DragAndDrop::clear_payload(ui.ctx());
        }
    }
    if let Some((is_const, name, ty)) = drag.filter(|_| !read_only) {
        let released = ui.input(|i| i.pointer.any_released());
        let pos = ui.input(|i| i.pointer.latest_pos());
        if released {
            let over = pos.is_some_and(|p| snarl_rect.contains(p));
            if over {
                let p = pos.unwrap();
                let snarl_pos = viewer_transform.inverse() * p;
                let next_id = panel.next_node_id();
                let kind = if is_const {
                    SgNodeKind::NamedConst {
                        name: name.clone(),
                        ty,
                    }
                } else {
                    crate::sg_blackboard::param_node_kind_of_ty(&name, ty)
                };
                panel.snarl.insert_node(
                    snarl_pos,
                    SgNode::new(next_id, [snarl_pos.x, snarl_pos.y], kind),
                );
                *changed = true;
            }
            egui::DragAndDrop::clear_payload(ui.ctx());
        }
    }
    // DnD текстуры из браузера: релиз над холстом — нода ConstantTexture
    // в точке дропа (браузер над этим rect груз не съел — см.
    // sg_canvas_surface). Релиз мимо холста — всё равно clear_payload:
    // браузер в этом кадре уже отработал, груз гасим здесь, иначе он
    // «висит» до следующего драга и клик по холсту поставил бы ноду.
    if egui::DragAndDrop::has_payload_of_type::<crate::content_browser::DragAsset>(ui.ctx()) {
        if let Some(drag) =
            egui::DragAndDrop::payload::<crate::content_browser::DragAsset>(ui.ctx()).as_deref()
        {
            if drag.kind == crate::content_browser::AssetKind::Texture {
                let pos = ui.input(|i| i.pointer.latest_pos());
                let released = ui.input(|i| i.pointer.any_released());
                if !read_only && pos.is_some_and(|p| snarl_rect.contains(p)) {
                    ui.painter().rect_stroke(
                        snarl_rect,
                        0.0,
                        egui::Stroke::new(2.0, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if released {
                        let p = pos.unwrap();
                        let snarl_pos = viewer_transform.inverse() * p;
                        // Догрузка в библиотеку мира: иначе нода запечётся
                        // белым слоем 0 (как у assign_texture_to_selected).
                        if world.textures.id_of(&drag.key).is_none() {
                            match crate::texture_import::load_texture_for_library(&drag.key) {
                                Ok((rgba, w, h, mips)) => {
                                    std::sync::Arc::make_mut(&mut world.textures).push_mips(
                                        drag.key.clone(),
                                        &rgba,
                                        w,
                                        h,
                                        &mips,
                                    );
                                    world.touch();
                                }
                                Err(e) => log::warn!("текстура {}: {e}", drag.key),
                            }
                        }
                        let next_id = panel.next_node_id();
                        panel.snarl.insert_node(
                            snarl_pos,
                            SgNode::new(
                                next_id,
                                [snarl_pos.x, snarl_pos.y],
                                SgNodeKind::ConstantTexture {
                                    path: drag.key.clone(),
                                    clamp: false,
                                },
                            ),
                        );
                        *changed = true;
                    }
                }
                if released {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                }
            }
        }
    }
    if events.changed {
        *changed = true;
    }
    // SG10c: структурные действия подграфов — панель здесь под рукой.
    match events.action.take() {
        Some(PendingAction::Collapse { ids, name }) => {
            let mut g = panel.model();
            match shader_graph::collapse(&mut g, &ids, &name) {
                Ok(_) => panel.replace_model(g),
                Err(reason) => log::warn!("свернуть в подграф: {reason}"),
            }
            *changed = true;
        }
        Some(PendingAction::Expand { sub }) => {
            panel.enter_subgraph(sub);
        }
        Some(PendingAction::Dissolve { sub }) => {
            let mut g = panel.model();
            match shader_graph::dissolve(&mut g, sub) {
                Ok(_) => panel.replace_model(g),
                Err(reason) => log::warn!("расформировать подграф: {reason}"),
            }
            *changed = true;
        }
        None => {}
    }
}

#[cfg(test)]
mod smoke_layout {
    use super::*;

    /// Страж растягивания окна текстурным параметром (регресс 2026-10-29):
    /// строка «текстура» в Blackboard показывала ComboBox с ПОЛНЫМ путём
    /// (~370 px) + подпись «нет в библиотеке» (~130 px) — шире колонки 300,
    /// вертикальная ScrollArea тянется за контентом, а холст каждый кадр
    /// доедает available — окно росло (+150 px/кадр) на
    /// example_foliage_surface.gsg. Подпись кнопки — имя файла с эллипсисом.
    #[test]
    fn texture_param_window_does_not_grow() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/shader_graphs/examples/example_foliage_surface.gsg"
        ))
        .expect("пример на месте");
        let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("читается");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/examples/example_foliage_surface.gsg");
        session.shader_panel.details_open = true;
        session.shader_panel.blackboard_open = true;
        session.shader_panel.palette_open = true;
        session.shader_panel.wgsl_open = true;
        session.shader_panel.minimap_on = true;
        session.shader_panel.mat_preview_on = true;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut widths: Vec<f32> = Vec::new();
        for _ in 0..8 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                    if let Some(rect) = out.shown {
                        widths.push(rect.width().round());
                    }
                });
            });
            full.textures_delta.clear();
        }
        let (first, last) = (widths[0], widths[widths.len() - 1]);
        assert!(
            last <= first + 1.0,
            "окно растёт по кадрам на foliage: {widths:?}"
        );
    }

    /// Страж растягивания окна на реальном примере (регресс SG24):
    /// открытие example_water_surface.wgsl («Импорт как граф») растягивало
    /// окно по горизонтали бесконечно (+52 px/кадр): строки констант vec3 в
    /// Blackboard были шире колонки — ScrollArea раздувался под контент, а
    /// холст каждый кадр съедал остаток «available». Двухстрочная компоновка
    /// строк Blackboard удерживает колонку в ширине 300 px.
    #[test]
    fn water_example_window_does_not_grow() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/shader_graphs/examples/example_water_surface.gsg"
        ))
        .expect("пример из examples на месте");
        let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/examples/example_water_surface.gsg");
        session.shader_panel.details_open = true;
        session.shader_panel.blackboard_open = true;
        // Палитра закрыта: с ней контент шире окна 920 — её поведение
        // проверяет palette_window_settles_without_growth ниже.
        session.shader_panel.palette_open = false;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut widths: Vec<f32> = Vec::new();
        for _ in 0..8 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                    if let Some(rect) = out.shown {
                        widths.push(rect.width());
                    }
                });
            });
            full.textures_delta.clear();
        }
        assert!(
            widths[widths.len() - 1] <= widths[0] + 1.0,
            "окно растёт по кадрам: {widths:?}"
        );
    }

    /// Рерут (точка перенаправления, капсула Unity-стиля) не ломает холст: нода
    /// с рамкой-капсулой рисуется несколькими кадрами (новые пути отрисовки
    /// пинов/шапок), переживает пересборку модели из snarl и round-trip .gsg.
    #[test]
    fn reroute_node_draws_and_roundtrips() {
        let mut g = shader_graph::ShaderGraph::new_surface("рерут");
        g.nodes
            .push(SgNode::new(3, [120.0, 80.0], SgNodeKind::ObjectAlbedo));
        g.nodes
            .push(SgNode::new(2, [260.0, 90.0], SgNodeKind::Reroute));
        g.edges.push(shader_graph::SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        });
        g.edges.push(shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        let s = g.to_gsg_string().unwrap();
        let g2 = ShaderGraph::from_gsg_str(&s).unwrap();
        assert!(g2
            .nodes
            .iter()
            .any(|nd| matches!(nd.kind, SgNodeKind::Reroute)));

        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g2, "shader_graphs/test_reroute.gsg");
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut dot_centers: Vec<egui::Pos2> = Vec::new();
        for _frame in 0..4 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                });
            });
            // Пины рерута — кольца r≈3.2 (в координатах графа) на КОНЦАХ
            // капсулы: разнос 10px по X (= шаг пин-колонок), Y совпадает.
            // Обычные пины — r=5 (наведение растянуло бы до 6, но в headless
            // курсора нет). Цвет не проверяем: snarl на малом зуме гасит пины
            // целиком (RGB и альфа). Центры — в координатах графа (холст
            // headless-окна стартует с зумом 0.5).
            let Some((t, _)) = session.shader_panel.canvas_view else {
                return;
            };
            let to_local = |p: egui::Pos2| (p - t.translation) / t.scaling;
            let mut rings: Vec<egui::Pos2> = Vec::new();
            let mut frame_dots: Vec<egui::Pos2> = Vec::new();
            for clipped in &full.shapes {
                if let egui::Shape::Circle(c) = &clipped.shape {
                    let local_r = c.radius / t.scaling;
                    if local_r > 3.0 && local_r < 3.4 {
                        rings.push(to_local(c.center));
                    } else if local_r > 1.0 && local_r < 1.2 {
                        frame_dots.push(to_local(c.center));
                    }
                }
            }
            if !rings.is_empty() {
                assert_eq!(frame_dots.len(), 2, "точка в каждом кольце: {frame_dots:?}");
                for dot in &frame_dots {
                    assert!(
                        rings.iter().any(|c| c.distance(*dot) < 0.5),
                        "точка не в кольце: {dot:?} ∉ {rings:?}"
                    );
                }
                dot_centers = rings;
            }
            full.textures_delta.clear();
        }
        assert_eq!(
            dot_centers.len(),
            2,
            "капсула = два кольца-пина: {dot_centers:?}"
        );
        assert!(
            ((dot_centers[0].x - dot_centers[1].x).abs() - 10.0).abs() < 0.5
                && (dot_centers[0].y - dot_centers[1].y).abs() < 0.5,
            "кольца не на концах капсулы (разнос 10px): {dot_centers:?}"
        );
        // Пересборка модели из snarl сохраняет ноду и оба ребра.
        let m = session.shader_panel.model();
        assert!(m
            .nodes
            .iter()
            .any(|nd| matches!(nd.kind, SgNodeKind::Reroute)));
        assert!(m
            .edges
            .iter()
            .any(|ed| ed.from_node == 3 && ed.to_node == 2 && ed.to_port == 0));
        assert!(m
            .edges
            .iter()
            .any(|ed| ed.from_node == 2 && ed.to_node == 1 && ed.to_port == 0));
    }

    /// Страж независимых сворачиваний (Unreal): гейты has_body — шеврон
    /// шапки прячет тело целиком, «▲» на превью — только миниатюру (тело с
    /// инлайн-редактором живо, у превью-ноды остаётся строка возврата);
    /// флаги едут в model() (→ .gsg, см. render-тест
    /// node_collapse_flags_yaml_roundtrip). Отрисовка превью покрыта
    /// node_previews_toggle_and_size; тесселяцию в headless не проверяем —
    /// раскладка snarl в голом CentralPanel не устоялась (поймано пробой).
    #[test]
    fn node_collapse_body_and_preview_independent() {
        let mut session = crate::editor::test_session();
        session.shader_panel.load_from(
            shader_graph::ShaderGraph::new_surface("сворачивание"),
            "shader_graphs/test_collapse.gsg",
        );
        session.shader_panel.snarl.insert_node(
            egui::pos2(20.0, 20.0),
            SgNode::new(3, [20.0, 20.0], SgNodeKind::Uv),
        );
        session.shader_panel.snarl.insert_node(
            egui::pos2(20.0, 320.0),
            SgNode::new(2, [20.0, 320.0], SgNodeKind::ConstantScalar { value: 0.75 }),
        );
        let node = |s: &crate::editor::EditorSession, id: u64| {
            s.shader_panel
                .snarl
                .node_ids()
                .find(|(_, n)| n.id == id)
                .map(|(nid, _)| nid)
                .unwrap()
        };
        let mut previews = Default::default();
        let mut viewer = GraphViewer {
            events: &mut Events::default(),
            kind: SgKind::Surface,
            textures: &[],
            params: &[],
            custom: Vec::new(),
            custom_material: Vec::new(),
            transform: egui::emath::TSTransform::IDENTITY,
            viewport_shift: egui::Vec2::ZERO,
            next_id: 4,
            selected: Vec::new(),
            read_only: false,
            pending_zoom: None,
            previews: &mut previews,
            previews_on: true,
            pending_pan: egui::Vec2::ZERO,
            pin_pos: HashMap::new(),
            node_rects: HashMap::new(),
        };
        let (nid3, nid2) = (node(&session, 3), node(&session, 2));
        let uv = session.shader_panel.snarl[nid3].clone();
        let cst = session.shader_panel.snarl[nid2].clone();
        // Развёрнуты: тело есть у обеих (превью / редактор + превью).
        assert!(viewer.has_body(&uv), "Uv — превью-нода, тело есть");
        assert!(viewer.has_body(&cst), "константа — редактор + превью");
        // «▲» на превью: у константы тело живо (редактор + строка возврата),
        // у превью-ноды — строка возврата.
        let mut cst_hp = cst.clone();
        cst_hp.preview_hidden = Some(true);
        assert!(
            viewer.has_body(&cst_hp),
            "скрытие превью не прячет редактор"
        );
        let mut uv_hp = uv.clone();
        uv_hp.preview_hidden = Some(true);
        assert!(viewer.has_body(&uv_hp), "строка возврата держит тело");
        // Шеврон шапки: тело целиком скрыто у обеих.
        let mut uv_c = uv.clone();
        uv_c.collapsed = true;
        assert!(!viewer.has_body(&uv_c), "шеврон прячет тело превью-ноды");
        let mut cst_c = cst.clone();
        cst_c.collapsed = true;
        assert!(
            !viewer.has_body(&cst_c),
            "шеврон прячет и редактор, и скрытое превью"
        );
        // collapsed главнее preview_hidden (восстановление только через шеврон).
        let mut cst_both = cst.clone();
        cst_both.collapsed = true;
        cst_both.preview_hidden = Some(true);
        assert!(!viewer.has_body(&cst_both));
        // Глобальный тумблер «Превью» выкл: превью-нода без тела,
        // константа — только редактор.
        viewer.previews_on = false;
        assert!(!viewer.has_body(&uv_hp), "превью выкл — Uv без тела");
        assert!(
            viewer.has_body(&cst_hp),
            "редактор константы не зависит от превью"
        );
        // Флаги едут в модель (→ .gsg).
        session
            .shader_panel
            .snarl
            .get_node_mut(nid3)
            .unwrap()
            .collapsed = true;
        session
            .shader_panel
            .snarl
            .get_node_mut(nid2)
            .unwrap()
            .preview_hidden = Some(true);
        let m = session.shader_panel.model();
        assert!(m.nodes.iter().find(|n| n.id == 3).unwrap().collapsed);
        let c = m.nodes.iter().find(|n| n.id == 2).unwrap();
        assert!(c.preview_hidden == Some(true) && !c.collapsed);
    }

    /// Регресс «СКМ на ноду не панорамирует» (2026-10-26): СКМ перехватывается
    /// до egui (frame.rs), панель считает пан сама (mmb_down/mmb_last) — драг
    /// с ноды двигает канвас, нода стоит на месте; ЛКМ-двиг нод не тронут.
    /// Перехват-ветка frame.rs требует живого окна — здесь симулируется её
    /// эффект (mmb_down + позиции), механика пана проверена целиком.
    #[test]
    fn middle_mouse_pans_canvas_over_node() {
        let mut g = shader_graph::ShaderGraph::new_surface("скм");
        g.nodes.push(SgNode::new(3, [20.0, 20.0], SgNodeKind::Uv));
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/test_mmb.gsg");
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut frame = |session: &mut crate::editor::EditorSession, pos: Option<egui::Pos2>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            if let Some(p) = pos {
                raw.events.push(egui::Event::PointerMoved(p));
            }
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            full.textures_delta.clear();
        };
        for _ in 0..4 {
            frame(&mut session, None);
        }
        // Экранная позиция ноды — центр её шапки: СКМ-драг начинается НА ноде.
        let (t0, rect) = session.shader_panel.canvas_view.expect("холст прогрет");
        let node_screen = t0 * egui::pos2(20.0, 20.0);
        assert!(
            rect.contains(node_screen),
            "нода в кадре: {node_screen:?} ∉ {rect:?}"
        );
        // Зажали СКМ на ноде (эффект ветки frame.rs) и повели на +30px.
        session.shader_panel.mmb_down = true;
        session.shader_panel.mmb_last = Some(node_screen);
        frame(&mut session, Some(node_screen));
        frame(&mut session, Some(node_screen + egui::vec2(30.0, 0.0)));
        let (t1, _) = session.shader_panel.canvas_view.expect("холст жив");
        let dx = t1.translation.x - t0.translation.x;
        assert!((25.0..=35.0).contains(&dx), "канвас уехал за мышью: +{dx}");
        // Нода не двигалась (ЛКМ-двиг — отдельный канал).
        let uv_pos = session
            .shader_panel
            .model()
            .nodes
            .iter()
            .find(|n| n.id == 3)
            .map(|n| n.pos);
        assert_eq!(uv_pos, Some([20.0, 20.0]), "СКМ не двигает ноду");
        // Отпускание: пан замолкает (эффект Release-ветки frame.rs).
        session.shader_panel.mmb_down = false;
        session.shader_panel.mmb_last = None;
        let before = session.shader_panel.canvas_view.unwrap().0.translation;
        frame(&mut session, Some(node_screen + egui::vec2(60.0, 0.0)));
        let after = session.shader_panel.canvas_view.unwrap().0.translation;
        assert!(
            (after.x - before.x).abs() < 0.5,
            "после отпускания канвас стоит: {:?} → {:?}",
            before,
            after
        );
        assert!(session.shader_panel.mmb_last.is_none());
    }

    /// Юнит авто-подключения брошенного провода (входная сторона): bool-
    /// источник → Select совместим только с cond (порт 2, Bool); vec3-
    /// источник — с первым Scalar-входом (Scalar принимает любой float-тип).
    #[test]
    fn dropped_wire_first_compatible_input() {
        let mut snarl = Snarl::new();
        let src_bool = snarl.insert_node(
            egui::pos2(0.0, 0.0),
            SgNode::new(1, [0.0, 0.0], SgNodeKind::IsNaN),
        );
        let sel = snarl.insert_node(
            egui::pos2(200.0, 0.0),
            SgNode::new(2, [200.0, 0.0], SgNodeKind::Select),
        );
        let bool_out = egui_snarl::OutPinId {
            node: src_bool,
            output: 0,
        };
        assert_eq!(
            first_compatible_input(&snarl, sel, bool_out),
            Some(2),
            "bool проходит только в cond"
        );
        let src_vec3 = snarl.insert_node(
            egui::pos2(0.0, 100.0),
            SgNode::new(
                3,
                [0.0, 100.0],
                SgNodeKind::ConstantColor {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        );
        let vec3_out = egui_snarl::OutPinId {
            node: src_vec3,
            output: 0,
        };
        assert_eq!(
            first_compatible_input(&snarl, sel, vec3_out),
            Some(0),
            "vec3 — в первый Scalar-вход"
        );
    }

    /// Юнит авто-подключения брошенного провода (выходная сторона): у
    /// SampleTexture (rgb vec3 + alpha scalar) в bool-вход (And) не идёт
    /// ничего, в Scalar-вход — первый порт (rgb).
    #[test]
    fn dropped_wire_first_compatible_output() {
        let mut snarl = Snarl::new();
        let tex = snarl.insert_node(
            egui::pos2(0.0, 0.0),
            SgNode::new(1, [0.0, 0.0], SgNodeKind::SampleTexture),
        );
        let andn = snarl.insert_node(
            egui::pos2(200.0, 0.0),
            SgNode::new(2, [200.0, 0.0], SgNodeKind::And),
        );
        let bool_in = egui_snarl::InPinId {
            node: andn,
            input: 0,
        };
        assert_eq!(
            first_compatible_output(&snarl, tex, bool_in),
            None,
            "float-выходы в bool-вход не идут"
        );
        let sel = snarl.insert_node(
            egui::pos2(200.0, 100.0),
            SgNode::new(3, [200.0, 100.0], SgNodeKind::Select),
        );
        let scalar_in = egui_snarl::InPinId {
            node: sel,
            input: 0,
        };
        assert_eq!(
            first_compatible_output(&snarl, tex, scalar_in),
            Some(0),
            "Scalar-вход принимает любой float-тип — первый порт"
        );
    }

    /// Юнит копипаста нод: выделение → буфер → вставка со свежими id,
    /// смещением и внутренними рёбрами; дубль не трогает буфер; Delete
    /// удаляет выделенное.
    #[test]
    fn clipboard_copy_paste_duplicate_delete() {
        let mut panel = PanelState::default();
        let a = panel.snarl.insert_node(
            egui::pos2(0.0, 0.0),
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::ConstantColor {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        );
        let b = panel.snarl.insert_node(
            egui::pos2(100.0, 0.0),
            SgNode::new(2, [100.0, 0.0], SgNodeKind::Add),
        );
        assert!(panel.snarl.connect(
            egui_snarl::OutPinId { node: a, output: 0 },
            egui_snarl::InPinId { node: b, input: 0 }
        ));
        panel.selected = vec![a.0, b.0];
        panel.copy_selection();
        let cb = panel.clipboard.as_ref().expect("буфер наполнен");
        assert_eq!(cb.nodes.len(), 2);
        assert_eq!(cb.edges.len(), 1, "внутреннее ребро в буфере");
        assert_eq!(cb.kind, panel.kind);
        // Вставка: +2 ноды, +1 ребро, позиции смещены на +40, id свежие.
        panel.paste_selection();
        assert_eq!(panel.snarl.nodes().count(), 4);
        assert_eq!(panel.snarl.wires().count(), 2);
        let fresh: Vec<u64> = panel.snarl.nodes().map(|n| n.id).collect();
        assert!(
            fresh.contains(&3) && fresh.contains(&4),
            "свежие id: {fresh:?}"
        );
        let moved = panel
            .snarl
            .nodes()
            .find(|n| n.id == 3)
            .map(|n| n.pos)
            .expect("вставленная нода на месте");
        assert_eq!(moved, [40.0, 40.0], "смещение первой вставки");
        // Вторая вставка — смещение +80 (накопительно), выделено новое.
        panel.paste_selection();
        assert_eq!(panel.snarl.nodes().count(), 6);
        let twice = panel
            .snarl
            .nodes()
            .find(|n| n.id == 5)
            .map(|n| n.pos)
            .expect("вторая вставка на месте");
        assert_eq!(twice, [80.0, 80.0], "смещение второй вставки");
        assert_eq!(panel.selected.len(), 2, "выделение на вставленном");
        // Дубль: буфер не перезаписывается (paste_count прежний), ноды +2.
        let before = panel.paste_count;
        panel.duplicate_selection();
        assert_eq!(panel.snarl.nodes().count(), 8);
        assert_eq!(panel.paste_count, before, "дубль буфер не трогает");
        // Delete: выделенные (дубль) удалены — снова 6; повтор — no-op.
        panel.delete_selection();
        assert_eq!(panel.snarl.nodes().count(), 6);
        panel.delete_selection();
        assert_eq!(panel.snarl.nodes().count(), 6, "пустое выделение — no-op");
        assert_eq!(panel.snarl.wires().count(), 3, "рёбра дублей сняты");
    }

    /// Вставка буфера в граф другого класса отклоняется (как фильтр палитры).
    #[test]
    fn clipboard_kind_mismatch_rejected() {
        let mut panel = PanelState::default();
        let a = panel.snarl.insert_node(
            egui::pos2(0.0, 0.0),
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::ConstantColor {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        );
        panel.selected = vec![a.0];
        panel.copy_selection();
        let mut cb = panel.clipboard.clone().expect("буфер есть");
        cb.kind = SgKind::Post;
        panel.clipboard = Some(cb);
        panel.paste_selection();
        assert_eq!(panel.snarl.nodes().count(), 1, "чужой класс не вставлен");
    }

    /// Режим инстанса (.gsm, read-only): копия допустима, вставка/дубль/
    /// удаление — нет.
    #[test]
    fn clipboard_readonly_instance_blocks_edits() {
        let mut panel = PanelState::default();
        let a = panel.snarl.insert_node(
            egui::pos2(0.0, 0.0),
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::ConstantColor {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        );
        panel.selected = vec![a.0];
        panel.copy_selection();
        panel.instance_loaded = Some("materials/x.gsm".to_string());
        panel.paste_selection();
        panel.duplicate_selection();
        panel.delete_selection();
        assert_eq!(panel.snarl.nodes().count(), 1, "read-only не правится");
        assert!(panel.clipboard.is_some(), "копия в read-only допустима");
    }

    /// Юнит выравнивания/распределения: края — min/max набора, центр —
    /// среднее, распределение — равные промежутки (крайние неподвижны),
    /// одиночный набор не двигается.
    #[test]
    fn align_positions_edges_center_distribute() {
        let nodes = [
            (1u64, egui::pos2(0.0, 10.0)),
            (2u64, egui::pos2(50.0, 30.0)),
            (3u64, egui::pos2(100.0, 20.0)),
        ];
        let left = align_positions(&nodes, AlignOp::Left);
        assert!(left.iter().all(|(_, p)| p.x == 0.0), "левый край: {left:?}");
        let bottom = align_positions(&nodes, AlignOp::Bottom);
        assert!(
            bottom.iter().all(|(_, p)| p.y == 30.0),
            "нижний край: {bottom:?}"
        );
        let center_h = align_positions(&nodes, AlignOp::CenterH);
        assert!(
            center_h.iter().all(|(_, p)| (p.x - 50.0).abs() < 1e-6),
            "центр по горизонтали: {center_h:?}"
        );
        // Распределение: x = 0, 50, 100 уже равномерны — не меняются;
        // сжатый набор растягивается на полный спан.
        let spread = align_positions(&nodes, AlignOp::DistributeH);
        let xs: Vec<f32> = spread.iter().map(|(_, p)| p.x).collect();
        assert_eq!(xs, vec![0.0, 50.0, 100.0], "равномерно — без правок");
        let packed = [
            (1u64, egui::pos2(10.0, 0.0)),
            (2u64, egui::pos2(11.0, 0.0)),
            (3u64, egui::pos2(30.0, 0.0)),
        ];
        let dist = align_positions(&packed, AlignOp::DistributeH);
        let xs: Vec<f32> = dist.iter().map(|(_, p)| p.x).collect();
        assert!(
            (xs[0] - 10.0).abs() < 1e-6
                && (xs[1] - 20.0).abs() < 1e-6
                && (xs[2] - 30.0).abs() < 1e-6,
            "спан 10..30 шаг 10: {xs:?}"
        );
        let single = [(7u64, egui::pos2(5.0, 5.0))];
        let one = align_positions(&single, AlignOp::DistributeV);
        assert_eq!(one[0].1, egui::pos2(5.0, 5.0), "одиночный — no-op");
    }

    /// Юнит раскладки миникарты: масштаб равномерный, содержимое целиком
    /// внутри рамки (с воздухом), центр содержимого совпадает с центром
    /// рамки по обеим осям.
    #[test]
    fn minimap_fit_centers_content() {
        let bounds = egui::Rect::from_min_size(egui::pos2(100.0, -50.0), egui::vec2(1000.0, 800.0));
        let mm = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(180.0, 120.0));
        let fit = minimap_fit(bounds, mm, 6.0);
        let inner = mm.shrink(6.0);
        let content = bounds.expand(30.0);
        // Углы содержимого (с воздухом) внутри рамки.
        for corner in [content.min, content.max] {
            let p = fit.to_mm(corner);
            assert!(inner.contains(p), "угол {corner:?} → {p:?} вне {inner:?}");
        }
        // Центр содержимого в центре рамки (равномерный scale, центровка).
        let c = fit.to_mm(content.center());
        assert!(
            (c.x - inner.center().x).abs() < 1.0 && (c.y - inner.center().y).abs() < 1.0,
            "центр содержимого {c:?} ≠ центру рамки {:?}",
            inner.center()
        );
    }

    /// Страж пана от миникарты: minimap_pan применяется к трансформу холста
    /// тем же кадром и расходуется (второй кадр без пана — стоит на месте).
    #[test]
    fn minimap_pan_applies_once() {
        let g = shader_graph::ShaderGraph::new_surface("миникарта");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/test_minimap.gsg");
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut frame = |session: &mut crate::editor::EditorSession| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            // Headless: TexturesDelta паникует в Drop, если не применены.
            full.textures_delta.clear();
            session.shader_panel.canvas_view.unwrap().0.translation
        };
        assert!(session.shader_panel.minimap_on, "по умолчанию включена");
        let t0 = frame(&mut session);
        session.shader_panel.minimap_pan = Some(egui::vec2(25.0, -10.0));
        let t1 = frame(&mut session);
        let d = t1 - t0;
        assert!(
            (d.x - 25.0).abs() < 0.5 && (d.y + 10.0).abs() < 0.5,
            "пан миникарты применён: {d:?}"
        );
        let t2 = frame(&mut session);
        assert!(
            (t2 - t1).length() < 0.5,
            "пан расходуется за кадр: {:?}",
            t2 - t1
        );
    }

    /// Страж главного превью материала (SG27e): тогл включён → запрос
    /// уходит в рендер-очередь с мешем и ключом-счётчиком; смена меша —
    /// новый ключ; оверлей раскладку не двигает (canvas_view жив).
    #[test]
    fn mat_preview_requests_with_mesh_choice() {
        let mut world = crate::world::World::new();
        let g = shader_graph::ShaderGraph::new_surface("превью");
        let uid = 7777u64;
        world.shader_graphs.insert(uid, g);
        world
            .shader_graph_paths
            .insert(uid, "shader_graphs/test_preview.gsg".into());
        let mut session = crate::editor::test_session();
        session.shader_panel.load_from(
            world.shader_graphs[&uid].clone(),
            "shader_graphs/test_preview.gsg",
        );
        let ctx = egui::Context::default();
        let mut frame = |session: &mut crate::editor::EditorSession| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            full.textures_delta.clear();
            session.shader_panel.canvas_view.map(|v| v.0)
        };
        session.shader_panel.mat_preview_on = true;
        assert!(frame(&mut session).is_some(), "холст жив с превью");
        let keys: Vec<String> = session
            .browser
            .sg_preview_requests
            .iter()
            .map(|r| r.key.clone())
            .collect();
        assert!(
            keys.iter().any(|k| k == "sgpreview:7777:edit:2:0"),
            "запрос сферы в очереди: {keys:?}"
        );
        assert!(
            session
                .browser
                .sg_preview_requests
                .iter()
                .all(|r| r.mesh == graphon_render::mesh::MeshId::SPHERE),
            "меш сфера у всех запросов"
        );
        // Смена меша — другой ключ → второй запрос.
        session.shader_panel.preview_mesh = graphon_render::mesh::MeshId::PLANE;
        frame(&mut session);
        let keys: Vec<String> = session
            .browser
            .sg_preview_requests
            .iter()
            .map(|r| r.key.clone())
            .collect();
        assert!(
            keys.iter().any(|k| k == "sgpreview:7777:edit:0:0"),
            "запрос плоскости в очереди: {keys:?}"
        );
    }

    /// Юнит «вставить перенаправление в провод»: рёбра перенаправляются
    /// через новую ноду-рерут, прямой провод исчезает; дистанция до
    /// отрезка — концы/середина/мимо.
    #[test]
    fn reroute_insert_and_segment_distance() {
        let mut snarl = Snarl::new();
        let n_out = snarl.insert_node(
            egui::pos2(0.0, 0.0),
            SgNode::new(3, [0.0, 0.0], SgNodeKind::Uv),
        );
        let n_in = snarl.insert_node(
            egui::pos2(200.0, 0.0),
            SgNode::new(2, [200.0, 0.0], SgNodeKind::Add),
        );
        let out = egui_snarl::OutPinId {
            node: n_out,
            output: 0,
        };
        let inp = egui_snarl::InPinId {
            node: n_in,
            input: 0,
        };
        assert!(snarl.connect(out, inp));
        assert_eq!(snarl.wires().count(), 1);
        let id = insert_reroute_in_wire(&mut snarl, 7, out, inp, egui::pos2(100.0, 0.0))
            .expect("провод был — вставка прошла");
        // Провод разорван и сшит через рерут: 3→rr, rr→2.
        let wires: Vec<_> = snarl.wires().collect();
        assert_eq!(wires.len(), 2, "прямой провод исчез: {wires:?}");
        let id_of = |nid: egui_snarl::NodeId| snarl.get_node(nid).unwrap().id;
        let edges: Vec<(u64, u64)> = snarl
            .wires()
            .map(|(o, i)| (id_of(o.node), id_of(i.node)))
            .collect();
        assert!(edges.contains(&(3, id)), "источник → рерут: {edges:?}");
        assert!(edges.contains(&(id, 2)), "рерут → приёмник: {edges:?}");
        // Несуществующий провод — отказ без правок.
        let fake = egui_snarl::InPinId {
            node: n_in,
            input: 1,
        };
        assert!(insert_reroute_in_wire(&mut snarl, 8, out, fake, egui::pos2(0.0, 0.0)).is_none());
        // Дистанция до отрезка.
        let (a, b) = (egui::pos2(0.0, 0.0), egui::pos2(100.0, 0.0));
        assert_eq!(dist_to_segment(egui::pos2(50.0, 0.0), a, b), 0.0);
        assert_eq!(dist_to_segment(egui::pos2(50.0, 8.0), a, b), 8.0);
        // Проекция мимо отрезка — до ближнего конца.
        assert!((dist_to_segment(egui::pos2(-30.0, 4.0), a, b) - 30.265).abs() < 0.01);
        assert_eq!(dist_to_segment(egui::pos2(130.0, 0.0), a, b), 30.0);
    }

    /// Рерут Unity-стиля: ЛКМ-драг за точку двигает рерут, соседняя нода
    /// стоит (пины рерута больше не перехватывают драг центра).
    #[test]
    fn reroute_drag_by_center_moves_node() {
        let mut g = shader_graph::ShaderGraph::new_surface("рерут-драг");
        g.nodes
            .push(SgNode::new(3, [120.0, 80.0], SgNodeKind::ObjectAlbedo));
        g.nodes
            .push(SgNode::new(2, [260.0, 90.0], SgNodeKind::Reroute));
        g.edges.push(shader_graph::SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        });
        g.edges.push(shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/test_rr_drag.gsg");
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut frame = |session: &mut crate::editor::EditorSession, events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            raw.events = events;
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            full.textures_delta.clear();
        };
        for _ in 0..4 {
            frame(&mut session, Vec::new());
        }
        // Экранная позиция точки рерута.
        let (t0, rect) = session.shader_panel.canvas_view.expect("холст прогрет");
        let rr_pos = session
            .shader_panel
            .snarl
            .node_ids()
            .find(|(_, n)| matches!(n.kind, SgNodeKind::Reroute))
            .and_then(|(nid, _)| session.shader_panel.snarl.get_node_info(nid).map(|n| n.pos))
            .expect("рерут в графе");
        let c0 = t0 * (rr_pos + egui::vec2(9.0, 9.0));
        assert!(rect.contains(c0), "точка в кадре: {c0:?} ∉ {rect:?}");
        // Зажали ЛКМ в центре точки и повели на +24px.
        frame(
            &mut session,
            vec![
                egui::Event::PointerMoved(c0),
                egui::Event::PointerButton {
                    pos: c0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        );
        frame(
            &mut session,
            vec![egui::Event::PointerMoved(c0 + egui::vec2(24.0, 0.0))],
        );
        let (t1, _) = session.shader_panel.canvas_view.unwrap();
        let rr_pos1 = session
            .shader_panel
            .snarl
            .node_ids()
            .find(|(_, n)| matches!(n.kind, SgNodeKind::Reroute))
            .and_then(|(nid, _)| session.shader_panel.snarl.get_node_info(nid).map(|n| n.pos))
            .unwrap();
        let c1 = t1 * (rr_pos1 + egui::vec2(9.0, 9.0));
        assert!(
            (18.0..=30.0).contains(&(c1.x - c0.x)),
            "точка уехала за мышью: {:?} → {:?}",
            c0,
            c1
        );
        // Соседняя нода не двигалась.
        let albedo_pos = session
            .shader_panel
            .model()
            .nodes
            .iter()
            .find(|n| n.id == 3)
            .map(|n| n.pos);
        assert_eq!(
            albedo_pos,
            Some([120.0, 80.0]),
            "ЛКМ по реруту не трогает соседей"
        );
    }

    /// Страж превью нод (Unreal/Unity): при включённом тумблере вычислимые
    /// ноды получают миниатюру 64×64 в кэше панели, при выключенном кэш
    /// пуст. Интерпретатор покрыт юнит-тестами sg_node_preview — здесь
    /// проводка панель→кэш→тумблер.
    #[test]
    fn node_previews_toggle_and_size() {
        let mut g = shader_graph::ShaderGraph::new_surface("превью");
        g.nodes.push(SgNode::new(3, [120.0, 80.0], SgNodeKind::Uv));
        let mut mul = SgNode::new(2, [260.0, 90.0], SgNodeKind::Multiply);
        mul.defaults.insert("b".into(), "0.5".into());
        g.nodes.push(mul);
        g.edges.push(shader_graph::SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        });
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/test_preview.gsg");
        assert!(
            session.shader_panel.previews_on,
            "превью включены по умолчанию"
        );
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        for _frame in 0..4 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            full.textures_delta.clear();
        }
        let previews = &session.shader_panel.node_previews;
        assert!(previews.images.contains_key(&3), "Uv — вычислимая нода");
        assert!(
            previews.images.contains_key(&2),
            "Multiply — вычислимая нода"
        );
        for tex in previews.images.values() {
            assert_eq!(tex.size(), [64, 64], "сторона миниатюры = PREVIEW_PX");
        }
        // Выключение тумблера гасит кэш на следующем кадре.
        session.shader_panel.previews_on = false;
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        full.textures_delta.clear();
        assert!(
            session.shader_panel.node_previews.images.is_empty(),
            "тумблер выключен — кэш пуст"
        );
        // Регресс «нода бесконечной ширины»: строка-возврат «▼» брала
        // available_width() — в snarl это ширина ноды прошлого кадра, и
        // каждая рамка добавляла отступы (петля роста, +несколько px/кадр).
        // Инвариант как у смока петли SG24: последние два кадра стабильны.
        session.shader_panel.previews_on = true;
        let nid = session
            .shader_panel
            .snarl
            .node_ids()
            .find(|(_, n)| n.id == 3)
            .map(|(id, _)| id)
            .unwrap();
        session
            .shader_panel
            .snarl
            .get_node_mut(nid)
            .unwrap()
            .preview_hidden = Some(true);
        let mut widths = Vec::new();
        for _ in 0..4 {
            let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            let widest = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Rect(r) => Some(r.rect.width()),
                    _ => None,
                })
                .fold(0.0_f32, f32::max);
            widths.push(widest);
            full.textures_delta.clear();
        }
        let (a, b) = (widths[widths.len() - 2], widths[widths.len() - 1]);
        assert!(
            (a - b).abs() < 0.5,
            "нода растёт каждый кадр: ширины {widths:?}"
        );
    }

    /// Страж растягивания с палитрой «Ноды» (все три колонки открыты):
    /// контент шире окна 920 — окно дорастает до устойчивого размера за
    /// кадр-два и обязано остановиться (петля SG24 растягивала бы каждый
    /// кадр). Инвариант: последние два кадра стабильны — однократное
    /// разовое расширение легально.
    #[test]
    fn palette_window_settles_without_growth() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/shader_graphs/examples/example_water_surface.gsg"
        ))
        .expect("пример из examples на месте");
        let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/examples/example_water_surface.gsg");
        session.shader_panel.details_open = true;
        session.shader_panel.blackboard_open = true;
        session.shader_panel.palette_open = true;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut widths: Vec<f32> = Vec::new();
        for _ in 0..8 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                    if let Some(rect) = out.shown {
                        widths.push(rect.width());
                    }
                });
            });
            full.textures_delta.clear();
        }
        assert!(
            widths[widths.len() - 1] <= widths[widths.len() - 2] + 1.0,
            "окно растёт каждый кадр: {widths:?}"
        );
    }

    /// Страж «ноды едут с окном» (SG-хвост): трансформ снarla хранится в
    /// экранных координатах — при переносе плавающего окна ноды оставались
    /// бы на месте экрана («отрывались» от окна). Эмулируем драг заголовка
    /// окна и требуем, чтобы заголовок ноды «Время» поехал вместе с окном.
    /// Компенсация — по дельте clip-прямоугольника тела окна (см.
    /// [`snarl_viewport_shift`]): смена раскладки колонок её не включает.
    #[test]
    fn nodes_follow_snarl_viewport_shift() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/shader_graphs/examples/example_water_surface.gsg"
        ))
        .expect("пример из examples на месте");
        let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/examples/example_water_surface.gsg");
        session.shader_panel.details_open = true;
        session.shader_panel.blackboard_open = true;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut frame = |events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            raw.events = events;
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    // Окно в фиксированной точке (saved_rect), чтобы драг
                    // заголовка был воспроизводим.
                    crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        Some([100.0, 100.0, 920.0, 640.0]),
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                });
            });
            full.textures_delta.clear();
            full
        };
        let find_time = |full: &egui::FullOutput| {
            let mut v: Vec<(String, egui::Pos2)> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t)
                        if t.galley.job.text == "Время" || t.galley.job.text == "out" =>
                    {
                        Some((t.galley.job.text.clone(), t.pos))
                    }
                    _ => None,
                })
                .collect();
            v.sort_by(|a, b| a.1.x.total_cmp(&b.1.x).then(a.1.y.total_cmp(&b.1.y)));
            v
        };
        // Прогрев: sizing pass первого кадра и стабильная раскладка второго.
        frame(vec![]);
        let before = find_time(&frame(vec![]));
        // Перенос окна за заголовок: press (110,110) → тяга (−50, −30) →
        // release. Ноды обязаны поехать вместе с окном.
        let press = egui::Event::PointerButton {
            pos: egui::pos2(110.0, 110.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        frame(vec![
            egui::Event::PointerMoved(egui::pos2(110.0, 110.0)),
            press,
        ]);
        eprintln!(
            "[dbg] mid={:?}",
            find_time(&frame(vec![egui::Event::PointerMoved(egui::pos2(
                60.0, 80.0
            ))]))
        );
        let release = egui::Event::PointerButton {
            pos: egui::pos2(60.0, 80.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        };
        eprintln!("[dbg] rel={:?}", find_time(&frame(vec![release])));
        let after = find_time(&frame(vec![]));
        // Окно уехало на (−50, −30) — тексты нод обязаны последовать.
        let find = |v: &[(String, egui::Pos2)], text: &str| {
            v.iter()
                .find(|(t, _)| t == text)
                .map(|(_, p)| *p)
                .unwrap_or(egui::pos2(f32::NAN, f32::NAN))
        };
        let (b_time, a_time) = (find(&before, "Время"), find(&after, "Время"));
        eprintln!(
            "[dbg] Время {b_time:?} -> {a_time:?}; out до {:?} после {:?}",
            find(&before, "out"),
            find(&after, "out")
        );
        assert!(
            (a_time.x - (b_time.x - 50.0)).abs() <= 2.0
                && (a_time.y - (b_time.y - 30.0)).abs() <= 2.0,
            "ноды не поехали с окном: до {b_time:?}, после {a_time:?} (ожидался сдвиг (−50, −30))"
        );
    }

    /// Страж падения браузера (регресс SG21e): двойной клик по
    /// examples/example_depth_fade_compute.gsg вешал движок — рендер ноды
    /// FreeStore звал kind.title() и попадал в unreachable!() статики.
    /// Открытие примера в теле панели обязано проходить без паники.
    #[test]
    fn free_example_opens_in_panel() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/shader_graphs/examples/example_depth_fade_compute.gsg"
        ))
        .expect("пример из examples на месте");
        let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "examples/example_depth_fade_compute.gsg");
        session.shader_panel.details_open = true;
        // SG22b: колонки сжимают холст — регресс SG21e про рендер свободных
        // нод, колонки закрываем (заголовок FreeStore обязан попасть в клип).
        session.shader_panel.blackboard_open = false;
        session.shader_panel.palette_open = false;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    // Фикс-прямоугольник: окно авто-сайзится по тулбару, авто-фит
                    // зума snarl цепляется за его ширину — видимость chain_out
                    // (x=1840) не должна зависеть от кнопок тулбара.
                    // [x_min, y_min, x_max, y_max]
                    Some([8.0, 30.0, 1584.0, 870.0]),
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        // Кадр обязан содержать заголовки свободных нод (рендер дошёл до
        // snarl, а не упал на первой же ноде).
        let texts: Vec<&str> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("Запись chain_out")),
            "заголовок FreeStore не в кадре: {texts:?}"
        );
    }

    /// Страж раскладки колонки «Детали» (регресс: ScrollArea внутри
    /// horizontal_top наследует горизонтальную раскладку — весь столбец
    /// ложится в одну строку, поймано смоуком). Позиции текстов кадра.
    #[test]
    fn details_column_stacks_vertically_in_window() {
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.details_open = true;
        let mut world = crate::world::World::new();
        let previews: crate::content_browser::PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let _ = previews; // body_ui превью не читает
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        assert!(!changed, "рендер не должен мутировать состояние");

        // (текст, позиция) — для пары опорных меток.
        let at = |needle: &str| -> egui::Pos2 {
            for clipped in &full.shapes {
                if let egui::epaint::Shape::Text(t) = &clipped.shape {
                    if t.galley.job.text == needle {
                        return t.pos;
                    }
                }
            }
            panic!("нет метки «{needle}» в кадре");
        };
        // «Детали» есть и в тулбаре — заголовок колонки ниже (последнее вхождение).
        let mut heading: Option<egui::Pos2> = None;
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.job.text == "Детали" {
                    match heading {
                        Some(first) if t.pos.y > first.y => heading = Some(t.pos),
                        None => heading = Some(t.pos),
                        _ => {}
                    }
                }
            }
        }
        let heading = heading.expect("нет метки «Детали»");
        // «Имя» встречается в тулбаре и сетке — берём второе (сетка ниже).
        let mut name_row: Option<egui::Pos2> = None;
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.job.text == "Имя" {
                    match name_row {
                        Some(first) if t.pos.y > first.y => name_row = Some(t.pos),
                        None => name_row = Some(t.pos),
                        _ => {}
                    }
                }
            }
        }
        let name = name_row.expect("нет метки «Имя»");
        let hint = at("Параметры графа — колонка «Параметры» (Blackboard) справа.");
        // SG22b: блок «Параметры (N)» над холстом заменён колонкой
        // Blackboard — заголовок колонки праве «Деталей».
        let params = at("Blackboard");

        assert!(
            name.y > heading.y + 10.0,
            "сетка должна быть ПОД заголовком: heading={heading:?} name={name:?}"
        );
        assert!(
            hint.y > name.y,
            "подсказки — под сеткой: name={name:?} hint={hint:?}"
        );
        assert!(
            params.x > heading.x + 300.0,
            "правая колонка — праве колонки «Детали»: heading={heading:?} params={params:?}"
        );
    }

    /// Страж колонки «Blackboard» (SG22b): заголовок и строки параметров
    /// в кадре, колонка справа от «Деталей» (и не сжата в строку).
    #[test]
    fn blackboard_column_shows_params_right_of_details() {
        use graphon_render::shader_graph::{SgParam, SgParamValue};
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.details_open = true;
        session.shader_panel.blackboard_open = true;
        // Параметры всех редакторских веток: скаляр со слайдером, флаг.
        session.shader_panel.params = vec![
            SgParam {
                name: "сила".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: Some([0.0, 1.0]),
                exposed: true,
                options: None,
            },
            SgParam {
                name: "вкл".into(),
                default: SgParamValue::Bool(true),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
            },
        ];
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        let texts: Vec<&str> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        for needle in ["Blackboard", "сила", "вкл", "слайдер", "стат"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "нет «{needle}» в кадре: {texts:?}"
            );
        }
        // Заголовок колонки — праве «Деталей» (не сжат в строку над холстом).
        let mut blackboard: Option<egui::Pos2> = None;
        let mut heading: Option<egui::Pos2> = None;
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.job.text == "Blackboard" {
                    blackboard = Some(t.pos);
                }
                if t.galley.job.text == "Детали" && heading.is_none_or(|p| t.pos.y > p.y) {
                    heading = Some(t.pos);
                }
            }
        }
        let (bb, heading) = (
            blackboard.expect("нет заголовка Blackboard"),
            heading.expect("нет заголовка «Детали»"),
        );
        assert!(
            bb.x > heading.x + 300.0,
            "Blackboard праве «Деталей»: bb={bb:?} heading={heading:?}"
        );
    }

    /// Страж растягивания окна вправо (SG22b): раскладка с колонками
    /// стабильна по кадрам — контент не становится шире окна (иначе окно
    /// дорастает на пару пикселей каждый кадр: снarl поглощает «доступную
    /// ширину», она растёт вместе с окном — петля).
    #[test]
    fn window_does_not_grow_right_across_frames() {
        for (det, bb) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut session = crate::editor::test_session();
            session.shader_panel.ensure_blank();
            session.shader_panel.details_open = det;
            session.shader_panel.blackboard_open = bb;
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            let mut widths: Vec<f32> = Vec::new();
            for _ in 0..8 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut changed = false;
                let mut save = false;
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let out = crate::editor::floating_window_ui(
                            &SHADER_SPEC,
                            ui,
                            true,
                            false,
                            "Шейдер-граф",
                            None,
                            |ui| {
                                body_ui(
                                    ui,
                                    &mut world,
                                    &mut session.shader_panel,
                                    &mut session.browser,
                                    &Default::default(),
                                    &mut changed,
                                    &mut save,
                                )
                            },
                        );
                        if let Some(rect) = out.shown {
                            widths.push(rect.width());
                        }
                    });
                });
                full.textures_delta.clear();
            }
            let (first, last) = (widths[0], widths[widths.len() - 1]);
            assert!(
                last <= first + 1.0,
                "det={det} bb={bb}: окно растёт по кадрам {widths:?}"
            );
        }
    }

    /// SG22e/SG22f: секции «Константы» и «Вершинный вход» в колонке
    /// Blackboard — заголовки, строка константы, канон меша в кадре.
    #[test]
    fn sg22e_blackboard_consts_and_vertex_input_sections() {
        use graphon_render::shader_graph::{SgConst, SgParamValue};
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.blackboard_open = true;
        session.shader_panel.consts = vec![SgConst {
            name: "BOOST".into(),
            value: SgParamValue::Scalar(1.5),
            ty: SgParamType::Scalar,
        }];
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for needle in [
            "Константы",
            "BOOST",
            "1.5",
            "Вершинный вход",
            "@location(0) pos: vec3f",
            "tangent",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "нет «{needle}» в кадре: {texts:?}"
            );
        }
        // Модель несёт константу — кодоген панели даст объявление.
        let g = session.shader_panel.model();
        assert_eq!(g.consts.len(), 1);
        let (src, err) = session.shader_panel.generated();
        assert!(err.is_none(), "{err:?}");
        assert!(src.contains("const BOOST: f32 = 1.5;"), "{src}");
    }

    /// Регресс SG22e: сохранение модели free-графа из панели не стирает
    /// ресурсы/entry/структуры (model мержит их из загруженного ассета),
    /// и правки констант протаскиваются в модель.
    #[test]
    fn sg22e_free_model_keeps_resources_entry_structs() {
        use graphon_render::shader_graph::{SgConst, SgParamValue};
        let mut g = ShaderGraph::code_shell(SgKind::Free);
        g.name = "свободный".into();
        g.resources.push(shader_graph::SgResource {
            name: "opts".into(),
            class: shader_graph::SgResourceClass::Uniform,
            ty: "Flat".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: vec![0.5],
            texture: String::new(),
        });
        g.entry = "cs_main".into();
        g.entry_param_ty = String::new();
        g.entry_result_ty = String::new();
        g.imports = vec!["common.wgsl".into()];
        g.structs = vec!["struct Flat { level: f32 }".into()];
        g.consts.push(SgConst {
            name: "LEVEL".into(),
            value: SgParamValue::Scalar(0.5),
            ty: SgParamType::Scalar,
        });
        let mut panel = PanelState::default();
        panel.load_from(g, "shader_graphs/free_test.gsg");
        // Правка константы в редакторе (как из секции Blackboard).
        panel.consts[0].value = SgParamValue::Scalar(0.8);
        let m = panel.model();
        assert_eq!(m.consts[0].value, SgParamValue::Scalar(0.8), "правка едет");
        assert_eq!(m.resources.len(), 1, "ресурсы сохранены");
        assert_eq!(m.entry, "cs_main", "entry сохранён");
        assert_eq!(m.structs.len(), 1, "структуры сохранены");
        assert_eq!(m.imports, vec!["common.wgsl".to_string()]);
        // Канонический .gsg содержит все свободные поля.
        let text = m.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(back.resources.len(), 1);
        assert_eq!(back.entry, "cs_main");
        assert_eq!(back.consts.len(), 1);
    }

    /// SG22g: секции стадий в Blackboard — фрагментные входы (drag),
    /// выходы с состоянием подключения (✓/—), вершинные выходы.
    /// blackboard_ui зовётся напрямую (без плавающего окна): его колонка
    /// живёт внутри ScrollArea окна фиксированного размера — длинный
    /// контент клипается, а секции обязаны рендериться целиком.
    #[test]
    fn sg22g_blackboard_stage_sections() {
        let mut g = ShaderGraph::new_surface("стадии");
        g.nodes.push(SgNode::new(2, [40.0, 40.0], SgNodeKind::Time));
        g.edges.push(shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0, // base_color
        });
        let mut session = crate::editor::test_session();
        session.shader_panel.load_from(g, "");
        session.shader_panel.blackboard_open = true;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 2200.0),
        ));
        let mut changed = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::sg_blackboard::blackboard_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut changed,
                );
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for needle in [
            "Фрагментные входы",
            "UV",
            "in.uv",
            "Время",
            "Фрагментные выходы",
            "base_color",
            "sg_albedo",
            "✓",
            "—",
            "Вершинные выходы",
            "vertex-стадия не активна",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "нет «{needle}» в кадре: {texts:?}"
            );
        }
        // VertexOutput отсутствует → пинов нет; спавним (как клик по кнопке)
        // — пины смещений появляются с состоянием.
        session.shader_panel.snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(3, [0.0, 0.0], SgNodeKind::VertexOutput),
        );
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 2200.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::sg_blackboard::blackboard_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut changed,
                );
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for needle in ["position", "normal", "tangent", "vs_pos/vs_nrm/vs_tan"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "нет «{needle}» после спавна VertexOutput: {texts:?}"
            );
        }
    }

    /// SG22g: свободный граф — предупреждение о непокрытом контракте
    /// surface и кнопка спавна FreeOutput при его отсутствии.
    #[test]
    fn sg22g_free_output_contract_warning_and_spawn() {
        let g = ShaderGraph::code_shell(SgKind::Free);
        let mut session = crate::editor::test_session();
        session.shader_panel.load_from(g, "");
        session.shader_panel.blackboard_open = true;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        // Кадр 1: FreeOutput нет — кнопка «＋ Выход».
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("＋ Выход")),
            "нет кнопки спавна FreeOutput: {texts:?}"
        );
        // Спавн вручную (как клик) — предупреждение о контракте.
        session.shader_panel.snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: Vec::new(),
                },
            ),
        );
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("контракту не хватает") && t.contains("sg_albedo")),
            "нет предупреждения контракта: {texts:?}"
        );
    }

    /// Регресс SG22e: .gsf грузится в панель — kind Function, ноды на
    /// месте (формат не сломан полями consts/base).
    #[test]
    fn sg22e_gsf_function_opens_in_panel() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/shader_graphs/functions/grid_factor.gsf");
        let text = std::fs::read_to_string(&path).expect("gsf на месте");
        let g = ShaderGraph::from_gsg_str(&text).expect("gsf читается");
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/functions/grid_factor.gsf");
        assert_eq!(session.shader_panel.kind, SgKind::Function);
        assert!(
            session.shader_panel.snarl.nodes().count() > 5,
            "ноды загружены"
        );
        // Модель туда-обратно — констант нет, ноды целы.
        let m = session.shader_panel.model();
        assert_eq!(m.kind, SgKind::Function);
        assert_eq!(m.consts.len(), 0);
        assert_eq!(m.nodes.len(), session.shader_panel.snarl.nodes().count());
        let text2 = m.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&text2).unwrap();
        assert_eq!(back.nodes.len(), m.nodes.len());
        // SG24a: WGSL-операции над функцией — понятная ошибка, не паника
        // template_for (своего WGSL у функции нет: тело встраивается
        // вызывающим графом через FunctionCall).
        let (fn_src, fn_err) = session.shader_panel.generated();
        assert!(fn_src.is_empty());
        assert!(fn_err.is_some(), "ожидалась ошибка «у функции нет WGSL»");
        let (ex_src, ex_err) = session.shader_panel.export_source();
        assert!(ex_src.is_empty());
        assert!(ex_err.is_some(), "экспорт функции в .wgsl — ошибка");
    }

    /// SG24a: «Экспорт в .wgsl» свободного графа больше не паникует —
    /// источник собирает free_source, он валиден и реимпортируется
    /// обратно в free-граф (круг .wgsl ↔ граф замкнут).
    #[test]
    fn sg24a_free_export_roundtrip() {
        let src_in = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let t = in.uv.x * 2.0;
    return vec4f(t, in.uv.y, 0.0, 1.0);
}
"#;
        let (g, fns) =
            graphon_render::shader_graph_universal::wgsl_to_free_graph(src_in, "free_exp")
                .expect("импорт free");
        let mut panel = PanelState::default();
        panel.load_from(g, "shader_graphs/free_exp.gsg");
        let (src, err) = panel.export_source_with(&fns);
        assert!(err.is_none(), "{err:?}");
        assert!(
            src.contains("@fragment") && src.contains("fn fs_free"),
            "{src}"
        );
        graphon_render::shader_graph::validate_wgsl(&src).expect("экспорт валиден");
        // Реимпорт экспорта — тот же класс, круг замкнут.
        let (g2, _) = graphon_render::shader_graph_universal::wgsl_to_free_graph(&src, "free_exp")
            .expect("реимпорт экспорта");
        assert_eq!(g2.kind, SgKind::Free);
    }

    /// SG24a: «Сохранить» не пишет граф, который не генерируется в валидный
    /// WGSL — до записи возвращается Err с причиной.
    #[test]
    fn sg24a_save_refuses_broken_graph() {
        // Поверхность без выходной ноды — кодоген даст OutputCount.
        let g = ShaderGraph::code_shell(SgKind::Surface);
        let mut session = crate::editor::test_session();
        session
            .shader_panel
            .load_from(g, "shader_graphs/sg24a_broken.gsg");
        let mut world = crate::world::World::new();
        let res = session.shader_panel.save(&mut world);
        let err = res.expect_err("битый граф не сохраняется");
        assert!(err.contains("не генерируется"), "{err}");
    }

    /// SG24c: внешняя смена .gsg — при несохранённых правках панели это
    /// конфликт (версия панели не тронута, снимается сохранением), без
    /// правок — тихая перечитка с диска. Абсолютный rel: resolve_asset_path
    /// пропускает существующий путь как есть — CWD процесса не трогается
    /// (параллельные CWD-тесты импортёра не ломаются).
    #[test]
    fn sg24c_external_change_conflict_reload_save() {
        let root = std::env::temp_dir().join(format!("ge_sg24c_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets").join("shader_graphs")).unwrap();
        struct T(std::path::PathBuf);
        impl Drop for T {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _t = T(root.clone());
        let file = root.join("assets").join("shader_graphs").join("sg24c.gsg");
        let rel = file.to_string_lossy().replace('\\', "/");
        let write_graph = |name: &str| {
            std::fs::write(
                &file,
                ShaderGraph::new_surface(name).to_gsg_string().unwrap(),
            )
            .unwrap();
        };
        write_graph("мой");

        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_loaded(&rel);
        assert_eq!(session.shader_panel.name, "мой");
        assert!(session.shader_panel.loaded_mtime.is_some(), "точка отсчёта");

        // Правка панели + внешняя смена → конфликт, версия панели цела.
        session.shader_panel.dirty = true;
        std::thread::sleep(std::time::Duration::from_millis(30));
        write_graph("чужой");
        session.shader_panel.check_external();
        assert!(session.shader_panel.conflict, "правки + смена = конфликт");
        assert_eq!(session.shader_panel.name, "мой", "версия панели не тронута");
        check_external_is_sticky(&mut session.shader_panel);

        // «Оставить своё»: сохранение (путь UI — save_open_graph) снимает
        // конфликт и переставляет точку отсчёта внешних смен.
        let mut world = crate::world::World::new();
        let previews = crate::content_browser::PreviewStore::default();
        save_open_graph(&mut session, &previews, &mut world);
        assert!(!session.shader_panel.conflict);
        assert!(!session.shader_panel.dirty);
        assert!(session.shader_panel.loaded_mtime.is_some());

        // Внешняя смена при чистом snarl — тихая перечитка.
        std::thread::sleep(std::time::Duration::from_millis(30));
        write_graph("чужой2");
        session.shader_panel.check_external();
        assert!(!session.shader_panel.conflict);
        assert_eq!(
            session.shader_panel.name, "чужой2",
            "чистый snarl перечитан"
        );
    }

    /// Конфликт не сбрасывается повторными check_external до решения.
    fn check_external_is_sticky(panel: &mut PanelState) {
        panel.check_external();
        assert!(panel.conflict, "конфликт обязан держаться до решения");
    }

    /// SG22i: material-core (.gmat) — шапка с шейдером, «Открыть граф»,
    /// параметры графа, PBR-строки. Материал регистрируется в мире
    /// напрямую (ядро читает мир по rel).
    #[test]
    fn sg22i_material_core_renders() {
        // Замок соседнего модуля приватен — свой статический (та же роль:
        // World::new внутри читает assets от cwd процесса).
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();
        let gsg_rel = "shader_graphs/matcore.gsg";
        let mut g = ShaderGraph::new_surface("matcore");
        g.params.push(shader_graph::SgParam {
            name: "тинт".into(),
            default: shader_graph::SgParamValue::Scalar(0.5),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
        });
        let mut session = crate::editor::test_session();
        session.shader_editing = Some("shader_graphs/matcore.gmat".into());
        session.shader_editor_open = true;
        let mut world = crate::world::World::new();
        // Граф в мире напрямую (без диска: загрузчик пишет .meta в assets
        // относительно cwd — тестовый cwd не корень репозитория).
        let gsg_uid: u64 = 0xF3A8_0000_0000_0001;
        world.shader_graphs.insert(gsg_uid, g);
        world
            .shader_graph_paths
            .insert(gsg_uid, gsg_rel.to_string());
        // Материал в мире напрямую (без диска): ядро читает по rel из
        // material_paths.
        world
            .material_paths
            .insert(0xF3A7_0000_0000_0001, "shader_graphs/matcore.gmat".into());
        let mut mat = crate::graphon_material::GraphonMaterial::new("Ржавый");
        mat.shader = Some(crate::scene::GesRef {
            uid: gsg_uid,
            path: gsg_rel.into(),
        });
        world.materials.insert(0xF3A7_0000_0000_0001, mat);

        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 1200.0),
        ));
        let previews = crate::content_browser::PreviewStore::default();
        // show() сам строит плавающее окно (show_core) — не заворачивать
        // в ещё одну floating_window_ui: окно в окне egui не красит тело.
        // ДВА кадра: контент egui-окна красится со второго (устаканивание).
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(ui, &mut world, &mut session, &previews);
            });
        });
        full.textures_delta.clear();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 1200.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(ui, &mut world, &mut session, &previews);
            });
        });
        full.textures_delta.clear();
        // Тексты могут лежать во вложенных Shape::Vec — обход рекурсией.
        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.job.text.clone()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v.iter() {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts: Vec<String> = Vec::new();
        for c in &full.shapes {
            collect_texts(&c.shape, &mut texts);
        }
        for needle in [
            "Шейдер: shader_graphs/matcore.gsg",
            "Открыть граф",
            "Параметры графа",
            "тинт",
            "Albedo",
            "Шероховатость",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "нет «{needle}»: {texts:?}"
            );
        }
    }

    /// SG22j: окно инстанса — превью-шар (запрос в рендер-поток) и секция
    /// чужих параметров. Мир/панель — прямая регистрация, без диска.
    #[test]
    fn sg22j_instance_window_validation_and_preview() {
        let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let parent_rel = "shader_graphs/sg22j.gsg";
        let rel = "shader_graphs/sg22j_inst.gsm";
        let mut g = ShaderGraph::new_surface("sg22j");
        g.params.push(shader_graph::SgParam {
            name: "a".into(),
            default: shader_graph::SgParamValue::Scalar(1.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
        });
        let gsg_uid: u64 = 0xF3AA_0000_0000_0001;
        let inst_parent_params = g.params.clone();
        let mut inst =
            crate::material_instance::MaterialInstance::new("инстанс", gsg_uid, parent_rel);
        inst.params
            .insert("a".into(), shader_graph::SgParamValue::Scalar(2.0));
        inst.params
            .insert("чужой".into(), shader_graph::SgParamValue::Scalar(3.0));

        let mut world = crate::world::World::new();
        world.shader_graphs.insert(gsg_uid, g);
        world
            .shader_graph_paths
            .insert(gsg_uid, parent_rel.to_string());
        let inst_uid: u64 = 0xF3AA_0000_0000_0002;
        world.material_instances.insert(inst_uid, inst.clone());
        world
            .material_instance_paths
            .insert(inst_uid, rel.to_string());

        let mut session = crate::editor::test_session();
        session.shader_editing = Some(rel.to_string());
        session.shader_editor_open = true;
        // Панель уже «держит» родителя и инстанс — загрузчики с диска не
        // зовутся (show_instance_core сравнивает эти поля).
        session.shader_panel.loaded = Some(parent_rel.to_string());
        session.shader_panel.params = inst_parent_params.clone();
        session.shader_panel.instance = Some(inst);
        session.shader_panel.instance_loaded = Some(rel.to_string());

        let world_cell = std::cell::RefCell::new(world);
        let session_cell = std::cell::RefCell::new(session);
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let mut last_texts: Vec<String> = Vec::new();
        for _ in 0..2 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1200.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (mut world, mut session) =
                        (world_cell.borrow_mut(), session_cell.borrow_mut());
                    show(ui, &mut world, &mut session, &previews);
                });
            });
            full.textures_delta.clear();
            last_texts = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
        }
        let (_world, session) = (world_cell.into_inner(), session_cell.into_inner());
        let texts = last_texts;
        for needle in [
            format!("Родитель: {parent_rel}"),
            "Чужие параметры (1)".to_string(),
            "чужой".to_string(),
            "Убрать все".to_string(),
        ] {
            let n = &needle;
            assert!(texts.iter().any(|t| t.contains(n)), "нет «{n}»: {texts:?}");
        }
        // Превью: ровно один запрос в рендер-поток (2-й кадр не дублирует).
        assert_eq!(
            session.browser.sg_preview_requests.len(),
            1,
            "{:?}",
            session
                .browser
                .sg_preview_requests
                .iter()
                .map(|r| r.key.clone())
                .collect::<Vec<_>>()
        );
    }

    /// SG10c: панельный цикл подграфа — свернуть, войти, править внутри,
    /// выйти; модель маршрутизирует ноды в запись, основной список цел,
    /// кодоген с записью = исходный.
    #[test]
    fn sg10c_subgraph_panel_cycle() {
        use shader_graph::{SgEdge, SgNodeKind};
        let n = |id: u64, kind: SgNodeKind| SgNode::new(id, [id as f32 * 100.0, 40.0], kind);
        let e = |from_node: u64, from_port: u32, to_node: u64, to_port: u32| SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        };
        let g0 = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Surface,
            name: "панель-подграф".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, SgNodeKind::ObjectAlbedo),
                n(2, SgNodeKind::Multiply),
                n(3, SgNodeKind::Time),
                n(9, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 9, 0)],
            subgraphs: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            render_state: graphon_render::shader_graph::SgRenderState::default(),
        };
        let src0 = {
            let (src, err) = {
                let mut panel = PanelState::default();
                panel.load_from(g0.clone(), "shader_graphs/sg10c.gsg");
                panel.generated()
            };
            assert!(err.is_none(), "{err:?}");
            src
        };

        let mut panel = PanelState::default();
        panel.load_from(g0.clone(), "shader_graphs/sg10c.gsg");
        // Свернуть Multiply и Time (model → collapse → replace_model — тот же
        // путь, что у отложенного действия в snarl_ui).
        let mut g = panel.model();
        let sub = shader_graph::collapse(&mut g, &[2, 3], "Подграф 1").expect("сворачивание");
        panel.replace_model(g);
        let m = panel.model();
        assert_eq!(m.subgraphs.len(), 1);
        assert!(m
            .nodes
            .iter()
            .any(|nd| matches!(nd.kind, SgNodeKind::Subgraph { sub: s, .. } if s == sub)));
        let (src, err) = panel.generated();
        assert!(err.is_none(), "{err:?}");
        assert_eq!(src, src0, "кодоген с записью = исходный WGSL");

        // Войти: правки внутри записи маршрутизируются в неё, основной
        // список не трогается.
        panel.enter_subgraph(sub);
        let nid = panel.next_node_id();
        panel.snarl.insert_node(
            egui::Pos2::new(600.0, 60.0),
            SgNode::new(nid, [600.0, 60.0], SgNodeKind::Time),
        );
        let m = panel.model();
        assert_eq!(
            m.nodes.len(),
            g0.nodes.len() - 2 + 1,
            "основной список: исходные минус свёрнутые плюс нода-подграф"
        );
        assert_eq!(
            m.subgraphs[0].nodes.len(),
            5,
            "2 ноды + SubIn + SubOut + новая"
        );

        // Выйти: основной список с нодой-подграфом, правка осталась в записи.
        panel.exit_subgraph();
        let m = panel.model();
        assert!(m
            .nodes
            .iter()
            .any(|nd| matches!(nd.kind, SgNodeKind::Subgraph { .. })));
        assert_eq!(
            m.subgraphs[0].nodes.len(),
            5,
            "правка внутри записи сохранилась"
        );

        // Расформировать: исходное множество нод, кодоген исходный.
        let mut g = panel.model();
        shader_graph::dissolve(&mut g, sub).expect("расформировать");
        panel.replace_model(g);
        let m = panel.model();
        assert!(m.subgraphs.is_empty());
        assert_eq!(m.nodes.len(), g0.nodes.len() + 1, "+ нода Time из записи");
        let (_, err) = panel.generated();
        assert!(err.is_none(), "{err:?}");
    }
}
