//! Blackboard property list and shared editors for shader values and stage I/O.
mod properties;
mod property_edits;

pub(crate) use properties::{blackboard_ui, BlackboardState, DragProperties};
pub(crate) use property_edits::property_details_ui;

use crate::shader_graph_panel::PanelState;
use crate::world::World;
use egui_snarl::Snarl;
use graphon_render::shader_graph::{
    self, sg_type_of_wgsl_public, SgFnPin, SgKind, SgNode, SgNodeKind, SgParamType, SgParamValue,
    SgType,
};

/// Ширина колонки (как «Детали»).
pub const BLACKBOARD_WIDTH: f32 = 300.0;

/// Все типы параметров в порядке меню добавления (SG22a).
pub const PARAM_TYPES: [SgParamType; 7] = [
    SgParamType::Scalar,
    SgParamType::Int,
    SgParamType::Bool,
    SgParamType::Vec2,
    SgParamType::Vec3,
    SgParamType::Color,
    SgParamType::Texture,
];

/// Базы, чьи компоненты редактируются как целые (шаг 1, без дробной части).
pub(crate) fn int_like(ty: SgParamType) -> bool {
    matches!(
        ty,
        SgParamType::Int
            | SgParamType::U32
            | SgParamType::IVec2
            | SgParamType::IVec3
            | SgParamType::IVec4
            | SgParamType::UVec2
            | SgParamType::UVec3
            | SgParamType::UVec4
    )
}

/// Палитра SG-UI (R4): семафоры статусов — общий источник в theme.
/// Pin-цвета по типам портов — отдельно, в theme::PIN_* и panel::pin_color.
pub(crate) const WARN_AMBER: egui::Color32 = crate::theme::STATUS_WARN;
/// Оранжевый: конфликт имён, неполный контракт, чужие параметры.
pub(crate) const WARN_ORANGE: egui::Color32 = crate::theme::STATUS_WARN_HI;
/// Приглушённое уведомление (нет параметров у родительского графа).
pub(crate) const WARN_SOFT: egui::Color32 = crate::theme::STATUS_WARN_SOFT;
/// Ошибка валидации (WGSL, рёбра, типы).
pub(crate) const ERROR_RED: egui::Color32 = crate::theme::STATUS_ERROR;

/// Нода-чтение параметра по типу значения (палитра, спавн, конвертация).
pub fn param_node_kind_of_ty(name: &str, ty: SgParamType) -> SgNodeKind {
    match ty {
        SgParamType::Scalar => SgNodeKind::ParamScalar { name: name.into() },
        SgParamType::Int => SgNodeKind::ParamInt { name: name.into() },
        SgParamType::Bool => SgNodeKind::ParamBool { name: name.into() },
        SgParamType::Vec2 => SgNodeKind::ParamVec2 { name: name.into() },
        SgParamType::Vec3 => SgNodeKind::ParamVec3 { name: name.into() },
        SgParamType::Color => SgNodeKind::ParamColor { name: name.into() },
        SgParamType::Texture => SgNodeKind::TextureAssetParameter {
            name: name.into(),
            legacy_clamp: None,
        },
        // Базы u32/f16/iu-vec* существуют только у констант (SG22i);
        // ноды-чтения параметров для них нет.
        _ => SgNodeKind::ParamScalar { name: name.into() },
    }
}

/// То же по дефолту параметра.
pub fn param_node_kind(name: &str, default: &SgParamValue) -> SgNodeKind {
    param_node_kind_of_ty(name, default.ty())
}

/// Бейдж-цвет типа (общий для параметров и констант). База кодируется
/// цветом (i — зелёный, u — жёлто-зелёный, h — синий, bool — красный),
/// ширина — символом.
fn type_color(ty: SgParamType) -> (char, (u8, u8, u8)) {
    match ty {
        SgParamType::Scalar => ('#', (0xd0, 0xc0, 0x60)),
        SgParamType::Int => ('i', (0x80, 0xd0, 0x80)),
        SgParamType::U32 => ('u', (0xb0, 0xd0, 0x60)),
        SgParamType::F16 => ('h', (0x60, 0xa0, 0xd0)),
        SgParamType::Bool => ('?', (0xe0, 0x80, 0x80)),
        SgParamType::Vec2 => ('2', (0x60, 0xc0, 0xc0)),
        SgParamType::Vec3 => ('3', (0xa0, 0x80, 0xe0)),
        SgParamType::Color => ('C', (0xe0, 0x80, 0xc0)),
        SgParamType::Texture => ('T', (0xe0, 0xa0, 0x60)),
        SgParamType::IVec2 | SgParamType::IVec3 | SgParamType::IVec4 => (
            char::from_digit(ty.width() as u32, 10).unwrap_or('4'),
            (0x80, 0xd0, 0x80),
        ),
        SgParamType::UVec2 | SgParamType::UVec3 | SgParamType::UVec4 => (
            char::from_digit(ty.width() as u32, 10).unwrap_or('4'),
            (0xb0, 0xd0, 0x60),
        ),
        SgParamType::HVec2 | SgParamType::HVec3 | SgParamType::HVec4 => (
            char::from_digit(ty.width() as u32, 10).unwrap_or('4'),
            (0x60, 0xa0, 0xd0),
        ),
        SgParamType::BVec2 | SgParamType::BVec3 | SgParamType::BVec4 => (
            char::from_digit(ty.width() as u32, 10).unwrap_or('4'),
            (0xe0, 0x80, 0x80),
        ),
    }
}

/// Линейный канал → байт sRGB: точная кривая sRGB (как у inline-PBR
/// пикера albedo — widgets::srgb_of), не приблизительная гамма 2.2 —
/// цвета .gsg должны совпадать с inline-PBR на тех же значениях.
pub(crate) fn linear_to_srgb_byte(lin: f32) -> u8 {
    (crate::editor::inspector::lin2srgb(lin.clamp(0.0, 1.0)) * 255.0).round() as u8
}

/// Байт sRGB → линейный канал (обратно, точная кривая — widgets::srgb2lin).
pub(crate) fn srgb_byte_to_linear(b: u8) -> f32 {
    crate::editor::inspector::srgb2lin(b as f32 / 255.0)
}

