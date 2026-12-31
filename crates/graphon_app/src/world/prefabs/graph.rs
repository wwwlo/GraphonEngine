//! Typed prefab links are authoring edges; expansion is an ephemeral, deterministic view.
//! Never serialize an expanded view over a nested source or variant.
use crate::asset_ids::{checked_index_path, AssetRegistry, ASSETS_ROOT};
use crate::scene::{self, derived_id, GesDocument, GesKind, GesNode, GesPatch, GesRef, SceneData};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_LINK_DEPTH: usize = 64;
const MAX_DOCUMENTS: usize = 4096;
const MAX_EXPANDED_NODES: usize = 262_144;
const MAX_GRAPH_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Variant {
    base: GesRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    patches: Vec<GesPatch>,
}

#[derive(Default, Deserialize)]
struct AuthoringHeader {
    prefab_packed: Option<bool>,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    scene: AuthoringHeader,
    #[serde(default)]
    prefab_variant: Option<Variant>,
}

pub(crate) struct ResolvedPrefab {
    pub(crate) template: SceneData,
    pub(crate) source_bytes: Arc<[u8]>,
    pub(crate) dependencies: BTreeMap<String, Arc<[u8]>>,
}
/// Store a stable typed link; only registered UIDs can supersede an obsolete path.
fn source_rel(reg: &AssetRegistry, source: &GesRef) -> Result<String, String> {
    let path = reg
        .path_of(source.uid)
        .filter(|_| source.uid != 0)
        .unwrap_or(&source.path);
    let rel = crate::asset_mounts::normalize_rel(path)
        .filter(|s| {
            Path::new(s)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gesp"))
        })
        .ok_or_else(|| format!("Некорректная ссылка префаба: {path}"))?;
    if source.uid != 0 && reg.uid_of(&rel).is_some_and(|id| id != source.uid) {
        return Err(format!("UID префаба не совпадает с файлом {rel}"));
    }
    Ok(rel)
}
fn metadata(bytes: &[u8]) -> Result<Metadata, String> {
    serde_yaml_ng::from_slice(bytes).map_err(|e| e.to_string())
}
fn parse_variant(bytes: &[u8]) -> Result<Option<Variant>, String> {
    Ok(metadata(bytes)?.prefab_variant)
}
pub(crate) fn variant_base(bytes: &[u8]) -> Result<Option<GesRef>, String> {
    Ok(parse_variant(bytes)?.map(|v| v.base))
}
pub(crate) fn variant_bytes(base: &GesRef, patches: &[GesPatch]) -> Result<Vec<u8>, String> {
    let mut scene = SceneData::empty();
    scene.name = "Prefab Variant".into();
    let mut wire = serde_yaml_ng::to_value(scene.to_ges(None)).map_err(|e| e.to_string())?;
    wire["prefab_variant"] = serde_yaml_ng::to_value(Variant {
        base: base.clone(),
        patches: patches.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    serde_yaml_ng::to_string(&wire)
        .map(String::into_bytes)
        .map_err(|e| e.to_string())
}
pub(crate) fn write_variant_property(
    bytes: &[u8],
    patch: &GesPatch,
) -> Result<Option<Vec<u8>>, String> {
    if parse_variant(bytes)?.is_none() {
        return Ok(None);
    }
    if !matches!(patch, GesPatch::Set { .. }) {
        return Err("Ожидается Set-патч свойства варианта".into());
    }
    let mut raw: Value = serde_yaml_ng::from_slice(bytes).map_err(|e| e.to_string())?;
    if raw
        .get("instance_files")
        .is_some_and(|v| !v.as_sequence().is_some_and(Vec::is_empty))
    {
        return Err("Внешние файлы GEI нельзя публиковать вместе с вариантом".into());
    }
    let v = &mut raw["prefab_variant"];
    if v.get("patches").is_none() {
        v["patches"] = Value::Sequence(Vec::new());
    }
    let list = v["patches"]
        .as_sequence_mut()
        .ok_or("prefab_variant.patches должен быть списком")?;
    let encoded = serde_yaml_ng::to_value(patch).map_err(|e| e.to_string())?;
    // Only coalesce a trailing, independent Set; never move an edit across a structural
    // change or another property that may reset dependent fields. Retain extension keys.
    let existing = list
        .iter_mut()
        .rev()
        .take_while(|p| {
            p["op"].as_str() == Some("set")
                && (p["node"] != encoded["node"] || p["prop"] == encoded["prop"])
        })
        .find(|p| p["node"] == encoded["node"] && p["prop"] == encoded["prop"]);
    if let Some(p) = existing {
        p["value"] = encoded["value"].clone()
    } else {
        list.push(encoded)
    }
    Ok(Some(
        serde_yaml_ng::to_string(&raw)
            .map_err(|e| e.to_string())?
            .into_bytes(),
    ))
}
pub(crate) fn is_composite(bytes: &[u8]) -> Result<bool, String> {
    if parse_variant(bytes)?.is_some() {
        return Ok(true);
    }
    let doc: GesDocument = serde_yaml_ng::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut pending: Vec<_> = doc.nodes.iter().collect();
    while let Some(n) = pending.pop() {
        if n.kind == GesKind::Instance {
            return Ok(true);
        }
        pending.extend(&n.children);
    }
    Ok(false)
}
pub(crate) fn resolve(reg: &AssetRegistry, source: &GesRef) -> Result<ResolvedPrefab, String> {
    let m = crate::asset_mounts::active();
    let root = m
        .as_ref()
        .map_or_else(|| Path::new(ASSETS_ROOT), |m| m.base());
    // Historical standalone root references may be absolute (recovery/test fixtures).
    // Only the explicit root is read this way. Every authored child still passes source_rel.
    let key = reg
        .path_of(source.uid)
        .filter(|_| source.uid != 0)
        .unwrap_or(&source.path);
    let absolute = Path::new(key);
    let legacy = absolute.is_absolute()
        && absolute
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("gesp"));
    let root_key = if legacy {
        key.to_owned()
    } else {
        source_rel(reg, source)?
    };
    run(reg, &root_key, None, false, |rel| {
        if legacy && rel == root_key {
            return Ok(absolute.to_owned());
        }
        if let Some(m) = &m {
            if m.is_mod_file(rel) {
                return m.resolve_rel(rel).ok_or("Некорректный мод-префаб".into());
            }
        }
        checked_index_path(root, rel).ok_or_else(|| format!("Недопустимый путь {rel}"))
    })
}
pub(crate) fn resolve_at(
    reg: &AssetRegistry,
    root: &Path,
    source: &GesRef,
) -> Result<ResolvedPrefab, String> {
    run_at(reg, root, source, None, false)
}
pub(crate) fn resolve_revision_at(
    reg: &AssetRegistry,
    root: &Path,
    source: &GesRef,
    bytes: &[u8],
) -> Result<ResolvedPrefab, String> {
    run_at(reg, root, source, Some(bytes), false)
}
pub(crate) fn index_at(
    reg: &AssetRegistry,
    root: &Path,
    source: &GesRef,
) -> Result<ResolvedPrefab, String> {
    run_at(reg, root, source, None, true)
}
fn run_at(
    reg: &AssetRegistry,
    root: &Path,
    source: &GesRef,
    revision: Option<&[u8]>,
    index: bool,
) -> Result<ResolvedPrefab, String> {
    run(reg, &source_rel(reg, source)?, revision, index, |rel| {
        checked_index_path(root, rel).ok_or_else(|| format!("Недопустимый путь {rel}"))
    })
}
fn run(
    reg: &AssetRegistry,
    root: &str,
    revision: Option<&[u8]>,
    index: bool,
    locate: impl Fn(&str) -> Result<PathBuf, String>,
) -> Result<ResolvedPrefab, String> {
    let root = root.to_owned();
    let mut g = Graph {
        reg,
        locate: &locate,
        revision: revision.map(|v| (root.as_str(), v)),
        stack: Vec::new(),
        sources: BTreeMap::new(),
        cache: HashMap::new(),
        work: 0,
        bytes: 0,
        index,
    };
    let template = g.load(&root)?;
    Ok(ResolvedPrefab {
        template,
        source_bytes: g.sources[&root].clone(),
        dependencies: g.sources,
    })
}
struct Graph<'a> {
    reg: &'a AssetRegistry,
    locate: &'a dyn Fn(&str) -> Result<PathBuf, String>,
    revision: Option<(&'a str, &'a [u8])>,
    stack: Vec<String>,
    sources: BTreeMap<String, Arc<[u8]>>,
    cache: HashMap<String, Arc<SceneData>>,
    work: usize,
    bytes: usize,
    index: bool,
}
impl Graph<'_> {
    fn charge(&mut self, n: usize) -> Result<(), String> {
        self.work = self.work.saturating_add(n);
        if self.work > MAX_EXPANDED_NODES {
            Err("Превышен бюджет раскрытия префаба".into())
        } else {
            Ok(())
        }
    }
    fn load(&mut self, rel: &str) -> Result<SceneData, String> {
        if self.stack.iter().any(|k| k == rel) {
            return Err(format!(
                "Цикл префабов: {} -> {rel}",
                self.stack.join(" -> ")
            ));
        }
        if let Some(template) = self.cache.get(rel).cloned() {
            self.charge(scene_len(&template))?;
            return Ok((*template).clone());
        }
        if self.stack.len() >= MAX_LINK_DEPTH || self.sources.len() >= MAX_DOCUMENTS {
            return Err(format!("Превышена глубина/размер графа префабов: {rel}"));
        }
        let path = (self.locate)(rel)?;
        let bytes: Arc<[u8]> = if let Some((_, data)) = self.revision.filter(|(r, _)| *r == rel) {
            Arc::from(data)
        } else {
            let size = std::fs::metadata(&path)
                .map_err(|e| format!("{rel}: {e}"))?
                .len();
            if size > (MAX_GRAPH_BYTES - self.bytes) as u64 {
                return Err(format!("Превышен бюджет файлов: {rel}"));
            }
            std::fs::read(&path)
                .map_err(|e| format!("{rel}: {e}"))?
                .into()
        };
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .filter(|n| *n <= MAX_GRAPH_BYTES)
            .ok_or("Превышен бюджет файлов префаба")?;
        self.sources.insert(rel.to_owned(), bytes.clone());
        self.stack.push(rel.to_owned());
        let mut doc: GesDocument = if self.index {
            serde_yaml_ng::from_slice(&bytes).map_err(|e| e.to_string())?
        } else {
            scene::gei::read_document_body(&path, &bytes)?
        };
        SceneData::validate_prefab_document_ids(&doc)?;
        let author = metadata(&bytes)?;
        let template = if let Some(variant) = author.prefab_variant {
            if !doc.nodes.is_empty()
                || !doc.scatter_fields.is_empty()
                || !doc.instance_files.is_empty()
            {
                return Err(format!("{rel}: вариант должен хранить изменения в prefab_variant.patches, не локальные nodes/GEI"));
            }
            let base = source_rel(self.reg, &variant.base)?;
            let mut s = self.load(&base)?;
            apply_checked_patches(&mut s, &variant.patches, self.reg)?;
            s.name = doc.scene.name;
            if let Some(packed) = author.scene.prefab_packed {
                s.prefab_packed = packed;
            }
            s
        } else {
            self.expand(&mut doc.nodes)?;
            SceneData::validate_prefab_document_ids(&doc)?;
            if self.index {
                doc.instance_files.clear();
            }
            SceneData::from_ges(doc, self.reg)?
        };
        self.stack.pop();
        self.charge(scene_len(&template))?;
        self.cache
            .insert(rel.to_owned(), Arc::new(template.clone()));
        Ok(template)
    }
    fn expand(&mut self, nodes: &mut [GesNode]) -> Result<(), String> {
        for node in nodes {
            self.charge(1)?;
            if node.kind == GesKind::Instance {
                let link = node
                    .instance
                    .take()
                    .ok_or_else(|| format!("Пустая ссылка вложенного префаба {}", node.id))?;
                let rel = source_rel(self.reg, &link.source)?;
                let mut child = self.load(&rel)?;
                apply_checked_patches(&mut child, &link.patches, self.reg)?;
                if !child.scatter_fields.is_empty()
                    || !child.cameras.is_empty()
                    || !child.post_volumes.is_empty()
                    || !child.reflection_probes.is_empty()
                    || !child.fog_volumes.is_empty()
                    || !child.instances.is_empty()
                    || !child.physics.joints.is_empty()
                    || !child.planar_material_bindings.is_empty()
                {
                    return Err(format!(
                        "{rel}: вложенный префаб содержит тип, не поддерживаемый спавном"
                    ));
                }
                let mut children = child.to_ges(Some(self.reg)).nodes;
                namespace(node.id, &mut children)?;
                node.kind = GesKind::Group;
                node.children = children;
            } else {
                self.expand(&mut node.children)?;
            }
        }
        Ok(())
    }
}
pub(crate) fn apply_checked_patches(
    s: &mut SceneData,
    patches: &[GesPatch],
    reg: &AssetRegistry,
) -> Result<(), String> {
    for p in patches {
        let id = match p {
            GesPatch::Set { node, .. } | GesPatch::Add { node, .. } | GesPatch::Remove { node } => {
                *node
            }
        };
        if s.node_kind(id).is_none() {
            return Err(format!("Ссылка переопределения на отсутствующий ID {id}"));
        }
        if let GesPatch::Set { node, prop, value } = p {
            s.set_entity_value_checked(*node, prop, value, reg)
                .ok_or_else(|| format!("Некорректное переопределение узла {node}: {prop}"))?;
        } else {
            s.apply_spawn_patches(std::slice::from_ref(p), reg)?;
        }
    }
    Ok(())
}

