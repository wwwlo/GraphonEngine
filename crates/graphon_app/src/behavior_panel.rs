//! Редактор визуальных скриптов (этап 23b-d): плавающее окно на egui-snarl.
//!
//! Модель графа — [`BehaviorGraph`]; snarl хранит живую копию нод и
//! позиции. После каждого кадра модель пересобирается из snarl; переменные
//! графа редактируются в шапке (отдельное поле панели). Структурные правки
//! пишутся в undo снапшотами YAML-текста .geb (Command::BehaviorGraph,
//! цепочка сливается по rel). Запись на диск — кнопка «Сохранить».

use egui_snarl::ui::{PinInfo, SnarlPin, SnarlViewer};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};

use crate::behavior_graph::{
    bg_registry, kind_of, node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeCategory,
    BgNodeKind, BgPort, BgTraceEventKind, BgType, BgValue, BgVar, CompareOp, BG_VERSION,
};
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
    /// Переменные графа (вне snarl — редактируются в шапке).
    pub vars: Vec<BgVar>,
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
        self.vars = g.vars.clone();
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
            vars: self.vars.clone(),
            nodes,
            edges,
        }
    }

    /// Результат компиляции (вкладка «Ошибки»).
    pub fn diagnostics(&self) -> Result<String, String> {
        self.model()
            .compile(&crate::behavior_graph::bg_registry())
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
    }
}

fn pin_info(t: BgType) -> PinInfo {
    PinInfo::circle().with_fill(pin_color(t))
}

/// События структурных правок из колбэков вьюера.
#[derive(Default)]
struct Events {
    changed: bool,
}

/// Вьюер snarl: пины из портовой таблицы, палитра в контекстном меню.
struct GraphViewer<'a> {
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
    /// Предпочтённый инстанс (сущность); None/исчез — первый из снапшота.
    debug_entity: Option<u64>,
    /// Сдвиг вьюпорта холста с прошлого кадра: трансформ снarla хранится в
    /// экранных координатах — без компенсации ноды оставались бы на месте
    /// экрана при переносе окна (см. shader_graph_panel::snarl_viewport_shift).
    viewport_shift: egui::Vec2,
}

