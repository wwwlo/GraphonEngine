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
use graphon_render::mesh::{CpuMesh, LoadedMesh, SkinAsset};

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
/// размер source совпадают с записанными, `runtime.hash` совпадает с
/// отпечатком контента, отпечаток настроек импорта — с текущими (18a),
/// версия gem-конвертера — текущая (BL1) И отпечаток source-GLB — текущий
/// (BL2: перегенерация GLB новым скриптом устаревает .gem, снятый со
/// старого, хотя хэш .blend не менялся).
pub(crate) fn fresh_gem_path(source: &Path, gltf_path: &Path, mesh_name: &str) -> Option<PathBuf> {
    let meta = asset_ids::read_meta(source)?;
    let gem = runtime_gem_path(source, meta.uid, mesh_name);
    let (hash, size, mtime) = (meta.hash?, meta.size?, meta.mtime?);
    let (cur_size, cur_mtime) = asset_ids::size_mtime(source)?;
    // П2: mtime/размер — быстрый путь; разъехались (копирование, git,
    // откат часов) — верим хэшу: контент тот же, конверсия не устарела.
    let content_ok = (cur_size == size && cur_mtime == mtime)
        || asset_ids::content_hash(source) == Some(hash);
    // Отпечаток source-GLB (BL2): для чистого glTF/GLB GLB-слой и есть
    // source — контентная проверка выше её покрывает; для .blend GLB —
    // отдельный файл, честно сверяем отпечаток (перегенерация = новый mtime).
    let glb_fresh = if source == gltf_path {
        content_ok
    } else {
        match meta.runtime_glb {
            Some(fp) => asset_ids::file_fingerprint(gltf_path) == Some(fp),
            None => false,
        }
    };
    let settings = meta.settings.clone().unwrap_or_default();
    (gem.is_file()
        && content_ok
        && glb_fresh
        && meta.runtime_fresh(&settings)
        && meta.runtime_hash == Some(hash))
    .then_some(gem)
}

/// Полная загрузка `.gem`: геометрия + скин (скелет из sibling `.gesk`) +
/// морфы + запечённый BVH. Путь скелета из header'а резолвится относительно
/// папки `.gem`-файла.
pub fn load_gem_full(path: &Path) -> Result<LoadedMesh, String> {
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
            let (skeleton, clips, modifiers, blend_spaces) =
                graphon_render::gem::read_skeleton_full(&gesk).map_err(|e| {
                    format!(".gem {}: скелет {}: {e}", path.display(), gesk.display())
                })?;
            Some(SkinAsset {
                joints: parts.joints,
                weights: parts.weights,
                skeleton: std::sync::Arc::new(skeleton),
                clips: std::sync::Arc::new(clips),
                modifiers,
                blend_spaces,
            })
        }
    };
    Ok(LoadedMesh {
        cpu: mesh.cpu,
        skin,
        morphs: mesh.morphs.map(std::sync::Arc::new),
        bvh: mesh.bvh,
        surfaces: mesh.surfaces,
        lods: mesh
            .lods
            .into_iter()
            .map(|l| graphon_render::mesh::MeshLod {
                cpu: CpuMesh { vertices: l.vertices, indices: l.indices },
                surfaces: l.surfaces,
            })
            .collect(),
        cols: mesh.cols,
    })
}

