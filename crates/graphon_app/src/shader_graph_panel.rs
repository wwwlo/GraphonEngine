//! Редактор шейдер-графов (этап SG6): плавающее окно на egui-snarl.
//!
//! Модель графа — [`ShaderGraph`] (graphon_render); snarl хранит живую копию
//! нод и позиции. После каждого кадра модель пересобирается из snarl;
//! структурные правки пишутся в undo снапшотами YAML-текста .gsg
//! (Command::ShaderGraph, цепочка сливается по rel). Запись на диск —
//! кнопка «Сохранить».

use egui_snarl::ui::{PinInfo, SnarlPin, SnarlStyle, SnarlViewer};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};

use graphon_render::shader_graph::{
    self, SgCmp, SgFold, SgKind, SgNode, SgNodeKind, SgPortVal, SgType, ShaderGraph,
};

use crate::editor::windows::{DockSide, DockSpec};
use crate::editor::EditorSession;
use crate::world::World;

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
    /// Показать сгенерированный WGSL.
    pub wgsl_open: bool,
    /// Показать колонку «Детали» (аналог Details в UE Material Editor).
    pub details_open: bool,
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
}

impl Default for PanelState {
    fn default() -> Self {
        PanelState {
            snarl: Snarl::new(),
            loaded: None,
            name: String::new(),
            kind: SgKind::Surface,
            params: Vec::new(),
            wgsl_open: false,
            details_open: true,
            selected: Vec::new(),
            defaults_edit: None,
            instance_loaded: None,
            instance: None,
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

    fn load_from(&mut self, g: ShaderGraph, rel: &str) {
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
        self.kind = g.kind;
        self.params = g.params.clone();
        self.loaded = Some(rel.to_string());
        // Граф вытесняет режим инстанса (SG17c).
        self.instance_loaded = None;
        self.instance = None;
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
        ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: self.kind,
            name: self.name.clone(),
            params: self.params.clone(),
            nodes,
            edges,
            // Ресурсы/entry свободного графа (SG20a) панель пока не правит —
            // модель из открытого ассета сохраняется целиком (SG20f).
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        }
    }

    /// Сгенерированный WGSL + ошибка (кодоген/naga).
    pub fn generated(&self) -> (String, Option<String>) {
        let g = self.model();
        // Свободный граф (SG20a): шаблона нет — свой кодоген.
        if g.kind == shader_graph::SgKind::Free {
            return match graphon_render::shader_graph_universal::free_source(&g, &[]) {
                Ok(src) => {
                    let err = shader_graph::validate_wgsl(&src).err();
                    (src, err)
                }
                Err(reason) => (String::new(), Some(reason)),
            };
        }
        let (template, _) = shader_graph::template_for(g.kind);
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
        let g = self.model();
        let (template, _) = shader_graph::template_for(g.kind);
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

/// Расширение rel-пути графа (SG19b): .gsf — функция.
fn rel_sfx(rel: Option<&str>) -> &str {
    rel.and_then(|r| r.rsplit('.').next()).unwrap_or("")
}

/// Экспорт сгенерированного WGSL (SG14c): рядом с .gsg появляется
/// <stem>.wgsl — его можно править текстом и импортировать обратно
/// («Импорт как граф»). Для несохранённого графа — ошибка.
fn export_wgsl(panel: &PanelState) -> Result<String, String> {
    let rel = panel
        .loaded
        .as_deref()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "экспорт: сначала сохрани .gsg (Ctrl+S)".to_string())?;
    let (src, err) = panel.export_source();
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
fn pin_color(t: SgType) -> egui::Color32 {
    match t {
        SgType::Scalar => egui::Color32::from_rgb(0xa0, 0xa6, 0xb0),
        SgType::Vec2 => egui::Color32::from_rgb(0x8a, 0xc0, 0x8a),
        SgType::Vec3 => egui::Color32::from_rgb(0xd8, 0xa8, 0x68),
        SgType::Vec4 => egui::Color32::from_rgb(0xc0, 0x78, 0x78),
        SgType::Bool => egui::Color32::from_rgb(0x9a, 0x8e, 0xdc),
        SgType::BoolVec2 => egui::Color32::from_rgb(0x86, 0x7c, 0xcc),
        SgType::BoolVec3 => egui::Color32::from_rgb(0x74, 0x6a, 0xbc),
        SgType::BoolVec4 => egui::Color32::from_rgb(0x62, 0x58, 0xac),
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
}

impl<'a> SnarlViewer<SgNode> for GraphViewer<'a> {
    fn title(&mut self, node: &SgNode) -> String {
        // Параметры (SG8) — с именем: узлов-параметров может быть много.
        match &node.kind {
            SgNodeKind::ParamScalar { name } => return format!("№ {name}"),
            SgNodeKind::ParamColor { name } => return format!("№ {name}"),
            SgNodeKind::ParamTexture { name } => return format!("№ {name}"),
            SgNodeKind::StaticSwitch { name } => return format!("? {name}"),
            _ => {}
        }
        node.kind.title().to_string()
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
                    // SG12: у цикла — результат и индекс; у огня — данные.
                    SgNodeKind::Loop { .. } => ["out", "i"][pin.id.output as usize % 2],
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
                        egui::Color32::from_rgb(0xd0, 0xa0, 0x40),
                        "нет в библиотеке — белый слой",
                    );
                }
            }
            SgNodeKind::Loop { fold } => {
                // Операция свёртки цикла (SG12): сумма / минимум / максимум.
                egui::ComboBox::from_id_salt(("sg_fold", node_id))
                    .selected_text(match fold {
                        SgFold::Add => "сумма",
                        SgFold::Min => "минимум",
                        SgFold::Max => "максимум",
                    })
                    .show_ui(ui, |ui| {
                        for (f, label) in [
                            (SgFold::Add, "сумма"),
                            (SgFold::Min, "минимум"),
                            (SgFold::Max, "максимум"),
                        ] {
                            ui.selectable_value(fold, f, label);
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
                    ui.colored_label(
                        egui::Color32::from_rgb(0xd0, 0xa0, 0x40),
                        "маска: 1–4 символа xyzw",
                    );
                }
            }
            SgNodeKind::Compare { op } => {
                // Операция сравнения (SG13b).
                egui::ComboBox::from_id_salt(("sg_cmp", node_id))
                    .selected_text(op.op_label())
                    .show_ui(ui, |ui| {
                        for (o, label) in [
                            (SgCmp::Less, "<"),
                            (SgCmp::LessEqual, "<="),
                            (SgCmp::Greater, ">"),
                            (SgCmp::GreaterEqual, ">="),
                            (SgCmp::Equal, "="),
                            (SgCmp::NotEqual, "≠"),
                        ] {
                            ui.selectable_value(op, o, label);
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
        snarl.disconnect(from.id, to.id);
        self.events.changed = true;
    }

    /// Палитра нод: правый клик по фону, категории.
    fn show_graph_menu(&mut self, pos: egui::Pos2, ui: &mut egui::Ui, snarl: &mut Snarl<SgNode>) {
        ui.set_min_width(150.0);
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = snarl.nodes().map(|n| n.id).max().unwrap_or(0) + 1;
        let mut spawn: Option<SgNodeKind> = None;
        // Ноды чужого класса не предлагаются (SG15): compute-шаблон не
        // биндит фрагментные ресурсы и наоборот. Vertex-стадия (SG18b):
        // vertex-only ноды — только surface-графу.
        let panel_kind = self.kind;
        let pick = |ui: &mut egui::Ui, k: SgNodeKind| -> Option<SgNodeKind> {
            let allowed = if panel_kind == SgKind::Compute {
                !k.fragment_only()
            } else {
                !k.compute_only()
            } && (panel_kind == SgKind::Surface || !k.vertex_only());
            if !allowed {
                return None;
            }
            ui.button(k.title()).clicked().then_some(k)
        };
        ui.menu_button("Входы", |ui| {
            for k in [
                SgNodeKind::Uv,
                SgNodeKind::WorldPos,
                SgNodeKind::Normal,
                SgNodeKind::TangentWorld,
                SgNodeKind::Time,
                SgNodeKind::ObjectAlbedo,
                SgNodeKind::ObjectRoughness,
                SgNodeKind::ObjectMetalness,
                SgNodeKind::ObjectEmissive,
                // Vertex-стадия (SG18b): входы vs-функции, только surface
                // (фильтр в pick).
                SgNodeKind::VertexPosition,
                SgNodeKind::VertexNormal,
                SgNodeKind::VertexTangent,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
            // Кастомные параметры (42a/42b): пины — снапшот layout'а
            // проекта, только surface-графам (буферы блоков биндит
            // geometry-группа).
            if panel_kind == SgKind::Surface {
                let surface = SgNodeKind::SurfaceParameters {
                    params: self.custom.clone(),
                };
                if let Some(k) = pick(ui, surface) {
                    spawn = Some(k);
                }
                let material = SgNodeKind::MaterialParameters {
                    params: self.custom_material.clone(),
                };
                if let Some(k) = pick(ui, material) {
                    spawn = Some(k);
                }
            }
        });
        ui.menu_button("Текстуры и экран", |ui| {
            for k in [
                SgNodeKind::SampleTexture,
                SgNodeKind::ConstantTexture {
                    path: String::new(),
                },
                SgNodeKind::SampleNormal,
                SgNodeKind::SceneColor,
                SgNodeKind::SampleTextureLevel,
                SgNodeKind::SceneDepth,
                SgNodeKind::TextureLoad,
                SgNodeKind::TextureDimensions,
                SgNodeKind::LinearDepth,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        // Compute-ноды (SG15b): чтения фиксированных биндингов
        // compute_graph.wgsl — предлагаются только compute-графу
        // (фильтр в pick), категория дублирует это в названии.
        ui.menu_button("Compute", |ui| {
            for k in [
                SgNodeKind::PixelCoord,
                SgNodeKind::DepthLoad,
                SgNodeKind::Gbuffer1Load,
                SgNodeKind::PyramidLoad,
                SgNodeKind::TextureLevels,
                SgNodeKind::ChainLoad,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        ui.menu_button("Математика", |ui| {
            for k in [
                SgNodeKind::Add,
                SgNodeKind::Subtract,
                SgNodeKind::Multiply,
                SgNodeKind::Divide,
                SgNodeKind::Min,
                SgNodeKind::Max,
                SgNodeKind::Power,
                SgNodeKind::Lerp,
                SgNodeKind::SmoothStep,
                SgNodeKind::Remap,
                SgNodeKind::Clamp,
                SgNodeKind::Step,
                SgNodeKind::Dot,
                SgNodeKind::Distance,
                SgNodeKind::Cross,
                SgNodeKind::Normalize,
                SgNodeKind::Length,
                SgNodeKind::Reflect,
                SgNodeKind::Fresnel,
                SgNodeKind::Sqrt,
                SgNodeKind::InverseSqrt,
                SgNodeKind::Exp,
                SgNodeKind::Exp2,
                SgNodeKind::Log,
                SgNodeKind::Log2,
                SgNodeKind::Mod,
                SgNodeKind::Sign,
                SgNodeKind::Ceil,
                SgNodeKind::Round,
                SgNodeKind::Trunc,
                SgNodeKind::Atan,
                SgNodeKind::Atan2,
                SgNodeKind::Asin,
                SgNodeKind::Acos,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        // Хелперы движка (SG13e): вызовы функций common.wgsl — та же
        // семантика, что у рукописных пассов (реконструкция позиций, небо,
        // хэш, ACES/грейд/виньетка композита).
        ui.menu_button("Движок", |ui| {
            for k in [
                SgNodeKind::WorldFromDepth,
                SgNodeKind::ViewFromDepth,
                SgNodeKind::ProjectToUv,
                SgNodeKind::EdgeFade,
                SgNodeKind::Hash12,
                SgNodeKind::SkyRadiance,
                SgNodeKind::OctDecode,
                SgNodeKind::OctNormalWorld,
                SgNodeKind::PointLightFalloff,
                SgNodeKind::FresnelSchlickVec,
                SgNodeKind::AcesTonemap,
                SgNodeKind::Grade,
                SgNodeKind::Vignette,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        // Логика (SG13b): сравнения и select для ветвлений, any/all —
        // сведе́ние bool-вектора к скаляру (NaN-guard `any(p != p)`).
        ui.menu_button("Логика", |ui| {
            for k in [
                SgNodeKind::Compare { op: SgCmp::Less },
                SgNodeKind::Select,
                SgNodeKind::And,
                SgNodeKind::Or,
                SgNodeKind::Not,
                SgNodeKind::Any,
                SgNodeKind::All,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        ui.menu_button("Функции", |ui| {
            for k in [
                SgNodeKind::OneMinus,
                SgNodeKind::Saturate,
                SgNodeKind::Abs,
                SgNodeKind::Fract,
                SgNodeKind::Floor,
                SgNodeKind::Sin,
                SgNodeKind::Cos,
                SgNodeKind::Tan,
                SgNodeKind::TangentNormalToWorld,
                SgNodeKind::SplitVec2,
                SgNodeKind::SplitVec3,
                SgNodeKind::SplitVec4,
                SgNodeKind::CombineVec2,
                SgNodeKind::CombineVec3,
                SgNodeKind::CombineVec4,
                SgNodeKind::Swizzle {
                    mask: "xyz".to_string(),
                },
                SgNodeKind::Dpdx,
                SgNodeKind::Dpdy,
                SgNodeKind::Fwidth,
                SgNodeKind::Luminance,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        ui.menu_button("Константы", |ui| {
            for k in [
                SgNodeKind::ConstantScalar { value: 0.5 },
                SgNodeKind::ConstantColor {
                    value: [1.0, 1.0, 1.0],
                },
                SgNodeKind::ConstantVec2 { value: [0.0, 0.0] },
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        // Освещение (SG12): данные света кадра + аттенюация тени. Ноды
        // читают те же uniform, что и deferred-пасс; точечные — через тело
        // цикла (PointLightByIndex живёт внутри Loop).
        ui.menu_button("Освещение", |ui| {
            for k in [
                SgNodeKind::SunDirection,
                SgNodeKind::SunColor,
                SgNodeKind::AmbientSky,
                SgNodeKind::AmbientGround,
                SgNodeKind::CameraPos,
                SgNodeKind::FovTan,
                SgNodeKind::CameraAspect,
                SgNodeKind::NumPointLights,
                SgNodeKind::PointLightByIndex,
                SgNodeKind::ShadowAtten,
            ] {
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        ui.menu_button("Циклы", |ui| {
            // Свёртка по умолчанию — сумма (типовой цикл по огням).
            if let Some(k) = pick(ui, SgNodeKind::Loop { fold: SgFold::Add }) {
                spawn = Some(k);
            }
        });
        // Функции .gsf (SG19b): вход/выход — в редакторе функции,
        // вызов — в surface-графах (сигнатура — в «Детали»).
        ui.menu_button("Функции .gsf", |ui| {
            if panel_kind == SgKind::Function {
                if ui.button("Вход функции").clicked() {
                    spawn = Some(SgNodeKind::FunctionInput {
                        name: "arg".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    });
                }
                if ui.button("Функция (выход)").clicked() {
                    spawn = Some(SgNodeKind::FunctionOutput {
                        outputs: vec![shader_graph::SgFnPin {
                            name: "out".into(),
                            ty: "vec3f".into(),
                            default: String::new(),
                        }],
                    });
                }
            } else if panel_kind == SgKind::Surface && ui.button("Вызов функции").clicked()
            {
                spawn = Some(SgNodeKind::FunctionCall {
                    name: String::new(),
                    uid: 0,
                    path: String::new(),
                    args: Vec::new(),
                    rets: Vec::new(),
                });
            }
        });
        // Параметры (SG8): по ноде на объявленное имя — тип из значения.
        // Переключатели — по статическим параметрам (SG11b).
        let statics: Vec<&shader_graph::SgParam> =
            self.params.iter().filter(|p| p.is_static).collect();
        if !statics.is_empty() {
            ui.menu_button("Переключатели", |ui| {
                for p in statics {
                    let k = SgNodeKind::StaticSwitch {
                        name: p.name.clone(),
                    };
                    if let Some(k) = pick(ui, k) {
                        spawn = Some(k);
                    }
                }
            });
        }
        ui.menu_button("Параметры", |ui| {
            if self.params.is_empty() {
                ui.label(egui::RichText::new("объяви в тулбаре «Параметры»").weak());
            }
            for p in self.params {
                let k = match p.default {
                    shader_graph::SgParamValue::Scalar(_) => SgNodeKind::ParamScalar {
                        name: p.name.clone(),
                    },
                    shader_graph::SgParamValue::Color(_) => SgNodeKind::ParamColor {
                        name: p.name.clone(),
                    },
                    shader_graph::SgParamValue::Texture(_) => SgNodeKind::ParamTexture {
                        name: p.name.clone(),
                    },
                };
                if let Some(k) = pick(ui, k) {
                    spawn = Some(k);
                }
            }
        });
        ui.separator();
        // Выходы (SG18b): surface-граф — master stack как в Unity, две ноды
        // (фрагмент и вершина); остальным классам — одна по классу.
        let out_kinds: &[SgNodeKind] = match self.kind {
            SgKind::Surface => &[SgNodeKind::SurfaceOutput, SgNodeKind::VertexOutput],
            SgKind::Glass => &[SgNodeKind::GlassOutput],
            SgKind::Post => &[SgNodeKind::PostOutput],
            SgKind::Compute => &[SgNodeKind::ComputeOutput],
            // Функция (SG19): выход в палитре — «Функция (выход)».
            SgKind::Function => &[SgNodeKind::FunctionOutput {
                outputs: Vec::new(),
            }],
            // Свободный граф (SG20a): выход — FreeOutput.
            SgKind::Free => &[SgNodeKind::FreeOutput {
                outputs: Vec::new(),
            }],
        };
        for k in out_kinds {
            if let Some(x) = pick(ui, k.clone()) {
                spawn = Some(x);
            }
        }
        if let Some(kind) = spawn {
            snarl.insert_node(pos, SgNode::new(next_id, [pos.x, pos.y], kind));
            self.events.changed = true;
        }
    }

    fn has_node_menu(&mut self, _node: &SgNode) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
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
    if rel.is_empty() {
        session.shader_panel.ensure_blank();
    } else {
        session.shader_panel.ensure_loaded(&rel);
    }
    // Заголовок/прямоугольник окна (39e) — ДО заёма panel.
    let float_title =
        (!docked).then(|| format!("{} — {}", crate::editor::WIN_SHADER_GRAPH, session.shader_panel.name));
    let saved = float_title.as_deref().and_then(|t| session.float_rects.get(t).copied());
    let panel = &mut session.shader_panel;

    let mut open = session.shader_editor_open;
    // Снимок «до» кадра — на случай структурной правки в нём.
    let before = panel.model().to_gsg_string().unwrap_or_default();
    let mut changed = false;
    let mut save_requested = false;
    // Захват прямоугольника — отложенный (panel держит заём session).
    let mut captured: Option<(String, egui::Rect)> = None;

    let dock_rect = if docked {
        crate::editor::docked_window_ui(&SHADER_SPEC, ui, true, true, |ui| {
            body_ui(ui, world, panel, &mut changed, &mut save_requested)
        })
    } else {
        let title = float_title.clone().expect("проверено выше");
        let out = crate::editor::floating_window_ui(
            &SHADER_SPEC,
            ui,
            open,
            false,
            title.clone(),
            saved,
            |ui| body_ui(ui, world, panel, &mut changed, &mut save_requested),
        );
        if let Some(rect) = out.shown {
            captured = Some((title, rect));
        }
        open = out.open;
        if out.pin_dock_clicked {
            session.shader_editor_docked = true;
        }
        out.shown
    };

    session.shader_editor_open = open;
    if save_requested {
        match panel.save(world) {
            Ok(saved) => {
                log::info!("шейдер-граф сохранён: {saved}");
                session.shader_editing = Some(saved.clone());
                // Превью материал-шара протухло (SG7d): сняв кэши, тайл
                // браузера перезапросит кадр со свежим графом.
                if let Some(uid) = world.shader_uid_of(&saved) {
                    let key = format!("sgpreview:{uid}");
                    session.browser.thumbs.remove(&key);
                    session.browser.pending_previews.remove(&key);
                    previews.lock().unwrap().remove(&key);
                }
            }
            Err(e) => log::warn!("сохранение графа: {e}"),
        }
    }
    if changed && open {
        let after = panel.model().to_gsg_string().unwrap_or_default();
        session.push_shader_graph(rel.clone(), before, after);
    }
    if let Some((t, r)) = captured {
        session.capture_float_rect(&t, r);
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
    // Родительский граф в snarl — источник params и WGSL-просмотра.
    if panel.loaded.as_deref() != Some(inst.parent.path.as_str()) {
        panel.ensure_loaded(&inst.parent.path);
    }
    let name = inst.name.clone();
    let parent_rel = inst.parent.path.clone();

    let mut open = session.shader_editor_open;
    let mut save_requested = false;
    let mut open_parent = false;
    let title = format!("{} — {} (.gsm)", crate::editor::WIN_SHADER_GRAPH, name);
    let dock_rect = if docked {
        crate::editor::docked_window_ui(&SHADER_SPEC, ui, true, true, |ui| {
            instance_body_ui(
                ui,
                world,
                panel,
                &inst,
                &mut save_requested,
                &mut open_parent,
            )
        })
    } else {
        let saved = session.float_rects.get(&title).copied();
        let out = crate::editor::floating_window_ui(&SHADER_SPEC, ui, open, false, title.clone(), saved, |ui| {
            instance_body_ui(
                ui,
                world,
                panel,
                &inst,
                &mut save_requested,
                &mut open_parent,
            )
        });
        open = out.open;
        if out.pin_dock_clicked {
            session.shader_editor_docked = true;
        }
        out.shown
    };
    session.shader_editor_open = open;
    if open_parent {
        session.shader_editing = Some(parent_rel);
    }
    if save_requested {
        save_instance(world, session, previews, rel);
    }
    dock_rect
}

/// Тело режима инстанса: шапка (родитель, открыть граф, сохранить, WGSL) +
/// таблица оверрайдов параметров корневого графа.
fn instance_body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    inst: &crate::material_instance::MaterialInstance,
    save_requested: &mut bool,
    open_parent: &mut bool,
) {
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
        ui.toggle_value(&mut panel.wgsl_open, "WGSL");
    });
    ui.separator();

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
    let tex_names: Vec<String> = (0..world.textures.len() as u32)
        .map(|l| world.textures.name_of(l).to_string())
        .collect();

    if graph_params.is_empty() {
        ui.colored_label(
            egui::Color32::from_rgb(0xd0, 0xb0, 0x60),
            "У родительского графа нет параметров (или он не загружен)",
        );
        return;
    }
    // WGSL родителя — до мутирующего займа instance (замыкание ScrollArea
    // читает panel иначе).
    let wgsl = panel.wgsl_open.then(|| panel.generated());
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
                    let current = inst
                        .params
                        .get(&p.name)
                        .cloned()
                        .or_else(|| inherited.get(&p.name).cloned())
                        .unwrap_or_else(|| p.default.clone());
                    match current {
                        shader_graph::SgParamValue::Scalar(mut v) => {
                            if ui.add(egui::DragValue::new(&mut v).speed(0.05)).changed() {
                                inst.params
                                    .insert(p.name.clone(), shader_graph::SgParamValue::Scalar(v));
                            }
                        }
                        shader_graph::SgParamValue::Color(c) => {
                            let mut col = egui::Color32::from_rgba_unmultiplied(
                                (c[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[3].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                            );
                            if ui.color_edit_button_srgba(&mut col).changed() {
                                let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                                inst.params.insert(
                                    p.name.clone(),
                                    shader_graph::SgParamValue::Color([
                                        lin(col.r()),
                                        lin(col.g()),
                                        lin(col.b()),
                                        lin(col.a()),
                                    ]),
                                );
                            }
                        }
                        shader_graph::SgParamValue::Texture(current_path) => {
                            egui::ComboBox::new(format!("gsm_tex_{}", p.name), "")
                                .selected_text(if current_path.is_empty() {
                                    "нет"
                                } else {
                                    &current_path
                                })
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(current_path.is_empty(), "нет")
                                        .clicked()
                                    {
                                        inst.params.insert(
                                            p.name.clone(),
                                            shader_graph::SgParamValue::Texture(String::new()),
                                        );
                                    }
                                    for t in &tex_names {
                                        if ui.selectable_label(*t == current_path, t).clicked() {
                                            inst.params.insert(
                                                p.name.clone(),
                                                shader_graph::SgParamValue::Texture(t.clone()),
                                            );
                                        }
                                    }
                                });
                        }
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
        if let Some((src, err)) = &wgsl {
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.monospace(egui::RichText::new(src).small());
                });
            if let Some(e) = err {
                ui.colored_label(egui::Color32::from_rgb(0xe0, 0x70, 0x60), e);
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
            previews.lock().unwrap().remove(&k);
        }
    }
    log::info!("материал-инстанс сохранён: {rel}");
}

/// Секция «Параметры» (SG8): таблица имён+дефолтов; узлы Param* читают
/// значения из uniform-страницы кадра — смена дефолта не перекомпилирует
/// вариант. Правки идут через общий undo-снимок YAML (show_core).
fn params_ui(ui: &mut egui::Ui, world: &mut World, panel: &mut PanelState, changed: &mut bool) {
    let header = format!("Параметры ({})", panel.params.len());
    egui::CollapsingHeader::new(header)
        .default_open(!panel.params.is_empty())
        .show(ui, |ui| {
            let tex_names: Vec<String> = (0..world.textures.len() as u32)
                .map(|l| world.textures.name_of(l).to_string())
                .collect();
            let mut renames: Vec<(String, String)> = Vec::new();
            let mut remove: Option<usize> = None;
            for (i, p) in panel.params.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let before_name = p.name.clone();
                    ui.add_sized(
                        [110.0, 18.0],
                        egui::TextEdit::singleline(&mut p.name).hint_text("имя"),
                    );
                    if p.name != before_name {
                        renames.push((before_name, p.name.clone()));
                    }
                    // Стат (SG11b): значение — часть структуры варианта.
                    if ui
                        .checkbox(&mut p.is_static, "стат")
                        .on_hover_text("статический: смена значения перекомпилирует вариант")
                        .changed()
                    {
                        *changed = true;
                    }
                    match &mut p.default {
                        shader_graph::SgParamValue::Scalar(v) => {
                            ui.add(egui::DragValue::new(v).speed(0.05));
                        }
                        shader_graph::SgParamValue::Color(c) => {
                            // egui-пикер в u8 (sRGB + альфа); храним линейный f32.
                            let mut col = egui::Color32::from_rgba_unmultiplied(
                                (c[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[3].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                            );
                            if ui.color_edit_button_srgba(&mut col).changed() {
                                let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                                *c = [lin(col.r()), lin(col.g()), lin(col.b()), lin(col.a())];
                            }
                        }
                        shader_graph::SgParamValue::Texture(path) => {
                            ui.add_sized(
                                [220.0, 18.0],
                                egui::TextEdit::singleline(path).hint_text("assets/textures/x.png"),
                            );
                            let key = path.trim();
                            if !key.is_empty() && !tex_names.iter().any(|n| n == key) {
                                ui.colored_label(
                                    egui::Color32::from_rgb(0xd0, 0xa0, 0x40),
                                    "нет в библиотеке — белый слой",
                                );
                            }
                        }
                    }
                    if ui.button("✕").on_hover_text("Удалить параметр").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                panel.params.remove(i);
                *changed = true;
            }
            // Переименование протаскивается в узлы-параметры (иначе они
            // отвалятся с «не объявлен» — предупреждение в окне WGSL).
            for (old, new) in renames {
                if old.is_empty() || new.is_empty() || old == new {
                    continue;
                }
                let ids: Vec<egui_snarl::NodeId> = panel
                    .snarl
                    .nodes_pos()
                    .enumerate()
                    .map(|(i, _)| egui_snarl::NodeId(i))
                    .collect();
                for id in ids {
                    if let Some(node) = panel.snarl.get_node_mut(id) {
                        match &mut node.kind {
                            SgNodeKind::ParamScalar { name } if *name == old => *name = new.clone(),
                            SgNodeKind::ParamColor { name } if *name == old => *name = new.clone(),
                            SgNodeKind::ParamTexture { name } if *name == old => {
                                *name = new.clone()
                            }
                            _ => {}
                        }
                    }
                }
                *changed = true;
            }
            ui.horizontal(|ui| {
                // Свободное имя paramN (замыкание до мутаций — borrow).
                fn next(params: &[shader_graph::SgParam], prefix: &str) -> String {
                    let mut n = 1;
                    while params.iter().any(|p| p.name == format!("{prefix}{n}")) {
                        n += 1;
                    }
                    format!("{prefix}{n}")
                }
                if ui.button("+ число").clicked() {
                    panel.params.push(shader_graph::SgParam {
                        name: next(&panel.params, "param"),
                        default: shader_graph::SgParamValue::Scalar(0.5),
                        is_static: false,
                    });
                    *changed = true;
                }
                if ui.button("+ цвет").clicked() {
                    panel.params.push(shader_graph::SgParam {
                        name: next(&panel.params, "param"),
                        default: shader_graph::SgParamValue::Color([1.0, 1.0, 1.0, 1.0]),
                        is_static: false,
                    });
                    *changed = true;
                }
                if ui.button("+ текстура").clicked() {
                    panel.params.push(shader_graph::SgParam {
                        name: next(&panel.params, "param"),
                        default: shader_graph::SgParamValue::Texture(String::new()),
                        is_static: false,
                    });
                    *changed = true;
                }
                ui.weak("лимит 16");
            });
        });
}

/// Тело редактора — общее для дока и плавающего окна (этап 29).
/// Раскладка как в UE Material Editor: колонка «Детали» слева, холст —
/// справа (тоггл в тулбаре).
fn body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    changed: &mut bool,
    save_requested: &mut bool,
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
        ui.toggle_value(&mut panel.details_open, "Детали")
            .on_hover_text("Панель свойств выделенной ноды (как Details в Unreal)");
        ui.toggle_value(&mut panel.wgsl_open, "WGSL");
        if ui
            .button("Экспорт в .wgsl")
            .on_hover_text("Сохранить сгенерированный WGSL рядом с .gsg (SG14: цикл граф ↔ код)")
            .clicked()
        {
            match export_wgsl(panel) {
                Ok(rel) => log::info!("экспорт: {rel}"),
                Err(e) => log::warn!("{e}"),
            }
        }
    });
    if panel.wgsl_open {
        let (src, err) = panel.generated();
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                ui.monospace(egui::RichText::new(src).small());
            });
        if let Some(e) = err {
            ui.colored_label(egui::Color32::from_rgb(0xe0, 0x70, 0x60), e);
        }
        ui.separator();
    }
    if panel.details_open {
        let width = crate::sg_details::DETAILS_WIDTH;
        ui.horizontal_top(|ui| {
            egui::ScrollArea::vertical()
                .id_salt("sg_details")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    // max_width обязателен: длинные подписи иначе растянут
                    // колонку и сдавят холст (поймано смоуком).
                    // vertical обязателен: содержимое ScrollArea наследует
                    // раскладку внешнего horizontal_top и ложится в одну
                    // строку (поймано смоуком и пробом раскладки).
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        crate::sg_details::details_ui(ui, world, panel, changed);
                    });
                });
            ui.separator();
            ui.vertical(|ui| {
                params_ui(ui, world, panel, changed);
                snarl_ui(ui, world, panel, changed);
            });
        });
    } else {
        params_ui(ui, world, panel, changed);
        snarl_ui(ui, world, panel, changed);
    }
}

/// Холст snarl (общий для раскладок): рендер + снимок выделения в
/// `panel.selected` для колонки «Детали» (читает egui temp data снarla
/// по тому же persistent id — выражение повторяет вызов `Snarl::show`).
fn snarl_ui(ui: &mut egui::Ui, world: &mut World, panel: &mut PanelState, changed: &mut bool) {
    let style = SnarlStyle::default();
    let mut events = Events::default();
    let tex_names: Vec<String> = (0..world.textures.len() as u32)
        .map(|l| world.textures.name_of(l).to_string())
        .collect();
    // Снапшоты пинов кастомных параметров (42a/42b): имена/типы layout'а
    // «Мира» на момент создания ноды.
    let snapshot_pins = |list: &[crate::world::CustomParam]| {
        list.iter()
            .map(|p| shader_graph::SgFnPin {
                name: p.name.clone(),
                ty: p.kind.as_str().to_string(),
                default: String::new(),
            })
            .collect::<Vec<shader_graph::SgFnPin>>()
    };
    let mut viewer = GraphViewer {
        events: &mut events,
        kind: panel.kind,
        textures: &tex_names,
        params: &panel.params,
        custom: snapshot_pins(&world.custom_params.surface),
        custom_material: snapshot_pins(&world.custom_params.material),
    };
    panel.snarl.show(&mut viewer, &style, "shader_graph", ui);
    panel.selected =
        egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("shader_graph"), ui.ctx())
            .into_iter()
            .map(|n| n.0)
            .collect();
    if events.changed {
        *changed = true;
    }
}

#[cfg(test)]
mod smoke_layout {
    use super::*;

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
        session.shader_panel.load_from(g, "examples/example_depth_fade_compute.gsg");
        session.shader_panel.details_open = true;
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
        let mut at = |needle: &str| -> egui::Pos2 {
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
        let hint = at("Таблица параметров — над холстом.");
        let params = at("Параметры (0)");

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
}
