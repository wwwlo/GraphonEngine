//! Редактор визуальных скриптов (этап 23b-d): плавающее окно на egui-snarl.
//!
//! Модель графа — [`BehaviorGraph`]; snarl хранит живую копию нод и
//! позиции. После каждого кадра модель пересобирается из snarl; переменные
//! графа редактируются в шапке (отдельное поле панели). Структурные правки
//! пишутся в undo снапшотами YAML-текста .geb (Command::BehaviorGraph,
//! цепочка сливается по rel). Запись на диск — кнопка «Сохранить».

use egui_snarl::ui::{PinInfo, SnarlPin, SnarlViewer};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};
use graphon_behavior::arrange::{ArrangeEdge, ArrangeNode};

use graphon_behavior::BgComponentField;
use std::collections::BTreeMap;

use crate::behavior_graph::{
    bg_registry, run_graph_signature, BehaviorGraph, BgEdge, BgNode, BgNodeCategory, BgParamType,
    BgParamValue, BgPort, BgSigPort, BgSignatureResolver, BgTraceEventKind, BgType, BgValue, BgVar,
    GraphSignature, BG_VERSION,
};
#[cfg(test)]
use crate::behavior_graph::{node_from_kind, BgNodeKind, NoSignatures};
use crate::editor::windows::{DockSide, DockSpec};
use crate::editor::EditorSession;

const BEHAVIOR_SPEC: DockSpec = DockSpec {
    panel_id: "behavior_graph_dock",
    side: DockSide::Bottom,
    panel_default: 380.0,
    panel_min: 220.0,
    win_width: 920.0,
    win_size: Some([920.0, 640.0]),
    win_pos: None,
    // Стрелка сворачивания отключена: пин прикрепления рисуется поверх неё
    // и съедает клик — окно вместо сворачивания уходило в док (как у
    // шейдер-графа).
    collapsible: false,
    pin: Some((
        "pin_behavior_graph",
        "Прикрепить «Визуальный скрипт» (нижний док)",
    )),
};
use crate::world::World;

/// Оверлей отладчика в панели скрипта (сессионное, на диск не пишется).
#[derive(Default)]
pub struct BgPanelDebug {
    /// Показать бар/журнал/подсветку нод и значения пинов.
    pub open: bool,
    /// Выбранный инстанс графа (сущность); None/исчез — первый из снапшота.
    pub entity: Option<u64>,
}

/// Состояние панели (живёт в EditorSession — переживает кадры).
#[derive(Default)]
pub struct PanelState {
    /// Живой граф редактора (копия нод + позиции).
    pub snarl: Snarl<BgNode>,
    /// Какой ассет загружен (rel-путь; пустая строка — новый несохранённый).
    pub loaded: Option<String>,
    /// Имя из ассета (заголовок/имя файла при первом сохранении).
    pub name: String,
    /// Период тика Frame-графа, сек (0 — каждый кадр).
    pub tick_interval: f32,
    /// Дистанция до камеры и период тика за ней; 0 — LOD выключен.
    pub lod_distance: f32,
    pub lod_interval: f32,
    /// Переменные графа (вне snarl — редактируются в шапке).
    pub vars: Vec<BgVar>,
    pub component_fields: BTreeMap<String, BgComponentField>,
    publish_requested: bool,
    rename_error: Option<String>,
    /// Сигнатура «вызова как функции» (вне snarl — редактируется в шапке;
    /// имя порта = имя переменной графа).
    pub sig: GraphSignature,
    /// Кеш сигнатур «Вызвать граф» этой сессии: путь → полный список
    /// портов вызываемого .geb (None — нет/пусто/не загрузился).
    /// Инвалидация — смена ассета (load_from).
    pub sig_cache: std::collections::HashMap<String, Option<GraphSignature>>,
    /// Показать ошибки компиляции.
    pub errors_open: bool,
    /// Оверлей отладчика (бар, журнал, подсветка нод/пинов).
    pub debug: BgPanelDebug,
    /// Кэш min/max-огибающих waveform (по ключу буфера и поколению
    /// библиотеки — пересчёт только на реимпорте).
    pub wave_cache: crate::waveform::WaveCache,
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
            .and_then(|t| crate::behavior_graph::load_geb_str(&t).map_err(|e| e.to_string()))
        {
            Ok(g) => self.load_from(g, rel),
            Err(e) => {
                log::warn!("визуальный скрипт «{rel}»: {e}");
                self.loaded = Some(rel.to_string());
            }
        }
    }

    /// Новый пустой граф (редактирование без ассета).
    pub fn ensure_blank(&mut self) {
        if self.loaded.is_some() {
            return;
        }
        self.load_from(BehaviorGraph::new("Новый скрипт"), "");
    }

    fn load_from(&mut self, g: BehaviorGraph, rel: &str) {
        self.snarl = Snarl::new();
        for n in &g.nodes {
            self.snarl
                .insert_node(egui::Pos2::new(n.pos[0], n.pos[1]), n.clone());
        }
        for e in &g.edges {
            let from = match g.nodes.iter().position(|n| n.id == e.from_node) {
                Some(i) => OutPinId {
                    node: egui_snarl::NodeId(i),
                    output: e.from_port as usize,
                },
                None => continue,
            };
            let to = match g.nodes.iter().position(|n| n.id == e.to_node) {
                Some(i) => InPinId {
                    node: egui_snarl::NodeId(i),
                    input: e.to_port as usize,
                },
                None => continue,
            };
            self.snarl.connect(from, to);
        }
        self.name = g.name.clone();
        self.tick_interval = graphon_behavior::normalize_tick_interval(g.tick_interval);
        self.lod_distance = g.lod_distance;
        self.lod_interval = graphon_behavior::normalize_tick_interval(g.lod_interval);
        self.vars = g.vars.clone();
        self.component_fields = g.component_fields.clone();
        self.publish_requested = false;
        self.rename_error = None;
        self.sig = g.signature();
        self.sig_cache.clear();
        self.loaded = Some(rel.to_string());
    }

    /// Модель из snarl (id ноды = бизнес-id в ноде; рёбра — wires).
    pub fn model(&self) -> BehaviorGraph {
        let mut nodes: Vec<BgNode> = Vec::new();
        for (pos, n) in self.snarl.nodes_pos() {
            let mut node = n.clone();
            node.pos = [pos.x, pos.y];
            nodes.push(node);
        }
        let mut edges: Vec<BgEdge> = Vec::new();
        for (from, to) in self.snarl.wires() {
            edges.push(BgEdge {
                from_node: node_id(&self.snarl, from.node),
                from_port: from.output as u32,
                to_node: node_id(&self.snarl, to.node),
                to_port: to.input as u32,
            });
        }
        edges.sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
        BehaviorGraph {
            version: BG_VERSION,
            name: self.name.clone(),
            tick_interval: graphon_behavior::normalize_tick_interval(self.tick_interval),
            lod_distance: self.lod_distance.max(0.0),
            lod_interval: graphon_behavior::normalize_tick_interval(self.lod_interval),
            vars: self.vars.clone(),
            component_fields: self.component_fields.clone(),
            inputs: self.sig.inputs.clone(),
            outputs: self.sig.outputs.clone(),
            nodes,
            edges,
        }
    }

    /// Commit once on focus loss, not once per keystroke. Old override keys and
    /// variable nodes then follow one semantic rename, including a rename back.
    fn rename_var(&mut self, index: usize, new_name: &str) -> Result<bool, String> {
        let new_name = new_name.trim();
        let old = &self.vars[index].name;
        if old == new_name {
            return Ok(false);
        }
        if new_name.is_empty()
            || self.vars.iter().any(|v| v.name == new_name)
            || self
                .component_fields
                .iter()
                .any(|(name, f)| name != old && f.formerly.iter().any(|n| n == new_name))
            || self
                .sig
                .inputs
                .iter()
                .chain(&self.sig.outputs)
                .any(|p| p.name == new_name)
        {
            return Err("Имя пусто или уже используется".into());
        }
        let old = std::mem::replace(&mut self.vars[index].name, new_name.to_owned());
        if let Some(mut field) = self.component_fields.remove(&old) {
            field.formerly.retain(|n| n != new_name);
            if !old.trim().is_empty() {
                field.formerly.push(old.clone());
            }
            self.component_fields.insert(new_name.to_owned(), field);
        }
        for port in self.sig.inputs.iter_mut().chain(&mut self.sig.outputs) {
            if port.name == old {
                port.name = new_name.to_owned();
            }
        }
        let registry = bg_registry();
        for node in self.snarl.nodes_mut() {
            let Some(def) = registry.get(&node.kind) else {
                continue;
            };
            for spec in def.params().iter().filter(|s| {
                s.options
                    .and_then(graphon_behavior::BgParamOptions::graph_var_type)
                    .is_some()
            }) {
                if let Some(BgParamValue::Str(name)) = node.params.get_mut(spec.name) {
                    if *name == old {
                        *name = new_name.to_owned();
                    }
                }
            }
        }
        Ok(true)
    }

    fn remove_var(&mut self, index: usize) {
        let removed = self.vars.remove(index);
        self.component_fields.remove(&removed.name);
    }

    /// Результат компиляции (вкладка «Ошибки»); резолвер даёт сигнатуры
    /// вызываемых графов (пины «Вызвать граф»): мир — из ассетов, тесты —
    /// заглушка [`NoSignatures`].
    pub fn diagnostics(&self, res: &mut dyn BgSignatureResolver) -> Result<String, String> {
        let graph = self.model();
        graph.validate_component_fields()?;
        graph
            .compile_with(&bg_registry(), res)
            .map(|_| "компиляция ок".to_string())
            .map_err(|e| e.to_string())
    }

    /// Записать .geb на диск (каноническая форма) и обновить мировую копию.
    pub fn save(&self, world: &mut World) -> Result<String, String> {
        let g = self.model();
        let text = g.to_geb_string().map_err(|e| e.to_string())?;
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
                format!("behaviors/{safe}.geb")
            }
        };
        let path = crate::gltf::resolve_asset_path(&rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("каталог: {e}"))?;
        }
        std::fs::write(&path, &text).map_err(|e| format!("запись: {e}"))?;
        world.load_behavior_graph(&rel)?;
        Ok(rel)
    }
}

fn node_id(snarl: &Snarl<BgNode>, idx: egui_snarl::NodeId) -> u64 {
    snarl.get_node(idx).map(|n| n.id).unwrap_or(0)
}

/// Цвет пина по типу (exec — красный, данные — по сорту значения).
/// Палитра общая с шейдер-графом — theme::PIN_*.
fn pin_color(t: BgType) -> egui::Color32 {
    match t {
        BgType::Exec => crate::theme::PIN_EXEC,
        BgType::F32 => crate::theme::PIN_SCALAR,
        BgType::Bool => crate::theme::PIN_BOOL,
        BgType::Vec3 => crate::theme::PIN_VEC3,
        BgType::Entity => crate::theme::PIN_ENTITY,
        // Строка — серо-голубой отличительный (новый цвет в тему не вводим).
        BgType::Str => crate::theme::PIN_BOOLV,
    }
}

fn pin_info(t: BgType) -> PinInfo {
    use crate::theme::typed_wire::WireDataClass as Class;
    let class = match t {
        BgType::Exec => Class::Exec,
        BgType::F32 => Class::Float,
        BgType::Bool => Class::Bool,
        BgType::Vec3 => Class::Vec3,
        BgType::Entity => Class::Entity,
        BgType::Str => Class::String,
    };
    PinInfo::circle()
        .with_fill(pin_color(t))
        .with_wire_width_scale(class.width_scale())
}

/// Единственная особая виджет-каста панели: звуковые ноды с
/// waveform-тримом (декодированный PCM и прослушка живут в app, не в ядре).
const WAVE_TRIM_KINDS: [&str; 2] = ["play-sound", "play-sound-loop"];

/// События структурных правок из колбэков вьюера.
#[derive(Default)]
struct Events {
    changed: bool,
}

/// Вьюер snarl: пины из портовой таблицы, палитра в контекстном меню.
struct GraphViewer<'a> {
    vars: &'a [BgVar],
    events: &'a mut Events,
    /// Ключи библиотеки звука на кадр (комбо звуковых нод, 37b).
    buffers: Vec<String>,
    /// Имена шин микшера проекта (комбо «шина» звуковых нод; пустой
    /// список — только «Мастер»).
    buses: Vec<String>,
    /// Имена действий активной карты ввода (комбо OnKey/IsAction/
    /// ActionPressed) и осей (комбо AxisInput). Пусто — карта не
    /// назначена: комбо вырождается в свободный ввод.
    actions: Vec<String>,
    axes: Vec<String>,
    /// Теги словаря проекта (комбо HasTag/FindByTag/Chase). Закрытый
    /// реестр: свободного ввода нет, значение вне словаря показывается
    /// комбо как есть (старый .geb/чужая сцена).
    tags: Vec<String>,
    /// Tool-пути из базы ассетов (комбо тел нод): .geb-графы, меши
    /// (gltf/glb/gem), машины .geam, NLA .genla. Procedural:* и свежий
    /// импорт, которого ещё нет в базе, — свободным вводом комбо.
    graphs: Vec<String>,
    meshes: Vec<String>,
    machines: Vec<String>,
    nlas: Vec<String>,
    /// Библиотека звука мира (Arc — тот же экземпляр, что у мира):
    /// waveform-трим в теле нод читает декодированный PCM.
    audio: std::sync::Arc<graphon_audio::buffer::AudioLibrary>,
    /// Кэш min/max-огибающих waveform (переживает кадры, в стейте панели).
    wave_cache: &'a mut crate::waveform::WaveCache,
    /// Запросы превью трим-региона (кнопка ▶ в теле ноды): app дренит
    /// в AudioSystem::toggle_preview_region.
    preview_req: &'a mut Vec<(String, f32, f32)>,
    /// Снапшот трассировки отладчика на кадр (None — оверлей выключен).
    debug: Option<&'a crate::behavior_graph::BgDebugSnapshot>,
    /// Отладчик behavior-графов: сессионные определения (точки остановки/
    /// watch) и активная закладка остановки. Панель правит их напрямую;
    /// мир читает на тик (World::behavior_debug).
    bdbg: &'a mut crate::behavior_debug::BgDebugState,
    /// uid открытого графа (0 — нет ассета/не сохранён).
    graph_uid: u64,
    /// Сигнатуры «Вызвать граф» на кадр (клон кеша панели): путь → полный
    /// список портов вызываемого .geb (None — статические слоты).
    sigs: std::collections::HashMap<String, Option<GraphSignature>>,
    /// Предпочтённый инстанс (сущность); None/исчез — первый из снапшота.
    debug_entity: Option<u64>,
    /// Сдвиг вьюпорта холста с прошлого кадра: трансформ снarla хранится в
    /// экранных координатах — без компенсации ноды оставались бы на месте
    /// экрана при переносе окна (см. shader_graph_panel::snarl_viewport_shift).
    viewport_shift: egui::Vec2,
}