/// События и поз-модификаторы из sidecar `<stem>.anim.yaml` рядом с
/// ИСТОЧНИКОМ (этапы 31b/32a). Формат:
///
/// ```yaml
/// clips:
///   Run:
///     - { name: шаг, t: 0.25, t_end: 0.4, custom: footstep.wav }
/// aim:
///   chain: [Spine2, Spine1]
///   forward: [1, 0, 0]        # ось «взгляда» последнего джойнта (дефолт -Z)
/// look:
///   chain: [Neck, Head]
/// ```
///
/// Sidecar переживает реимпорты (конверсия его не трогает); события вшиваются
/// в .gesk блоком EVNT, модификаторы — блоком MODS, флаги root_motion —
/// блоком RMOT. Имена джойнтов цепочек
/// резолвятся по скелету (не найдено — warn, модификатор пропущен). Файла
/// нет — no-op; битый yaml — warn и no-op (конверсия не срывается).
pub(crate) fn apply_event_sidecar(
    source: &Path,
    skeleton: &graphon_render::anim::Skeleton,
    clips: &mut [graphon_render::anim::Clip],
) -> Vec<graphon_render::pose_mod::PoseModifier> {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct SidecarEvent {
        name: String,
        t: f32,
        t_end: Option<f32>,
        #[serde(default)]
        custom: String,
    }
    #[derive(Deserialize)]
    struct SidecarAim {
        chain: Vec<String>,
        forward: Option<[f32; 3]>,
        fade_in: Option<f32>,
        fade_out: Option<f32>,
        max_rad_s: Option<f32>,
    }
    #[derive(Deserialize)]
    struct SidecarIk {
        chain: Vec<String>,
        pole: Option<[f32; 3]>,
        fade_in: Option<f32>,
        fade_out: Option<f32>,
    }
    #[derive(Deserialize)]
    struct SidecarFeet {
        chain: Vec<String>,
        contact: String,
        floor_offset: Option<f32>,
        fade_in: Option<f32>,
        fade_out: Option<f32>,
    }
    #[derive(Deserialize)]
    struct Sidecar {
        #[serde(default)]
        clips: std::collections::BTreeMap<String, Vec<SidecarEvent>>,
        #[serde(default)]
        aim: Option<SidecarAim>,
        #[serde(default)]
        look: Option<SidecarAim>,
        #[serde(default)]
        ik: Vec<SidecarIk>,
        #[serde(default)]
        feet_lock: Vec<SidecarFeet>,
        /// Root motion (32c): имена клипов, чья дельта корня двигает
        /// сущность.
        #[serde(default)]
        root_motion: Vec<String>,
    }

    let sidecar_path = source.with_extension("anim.yaml");
    let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
        return Vec::new();
    };
    let parsed: Sidecar = match serde_yaml_ng::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            log::warn!("gem: {} — sidecar событий не прочитан: {e}", sidecar_path.display());
            return Vec::new();
        }
    };
    let mut applied = 0usize;
    for clip in clips.iter_mut() {
        if let Some(events) = parsed.clips.get(&clip.name) {
            clip.events = events
                .iter()
                .map(|e| graphon_render::anim::AnimEvent {
                    name: e.name.clone(),
                    t: e.t,
                    t_end: e.t_end.unwrap_or(e.t).max(e.t),
                    custom: e.custom.clone(),
                })
                .collect();
            applied += clip.events.len();
        }
        // Root motion (32c): флаг клипа из списка имён.
        if parsed.root_motion.iter().any(|n| n == &clip.name) {
            clip.root_motion = true;
        }
    }
    if applied > 0 {
        log::info!("gem: {} — {applied} событий в клипы", sidecar_path.display());
    }

    // Цепочки aim/look/ik/feet_lock: имена → индексы джойнтов скелета.
    let resolve_chain = |names: &[String]| -> Vec<u16> {
        names
            .iter()
            .filter_map(|name| match skeleton.joint_index_of(name) {
                Some(i) => Some(i as u16),
                None => {
                    log::warn!(
                        "gem: {} — джойнт «{name}» не найден в скелете «{}»",
                        sidecar_path.display(),
                        skeleton.name
                    );
                    None
                }
            })
            .collect()
    };
    let mut modifiers = Vec::new();
    for (section, aim) in [("aim", parsed.aim), ("look", parsed.look)] {
        let Some(aim) = aim else { continue };
        let chain = resolve_chain(&aim.chain);
        if chain.is_empty() {
            continue;
        }
        let forward = aim
            .forward
            .map(glam::Vec3::from_array)
            .unwrap_or(glam::Vec3::NEG_Z);
        let mut m = graphon_render::pose_mod::AimModifier::new(chain, forward);
        if let Some(v) = aim.fade_in {
            m.fade_in_speed = v;
        }
        if let Some(v) = aim.fade_out {
            m.fade_out_speed = v;
        }
        if let Some(v) = aim.max_rad_s {
            m.max_radians_per_sec = v;
        }
        let kind = if section == "aim" {
            graphon_render::pose_mod::PoseModifier::Aim(m)
        } else {
            graphon_render::pose_mod::PoseModifier::Look(m)
        };
        modifiers.push(kind);
    }
    // Two-bone IK (32b): цель — скрипты (SetIkTarget), полюс — авторский.
    for ik in &parsed.ik {
        let chain = resolve_chain(&ik.chain);
        if chain.is_empty() {
            continue;
        }
        let mut m = graphon_render::pose_mod::TwoBoneIkModifier::new(chain);
        if let Some(p) = ik.pole {
            m.pole_world = Some(glam::Vec3::from_array(p));
        }
        if let Some(v) = ik.fade_in {
            m.fade_in_speed = v;
        }
        if let Some(v) = ik.fade_out {
            m.fade_out_speed = v;
        }
        modifiers.push(graphon_render::pose_mod::PoseModifier::TwoBoneIk(m));
    }
    // FeetLock (32b): окно контакта — событие `contact` клипа.
    for feet in &parsed.feet_lock {
        let chain = resolve_chain(&feet.chain);
        if chain.is_empty() {
            continue;
        }
        let mut m =
            graphon_render::pose_mod::FeetLockModifier::new(chain, feet.contact.clone());
        if let Some(v) = feet.floor_offset {
            m.floor_offset = v;
        }
        if let Some(v) = feet.fade_in {
            m.fade_in_speed = v;
        }
        if let Some(v) = feet.fade_out {
            m.fade_out_speed = v;
        }
        modifiers.push(graphon_render::pose_mod::PoseModifier::FeetLock(m));
    }
    modifiers
}

/// Редукция ключей записи (32e): GRAPHON_GESK_RESAMPLE=<Гц> переразмечает
/// каналы клипов на равномерную сетку (ротации затем октэдрально SNORM16).
/// Не задана — клипы как есть.
fn gesk_resample_hz() -> Option<f32> {
    std::env::var("GRAPHON_GESK_RESAMPLE")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|hz| *hz > 0.0)
}

/// Клипы для записи .gesk: с редукцией, если задана env-опция.
fn clips_for_write(clips: &[graphon_render::anim::Clip]) -> Vec<graphon_render::anim::Clip> {
    match gesk_resample_hz() {
        Some(hz) => {
            let reduced: Vec<_> = clips.iter().map(|c| c.resampled(hz)).collect();
            let before: usize = clips.iter().map(|c| c.channels.iter().map(|ch| ch.times.len()).sum::<usize>()).sum();
            let after: usize = reduced.iter().map(|c| c.channels.iter().map(|ch| ch.times.len()).sum::<usize>()).sum();
            log::info!("gem: редукция ключей {hz} Гц — {before} → {after} ключей");
            reduced
        }
        None => clips.to_vec(),
    }
}

