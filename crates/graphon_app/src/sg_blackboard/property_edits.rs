//! Property inspector and draft-only structural edits.
use super::properties::texture_properties;
use super::{param_value_ui, PARAM_TYPES, WARN_AMBER};
use crate::shader_graph_panel::PanelState;
use crate::world::World;
use graphon_render::shader_graph::{
    SgEdge, SgKind, SgNode, SgNodeKind, SgParam, SgParamType, SgParamValue, SgSamplerHint,
    ShaderGraph, MAX_SG_PARAMS,
};
use std::collections::BTreeSet;

pub(super) struct DeletePlan {
    pub nodes: usize,
    pub edges: usize,
}

fn param_name(kind: &SgNodeKind) -> Option<&str> {
    match kind {
        SgNodeKind::ParamScalar { name }
        | SgNodeKind::ParamInt { name }
        | SgNodeKind::ParamBool { name }
        | SgNodeKind::ParamVec2 { name }
        | SgNodeKind::ParamVec3 { name }
        | SgNodeKind::ParamColor { name }
        | SgNodeKind::ParamArray { name }
        | SgNodeKind::ParamTexture { name, .. }
        | SgNodeKind::TextureAssetParameter { name, .. }
        | SgNodeKind::TextureArrayParameter { name }
        | SgNodeKind::StaticSwitch { name }
        | SgNodeKind::EnumSwitch { name, .. } => Some(name),
        _ => None,
    }
}

fn graph_nodes(graph: &ShaderGraph) -> impl Iterator<Item = &SgNode> {
    graph
        .nodes
        .iter()
        .chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
}

fn graph_nodes_mut(graph: &mut ShaderGraph) -> impl Iterator<Item = &mut SgNode> {
    graph.nodes.iter_mut().chain(
        graph
            .subgraphs
            .iter_mut()
            .flat_map(|group| &mut group.nodes),
    )
}

fn no_raw_consumers(graph: &ShaderGraph) -> Result<(), String> {
    if graph.kind == SgKind::Free
        || graph_nodes(graph).any(|n| matches!(n.kind, SgNodeKind::CustomExpr { .. }))
    {
        return Err(
            "Исходный шейдер может читать параметры напрямую. Структурная правка заблокирована."
                .into(),
        );
    }
    Ok(())
}

fn relative_shader_key(rel: &str) -> String {
    rel.replace('\\', "/")
        .trim_start_matches("assets/")
        .to_owned()
}

fn override_key(key: &str, names: &[&str]) -> bool {
    names.iter().any(|name| {
        key == *name
            || key.strip_prefix(name).is_some_and(|suffix| {
                suffix
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .is_some_and(|index| {
                        !index.is_empty() && index.bytes().all(|c| c.is_ascii_digit())
                    })
            })
    })
}

fn material_overrides(
    mat: &crate::graphon_material::GraphonMaterial,
    same_shader: impl Fn(&crate::scene::GesRef) -> bool,
    names: &[&str],
) -> bool {
    (mat.shader.as_ref().is_some_and(&same_shader)
        && (mat.sg_params.keys().any(|key| override_key(key, names))
            || mat.keywords.iter().any(|key| override_key(key, names))))
        || mat.passes.iter().any(|p| {
            p.shader.as_ref().is_some_and(&same_shader)
                && (p.params.keys().any(|key| override_key(key, names))
                    || p.keywords.iter().any(|key| override_key(key, names)))
        })
}

fn contains_yaml_override(value: &serde_yaml_ng::Value, names: &[&str]) -> bool {
    use serde_yaml_ng::Value;
    match value {
        Value::Mapping(map) => map.iter().any(|(key, value)| {
            if matches!(key.as_str(), Some("params" | "sg_params")) {
                if value.as_mapping().is_some_and(|params| {
                    params
                        .keys()
                        .filter_map(Value::as_str)
                        .any(|s| override_key(s, names))
                }) {
                    return true;
                }
            }
            if key.as_str() == Some("keywords") {
                if value.as_sequence().is_some_and(|keywords| {
                    keywords
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|s| override_key(s, names))
                }) {
                    return true;
                }
            }
            contains_yaml_override(value, names)
        }),
        Value::Sequence(items) => items.iter().any(|item| contains_yaml_override(item, names)),
        _ => false,
    }
}

