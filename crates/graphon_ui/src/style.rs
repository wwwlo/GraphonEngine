//! Shared UI style sheets and a deterministic, bake-time style resolver.
//! Style bindings live in a metadata component, preserving existing .gui layouts.
//! Resolution operates on a cloned author document, never on saved source data.

use crate::model::{Component, UiDocument, UiValue};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub const DEFAULT_UI_STYLE_SHEET: &str = "ui_styles/default.gstyle";

/// Canonical asset-relative .gstyle key. No filesystem traversal or absolute
/// paths are allowed, including Windows separators in cross-platform files.
pub fn normalize_ui_style_path(raw: &str) -> Result<String, String> {
    let path = if raw.is_empty() {
        DEFAULT_UI_STYLE_SHEET
    } else {
        raw
    };
    let normalized = path.replace('\\', "/");
    let relative = normalized.strip_prefix("assets/").unwrap_or(&normalized);
    if relative.is_empty()
        || relative.starts_with('/')
        || relative.contains(':')
        || !relative.ends_with(".gstyle")
        || relative
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(format!("invalid style sheet path: {raw}"));
    }
    Ok(relative.to_string())
}

fn style_version() -> u32 {
    1
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiStyleBinding {
    /// Asset-relative path; empty means the project's default style sheet.
    pub sheet: String,
    /// Optional authored theme name; empty uses the base token set.
    pub theme: String,
    /// Ordered, later classes override earlier classes.
    pub classes: Vec<String>,
    /// Component type -> variant name, such as button -> primary.
    pub variants: BTreeMap<String, String>,
    /// Independent size variants (button -> small), composed after semantic variants.
    pub size_variants: BTreeMap<String, String>,
    /// Disabled widgets are excluded from hit testing, focus, editing and wheel input.
    pub disabled: bool,
    /// Persistent selected visual state, independent of hover and focus.
    pub selected: bool,
    /// Resolved paint-only state rules. Transient: never serialized into .gui.
    #[serde(skip)]
    pub resolved_states: Arc<BTreeMap<String, BTreeMap<String, UiValue>>>,
    /// Explicit local property values, highest static precedence.
    pub overrides: BTreeMap<String, UiStyleExpression>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiStyleSheet {
    #[serde(default = "style_version")]
    pub version: u32,
    pub tokens: BTreeMap<String, UiStyleToken>,
    pub classes: BTreeMap<String, UiStyleRule>,
    /// Component type -> variant name -> property rule.
    pub variants: BTreeMap<String, BTreeMap<String, UiStyleRule>>,
    /// Independent size rules: component -> small/medium/large -> properties.
    pub sizes: BTreeMap<String, BTreeMap<String, UiStyleRule>>,
    /// Shared visual states: component -> normal/hover/pressed/focused/disabled/selected/checked.
    pub states: BTreeMap<String, BTreeMap<String, UiStyleRule>>,
    /// Additional state rules scoped to semantic component variants.
    pub variant_states: BTreeMap<String, BTreeMap<String, BTreeMap<String, UiStyleRule>>>,
    /// Named theme overrides. Each token keeps the base token's type.
    pub themes: BTreeMap<String, BTreeMap<String, UiStyleToken>>,
}

impl Default for UiStyleSheet {
    fn default() -> Self {
        Self {
            version: style_version(),
            tokens: BTreeMap::new(),
            classes: BTreeMap::new(),
            variants: BTreeMap::new(),
            sizes: BTreeMap::new(),
            states: BTreeMap::new(),
            variant_states: BTreeMap::new(),
            themes: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UiStyleRule(pub BTreeMap<String, UiStyleExpression>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTokenType {
    Color,
    Number,
    Dimension,
    Opacity,
    Font,
    Texture,
    Radius,
    Spacing,
    Glass,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiStyleToken {
    #[serde(rename = "type")]
    pub kind: UiTokenType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<UiValue>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UiStyleExpression {
    Token { token: String },
    Literal(UiValue),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiStyleIssue {
    pub element: String,
    pub message: String,
}

impl UiStyleSheet {
    pub fn from_yaml(src: &str) -> Result<Self, String> {
        let sheet: Self = serde_yaml_ng::from_str(src).map_err(|e| e.to_string())?;
        if sheet.version != 1 {
            return Err(format!("unsupported .gstyle version {}", sheet.version));
        }
        // Validate every named token before accepting a hot-reloaded sheet.
        // This keeps the previously resolved UI when a newly saved token is
        // missing, ill-typed or part of a reference cycle.
        for name in sheet.tokens.keys() {
            sheet.token_value(name)?;
        }
        for theme in sheet.themes.keys() {
            sheet.with_theme(theme)?;
        }
        Ok(sheet)
    }

    /// Resolve a theme into a concrete token map once per UI rebuild.
    pub fn with_theme(&self, name: &str) -> Result<Self, String> {
        let changes = self
            .themes
            .get(name)
            .ok_or_else(|| format!("unknown UI theme '{name}'"))?;
        let mut themed = self.clone();
        for (key, replacement) in changes {
            let base = self
                .tokens
                .get(key)
                .ok_or_else(|| format!("theme '{name}': unknown token '{key}'"))?;
            if base.kind != replacement.kind {
                return Err(format!("theme '{name}': incompatible type for '{key}'"));
            }
            themed.tokens.insert(key.clone(), replacement.clone());
        }
        for key in themed.tokens.keys() {
            themed.token_value(key)?;
        }
        Ok(themed)
    }

    /// Resolve one token with exact type checking and cycle detection.
    pub fn token_value(&self, name: &str) -> Result<UiValue, String> {
        self.token_value_inner(name, &mut Vec::new())
            .map(|(_, v)| v)
    }

    fn token_value_inner(
        &self,
        name: &str,
        stack: &mut Vec<String>,
    ) -> Result<(UiTokenType, UiValue), String> {
        if stack.iter().any(|entry| entry == name) {
            return Err(format!(
                "cyclic style token reference: {} -> {name}",
                stack.join(" -> ")
            ));
        }
        let token = self
            .tokens
            .get(name)
            .ok_or_else(|| format!("unknown style token {name}"))?;
        stack.push(name.to_string());
        let result = match (&token.value, &token.reference) {
            (Some(_), Some(_)) => Err(format!("style token {name} has both value and ref")),
            (None, None) => Err(format!("style token {name} has no value or ref")),
            (Some(value), None) => {
                if token_accepts(token.kind, value) {
                    Ok((token.kind, value.clone()))
                } else {
                    Err(format!(
                        "style token {name} has incompatible value for {:?}",
                        token.kind
                    ))
                }
            }
            (None, Some(reference)) => {
                let (kind, value) = self.token_value_inner(reference, stack)?;
                if kind == token.kind {
                    Ok((kind, value))
                } else {
                    Err(format!(
                        "style token {name} refers to {:?}, expected {:?}",
                        kind, token.kind
                    ))
                }
            }
        };
        stack.pop();
        result
    }
}

fn token_accepts(kind: UiTokenType, value: &UiValue) -> bool {
    match (kind, value) {
        (UiTokenType::Color | UiTokenType::Glass, UiValue::Color(c)) => {
            c.iter().all(|n| n.is_finite() && (0.0..=1.0).contains(n))
        }
        (UiTokenType::Opacity, UiValue::F32(v)) => v.is_finite() && (0.0..=1.0).contains(v),
        (UiTokenType::Radius | UiTokenType::Spacing | UiTokenType::Dimension, UiValue::F32(v)) => {
            v.is_finite() && *v >= 0.0
        }
        (UiTokenType::Number, UiValue::F32(v)) => v.is_finite(),
        (UiTokenType::Font | UiTokenType::Texture, UiValue::Str(_)) => true,
        _ => false,
    }
}

/// Non-destructively resolve static styles on a runtime copy of an authored document.
/// Missing/broken assets and invalid rules are reported but never corrupt the document.
pub fn resolve_ui_styles(
    doc: &mut UiDocument,
    loader: &mut dyn FnMut(&str) -> Result<UiStyleSheet, String>,
) -> Vec<UiStyleIssue> {
    resolve_ui_styles_with_theme(doc, loader, None)
}

/// Resolve with an optional runtime-wide theme. An explicit per-element
/// theme wins; sheets lacking a global theme fall back to their base tokens.
pub fn resolve_ui_styles_with_theme(
    doc: &mut UiDocument,
    loader: &mut dyn FnMut(&str) -> Result<UiStyleSheet, String>,
    global_theme: Option<&str>,
) -> Vec<UiStyleIssue> {
    let mut issues = Vec::new();
    let mut sheets: HashMap<String, Result<UiStyleSheet, String>> = HashMap::new();
    let mut themed_sheets: HashMap<(String, String), Result<UiStyleSheet, String>> = HashMap::new();
    for element in &mut doc.elements {
        let bindings: Vec<UiStyleBinding> = element
            .components
            .iter()
            .filter_map(|c| match c {
                Component::Style(b) => Some(b.clone()),
                _ => None,
            })
            .collect();
        if bindings.len() > 1 {
            issues.push(UiStyleIssue {
                element: element.name.clone(),
                message: "more than one style component on an element".into(),
            });
        }
        for binding in bindings {
            let path = match normalize_ui_style_path(&binding.sheet) {
                Ok(path) => path,
                Err(message) => {
                    issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message,
                    });
                    continue;
                }
            };
            let loaded = sheets.entry(path.clone()).or_insert_with(|| loader(&path));
            let sheet = match loaded {
                Ok(sheet) => sheet,
                Err(err) => {
                    issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("{path}: {err}"),
                    });
                    continue;
                }
            };
            if sheet.version != 1 {
                issues.push(UiStyleIssue {
                    element: element.name.clone(),
                    message: format!("{path}: unsupported version {}", sheet.version),
                });
                continue;
            }
            let effective_theme = if !binding.theme.is_empty() {
                binding.theme.as_str()
            } else {
                global_theme.unwrap_or_default()
            };
            // A global theme may not exist in every sheet (plugins/mods
            // often ship only a base palette). Keep the sheet's base style.
            let effective_theme =
                if binding.theme.is_empty() && !sheet.themes.contains_key(effective_theme) {
                    ""
                } else {
                    effective_theme
                };
            let sheet = if effective_theme.is_empty() {
                sheet
            } else {
                let themed = themed_sheets
                    .entry((path.clone(), effective_theme.to_string()))
                    .or_insert_with(|| sheet.with_theme(effective_theme));
                match themed {
                    Ok(sheet) => sheet,
                    Err(err) => {
                        issues.push(UiStyleIssue {
                            element: element.name.clone(),
                            message: format!("{path}: {err}"),
                        });
                        continue;
                    }
                }
            };

            // Defaults are retained. The static cascade is variant -> ordered
            // classes -> local overrides; dynamic runtime state remains last.
            let mut cascade = Vec::<(String, UiStyleExpression)>::new();
            for (component, variant) in &binding.variants {
                match sheet.variants.get(component).and_then(|v| v.get(variant)) {
                    Some(rule) => cascade.extend(
                        rule.0
                            .iter()
                            .map(|(key, value)| (key.clone(), value.clone())),
                    ),
                    None => issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("unknown variant {component}/{variant}"),
                    }),
                }
            }
            for (component, size) in &binding.size_variants {
                match sheet.sizes.get(component).and_then(|sizes| sizes.get(size)) {
                    Some(rule) => cascade.extend(
                        rule.0
                            .iter()
                            .map(|(key, value)| (key.clone(), value.clone())),
                    ),
                    None => issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("unknown size variant {component}/{size}"),
                    }),
                }
            }
            for class in &binding.classes {
                match sheet.classes.get(class) {
                    Some(rule) => cascade.extend(
                        rule.0
                            .iter()
                            .map(|(key, value)| (key.clone(), value.clone())),
                    ),
                    None => issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("unknown style class {class}"),
                    }),
                }
            }
            cascade.extend(binding.overrides);
            for (property, expr) in cascade {
                let value = expression_value(sheet, &expr);
                let result =
                    value.and_then(|v| apply_property(&mut element.components, &property, &v));
                if let Err(message) = result {
                    issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("{property}: {message}"),
                    });
                }
            }
            // Runtime state rules affect *paint only*, never text, layout,
            // user values, hit geometry or event routing. Build them once.
            let mut state_rules: BTreeMap<String, Vec<(String, UiStyleExpression)>> =
                BTreeMap::new();
            // Generic state rules also apply to class-only styled elements.
            // Each component contributes once, regardless of how many variants
            // and classes the author attached to the element.
            for component in &element.components {
                if let Some(states) = sheet.states.get(style_component_kind(component)) {
                    for (state, rule) in states {
                        state_rules.entry(state.clone()).or_default().extend(
                            rule.0
                                .iter()
                                .map(|(path, expr)| (path.clone(), expr.clone())),
                        );
                    }
                }
            }
            for (component, variant) in &binding.variants {
                if let Some(states) = sheet
                    .variant_states
                    .get(component)
                    .and_then(|variants| variants.get(variant))
                {
                    for (state, rule) in states {
                        state_rules.entry(state.clone()).or_default().extend(
                            rule.0
                                .iter()
                                .map(|(path, expr)| (path.clone(), expr.clone())),
                        );
                    }
                }
            }
            let mut resolved = BTreeMap::new();
            for (state, entries) in state_rules {
                if !matches!(
                    state.as_str(),
                    "normal"
                        | "hover"
                        | "pressed"
                        | "focused"
                        | "disabled"
                        | "selected"
                        | "checked"
                ) {
                    issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("unknown visual state {state}"),
                    });
                    continue;
                }
                let mut compiled = BTreeMap::new();
                for (property, expression) in entries {
                    let result = expression_value(sheet, &expression).and_then(|value| {
                        if !state_color_property(&property) {
                            return Err("state rules support paint colors only".into());
                        }
                        // Reuse component schema validation without modifying
                        // the authored or statically resolved live component.
                        let mut probe = element.components.clone();
                        apply_property(&mut probe, &property, &value)?;
                        Ok(value)
                    });
                    match result {
                        Ok(value) => {
                            compiled.insert(property, value);
                        }
                        Err(message) => issues.push(UiStyleIssue {
                            element: element.name.clone(),
                            message: format!("{state}: {property}: {message}"),
                        }),
                    }
                }
                resolved.insert(state, compiled);
            }
            if let Some(Component::Style(style)) = element
                .components
                .iter_mut()
                .find(|c| matches!(c, Component::Style(_)))
            {
                // Frames already clone the retained UI element; Arc keeps
                // the compiled state palette shared rather than copying
                // all its maps and values each frame.
                style.resolved_states = Arc::new(resolved);
            }
        }
    }
    issues
}

