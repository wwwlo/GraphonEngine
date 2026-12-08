//! Visual authoring of .gstyle assets (Iteration C).
//! The style sheet has its own undo/redo history and explicit save action;
//! editing a sheet never mutates the .gui author document.
use super::*;
use std::collections::BTreeMap;
use graphon_ui::{
    UiStyleExpression, UiStyleRule, UiStyleSheet, UiStyleToken, UiTokenType, UiValue,
};

const COMPONENTS: &[&str] = &[
    "button", "panel", "glass_panel", "text", "text_input", "dropdown",
    "tabs", "checkbox", "radio_button", "slider", "progress_bar",
    "scroll_bar", "scroll_view", "image", "nine_slice",
];

pub(super) struct StyleEditorState {
    pub path: String,
    path_input: String,
    pub sheet: Option<UiStyleSheet>,
    saved: String,
    undo: Vec<String>,
    redo: Vec<String>,
    pub error: Option<String>,
    tab: usize,
    query: String,
    component: String,
    variant: String,
    size_choice: String,
    state_choice: String,
    variant_state_choice: String,
    theme: String,
    pub property_filter: String,
    stamp: Option<std::time::SystemTime>,
    pub show: bool,
}

impl Default for StyleEditorState {
    fn default() -> Self {
        Self {
            path: String::new(),
            path_input: graphon_ui::DEFAULT_UI_STYLE_SHEET.into(),
            sheet: None,
            saved: String::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            error: None,
            tab: 0,
            query: String::new(),
            component: "button".into(),
            variant: String::new(),
            size_choice: String::new(),
            state_choice: String::new(),
            variant_state_choice: String::new(),
            theme: String::new(),
            property_filter: String::new(),
            stamp: None,
            show: false,
        }
    }
}

fn asset_path(rel: &str) -> Result<std::path::PathBuf, String> {
    let rel = rel.trim_start_matches("assets/");
    let path = std::path::Path::new(rel);
    if !rel.ends_with(".gstyle")
        || path.is_absolute()
        || path.components().any(|component| !matches!(
            component, std::path::Component::Normal(_)
        ))
    {
        return Err("style asset must be a relative assets/*.gstyle path".into());
    }
    Ok(crate::world::ui::ui_assets_root().join(path))
}

impl StyleEditorState {
    pub fn dirty(&self) -> bool {
        self.sheet.as_ref().is_some_and(|sheet| {
            serde_yaml_ng::to_string(sheet).unwrap_or_default() != self.saved
        })
    }

    fn snapshot(&self) -> String {
        self.sheet.as_ref().and_then(|sheet| serde_yaml_ng::to_string(sheet).ok())
            .unwrap_or_default()
    }

    pub fn record(&mut self, before: String) {
        let after = self.snapshot();
        if before != after {
            self.undo.push(before);
            if self.undo.len() > 96 { self.undo.remove(0); }
            self.redo.clear();
        }
    }

    fn load(&mut self, rel: &str) -> Result<(), String> {
        if self.dirty() && self.path != rel {
            return Err("save or undo unsaved changes in current .gstyle first".into());
        }
        let path = asset_path(rel)?;
        let sheet = match std::fs::read_to_string(&path) {
            Ok(src) => UiStyleSheet::from_yaml(&src)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound =>
                UiStyleSheet::default(),
            Err(e) => return Err(e.to_string()),
        };
        let saved = serde_yaml_ng::to_string(&sheet).map_err(|e| e.to_string())?;
        self.sheet = Some(sheet);
        self.path = rel.to_string();
        self.path_input = rel.to_string();
        self.saved = saved;
        self.undo.clear();
        self.redo.clear();
        self.stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        self.error = None;
        Ok(())
    }

    pub fn ensure_loaded(&mut self) {
        if self.sheet.is_none() {
            let path = self.path_input.clone();
            if let Err(e) = self.load(&path) { self.error = Some(e); }
        }
    }