impl GraphViewer<'_> {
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
        // Теговые ноды подписываются значением — по заголовку видно,
        // что ищет граф, без раскрытия тела; «+» — иерархический запрос
        // (матч по префиксу, «ai.enemy» захватывает «ai.enemy.ranged»).
        let Some(kind) = kind_of(node) else {
            return node.kind.clone();
        };
        match &kind {
            BgNodeKind::HasTag {
                tag,
                include_children,
            } => format!(
                "Есть тег «{tag}»{}",
                if *include_children { "+" } else { "" }
            ),
            BgNodeKind::FindByTag {
                tag,
                include_children,
            } => format!("Найти «{tag}»{}", if *include_children { "+" } else { "" }),
            BgNodeKind::Chase {
                target_tag,
                include_children,
                ..
            } => format!(
                "Преследовать «{target_tag}»{}",
                if *include_children { "+" } else { "" }
            ),
            BgNodeKind::AddTag { tag } => format!("Дать тег «{tag}»"),
            BgNodeKind::RemoveTag { tag } => format!("Снять тег «{tag}»"),
            _ => kind.title().to_string(),
        }
    }

    fn inputs(&mut self, node: &BgNode) -> usize {
        kind_of(node).map_or(0, |k| k.inputs().len())
    }

    fn outputs(&mut self, node: &BgNode) -> usize {
        kind_of(node).map_or(0, |k| k.outputs().len())
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<BgNode>,
    ) -> impl SnarlPin + 'static {
        let (name, ty) = port_of(snarl, pin.id.node, pin.id.input as u32, false);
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
        let (name, ty) = port_of(snarl, pin.id.node, pin.id.output as u32, true);
        crate::shader_graph_panel::pin_label(ui, name);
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
        kind_of(node).is_some_and(|kind| {
            matches!(
                kind,
                BgNodeKind::OnKey { .. }
                    | BgNodeKind::OnEvent { .. }
                    | BgNodeKind::Delay { .. }
                    | BgNodeKind::SpawnObject { .. }
                    | BgNodeKind::PlaySound { .. }
                    | BgNodeKind::PlaySoundLoop { .. }
                    | BgNodeKind::SetVar { .. }
                    | BgNodeKind::GetVar { .. }
                    | BgNodeKind::PlayAnim { .. }
                    | BgNodeKind::StopAnim { .. }
                    | BgNodeKind::PlayMachineAnim { .. }
                    | BgNodeKind::StopMachineAnim { .. }
                    | BgNodeKind::OnMachineEvent { .. }
                    | BgNodeKind::OnMachineAnimEvent { .. }
                    | BgNodeKind::OnMachineMarker { .. }
                    | BgNodeKind::SetMachineFade { .. }
                    | BgNodeKind::SetMachineParamF32 { .. }
                    | BgNodeKind::SetMachineParamBool { .. }
                    | BgNodeKind::GetMachineParam { .. }
                    | BgNodeKind::SetMachine { .. }
                    | BgNodeKind::PlayNla { .. }
                    | BgNodeKind::Log { .. }
                    | BgNodeKind::Compare { .. }
                    | BgNodeKind::ConstantScalar { .. }
                    | BgNodeKind::ConstantBool { .. }
                    | BgNodeKind::ConstantVec3 { .. }
                    | BgNodeKind::HasTag { .. }
                    | BgNodeKind::FindByTag { .. }
                    | BgNodeKind::AddTag { .. }
                    | BgNodeKind::RemoveTag { .. }
                    | BgNodeKind::Chase { .. }
                    | BgNodeKind::Damage { .. }
                    | BgNodeKind::Heal { .. }
                    | BgNodeKind::SetHealth { .. }
                    | BgNodeKind::SendEvent { .. }
                    | BgNodeKind::RunGraph { .. }
                    | BgNodeKind::GetHealth { .. }
                    | BgNodeKind::Weapon { .. }
                    | BgNodeKind::Ragdoll { .. }
            ) || bg_registry()
                .get(&node.kind)
                .map_or(false, |d| !d.params().is_empty())
        })
    }

    fn show_body(
        &mut self,
        node_id: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<BgNode>,
    ) {
        let mut changed = false;
        let mut generic = false;
        if let Some(node) = snarl.get_node_mut(node_id) {
            let Some(mut kind) = kind_of(node) else {
                return;
            };
            match &mut kind {
                BgNodeKind::OnKey { action }
                | BgNodeKind::IsAction { action }
                | BgNodeKind::ActionPressed { action } => {
                    // Комбо действий карты ввода + свободный ввод (действие
                    // ещё не заведено в .geim, карта не назначена).
                    egui::ComboBox::from_id_salt(("bg_action", node_id))
                        .selected_text(action.as_str())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for a in &self.actions {
                                if ui.selectable_value(action, a.clone(), a).changed() {
                                    changed = true;
                                }
                            }
                        });
                    ui.add_sized(
                        [150.0, 18.0],
                        egui::TextEdit::singleline(action).hint_text("действие"),
                    );
                    changed = true; // ввод — посимвольно; снапшоты схлопнутся
                }
                BgNodeKind::AxisInput { axis } => {
                    egui::ComboBox::from_id_salt(("bg_axis", node_id))
                        .selected_text(axis.as_str())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for a in &self.axes {
                                if ui.selectable_value(axis, a.clone(), a).changed() {
                                    changed = true;
                                }
                            }
                        });
                    ui.add_sized(
                        [150.0, 18.0],
                        egui::TextEdit::singleline(axis).hint_text("ось"),
                    );
                    changed = true;
                }
                BgNodeKind::Delay { seconds } => {
                    ui.horizontal(|ui| {
                        ui.label("сек:");
                        if ui.add(egui::DragValue::new(seconds).speed(0.05)).changed() {
                            changed = true;
                        }
                    });
                }
                BgNodeKind::MoveTo {
                    radius,
                    half_height,
                    arrive,
                } => {
                    // Тело капсулы + радиус прибытия (порт «куда»/«скорость»
                    // — на пинах, как у MoveCharacter).
                    ui.horizontal(|ui| {
                        ui.label("R:");
                        if ui
                            .add(egui::DragValue::new(radius).speed(0.02).range(0.05..=2.0))
                            .changed()
                        {
                            changed = true;
                        }
                        ui.label("H:");
                        if ui
                            .add(
                                egui::DragValue::new(half_height)
                                    .speed(0.02)
                                    .range(0.05..=2.0),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.label("±:");
                        if ui
                            .add(egui::DragValue::new(arrive).speed(0.02).range(0.05..=3.0))
                            .changed()
                        {
                            changed = true;
                        }
                    });
                }
                BgNodeKind::Ragdoll { active } => {
                    // Вкл: тела костей в dynamic — кукла ведётся физикой,
                    // анимация молчит; выкл: обратно в kinematic, позы
                    // костей снова из аниматора.
                    if ui
                        .checkbox(active, "активен")
                        .on_hover_text(
                            "вкл: кукла ведётся физикой; выкл: тела kinematic, позы из аниматора",
                        )
                        .changed()
                    {
                        changed = true;
                    }
                }
                BgNodeKind::HasTag {
                    tag,
                    include_children,
                }
                | BgNodeKind::FindByTag {
                    tag,
                    include_children,
                } => {
                    // Тег — только из словаря проекта (закрытый реестр);
                    // значение вне словаря (старый .geb) показывается как есть.
                    egui::ComboBox::from_id_salt(("bg_tag", node_id))
                        .selected_text(tag.as_str())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for t in &self.tags {
                                if ui.selectable_value(tag, t.clone(), t).changed() {
                                    changed = true;
                                }
                            }
                        });
                    // Иерархический запрос: «ai.enemy» матчит и потомков
                    // («ai.enemy.ranged») — семантика префиксов.
                    if ui
                        .checkbox(include_children, "и дочерние")
                        .on_hover_text("матч по префиксу: «ai.enemy» захватывает «ai.enemy.ranged»")
                        .changed()
                    {
                        changed = true;
                    }
                }
                BgNodeKind::Chase {
                    target_tag,
                    include_children,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        ui.label("цель");
                        egui::ComboBox::from_id_salt(("bg_chase_tag", node_id))
                            .selected_text(target_tag.as_str())
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for t in &self.tags {
                                    if ui.selectable_value(target_tag, t.clone(), t).changed() {
                                        changed = true;
                                    }
                                }
                            });
                    });
                    if ui
                        .checkbox(include_children, "и дочерние")
                        .on_hover_text("матч по префиксу: «ai.enemy» захватывает «ai.enemy.ranged»")
                        .changed()
                    {
                        changed = true;
                    }
                }
                BgNodeKind::AddTag { tag } | BgNodeKind::RemoveTag { tag } => {
                    // Тег — только из словаря проекта (закрытый реестр).
                    egui::ComboBox::from_id_salt(("bg_tag", node_id))
                        .selected_text(tag.as_str())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for t in &self.tags {
                                if ui.selectable_value(tag, t.clone(), t).changed() {
                                    changed = true;
                                }
                            }
                        });
                }
                // Боевой слой на переменных графа: какую f32-переменную цели
                // бьёт/читает нода. Дефолт «hp» — обычно её и объявляют в .geb.
                BgNodeKind::Damage { var }
                | BgNodeKind::Heal { var }
                | BgNodeKind::SetHealth { var }
                | BgNodeKind::GetHealth { var }
                | BgNodeKind::Weapon { var, .. } => {
                    ui.horizontal(|ui| {
                        ui.label("переменная");
                        ui.add_sized(
                            [90.0, 18.0],
                            egui::TextEdit::singleline(var).hint_text("hp"),
                        );
                    });
                    changed = true; // ввод — посимвольно; снапшоты схлопнутся
                }
                // Связь .geb: имя пользовательского события (SendEvent/OnEvent).
                BgNodeKind::SendEvent { event } | BgNodeKind::OnEvent { event } => {
                    ui.horizontal(|ui| {
                        ui.label("событие");
                        ui.add_sized(
                            [110.0, 18.0],
                            egui::TextEdit::singleline(event).hint_text("имя"),
                        );
                    });
                    changed = true;
                }
                // Вызов подграфа: путь .geb (комбо по графам + ввод) и
                // имена переменных под четыре data-слота (пусто — слот
                // не передаётся).
                BgNodeKind::RunGraph {
                    path,
                    f32_var,
                    bool_var,
                    vec3_var,
                    entity_var,
                } => {
                    changed |= self.str_combo(
                        ui,
                        path,
                        node_id,
                        "путь",
                        &self.graphs,
                        Some("behaviors/x.geb"),
                    );
                    ui.horizontal(|ui| {
                        ui.label("← число в");
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(f32_var).hint_text("—"),
                        );
                        ui.label("флаг в");
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(bool_var).hint_text("—"),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("← вектор в");
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(vec3_var).hint_text("—"),
                        );
                        ui.label("сущность в");
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(entity_var).hint_text("—"),
                        );
                    });
                    changed = true;
                }
                BgNodeKind::SpawnObject { mesh, .. } => {
                    // Ввод пути — посимвольно; снапшоты схлопнутся.
                    changed |= self.str_combo(
                        ui,
                        mesh,
                        node_id,
                        "меш",
                        &self.meshes,
                        Some("procedural:cube"),
                    );
                }
                BgNodeKind::PlaySound {
                    buffer,
                    bus,
                    trim_start,
                    trim_end,
                }
                | BgNodeKind::PlaySoundLoop {
                    buffer,
                    bus,
                    trim_start,
                    trim_end,
                } => {
                    // Комбо по библиотеке мира + ручной ввод (procedural:*,
                    // свежий импорт, которого ещё нет в списке).
                    egui::ComboBox::from_id_salt(("bg_buffer", node_id))
                        .selected_text(buffer.as_str())
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            for key in &self.buffers {
                                ui.selectable_value(buffer, key.clone(), key);
                            }
                        });
                    ui.add_sized(
                        [160.0, 18.0],
                        egui::TextEdit::singleline(buffer).hint_text("assets/sounds/x.wav"),
                    );
                    changed = true; // ввод — посимвольно; снапшоты схлопнутся

                    // Шина микшера: «Мастер» (пусто) + шины проекта; имя,
                    // которого нет в списке (переименована/удалена),
                    // показывается как есть и даёт фолбэк 1.0.
                    ui.horizontal(|ui| {
                        ui.label("шина");
                        // changed() кнопки комбобокса при выборе пункта не
                        // выставляется — ловим на selectable_value.
                        let mut bus_picked = false;
                        egui::ComboBox::from_id_salt(("bg_bus", node_id))
                            .selected_text(if bus.is_empty() {
                                "Мастер".to_string()
                            } else {
                                bus.clone()
                            })
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                bus_picked |=
                                    ui.selectable_value(bus, String::new(), "Мастер").changed();
                                for name in &self.buses {
                                    bus_picked |=
                                        ui.selectable_value(bus, name.clone(), name).changed();
                                }
                            });
                        if bus_picked {
                            changed = true;
                        }
                    });

                    // Waveform-трим: стрип по декодированному PCM (Symphonia/
                    // hound декодят на импорте — сэмплы уже в RAM) + ручки
                    // региона. Нет ассета в библиотеке — только поля ввода.
                    let asset = self.audio.id_of(buffer).map(|i| self.audio.asset(i));
                    let env = self.wave_cache.get(&self.audio, buffer);
                    if let (Some(asset), Some(env)) = (asset, env) {
                        // Тьюпл-прокладка: поля ноды нельзя собрать в &mut
                        // кортеж напрямую — пишем обратно после стрипа.
                        let mut t = (*trim_start, *trim_end);
                        if crate::waveform::trim_strip(
                            ui,
                            ("bg_wave", node_id),
                            asset,
                            &env,
                            &mut t,
                        ) {
                            changed = true; // драг ручки: схлопнется в undo
                        }
                        *trim_start = t.0;
                        *trim_end = t.1;
                        let dur = asset.duration_secs();
                        ui.horizontal(|ui| {
                            if ui
                                .button("▶")
                                .on_hover_text("Прослушать трим-регион")
                                .clicked()
                            {
                                self.preview_req
                                    .push((buffer.clone(), *trim_start, *trim_end));
                            }
                            ui.label("нач");
                            if ui
                                .add(
                                    egui::DragValue::new(trim_start)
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
                                    egui::DragValue::new(trim_end)
                                        .speed(0.02)
                                        .range(0.0..=dur.max(0.0))
                                        .suffix(" с"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        });
                    }
                }
                BgNodeKind::SetVar { var } | BgNodeKind::GetVar { var } => {
                    ui.add_sized(
                        [140.0, 18.0],
                        egui::TextEdit::singleline(var).hint_text("имя"),
                    );
                    changed = true;
                }
                BgNodeKind::PlayAnim { clip } | BgNodeKind::StopAnim { clip } => {
                    ui.add_sized(
                        [140.0, 18.0],
                        egui::TextEdit::singleline(clip).hint_text("тег или имя клипа"),
                    );
                    changed = true; // строка — посимвольно; снапшоты схлопнутся
                }
                BgNodeKind::PlayNla { nla } => {
                    changed |=
                        self.str_combo(ui, nla, node_id, "nla", &self.nlas, Some("путь .genla"));
                }
                BgNodeKind::SetNlaIkTarget { strip } => {
                    ui.add_sized(
                        [140.0, 18.0],
                        egui::TextEdit::singleline(strip)
                            .hint_text("имя ИК-стрипа (цель «скрипт»)"),
                    );
                    changed = true;
                }
                BgNodeKind::PlayMachineAnim { entry } | BgNodeKind::StopMachineAnim { entry } => {
                    ui.add_sized(
                        [140.0, 18.0],
                        egui::TextEdit::singleline(entry).hint_text("имя записи .geam"),
                    );
                    changed = true; // строка — посимвольно; снапшоты схлопнутся
                }
                // Этап B: фильтр по имени записи (пусто — любая запись).
                BgNodeKind::OnMachineEvent { entry } => {
                    ui.add_sized(
                        [140.0, 18.0],
                        egui::TextEdit::singleline(entry).hint_text("имя записи (пусто — любая)"),
                    );
                    changed = true;
                }
                // Этап E: фильтры по имени записи и имени события/маркера
                // (пусто — любые).
                BgNodeKind::OnMachineAnimEvent { entry, event } => {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(entry).hint_text("запись"),
                        );
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(event).hint_text("событие"),
                        );
                    });
                    changed = true;
                }
                BgNodeKind::OnMachineMarker { entry, marker } => {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(entry).hint_text("запись"),
                        );
                        ui.add_sized(
                            [70.0, 18.0],
                            egui::TextEdit::singleline(marker).hint_text("маркер"),
                        );
                    });
                    changed = true;
                }
                BgNodeKind::SetMachine { path } => {
                    changed |= self.str_combo(
                        ui,
                        path,
                        node_id,
                        "машина",
                        &self.machines,
                        Some("путь .geam (пусто — снять)"),
                    );
                }
                // Этап C: глобальный темп кроссфейдов машин (1.0 — штатно).
                BgNodeKind::SetMachineFade { scale } => {
                    ui.add(egui::DragValue::new(scale).speed(0.01).range(0.0..=10.0));
                    changed = true;
                }
                // Этап D: имя параметра графа состояний (значение — портом).
                BgNodeKind::SetMachineParamF32 { param }
                | BgNodeKind::SetMachineParamBool { param }
                | BgNodeKind::GetMachineParam { param } => {
                    ui.add_sized(
                        [140.0, 18.0],
                        egui::TextEdit::singleline(param).hint_text("имя параметра .geam"),
                    );
                    changed = true;
                }
                BgNodeKind::Log { text } => {
                    ui.add_sized([140.0, 18.0], egui::TextEdit::singleline(text));
                    changed = true;
                }
                BgNodeKind::Compare { op } => {
                    ui.horizontal(|ui| {
                        for (candidate, label) in [
                            (CompareOp::Less, "<"),
                            (CompareOp::Greater, ">"),
                            (CompareOp::Equal, "="),
                        ] {
                            if ui.selectable_label(*op == candidate, label).clicked() {
                                *op = candidate;
                                changed = true;
                            }
                        }
                    });
                }
                BgNodeKind::ConstantScalar { value } => {
                    if ui.add(egui::DragValue::new(value).speed(0.05)).changed() {
                        changed = true;
                    }
                }
                BgNodeKind::ConstantBool { value } => {
                    if ui.checkbox(value, "").changed() {
                        changed = true;
                    }
                }
                BgNodeKind::ConstantVec3 { value } => {
                    for (axis, name) in value.iter_mut().zip(["x", "y", "z"]) {
                        ui.horizontal(|ui| {
                            ui.label(name);
                            if ui.add(egui::DragValue::new(axis).speed(0.05)).changed() {
                                changed = true;
                            }
                        });
                    }
                }
                _ => {
                    // Вид без рукописного тела — параметрические редакторы
                    // по спекам реестра: новая нода получает тело сама.
                    generic = self.show_body_generic(node, ui);
                }
            }
            // Запись обратно в v2: правки рукописного тела — в карту
            // параметров (kind реконструирован и отредактирован локально).
            // Generic-ветка правит node.params на месте — kind не пишем,
            // перетёр бы её правки.
            if !generic {
                let id = node.id;
                let pos = node.pos;
                *node = node_from_kind(kind, id, pos);
            }
        }
        if changed {
            self.events.changed = true;
        }
    }

    /// Валидация коннекта: строгая типизация (exec только в exec, данные —
    /// своего сорта). Data-вход один — прежнее ребро вытесняется; exec-вход
    /// принимает несколько (порядок исполнения — канонический).
    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<BgNode>) {
        let (want, is_exec_in) = match snarl.get_node(to.id.node) {
            Some(n) => match kind_of(n).and_then(|k| {
                k.inputs()
                    .get(to.id.input as usize)
                    .map(|p| (p.ty, p.ty == BgType::Exec))
            }) {
                Some(pair) => pair,
                None => return,
            },
            None => return,
        };
        let got = match snarl.get_node(from.id.node) {
            Some(n) => match kind_of(n)
                .and_then(|k| k.outputs().get(from.id.output as usize).map(|p| p.ty))
            {
                Some(ty) => ty,
                None => return,
            },
            None => return,
        };
        if got != want {
            return;
        }
        if !is_exec_in {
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
        if ui.button("Удалить").clicked() {
            ui.close();
            snarl.remove_node(node);
            self.events.changed = true;
        }
    }
}