fn style_component_kind(component: &Component) -> &'static str {
    match component {
        Component::Canvas(_) => "canvas",
        Component::Panel(_) => "panel",
        Component::GlassPanel(_) => "glass_panel",
        Component::Text(_) => "text",
        Component::Button(_) => "button",
        Component::CheckBox(_) => "checkbox",
        Component::ProgressBar(_) => "progress_bar",
        Component::Slider(_) => "slider",
        Component::ScrollView(_) => "scroll_view",
        Component::ListView(_) => "list_view",
        Component::GridView(_) => "grid_view",
        Component::RadioButton(_) => "radio_button",
        Component::Tabs(_) => "tabs",
        Component::TextInput(_) => "text_input",
        Component::Dropdown(_) => "dropdown",
        Component::Image(_) => "image",
        Component::NineSlice(_) => "nine_slice",
        Component::LayoutBox(_) => "layout_box",
        Component::ClipRect(_) => "clip_rect",
        Component::Tooltip(_) => "tooltip",
        Component::ScrollBar(_) => "scroll_bar",
        Component::RichText(_) => "rich_text",
        Component::Fragment(_) => "fragment",
        Component::Style(_) => "style",
    }
}

fn expression_value(
    sheet: &UiStyleSheet,
    expression: &UiStyleExpression,
) -> Result<UiValue, String> {
    match expression {
        UiStyleExpression::Literal(value) => Ok(value.clone()),
        UiStyleExpression::Token { token } => sheet.token_value(token),
    }
}