fn is_override_document(path: &str) -> bool {
    [".ges", ".gesp", ".gep", ".gmat", ".gdm"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

fn no_external_overrides(world: &World, panel: &PanelState, names: &[&str]) -> Result<(), String> {
    let Some(rel) = panel.loaded.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let key = relative_shader_key(rel);
    let same_shader = |r: &crate::scene::GesRef| {
        relative_shader_key(&crate::scene::asset_key(&world.assets, r)) == key
    };
    if let Some(uid) = world.shader_uid_of(rel) {
        let any = names.iter().any(|name| {
            world.sg_param_override_hits(uid, name).count > 0
                || (0..8).any(|i| {
                    world
                        .sg_param_override_hits(uid, &format!("{name}[{i}]"))
                        .count
                        > 0
                })
        }) || world
            .compute_sg_params
            .get(&uid)
            .is_some_and(|p| p.keys().any(|k| override_key(k, names)));
        if any {
            return Err("У выбранных свойств есть переопределения в материалах или сцене.".into());
        }
    }
    if world
        .materials
        .values()
        .any(|m| material_overrides(m, &same_shader, names))
    {
        return Err("У выбранных свойств есть переопределения или ключи в материалах.".into());
    }
    // Scan only when explicitly requesting a structural edit, not on frame or selection.
    // The dependency index limits the follow-up reads to users of this shader.
    if !std::path::Path::new(rel).is_absolute() && rel.ends_with(".gsg") {
        let root = std::path::Path::new(crate::content_browser::ROOT);
        if root.join(&key).is_file() {
            let index = crate::refs_index::RefsIndex::build(root);
            let direct = index.users_of(&key);
            let users: BTreeSet<_> = direct
                .iter()
                .chain(direct.iter().flat_map(|u| index.users_of(u)))
                .collect();
            for user in users {
                if !is_override_document(user) {
                    continue;
                }
                let needs_read = |text: &str| {
                    if user.ends_with(".gmat") {
                        return crate::graphon_material::GraphonMaterial::from_gmat_str(text)
                            .map(|m| material_overrides(&m, &same_shader, names))
                            .map_err(|_| ());
                    }
                    serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text)
                        .map(|value| contains_yaml_override(&value, names))
                        .map_err(|_| ())
                };
                match std::fs::read_to_string(crate::gltf::resolve_asset_path(user))
                    .map_err(|_| ())
                    .and_then(|text| needs_read(&text))
                {
                    Ok(false) => {}
                    Ok(true) => {
                        return Err(format!(
                            "Обнаружены переопределения в «{user}». Черновик не изменён."
                        ))
                    }
                    Err(()) => {
                        return Err(format!(
                            "Не удалось проверить зависимости в «{user}». Черновик не изменён."
                        ))
                    }
                }
            }
        }
    }
    Ok(())
}

fn affected_ids(nodes: &[SgNode], names: &[&str]) -> BTreeSet<u64> {
    nodes
        .iter()
        .filter(|n| param_name(&n.kind).is_some_and(|name| names.contains(&name)))
        .map(|n| n.id)
        .collect()
}

fn affected_edge(edge: &SgEdge, ids: &BTreeSet<u64>) -> bool {
    ids.contains(&edge.from_node) || ids.contains(&edge.to_node)
}

pub(super) fn delete_plan(panel: &PanelState, selection: &[usize]) -> Result<DeletePlan, String> {
    let graph = panel.model();
    no_raw_consumers(&graph)?;
    let names: Vec<_> = selection
        .iter()
        .filter_map(|&i| graph.params.get(i).map(|p| p.name.as_str()))
        .collect();
    if names.len() != selection.len()
        || names
            .iter()
            .any(|name| graph.params.iter().filter(|p| p.name == *name).count() != 1)
    {
        return Err("Есть неоднозначные имена свойств. Сначала устраните дубликаты.".into());
    }
    let mut plan = DeletePlan { nodes: 0, edges: 0 };
    for (nodes, edges) in std::iter::once((&graph.nodes, &graph.edges))
        .chain(graph.subgraphs.iter().map(|g| (&g.nodes, &g.edges)))
    {
        let ids = affected_ids(nodes, &names);
        plan.nodes += ids.len();
        plan.edges += edges
            .iter()
            .filter(|edge| affected_edge(edge, &ids))
            .count();
    }
    Ok(plan)
}

pub(super) fn apply_delete(
    world: &World,
    panel: &mut PanelState,
    selection: &[usize],
    changed: &mut bool,
) -> Result<(), String> {
    delete_plan(panel, selection)?;
    let names: Vec<_> = selection
        .iter()
        .map(|&i| panel.params[i].name.as_str())
        .collect();
    no_external_overrides(world, panel, &names)?;
    let mut graph = panel.model();
    let names: Vec<_> = selection
        .iter()
        .map(|&i| graph.params[i].name.clone())
        .collect();
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let remove = |nodes: &mut Vec<SgNode>, edges: &mut Vec<SgEdge>| {
        let ids = affected_ids(nodes, &refs);
        nodes.retain(|n| !ids.contains(&n.id));
        edges.retain(|e| !affected_edge(e, &ids));
    };
    remove(&mut graph.nodes, &mut graph.edges);
    for group in &mut graph.subgraphs {
        remove(&mut group.nodes, &mut group.edges);
    }
    let mut i = 0;
    graph.params.retain(|_| {
        let keep = !selection.contains(&i);
        i += 1;
        keep
    });
    panel.blackboard.clear_selection();
    update_draft(panel, graph, changed);
    Ok(())
}

fn update_draft(panel: &mut PanelState, graph: ShaderGraph, changed: &mut bool) {
    let subgraph = panel.open_subgraph;
    // The canvas and base are only part of the editor's draft model.
    panel.params.clone_from(&graph.params);
    panel.replace_model(graph);
    if let Some(id) = subgraph {
        panel.enter_subgraph(id);
    }
    panel.blackboard.draft_step = true;
    *changed = true;
}

fn rename_property(
    world: &World,
    panel: &mut PanelState,
    index: usize,
    name: String,
    changed: &mut bool,
) -> Result<(), String> {
    let name = name.trim();
    let old = panel.params[index].name.as_str();
    if old == name {
        return Ok(());
    }
    if name.is_empty() || name.contains(['[', ']']) || name.chars().any(char::is_control) {
        return Err("Нужно непустое имя без управляющих символов и квадратных скобок.".into());
    }
    if panel.params.iter().any(|p| p.name == name) {
        return Err("Свойство с таким именем уже существует.".into());
    }
    if panel.params.iter().filter(|p| p.name == old).count() != 1 {
        return Err(
            "Нельзя безопасно переназначить ссылки у существующего совпадения имён.".into(),
        );
    }
    let mut graph = panel.model();
    no_raw_consumers(&graph)?;
    no_external_overrides(world, panel, &[old, name])?;
    for n in graph_nodes_mut(&mut graph) {
        match &mut n.kind {
            SgNodeKind::ParamScalar { name: key }
            | SgNodeKind::ParamInt { name: key }
            | SgNodeKind::ParamBool { name: key }
            | SgNodeKind::ParamVec2 { name: key }
            | SgNodeKind::ParamVec3 { name: key }
            | SgNodeKind::ParamColor { name: key }
            | SgNodeKind::ParamArray { name: key }
            | SgNodeKind::ParamTexture { name: key, .. }
            | SgNodeKind::TextureAssetParameter { name: key, .. }
            | SgNodeKind::TextureArrayParameter { name: key }
            | SgNodeKind::StaticSwitch { name: key }
            | SgNodeKind::EnumSwitch { name: key, .. }
                if key == old =>
            {
                *key = name.into()
            }
            _ => {}
        }
    }
    graph.params[index].name = name.into();
    update_draft(panel, graph, changed);
    Ok(())
}

pub(crate) fn property_details_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    changed: &mut bool,
) -> bool {
    let selection: Vec<_> = panel
        .blackboard
        .selection()
        .filter(|&i| i < panel.params.len())
        .collect();
    let [index] = selection.as_slice() else {
        if selection.is_empty() {
            return false;
        }
        ui.strong("Свойства Blackboard");
        ui.label(format!("Выбрано свойств: {}", selection.len()));
        ui.weak("Для настройки выберите одно свойство.");
        return true;
    };
    let index = *index;
    let id = ui.id().with((
        "bb.property.details",
        panel.blackboard.document_epoch(),
        index,
    ));
    let name = panel.params[index].name.clone();
    ui.strong("Свойство Blackboard");
    rename_ui(ui, world, panel, index, changed);
    let mut edited = panel.params[index].clone();
    let before_type = edited.default.ty();
    let before_layout = (edited.is_static, edited.exposed, edited.count);
    let allow_texture = texture_properties(panel.kind);
    ui.push_id(id, |ui| {
        if allow_texture
            && !edited.is_static
            && edited.count.is_none()
            && before_type == SgParamType::Texture
        {
            if ui
                .add_enabled(
                    panel.canvas_view.is_some(),
                    egui::Button::new("На граф: Texture 2D Array"),
                )
                .on_hover_text(
                    "Создать узел-ссылку на массив. Перетаскивание свойства создаёт Texture 2D.",
                )
                .clicked()
            {
                crate::sg_palette::spawn_at_center(
                    panel,
                    SgNodeKind::TextureArrayParameter {
                        name: edited.name.clone(),
                    },
                    changed,
                );
            }
        }
        type_ui(ui, &mut edited, allow_texture);
        ui.separator();
        ui.strong("Значение по умолчанию");
        value_ui(ui, world, id, &mut edited);
        ui.separator();
        ui.strong("Описание");
        description_ui(ui, &mut edited);
        ui.add_enabled(
            (edited.default.ty() != SgParamType::Texture && edited.count.is_none())
                || edited.is_static,
            egui::Checkbox::new(&mut edited.is_static, "Статический параметр"),
        )
        .on_hover_text("Значение определяет вариант шейдера и не занимает динамический слот.");
        ui.checkbox(&mut edited.exposed, "Доступно в материале")
            .on_hover_text("Выкл: значение задаётся только в графе.");
        if let Some(status) = &panel.blackboard.status {
            ui.label(status);
        }
        let array_settings = edited.default.ty() == SgParamType::Scalar && !edited.is_static;
        let enum_settings = edited.default.ty() == SgParamType::Int;
        if array_settings || enum_settings {
            ui.collapsing("Дополнительно", |ui| {
                if array_settings {
                    array_ui(ui, &mut edited);
                }
                if enum_settings {
                    options_ui(ui, &mut edited);
                }
            });
        }
    });
    // Do not write, clamp, or normalize an untouched declaration simply by inspecting it.
    if edited == panel.params[index] {
        return true;
    }
    let layout_changed = before_layout != (edited.is_static, edited.exposed, edited.count);
    let type_changed = before_type != edited.default.ty();
    if layout_changed || type_changed {
        let graph = panel.model();
        let kind_contract_changed =
            type_changed || before_layout.0 != edited.is_static || before_layout.2 != edited.count;
        let slots: usize = panel
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let p = if i == index { &edited } else { p };
                if p.is_static {
                    0
                } else {
                    p.count.unwrap_or(1) as usize
                }
            })
            .sum();
        let result = no_raw_consumers(&graph).and_then(|_| {
            if slots > MAX_SG_PARAMS {
                return Err("В странице параметров недостаточно строк.".into());
            }
            if kind_contract_changed && graph_nodes(&graph).any(|n| param_name(&n.kind) == Some(name.as_str())) {
                return Err("Свойство уже подключено к узлам. Сначала удалите читатели и переключатели, чтобы изменить тип или раскладку.".into());
            }
            no_external_overrides(world, panel, &[name.as_str()])
        });
        if let Err(reason) = result {
            panel.blackboard.status = Some(reason);
            return true;
        }
        panel.blackboard.draft_step = true;
    }
    if panel.params[index].options != edited.options {
        let cases = edited.options.as_deref().unwrap_or_default();
        let mut graph = panel.model();
        if graph_nodes(&graph).any(|n| matches!(&n.kind,
            SgNodeKind::EnumSwitch { name: key, cases: old } if key == &name && old.len() != cases.len()
        )) {
            panel.blackboard.status = Some("Число вариантов нельзя менять, пока свойство используется в Enum Switch.".into());
            return true;
        }
        let mut touched = false;
        for node in graph_nodes_mut(&mut graph) {
            if let SgNodeKind::EnumSwitch {
                name: key,
                cases: old,
            } = &mut node.kind
            {
                if key == &name && old.as_slice() != cases {
                    *old = cases.to_vec();
                    touched = true;
                }
            }
        }
        if touched {
            graph.params[index] = edited;
            update_draft(panel, graph, changed);
            return true;
        }
    }
    panel.params[index] = edited;
    *changed = true;
    true
}

