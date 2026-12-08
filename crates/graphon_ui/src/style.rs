//! Shared UI style sheets and a deterministic, bake-time style resolver.
//! Style bindings live in a metadata component, preserving existing .gui layouts.
//! Resolution operates on a cloned author document, never on saved source data.

use crate::model::{Component, UiDocument, UiValue};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, HashMap};

pub const DEFAULT_UI_STYLE_SHEET: &str = "ui_styles/default.gstyle";

fn style_version() -> u32 { 1 }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiStyleBinding {
    /// Asset-relative path; empty means the project's default style sheet.
    pub sheet: String,
    /// Ordered, later classes override earlier classes.
    pub classes: Vec<String>,
    /// Component type -> variant name, such as button -> primary.
    pub variants: BTreeMap<String, String>,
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
}

impl Default for UiStyleSheet {
    fn default() -> Self {
        Self {
            version: style_version(),
            tokens: BTreeMap::new(),
            classes: BTreeMap::new(),
            variants: BTreeMap::new(),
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
        Ok(sheet)
    }

    /// Resolve one token with exact type checking and cycle detection.
    pub fn token_value(&self, name: &str) -> Result<UiValue, String> {
        self.token_value_inner(name, &mut Vec::new()).map(|(_, v)| v)
    }

    fn token_value_inner(
        &self, name: &str, stack: &mut Vec<String>,
    ) -> Result<(UiTokenType, UiValue), String> {
        if stack.iter().any(|entry| entry == name) {
            return Err(format!("cyclic style token reference: {} -> {name}", stack.join(" -> ")));
        }
        let token = self.tokens.get(name)
            .ok_or_else(|| format!("unknown style token {name}"))?;
        stack.push(name.to_string());
        let result = match (&token.value, &token.reference) {
            (Some(_), Some(_)) => Err(format!("style token {name} has both value and ref")),
            (None, None) => Err(format!("style token {name} has no value or ref")),
            (Some(value), None) => {
                if token_accepts(token.kind, value) {
                    Ok((token.kind, value.clone()))
                } else {
                    Err(format!("style token {name} has incompatible value for {:?}", token.kind))
                }
            }
            (None, Some(reference)) => {
                let (kind, value) = self.token_value_inner(reference, stack)?;
                if kind == token.kind {
                    Ok((kind, value))
                } else {
                    Err(format!("style token {name} refers to {:?}, expected {:?}", kind, token.kind))
                }
            }
        };
        stack.pop();
        result
    }
}

fn token_accepts(kind: UiTokenType, value: &UiValue) -> bool {
    match (kind, value) {
        (UiTokenType::Color | UiTokenType::Glass, UiValue::Color(c)) =>
            c.iter().all(|n| n.is_finite() && (0.0..=1.0).contains(n)),
        (UiTokenType::Opacity, UiValue::F32(v)) =>
            v.is_finite() && (0.0..=1.0).contains(v),
        (UiTokenType::Radius | UiTokenType::Spacing | UiTokenType::Dimension,
         UiValue::F32(v)) => v.is_finite() && *v >= 0.0,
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
    let mut issues = Vec::new();
    let mut sheets: HashMap<String, Result<UiStyleSheet, String>> = HashMap::new();
    for element in &mut doc.elements {
        let bindings: Vec<UiStyleBinding> = element.components.iter()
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
            let path = if binding.sheet.is_empty() {
                DEFAULT_UI_STYLE_SHEET
            } else {
                &binding.sheet
            };
            let loaded = sheets.entry(path.to_owned()).or_insert_with(|| loader(path));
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

            // Defaults are retained. The static cascade is variant -> ordered
            // classes -> local overrides; dynamic runtime state remains last.
            let mut cascade = Vec::<(String, UiStyleExpression)>::new();
            for (component, variant) in &binding.variants {
                match sheet.variants.get(component).and_then(|v| v.get(variant)) {
                    Some(rule) => cascade.extend(rule.0.iter().map(|(key, value)| (key.clone(), value.clone()))),
                    None => issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("unknown variant {component}/{variant}"),
                    }),
                }
            }
            for class in &binding.classes {
                match sheet.classes.get(class) {
                    Some(rule) => cascade.extend(rule.0.iter().map(|(key, value)| (key.clone(), value.clone()))),
                    None => issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("unknown style class {class}"),
                    }),
                }
            }
            cascade.extend(binding.overrides);
            for (property, expr) in cascade {
                let value = match expr {
                    UiStyleExpression::Literal(value) => Ok(value),
                    UiStyleExpression::Token { token } => sheet.token_value(&token),
                };
                let result = value.and_then(|v| apply_property(&mut element.components, &property, &v));
                if let Err(message) = result {
                    issues.push(UiStyleIssue {
                        element: element.name.clone(),
                        message: format!("{property}: {message}"),
                    });
                }
            }
        }
    }
    issues
}

fn compatible_field(target: &Value, value: &Value) -> bool {
    match (target, value) {
        (Value::Number(_), Value::Number(_)) => true,
        (Value::Bool(_), Value::Bool(_)) => true,
        (Value::String(_), Value::String(_)) => true,
        (Value::Sequence(a), Value::Sequence(b)) =>
            a.len() == 4 && b.len() == 4 && b.iter().all(|v| matches!(v, Value::Number(_))),
        _ => false,
    }
}