/// Цветовой пикер с sRGB↔линейной конвертацией (egui крутит u8 sRGB,
/// движок хранит линейный f32). Возвращает changed.
pub fn color_edit_linear(ui: &mut egui::Ui, c: &mut [f32; 4]) -> bool {
    let mut col = egui::Color32::from_rgba_unmultiplied(
        linear_to_srgb_byte(c[0]),
        linear_to_srgb_byte(c[1]),
        linear_to_srgb_byte(c[2]),
        linear_to_srgb_byte(c[3]),
    );
    if ui.color_edit_button_srgba(&mut col).changed() {
        *c = [
            srgb_byte_to_linear(col.r()),
            srgb_byte_to_linear(col.g()),
            srgb_byte_to_linear(col.b()),
            srgb_byte_to_linear(col.a()),
        ];
        return true;
    }
    false
}

/// Универсальный редактор значения параметра (SG22a): строки Blackboard,
/// инспектора/пост-оверрайдов. Текстуры — ComboBox библиотеки;
/// путь вне библиотеки помечается предупреждением. `id_salt` различает
/// виджеты одного кадра. `int_like` — компоненты целого типа (SG22i:
/// векторы i/u у констант): шаг 1 без дробной части — кодоген их
/// округляет. `material_ctx` — инспектор материала: ranged Scalar/Int
/// рисуют визуальный слайдер (вид Unity), текстура живёт в SgTexture
/// (путь + тайлинг/оффсет — строками трансформа рисует вызывающий).
/// Blackboard/details вызывают с false — вид прежний. Возвращает changed.
pub fn param_value_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    value: &mut SgParamValue,
    world: Option<&World>,
    range: Option<[f32; 2]>,
    int_like: bool,
    opts: Option<&[String]>,
    material_ctx: bool,
) -> bool {
    match value {
        SgParamValue::Scalar(v) => {
            // Инспектор материала: диапазон — слайдером с числом (Unity).
            if material_ctx {
                if let Some([mn, mx]) = range {
                    return ui.add(egui::Slider::new(v, mn..=mx)).changed();
                }
            }
            let mut dv = egui::DragValue::new(v).speed(0.05);
            if let Some([mn, mx]) = range {
                dv = dv.range(mn..=mx);
            }
            ui.add(dv).changed()
        }
        // Целое (SG22a): шаг 1; диапазон слайдера кастуется в i32. С
        // заданными вариантами (SG27c) — выпадающий список по индексу.
        SgParamValue::Int(v) => {
            if let Some(variants) = opts.filter(|o| !o.is_empty()) {
                let sel = (v.0 as usize).min(variants.len() - 1);
                let mut pick = sel;
                // Длинный пользовательский вариант рвёт строку колонки
                // (тот же механизм, что у Texture) — подпись с эллипсисом.
                let shown = clip_middle(&variants[sel], 26);
                egui::ComboBox::from_id_salt(id_salt)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for (i, name) in variants.iter().enumerate() {
                            ui.selectable_value(&mut pick, i, name);
                        }
                    });
                if pick != sel {
                    v.0 = pick as i32;
                    true
                } else {
                    false
                }
            } else {
                if material_ctx {
                    if let Some([mn, mx]) = range {
                        let mut f = v.0 as f32;
                        let hit = ui.add(egui::Slider::new(&mut f, mn..=mx)).changed();
                        v.0 = f.round() as i32;
                        return hit;
                    }
                }
                let mut dv = egui::DragValue::new(&mut v.0).speed(1.0);
                if let Some([mn, mx]) = range {
                    dv = dv.range(mn as i32..=mx as i32);
                }
                ui.add(dv).changed()
            }
        }
        SgParamValue::Bool(b) => ui.checkbox(b, "").changed(),
        SgParamValue::Vec2(c) => {
            let mut changed = false;
            ui.monospace(egui::RichText::new("xy").weak().small());
            for v in c.iter_mut() {
                // Инспектор материала: диапазон — слайдером на компонент.
                if material_ctx {
                    if let Some([mn, mx]) = range {
                        changed |= ui.add(egui::Slider::new(v, mn..=mx)).changed();
                        continue;
                    }
                }
                let mut dv = egui::DragValue::new(v).speed(if int_like { 1.0 } else { 0.05 });
                if int_like {
                    dv = dv.max_decimals(0);
                }
                if let Some([mn, mx]) = range {
                    dv = dv.range(mn..=mx);
                }
                changed |= ui.add(dv).changed();
            }
            changed
        }
        SgParamValue::Vec3(c) => {
            let mut changed = false;
            ui.monospace(egui::RichText::new("xyz").weak().small());
            for v in c.iter_mut() {
                if material_ctx {
                    if let Some([mn, mx]) = range {
                        changed |= ui.add(egui::Slider::new(v, mn..=mx)).changed();
                        continue;
                    }
                }
                let mut dv = egui::DragValue::new(v).speed(if int_like { 1.0 } else { 0.05 });
                if int_like {
                    dv = dv.max_decimals(0);
                }
                if let Some([mn, mx]) = range {
                    dv = dv.range(mn..=mx);
                }
                changed |= ui.add(dv).changed();
            }
            changed
        }
        SgParamValue::Color(c) => color_edit_linear(ui, c),
        SgParamValue::Texture(t) => {
            use crate::texture_picker::{path_field, Options};
            let options = Options::optional("(белый)", "(белый)");
            let changed = if let Some(world) = world {
                crate::sg_texture_picker::pick_path(
                    ui,
                    id_salt,
                    world,
                    &mut t.path,
                    crate::sg_texture_picker::Target::Parameter,
                    options,
                )
            } else {
                path_field(ui, id_salt, &mut t.path, options, Vec::new)
            };
            if !changed
                && !t.path.is_empty()
                && !world.is_some_and(|world| world.texture_registered(&t.path))
            {
                // Компактный значок: текст «нет в библиотеке» в той же
                // строке добавлял ~130 px и тоже переполнял колонку.
                ui.colored_label(WARN_AMBER, "⚠")
                    .on_hover_text("нет в библиотеке — рантайм подставит белый слой 0");
            }
            changed
        }
    }
}

/// Один компонент хинта сэмплинга (Фильтр/Адрес UV/Анизотропия) — комбо.
/// true — изменено.
fn sampler_component<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    value: &mut T,
    all: &[T],
    label: impl Fn(T) -> &'static str,
) -> bool {
    let mut picked = *value;
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(label(*value))
        .show_ui(ui, |ui| {
            for v in all {
                ui.selectable_value(&mut picked, *v, label(*v));
            }
        });
    if picked != *value {
        *value = picked;
        true
    } else {
        false
    }
}