impl GraphViewer<'_> {
    /// Сигнатура ноды «Вызвать граф» (резолвнутая, полные порты); None —
    /// не run-graph/путь не резолвится/у вызываемого графа сигнатуры нет.
    fn sig_of(&self, node: &BgNode) -> Option<&GraphSignature> {
        if node.kind != "run-graph" {
            return None;
        }
        self.sigs
            .get(node.param_str_or("path", ""))
            .and_then(|s| s.as_ref())
    }

    /// (имя, тип) порта: сигнатурная нода — из сигнатуры вызываемого
    /// .geb, остальные — из статических таблиц дефа реестра. None —
    /// порта нет (коннекты в него запрещены).
    fn port_of(
        &self,
        snarl: &Snarl<BgNode>,
        idx: egui_snarl::NodeId,
        port: u32,
        out: bool,
    ) -> Option<(String, BgType)> {
        let n = snarl.get_node(idx)?;
        if let Some(sig) = self.sig_of(n) {
            let list = if out { &sig.outputs } else { &sig.inputs };
            return list.get(port as usize).map(|p| (p.name.clone(), p.ty));
        }
        let def = bg_registry().get(&n.kind)?;
        let table: &[BgPort] = if out { def.outputs() } else { def.inputs() };
        table.get(port as usize).map(|p| (p.name.to_string(), p.ty))
    }

    /// Тело звуковых нод: буфер/шина по спекам + waveform-трим по
    /// декодированному PCM (Symphonia/hound декодят на импорте) и
    /// прослушка региона. Нет ассета в библиотеке — только поля спек.
    fn show_body_wave(&mut self, node: &mut BgNode, ui: &mut egui::Ui) -> bool {
        let mut changed = self.show_body_generic(node, ui, &["trim_start", "trim_end"]);
        let buffer = node.param_str("buffer").to_string();
        let asset = self.audio.id_of(&buffer).map(|i| self.audio.asset(i));
        let env = self.wave_cache.get(&self.audio, &buffer);
        let (Some(asset), Some(env)) = (asset, env) else {
            return changed;
        };
        let mut t = (
            node.param_f32("trim_start", 0.0),
            node.param_f32("trim_end", 0.0),
        );
        let t0 = t;
        if crate::waveform::trim_strip(ui, ("bg_wave", node.id), asset, &env, &mut t) {
            changed = true; // драг ручки: схлопнется в undo
        }
        let dur = asset.duration_secs();
        ui.horizontal(|ui| {
            if ui
                .button("▶")
                .on_hover_text("Прослушать трим-регион")
                .clicked()
            {
                self.preview_req.push((buffer.clone(), t.0, t.1));
            }
            ui.label("нач");
            if ui
                .add(
                    egui::DragValue::new(&mut t.0)
                        .speed(0.02)
                        .range(0.0..=dur.max(0.0))
                        .suffix(" с"),
                )
                .changed()
            {
                changed = true;
            }
            ui.label("кон");
            if ui
                .add(
                    egui::DragValue::new(&mut t.1)
                        .speed(0.02)
                        .range(0.0..=dur.max(0.0))
                        .suffix(" с"),
                )
                .changed()
            {
                changed = true;
            }
        });
        if t != t0 {
            node.params
                .insert("trim_start".to_string(), BgParamValue::F32(t.0));
            node.params
                .insert("trim_end".to_string(), BgParamValue::F32(t.1));
        }
        changed
    }

    /// Выбранный инстанс трассировки (предпочтение → первый).
    fn debug_instance(&self) -> Option<&crate::behavior_graph::BgInstanceSnapshot> {
        let s = self.debug?;
        s.instances
            .iter()
            .find(|i| Some(i.entity) == self.debug_entity)
            .or(s.instances.first())
    }

    /// Значение пина из трассировки (None — не вычислялось/оверлей off).
    fn debug_pin_value(
        &self,
        node: u64,
        is_input: bool,
        port: u8,
    ) -> Option<&crate::behavior_graph::BgValue> {
        self.debug_instance()?
            .pin_values
            .get(&(node, is_input, port))
    }

    /// Свежесть исполнения ноды 0..=1 (1 — текущий тик; на паузе play_time
    /// заморожен — последний тик не гаснет, это и нужно для инспекции).
    fn exec_freshness(&self, node: u64) -> f32 {
        let (Some(s), Some(inst)) = (self.debug, self.debug_instance()) else {
            return 0.0;
        };
        let Some(fired) = inst.fired.get(&node) else {
            return 0.0;
        };
        let age = (s.play_time - fired.at).max(0.0);
        (1.0 - age / 0.75).clamp(0.0, 1.0)
    }
}

impl<'a> SnarlViewer<BgNode> for GraphViewer<'a> {
    fn current_transform(
        &mut self,
        to_global: &mut egui::emath::TSTransform,
        _snarl: &mut Snarl<BgNode>,
    ) {
        to_global.translation += self.viewport_shift;
    }

    fn title(&mut self, node: &BgNode) -> String {
        // Титул из реестра: деф уточняет параметрами («Есть тег "orc"+»).
        bg_registry()
            .get(&node.kind)
            .map_or_else(|| node.kind.clone(), |d| d.title_of(node))
    }

    fn inputs(&mut self, node: &BgNode) -> usize {
        if let Some(sig) = self.sig_of(node) {
            return sig.inputs.len();
        }
        bg_registry()
            .get(&node.kind)
            .map_or(0, |d| d.inputs().len())
    }

    fn outputs(&mut self, node: &BgNode) -> usize {
        if let Some(sig) = self.sig_of(node) {
            return sig.outputs.len();
        }
        bg_registry()
            .get(&node.kind)
            .map_or(0, |d| d.outputs().len())
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<BgNode>,
    ) -> impl SnarlPin + 'static {
        let (name, ty) = self
            .port_of(snarl, pin.id.node, pin.id.input as u32, false)
            .unwrap_or(("?".to_string(), BgType::F32));
        ui.label(egui::RichText::new(name).small());
        if ty != BgType::Exec {
            if let Some(v) = snarl
                .get_node(pin.id.node)
                .and_then(|n| self.debug_pin_value(n.id, true, pin.id.input as u8))
            {
                ui.label(
                    egui::RichText::new(format!("= {}", crate::behavior_graph::format_bg_value(v)))
                        .small()
                        .weak(),
                );
            }
        }
        pin_info(ty)
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<BgNode>,
    ) -> impl SnarlPin + 'static {
        let (name, ty) = self
            .port_of(snarl, pin.id.node, pin.id.output as u32, true)
            .unwrap_or(("?".to_string(), BgType::F32));
        crate::shader_graph_panel::pin_label(ui, &name);
        if ty != BgType::Exec {
            if let Some(v) = snarl
                .get_node(pin.id.node)
                .and_then(|n| self.debug_pin_value(n.id, false, pin.id.output as u8))
            {
                ui.label(
                    egui::RichText::new(format!("= {}", crate::behavior_graph::format_bg_value(v)))
                        .small()
                        .weak(),
                );
            }
        }
        pin_info(ty)
    }

    // Оверлей отладчика: исполненные недавно ноды обводятся зелёным,
    // альфа/толщина — свежесть exec (см. exec_freshness).
    fn node_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<BgNode>,
    ) -> egui::Frame {
        // Точка остановки: жёлтая рамка (поверх/вместо свежести exec).
        let has_bp = snarl.get_node(node).map_or(false, |n| {
            self.bdbg
                .breakpoints_of(self.graph_uid)
                .iter()
                .any(|b| b.node == n.id)
        });
        if has_bp {
            return default.stroke(egui::Stroke::new(
                2.0,
                egui::Color32::from_rgb(0xF5, 0xC5, 0x42),
            ));
        }
        let fresh = snarl
            .get_node(node)
            .map(|n| self.exec_freshness(n.id))
            .unwrap_or(0.0);
        if fresh <= f32::EPSILON {
            return default;
        }
        let c = crate::theme::BG_DEBUG_EXEC;
        default
            .stroke(egui::Stroke::new(
                1.0 + fresh,
                egui::Color32::from_rgba_unmultiplied(
                    c.r(),
                    c.g(),
                    c.b(),
                    (40.0 + fresh * 180.0) as u8,
                ),
            ))
            .fill(egui::Color32::from_rgba_unmultiplied(
                c.r(),
                c.g(),
                c.b(),
                (fresh * 26.0) as u8,
            ))
    }

    fn has_body(&mut self, node: &BgNode) -> bool {
        WAVE_TRIM_KINDS.contains(&node.kind.as_str())
            || bg_registry()
                .get(&node.kind)
                .map_or(false, |d| d.params().iter().any(|s| !s.name.contains('.')))
    }

    fn show_body(
        &mut self,
        node_id: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<BgNode>,
    ) {
        let Some(node) = snarl.get_node_mut(node_id) else {
            return;
        };
        // Тела из спек реестра: новая нода получает тело сама. Особая
        // категория одна — звук с waveform-тримом (PCM/плеер живут в app).
        let changed = if WAVE_TRIM_KINDS.contains(&node.kind.as_str()) {
            self.show_body_wave(node, ui)
        } else {
            self.show_body_generic(node, ui, &[])
        };
        if changed {
            self.events.changed = true;
        }
    }

    /// Валидация коннекта: строгая типизация (exec только в exec, данные —
    /// своего сорта), порты — сигнатурные или статические (см.
    /// [`Self::port_of`]). Data-вход один — прежнее ребро вытесняется;
    /// exec-вход принимает несколько (порядок исполнения — канонический).
    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<BgNode>) {
        let Some((_, want)) = self.port_of(snarl, to.id.node, to.id.input as u32, false) else {
            return;
        };
        let Some((_, got)) = self.port_of(snarl, from.id.node, from.id.output as u32, true) else {
            return;
        };
        if got != want {
            return;
        }
        if want != BgType::Exec {
            // Data-вход — одно ребро: старые вытесняются.
            let old: Vec<OutPinId> = to.remotes.iter().copied().collect();
            for r in old {
                snarl.disconnect(r, to.id);
            }
        }
        snarl.connect(from.id, to.id);
        self.events.changed = true;
    }

    fn disconnect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<BgNode>) {
        snarl.disconnect(from.id, to.id);
        self.events.changed = true;
    }

    /// Палитра нод: правый клик по фону, категории.
    /// Палитра из реестра: категории ядра ([`BgNodeCategory::ALL`]),
    /// внутри — все зарегистрированные виды. Новая нода (деф + регистрация
    /// в реестре) появляется в палитре сама — правок панели не нужно.
    fn show_graph_menu(&mut self, pos: egui::Pos2, ui: &mut egui::Ui, snarl: &mut Snarl<BgNode>) {
        ui.set_min_width(150.0);
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = snarl.nodes().map(|n| n.id).max().unwrap_or(0) + 1;
        let mut spawn: Option<String> = None;
        let registry = bg_registry();
        for category in BgNodeCategory::ALL {
            ui.menu_button(category.label(), |ui| {
                for def in registry.by_category(category) {
                    if ui.button(def.title()).clicked() {
                        spawn = Some(def.kind_id().to_string());
                    }
                }
            });
        }
        if let Some(kind_id) = spawn {
            let node = registry
                .get(&kind_id)
                .map(|d| d.default_node(next_id, [pos.x, pos.y]))
                .unwrap_or_else(|| BgNode {
                    id: next_id,
                    pos: [pos.x, pos.y],
                    kind: kind_id,
                    params: Default::default(),
                });
            snarl.insert_node(pos, node);
            self.events.changed = true;
        }
    }

    fn has_node_menu(&mut self, _node: &BgNode) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<BgNode>,
    ) {
        let Some(n) = snarl.get_node(node) else {
            return;
        };
        let uid = self.graph_uid;
        let has_bp = self.bdbg.breakpoints_of(uid).iter().any(|b| b.node == n.id);
        if ui
            .button(if has_bp {
                "⛔ Снять точку остановки"
            } else {
                "⛔ Точка остановки"
            })
            .clicked()
        {
            self.bdbg.toggle_breakpoint(uid, n.id);
            ui.close();
        }
        if has_bp {
            ui.separator();
            // Условие точки остановки: переменная + значение. Пусто —
            // безусловная.
            let mut var = self
                .bdbg
                .breakpoints_of(uid)
                .into_iter()
                .find(|b| b.node == n.id)
                .map(|b| b.var)
                .unwrap_or_default();
            if ui.text_edit_singleline(&mut var).changed() {
                let value = self
                    .bdbg
                    .breakpoints_of(uid)
                    .into_iter()
                    .find(|b| b.node == n.id)
                    .map(|b| b.value)
                    .unwrap_or(crate::behavior_graph::BgValue::F32(0.0));
                self.bdbg.set_breakpoint_condition(uid, n.id, &var, value);
            }
        }
        if ui.button("Удалить").clicked() {
            ui.close();
            snarl.remove_node(node);
            self.events.changed = true;
        }
    }
}

/// Резолвер панели поверх кеша сессии (заполнен выше из мира): диагностика
/// считается каждый кадр, пока открыта вкладка «Ошибки» — из кеша, без
/// обращений к диску.
struct CacheSigs<'a> {
    cache: &'a std::collections::HashMap<String, Option<GraphSignature>>,
}

impl BgSignatureResolver for CacheSigs<'_> {
    fn graph_signature(&mut self, path: &str) -> Option<GraphSignature> {
        self.cache.get(path).cloned().flatten()
    }
}

/// Показ окна из плавающей секции (этап 29): ветка дока рисуется в
/// док-блоке ([`docked_ui`]), здесь — только плавающий режим.
pub fn show(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &crate::input_map::InputBindings,
) {
    if !(session.behavior_editor_open && !session.behavior_editor_docked) {
        return;
    }
    show_core(ui, world, session, input, false);
}

/// Ветка дока из док-блока (этап 29): нижний док с холстом snarl.
/// None — не прикреплён (или закрыт) и здесь не рисуется.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &crate::input_map::InputBindings,
) -> Option<egui::Rect> {
    if !(session.behavior_editor_open && session.behavior_editor_docked) {
        return None;
    }
    show_core(ui, world, session, input, true)
}

