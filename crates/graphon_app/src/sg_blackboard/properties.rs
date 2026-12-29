//! Blackboard list, editor-only selection, clipboard, and typed node drag.
use super::{param_node_kind_of_ty, type_color, PARAM_TYPES, WARN_AMBER};
use crate::shader_graph_panel::PanelState;
use crate::world::World;
use graphon_render::shader_graph::{
    SgKind, SgNodeKind, SgParam, SgParamType, SgParamValue, MAX_SG_PARAMS,
};
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct BlackboardState {
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    clipboard: Vec<SgParam>,
    pending_delete: Option<(Vec<usize>, usize, usize)>,
    pub(super) status: Option<String>,
    pub(super) rename: Option<(usize, String)>,
    epoch: u64,
    pub(crate) draft_step: bool,
}

impl BlackboardState {
    pub(crate) fn reset_document(&mut self) {
        *self = Self {
            clipboard: std::mem::take(&mut self.clipboard),
            epoch: self.epoch.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.rename = None;
        self.pending_delete = None;
        self.status = None;
    }

    pub(super) fn document_epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn selection(&self) -> impl Iterator<Item = usize> + '_ {
        self.selected.iter().copied()
    }

    pub(super) fn select_only(&mut self, index: usize) {
        self.clear_selection();
        self.selected.insert(index);
        self.anchor = Some(index);
    }

    #[cfg(test)]
    pub(crate) fn select_for_test(&mut self, index: usize) {
        self.select_only(index);
    }

    fn select(&mut self, index: usize, order: &[usize], mods: egui::Modifiers) {
        let toggle = mods.ctrl || mods.command;
        self.rename = None;
        self.pending_delete = None;
        self.status = None;
        if mods.shift {
            if let Some((a, b)) = self
                .anchor
                .and_then(|i| order.iter().position(|&x| x == i))
                .zip(order.iter().position(|&x| x == index))
            {
                if !toggle {
                    self.selected.clear();
                }
                self.selected.extend(&order[a.min(b)..=a.max(b)]);
                return;
            }
        }
        if toggle {
            if !self.selected.insert(index) {
                self.selected.remove(&index);
            }
            self.anchor = Some(index);
        } else {
            self.select_only(index);
        }
    }

    fn retain_visible(&mut self, order: &[usize]) {
        let before = self.selected.len();
        self.selected.retain(|i| order.contains(i));
        if self.selected.len() != before {
            self.pending_delete = None;
            self.rename = None;
        }
        self.anchor = self.anchor.filter(|i| order.contains(i));
    }
}

#[derive(Clone)]
pub(crate) struct DragProperties {
    epoch: u64,
    subgraph: Option<u64>,
    source: Option<String>,
    bindings: Vec<(String, SgParamType, bool, Option<u8>)>,
}

impl DragProperties {
    pub(crate) fn from_rows(panel: &PanelState, rows: impl IntoIterator<Item = usize>) -> Self {
        Self {
            epoch: panel.blackboard.epoch,
            subgraph: panel.open_subgraph,
            source: panel.loaded.clone(),
            bindings: rows
                .into_iter()
                .map(|i| {
                    let p = &panel.params[i];
                    (p.name.clone(), p.default.ty(), p.is_static, p.count)
                })
                .collect(),
        }
    }

    pub(crate) fn node_kinds(&self, panel: &PanelState) -> Option<Vec<SgNodeKind>> {
        if self.epoch != panel.blackboard.epoch
            || self.subgraph != panel.open_subgraph
            || self.source != panel.loaded
        {
            return None;
        }
        self.bindings
            .iter()
            .map(|(name, ty, is_static, count)| {
                let mut candidates = panel.params.iter().filter(|p| &p.name == name);
                let param = candidates.next()?;
                if candidates.next().is_some()
                    || param.default.ty() != *ty
                    || param.is_static != *is_static
                    || param.count != *count
                {
                    return None;
                }
                property_node(panel.kind, param)
            })
            .collect()
    }
}

/// A property is a binding, not a sampled texture. Static properties spawn a
/// legal specialization switch rather than trying to read an absent dynamic slot.
fn property_node(host: SgKind, p: &SgParam) -> Option<SgNodeKind> {
    let name = p.name.clone();
    let ty = p.default.ty();
    if !PARAM_TYPES.contains(&ty)
        || (ty == SgParamType::Texture
            && (!texture_properties(host) || p.is_static || p.count.is_some()))
    {
        return None;
    }
    let kind = if p.is_static {
        match (&p.default, p.options.as_ref().filter(|o| !o.is_empty())) {
            (SgParamValue::Int(_), Some(cases)) => SgNodeKind::EnumSwitch {
                name,
                cases: cases.clone(),
            },
            _ => SgNodeKind::StaticSwitch { name },
        }
    } else if p.count.is_some() {
        SgNodeKind::ParamArray { name }
    } else {
        param_node_kind_of_ty(&name, ty)
    };
    crate::sg_palette::kind_allowed(host, &kind).then_some(kind)
}