    /// Keep a dirty in-memory sheet when somebody edits the file externally.
    pub fn check_external(&mut self) {
        if self.path.is_empty() { return; }
        let Ok(path) = asset_path(&self.path) else { return };
        let Ok(stamp) = std::fs::metadata(path).and_then(|m| m.modified()) else { return };
        if self.stamp.is_some_and(|old| stamp <= old) { return; }
        if self.dirty() {
            self.error = Some("External .gstyle changed while local edits exist; save or reload explicitly".into());
            return;
        }
        let rel = self.path.clone();
        if let Err(e) = self.load(&rel) { self.error = Some(e); }
    }

    fn save(&mut self) -> Result<(), String> {
        let path = asset_path(&self.path)?;
        let serialized = self.snapshot();
        // Validate ALL token aliases and theme token types before writing.
        UiStyleSheet::from_yaml(&serialized)?;
        // Refuse to overwrite a newer external file without explicit reload.
        if self.stamp.is_some_and(|old| std::fs::metadata(&path)
            .and_then(|m| m.modified()).is_ok_and(|new| new > old)) {
            return Err("style asset changed on disk; reload before saving".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, &serialized).map_err(|e| e.to_string())?;
        self.saved = serialized;
        self.stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        self.error = None;
        Ok(())
    }

    pub fn matching_sheet(&self, rel: &str) -> Option<&UiStyleSheet> {
        let expected = if rel.is_empty() {
            graphon_ui::DEFAULT_UI_STYLE_SHEET
        } else { rel };
        (self.path.trim_start_matches("assets/")
          == expected.trim_start_matches("assets/"))
            .then_some(self.sheet.as_ref()).flatten()
    }

    pub fn selected_sheet(&self) -> Option<&UiStyleSheet> { self.sheet.as_ref() }
}

pub(super) fn show(ui: &mut egui::Ui, state: &mut StyleEditorState) {
    state.ensure_loaded();
    state.check_external();
    ui.horizontal(|ui| {
        ui.strong("Style System");
        if state.dirty() { ui.label("●"); }
    });
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut state.path_input)
            .desired_width(176.0).hint_text("ui_styles/default.gstyle"));
        if ui.small_button("Открыть").clicked() {
            let rel = state.path_input.trim().to_string();
            if let Err(e) = state.load(&rel) { state.error = Some(e); }
        }
    });
    ui.horizontal(|ui| {
        if ui.add_enabled(state.dirty(), egui::Button::new("Сохранить .gstyle")).clicked() {
            if let Err(e) = state.save() { state.error = Some(e); }
        }
        if ui.add_enabled(!state.undo.is_empty(), egui::Button::new("↶")).clicked() {
            if let Some(previous) = state.undo.pop() {
                let current = state.snapshot();
                if let Ok(sheet) = serde_yaml_ng::from_str(&previous) {
                    state.redo.push(current);
                    state.sheet = Some(sheet);
                }
            }
        }
        if ui.add_enabled(!state.redo.is_empty(), egui::Button::new("↷")).clicked() {
            if let Some(next) = state.redo.pop() {
                let current = state.snapshot();
                if let Ok(sheet) = serde_yaml_ng::from_str(&next) {
                    state.undo.push(current);
                    state.sheet = Some(sheet);
                }
            }
        }
    });
    if let Some(err) = &state.error {
        ui.colored_label(ui.visuals().warn_fg_color, err);
    }
    ui.horizontal_wrapped(|ui| {
        for (i, title) in ["Tokens", "Classes", "Components", "Themes"].iter().enumerate() {
            ui.selectable_value(&mut state.tab, i, *title);
        }
    });
    ui.add(egui::TextEdit::singleline(&mut state.query)
        .hint_text("Поиск по стилям").desired_width(250.0));
    let before = state.snapshot();
    let StyleEditorState {
        sheet, tab, query, component, variant,
        size_choice, state_choice, variant_state_choice, theme, ..
    } = state;
    if let Some(sheet) = sheet.as_mut() {
        let token_names: Vec<(String, UiValue)> = sheet.tokens.keys()
            .filter_map(|name| sheet.token_value(name).ok().map(|value| (name.clone(), value)))
            .collect();
        match *tab {
            0 => tokens_ui(ui, sheet, query),
            1 => classes_ui(ui, sheet, query, &token_names),
            2 => components_ui(ui, sheet, query, component, variant,
                size_choice, state_choice, variant_state_choice, &token_names),
            _ => themes_ui(ui, sheet, query, theme),
        }
    }
    state.record(before);
}

