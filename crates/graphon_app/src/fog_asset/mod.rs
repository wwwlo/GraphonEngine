//! Baked fog storage and player packaging. Editor source blobs are immutable;
//! undo or a failed rebake cannot destroy a previously referenced version.
mod codec;
mod jobs;
use crate::asset_ids::{self, AssetRegistry, MetaKind};
use crate::scene::{FogBakeFormat, FogMediumMode, SceneData};
use crate::world::World;
use graphon_render::snapshot::{FogFieldFormat, FogFieldSnapshot};
pub(crate) use jobs::{FogBakeJobs, FogBakeStatus};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

fn render_format(f: FogBakeFormat) -> FogFieldFormat {
    match f {
        FogBakeFormat::R8Unorm => FogFieldFormat::R8Unorm,
        FogBakeFormat::R16Float => FogFieldFormat::R16Float,
    }
}
fn runtime_rel(uid: u64) -> String {
    format!(".runtimes/fog/{uid:016x}.gefog")
}
fn source_rel(reg: &AssetRegistry, uid: u64) -> Result<String, String> {
    reg.path_of(uid)
        .and_then(crate::asset_mounts::normalize_rel)
        .filter(|p| p.to_ascii_lowercase().ends_with(".gefog") && !p.starts_with(".runtimes/"))
        .ok_or_else(|| format!("fog UID {uid} is missing or not a density asset"))
}
fn load_disk(path: &Path, uid: u64, rev: u64) -> Result<FogFieldSnapshot, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let n = f.metadata().map_err(|e| e.to_string())?.len();
    codec::read_field(&mut f, n, uid, rev)
}
fn load_registered(
    root: &Path,
    reg: &AssetRegistry,
    uid: u64,
    rev: u64,
    mounted: bool,
) -> Result<FogFieldSnapshot, String> {
    let src = source_rel(reg, uid)?;
    let rel = if reg.packaged_uid_of(&src) == Some(uid) {
        runtime_rel(uid)
    } else {
        src
    };
    let path = if mounted {
        crate::asset_mounts::resolve_rel(&rel)
    } else {
        None
    }
    .unwrap_or_else(|| root.join(rel));
    load_disk(&path, uid, rev)
}

/// Run once during scene installation, never during frame extraction. One invalid asset
/// suppresses only that field. Mounted player never creates a source, sidecar or directory.
pub(crate) fn load_world_fields(w: &mut World, reg: &AssetRegistry) {
    let mut cache = std::collections::HashMap::new();
    for n in &mut w.fog_volume_nodes {
        let cfg = &n.medium.bake;
        if cfg.baked_uid == 0 {
            n.field = None;
            continue;
        }
        let loaded = cache
            .entry((cfg.baked_uid, cfg.baked_fingerprint))
            .or_insert_with(|| {
                load_registered(
                    Path::new(asset_ids::ASSETS_ROOT),
                    reg,
                    cfg.baked_uid,
                    cfg.baked_fingerprint,
                    true,
                )
            });
        match loaded {
            Ok(f) => n.field = Some(f.clone()), // Even when authored resolution changes, retain the previous good field in editor.
            Err(e) => {
                n.field = None;
                log::warn!(
                    "fog field skipped: node {} ({}), UID {}: {}",
                    n.name,
                    n.id,
                    cfg.baked_uid,
                    e
                );
            }
        }
    }
}

pub(crate) fn collect_fields(
    root: &Path,
    scene_rel: &str,
    reg: &AssetRegistry,
) -> Result<Vec<crate::build::collect::BuildEntry>, String> {
    use crate::build::collect::BuildEntry;
    let scene = SceneData::load(
        root.join(scene_rel).to_str().ok_or("invalid scene path")?,
        reg,
    )?;
    let mut entries = Vec::new();
    let mut world = None;
    let mut budget = FieldBudget::default();
    for n in &scene.fog_volumes {
        let required = scene.fog.local_enabled && n.medium.mode == FogMediumMode::BakedVolume;
        let detail = |e: String| {
            format!(
                "scene {scene_rel}, Baked Volume «{}» ({}): {e}",
                n.name, n.id
            )
        };
        let b = &n.medium.bake;
        if !required && b.baked_uid == 0 {
            continue;
        }
        let load = (|| {
            let rel = source_rel(reg, b.baked_uid)?;
            let src = root.join(&rel);
            let f = load_disk(&src, b.baked_uid, b.baked_fingerprint)?;
            if required {
                if let Err(e) = budget.add(f.uid, f.revision, f.data.len()) {
                    log::warn!("{}", detail(e));
                }
                if f.size != b.resolution || f.format != render_format(b.format) {
                    return Err("stale field dimensions/format".into());
                }
                let w = world.get_or_insert_with(|| World::from_scene_in(&scene, reg));
                let input = crate::fog_bake::capture(w, n.id)?;
                if crate::fog_bake::fingerprint(&input) != b.baked_fingerprint {
                    return Err(
                        "stale geometry, transform, tags or bake rules; rebake before packaging"
                            .into(),
                    );
                }
            }
            Ok((rel, src))
        })();
        match load {
            Ok((rel, src)) => {
                entries.push(BuildEntry {
                    src: src.clone(),
                    dst: runtime_rel(b.baked_uid),
                });
                entries.push(BuildEntry {
                    src: asset_ids::meta_path_of(&src),
                    dst: format!("{rel}.meta"),
                });
            }
            Err(e) if required => return Err(detail(e)),
            Err(e) => log::warn!("{}", detail(e)),
        }
    }
    Ok(entries)
}