pub(super) use crate::sg_palette::supports_texture_2d_property as texture_properties;

pub(super) fn slot_count<'a>(params: impl IntoIterator<Item = &'a SgParam>) -> usize {
    params
        .into_iter()
        .filter(|p| !p.is_static)
        .map(|p| usize::from(p.count.unwrap_or(1)))
        .sum()
}

fn visible_order(params: &[SgParam], text: &str) -> Vec<usize> {
    let filter = text.trim().to_lowercase();
    let mut order: Vec<_> = params
        .iter()
        .enumerate()
        .filter(|(_, p)| filter.is_empty() || p.name.to_lowercase().contains(&filter))
        .map(|(i, _)| i)
        .collect();
    order.sort_by_key(|&i| (params[i].is_static, i));
    order
}

pub fn blackboard_ui(ui: &mut egui::Ui, world: &World, panel: &mut PanelState, changed: &mut bool) {
    ui.horizontal(|ui| {
        ui.strong("Blackboard");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("+", |ui| {
                for ty in PARAM_TYPES {
                    if ty == SgParamType::Texture && !texture_properties(panel.kind) {
                        continue;
                    }
                    if ui.button(ty.to_string()).clicked() {
                        add_property(panel, ty, changed);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Добавить свойство");
        });
    });
    ui.add_sized(
        [ui.available_width(), 20.0],
        egui::TextEdit::singleline(&mut panel.param_search).hint_text("Поиск свойств…"),
    );
    let mut order = visible_order(&panel.params, &panel.param_search);
    panel.blackboard.retain_visible(&order);
    let count = panel.params.len();
    property_actions(ui, world, panel, changed);
    // Action buttons may insert or remove declarations before this frame draws its rows.
    if panel.params.len() != count {
        order = visible_order(&panel.params, &panel.param_search);
        panel.blackboard.retain_visible(&order);
    }
    ui.separator();
    let mut interact = None;
    for (is_static, heading) in [
        (false, "Properties"),
        (true, "Keywords / Static Parameters"),
    ] {
        ui.strong(heading);
        for &i in order
            .iter()
            .filter(|&&i| panel.params[i].is_static == is_static)
        {
            let p = &panel.params[i];
            let response = property_row(ui, p, panel.blackboard.selected.contains(&i));
            if response.clicked() || response.drag_started() {
                interact = Some((i, response.clicked(), response.drag_started()));
            }
        }
    }
    if let Some((i, click, drag_started)) = interact {
        // Starting a drag on one of the selected rows preserves the group.
        if click || !panel.blackboard.selected.contains(&i) {
            panel
                .blackboard
                .select(i, &order, ui.input(|input| input.modifiers));
        }
        panel.details_open = true;
        if drag_started {
            let drag = DragProperties::from_rows(
                panel,
                order
                    .iter()
                    .copied()
                    .filter(|i| panel.blackboard.selected.contains(i)),
            );
            if drag
                .node_kinds(panel)
                .is_some_and(|kinds| !kinds.is_empty())
            {
                egui::DragAndDrop::set_payload(ui.ctx(), drag);
            } else {
                panel.blackboard.status =
                    Some("Не все выбранные свойства можно разместить в этом графе.".into());
            }
        }
    }
    if order.is_empty() {
        ui.weak(if panel.params.is_empty() {
            "Нет свойств. Добавьте их кнопкой «+»."
        } else {
            "По этому запросу ничего не найдено."
        });
    }
    let used = slot_count(&panel.params);
    ui.separator();
    if panel.blackboard.selected.len() > 1 {
        ui.weak(format!(
            "Выбрано свойств: {}",
            panel.blackboard.selected.len()
        ));
    }
    ui.weak(format!("Строки страницы: {used}/{MAX_SG_PARAMS}"));
    if used > MAX_SG_PARAMS {
        ui.colored_label(WARN_AMBER, "Превышен лимит динамических свойств.");
    }
}

fn property_row(ui: &mut egui::Ui, p: &SgParam, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 23.0),
        egui::Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);
    let visual = ui.visuals();
    if selected || response.hovered() {
        let fill = if selected {
            visual.selection.bg_fill
        } else {
            visual.widgets.hovered.weak_bg_fill
        };
        painter.rect_filled(rect, 3.0, fill);
    }
    let normal_text = if selected {
        visual.selection.stroke.color
    } else {
        visual.text_color()
    };
    let secondary_text = if selected {
        normal_text
    } else {
        visual.weak_text_color()
    };
    let ty = p.default.ty();
    let (mark, rgb) = type_color(ty);
    let position = rect.left_center() + egui::vec2(8.0, 0.0);
    painter.text(
        position,
        egui::Align2::LEFT_CENTER,
        mark,
        egui::FontId::monospace(13.0),
        egui::Color32::from_rgb(rgb.0, rgb.1, rgb.2),
    );
    let ty_label = match p.count {
        Some(n) => format!("{ty} [{n}]"),
        None => ty.to_string(),
    };
    let ty_galley =
        painter.layout_no_wrap(ty_label, egui::FontId::proportional(11.0), secondary_text);
    let ty_x = rect.right() - ty_galley.size().x - 8.0;
    painter.galley(
        egui::pos2(ty_x, rect.center().y - ty_galley.size().y * 0.5),
        ty_galley,
        secondary_text,
    );
    let mut job = egui::text::LayoutJob::simple_singleline(
        p.name.clone(),
        egui::FontId::proportional(13.0),
        normal_text,
    );
    job.wrap.max_width = (ty_x - position.x - 26.0).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let title = painter.layout_job(job);
    painter.galley(
        egui::pos2(position.x + 18.0, rect.center().y - title.size().y * 0.5),
        title,
        normal_text,
    );
    response.on_hover_text(format!(
        "{}\n{}\nCtrl: добавить · Shift: диапазон · перетащите на холст",
        p.name,
        p.desc.as_deref().unwrap_or("")
    ))
}

