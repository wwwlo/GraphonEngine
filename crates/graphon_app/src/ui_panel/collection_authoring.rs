//! Visual editing of reusable .guit item templates and transient sample-data
//! authoring. Changes to template assets are independent of .gui Undo state.
use super::*;
use graphon_ui::{
    Component, UiElement, UiItemFieldBinding, UiItemTemplate, UiNestedItemTemplate, UiVmValue,
};

const EXAMPLE_ITEMS: &str = "- {id: 101, name: Меч, count: 2, icon: ''}\n- {id: 102, name: Щит, count: 1, icon: ''}\n- {id: 103, name: Зелье, count: 5, icon: ''}\n";

pub(super) struct CollectionAuthoringState {
    pub open: bool,
    pub path: String,
    pub template: Option<UiItemTemplate>,
    baseline: String,
    selected: String,
    undo: Vec<UiItemTemplate>,
    redo: Vec<UiItemTemplate>,
    pub sample_yaml: String,
    sample_cache: Result<Vec<UiVmValue>, String>,
    pub error: Option<String>,
    notice: Option<String>,
    saved_path: Option<String>,
    drag_name: Option<String>,
    drag_baseline: Option<UiItemTemplate>,
    sample_dirty: bool,
    visual_dirty: bool,
    catalog_loaded: bool,
    templates: Vec<String>,
    list_sources: Vec<(String, String)>,
}

impl Default for CollectionAuthoringState {
    fn default() -> Self {
        Self {
            open: false,
            path: String::new(),
            template: None,
            baseline: String::new(),
            selected: String::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            sample_yaml: EXAMPLE_ITEMS.into(),
            sample_cache: sample_items(EXAMPLE_ITEMS),
            error: None,
            notice: None,
            saved_path: None,
            drag_name: None,
            drag_baseline: None,
            sample_dirty: false,
            visual_dirty: false,
            catalog_loaded: false,
            templates: Vec::new(),
            list_sources: Vec::new(),
        }
    }
}

fn asset_path(rel: &str) -> Result<std::path::PathBuf, String> {
    use std::path::Component as PathComponent;
    let relative = rel.strip_prefix("assets/").unwrap_or(rel);
    let rel_path = std::path::Path::new(relative);
    if !relative.starts_with("ui/")
        || !relative.ends_with(".guit")
        || rel_path
            .components()
            .any(|c| !matches!(c, PathComponent::Normal(_)))
    {
        return Err("Шаблон должен находиться в assets/ui/ и иметь расширение .guit".into());
    }
    Ok(crate::world::ui::ui_assets_root().join(rel_path))
}

fn default_template(rel: &str) -> UiItemTemplate {
    let name = std::path::Path::new(rel)
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("item")
        .to_string();
    UiItemTemplate {
        name,
        elements: vec![
            UiElement {
                name: "root".into(),
                parent: None,
                visible: true,
                transform: graphon_ui::Transform2D {
                    offsets: [0.0, 0.0, 240.0, 40.0],
                    ..Default::default()
                },
                components: vec![Component::Panel(Default::default())],
            },
            UiElement {
                name: "title".into(),
                parent: Some("root".into()),
                visible: true,
                transform: graphon_ui::Transform2D {
                    offsets: [8.0, 5.0, 225.0, 34.0],
                    ..Default::default()
                },
                components: vec![Component::Text(Default::default())],
            },
        ],
        bindings: vec![UiItemFieldBinding {
            path: "title.text.value".into(),
            source: "item.name".into(),
        }],
        nested: Vec::new(),
    }
}

impl CollectionAuthoringState {
    pub fn open_path(&mut self, rel: &str) {
        self.open = true;
        if self.path == rel && self.template.is_some() {
            return;
        }
        if self.path != rel && self.dirty() {
            self.error = Some(
                "Сохраните изменения текущего .guit или нажмите «Перечитать» перед переключением"
                    .into(),
            );
            return;
        }
        self.load_path(rel);
    }

    fn load_path(&mut self, rel: &str) {
        self.path = rel.to_string();
        self.error = None;
        self.notice = None;
        self.undo.clear();
        self.redo.clear();
        self.drag_baseline = None;
        self.visual_dirty = true;
        let result = asset_path(rel).and_then(|path| {
            if path.exists() {
                let content = std::fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                UiItemTemplate::from_yaml(&content)
            } else {
                Ok(default_template(rel))
            }
        });
        match result {
            Ok(template) => {
                self.selected = template
                    .elements
                    .first()
                    .map(|element| element.name.clone())
                    .unwrap_or_default();
                self.baseline = serde_yaml_ng::to_string(&template).unwrap_or_default();
                self.template = Some(template);
            }
            Err(error) => {
                self.template = None;
                self.baseline.clear();
                self.error = Some(error);
            }
        }
    }