fn kind_default(kind: UiTokenType) -> UiValue {
    match kind {
        UiTokenType::Color | UiTokenType::Glass => UiValue::Color([1.0; 4]),
        UiTokenType::Font | UiTokenType::Texture => UiValue::Str(String::new()),
        _ => UiValue::F32(0.0),
    }
}
pub(super) fn token_from_value(value: &UiValue) -> UiStyleToken {
    let kind = match value {
        UiValue::Color(_) => UiTokenType::Color,
        UiValue::Str(_) => UiTokenType::Font,
        _ => UiTokenType::Number,
    };
    UiStyleToken { kind, value: Some(value.clone()), reference: None }
}

pub(super) fn value_ui(ui: &mut egui::Ui, value: &mut UiValue) -> bool {
    match value {
        UiValue::Color(color) => crate::sg_blackboard::color_edit_linear(ui, color),
        UiValue::F32(n) => ui.add(egui::DragValue::new(n).speed(0.1)).changed(),
        UiValue::Str(s) => ui.add(egui::TextEdit::singleline(s)
            .desired_width(118.0)).changed(),
        UiValue::Bool(b) => ui.checkbox(b, "").changed(),
    }
}

fn token_ui(ui: &mut egui::Ui, token: &mut UiStyleToken, allow_kind: bool) {
    if allow_kind {
        egui::ComboBox::from_id_salt(ui.next_auto_id()).selected_text(format!("{:?}", token.kind))
            .show_ui(ui, |ui| {
                for kind in [
                    UiTokenType::Color, UiTokenType::Number, UiTokenType::Dimension,
                    UiTokenType::Opacity, UiTokenType::Font, UiTokenType::Texture,
                    UiTokenType::Radius, UiTokenType::Spacing, UiTokenType::Glass,
                ] {
                    if ui.selectable_value(&mut token.kind, kind, format!("{kind:?}")).clicked() {
                        token.value = Some(kind_default(kind));
                        token.reference = None;
                    }
                }
            });
    }
    let mut alias = token.reference.is_some();
    if ui.checkbox(&mut alias, "ref").changed() {
        if alias { token.reference = Some(String::new()); token.value = None; }
        else { token.reference = None; token.value = Some(kind_default(token.kind)); }
    }
    if let Some(reference) = &mut token.reference {
        ui.add(egui::TextEdit::singleline(reference).desired_width(126.0).hint_text("token.name"));
    } else {
        value_ui(ui, token.value.get_or_insert_with(|| kind_default(token.kind)));
    }
}

fn tokens_ui(ui: &mut egui::Ui, sheet: &mut UiStyleSheet, query: &str) {
    if ui.small_button("＋ Token").clicked() {
        let mut i = 1;
        loop {
            let key = format!("custom.token_{i}");
            if !sheet.tokens.contains_key(&key) {
                sheet.tokens.insert(key, token_from_value(&UiValue::Color([1.0; 4])));
                break;
            }
            i += 1;
        }
    }
    let names: Vec<String> = sheet.tokens.keys().cloned().collect();
    let mut rename = None;
    let mut remove = None;
    for name in names {
        if !name.to_lowercase().contains(&query.to_lowercase()) { continue; }
        let mut next = name.clone();
        ui.horizontal_wrapped(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut next).desired_width(124.0));
            if edit.lost_focus() && next != name { rename = Some((name.clone(), next)); }
            if let Some(token) = sheet.tokens.get_mut(&name) {
                token_ui(ui, token, true);
            }
            if ui.small_button("✕").clicked() { remove = Some(name.clone()); }
        });
    }
    if let Some(name) = remove { sheet.tokens.remove(&name); }
    if let Some((from, to)) = rename {
        if let Err(e) = sheet.rename_token(&from, to.trim()) { log::warn!("{e}"); }
    }
}

