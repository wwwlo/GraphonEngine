//! A linked .gcs stores identity, not a second declaration of its graph's fields.
//! All file access is confined to registry refresh; inspector and runtime use this snapshot.
use super::*;
use crate::asset_ids::{
    asset_scan_metadata, checked_index_path, meta_path_of, read_meta, AssetRegistry, MetaKind,
};
use graphon_behavior::{BehaviorGraph, BgValue};
use serde::ser::SerializeStruct;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) type BoundGraphs = BTreeMap<String, (GesRef, Arc<BehaviorGraph>)>;

impl Serialize for GameplaySchema {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("GameplaySchema", 4)?;
        s.serialize_field("name", &self.name)?;
        s.serialize_field("label", &self.label)?;
        s.serialize_field("description", &self.description)?;
        if let Some(reference) = &self.behavior {
            s.serialize_field("behavior", reference)?;
        } else {
            s.serialize_field("properties", &self.properties)?;
        }
        s.end()
    }
}

impl GameplaySchema {
    pub fn from_behavior_graph(
        name: &str,
        behavior: GesRef,
        graph: &BehaviorGraph,
    ) -> Result<Self, String> {
        graph_hint(&behavior)?;
        graph.validate_component_fields()?;
        let mut schema = Self {
            name: name.into(),
            label: graph.name.clone(),
            description: String::new(),
            behavior: Some(behavior),
            properties: BTreeMap::new(),
        };
        for var in &graph.vars {
            let Some(meta) = graph.component_fields.get(&var.name) else {
                continue;
            };
            schema.properties.insert(
                var.name.clone(),
                GameplayPropertySchema {
                    label: meta.label.clone(),
                    tooltip: meta.tooltip.clone(),
                    formerly: meta.formerly.clone(),
                    default: match &var.value {
                        BgValue::F32(v) => GameplayValue::Float(*v),
                        BgValue::Bool(v) => GameplayValue::Bool(*v),
                        BgValue::Str(v) => GameplayValue::String(v.clone()),
                        BgValue::Entity(v) => GameplayValue::Entity(*v),
                        BgValue::Vec3(v) => GameplayValue::Vec3(*v),
                    },
                    min: meta.min.map(f64::from),
                    max: meta.max.map(f64::from),
                    element_default: None,
                },
            );
        }
        schema.validate_definition()?;
        Ok(schema)
    }

    pub fn to_gcs_string(&self) -> Result<String, String> {
        self.validate_definition()?;
        if let Some(link) = &self.behavior {
            graph_hint(link)?;
        }
        serde_yaml_ng::to_string(self).map_err(|e| e.to_string())
    }
}

fn graph_hint(link: &GesRef) -> Result<String, String> {
    let rel = crate::asset_mounts::normalize_rel(&link.path);
    if link.uid == 0 {
        return Err("У связи .geb отсутствует UID".into());
    }
    rel.filter(|p| !p.contains(':') && is_ext(Path::new(p), "geb"))
        .ok_or_else(|| format!("Некорректный путь к .geb: {}", link.path))
}

fn is_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// A bounded-to-root, deterministic walk. Never repairs metadata or follows junctions.
fn asset_files(root: &Path, ext: &str) -> Result<Vec<PathBuf>, String> {
    let mut pending = vec![root.to_owned()];
    let mut result = Vec::new();
    while let Some(dir) = pending.pop() {
        if !asset_scan_metadata(&dir).is_some_and(|m| m.is_dir()) {
            continue;
        }
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let ty = entry.file_type().map_err(|e| e.to_string())?;
            let path = entry.path();
            if ty.is_dir() {
                if !matches!(
                    entry.file_name().to_str(),
                    Some(crate::asset_ids::RUNTIMES_DIR | ".graphon" | ".git")
                ) {
                    pending.push(path);
                }
            } else if ty.is_file() && is_ext(&path, ext) && asset_scan_metadata(&path).is_some() {
                result.push(path);
            }
        }
    }
    result.sort();
    Ok(result)
}

fn rel_path(root: &Path, file: &Path) -> Option<String> {
    Some(file.strip_prefix(root).ok()?.to_str()?.replace('\\', "/"))
}