/// Строки трансформ UV текстурного параметра (инспектор материала):
/// «Тайлинг X/Y» и «Оффсет X/Y» — как Tiling/Offset у Unity. Только из
/// material_ctx-вызовов (в Blackboard не выводить — окно графа по высоте
/// ограничено, см. ловушку роста окна у param_value_ui). true — изменено.
pub(crate) fn texture_transform_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    t: &mut graphon_render::shader_graph::SgTexture,
) -> bool {
    let mut changed = false;
    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            ui.weak("Тайлинг");
            for v in t.tiling.iter_mut() {
                changed |= ui.add(egui::DragValue::new(v).speed(0.01)).changed();
            }
        });
        ui.horizontal(|ui| {
            ui.weak("Оффсет");
            for v in t.offset.iter_mut() {
                changed |= ui.add(egui::DragValue::new(v).speed(0.01)).changed();
            }
        });
    });
    changed
}

/// Середина-эллипсис: длинные строки для подписей кнопок ComboBox. Полный
/// текст раздувал строку шире колонок Blackboard/Детали — вертикальная
/// ScrollArea тянется за контентом, холст доедает available и окно графа
/// росло по кадрам (регресс 2026-10-29, +150 px/кадр на foliage).
pub(crate) fn clip_middle(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    let head = max * 2 / 3;
    let tail = max - head - 1;
    format!(
        "{}…{}",
        chars[..head].iter().collect::<String>(),
        chars[chars.len() - tail..].iter().collect::<String>()
    )
}

#[cfg(test)]
/// SG27d: подписи вариантов нод EnumSwitch — снапшот options параметра;
/// правка списка вариантов протаскивается сюда. true — хоть одна нода
/// обновлена (граф изменился).
pub fn sync_enum_cases_in_snarl(snarl: &mut Snarl<SgNode>, name: &str, cases: &[String]) -> bool {
    let mut touched = false;
    let ids: Vec<egui_snarl::NodeId> = snarl
        .nodes_pos()
        .enumerate()
        .map(|(i, _)| egui_snarl::NodeId(i))
        .collect();
    for id in ids {
        let Some(node) = snarl.get_node_mut(id) else {
            continue;
        };
        if let SgNodeKind::EnumSwitch { name: n, cases: c } = &mut node.kind {
            if n == name && *c != cases {
                *c = cases.to_vec();
                touched = true;
            }
        }
    }
    touched
}

/// Секция «Вершинный вход» (SG22f): канон fetch'а меша — только чтение.
/// Только свободные графы С вершинной стадией (нода FreeVertexOutput на
/// холсте): у шаблонных surface/glass вершина — фиксированный vs_mesh
/// (контракт графа её не касается — читается нодами палитры), у пост/
/// света/compute её нет вовсе.
fn vertex_input_ui(ui: &mut egui::Ui, panel: &PanelState) {
    if panel.kind != SgKind::Free {
        return;
    }
    if !panel
        .snarl
        .nodes()
        .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
    {
        return;
    }
    ui.separator();
    ui.strong("Вершинный вход");
    let streams: [(&str, &str, &str); 5] = [
        ("pos", "vec3f", "@location(0)"),
        ("normal", "vec3f", "@location(1)"),
        ("uv", "vec2f", "@location(2)"),
        ("tangent", "vec4f", "@location(3)"), // w — знак битангента (MikkTSpace)
        ("color", "vec4f", "@location(6)"),   // П4 vertex paint, есть и в fs
    ];
    ui.weak("канон меша (фиксирован, VsIn):");
    for (name, ty, loc) in streams {
        ui.horizontal(|ui| {
            ui.monospace(format!("{loc} {name}: {ty}"));
        });
    }
    ui.weak("скелетные меши: + joints vec4u @4, weights vec4f @5 (VsInSkin)");
}

// ─── Стадии: входы/выходы в Blackboard (SG22g) ───────────────────────────

/// Payload перетаскивания входа стадии (SG22g): дроп над снarlом спавнит
/// ноду соответствующего вида в точке отпускания.
#[derive(Clone)]
pub struct DragStageNode {
    pub kind: SgNodeKind,
}

/// Цвет бейджа по WGSL-типу пина (палитра — как у параметров).
fn pin_color(ty: SgType) -> (char, (u8, u8, u8)) {
    match ty {
        SgType::Scalar => ('#', (0xd0, 0xc0, 0x60)),
        SgType::Vec2 => ('2', (0x60, 0xc0, 0xc0)),
        SgType::Vec3 => ('3', (0xa0, 0x80, 0xe0)),
        SgType::Vec4 => ('4', (0x80, 0xb0, 0xe0)),
        SgType::Bool => ('?', (0xe0, 0x80, 0x80)),
        _ => ('b', (0x90, 0x90, 0x90)),
    }
}

/// (индекс NodeId, узел) первой ноды с подходящим видом.
fn find_node_idx<'a>(
    snarl: &'a Snarl<SgNode>,
    pred: impl Fn(&SgNodeKind) -> bool,
) -> Option<(usize, &'a SgNode)> {
    snarl
        .nodes_pos()
        .enumerate()
        .find_map(|(i, (_, n))| pred(&n.kind).then_some((i, n)))
}

/// Подключён ли входной порт ноды (индекс NodeId, номер порта) — по wires.
fn in_connected(snarl: &Snarl<SgNode>, node_idx: usize, port: usize) -> bool {
    snarl
        .wires()
        .any(|(_, i)| i.node.0 == node_idx && i.input == port)
}

/// Спавн ноды заданного вида (кнопки секций SG22g) — позиция каскадом.
fn spawn_node(panel: &mut PanelState, kind: SgNodeKind, changed: &mut bool) {
    let next_id = panel.snarl.nodes().map(|n| n.id).max().unwrap_or(0) + 1;
    let pos = [
        40.0 + (next_id % 8) as f32 * 24.0,
        40.0 + (next_id % 6) as f32 * 24.0,
    ];
    panel.snarl.insert_node(
        egui::Pos2::new(pos[0], pos[1]),
        SgNode::new(next_id, pos, kind),
    );
    *changed = true;
}

// ── Сигнатура функции (волна .gsf-2) ─────────────────────────────────────