fn rule_fields(kind: &str) -> Vec<String> {
    use graphon_ui::Component;
    let component = match kind {
        "button" => Component::Button(Default::default()),
        "panel" => Component::Panel(Default::default()),
        "glass_panel" => Component::GlassPanel(Default::default()),
        "text" => Component::Text(Default::default()),
        "text_input" => Component::TextInput(Default::default()),
        "dropdown" => Component::Dropdown(Default::default()),
        "tabs" => Component::Tabs(Default::default()),
        "checkbox" => Component::CheckBox(Default::default()),
        "radio_button" => Component::RadioButton(Default::default()),
        "slider" => Component::Slider(Default::default()),
        "progress_bar" => Component::ProgressBar(Default::default()),
        "scroll_bar" => Component::ScrollBar(Default::default()),
        "scroll_view" => Component::ScrollView(Default::default()),
        "image" => Component::Image(Default::default()),
        "nine_slice" => Component::NineSlice(Default::default()),
        _ => return Vec::new(),
    };
    let element = graphon_ui::UiElement {
        name: "style_fields".into(), parent: None, visible: true,
        transform: Default::default(), components: vec![component],
    };
    graphon_ui::ui_style_property_values(&element)
        .into_iter().map(|(name, _)| name).collect()
}

fn rule_ui(ui: &mut egui::Ui, rule: &mut UiStyleRule, available: &[(String, UiValue)], kind: &str) {
    let paths: Vec<String> = rule.0.keys().cloned().collect();
    let mut remove = None;
    for path in paths {
        ui.horizontal_wrapped(|ui| {
            ui.label(&path);
            if let Some(expr) = rule.0.get_mut(&path) {
                expression_ui(ui, expr, available);
            }
            if ui.small_button("✕").clicked() { remove = Some(path.clone()); }
        });
    }
    if let Some(path) = remove { rule.0.remove(&path); }
    ui.menu_button("＋ Property", |ui| {
        for path in rule_fields(kind) {
            if !rule.0.contains_key(&path) && ui.button(&path).clicked() {
                // Pick the actual component field default, preserving its type.
                let value = default_value_for_path(&path).unwrap_or(UiValue::F32(0.0));
                rule.0.insert(path, UiStyleExpression::Literal(value));
                ui.close();
            }
        }
    });
}

fn default_value_for_path(path: &str) -> Option<UiValue> {
    let kind = path.split_once('.')?.0;
    let component = match kind {
        "button" => graphon_ui::Component::Button(Default::default()),
        "panel" => graphon_ui::Component::Panel(Default::default()),
        "glass_panel" => graphon_ui::Component::GlassPanel(Default::default()),
        "text" => graphon_ui::Component::Text(Default::default()),
        "text_input" => graphon_ui::Component::TextInput(Default::default()),
        "dropdown" => graphon_ui::Component::Dropdown(Default::default()),
        "tabs" => graphon_ui::Component::Tabs(Default::default()),
        "checkbox" => graphon_ui::Component::CheckBox(Default::default()),
        "radio_button" => graphon_ui::Component::RadioButton(Default::default()),
        "slider" => graphon_ui::Component::Slider(Default::default()),
        "progress_bar" => graphon_ui::Component::ProgressBar(Default::default()),
        "scroll_bar" => graphon_ui::Component::ScrollBar(Default::default()),
        "scroll_view" => graphon_ui::Component::ScrollView(Default::default()),
        "image" => graphon_ui::Component::Image(Default::default()),
        "nine_slice" => graphon_ui::Component::NineSlice(Default::default()),
        _ => return None,
    };
    let element = graphon_ui::UiElement {
        name: "default".into(), parent: None, visible: true,
        transform: Default::default(), components: vec![component],
    };
    graphon_ui::ui_style_property_values(&element).into_iter()
        .find_map(|(name, value)| (name == path).then_some(value))
}

fn same_type(a: &UiValue, b: &UiValue) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

