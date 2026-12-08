//! Data-context item templates for retained UI, independent of list virtualization.
//! Each ItemId owns a stable subtree. Insert/update/move preserve other instances.
use crate::{
    UiCollectionChange, UiItemId, UiObservableCollection, UiRuntime, UiVmValue, UiValue,
    UiElement,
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
            if element.name.is_empty() || element.name.contains('/') || !names.insert(element.name.clone()) {
                return Err("item template has missing, invalid or duplicate element names".into());
            }
            if let Some(parent) = &element.parent {
                if !names.contains(parent) {
                    return Err(format!("item template parent '{parent}' must precede its child"));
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
            if !names.contains(element) ||
                !(binding.source == "item_key" || binding.source.starts_with("item."))
            {
                return Err(format!("invalid item binding '{}' <- '{}'", binding.path, binding.source));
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
        self.templates.insert(template.name.clone(), Arc::new(template));
        Ok(())
    }

    pub fn template(&self, name: &str) -> Option<&UiItemTemplate> {
        self.templates.get(name).map(Arc::as_ref)
    }

    pub fn all_templates(&self) -> impl Iterator<Item = &UiItemTemplate> {
        self.templates.values().map(Arc::as_ref)
    }

    pub fn validate_nested(&self, name: &str) -> Result<(), String> {
        fn visit(library: &UiItemTemplateLibrary, name: &str, stack: &mut Vec<String>) -> Result<(), String> {
            if stack.iter().any(|entry| entry == name) {
                return Err(format!("recursive item template '{name}'"));
            }
            let template = library.template(name).ok_or_else(|| format!("unknown template '{name}'"))?;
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
    root: String,
    /// The original root offsets are immutable, even after Move.
    root_offsets: [f32; 4],
    bindings: Vec<InstanceBinding>,
    value: UiVmValue,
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
    row_step: f32,
    library: Arc<UiItemTemplateLibrary>,
    instances: HashMap<UiItemId, UiItemInstance>,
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
            row_step,
            library,
            instances: HashMap::new(),
            revision: None,
        })
    }

    pub fn host_name(&self) -> &str { &self.host }
    pub fn owner(&self) -> u64 { self.context_owner }
    pub fn property(&self) -> &str { &self.property }
    pub fn instance_count(&self) -> usize { self.instances.len() }

    pub fn context_for_path(&self, path: &str) -> Option<UiItemDataContext> {
        let prefix = format!("{}/@", self.host);
        let suffix = path.strip_prefix(&prefix)?;
        let (key, remainder) = suffix.split_once('/')?;
        if remainder.is_empty() { return None; }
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
        let template = self.library.template(template_name)
            .ok_or_else(|| format!("unknown template '{template_name}'"))?;
        let root = template.elements.iter().find(|element| element.parent.is_none())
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
            self.emit_elements(output, bindings, &nested.template,
                &format!("{namespace}/nested{index}"), &child_parent)?;
        }
        Ok(root_name)
    }

    fn mount_item(&mut self, runtime: &mut UiRuntime, id: UiItemId, value: &UiVmValue) -> Result<(), String> {
        let namespace = format!("{}/@{}", self.host, id.0);
        let mut elements = Vec::new();
        let mut bindings = Vec::new();
        let root = self.emit_elements(
            &mut elements, &mut bindings, &self.template_name, &namespace, &self.host,
        )?;
        let offsets = elements.iter().find(|element| element.name == root)
            .ok_or("template root was not instantiated")?.transform.offsets;
        if elements.iter().any(|element| runtime.doc().find(&element.name).is_some()) {
            return Err(format!("template instance '{namespace}' already exists"));
        }
        runtime.doc_mut().elements.extend(elements);
        runtime.invalidate_template_structure();
        self.instances.insert(id, UiItemInstance {
            root, root_offsets: offsets, bindings, value: value.clone(),
        });
        self.refresh_item(runtime, id, value)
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
                error.get_or_insert_with(|| format!("item {}: source '{}' not found", id.0, binding.source));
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

    fn align_roots(&self, runtime: &mut UiRuntime, collection: &UiObservableCollection) {
        let mut moved = false;
        for (index, item) in collection.items().iter().enumerate() {
            let Some(instance) = self.instances.get(&item.id) else { continue; };
            let Some(idx) = runtime.doc().find(&instance.root) else { continue; };
            let offset = index as f32 * self.row_step;
            let mut positions = instance.root_offsets;
            positions[1] += offset;
            positions[3] += offset;
            let root = &mut runtime.doc_mut().elements[idx];
            if root.transform.offsets != positions {
                root.transform.offsets = positions;
                moved = true;
            }
        }
        if moved { runtime.invalidate(); }
    }

    /// Retains subtrees with unchanged ItemId, even after a Reset.
    /// No collection-wide clone or UI rebuild occurs for a single Update.
    pub fn sync(
        &mut self,
        runtime: &mut UiRuntime,
        collection: &UiObservableCollection,
    ) -> Result<(), String> {
        if self.revision == Some(collection.revision()) {
            return Ok(());
        }
        let deltas = self.revision.and_then(|revision| collection.changes_since(revision));
        // Field updates do not alter ordering: leave every other row's
        // transform and layout untouched.
        let needs_align = deltas.as_ref().map_or(true, |changes| {
            changes.iter().any(|delta| {
                !matches!(&delta.change, UiCollectionChange::Update { .. })
            })
        });
        // Reconcile against final state, not intermediate commands. An item can
        // be inserted and removed (or updated repeatedly) in the same frame.
        let mut dirty_keys = Vec::new();
        if let Some(changes) = deltas.as_ref().filter(|changes| {
            !changes.iter().any(|change| matches!(&change.change, UiCollectionChange::Reset))
        }) {
            for delta in changes {
                let key = match &delta.change {
                    UiCollectionChange::Insert { id, .. }
                    | UiCollectionChange::Remove { id, .. }
                    | UiCollectionChange::Update { id, .. }
                    | UiCollectionChange::Move { id, .. } => *id,
                    UiCollectionChange::Reset => unreachable!(),
                };
                if !dirty_keys.contains(&key) { dirty_keys.push(key); }
            }
        } else {
            dirty_keys.extend(self.instances.keys().copied());
            for item in collection.items() {
                if !dirty_keys.contains(&item.id) { dirty_keys.push(item.id); }
            }
        }
        dirty_keys.sort();
        for id in dirty_keys {
            let item = collection.get(id);
            let existing = self.instances.get(&id).map(|instance| {
                item.is_some_and(|item| instance.value == item.value)
            });
            match (item, existing) {
                (Some(_), Some(true)) => {}
                (Some(item), Some(false)) => self.refresh_item(runtime, id, &item.value)?,
                (Some(item), None) => self.mount_item(runtime, id, &item.value)?,
                (None, Some(_)) => self.remove_item(runtime, id),
                (None, None) => {}
            }
        }
        if needs_align {
            self.align_roots(runtime, collection);
        }
        self.revision = Some(collection.revision());
        Ok(())
    }
}

/// Source paths traverse object fields. ItemId is independent of index/order.
pub fn resolve_item_field<'a>(item: &'a UiVmValue, source: &str) -> Option<&'a UiVmValue> {
    let path = source.strip_prefix("item.")?;
    if path.is_empty() { return None; }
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
    use crate::{UiCollectionCommand, UiCollectionItem, UiDocument, CosmicFonts};
    use std::collections::BTreeMap;

    fn library() -> Arc<UiItemTemplateLibrary> {
        let mut library = UiItemTemplateLibrary::default();
        library.register(UiItemTemplate::from_yaml(
            "name: count_badge\nelements:\n  - name: badge\n    components:\n      - text: {value: '-'}\nbindings:\n  - {path: badge.text.value, source: item.count}\n"
        ).unwrap()).unwrap();
        library.register(UiItemTemplate::from_yaml(
            "name: inventory_slot\nelements:\n  - name: root\n    transform: {offsets: [0, 0, 200, 30]}\n    components:\n      - panel: {}\n  - name: title\n    parent: root\n    components:\n      - text: {value: '-'}\nbindings:\n  - {path: title.text.value, source: item.name}\nnested:\n  - {template: count_badge, parent: root}\n"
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
            "version: 1\nelements:\n  - name: inventory\n    components:\n      - panel: {}\n"
        ).unwrap();
        let mut runtime = UiRuntime::new(doc, CosmicFonts::new());
        let mut collection = UiObservableCollection::new(vec![item(1, "Sword", 2)]).unwrap();
        let mut presenter = UiItemPresenter::new(
            42, "inventory", "inventory", "inventory_slot", 32.0, library(),
        ).unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        let root = "inventory/@1/root";
        assert!(runtime.doc().find(root).is_some());
        assert_eq!(runtime.get_property("inventory/@1/title.text.value"),
            Ok(UiValue::Str("Sword".into())));
        assert_eq!(runtime.get_property("inventory/@1/nested0/badge.text.value"),
            Ok(UiValue::Str("2".into())));
        let stable = runtime.doc().find(root).unwrap();
        collection.apply(UiCollectionCommand::Insert {
            index: 0, item: item(2, "Shield", 1),
        }).unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(runtime.doc().find(root), Some(stable),
            "insert does not recreate or reorder the existing item");
        collection.apply(UiCollectionCommand::UpdateField {
            id: UiItemId(1), field: "count".into(), value: UiVmValue::Int(5),
        }).unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(runtime.get_property("inventory/@1/nested0/badge.text.value"),
            Ok(UiValue::Str("5".into())));
        let context = presenter.context_for_path("inventory/@1/title").unwrap();
        assert_eq!(context.item_key, UiItemId(1));
        collection.apply(UiCollectionCommand::Remove { id: UiItemId(2) }).unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert!(runtime.doc().find("inventory/@2/root").is_none());
    }

    #[test]
    fn item_move_and_reset_reuse_keyed_ui_subtrees() {
        let doc: UiDocument = serde_yaml_ng::from_str(
            "version: 1\nelements:\n  - name: inventory\n    components:\n      - panel: {}\n"
        ).unwrap();
        let mut runtime = UiRuntime::new(doc, CosmicFonts::new());
        let mut collection = UiObservableCollection::new(vec![
            item(10, "Apple", 1), item(20, "Bread", 3)
        ]).unwrap();
        let mut presenter = UiItemPresenter::new(
            7, "items", "inventory", "inventory_slot", 40.0, library(),
        ).unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        let root = "inventory/@10/root";
        let initial_index = runtime.doc().find(root).unwrap();
        assert_eq!(runtime.doc().elements[initial_index].transform.offsets[1], 0.0);
        collection.apply(UiCollectionCommand::Move { id: UiItemId(10), index: 1 })
            .unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(runtime.doc().find(root), Some(initial_index));
        assert_eq!(runtime.doc().elements[initial_index].transform.offsets[1], 40.0);
        collection.apply(UiCollectionCommand::Reset {
            items: vec![item(10, "Apple", 5), item(20, "Bread", 3)]
        }).unwrap();
        presenter.sync(&mut runtime, &collection).unwrap();
        assert_eq!(runtime.doc().find(root), Some(initial_index));
        assert_eq!(runtime.doc().elements[initial_index].transform.offsets[1], 0.0);
        assert_eq!(
            runtime.get_property("inventory/@10/nested0/badge.text.value"),
            Ok(UiValue::Str("5".into()))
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