fn scene_len(s: &SceneData) -> usize {
    s.groups.len()
        + s.objects.len()
        + s.lights.len()
        + s.audio.len()
        + s.decals.len()
        + s.particles.len()
        + s.cameras.len()
        + s.post_volumes.len()
        + s.fog_volumes.len()
        + s.reflection_probes.len()
        + 1
}
fn namespace(holder: u64, nodes: &mut [GesNode]) -> Result<(), String> {
    let mut ids = HashMap::new();
    let mut occupied = HashSet::from([holder]);
    let mut stack: Vec<_> = nodes.iter().collect();
    while let Some(n) = stack.pop() {
        let id = derived_id(holder, n.id);
        if id == 0 || !occupied.insert(id) || ids.insert(n.id, id).is_some() {
            return Err(format!("Коллизия ID во вложенном префабе {holder}"));
        }
        stack.extend(&n.children);
    }
    let mut stack: Vec<_> = nodes.iter_mut().collect();
    while let Some(n) = stack.pop() {
        n.id = ids[&n.id];
        scene::remap_script_params(&mut n.script_params, &ids);
        if let Some(m) = &mut n.mesh {
            m.refl_probe_anchor = m
                .refl_probe_anchor
                .map(|id| ids.get(&id).copied().unwrap_or(id));
            m.gameplay = scene::remap_gameplay_entities(&m.gameplay, &ids);
        }
        if let Some(d) = &mut n.deformable {
            for a in &mut d.attachments {
                if let Some(id) = ids.get(&a.target_entity) {
                    a.target_entity = *id
                }
            }
        }
        stack.extend(&mut n.children);
    }
    Ok(())
}