pub(super) fn expression_ui(
    ui: &mut egui::Ui,
    expr: &mut UiStyleExpression,
    available: &[(String, UiValue)],
) {
    let mut use_token = matches!(expr, UiStyleExpression::Token { .. });
    if ui.checkbox(&mut use_token, "token").changed() {
        *expr = if use_token {
            UiStyleExpression::Token { token: available.first()
                .map(|(key, _)| key.clone()).unwrap_or_default() }
        } else {
            UiStyleExpression::Literal(UiValue::Color([1.0; 4]))
        };
    }
    match expr {
        UiStyleExpression::Token { token } => {
            egui::ComboBox::from_id_salt(ui.next_auto_id())
                .selected_text(if token.is_empty() { "Select token" } else { token })
                .show_ui(ui, |ui| {
                    for (name, _) in available {
                        ui.selectable_value(token, name.clone(), name);
                    }
                });
        }
        UiStyleExpression::Literal(value) => { value_ui(ui, value); }
    }
}

fn unique_rule_name(map: &BTreeMap<String, UiStyleRule>, prefix: &str) -> String {
    for n in 1.. {
        let name = format!("{prefix}_{n}");
        if !map.contains_key(&name) { return name; }
    }
    unreachable!()
}

fn classes_ui(ui: &mut egui::Ui, sheet: &mut UiStyleSheet, query: &str, tokens: &[(String, UiValue)]) {
    if ui.small_button("＋ Class").clicked() {
        let name = unique_rule_name(&sheet.classes, "class");
        sheet.classes.insert(name, UiStyleRule::default());
    }
    let names: Vec<String> = sheet.classes.keys().cloned().collect();
    let mut remove = None;
    let mut rename = None;
    for name in names {
        if !name.to_lowercase().contains(&query.to_lowercase()) { continue; }
        egui::CollapsingHeader::new(&name).id_salt(("style_class", &name))
            .show(ui, |ui| {
                let mut next = name.clone();
                ui.horizontal(|ui| {
                    let edit = ui.add(egui::TextEdit::singleline(&mut next).desired_width(160.0));
                    if edit.lost_focus() && next != name {
                        rename = Some((name.clone(), next.trim().to_string()));
                    }
                    if ui.small_button("Удалить").clicked() { remove = Some(name.clone()); }
                });
                if let Some(rule) = sheet.classes.get_mut(&name) {
                    // A class may target any component type.
                    let all = COMPONENTS.iter().flat_map(|k| rule_fields(k)).collect::<Vec<_>>();
                    ui.menu_button("＋ Property", |ui| {
                        for path in &all {
                            if !rule.0.contains_key(path) && ui.button(path).clicked() {
                                if let Some(value) = default_value_for_path(path) {
                                    rule.0.insert(path.clone(), UiStyleExpression::Literal(value));
                                }
                                ui.close();
                            }
                        }
                    });
                    let paths = rule.0.keys().cloned().collect::<Vec<_>>();
                    for path in paths {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(&path);
                            if let Some(expr) = rule.0.get_mut(&path) {
                                expression_ui(ui, expr, tokens);
                            }
                            if ui.small_button("✕").clicked() { rule.0.remove(&path); }
                        });
                    }
                }
            });
    }
    if let Some(name) = remove { sheet.classes.remove(&name); }
    if let Some((from, to)) = rename {
        if !to.is_empty() && !sheet.classes.contains_key(&to) {
            if let Some(rule) = sheet.classes.remove(&from) { sheet.classes.insert(to, rule); }
        }
    }
}

fn component_map_ui(
    ui: &mut egui::Ui, map: &mut BTreeMap<String, UiStyleRule>,
    component: &str, query: &str, selected: &mut String,
    tokens: &[(String, UiValue)],
) {
    if ui.small_button("＋ Variant").clicked() {
        let name = unique_rule_name(map, "variant");
        map.insert(name.clone(), UiStyleRule::default());
        *selected = name;
    }
    let names = map.keys().cloned().collect::<Vec<_>>();
    egui::ComboBox::from_id_salt(ui.next_auto_id())
        .selected_text(if selected.is_empty() { "Select..." } else { selected })
        .show_ui(ui, |ui| {
            for name in names.iter().filter(|name|
                name.to_lowercase().contains(&query.to_lowercase())) {
                ui.selectable_value(selected, name.clone(), name);
            }
        });
    if let Some(rule) = map.get_mut(selected) {
        rule_ui(ui, rule, tokens, component);
        if ui.small_button("Удалить вариант").clicked() {
            map.remove(selected);
            selected.clear();
        }
    }
}