#[derive(Default)]
struct FieldBudget {
    unique: std::collections::HashSet<(u64, u64)>,
    bytes: usize,
}
impl FieldBudget {
    fn add(&mut self, uid: u64, rev: u64, len: usize) -> Result<(), String> {
        use graphon_render::resources::fog_media::{FIELD_SLOTS, TOTAL_BYTES};
        if self.unique.insert((uid, rev)) {
            self.bytes = self.bytes.checked_add(len).ok_or("fog budget overflow")?;
            if self.unique.len() > FIELD_SLOTS || self.bytes > TOTAL_BYTES {
                return Err(format!("Fog GPU residency budget exceeded: {} fields / {} bytes; limit {} fields / {} bytes",self.unique.len(),self.bytes,FIELD_SLOTS,TOTAL_BYTES));
            }
        }
        Ok(())
    }
}
fn check_bake_budget(
    w: &World,
    id: u64,
    size: [u32; 3],
    format: FogFieldFormat,
) -> Result<(), String> {
    let mut budget = FieldBudget::default();
    for n in w
        .fog_volume_nodes
        .iter()
        .filter(|n| n.id != id && n.medium.mode == FogMediumMode::BakedVolume)
    {
        if let Some(f) = &n.field {
            let _ = budget.add(f.uid, f.revision, f.data.len());
        }
    }
    // A freshly published immutable asset always has a new UID.
    let len = codec::payload_len(size, format)?;
    if let Err(e) = budget.add(0, 0, len) {
        log::warn!("fog node {id}: {e}; renderer may skip excess media");
    }
    Ok(())
}
/// Staged files carry no discoverable asset extension and are removed on cancellation,
/// stale results, channel disconnect and scene close.
struct Staged {
    path: PathBuf,
    rel: String,
    field: FogFieldSnapshot,
}
impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl Staged {
    fn new(root: &Path, field: FogFieldSnapshot) -> Result<Self, String> {
        let dir = root.join("fog/generated");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let key = asset_ids::new_uid();
        let path = dir.join(format!(".{key:016x}.pending"));
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| e.to_string())?;
        let out = Self {
            path,
            rel: format!("fog/generated/{key:016x}.gefog"),
            field,
        };
        let mut writer = BufWriter::new(file);
        codec::write_field(&mut writer, &out.field)?;
        writer
            .flush()
            .and_then(|_| writer.get_ref().sync_all())
            .map_err(|e| e.to_string())?;
        Ok(out)
    }
    fn publish(
        self,
        root: &Path,
        registry: &mut AssetRegistry,
    ) -> Result<FogFieldSnapshot, String> {
        let dst = root.join(&self.rel);
        // Same-volume link is a single, no-replace namespace operation; old files
        // remain available to undo, shared references and interrupted writes.
        fs::hard_link(&self.path, &dst).map_err(|e| format!("publish {}: {e}", dst.display()))?;
        let uid = asset_ids::ensure_uid(&dst, MetaKind::FogDensityField);
        if let Some(uid) = uid.filter(|uid| registry.register_generated(*uid, &self.rel)) {
            let mut field = self.field.clone();
            field.uid = uid;
            return Ok(field);
        }
        let _ = fs::remove_file(asset_ids::meta_path_of(&dst));
        let _ = fs::remove_file(&dst);
        Err("could not register fog field UID".into())
    }
}
#[cfg(test)]
mod tests;