/// State rules must never change intrinsic sizes, animation values or text.
/// This set is intentionally narrower than static styleable properties.
/// Validate even currently unused declarations, before a stylesheet is
/// published or hot reloaded. Editors may hold incomplete rules in memory,
/// but saved runtime assets must not contain broken property paths, token
/// references or paint-state geometry edits.
impl UiStyleSheet {
    pub fn validate_all_rules(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let mut variants = vec![("base".to_string(), self.clone())];
        for name in self.themes.keys() {
            match self.with_theme(name) {
                Ok(theme) => variants.push((name.clone(), theme)),
                Err(error) => errors.push(format!("theme {name}: {error}")),
            }
        }
        for (theme_name, sheet) in &variants {
            let check = |context: &str, rule: &UiStyleRule, state: bool| -> Vec<String> {
                let mut local = Vec::new();
                for (path, expression) in &rule.0 {
                    let result: Result<(), String> = (|| {
                        if state && !state_color_property(path) {
                            return Err("state rules may only change paint colors".into());
                        }
                        let (kind, _) = path
                            .split_once('.')
                            .ok_or_else(|| "expected component.field".to_string())?;
                        let mut components = vec![default_style_component(kind)
                            .ok_or_else(|| format!("unsupported component '{kind}'"))?];
                        let value = expression_value(sheet, expression)?;
                        if let UiValue::F32(v) = &value {
                            if !v.is_finite() {
                                return Err("non-finite numeric style value".into());
                            }
                        }
                        if let UiValue::Color(c) = &value {
                            if !c.iter().all(|v| v.is_finite()) {
                                return Err("non-finite color channel".into());
                            }
                        }
                        apply_property(&mut components, path, &value)
                    })();
                    if let Err(message) = result {
                        local.push(format!("{theme_name}/{context}/{path}: {message}"));
                    }
                }
                local
            };
            for (name, rule) in &sheet.classes {
                errors.extend(check(&format!("class {name}"), rule, false));
            }
            for (kind, rules) in &sheet.variants {
                for (name, rule) in rules {
                    errors.extend(check(&format!("variant {kind}/{name}"), rule, false));
                }
            }
            for (kind, rules) in &sheet.sizes {
                for (name, rule) in rules {
                    errors.extend(check(&format!("size {kind}/{name}"), rule, false));
                }
            }
            for (kind, rules) in &sheet.states {
                for (name, rule) in rules {
                    if !valid_ui_style_state(name) {
                        errors.push(format!("{theme_name}: unknown state {kind}/{name}"));
                    }
                    errors.extend(check(&format!("state {kind}/{name}"), rule, true));
                }
            }
            for (kind, variants) in &sheet.variant_states {
                for (variant, rules) in variants {
                    if !sheet
                        .variants
                        .get(kind)
                        .is_some_and(|v| v.contains_key(variant))
                    {
                        errors.push(format!(
                            "{theme_name}: state of unknown variant {kind}/{variant}"
                        ));
                    }
                    for (state, rule) in rules {
                        if !valid_ui_style_state(state) {
                            errors.push(format!(
                                "{theme_name}: unknown variant state {kind}/{variant}/{state}"
                            ));
                        }
                        errors.extend(check(
                            &format!("state {kind}/{variant}/{state}"),
                            rule,
                            true,
                        ));
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn valid_ui_style_state(state: &str) -> bool {
    matches!(
        state,
        "normal" | "hover" | "pressed" | "focused" | "disabled" | "selected" | "checked"
    )
}

fn default_style_component(kind: &str) -> Option<Component> {
    Some(match kind {
        "panel" => Component::Panel(Default::default()),
        "glass_panel" => Component::GlassPanel(Default::default()),
        "text" => Component::Text(Default::default()),
        "button" => Component::Button(Default::default()),
        "checkbox" => Component::CheckBox(Default::default()),
        "radio_button" => Component::RadioButton(Default::default()),
        "slider" => Component::Slider(Default::default()),
        "scroll_bar" => Component::ScrollBar(Default::default()),
        "scroll_view" => Component::ScrollView(Default::default()),
        "progress_bar" => Component::ProgressBar(Default::default()),
        "tabs" => Component::Tabs(Default::default()),
        "text_input" => Component::TextInput(Default::default()),
        "dropdown" => Component::Dropdown(Default::default()),
        "image" => Component::Image(Default::default()),
        "nine_slice" => Component::NineSlice(Default::default()),
        "tooltip" => Component::Tooltip(Default::default()),
        "rich_text" => Component::RichText(Default::default()),
        _ => return None,
    })
}

fn state_color_property(path: &str) -> bool {
    let Some((kind, field)) = path.split_once('.') else {
        return false;
    };
    if matches!(kind, "canvas" | "fragment" | "style") {
        return false;
    }
    matches!(
        field,
        "color"
            | "normal"
            | "hover"
            | "pressed"
            | "active"
            | "active_color"
            | "text_color"
            | "placeholder_color"
            | "caret_color"
            | "check"
            | "fill"
            | "back"
            | "handle"
            | "track"
            | "bar_track"
            | "bar_handle"
            | "tint"
            | "glow"
    )
}

fn compatible_field(target: &Value, value: &Value) -> bool {
    match (target, value) {
        (Value::Number(_), Value::Number(_)) => true,
        (Value::Bool(_), Value::Bool(_)) => true,
        (Value::String(_), Value::String(_)) => true,
        (Value::Sequence(a), Value::Sequence(b)) => {
            a.len() == 4 && b.len() == 4 && b.iter().all(|v| matches!(v, Value::Number(_)))
        }
        _ => false,
    }
}

fn styleable(component: &str, field: &str) -> bool {
    let general = matches!(
        field,
        "color"
            | "font"
            | "size"
            | "normal"
            | "hover"
            | "pressed"
            | "active"
            | "text_color"
            | "corner_radius"
            | "glow"
            | "letter_spacing"
            | "fill"
            | "back"
            | "handle"
            | "image"
            | "hover_image"
            | "pressed_image"
            | "tint"
            | "blur_radius"
            | "refraction_strength"
            | "border_width"
            | "border_opacity"
            | "box_size"
            | "handle_size"
            | "track_height"
            | "bar_track"
            | "bar_handle"
            | "bar_width"
            | "header_height"
            | "active_color"
            | "row_height"
            | "spacing"
            | "thickness"
            | "wheel_step"
            | "texture"
            | "placeholder_color"
            | "caret_color"
            | "check"
            | "track"
            | "border_color"
    );
    general && !matches!(component, "canvas" | "fragment" | "style")
}

/// Apply an explicitly whitelisted presentation property without mutating
/// content, user values, layout anchors, animation paths or event bindings.
pub(crate) fn apply_property(
    components: &mut [Component],
    path: &str,
    value: &UiValue,
) -> Result<(), String> {
    let (kind, field) = path
        .split_once('.')
        .ok_or_else(|| "expected component.field".to_string())?;
    if field.contains('.') || !styleable(kind, field) {
        return Err("property is not styleable".into());
    }
    let kind_key = Value::String(kind.to_string());
    let field_key = Value::String(field.to_string());
    for component in components {
        if matches!(component, Component::Style(_)) {
            continue;
        }
        let mut serialized = serde_yaml_ng::to_value(&*component).map_err(|e| e.to_string())?;
        let Value::Mapping(ref mut outer) = serialized else {
            continue;
        };
        let Some(Value::Mapping(fields)) = outer.get_mut(&kind_key) else {
            continue;
        };
        let Some(existing) = fields.get(&field_key) else {
            return Err("unknown component property".into());
        };
        let resolved = serde_yaml_ng::to_value(value).map_err(|e| e.to_string())?;
        if !compatible_field(existing, &resolved) {
            return Err("style value type does not match component property".into());
        }
        fields.insert(field_key, resolved);
        *component = serde_yaml_ng::from_value(serialized)
            .map_err(|e| format!("invalid styled component: {e}"))?;
        return Ok(());
    }
    Err(format!("element has no component {kind}"))
}

/// Opt-in migration of legacy assets/ui_theme.yaml RGBA swatches. Existing
/// authored colors and style tokens are never modified or overwritten.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiStyleMigrationReport {
    pub created: usize,
    pub reused: usize,
    pub conflicts: usize,
    pub rejected: usize,
    /// Original palette swatch name -> stable, asset-scoped token name.
    pub mapping: BTreeMap<String, String>,
}

impl UiStyleSheet {
    pub fn import_legacy_palette(
        &mut self,
        swatches: &BTreeMap<String, [f32; 4]>,
    ) -> UiStyleMigrationReport {
        let mut report = UiStyleMigrationReport::default();
        for (original, color) in swatches {
            if !color
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                report.rejected += 1;
                continue;
            }
            let safe_name: String = original
                .trim()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        c.to_ascii_lowercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            let base = format!(
                "legacy.{}",
                if safe_name.is_empty() {
                    "swatch"
                } else {
                    &safe_name
                }
            );
            let expected = UiStyleToken {
                kind: UiTokenType::Color,
                value: Some(UiValue::Color(*color)),
                reference: None,
            };
            let mut selected = base.clone();
            for suffix in 2.. {
                match self.tokens.get(&selected) {
                    None => {
                        self.tokens.insert(selected.clone(), expected.clone());
                        report.created += 1;
                        break;
                    }
                    Some(current) if current == &expected => {
                        report.reused += 1;
                        break;
                    }
                    Some(_) => {
                        report.conflicts += 1;
                        selected = format!("{base}_{suffix}");
                    }
                }
            }
            report.mapping.insert(original.clone(), selected);
        }
        report
    }
}

/// Opt-in, nondestructive conversion of inline .gui swatch literals into
/// token references. Original RGBA remains a fallback when a sheet is absent.
/// Animation paths, widget values, hierarchy and transform remain untouched.
pub fn link_legacy_ui_colors(
    doc: &mut UiDocument,
    sheet_path: &str,
    swatches: &BTreeMap<String, [f32; 4]>,
    names: &BTreeMap<String, String>,
) -> usize {
    let Ok(target_sheet) = normalize_ui_style_path(sheet_path) else {
        return 0;
    };
    let mut linked = 0;
    for element in &mut doc.elements {
        let matching: Vec<(String, String)> = ui_style_property_values(element)
            .into_iter()
            .filter_map(|(path, value)| {
                let UiValue::Color(color) = value else {
                    return None;
                };
                swatches
                    .iter()
                    .find(|(_, sample)| **sample == color)
                    .and_then(|(name, _)| names.get(name))
                    .map(|token| (path, token.clone()))
            })
            .collect();
        if matching.is_empty() {
            continue;
        }
        let existing = element
            .components
            .iter()
            .position(|c| matches!(c, Component::Style(_)));
        if let Some(i) = existing {
            let Component::Style(binding) = &element.components[i] else {
                unreachable!()
            };
            // Do not mix token namespaces across different assets or replace
            // an explicitly authored local override.
            if normalize_ui_style_path(&binding.sheet).ok().as_deref()
                != Some(target_sheet.as_str())
            {
                continue;
            }
        } else {
            element.components.push(Component::Style(UiStyleBinding {
                sheet: target_sheet.clone(),
                ..Default::default()
            }));
        }
        let Some(Component::Style(binding)) = element
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::Style(_)))
        else {
            continue;
        };
        for (field, token) in matching {
            if let std::collections::btree_map::Entry::Vacant(slot) = binding.overrides.entry(field)
            {
                slot.insert(UiStyleExpression::Token { token });
                linked += 1;
            }
        }
    }
    linked
}

/// A stable view of fields the visual Inspector is allowed to style.
/// Content, control values, layout anchors and unknown fields are excluded.
pub fn ui_style_property_values(element: &crate::model::UiElement) -> Vec<(String, UiValue)> {
    let mut out = Vec::new();
    for component in &element.components {
        let kind = style_component_kind(component);
        if matches!(kind, "style" | "fragment" | "canvas") {
            continue;
        }
        let Ok(Value::Mapping(outer)) = serde_yaml_ng::to_value(component) else {
            continue;
        };
        let Some(Value::Mapping(fields)) = outer.get(&Value::String(kind.to_string())) else {
            continue;
        };
        for (key, value) in fields {
            let Value::String(field) = key else { continue };
            if !styleable(kind, field) {
                continue;
            }
            let typed = match value {
                Value::Number(_) => serde_yaml_ng::from_value::<f32>(value.clone())
                    .ok()
                    .map(UiValue::F32),
                Value::String(s) => Some(UiValue::Str(s.clone())),
                Value::Sequence(items) if items.len() == 4 => {
                    serde_yaml_ng::from_value::<[f32; 4]>(value.clone())
                        .ok()
                        .map(UiValue::Color)
                }
                _ => None,
            };
            if let Some(value) = typed {
                out.push((format!("{kind}.{field}"), value));
            }
        }
    }
    out
}

/// Explain the static cascade that contributed one property's final value.
/// The Inspector uses this for an actionable source indicator, not guesswork.
pub fn ui_style_property_source(
    binding: &UiStyleBinding,
    sheet: &UiStyleSheet,
    property: &str,
) -> String {
    if binding.overrides.contains_key(property) {
        return "Local override".into();
    }
    for class in binding.classes.iter().rev() {
        if sheet
            .classes
            .get(class)
            .is_some_and(|rule| rule.0.contains_key(property))
        {
            return format!("Class: {class}");
        }
    }
    for (component, size) in &binding.size_variants {
        if sheet
            .sizes
            .get(component)
            .and_then(|v| v.get(size))
            .is_some_and(|rule| rule.0.contains_key(property))
        {
            return format!("Size: {component}/{size}");
        }
    }
    for (component, variant) in &binding.variants {
        if sheet
            .variants
            .get(component)
            .and_then(|v| v.get(variant))
            .is_some_and(|rule| rule.0.contains_key(property))
        {
            return format!("Variant: {component}/{variant}");
        }
    }
    "Component default".into()
}

impl UiStyleSheet {
    /// Number of direct references to a design token across all style rules,
    /// aliases and theme token overrides. Useful before deleting/renaming it.
    pub fn token_usage(&self, name: &str) -> usize {
        fn rule_count(rule: &UiStyleRule, name: &str) -> usize {
            rule.0
                .values()
                .filter(|expr| {
                    matches!(
                        expr, UiStyleExpression::Token { token } if token == name
                    )
                })
                .count()
        }
        let mut count = self
            .tokens
            .values()
            .filter(|token| token.reference.as_deref() == Some(name))
            .count();
        count += self
            .classes
            .values()
            .map(|rule| rule_count(rule, name))
            .sum::<usize>();
        for variants in self.variants.values() {
            count += variants
                .values()
                .map(|rule| rule_count(rule, name))
                .sum::<usize>();
        }
        for sizes in self.sizes.values() {
            count += sizes
                .values()
                .map(|rule| rule_count(rule, name))
                .sum::<usize>();
        }
        for states in self.states.values() {
            count += states
                .values()
                .map(|rule| rule_count(rule, name))
                .sum::<usize>();
        }
        for variants in self.variant_states.values() {
            for states in variants.values() {
                count += states
                    .values()
                    .map(|rule| rule_count(rule, name))
                    .sum::<usize>();
            }
        }
        for overrides in self.themes.values() {
            count += overrides
                .values()
                .filter(|token| token.reference.as_deref() == Some(name))
                .count();
        }
        count
    }
}

impl UiStyleSheet {
    /// Rename an existing token and migrate references throughout the sheet.
    /// No serialized .gui changes are necessary for in-sheet usage.
    pub fn rename_token(&mut self, from: &str, to: &str) -> Result<(), String> {
        if from == to {
            return Ok(());
        }
        if to.trim().is_empty() || self.tokens.contains_key(to) {
            return Err(format!("invalid or duplicate style token name: {to}"));
        }
        let token = self
            .tokens
            .remove(from)
            .ok_or_else(|| format!("unknown token: {from}"))?;
        self.tokens.insert(to.to_string(), token);
        fn rewrite(token: &mut UiStyleToken, from: &str, to: &str) {
            if token.reference.as_deref() == Some(from) {
                token.reference = Some(to.to_string());
            }
        }
        fn rewrite_rule(rule: &mut UiStyleRule, from: &str, to: &str) {
            for expr in rule.0.values_mut() {
                if let UiStyleExpression::Token { token } = expr {
                    if token == from {
                        *token = to.to_string();
                    }
                }
            }
        }
        for token in self.tokens.values_mut() {
            rewrite(token, from, to);
        }
        for class in self.classes.values_mut() {
            rewrite_rule(class, from, to);
        }
        for variants in self.variants.values_mut() {
            for rule in variants.values_mut() {
                rewrite_rule(rule, from, to);
            }
        }
        for sizes in self.sizes.values_mut() {
            for rule in sizes.values_mut() {
                rewrite_rule(rule, from, to);
            }
        }
        for states in self.states.values_mut() {
            for rule in states.values_mut() {
                rewrite_rule(rule, from, to);
            }
        }
        for variants in self.variant_states.values_mut() {
            for states in variants.values_mut() {
                for rule in states.values_mut() {
                    rewrite_rule(rule, from, to);
                }
            }
        }
        for overrides in self.themes.values_mut() {
            if let Some(token) = overrides.remove(from) {
                overrides.insert(to.to_string(), token);
            }
            for token in overrides.values_mut() {
                rewrite(token, from, to);
            }
        }
        Ok(())
    }
}

/// True for a component explicitly disabled by authored (or runtime) style metadata.
pub fn ui_element_disabled(element: &crate::model::UiElement) -> bool {
    element.components.iter().any(|component| {
        matches!(
            component, Component::Style(style) if style.disabled
        )
    })
}

/// Apply pre-validated, pre-resolved visual state colors to the *frame clone*
/// of an element, not to the underlying runtime document. No YAML processing,
/// token lookup or allocation is required on the frame path.
pub fn apply_ui_visual_state(element: &mut crate::model::UiElement, state: &str) {
    let Some(i) = element
        .components
        .iter()
        .position(|c| matches!(c, Component::Style(_)))
    else {
        if state == "disabled" {
            for component in &mut element.components {
                dim_disabled_component(component);
            }
        }
        return;
    };
    let (left, rest) = element.components.split_at_mut(i);
    let Some((Component::Style(style), right)) = rest.split_first_mut() else {
        return;
    };
    let Some(properties) = style.resolved_states.get(state) else {
        if state == "disabled" {
            // Unstyled/legacy components still communicate disabled status.
            // A sheet's explicit disabled palette always takes precedence.
            for component in left.iter_mut().chain(right.iter_mut()) {
                dim_disabled_component(component);
            }
        }
        return;
    };
    for (path, value) in properties {
        let UiValue::Color(color) = value else {
            continue;
        };
        let Some((kind, source_field)) = path.split_once('.') else {
            continue;
        };
        // A state rule that sets the usual "normal" fill acts on the active
        // visual slot in legacy components without breaking old hover palettes.
        let field = if source_field == "normal" {
            match state {
                "hover" | "focused" => "hover",
                "pressed" if kind == "button" => "pressed",
                "pressed" => "hover",
                "selected" if kind == "tabs" => "active_color",
                "selected" if kind == "dropdown" => "active",
                _ => "normal",
            }
        } else {
            source_field
        };
        for component in left.iter_mut().chain(right.iter_mut()) {
            apply_state_color(component, kind, field, *color);
        }
    }
}

fn dim_disabled_component(component: &mut Component) {
    fn dim(color: &mut [f32; 4]) {
        color[0] *= 0.62;
        color[1] *= 0.62;
        color[2] *= 0.62;
        color[3] *= 0.68;
    }
    match component {
        Component::Panel(b) => dim(&mut b.color),
        Component::GlassPanel(b) => dim(&mut b.tint),
        Component::Text(b) => {
            dim(&mut b.color);
            dim(&mut b.glow);
        }
        Component::Image(b) => dim(&mut b.color),
        Component::NineSlice(b) => dim(&mut b.color),
        Component::ProgressBar(b) => {
            dim(&mut b.fill);
            dim(&mut b.back);
        }
        Component::Button(b) => {
            dim(&mut b.normal);
            dim(&mut b.hover);
            dim(&mut b.pressed);
            dim(&mut b.text_color);
        }
        Component::CheckBox(b) => {
            dim(&mut b.normal);
            dim(&mut b.hover);
            dim(&mut b.check);
            dim(&mut b.text_color);
        }
        Component::RadioButton(b) => {
            dim(&mut b.normal);
            dim(&mut b.hover);
            dim(&mut b.check);
            dim(&mut b.text_color);
        }
        Component::Slider(b) => {
            dim(&mut b.back);
            dim(&mut b.fill);
            dim(&mut b.handle);
        }
        Component::ScrollBar(b) => {
            dim(&mut b.track);
            dim(&mut b.handle);
        }
        Component::Tabs(b) => {
            dim(&mut b.normal);
            dim(&mut b.hover);
            dim(&mut b.active_color);
            dim(&mut b.text_color);
        }
        Component::TextInput(b) => {
            dim(&mut b.normal);
            dim(&mut b.hover);
            dim(&mut b.active);
            dim(&mut b.text_color);
            dim(&mut b.placeholder_color);
        }
        Component::Dropdown(b) => {
            dim(&mut b.normal);
            dim(&mut b.hover);
            dim(&mut b.active);
            dim(&mut b.text_color);
        }
        Component::ScrollView(b) => {
            dim(&mut b.bar_track);
            dim(&mut b.bar_handle);
        }
        _ => {}
    }
}

fn apply_state_color(component: &mut Component, kind: &str, field: &str, value: [f32; 4]) {
    match (kind, component) {
        ("panel", Component::Panel(c)) => {
            if field == "color" {
                c.color = value;
            }
        }
        ("glass_panel", Component::GlassPanel(c)) => {
            if field == "tint" {
                c.tint = value;
            }
        }
        ("text", Component::Text(c)) => match field {
            "color" => c.color = value,
            "glow" => c.glow = value,
            _ => {}
        },
        ("button", Component::Button(c)) => match field {
            "normal" => c.normal = value,
            "hover" => c.hover = value,
            "pressed" => c.pressed = value,
            "text_color" => c.text_color = value,
            _ => {}
        },
        ("checkbox", Component::CheckBox(c)) => match field {
            "normal" => c.normal = value,
            "hover" => c.hover = value,
            "check" => c.check = value,
            "text_color" => c.text_color = value,
            _ => {}
        },
        ("radio_button", Component::RadioButton(c)) => match field {
            "normal" => c.normal = value,
            "hover" => c.hover = value,
            "check" => c.check = value,
            "text_color" => c.text_color = value,
            _ => {}
        },
        ("slider", Component::Slider(c)) => match field {
            "fill" => c.fill = value,
            "back" => c.back = value,
            "handle" => c.handle = value,
            _ => {}
        },
        ("scroll_bar", Component::ScrollBar(c)) => match field {
            "track" => c.track = value,
            "handle" => c.handle = value,
            _ => {}
        },
        ("scroll_view", Component::ScrollView(c)) => match field {
            "bar_track" => c.bar_track = value,
            "bar_handle" => c.bar_handle = value,
            _ => {}
        },
        ("progress_bar", Component::ProgressBar(c)) => match field {
            "fill" => c.fill = value,
            "back" => c.back = value,
            _ => {}
        },
        ("tabs", Component::Tabs(c)) => match field {
            "normal" => c.normal = value,
            "hover" => c.hover = value,
            "active_color" => c.active_color = value,
            "text_color" => c.text_color = value,
            _ => {}
        },
        ("text_input", Component::TextInput(c)) => match field {
            "normal" => c.normal = value,
            "hover" => c.hover = value,
            "active" => c.active = value,
            "text_color" => c.text_color = value,
            "placeholder_color" => c.placeholder_color = value,
            "caret_color" => c.caret_color = value,
            _ => {}
        },
        ("dropdown", Component::Dropdown(c)) => match field {
            "normal" => c.normal = value,
            "hover" => c.hover = value,
            "active" => c.active = value,
            "text_color" => c.text_color = value,
            _ => {}
        },
        ("image", Component::Image(c)) => {
            if field == "color" {
                c.color = value;
            }
        }
        ("nine_slice", Component::NineSlice(c)) => {
            if field == "color" {
                c.color = value;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = r#"
version: 1
tokens:
  color.accent: { type: color, value: [0.2, 0.4, 0.8, 1] }
  color.button: { type: color, ref: color.accent }
  radius.md: { type: radius, value: 12.0 }
classes:
  rounded:
    button.corner_radius: { token: radius.md }
  danger:
    button.normal: [0.9, 0.1, 0.1, 1]
variants:
  button:
    primary:
      button.normal: { token: color.button }
"#;

    const DOCUMENT: &str = r#"
version: 1
elements:
  - name: start
    components:
      - style:
          classes: [rounded, danger]
          variants: { button: primary }
          overrides:
            button.normal: [0.4, 0.8, 0.4, 1]
      - button: { text: Play }
"#;

    #[test]
    fn style_sheet_roundtrip_and_aliases() {
        let sheet = UiStyleSheet::from_yaml(SHEET).unwrap();
        assert_eq!(
            sheet.token_value("color.button").unwrap(),
            UiValue::Color([0.2, 0.4, 0.8, 1.0])
        );
        let yaml = serde_yaml_ng::to_string(&sheet).unwrap();
        assert_eq!(UiStyleSheet::from_yaml(&yaml).unwrap(), sheet);
    }

    #[test]
    fn static_cascade_preserves_author_document() {
        let authored: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let mut runtime = authored.clone();
        let result = resolve_ui_styles(&mut runtime, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(result.is_empty(), "{result:?}");
        let button = runtime.elements[0]
            .components
            .iter()
            .find_map(|c| match c {
                Component::Button(b) => Some(b),
                _ => None,
            })
            .unwrap();
        assert_eq!(button.corner_radius, 12.0);
        assert_eq!(button.normal, [0.4, 0.8, 0.4, 1.0]);
        assert_eq!(button.text, "Play");
        assert_eq!(
            authored,
            serde_yaml_ng::from_str::<UiDocument>(DOCUMENT).unwrap()
        );
        assert_eq!(
            authored,
            serde_yaml_ng::from_str::<UiDocument>(&serde_yaml_ng::to_string(&authored).unwrap())
                .unwrap()
        );
    }

    #[test]
    fn class_overrides_variant_without_local_override() {
        let mut doc: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let Component::Style(binding) = &mut doc.elements[0].components[0] else {
            panic!("style")
        };
        binding.overrides.clear();
        let issues = resolve_ui_styles(&mut doc, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(issues.is_empty(), "{issues:?}");
        let Component::Button(button) = &doc.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(button.normal, [0.9, 0.1, 0.1, 1.0]);
    }

    #[test]
    fn token_cycles_and_type_errors_are_diagnostic() {
        let mut sheet = UiStyleSheet::from_yaml(SHEET).unwrap();
        sheet.tokens.get_mut("color.accent").unwrap().reference = Some("color.button".into());
        sheet.tokens.get_mut("color.accent").unwrap().value = None;
        assert!(sheet
            .token_value("color.button")
            .unwrap_err()
            .contains("cyclic"));
        sheet.tokens.get_mut("color.accent").unwrap().reference = None;
        sheet.tokens.get_mut("color.accent").unwrap().value = Some(UiValue::F32(5.0));
        assert!(sheet
            .token_value("color.button")
            .unwrap_err()
            .contains("incompatible"));
    }

    #[test]
    fn broken_styles_leave_component_defaults_intact() {
        let mut doc: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let before = doc.elements[0].components[1].clone();
        let issues = resolve_ui_styles(&mut doc, &mut |_| Err("file missing".into()));
        assert_eq!(issues.len(), 1);
        assert_eq!(doc.elements[0].components[1], before);
    }

    #[test]
    fn multiple_elements_share_one_sheet_load() {
        let authored: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let mut doc = authored.clone();
        let mut another = authored.elements[0].clone();
        another.name = "second".into();
        doc.elements.push(another);
        let mut loads = 0;
        let issues = resolve_ui_styles(&mut doc, &mut |_| {
            loads += 1;
            UiStyleSheet::from_yaml(SHEET)
        });
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(loads, 1, "same asset should be loaded once per rebuild");
        assert_eq!(doc.elements[0].components[1], doc.elements[1].components[1]);
    }

    #[test]
    fn invalid_style_value_keeps_existing_component_field() {
        let mut doc: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let Component::Style(binding) = &mut doc.elements[0].components[0] else {
            panic!("style")
        };
        binding.overrides.insert(
            "button.corner_radius".into(),
            UiStyleExpression::Literal(UiValue::Color([0.3; 4])),
        );
        let issues = resolve_ui_styles(&mut doc, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(issues.iter().any(|issue| issue.message.contains("type")));
        let Component::Button(button) = &doc.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(
            button.corner_radius, 12.0,
            "invalid local override must not erase class style"
        );
    }

    #[test]
    fn invalid_component_properties_are_rejected() {
        let mut doc: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let Component::Style(binding) = &mut doc.elements[0].components[0] else {
            panic!("style")
        };
        binding.overrides.insert(
            "button.text".into(),
            UiStyleExpression::Literal(UiValue::Str("Changed".into())),
        );
        let issues = resolve_ui_styles(&mut doc, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(issues.iter().any(|i| i.message.contains("not styleable")));
        let Component::Button(button) = &doc.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(button.text, "Play");
    }

    #[test]
    fn production_sheet_parses_and_checks_all_tokens() {
        let src = include_str!("../../../assets/ui_styles/default.gstyle");
        let sheet = UiStyleSheet::from_yaml(src).expect("default style sheet must be valid");
        assert!(sheet.variants["button"].contains_key("primary"));
        assert!(sheet.variants["button"].contains_key("secondary"));
        assert!(sheet.variants["button"].contains_key("danger"));
        assert!(sheet.sizes["button"].contains_key("small"));
        assert!(sheet.sizes["button"].contains_key("medium"));
        assert!(sheet.sizes["button"].contains_key("large"));
    }

    #[test]
    fn semantic_and_size_variants_compose_without_touching_content() {
        let sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        let authored: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: action
    components:
      - style:
          variants: { button: danger }
          size_variants: { button: large }
      - button: { text: "Delete Profile" }
"#,
        )
        .unwrap();
        let mut runtime = authored.clone();
        let issues = resolve_ui_styles(&mut runtime, &mut |_| Ok(sheet.clone()));
        assert!(issues.is_empty(), "{issues:?}");
        let Component::Button(button) = &runtime.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(button.text, "Delete Profile");
        assert_eq!(button.size, 22.0);
        assert_eq!(button.corner_radius, 16.0);
        assert_eq!(button.normal, [0.83, 0.15, 0.20, 1.0]);
        // Original author data retains both variant bindings and the label.
        let Component::Button(source) = &authored.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(source.size, 16.0);
        assert_eq!(source.text, "Delete Profile");
    }

    #[test]
    fn focused_selected_and_disabled_are_frame_only_visuals() {
        let sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        let mut doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: action
    components:
      - style:
          variants: { button: primary }
          size_variants: { button: medium }
          selected: true
      - button: { text: "Play" }
"#,
        )
        .unwrap();
        let issues = resolve_ui_styles(&mut doc, &mut |_| Ok(sheet.clone()));
        assert!(issues.is_empty(), "{issues:?}");
        let base = doc.elements[0].clone();
        let mut focused = base.clone();
        apply_ui_visual_state(&mut focused, "focused");
        let Component::Button(b) = &focused.components[1] else {
            panic!("button")
        };
        assert_eq!(b.hover, [0.35, 0.62, 1.0, 1.0]);
        let mut selected = base.clone();
        apply_ui_visual_state(&mut selected, "selected");
        let Component::Button(b) = &selected.components[1] else {
            panic!("button")
        };
        assert_eq!(b.normal, [0.15, 0.39, 0.88, 1.0]);
        let mut disabled = base.clone();
        apply_ui_visual_state(&mut disabled, "disabled");
        let Component::Button(b) = &disabled.components[1] else {
            panic!("button")
        };
        assert_eq!(b.normal, [0.22, 0.25, 0.30, 0.55]);
        assert_eq!(b.text_color, [0.63, 0.68, 0.74, 1.0]);
        assert_eq!(
            doc.elements[0], base,
            "paint must not mutate runtime component values"
        );
        let serialized = serde_yaml_ng::to_string(&doc).unwrap();
        assert!(
            !serialized.contains("resolved_states"),
            "frame state overrides must stay transient"
        );
    }

    #[test]
    fn checked_visual_state_applies_to_class_only_widget() {
        let sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        let mut doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: agreement
    components:
      - style: {}
      - checkbox: { text: "I agree", checked: true }
"#,
        )
        .unwrap();
        let issues = resolve_ui_styles(&mut doc, &mut |_| Ok(sheet.clone()));
        assert!(issues.is_empty(), "{issues:?}");
        let mut rendered = doc.elements[0].clone();
        apply_ui_visual_state(&mut rendered, "checked");
        let Component::CheckBox(b) = &rendered.components[1] else {
            panic!("checkbox")
        };
        assert_eq!(b.check, [0.20, 0.48, 0.95, 1.0]);
        assert!(b.checked);
    }

    #[test]
    fn invalid_state_rules_cannot_override_geometry_or_content() {
        let mut sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        let state = sheet
            .variant_states
            .get_mut("button")
            .unwrap()
            .get_mut("primary")
            .unwrap()
            .get_mut("disabled")
            .unwrap();
        state.0.insert(
            "button.size".into(),
            UiStyleExpression::Literal(UiValue::F32(256.0)),
        );
        state.0.insert(
            "button.text".into(),
            UiStyleExpression::Literal(UiValue::Str("BAD".into())),
        );
        let mut doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: start
    components:
      - style: { variants: { button: primary }, disabled: true }
      - button: { text: "Start" }
"#,
        )
        .unwrap();
        let issues = resolve_ui_styles(&mut doc, &mut |_| Ok(sheet.clone()));
        assert_eq!(
            issues
                .iter()
                .filter(|issue| issue.message.contains("paint colors only"))
                .count(),
            2
        );
        let mut visual = doc.elements[0].clone();
        apply_ui_visual_state(&mut visual, "disabled");
        let Component::Button(button) = &visual.components[1] else {
            panic!("button")
        };
        assert_eq!(button.text, "Start");
        assert_eq!(button.size, 16.0);
        assert!(ui_element_disabled(&visual));
    }

    #[test]
    fn size_variants_classes_and_overrides_follow_declared_precedence() {
        let sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        let authored: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: action
    components:
      - style:
          variants: { button: primary }
          size_variants: { button: large }
          classes: [rounded]
          disabled: false
          selected: true
          overrides:
            button.corner_radius: 9.0
      - button: { text: "OK" }
"#,
        )
        .unwrap();
        let encoded = serde_yaml_ng::to_string(&authored).unwrap();
        let reread: UiDocument = serde_yaml_ng::from_str(&encoded).unwrap();
        assert_eq!(authored, reread, "new .gui metadata must survive save/load");
        let mut runtime = authored.clone();
        let issues = resolve_ui_styles(&mut runtime, &mut |_| Ok(sheet.clone()));
        assert!(issues.is_empty(), "{issues:?}");
        let Component::Button(button) = &runtime.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(button.size, 22.0);
        assert_eq!(
            button.corner_radius, 9.0,
            "local override takes precedence over class and size"
        );
        let Component::Style(style) = &reread.elements[0].components[0] else {
            panic!("style")
        };
        assert!(style.selected);
        assert!(!style.disabled);
        assert_eq!(
            style.size_variants.get("button").map(String::as_str),
            Some("large")
        );
    }

    #[test]
    fn themes_replace_typed_tokens_and_cache_one_sheet_per_theme() {
        let yaml = r#"
version: 1
tokens:
  color.accent: { type: color, value: [0.2, 0.4, 0.8, 1.0] }
  color.button: { type: color, ref: color.accent }
themes:
  dark:
    color.accent: { type: color, value: [0.9, 0.5, 0.2, 1.0] }
variants:
  button:
    primary:
      button.normal: { token: color.button }
"#;
        let sheet = UiStyleSheet::from_yaml(yaml).unwrap();
        assert_eq!(
            sheet
                .with_theme("dark")
                .unwrap()
                .token_value("color.button")
                .unwrap(),
            UiValue::Color([0.9, 0.5, 0.2, 1.0])
        );
        let doc_src = r#"
version: 1
elements:
  - name: first
    components:
      - style: { theme: dark, variants: { button: primary } }
      - button: { text: First }
  - name: second
    components:
      - style: { theme: dark, variants: { button: primary } }
      - button: { text: Second }
"#;
        let mut doc: UiDocument = serde_yaml_ng::from_str(doc_src).unwrap();
        let mut load_count = 0;
        let issues = resolve_ui_styles(&mut doc, &mut |_| {
            load_count += 1;
            Ok(sheet.clone())
        });
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(load_count, 1);
        for e in doc.elements {
            let Component::Button(b) = &e.components[1] else {
                panic!("button")
            };
            assert_eq!(b.normal, [0.9, 0.5, 0.2, 1.0]);
        }
    }

    #[test]
    fn theme_rejects_unknown_and_incompatible_tokens() {
        let yaml = r#"
version: 1
tokens:
  color.accent: { type: color, value: [0.2, 0.4, 0.8, 1.0] }
themes:
  bad:
    color.accent: { type: number, value: 9.0 }
"#;
        assert!(UiStyleSheet::from_yaml(yaml).is_err());
    }

    #[test]
    fn rename_token_updates_references_in_all_rule_groups_and_themes() {
        let mut sheet = UiStyleSheet::from_yaml(
            r#"
version: 1
tokens:
  original: { type: color, value: [0.1, 0.2, 0.3, 1.0] }
  alias: { type: color, ref: original }
classes:
  accent:
    button.normal: { token: original }
themes:
  dark:
    original: { type: color, value: [0.6, 0.7, 0.8, 1.0] }
"#,
        )
        .unwrap();
        sheet.rename_token("original", "renamed").unwrap();
        assert_eq!(sheet.tokens["alias"].reference.as_deref(), Some("renamed"));
        assert!(sheet.themes["dark"].contains_key("renamed"));
        assert_eq!(
            sheet.classes["accent"].0["button.normal"],
            UiStyleExpression::Token {
                token: "renamed".into()
            }
        );
        let yaml = serde_yaml_ng::to_string(&sheet).unwrap();
        assert!(UiStyleSheet::from_yaml(&yaml).is_ok());
    }

    #[test]
    fn inspector_lists_only_stylable_fields_and_reports_correct_origin() {
        let doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: action
    components:
      - style:
          variants: { button: primary }
          classes: [rounded]
          overrides:
            button.text_color: [1, 1, 1, 1]
      - button: { text: "Click" }
"#,
        )
        .unwrap();
        let properties = ui_style_property_values(&doc.elements[0]);
        assert!(properties.iter().any(|(path, _)| path == "button.normal"));
        assert!(!properties.iter().any(|(path, _)| path == "button.text"));
        let sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        let Component::Style(binding) = &doc.elements[0].components[0] else {
            panic!("style")
        };
        assert_eq!(
            ui_style_property_source(binding, &sheet, "button.text_color"),
            "Local override"
        );
        assert_eq!(
            ui_style_property_source(binding, &sheet, "button.corner_radius"),
            "Class: rounded"
        );
        assert_eq!(
            ui_style_property_source(binding, &sheet, "button.normal"),
            "Variant: button/primary"
        );
    }

    #[test]
    fn token_usage_counts_aliases_rule_and_theme_references() {
        let mut sheet = UiStyleSheet::from_yaml(
            r#"
version: 1
tokens:
  accent: { type: color, value: [0.2, 0.3, 0.4, 1.0] }
  alias: { type: color, ref: accent }
classes:
  colored:
    button.normal: { token: accent }
themes:
  dark:
    alias: { type: color, ref: accent }
"#,
        )
        .unwrap();
        assert_eq!(sheet.token_usage("accent"), 3);
        sheet.rename_token("accent", "brand").unwrap();
        assert_eq!(sheet.token_usage("accent"), 0);
        assert_eq!(sheet.token_usage("brand"), 3);
    }

    #[test]
    fn production_sheet_rules_validate_across_all_themes() {
        let sheet =
            UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle"))
                .unwrap();
        assert!(
            sheet.validate_all_rules().is_ok(),
            "{:?}",
            sheet.validate_all_rules()
        );
    }

    #[test]
    fn unused_invalid_rules_are_rejected_before_publication() {
        let mut sheet = UiStyleSheet::default();
        sheet.classes.insert(
            "bad_unused".into(),
            UiStyleRule(BTreeMap::from([(
                "button.text".into(),
                UiStyleExpression::Literal(UiValue::Str("overwritten".into())),
            )])),
        );
        let errors = sheet.validate_all_rules().unwrap_err().join("\n");
        assert!(errors.contains("button.text"));
        assert!(errors.contains("not styleable"));
        sheet.classes.clear();
        sheet.states.insert(
            "button".into(),
            BTreeMap::from([("focussed".into(), UiStyleRule::default())]),
        );
        assert!(sheet
            .validate_all_rules()
            .unwrap_err()
            .iter()
            .any(|issue| issue.contains("unknown state")));
    }

    #[test]
    fn style_asset_paths_are_canonical_and_cannot_escape_assets() {
        assert_eq!(normalize_ui_style_path("").unwrap(), DEFAULT_UI_STYLE_SHEET);
        assert_eq!(
            normalize_ui_style_path("assets/ui_styles/button.gstyle").unwrap(),
            "ui_styles/button.gstyle"
        );
        for bad in [
            "../secret.gstyle",
            "ui_styles/../../secret.gstyle",
            "C:\\secret.gstyle",
            "/tmp/file.gstyle",
            "assets//ui_styles/foo.gstyle",
            "foo.gui",
        ] {
            assert!(normalize_ui_style_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn legacy_migration_is_opt_in_idempotent_and_preserves_inline_values() {
        let palette = BTreeMap::from([("accent".to_string(), [0.21, 0.43, 0.81, 1.0])]);
        let mut sheet = UiStyleSheet::default();
        let first = sheet.import_legacy_palette(&palette);
        assert_eq!(first.created, 1);
        assert_eq!(first.mapping["accent"], "legacy.accent");
        let again = sheet.import_legacy_palette(&palette);
        assert_eq!(again.created, 0);
        assert_eq!(again.reused, 1);
        let mut doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: old_button
    components:
      - button:
          text: "Old UI"
          normal: [0.21, 0.43, 0.81, 1.0]
"#,
        )
        .unwrap();
        let authored = doc.clone();
        let changed =
            link_legacy_ui_colors(&mut doc, DEFAULT_UI_STYLE_SHEET, &palette, &first.mapping);
        assert_eq!(changed, 1);
        assert_eq!(
            link_legacy_ui_colors(&mut doc, DEFAULT_UI_STYLE_SHEET, &palette, &first.mapping),
            0
        );
        assert_eq!(doc.version, 1);
        let Component::Button(before) = &authored.elements[0].components[0] else {
            panic!("button")
        };
        let Component::Button(now) = &doc.elements[0].components[0] else {
            panic!("button")
        };
        assert_eq!(before, now, "migration preserves original inline values");
        let stored = serde_yaml_ng::to_string(&doc).unwrap();
        let reloaded: UiDocument = serde_yaml_ng::from_str(&stored).unwrap();
        assert_eq!(doc, reloaded);
        sheet.tokens.get_mut("legacy.accent").unwrap().value =
            Some(UiValue::Color([0.75, 0.35, 0.15, 1.0]));
        let mut runtime = doc.clone();
        let issues = resolve_ui_styles(&mut runtime, &mut |_| Ok(sheet.clone()));
        assert!(issues.is_empty(), "{issues:?}");
        let Component::Button(b) = &runtime.elements[0].components[0] else {
            panic!("button")
        };
        assert_eq!(b.normal, [0.75, 0.35, 0.15, 1.0]);
        let Component::Button(b) = &doc.elements[0].components[0] else {
            panic!("button")
        };
        assert_eq!(b.normal, [0.21, 0.43, 0.81, 1.0]);
    }
}