fn selected_rows(panel: &PanelState) -> Vec<usize> {
    panel
        .blackboard
        .selection()
        .filter(|&i| i < panel.params.len())
        .collect()
}

fn property_actions(ui: &mut egui::Ui, world: &World, panel: &mut PanelState, changed: &mut bool) {
    let selected = selected_rows(panel);
    let any = !selected.is_empty();
    let can_paste = !panel.blackboard.clipboard.is_empty();
    let action_button = |ui: &mut egui::Ui, enabled, title, help, disabled| {
        ui.add_enabled(enabled, egui::Button::new(title))
            .on_hover_text(help)
            .on_disabled_hover_text(disabled)
            .clicked()
    };
    ui.horizontal_wrapped(|ui| {
        let select = "Выделите свойства в списке.";
        if action_button(
            ui,
            any,
            "Копировать",
            "Скопировать определения свойств без узлов и внешних переопределений.",
            select,
        ) {
            panel.blackboard.clipboard =
                selected.iter().map(|&i| panel.params[i].clone()).collect();
            panel.blackboard.status = Some(format!("В буфере свойств: {}", selected.len()));
        }
        if action_button(
            ui,
            can_paste,
            "Вставить",
            "Вставить определения из отдельного буфера свойств.",
            "Буфер свойств пуст.",
        ) {
            insert_copies(panel, panel.blackboard.clipboard.clone(), changed);
        }
        if action_button(
            ui,
            any,
            "Дублировать",
            "Создать копии выбранных свойств с новыми именами.",
            select,
        ) {
            let copies = selected.iter().map(|&i| panel.params[i].clone()).collect();
            insert_copies(panel, copies, changed);
        }
        if action_button(
            ui,
            any,
            "Удалить",
            "Удалить выбранные свойства из черновика графа.",
            select,
        ) {
            match super::property_edits::delete_plan(panel, &selected) {
                Ok(plan) if plan.nodes == 0 => {
                    apply_delete_action(world, panel, &selected, changed)
                }
                Ok(plan) => {
                    panel.blackboard.pending_delete =
                        Some((selected.clone(), plan.nodes, plan.edges))
                }
                Err(reason) => panel.blackboard.status = Some(reason),
            }
        }
    });
    if let Some((pending, nodes, edges)) = panel.blackboard.pending_delete.clone() {
        ui.colored_label(
            WARN_AMBER,
            format!(
                "Удалить {} свойств, {nodes} узлов и {edges} связей?",
                pending.len()
            ),
        );
        ui.horizontal_wrapped(|ui| {
            if ui.button("Удалить связи и свойства").clicked() {
                apply_delete_action(world, panel, &pending, changed);
            }
            if ui.button("Отмена").clicked() {
                panel.blackboard.pending_delete = None;
            }
        });
    }
    if let Some(status) = &panel.blackboard.status {
        ui.label(status);
    }
}

fn apply_delete_action(
    world: &World,
    panel: &mut PanelState,
    selection: &[usize],
    changed: &mut bool,
) {
    if let Err(reason) = super::property_edits::apply_delete(world, panel, selection, changed) {
        panel.blackboard.status = Some(reason);
        panel.blackboard.pending_delete = None;
    }
}

