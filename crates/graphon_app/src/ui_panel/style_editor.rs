//! Visual authoring of .gstyle assets (Iteration C).
//! The style sheet has its own undo/redo history and explicit save action;
//! editing a sheet never mutates the .gui author document.
use super::*;
use graphon_ui::{
    UiStyleExpression, UiStyleRule, UiStyleSheet, UiStyleToken, UiTokenType, UiValue,
};
use std::collections::BTreeMap;

const COMPONENTS: &[&str] = &[
    "button",
    "panel",
    "glass_panel",
    "text",
    "text_input",
    "dropdown",
    "tabs",
    "checkbox",
    "radio_button",
    "slider",
    "progress_bar",
    "scroll_bar",
    "scroll_view",
    "image",
    "nine_slice",
];

pub(super) struct StyleEditorState {
    pub path: String,
    path_input: String,
    pub sheet: Option<UiStyleSheet>,
    saved: String,
    undo: Vec<String>,
    redo: Vec<String>,
    pub error: Option<String>,
    notice: Option<String>,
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
    saved_pending: Option<String>,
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
            notice: None,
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
            saved_pending: None,
            show: false,
        }
    }
}

fn asset_path(rel: &str) -> Result<std::path::PathBuf, String> {
    let rel = rel.trim_start_matches("assets/");
    let path = std::path::Path::new(rel);
    if !rel.ends_with(".gstyle")
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err("style asset must be a relative assets/*.gstyle path".into());
    }
    Ok(crate::world::ui::ui_assets_root().join(path))
}