fn rename_ui(
    ui: &mut egui::Ui,
    world: &World,
    panel: &mut PanelState,
    index: usize,
    changed: &mut bool,
) {
    let original = panel.params[index].name.clone();
    if panel
        .blackboard
        .rename
        .as_ref()
        .is_none_or(|(i, _)| *i != index)
    {
        panel.blackboard.rename = Some((index, original.clone()));
    }
    let Some((_, name)) = &mut panel.blackboard.rename else {
        return;
    };
    ui.label("Имя");
    let edit = ui.add_sized(
        [ui.available_width(), 22.0],
        egui::TextEdit::singleline(name),
    );
    let commit = ui
        .add_enabled(*name != original, egui::Button::new("Применить имя"))
        .clicked()
        || (edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)));
    if commit {
        let proposed = name.clone();
        let result = rename_property(world, panel, index, proposed, changed);
        panel.blackboard.status = result.err();
    }
}

fn type_ui(ui: &mut egui::Ui, p: &mut SgParam, allow_texture: bool) {
    let old = p.default.ty();
    let mut selected = old;
    ui.horizontal(|ui| {
        ui.label("Тип");
        egui::ComboBox::from_id_salt("type")
            .selected_text(old.to_string())
            .show_ui(ui, |ui| {
                for ty in PARAM_TYPES {
                    if ty != SgParamType::Texture || (allow_texture && !p.is_static) {
                        ui.selectable_value(&mut selected, ty, ty.to_string());
                    }
                }
            });
    });
    if selected != old {
        p.default = SgParamValue::default_of(selected);
        p.sampler = None;
        p.options = None;
        p.count = None;
        p.array_defaults.clear();
        p.range = None;
    }
}