fn styleable(component: &str, field: &str) -> bool {
    let general = matches!(field,
        "color" | "font" | "size" | "normal" | "hover" | "pressed" |
        "text_color" | "corner_radius" | "glow" | "letter_spacing" |
        "fill" | "back" | "handle" | "image" | "hover_image" |
        "pressed_image" | "tint" | "blur_radius" | "refraction_strength" |
        "border_width" | "border_opacity" | "box_size" | "handle_size" |
        "track_height" | "bar_track" | "bar_handle" | "bar_width" |
        "header_height" | "active_color" | "row_height" | "spacing" |
        "thickness" | "wheel_step" | "texture" | "placeholder_color" |
        "caret_color" | "check" | "track" | "border_color");
    general && !matches!(component, "canvas" | "fragment" | "style")
}

/// Apply an explicitly whitelisted presentation property without mutating
/// content, user values, layout anchors, animation paths or event bindings.
fn apply_property(
    components: &mut [Component], path: &str, value: &UiValue,
) -> Result<(), String> {
    let (kind, field) = path.split_once('.')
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
        let mut serialized = serde_yaml_ng::to_value(&*component)
            .map_err(|e| e.to_string())?;
        let Value::Mapping(ref mut outer) = serialized else { continue };
        let Some(Value::Mapping(fields)) = outer.get_mut(&kind_key) else { continue };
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
        assert_eq!(sheet.token_value("color.button").unwrap(), UiValue::Color([0.2, 0.4, 0.8, 1.0]));
        let yaml = serde_yaml_ng::to_string(&sheet).unwrap();
        assert_eq!(UiStyleSheet::from_yaml(&yaml).unwrap(), sheet);
    }

    #[test]
    fn static_cascade_preserves_author_document() {
        let authored: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let mut runtime = authored.clone();
        let result = resolve_ui_styles(&mut runtime, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(result.is_empty(), "{result:?}");
        let button = runtime.elements[0].components.iter().find_map(|c| match c {
            Component::Button(b) => Some(b), _ => None,
        }).unwrap();
        assert_eq!(button.corner_radius, 12.0);
        assert_eq!(button.normal, [0.4, 0.8, 0.4, 1.0]);
        assert_eq!(button.text, "Play");
        assert_eq!(authored, serde_yaml_ng::from_str::<UiDocument>(DOCUMENT).unwrap());
        assert_eq!(authored, serde_yaml_ng::from_str::<UiDocument>(
            &serde_yaml_ng::to_string(&authored).unwrap()).unwrap());
    }

    #[test]
    fn class_overrides_variant_without_local_override() {
        let mut doc: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let Component::Style(binding) = &mut doc.elements[0].components[0] else { panic!("style") };
        binding.overrides.clear();
        let issues = resolve_ui_styles(&mut doc, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(issues.is_empty(), "{issues:?}");
        let Component::Button(button) = &doc.elements[0].components[1] else { panic!("button") };
        assert_eq!(button.normal, [0.9, 0.1, 0.1, 1.0]);
    }

    #[test]
    fn token_cycles_and_type_errors_are_diagnostic() {
        let mut sheet = UiStyleSheet::from_yaml(SHEET).unwrap();
        sheet.tokens.get_mut("color.accent").unwrap().reference = Some("color.button".into());
        sheet.tokens.get_mut("color.accent").unwrap().value = None;
        assert!(sheet.token_value("color.button").unwrap_err().contains("cyclic"));
        sheet.tokens.get_mut("color.accent").unwrap().reference = None;
        sheet.tokens.get_mut("color.accent").unwrap().value = Some(UiValue::F32(5.0));
        assert!(sheet.token_value("color.button").unwrap_err().contains("incompatible"));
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
        let Component::Style(binding) = &mut doc.elements[0].components[0] else { panic!("style") };
        binding.overrides.insert("button.corner_radius".into(),
            UiStyleExpression::Literal(UiValue::Color([0.3; 4])));
        let issues = resolve_ui_styles(&mut doc, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(issues.iter().any(|issue| issue.message.contains("type")));
        let Component::Button(button) = &doc.elements[0].components[1] else { panic!("button") };
        assert_eq!(button.corner_radius, 12.0, "invalid local override must not erase class style");
    }

    #[test]
    fn invalid_component_properties_are_rejected() {
        let mut doc: UiDocument = serde_yaml_ng::from_str(DOCUMENT).unwrap();
        let Component::Style(binding) = &mut doc.elements[0].components[0] else { panic!("style") };
        binding.overrides.insert("button.text".into(),
            UiStyleExpression::Literal(UiValue::Str("Changed".into())));
        let issues = resolve_ui_styles(&mut doc, &mut |_| UiStyleSheet::from_yaml(SHEET));
        assert!(issues.iter().any(|i| i.message.contains("not styleable")));
        let Component::Button(button) = &doc.elements[0].components[1] else { panic!("button") };
        assert_eq!(button.text, "Play");
    }
}