/// Редактор сигнатуры .gsf: входы (FunctionInput ноды; канон порядка —
/// возрастание id, как у кодогена) и выходы (пины FunctionOutput) в одном
/// списке — правка, реордер, удаление, добавление. Проблемы (не
/// идентификатор WGSL, дубли имён) подсвечиваются здесь же и гейтят
/// сохранение ([crate::shader_graph_panel::state::fn_signature_problems]).
fn fn_signature_ui(ui: &mut egui::Ui, panel: &mut PanelState, changed: &mut bool) {
    ui.separator();
    ui.strong("Сигнатура");
    // ── Аргументы ──
    let mut inputs: Vec<(egui_snarl::NodeId, u64)> = panel
        .snarl
        .nodes_pos_ids()
        .filter(|(_, _, n)| matches!(n.kind, SgNodeKind::FunctionInput { .. }))
        .map(|(idx, _, n)| (idx, n.id))
        .collect();
    inputs.sort_by_key(|(_, id)| *id);
    for (i, &(idx, _)) in inputs.iter().enumerate() {
        ui.horizontal(|ui| {
            if let Some(node) = panel.snarl.get_node_mut(idx) {
                if let SgNodeKind::FunctionInput { name, ty, .. } = &mut node.kind {
                    if ui
                        .add_sized([90.0, 18.0], egui::TextEdit::singleline(name))
                        .changed()
                    {
                        *changed = true;
                    }
                    if crate::sg_details::type_combo(
                        egui::Id::new(("sg_sig_in_ty", node.id, i)),
                        ui,
                        ty,
                    ) {
                        *changed = true;
                    }
                }
            }
            if i > 0 && small_icon(ui, "↑", "раньше в сигнатуре") {
                let prev = inputs[i - 1].0;
                swap_input_ids(panel, prev, idx);
                *changed = true;
            }
            if i + 1 < inputs.len() && small_icon(ui, "↓", "позже в сигнатуре") {
                let next = inputs[i + 1].0;
                swap_input_ids(panel, idx, next);
                *changed = true;
            }
            if small_icon(ui, "✕", "убрать аргумент") {
                panel.snarl.remove_node(idx);
                *changed = true;
            }
        });
        // Дефолт — ОТДЕЛЬНОЙ строкой: 90 (имя) + комбо типа + 140 (дефолт)
        // + три иконки ≈ 380 px в колонке 300 — перелив давал петлю
        // бесконечного роста окна (+64 px/кадр; 11-21, репорт пользователя,
        // пойман стражем gsf_fn_open_window_does_not_grow — бисект указал
        // на ноду FunctionInput).
        ui.horizontal(|ui| {
            if let Some(node) = panel.snarl.get_node_mut(idx) {
                if let SgNodeKind::FunctionInput { name, ty, default } = &mut node.kind {
                    // Дефолт: типизированная подсказка (волна 5.1) —
                    // vec3f/vec4f с именем-цветом правятся пикером.
                    let (name, ty) = (name.clone(), ty.clone());
                    if crate::sg_details::fn_default_edit(
                        ui,
                        egui::Id::new(("sg_sig_def", node.id, i)),
                        &name,
                        &ty,
                        default,
                    ) {
                        *changed = true;
                    }
                }
            }
        });
    }
    if ui.small_button("＋ вход").clicked() {
        let n = inputs.len();
        spawn_node(
            panel,
            SgNodeKind::FunctionInput {
                name: format!("arg{}", n + 1),
                ty: "vec3f".into(),
                default: String::new(),
            },
            changed,
        );
    }
    // ── Выходы ──
    ui.separator();
    let out_idx = panel
        .snarl
        .nodes_pos_ids()
        .find(|(_, _, n)| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
        .map(|(idx, _, _)| idx);
    match out_idx {
        None => {
            ui.weak("выходной ноды нет — добавь «Выход функции» из палитры");
        }
        Some(idx) => {
            let pins = panel
                .snarl
                .get_node(idx)
                .map(|n| match &n.kind {
                    SgNodeKind::FunctionOutput { outputs } => outputs.len(),
                    _ => 0,
                })
                .unwrap_or(0);
            for i in 0..pins {
                ui.horizontal(|ui| {
                    if let Some(node) = panel.snarl.get_node_mut(idx) {
                        if let SgNodeKind::FunctionOutput { outputs } = &mut node.kind {
                            if let Some(pin) = outputs.get_mut(i) {
                                if ui
                                    .add_sized(
                                        [90.0, 18.0],
                                        egui::TextEdit::singleline(&mut pin.name),
                                    )
                                    .changed()
                                {
                                    *changed = true;
                                }
                                if crate::sg_details::type_combo(
                                    egui::Id::new(("sg_sig_out_ty", node.id, i)),
                                    ui,
                                    &mut pin.ty,
                                ) {
                                    *changed = true;
                                }
                            }
                        }
                    }
                    if i > 0 && small_icon(ui, "↑", "раньше в сигнатуре") {
                        swap_output_pins(panel, idx, i - 1, i);
                        *changed = true;
                    }
                    if i + 1 < pins && small_icon(ui, "↓", "позже в сигнатуре") {
                        swap_output_pins(panel, idx, i, i + 1);
                        *changed = true;
                    }
                    if small_icon(ui, "✕", "убрать выход") {
                        remove_output_pin(panel, idx, i);
                        *changed = true;
                    }
                });
            }
            if ui.small_button("＋ выход").clicked() {
                if let Some(node) = panel.snarl.get_node_mut(idx) {
                    if let SgNodeKind::FunctionOutput { outputs } = &mut node.kind {
                        outputs.push(SgFnPin {
                            name: format!("out{}", outputs.len()),
                            ty: "vec3f".into(),
                            default: String::new(),
                        });
                    }
                }
                *changed = true;
            }
        }
    }
    // Проблемы до сохранения: тот же сборщик, что гейтит Ctrl+S.
    let g = panel.model();
    for p in crate::shader_graph_panel::fn_signature_problems(&g) {
        ui.colored_label(ERROR_RED, p);
    }
}

/// Компактная кнопка-действие строки.
fn small_icon(ui: &mut egui::Ui, label: &str, hint: &str) -> bool {
    ui.small_button(label).on_hover_text(hint).clicked()
}

/// Обмен id двух нод-входов: канон порядка сигнатуры — возрастание id
/// (codegen fn_def), а рёбра снarla ссылаются на индексы, не на id, —
/// значения (имена) остаются при своих потребителях.
fn swap_input_ids(panel: &mut PanelState, a: egui_snarl::NodeId, b: egui_snarl::NodeId) {
    let (ia, ib) = (
        panel.snarl.get_node(a).map(|n| n.id),
        panel.snarl.get_node(b).map(|n| n.id),
    );
    if let (Some(ia), Some(ib)) = (ia, ib) {
        if let Some(n) = panel.snarl.get_node_mut(a) {
            n.id = ib;
        }
        if let Some(n) = panel.snarl.get_node_mut(b) {
            n.id = ia;
        }
    }
}

/// Обмен двух пинов выхода: рёбра следуют за пином (снarla-провода
/// перецепляются на новые порты), а не за позицией.
fn swap_output_pins(panel: &mut PanelState, idx: egui_snarl::NodeId, a: usize, b: usize) {
    let wires: Vec<(egui_snarl::OutPinId, egui_snarl::InPinId)> = panel
        .snarl
        .wires()
        .filter(|(_, i)| i.node == idx && (i.input == a || i.input == b))
        .collect();
    for (o, i) in wires {
        panel.snarl.disconnect(o, i);
        let port = if i.input == a { b } else { a };
        panel.snarl.connect(
            o,
            egui_snarl::InPinId {
                node: idx,
                input: port,
            },
        );
    }
    if let Some(n) = panel.snarl.get_node_mut(idx) {
        if let SgNodeKind::FunctionOutput { outputs } = &mut n.kind {
            if a < outputs.len() && b < outputs.len() {
                outputs.swap(a, b);
            }
        }
    }
}

/// Удаление пина выхода: рёбра после порта съезжают на -1, сам порт
/// отвязывается (пины — индексные порты снarla).
fn remove_output_pin(panel: &mut PanelState, idx: egui_snarl::NodeId, port: usize) {
    let wires: Vec<(egui_snarl::OutPinId, egui_snarl::InPinId)> = panel
        .snarl
        .wires()
        .filter(|(_, i)| i.node == idx && i.input >= port)
        .collect();
    for (o, i) in wires {
        panel.snarl.disconnect(o, i);
        if i.input > port {
            panel.snarl.connect(
                o,
                egui_snarl::InPinId {
                    node: idx,
                    input: i.input - 1,
                },
            );
        }
    }
    if let Some(n) = panel.snarl.get_node_mut(idx) {
        if let SgNodeKind::FunctionOutput { outputs } = &mut n.kind {
            if port < outputs.len() {
                outputs.remove(port);
            }
        }
    }
}

/// Поля структуры из дословного WGSL-определения (`ShaderGraph::structs`):
/// «struct VsOut {\n  @location(0) pos: vec3f,\n  @builtin(position) …\n}».
/// Возвращает (атрибут, имя, тип) в порядке объявления; атрибут пустой,
/// если поле без него. Имени нет в defs — пусто.
fn struct_fields(structs: &[String], name: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for def in structs {
        let Some(rest) = def.trim_start().strip_prefix("struct ") else {
            continue;
        };
        let Some((head, body)) = rest.split_once('{') else {
            continue;
        };
        if head.trim() != name {
            continue;
        }
        // Комментарии режем построчно (иначе «//» съел бы поле на
        // следующей строке), поля разделены запятыми; последнее может
        // заканчиваться «}».
        let body: String = body
            .lines()
            .map(|l| l.split("//").next().unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n");
        for part in body.split(',') {
            let mut rest = part.trim().trim_end_matches('}').trim();
            let mut attrs: Vec<String> = Vec::new();
            while let Some(a) = rest.strip_prefix('@') {
                let Some((a, tail)) = a.split_once(')') else {
                    break;
                };
                attrs.push(format!("@{})", a.trim()));
                rest = tail.trim();
            }
            let Some((fname, fty)) = rest.split_once(':') else {
                continue;
            };
            let fname = fname.trim();
            let fty = fty.trim().trim_end_matches(';').trim();
            if fname.is_empty() || fty.is_empty() {
                continue;
            }
            out.push((attrs.join(" "), fname.to_string(), fty.to_string()));
        }
    }
    out
}

/// Ряд входа стадии: бейдж (drag → нода), название, WGSL-подсказка.
fn stage_input_row(ui: &mut egui::Ui, kind: &SgNodeKind, hint: &str) {
    let ty = kind.outputs().first().copied().unwrap_or(SgType::Scalar);
    let (mark, rgb) = pin_color(ty);
    let resp = ui.add_sized(
        [16.0, 18.0],
        egui::Label::new(
            egui::RichText::new(mark)
                .monospace()
                .color(egui::Color32::from_rgb(rgb.0, rgb.1, rgb.2)),
        )
        .sense(egui::Sense::drag()),
    );
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), DragStageNode { kind: kind.clone() });
    }
    resp.on_hover_text("перетащи на холст: нода в точке дропа");
    ui.label(kind.title());
    if !hint.is_empty() {
        ui.weak(egui::RichText::new(hint).monospace().small());
    }
}