impl StyleEditorState {
    pub fn dirty(&self) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| serde_yaml_ng::to_string(sheet).unwrap_or_default() != self.saved)
    }

    fn snapshot(&self) -> String {
        self.sheet
            .as_ref()
            .and_then(|sheet| serde_yaml_ng::to_string(sheet).ok())
            .unwrap_or_default()
    }

    pub fn record(&mut self, before: String) {
        let after = self.snapshot();
        if before != after {
            self.undo.push(before);
            if self.undo.len() > 96 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    fn load(&mut self, rel: &str) -> Result<(), String> {
        if self.dirty() {
            return Err("save or discard unsaved .gstyle changes before reloading".into());
        }
        let path = asset_path(rel)?;
        let sheet = match std::fs::read_to_string(&path) {
            Ok(src) => UiStyleSheet::from_yaml(&src)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => UiStyleSheet::default(),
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
            if let Err(e) = self.load(&path) {
                self.error = Some(e);
            }
        }
    }

    /// Keep a dirty in-memory sheet when somebody edits the file externally.
    pub fn check_external(&mut self) {
        if self.path.is_empty() {
            return;
        }
        let Ok(path) = asset_path(&self.path) else {
            return;
        };
        let Ok(stamp) = std::fs::metadata(path).and_then(|m| m.modified()) else {
            return;
        };
        if self.stamp.is_some_and(|old| stamp <= old) {
            return;
        }
        if self.dirty() {
            self.error = Some(
                "External .gstyle changed while local edits exist; save or reload explicitly"
                    .into(),
            );
            return;
        }
        let rel = self.path.clone();
        if let Err(e) = self.load(&rel) {
            self.error = Some(e);
        }
    }

    pub(super) fn save(&mut self) -> Result<(), String> {
        let path = asset_path(&self.path)?;
        let serialized = self.snapshot();
        // Validate ALL token aliases and theme token types before writing.
        UiStyleSheet::from_yaml(&serialized)?
            .validate_all_rules()
            .map_err(|e| e.join("; "))?;
        // Refuse to overwrite a newer external file without explicit reload.
        if self.stamp.is_some_and(|old| {
            std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .is_ok_and(|new| new > old)
        }) {
            return Err("style asset changed on disk; reload before saving".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, &serialized).map_err(|e| e.to_string())?;
        self.saved = serialized;
        self.stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        self.error = None;
        self.saved_pending = Some(self.path.clone());
        Ok(())
    }

    /// A successful save triggers immediate world/Preview reimport even if
    /// the filesystem watcher is disabled.
    pub(super) fn take_saved(&mut self) -> Option<String> {
        self.saved_pending.take()
    }

    pub fn matching_sheet(&self, rel: &str) -> Option<&UiStyleSheet> {
        let expected = if rel.is_empty() {
            graphon_ui::DEFAULT_UI_STYLE_SHEET
        } else {
            rel
        };
        (self.path.trim_start_matches("assets/") == expected.trim_start_matches("assets/"))
            .then_some(self.sheet.as_ref())
            .flatten()
    }

    pub fn selected_sheet(&self) -> Option<&UiStyleSheet> {
        self.sheet.as_ref()
    }
}

pub(super) fn show(
    ui: &mut egui::Ui,
    state: &mut StyleEditorState,
    mut runtime: Option<&mut graphon_ui::UiRuntime>,
) -> bool {
    state.ensure_loaded();
    state.check_external();
    ui.horizontal(|ui| {
        ui.strong("Style System");
        if state.dirty() {
            ui.label("●");
        }
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.path_input)
                .desired_width(176.0)
                .hint_text("ui_styles/default.gstyle"),
        );
        if ui.small_button("Открыть").clicked() {
            let rel = state.path_input.trim().to_string();
            if let Err(e) = state.load(&rel) {
                state.error = Some(e);
            }
        }
    });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(state.dirty(), egui::Button::new("Сохранить .gstyle"))
            .clicked()
        {
            if let Err(e) = state.save() {
                state.error = Some(e);
            }
        }
        if ui
            .add_enabled(state.dirty(), egui::Button::new("Отменить правки"))
            .on_hover_text("Discard unsaved style edits")
            .clicked()
        {
            if let Ok(saved) = serde_yaml_ng::from_str(&state.saved) {
                state.sheet = Some(saved);
                state.undo.clear();
                state.redo.clear();
                state.error = None;
            }
        }
        if ui
            .add_enabled(!state.undo.is_empty(), egui::Button::new("↶"))
            .clicked()
        {
            if let Some(previous) = state.undo.pop() {
                let current = state.snapshot();
                if let Ok(sheet) = serde_yaml_ng::from_str(&previous) {
                    state.redo.push(current);
                    state.sheet = Some(sheet);
                }
            }
        }
        if ui
            .add_enabled(!state.redo.is_empty(), egui::Button::new("↷"))
            .clicked()
        {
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
    if let Some(message) = &state.notice {
        ui.weak(message);
    }
    ui.horizontal_wrapped(|ui| {
        for (i, title) in ["Tokens", "Classes", "Components", "Themes"]
            .iter()
            .enumerate()
        {
            ui.selectable_value(&mut state.tab, i, *title);
        }
    });
    ui.add(
        egui::TextEdit::singleline(&mut state.query)
            .hint_text("Поиск по стилям")
            .desired_width(250.0),
    );
    let before = state.snapshot();
    let StyleEditorState {
        sheet,
        tab,
        query,
        component,
        variant,
        size_choice,
        state_choice,
        variant_state_choice,
        theme,
        ..
    } = state;
    if let Some(sheet) = sheet.as_mut() {
        let token_names: Vec<(String, UiValue)> = sheet
            .tokens
            .keys()
            .filter_map(|name| {
                sheet
                    .token_value(name)
                    .ok()
                    .map(|value| (name.clone(), value))
            })
            .collect();
        match *tab {
            0 => tokens_ui(ui, sheet, query),
            1 => classes_ui(ui, sheet, query, &token_names),
            2 => components_ui(
                ui,
                sheet,
                query,
                component,
                variant,
                size_choice,
                state_choice,
                variant_state_choice,
                &token_names,
            ),
            _ => themes_ui(ui, sheet, query, theme),
        }
    }
    state.record(before);
    let mut gui_changed = false;
    ui.collapsing("Migration: ui_theme.yaml → .gstyle", |ui| {
        ui.weak("Opt-in: original .gui RGBA values remain intact as fallbacks.");
        if ui
            .small_button("Import legacy swatches as tokens")
            .clicked()
        {
            match read_legacy_palette() {
                Ok(colors) => {
                    let before = state.snapshot();
                    if let Some(sheet) = state.sheet.as_mut() {
                        let report = sheet.import_legacy_palette(&colors);
                        state.notice = Some(format!(
                            "Imported {} tokens, reused {}, conflicts {}, rejected {}",
                            report.created, report.reused, report.conflicts, report.rejected,
                        ));
                    }
                    state.record(before);
                }
                Err(error) => state.error = Some(error),
            }
        }
        if let Some(rt) = runtime.as_deref_mut() {
            if ui
                .small_button("Bind matching colors in current .gui")
                .clicked()
            {
                match read_legacy_palette() {
                    Ok(colors) => {
                        let before = state.snapshot();
                        if let Some(sheet) = state.sheet.as_mut() {
                            let report = sheet.import_legacy_palette(&colors);
                            let count = graphon_ui::link_legacy_ui_colors(
                                rt.doc_mut(),
                                &state.path,
                                &colors,
                                &report.mapping,
                            );
                            if count > 0 {
                                rt.invalidate();
                                gui_changed = true;
                            }
                            state.notice = Some(format!(
                                "Linked {count} style properties; {} tokens added",
                                report.created,
                            ));
                        }
                        state.record(before);
                    }
                    Err(error) => state.error = Some(error),
                }
            }
        }
    });
    gui_changed
}

fn read_legacy_palette() -> Result<BTreeMap<String, [f32; 4]>, String> {
    let path = theme_file();
    let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_yaml_ng::from_str(&src).map_err(|e| format!("legacy UI theme: {e}"))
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
    UiStyleToken {
        kind,
        value: Some(value.clone()),
        reference: None,
    }
}

pub(super) fn value_ui(ui: &mut egui::Ui, value: &mut UiValue) -> bool {
    match value {
        UiValue::Color(color) => crate::sg_blackboard::color_edit_linear(ui, color),
        UiValue::F32(n) => ui.add(egui::DragValue::new(n).speed(0.1)).changed(),
        UiValue::Str(s) => ui
            .add(egui::TextEdit::singleline(s).desired_width(118.0))
            .changed(),
        UiValue::Bool(b) => ui.checkbox(b, "").changed(),
    }
}

fn token_ui(ui: &mut egui::Ui, token: &mut UiStyleToken, allow_kind: bool) {
    if allow_kind {
        egui::ComboBox::from_id_salt(ui.next_auto_id())
            .selected_text(format!("{:?}", token.kind))
            .show_ui(ui, |ui| {
                for kind in [
                    UiTokenType::Color,
                    UiTokenType::Number,
                    UiTokenType::Dimension,
                    UiTokenType::Opacity,
                    UiTokenType::Font,
                    UiTokenType::Texture,
                    UiTokenType::Radius,
                    UiTokenType::Spacing,
                    UiTokenType::Glass,
                ] {
                    if ui
                        .selectable_value(&mut token.kind, kind, format!("{kind:?}"))
                        .clicked()
                    {
                        token.value = Some(kind_default(kind));
                        token.reference = None;
                    }
                }
            });
    }
    let mut alias = token.reference.is_some();
    if ui.checkbox(&mut alias, "ref").changed() {
        if alias {
            token.reference = Some(String::new());
            token.value = None;
        } else {
            token.reference = None;
            token.value = Some(kind_default(token.kind));
        }
    }
    if let Some(reference) = &mut token.reference {
        ui.add(
            egui::TextEdit::singleline(reference)
                .desired_width(126.0)
                .hint_text("token.name"),
        );
    } else {
        value_ui(
            ui,
            token.value.get_or_insert_with(|| kind_default(token.kind)),
        );
    }
}

fn tokens_ui(ui: &mut egui::Ui, sheet: &mut UiStyleSheet, query: &str) {
    if ui.small_button("＋ Token").clicked() {
        let mut i = 1;
        loop {
            let key = format!("custom.token_{i}");
            if !sheet.tokens.contains_key(&key) {
                sheet
                    .tokens
                    .insert(key, token_from_value(&UiValue::Color([1.0; 4])));
                break;
            }
            i += 1;
        }
    }
    let names: Vec<String> = sheet.tokens.keys().cloned().collect();
    let mut rename = None;
    let mut remove = None;
    for name in names {
        if !name.to_lowercase().contains(&query.to_lowercase()) {
            continue;
        }
        let mut next = name.clone();
        let usage = sheet.token_usage(&name);
        ui.horizontal_wrapped(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut next).desired_width(124.0));
            if edit.lost_focus() && next != name {
                rename = Some((name.clone(), next));
            }
            if let Some(token) = sheet.tokens.get_mut(&name) {
                token_ui(ui, token, true);
            }
            ui.weak(format!("{usage} refs"));
            if ui
                .small_button("✕")
                .on_hover_text(if usage > 0 {
                    "Token is referenced. Deleting will produce validation warnings."
                } else {
                    "Delete unused token"
                })
                .clicked()
            {
                remove = Some(name.clone());
            }
        });
    }
    if let Some(name) = remove {
        sheet.tokens.remove(&name);
    }
    if let Some((from, to)) = rename {
        if let Err(e) = sheet.rename_token(&from, to.trim()) {
            log::warn!("{e}");
        }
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
        name: "style_fields".into(),
        parent: None,
        visible: true,
        transform: Default::default(),
        components: vec![component],
    };
    graphon_ui::ui_style_property_values(&element)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

