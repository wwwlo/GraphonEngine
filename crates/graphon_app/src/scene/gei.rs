//! Scene-owned authored placement. The YAML manifest is published last; its
//! extents are immutable, so a failed save, a copied scene, or Discard never
//! exposes another scene's painted edits. See docs/SCENE_INSTANCES_GEI.md.
use super::*;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::path::PathBuf;

mod legacy;
mod pack;
pub(crate) use pack::replace_checked;
mod paths;
pub(crate) use paths::valid_rel as valid_instance_path;

const GRASS: u32 = u32::MAX;
const RECORD: usize = 44;
const MAX_POINTS: usize = 8 * 1024 * 1024;
type MeshKey = (String, String); // canonical identity, proposed filename
type Batches = BTreeMap<MeshKey, Vec<u8>>;

pub(super) fn encode_fields(
    fields: &[SceneScatterField],
    reg: Option<&AssetRegistry>,
) -> Vec<GesSceneScatterField> {
    fields
        .iter()
        .map(|f| GesSceneScatterField {
            owner: super::convert::scatter_owner_node(&f.owner, reg, vec![], None),
            basis: f.basis,
            seed_id: f.seed_id,
        })
        .collect()
}

fn mesh_key(mesh: Option<&GesRef>) -> MeshKey {
    let path = mesh.map(|r| r.path.as_str()).unwrap_or("procedural:blade");
    let (source, part) = path.split_once('#').unwrap_or((path, ""));
    let stem = Path::new(source.strip_prefix("procedural:").unwrap_or(source))
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mesh");
    let label = if part.is_empty() {
        stem.to_owned()
    } else {
        format!("{stem}_{part}")
    };
    let id = mesh
        .filter(|r| r.uid != 0)
        .map(|r| format!("uid:{}#{part}", r.uid))
        .unwrap_or_else(|| path.replace('\\', "/").to_lowercase());
    (id, paths::safe_name(&label))
}

