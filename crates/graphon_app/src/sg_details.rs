/// Колонка «Детали» шейдер-графа (SD): аналог Details в UE Material
/// Editor — слева в окне графа. Три состояния: свойства графа (ничего
/// не выделено), одна нода («Свойства» + «Входы» + «Сведения»), несколько
/// нод (сводка + групповое удаление). Правки мутируют snarl напрямую и
/// взводят `changed` — undo берёт их из общего снимка YAML (`show_core`).
use graphon_render::shader_graph::{
    self, SgCmp, SgFold, SgKind, SgNodeKind, SgPort, SgType,
};

use crate::shader_graph_panel::PanelState;
use crate::world::World;

/// Ширина колонки «Детали» (как Details в UE — слева, фиксированная).
pub const DETAILS_WIDTH: f32 = 280.0;

pub fn details_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    changed: &mut bool,
) {
    ui.heading("Детали");
    ui.separator();
    let selected: Vec<egui_snarl::NodeId> = panel
        .selected
        .iter()
        .map(|i| egui_snarl::NodeId(*i))
        .filter(|id| panel.snarl.get_node(*id).is_some())
        .collect();
    match selected.as_slice() {
        [] => details_graph_ui(ui, panel, changed),
        [one] => details_node_ui(ui, world, panel, *one, changed),
        many => details_multi_ui(ui, panel, many, changed),
    }
}

/// Нет выделения — свойства графа (в UE здесь свойства материала).
fn details_graph_ui(ui: &mut egui::Ui, panel: &mut PanelState, changed: &mut bool) {
    egui::Grid::new("sg_details_graph")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label("Имя");
            if ui.text_edit_singleline(&mut panel.name).changed() {
                *changed = true;
            }
            ui.end_row();
            ui.label("Класс");
            ui.label(match panel.kind {
                SgKind::Surface => "поверхность",
                SgKind::Glass => "стекло",
                SgKind::Post => "пост-обработка",
            });
            ui.end_row();
            ui.label("Нод");
            ui.label(panel.snarl.nodes_pos().count().to_string());
            ui.end_row();
            ui.label("Связей");
            ui.label(panel.snarl.wires().count().to_string());
            ui.end_row();
            ui.label("Параметров");
            ui.label(panel.params.len().to_string());
            ui.end_row();
        });
    ui.add_space(6.0);
    ui.weak("Выделите ноду — здесь появятся её свойства.");
    ui.weak("Таблица параметров — над холстом.");
}

/// Несколько выделенных: сводка + групповые операции.
fn details_multi_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    selected: &[egui_snarl::NodeId],
    changed: &mut bool,
) {
    ui.label(format!("Выбрано нод: {}", selected.len()));
    let kinds: Vec<&str> = selected
        .iter()
        .filter_map(|id| panel.snarl.get_node(*id))
        .map(|n| n.kind.title())
        .collect();
    ui.weak(kinds.join(", "));
    ui.add_space(6.0);
    if ui.button("Удалить выбранные").clicked() {
        // Удаление от больших индексов — иначе сдвиг заедит соседей.
        let mut idx: Vec<usize> = selected.iter().map(|id| id.0).collect();
        idx.sort_unstable();
        for i in idx.into_iter().rev() {
            panel.snarl.remove_node(egui_snarl::NodeId(i));
        }
        *changed = true;
    }
}

/// Заголовок ноды как во вьюере snarl: параметры и переключатели — с именем.
fn node_title(kind: &SgNodeKind) -> String {
    match kind {
        SgNodeKind::ParamScalar { name }
        | SgNodeKind::ParamColor { name }
        | SgNodeKind::ParamTexture { name } => format!("№ {name}"),
        SgNodeKind::StaticSwitch { name } => format!("? {name}"),
        _ => kind.title().to_string(),
    }
}