fn components_ui(
    ui: &mut egui::Ui, sheet: &mut UiStyleSheet, query: &str,
    component: &mut String, selected: &mut String,
    size_selected: &mut String, state_selected: &mut String,
    variant_state_selected: &mut String, tokens: &[(String, UiValue)],
) {
    egui::ComboBox::from_id_salt("style_component_kind")
        .selected_text(component.as_str())
        .show_ui(ui, |ui| {
            for kind in COMPONENTS { ui.selectable_value(component, (*kind).into(), *kind); }
        });
    ui.label("Semantic variants");
    component_map_ui(ui, sheet.variants.entry(component.clone()).or_default(),
        component, query, selected, tokens);
    ui.separator();
    ui.label("Size variants");
    component_map_ui(ui, sheet.sizes.entry(component.clone()).or_default(),
        component, query, size_selected, tokens);
    ui.separator();
    ui.label("Shared interaction states");
    component_map_ui(ui, sheet.states.entry(component.clone()).or_default(),
        component, query, state_selected, tokens);
    ui.separator();
    ui.label("Variant-specific state rules");
    egui::ComboBox::from_id_salt("ui_variant_states_target")
        .selected_text(if selected.is_empty() { "Select variant above" } else { selected })
        .show_ui(ui, |ui| {
            for variant in sheet.variants.get(component).into_iter().flat_map(|m| m.keys()) {
                ui.selectable_value(selected, variant.clone(), variant);
            }
        });
    if !selected.is_empty() {
        component_map_ui(ui,
            sheet.variant_states.entry(component.clone())
                .or_default().entry(selected.clone()).or_default(),
            component, query, variant_state_selected, tokens);
    }
}

fn themes_ui(ui: &mut egui::Ui, sheet: &mut UiStyleSheet, query: &str, selected: &mut String) {
    if ui.small_button("＋ Theme").clicked() {
        for n in 1.. {
            let name = format!("theme_{n}");
            if !sheet.themes.contains_key(&name) {
                sheet.themes.insert(name.clone(), BTreeMap::new());
                *selected = name;
                break;
            }
        }
    }
    egui::ComboBox::from_id_salt("ui_theme_select")
        .selected_text(if selected.is_empty() { "Theme..." } else { selected })
        .show_ui(ui, |ui| {
            for name in sheet.themes.keys() {
                ui.selectable_value(selected, name.clone(), name);
            }
        });
    let base = sheet.tokens.clone();
    if let Some(overrides) = sheet.themes.get_mut(selected) {
        ui.label("Override base tokens for selected theme");
        let keys = overrides.keys().cloned().collect::<Vec<_>>();
        let mut remove = None;
        for key in keys {
            if !key.to_lowercase().contains(&query.to_lowercase()) { continue; }
            ui.horizontal_wrapped(|ui| {
                ui.label(&key);
                if let Some(token) = overrides.get_mut(&key) {
                    token_ui(ui, token, false);
                }
                if ui.small_button("✕").clicked() { remove = Some(key.clone()); }
            });
        }
        if let Some(key) = remove { overrides.remove(&key); }
        ui.menu_button("＋ Override token", |ui| {
            for (name, token) in &base {
                if !overrides.contains_key(name) && ui.button(name).clicked() {
                    overrides.insert(name.clone(), token.clone());
                    ui.close();
                }
            }
        });
    }
    if !selected.is_empty() && ui.small_button("Удалить тему").clicked() {
        sheet.themes.remove(selected);
        selected.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn style_asset_path_does_not_escape_project_root() {
        assert!(asset_path("ui_styles/default.gstyle").is_ok());
        for path in ["../../outside.gstyle", "/tmp/out.gstyle", "ui_styles/bad.gui",
                     "ui_styles/../escape.gstyle"] {
            assert!(asset_path(path).is_err(), "{path}");
        }
    }
}
