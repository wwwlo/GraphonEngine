//! Incremental UI style session: author document and validated stylesheets are
//! retained separately from live widget state. Theme/asset changes affect only
//! elements depending on the changed style, and only changed presentation
//! fields are patched. Input state, animation and Behavior writes survive.
use crate::model::{Component, UiDocument, UiElement, UiValue};
use crate::style::{
    apply_property, normalize_ui_style_path, resolve_ui_styles_with_theme,
    ui_style_property_values, UiStyleBinding, UiStyleExpression, UiStyleIssue, UiStyleRule,
    UiStyleSheet,
};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiStyleUpdate {
    /// Elements evaluated after dependency filtering (not all UI elements).
    pub evaluated_elements: usize,
    /// Elements with an actual change to a style-owned property/state.
    pub changed_elements: usize,
    pub changed_properties: usize,
    /// Recalculate layout only if a geometry/typography property changed.
    pub layout_changed: bool,
    /// Load additional image/font assets if paths changed.
    pub resources_changed: bool,
}

pub struct UiStyleSession {
    /// The expanded, pre-style author document; never mutated by Play or input.
    author: UiDocument,
    /// Last compiled style-only result. Compared against the live document
    /// so runtime property overrides win when they differ from the style.
    applied: UiDocument,
    sheets: HashMap<String, Result<UiStyleSheet, String>>,
    by_sheet: HashMap<String, Vec<usize>>,
    theme: String,
}