/// Общее ядро: пре-логика загрузки, контейнер (док/окно), пост-логика
/// сохранения и undo. Возвращает прямоугольник панели в доке (для пина
/// открепления).
fn show_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &crate::input_map::InputBindings,
    docked: bool,
) -> Option<egui::Rect> {
    let Some(rel) = session.behavior_editing.clone() else {
        session.behavior_editor_open = false;
        return None;
    };
    if rel.is_empty() {
        session.behavior_panel.ensure_blank();
    } else {
        session.behavior_panel.ensure_loaded(&rel);
    }
    // Заголовок/прямоугольник окна (39e) — ДО заёма panel.
    let float_title = (!docked).then(|| {
        format!(
            "{} — {}",
            crate::editor::WIN_BEHAVIOR,
            session.behavior_panel.name
        )
    });
    let saved = float_title
        .as_deref()
        .and_then(|t| session.float_rects.get(t).copied());
    let routing = session.wire_presentation();
    let panel = &mut session.behavior_panel;

    let mut open = session.behavior_editor_open;
    // Снимок «до» кадра — на случай структурной правки в нём.
    let before = panel.model().to_geb_string().ok();
    let mut changed = false;
    // «Упорядочить» в этом кадре: отдельный undo-шаг без слияния с драгом.
    let mut arranged = false;
    let mut save_requested = false;
    // Захват прямоугольника — отложенный (panel держит заём session).
    let mut captured: Option<(String, egui::Rect)> = None;

    let buffers = collect_buffer_keys(world);
    // uid открытого графа — снапшот трассировки ищет инстансы по нему.
    let debug_uid = world.asset_db.entry_of_rel(&rel).map(|e| e.uid);
    // Действия/оси активной карты ввода — для комбо нод ввода.
    let map = input.effective_map();
    let actions: Vec<String> = map.actions.iter().map(|a| a.name.clone()).collect();
    let axes: Vec<String> = map.axes.iter().map(|a| a.name.clone()).collect();
    // Шины микшера проекта — для комбо «шина» звуковых нод.
    let buses: Vec<String> = world
        .project
        .audio
        .buses
        .iter()
        .map(|b| b.name.clone())
        .collect();
    // Теги словаря проекта — комбо HasTag/FindByTag/Chase.
    let tags: Vec<String> = world.project.tags.clone();
    // Tool-пути (комбо тел нод): один проход по базе ассетов.
    let (graphs, meshes, machines, nlas) = asset_path_lists(world);
    let audio = std::sync::Arc::clone(&world.audio_buffers);
    let mut preview_req: Vec<(String, f32, f32)> = Vec::new();
    let dock_rect = if docked {
        crate::editor::docked_window_ui(&BEHAVIOR_SPEC, ui, true, true, |ui| {
            body_ui(
                ui,
                panel,
                world,
                routing,
                debug_uid,
                &mut changed,
                &mut arranged,
                &mut save_requested,
                buffers.clone(),
                buses.clone(),
                actions.clone(),
                axes.clone(),
                tags.clone(),
                graphs.clone(),
                meshes.clone(),
                machines.clone(),
                nlas.clone(),
                audio.clone(),
                &mut preview_req,
            )
        })
    } else {
        let title = float_title.clone().expect("проверено выше");
        let out = crate::editor::floating_window_ui(
            &BEHAVIOR_SPEC,
            ui,
            open,
            false,
            title.clone(),
            saved,
            |ui| {
                body_ui(
                    ui,
                    panel,
                    world,
                    routing,
                    debug_uid,
                    &mut changed,
                    &mut arranged,
                    &mut save_requested,
                    buffers.clone(),
                    buses.clone(),
                    actions.clone(),
                    axes.clone(),
                    tags.clone(),
                    graphs.clone(),
                    meshes.clone(),
                    machines.clone(),
                    nlas.clone(),
                    audio.clone(),
                    &mut preview_req,
                )
            },
        );
        if let Some(rect) = out.persist_rect {
            captured = Some((title, rect));
        }
        open = out.open;
        if out.pin_dock_clicked {
            session.behavior_editor_docked = true;
        }
        out.shown
    };

    session.behavior_editor_open = open;
    // Тосты собираем текстом, пока panel держит заём session (add_toast
    // мутирует session — конфликт заимствований), и публикуем позже.
    let mut toast: Option<(crate::toast::Kind, String)> = None;
    if save_requested {
        match panel.save(world) {
            Ok(saved) => {
                log::info!("визуальный скрипт сохранён: {saved}");
                session.behavior_editing = Some(saved.clone());
                toast = Some((
                    crate::toast::Kind::Success,
                    format!("Скрипт сохранён: {saved}"),
                ));
            }
            Err(e) => {
                log::warn!("сохранение скрипта: {e}");
                toast = Some((
                    crate::toast::Kind::Error,
                    format!("Сохранение не удалось: {e}"),
                ));
            }
        }
    }
    if std::mem::take(&mut panel.publish_requested) {
        let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
        match publish_descriptor(root, &rel, &panel.model()) {
            Ok(path) => {
                session.gameplay_schemas = None;
                toast = Some((
                    crate::toast::Kind::Success,
                    format!("Компонент создан: {path}"),
                ));
            }
            Err(error) => toast = Some((crate::toast::Kind::Error, error)),
        }
    }
    if let Some((before, after)) = (changed && open)
        .then(|| before.zip(panel.model().to_geb_string().ok()))
        .flatten()
    {
        if before != after {
            if arranged {
                session.push_behavior_graph_step(rel.clone(), before, after);
            } else {
                session.push_behavior_graph(rel.clone(), before, after);
            }
        }
    }
    // Запросы превью трим-региона из тел нод — в очередь сессии (app
    // дренит её в AudioSystem рядом с браузерными).
    session.behavior_sound_preview.extend(preview_req);
    if let Some((kind, text)) = toast {
        // Флаш после последнего использования panel (заём session) —
        // add_toast мутирует session.
        session.add_toast(kind, text);
    }
    if let Some((t, r)) = captured {
        session.capture_float_rect(&t, r);
    }
    dock_rect
}