fn push_record(
    bytes: &mut Vec<u8>,
    field: u32,
    layer: u32,
    ordinal: usize,
    p: GesGrassPoint,
) -> Result<(), String> {
    let ordinal = u32::try_from(ordinal).map_err(|_| "слишком много точек GEI")?;
    for v in [field, layer, ordinal] {
        bytes.extend(v.to_le_bytes());
    }
    for v in p.pos.into_iter().chain(p.normal).chain([p.scale]) {
        if !v.is_finite() {
            return Err("неконечная координата/нормаль/масштаб GEI".into());
        }
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(p.variant.to_le_bytes());
    bytes.extend([0, 0]);
    Ok(())
}

fn partition(fields: &mut [GesSceneScatterField]) -> Result<Batches, String> {
    let mut batches = Batches::new();
    let mut total = 0usize;
    let mut seeds = HashSet::new();
    for (fi, f) in fields.iter_mut().enumerate() {
        if f.seed_id == 0 || !seeds.insert(f.seed_id) || !f.basis.iter().all(|n| n.is_finite()) {
            return Err("недопустимый seed или матрица поля расселения".into());
        }
        let fi = u32::try_from(fi).map_err(|_| "слишком много полей GEI")?;
        let m = f.owner.mesh.as_mut().ok_or("поле без описания")?;
        if let Some(grass) = m.grass.as_mut() {
            if !grass.points.is_empty() {
                total = total
                    .checked_add(grass.points.len())
                    .filter(|n| *n <= MAX_POINTS)
                    .ok_or("слишком много точек GEI")?;
                let dest = batches.entry(mesh_key(None)).or_default();
                for (i, p) in grass.points.drain(..).enumerate() {
                    push_record(dest, fi, GRASS, i, p)?;
                }
            }
        }
        if let Some(h) = m.scatter.as_mut() {
            for (li, l) in h.layers.iter_mut().enumerate() {
                if l.points.is_empty() {
                    continue;
                }
                let ty = h
                    .types
                    .get(l.type_index)
                    .ok_or("индекс типа расселения вне диапазона")?;
                let keys: Vec<_> = if ty.variants.is_empty() {
                    vec![mesh_key(ty.mesh.as_ref())]
                } else {
                    ty.variants
                        .iter()
                        .map(|v| mesh_key(v.mesh.as_ref()))
                        .collect()
                };
                total = total
                    .checked_add(l.points.len())
                    .filter(|n| *n <= MAX_POINTS)
                    .ok_or("слишком много точек GEI")?;
                let li = u32::try_from(li).map_err(|_| "слишком много слоёв GEI")?;
                for (i, p) in l.points.drain(..).enumerate() {
                    let k = keys
                        .get(p.variant as usize)
                        .ok_or("индекс варианта GEI вне палитры")?;
                    push_record(batches.entry(k.clone()).or_default(), fi, li, i, p)?;
                }
            }
        }
    }
    Ok(batches)
}

/// Dependency discovery only: read typed mesh/material and sidecar references
/// without paging any placements into RAM. Never use this for playing/saving.
pub(crate) fn index_document(
    src: &str,
    reg: &AssetRegistry,
) -> Result<(SceneData, Vec<GesInstanceFile>), String> {
    index_document_kind(src, reg, false)
}

/// A .gesp has stable template-local IDs. Apply the same pre-conversion
/// validation as the runtime before any normalization can hide duplicates.
pub(crate) fn index_document_kind(
    src: &str,
    reg: &AssetRegistry,
    prefab: bool,
) -> Result<(SceneData, Vec<GesInstanceFile>), String> {
    let mut doc: GesDocument = serde_yaml_ng::from_str(src).map_err(|e| e.to_string())?;
    if prefab {
        SceneData::validate_prefab_document_ids(&doc)?;
    }
    let refs = std::mem::take(&mut doc.instance_files);
    if refs.iter().any(|r| !paths::valid_rel(&r.path)) {
        return Err("небезопасный путь GEI".into());
    }
    Ok((SceneData::from_ges(doc, reg)?, refs))
}

/// Match a mounted on-disk input instead of accidentally creating CWD/scenes.
fn save_target(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_owned();
    }
    if let Some(resolved) = path.to_str().and_then(crate::asset_mounts::resolve_asset) {
        return resolved;
    }
    // New projects and the editor without mods conventionally use assets/scenes.
    if path.starts_with("scenes") && !path.exists() && Path::new("assets").is_dir() {
        return Path::new("assets").join(path);
    }
    path.to_owned()
}

/// Editor first-paint publication: only newly encountered mesh files are
/// created. Existing packs and the scene manifest are intentionally untouched.
pub fn stage_first_paint(
    path: &str,
    fields: &[SceneScatterField],
    assets: &AssetRegistry,
) -> Result<(), String> {
    if path.is_empty() {
        return Ok(());
    }
    let mut fields = encode_fields(fields, Some(assets));
    persist(&save_target(Path::new(path)), &mut fields, true)?;
    Ok(())
}

fn persist(
    path: &Path,
    fields: &mut [GesSceneScatterField],
    stage: bool,
) -> Result<Vec<GesInstanceFile>, String> {
    let batches = partition(fields)?;
    if batches.is_empty() {
        return Ok(vec![]);
    }
    let (root, dir) = paths::claim_scene_directory(path)?;
    let mut refs = Vec::new();
    for ((id, label), bytes) in batches {
        let (file, rel, key) = paths::mesh_file(&root, &dir, &id, &label)?;
        if let Some(mut reference) = pack::publish(&file, key, &bytes, stage)? {
            reference.path = rel;
            refs.push(reference);
        }
    }
    Ok(refs)
}

pub(super) fn write_document(path: &Path, mut doc: GesDocument) -> Result<(), String> {
    let target = save_target(path);
    let path = &target;
    if path.file_name().is_none() {
        return Err("сцене нужно имя файла".into());
    }
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("ges"))
    {
        legacy::detach(&mut doc)?;
    }
    doc.instance_files = persist(path, &mut doc.scatter_fields, false)?;
    let body = serde_yaml_ng::to_string(&doc).map_err(|e| format!("сериализация GES: {e}"))?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    pack::replace_atomic(path, body.as_bytes())
}