fn value_ui(ui: &mut egui::Ui, world: &mut World, id: egui::Id, p: &mut SgParam) {
    param_value_ui(
        ui,
        id,
        &mut p.default,
        Some(world),
        p.range,
        false,
        p.options.as_deref(),
        false,
    );
    match p.default.ty() {
        SgParamType::Scalar | SgParamType::Int | SgParamType::Vec2 | SgParamType::Vec3 => {
            range_ui(ui, p)
        }
        SgParamType::Texture => sampler_ui(ui, id, p),
        _ => {}
    }
}

fn description_ui(ui: &mut egui::Ui, p: &mut SgParam) {
    let mut text = p.desc.clone().unwrap_or_default();
    if ui
        .add_sized(
            [ui.available_width(), 22.0],
            egui::TextEdit::singleline(&mut text).hint_text("Подсказка в материале"),
        )
        .changed()
    {
        p.desc = (!text.is_empty()).then_some(text);
    }
}

fn range_ui(ui: &mut egui::Ui, p: &mut SgParam) {
    let mut enabled = p.range.is_some();
    if ui.checkbox(&mut enabled, "Диапазон слайдера").changed() {
        p.range = enabled.then(|| {
            let v = match p.default {
                SgParamValue::Scalar(v) => v,
                SgParamValue::Int(v) => v.0 as f32,
                SgParamValue::Vec2(v) => v[0],
                SgParamValue::Vec3(v) => v[0],
                _ => 0.5,
            };
            [(v * 0.5).floor().max(0.0), (v * 1.5).ceil().max(1.0)]
        });
    }
    if let Some(range) = &mut p.range {
        ui.horizontal_wrapped(|ui| {
            let min = ui
                .add(
                    egui::DragValue::new(&mut range[0])
                        .speed(0.05)
                        .prefix("Мин. "),
                )
                .changed();
            let max = ui
                .add(
                    egui::DragValue::new(&mut range[1])
                        .speed(0.05)
                        .prefix("Макс. "),
                )
                .changed();
            if (min || max) && range[0] > range[1] {
                range.swap(0, 1);
            }
        });
    }
}