impl UiStyleSession {
    pub fn compile(
        author: UiDocument,
        loader: &mut dyn FnMut(&str) -> Result<UiStyleSheet, String>,
        theme: &str,
    ) -> (Self, UiDocument, Vec<UiStyleIssue>) {
        let mut by_sheet: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, element) in author.elements.iter().enumerate() {
            for binding in element.components.iter().filter_map(|c| match c {
                Component::Style(binding) => Some(binding),
                _ => None,
            }) {
                if let Ok(path) = normalize_ui_style_path(&binding.sheet) {
                    let indices = by_sheet.entry(path).or_default();
                    if indices.last() != Some(&index) {
                        indices.push(index);
                    }
                }
            }
        }
        let sheets: HashMap<String, Result<UiStyleSheet, String>> = by_sheet
            .keys()
            .map(|key| (key.clone(), loader(key)))
            .collect();
        let mut applied = author.clone();
        let issues = resolve_ui_styles_with_theme(
            &mut applied,
            &mut |path| {
                sheets
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| Err(format!("style sheet not cached: {path}")))
            },
            (!theme.is_empty()).then_some(theme),
        );
        let session = Self {
            author,
            applied: applied.clone(),
            sheets,
            by_sheet,
            theme: theme.into(),
        };
        (session, applied, issues)
    }

    pub fn theme(&self) -> &str {
        &self.theme
    }

    /// Avoid retaining two extra documents for legacy UI without styles.
    pub fn has_styles(&self) -> bool {
        !self.by_sheet.is_empty()
    }

    pub fn uses_sheet(&self, path: &str) -> bool {
        normalize_ui_style_path(path)
            .ok()
            .is_some_and(|key| self.by_sheet.contains_key(&key))
    }

    pub fn dependents_of(&self, path: &str) -> usize {
        normalize_ui_style_path(path)
            .ok()
            .and_then(|key| self.by_sheet.get(&key).map(Vec::len))
            .unwrap_or(0)
    }

    /// Switch all elements which have no explicit per-element theme. No
    /// animation/input/focus state is recreated, and the original .gui is
    /// untouched. Sheets without that theme keep their base token palette.
    pub fn set_theme(
        &mut self,
        live: &mut UiDocument,
        theme: &str,
    ) -> Result<UiStyleUpdate, String> {
        if self.theme == theme {
            return Ok(UiStyleUpdate::default());
        }
        if !theme.is_empty()
            && !self.sheets.values().any(|sheet| {
                sheet
                    .as_ref()
                    .is_ok_and(|sheet| sheet.themes.contains_key(theme))
            })
        {
            return Err(format!("unknown UI theme '{theme}'"));
        }
        let indices: Vec<usize> = self
            .author
            .elements
            .iter()
            .enumerate()
            .filter(|(_, el)| {
                el.components.iter().any(|c| {
                    matches!(
                        c, Component::Style(binding) if binding.theme.is_empty()
                    )
                })
            })
            .map(|(index, _)| index)
            .collect();
        let report = self.restyle(live, &indices, theme)?;
        self.theme = theme.to_string();
        Ok(report)
    }

    /// Replace a changed asset only after its token graph and its currently
    /// bound elements resolve cleanly. The old frame/sheet remains active on
    /// any failure. A stylesheet not used by this UI is a no-op.
    pub fn reload_sheet(
        &mut self,
        live: &mut UiDocument,
        path: &str,
        new_sheet: UiStyleSheet,
    ) -> Result<UiStyleUpdate, String> {
        let key = normalize_ui_style_path(path)?;
        new_sheet
            .validate_all_rules()
            .map_err(|errors| errors.join("; "))?;
        let Some(all) = self.by_sheet.get(&key) else {
            return Ok(UiStyleUpdate::default());
        };
        let old_sheet = self.sheets.get(&key).cloned();
        let structurally_changed = old_sheet
            .as_ref()
            .and_then(|s| s.as_ref().ok())
            .is_none_or(|old| !same_rules(old, &new_sheet));

        // Token-only edits avoid resolving unrelated widgets in the same
        // sheet: compare the resolved alias values for each active theme.
        let mut changed_by_theme: HashMap<String, BTreeSet<String>> = HashMap::new();
        let indices: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&idx| {
                if structurally_changed {
                    return true;
                }
                let Some(old) = old_sheet.as_ref().and_then(|s| s.as_ref().ok()) else {
                    return true;
                };
                let element = &self.author.elements[idx];
                element
                    .components
                    .iter()
                    .filter_map(|c| match c {
                        Component::Style(binding)
                            if normalize_ui_style_path(&binding.sheet).ok().as_deref()
                                == Some(key.as_str()) =>
                        {
                            Some(binding)
                        }
                        _ => None,
                    })
                    .any(|binding| {
                        let active_theme = if binding.theme.is_empty() {
                            self.theme.as_str()
                        } else {
                            binding.theme.as_str()
                        };
                        let changed = changed_by_theme
                            .entry(active_theme.to_string())
                            .or_insert_with(|| changed_token_values(old, &new_sheet, active_theme));
                        binding_depends_on_tokens(binding, element, old, changed)
                    })
            })
            .collect();

        self.sheets.insert(key.clone(), Ok(new_sheet));
        let result = self.restyle(live, &indices, &self.theme.clone());
        if result.is_err() {
            if let Some(previous) = old_sheet {
                self.sheets.insert(key, previous);
            } else {
                self.sheets.remove(&key);
            }
        }
        result
    }

    fn restyle(
        &mut self,
        live: &mut UiDocument,
        indices: &[usize],
        theme: &str,
    ) -> Result<UiStyleUpdate, String> {
        if indices.is_empty() {
            return Ok(UiStyleUpdate::default());
        }
        if live.elements.len() != self.author.elements.len() {
            return Err("style source is stale after structural UI document edit".into());
        }
        let mut sample = UiDocument {
            version: self.author.version,
            params: Vec::new(),
            elements: indices
                .iter()
                .map(|&i| self.author.elements[i].clone())
                .collect(),
            animations: Vec::new(),
        };
        let issues = resolve_ui_styles_with_theme(
            &mut sample,
            &mut |path| {
                self.sheets
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| Err(format!("style sheet not cached: {path}")))
            },
            (!theme.is_empty()).then_some(theme),
        );
        if !issues.is_empty() {
            return Err(issues
                .iter()
                .take(6)
                .map(|issue| format!("{}: {}", issue.element, issue.message))
                .collect::<Vec<_>>()
                .join("; "));
        }
        let mut report = UiStyleUpdate {
            evaluated_elements: indices.len(),
            ..Default::default()
        };
        // Transactional commit: validate and patch a temporary copy of every
        // dependent element before replacing any live widget. A failure on
        // one element cannot leave half the UI using the new stylesheet.
        let mut staged = Vec::with_capacity(indices.len());
        for (&idx, styled) in indices.iter().zip(sample.elements.iter()) {
            let mut element = live.elements[idx].clone();
            let patch = patch_visual_values(&mut element, &self.applied.elements[idx], styled)?;
            if patch.changed_properties > 0 {
                report.changed_elements += 1;
                report.changed_properties += patch.changed_properties;
                report.layout_changed |= patch.layout_changed;
                report.resources_changed |= patch.resources_changed;
            }
            staged.push((idx, element, styled.clone()));
        }
        for (idx, element, styled) in staged {
            live.elements[idx] = element;
            self.applied.elements[idx] = styled;
        }
        Ok(report)
    }
}