fn layer_mut(
    fields: &mut [GesSceneScatterField],
    fi: u32,
    li: u32,
) -> Option<&mut Vec<GesGrassPoint>> {
    let m = fields.get_mut(fi as usize)?.owner.mesh.as_mut()?;
    if li == GRASS {
        return Some(&mut m.grass.as_mut()?.points);
    }
    Some(&mut m.scatter.as_mut()?.layers.get_mut(li as usize)?.points)
}

pub(super) fn read_document(path: &Path) -> Result<GesDocument, String> {
    let body = fs::read_to_string(path).map_err(|e| format!("чтение {}: {e}", path.display()))?;
    read_document_body(path, body.as_bytes())
}

/// Decode the exact revision used by prefab edit history, including optional GEI extents.
pub(crate) fn read_document_body(path: &Path, body: &[u8]) -> Result<GesDocument, String> {
    let mut doc: GesDocument =
        serde_yaml_ng::from_slice(body).map_err(|e| format!("разбор {}: {e}", path.display()))?;
    if doc.instance_files.is_empty() {
        return Ok(doc);
    }
    let root = paths::asset_root(path)?;
    let mut records: BTreeMap<(u32, u32), Vec<(u32, GesGrassPoint)>> = BTreeMap::new();
    let mut count = 0usize;
    let mut paths_seen = HashSet::new();
    for r in std::mem::take(&mut doc.instance_files) {
        count = count
            .checked_add(r.count as usize)
            .filter(|n| *n <= MAX_POINTS)
            .ok_or("слишком много точек GEI")?;
        if r.count == 0 || !paths_seen.insert(r.path.to_lowercase()) {
            return Err("пустая или повторная ссылка GEI".into());
        }
        let file = paths::checked_file(&root, &r.path)?;
        let bytes = pack::read(&file, &r)?;
        for b in bytes.chunks_exact(RECORD) {
            let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let float = |i| f32::from_bits(word(i));
            let (field, layer, ordinal) = (word(0), word(4), word(8));
            let p = GesGrassPoint {
                pos: [float(12), float(16), float(20)],
                normal: [float(24), float(28), float(32)],
                scale: float(36),
                variant: u16::from_le_bytes([b[40], b[41]]),
            };
            if b[42..] != [0, 0]
                || !p
                    .pos
                    .into_iter()
                    .chain(p.normal)
                    .chain([p.scale])
                    .all(f32::is_finite)
            {
                return Err("недопустимая запись GEI".into());
            }
            let m = doc
                .scatter_fields
                .get(field as usize)
                .and_then(|f| f.owner.mesh.as_ref())
                .ok_or("GEI: неизвестное поле")?;
            if layer == GRASS {
                if m.grass.is_none() {
                    return Err("GEI: отсутствует поле травы".into());
                }
            } else {
                let t = m
                    .scatter
                    .as_ref()
                    .and_then(|h| {
                        h.layers
                            .get(layer as usize)
                            .and_then(|l| h.types.get(l.type_index))
                    })
                    .ok_or("GEI: неизвестный слой/тип")?;
                if p.variant as usize >= t.variants.len().max(1) {
                    return Err("GEI: неизвестный вариант".into());
                }
            }
            records
                .entry((field, layer))
                .or_default()
                .push((ordinal, p));
        }
    }
    for ((fi, li), mut points) in records {
        let out = layer_mut(&mut doc.scatter_fields, fi, li).ok_or("GEI: отсутствует слой")?;
        if !out.is_empty() {
            return Err("GEI: точки одновременно в GES и GEI".into());
        }
        points.sort_unstable_by_key(|(i, _)| *i);
        for (i, (ord, p)) in points.into_iter().enumerate() {
            if i != ord as usize {
                return Err("GEI: разрыв или повтор индекса точки".into());
            }
            out.push(p);
        }
    }
    Ok(doc)
}

#[cfg(test)]
mod tests;