/// Explicit create, never a save hook. Compare the disk graph first: an
/// inspector descriptor must describe the graph the player will actually load.
fn publish_descriptor(
    root: &std::path::Path,
    rel: &str,
    edited: &BehaviorGraph,
) -> Result<String, String> {
    use crate::asset_ids::{checked_index_path, ensure_uid, read_meta, MetaKind};
    use crate::scene::{GameplaySchema, GameplaySchemaRegistry, GesRef};
    use std::{fs, io::Write};
    let checked = |p: &str| {
        checked_index_path(root, p).ok_or_else(|| format!("Недопустимый путь ассета: {p}"))
    };
    let rel = rel.strip_prefix("assets/").unwrap_or(rel);
    let source = checked(rel)?;
    if source.extension().and_then(|v| v.to_str()) != Some("geb") {
        return Err("Сначала сохраните граф .geb".into());
    }
    let text = fs::read_to_string(&source).map_err(|e| e.to_string())?;
    let disk = crate::behavior_graph::load_geb_str(&text)?;
    if disk.to_geb_string().map_err(|e| e.to_string())?
        != edited.to_geb_string().map_err(|e| e.to_string())?
    {
        return Err("Сначала сохраните изменения графа (Ctrl+S)".into());
    }
    checked(&format!("{rel}.meta"))?;
    let meta = read_meta(&source)
        .filter(|m| m.uid != 0 && m.kind.is_none_or(|k| k == MetaKind::BehaviorGraph))
        .ok_or("У графа нет стабильного UID. Сохраните граф перед созданием компонента.")?;
    let name = source
        .file_stem()
        .and_then(|v| v.to_str())
        .ok_or("Нет имени файла графа")?;
    let schema = GameplaySchema::from_behavior_graph(
        name,
        GesRef {
            uid: meta.uid,
            path: rel.to_owned(),
        },
        &disk,
    )?;
    let serialized = schema.to_gcs_string()?;
    let dir = checked("gameplay_components")?;
    let output = format!("gameplay_components/{name}.gcs");
    let path = checked(&output)?;
    let sidecar = checked(&format!("{output}.meta"))?;
    if sidecar.exists()
        || path.exists()
        || GameplaySchemaRegistry::load_dir(&dir)?
            .schemas
            .contains_key(name)
    {
        return Err(format!(
            "Компонент «{name}» уже существует; ничего не перезаписано"
        ));
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut out = fs::File::create_new(&path).map_err(|e| e.to_string())?;
    let write = out
        .write_all(serialized.as_bytes())
        .and_then(|()| out.sync_all());
    drop(out);
    if let Err(e) = write {
        let _ = fs::remove_file(&path);
        return Err(e.to_string());
    }
    if ensure_uid(&path, MetaKind::GameplaySchema).is_none() {
        let _ = fs::remove_file(&path);
        return Err(format!("Не удалось создать UID: {output}"));
    }
    Ok(output)
}

fn bound_ui(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<f32>,
    default: f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    let mut enabled = value.is_some();
    let mut changed = ui.checkbox(&mut enabled, label).changed();
    if changed {
        *value = enabled.then_some(default);
    }
    if let Some(v) = value {
        changed |= ui
            .add(egui::DragValue::new(v).speed(0.05).range(range))
            .changed();
    }
    changed
}

/// Тело редактора — общее для дока и плавающего окна (этап 29).
fn body_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    world: &mut World,
    routing: crate::editor_settings::WirePresentation,
    debug_uid: Option<u64>,
    changed: &mut bool,
    arranged: &mut bool,
    save_requested: &mut bool,
    buffers: Vec<String>,
    buses: Vec<String>,
    actions: Vec<String>,
    axes: Vec<String>,
    tags: Vec<String>,
    graphs: Vec<String>,
    meshes: Vec<String>,
    machines: Vec<String>,
    nlas: Vec<String>,
    audio: std::sync::Arc<graphon_audio::buffer::AudioLibrary>,
    preview_req: &mut Vec<(String, f32, f32)>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Имя:");
        if ui.text_edit_singleline(&mut panel.name).changed() {
            *changed = true;
        }
        ui.separator();
        if ui.button("Сохранить (Ctrl+S)").clicked() {
            *save_requested = true;
        }
        if ui
            .add_enabled(
                panel.loaded.as_deref().is_some_and(|p| !p.is_empty()),
                egui::Button::new("Создать .gcs"),
            )
            .on_hover_text(
                "Создать компонент из сохранённого графа. Существующий .gcs не перезаписывается.",
            )
            .clicked()
        {
            panel.publish_requested = true;
        }
        crate::content_browser::reveal_graph_button(ui, panel.loaded.as_deref());
        // Выделенные ноды snarl (box-select/shift-клик) — при ≥2 «Упорядочить»
        // раскладывает только их. Хоткей обрабатывается на холсте ниже.
        let selected =
            egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("behavior_graph"), ui.ctx());
        let sel_count = selected.len();
        if ui
            .button("Упорядочить")
            .on_hover_text(if sel_count >= 2 {
                format!(
                    "Автоматически разложить выделенные ноды ({sel_count}) по слоям (Ctrl+Shift+A)"
                )
            } else {
                "Автоматически разложить ноды по слоям (слева направо, Ctrl+Shift+A)".to_owned()
            })
            .clicked()
        {
            let subset =
                (sel_count >= 2).then(|| selected.iter().map(|id| id.0).collect::<Vec<usize>>());
            arrange_panel(panel, ui, subset);
            *changed = true;
            *arranged = true;
        }
        ui.toggle_value(&mut panel.errors_open, "Ошибки");
        ui.toggle_value(&mut panel.debug.open, "🐞 Отладка")
            .on_hover_text(
                "Оверлей отладчика: трассировка узлов, значения пинов, журнал исполнения",
            );
    });
    // Период тика (AI-LOD): 0 — каждый кадр; N — Frame-граф тикается раз
    // в N секунд, пропущенные кадры копят dt и события шины.
    ui.horizontal(|ui| {
        ui.label("Тик:");
        let mut interval = panel.tick_interval;
        let resp = ui
            .add(
                egui::DragValue::new(&mut interval)
                    .speed(0.05)
                    .range(0.0..=graphon_behavior::BG_MAX_TICK_INTERVAL)
                    .suffix(" с"),
            )
            .on_hover_text(
                "0 — каждый кадр; N — раз в N секунд (Frame-графы). \
                 Пропущенные события копятся до тика; fixed-графы не троттлятся",
            );
        if resp.changed() {
            panel.tick_interval = interval.max(0.0);
            *changed = true;
        }
        if panel.tick_interval <= 0.0 {
            ui.weak("каждый кадр");
        }
        ui.separator();
        ui.label("LOD даль:");
        let mut lod_distance = panel.lod_distance;
        if ui
            .add(
                egui::DragValue::new(&mut lod_distance)
                    .speed(1.0)
                    .range(0.0..=100_000.0)
                    .suffix(" м"),
            )
            .on_hover_text("0 — дистанционный LOD выключен; дальше этой дистанции до активной камеры используется «LOD тик»")
            .changed()
        {
            panel.lod_distance = lod_distance.max(0.0);
            *changed = true;
        }
        ui.label("LOD тик:");
        let mut lod_interval = panel.lod_interval;
        if ui
            .add(
                egui::DragValue::new(&mut lod_interval)
                    .speed(0.05)
                    .range(0.0..=graphon_behavior::BG_MAX_TICK_INTERVAL)
                    .suffix(" с"),
            )
            .on_hover_text("Период Frame-тика за «LOD даль»; 0 — дистанционный LOD выключен")
            .changed()
        {
            panel.lod_interval = graphon_behavior::normalize_tick_interval(lod_interval);
            *changed = true;
        }
        if panel.lod_distance <= 0.0 || panel.lod_interval <= 0.0 {
            ui.weak("выкл");
        }
    });
    // Снапшот трассировки на кадр — клон (viewer не держит &World).
    let snapshot = if panel.debug.open {
        debug_uid.map(|uid| world.bg_debug_snapshot(uid))
    } else {
        None
    };
    if panel.debug.open {
        debug_bar_ui(ui, panel, world, snapshot.as_ref());
    }
    // Переменные графа (шапка): имя + значение + ✕, добавление ниже.
    let mut var_changed = false;
    let mut remove = None;
    let mut rename = None;
    // Legacy files may have duplicate private names. They can still be opened
    // and repaired, but never export an ambiguous variable.
    let duplicate_names = {
        let mut seen = std::collections::BTreeSet::new();
        panel
            .vars
            .iter()
            .filter(|v| !seen.insert(v.name.as_str()))
            .map(|v| v.name.clone())
            .collect::<std::collections::BTreeSet<_>>()
    };
    for (i, v) in panel.vars.iter_mut().enumerate() {
        ui.push_id(("bg-var", i), |ui| {
            ui.horizontal_wrapped(|ui| {
                let id = ui.make_persistent_id(("name", &panel.loaded, &v.name));
                let draft_id = id.with("draft");
                let mut draft = ui
                    .data_mut(|m| m.get_temp::<String>(draft_id))
                    .unwrap_or_else(|| v.name.clone());
                let response =
                    ui.add_sized([80.0, 18.0], egui::TextEdit::singleline(&mut draft).id(id));
                if response.lost_focus() {
                    ui.data_mut(|m| m.remove::<String>(draft_id));
                    rename = Some((i, draft));
                } else if response.changed() {
                    ui.data_mut(|m| m.insert_temp(draft_id, draft));
                }
                let metadata = panel.component_fields.get(&v.name);
                match &mut v.value {
                    BgValue::F32(value) => {
                        let lo = metadata.and_then(|m| m.min).unwrap_or(f32::MIN);
                        let hi = metadata.and_then(|m| m.max).unwrap_or(f32::MAX);
                        var_changed |= ui
                            .add(egui::DragValue::new(value).speed(0.05).range(lo..=hi))
                            .changed();
                    }
                    BgValue::Bool(value) => var_changed |= ui.checkbox(value, "").changed(),
                    BgValue::Vec3(value) => {
                        for c in value {
                            var_changed |= ui
                                .add_sized([50.0, 18.0], egui::DragValue::new(c).speed(0.05))
                                .changed();
                        }
                    }
                    BgValue::Entity(value) => {
                        // DragValue uses f64 internally; serialized entity IDs require all 64 bits.
                        let mut text = value.to_string();
                        if ui
                            .add(egui::TextEdit::singleline(&mut text).desired_width(140.0))
                            .changed()
                        {
                            if let Ok(id) = text.parse::<u64>() {
                                *value = id;
                                var_changed = true;
                            }
                        }
                    }
                    BgValue::Str(value) => {
                        var_changed |= ui
                            .add(egui::TextEdit::singleline(value).desired_width(80.0))
                            .changed()
                    }
                }
                let mut exposed = metadata.is_some();
                let valid_name = !duplicate_names.contains(&v.name)
                    && !v.name.is_empty()
                    && v.name == v.name.trim()
                    && !panel
                        .component_fields
                        .values()
                        .any(|field| field.formerly.contains(&v.name));
                if ui
                    .add_enabled(
                        valid_name,
                        egui::Checkbox::new(&mut exposed, "В инспекторе"),
                    )
                    .on_hover_text("Показать поле в экземплярах компонента .gcs")
                    .changed()
                {
                    if exposed {
                        panel
                            .component_fields
                            .insert(v.name.clone(), BgComponentField::default());
                    } else {
                        panel.component_fields.remove(&v.name);
                    }
                    var_changed = true;
                }
                if let Some(field) = panel.component_fields.get_mut(&v.name) {
                    ui.menu_button("Свойства поля", |ui| {
                        ui.label("Подпись");
                        var_changed |= ui.text_edit_singleline(&mut field.label).changed();
                        ui.label("Подсказка");
                        var_changed |= ui.text_edit_singleline(&mut field.tooltip).changed();
                        if let BgValue::F32(default) = v.value {
                            var_changed |= bound_ui(
                                ui,
                                "Минимум",
                                &mut field.min,
                                default,
                                f32::MIN..=default,
                            );
                            var_changed |= bound_ui(
                                ui,
                                "Максимум",
                                &mut field.max,
                                default,
                                default..=f32::MAX,
                            );
                        }
                    });
                }
                if ui
                    .small_button("✕")
                    .on_hover_text("Удалить переменную")
                    .clicked()
                {
                    remove = Some(i);
                }
            })
        });
    }
    if let Some((i, draft)) = rename {
        match panel.rename_var(i, &draft) {
            Ok(edited) => {
                var_changed |= edited;
                panel.rename_error = None;
            }
            Err(err) => panel.rename_error = Some(err),
        }
    }
    if let Some(err) = &panel.rename_error {
        ui.colored_label(ui.visuals().error_fg_color, err);
    }
    if let Some(i) = remove {
        panel.remove_var(i);
        var_changed = true;
    }
    ui.horizontal_wrapped(|ui| {
        for (label, prefix, value) in [
            ("+ Переменная", "переменная", BgValue::F32(0.0)),
            ("+ Флаг", "флаг", BgValue::Bool(false)),
            ("+ Вектор", "вектор", BgValue::Vec3([0.0; 3])),
            ("+ Объект", "объект", BgValue::Entity(0)),
            ("+ Строка", "строка", BgValue::Str(String::new())),
        ] {
            if ui.button(label).clicked() {
                let mut index = panel.vars.len();
                let name = loop {
                    let name = format!("{prefix}{index}");
                    if !panel.vars.iter().any(|v| v.name == name)
                        && !panel
                            .component_fields
                            .values()
                            .any(|f| f.formerly.contains(&name))
                    {
                        break name;
                    }
                    index += 1;
                };
                panel.vars.push(BgVar { name, value });
                var_changed = true;
            }
        }
    });
    if var_changed {
        *changed = true;
    }
    // Сигнатура «вызова как функции» (шапка, под переменными): имя порта
    // = имя переменной графа; нода «Вызвать граф» показывает их пинами.
    ui.separator();
    ui.label(
        egui::RichText::new("Сигнатура вызова (имя порта = имя переменной)")
            .small()
            .weak(),
    );
    let mut sig_changed = false;
    let mut sig_remove: Option<(bool, usize)> = None;
    for is_in in [true, false] {
        // Заимствования полей — попарно, в своей ветке (массив держал бы
        // mut и immut одного поля одновременно).
        let (list, other): (&mut Vec<BgSigPort>, &Vec<BgSigPort>) = if is_in {
            (&mut panel.sig.inputs, &panel.sig.outputs)
        } else {
            (&mut panel.sig.outputs, &panel.sig.inputs)
        };
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(if is_in {
                    "Входы:"
                } else {
                    "Выходы:"
                })
                .small(),
            );
            if ui
                .small_button(if is_in { "+ Вход" } else { "+ Выход" })
                .clicked()
            {
                let base = if is_in { "вход" } else { "выход" };
                let mut k = list.len() + other.len() + 1;
                while panel.vars.iter().any(|v| v.name == format!("{base}{k}"))
                    || panel
                        .component_fields
                        .values()
                        .any(|f| f.formerly.contains(&format!("{base}{k}")))
                    || list
                        .iter()
                        .chain(other.iter())
                        .any(|p| p.name == format!("{base}{k}"))
                {
                    k += 1;
                }
                let name = format!("{base}{k}");
                list.push(BgSigPort {
                    name: name.clone(),
                    ty: BgType::F32,
                });
                // Авто-переменная: get/set-var внутри графа видят её сразу.
                panel.vars.push(BgVar {
                    name,
                    value: BgValue::F32(0.0),
                });
                sig_changed = true;
            }
        });
        for (i, p) in list.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                if ui
                    .add_sized([80.0, 18.0], egui::TextEdit::singleline(&mut p.name))
                    .changed()
                {
                    sig_changed = true;
                }
                egui::ComboBox::from_id_salt(format!("bg_sig_ty_{}_{}", is_in, i))
                    .selected_text(p.ty.to_string())
                    .width(64.0)
                    .show_ui(ui, |ui| {
                        for t in [
                            BgType::F32,
                            BgType::Bool,
                            BgType::Vec3,
                            BgType::Entity,
                            BgType::Str,
                        ] {
                            if ui.selectable_label(p.ty == t, t.to_string()).clicked() && p.ty != t
                            {
                                // Переменная с тем же именем чинится под
                                // новый тип — иначе SigTypeMismatch.
                                if let Some(v) = panel.vars.iter_mut().find(|v| v.name == p.name) {
                                    v.value = BgValue::default_of_ty(t);
                                    if let Some(field) = panel.component_fields.get_mut(&v.name) {
                                        field.min = None;
                                        field.max = None;
                                    }
                                }
                                p.ty = t;
                                sig_changed = true;
                            }
                        }
                    });
                if ui.small_button("✕").clicked() {
                    sig_remove = Some((is_in, i));
                }
            });
        }
    }
    if let Some((is_in, i)) = sig_remove {
        let list = if is_in {
            &mut panel.sig.inputs
        } else {
            &mut panel.sig.outputs
        };
        list.remove(i);
        sig_changed = true;
    }
    if sig_changed {
        *changed = true;
    }
    // Сигнатуры «Вызвать граф» (кеш сессии): мир лениво грузит вызываемые
    // .geb; открытый граф как callee — из модели панели (правки до
    // сохранения видны сразу).
    for (_, n) in panel.snarl.nodes_pos() {
        if n.kind != "run-graph" {
            continue;
        }
        let path = n.param_str_or("path", "");
        if path.is_empty() || panel.sig_cache.contains_key(path) {
            continue;
        }
        let s = if panel.loaded.as_deref() == Some(path) {
            run_graph_signature(panel.model().signature())
        } else {
            world.graph_signature(path).and_then(run_graph_signature)
        };
        panel.sig_cache.insert(path.to_string(), s);
    }
    if panel.errors_open {
        let mut res = CacheSigs {
            cache: &panel.sig_cache,
        };
        match panel.diagnostics(&mut res) {
            Ok(msg) => {
                ui.colored_label(crate::theme::STATUS_OK, msg);
            }
            Err(e) => {
                ui.colored_label(crate::theme::STATUS_ERROR, e);
            }
        }
        ui.separator();
    }
    // Драг ноды не должен выделять текст — как на холсте шейдер-графа.
    ui.style_mut().interaction.selectable_labels = false;
    ui.style_mut().interaction.multi_widget_text_select = false;
    // Watch и журнал — нижние полосы ДО канваса. Высота из ОСТАТКА (кап 120,
    // пол канваса 160): оверлей съедает место канваса, а не добавляет спрос —
    // иначе включение Отладки растягивает окно (ratchet Resize в egui:
    // desired_size растёт под контент, но не сжимается).
    if panel.debug.open {
        let journal_h = (ui.available_height() - 160.0).clamp(0.0, 120.0);
        if journal_h >= 44.0 {
            debug_watch_ui(ui, panel, world, debug_uid);
            debug_journal_ui(ui, panel, snapshot.as_ref(), journal_h);
        }
    }
    let snarl_rect = ui.available_rect_before_wrap();
    if crate::shader_graph_panel::arrange_hotkey(ui, snarl_rect) {
        let selected =
            egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("behavior_graph"), ui.ctx());
        let subset =
            (selected.len() >= 2).then(|| selected.iter().map(|id| id.0).collect::<Vec<usize>>());
        arrange_panel(panel, ui, subset);
        *changed = true;
        *arranged = true;
    }
    let mut style = crate::theme::snarl_style(routing);
    // Здесь треугольник — родной snarl-иконкой (свой рисует только
    // шейдер-граф).
    style.collapsible = Some(true);
    let mut events = Events::default();
    let mut viewer = GraphViewer {
        vars: &panel.vars,
        events: &mut events,
        buffers,
        buses,
        actions,
        axes,
        tags,
        graphs,
        meshes,
        machines,
        nlas,
        audio,
        wave_cache: &mut panel.wave_cache,
        preview_req,
        debug: snapshot.as_ref(),
        bdbg: &mut world.behavior_debug,
        graph_uid: debug_uid.unwrap_or(0),
        sigs: panel.sig_cache.clone(),
        debug_entity: panel.debug.entity,
        // Якорь — clip тела окна (см. snarl_viewport_shift).
        viewport_shift: crate::shader_graph_panel::snarl_viewport_shift(
            ui,
            "behavior_graph",
            ui.clip_rect().min,
        ),
    };
    panel.snarl.show(&mut viewer, &style, "behavior_graph", ui);
    if events.changed {
        *changed = true;
    }
}

/// Сид джиттера равных барицентров (ядро arrange детерминировано при
/// фиксированном сиде; фиксируем один на проект, чтобы раскладка одного
/// графа была стабильна между кликами).
const ARRANGE_SEED: u64 = 0x5157_4141_5245_4e47;

/// Раскладка «Упорядочить»: размеры/рёбра (с пин-в-пин сдвигами) → ядро
/// [`graphon_behavior::arrange`] → позиции в snarl. `subset: None` — весь
/// граф; `Some` — только выбранные ноды (остальные не двигаются), центр
/// масс подмножества сохраняется. Undo приходит бесплатно через
/// снапшот-diff кадра (caller ставит `changed`).
fn arrange_panel(panel: &mut PanelState, ui: &egui::Ui, subset: Option<Vec<usize>>) {
    let sizes = arrange_node_sizes(panel, ui);
    let edges = arrange_edges(panel, ui);
    apply_arrange(panel, sizes, edges, subset.as_deref());
}

/// Применить раскладку к панели (тестируемое ядро кнопки — без egui).
/// Результат центрируется на прежний центр масс раскладываемого набора.
fn apply_arrange(
    panel: &mut PanelState,
    sizes: Vec<ArrangeNode>,
    edges: Vec<ArrangeEdge>,
    subset: Option<&[usize]>,
) {
    let mean_of = |pts: &[[f32; 2]]| {
        let mut c = [0f32; 2];
        for p in pts {
            c[0] += p[0];
            c[1] += p[1];
        }
        [
            c[0] / pts.len().max(1) as f32,
            c[1] / pts.len().max(1) as f32,
        ]
    };
    let positions: Vec<[f32; 2]> = panel.snarl.nodes_pos().map(|(p, _)| [p.x, p.y]).collect();
    // Рабочий набор: весь граф или подмножество; write_back — пара
    // (arena-индекс ноды, компактный индекс в раскладке).
    let (work_sizes, work_edges, write_back): (
        Vec<ArrangeNode>,
        Vec<ArrangeEdge>,
        Vec<(usize, usize)>,
    ) = match subset {
        None => (sizes, edges, (0..positions.len()).map(|i| (i, i)).collect()),
        Some(ids) => {
            if ids.len() < 2 {
                return;
            }
            let remap: std::collections::HashMap<usize, u32> = ids
                .iter()
                .enumerate()
                .map(|(k, &i)| (i, k as u32))
                .collect();
            let sub_sizes: Vec<ArrangeNode> = ids.iter().map(|&i| sizes[i]).collect();
            let sub_edges: Vec<ArrangeEdge> = edges
                .iter()
                .filter_map(|e| {
                    match (remap.get(&(e.from as usize)), remap.get(&(e.to as usize))) {
                        (Some(&a), Some(&b)) => Some(ArrangeEdge {
                            from: a,
                            to: b,
                            shift: e.shift,
                        }),
                        _ => None,
                    }
                })
                .collect();
            (
                sub_sizes,
                sub_edges,
                ids.iter().enumerate().map(|(k, &i)| (i, k)).collect(),
            )
        }
    };
    if work_sizes.is_empty() {
        return;
    }
    let before: Vec<[f32; 2]> = write_back.iter().map(|&(i, _)| positions[i]).collect();
    let old_center = mean_of(&before);
    let out = graphon_behavior::arrange::arrange(&work_sizes, &work_edges, ARRANGE_SEED);
    let new_center = mean_of(&out);
    let shift = [old_center[0] - new_center[0], old_center[1] - new_center[1]];
    let mut placed = vec![None; positions.len()];
    for &(arena_i, k) in &write_back {
        placed[arena_i] = Some(egui::pos2(out[k][0] + shift[0], out[k][1] + shift[1]));
    }
    for (i, node) in panel.snarl.nodes_info_mut().enumerate() {
        if let Some(Some(p)) = placed.get(i) {
            node.pos = *p;
        }
    }
}