fn same_rules(a: &UiStyleSheet, b: &UiStyleSheet) -> bool {
    a.classes == b.classes
        && a.variants == b.variants
        && a.sizes == b.sizes
        && a.states == b.states
        && a.variant_states == b.variant_states
}

fn effective_sheet(sheet: &UiStyleSheet, name: &str) -> UiStyleSheet {
    if name.is_empty() || !sheet.themes.contains_key(name) {
        sheet.clone()
    } else {
        sheet.with_theme(name).unwrap_or_else(|_| sheet.clone())
    }
}

fn changed_token_values(
    before: &UiStyleSheet,
    after: &UiStyleSheet,
    theme: &str,
) -> BTreeSet<String> {
    let before = effective_sheet(before, theme);
    let after = effective_sheet(after, theme);
    let mut keys: BTreeSet<String> = before.tokens.keys().cloned().collect();
    keys.extend(after.tokens.keys().cloned());
    keys.into_iter()
        .filter(|key| before.token_value(key) != after.token_value(key))
        .collect()
}

fn rule_uses_tokens(rule: &UiStyleRule, changed: &BTreeSet<String>) -> bool {
    rule.0.values().any(|expr| {
        matches!(
            expr, UiStyleExpression::Token { token } if changed.contains(token)
        )
    })
}