fn fresh_name(params: &[SgParam], source: Option<&str>) -> String {
    let prefix = source.map_or_else(|| "param".into(), |s| format!("{s}_copy"));
    if source.is_some() && !params.iter().any(|p| p.name == prefix) {
        return prefix;
    }
    (1..)
        .map(|i| format!("{prefix}{i}"))
        .find(|name| !params.iter().any(|p| p.name == *name))
        .unwrap()
}

fn add_property(panel: &mut PanelState, ty: SgParamType, changed: &mut bool) {
    let property = SgParam {
        name: fresh_name(&panel.params, None),
        default: SgParamValue::default_of(ty),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    };
    append_properties(panel, vec![property], changed);
}

fn insert_copies(panel: &mut PanelState, copies: Vec<SgParam>, changed: &mut bool) {
    if !can_insert(panel, &copies) {
        return;
    }
    let first = panel.params.len();
    for mut property in copies {
        property.name = fresh_name(&panel.params, Some(&property.name));
        panel.params.push(property);
    }
    select_appended(panel, first, changed);
}

fn append_properties(panel: &mut PanelState, props: Vec<SgParam>, changed: &mut bool) {
    if can_insert(panel, &props) {
        let first = panel.params.len();
        panel.params.extend(props);
        select_appended(panel, first, changed);
    }
}

fn can_insert(panel: &mut PanelState, props: &[SgParam]) -> bool {
    if props.is_empty() {
        return false;
    }
    if !texture_properties(panel.kind)
        && props.iter().any(|p| p.default.ty() == SgParamType::Texture)
    {
        panel.blackboard.status =
            Some("Этот тип графа не поддерживает новые свойства Texture 2D.".into());
        return false;
    }
    if slot_count(&panel.params) + slot_count(props) > MAX_SG_PARAMS {
        panel.blackboard.status = Some(format!(
            "Недостаточно места в странице динамических свойств ({MAX_SG_PARAMS} строк)."
        ));
        return false;
    }
    true
}

fn select_appended(panel: &mut PanelState, first: usize, changed: &mut bool) {
    panel.param_search.clear();
    panel.blackboard.select_only(first);
    panel.blackboard.selected.extend(first..panel.params.len());
    panel.blackboard.draft_step = true;
    panel.details_open = true;
    *changed = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blackboard_accepts_128_dynamic_rows_and_rejects_129_atomically() {
        let scalar: SgParam =
            serde_yaml_ng::from_str("{name: scalar, default: 1.0}").unwrap();
        let texture: SgParam =
            serde_yaml_ng::from_str("{name: Normal, default: {path: normal.png}}").unwrap();
        let mut panel = PanelState::default();
        panel.kind = SgKind::Glass;
        let mut changed = false;
        // An 8-element array occupies eight rows, while a static occupies none.
        let mut rows: Vec<_> = (0..119)
            .map(|i| SgParam { name: format!("p{i:03}"), ..scalar.clone() })
            .collect();
        rows.push(SgParam {
            name: "weights".into(),
            count: Some(8),
            array_defaults: vec![1.0; 8],
            ..scalar.clone()
        });
        let keyword = SgParam { name: "variant".into(), is_static: true, ..scalar.clone() };
        rows.push(keyword.clone());
        append_properties(&mut panel, rows, &mut changed);
        assert!(changed);
        assert_eq!(slot_count(&panel.params), 127);

        // Clipboard paste is all-or-nothing; it cannot consume just the free row.
        changed = false;
        insert_copies(&mut panel, vec![scalar.clone(), texture.clone()], &mut changed);
        assert!(!changed);
        assert_eq!(slot_count(&panel.params), 127);
        append_properties(&mut panel, vec![texture], &mut changed);
        assert!(changed);
        assert_eq!(slot_count(&panel.params), 128);
        let last = panel.params.len() - 1;
        let drag = DragProperties::from_rows(&panel, [last]);
        assert!(matches!(drag.node_kinds(&panel).as_deref(), Some([
            SgNodeKind::TextureAssetParameter { name, legacy_clamp: None }
        ]) if name == "Normal"));

        changed = false;
        add_property(&mut panel, SgParamType::Scalar, &mut changed);
        assert!(!changed);
        assert_eq!(slot_count(&panel.params), 128);
        assert!(panel.blackboard.status.as_deref().unwrap().contains("128"));

        insert_copies(&mut panel, vec![keyword], &mut changed);
        assert!(changed);
        assert_eq!(slot_count(&panel.params), 128);
        let text = panel.model().to_gsg_string().unwrap();
        let round_trip = graphon_render::ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(slot_count(&round_trip.params), 128);
        assert_eq!(round_trip.params.len(), panel.params.len());
    }
}