/// Рёбра для раскладки с пин-в-пин сдвигами: `shift = y` пина-источника
/// в его ноде − `y` пина-цели в его ноде (локальные координаты) — ребро
/// ложится горизонтально. Без измеренной геометрии (свежий кадр, свёрнутая
/// нода) — 0 (выравнивание по верху).
fn arrange_edges(panel: &PanelState, ui: &egui::Ui) -> Vec<ArrangeEdge> {
    use graphon_behavior::arrange::ArrangeEdge as Ae;
    let snarl_id = ui.make_persistent_id("behavior_graph");
    // Тема: header_frame = node_frame (Frame::NONE) → margin нулевой.
    let spacing_y = ui.spacing().item_spacing.y;
    // Геометрия ноды из temp-data snarl читается один раз на ноду, а не на
    // каждый конец провода: NodeData содержит SmallVec высот строк.
    let mut geometry: std::collections::HashMap<
        usize,
        Option<(f32, egui_snarl::ui::RowHeights, egui_snarl::ui::RowHeights)>,
    > = std::collections::HashMap::new();
    // Локальный Y пина: заголовок + spacing + сумма внешних высот рядов до
    // пина + половина его ряда. Внешняя высота ряда в Coil (дефолт
    // node_layout панели) — max(in[k], out[k]).
    let mut pin_y = |idx: usize, pin: usize, is_output: bool, open: bool| -> Option<f32> {
        if !open {
            return None;
        }
        let rows = geometry.entry(idx).or_insert_with(|| {
            let id = snarl_id.with(("snarl-node", egui_snarl::NodeId(idx)));
            egui_snarl::ui::stored_node_rows(ui.ctx(), id)
        });
        let (header, in_rows, out_rows) = rows.as_ref()?;
        let row_outer = |k: usize| -> f32 {
            in_rows
                .get(k)
                .copied()
                .unwrap_or(0.0)
                .max(out_rows.get(k).copied().unwrap_or(0.0))
        };
        let _ = is_output;
        let mut y = *header + spacing_y;
        for k in 0..pin {
            y += row_outer(k);
        }
        Some(y + row_outer(pin) / 2.0)
    };
    let open: Vec<bool> = panel.snarl.nodes_info().map(|n| n.open).collect();
    let is_open = |i: usize| open.get(i).copied().unwrap_or(true);
    panel
        .snarl
        .wires()
        .map(|(f, t)| {
            let (fi, ti) = (f.node.0, t.node.0);
            let from_y = pin_y(fi, f.output, true, is_open(fi));
            let to_y = pin_y(ti, t.input, false, is_open(ti));
            let shift = match (from_y, to_y) {
                (Some(a), Some(b)) => a - b,
                _ => 0.0,
            };
            Ae {
                from: fi as u32,
                to: ti as u32,
                shift,
            }
        })
        .collect()
}

/// Размеры нод для раскладки: измеренные из temp-data snarl (тот же
/// persistent id, что у кадра: `make_persistent_id("behavior_graph")` +
/// `("snarl-node", idx)`); для нод без кадра (свежая вставка) — оценка
/// по портовой таблице реестра.
fn arrange_node_sizes(panel: &PanelState, ui: &egui::Ui) -> Vec<ArrangeNode> {
    let snarl_id = ui.make_persistent_id("behavior_graph");
    panel
        .snarl
        .nodes_pos()
        .enumerate()
        .map(|(i, (_, node))| {
            let id = snarl_id.with(("snarl-node", egui_snarl::NodeId(i)));
            egui_snarl::ui::stored_node_size(ui.ctx(), id)
                .map(|s| ArrangeNode {
                    width: s.x,
                    height: s.y,
                })
                .unwrap_or_else(|| estimate_node_size(panel, node))
        })
        .collect()
}

/// Оценка размера ноды до первого кадра: высота из числа портов,
/// ширина — минимум тела (см. `show_body_generic`).
fn estimate_node_size(panel: &PanelState, node: &BgNode) -> ArrangeNode {
    let mut rows = 2usize;
    if node.kind == "run-graph" {
        if let Some(Some(sig)) = panel.sig_cache.get(node.param_str_or("path", "")) {
            rows = sig.inputs.len().max(sig.outputs.len()).max(1);
        }
    } else if let Some(def) = bg_registry().get(&node.kind) {
        rows = def.inputs().len().max(def.outputs().len()).max(1);
    }
    ArrangeNode {
        width: 150.0,
        height: 30.0 + rows as f32 * 18.0,
    }
}

/// Бар отладчика над канвасом: трассировка, пауза/шаг, инстанс, время.
fn debug_bar_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    world: &mut World,
    snapshot: Option<&crate::behavior_graph::BgDebugSnapshot>,
) {
    ui.horizontal(|ui| {
        if !world.playing {
            ui.label(
                egui::RichText::new("Включите Play (F5) — трассировка живёт в рантайме.")
                    .small()
                    .weak(),
            );
            return;
        }
        ui.toggle_value(&mut world.bg_trace, "Трассировка")
            .on_hover_text("Писать исполнение узлов и значения пинов (world.bg_trace)");
        if ui
            .button(if world.paused { "▶" } else { "⏸" })
            .on_hover_text("Пауза симуляции (F6)")
            .clicked()
        {
            world.paused = !world.paused;
        }
        if ui
            .add_enabled(world.paused, egui::Button::new("⏭"))
            .on_hover_text("Шаг одного кадра (F10)")
            .clicked()
        {
            world.step_frames += 1;
        }
        ui.separator();
        let Some(snapshot) = snapshot else {
            ui.label(
                egui::RichText::new("Сохраните граф — инстансы ищутся по .geb-ассету.")
                    .small()
                    .weak(),
            );
            return;
        };
        let selected = snapshot
            .instances
            .iter()
            .find(|i| Some(i.entity) == panel.debug.entity)
            .or(snapshot.instances.first());
        let mut entity = selected.map(|i| i.entity);
        egui::ComboBox::from_id_salt("bg_debug_instance")
            .width(180.0)
            .selected_text(
                selected
                    .map(|i| format!("{} · #{}", i.name, i.entity))
                    .unwrap_or_else(|| "нет инстансов".into()),
            )
            .show_ui(ui, |ui| {
                for inst in &snapshot.instances {
                    ui.selectable_value(
                        &mut entity,
                        Some(inst.entity),
                        format!("{} · #{}", inst.name, inst.entity),
                    );
                }
            });
        panel.debug.entity = entity;
        if let Some(inst) = selected {
            ui.label(
                egui::RichText::new(format!("t={:.2}с · тик {}", snapshot.play_time, inst.tick))
                    .small()
                    .weak(),
            );
            ui.label(
                egui::RichText::new(format!(
                    "CPU last {:.3} ms · avg {:.3} ms · max {:.3} ms · steps {}",
                    inst.perf.last_ms(),
                    inst.perf.avg_ms(),
                    inst.perf.max_ms(),
                    inst.perf.last_steps
                ))
                .small()
                .weak(),
            )
            .on_hover_text("CPU-время интерпретатора выбранного Behavior runtime за Play-сессию");
        }
    });
}

/// Журнал исполнения выбранного инстанса — нижняя полоса тела панели
/// (Panel::bottom резервирует высоту под канвасом; свежие события снизу).
fn debug_journal_ui(
    ui: &mut egui::Ui,
    panel: &PanelState,
    snapshot: Option<&crate::behavior_graph::BgDebugSnapshot>,
    height: f32,
) {
    egui::Panel::bottom(egui::Id::new("bg_debug_journal_panel"))
        .frame(egui::Frame::NONE)
        .resizable(false)
        .exact_size(height)
        .show(ui, |ui| {
            ui.separator();
            ui.label(egui::RichText::new("Журнал исполнения").small().strong());
            let Some(inst) = snapshot.and_then(|s| {
                s.instances
                    .iter()
                    .find(|i| Some(i.entity) == panel.debug.entity)
                    .or(s.instances.first())
            }) else {
                ui.label(
                    egui::RichText::new("нет инстансов графа в Play")
                        .small()
                        .weak(),
                );
                return;
            };
            egui::ScrollArea::vertical()
                .id_salt("bg_debug_journal")
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for ev in inst.events.iter().rev().take(40).rev() {
                        let title = panel
                            .snarl
                            .nodes_pos()
                            .find(|(_, n)| n.id == ev.node)
                            .and_then(|(_, n)| bg_registry().get(&n.kind).map(|d| d.title_of(n)))
                            .unwrap_or_else(|| "?".to_string());
                        let kind = match ev.kind {
                            BgTraceEventKind::Activated => "событие".to_string(),
                            BgTraceEventKind::Exec => "exec".to_string(),
                            BgTraceEventKind::DelaySchedule(s) => format!("delay {s:.2}с"),
                            BgTraceEventKind::DelayResume => "delay ▶".to_string(),
                        };
                        ui.label(
                            egui::RichText::new(format!("{:.2}с  {title} — {kind}", ev.at))
                                .small()
                                .weak(),
                        );
                    }
                });
        });
}

/// Watch-окно отладчика: переменные выбранного инстанса + активная
/// закладка остановки (переменные на момент остановки, стек вызовов,
/// кнопки «Продолжить»/«Перешагнуть»). Живёт в нижней полосе рядом с
/// журналом — высота из остатка, не добавляет вертикальный спрос.
fn debug_watch_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    world: &mut World,
    debug_uid: Option<u64>,
) {
    // Снимок берём сами (нужен и inst.vars для watch-записей, и inst.stack
    // для отображения стека остановки). У несохранённого графа (uid=None)
    // снимка нет — закладки и записи рисуем всё равно (как журнал).
    let snapshot = debug_uid.map(|uid| world.bg_debug_snapshot(uid));
    let snap = snapshot.as_ref();
    // Инстанс в Play может отсутствовать — watch всё равно рисуем: записи
    // с «—», добавление переменных доступно после запуска (ComboBox пустой).
    let inst = snap.and_then(|s| {
        s.instances
            .iter()
            .find(|i| Some(i.entity) == panel.debug.entity)
            .or(s.instances.first())
    });
    let uid = debug_uid.unwrap_or(0);
    ui.separator();
    ui.label(egui::RichText::new("Watch").small().strong());
    // Закладка остановки: сработавшая точка — переменные + стек.
    let halt = world.behavior_debug.halt.clone();
    if let Some(halt) = &halt {
        ui.horizontal(|ui| {
            ui.colored_label(
                crate::theme::STATUS_ERROR,
                format!("⛔ Остановка: {}", halt.name),
            );
            if ui
                .button("▶ Продолжить")
                .on_hover_text("Снять паузу и исполнить сохранённое продолжение")
                .clicked()
            {
                for p in &mut world.play_bg {
                    if let Some(s) = p.rt.suspend.as_mut() {
                        s.mode = crate::behavior_graph::BgResumeMode::Continue;
                    }
                }
                world.paused = false;
                world.behavior_debug.resume_continue();
            }
            if ui
                .button("⏭ Перешагнуть")
                .on_hover_text("Исполнить сохранённое продолжение, не останавливаясь на этой точке")
                .clicked()
            {
                for p in &mut world.play_bg {
                    if let Some(s) = p.rt.suspend.as_mut() {
                        s.mode = crate::behavior_graph::BgResumeMode::StepOver;
                    }
                }
                world.paused = false;
                world.behavior_debug.resume_step_over();
            }
        });
        for (name, v) in &halt.vars {
            ui.label(
                egui::RichText::new(format!(
                    "  {name} = {}",
                    crate::behavior_graph::format_bg_value(v)
                ))
                .small(),
            );
        }
        if !halt.stack.is_empty() {
            ui.label(egui::RichText::new("Стек:").small().strong());
            for f in halt.stack.iter().rev() {
                ui.label(
                    egui::RichText::new(format!("  {} ({}) · #{}", f.name, f.rel, f.entity))
                        .small()
                        .weak(),
                );
            }
        }
        ui.separator();
    }
    // Watch-записи: выбранные переменные (сессионно, в behavior_debug).
    let mut remove: Option<usize> = None;
    for (i, w) in world.behavior_debug.watches_of(uid).iter().enumerate() {
        let cur = inst
            .and_then(|i| i.vars.iter().find(|(n, _)| n == &w.name))
            .map(|(_, v)| crate::behavior_graph::format_bg_value(v))
            .unwrap_or_else(|| "—".to_string());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{} = {}", w.name, cur)).small());
            if ui
                .small_button("✕")
                .on_hover_text("Убрать из watch")
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        world.behavior_debug.remove_watch(uid, i);
    }
    let var_names: Vec<String> = inst
        .map(|i| i.vars.iter().map(|(n, _)| n.clone()).collect())
        .unwrap_or_default();
    let mut new_watch = String::new();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("+").small());
        egui::ComboBox::from_id_salt("bg_watch_add")
            .width(120.0)
            .selected_text("переменная…")
            .show_ui(ui, |ui| {
                for name in var_names {
                    if ui.selectable_label(false, &name).clicked() {
                        new_watch = name;
                    }
                }
            });
    });
    if !new_watch.is_empty() {
        world.behavior_debug.add_watch(uid, &new_watch);
    }
}

/// Ключи библиотеки звука мира для комбо звуковых нод (37b).
fn collect_buffer_keys(world: &World) -> Vec<String> {
    (0..world.audio_buffers.len())
        .map(|i| world.audio_buffers.asset(i).name.clone())
        .collect()
}