    fn checkpoint(&mut self) {
        if let Some(template) = self.template.clone() {
            self.undo.push(template);
            if self.undo.len() > 64 {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.visual_dirty = true;
        }
    }

    fn record_edit(&mut self, before: UiItemTemplate) {
        if self.template.as_ref() == Some(&before) {
            return;
        }
        self.undo.push(before);
        if self.undo.len() > 64 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.visual_dirty = true;
    }

    fn undo(&mut self) {
        if let (Some(previous), Some(current)) = (self.undo.pop(), self.template.take()) {
            self.redo.push(current);
            self.selected = previous
                .elements
                .first()
                .map(|element| element.name.clone())
                .unwrap_or_default();
            self.template = Some(previous);
            self.error = None;
            self.visual_dirty = true;
        }
    }

    fn redo(&mut self) {
        if let (Some(next), Some(current)) = (self.redo.pop(), self.template.take()) {
            self.undo.push(current);
            self.selected = next
                .elements
                .first()
                .map(|element| element.name.clone())
                .unwrap_or_default();
            self.template = Some(next);
            self.error = None;
            self.visual_dirty = true;
        }
    }

    pub fn dirty(&self) -> bool {
        self.template.as_ref().is_some_and(|template| {
            serde_yaml_ng::to_string(template).ok().as_deref() != Some(self.baseline.as_str())
        })
    }

    pub(super) fn ensure_catalog(&mut self) {
        if self.catalog_loaded {
            return;
        }
        self.catalog_loaded = true;
        self.templates.clear();
        self.list_sources.clear();
        let root = crate::world::ui::ui_assets_root().join("ui");
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
                    continue;
                };
                let Ok(rel) = path.strip_prefix(crate::world::ui::ui_assets_root()) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                if extension == "guit" {
                    self.templates.push(rel);
                } else if extension == "guivm" {
                    let parsed = std::fs::read_to_string(&path)
                        .map_err(|error| error.to_string())
                        .and_then(|text| graphon_ui::UiViewModelSchema::from_yaml(&text));
                    if let Ok(schema) = parsed {
                        for (name, property) in schema.properties {
                            if property.ty == graphon_ui::UiVmType::List {
                                self.list_sources.push((rel.clone(), name));
                            }
                        }
                    }
                }
            }
        }
        self.templates.sort();
        self.templates.dedup();
        self.list_sources.sort();
        self.list_sources.dedup();
    }

    pub fn take_saved(&mut self) -> Option<String> {
        self.saved_path.take()
    }

    pub fn edited_template(&self) -> Option<(&str, &UiItemTemplate)> {
        self.template
            .as_ref()
            .map(|template| (self.path.as_str(), template))
    }

    pub fn take_visual_dirty(&mut self) -> bool {
        std::mem::take(&mut self.visual_dirty)
    }

    pub fn save_if_dirty(&mut self) -> Result<bool, String> {
        if self.dirty() {
            self.save()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn take_sample_dirty(&mut self) -> bool {
        std::mem::take(&mut self.sample_dirty)
    }

    fn save(&mut self) -> Result<(), String> {
        let path = asset_path(&self.path)?;
        let template = self.template.as_ref().ok_or("Нет открытого шаблона")?;
        template.validate()?;
        validate_target_properties(
            template,
            self.sample_cache
                .as_ref()
                .ok()
                .and_then(|items| items.first()),
        )?;
        validate_dependencies(&self.path, template)?;
        let source = serde_yaml_ng::to_string(template).map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, &source).map_err(|e| e.to_string())?;
        self.baseline = source;
        self.saved_path = Some(self.path.clone());
        self.notice = Some(format!("Шаблон сохранён: {}", self.path));
        Ok(())
    }
}

pub(super) fn sample_items(text: &str) -> Result<Vec<UiVmValue>, String> {
    let value = serde_yaml_ng::from_str::<UiVmValue>(text).map_err(|e| e.to_string())?;
    if let UiVmValue::List(items) = value {
        if items.len() > 1_000 {
            return Err("В предпросмотре допускается не более 1000 записей".into());
        }
        if !items.iter().all(UiVmValue::is_valid) {
            return Err("Некорректное значение в демонстрационных данных".into());
        }
        Ok(items)
    } else {
        Err("Ожидается YAML-список объектов (начните строку с -)".into())
    }
}

fn validate_dependencies(rel: &str, template: &UiItemTemplate) -> Result<(), String> {
    let mut library = graphon_ui::UiItemTemplateLibrary::default();
    let mut visiting = std::collections::HashSet::from([rel.to_string()]);
    for nested in &template.nested {
        asset_path(&nested.template)?;
        crate::world::ui::load_item_template_asset(
            &nested.template,
            &mut library,
            &mut visiting,
            "",
        )
        .map_err(|error| format!("Вложенный шаблон '{}': {error}", nested.template))?;
    }
    Ok(())
}

fn validate_target_properties(
    template: &UiItemTemplate,
    sample: Option<&UiVmValue>,
) -> Result<(), String> {
    let doc = graphon_ui::UiDocument {
        version: 1,
        params: Vec::new(),
        elements: template.elements.clone(),
        animations: Vec::new(),
    };
    let runtime = graphon_ui::UiRuntime::new(doc, graphon_ui::CosmicFonts::new());
    for binding in &template.bindings {
        let property = runtime
            .get_property(&binding.path)
            .map_err(|e| format!("Привязка '{}': {e}", binding.path))?;
        if let Some(sample) = sample {
            if let Some(value) = graphon_ui::resolve_item_field(sample, &binding.source) {
                value
                    .to_ui(&property)
                    .map_err(|e| format!("Привязка '{}': {e}", binding.path))?;
            }
        }
    }
    Ok(())
}

fn unique_name(template: &UiItemTemplate, base: &str) -> String {
    if !template.elements.iter().any(|element| element.name == base) {
        return base.to_string();
    }
    for n in 2.. {
        let name = format!("{base}_{n}");
        if !template.elements.iter().any(|element| element.name == name) {
            return name;
        }
    }
    unreachable!()
}

fn add_element(template: &mut UiItemTemplate, selected: &str, kind: &str) -> String {
    let (base, component, size) = match kind {
        "Text" => ("text", Component::Text(Default::default()), [140.0, 28.0]),
        "Image" => ("image", Component::Image(Default::default()), [48.0, 48.0]),
        "Button" => (
            "button",
            Component::Button(Default::default()),
            [120.0, 36.0],
        ),
        "CheckBox" => (
            "check",
            Component::CheckBox(Default::default()),
            [120.0, 30.0],
        ),
        "NineSlice" => (
            "nine_slice",
            Component::NineSlice(Default::default()),
            [160.0, 80.0],
        ),
        "GlassPanel" => (
            "glass",
            Component::GlassPanel(Default::default()),
            [160.0, 80.0],
        ),
        _ => ("panel", Component::Panel(Default::default()), [160.0, 80.0]),
    };
    let name = unique_name(template, base);
    let parent = template
        .elements
        .iter()
        .any(|element| element.name == selected)
        .then(|| selected.to_string())
        .or_else(|| {
            template
                .elements
                .first()
                .map(|element| element.name.clone())
        });
    template.elements.push(UiElement {
        name: name.clone(),
        parent,
        visible: true,
        transform: graphon_ui::Transform2D {
            offsets: [8.0, 8.0, size[0] + 8.0, size[1] + 8.0],
            ..Default::default()
        },
        components: vec![component],
    });
    name
}

