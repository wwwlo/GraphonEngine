//! Runtime-конверсия glTF/GLB → `.gem`/`.gesk` (этап 16b) — зеркало
//! [`crate::blend`]: source-файл остаётся истиной, в `.runtimes` рядом
//! лежат нативные `.gem` (по одному на меш) и общие `.gesk` (по скелету).
//! Загрузка идёт из `.gem` — без парсинга glTF при каждом старте.
//!
//! Свежесть — как у runtime-GLB: отпечаток source (mtime/размер fast-path
//! + `runtime.hash` в `.meta`). Один `.gem` = один меш; имя файла =
//! uid source + fnv1a имени меша, поэтому переименование source набор
//! не ломает, а многомешевые файлы разводятся по именам.

use std::path::{Path, PathBuf};

use graphon_render::gem;
use graphon_render::mesh::{CpuMesh, SkinAsset};

use crate::asset_ids::{self, MetaKind};

/// Папка runtime-файлов source: `.runtimes/<2 hex uid>/` — группировка по
/// префиксу uid, чтобы папки не разрастались (как у runtime-GLB).
fn runtime_dir(source: &Path, uid: u64) -> PathBuf {
    source
        .parent()
        .unwrap_or(Path::new("."))
        .join(asset_ids::RUNTIMES_DIR)
        .join(format!("{:02x}", (uid >> 56) as u8))
}

/// Runtime-.gem меша: `<uid:016x>_<fnv1a имени:016x>.gem`.
fn runtime_gem_path(source: &Path, uid: u64, mesh_name: &str) -> PathBuf {
    runtime_dir(source, uid).join(format!(
        "{uid:016x}_{:016x}.gem",
        asset_ids::fnv1a(mesh_name.as_bytes())
    ))
}

/// Общий .gesk скелета: `<uid:016x>_<fnv1a имени скелета:016x>.gesk`.
fn runtime_gesk_path(source: &Path, uid: u64, skeleton_name: &str) -> PathBuf {
    runtime_dir(source, uid).join(format!(
        "{uid:016x}_{:016x}.gesk",
        asset_ids::fnv1a(skeleton_name.as_bytes())
    ))
}

/// Свежий runtime-.gem меша, если есть. Только чтение; свежесть = mtime и
/// размер source совпадают с записанными И `runtime.hash` совпадает с
/// отпечатком контента (тот же протокол, что у fresh_runtime_glb).
fn fresh_gem_path(source: &Path, mesh_name: &str) -> Option<PathBuf> {
    let meta = asset_ids::read_meta(source)?;
    let gem = runtime_gem_path(source, meta.uid, mesh_name);
    let (hash, size, mtime) = (meta.hash?, meta.size?, meta.mtime?);
    let (cur_size, cur_mtime) = asset_ids::size_mtime(source)?;
    if cur_size != size || cur_mtime != mtime {
        return None;
    }
    (gem.is_file() && meta.runtime_hash == Some(hash)).then_some(gem)
}

/// Полная загрузка `.gem`: геометрия + скин со скелетом из sibling `.gesk`.
/// Путь скелета из header'а резолвится относительно папки `.gem`-файла.
pub fn load_gem_full(path: &Path) -> Result<(CpuMesh, Option<SkinAsset>), String> {
    let mesh = graphon_render::gem::read_mesh(path)?;
    let skin = match mesh.skin {
        None => None,
        Some(parts) => {
            let gesk = if Path::new(&parts.skeleton_path).is_absolute() {
                PathBuf::from(&parts.skeleton_path)
            } else {
                path.parent()
                    .unwrap_or(Path::new("."))
                    .join(&parts.skeleton_path)
            };
            let (skeleton, clips) = graphon_render::gem::read_skeleton(&gesk).map_err(|e| {
                format!(".gem {}: скелет {}: {e}", path.display(), gesk.display())
            })?;
            Some(SkinAsset {
                joints: parts.joints,
                weights: parts.weights,
                skeleton: std::sync::Arc::new(skeleton),
                clips: std::sync::Arc::new(clips),
            })
        }
    };
    Ok((mesh.cpu, skin))
}