fn sampler_ui(ui: &mut egui::Ui, id: egui::Id, p: &mut SgParam) {
    let mut enabled = p.sampler.is_some();
    if ui.checkbox(&mut enabled, "сэмплер").changed() {
        p.sampler = enabled.then(SgSamplerHint::default);
    }
    let Some(hint) = &mut p.sampler else { return };
    match hint.preset_name() {
        Some(name) => ui.weak(name),
        None => ui.colored_label(WARN_AMBER, "⚠ вне таблицы пресетов"),
    };
    crate::sg_details::sampler_rows_ui(
        ui,
        id,
        &mut hint.filter,
        &mut hint.wrap,
        &mut hint.aniso,
        false,
    );
}

fn array_ui(ui: &mut egui::Ui, p: &mut SgParam) {
    ui.label("Массив");
    let count = p.count;
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut p.count, None, "Выкл");
        for n in 2..=8 {
            ui.selectable_value(&mut p.count, Some(n), n.to_string());
        }
    });
    if count != p.count {
        if let Some(count) = p.count {
            if p.array_defaults.is_empty() {
                if let SgParamValue::Scalar(v) = p.default {
                    p.array_defaults.push(v);
                }
            }
            p.array_defaults.resize(count as usize, 0.0);
        } else {
            p.array_defaults.clear();
        }
    }
    for i in 0..p.count.unwrap_or(0) as usize {
        let mut value = p.array_defaults.get(i).copied().unwrap_or_default();
        if ui
            .add(
                egui::DragValue::new(&mut value)
                    .speed(0.05)
                    .prefix(format!("[{i}] ")),
            )
            .changed()
        {
            p.array_defaults.resize(p.count.unwrap_or(0) as usize, 0.0);
            p.array_defaults[i] = value;
        }
    }
}