fn rule_ui(
    ui: &mut egui::Ui,
    rule: &mut UiStyleRule,
    available: &[(String, UiValue)],
    kind: &str,
    paint_only: bool,
) {
    let paths: Vec<String> = rule.0.keys().cloned().collect();
    let mut remove = None;
    for path in paths {
        ui.horizontal_wrapped(|ui| {
            ui.label(&path);
            if let Some(expr) = rule.0.get_mut(&path) {
                expression_ui_for_path(ui, &path, expr, available);
            }
            if ui.small_button("✕").clicked() {
                remove = Some(path.clone());
            }
        });
    }
    if let Some(path) = remove {
        rule.0.remove(&path);
    }
    ui.menu_button("＋ Property", |ui| {
        for path in rule_fields(kind) {
            if paint_only && !matches!(default_value_for_path(&path), Some(UiValue::Color(_))) {
                continue;
            }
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
        name: "default".into(),
        parent: None,
        visible: true,
        transform: Default::default(),
        components: vec![component],
    };
    graphon_ui::ui_style_property_values(&element)
        .into_iter()
        .find_map(|(name, value)| (name == path).then_some(value))
}

fn same_type(a: &UiValue, b: &UiValue) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

fn expression_ui_for_path(
    ui: &mut egui::Ui,
    path: &str,
    expr: &mut UiStyleExpression,
    available: &[(String, UiValue)],
) {
    let field_default = default_value_for_path(path);
    let valid: Vec<(String, UiValue)> = available
        .iter()
        .filter(|(_, v)| field_default.as_ref().is_none_or(|d| same_type(d, v)))
        .cloned()
        .collect();
    expression_ui(ui, expr, &valid, field_default.as_ref());
}

pub(super) fn expression_ui(
    ui: &mut egui::Ui,
    expr: &mut UiStyleExpression,
    available: &[(String, UiValue)],
    fallback: Option<&UiValue>,
) {
    let mut use_token = matches!(expr, UiStyleExpression::Token { .. });
    if ui.checkbox(&mut use_token, "token").changed() {
        *expr = if use_token {
            UiStyleExpression::Token {
                token: available
                    .first()
                    .map(|(key, _)| key.clone())
                    .unwrap_or_default(),
            }
        } else {
            UiStyleExpression::Literal(fallback.cloned().unwrap_or(UiValue::Color([1.0; 4])))
        };
    }
    match expr {
        UiStyleExpression::Token { token } => {
            egui::ComboBox::from_id_salt(ui.next_auto_id())
                .selected_text(if token.is_empty() {
                    "Select token"
                } else {
                    token.as_str()
                })
                .show_ui(ui, |ui| {
                    for (name, _) in available {
                        ui.selectable_value(token, name.clone(), name);
                    }
                });
        }
        UiStyleExpression::Literal(value) => {
            value_ui(ui, value);
        }
    }
}

fn unique_rule_name(map: &BTreeMap<String, UiStyleRule>, prefix: &str) -> String {
    for n in 1.. {
        let name = format!("{prefix}_{n}");
        if !map.contains_key(&name) {
            return name;
        }
    }
    unreachable!()
}

fn classes_ui(
    ui: &mut egui::Ui,
    sheet: &mut UiStyleSheet,
    query: &str,
    tokens: &[(String, UiValue)],
) {
    if ui.small_button("＋ Class").clicked() {
        let name = unique_rule_name(&sheet.classes, "class");
        sheet.classes.insert(name, UiStyleRule::default());
    }
    let names: Vec<String> = sheet.classes.keys().cloned().collect();
    let mut remove = None;
    let mut rename = None;
    for name in names {
        if !name.to_lowercase().contains(&query.to_lowercase()) {
            continue;
        }
        egui::CollapsingHeader::new(&name)
            .id_salt(("style_class", &name))
            .show(ui, |ui| {
                let mut next = name.clone();
                ui.horizontal(|ui| {
                    let edit = ui.add(egui::TextEdit::singleline(&mut next).desired_width(160.0));
                    if edit.lost_focus() && next != name {
                        rename = Some((name.clone(), next.trim().to_string()));
                    }
                    if ui.small_button("Удалить").clicked() {
                        remove = Some(name.clone());
                    }
                });
                if let Some(rule) = sheet.classes.get_mut(&name) {
                    // A class may target any component type.
                    let all = COMPONENTS
                        .iter()
                        .flat_map(|k| rule_fields(k))
                        .collect::<Vec<_>>();
                    ui.menu_button("＋ Property", |ui| {
                        for path in &all {
                            if !rule.0.contains_key(path) && ui.button(path).clicked() {
                                if let Some(value) = default_value_for_path(path) {
                                    rule.0
                                        .insert(path.clone(), UiStyleExpression::Literal(value));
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
                                expression_ui_for_path(ui, &path, expr, tokens);
                            }
                            if ui.small_button("✕").clicked() {
                                rule.0.remove(&path);
                            }
                        });
                    }
                }
            });
    }
    if let Some(name) = remove {
        sheet.classes.remove(&name);
    }
    if let Some((from, to)) = rename {
        if !to.is_empty() && !sheet.classes.contains_key(&to) {
            if let Some(rule) = sheet.classes.remove(&from) {
                sheet.classes.insert(to, rule);
            }
        }
    }
}

fn component_map_ui(
    ui: &mut egui::Ui,
    map: &mut BTreeMap<String, UiStyleRule>,
    component: &str,
    query: &str,
    selected: &mut String,
    tokens: &[(String, UiValue)],
    allowed_names: &[&str],
    paint_only: bool,
) {
    if allowed_names.is_empty() {
        if ui.small_button("＋ Variant").clicked() {
            let name = unique_rule_name(map, "variant");
            map.insert(name.clone(), UiStyleRule::default());
            *selected = name;
        }
    } else {
        ui.menu_button("＋ Rule", |ui| {
            for name in allowed_names {
                if !map.contains_key(*name) && ui.button(*name).clicked() {
                    map.insert((*name).to_string(), UiStyleRule::default());
                    *selected = (*name).to_string();
                    ui.close();
                }
            }
        });
    }
    let names = map.keys().cloned().collect::<Vec<_>>();
    egui::ComboBox::from_id_salt(ui.next_auto_id())
        .selected_text(if selected.is_empty() {
            "Select..."
        } else {
            selected.as_str()
        })
        .show_ui(ui, |ui| {
            for name in names
                .iter()
                .filter(|name| name.to_lowercase().contains(&query.to_lowercase()))
            {
                ui.selectable_value(selected, name.clone(), name);
            }
        });
    if let Some(rule) = map.get_mut(selected) {
        rule_ui(ui, rule, tokens, component, paint_only);
        if ui.small_button("Удалить вариант").clicked() {
            map.remove(selected);
            selected.clear();
        }
    }
}

fn components_ui(
    ui: &mut egui::Ui,
    sheet: &mut UiStyleSheet,
    query: &str,
    component: &mut String,
    selected: &mut String,
    size_selected: &mut String,
    state_selected: &mut String,
    variant_state_selected: &mut String,
    tokens: &[(String, UiValue)],
) {
    egui::ComboBox::from_id_salt("style_component_kind")
        .selected_text(component.as_str())
        .show_ui(ui, |ui| {
            for kind in COMPONENTS {
                ui.selectable_value(component, (*kind).into(), *kind);
            }
        });
    // Work on temporary maps. Opening this panel must not create empty
    // serialized groups or mark a previously saved stylesheet as dirty.
    ui.label("Semantic variants");
    let mut variants = sheet.variants.get(component).cloned().unwrap_or_default();
    component_map_ui(
        ui,
        &mut variants,
        component,
        query,
        selected,
        tokens,
        &[],
        false,
    );
    if variants.is_empty() {
        sheet.variants.remove(component);
    } else {
        sheet.variants.insert(component.clone(), variants);
    }
    ui.separator();
    ui.label("Size variants");
    let mut sizes = sheet.sizes.get(component).cloned().unwrap_or_default();
    component_map_ui(
        ui,
        &mut sizes,
        component,
        query,
        size_selected,
        tokens,
        &["small", "medium", "large"],
        false,
    );
    if sizes.is_empty() {
        sheet.sizes.remove(component);
    } else {
        sheet.sizes.insert(component.clone(), sizes);
    }
    ui.separator();
    ui.label("Shared interaction states");
    let mut states = sheet.states.get(component).cloned().unwrap_or_default();
    component_map_ui(
        ui,
        &mut states,
        component,
        query,
        state_selected,
        tokens,
        &[
            "normal", "hover", "pressed", "focused", "disabled", "selected", "checked",
        ],
        true,
    );
    if states.is_empty() {
        sheet.states.remove(component);
    } else {
        sheet.states.insert(component.clone(), states);
    }
    ui.separator();
    ui.label("Variant-specific state rules");
    egui::ComboBox::from_id_salt("ui_variant_states_target")
        .selected_text(if selected.is_empty() {
            "Select variant above"
        } else {
            selected.as_str()
        })
        .show_ui(ui, |ui| {
            for variant in sheet
                .variants
                .get(component)
                .into_iter()
                .flat_map(|m| m.keys())
            {
                ui.selectable_value(selected, variant.clone(), variant);
            }
        });
    if sheet
        .variants
        .get(component)
        .is_some_and(|variants| variants.contains_key(selected))
    {
        let mut state_rules = sheet
            .variant_states
            .get(component)
            .and_then(|variants| variants.get(selected))
            .cloned()
            .unwrap_or_default();
        component_map_ui(
            ui,
            &mut state_rules,
            component,
            query,
            variant_state_selected,
            tokens,
            &[
                "normal", "hover", "pressed", "focused", "disabled", "selected", "checked",
            ],
            true,
        );
        if state_rules.is_empty() {
            if let Some(variants) = sheet.variant_states.get_mut(component) {
                variants.remove(selected);
                if variants.is_empty() {
                    sheet.variant_states.remove(component);
                }
            }
        } else {
            sheet
                .variant_states
                .entry(component.clone())
                .or_default()
                .insert(selected.clone(), state_rules);
        }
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
        .selected_text(if selected.is_empty() {
            "Theme..."
        } else {
            selected.as_str()
        })
        .show_ui(ui, |ui| {
            for name in sheet.themes.keys() {
                ui.selectable_value(selected, name.clone(), name);
            }
        });
    if !selected.is_empty() {
        let mut next = selected.clone();
        ui.horizontal(|ui| {
            ui.label("Rename theme");
            let edit = ui.add(egui::TextEdit::singleline(&mut next).desired_width(140.0));
            if edit.lost_focus()
                && next != *selected
                && !next.trim().is_empty()
                && !sheet.themes.contains_key(next.trim())
            {
                if let Some(tokens) = sheet.themes.remove(selected) {
                    let name = next.trim().to_string();
                    sheet.themes.insert(name.clone(), tokens);
                    *selected = name;
                }
            }
        });
    }
    let base = sheet.tokens.clone();
    if let Some(overrides) = sheet.themes.get_mut(selected) {
        ui.label("Override base tokens for selected theme");
        let keys = overrides.keys().cloned().collect::<Vec<_>>();
        let mut remove = None;
        for key in keys {
            if !key.to_lowercase().contains(&query.to_lowercase()) {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(&key);
                if let Some(token) = overrides.get_mut(&key) {
                    token_ui(ui, token, false);
                }
                if ui.small_button("✕").clicked() {
                    remove = Some(key.clone());
                }
            });
        }
        if let Some(key) = remove {
            overrides.remove(&key);
        }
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

/// Interactive binding controls for a selected .gui element. This is separate
/// from the raw component Inspector: changing a token never embeds its RGBA.
pub(super) fn inspector(
    ui: &mut egui::Ui,
    rt: &mut graphon_ui::UiRuntime,
    index: usize,
    editor: &mut StyleEditorState,
) -> bool {
    use graphon_ui::{Component, UiDocument, UiStyleBinding};
    let has_style = rt.doc().elements[index]
        .components
        .iter()
        .any(|c| matches!(c, Component::Style(_)));
    if !has_style {
        if ui.small_button("＋ Style bindings").clicked() {
            rt.doc_mut().elements[index]
                .components
                .push(Component::Style(UiStyleBinding::default()));
            rt.invalidate();
            return true;
        }
        return false;
    }
    let element = rt.doc().elements[index].clone();
    let binding = element
        .components
        .iter()
        .find_map(|component| {
            if let Component::Style(binding) = component {
                Some(binding.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    let linked = if binding.sheet.is_empty() {
        graphon_ui::DEFAULT_UI_STYLE_SHEET
    } else {
        binding.sheet.as_str()
    };
    if editor.matching_sheet(linked).is_none() && !editor.dirty() {
        if let Err(e) = editor.load(linked) {
            editor.error = Some(e);
        }
    }
    let Some(sheet) = editor.matching_sheet(linked).cloned() else {
        ui.weak(format!("Open stylesheet {linked} to edit bindings"));
        if ui.small_button("Open linked stylesheet").clicked() {
            if let Err(e) = editor.load(linked) {
                editor.error = Some(e);
            }
        }
        return false;
    };
    let mut changed = false;
    egui::CollapsingHeader::new("Style properties / computed")
        .id_salt(("ui_style_inspector", index))
        .default_open(false)
        .show(ui, |ui| {
            let mut effective_sheet = sheet.clone();
            if !binding.theme.is_empty() {
                if let Ok(themed) = sheet.with_theme(&binding.theme) {
                    effective_sheet = themed;
                }
            }
            ui.horizontal(|ui| {
                ui.label("Тема");
                let mut selected = binding.theme.clone();
                egui::ComboBox::from_id_salt(("style_inspector_theme", index))
                    .selected_text(if selected.is_empty() { "Base" } else { selected.as_str() })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut selected, String::new(), "Base");
                        for name in sheet.themes.keys() {
                            ui.selectable_value(&mut selected, name.clone(), name);
                        }
                    });
                if selected != binding.theme {
                    mutate_binding(rt, index, |b| b.theme = selected);
                    changed = true;
                }
            });
            ui.menu_button("Классы — список", |ui| {
                for name in sheet.classes.keys() {
                    let mut enabled = binding.classes.iter().any(|c| c == name);
                    if ui.checkbox(&mut enabled, name).changed() {
                        mutate_binding(rt, index, |b| {
                            if enabled && !b.classes.contains(name) {
                                b.classes.push(name.clone());
                            } else if !enabled {
                                b.classes.retain(|c| c != name);
                            }
                        });
                        changed = true;
                    }
                }
            });
            let fields = graphon_ui::ui_style_property_values(&element);
            let kinds: Vec<String> = fields.iter()
                .filter_map(|(path, _)| path.split_once('.').map(|(kind, _)| kind.to_string()))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter().collect();
            for kind in kinds {
                ui.horizontal(|ui| {
                    ui.label(format!("{kind}:"));
                    for (title, old, map) in [
                        ("Variant", binding.variants.get(&kind),
                            sheet.variants.get(&kind)),
                        ("Size", binding.size_variants.get(&kind),
                            sheet.sizes.get(&kind)),
                    ] {
                        let mut value = old.cloned().unwrap_or_default();
                        egui::ComboBox::from_id_salt(("ui_binding_variant", index, &kind, title))
                            .selected_text(if value.is_empty() { "Default" } else { value.as_str() })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut value, String::new(), "Default");
                                if let Some(choices) = map {
                                    for name in choices.keys() {
                                        ui.selectable_value(&mut value, name.clone(), name);
                                    }
                                }
                            });
                        if old.map(String::as_str).unwrap_or_default() != value {
                            let key = kind.clone();
                            mutate_binding(rt, index, |b| {
                                let map = if title == "Variant" {
                                    &mut b.variants
                                } else {
                                    &mut b.size_variants
                                };
                                if value.is_empty() { map.remove(&key); }
                                else { map.insert(key, value); }
                            });
                            changed = true;
                        }
                    }
                });
            }

            // Preview the computed cascade without touching authoring values.
            let mut computed = UiDocument {
                version: 1, params: Vec::new(), elements: vec![element.clone()],
                animations: Vec::new(),
            };
            let issues = graphon_ui::resolve_ui_styles(&mut computed, &mut |_| Ok(sheet.clone()));
            if !issues.is_empty() {
                ui.colored_label(ui.visuals().warn_fg_color,
                    format!("Style warnings: {}", issues.len()));
            }
            let values = graphon_ui::ui_style_property_values(&computed.elements[0]);
            ui.add(egui::TextEdit::singleline(&mut editor.property_filter)
                .hint_text("Фильтр свойств").desired_width(210.0));
            for (path, resolved_value) in values {
                if !path.to_lowercase().contains(&editor.property_filter.to_lowercase()) {
                    continue;
                }
                let source = graphon_ui::ui_style_property_source(
                    &binding, &effective_sheet, &path);
                ui.horizontal_wrapped(|ui| {
                    ui.label(&path).on_hover_text(&source);
                    ui.weak(&source);
                    let active = binding.overrides.get(&path);
                    let label = match active {
                        Some(UiStyleExpression::Token { token }) => token.as_str(),
                        Some(UiStyleExpression::Literal(_)) => "Local",
                        None => "Bind token…",
                    };
                    egui::ComboBox::from_id_salt(("ui_style_bind", index, &path))
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            for (name, token) in &sheet.tokens {
                                if let Ok(value) = effective_sheet.token_value(name) {
                                    if same_type(&value, &resolved_value)
                                        && ui.selectable_label(
                                            matches!(active, Some(UiStyleExpression::Token { token: current })
                                                if current == name), name
                                        ).clicked()
                                    {
                                        let path = path.clone();
                                        let name = name.clone();
                                        mutate_binding(rt, index, |b| {
                                            b.overrides.insert(path,
                                                UiStyleExpression::Token { token: name });
                                        });
                                        changed = true;
                                    }
                                }
                                let _ = token;
                            }
                        });
                    if ui.small_button("Local").on_hover_text("Local explicit value").clicked() {
                        let path = path.clone();
                        let value = resolved_value.clone();
                        mutate_binding(rt, index, |b| {
                            b.overrides.insert(path, UiStyleExpression::Literal(value));
                        });
                        changed = true;
                    }
                    if ui.add_enabled(active.is_some(), egui::Button::new("↺"))
                        .on_hover_text("Reset local override").clicked()
                    {
                        let path = path.clone();
                        mutate_binding(rt, index, |b| { b.overrides.remove(&path); });
                        changed = true;
                    }
                    if ui.small_button("Extract")
                        .on_hover_text("Extract computed value to named design token").clicked()
                    {
                        let before = editor.snapshot();
                        let Some(active_sheet) = editor.sheet.as_mut() else { return; };
                        let name = unique_token_for_property(active_sheet, &path);
                        active_sheet.tokens.insert(name.clone(),
                            token_for_property(&path, &resolved_value));
                        editor.record(before);
                        let path = path.clone();
                        mutate_binding(rt, index, |b| {
                            b.overrides.insert(path, UiStyleExpression::Token { token: name });
                        });
                        changed = true;
                    }
                });
                // A literal override is editable in-place; the source remains
                // a binding rather than copying computed class/variant values.
                if let Some(UiStyleExpression::Literal(mut value)) =
                    binding.overrides.get(&path).cloned()
                {
                    ui.horizontal(|ui| {
                        ui.weak("Local value");
                        if value_ui(ui, &mut value) {
                            let path = path.clone();
                            mutate_binding(rt, index, |b| {
                                b.overrides.insert(path, UiStyleExpression::Literal(value));
                            });
                            changed = true;
                        }
                    });
                } else {
                    ui.weak(format!("Computed: {resolved_value:?}"));
                }
            }
        });
    if changed {
        rt.invalidate();
    }
    changed
}

fn mutate_binding(
    rt: &mut graphon_ui::UiRuntime,
    index: usize,
    action: impl FnOnce(&mut graphon_ui::UiStyleBinding),
) {
    if let Some(graphon_ui::Component::Style(binding)) = rt.doc_mut().elements[index]
        .components
        .iter_mut()
        .find(|c| matches!(c, graphon_ui::Component::Style(_)))
    {
        action(binding);
    }
}

fn unique_token_for_property(sheet: &UiStyleSheet, path: &str) -> String {
    let base = format!("custom.{}", path.replace('.', "_"));
    if !sheet.tokens.contains_key(&base) {
        return base;
    }
    for i in 2.. {
        let name = format!("{base}_{i}");
        if !sheet.tokens.contains_key(&name) {
            return name;
        }
    }
    unreachable!()
}

fn token_for_property(path: &str, value: &UiValue) -> UiStyleToken {
    let kind = match value {
        UiValue::Color(_) if path.starts_with("glass_panel.") => UiTokenType::Glass,
        UiValue::Color(_) => UiTokenType::Color,
        UiValue::Str(_) if path.ends_with(".font") => UiTokenType::Font,
        UiValue::Str(_) => UiTokenType::Texture,
        UiValue::F32(_) if path.ends_with("radius") => UiTokenType::Radius,
        UiValue::F32(_) if path.ends_with("spacing") => UiTokenType::Spacing,
        UiValue::F32(_) if path.ends_with("opacity") => UiTokenType::Opacity,
        UiValue::F32(_) => UiTokenType::Number,
        UiValue::Bool(_) => UiTokenType::Number,
    };
    UiStyleToken {
        kind,
        value: Some(value.clone()),
        reference: None,
    }
}

/// Bulk style authoring for multi-selection. A new style metadata component is
/// attached only to elements edited by the user; original component data is kept.
pub(super) fn multi_inspector(
    ui: &mut egui::Ui,
    rt: &mut graphon_ui::UiRuntime,
    names: &[String],
    editor: &mut StyleEditorState,
) -> bool {
    editor.ensure_loaded();
    let Some(sheet) = editor.sheet.as_ref() else {
        return false;
    };
    let sheet_path = editor.path.clone();
    let mut changed = false;
    egui::CollapsingHeader::new("Style bindings — selection")
        .id_salt("ui_style_multi")
        .default_open(false)
        .show(ui, |ui| {
            let all_disabled = names.iter().all(|name| {
                rt.doc()
                    .find(name)
                    .is_some_and(|i| graphon_ui::ui_element_disabled(&rt.doc().elements[i]))
            });
            let mut disabled = all_disabled;
            if ui.checkbox(&mut disabled, "Disabled all").changed() {
                bulk_style(rt, names, &sheet_path, |binding| {
                    binding.disabled = disabled
                });
                changed = true;
            }
            ui.menu_button("Add class to selection", |ui| {
                for class in sheet.classes.keys() {
                    if ui.button(class).clicked() {
                        bulk_style(rt, names, &sheet_path, |binding| {
                            if !binding.classes.contains(class) {
                                binding.classes.push(class.clone());
                            }
                        });
                        changed = true;
                        ui.close();
                    }
                }
            });
            ui.menu_button("Remove class from selection", |ui| {
                for class in sheet.classes.keys() {
                    if ui.button(class).clicked() {
                        bulk_style(rt, names, &sheet_path, |binding| {
                            binding.classes.retain(|c| c != class);
                        });
                        changed = true;
                        ui.close();
                    }
                }
            });
            // A shared primary component type is a safe batch target; mixed
            // selections never get a variant for an unrelated component.
            let common_kind = names
                .iter()
                .filter_map(|name| rt.doc().find(name))
                .filter_map(|idx| {
                    graphon_ui::ui_style_property_values(&rt.doc().elements[idx])
                        .into_iter()
                        .next()
                        .and_then(|(path, _)| {
                            path.split_once('.').map(|(kind, _)| kind.to_string())
                        })
                })
                .fold(None::<String>, |acc, kind| match acc {
                    None => Some(kind),
                    Some(previous) if previous == kind => Some(previous),
                    _ => Some(String::new()),
                })
                .filter(|kind| !kind.is_empty());
            if let Some(kind) = common_kind {
                for (title, choices, is_size) in [
                    ("Apply variant", sheet.variants.get(&kind), false),
                    ("Apply size", sheet.sizes.get(&kind), true),
                ] {
                    ui.menu_button(title, |ui| {
                        if let Some(choices) = choices {
                            for choice in choices.keys() {
                                if ui.button(choice).clicked() {
                                    bulk_style(rt, names, &sheet_path, |binding| {
                                        let map = if is_size {
                                            &mut binding.size_variants
                                        } else {
                                            &mut binding.variants
                                        };
                                        map.insert(kind.clone(), choice.clone());
                                    });
                                    changed = true;
                                    ui.close();
                                }
                            }
                        }
                    });
                }
            }
        });
    if changed {
        rt.invalidate();
    }
    changed
}

fn bulk_style(
    rt: &mut graphon_ui::UiRuntime,
    names: &[String],
    sheet_path: &str,
    mut action: impl FnMut(&mut graphon_ui::UiStyleBinding),
) {
    for name in names {
        let Some(index) = rt.doc().find(name) else {
            continue;
        };
        let element = &mut rt.doc_mut().elements[index];
        if !element
            .components
            .iter()
            .any(|c| matches!(c, graphon_ui::Component::Style(_)))
        {
            let mut binding = graphon_ui::UiStyleBinding::default();
            binding.sheet = sheet_path.to_string();
            element
                .components
                .push(graphon_ui::Component::Style(binding));
        }
        if let Some(graphon_ui::Component::Style(binding)) = element
            .components
            .iter_mut()
            .find(|c| matches!(c, graphon_ui::Component::Style(_)))
        {
            action(binding);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sheet_edit_undo_snapshot_and_dirty_baseline() {
        let mut editor = StyleEditorState::default();
        editor.sheet = Some(UiStyleSheet::default());
        editor.saved = editor.snapshot();
        assert!(!editor.dirty());
        let before = editor.snapshot();
        editor.sheet.as_mut().unwrap().tokens.insert(
            "custom.tint".into(),
            token_from_value(&UiValue::Color([0.3, 0.4, 0.5, 1.0])),
        );
        editor.record(before.clone());
        assert!(editor.dirty());
        assert_eq!(editor.undo.len(), 1);
        assert!(editor
            .sheet
            .as_ref()
            .unwrap()
            .tokens
            .contains_key("custom.tint"));
        let previous = editor.undo.pop().unwrap();
        editor.sheet = Some(serde_yaml_ng::from_str(&previous).unwrap());
        assert!(!editor.dirty());
    }

    #[test]
    fn style_rule_picker_excludes_user_input_values() {
        let fields = rule_fields("button");
        assert!(fields.iter().any(|f| f == "button.normal"));
        assert!(!fields.iter().any(|f| f == "button.text"));
        let fields = rule_fields("checkbox");
        assert!(!fields.iter().any(|f| f == "checkbox.checked"));
    }

    #[test]
    fn extracted_color_has_typed_token_and_generated_name() {
        let mut sheet = UiStyleSheet::default();
        let name = unique_token_for_property(&sheet, "button.normal");
        assert_eq!(name, "custom.button_normal");
        sheet.tokens.insert(
            name.clone(),
            token_for_property("button.normal", &UiValue::Color([0.1, 0.2, 0.3, 1.0])),
        );
        assert_eq!(
            sheet.token_value(&name).unwrap(),
            UiValue::Color([0.1, 0.2, 0.3, 1.0])
        );
        assert_eq!(
            unique_token_for_property(&sheet, "button.normal"),
            "custom.button_normal_2"
        );
    }

    #[test]
    fn style_asset_path_does_not_escape_project_root() {
        assert!(asset_path("ui_styles/default.gstyle").is_ok());
        for path in [
            "../../outside.gstyle",
            "/tmp/out.gstyle",
            "ui_styles/bad.gui",
            "ui_styles/../escape.gstyle",
        ] {
            assert!(asset_path(path).is_err(), "{path}");
        }
    }
}