/// Конвертирует ВСЕ меши glTF-файла в `.gem` (+ `.gesk` на скелет) и
/// возвращает (имя, геометрия, скин) меша `want` (None — первый).
/// Отпечаток source пишется в `.meta` после успешной записи всех файлов.
fn convert_all(
    meta_source: &Path,
    gltf_path: &Path,
    want: Option<&str>,
) -> Result<(CpuMesh, Option<SkinAsset>), String> {
    let names = crate::content_browser::read_mesh_names(gltf_path);
    if names.is_empty() {
        return Err(format!("gem: {} — мешей нет или файл не читается", gltf_path.display()));
    }
    let want_name = want.map(str::to_string).unwrap_or_else(|| names[0].clone());
    let refreshed = asset_ids::refresh_meta(meta_source, MetaKind::Mesh)
        .ok_or_else(|| format!("gem: {} — .meta недоступен", meta_source.display()))?;
    let uid = refreshed.record.uid;
    let dir = runtime_dir(meta_source, uid);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("gem {}: папка runtime: {e}", dir.display()))?;

    let mut written_skeletons: Vec<String> = Vec::new();
    let mut result: Option<(CpuMesh, Option<SkinAsset>)> = None;
    for name in &names {
        // Скин-путь с фолбэком на статичный — как в диспетчере загрузки.
        let loaded = match crate::gltf::load_gltf_skin(
            gltf_path.to_str().unwrap_or_default(),
            Some(name),
        ) {
            Ok((cpu, skin)) => Some((cpu, Some(skin))),
            Err(_) => crate::gltf::load_gltf_mesh(
                gltf_path.to_str().unwrap_or_default(),
                Some(name),
            )
            .ok()
            .map(|cpu| (cpu, None)),
        };
        let Some((cpu, skin)) = loaded else { continue };
        let mut skeleton_path = String::new();
        if let Some(skin) = &skin {
            let skel_name = if skin.skeleton.name.is_empty() {
                "skeleton".to_string()
            } else {
                skin.skeleton.name.clone()
            };
            // Один скелет (по имени) — один файл: меши рига шарят .gesk.
            if !written_skeletons.contains(&skel_name) {
                gem::write_skeleton(
                    &runtime_gesk_path(meta_source, uid, &skel_name),
                    &skin.skeleton,
                    &skin.clips,
                )?;
                written_skeletons.push(skel_name.clone());
            }
            skeleton_path = runtime_gesk_path(meta_source, uid, &skel_name)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
        }
        let skin_src = skin.as_ref().map(|s| gem::GemSkinSource {
            joints: &s.joints,
            weights: &s.weights,
            skeleton_uid: 0,
            skeleton_path: skeleton_path.clone(),
        });
        gem::write_mesh(
            &runtime_gem_path(meta_source, uid, name),
            name,
            &cpu,
            skin_src.as_ref(),
        )?;
        if *name == want_name {
            result = Some((cpu, skin));
        }
    }

    if !asset_ids::set_runtime_hash(meta_source, refreshed.record.hash.unwrap_or_default()) {
        log::warn!(
            "gem: {} — .meta не обновлён, конверсия повторится",
            meta_source.display()
        );
    }
    log::info!("gem: {} → {} мешей в .runtimes", gltf_path.display(), names.len());
    result.ok_or_else(|| format!("gem: {} — меш «{want_name}» не сконвертирован", gltf_path.display()))
}