/// WGSL-имена финалов surface-выхода (пин → переменная кодогена).
const SURFACE_OUT_WGSL: [(&str, &str); 13] = [
    ("base_color", "sg_albedo"),
    ("roughness", "sg_rough"),
    ("metallic", "sg_metal"),
    ("emissive", "sg_emissive"),
    ("normal", "sg_normal"),
    ("custom_lighting", "sg_shading_model"),
    // Срез альфы (листва): discard при sg_alpha < params3.w.
    ("alpha", "sg_alpha"),
    // Просвечивание (листва): маска SSS → gbuffer2.a.
    ("translucency", "sg_translucency"),
    ("subsurface_weight", "sg_subsurface_weight"),
    ("subsurface_color", "sg_subsurface_color"),
    ("subsurface_radius", "sg_subsurface_radius"),
    ("thickness", "sg_thickness"),
    ("custom_diffuse", "sg_custom_diffuse"),
];

/// WGSL-имена финалов glass-выхода (SG52): пин → переменная кодогена.
const GLASS_OUT_WGSL: [(&str, &str); 2] = [("tint", "sg_glass_color"), ("alpha", "sg_glass_alpha")];

/// Контракт свободного surface-графа (SG21e) — держать в синхроне с
/// SURFACE_CONTRACT в shader_graph_universal.rs (там приватен).
const FREE_SURFACE_CONTRACT: [&str; 5] = [
    "sg_albedo",
    "sg_rough",
    "sg_metal",
    "sg_emissive",
    "sg_normal",
];