/// Бленд-спейс из sidecar `<stem>.bspace.yaml` рядом с ИСТОЧНИКОМ (32d).
/// Формат:
///
/// ```yaml
/// name: Locomotion       # не задано — имя источника (stem)
/// auto_speed: true       # ось 0 = планарная скорость сущности (м/с)
/// axes:
///   - { name: Speed, min: 0, max: 600 }
/// samples:
///   - { clip: Idle, values: [0] }
///   - { clip: Run, values: [400] }
/// ```
///
/// Имена клипов резолвятся по скин-ассету (не найдено — warn, сэмпл
/// пропущен). Уходит в .gesk блоком BSPC по индексам — sidecar нужен
/// только на конверсии. Файла нет/битый/пустой — None (no-op).
pub(crate) fn load_bspace_sidecar(
    source: &Path,
    clips: &[graphon_render::anim::Clip],
) -> Option<graphon_render::blend_space::BlendSpace> {
    use graphon_render::blend_space::{BlendAxis, BlendSample, BlendSpace};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct SidecarAxis {
        name: Option<String>,
        #[serde(default)]
        min: f32,
        #[serde(default)]
        max: f32,
    }
    #[derive(Deserialize)]
    struct SidecarSample {
        clip: String,
        values: Vec<f32>,
    }
    #[derive(Deserialize)]
    struct Sidecar {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        auto_speed: bool,
        axes: Vec<SidecarAxis>,
        #[serde(default)]
        samples: Vec<SidecarSample>,
    }

    let sidecar_path = source.with_extension("bspace.yaml");
    let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
        return None;
    };
    let parsed: Sidecar = match serde_yaml_ng::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            log::warn!(
                "gem: {} — sidecar бленд-спейса не прочитан: {e}",
                sidecar_path.display()
            );
            return None;
        }
    };
    if parsed.axes.is_empty() || parsed.axes.len() > 2 {
        log::warn!(
            "gem: {} — {} осей, бленд-спейсы бывают 1D/2D",
            sidecar_path.display(),
            parsed.axes.len()
        );
        return None;
    }
    let mut samples = Vec::with_capacity(parsed.samples.len());
    for s in parsed.samples {
        match clips.iter().position(|c| c.name == s.clip) {
            Some(clip) => samples.push(BlendSample {
                clip,
                values: [
                    s.values.first().copied().unwrap_or(0.0),
                    s.values.get(1).copied().unwrap_or(0.0),
                ],
            }),
            None => log::warn!(
                "gem: {} — клип «{}» спейса не найден",
                sidecar_path.display(),
                s.clip
            ),
        }
    }
    if samples.is_empty() {
        log::warn!("gem: {} — ни один сэмпл не разрешён", sidecar_path.display());
        return None;
    }
    let name = parsed.name.unwrap_or_else(|| {
        source
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "space".into())
    });
    Some(BlendSpace {
        name,
        axes: parsed
            .axes
            .into_iter()
            .map(|a| BlendAxis {
                name: a.name.unwrap_or_else(|| "axis".into()),
                min: a.min,
                max: a.max,
            })
            .collect(),
        samples,
        auto_speed: parsed.auto_speed,
    })
}