fn asset_uid(
    root: &Path,
    rel: &str,
    assets: Option<&AssetRegistry>,
    kind: MetaKind,
) -> Option<u64> {
    let path = checked_index_path(root, rel)?;
    if !asset_scan_metadata(&path)?.is_file() {
        return None;
    }
    let uid = match std::fs::symlink_metadata(meta_path_of(&path)) {
        Ok(_) => {
            if !asset_scan_metadata(&meta_path_of(&path))?.is_file() {
                return None;
            }
            let m = read_meta(&path)?;
            if m.kind != Some(kind) {
                return None;
            }
            m.uid
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => assets?.packaged_uid_of(rel)?,
        Err(_) => return None,
    };
    (uid != 0).then_some(uid)
}

/// Unlike a last-write-wins UID map, a duplicate identity must not choose arbitrary code.
struct GraphCatalog {
    paths: BTreeMap<u64, Vec<String>>,
    parsed: BTreeMap<u64, Result<Arc<BehaviorGraph>, String>>,
}
impl GraphCatalog {
    fn scan(root: &Path, assets: Option<&AssetRegistry>) -> Result<Self, String> {
        let mut paths: BTreeMap<u64, Vec<String>> = BTreeMap::new();
        for file in asset_files(root, "geb")? {
            let Some(rel) = rel_path(root, &file) else {
                continue;
            };
            if let Some(uid) = asset_uid(root, &rel, assets, MetaKind::BehaviorGraph) {
                paths.entry(uid).or_default().push(rel);
            }
        }
        Ok(Self {
            paths,
            parsed: BTreeMap::new(),
        })
    }
    fn resolve(
        &mut self,
        root: &Path,
        link: &GesRef,
    ) -> Result<(GesRef, Arc<BehaviorGraph>), String> {
        graph_hint(link)?;
        let paths = self
            .paths
            .get(&link.uid)
            .ok_or_else(|| format!(".geb UID {} не найден (путь: {})", link.uid, link.path))?;
        let [rel] = paths.as_slice() else {
            return Err(format!(
                "Неоднозначный UID {}: {}",
                link.uid,
                paths.join(", ")
            ));
        };
        let graph = self
            .parsed
            .entry(link.uid)
            .or_insert_with(|| {
                let path = checked_index_path(root, rel).ok_or("Недопустимый путь к графу")?;
                let text = std::fs::read_to_string(path).map_err(|e| format!("{rel}: {e}"))?;
                let graph =
                    BehaviorGraph::from_geb_str(&text).map_err(|e| format!("{rel}: {e}"))?;
                graph.validate_component_fields()?;
                Ok(Arc::new(graph))
            })
            .clone()?;
        Ok((
            GesRef {
                uid: link.uid,
                path: rel.clone(),
            },
            graph,
        ))
    }
}

impl GameplaySchemaRegistry {
    pub fn load_dir(dir: &Path) -> Result<Self, String> {
        Self::load(dir, None)
    }
    pub fn load_dir_with_assets(dir: &Path, assets: &AssetRegistry) -> Result<Self, String> {
        Self::load(dir, Some(assets))
    }
    fn load(dir: &Path, assets: Option<&AssetRegistry>) -> Result<Self, String> {
        let mut reg = Self::default();
        if !dir.is_dir() {
            return Ok(reg);
        }
        let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
        let root = dir.parent().ok_or("Нет родительской папки assets")?;
        let mut catalog = None;
        let files = asset_files(&dir, "gcs")?;
        let mut identities = BTreeMap::new();
        let mut uid_counts = BTreeMap::new();
        for path in &files {
            let Some(rel) = rel_path(root, path) else {
                continue;
            };
            if let Some(uid) = asset_uid(root, &rel, assets, MetaKind::GameplaySchema) {
                *uid_counts.entry(uid).or_insert(0usize) += 1;
                identities.insert(path.clone(), GesRef { uid, path: rel });
            }
        }
        for path in files {
            let stem = || {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            let source = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) => {
                    let name = stem();
                    reg.linked.remove(&name);
                    reg.diagnostics
                        .insert(name, format!("{}: {error}", path.display()));
                    continue;
                }
            };
            let mut s = match serde_yaml_ng::from_str::<GameplaySchema>(&source) {
                Ok(schema) => schema,
                Err(error) => {
                    #[derive(Deserialize)]
                    struct Header {
                        name: String,
                    }
                    let name = serde_yaml_ng::from_str::<Header>(&source)
                        .ok()
                        .map(|h| h.name)
                        .unwrap_or_else(stem);
                    reg.linked.remove(&name);
                    reg.diagnostics
                        .insert(name, format!("{}: {error}", path.display()));
                    continue;
                }
            };
            if reg.schemas.contains_key(&s.name) || reg.diagnostics.contains_key(&s.name) {
                reg.linked.remove(&s.name);
                reg.diagnostics.insert(
                    s.name.clone(),
                    format!("Дублирующаяся схема {}: {}", s.name, path.display()),
                );
                continue;
            }
            let identity = identities
                .remove(&path)
                .filter(|identity| uid_counts[&identity.uid] == 1);
            if let Some(link) = &s.behavior {
                let result = (|| {
                    if identity.is_none() {
                        return Err(format!(
                            "{}: отсутствующий, некорректный или дублированный UID .gcs",
                            path.display()
                        ));
                    }
                    if !s.properties.is_empty() {
                        return Err(
                            "Связанная .gcs не может повторно объявлять properties из .geb".into(),
                        );
                    }
                    if catalog.is_none() {
                        catalog = Some(GraphCatalog::scan(root, assets)?);
                    }
                    let (resolved, graph) = catalog.as_mut().unwrap().resolve(root, link)?;
                    let generated =
                        GameplaySchema::from_behavior_graph(&s.name, resolved.clone(), &graph)?;
                    s.properties = generated.properties;
                    reg.linked.insert(s.name.clone(), (resolved, graph));
                    Ok(())
                })();
                if let Err(e) = result {
                    s.properties.clear();
                    reg.diagnostics.insert(s.name.clone(), e);
                }
            }
            if let Err(error) = s.validate_definition() {
                reg.linked.remove(&s.name);
                reg.diagnostics
                    .insert(s.name.clone(), format!("{}: {error}", path.display()));
            }
            if let Some(identity) = identity {
                reg.schema_refs.insert(s.name.clone(), identity);
            }
            reg.schemas.insert(s.name.clone(), s);
        }
        reg.profiles = super::super::GameplayProfileRegistry::load_dir_with_assets(&dir, assets)?;
        Ok(reg)
    }
    pub fn diagnostics(&self) -> impl Iterator<Item = (&str, &str)> {
        self.diagnostics
            .iter()
            .map(|(name, msg)| (name.as_str(), msg.as_str()))
    }

    pub fn diagnostic(&self, name: &str) -> Option<&str> {
        self.diagnostics.get(name).map(String::as_str)
    }
    pub fn bound_behavior(&self, name: &str) -> Option<&GesRef> {
        self.linked.get(name).map(|p| &p.0)
    }
    pub fn bound_graph(&self, name: &str) -> Option<&BehaviorGraph> {
        self.linked.get(name).map(|p| p.1.as_ref())
    }
    pub fn schema_ref(&self, name: &str) -> Option<&GesRef> {
        if self.diagnostic(name).is_some() {
            return None;
        }
        self.schema_refs.get(name)
    }
    pub fn is_linked(&self, name: &str) -> bool {
        self.schemas.get(name).is_some_and(|s| s.behavior.is_some())
    }

    /// Canonical overrides only, without modifying (or normalizing away) any serialized fields.
    pub fn resolved_overrides(
        &self,
        name: &str,
        saved: &GameplayFields,
    ) -> Result<GameplayFields, String> {
        if let Some(d) = self.diagnostic(name) {
            return Err(d.into());
        }
        let schema = self
            .schemas
            .get(name)
            .ok_or_else(|| format!("Неизвестный компонент {name}"))?;
        let mut result = GameplayFields::new();
        for (key, spec) in &schema.properties {
            let value = if let Some(v) = saved.get(key) {
                Some(v)
            } else {
                let mut old = spec
                    .formerly
                    .iter()
                    .filter_map(|k| saved.get(k).map(|v| (k, v)));
                let first = old.next();
                if let (Some((a, _)), Some((b, _))) = (first, old.next()) {
                    return Err(format!("{name}.{key}: конфликт старых имён {a}, {b}"));
                }
                first.map(|(_, v)| v)
            };
            if let Some(v) = value {
                spec.validate(v).map_err(|e| format!("{name}.{key}: {e}"))?;
                result.insert(key.clone(), v.clone());
            }
        }
        Ok(result)
    }
    pub fn resolved_fields(
        &self,
        name: &str,
        saved: &GameplayFields,
    ) -> Result<GameplayFields, String> {
        let overrides = self.resolved_overrides(name, saved)?;
        let mut fields = self.schemas[name].defaults();
        fields.extend(overrides);
        Ok(fields)
    }
    pub fn runtime_fields(
        &self,
        name: &str,
        saved: &GameplayFields,
    ) -> Result<BTreeMap<String, BgValue>, String> {
        if self.bound_graph(name).is_none() {
            return Err(self
                .diagnostic(name)
                .unwrap_or("Компонент не связан с графом")
                .into());
        }
        self.resolved_fields(name, saved)?
            .into_iter()
            .map(|(key, value)| {
                let v = match value {
                    GameplayValue::Float(v) => BgValue::F32(v),
                    GameplayValue::Bool(v) => BgValue::Bool(v),
                    GameplayValue::String(v) => BgValue::Str(v),
                    GameplayValue::Entity(v) => BgValue::Entity(v),
                    GameplayValue::Vec3(v) => BgValue::Vec3(v),
                    _ => return Err(format!("{name}.{key}: тип не поддерживается .geb")),
                };
                Ok((key, v))
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "linked_gameplay_tests.rs"]
mod tests;