fn remove_subtree(template: &mut UiItemTemplate, name: &str) -> Result<(), String> {
    if template
        .elements
        .first()
        .is_some_and(|element| element.name == name)
    {
        return Err("Корень шаблона удалить нельзя".into());
    }
    let mut removed = std::collections::HashSet::from([name.to_string()]);
    loop {
        let count = removed.len();
        for element in &template.elements {
            if element
                .parent
                .as_ref()
                .is_some_and(|parent| removed.contains(parent))
            {
                removed.insert(element.name.clone());
            }
        }
        if removed.len() == count {
            break;
        }
    }
    template
        .elements
        .retain(|element| !removed.contains(&element.name));
    template.bindings.retain(|binding| {
        !removed
            .iter()
            .any(|name| binding.path.starts_with(&format!("{name}.")))
    });
    template
        .nested
        .retain(|nested| !removed.contains(&nested.parent));
    Ok(())
}

fn rename_element(template: &mut UiItemTemplate, old: &str, new: &str) -> Result<(), String> {
    let new = new.trim();
    if new.is_empty() || new.contains('/') || new.contains('.') {
        return Err("Имя не должно быть пустым или содержать / и .".into());
    }
    if template.elements.iter().any(|element| element.name == new) {
        return Err(format!("Имя «{new}» уже занято"));
    }
    let element = template
        .elements
        .iter_mut()
        .find(|element| element.name == old)
        .ok_or("Элемент не найден")?;
    element.name = new.to_string();
    for element in &mut template.elements {
        if element.parent.as_deref() == Some(old) {
            element.parent = Some(new.to_string());
        }
    }
    for binding in &mut template.bindings {
        if let Some(field) = binding.path.strip_prefix(&format!("{old}.")) {
            binding.path = format!("{new}.{field}");
        }
    }
    for nested in &mut template.nested {
        if nested.parent == old {
            nested.parent = new.to_string();
        }
    }
    Ok(())
}

fn reparent_element(
    template: &mut UiItemTemplate,
    child: &str,
    parent: &str,
) -> Result<(), String> {
    let child_idx = template
        .elements
        .iter()
        .position(|element| element.name == child)
        .ok_or("Элемент не найден")?;
    if template.elements[child_idx].parent.is_none() {
        return Err("Корень шаблона нельзя переподчинить".into());
    }
    let mut current = Some(parent.to_string());
    for _ in 0..=template.elements.len() {
        let Some(name) = current.take() else {
            break;
        };
        if name == child {
            return Err("Переподчинение создаст цикл".into());
        }
        let element = template
            .elements
            .iter()
            .find(|element| element.name == name)
            .ok_or("Родитель не найден")?;
        current = element.parent.clone();
    }
    if current.is_some() {
        return Err("Некорректная иерархия шаблона".into());
    }
    let moved = template.elements.remove(child_idx);
    let insert = template
        .elements
        .iter()
        .position(|element| element.name == parent)
        .ok_or("Родитель не найден")?
        + 1;
    let mut moved = moved;
    moved.parent = Some(parent.to_string());
    template.elements.insert(insert, moved);
    // Reorder all descendants after their parent to preserve the same
    // parent-first contract consumed by the item-template runtime.
    let mut ordered = Vec::with_capacity(template.elements.len());
    let mut remaining = std::mem::take(&mut template.elements);
    while !remaining.is_empty() {
        let available: std::collections::HashSet<_> = ordered
            .iter()
            .map(|element: &UiElement| element.name.clone())
            .collect();
        let Some(index) = remaining.iter().position(|element| {
            element
                .parent
                .as_ref()
                .is_none_or(|parent| available.contains(parent))
        }) else {
            return Err("Невозможно построить дерево без циклов".into());
        };
        ordered.push(remaining.remove(index));
    }
    template.elements = ordered;
    Ok(())
}

pub(super) fn connection_picker(
    ui: &mut egui::Ui,
    config: &mut graphon_ui::CollectionView,
    catalog: &mut CollectionAuthoringState,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.menu_button("Свойство .guivm", |ui| {
            if catalog.list_sources.is_empty() {
                ui.weak("Свойства типа list не найдены");
            }
            for (file, property) in &catalog.list_sources {
                if ui.button(format!("{property} · {file}")).clicked() {
                    if config.items_source != *property {
                        config.items_source.clone_from(property);
                        changed = true;
                    }
                    ui.close();
                }
            }
        });
        ui.menu_button("Шаблон .guit", |ui| {
            if catalog.templates.is_empty() {
                ui.weak("Шаблоны в assets/ui не найдены");
            }
            for file in &catalog.templates {
                if ui.button(file).clicked() {
                    if config.item_template != *file {
                        config.item_template.clone_from(file);
                        changed = true;
                    }
                    ui.close();
                }
            }
        });
        if ui
            .small_button("⟳")
            .on_hover_text("Обновить каталог UI-ассетов")
            .clicked()
        {
            // The next show_core loads catalog outside egui widget closures.
            catalog.catalog_loaded = false;
        }
    });
    ui.weak("ViewModel назначается на Canvas в инспекторе сцены");
    changed
}

fn binding_targets(template: &UiItemTemplate) -> Vec<String> {
    let mut paths = Vec::new();
    for element in &template.elements {
        for component in &element.components {
            let suffixes: &[&str] = match component {
                Component::Text(_) => &["text.value", "text.color"],
                Component::RichText(_) => &["rich_text.size"],
                Component::Button(_) => &["button.text", "button.normal"],
                Component::Image(_) => &["image.texture", "image.color"],
                Component::NineSlice(_) => &["nine_slice.texture", "nine_slice.color"],
                Component::CheckBox(_) => &["checkbox.checked", "checkbox.text"],
                Component::ProgressBar(_) => &["progress_bar.value"],
                Component::Slider(_) => &["slider.value"],
                Component::TextInput(_) => &["text_input.value"],
                Component::Panel(_) => &["panel.color"],
                _ => &[],
            };
            for suffix in suffixes {
                paths.push(format!("{}.{}", element.name, suffix));
            }
        }
    }
    paths
}