/// Ряд выходного пина: бейдж типа, имя, WGSL-имя/тип, ✓/— подключения.
fn pin_row(ui: &mut egui::Ui, name: &str, ty_str: &str, ty: SgType, wgsl: &str, connected: bool) {
    let (mark, rgb) = pin_color(ty);
    ui.add_sized(
        [16.0, 18.0],
        egui::Label::new(
            egui::RichText::new(mark)
                .monospace()
                .color(egui::Color32::from_rgb(rgb.0, rgb.1, rgb.2)),
        ),
    )
    .on_hover_text(ty_str);
    ui.label(name);
    if !wgsl.is_empty() {
        ui.weak(egui::RichText::new(wgsl).monospace().small());
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.colored_label(
            if connected {
                egui::Color32::from_rgb(0x80, 0xd0, 0x80)
            } else {
                egui::Color32::from_rgb(0x80, 0x80, 0x80)
            },
            if connected { "✓" } else { "—" },
        )
        .on_hover_text(if connected {
            "пин подключён"
        } else {
            "не подключён — действует дефолт"
        });
    });
}

/// Секции стадий (SG22g): фрагментные входы (drag → нода), фрагментные
/// выходы (пины + состояние подключения), вершинные выходы (смещения).
/// Производные представления — стейта в .gsg не добавляют.
fn stage_io_ui(ui: &mut egui::Ui, panel: &mut PanelState, changed: &mut bool) {
    // ── Фрагментные входы ──
    // Шаблонные классы (Surface/Glass/Post/Sky/Compute) не показываем: их
    // входы фиксированы движком и уже есть в палитре «Входы». Свободный
    // граф — контракт входа из файла: поля структуры параметра entry
    // (+ builtin-аргументы compute-entry); drag → нода FreeIn. Function —
    // аргументы с холста (нода «Вход функции»).
    if panel.kind == SgKind::Free {
        let mut rows: Vec<(String, String, String)> = Vec::new(); // (attr, имя, тип)
        if let Some(base) = &panel.base {
            if !base.entry_param_ty.is_empty() {
                rows = struct_fields(&base.structs, &base.entry_param_ty);
            }
            if rows.is_empty() {
                for a in &base.entry_args {
                    rows.push((a.attr.clone(), a.name.clone(), a.ty.clone()));
                }
            }
        }
        if !rows.is_empty() {
            ui.separator();
            ui.strong("Фрагментные входы");
            for (attr, name, ty) in &rows {
                ui.horizontal(|ui| {
                    let kind = SgNodeKind::FreeIn {
                        name: name.clone(),
                        ty: ty.clone(),
                    };
                    // title ноды FreeIn уже «in.{name}» — hint даёт
                    // атрибут и тип поля из файла.
                    let hint = if attr.is_empty() {
                        ty.clone()
                    } else {
                        format!("{attr} {ty}")
                    };
                    stage_input_row(ui, &kind, &hint);
                });
            }
        }
    } else if panel.kind == SgKind::Function {
        // Редактор сигнатуры (волна .gsf-2): входы/выходы в одном месте с
        // реордером/удалением и подсветкой проблем — вместо разрозненных
        // полей в телах нод. Выходы здесь же — общий «Фрагментные выходы»
        // ниже для функции не показывается.
        fn_signature_ui(ui, panel, changed);
        return;
    }

    // ── Фрагментные выходы ──
    ui.separator();
    ui.strong("Фрагментные выходы");
    let found = find_node_idx(&panel.snarl, |k| {
        matches!(
            k,
            SgNodeKind::SurfaceOutput
                | SgNodeKind::VolumeOutput
                | SgNodeKind::DecalOutput
                | SgNodeKind::GlassOutput
                | SgNodeKind::PostOutput
                | SgNodeKind::ComputeOutput
                | SgNodeKind::ParticleOutput
                | SgNodeKind::FunctionOutput { .. }
                | SgNodeKind::FreeOutput { .. }
        )
    });
    let Some((idx, node)) = found else {
        if panel.kind == SgKind::Free {
            if ui
                .small_button("＋ Выход")
                .on_hover_text("создать ноду FreeOutput")
                .clicked()
            {
                spawn_node(
                    panel,
                    SgNodeKind::FreeOutput {
                        outputs: Vec::new(),
                    },
                    changed,
                );
            }
        } else {
            ui.weak("выходной ноды нет");
        }
        return;
    };
    // Пины: у Function/Free — собственные, у остальных — статическая
    // таблица вида ноды.
    let pins: Vec<(String, String, SgType)> = match &node.kind {
        SgNodeKind::FunctionOutput { outputs } | SgNodeKind::FreeOutput { outputs } => outputs
            .iter()
            .map(|p| (p.name.clone(), p.ty.clone(), sg_type_of_wgsl_public(&p.ty)))
            .collect(),
        _ => node
            .kind
            .inputs()
            .iter()
            .map(|p| (p.name.clone(), p.ty.wgsl_name().to_string(), p.ty))
            .collect(),
    };
    for (i, (name, ty_str, ty)) in pins.iter().enumerate() {
        let wgsl = match panel.kind {
            SgKind::Surface => SURFACE_OUT_WGSL
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, w)| *w)
                .unwrap_or(""),
            SgKind::Glass => GLASS_OUT_WGSL
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, w)| *w)
                .unwrap_or(""),
            SgKind::Post | SgKind::Compute => "sg_color",
            _ => "",
        };
        let connected = in_connected(&panel.snarl, idx, i);
        ui.horizontal(|ui| pin_row(ui, name, ty_str, *ty, wgsl, connected));
    }
    // Контракт свободного surface-графа: недостающие пины — предупреждение
    // (сейчас оно всплывает только текстом ошибки кодогена).
    if panel.kind == SgKind::Free {
        if let SgNodeKind::FreeOutput { outputs } = &node.kind {
            let missing: Vec<&str> = FREE_SURFACE_CONTRACT
                .iter()
                .copied()
                .filter(|need| !outputs.iter().any(|p| &p.name == need))
                .collect();
            if !missing.is_empty() {
                ui.colored_label(
                    WARN_ORANGE,
                    format!("контракту не хватает: {}", missing.join(", ")),
                )
                .on_hover_text(
                    "free-материал поверхности обязан покрыть пины sg_* — \
                     иначе кодоген отвергнет граф",
                );
            } else {
                ui.weak("контракт surface покрыт ✓");
            }
        }
    }
    ui.weak("правка дефолтов пина — в «Детали»");

    // ── Вершинные выходы ──
    ui.separator();
    ui.strong("Вершинные выходы");
    // SG24f: свободный граф — своя нода FreeVertexOutput (тот же контракт
    // mesh.wgsl: смещения vs_pos/vs_nrm/vs_tan). SG52: glass — тоже
    // VertexOutput, но только position/normal (vs_tan у стекла нет).
    let (vertex_kind, vertex_label) = match panel.kind {
        SgKind::Free => (SgNodeKind::FreeVertexOutput, "＋ FreeVertexOutput"),
        SgKind::Surface | SgKind::Glass => (SgNodeKind::VertexOutput, "＋ VertexOutput"),
        _ => {
            ui.weak("нет — vertex-стадия только в surface-, glass- и свободных графах");
            return;
        }
    };
    match find_node_idx(&panel.snarl, |k| {
        std::mem::discriminant(k) == std::mem::discriminant(&vertex_kind)
    }) {
        Some((idx, node)) => {
            for (i, p) in node.kind.inputs().iter().enumerate() {
                let connected = in_connected(&panel.snarl, idx, i);
                let ty_str = p.ty.wgsl_name();
                ui.horizontal(|ui| pin_row(ui, &p.name, ty_str, p.ty, "", connected));
            }
            ui.weak(match panel.kind {
                SgKind::Glass => "смещения прибавляются к vs_pos/vs_nrm (SG52)",
                _ => "смещения прибавляются к vs_pos/vs_nrm/vs_tan (SG18/SG24f)",
            });
        }
        None => {
            ui.weak("vertex-стадия не активна");
            if ui
                .small_button(vertex_label)
                .on_hover_text("добавить vertex-стадию (master stack)")
                .clicked()
            {
                spawn_node(panel, vertex_kind, changed);
            }
        }
    }
}