/// (имя, тип) порта ноды: вход или выход из портовой таблицы.
fn port_of(
    snarl: &Snarl<BgNode>,
    idx: egui_snarl::NodeId,
    port: u32,
    out: bool,
) -> (&'static str, BgType) {
    let table: &[BgPort] = match snarl.get_node(idx) {
        Some(n) if out => kind_of(n).map_or(&[], |k| k.outputs()),
        Some(n) => kind_of(n).map_or(&[], |k| k.inputs()),
        None => &[],
    };
    table
        .get(port as usize)
        .map(|p| (p.name, p.ty))
        .unwrap_or(("?", BgType::F32))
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
    let panel = &mut session.behavior_panel;

    let mut open = session.behavior_editor_open;
    // Снимок «до» кадра — на случай структурной правки в нём.
    let before = panel.model().to_geb_string().unwrap_or_default();
    let mut changed = false;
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
                debug_uid,
                &mut changed,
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
                    debug_uid,
                    &mut changed,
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
    if changed && open {
        let after = panel.model().to_geb_string().unwrap_or_default();
        if before != after {
            session.push_behavior_graph(rel.clone(), before, after);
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

/// Тело редактора — общее для дока и плавающего окна (этап 29).
fn body_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    world: &mut World,
    debug_uid: Option<u64>,
    changed: &mut bool,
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
    ui.horizontal(|ui| {
        ui.label("Имя:");
        if ui.text_edit_singleline(&mut panel.name).changed() {
            *changed = true;
        }
        ui.separator();
        if ui.button("Сохранить (Ctrl+S)").clicked() {
            *save_requested = true;
        }
        ui.toggle_value(&mut panel.errors_open, "Ошибки");
        ui.toggle_value(&mut panel.debug.open, "🐞 Отладка")
            .on_hover_text(
                "Оверлей отладчика: трассировка узлов, значения пинов, журнал исполнения",
            );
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
    let mut remove: Option<usize> = None;
    for (i, v) in panel.vars.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add_sized([80.0, 18.0], egui::TextEdit::singleline(&mut v.name));
            // Пока редактируется drag'ом только f32 (vec3/bool — в 34d).
            if let BgValue::F32(value) = &mut v.value {
                if ui.add(egui::DragValue::new(value).speed(0.05)).changed() {
                    var_changed = true;
                }
            }
            if ui.button("✕").on_hover_text("Удалить переменную").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        panel.vars.remove(i);
        var_changed = true;
    }
    if ui.button("+ Переменная").clicked() {
        panel.vars.push(BgVar {
            name: format!("переменная{}", panel.vars.len()),
            value: BgValue::F32(0.0),
        });
        var_changed = true;
    }
    if var_changed {
        *changed = true;
    }
    if panel.errors_open {
        match panel.diagnostics() {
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
    // Журнал — нижняя полоса ДО канваса. Высота из ОСТАТКА (кап 120, пол
    // канваса 160): оверлей съедает место канваса, а не добавляет спрос —
    // иначе включение Отладки растягивает окно (ratchet Resize в egui:
    // desired_size растёт под контент, но не сжимается).
    if panel.debug.open {
        let journal_h = (ui.available_height() - 160.0).clamp(0.0, 120.0);
        if journal_h >= 44.0 {
            debug_journal_ui(ui, panel, snapshot.as_ref(), journal_h);
        }
    }
    let mut style = crate::theme::snarl_style();
    // Здесь треугольник — родной snarl-иконкой (свой рисует только
    // шейдер-граф).
    style.collapsible = Some(true);
    let mut events = Events::default();
    let mut viewer = GraphViewer {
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
                            .and_then(|(_, n)| kind_of(n).map(|k| k.title().to_string()))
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

    /// snarl-модель ↔ BehaviorGraph без потерь: загрузка в панель и
    /// пересборка дают канонически равный граф (включая переменные).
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
        assert!(panel.diagnostics().is_ok());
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
            panel.diagnostics().is_err(),
            "необъявленная переменная — ошибка"
        );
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
            let needs_graph_vars = def.params().iter().any(|s| {
                matches!(
                    s.options,
                    Some(BgParamOptions::GraphVarF32 | BgParamOptions::GraphVarVec3)
                )
            });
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
    fn show_body_generic(&self, node: &mut BgNode, ui: &mut egui::Ui) -> bool {
        let Some(def) = bg_registry().get(&node.kind) else {
            return false;
        };
        let prefixes = def.param_map_prefixes().to_vec();
        let mut changed = false;
        for spec in def.params() {
            // Открытые карты (params.*) и вложенные (fx.*) — у них свои
            // тела/тулкиты; здесь только плоские параметры.
            if spec.name.contains('.') || prefixes.iter().any(|p| spec.name.starts_with(p)) {
                continue;
            }
            let mut value = node
                .params
                .get(spec.name)
                .cloned()
                .unwrap_or_else(|| default_of(spec));
            let mut edited = false;
            ui.horizontal(|ui| {
                ui.label(spec.name);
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
    /// источник вариантов — по опциям (комбо + свободный ввод, паритет
    /// рукописных тел).
    fn param_value_ui(
        &self,
        spec: &crate::behavior_graph::BgParamSpec,
        value: &mut crate::behavior_graph::BgParamValue,
        ui: &mut egui::Ui,
        salt: u64,
    ) -> bool {
        use crate::behavior_graph::{BgParamOptions, BgParamValue};
        match value {
            BgParamValue::Bool(v) => ui.checkbox(v, "").changed(),
            BgParamValue::F32(v) => ui.add(egui::DragValue::new(v).speed(0.05)).changed(),
            BgParamValue::Int(v) => ui.add(egui::DragValue::new(v).speed(1.0)).changed(),
            BgParamValue::Vec3(a) => a
                .iter_mut()
                .any(|axis| ui.add(egui::DragValue::new(axis).speed(0.05)).changed()),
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
                Some(BgParamOptions::Actions) => {
                    self.str_combo(ui, v, salt, spec.name, &self.actions, None)
                }
                Some(BgParamOptions::Axes) => {
                    self.str_combo(ui, v, salt, spec.name, &self.axes, None)
                }
                Some(BgParamOptions::Tags) => {
                    self.str_combo(ui, v, salt, spec.name, &self.tags, None)
                }
                Some(BgParamOptions::SoundBuffer) => {
                    self.str_combo(ui, v, salt, spec.name, &self.buffers, None)
                }
                Some(BgParamOptions::AudioBus) => {
                    self.str_combo(ui, v, salt, spec.name, &self.buses, None)
                }
                // Tool-пути: комбо по базе ассетов + свободный ввод
                // (procedural:*, свежий импорт). Сегодня все четыре вида
                // с этими опциями уходят в рукописные тела — ветка живёт
                // для будущих видов реестра.
                Some(BgParamOptions::GraphPath) => {
                    self.str_combo(ui, v, salt, spec.name, &self.graphs, None)
                }
                Some(BgParamOptions::MeshPath) => {
                    self.str_combo(ui, v, salt, spec.name, &self.meshes, None)
                }
                Some(BgParamOptions::MachinePath) => {
                    self.str_combo(ui, v, salt, spec.name, &self.machines, None)
                }
                Some(BgParamOptions::NlaPath) => {
                    self.str_combo(ui, v, salt, spec.name, &self.nlas, None)
                }
                // Свободные строки без источников — ввод.
                _ => ui
                    .add_sized([150.0, 18.0], egui::TextEdit::singleline(v))
                    .changed(),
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