/// Render-only sample layout and per-element hit-testing. No file IO.
fn template_canvas(ui: &mut egui::Ui, state: &mut CollectionAuthoringState) {
    let size = egui::vec2(ui.available_width().max(220.0), 255.0);
    let (canvas, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 4.0, ui.visuals().extreme_bg_color);
    painter.rect_stroke(
        canvas.shrink(1.0),
        4.0,
        egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    let Some(template) = state.template.as_ref() else {
        return;
    };
    let sample = state
        .sample_cache
        .as_ref()
        .ok()
        .and_then(|items| items.first());
    let origin = canvas.min + egui::vec2(14.0, 16.0);
    let view = egui::Rect::from_min_size(origin, canvas.size() - egui::vec2(28.0, 32.0));
    let rects = element_rects(template, view);
    let mut chosen = None;
    let mut movement: Option<(String, egui::Vec2, bool)> = None;
    let mut finished_drag = None;
    for (index, rect) in rects.iter().enumerate() {
        let element = &template.elements[index];
        if !element.visible {
            continue;
        }
        let is_selected = state.selected == element.name;
        let is_root = element.parent.is_none();
        let tint = if is_selected {
            ui.visuals().selection.bg_fill
        } else if is_root {
            egui::Color32::from_gray(65)
        } else {
            egui::Color32::from_gray(88)
        };
        painter.rect_filled(
            *rect,
            2.0,
            tint.gamma_multiply(if is_selected { 0.35 } else { 0.22 }),
        );
        painter.rect_stroke(
            *rect,
            2.0,
            egui::Stroke::new(
                if is_selected { 2.0 } else { 1.0 },
                if is_selected {
                    ui.visuals().selection.stroke.color
                } else {
                    egui::Color32::from_gray(125)
                },
            ),
            egui::StrokeKind::Inside,
        );
        if is_selected {
            painter.rect_filled(
                egui::Rect::from_center_size(rect.right_bottom(), egui::vec2(10.0, 10.0)),
                1.0,
                ui.visuals().selection.stroke.color,
            );
        }
        let label = binding_label(template, element, sample);
        painter.text(
            rect.left_top() + egui::vec2(4.0, 3.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(11.0),
            ui.visuals().text_color(),
        );
    }
    // Topmost hit target wins, following the retained document z order.
    for (index, rect) in rects.iter().enumerate().rev() {
        let element = &template.elements[index];
        if !element.visible {
            continue;
        }
        let body = ui.interact(
            *rect,
            ui.make_persistent_id(("guit_canvas_item", &state.path, &element.name)),
            egui::Sense::click_and_drag(),
        );
        let handle = egui::Rect::from_center_size(rect.right_bottom(), egui::vec2(14.0, 14.0));
        let resize = if state.selected == element.name {
            Some(ui.interact(
                handle,
                ui.make_persistent_id(("guit_resize", &state.path, &element.name)),
                egui::Sense::click_and_drag(),
            ))
        } else {
            None
        };
        if body.clicked() {
            chosen = Some(element.name.clone());
        }
        let resizing = resize.as_ref().is_some_and(|response| response.dragged());
        let drag_started = body.drag_started()
            || resize
                .as_ref()
                .is_some_and(|response| response.drag_started());
        let drag_stopped = body.drag_stopped()
            || resize
                .as_ref()
                .is_some_and(|response| response.drag_stopped());
        if drag_started {
            chosen = Some(element.name.clone());
            if state.drag_name.as_deref() != Some(&element.name) {
                state.drag_name = Some(element.name.clone());
                state.drag_baseline = state.template.clone();
            }
        }
        if body.dragged() || resizing {
            let delta = ui.input(|input| input.pointer.delta());
            if delta != egui::Vec2::ZERO {
                movement = Some((element.name.clone(), delta, resizing));
            }
        }
        if drag_stopped {
            state.drag_name = None;
            finished_drag = state.drag_baseline.take();
        }
        if body.hovered()
            || body.dragged()
            || resizing
            || resize.as_ref().is_some_and(|response| response.hovered())
        {
            break;
        }
    }
    if let Some(before) = finished_drag {
        state.record_edit(before);
    }
    if let Some(chosen) = chosen {
        state.selected = chosen;
    }
    if let Some((name, delta, resize)) = movement {
        if let Some(element) = state.template.as_mut().and_then(|template| {
            template
                .elements
                .iter_mut()
                .find(|element| element.name == name)
        }) {
            if resize {
                element.transform.offsets[2] = (element.transform.offsets[2] + delta.x)
                    .max(element.transform.offsets[0] + 8.0);
                element.transform.offsets[3] = (element.transform.offsets[3] + delta.y)
                    .max(element.transform.offsets[1] + 8.0);
            } else {
                for i in [0, 2] {
                    element.transform.offsets[i] += delta.x;
                }
                for i in [1, 3] {
                    element.transform.offsets[i] += delta.y;
                }
            }
        }
    }
}

fn element_rects(template: &UiItemTemplate, viewport: egui::Rect) -> Vec<egui::Rect> {
    let mut rects = Vec::with_capacity(template.elements.len());
    for element in &template.elements {
        let parent = element
            .parent
            .as_deref()
            .and_then(|parent| {
                template
                    .elements
                    .iter()
                    .position(|el| el.name == parent)
                    .and_then(|i| rects.get(i).copied())
            })
            .unwrap_or(viewport);
        let t = element.transform;
        let p = parent.min;
        let span = parent.size();
        let min = egui::pos2(
            p.x + span.x * t.anchor_min[0] + t.offsets[0],
            p.y + span.y * t.anchor_min[1] + t.offsets[1],
        );
        let max = egui::pos2(
            p.x + span.x * t.anchor_max[0] + t.offsets[2],
            p.y + span.y * t.anchor_max[1] + t.offsets[3],
        );
        rects.push(egui::Rect::from_min_max(min, max));
    }
    rects
}

fn binding_label(
    template: &UiItemTemplate,
    element: &UiElement,
    sample: Option<&UiVmValue>,
) -> String {
    let bind = template.bindings.iter().find(|binding| {
        binding.path == format!("{}.text.value", element.name)
            || binding.path == format!("{}.button.text", element.name)
            || binding.path == format!("{}.checkbox.text", element.name)
    });
    if let (Some(binding), Some(sample)) = (bind, sample) {
        if let Some(value) = graphon_ui::resolve_item_field(sample, &binding.source) {
            return match value {
                UiVmValue::String(text) => text.clone(),
                UiVmValue::Int(number) => number.to_string(),
                UiVmValue::Float(number) => number.to_string(),
                _ => element.name.clone(),
            };
        }
    }
    element
        .components
        .iter()
        .find_map(|component| match component {
            Component::Text(text) => Some(text.value.clone()),
            Component::Button(button) => Some(button.text.clone()),
            Component::Image(_) => Some("[Изображение]".to_string()),
            _ => None,
        })
        .unwrap_or_else(|| element.name.clone())
}

fn selected_fields(ui: &mut egui::Ui, state: &mut CollectionAuthoringState) {
    let Some(index) = state.template.as_ref().and_then(|template| {
        template
            .elements
            .iter()
            .position(|element| element.name == state.selected)
    }) else {
        return;
    };
    let original_name = state.selected.clone();
    let mut rename = original_name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        if ui.text_edit_singleline(&mut rename).lost_focus() && rename != original_name {
            state.checkpoint();
            if let Some(template) = state.template.as_mut() {
                match rename_element(template, &original_name, &rename) {
                    Ok(()) => state.selected = rename.trim().to_string(),
                    Err(error) => state.error = Some(error),
                }
            }
        }
    });
    let mut delete = false;
    let current_parent = state.template.as_ref().unwrap().elements[index]
        .parent
        .clone();
    let parents: Vec<_> = state
        .template
        .as_ref()
        .unwrap()
        .elements
        .iter()
        .map(|element| element.name.clone())
        .collect();
    let mut next_parent: Option<String> = None;
    ui.horizontal(|ui| {
        ui.label("Родитель");
        if let Some(parent) = &current_parent {
            egui::ComboBox::from_id_salt(("guit_parent", &original_name))
                .selected_text(parent)
                .show_ui(ui, |ui| {
                    for candidate in &parents {
                        if candidate != &original_name
                            && ui
                                .selectable_label(candidate == parent, candidate)
                                .clicked()
                        {
                            next_parent = Some(candidate.clone());
                        }
                    }
                });
            if ui.small_button("Удалить элемент").clicked() {
                delete = true;
            }
        } else {
            ui.weak("(корень)");
        }
    });
    if let Some(parent) = next_parent {
        state.checkpoint();
        if let Some(template) = state.template.as_mut() {
            if let Err(error) = reparent_element(template, &original_name, &parent) {
                state.error = Some(error);
            }
        }
        return;
    }
    if delete {
        state.checkpoint();
        if let Some(template) = state.template.as_mut() {
            if let Err(error) = remove_subtree(template, &original_name) {
                state.error = Some(error);
            }
            state.selected = template
                .elements
                .first()
                .map(|element| element.name.clone())
                .unwrap_or_default();
        }
        return;
    }
    let before = state.template.clone();
    let mut updated = false;
    if let Some(element) = state
        .template
        .as_mut()
        .and_then(|template| template.elements.get_mut(index))
    {
        ui.horizontal(|ui| {
            ui.label("Позиция");
            for i in 0..2 {
                updated |= ui
                    .add(egui::DragValue::new(&mut element.transform.offsets[i]).speed(1.0))
                    .changed();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Право / низ");
            // Right/bottom offsets are relative to the parent anchor.
            for i in 2..4 {
                updated |= ui
                    .add(egui::DragValue::new(&mut element.transform.offsets[i]).speed(1.0))
                    .changed();
            }
        });
        updated |= ui.checkbox(&mut element.visible, "Видим").changed();
        for component in &mut element.components {
            match component {
                Component::Text(text) => {
                    ui.label("Текст");
                    updated |= ui.text_edit_singleline(&mut text.value).changed();
                    updated |= ui
                        .add(egui::DragValue::new(&mut text.size).range(4.0..=128.0))
                        .changed();
                }
                Component::Button(button) => {
                    ui.label("Кнопка");
                    updated |= ui.text_edit_singleline(&mut button.text).changed();
                }
                Component::Image(image) => {
                    ui.label("Изображение (путь от assets/)");
                    updated |= ui.text_edit_singleline(&mut image.texture).changed();
                }
                Component::NineSlice(image) => {
                    ui.label("NineSlice (путь от assets/)");
                    updated |= ui.text_edit_singleline(&mut image.texture).changed();
                }
                Component::CheckBox(checkbox) => {
                    ui.label("Checkbox");
                    updated |= ui.text_edit_singleline(&mut checkbox.text).changed();
                    updated |= ui.checkbox(&mut checkbox.checked, "Включён").changed();
                }
                Component::Panel(panel) => {
                    updated |= ui
                        .color_edit_button_rgba_unmultiplied(&mut panel.color)
                        .changed();
                }
                _ => {
                    ui.weak(super::comp_title(component));
                }
            }
        }
    }
    if updated {
        if let Some(before) = before {
            state.record_edit(before);
        }
    }
}

fn sample_field_paths(value: &UiVmValue, prefix: &str, paths: &mut Vec<String>) {
    if paths.len() >= 64 {
        return;
    }
    if let UiVmValue::Object(properties) = value {
        for (field, child) in properties {
            let path = format!("{prefix}.{field}");
            if matches!(child, UiVmValue::Object(_)) {
                sample_field_paths(child, &path, paths);
            } else {
                paths.push(path);
            }
            if paths.len() >= 64 {
                break;
            }
        }
    }
}

fn binding_editor(ui: &mut egui::Ui, state: &mut CollectionAuthoringState) {
    let Some(template) = state.template.as_ref() else {
        return;
    };
    let targets = binding_targets(template);
    let before = state.template.clone();
    let mut sources = vec!["item_key".to_string()];
    if let Some(example) = state
        .sample_cache
        .as_ref()
        .ok()
        .and_then(|items| items.first())
    {
        sample_field_paths(example, "item", &mut sources);
    }
    ui.separator();
    ui.label(egui::RichText::new("Привязки item.*").strong());
    ui.weak("Цель → поле текущего элемента; изменения сохраняются в .guit");
    let mut remove = None;
    let mut updated = false;
    if let Some(template) = state.template.as_mut() {
        for (index, binding) in template.bindings.iter_mut().enumerate() {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt(("guit_binding", index))
                    .selected_text(binding.path.rsplit('.').next().unwrap_or(&binding.path))
                    .width(130.0)
                    .show_ui(ui, |ui| {
                        for path in &targets {
                            updated |= ui
                                .selectable_value(&mut binding.path, path.clone(), path)
                                .changed();
                        }
                    });
                updated |= ui
                    .add(egui::TextEdit::singleline(&mut binding.source).desired_width(115.0))
                    .changed();
                ui.menu_button("⋯", |ui| {
                    for source in &sources {
                        if ui.button(source).clicked() {
                            if binding.source != *source {
                                binding.source.clone_from(source);
                                updated = true;
                            }
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Выбрать поле из тестовых данных");
                if ui.small_button("✕").clicked() {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            template.bindings.remove(index);
            updated = true;
        }
        let available: Vec<String> = targets
            .iter()
            .filter(|target| !template.bindings.iter().any(|b| b.path == **target))
            .cloned()
            .collect();
        ui.menu_button("＋ Привязка", |ui| {
            for target in &available {
                if ui.button(target).clicked() {
                    template.bindings.push(UiItemFieldBinding {
                        path: target.clone(),
                        source: "item.name".into(),
                    });
                    updated = true;
                    ui.close();
                }
            }
        });
    }
    if updated {
        if let Some(before) = before {
            state.record_edit(before);
        }
    }
}

fn nested_editor(ui: &mut egui::Ui, state: &mut CollectionAuthoringState) {
    let before = state.template.clone();
    ui.separator();
    ui.label(egui::RichText::new("Вложенные шаблоны").strong());
    let mut remove = None;
    if let Some(template) = state.template.as_mut() {
        for (index, nested) in template.nested.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label("Файл");
                ui.add(egui::TextEdit::singleline(&mut nested.template).desired_width(160.0));
                if ui.small_button("✕").clicked() {
                    remove = Some(index);
                }
            });
            egui::ComboBox::from_id_salt(("guit_nested_parent", index))
                .selected_text(&nested.parent)
                .show_ui(ui, |ui| {
                    for element in &template.elements {
                        ui.selectable_value(
                            &mut nested.parent,
                            element.name.clone(),
                            &element.name,
                        );
                    }
                });
        }
        if let Some(index) = remove {
            template.nested.remove(index);
        }
    }
    if ui.button("＋ Вложенный шаблон").clicked() {
        let selected = state.selected.clone();
        if let Some(template) = state.template.as_mut() {
            template.nested.push(UiNestedItemTemplate {
                template: String::new(),
                parent: selected,
            });
        }
    }
    if let Some(before) = before {
        state.record_edit(before);
    }
}

fn hierarchy_ui(ui: &mut egui::Ui, state: &mut CollectionAuthoringState) {
    ui.heading("Иерархия");
    let Some(template) = state.template.as_ref() else {
        return;
    };
    let names: Vec<_> = template
        .elements
        .iter()
        .map(|element| (element.name.clone(), element.parent.clone()))
        .collect();
    for (name, parent) in names {
        let prefix = if parent.is_some() { "    " } else { "" };
        let selected = state.selected == name;
        if ui
            .selectable_label(selected, format!("{prefix}{name}"))
            .clicked()
        {
            state.selected = name;
        }
    }
    ui.menu_button("＋ Элемент", |ui| {
        for kind in [
            "Panel",
            "GlassPanel",
            "Text",
            "Image",
            "NineSlice",
            "Button",
            "CheckBox",
        ] {
            if ui.button(kind).clicked() {
                state.checkpoint();
                let selected = state.selected.clone();
                if let Some(template) = state.template.as_mut() {
                    state.selected = add_element(template, &selected, kind);
                }
                ui.close();
            }
        }
    });
    ui.separator();
    ui.heading("Макет шаблона");
    template_canvas(ui, state);
}

fn details_ui(ui: &mut egui::Ui, state: &mut CollectionAuthoringState) {
    ui.heading("Свойства элемента");
    selected_fields(ui, state);
    binding_editor(ui, state);
    nested_editor(ui, state);
    ui.separator();
    ui.heading("Тестовые данные");
    ui.label("YAML-список объектов; предпросмотр на канвасе использует эти значения.");
    if ui
        .add(
            egui::TextEdit::multiline(&mut state.sample_yaml)
                .desired_rows(5)
                .desired_width(f32::INFINITY),
        )
        .changed()
    {
        state.sample_cache = sample_items(&state.sample_yaml);
        state.sample_dirty = true;
    }
    match &state.sample_cache {
        Ok(items) => {
            ui.weak(format!("Записей для предпросмотра: {}", items.len()));
        }
        Err(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }
}

pub(super) fn show(ctx: &egui::Context, state: &mut CollectionAuthoringState) {
    if !state.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Визуальный шаблон элемента (.guit)")
        .id(egui::Id::new("ui_collection_template_editor"))
        .open(&mut open)
        .default_size([850.0, 670.0])
        .resizable(true)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Шаблон");
                ui.label(state.path.rsplit('/').next().unwrap_or(&state.path))
                    .on_hover_text(&state.path);
                if state.dirty() {
                    ui.weak("● не сохранено");
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!state.undo.is_empty(), egui::Button::new("↶ Отменить"))
                    .clicked()
                {
                    state.undo();
                }
                if ui
                    .add_enabled(!state.redo.is_empty(), egui::Button::new("↷ Повторить"))
                    .clicked()
                {
                    state.redo();
                }
                if ui
                    .button("Перечитать")
                    .on_hover_text("Отменить несохранённые изменения и загрузить файл")
                    .clicked()
                {
                    let path = state.path.clone();
                    state.load_path(&path);
                }
                if ui.button("Сохранить .guit").clicked() {
                    match state.save() {
                        Ok(()) => state.error = None,
                        Err(error) => state.error = Some(error),
                    }
                }
            });
            if let Some(error) = &state.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(notice) = &state.notice {
                ui.weak(notice);
            }
            ui.separator();
            if ui.available_width() >= 650.0 {
                ui.columns(2, |columns| {
                    hierarchy_ui(&mut columns[0], state);
                    egui::ScrollArea::vertical()
                        .id_salt("guit_visual_inspector")
                        .show(&mut columns[1], |ui| details_ui(ui, state));
                });
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("guit_visual_narrow")
                    .show(ui, |ui| {
                        hierarchy_ui(ui, state);
                        ui.separator();
                        details_ui(ui, state);
                    });
            }
            ui.weak(
                "Перетаскивайте прямоугольники на мини-канвасе. Сохранение .guit отдельно от .gui.",
            );
        });
    state.open = open;
}