fn options_ui(ui: &mut egui::Ui, p: &mut SgParam) {
    ui.label("Варианты (enum)");
    let mut options = p.options.clone().unwrap_or_default();
    let mut remove = None;
    for (i, label) in options.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(label).desired_width(140.0));
            if ui
                .small_button("✕")
                .on_hover_text("Удалить вариант")
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        options.remove(i);
    }
    if ui.small_button("+ вариант").clicked() {
        options.push(format!("Вариант {}", options.len() + 1));
    }
    if options.as_slice() != p.options.as_deref().unwrap_or_default() {
        if let SgParamValue::Int(v) = &mut p.default {
            if !options.is_empty() {
                v.0 = v.0.clamp(0, options.len() as i32 - 1);
            }
        }
        p.options = (!options.is_empty()).then_some(options);
    }
}

#[cfg(test)]
mod camera_post_prefab_tests {
    use super::{contains_yaml_override, is_override_document};

    #[test]
    fn closed_prefab_camera_post_overrides_are_guarded_like_scenes() {
        let doc = serde_yaml_ng::from_str(
            "nodes:\n  - camera:\n      post_stack:\n        - graph: { uid: 3, path: post.gsg }\n          params: { 'gain[0]': 0.3 }",
        ).unwrap();
        assert!(is_override_document("prefabs/Cinematic.gesp"));
        assert!(contains_yaml_override(&doc, &["gain"]));
        assert!(!contains_yaml_override(&doc, &["height"]));
        assert!(!is_override_document("prefabs/Cinematic.gesp.meta"));
    }
}