/// Списки tool-путей из базы ассетов: (.geb-графы, меши gltf/glb/gem,
/// машины .geam, NLA .genla), отсортированы — один проход по by_rel.
/// Procedural:* и свежий импорт, которого ещё нет в базе, — свободным
/// вводом комбо (стр Combo всегда даёт TextEdit).
fn asset_path_lists(world: &World) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let mut lists = (
        Vec::<String>::new(),
        Vec::<String>::new(),
        Vec::<String>::new(),
        Vec::<String>::new(),
    );
    for rel in world.asset_db.by_rel.keys() {
        let l = rel.to_ascii_lowercase();
        let target = if l.ends_with(".geb") {
            &mut lists.0
        } else if l.ends_with(".gltf") || l.ends_with(".glb") || l.ends_with(".gem") {
            &mut lists.1
        } else if l.ends_with(".geam") {
            &mut lists.2
        } else if l.ends_with(".genla") {
            &mut lists.3
        } else {
            continue;
        };
        target.push(rel.clone());
    }
    lists.0.sort();
    lists.1.sort();
    lists.2.sort();
    lists.3.sort();
    lists
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_wire_behavior_ports_keep_pin_colors_and_have_distinct_weights() {
        let types = [
            BgType::Exec,
            BgType::F32,
            BgType::Bool,
            BgType::Vec3,
            BgType::Entity,
            BgType::Str,
        ];
        let mut widths = std::collections::BTreeSet::new();
        for ty in types {
            let pin = pin_info(ty);
            assert_eq!(pin.fill, Some(pin_color(ty)));
            assert!(widths.insert(pin.wire_width_scale.expect("known port type").to_bits()));
            assert!(pin.wire_style.is_none(), "type must not select a router");
        }
        assert!(pin_info(BgType::Exec).wire_width_scale > pin_info(BgType::F32).wire_width_scale);
    }

    /// snarl-модель ↔ BehaviorGraph без потерь: загрузка в панель и
    /// пересборка дают канонически равный граф (включая переменные).
    #[test]
    fn component_field_rename_preserves_aliases_nodes_signature_and_undo_payload() {
        let mut g = BehaviorGraph::new("authoring");
        g.vars.push(BgVar {
            name: "speed".into(),
            value: BgValue::F32(1.0),
        });
        g.component_fields.insert(
            "speed".into(),
            BgComponentField {
                label: "Speed".into(),
                ..Default::default()
            },
        );
        g.inputs.push(BgSigPort {
            name: "speed".into(),
            ty: BgType::F32,
        });
        g.nodes.push(BgNode {
            id: 1,
            pos: [0.0; 2],
            kind: "get-var".into(),
            params: BTreeMap::from([("var".into(), BgParamValue::Str("speed".into()))]),
        });
        let mut panel = PanelState::default();
        panel.load_from(g.clone(), "behaviors/authoring.geb");
        assert!(panel.rename_var(0, "walk_speed").unwrap());
        let after = panel.model();
        assert_eq!(after.component_fields["walk_speed"].formerly, ["speed"]);
        assert_eq!(after.nodes[0].param_str("var"), "walk_speed");
        assert_eq!(after.inputs[0].name, "walk_speed");
        let text = after.to_geb_string().unwrap();
        panel.load_from(
            BehaviorGraph::from_geb_str(&g.to_geb_string().unwrap()).unwrap(),
            "behaviors/authoring.geb",
        );
        assert_eq!(panel.model(), g);
        panel.load_from(
            BehaviorGraph::from_geb_str(&text).unwrap(),
            "behaviors/authoring.geb",
        );
        assert_eq!(panel.model(), after);
        assert!(panel.rename_var(0, "speed").unwrap());
        assert_eq!(panel.component_fields["speed"].formerly, ["walk_speed"]);
        panel.remove_var(0);
        assert!(panel.model().component_fields.is_empty());
    }

    #[test]
    fn explicit_descriptor_publish_requires_saved_graph_and_never_overwrites() {
        use crate::asset_ids::{ensure_uid, new_uid, read_meta, MetaKind};
        use std::fs;
        let root = std::env::temp_dir().join(format!("graphon-geb-publish-{}", new_uid()));
        fs::create_dir_all(root.join("behaviors")).unwrap();
        let mut g = BehaviorGraph::new("Presentation Label");
        g.vars.push(BgVar {
            name: "speed".into(),
            value: BgValue::F32(2.0),
        });
        g.component_fields
            .insert("speed".into(), BgComponentField::default());
        let rel = "behaviors/Walker.geb";
        let source = root.join(rel);
        fs::write(&source, g.to_geb_string().unwrap()).unwrap();
        let uid = ensure_uid(&source, MetaKind::BehaviorGraph).unwrap();
        let mut dirty = g.clone();
        dirty.vars[0].value = BgValue::F32(9.0);
        assert!(publish_descriptor(&root, rel, &dirty).is_err());
        assert!(!root.join("gameplay_components").exists());
        assert!(publish_descriptor(&root, "../Walker.geb", &g).is_err());
        let out = publish_descriptor(&root, rel, &g).unwrap();
        let path = root.join(&out);
        assert_eq!(out, "gameplay_components/Walker.gcs");
        let serialized = fs::read_to_string(&path).unwrap();
        assert!(serialized.contains(&uid.to_string()));
        assert!(serialized.contains(rel));
        assert!(!serialized.contains("speed:"));
        assert_ne!(read_meta(&path).unwrap().uid, 0);
        assert!(publish_descriptor(&root, rel, &g).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), serialized);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn panel_model_round_trip() {
        let mut g = BehaviorGraph::new("вертушка");
        g.vars = vec![BgVar {
            name: "счёт".into(),
            value: BgValue::F32(1.5),
        }];
        g.nodes = vec![
            node_from_kind(BgNodeKind::OnStart, 1, [0.0, 0.0]),
            node_from_kind(BgNodeKind::Delay { seconds: 0.5 }, 2, [160.0, 0.0]),
            node_from_kind(BgNodeKind::Rotate, 3, [340.0, 0.0]),
            node_from_kind(
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 90.0, 0.0],
                },
                4,
                [340.0, 160.0],
            ),
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
        ];
        let canonical = g.to_geb_string().unwrap();
        let mut panel = PanelState::default();
        panel.load_from(g, "");
        assert_eq!(panel.model().to_geb_string().unwrap(), canonical);
        // Диагностика валидного графа зелёная.
        assert!(panel.diagnostics(&mut NoSignatures).is_ok());
    }

    /// Кривой граф виден в диагностике панели (ExecFanIn-аналог: два
    /// data-ребра в один вход).
    #[test]
    fn panel_diagnostics_report_errors() {
        let mut g = BehaviorGraph::new("битый");
        g.vars = vec![BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![node_from_kind(
            BgNodeKind::GetVar {
                var: "нет".into()
            },
            1,
            [0.0, 0.0],
        )];
        let mut panel = PanelState::default();
        panel.load_from(g, "");
        assert!(
            panel.diagnostics(&mut NoSignatures).is_err(),
            "необъявленная переменная — ошибка"
        );
    }

    /// «Упорядочить»: разбросанный граф переставляется по слоям слева
    /// направо, центр масс сохраняется (ядро кнопки — apply_arrange,
    /// без egui-кадра).
    #[test]
    fn arrange_reorders_scattered_nodes() {
        let mut g = BehaviorGraph::new("раскладка");
        g.nodes = vec![
            node_from_kind(BgNodeKind::OnStart, 1, [900.0, 500.0]),
            node_from_kind(BgNodeKind::Delay { seconds: 0.1 }, 2, [-400.0, 300.0]),
            node_from_kind(BgNodeKind::Rotate, 3, [50.0, -800.0]),
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
        ];
        let mut panel = PanelState::default();
        panel.load_from(g, "");
        let before: Vec<[f32; 2]> = panel.snarl.nodes_pos().map(|(p, _)| [p.x, p.y]).collect();
        let sizes: Vec<ArrangeNode> = panel
            .snarl
            .nodes_pos()
            .map(|(_, n)| estimate_node_size(&panel, n))
            .collect();
        let edges: Vec<ArrangeEdge> = panel
            .snarl
            .wires()
            .map(|(f, t)| ArrangeEdge {
                from: f.node.0 as u32,
                to: t.node.0 as u32,
                shift: 0.0,
            })
            .collect();
        apply_arrange(&mut panel, sizes, edges, None);
        let after: Vec<[f32; 2]> = panel.snarl.nodes_pos().map(|(p, _)| [p.x, p.y]).collect();
        assert_ne!(before, after, "позиции должны измениться");
        // Exec-цепочка 1→2→3 (арена 0,1,2) растёт по X.
        assert!(
            after[0][0] < after[1][0] && after[1][0] < after[2][0],
            "слои должны расти слева направо: {after:?}"
        );
        // Центр масс на прежнем месте.
        let mean = |pts: &[[f32; 2]]| {
            let mut c = [0f32; 2];
            for p in pts {
                c[0] += p[0];
                c[1] += p[1];
            }
            [c[0] / pts.len() as f32, c[1] / pts.len() as f32]
        };
        let (cb, ca) = (mean(&before), mean(&after));
        assert!(
            (cb[0] - ca[0]).abs() < 1e-3 && (cb[1] - ca[1]).abs() < 1e-3,
            "центр масс сдвинулся: {cb:?} -> {ca:?}"
        );
    }

    /// Раскладка выделенного подмножества: двигаются только выбранные
    /// ноды (связи внутри подмножества сохраняются), остальные стоят.
    #[test]
    fn arrange_selected_subset_moves_only_subset() {
        let mut g = BehaviorGraph::new("выделение");
        g.nodes = vec![
            node_from_kind(BgNodeKind::OnStart, 1, [0.0, 0.0]),
            node_from_kind(BgNodeKind::Delay { seconds: 0.1 }, 2, [500.0, 400.0]),
            node_from_kind(BgNodeKind::Rotate, 3, [-300.0, 200.0]),
            node_from_kind(BgNodeKind::Delay { seconds: 0.2 }, 4, [700.0, -500.0]),
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
        ];
        let mut panel = PanelState::default();
        panel.load_from(g, "");
        let sizes: Vec<ArrangeNode> = panel
            .snarl
            .nodes_pos()
            .map(|(_, n)| estimate_node_size(&panel, n))
            .collect();
        let edges: Vec<ArrangeEdge> = panel
            .snarl
            .wires()
            .map(|(f, t)| ArrangeEdge {
                from: f.node.0 as u32,
                to: t.node.0 as u32,
                shift: 0.0,
            })
            .collect();
        let before: Vec<[f32; 2]> = panel.snarl.nodes_pos().map(|(p, _)| [p.x, p.y]).collect();
        // Выделены ноды id 2 и 3 (арена 1 и 2); ребро 2→3 внутри подмножества.
        apply_arrange(&mut panel, sizes, edges, Some(&[1, 2]));
        let after: Vec<[f32; 2]> = panel.snarl.nodes_pos().map(|(p, _)| [p.x, p.y]).collect();
        assert_eq!(
            before[0], after[0],
            "невыделенная нода (арена 0) сдвинулась"
        );
        assert_eq!(
            before[3], after[3],
            "невыделенная нода (арена 3) сдвинулась"
        );
        assert_ne!(before[1], after[1], "выделенная нода не переехала");
        assert_ne!(before[2], after[2], "выделенная нода не переехала");
        assert!(
            after[2][0] > after[1][0],
            "ребро внутри подмножества должно расти по X: {after:?}"
        );
    }

    /// Ctrl+Shift+A в панели зовёт раскладку (физическая клавиша —
    /// раскладка-независимо).
    #[test]
    fn arrange_hotkey_ctrl_shift_a() {
        let mut session = crate::editor::test_session();
        session.behavior_editor_open = true;
        session.behavior_editor_docked = true;
        session.behavior_editing = Some(String::new());
        session.behavior_panel.loaded = Some(String::new());
        let mut g = BehaviorGraph::new("хоткей");
        g.nodes = vec![
            node_from_kind(BgNodeKind::OnStart, 1, [900.0, 500.0]),
            node_from_kind(BgNodeKind::Delay { seconds: 0.1 }, 2, [-400.0, 300.0]),
            node_from_kind(BgNodeKind::Rotate, 3, [50.0, -800.0]),
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
        ];
        session.behavior_panel.load_from(g, "");
        let before: Vec<[f32; 2]> = session
            .behavior_panel
            .snarl
            .nodes_pos()
            .map(|(p, _)| [p.x, p.y])
            .collect();
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let bindings = crate::input_map::InputBindings::new();
        // Прогрев (снапшоты/размеры), затем кадр с хоткеем.
        for pass in 0..2 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            raw.events
                .push(egui::Event::PointerMoved(egui::pos2(800.0, 700.0)));
            if pass == 1 {
                // egui держит модификаторы в InputState ТОЛЬКО из
                // ModifiersChanged (как шлёт egui-winit) — Key-событие
                // модификаторы не меняет.
                raw.events
                    .push(egui::Event::ModifiersChanged(egui::Modifiers {
                        ctrl: true,
                        shift: true,
                        ..Default::default()
                    }));
                raw.events.push(egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: Some(egui::Key::A),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        ctrl: true,
                        shift: true,
                        ..Default::default()
                    },
                });
            }
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::docked_ui(ui, &mut world, &mut session, &bindings);
                });
            });
            full.textures_delta.clear();
        }
        let after: Vec<[f32; 2]> = session
            .behavior_panel
            .snarl
            .nodes_pos()
            .map(|(p, _)| [p.x, p.y])
            .collect();
        assert_ne!(before, after, "Ctrl+Shift+A не применил раскладку");
        assert!(
            after[0][0] < after[1][0] && after[1][0] < after[2][0],
            "слои должны расти слева направо: {after:?}"
        );
    }

    /// Дым всех .geb проекта через раскладку: пользовательский краш был
    /// на реальном графе (клик «Упорядочить»). Каждый behaviors/*.geb
    /// загружается и раскладывается — ни паники, ни NaN/∞.
    #[test]
    fn arrange_all_project_gebs_smoke() {
        // CWD теста — каталог крейта: корень ассетов через CARGO_MANIFEST_DIR
        // (домашний паттерн behavior_graph::tests).
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).expect("assets/behaviors").flatten() {
            let path = entry.path();
            if path.extension().and_then(|x| x.to_str()) != Some("geb") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let g = crate::behavior_graph::load_geb_str(&text).unwrap();
            let sizes: Vec<ArrangeNode> = g
                .nodes
                .iter()
                .map(|_| ArrangeNode {
                    width: 150.0,
                    height: 60.0,
                })
                .collect();
            let index: std::collections::HashMap<u64, u32> = g
                .nodes
                .iter()
                .enumerate()
                .map(|(i, n)| (n.id, i as u32))
                .collect();
            let edges: Vec<ArrangeEdge> = g
                .edges
                .iter()
                .filter_map(|e| match (index.get(&e.from_node), index.get(&e.to_node)) {
                    (Some(&a), Some(&b)) => Some(ArrangeEdge {
                        from: a,
                        to: b,
                        shift: 0.0,
                    }),
                    _ => None,
                })
                .collect();
            let pos = graphon_behavior::arrange::arrange(&sizes, &edges, 1);
            assert_eq!(pos.len(), g.nodes.len(), "{}", path.display());
            for p in &pos {
                assert!(
                    p[0].is_finite() && p[1].is_finite(),
                    "{}: {p:?}",
                    path.display()
                );
            }
            count += 1;
        }
        assert!(count > 0, "ни одного .geb в behaviors");
    }

    /// Страж качества раскладки: на fps_controller.geb (самый большой
    /// граф проекта) число пересечений и суммарная вертикальная длина
    /// рёбер не хуже записанного базлайна (храповик: значения обновлять
    /// осознанно, при улучшении алгоритма).
    #[test]
    fn arrange_quality_baseline_fps_controller() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/behaviors/fps_controller.geb"
        );
        let text = std::fs::read_to_string(path).unwrap();
        let g = crate::behavior_graph::load_geb_str(&text).unwrap();
        let index: std::collections::HashMap<u64, u32> = g
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i as u32))
            .collect();
        let sizes: Vec<ArrangeNode> = g
            .nodes
            .iter()
            .map(|_| ArrangeNode {
                width: 150.0,
                height: 60.0,
            })
            .collect();
        let edges: Vec<ArrangeEdge> = g
            .edges
            .iter()
            .filter_map(|e| match (index.get(&e.from_node), index.get(&e.to_node)) {
                (Some(&a), Some(&b)) => Some(ArrangeEdge {
                    from: a,
                    to: b,
                    shift: 0.0,
                }),
                _ => None,
            })
            .collect();
        let pos = graphon_behavior::arrange::arrange(&sizes, &edges, 1);
        // Столбец = общий центр X (x + width/2 одинаков внутри слоя).
        let col = |i: usize| ((pos[i][0] + sizes[i].width / 2.0) * 2.0).round() as i64;
        let mut order: Vec<u32> = (0..pos.len() as u32).collect();
        order.sort_by(|&a, &b| {
            col(a as usize)
                .cmp(&col(b as usize))
                .then(pos[a as usize][1].partial_cmp(&pos[b as usize][1]).unwrap())
        });
        let rank_of: std::collections::HashMap<u32, i64> = {
            // Ранг = индекс уникального ключа столбца.
            let mut keys: Vec<i64> = order.iter().map(|&i| col(i as usize)).collect();
            keys.dedup();
            order
                .iter()
                .map(|&i| {
                    (
                        i,
                        keys.iter().position(|&k| k == col(i as usize)).unwrap() as i64,
                    )
                })
                .collect()
        };
        let mut pos_in_col: std::collections::HashMap<u32, usize> =
            std::collections::HashMap::new();
        {
            let mut by_col: std::collections::HashMap<i64, Vec<u32>> =
                std::collections::HashMap::new();
            for &i in &order {
                by_col.entry(col(i as usize)).or_default().push(i);
            }
            for (_, mut nodes) in by_col {
                nodes
                    .sort_by(|&a, &b| pos[a as usize][1].partial_cmp(&pos[b as usize][1]).unwrap());
                for (k, i) in nodes.iter().enumerate() {
                    pos_in_col.insert(*i, k);
                }
            }
        }
        // Пересечения: BIT-скан по пара соседних слоёв.
        let mut crossings = 0u64;
        let max_rank = rank_of.values().copied().max().unwrap_or(0);
        for r in 0..max_rank {
            let mut pairs: Vec<(usize, usize)> = edges
                .iter()
                .filter(|e| rank_of[&e.from] == r && rank_of[&e.to] == r + 1)
                .map(|e| (pos_in_col[&e.from], pos_in_col[&e.to]))
                .collect();
            pairs.sort_unstable();
            let width = pairs.iter().map(|&(_, b)| b).max().unwrap_or(0) + 1;
            let mut bit = vec![0u64; width + 1];
            for (_, pv) in pairs.iter().rev() {
                let mut j = *pv;
                while j > 0 {
                    crossings += bit[j];
                    j -= j & j.wrapping_neg();
                }
                j = *pv + 1;
                while j < bit.len() {
                    bit[j] += 1;
                    j += j & j.wrapping_neg();
                }
            }
        }
        // Суммарная вертикальная длина рёбер.
        let dy: f64 = edges
            .iter()
            .map(|e| (pos[e.from as usize][1] - pos[e.to as usize][1]).abs() as f64)
            .sum();

        eprintln!("fps_controller.geb arrange: crossings={crossings} dy={dy}");
        // БАЗЛАЙН v10: канонический порядок push-force ребра в
        // fps_controller.geb (650490a6) изменил порядок расположения.
        // Измеренный baseline 24 пересечения, Σ|Δy|=17275 при 150×60.
        // Сохраняем ограничение качества, не зависящее от числа запусков.
        assert!(
            crossings <= 24,
            "пересечений {crossings} > базлайна 24 (регресс раскладки)"
        );
        assert!(
            dy <= 17275.0,
            "Σ|Δy| {dy} > базлайна 17275 (регресс раскладки)"
        );
    }

    /// Кнопка «Упорядочить» в тулбаре панели видна — и в доке, и в
    /// плавающем окне (egui-layout-guard: правка раскладки → страж оба
    /// контейнера).
    #[test]
    fn arrange_button_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.behavior_panel.loaded = Some(String::new());
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let full = last.expect("два прогона");
            let texts: Vec<String> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("Упорядочить"))
                    && texts.iter().any(|t| t.contains("Показать в браузере")),
                "кнопки графа не видны (docked={docked})"
            );
        }
    }

    /// Секция «Сигнатура вызова» в шапке: заголовок, кнопка добавления и
    /// строка порта с именем — и в доке, и в плавающем окне
    /// (egui-layout-guard: правка раскладки → страж оба контейнера).
    #[test]
    fn signature_section_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.behavior_panel.loaded = Some(String::new());
            // Граф с сигнатурой: вход «цель» (Entity) + переменная.
            let mut g = BehaviorGraph::new("сигнатурный");
            g.vars = vec![BgVar {
                name: "цель".into(),
                value: BgValue::F32(0.0),
            }];
            g.inputs = vec![BgSigPort {
                name: "цель".into(),
                ty: BgType::Entity,
            }];
            g.component_fields
                .insert("цель".into(), BgComponentField::default());
            session.behavior_panel.load_from(g, "");

            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let full = last.expect("два прогона");
            for marker in ["В инспекторе", "Свойства поля", "Создать .gcs"]
            {
                assert!(full.shapes.iter().any(|c| matches!(&c.shape, egui::epaint::Shape::Text(t)
                    if t.galley.job.text == marker && c.clip_rect.intersects(t.visual_bounding_rect()))),
                    "нет видимого {marker} (docked={docked})");
            }
            let texts: Vec<String> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("+ Флаг")),
                "docked={docked}"
            );
            assert!(
                texts.iter().any(|t| t.contains("Сигнатура вызова")),
                "заголовок «Сигнатура вызова» не виден (docked={docked})"
            );
            assert!(
                texts.iter().any(|t| t.contains("+ Вход")),
                "кнопка «+ Вход» не видна (docked={docked})"
            );
            assert!(
                texts.iter().any(|t| t.contains("цель")),
                "строка порта «цель» не видна (docked={docked})"
            );
        }
    }

    /// AI-LOD: поле «Тик» в шапке видно и в доке, и в плавающем окне;
    /// секция сигнатуры ниже него не обрезана (egui-layout-guard).
    #[test]
    fn tick_interval_field_visible_both_containers() {
        for (docked, width, height, ppp) in [
            (true, 1280.0, 720.0, 1.0),
            (false, 1280.0, 720.0, 1.0),
            (true, 2560.0, 1440.0, 2.0),
            (false, 2560.0, 1440.0, 2.0),
        ] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.behavior_panel.loaded = Some(String::new());
            let mut g = BehaviorGraph::new("тик");
            g.tick_interval = 0.2;
            g.lod_distance = 25.0;
            g.lod_interval = 1.5;
            session.behavior_panel.load_from(g, "");
            assert_eq!(session.behavior_panel.model().tick_interval, 0.2);
            assert_eq!(session.behavior_panel.model().lod_distance, 25.0);
            assert_eq!(session.behavior_panel.model().lod_interval, 1.5);

            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, height),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let full = last.expect("два прогона");
            let texts: Vec<String> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("Тик:")),
                "поле «Тик» не видно (docked={docked})"
            );
            for needle in ["LOD даль:", "LOD тик:"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "поле «{needle}» не видно (docked={docked})"
                );
            }
            assert!(
                texts.iter().any(|t| t.contains("Сигнатура вызова")),
                "секция ниже поля «Тик» обрезана (docked={docked})"
            );
        }
    }

    /// Waveform-трим в теле ноды PlaySound: подпись «Трим», залитая
    /// огибающая и обе ручки региона видимы — и в доке, и в плавающем
    /// окне (egui-layout-guard: правка раскладки → страж оба контейнера).
    #[test]
    fn play_sound_trim_strip_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            // loaded заранее: иначе ensure_blank сотрёт вложенную ноду.
            session.behavior_panel.loaded = Some(String::new());
            session.behavior_panel.snarl.insert_node(
                egui::pos2(40.0, 40.0),
                node_from_kind(
                    BgNodeKind::PlaySound {
                        buffer: "procedural:ping".into(),
                        bus: String::new(),
                        trim_start: 0.1,
                        trim_end: 0.5,
                    },
                    1,
                    [40.0, 40.0],
                ),
            );
            let mut world = crate::world::World::new();
            // Процедурный пинг — в библиотеке без файла: декод не нужен.
            world.audio_buffers = std::sync::Arc::new(graphon_audio::tone::procedural_library());

            let ctx = egui::Context::default();
            // Фейд-ин плавающего окна множит цвета shapes на opacity
            // (Painter::opacity_factor) — стражу нужны полные цвета.
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            // Карта ввода для комбо нод: встроенный дефолт (файл не нужен).
            let bindings = crate::input_map::InputBindings::new();
            // Два прохода: первый — sizing-пасс (плавающее окно без
            // сохранённого rect), проверяем финальный кадр.
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let full = last.expect("два прогона");
            let texts: Vec<String> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("Трим")),
                "подпись «Трим» не видна (docked={docked}): {texts:?}"
            );
            // Огибающая — залитый полигон (convex_polygon → Shape::Path
            // в epaint 0.36; до тесселяции в mesh дело в paint-пайплайне).
            // Точек много: у хрома UI путей — единицы.
            let envelopes = full
                .shapes
                .iter()
                .filter(|c| match &c.shape {
                    egui::epaint::Shape::Path(p) => {
                        p.fill == crate::theme::ACCENT_FILL && p.points.len() > 100
                    }
                    _ => false,
                })
                .count();
            assert!(
                envelopes >= 1,
                "огибающая waveform (Path с ACCENT_FILL) не нарисована (docked={docked})"
            );
            let handles = full
                .shapes
                .iter()
                .filter(|c| match &c.shape {
                    egui::epaint::Shape::LineSegment { stroke, .. } => {
                        stroke.color == crate::theme::HIGHLIGHT
                    }
                    _ => false,
                })
                .count();
            assert!(
                handles >= 2,
                "ручки тримa (HIGHLIGHT-линии) не нарисованы (docked={docked})"
            );
        }
    }

    /// Страж Э5: тела нод и титулы реестра в кадре. Рукописное тело
    /// (Delay «сек:») и параметрическое (ConstantEntity «value» — вид
    /// без рукописного ветвления) рендерятся и в доке, и в плавающем
    /// окне; титулы нод — от реестра.
    #[test]
    fn node_bodies_and_titles_visible_headless() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.capture_float_rect(
                "Визуальный скрипт — ",
                egui::Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(620.0, 360.0)),
            );
            // Граф: рукописное тело (Delay) + параметрическое (ConstantEntity).
            let mut g = BehaviorGraph::new("страж");
            g.nodes = vec![
                node_from_kind(BgNodeKind::Delay { seconds: 0.5 }, 1, [0.0, 0.0]),
                node_from_kind(BgNodeKind::ConstantEntity { value: 40 }, 2, [130.0, 0.0]),
                node_from_kind(BgNodeKind::Rotate, 3, [260.0, 0.0]),
            ];
            g.edges = vec![BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            }];
            session.behavior_panel.load_from(g, "");
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut texts = Vec::new();
            for frame in 0..4 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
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
            // Плавающее окно: первый прогон — sizing-пасс; берём последний.
            for needle in [
                "Задержка", // титул ноды (реестр)
                "сек:",     // рукописное тело Delay
                "value",    // параметрическое тело ConstantEntity
                "Поворот",  // титул второй ноды
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "docked={docked}: «{needle}» пропал из кадра"
                );
            }
        }
    }

    /// Страж tool-путей: комбо путей (.geb/меш/.geam/.genla) в рукописных
    /// телах показывают текущее значение и в доке, и в плавающем окне
    /// (списки ассетов могут быть пусты — значение комбо рисуется всегда).
    #[test]
    fn tool_path_combos_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.capture_float_rect(
                "Визуальный скрипт — ",
                egui::Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(620.0, 360.0)),
            );
            // Граф: четыре tool-path ноды с выставленными путями.
            let mut g = BehaviorGraph::new("страж-путей");
            g.nodes = vec![
                node_from_kind(
                    BgNodeKind::RunGraph {
                        path: "behaviors/sub.geb".into(),
                        f32_var: String::new(),
                        bool_var: String::new(),
                        vec3_var: String::new(),
                        entity_var: String::new(),
                    },
                    1,
                    [0.0, 0.0],
                ),
                node_from_kind(
                    BgNodeKind::SpawnObject {
                        mesh: "meshes/rock.gltf".into(),
                        script: None,
                        params: Default::default(),
                        collider: false,
                    },
                    2,
                    [180.0, 0.0],
                ),
                node_from_kind(
                    BgNodeKind::SetMachine {
                        path: "anims/walk.geam".into(),
                    },
                    3,
                    [360.0, 0.0],
                ),
                node_from_kind(
                    BgNodeKind::PlayNla {
                        nla: "anims/nla.genla".into(),
                    },
                    4,
                    [540.0, 0.0],
                ),
            ];
            session.behavior_panel.load_from(g, "");
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut texts = Vec::new();
            for frame in 0..4 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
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
            // Плавающее окно: первый прогон — sizing-пасс; берём последний.
            for needle in [
                "behaviors/sub.geb",
                "meshes/rock.gltf",
                "anims/walk.geam",
                "anims/nla.genla",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "docked={docked}: «{needle}» пропал из кадра"
                );
            }
        }
    }

    /// Инвариант открытой архитектуры: default_node ЛЮБОГО
    /// зарегистрированного вида собирается в однолистовой граф и
    /// компилируется (палитра не может заспавнить нерабочую ноду).
    #[test]
    fn default_node_of_every_registered_kind_compiles() {
        use crate::behavior_graph::BgParamOptions;
        let registry = bg_registry();
        for def in registry.all() {
            // Виды с параметрами-переменными графа (Get/SetVar) требуют
            // объявленной переменной — вне контекста графа не компилируются
            // и в палитру попадают только вместе с переменными.
            let needs_graph_vars = def
                .params()
                .iter()
                .any(|s| s.options.and_then(BgParamOptions::graph_var_type).is_some());
            if needs_graph_vars {
                continue;
            }
            let mut g = BehaviorGraph::new("спавн-инвариант");
            g.nodes = vec![def.default_node(1, [0.0, 0.0])];
            let plan = g
                .compile(&registry)
                .unwrap_or_else(|e| panic!("вид «{}»: {e}", def.kind_id()));
            assert_eq!(plan.graph.nodes.len(), 1);
        }
    }

    /// Регресс «растяжение окна при Отладке»: рект плавающего окна/дока
    /// стабилен по кадрам и через тоггл оверлея. egui Resize растит окно
    /// под контент, но не сжимает (ratchet desired_size.max(content)) —
    /// оверлей обязан съедать канвас, а не добавлять вертикальный спрос.
    #[test]
    fn debugger_toggle_does_not_grow_window() {
        for docked in [false, true] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.behavior_panel.loaded = Some(String::new());
            session.capture_float_rect(
                "Визуальный скрипт — ",
                egui::Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(620.0, 360.0)),
            );
            session.behavior_panel.vars.push(BgVar {
                name: "счёт".into(),
                value: BgValue::F32(1.0),
            });
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut heights = Vec::new();
            for frame in 0..10 {
                if frame == 4 {
                    session.behavior_panel.debug.open = true;
                }
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            if let Some(rect) =
                                super::docked_ui(ui, &mut world, &mut session, &bindings)
                            {
                                heights.push(rect.height());
                            }
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                if !docked {
                    if let Some(rect) = session.float_rects.values().next() {
                        heights.push(rect[3]);
                    }
                }
            }
            // Док может прогонять тело дважды в первом кадре (sizing-пасс) —
            // важно не число записей, а отсутствие роста между ними.
            assert!(
                heights.len() >= 10,
                "каждый кадр отдаёт рект (docked={docked}): {}",
                heights.len()
            );
            let (min, max) = heights
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), &h| (a.min(h), b.max(h)));
            assert!(
                max - min < 0.5,
                "вертикальный рост окна при тоггле Отладки (docked={docked}): {heights:?}"
            );
        }
    }

    /// Оверлей отладчика (🐞 Отладка): бар с подсказкой Play и журнал
    /// исполнения под канвасом видимы — и в доке, и в плавающем окне
    /// (egui-layout-guard: опорные подписи — нижние секции раскладки).
    #[test]
    fn debugger_overlay_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.behavior_panel.loaded = Some(String::new());
            session.behavior_panel.debug.open = true;
            let mut world = crate::world::World::new();

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let full = last.expect("два прогона");
            let texts: Vec<String> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            // Мир не в Play: бар показывает подсказку, журнал — заглушку.
            for needle in [
                "Отладка",
                "Включите Play (F5)",
                "Журнал исполнения",
                "нет инстансов графа в Play",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Оверлей отладчика behavior-графов: watch-окно с переменными,
    /// точками остановки и стеком видим — и в доке, и в плавающем окне
    /// (egui-layout-guard: опорные подписи — нижние секции раскладки).
    #[test]
    fn debugger_watch_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            session.behavior_panel.loaded = Some(String::new());
            session.behavior_panel.debug.open = true;
            let mut world = crate::world::World::new();
            world.behavior_debug.add_watch(0, "счёт");

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let texts: Vec<String> = last
                .expect("два прогона")
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            // Мир не в Play: watch показывает заглушку, кнопки продолжения
            // не видны (нет закладки остановки).
            for needle in ["Watch", "счёт", "переменная…"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Теговые ноды (GameplayTags-модель): заголовок подписан именем тега,
    /// тело рисует комбо выбора — и в доке, и в плавающем окне
    /// (регресс «параметров нод нет вообще», egui-layout-guard).
    #[test]
    fn tag_node_bodies_visible_both_containers() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            session.behavior_editor_open = true;
            session.behavior_editor_docked = docked;
            session.behavior_editing = Some(String::new());
            let mut g = BehaviorGraph::new("теги");
            g.nodes = vec![
                node_from_kind(
                    BgNodeKind::HasTag {
                        tag: "player".into(),
                        include_children: false,
                    },
                    1,
                    [0.0, 0.0],
                ),
                node_from_kind(
                    BgNodeKind::FindByTag {
                        tag: "goblin".into(),
                        include_children: false,
                    },
                    2,
                    [40.0, 200.0],
                ),
                node_from_kind(
                    BgNodeKind::Chase {
                        target_tag: "player".into(),
                        // Иерархический режим: маркер «+» в заголовке и
                        // чекбокс в теле — оба проверяются иголками.
                        include_children: true,
                        speed: 2.0,
                        attack_range: 1.5,
                        attack_damage: 10.0,
                        attack_rate: 1.0,
                        radius: 0.3,
                        half_height: 0.9,
                        var: "hp".into(),
                    },
                    3,
                    [80.0, 400.0],
                ),
                node_from_kind(
                    BgNodeKind::AddTag {
                        tag: "burning".into(),
                    },
                    4,
                    [120.0, 600.0],
                ),
            ];
            session.behavior_panel.load_from(g, "");
            let mut world = crate::world::World::new();
            world.project.tags = vec!["enemy".into()];

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let bindings = crate::input_map::InputBindings::new();
            let mut last = None;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &bindings);
                        } else {
                            super::show(ui, &mut world, &mut session, &bindings);
                        }
                    });
                });
                full.textures_delta.clear();
                last = Some(full);
            }
            let texts: Vec<String> = last
                .expect("два прогона")
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            for needle in [
                "Есть тег «player»",
                "Найти «goblin»",
                "Преследовать «player»+",
                "Дать тег «burning»",
                // Выбранное значение в комбо тел нод (заголовок тоже его несёт,
                // но комбо — отдельный шейп: ловит «тело не рисуется»).
                "goblin",
                // Чекбокс иерархического запроса в телах нод.
                "и дочерние",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }
}