fn load_preview_template(
    path: &str,
    override_asset: Option<(&str, &UiItemTemplate)>,
    library: &mut graphon_ui::UiItemTemplateLibrary,
    visiting: &mut std::collections::HashSet<String>,
    theme: &str,
) -> Result<(), String> {
    if library.template(path).is_some() {
        return Ok(());
    }
    let Some((_, authored)) = override_asset.filter(|(rel, _)| *rel == path) else {
        return crate::world::ui::load_item_template_asset(path, library, visiting, theme);
    };
    authored.validate()?;
    let mut template = authored.clone();
    template.name = path.to_string();
    if !visiting.insert(path.to_string()) {
        return Err(format!("recursive preview template '{path}'"));
    }
    for nested in &template.nested {
        load_preview_template(&nested.template, override_asset, library, visiting, theme)?;
    }
    let doc = graphon_ui::UiDocument {
        version: 1,
        params: Vec::new(),
        elements: template.elements.clone(),
        animations: Vec::new(),
    };
    let (_, styled, issues) = graphon_ui::UiStyleSession::compile(
        doc,
        &mut |style_path| {
            let text = std::fs::read_to_string(crate::world::ui::on_disk(style_path))
                .map_err(|error| error.to_string())?;
            let style = graphon_ui::UiStyleSheet::from_yaml(&text)?;
            style
                .validate_all_rules()
                .map_err(|errors| errors.join("; "))?;
            Ok(style)
        },
        theme,
    );
    for issue in issues {
        log::warn!(
            "UI preview template {} [{}]: {}",
            path,
            issue.element,
            issue.message
        );
    }
    template.elements = styled.elements;
    library.register(template)?;
    visiting.remove(path);
    Ok(())
}