pub(crate) fn graph_interface_ui(ui: &mut egui::Ui, panel: &mut PanelState, changed: &mut bool) {
    ui.strong("Входы / выходы");
    vertex_input_ui(ui, panel);
    stage_io_ui(ui, panel, changed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::shader_graph::{SgConst, SgInt};

    #[test]
    fn texture_property_from_blackboard_is_a_handle_not_a_sampler() {
        let kind = param_node_kind_of_ty("GrassMask", SgParamType::Texture);
        assert!(
            matches!(kind, SgNodeKind::TextureAssetParameter { name, .. } if name == "GrassMask")
        );
    }

    /// Конверсии пикера цвета — точная кривая sRGB, не гамма 2.2: в точке
    /// 0.5 кривые дают разные байты (188 против 186); round-trip через
    /// байт держится в пределах полушага квантования.
    #[test]
    fn color_edit_conversions_exact_srgb_curve() {
        // srgb2lin(0.7354) ≈ 0.5 → байт 188; гамма 2.2 дала бы 186.
        assert_eq!(linear_to_srgb_byte(0.5), 188);
        // Round-trip: ошибка в sRGB-пространстве ≤ полшага байта.
        for i in 0..=255u32 {
            let lin = i as f32 / 255.0;
            let back = srgb_byte_to_linear(linear_to_srgb_byte(lin));
            let err = (crate::editor::inspector::lin2srgb(lin)
                - crate::editor::inspector::lin2srgb(back))
            .abs();
            assert!(
                err <= 0.5 / 255.0 + 1e-9,
                "lin {lin}: байт {}, ошибка {err}",
                linear_to_srgb_byte(lin)
            );
        }
        // Вне [0,1] пикер клампит (как раньше).
        assert_eq!(linear_to_srgb_byte(-1.0), 0);
        assert_eq!(linear_to_srgb_byte(2.0), 255);
    }

    /// SG22g: struct_fields — поля входа free-графа из дословного
    /// определения структуры (location/builtin/без атрибута, хвостовые
    /// комментарии и «}» не мешают).
    #[test]
    fn sg22g_struct_fields_parses_entry_struct() {
        let defs = vec![
            "struct VsOut {\n    @location(0) pos: vec3f,\n    @location(1) @interpolate(flat) idx: u32, // id\n    @builtin(position) clip: vec4f\n}".to_string(),
            "struct Other { x: f32 }".to_string(),
        ];
        let f = struct_fields(&defs, "VsOut");
        assert_eq!(
            f,
            vec![
                (
                    "@location(0)".to_string(),
                    "pos".to_string(),
                    "vec3f".to_string()
                ),
                (
                    "@location(1) @interpolate(flat)".to_string(),
                    "idx".to_string(),
                    "u32".to_string(),
                ),
                (
                    "@builtin(position)".to_string(),
                    "clip".to_string(),
                    "vec4f".to_string()
                ),
            ],
            "{f:?}"
        );
        // Имени нет — пусто; чужие структуры не трогаем.
        assert!(struct_fields(&defs, "Nope").is_empty());
        assert_eq!(struct_fields(&defs, "Other").len(), 1);
    }

    /// SG22g: in_connected находит ребро по (индекс NodeId, порт).
    #[test]
    fn sg22g_in_connected_by_wires() {
        let mut snarl = Snarl::new();
        // NodeId(0) = выход (id 1), NodeId(1) = Time (id 2).
        snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(1, [0.0, 0.0], SgNodeKind::SurfaceOutput),
        );
        snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(2, [0.0, 0.0], SgNodeKind::Time),
        );
        let (oi, ti) = (
            find_node_idx(&snarl, |k| matches!(k, SgNodeKind::SurfaceOutput))
                .unwrap()
                .0,
            find_node_idx(&snarl, |k| matches!(k, SgNodeKind::Time))
                .unwrap()
                .0,
        );
        snarl.connect(
            egui_snarl::OutPinId {
                node: egui_snarl::NodeId(ti),
                output: 0,
            },
            egui_snarl::InPinId {
                node: egui_snarl::NodeId(oi),
                input: 0,
            },
        );
        assert!(in_connected(&snarl, oi, 0), "base_color подключён");
        assert!(!in_connected(&snarl, oi, 1), "roughness свободен");
    }

    /// SG22e: модель значения константы — тегированный Int (ловушка SG22a:
    /// целый литерал в YAML — Scalar).
    #[test]
    fn sg22e_const_int_round_trip_via_yaml() {
        let c = SgConst {
            name: "STEPS".into(),
            value: SgParamValue::Int(SgInt(4)),
            ty: SgParamType::Int,
        };
        let text = serde_yaml_ng::to_string(&c).unwrap();
        assert!(text.contains("int: 4"), "{text}");
        let back: SgConst = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(back, c);
    }

    /// SG27d: правка options параметра протаскивается в подписи вариантов
    /// нод EnumSwitch с тем же именем; чужие ноды не трогаются.
    #[test]
    fn sg27d_options_edit_syncs_enum_switch_nodes() {
        let mut snarl = Snarl::new();
        snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::EnumSwitch {
                    name: "режим".into(),
                    cases: vec!["a".into(), "b".into()],
                },
            ),
        );
        snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(
                2,
                [0.0, 0.0],
                SgNodeKind::EnumSwitch {
                    name: "другой".into(),
                    cases: vec!["x".into()],
                },
            ),
        );
        let touched = sync_enum_cases_in_snarl(
            &mut snarl,
            "режим",
            &["низ".into(), "сред".into(), "верх".into()],
        );
        assert!(touched, "нода обновлена");
        let cases: Vec<Vec<String>> = snarl
            .nodes()
            .filter_map(|n| match &n.kind {
                SgNodeKind::EnumSwitch { name, cases } if name == "режим" => {
                    Some(cases.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            cases,
            vec![vec![
                "низ".to_string(),
                "сред".to_string(),
                "верх".to_string()
            ]]
        );
        // Идемпотентность: тот же список — не «правка».
        assert!(!sync_enum_cases_in_snarl(
            &mut snarl,
            "режим",
            &["низ".into(), "сред".into(), "верх".into()]
        ));
    }

    /// Волна .gsf-2: реордер аргументов — обмен id нод. Канон порядка
    /// сигнатуры (возрастание id, как у кодогена) меняется, а рёбра
    /// следуют за ЗНАЧЕНИЕМ (потребитель читает тот же именованный вход).
    #[test]
    fn fn_input_reorder_keeps_value_wiring() {
        let mut panel = PanelState::default();
        let mut g = shader_graph::ShaderGraph::new_function("reorder");
        g.nodes.push(SgNode::new(
            2,
            [20.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "first".into(),
                ty: "vec2f".into(),
                default: String::new(),
            },
        ));
        g.nodes.push(SgNode::new(
            3,
            [20.0, 140.0],
            SgNodeKind::FunctionInput {
                name: "second".into(),
                ty: "f32".into(),
                default: String::new(),
            },
        ));
        // Потребитель читает «first» (id 2).
        g.nodes
            .push(SgNode::new(4, [240.0, 40.0], SgNodeKind::Multiply));
        g.edges.push(shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        });
        panel.load_from(g, "shader_graphs/functions/reorder.gsf");
        let idx_of = |panel: &PanelState, name: &str| {
            panel
                .snarl
                .nodes_pos_ids()
                .find(|(_, _, n)| {
                    matches!(
                        &n.kind,
                        SgNodeKind::FunctionInput { name: nm, .. } if nm == name
                    )
                })
                .map(|(idx, _, _)| idx)
                .unwrap()
        };
        let (ia, ib) = (idx_of(&panel, "first"), idx_of(&panel, "second"));
        swap_input_ids(&mut panel, ia, ib);
        let m = panel.model();
        // Канон порядка сигнатуры перевернулся: second раньше first.
        let (args, _) = crate::sg_details::fn_signature_of(&m);
        assert_eq!(args.len(), 2, "{args:?}");
        assert_eq!(args[0].name, "second", "{args:?}");
        assert_eq!(args[1].name, "first", "{args:?}");
        // Ребро осталось у значения «first» — потребитель не перекинулся.
        let first_id = m
            .nodes
            .iter()
            .find(|n| {
                matches!(
                    &n.kind,
                    SgNodeKind::FunctionInput { name, .. } if name == "first"
                )
            })
            .unwrap()
            .id;
        assert!(
            m.edges
                .iter()
                .any(|e| e.from_node == first_id && e.to_node == 4),
            "ребро «first» → потребитель потеряно: {:?}",
            m.edges
        );
    }

    /// Волна .gsf-2: удаление/обмен пинов выхода — рёбра следуют за пином
    /// (перецепка портов), удаление съезжает хвост на -1.
    #[test]
    fn fn_output_pin_swap_and_remove_rewire() {
        let mut panel = PanelState::default();
        let mut g = shader_graph::ShaderGraph::new_function("outs");
        // new_function уже несёт FunctionOutput (id 1) — наращиваем ему
        // два пина; константы подают значения.
        if let Some(n) = g
            .nodes
            .iter_mut()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
        {
            n.kind = SgNodeKind::FunctionOutput {
                outputs: vec![
                    shader_graph::SgFnPin {
                        name: "a".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                    shader_graph::SgFnPin {
                        name: "b".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
            };
        }
        g.nodes.push(SgNode::new(
            2,
            [20.0, 40.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ));
        g.nodes.push(SgNode::new(
            3,
            [20.0, 140.0],
            SgNodeKind::ConstantScalar { value: 2.0 },
        ));
        // a (порт 0) ← 1.0; b (порт 1) ← 2.0.
        g.edges.push(shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        g.edges.push(shader_graph::SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 1,
            to_port: 1,
        });
        panel.load_from(g, "shader_graphs/functions/outs.gsf");
        let out_idx = panel
            .snarl
            .nodes_pos_ids()
            .find(|(_, _, n)| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
            .map(|(idx, _, _)| idx)
            .unwrap();
        // Обмен пинов: константы перецепляются за именами.
        swap_output_pins(&mut panel, out_idx, 0, 1);
        let m = panel.model();
        let edge_const = |c: f32| {
            m.edges
                .iter()
                .find(|e| {
                    m.nodes.iter().any(|n| {
                        n.id == e.from_node
                            && matches!(&n.kind, SgNodeKind::ConstantScalar { value } if *value == c)
                    })
                })
                .unwrap()
                .to_port
        };
        assert_eq!(
            edge_const(1.0),
            1,
            "константа 1.0 теперь у пина «b» (порт 1)"
        );
        assert_eq!(
            edge_const(2.0),
            0,
            "константа 2.0 теперь у пина «a» (порт 0)"
        );
        let pin_names: Vec<&str> = m
            .nodes
            .iter()
            .find_map(|n| match &n.kind {
                SgNodeKind::FunctionOutput { outputs } => {
                    Some(outputs.iter().map(|p| p.name.as_str()).collect())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(pin_names, vec!["b", "a"], "пины обменялись местами");
        // Удаление порта 0: хвост перецепляется, «b» снова порт 0.
        remove_output_pin(&mut panel, out_idx, 0);
        let m2 = panel.model();
        let out = m2
            .nodes
            .iter()
            .find_map(|n| match &n.kind {
                SgNodeKind::FunctionOutput { outputs } => Some(outputs),
                _ => None,
            })
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "a");
        assert_eq!(m2.edges.len(), 1, "висячее ребро удалённого порта отвязано");
        assert_eq!(m2.edges[0].to_port, 0, "хвост съехал на -1");
    }
}
