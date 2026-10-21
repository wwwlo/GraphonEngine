//! Редактор шейдер-графов (этап SG6): плавающее окно на egui-snarl.
//!
//! Модель графа — [`ShaderGraph`] (graphon_render); snarl хранит живую копию
//! нод и позиции. После каждого кадра модель пересобирается из snarl;
//! структурные правки пишутся в undo снапшотами YAML-текста .gsg
//! (Command::ShaderGraph, цепочка сливается по rel). Запись на диск —
//! кнопка «Сохранить».

use egui_snarl::ui::{PinInfo, SnarlPin, SnarlViewer};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};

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
            instance_loaded: None,
            instance: None,
            loaded_mtime: None,
            dirty: false,
            conflict: false,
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
            | SgNodeKind::ParamTexture { name } => return format!("№ {name}"),
            SgNodeKind::StaticSwitch { name } => return format!("? {name}"),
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
        to_global.translation += self.viewport_shift;
        self.transform = *to_global;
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
        let node_kind = snarl.get_node(pin.id.node).map(|n| n.kind.clone());
        let port = node_kind
            .as_ref()
            .and_then(|k| k.inputs().get(pin.id.input as usize).cloned());
        let ty = port.as_ref().map(|p| p.ty).unwrap_or(SgType::Scalar);
        let name = port.map(|p| p.name).unwrap_or_else(|| "?".to_string());
        ui.label(egui::RichText::new(name).small());
        pin_info(ty)
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) -> impl SnarlPin + 'static {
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
        ui.label(egui::RichText::new(name).small());
        pin_info(ty)
    }

    fn has_body(&mut self, node: &SgNode) -> bool {
        matches!(
            node.kind,
            SgNodeKind::ConstantScalar { .. }
                | SgNodeKind::ConstantColor { .. }
                | SgNodeKind::ConstantTexture { .. }
                | SgNodeKind::Loop { .. }
                | SgNodeKind::Compare { .. }
                | SgNodeKind::Swizzle { .. }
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
            SgNodeKind::ConstantTexture { path } => {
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
    }

    /// Валидация коннекта: тип выхода — скаляр либо совпадает с типом входа;
    /// входы полиморфных нод принимают любой тип. Один вход — одно ребро
    /// (прежние вытесняются).
    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        let (want, target_poly, target_swizzle) = match snarl.get_node(to.id.node) {
            Some(n) => (
                n.kind
                    .inputs()
                    .get(to.id.input as usize)
                    .map(|p: &SgPortVal| p.ty)
                    .unwrap_or(SgType::Scalar),
                is_polymorphic(&n.kind),
                matches!(n.kind, SgNodeKind::Swizzle { .. }),
            ),
            None => return,
        };
        let got = snarl
            .get_node(from.id.node)
            .map(|n| out_type(n, from.id.output as u32))
            .unwrap_or(SgType::Scalar);
        // Bool со float не смешивается вовсе (SG13b): даже на полиморфный
        // вход — иначе кодоген дал бы vecNf(bool). Свизл принимает любой
        // float-вектор (объявлен vec2 ради дефолта).
        let compatible = if got.is_bool() || want.is_bool() {
            got == want
        } else if target_swizzle {
            matches!(got, SgType::Vec2 | SgType::Vec3 | SgType::Vec4)
        } else {
            target_poly || got == want || got == SgType::Scalar || want == SgType::Scalar
        };
        if !compatible {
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

    /// Палитра нод: правый клик по фону, категории.
    fn show_graph_menu(&mut self, pos: egui::Pos2, ui: &mut egui::Ui, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        ui.set_min_width(150.0);
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = self.next_id;
        let mut spawn: Option<SgNodeKind> = None;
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
        if let Some(kind) = spawn {
            snarl.insert_node(pos, SgNode::new(next_id, [pos.x, pos.y], kind));
            self.events.changed = true;
        }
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
    }
    if save_requested {
        save_open_graph(session, previews, world);
    }
    if changed && session.shader_editor_open {
        // SG24c: правка панели — аргумент для конфликта при внешней смене.
        session.shader_panel.dirty = true;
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
    let graph_params = root_uid
        .and_then(|r| world.shader_graphs.get(&r))
        .map(|g| g.params.clone())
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
            snarl_ui(ui, world, panel, &mut ro_changed);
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
            .map(|g| g.params.clone())
            .unwrap_or_default(),
        None => panel.params.clone(),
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
            snarl_ui(ui, world, panel, changed);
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
fn snarl_ui(ui: &mut egui::Ui, world: &mut World, panel: &mut PanelState, changed: &mut bool) {
    let style = crate::theme::snarl_style();
    let mut events = Events::default();
    let tex_names: Vec<String> = world.texture_names();
    // Холст инстанса (SG17c-хвост) — только чтение: правки графа делаются
    // в его собственном окне.
    let read_only = panel.instance_loaded.is_some();
    // Snarl::show не отдаёт Response — область холста берём до отрисовки
    // (снarl заполняет всё доступное место своей ячейки).
    let snarl_rect = ui.available_rect_before_wrap();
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
        // Выделение прошлого кадра (индексы) → id нод: меню «Свернуть в
        // подграф» работает по выделению (отставание на кадр незаметно).
        selected: panel
            .selected
            .iter()
            .filter_map(|i| panel.snarl.get_node(egui_snarl::NodeId(*i)).map(|n| n.id))
            .collect(),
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
                let snarl_pos = viewer.transform.inverse() * p;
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
                let snarl_pos = viewer.transform.inverse() * p;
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
            },
            SgParam {
                name: "вкл".into(),
                default: SgParamValue::Bool(true),
                is_static: false,
                range: None,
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
