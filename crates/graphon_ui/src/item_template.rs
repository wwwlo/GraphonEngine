//! Data-context item templates for retained UI, independent of list virtualization.
//! Each ItemId owns a stable subtree. Insert/update/move preserve other instances.
use crate::{collection_extent, visible_grid_indices, visible_items, UiVisibleRange};
use crate::{
    CollectionView, GridView, ListView, UiCollectionChange, UiElement, UiItemId,
    UiObservableCollection, UiRuntime, UiVmValue,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiItemFieldBinding {
    /// Element-relative property path, e.g. "title.text.value".
    pub path: String,
    /// Item DataContext expression, e.g. "item.name", "item.icon", "item.count".
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiNestedItemTemplate {
    pub template: String,
    /// Name of the parent element in this template.
    pub parent: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiItemTemplate {
    pub name: String,
    pub elements: Vec<UiElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<UiItemFieldBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested: Vec<UiNestedItemTemplate>,
}

impl UiItemTemplate {
    pub fn from_yaml(yaml: &str) -> Result<Self, String> {
        let template: Self = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
        template.validate()?;
        Ok(template)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.elements.is_empty() {
            return Err("item template needs a name and a root element".into());
        }
        let mut names = HashSet::<String>::new();
        let mut roots = 0;
        for element in &self.elements {
            if element.name.is_empty()
                || element.name.contains('/')
                || !names.insert(element.name.clone())
            {
                return Err("item template has missing, invalid or duplicate element names".into());
            }
            if let Some(parent) = &element.parent {
                if !names.contains(parent) {
                    return Err(format!(
                        "item template parent '{parent}' must precede its child"
                    ));
                }
            } else {
                roots += 1;
            }
        }
        if roots != 1 {
            return Err("item template requires exactly one root element".into());
        }
        for binding in &self.bindings {
            let Some((element, _)) = binding.path.split_once('.') else {
                return Err(format!("invalid item binding '{}'", binding.path));
            };
            if !names.contains(element)
                || !(binding.source == "item_key" || binding.source.starts_with("item."))
            {
                return Err(format!(
                    "invalid item binding '{}' <- '{}'",
                    binding.path, binding.source
                ));
            }
        }
        for slot in &self.nested {
            if slot.template.is_empty() || !names.contains(&slot.parent) {
                return Err("nested template references an invalid template or parent".into());
            }
        }
        Ok(())
    }
}

/// A template asset is parsed once and reused by all instances and presenters.
#[derive(Clone, Default)]
pub struct UiItemTemplateLibrary {
    templates: HashMap<String, Arc<UiItemTemplate>>,
}

impl UiItemTemplateLibrary {
    pub fn register(&mut self, template: UiItemTemplate) -> Result<(), String> {
        template.validate()?;
        if self.templates.contains_key(&template.name) {
            return Err(format!("duplicate item template '{}'", template.name));
        }
        self.templates
            .insert(template.name.clone(), Arc::new(template));
        Ok(())
    }

    pub fn template(&self, name: &str) -> Option<&UiItemTemplate> {
        self.templates.get(name).map(Arc::as_ref)
    }

    pub fn all_templates(&self) -> impl Iterator<Item = &UiItemTemplate> {
        self.templates.values().map(Arc::as_ref)
    }

    pub fn validate_nested(&self, name: &str) -> Result<(), String> {
        fn visit(
            library: &UiItemTemplateLibrary,
            name: &str,
            stack: &mut Vec<String>,
        ) -> Result<(), String> {
            if stack.iter().any(|entry| entry == name) {
                return Err(format!("recursive item template '{name}'"));
            }
            let template = library
                .template(name)
                .ok_or_else(|| format!("unknown template '{name}'"))?;
            stack.push(name.to_string());
            for nested in &template.nested {
                visit(library, &nested.template, stack)?;
            }
            stack.pop();
            Ok(())
        }
        visit(self, name, &mut Vec::new())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiItemDataContext {
    pub owner: u64,
    pub collection: String,
    pub item_key: UiItemId,
}

#[derive(Clone)]
struct InstanceBinding {
    path: String,
    source: String,
}

struct UiItemInstance {
    id: UiItemId,
    root: String,
    /// The original root offsets are immutable, even after Move.
    root_offsets: [f32; 4],
    bindings: Vec<InstanceBinding>,
    value: UiVmValue,
    /// Unbound defaults for each subtree node. Restored on pool reuse so
    /// transient UI component state cannot leak from a different ItemId.
    template_elements: Vec<UiElement>,
}

/// Layout recipe consumed by a retained item presenter.
#[derive(Clone, Debug)]
pub enum UiCollectionLayout {
    Legacy { row_step: f32 },
    List(ListView),
    Grid(GridView),
}

impl UiCollectionLayout {
    pub fn from_element(element: &UiElement) -> Option<(&CollectionView, Self)> {
        for component in &element.components {
            match component {
                crate::Component::ListView(list) => {
                    return Some((&list.collection, Self::List(list.clone())));
                }
                crate::Component::GridView(grid) => {
                    return Some((&grid.collection, Self::Grid(grid.clone())));
                }
                _ => {}
            }
        }
        None
    }

    pub fn column_count(&self, width: f32) -> usize {
        match self {
            Self::Legacy { .. } | Self::List(_) => 1,
            Self::Grid(grid) if grid.columns > 0 => grid.columns as usize,
            Self::Grid(grid) => {
                let usable =
                    (width - grid.collection.padding[0] - grid.collection.padding[2]).max(0.0);
                let pitch = (grid.cell_width + grid.spacing.max(0.0)).max(1.0);
                ((usable + grid.spacing.max(0.0)) / pitch).floor().max(1.0) as usize
            }
        }
    }

    pub fn item_offsets(
        &self,
        index: usize,
        columns: usize,
        width: f32,
        origin: [f32; 4],
    ) -> [f32; 4] {
        let (x, y, w, h) = match self {
            Self::Legacy { row_step } => (
                0.0,
                index as f32 * row_step,
                origin[2] - origin[0],
                origin[3] - origin[1],
            ),
            Self::List(list) => {
                let p = list.collection.padding;
                (
                    p[0],
                    p[1] + index as f32 * (list.row_height + list.spacing),
                    (width - p[0] - p[2]).max(0.0),
                    list.row_height,
                )
            }
            Self::Grid(grid) => {
                let p = grid.collection.padding;
                let col = index % columns.max(1);
                let row = index / columns.max(1);
                (
                    p[0] + col as f32 * (grid.cell_width + grid.spacing),
                    p[1] + row as f32 * (grid.cell_height + grid.spacing),
                    grid.cell_width,
                    grid.cell_height,
                )
            }
        };
        [
            origin[0] + x,
            origin[1] + y,
            origin[0] + x + w,
            origin[1] + y + h,
        ]
    }
}

/// Declarative mount of a .guit template onto a pre-existing .gui container.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiItemTemplateMount {
    pub collection: String,
    pub host: String,
    pub template: String,
    #[serde(default)]
    pub row_step: f32,
}

pub struct UiItemPresenter {
    context_owner: u64,
    property: String,
    host: String,
    template_name: String,
    layout: UiCollectionLayout,
    library: Arc<UiItemTemplateLibrary>,
    last_columns: usize,
    last_width: f32,
    last_scroll_x: f32,
    instances: HashMap<UiItemId, UiItemInstance>,
    /// Invisible retained subtrees available for immediate rebinding.
    recycled: Vec<UiItemInstance>,
    next_pool_slot: u64,
    visible_range: UiVisibleRange,
    revision: Option<u64>,
}

impl UiItemPresenter {
    pub fn new(
        owner: u64,
        property: impl Into<String>,
        host: impl Into<String>,
        template_name: impl Into<String>,
        row_step: f32,
        library: Arc<UiItemTemplateLibrary>,
    ) -> Result<Self, String> {
        let template_name = template_name.into();
        library.validate_nested(&template_name)?;
        if !row_step.is_finite() || row_step < 0.0 {
            return Err("template row_step must be a nonnegative finite number".into());
        }
        Ok(Self {
            context_owner: owner,
            property: property.into(),
            host: host.into(),
            template_name,
            layout: UiCollectionLayout::Legacy { row_step },
            library,
            last_columns: 1,
            last_width: 0.0,
            last_scroll_x: 0.0,
            instances: HashMap::new(),
            recycled: Vec::new(),
            next_pool_slot: 0,
            visible_range: UiVisibleRange::default(),
            revision: None,
        })
    }

    pub fn from_collection_view(
        owner: u64,
        host: impl Into<String>,
        layout: UiCollectionLayout,
        library: Arc<UiItemTemplateLibrary>,
    ) -> Result<Self, String> {
        let (source, template) = match &layout {
            UiCollectionLayout::List(config) => (
                &config.collection.items_source,
                &config.collection.item_template,
            ),
            UiCollectionLayout::Grid(config) => (
                &config.collection.items_source,
                &config.collection.item_template,
            ),
            UiCollectionLayout::Legacy { .. } => return Err("expected ListView or GridView".into()),
        };
        if source.trim().is_empty() || template.trim().is_empty() {
            return Err("collection view requires items_source and item_template".into());
        }
        let (width, height, spacing, padding) = match &layout {
            UiCollectionLayout::List(config) => (
                1.0,
                config.row_height,
                config.spacing,
                config.collection.padding,
            ),
            UiCollectionLayout::Grid(config) => (
                config.cell_width,
                config.cell_height,
                config.spacing,
                config.collection.padding,
            ),
            UiCollectionLayout::Legacy { .. } => unreachable!(),
        };
        if !width.is_finite()
            || width <= 0.0
            || !height.is_finite()
            || height <= 0.0
            || !spacing.is_finite()
            || spacing < 0.0
            || padding
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err("collection view requires positive finite cell sizes and nonnegative spacing/padding".into());
        }
        let mut presenter = Self::new(
            owner,
            source.to_string(),
            host,
            template.to_string(),
            0.0,
            library,
        )?;
        presenter.layout = layout;
        Ok(presenter)
    }

    pub fn is_native_view(&self) -> bool {
        !matches!(&self.layout, UiCollectionLayout::Legacy { .. })
    }

    pub fn key_field(&self) -> Option<&str> {
        let field = match &self.layout {
            UiCollectionLayout::List(config) => &config.collection.key_field,
            UiCollectionLayout::Grid(config) => &config.collection.key_field,
            UiCollectionLayout::Legacy { .. } => return None,
        };
        (!field.trim().is_empty()).then_some(field.as_str())
    }

    pub(crate) fn reset_instances(&mut self) {
        self.instances.clear();
        self.recycled.clear();
        self.revision = None;
        self.visible_range = Default::default();
        self.next_pool_slot = 0;
    }

    pub fn host_name(&self) -> &str {
        &self.host
    }
    pub fn owner(&self) -> u64 {
        self.context_owner
    }
    pub fn property(&self) -> &str {
        &self.property
    }
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }
    pub fn pool_size(&self) -> usize {
        self.recycled.len()
    }
    pub fn visible_range(&self) -> UiVisibleRange {
        self.visible_range
    }
    pub fn synced_revision(&self) -> Option<u64> {
        self.revision
    }

    pub fn item_offsets(&self, index: usize, columns: usize, width: f32) -> [f32; 4] {
        self.layout.item_offsets(index, columns, width, [0.0; 4])
    }

    pub fn column_count(&self, width: f32) -> usize {
        self.layout.column_count(width)
    }

    pub fn roots(&self) -> impl Iterator<Item = (UiItemId, &str)> {
        self.instances
            .iter()
            .map(|(id, instance)| (*id, instance.root.as_str()))
    }

    pub fn root_for(&self, id: UiItemId) -> Option<&str> {
        self.instances
            .get(&id)
            .map(|instance| instance.root.as_str())
    }

    pub fn context_for_path(&self, path: &str) -> Option<UiItemDataContext> {
        let prefix = format!("{}/@", self.host);
        let suffix = path.strip_prefix(&prefix)?;
        let (key, remainder) = suffix.split_once('/')?;
        if remainder.is_empty() {
            return None;
        }
        let id = UiItemId(key.parse().ok()?);
        self.instances.contains_key(&id).then(|| UiItemDataContext {
            owner: self.context_owner,
            collection: self.property.clone(),
            item_key: id,
        })
    }

    fn emit_elements(
        &self,
        output: &mut Vec<UiElement>,
        bindings: &mut Vec<InstanceBinding>,
        template_name: &str,
        namespace: &str,
        parent: &str,
    ) -> Result<String, String> {
        let template = self
            .library
            .template(template_name)
            .ok_or_else(|| format!("unknown template '{template_name}'"))?;
        let root = template
            .elements
            .iter()
            .find(|element| element.parent.is_none())
            .ok_or("template missing root")?;
        let root_name = format!("{namespace}/{}", root.name);
        for element in &template.elements {
            let mut clone = element.clone();
            clone.name = format!("{namespace}/{}", element.name);
            clone.parent = Some(match element.parent.as_deref() {
                Some(name) => format!("{namespace}/{name}"),
                None => parent.to_string(),
            });
            output.push(clone);
        }
        for binding in &template.bindings {
            bindings.push(InstanceBinding {
                path: format!("{namespace}/{}", binding.path),
                source: binding.source.clone(),
            });
        }
        for (index, nested) in template.nested.iter().enumerate() {
            let child_parent = format!("{namespace}/{}", nested.parent);
            self.emit_elements(
                output,
                bindings,
                &nested.template,
                &format!("{namespace}/nested{index}"),
                &child_parent,
            )?;
        }
        Ok(root_name)
    }

    fn mount_item(
        &mut self,
        runtime: &mut UiRuntime,
        id: UiItemId,
        value: &UiVmValue,
    ) -> Result<(), String> {
        let namespace = format!("{}/@{}", self.host, id.0);
        let mut elements = Vec::new();
        let mut bindings = Vec::new();
        let root = self.emit_elements(
            &mut elements,
            &mut bindings,
            &self.template_name,
            &namespace,
            &self.host,
        )?;
        let offsets = elements
            .iter()
            .find(|element| element.name == root)
            .ok_or("template root was not instantiated")?
            .transform
            .offsets;
        if elements
            .iter()
            .any(|element| runtime.doc().find(&element.name).is_some())
        {
            return Err(format!("template instance '{namespace}' already exists"));
        }
        let template_elements = elements.clone();
        runtime.doc_mut().elements.extend(elements);
        runtime.invalidate_template_structure();
        self.instances.insert(
            id,
            UiItemInstance {
                id,
                root,
                root_offsets: offsets,
                bindings,
                value: value.clone(),
                template_elements,
            },
        );
        self.refresh_item(runtime, id, value)
    }

    fn release_to_pool(&mut self, runtime: &mut UiRuntime, id: UiItemId) {
        let Some(mut instance) = self.instances.remove(&id) else {
            return;
        };
        let source = format!("{}/@{}/", self.host, id.0);
        let target = format!("{}/__virtual_pool__{}/", self.host, self.next_pool_slot);
        self.next_pool_slot = self.next_pool_slot.wrapping_add(1);
        // Detach the identity from the authoring document. Recycled slots
        // must not be addressable by a stale @ItemId property path.
        for original in &mut instance.template_elements {
            if let Some(index) = runtime.doc().find(&original.name) {
                let name = original.name.replacen(&source, &target, 1);
                let parent = original
                    .parent
                    .as_ref()
                    .map(|parent| parent.replacen(&source, &target, 1));
                let element = &mut runtime.doc_mut().elements[index];
                element.name = name.clone();
                element.parent = parent.clone();
                element.visible = false;
                original.name = name;
                original.parent = parent;
            }
        }
        instance.root = instance.root.replacen(&source, &target, 1);
        for binding in &mut instance.bindings {
            binding.path = binding.path.replacen(&source, &target, 1);
        }
        runtime.invalidate_template_structure();
        self.recycled.push(instance);
    }

    fn reuse_from_pool(
        &mut self,
        runtime: &mut UiRuntime,
        id: UiItemId,
        value: &UiVmValue,
        wanted: &HashSet<UiItemId>,
    ) -> Result<(), String> {
        // Never rebind a pooled ItemId which the current window still
        // needs: that would create a duplicate path on a later iteration.
        let candidate = self
            .recycled
            .iter()
            .position(|item| item.id == id)
            .or_else(|| {
                self.recycled
                    .iter()
                    .position(|item| !wanted.contains(&item.id))
            });
        let Some(position) = candidate else {
            return self.mount_item(runtime, id, value);
        };
        let mut instance = self.recycled.swap_remove(position);
        let source = instance
            .root
            .rsplit_once('/')
            .map(|(namespace, _)| format!("{namespace}/"))
            .ok_or("recycled item has no namespace")?;
        let target = format!("{}/@{}/", self.host, id.0);
        // Rebind existing element slots, rather than allocate a new subtree.
        // Names and parent links change together; original component defaults
        // discard stale Input/Checkbox/Button state from a former item.
        for original in &mut instance.template_elements {
            let index = runtime
                .doc()
                .find(&original.name)
                .ok_or_else(|| format!("recycled node '{}' missing", original.name))?;
            let next_name = original.name.replacen(&source, &target, 1);
            let next_parent = original
                .parent
                .as_ref()
                .map(|parent| parent.replacen(&source, &target, 1));
            let element = &mut runtime.doc_mut().elements[index];
            // Reset the *entire* widget, including transforms, visual state
            // and properties animated by the previous item's Behavior.
            *element = original.clone();
            element.name = next_name.clone();
            element.parent = next_parent.clone();
            original.name = next_name;
            original.parent = next_parent;
        }
        instance.root = instance.root.replacen(&source, &target, 1);
        instance.id = id;
        for binding in &mut instance.bindings {
            binding.path = binding.path.replacen(&source, &target, 1);
        }
        runtime.invalidate_template_structure();
        self.instances.insert(id, instance);
        self.refresh_item(runtime, id, value)
    }

    fn sync_virtual(
        &mut self,
        runtime: &mut UiRuntime,
        collection: &UiObservableCollection,
    ) -> Result<(), String> {
        let host = runtime
            .doc()
            .find(&self.host)
            .ok_or("collection viewport host missing")?;
        let rect = runtime
            .layout_rect(host)
            .ok_or("collection viewport has no layout")?;
        let columns = self.layout.column_count(rect.w);
        let (cell, spacing, padding, overscan) = match &self.layout {
            UiCollectionLayout::List(config) => (
                [
                    rect.w - config.collection.padding[0] - config.collection.padding[2],
                    config.row_height,
                ],
                config.spacing,
                config.collection.padding,
                config.collection.overscan_rows.min(32) as usize,
            ),
            UiCollectionLayout::Grid(config) => (
                [config.cell_width, config.cell_height],
                config.spacing,
                config.collection.padding,
                config.collection.overscan_rows.min(32) as usize,
            ),
            UiCollectionLayout::Legacy { .. } => unreachable!(),
        };
        let extent = collection_extent(collection.len(), columns, cell, spacing, padding);
        let scroll = runtime
            .set_virtual_collection_extent(&self.host, extent)
            .ok_or("collection viewport requires ScrollView")?;
        let visible = visible_items(
            collection.len(),
            columns,
            cell[1],
            spacing,
            padding[1],
            scroll[1],
            rect.h,
            overscan,
        );
        let layout_changed = columns != self.last_columns || rect.w != self.last_width;
        if self.revision == Some(collection.revision())
            && visible == self.visible_range
            && !layout_changed
            && scroll[0] == self.last_scroll_x
        {
            return Ok(());
        }
        let visible_indices: Vec<usize> = match &self.layout {
            UiCollectionLayout::Grid(_) => visible_grid_indices(
                collection.len(),
                columns,
                cell,
                spacing,
                padding,
                scroll,
                [rect.w, rect.h],
                overscan,
            ),
            _ => visible.indices().collect(),
        };
        let wanted: HashSet<_> = visible_indices
            .iter()
            .map(|&index| collection.items()[index].id)
            .collect();
        let departed: Vec<_> = self
            .instances
            .keys()
            .filter(|id| !wanted.contains(id))
            .copied()
            .collect();
        for id in departed {
            self.release_to_pool(runtime, id);
        }
        for &index in &visible_indices {
            let item = &collection.items()[index];
            if self.instances.contains_key(&item.id) {
                if self
                    .instances
                    .get(&item.id)
                    .is_some_and(|instance| instance.value != item.value)
                {
                    self.refresh_item(runtime, item.id, &item.value)?;
                }
            } else {
                self.reuse_from_pool(runtime, item.id, &item.value, &wanted)?;
            }
        }
        let mut moved = false;
        for &index in &visible_indices {
            let id = collection.items()[index].id;
            let Some(instance) = self.instances.get(&id) else {
                continue;
            };
            let Some(element_index) = runtime.doc().find(&instance.root) else {
                continue;
            };
            let offsets = self
                .layout
                .item_offsets(index, columns, rect.w, instance.root_offsets);
            let root = &mut runtime.doc_mut().elements[element_index];
            if root.transform.offsets != offsets {
                root.transform.offsets = offsets;
                moved = true;
            }
        }
        if moved {
            runtime.invalidate();
        }
        self.visible_range = visible;
        self.last_columns = columns;
        self.last_width = rect.w;
        self.last_scroll_x = scroll[0];
        self.revision = Some(collection.revision());
        Ok(())
    }

    fn refresh_item(
        &mut self,
        runtime: &mut UiRuntime,
        id: UiItemId,
        value: &UiVmValue,
    ) -> Result<(), String> {
        let instance = self.instances.get_mut(&id).ok_or("item instance missing")?;
        let mut error = None;
        for binding in &instance.bindings {
            let source = if binding.source == "item_key" {
                Some(UiVmValue::String(id.0.to_string()))
            } else {
                resolve_item_field(value, &binding.source).cloned()
            };
            let Some(source) = source else {
                error.get_or_insert_with(|| {
                    format!("item {}: source '{}' not found", id.0, binding.source)
                });
                continue;
            };
            let target = runtime.get_property(&binding.path)?;
            let value = source.to_ui(&target)?;
            if value != target {
                runtime.set_property(&binding.path, value)?;
                if binding.path.ends_with(".image.texture")
                    || binding.path.ends_with(".nine_slice.texture")
                    || binding.path.ends_with(".button.image")
                {
                    runtime.invalidate_template_resources();
                }
            }
        }
        instance.value = value.clone();
        error.map_or(Ok(()), Err)
    }

    fn remove_item(&mut self, runtime: &mut UiRuntime, id: UiItemId) {
        if let Some(instance) = self.instances.remove(&id) {
            runtime.doc_mut().remove_element(&instance.root);
            runtime.invalidate_template_structure();
        }
    }

    fn align_roots(
        &self,
        runtime: &mut UiRuntime,
        collection: &UiObservableCollection,
        columns: usize,
        width: f32,
    ) {
        let mut moved = false;
        for (index, item) in collection.items().iter().enumerate() {
            let Some(instance) = self.instances.get(&item.id) else {
                continue;
            };
            let Some(idx) = runtime.doc().find(&instance.root) else {
                continue;
            };
            let positions = self
                .layout
                .item_offsets(index, columns, width, instance.root_offsets);
            let root = &mut runtime.doc_mut().elements[idx];
            if root.transform.offsets != positions {
                root.transform.offsets = positions;
                moved = true;
            }
        }
        if moved {
            runtime.invalidate();
        }
    }

    /// Retains subtrees with unchanged ItemId, even after a Reset.
    /// No collection-wide clone or UI rebuild occurs for a single Update.
    pub fn sync(
        &mut self,
        runtime: &mut UiRuntime,
        collection: &UiObservableCollection,
    ) -> Result<(), String> {
        if self.is_native_view() {
            return self.sync_virtual(runtime, collection);
        }
        let width = runtime
            .doc()
            .find(&self.host)
            .and_then(|index| runtime.layout_rect(index))
            .map(|rect| rect.w)
            .unwrap_or(0.0);
        let columns = self.layout.column_count(width);
        let layout_changed =
            columns != self.last_columns || (self.is_native_view() && self.last_width != width);
        if self.revision == Some(collection.revision()) && !layout_changed {
            return Ok(());
        }
        let deltas = self
            .revision
            .and_then(|revision| collection.changes_since(revision));
        // Field updates do not alter ordering: leave every other row's
        // transform and layout untouched.
        let needs_align = deltas.as_ref().map_or(true, |changes| {
            changes
                .iter()
                .any(|delta| !matches!(&delta.change, UiCollectionChange::Update { .. }))
        });
        // Reconcile against final state, not intermediate commands. An item can
        // be inserted and removed (or updated repeatedly) in the same frame.
        let mut dirty_keys = Vec::new();
        if let Some(changes) = deltas.as_ref().filter(|changes| {
            !changes
                .iter()
                .any(|change| matches!(&change.change, UiCollectionChange::Reset))
        }) {
            for delta in changes {
                let key = match &delta.change {
                    UiCollectionChange::Insert { id, .. }
                    | UiCollectionChange::Remove { id, .. }
                    | UiCollectionChange::Update { id, .. }
                    | UiCollectionChange::Move { id, .. } => *id,
                    UiCollectionChange::Reset => unreachable!(),
                };
                if !dirty_keys.contains(&key) {
                    dirty_keys.push(key);
                }
            }
        } else {
            dirty_keys.extend(self.instances.keys().copied());
            for item in collection.items() {
                if !dirty_keys.contains(&item.id) {
                    dirty_keys.push(item.id);
                }
            }
        }
        dirty_keys.sort();
        for id in dirty_keys {
            let item = collection.get(id);
            let existing = self
                .instances
                .get(&id)
                .map(|instance| item.is_some_and(|item| instance.value == item.value));
            match (item, existing) {
                (Some(_), Some(true)) => {}
                (Some(item), Some(false)) => self.refresh_item(runtime, id, &item.value)?,
                (Some(item), None) => self.mount_item(runtime, id, &item.value)?,
                (None, Some(_)) => self.remove_item(runtime, id),
                (None, None) => {}
            }
        }
        if needs_align || layout_changed {
            self.align_roots(runtime, collection, columns, width);
        }
        self.last_columns = columns;
        self.last_width = width;
        self.revision = Some(collection.revision());
        Ok(())
    }
}

/// Source paths traverse object fields. ItemId is independent of index/order.
pub fn resolve_item_field<'a>(item: &'a UiVmValue, source: &str) -> Option<&'a UiVmValue> {
    let path = source.strip_prefix("item.")?;
    if path.is_empty() {
        return None;
    }
    let mut value = item;
    for segment in path.split('.') {
        value = match value {
            UiVmValue::Object(fields) => fields.get(segment)?,
            _ => return None,
        };
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Component, CosmicFonts, UiCollectionCommand, UiCollectionItem, UiDocument, UiValue,
    };
    use std::collections::BTreeMap;

    fn library() -> Arc<UiItemTemplateLibrary> {
        let mut library = UiItemTemplateLibrary::default();
        library.register(UiItemTemplate::from_yaml(
            "name: count_badge\nelements:\n  - name: badge\n    components:\n      - text: {value: '-'}\nbindings:\n  - {path: badge.text.value, source: item.count}\n"
        ).unwrap()).unwrap();
        library.register(UiItemTemplate::from_yaml(
            "name: inventory_slot\nelements:\n  - name: root\n    transform: {offsets: [0, 0, 200, 30]}\n    components:\n      - panel: {}\n  - name: title\n    parent: root\n    components:\n      - text: {value: '-'}\nbindings:\n  - {path: title.text.value, source: item.name}\nnested:\n  - {template: count_badge, parent: root}\n"
        ).unwrap()).unwrap();
        library.register(UiItemTemplate::from_yaml(
            "name: interactive_slot\nelements:\n  - name: root\n    transform: {offsets: [0, 0, 120, 40]}\n    components:\n      - panel: {}\n  - name: toggle\n    parent: root\n    components:\n      - checkbox: {checked: false, text: Enabled}\n"
        ).unwrap()).unwrap();
        Arc::new(library)
    }

    fn item(id: u64, name: &str, count: i64) -> UiCollectionItem {
        UiCollectionItem {
            id: UiItemId(id),
            value: UiVmValue::Object(BTreeMap::from([
                ("name".into(), UiVmValue::String(name.into())),
                ("count".into(), UiVmValue::Int(count)),
            ])),
        }
    }

    #[test]
    fn stable_instances_and_nested_item_context_survive_mutations() {
        let doc: UiDocument = serde_yaml_ng::from_str(
            "version: 1\nelements:\n  - name: inventory\n    components:\n      - panel: {}\n",
        )
        .unwrap();
        let mut runtime = UiRuntime::new(doc, CosmicFonts::new());
        let mut collection = UiObservableCollection::new(vec![item(1, "Sword", 2)]).unwrap();
        let mut presenter = UiItemPresenter::new(
            42,
            "inventory",
            "inventory",
            "inventory_slot",
            32.0,
            library(),
        )
        .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        let root = "inventory/@1/root";
        assert!(runtime.doc().find(root).is_some());
        assert_eq!(
            runtime.get_property("inventory/@1/title.text.value"),
            Ok(UiValue::Str("Sword".into()))
        );
        assert_eq!(
            runtime.get_property("inventory/@1/nested0/badge.text.value"),
            Ok(UiValue::Str("2".into()))
        );
        let stable = runtime.doc().find(root).unwrap();
        collection
            .apply(UiCollectionCommand::Insert {
                index: 0,
                item: item(2, "Shield", 1),
            })
            .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(
            runtime.doc().find(root),
            Some(stable),
            "insert does not recreate or reorder the existing item"
        );
        collection
            .apply(UiCollectionCommand::UpdateField {
                id: UiItemId(1),
                field: "count".into(),
                value: UiVmValue::Int(5),
            })
            .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(
            runtime.get_property("inventory/@1/nested0/badge.text.value"),
            Ok(UiValue::Str("5".into()))
        );
        let context = presenter.context_for_path("inventory/@1/title").unwrap();
        assert_eq!(context.item_key, UiItemId(1));
        collection
            .apply(UiCollectionCommand::Remove { id: UiItemId(2) })
            .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert!(runtime.doc().find("inventory/@2/root").is_none());
    }

    #[test]
    fn item_move_and_reset_reuse_keyed_ui_subtrees() {
        let doc: UiDocument = serde_yaml_ng::from_str(
            "version: 1\nelements:\n  - name: inventory\n    components:\n      - panel: {}\n",
        )
        .unwrap();
        let mut runtime = UiRuntime::new(doc, CosmicFonts::new());
        let mut collection =
            UiObservableCollection::new(vec![item(10, "Apple", 1), item(20, "Bread", 3)]).unwrap();
        let mut presenter =
            UiItemPresenter::new(7, "items", "inventory", "inventory_slot", 40.0, library())
                .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        let root = "inventory/@10/root";
        let initial_index = runtime.doc().find(root).unwrap();
        assert_eq!(
            runtime.doc().elements[initial_index].transform.offsets[1],
            0.0
        );
        collection
            .apply(UiCollectionCommand::Move {
                id: UiItemId(10),
                index: 1,
            })
            .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(runtime.doc().find(root), Some(initial_index));
        assert_eq!(
            runtime.doc().elements[initial_index].transform.offsets[1],
            40.0
        );
        collection
            .apply(UiCollectionCommand::Reset {
                items: vec![item(10, "Apple", 5), item(20, "Bread", 3)],
            })
            .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(runtime.doc().find(root), Some(initial_index));
        assert_eq!(
            runtime.doc().elements[initial_index].transform.offsets[1],
            0.0
        );
        assert_eq!(
            runtime.get_property("inventory/@10/nested0/badge.text.value"),
            Ok(UiValue::Str("5".into()))
        );
    }

    fn native_runtime(doc: &str, count: u64) -> UiRuntime {
        use crate::UiViewModelSchema;
        let document: UiDocument = serde_yaml_ng::from_str(doc).unwrap();
        let host = document.elements[0].name.clone();
        let (_, layout) = UiCollectionLayout::from_element(&document.elements[0]).unwrap();
        let mut runtime = UiRuntime::new(document, CosmicFonts::new());
        runtime.set_viewport([320.0, 240.0]);
        runtime
            .view_models_mut()
            .register(
                0,
                UiViewModelSchema::from_yaml(
                    "name: Inventory\nproperties:\n  items: {type: list, default: []}\n",
                )
                .unwrap(),
            )
            .unwrap();
        let values = (1..=count)
            .map(|n| item(n, &format!("Item {n}"), n as i64).value)
            .collect();
        runtime
            .view_models_mut()
            .instance_mut(0)
            .unwrap()
            .set("items", UiVmValue::List(values))
            .unwrap();
        let presenter = UiItemPresenter::from_collection_view(0, host, layout, library()).unwrap();
        runtime.install_item_presenter(presenter).unwrap();
        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        runtime
    }

    #[test]
    fn list_view_selects_keys_scrolls_and_keyboard_navigates() {
        use crate::{UiEventKind, UiNavKey};
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 240, 100]}\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, row_height: 30, spacing: 2}\n",
            8,
        );
        assert!(runtime.doc().elements[0]
            .components
            .iter()
            .any(|c| matches!(c, Component::ScrollView(_))));
        runtime.on_mouse_button(0, true, 10.0, 10.0);
        runtime.on_mouse_button(0, false, 10.0, 10.0);
        assert!(runtime
            .take_events()
            .iter()
            .any(|e| e.kind == UiEventKind::Change
                && e.path == "inventory"
                && e.value.as_deref() == Some("1")
                && e.index == Some(0)));
        assert_eq!(
            runtime
                .item_context_for_event(&crate::UiEvent {
                    kind: UiEventKind::Change,
                    path: "inventory".into(),
                    value: Some("1".into()),
                    index: Some(0),
                })
                .unwrap()
                .item_key,
            UiItemId(1)
        );
        assert!(runtime.on_key(UiNavKey::ArrowDown));
        assert!(runtime
            .take_events()
            .iter()
            .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("2")));
        assert!(runtime.on_key(UiNavKey::End));
        assert!(runtime
            .take_events()
            .iter()
            .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("8")));
        assert!(runtime.doc().elements[0]
            .components
            .iter()
            .any(|c| matches!(c, Component::ScrollView(scroll) if scroll.scroll_y > 0.0)));
        let selection = runtime.doc().elements[0]
            .components
            .iter()
            .find_map(|c| match c {
                Component::ListView(view) => Some(view.collection.selected_keys.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(selection, vec![8]);
    }

    #[test]
    fn saved_collection_rebuilds_rows_once_even_from_legacy_document() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 240, 100]}\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, row_height: 30}\n",
            3,
        );
        let legacy = runtime.doc().clone();
        let persistent = runtime.persistent_document();
        assert_eq!(persistent.elements.len(), 1);
        let count = legacy.elements.len();
        assert!(count > 1);
        for doc in [legacy, persistent] {
            runtime.restore_document(doc);
            assert!(runtime.sync_item_templates().0.is_empty());
            assert_eq!(runtime.doc().elements.len(), count);
            assert!(runtime.item_context_for_path("inventory/@1/root").is_some());
        }
    }

    #[test]
    fn list_view_multiple_selection_toggles_stable_keys() {
        use crate::UiNavKey;
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 240, 100]}\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, selection_mode: multiple, row_height: 30, spacing: 2}\n",
            3,
        );
        let click = |runtime: &mut UiRuntime, y: f32| {
            runtime.on_mouse_button(0, true, 10.0, y);
            runtime.on_mouse_button(0, false, 10.0, y);
        };
        click(&mut runtime, 12.0);
        click(&mut runtime, 45.0);
        click(&mut runtime, 12.0);
        let selected = runtime.doc().elements[0]
            .components
            .iter()
            .find_map(|component| {
                if let Component::ListView(view) = component {
                    Some(view.collection.selected_keys.clone())
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(selected, vec![2]);
        assert_eq!(
            runtime.get_property("inventory.list_view.selected_key"),
            Ok(UiValue::Str("2".into()))
        );
        assert_eq!(
            runtime.get_property("inventory.list_view.selected_count"),
            Ok(UiValue::F32(1.0))
        );
        assert!(runtime.on_key(UiNavKey::Enter));
        assert!(runtime
            .take_events()
            .iter()
            .any(|event| event.kind == crate::UiEventKind::Click
                && event.value.as_deref() == Some("2")));
    }

    #[test]
    fn selection_survives_move_but_is_pruned_after_remove() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 240, 100]}\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, row_height: 30, spacing: 2}\n",
            3,
        );
        runtime.on_mouse_button(0, true, 10.0, 10.0);
        runtime.on_mouse_button(0, false, 10.0, 10.0);
        runtime
            .view_models_mut()
            .instance_mut(0)
            .unwrap()
            .mutate_collection(
                "items",
                UiCollectionCommand::Move {
                    id: UiItemId(1),
                    index: 2,
                },
            )
            .unwrap();
        runtime.sync_item_templates();
        assert_eq!(
            runtime.get_property("inventory.list_view.selected_key"),
            Ok(UiValue::Str("1".into()))
        );
        runtime
            .view_models_mut()
            .instance_mut(0)
            .unwrap()
            .mutate_collection("items", UiCollectionCommand::Remove { id: UiItemId(1) })
            .unwrap();
        runtime.sync_item_templates();
        assert_eq!(
            runtime.get_property("inventory.list_view.selected_key"),
            Ok(UiValue::Str(String::new()))
        );
    }

    #[test]
    fn grid_view_wraps_navigation_and_reflows_on_resize() {
        use crate::{UiEventKind, UiNavKey};
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {anchor_min: [0, 0], anchor_max: [1, 0], offsets: [0, 0, 0, 120]}\n    components:\n      - grid_view: {items_source: items, item_template: inventory_slot, columns: 0, cell_width: 100, cell_height: 40, spacing: 6}\n",
            4,
        );
        runtime.set_viewport([240.0, 240.0]);
        let second = runtime.doc().find("inventory/@2/root").unwrap();
        let third = runtime.doc().find("inventory/@3/root").unwrap();
        assert_eq!(runtime.layout_rect(second).unwrap().x, 106.0);
        assert_eq!(runtime.layout_rect(third).unwrap().y, 46.0);
        runtime.on_mouse_button(0, true, 115.0, 10.0);
        runtime.on_mouse_button(0, false, 115.0, 10.0);
        assert!(runtime
            .take_events()
            .iter()
            .any(|event| event.kind == UiEventKind::Change && event.value.as_deref() == Some("2")));
        assert!(runtime.on_key(UiNavKey::ArrowDown));
        assert!(runtime
            .take_events()
            .iter()
            .any(|event| event.kind == UiEventKind::Change && event.value.as_deref() == Some("4")));
        runtime.set_viewport([110.0, 240.0]);
        assert_eq!(runtime.layout_rect(second).unwrap().x, 0.0);
        assert_eq!(runtime.layout_rect(second).unwrap().y, 46.0);
        assert!(runtime.doc().elements[0].components.iter().any(|component|
            matches!(component, Component::GridView(view) if view.collection.selected_keys == vec![4])
        ));
    }

    #[test]
    fn collection_component_yaml_round_trip() {
        let doc = "version: 1\nelements:\n  - name: list\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, row_height: 32, selection_mode: multiple}\n  - name: grid\n    components:\n      - grid_view: {items_source: items, item_template: inventory_slot, columns: 3, cell_width: 90, cell_height: 48}\n";
        let parsed: UiDocument = serde_yaml_ng::from_str(doc).unwrap();
        let serialized = serde_yaml_ng::to_string(&parsed).unwrap();
        let reparsed: UiDocument = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn virtualized_ten_thousand_rows_bound_instances_and_reuse_slots() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 240, 100]}\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, row_height: 30, spacing: 2, overscan_rows: 2}\n",
            10_000,
        );
        let before = runtime.virtualization_stats("inventory").unwrap();
        assert_eq!(before.total_items, 10_000);
        assert!(before.materialized_items <= 8, "{before:?}");
        let node_count = runtime.doc().elements.len();
        let slots: Vec<_> = (0..runtime.doc().elements.len())
            .filter(|&idx| {
                runtime.doc().elements[idx].name.ends_with("/root")
                    && runtime.doc().elements[idx].name.starts_with("inventory/@")
            })
            .collect();

        let index = runtime.doc().find("inventory").unwrap();
        if let Some(Component::ScrollView(scroll)) = runtime.doc_mut().elements[index]
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::ScrollView(_)))
        {
            scroll.scroll_y = 32.0 * 5_000.0;
        }
        runtime.invalidate();
        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        let middle = runtime.virtualization_stats("inventory").unwrap();
        assert!(middle.visible_range.start >= 4_995, "{middle:?}");
        assert!(middle.materialized_items <= 8, "{middle:?}");
        // The first window can be shorter at the collection boundary;
        // the pool may warm by a few rows but must not scale with 10k items.
        assert!(runtime.doc().elements.len() < node_count + 20);
        assert!(runtime.doc().find("inventory/@5001/root").is_some());
        assert_eq!(
            runtime.get_property("inventory/@5001/title.text.value"),
            Ok(UiValue::Str("Item 5001".into()))
        );
        assert_eq!(
            runtime.get_property("inventory/@5001/nested0/badge.text.value"),
            Ok(UiValue::Str("5001".into()))
        );
        let reused_slots: Vec<_> = (0..runtime.doc().elements.len())
            .filter(|&idx| {
                runtime.doc().elements[idx].name.ends_with("/root")
                    && runtime.doc().elements[idx].name.starts_with("inventory/@")
            })
            .collect();
        assert!(
            slots.iter().all(|index| reused_slots.contains(index)),
            "recycled roots must reuse the original flat document slots"
        );
        // Keyboard selection of an item that has never been materialized.
        runtime.on_mouse_button(0, true, 10.0, 10.0);
        runtime.on_mouse_button(0, false, 10.0, 10.0);
        runtime.on_key(crate::UiNavKey::End);
        let last = runtime.virtualization_stats("inventory").unwrap();
        assert_eq!(last.total_items, 10_000);
        assert!(last.visible_range.end == 10_000, "{last:?}");
        assert!(last.materialized_items <= 8, "{last:?}");
        assert!(runtime.doc().find("inventory/@10000/root").is_some());
    }

    #[test]
    fn wide_grid_recycles_only_visible_columns_and_rows() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 120, 100]}\n    components:\n      - grid_view: {items_source: items, item_template: inventory_slot, columns: 1000, cell_width: 40, cell_height: 40, overscan_rows: 1}\n",
            10_000,
        );
        let before = runtime.virtualization_stats("inventory").unwrap();
        assert!(before.materialized_items <= 20, "{before:?}");
        let initial_slots = runtime.doc().elements.len();
        let host = runtime.doc().find("inventory").unwrap();
        let scroll = runtime.doc().elements[host]
            .components
            .iter()
            .find_map(|component| match component {
                Component::ScrollView(scroll) => Some(scroll.virtual_content),
                _ => None,
            })
            .unwrap();
        assert_eq!(scroll, [40_000.0, 400.0]);
        if let Some(Component::ScrollView(scroll)) = runtime.doc_mut().elements[host]
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::ScrollView(_)))
        {
            scroll.scroll_x = 20_000.0;
        }
        runtime.invalidate();
        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        let distant = runtime.virtualization_stats("inventory").unwrap();
        assert!(distant.materialized_items <= 25, "{distant:?}");
        assert!(runtime.doc().elements.len() <= initial_slots + 20);
        assert!(runtime.doc().find("inventory/@501/root").is_some());
        assert_eq!(
            runtime.get_property("inventory/@501/title.text.value"),
            Ok(UiValue::Str("Item 501".into()))
        );
        assert!(runtime.doc().find("inventory/@1/root").is_none());
        if let Some(Component::ScrollView(scroll)) = runtime.doc_mut().elements[host]
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::ScrollView(_)))
        {
            scroll.scroll_x = 0.0;
        }
        runtime.invalidate();
        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(runtime.doc().find("inventory/@1/root").is_some());
        assert!(runtime.doc().elements.len() <= initial_slots + 20);
    }

    #[test]
    fn recycled_widget_resets_interactive_state_and_rebinds_item_context() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 120, 40]}\n    components:\n      - list_view: {items_source: items, item_template: interactive_slot, row_height: 50, overscan_rows: 0}\n",
            2,
        );
        assert!(runtime.take_template_resources_dirty());
        assert!(!runtime.take_template_resources_dirty());
        let old_index = runtime.doc().find("inventory/@1/toggle").unwrap();
        if let Some(Component::CheckBox(checkbox)) = runtime.doc_mut().elements[old_index]
            .components
            .iter_mut()
            .find(|component| matches!(component, Component::CheckBox(_)))
        {
            checkbox.checked = true;
        }
        runtime.invalidate();
        assert!(runtime.on_mouse_wheel(0.0, -2.0, 10.0, 10.0));
        // A second sync in the same frame must not erase pending resource
        // changes before the host preload pass consumes them.
        let _ = runtime.sync_item_templates();
        assert!(runtime.take_template_resources_dirty());
        assert!(!runtime.take_template_resources_dirty());
        let next_index = runtime.doc().find("inventory/@2/toggle").unwrap();
        assert_eq!(
            next_index, old_index,
            "recycler must use the existing widget slot"
        );
        assert!(runtime.doc().elements[next_index].components.iter().any(
            |component| matches!(component, Component::CheckBox(checkbox) if !checkbox.checked)
        ));
        assert_eq!(
            runtime
                .item_context_for_path("inventory/@2/toggle")
                .unwrap()
                .item_key,
            UiItemId(2),
        );
        assert!(runtime
            .item_context_for_path("inventory/@1/toggle")
            .is_none());
        assert!(
            runtime.doc().find("inventory/@1/toggle").is_none(),
            "a recycled widget must not be reachable by its previous ItemId path"
        );
    }

    #[test]
    fn virtual_grid_uses_bounded_row_aligned_windows_after_resize_and_reset() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {anchor_min: [0, 0], anchor_max: [1, 0], offsets: [0, 0, 0, 100]}\n    components:\n      - grid_view: {items_source: items, item_template: inventory_slot, columns: 0, cell_width: 100, cell_height: 40, spacing: 6, overscan_rows: 1}\n",
            10_000,
        );
        let initial = runtime.virtualization_stats("inventory").unwrap();
        assert!(initial.materialized_items <= 16, "{initial:?}");
        runtime.set_viewport([110.0, 240.0]);
        let narrow = runtime.virtualization_stats("inventory").unwrap();
        assert!(narrow.materialized_items <= 6, "{narrow:?}");
        let host = runtime.doc().find("inventory").unwrap();
        if let Some(Component::ScrollView(sv)) = runtime.doc_mut().elements[host]
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::ScrollView(_)))
        {
            sv.scroll_y = 46.0 * 9_900.0;
        }
        runtime.invalidate();
        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        let distant = runtime.virtualization_stats("inventory").unwrap();
        assert!(distant.visible_range.start > 9_890, "{distant:?}");
        assert!(distant.materialized_items <= 6, "{distant:?}");
        // Removing 9900 rows in one typed assignment clamps a stale offset
        // and recycles the old window rather than leaving a blank viewport.
        let values = (1..=20)
            .map(|n| item(n, &format!("Item {n}"), n as i64).value)
            .collect();
        runtime
            .view_models_mut()
            .instance_mut(0)
            .unwrap()
            .set("items", UiVmValue::List(values))
            .unwrap();
        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        let shrunk = runtime.virtualization_stats("inventory").unwrap();
        assert_eq!(shrunk.total_items, 20);
        assert!(shrunk.materialized_items <= 6);
        assert!(shrunk.visible_range.end == 20, "{shrunk:?}");
        let limit = runtime.doc().elements[host]
            .components
            .iter()
            .find_map(|component| match component {
                Component::ScrollView(scroll) => Some((scroll.scroll_y, scroll.virtual_content[1])),
                _ => None,
            })
            .unwrap();
        assert!(limit.0 <= limit.1 - 100.0 + 0.001);
    }

    #[test]
    fn presenter_full_resyncs_after_collection_journal_eviction() {
        let mut runtime = native_runtime(
            "version: 1\nelements:\n  - name: inventory\n    transform: {offsets: [0, 0, 240, 100]}\n    components:\n      - list_view: {items_source: items, item_template: inventory_slot, row_height: 30, spacing: 2}\n",
            3,
        );

        // UiObservableCollection retains 4096 deltas. Deliberately skip
        // presenter synchronization long enough to evict its last revision.
        for value in 1..=4_100 {
            runtime
                .view_models_mut()
                .instance_mut(0)
                .unwrap()
                .mutate_collection(
                    "items",
                    UiCollectionCommand::UpdateField {
                        id: UiItemId(1),
                        field: "count".into(),
                        value: UiVmValue::Int(value),
                    },
                )
                .unwrap();
        }

        let (errors, _) = runtime.sync_item_templates();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            runtime.get_property("inventory/@1/nested0/badge.text.value"),
            Ok(UiValue::Str("4100".into()))
        );
        assert_eq!(
            runtime
                .virtualization_stats("inventory")
                .unwrap()
                .total_items,
            3
        );
    }

    #[test]
    fn rejects_recursive_nested_templates() {
        let mut registry = UiItemTemplateLibrary::default();
        registry.register(UiItemTemplate::from_yaml(
            "name: recursive\nelements:\n  - name: root\nnested:\n  - {template: recursive, parent: root}\n"
        ).unwrap()).unwrap();
        assert!(registry.validate_nested("recursive").is_err());
    }
}