/// Конвертирует ВСЕ меши glTF-файла в `.gem` (+ `.gesk` на скелет) и
/// возвращает `LoadedMesh` меша `want` (None — первый). Отпечаток source
/// пишется в `.meta` после успешной записи всех файлов.
fn convert_all(
    meta_source: &Path,
    gltf_path: &Path,
    want: Option<&str>,
) -> Result<LoadedMesh, String> {
    let names = crate::content_browser::read_visual_mesh_names(gltf_path);
    if names.is_empty() {
        return Err(format!("gem: {} — мешей нет или файл не читается", gltf_path.display()));
    }
    let want_name = want.map(str::to_string).unwrap_or_else(|| names[0].clone());
    let refreshed = asset_ids::refresh_meta(meta_source, MetaKind::Mesh)
        .ok_or_else(|| format!("gem: {} — .meta недоступен", meta_source.display()))?;
    let uid = refreshed.record.uid;
    // Настройки импорта (18a): применяются к каждому мешу ДО записи .gem —
    // в runtime-файле лежит уже готовая геометрия.
    let settings = refreshed.record.settings.clone().unwrap_or_default();
    let dir = runtime_dir(meta_source, uid);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("gem {}: папка runtime: {e}", dir.display()))?;

    let mut written_skeletons: Vec<String> = Vec::new();
    let mut result: Option<LoadedMesh> = None;
    // П1: source открывается один раз (полный парс документа и буферов),
    // извлечение мешей идёт по ссылке — N мешей раньше парсились N раз.
    let path_str = gltf_path.to_str().unwrap_or_default();
    let src = crate::gltf::open_gltf_source(gltf_path)?;
    for name in &names {
        // Скин-путь с фолбэком на статичный; морфы несут оба (16g). Фолбэк
        // не молчит: причина провала скина пишется в лог (иначе битый скин
        // выглядит как «просто статичный меш»).
        let loaded = match crate::gltf::extract_skin_from(&src, path_str, Some(name)) {
            Ok((mut cpu, mut skin, surfaces, mut morphs)) => {
                crate::gltf::apply_import_settings(&mut cpu, &mut morphs, &settings);
                crate::gltf::apply_import_settings_skin(&mut skin, &settings);
                Some((cpu, Some(skin), surfaces, morphs))
            }
            Err(e) => {
                if e.contains("скинов нет") {
                    log::debug!("gem: {name}: в файле нет скинов — меш статичный");
                } else {
                    log::warn!("gem: {name}: скин не прочитан ({e}) — меш поедет статичным");
                }
                crate::gltf::extract_mesh_from(&src, path_str, Some(name))
                    .ok()
                    .map(|(mut cpu, surfaces, mut morphs)| {
                        crate::gltf::apply_import_settings(&mut cpu, &mut morphs, &settings);
                        (cpu, None, surfaces, morphs)
                    })
            }
        };
        let Some((cpu, mut skin, surfaces, morphs)) = loaded else { continue };
        // Коллизии из source (П3): UCX_/UBX_/USP_-субмеши этого меша.
        let mut cols = crate::gltf::collision_shapes_from(&src, path_str, name);
        crate::gltf::apply_import_settings_cols(&mut cols, &settings);
        // Sidecar-события и модификаторы (31b/32a): вшиваются в клипы/скин
        // до записи .gesk и до возврата in-memory меша.
        if let Some(s) = skin.as_mut() {
            let mut clips = (*s.clips).clone();
            let mods = apply_event_sidecar(meta_source, &s.skeleton, &mut clips);
            s.clips = std::sync::Arc::new(clips);
            s.modifiers = mods;
            s.blend_spaces = load_bspace_sidecar(meta_source, &s.clips).into_iter().collect();
        }
        let mut skeleton_path = String::new();
        if let Some(skin) = &skin {
            let skel_name = if skin.skeleton.name.is_empty() {
                "skeleton".to_string()
            } else {
                skin.skeleton.name.clone()
            };
            // Один скелет (по имени) — один файл: меши рига шарят .gesk.
            if !written_skeletons.contains(&skel_name) {
                let reduced = clips_for_write(&skin.clips);
                gem::write_skeleton_full(
                    &runtime_gesk_path(meta_source, uid, &skel_name),
                    &skin.skeleton,
                    &reduced,
                    &skin.modifiers,
                    &skin.blend_spaces,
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
        gem::write_mesh_full(
            &runtime_gem_path(meta_source, uid, name),
            name,
            &cpu,
            &surfaces,
            &[],
            skin_src.as_ref(),
            morphs.as_ref(),
            &cols,
        )?;
        if *name == want_name {
            result = Some(LoadedMesh {
                cpu,
                skin,
                morphs: morphs.map(std::sync::Arc::new),
                bvh: None, // BVH зашит в записанный .gem; читается при загрузке
                surfaces,
                lods: Vec::new(), // уровни приходят при чтении .gem (49b)
                cols,
            });
        }
    }

    if !asset_ids::set_runtime_info_with_glb(
        meta_source,
        refreshed.record.hash.unwrap_or_default(),
        Some(asset_ids::settings_fingerprint(&settings)),
        asset_ids::file_fingerprint(gltf_path).unwrap_or_default(),
    ) {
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
) -> Result<LoadedMesh, String> {
    let started = std::time::Instant::now();
    // Имя первого меша известно только из файла (synthetic mesh_N — тоже
    // по порядку), поэтому want = None требует дешёвого JSON-парса имён.
    let name = match want {
        Some(n) => n.to_string(),
        None => crate::content_browser::read_visual_mesh_names(gltf_path)
            .into_iter()
            .next()
            .ok_or_else(|| format!("gem: {} — мешей нет", gltf_path.display()))?,
    };
    if let Some(gem_path) = fresh_gem_path(meta_source, gltf_path, &name) {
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

/// Один экспортированный первоклассный ассет: путь файла (rel от корня
/// ассетов считает вызывающий), имя меша, контент для библиотеки.
pub struct ExportedMesh {
    pub path: PathBuf,
    pub name: String,
    pub cpu: CpuMesh,
    pub skin: Option<SkinAsset>,
    pub morphs: Option<std::sync::Arc<graphon_render::mesh::MorphTargets>>,
    /// Поверхности (41a) — диапазоны примитивов; пусто = одна поверхность.
    pub surfaces: Vec<graphon_render::mesh::MeshSurface>,
    /// Коллизионные формы (П3) — в том же пространстве, что геометрия.
    pub cols: Vec<graphon_render::gem::CollisionShape>,
}

/// Запечь мировую матрицу в коллизионные формы (BL2-экспорт статики):
/// центры и точки — как вершины; полуразмеры бокса и радиус сферы —
/// по длинам столбцов 3×3 (ось-выровненная аппроксимация масштаба).
fn bake_world_matrix_cols(
    cols: &mut [graphon_render::gem::CollisionShape],
    m: &glam::Mat4,
) {
    if m.abs_diff_eq(glam::Mat4::IDENTITY, 1e-9) {
        return;
    }
    let axes = [
        m.x_axis.truncate().length(),
        m.y_axis.truncate().length(),
        m.z_axis.truncate().length(),
    ];
    let max_scale = axes.iter().copied().fold(0.0f32, f32::max);
    let xform = |p: [f32; 3]| -> [f32; 3] {
        (*m * glam::Vec4::new(p[0], p[1], p[2], 1.0)).truncate().to_array()
    };
    for c in cols {
        match c {
            graphon_render::gem::CollisionShape::Box { center, half } => {
                *center = xform(*center);
                *half = [half[0] * axes[0], half[1] * axes[1], half[2] * axes[2]];
            }
            graphon_render::gem::CollisionShape::Sphere { center, radius } => {
                *center = xform(*center);
                *radius *= max_scale;
            }
            graphon_render::gem::CollisionShape::Hull(points) => {
                for p in points.iter_mut() {
                    *p = xform(*p);
                }
            }
        }
    }
}

/// Символы, ломающие ссылку «file:путь#имя» и пути, — в '_'.
pub(crate) fn sanitize_file_part(s: &str) -> String {
    s.chars()
        .map(|c| if " #:/\\<>|\"?*".contains(c) { '_' } else { c })
        .collect()
}

/// Экспорт source (glTF/GLB; .blend — только после blend::ensure_glb) в
/// первоклассные ассеты рядом с source (этап 16c, воркфлоу Unigine:
/// импорт → нативные файлы в проекте). Один меш → `<stem>.gem`, многие →
/// `<stem>_<имя>.gem`; скелет — `<stem>.gesk`/`<stem>_<скелет>.gesk`.
/// Повторный экспорт ПЕРЕЗАПИСЫВАЕТ свои канонические имена (как реимпорт
/// Unigine): источник изменился — файлы обновляются, мусор не копится.
pub fn export_source_gems(source: &Path) -> Result<Vec<ExportedMesh>, String> {
    let names = crate::content_browser::read_visual_mesh_names(source);
    if names.is_empty() {
        return Err(format!("gem: {} — мешей нет или файл не читается", source.display()));
    }
    let stem = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mesh".to_string());
    let dir = source.parent().unwrap_or(Path::new(".")).to_path_buf();

    let mut written_skeletons: Vec<(String, String)> = Vec::new();
    let mut out = Vec::new();
    // П1: один парс source на весь экспорт (как в convert_all).
    let src = crate::gltf::open_gltf_source(source)?;
    let path_str = source.to_str().unwrap_or_default();
    for name in &names {
        let loaded = match crate::gltf::extract_skin_from(&src, path_str, Some(name)) {
            Ok((cpu, skin, surfaces, morphs)) => Some((cpu, Some(skin), surfaces, morphs)),
            Err(e) => {
                if !e.contains("скинов нет") {
                    log::warn!("gem: {name}: скин не прочитан ({e}) — экспорт статичным");
                }
                crate::gltf::extract_mesh_from(&src, path_str, Some(name))
                    .ok()
                    .map(|(cpu, surfaces, morphs)| (cpu, None, surfaces, morphs))
            }
        };
        let Some((mut cpu, mut skin, surfaces, morphs)) = loaded else { continue };
        // Коллизии из source (П3): UCX_/UBX_/USP_-субмеши этого меша.
        let mut cols = crate::gltf::collision_shapes_from(&src, path_str, name);
        // Sidecar-события, модификаторы (31b/32a) и бленд-спейсы (32d) —
        // и в .gesk, и в экспортируемый скин.
        if let Some(s) = skin.as_mut() {
            let mut clips = (*s.clips).clone();
            let mods = apply_event_sidecar(source, &s.skeleton, &mut clips);
            s.clips = std::sync::Arc::new(clips);
            s.modifiers = mods;
            s.blend_spaces = load_bspace_sidecar(source, &s.clips).into_iter().collect();
        }
        // Первоклассный .gem (BL2): у статики авторская расстановка
        // запекается в вершины экспорта (ассет самодостаточен), у скина
        // геометрия остаётся в пространстве арматуры. Коллизии (П3) —
        // в то же пространство, что и геометрия.
        if skin.is_none() {
            let ref_str = format!("file:{}#{name}", source.display());
            if let Some(m) = crate::gltf::node_world_matrix_of_ref(&ref_str) {
                crate::gltf::bake_world_matrix(&mut cpu, &m);
                bake_world_matrix_cols(&mut cols, &m);
            }
        }
        let safe_name = sanitize_file_part(name);
        let path = dir.join(if names.len() == 1 {
            format!("{stem}.gem")
        } else {
            format!("{stem}_{safe_name}.gem")
        });
        let mut skeleton_path = String::new();
        if let Some(skin) = &skin {
            let skel_name = if skin.skeleton.name.is_empty() {
                "skeleton".to_string()
            } else {
                skin.skeleton.name.clone()
            };
            skeleton_path = match written_skeletons.iter().find(|(n, _)| *n == skel_name) {
                Some((_, file)) => file.clone(),
                None => {
                    let gesk_file = if written_skeletons.is_empty() && names.len() == 1 {
                        format!("{stem}.gesk")
                    } else {
                        format!("{stem}_{}.gesk", sanitize_file_part(&skel_name))
                    };
                    let reduced = clips_for_write(&skin.clips);
                    graphon_render::gem::write_skeleton_full(
                        &dir.join(&gesk_file),
                        &skin.skeleton,
                        &reduced,
                        &skin.modifiers,
                        &skin.blend_spaces,
                    )?;
                    written_skeletons.push((skel_name, gesk_file.clone()));
                    gesk_file
                }
            };
        }
        let skin_src = skin.as_ref().map(|s| graphon_render::gem::GemSkinSource {
            joints: &s.joints,
            weights: &s.weights,
            skeleton_uid: 0,
            skeleton_path: skeleton_path.clone(),
        });
        graphon_render::gem::write_mesh_full(&path, name, &cpu, &surfaces, &[], skin_src.as_ref(), morphs.as_ref(), &cols)?;
        out.push(ExportedMesh { path, name: name.clone(), cpu, skin, morphs: morphs.map(std::sync::Arc::new), surfaces, cols });
    }
    if out.is_empty() {
        return Err(format!("gem: {} — ни один меш не экспортирован", source.display()));
    }
    log::info!("gem: {} → {} ассетов .gem", source.display(), out.len());
    Ok(out)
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
    /// Sidecar `.anim.yaml` вшивает события в клипы по имени (этап 31b).
    #[test]
    fn sidecar_events_merge_into_clips() {
        let dir = std::env::temp_dir().join(format!("ge_sidecar_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "clips:\n  Run:\n    - { name: шаг, t: 0.25, t_end: 0.4, custom: foot.wav }\n    - { name: прыжок, t: 1.0 }\n  Idle:\n    - { name: blink, t: 2.0, custom: eye.wav }\n",
        )
        .unwrap();

        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
        };
        let mut clips = vec![mk("Run", 3.0), mk("Idle", 2.0)];
        let empty_skeleton = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mods = apply_event_sidecar(&source, &empty_skeleton, &mut clips);
        assert!(mods.is_empty());
        assert_eq!(clips[0].events.len(), 2);
        assert_eq!(clips[0].events[0].name, "шаг");
        assert_eq!(clips[0].events[0].custom, "foot.wav");
        assert!((clips[0].events[0].t_end - 0.4).abs() < 1e-6);
        // t_end отсутствует → равен t.
        assert!((clips[1].events[0].t_end - 2.0).abs() < 1e-6);

        // Нет sidecar — no-op (клипы не тронуты).
        let other = dir.join("other.glb");
        std::fs::write(&other, b"stub").unwrap();
        let mut bare = vec![mk("Run", 3.0)];
        apply_event_sidecar(&other, &empty_skeleton, &mut bare);
        assert!(bare[0].events.is_empty());

        // Секция aim: имена джойнтов резолвятся по скелету; неизвестные
        // warned-ом пропускаются.
        let with_aim = dir.join("aimer.glb");
        std::fs::write(&with_aim, b"stub").unwrap();
        std::fs::write(
            dir.join("aimer.anim.yaml"),
            "aim:\n  chain: [spine, head, nope]\n  forward: [0, 0, -1]\n  fade_in: 2.5\n",
        )
        .unwrap();
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![-1, 0],
            names: vec!["spine".into(), "head".into()],
            rest_local: vec![Default::default(); 2],
            inverse_binds: vec![glam::Mat4::IDENTITY; 2],
        };
        let mut c = vec![mk("Run", 3.0)];
        let mods = apply_event_sidecar(&with_aim, &skel, &mut c);
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].chain(), &[0u16, 1][..]); // «nope» отброшен
        assert!(matches!(mods[0], graphon_render::pose_mod::PoseModifier::Aim(_)));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Секции ik/feet_lock: цепочки резолвятся по скелету, поля читаются
    /// (32b).
    #[test]
    fn sidecar_ik_and_feet_lock_parse() {
        let dir = std::env::temp_dir().join(format!("ge_ik_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("walker.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("walker.anim.yaml"),
            "ik:\n  - chain: [hand_a, hand_b, nope]\n    pole: [0, 1, 0]\nfeet_lock:\n  - chain: [leg_a, leg_b]\n    contact: \"шаг\"\n    floor_offset: 0.09\n",
        )
        .unwrap();
        let skel = graphon_render::anim::Skeleton {
            name: "walker".into(),
            parents: vec![-1, 0, 1, 2],
            names: vec![
                "hand_a".into(),
                "hand_b".into(),
                "leg_a".into(),
                "leg_b".into(),
            ],
            rest_local: vec![Default::default(); 4],
            inverse_binds: vec![glam::Mat4::IDENTITY; 4],
        };
        let mut clips = vec![];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert_eq!(mods.len(), 2);
        assert!(matches!(
            &mods[0],
            graphon_render::pose_mod::PoseModifier::TwoBoneIk(k)
                if k.chain == vec![0, 1] && k.pole_world == Some(glam::Vec3::Y)
        ));
        assert!(matches!(
            &mods[1],
            graphon_render::pose_mod::PoseModifier::FeetLock(f)
                if f.chain == vec![2, 3]
                    && f.contact_event == "шаг"
                    && (f.floor_offset - 0.09).abs() < 1e-6
        ));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Список root_motion: флаги ставятся только названным клипам (32c).
    #[test]
    fn sidecar_root_motion_flag() {
        let dir = std::env::temp_dir().join(format!("ge_rm_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(dir.join("hero.anim.yaml"), "root_motion: [Run]\n").unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
        };
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mut clips = vec![mk("Run", 3.0), mk("Idle", 2.0)];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert!(mods.is_empty());
        assert!(clips[0].root_motion);
        assert!(!clips[1].root_motion);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.bspace.yaml`: оси/сэмплы/имена клипов по индексам, битые
    /// имена пропускаются (32d).
    #[test]
    fn sidecar_bspace_parse() {
        let dir = std::env::temp_dir().join(format!("ge_bs_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.bspace.yaml"),
            "auto_speed: true\naxes:\n  - { name: Speed, min: 0, max: 600 }\nsamples:\n  - { clip: Idle, values: [0] }\n  - { clip: НетТакого, values: [300] }\n  - { clip: Run, values: [400] }\n",
        )
        .unwrap();
        let clips = vec![
            graphon_render::anim::Clip {
                name: "Idle".into(),
                duration: 2.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
            },
            graphon_render::anim::Clip {
                name: "Run".into(),
                duration: 1.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
            },
        ];
        let space = load_bspace_sidecar(&source, &clips).expect("спейс прочитан");
        assert_eq!(space.name, "hero"); // имя по умолчанию — stem источника
        assert!(space.auto_speed);
        assert_eq!(space.axes[0].name, "Speed");
        // «НетТакого» отброшен, индексы — по списку клипов.
        assert_eq!(space.samples.len(), 2);
        assert_eq!(space.samples[0].clip, 0);
        assert_eq!(space.samples[1].clip, 1);
        assert!((space.samples[1].values[0] - 400.0).abs() < 1e-6);

        // Нет файла — None.
        assert!(load_bspace_sidecar(&dir.join("other.glb"), &clips).is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Метрика 32e: fox .gesk — квантование ротаций (и +30 Гц) против f32.
    #[test]
    fn gesk_quantization_shrinks_fox() {
        let source = repo_path("assets/meshes/fox.glb");
        if !source.is_file() {
            return;
        }
        let (_, skin, _, _) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();
        if skin.clips.is_empty() {
            return;
        }
        let raw =
            graphon_render::gem::write_skeleton_bytes_raw(&skin.skeleton, &skin.clips).unwrap();
        let quant = graphon_render::gem::write_skeleton_bytes(&skin.skeleton, &skin.clips).unwrap();
        let reduced: Vec<_> = skin.clips.iter().map(|c| c.resampled(30.0)).collect();
        let both = graphon_render::gem::write_skeleton_bytes(&skin.skeleton, &reduced).unwrap();
        let (pq, pb) = (quant.len() as f64 / raw.len() as f64, both.len() as f64 / raw.len() as f64);
        eprintln!(
            "метрика 32e fox .gesk: f32 {} Б → окт16 {} Б ({:.1}%), +30 Гц {} Б ({:.1}%)",
            raw.len(),
            quant.len(),
            pq * 100.0,
            both.len(),
            pb * 100.0
        );
        assert!(pq < 0.70, "квантование дало {pq:.2} — ждали хотя бы −30 %");
        assert!(pb < 0.75, "квантование+редукция дали {pb:.2}");
    }

    #[test]
    fn fox_load_via_gem_round_trip() {
        let source = repo_path("assets/meshes/fox.glb");
        if !source.is_file() {
            return;
        }
        // Эталон — прямой glTF-импорт.
        let (cpu_ref, skin_ref, _, _) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();

        let lm = load_via_gem(&source, &source, Some("fox1")).expect("конверсия");
        assert_eq!(lm.cpu.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(lm.cpu.indices, cpu_ref.indices);
        let skin = lm.skin.expect("скин в runtime-.gem");
        assert_eq!(skin.skeleton.num_joints(), skin_ref.skeleton.num_joints());
        assert_eq!(skin.clips.len(), skin_ref.clips.len());

        // Свежий gem больше не конвертирует: файл читается напрямую.
        let gem_path = fresh_gem_path(&source, &source, "fox1").expect("gem свежий после конверсии");
        assert!(gem_path.is_file());
        let lm2 = load_gem_full(&gem_path).expect("gem читается");
        assert_eq!(lm2.cpu.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(lm2.skin.expect("скин").clips.len(), 3);

        // Диспетчер world.rs даёт тот же контент по обычной ссылке.
        let r#ref = format!("file:{}#fox1", source.display());
        let (name, loaded) =
            crate::world::load_file_mesh_full(&r#ref).expect("диспетчер");
        assert_eq!(name, r#ref);
        assert_eq!(loaded.cpu.indices, cpu_ref.indices);
        assert_eq!(loaded.skin.expect("скин").skeleton.num_joints(), 24);
    }

    /// Статичный glTF тоже идёт через .gem (без .gesk — скина нет).
    #[test]
    fn crystal_load_via_gem_static() {
        let source = repo_path("assets/meshes/crystal.gltf");
        if !source.is_file() {
            return;
        }
        let lm = load_via_gem(&source, &source, None).expect("конверсия");
        assert!(lm.skin.is_none(), "у кристалла нет скина");
        let (cpu_ref, _, _) = crate::gltf::load_gltf_mesh(source.to_str().unwrap(), None).unwrap();
        assert_eq!(lm.cpu.indices, cpu_ref.indices);
        assert!(fresh_gem_path(&source, &source, "Crystal").is_some());
    }

    /// Настройки импорта (18a): смена настроек устаревает runtime-.gem и
    /// конверсия применяется заново (масштаб вершин, переворот V).
    #[test]
    fn settings_change_triggers_reconvert() {
        // Копия в песочницу: тест не трогает .meta репозитория.
        let dir = std::env::temp_dir().join(format!("ge_gem_settings_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = repo_path("assets/meshes/crystal.gltf");
        let bin = repo_path("assets/meshes/crystal.bin");
        if !src.is_file() || !bin.is_file() {
            return;
        }
        std::fs::copy(&src, dir.join("crystal.gltf")).unwrap();
        std::fs::copy(&bin, dir.join("crystal.bin")).unwrap();
        let source = dir.join("crystal.gltf");

        let (cpu_ref, _, _) = crate::gltf::load_gltf_mesh(source.to_str().unwrap(), None).unwrap();
        let lm = load_via_gem(&source, &source, None).expect("конверсия");
        assert_eq!(lm.cpu.indices, cpu_ref.indices, "дефолт: без изменений");
        assert!(fresh_gem_path(&source, &source, "Crystal").is_some(), "runtime свежий");

        // Масштаб ×2: старый runtime больше не свеж, переконверсия применяет.
        assert!(asset_ids::set_settings(&source, &asset_ids::ImportSettings { scale: 2.0, flip_uv_v: false }));
        assert!(fresh_gem_path(&source, &source, "Crystal").is_none(), "настройки устарели");
        let scaled = load_via_gem(&source, &source, None).expect("переконверсия");
        assert_eq!(scaled.cpu.vertices.len(), cpu_ref.vertices.len());
        for (a, b) in scaled.cpu.vertices.iter().zip(&cpu_ref.vertices) {
            assert!((a[0] - b[0] * 2.0).abs() < 1e-5, "{a:?} vs {b:?}");
            assert!((a[7] - b[7]).abs() < 1e-6, "V не тронут без flip");
        }
        assert!(fresh_gem_path(&source, &source, "Crystal").is_some(), "снова свежий");

        // Переворот V: v' = 1 − v, без переконверсии геометрии позиций.
        assert!(asset_ids::set_settings(&source, &asset_ids::ImportSettings { scale: 2.0, flip_uv_v: true }));
        let flipped = load_via_gem(&source, &source, None).expect("переконверсия 2");
        for (a, b) in flipped.cpu.vertices.iter().zip(&cpu_ref.vertices) {
            assert!((a[7] - (1.0 - b[7])).abs() < 1e-6, "{a:?} vs {b:?}");
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Отсутствующий source — внятная ошибка, а не паника.
    #[test]
    fn missing_source_is_error() {
        let err = load_via_gem(Path::new("нет_такого.gltf"), Path::new("нет_такого.gltf"), None)
            .unwrap_err();
        assert!(err.contains("мешей нет"), "{err}");
    }

    /// П2: mtime/размер разъехались (переписали тем же контентом позже) —
    /// конверсия остаётся свежей по хэшу контента, переконверсии нет.
    #[test]
    fn fresh_survives_mtime_drift_with_same_content() {
        let dir = std::env::temp_dir().join(format!("ge_gem_drift_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = repo_path("assets/meshes/crystal.gltf");
        let bin = repo_path("assets/meshes/crystal.bin");
        if !src.is_file() || !bin.is_file() {
            return;
        }
        std::fs::copy(&src, dir.join("crystal.gltf")).unwrap();
        std::fs::copy(&bin, dir.join("crystal.bin")).unwrap();
        let source = dir.join("crystal.gltf");
        load_via_gem(&source, &source, None).expect("конверсия");
        assert!(fresh_gem_path(&source, &source, "Crystal").is_some());

        // Тот же контент, новый mtime: быстрый путь mtime+size промахнулся
        // бы — хэш оставляет runtime свежим.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let bytes = std::fs::read(&source).unwrap();
        std::fs::write(&source, &bytes).unwrap();
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_some(),
            "хэш контента спас свежесть"
        );

        // А реальная правка свежесть роняет, как и раньше.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&source, b"broken glTF").unwrap();
        assert!(fresh_gem_path(&source, &source, "Crystal").is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Экспорт в первоклассные ассеты (16c): fox из временной папки →
    /// fox.gem + fox.gesk рядом; загрузка даёт тот же скин, повторный
    /// экспорт перезаписывает канонические имена без мусора.
    #[test]
    fn export_source_gems_fox() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gem_export_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fox.glb");
        std::fs::copy(&src, &source).unwrap();

        let items = export_source_gems(&source).expect("экспорт");
        assert_eq!(items.len(), 1, "один меш — один .gem");
        assert_eq!(items[0].path, dir.join("fox.gem"));
        assert!(dir.join("fox.gesk").is_file(), "скелет рядом");

        // Загруженный первоклассный .gem эквивалентен прямому glTF-импорту.
        let lm = load_gem_full(&items[0].path).expect("чтение");
        let (cpu_ref, skin_ref, _, _) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();
        assert_eq!(lm.cpu.indices, cpu_ref.indices);
        let skin = lm.skin.expect("скин на месте");
        assert_eq!(skin.skeleton.num_joints(), skin_ref.skeleton.num_joints());
        assert_eq!(skin.clips.len(), 3);

        // Повторный экспорт: те же имена, ничего лишнего (перезапись).
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        export_source_gems(&source).expect("повторный экспорт");
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(before.len(), after.len(), "реэкспорт не плодит файлов");

        std::fs::remove_dir_all(&dir).ok();
    }
}