/// Подпись типа для сведений (короче, чем в палитре).
fn type_label(t: SgType) -> &'static str {
    match t {
        SgType::Scalar => "f32",
        SgType::Vec2 => "vec2",
        SgType::Vec3 => "vec3",
        SgType::Vec4 => "vec4",
        SgType::Bool => "bool",
        SgType::BoolVec2 => "bvec2",
        SgType::BoolVec3 => "bvec3",
        SgType::BoolVec4 => "bvec4",
    }
}

/// Строка «метка + редактор» — возвращает changed.
fn details_row(
    ui: &mut egui::Ui,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        add(ui).changed()
    })
    .inner
}

/// Одна выделенная нода: «Свойства», «Входы» (дефолты неприсоединённых
/// пинов — SD3), «Сведения».
fn details_node_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    idx: egui_snarl::NodeId,
    changed: &mut bool,
) {
    let tex_names: Vec<String> = (0..world.textures.len() as u32)
        .map(|l| world.textures.name_of(l).to_string())
        .collect();
    let Some(node) = panel.snarl.get_node(idx) else {
        return;
    };
    let title = node_title(&node.kind);
    let plain = node.kind.title();
    let renamed = title != plain;
    let node_id = node.id;
    let inputs: Vec<SgPort> = node.kind.inputs().to_vec();
    let output_count = node.kind.output_count();
    // Имена параметров по типам — до мутабельного заимствования snarl
    // (узлы Param*/StaticSwitch ссылаются только на существующие имена).
    let param_names = |f: &dyn Fn(&shader_graph::SgParam) -> bool| -> Vec<String> {
        panel.params.iter().filter(|p| f(p)).map(|p| p.name.clone()).collect()
    };
    let scalar_params = param_names(&|p| {
        matches!(p.default, shader_graph::SgParamValue::Scalar(_))
    });
    let color_params = param_names(&|p| {
        matches!(p.default, shader_graph::SgParamValue::Color(_))
    });
    let texture_params = param_names(&|p| {
        matches!(p.default, shader_graph::SgParamValue::Texture(_))
    });
    let static_params = param_names(&|p| p.is_static);

    ui.strong(title);
    if renamed {
        ui.weak(plain);
    }
    ui.separator();

    // ── Свойства ──
    egui::CollapsingHeader::new("Свойства")
        .id_salt(("sg_details_props", node_id))
        .default_open(true)
        .show(ui, |ui| {
            let Some(node) = panel.snarl.get_node_mut(idx) else {
                return;
            };
            match &mut node.kind {
                SgNodeKind::ConstantScalar { value } => {
                    if details_row(ui, "Значение", |ui| {
                        ui.add(egui::DragValue::new(value).speed(0.05))
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::ConstantColor { value } => {
                    // egui-пикер в u8; храним линейный f32 (как в теле ноды).
                    let mut srgb = [
                        (value[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                        (value[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                        (value[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                    ];
                    if details_row(ui, "Цвет", |ui| ui.color_edit_button_srgb(&mut srgb)) {
                        let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                        *value = [lin(srgb[0]), lin(srgb[1]), lin(srgb[2])];
                        *changed = true;
                    }
                }
                SgNodeKind::ConstantVec2 { value } => {
                    if details_row(ui, "X", |ui| {
                        ui.add(egui::DragValue::new(&mut value[0]).speed(0.05))
                    }) {
                        *changed = true;
                    }
                    if details_row(ui, "Y", |ui| {
                        ui.add(egui::DragValue::new(&mut value[1]).speed(0.05))
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::ConstantTexture { path } => {
                    // Ключ библиотеки («assets/textures/x.png»); ComboBox
                    // правит текст так же, как ручной ввод в теле ноды.
                    let current = path.clone();
                    if details_row(ui, "Из библиотеки", |ui| {
                        egui::ComboBox::from_id_salt(("sg_details_tex", node_id))
                            .selected_text(if current.is_empty() {
                                "—".to_string()
                            } else {
                                current.clone()
                            })
                            .show_ui(ui, |ui| {
                                for name in &tex_names {
                                    ui.selectable_value(path, name.clone(), name);
                                }
                            })
                            .response
                    }) {
                        *changed = true;
                    }
                    if details_row(ui, "Путь", |ui| {
                        ui.add_sized(
                            [150.0, 18.0],
                            egui::TextEdit::singleline(path).hint_text("assets/textures/x.png"),
                        )
                    }) {
                        *changed = true;
                    }
                    let key = path.trim();
                    if !key.is_empty() && !tex_names.iter().any(|n| n == key) {
                        ui.colored_label(
                            egui::Color32::from_rgb(0xd0, 0xa0, 0x40),
                            "нет в библиотеке — белый слой",
                        );
                    }
                }
                SgNodeKind::BakedTexture { layer } => {
                    // Запечённый слой: назначается запеканием (SG7a).
                    ui.horizontal(|ui| {
                        ui.label("Слой");
                        ui.weak(format!("{layer} (запечён)"));
                    });
                }
                SgNodeKind::Loop { fold } => {
                    if details_row(ui, "Свёртка", |ui| {
                        egui::ComboBox::from_id_salt(("sg_details_fold", node_id))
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
                            })
                            .response
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::Compare { op } => {
                    if details_row(ui, "Операция", |ui| {
                        egui::ComboBox::from_id_salt(("sg_details_cmp", node_id))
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
                            })
                            .response
                    }) {
                        *changed = true;
                    }
                }
                SgNodeKind::Swizzle { mask } => {
                    if details_row(ui, "Маска", |ui| {
                        ui.add_sized([72.0, 18.0], egui::TextEdit::singleline(mask).hint_text("xyz"))
                    }) {
                        *changed = true;
                    }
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
                SgNodeKind::ParamScalar { name } => {
                    if param_combo(ui, node_id, name, &scalar_params) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamColor { name } => {
                    if param_combo(ui, node_id, name, &color_params) {
                        *changed = true;
                    }
                }
                SgNodeKind::ParamTexture { name } => {
                    if param_combo(ui, node_id, name, &texture_params) {
                        *changed = true;
                    }
                }
                SgNodeKind::StaticSwitch { name } => {
                    if param_combo(ui, node_id, name, &static_params) {
                        *changed = true;
                    }
                }
                _ => {
                    ui.weak("нет свойств");
                }
            }
        });

    // ── Входы ──
    if !inputs.is_empty() {
        egui::CollapsingHeader::new(format!("Входы ({})", inputs.len()))
            .id_salt(("sg_details_inputs", node_id))
            .default_open(true)
            .show(ui, |ui| {
                let connected: std::collections::HashSet<usize> = panel
                    .snarl
                    .wires()
                    .filter(|(_, to)| to.node == idx)
                    .map(|(_, to)| to.input)
                    .collect();
                for (i, port) in inputs.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(port.name);
                        ui.weak(type_label(port.ty));
                        if connected.contains(&i) {
                            ui.weak("подключено");
                        } else {
                            // Дефолт неприсоединённого пина (SD3 — редактор).
                            ui.weak("дефолт");
                        }
                    });
                }
            });
    }

    // ── Сведения ──
    egui::CollapsingHeader::new("Сведения")
        .id_salt(("sg_details_info", node_id))
        .default_open(false)
        .show(ui, |ui| {
            egui::Grid::new(("sg_details_info_grid", node_id))
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("ID");
                    ui.label(node_id.to_string());
                    ui.end_row();
                    ui.label("Выходов");
                    ui.label(output_count.to_string());
                    ui.end_row();
                });
        });
}

/// Выбор имени параметра для узлов-параметров и переключателей: только
/// существующие имена (чужое — «не объявлен» в кодогене). Возвращает changed.
fn param_combo(
    ui: &mut egui::Ui,
    node_id: u64,
    name: &mut String,
    options: &[String],
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(("sg_details_param", node_id))
        .selected_text(name.clone())
        .show_ui(ui, |ui| {
            for candidate in options {
                if ui.selectable_value(name, candidate.clone(), candidate).changed() {
                    changed = true;
                }
            }
        });
    changed
}