/// Загрузка меша glTF/GLB через runtime-.gem: свежий — читается напрямую,
/// устаревший/битый — конверсия всех мешей файла (glTF парсится заново).
pub fn load_via_gem(
    meta_source: &Path,
    gltf_path: &Path,
    want: Option<&str>,
) -> Result<(CpuMesh, Option<SkinAsset>), String> {
    let started = std::time::Instant::now();
    // Имя первого меша известно только из файла (synthetic mesh_N — тоже
    // по порядку), поэтому want = None требует дешёвого JSON-парса имён.
    let name = match want {
        Some(n) => n.to_string(),
        None => crate::content_browser::read_mesh_names(gltf_path)
            .into_iter()
            .next()
            .ok_or_else(|| format!("gem: {} — мешей нет", gltf_path.display()))?,
    };
    if let Some(gem_path) = fresh_gem_path(meta_source, &name) {
        match load_gem_full(&gem_path) {
            Ok(found) => {
                log::debug!(
                    "gem ← {}: {:.1?}",
                    gem_path.display(),
                    started.elapsed()
                );
                return Ok(found);
            }
            // Битый/неполный .gem — не ошибка загрузки, а повод переконвертировать.
            Err(err) => {
                log::warn!("gem: {} битый ({err}) — переконвертирую", gem_path.display())
            }
        }
    }
    convert_all(meta_source, gltf_path, Some(&name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Корень репозитория (CWD тестов = crates/graphon_app).
    fn repo_path(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(rel)
    }

    /// Конверсия + повторная загрузка: первый проход пишет .gem/.gesk и
    /// отпечаток, второй читает из .gem (Blender/gltf-парс не нужен).
    #[test]
    fn fox_load_via_gem_round_trip() {
        let source = repo_path("assets/meshes/fox.glb");
        if !source.is_file() {
            return;
        }
        // Эталон — прямой glTF-импорт.
        let (cpu_ref, skin_ref) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();

        let (cpu, skin) = load_via_gem(&source, &source, Some("fox1")).expect("конверсия");
        assert_eq!(cpu.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(cpu.indices, cpu_ref.indices);
        let skin = skin.expect("скин в runtime-.gem");
        assert_eq!(skin.skeleton.num_joints(), skin_ref.skeleton.num_joints());
        assert_eq!(skin.clips.len(), skin_ref.clips.len());

        // Свежий gem больше не конвертирует: файл читается напрямую.
        let gem_path = fresh_gem_path(&source, "fox1").expect("gem свежий после конверсии");
        assert!(gem_path.is_file());
        let (cpu2, skin2) = load_gem_full(&gem_path).expect("gem читается");
        assert_eq!(cpu2.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(skin2.expect("скин").clips.len(), 3);

        // Диспетчер world.rs даёт тот же контент по обычной ссылке.
        let r#ref = format!("file:{}#fox1", source.display());
        let (name, cpu3, skin3) =
            crate::world::load_file_mesh_full(&r#ref).expect("диспетчер");
        assert_eq!(name, r#ref);
        assert_eq!(cpu3.indices, cpu_ref.indices);
        assert_eq!(skin3.expect("скин").skeleton.num_joints(), 24);
    }

    /// Статичный glTF тоже идёт через .gem (без .gesk — скина нет).
    #[test]
    fn crystal_load_via_gem_static() {
        let source = repo_path("assets/meshes/crystal.gltf");
        if !source.is_file() {
            return;
        }
        let (cpu, skin) = load_via_gem(&source, &source, None).expect("конверсия");
        assert!(skin.is_none(), "у кристалла нет скина");
        let cpu_ref = crate::gltf::load_gltf_mesh(source.to_str().unwrap(), None).unwrap();
        assert_eq!(cpu.indices, cpu_ref.indices);
        assert!(fresh_gem_path(&source, "Crystal").is_some());
    }

    /// Отсутствующий source — внятная ошибка, а не паника.
    #[test]
    fn missing_source_is_error() {
        let err = load_via_gem(Path::new("нет_такого.gltf"), Path::new("нет_такого.gltf"), None)
            .unwrap_err();
        assert!(err.contains("мешей нет"), "{err}");
    }
}