fn binding_depends_on_tokens(
    binding: &UiStyleBinding,
    element: &UiElement,
    sheet: &UiStyleSheet,
    changed: &BTreeSet<String>,
) -> bool {
    if changed.is_empty() {
        return false;
    }
    if binding.overrides.values().any(|expr| {
        matches!(
            expr, UiStyleExpression::Token { token } if changed.contains(token)
        )
    }) {
        return true;
    }
    for name in &binding.classes {
        if sheet
            .classes
            .get(name)
            .is_some_and(|rule| rule_uses_tokens(rule, changed))
        {
            return true;
        }
    }
    for (kind, name) in &binding.variants {
        if sheet
            .variants
            .get(kind)
            .and_then(|map| map.get(name))
            .is_some_and(|rule| rule_uses_tokens(rule, changed))
        {
            return true;
        }
        if let Some(states) = sheet.variant_states.get(kind).and_then(|map| map.get(name)) {
            if states.values().any(|rule| rule_uses_tokens(rule, changed)) {
                return true;
            }
        }
    }
    for (kind, name) in &binding.size_variants {
        if sheet
            .sizes
            .get(kind)
            .and_then(|map| map.get(name))
            .is_some_and(|rule| rule_uses_tokens(rule, changed))
        {
            return true;
        }
    }
    // Shared paint states can apply even to class-only styled widgets.
    for component in &element.components {
        let kind = match component {
            Component::Button(_) => "button",
            Component::Panel(_) => "panel",
            Component::GlassPanel(_) => "glass_panel",
            Component::Text(_) => "text",
            Component::CheckBox(_) => "checkbox",
            Component::RadioButton(_) => "radio_button",
            Component::Tabs(_) => "tabs",
            Component::Dropdown(_) => "dropdown",
            Component::TextInput(_) => "text_input",
            Component::Slider(_) => "slider",
            Component::ProgressBar(_) => "progress_bar",
            Component::ScrollBar(_) => "scroll_bar",
            Component::ScrollView(_) => "scroll_view",
            _ => continue,
        };
        if sheet
            .states
            .get(kind)
            .is_some_and(|rules| rules.values().any(|rule| rule_uses_tokens(rule, changed)))
        {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct PatchStats {
    changed_properties: usize,
    layout_changed: bool,
    resources_changed: bool,
}

fn needs_layout(path: &str) -> bool {
    let field = path.split_once('.').map(|(_, f)| f).unwrap_or_default();
    matches!(
        field,
        "font"
            | "size"
            | "letter_spacing"
            | "box_size"
            | "handle_size"
            | "header_height"
            | "row_height"
            | "spacing"
            | "thickness"
            | "bar_width"
            | "track_height"
            | "image"
            | "texture"
    )
}
fn needs_resources(path: &str) -> bool {
    let field = path.split_once('.').map(|(_, f)| f).unwrap_or_default();
    matches!(
        field,
        "font" | "image" | "hover_image" | "pressed_image" | "texture"
    )
}

/// Only transfer style-owned values that still equal the previous compiled
/// style. A Behavior/animation write to a presentation field wins until it
/// explicitly writes again; user-controlled values are never in this list.
fn patch_visual_values(
    live: &mut UiElement,
    old: &UiElement,
    new: &UiElement,
) -> Result<PatchStats, String> {
    let old_fields: HashMap<String, UiValue> = ui_style_property_values(old).into_iter().collect();
    let live_fields: HashMap<String, UiValue> =
        ui_style_property_values(live).into_iter().collect();
    let mut report = PatchStats::default();
    for (path, new_value) in ui_style_property_values(new) {
        let Some(old_value) = old_fields.get(&path) else {
            continue;
        };
        if old_value == &new_value || live_fields.get(&path) != Some(old_value) {
            continue;
        }
        apply_property(&mut live.components, &path, &new_value)?;
        report.changed_properties += 1;
        report.layout_changed |= needs_layout(&path);
        report.resources_changed |= needs_resources(&path);
    }
    let old_states = old.components.iter().find_map(|c| match c {
        Component::Style(b) => Some(&b.resolved_states),
        _ => None,
    });
    let new_states = new.components.iter().find_map(|c| match c {
        Component::Style(b) => Some(&b.resolved_states),
        _ => None,
    });
    if old_states != new_states {
        if let Some(next) = new_states {
            if let Some(Component::Style(binding)) = live
                .components
                .iter_mut()
                .find(|c| matches!(c, Component::Style(_)))
            {
                binding.resolved_states = (*next).clone();
                report.changed_properties += 1;
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SRC: &str = r#"
version: 1
elements:
  - name: primary
    components:
      - style: { variants: { button: primary } }
      - button: { text: Launch }
  - name: secondary
    components:
      - style: { variants: { button: secondary } }
      - button: { text: Cancel }
  - name: unstylized
    components:
      - button: { text: No style }
"#;
    const SHEET: &str = r#"
version: 1
tokens:
  accent: { type: color, value: [0.2, 0.4, 0.8, 1.0] }
  muted: { type: color, value: [0.4, 0.4, 0.4, 1.0] }
variants:
  button:
    primary: { button.normal: { token: accent } }
    secondary: { button.normal: { token: muted } }
themes:
  dark:
    accent: { type: color, value: [0.9, 0.2, 0.1, 1.0] }
"#;
    fn session() -> (UiStyleSession, UiDocument) {
        let doc = serde_yaml_ng::from_str(SRC).unwrap();
        let (session, styled, issues) =
            UiStyleSession::compile(doc, &mut |_| UiStyleSheet::from_yaml(SHEET), "");
        assert!(issues.is_empty(), "{issues:?}");
        (session, styled)
    }

    #[test]
    fn global_theme_preserves_content_and_updates_only_referenced_token() {
        let (mut session, mut live) = session();
        let Component::Button(b) = &mut live.elements[0].components[1] else {
            panic!()
        };
        b.text = "User data".into();
        let report = session.set_theme(&mut live, "dark").unwrap();
        assert_eq!(report.evaluated_elements, 2);
        assert_eq!(report.changed_elements, 1);
        assert!(!report.layout_changed);
        let Component::Button(b) = &live.elements[0].components[1] else {
            panic!()
        };
        assert_eq!(b.text, "User data");
        assert_eq!(b.normal, [0.9, 0.2, 0.1, 1.0]);
        let Component::Button(b) = &live.elements[1].components[1] else {
            panic!()
        };
        assert_eq!(b.normal, [0.4, 0.4, 0.4, 1.0]);
        assert_eq!(session.theme(), "dark");
    }

    #[test]
    fn token_only_reload_skips_unrelated_elements() {
        let (mut session, mut live) = session();
        let mut edited = UiStyleSheet::from_yaml(SHEET).unwrap();
        edited.tokens.get_mut("accent").unwrap().value = Some(UiValue::Color([0.6, 0.6, 0.1, 1.0]));
        let report = session
            .reload_sheet(&mut live, "ui_styles/default.gstyle", edited)
            .unwrap();
        assert_eq!(report.evaluated_elements, 1);
        assert_eq!(report.changed_elements, 1);
        let Component::Button(b) = &live.elements[0].components[1] else {
            panic!()
        };
        assert_eq!(b.normal, [0.6, 0.6, 0.1, 1.0]);
        let Component::Button(b) = &live.elements[1].components[1] else {
            panic!()
        };
        assert_eq!(b.normal, [0.4, 0.4, 0.4, 1.0]);
        assert_eq!(session.dependents_of("assets/ui_styles/default.gstyle"), 2);
    }

    #[test]
    fn runtime_writes_override_restyle_and_old_sheet_survives_bad_reload() {
        let (mut session, mut live) = session();
        let Component::Button(button) = &mut live.elements[0].components[1] else {
            panic!()
        };
        button.normal = [0.1, 0.8, 0.1, 1.0];
        let report = session.set_theme(&mut live, "dark").unwrap();
        assert!(report.changed_elements == 0 || !report.layout_changed);
        let Component::Button(button) = &live.elements[0].components[1] else {
            panic!()
        };
        assert_eq!(button.normal, [0.1, 0.8, 0.1, 1.0]);
        assert!(session.set_theme(&mut live, "unknown").is_err());
        let mut invalid = UiStyleSheet::from_yaml(SHEET).unwrap();
        invalid
            .variants
            .get_mut("button")
            .unwrap()
            .get_mut("primary")
            .unwrap()
            .0
            .insert(
                "button.text".into(),
                UiStyleExpression::Literal(UiValue::Str("invalid".into())),
            );
        assert!(session
            .reload_sheet(&mut live, "ui_styles/default.gstyle", invalid)
            .is_err());
        assert_eq!(session.theme(), "dark");
    }

    #[test]
    fn thousand_widgets_restyle_only_token_dependents() {
        let mut elements = Vec::new();
        for index in 0..1000 {
            let mut style = UiStyleBinding::default();
            style.variants.insert(
                "button".into(),
                if index % 2 == 0 {
                    "primary"
                } else {
                    "secondary"
                }
                .into(),
            );
            elements.push(UiElement {
                name: format!("action_{index}"),
                parent: None,
                visible: true,
                transform: Default::default(),
                components: vec![
                    Component::Style(style),
                    Component::Button(Default::default()),
                ],
            });
        }
        let doc = UiDocument {
            version: 1,
            params: Vec::new(),
            elements,
            animations: Vec::new(),
        };
        let (mut session, mut live, issues) =
            UiStyleSession::compile(doc, &mut |_| UiStyleSheet::from_yaml(SHEET), "");
        assert!(issues.is_empty(), "{issues:?}");
        let mut updated = UiStyleSheet::from_yaml(SHEET).unwrap();
        updated.tokens.get_mut("accent").unwrap().value =
            Some(UiValue::Color([0.11, 0.22, 0.33, 1.0]));
        let report = session
            .reload_sheet(&mut live, "ui_styles/default.gstyle", updated)
            .unwrap();
        assert_eq!(report.evaluated_elements, 500);
        assert_eq!(report.changed_elements, 500);
        assert_eq!(report.changed_properties, 500);
        assert!(!report.layout_changed);
        let Component::Button(a) = &live.elements[0].components[1] else {
            panic!()
        };
        let Component::Button(b) = &live.elements[1].components[1] else {
            panic!()
        };
        assert_eq!(a.normal, [0.11, 0.22, 0.33, 1.0]);
        assert_eq!(b.normal, [0.4, 0.4, 0.4, 1.0]);
    }

    #[test]
    fn nested_fragment_styles_remain_hot_reload_dependents() {
        let mut outer: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: outer
    components:
      - fragment: { path: ui/middle.gui }
"#,
        )
        .unwrap();
        let middle: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: middle
    components:
      - fragment: { path: ui/leaf.gui }
"#,
        )
        .unwrap();
        let leaf: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: leaf_button
    components:
      - style: { variants: { button: primary } }
      - button: { text: Nested }
"#,
        )
        .unwrap();
        outer.expand_fragments(&mut |path| match path {
            "ui/middle.gui" => Ok(middle.clone()),
            "ui/leaf.gui" => Ok(leaf.clone()),
            _ => Err("unexpected fragment".into()),
        });
        let (mut session, mut live, issues) =
            UiStyleSession::compile(outer, &mut |_| UiStyleSheet::from_yaml(SHEET), "");
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(session.dependents_of("ui_styles/default.gstyle"), 1);
        let mut updated = UiStyleSheet::from_yaml(SHEET).unwrap();
        updated.tokens.get_mut("accent").unwrap().value =
            Some(UiValue::Color([0.7, 0.8, 0.1, 1.0]));
        let report = session
            .reload_sheet(&mut live, "ui_styles/default.gstyle", updated)
            .unwrap();
        assert_eq!(report.evaluated_elements, 1);
        let button = live
            .elements
            .iter()
            .find(|e| e.name.ends_with("leaf_button"))
            .expect("nested fragment content retained");
        let Component::Button(b) = button
            .components
            .iter()
            .find(|c| matches!(c, Component::Button(_)))
            .unwrap()
        else {
            panic!("button")
        };
        assert_eq!(b.normal, [0.7, 0.8, 0.1, 1.0]);
    }

    #[test]
    fn ui_runtime_theme_switch_does_not_replace_user_state() {
        let doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: action
    transform: { offsets: [100, 100, 300, 150] }
    components:
      - style: { variants: { button: primary } }
      - button: { text: Play }
  - name: toggle
    transform: { offsets: [100, 180, 300, 230] }
    components:
      - style: {}
      - checkbox: { text: Agreed, checked: true }
"#,
        )
        .unwrap();
        let (session, styled, issues) =
            UiStyleSession::compile(doc, &mut |_| UiStyleSheet::from_yaml(SHEET), "");
        assert!(issues.is_empty(), "{issues:?}");
        let mut rt = crate::UiRuntime::new(styled, crate::CosmicFonts::new());
        rt.set_viewport([640.0, 360.0]);
        rt.install_style_session(session);
        rt.on_mouse_move(160.0, 120.0);
        rt.on_mouse_button(0, true, 160.0, 120.0);
        let report = rt.set_style_theme("dark").unwrap();
        assert_eq!(report.changed_elements, 1);
        rt.on_mouse_button(0, false, 160.0, 120.0);
        let events = rt.take_events();
        assert!(
            events
                .iter()
                .any(|e| e.kind == crate::UiEventKind::Click && e.path == "action"),
            "theme switch must not cancel pending click"
        );
        let Component::CheckBox(cb) = &rt.doc().elements[1].components[1] else {
            panic!("checkbox")
        };
        assert!(cb.checked, "user widget value must survive theme switching");
        assert_eq!(rt.style_theme(), Some("dark"));
    }

    #[test]
    fn explicit_element_theme_wins_over_global_switch() {
        let doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: follows_global
    components:
      - style: { variants: { button: primary } }
      - button: { text: Follows }
  - name: pinned
    components:
      - style: { theme: dark, variants: { button: primary } }
      - button: { text: Pinned }
"#,
        )
        .unwrap();
        let (mut session, mut live, issues) =
            UiStyleSession::compile(doc, &mut |_| UiStyleSheet::from_yaml(SHEET), "");
        assert!(issues.is_empty(), "{issues:?}");
        let Component::Button(pinned) = &live.elements[1].components[1] else {
            panic!("button")
        };
        assert_eq!(pinned.normal, [0.9, 0.2, 0.1, 1.0]);
        let report = session.set_theme(&mut live, "dark").unwrap();
        assert_eq!(report.evaluated_elements, 1);
        assert_eq!(report.changed_elements, 1);
        let Component::Button(pinned) = &live.elements[1].components[1] else {
            panic!("button")
        };
        assert_eq!(pinned.normal, [0.9, 0.2, 0.1, 1.0]);
        let report = session.set_theme(&mut live, "").unwrap();
        assert_eq!(report.evaluated_elements, 1);
        assert_eq!(session.theme(), "");
        let Component::Button(pinned) = &live.elements[1].components[1] else {
            panic!("button")
        };
        assert_eq!(pinned.normal, [0.9, 0.2, 0.1, 1.0]);
    }

    #[test]
    fn typography_change_invalidates_layout_but_color_change_does_not() {
        let sheet = r#"
version: 1
tokens:
  color: { type: color, value: [0.1, 0.2, 0.3, 1.0] }
  size: { type: dimension, value: 16.0 }
variants:
  button:
    primary:
      button.normal: { token: color }
      button.size: { token: size }
"#;
        let doc: UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: action
    components:
      - style: { variants: { button: primary } }
      - button: { text: Launch }
"#,
        )
        .unwrap();
        let (mut session, mut live, issues) =
            UiStyleSession::compile(doc, &mut |_| UiStyleSheet::from_yaml(sheet), "");
        assert!(issues.is_empty(), "{issues:?}");
        let mut color_only = UiStyleSheet::from_yaml(sheet).unwrap();
        color_only.tokens.get_mut("color").unwrap().value =
            Some(UiValue::Color([0.3, 0.4, 0.5, 1.0]));
        let first = session
            .reload_sheet(&mut live, "ui_styles/default.gstyle", color_only.clone())
            .unwrap();
        assert!(!first.layout_changed);
        assert_eq!(first.changed_elements, 1);
        color_only.tokens.get_mut("size").unwrap().value = Some(UiValue::F32(24.0));
        let next = session
            .reload_sheet(&mut live, "ui_styles/default.gstyle", color_only)
            .unwrap();
        assert!(next.layout_changed);
        let Component::Button(b) = &live.elements[0].components[1] else {
            panic!()
        };
        assert_eq!(b.size, 24.0);
    }
}