/// Populate the genuine retained UI Preview with typed, transient
/// collection data. The authored .gui and its Undo snapshot are unchanged.
pub(super) fn install_sample_collections(
    runtime: &mut graphon_ui::UiRuntime,
    theme: &str,
    sample: &str,
    edited: Option<(&str, &UiItemTemplate)>,
) {
    let views: Vec<_> = runtime
        .doc()
        .elements
        .iter()
        .filter_map(|element| {
            graphon_ui::UiCollectionLayout::from_element(element)
                .map(|(_, layout)| (element.name.clone(), layout))
        })
        .collect();
    if views.is_empty() {
        return;
    }
    let items = match sample_items(sample) {
        Ok(items) => items,
        Err(error) => {
            log::warn!("UI demo collections: {error}");
            return;
        }
    };
    let mut schemas = std::collections::BTreeMap::<u64, graphon_ui::UiViewModelSchema>::new();
    let mut library = graphon_ui::UiItemTemplateLibrary::default();
    let mut visited = std::collections::HashSet::new();
    for (host, layout) in &views {
        let (source, template) = match layout {
            graphon_ui::UiCollectionLayout::List(config) => (
                &config.collection.items_source,
                &config.collection.item_template,
            ),
            graphon_ui::UiCollectionLayout::Grid(config) => (
                &config.collection.items_source,
                &config.collection.item_template,
            ),
            _ => continue,
        };
        if source.trim().is_empty() || template.trim().is_empty() {
            continue;
        }
        let owner = host
            .strip_prefix('#')
            .and_then(|host| host.split_once('/'))
            .and_then(|(owner, _)| owner.parse::<u64>().ok())
            .unwrap_or(0);
        let schema = schemas
            .entry(owner)
            .or_insert_with(|| graphon_ui::UiViewModelSchema::empty("UI Preview"));
        schema
            .properties
            .entry(source.clone())
            .or_insert_with(|| graphon_ui::UiVmProperty {
                ty: graphon_ui::UiVmType::List,
                default: Some(graphon_ui::UiVmValue::List(items.clone())),
            });
        if let Err(error) =
            load_preview_template(template, edited, &mut library, &mut visited, theme)
        {
            log::warn!("UI demo template {template}: {error}");
        }
    }
    for (owner, schema) in schemas {
        if let Err(error) = runtime.view_models_mut().register(owner, schema) {
            log::warn!("UI preview ViewModel: {error}");
        }
    }
    crate::world::ui::preload_item_template_fonts(runtime, &library);
    let library = std::sync::Arc::new(library);
    for (host, layout) in views {
        let owner = host
            .strip_prefix('#')
            .and_then(|host| host.split_once('/'))
            .and_then(|(owner, _)| owner.parse::<u64>().ok())
            .unwrap_or(0);
        match graphon_ui::UiItemPresenter::from_collection_view(
            owner,
            host.clone(),
            layout,
            std::sync::Arc::clone(&library),
        ) {
            Ok(presenter) => {
                if let Err(error) = runtime.install_item_presenter(presenter) {
                    log::warn!("UI preview collection {host}: {error}");
                }
            }
            Err(error) => log::warn!("UI preview collection {host}: {error}"),
        }
    }
    for error in runtime.sync_item_templates().0 {
        log::warn!("UI preview item template: {error}");
    }
    crate::world::ui::load_doc_images(runtime);
    runtime.take_template_resources_dirty();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_authoring_preserves_paths_and_nested_references() {
        let mut template = default_template("ui/templates/new_slot.guit");
        let text = add_element(&mut template, "root", "Text");
        template.bindings.push(UiItemFieldBinding {
            path: format!("{text}.text.value"),
            source: "item.description".into(),
        });
        rename_element(&mut template, &text, "description").unwrap();
        assert_eq!(
            template.bindings.last().unwrap().path,
            "description.text.value"
        );
        template.nested.push(UiNestedItemTemplate {
            template: "ui/templates/count_badge.guit".into(),
            parent: "description".into(),
        });
        rename_element(&mut template, "description", "summary").unwrap();
        assert_eq!(template.nested[0].parent, "summary");
        template.validate().unwrap();
        let yaml = serde_yaml_ng::to_string(&template).unwrap();
        let decoded = UiItemTemplate::from_yaml(&yaml).unwrap();
        assert_eq!(decoded, template);
        remove_subtree(&mut template, "summary").unwrap();
        assert!(template.nested.is_empty());
        assert_eq!(template.bindings.len(), 1);
    }

    #[test]
    fn example_samples_are_typed_and_invalid_values_are_rejected() {
        let items = sample_items(EXAMPLE_ITEMS).unwrap();
        assert_eq!(items.len(), 3);
        assert!(matches!(items[0], UiVmValue::Object(_)));
        assert!(sample_items("{name: Sword}").is_err());
        assert!(asset_path("../other.guit").is_err());
        assert!(asset_path("ui/templates/sword.guit").is_ok());
    }

    #[test]
    fn template_history_and_dirty_state_are_independent_from_gui() {
        let mut state = CollectionAuthoringState::default();
        state.open_path("ui/templates/authoring_history_new.guit");
        assert!(!state.dirty());
        let initial = state.template.clone().unwrap();
        state.checkpoint();
        let name = add_element(state.template.as_mut().unwrap(), "root", "Button");
        assert!(state.dirty());
        assert!(state.take_visual_dirty());
        state.undo();
        assert_eq!(state.template, Some(initial.clone()));
        assert!(!state.dirty());
        state.redo();
        assert!(state.dirty());
        assert!(state
            .template
            .as_ref()
            .unwrap()
            .elements
            .iter()
            .any(|element| element.name == name));
        state.undo();
        assert!(!state.dirty());
    }

    #[test]
    fn visual_template_rejects_escaping_asset_paths_and_bad_binding_targets() {
        let template = default_template("ui/templates/new.guit");
        assert!(validate_target_properties(&template, None).is_ok());
        let mut invalid = template.clone();
        invalid.bindings[0].path = "title.nonexistent.value".into();
        assert!(validate_target_properties(&invalid, None).is_err());
        assert!(asset_path("ui/../secrets.guit").is_err());
        assert!(asset_path("other/new.guit").is_err());
    }

    #[test]
    fn visual_reparenting_rejects_cycles_and_preserves_bindings() {
        let mut template = default_template("ui/templates/tree.guit");
        let text = add_element(&mut template, "title", "Text");
        assert!(reparent_element(&mut template, "title", &text).is_err());
        assert!(reparent_element(&mut template, "root", &text).is_err());
        reparent_element(&mut template, &text, "root").unwrap();
        template.validate().unwrap();
        assert_eq!(template.bindings[0].path, "title.text.value");
    }

    #[test]
    fn preview_instantiates_native_collections_from_example_data_without_editing_gui() {
        let source = "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 300, 180]}\n    components:\n      - list_view: {items_source: items, item_template: ui/templates/inventory_slot.guit, row_height: 38}\n  - name: grid\n    transform: {offsets: [320, 0, 640, 180]}\n    components:\n      - grid_view: {items_source: items, item_template: ui/templates/inventory_grid_card.guit, columns: 2, cell_width: 110, cell_height: 96}\n";
        let document: graphon_ui::UiDocument = serde_yaml_ng::from_str(source).unwrap();
        let authored = document.clone();
        let mut runtime = super::super::designer_runtime(document, [700.0, 300.0]);
        install_sample_collections(&mut runtime, "", EXAMPLE_ITEMS, None);
        assert_eq!(
            runtime.get_property("inventory/@1/title.text.value"),
            Ok(graphon_ui::UiValue::Str("Меч".into()))
        );
        assert_eq!(
            runtime.get_property("grid/@2/title.text.value"),
            Ok(graphon_ui::UiValue::Str("Щит".into()))
        );
        assert!(runtime.doc().find("inventory/@1/nested0/badge").is_some());
        assert_eq!(
            runtime
                .virtualization_stats("inventory")
                .unwrap()
                .total_items,
            3
        );
        // Presentation subtrees never get written into the source .gui.
        assert_eq!(authored.elements.len(), 2);
        assert!(authored
            .elements
            .iter()
            .all(|element| !element.name.contains("/@")));
    }

    #[test]
    fn preview_uses_unsaved_template_binding_without_writing_the_asset() {
        let path = "ui/templates/inventory_slot.guit";
        let disk_before = std::fs::read_to_string(crate::world::ui::on_disk(path)).unwrap();
        let mut edited = UiItemTemplate::from_yaml(&disk_before).unwrap();
        let binding = edited
            .bindings
            .iter_mut()
            .find(|binding| binding.path == "title.text.value")
            .unwrap();
        binding.source = "item.count".into();
        let source = "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 300, 180]}\n    components:\n      - list_view: {items_source: items, item_template: ui/templates/inventory_slot.guit, row_height: 38}\n";
        let doc = serde_yaml_ng::from_str::<graphon_ui::UiDocument>(source).unwrap();
        let mut runtime = super::super::designer_runtime(doc, [400.0, 240.0]);
        install_sample_collections(&mut runtime, "", EXAMPLE_ITEMS, Some((path, &edited)));
        assert_eq!(
            runtime.get_property("inventory/@1/title.text.value"),
            Ok(graphon_ui::UiValue::Str("2".into()))
        );
        assert_eq!(
            disk_before,
            std::fs::read_to_string(crate::world::ui::on_disk(path)).unwrap()
        );
    }

    #[test]
    fn authoring_panel_fields_remain_visible_on_narrow_and_wide_windows() {
        for width in [340.0, 1600.0] {
            let ctx = egui::Context::default();
            let mut state = CollectionAuthoringState::default();
            state.open_path("ui/templates/authoring_guard_new.guit");
            let render = |state: &mut CollectionAuthoringState| {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 1200.0),
                ));
                let mut output = ctx.run_ui(raw, |_ctx| {
                    show(&ctx, state);
                });
                let texts = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                output.textures_delta.clear();
                texts
            };
            // egui Window first frame measures its content rather than
            // painting all children; inspect the second stable frame.
            let _ = render(&mut state);
            let visible = render(&mut state);
            for label in ["Иерархия", "Макет шаблона", "Сохранить .guit"]
            {
                assert!(
                    visible.iter().any(|text| text.contains(label)),
                    "{label} hidden at {width}: {visible:?}"
                );
            }

            // Tail of the properties pane is scrollable in the real window.
            // Test its full content separately in a tall viewport.
            let details_ctx = egui::Context::default();
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 1200.0),
            ));
            let mut output = details_ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_max_width(width.min(440.0));
                    details_ui(ui, &mut state);
                });
            });
            let details: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            for label in [
                "Свойства элемента",
                "Привязки item.*",
                "Тестовые данные",
                "Вложенные шаблоны",
            ] {
                assert!(
                    details.iter().any(|text| text.contains(label)),
                    "{label} missing at {width}: {details:?}"
                );
            }
            output.textures_delta.clear();
        }
    }
}