impl GraphViewer<'_> {
    /// Параметрическое тело ноды без рукописного ветвления: редакторы по
    /// спекам вида из реестра — открытая архитектура (новая нода получает
    /// тело сама). Пишет node.params напрямую; отсутствующий опциональный
    /// параметр показывается дефолтом и попадает в карту при правке.
    fn show_body_generic(&self, node: &mut BgNode, ui: &mut egui::Ui, skip: &[&str]) -> bool {
        let Some(def) = bg_registry().get(&node.kind) else {
            return false;
        };
        let prefixes = def.param_map_prefixes().to_vec();
        let mut changed = false;
        for spec in def.params() {
            // Открытые карты (params.*) и вложенные (fx.*) — у них свои
            // тела/тулкиты; здесь только плоские параметры.
            if spec.name.contains('.')
                || skip.contains(&spec.name)
                || prefixes.iter().any(|p| spec.name.starts_with(p))
            {
                continue;
            }
            let mut value = node
                .params
                .get(spec.name)
                .cloned()
                .unwrap_or_else(|| default_of(spec));
            let mut edited = false;
            let label = if spec.label.is_empty() {
                spec.name
            } else {
                spec.label
            };
            ui.horizontal(|ui| {
                let resp = ui.label(label);
                // Подсказка-тултип; у строк она идёт hint_text'ом ввода.
                if !spec.hint.is_empty() && spec.ty != BgParamType::Str {
                    resp.on_hover_text(spec.hint);
                }
                edited = self.param_value_ui(spec, &mut value, ui, node.id);
            });
            if edited {
                node.params.insert(spec.name.to_string(), value);
                changed = true;
            }
        }
        changed
    }

    /// Редактор одного параметра по спеке: виджет — по типу значения,
    /// источник вариантов — по опциям (комбо + свободный ввод).
    fn param_value_ui(
        &self,
        spec: &crate::behavior_graph::BgParamSpec,
        value: &mut crate::behavior_graph::BgParamValue,
        ui: &mut egui::Ui,
        salt: u64,
    ) -> bool {
        use crate::behavior_graph::{BgParamOptions, BgParamValue};
        let hint = if spec.hint.is_empty() {
            None
        } else {
            Some(spec.hint)
        };
        match value {
            BgParamValue::Bool(v) => ui.checkbox(v, "").changed(),
            BgParamValue::F32(v) => {
                let speed = if spec.speed != 0.0 { spec.speed } else { 0.05 };
                let mut d = egui::DragValue::new(v).speed(speed);
                if let Some((lo, hi)) = spec.range {
                    d = d.range(lo..=hi);
                }
                ui.add(d).changed()
            }
            BgParamValue::Int(v) => {
                let speed = if spec.speed != 0.0 { spec.speed } else { 1.0 };
                let mut d = egui::DragValue::new(v).speed(speed);
                if let Some((lo, hi)) = spec.range {
                    d = d.range(lo..=hi);
                }
                ui.add(d).changed()
            }
            BgParamValue::Vec3(a) => {
                let speed = if spec.speed != 0.0 { spec.speed } else { 0.05 };
                let range = spec.range;
                a.iter_mut().any(|axis| {
                    let mut d = egui::DragValue::new(axis).speed(speed);
                    if let Some((lo, hi)) = range {
                        d = d.range(lo..=hi);
                    }
                    ui.add(d).changed()
                })
            }
            BgParamValue::Str(v) => match spec.options {
                Some(BgParamOptions::Enum(allowed)) => {
                    let mut ch = false;
                    egui::ComboBox::from_id_salt(("bg_param", salt, spec.name))
                        .selected_text(v.as_str())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for a in allowed {
                                if ui.selectable_value(v, a.to_string(), *a).changed() {
                                    ch = true;
                                }
                            }
                        });
                    ch
                }
                // Именованный источник списка (реестр дефов): панель
                // резолвит имя в свой список; неизвестное имя — свободный
                // ввод (новый источник в ядре, ещё не известный панели).
                Some(BgParamOptions::Source(name)) => {
                    let list: &[String] = match name {
                        "actions" => &self.actions,
                        "axes" => &self.axes,
                        "tags" => &self.tags,
                        "sound-buffer" => &self.buffers,
                        "audio-bus" => &self.buses,
                        "graph-path" => &self.graphs,
                        "mesh-path" => &self.meshes,
                        "machine-path" => &self.machines,
                        "nla-path" => &self.nlas,
                        _ => {
                            return ui
                                .add_sized([150.0, 18.0], egui::TextEdit::singleline(v))
                                .changed();
                        }
                    };
                    let changed = self.str_combo(ui, v, salt, spec.name, list, hint);
                    match name {
                        "sound-buffer" => crate::content_browser::reveal_button(
                            ui,
                            v.strip_prefix("assets/").unwrap_or(v),
                        ),
                        "graph-path" | "mesh-path" | "machine-path" | "nla-path" => {
                            crate::content_browser::reveal_button(ui, v)
                        }
                        _ => {}
                    }
                    changed
                }
                Some(opt) if opt.graph_var_type().is_some() => {
                    let mut changed = false;
                    egui::ComboBox::from_id_salt(("bg_var", salt, spec.name))
                        .selected_text(if v.is_empty() {
                            "Выбрать переменную"
                        } else {
                            v.as_str()
                        })
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for var in self
                                .vars
                                .iter()
                                .filter(|var| Some(var.value.ty()) == opt.graph_var_type())
                            {
                                changed |= ui
                                    .selectable_value(v, var.name.clone(), &var.name)
                                    .changed();
                            }
                            if !self
                                .vars
                                .iter()
                                .any(|var| Some(var.value.ty()) == opt.graph_var_type())
                            {
                                ui.weak("Нет переменных этого типа");
                            }
                        });
                    // Implicit function-signature slots also remain addressable.
                    changed
                        | ui.add_sized([150.0, 18.0], egui::TextEdit::singleline(v))
                            .changed()
                }
                // Свободные строки без источников — ввод.
                _ => {
                    let mut field = egui::TextEdit::singleline(v).desired_width(150.0);
                    if let Some(h) = hint {
                        field = field.hint_text(h);
                    }
                    ui.add_sized([150.0, 18.0], field).changed()
                }
            },
        }
    }

    /// Комбо по списку + свободный ввод (паритет рукописных тел ввода).
    /// `hint` — подсказка свободного ввода (пустой список — ввод остаётся
    /// единственным способом задать значение).
    fn str_combo(
        &self,
        ui: &mut egui::Ui,
        v: &mut String,
        salt: impl std::hash::Hash + std::fmt::Debug,
        name: &str,
        options: &[String],
        hint: Option<&str>,
    ) -> bool {
        let mut ch = false;
        egui::ComboBox::from_id_salt(("bg_param", salt, name))
            .selected_text(v.as_str())
            .width(150.0)
            .show_ui(ui, |ui| {
                for o in options {
                    if ui.selectable_value(v, o.clone(), o).changed() {
                        ch = true;
                    }
                }
            });
        let mut edit = egui::TextEdit::singleline(v);
        if let Some(h) = hint {
            edit = edit.hint_text(h);
        }
        ch |= ui.add_sized([150.0, 18.0], edit).changed();
        ch
    }
}

/// Нулевое значение типа параметра (обязательная спека без дефолта).
fn default_of(spec: &crate::behavior_graph::BgParamSpec) -> crate::behavior_graph::BgParamValue {
    use crate::behavior_graph::{BgParamType, BgParamValue};
    match spec.ty {
        BgParamType::F32 => BgParamValue::F32(0.0),
        BgParamType::Int => BgParamValue::Int(0),
        BgParamType::Bool => BgParamValue::Bool(false),
        BgParamType::Vec3 => BgParamValue::Vec3([0.0; 3]),
        BgParamType::Str => BgParamValue::Str(String::new()),
    }
}
