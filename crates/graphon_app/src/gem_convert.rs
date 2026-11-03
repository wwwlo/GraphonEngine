//! Runtime-конверсия glTF/GLB → `.gem`/`.gesk` (этап 16b) — зеркало
//! [`crate::blend`]: source-файл остаётся истиной, в `.runtimes` рядом
//! лежат нативные `.gem` (по одному на меш) и общие `.gesk` (по скелету).
//! Загрузка идёт из `.gem` — без парсинга glTF при каждом старте.
//!
//! Свежесть — как у runtime-GLB: отпечаток source (mtime/размер fast-path
//! + `runtime.hash` в `.meta`). Один `.gem` = один меш; имя файла =
//! uid source + fnv1a имени меша, поэтому переименование source набор
//! не ломает, а многомешевые файлы разводятся по именам.
//!
//! Sidecar-покраска (П5а): `<source>.paint` (format П5а —
//! [`graphon_render::paint`]) накладывается поверх COLOR_0 source
//! ДО записи .gem; отпечаток sidecar живёт в `.meta` (`runtime.paint`),
//! правка/создание/удаление sidecar устаревает конверсию боково.

use std::path::{Path, PathBuf};

use graphon_render::gem;
use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshSurface, SkinAsset};
use graphon_render::paint::{self, PaintSet};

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
/// версия gem-конвертера — текущая (BL1), отпечаток source-GLB — текущий
/// (BL2: перегенерация GLB новым скриптом устаревает .gem, снятый со
/// старого, хотя хэш .blend не менялся) И отпечаток sidecar-покраски —
/// текущий (П5а: создали/поправили/удалили `.paint` — .gem перекрашивается).
pub(crate) fn fresh_gem_path(source: &Path, gltf_path: &Path, mesh_name: &str) -> Option<PathBuf> {
    let meta = asset_ids::read_meta(source)?;
    let gem = runtime_gem_path(source, meta.uid, mesh_name);
    let (hash, size, mtime) = (meta.hash?, meta.size?, meta.mtime?);
    let (cur_size, cur_mtime) = asset_ids::size_mtime(source)?;
    // П2: mtime/размер — быстрый путь; разъехались (копирование, git,
    // откат часов) — верим хэшу: контент тот же, конверсия не устарела.
    let content_ok =
        (cur_size == size && cur_mtime == mtime) || asset_ids::content_hash(source) == Some(hash);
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
    // П5а: sidecar нет на записи И на диске — свежо; иначе совпадение
    // отпечатков. Старые .meta (до П5а) читаются: None/None ==
    // без sidecar.
    let paint_fresh = match meta.runtime_paint {
        None => paint::paint_fingerprint(source).is_none(),
        Some(fp) => paint::paint_fingerprint(source) == Some(fp),
    };
    (gem.is_file()
        && content_ok
        && glb_fresh
        && paint_fresh
        && meta.runtime_fresh(&settings)
        && meta.runtime_hash == Some(hash))
    .then_some(gem)
}

/// Полная загрузка `.gem`: геометрия + скин (скелет из sibling `.gesk`) +
/// морфы + запечённый BVH. Путь скелета из header'а резолвится относительно
/// папки `.gem`-файла.
///
/// Покраска (П5c): у родного `.gem` сам файл — источник, поэтому sidecar
/// `<gem>.paint` накладывается НА ЧТЕНИИ (у runtime-.gem — на конверсии,
/// П5а). Ключ — имя header'а (ссылка `file:путь` имя не несёт); несовпадение
/// длин (sidecar от другой геометрии) — warn, покраска не роняет загрузку.
/// Уровни sidecar: 0 — базовый меш, 1.. — LOD-блоки файла (П5d).
pub fn load_gem_full(path: &Path) -> Result<LoadedMesh, String> {
    let mesh = graphon_render::gem::read_mesh(path)?;
    let mut mesh = mesh;
    let paint = paint::read_paint_sidecar(path);
    if let Some(paint) = &paint {
        apply_gem_paint(Some(paint), &mesh.name, &mut mesh.cpu);
        for (k, lod) in mesh.lods.iter_mut().enumerate() {
            apply_gem_paint_level(Some(paint), &mesh.name, k + 1, &mut lod.vertices);
        }
    }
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
            let (skeleton, clips, modifiers, blend_spaces, sections, clip_tags) =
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
                sections,
                clip_tags,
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
                name: mesh.name.clone(),
                cpu: CpuMesh {
                    vertices: l.vertices,
                    indices: l.indices,
                },
                surfaces: l.surfaces,
            })
            .collect(),
        cols: mesh.cols,
    })
}

// ---------------------------------------------------------------------------
// Отдельные ассеты анимационных клипов `.gean` (AN1)
// ---------------------------------------------------------------------------

/// Равенство имён скелетов для привязки `.gean` (AN1): регистр и концевые
/// пробелы не важны; оба пустые — совпадают.
pub(crate) fn skeleton_name_matches(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Ассет скелета (52b): если в папке `dir` лежит `.gskel` с именем,
/// совпадающим с именем скелета скина (регистр не важен), скин
/// переключается на ассетный скелет — каноничный источник на несколько
/// мешей, как Skeleton в UE5. Вершинные индексы джойнтов, каналы клипов
/// и цепочки поз-модификаторов ремапятся на нумерацию ассета по именам
/// джойнтов; любое расхождение (нет/неоднозначное имя, дубли в скине,
/// inverse-bind разошёлся) — warn и встроенный скелет без изменений.
/// Arc ассета шарится между мешами через intern_skeleton. Первый
/// подходящий по алфавиту файл выигрывает; папка без `.gskel` — no-op.
pub(crate) fn resolve_skeleton_asset(skin: &mut SkinAsset, dir: &Path) {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(".gskel") {
            continue;
        }
        files.push(entry.path());
    }
    files.sort();
    for path in files {
        let Ok((asset, clips)) = graphon_render::gem::read_skeleton(&path) else {
            log::warn!("gskel {}: файл не читается", path.display());
            continue;
        };
        if !clips.is_empty() {
            log::warn!(
                "gskel {}: клипы внутри игнорируются (место клипов — .gesk/.gean)",
                path.display()
            );
        }
        if !skeleton_name_matches(&asset.name, &skin.skeleton.name) {
            continue;
        }
        match joint_remap_to_asset(skin, &asset) {
            Ok(map) => {
                apply_joint_remap(skin, &map);
                skin.skeleton = graphon_render::anim::intern_skeleton(&path, asset);
                log::info!(
                    "gskel {}: скелет «{}» взят из ассета ({} джойнтов)",
                    path.display(),
                    skin.skeleton.name,
                    skin.skeleton.num_joints()
                );
            }
            Err(e) => log::warn!(
                "gskel {}: {e} — остаётся встроенный скелет «{}»",
                path.display(),
                skin.skeleton.name
            ),
        }
        return;
    }
}

/// Цепочка джойнтов поз-модификатора (для валидации и ремапа).
fn pose_mod_chain(m: &graphon_render::pose_mod::PoseModifier) -> &[u16] {
    match m {
        graphon_render::pose_mod::PoseModifier::Aim(m)
        | graphon_render::pose_mod::PoseModifier::Look(m) => &m.chain,
        graphon_render::pose_mod::PoseModifier::TwoBoneIk(m) => &m.chain,
        graphon_render::pose_mod::PoseModifier::FeetLock(m) => &m.chain,
    }
}

fn pose_mod_chain_mut(m: &mut graphon_render::pose_mod::PoseModifier) -> &mut Vec<u16> {
    match m {
        graphon_render::pose_mod::PoseModifier::Aim(m)
        | graphon_render::pose_mod::PoseModifier::Look(m) => &mut m.chain,
        graphon_render::pose_mod::PoseModifier::TwoBoneIk(m) => &mut m.chain,
        graphon_render::pose_mod::PoseModifier::FeetLock(m) => &mut m.chain,
    }
}

/// Карта «индекс встроенного скелета → индекс ассета» по именам джойнтов
/// (регистр и концевые пробелы не важны). Ошибки: дубли имён в скине,
/// имя без пары или с несколькими парами в ассете, индекс вне скелета,
/// расхождение inverse-bind (кожа шьётся под свой бинд).
fn joint_remap_to_asset(
    skin: &SkinAsset,
    asset: &graphon_render::anim::Skeleton,
) -> Result<Vec<u32>, String> {
    let n = skin.skeleton.num_joints();
    let mut seen = std::collections::HashSet::new();
    for name in &skin.skeleton.names {
        if !seen.insert(name.trim().to_lowercase()) {
            return Err(format!("дубли имени джойнта «{name}» в скине"));
        }
    }
    if skin
        .joints
        .iter()
        .flat_map(|v| v.iter())
        .any(|&j| j as usize >= n)
    {
        return Err("вершинный индекс джойнта вне скелета".to_string());
    }
    if skin
        .clips
        .iter()
        .flat_map(|c| c.channels.iter())
        .any(|ch| ch.joint as usize >= n)
    {
        return Err("канал клипа указывает вне скелета".to_string());
    }
    if skin
        .modifiers
        .iter()
        .flat_map(|m| pose_mod_chain(m).iter())
        .any(|&j| j as usize >= n)
    {
        return Err("цепочка модификатора указывает вне скелета".to_string());
    }
    let mut map = vec![u32::MAX; n];
    for (i, name) in skin.skeleton.names.iter().enumerate() {
        let key = name.trim().to_lowercase();
        let hits: Vec<usize> = asset
            .names
            .iter()
            .enumerate()
            .filter(|(_, a)| a.trim().to_lowercase() == key)
            .map(|(j, _)| j)
            .collect();
        let j = match hits.as_slice() {
            [j] => *j,
            [] => return Err(format!("джойнт «{name}» отсутствует в ассете")),
            _ => return Err(format!("джойнт «{name}» неоднозначен в ассете")),
        };
        if !skin.skeleton.inverse_binds[i].abs_diff_eq(asset.inverse_binds[j], 1e-4) {
            return Err(format!(
                "inverse-bind джойнта «{name}» расходится с ассетом — другой бинд"
            ));
        }
        map[i] = j as u32;
    }
    Ok(map)
}

/// Применить карту ремапа ко всем индексам скина: вершины, каналы
/// клипов, цепочки модификаторов.
fn apply_joint_remap(skin: &mut SkinAsset, map: &[u32]) {
    for v in &mut skin.joints {
        for c in 0..4 {
            v[c] = map[v[c] as usize];
        }
    }
    let clips = std::sync::Arc::make_mut(&mut skin.clips);
    for clip in clips.iter_mut() {
        for ch in clip.channels.iter_mut() {
            ch.joint = map[ch.joint as usize] as u16;
        }
    }
    for m in &mut skin.modifiers {
        for j in pose_mod_chain_mut(m).iter_mut() {
            *j = map[*j as usize] as u16;
        }
    }
}

/// Вливает все `*.gean` из папки `dir` в SkinAsset (AN1): остаются наборы,
/// чьё имя скелета совпало с именем скелета скина; совпадающее имя клипа
/// ЗАМЕНЯЕТ inline-клип (.gesk остаётся же), новые дописываются — и с ними
/// съезжают/дополняются теги и секции-монтажи. Битый файл — warn, загрузка
/// меша не срывается; папка без `.gean` — no-op.
pub(crate) fn merge_anim_clip_sets(skin: &mut SkinAsset, dir: &Path) {
    let mut sets: Vec<(String, graphon_render::gem::AnimClipSet)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') || !file_name.to_ascii_lowercase().ends_with(".gean") {
            continue;
        }
        match graphon_render::gem::read_anim_clip(&entry.path()) {
            Ok(set) => sets.push((file_name, set)),
            Err(e) => log::warn!("gean {}: {e}", entry.path().display()),
        }
    }
    if sets.is_empty() {
        return;
    }
    // Детерминизм: чтение по алфавиту файлов; конфликт повторяющихся имён
    // решается порядком (последний файл первичнее).
    sets.sort_by(|a, b| a.0.cmp(&b.0));
    let joint_count = skin.skeleton.num_joints();
    let mut clips: Vec<graphon_render::anim::Clip> = (*skin.clips).clone();
    let mut tags: Vec<Vec<String>> = skin.clip_tags.clone();
    // Скин без блока TAGS в .gesk несёт пустой/короткий список — выравниваем
    // под клипы, замена inline-клипа ниже индексирует по его позиции.
    tags.resize(clips.len(), Vec::new());
    let mut sections: Vec<graphon_render::anim::ClipSection> = skin.sections.clone();
    let mut changed = false;

    for (file, set) in sets {
        if !skeleton_name_matches(&set.skeleton_name, &skin.skeleton.name) {
            log::debug!(
                "gean {file}: скелет «{}» не совпал с «{}» — пропущен",
                set.skeleton_name,
                skin.skeleton.name
            );
            continue;
        }
        if set.joint_count != joint_count as u32 {
            log::debug!(
                "gean {file}: скелет «{}» экспортирован с {} джойнтами, у «{}» {joint_count} — каналы проверяются на месте",
                set.skeleton_name,
                set.joint_count,
                skin.skeleton.name
            );
        }
        // map: локальный индекс клипа книги → позиция в списке скина; клип,
        // выпавший из валидации каналов, связности (секции) не получает.
        let mut map: Vec<Option<usize>> = vec![None; set.clips.len()];
        for (i, clip) in set.clips.iter().enumerate() {
            if clip
                .channels
                .iter()
                .any(|ch| ch.joint as usize >= joint_count)
            {
                log::warn!(
                    "gean {file}: клип «{}» выходит за скелет «{}» ({joint_count} джойнтов) — пропущен",
                    clip.name,
                    skin.skeleton.name
                );
                continue;
            }
            let file_tags = set.clip_tags.get(i).cloned().unwrap_or_default();
            let position = clips
                .iter()
                .position(|c| c.name.to_lowercase() == clip.name.to_lowercase());
            map[i] = Some(match position {
                // Внешний файл первичнее inline: замена контента, теги — свои.
                Some(existing) => {
                    clips[existing] = clip.clone();
                    tags[existing] = file_tags;
                    existing
                }
                None => {
                    clips.push(clip.clone());
                    tags.push(file_tags);
                    clips.len() - 1
                }
            });
            changed = true;
        }
        // Секции книги: клип/next — локальные индексы, перенумеровываются
        // под позиции скина; next вне своей книги — цепочка рвётся с warn.
        let base = sections.len();
        for s in set.sections.iter() {
            let Some(clip) = map.get(s.clip).copied().flatten() else {
                log::warn!(
                    "gean {file}: секция «{}» ссылается на пропущенный клип {} — не попала",
                    s.name,
                    s.clip
                );
                continue;
            };
            let next = s.next.filter(|&n| n < set.sections.len()).map(|n| base + n);
            if s.next.is_some() && next.is_none() {
                log::warn!("gean {file}: секция «{}» — next вне книги", s.name);
            }
            sections.push(graphon_render::anim::ClipSection {
                name: s.name.clone(),
                clip,
                start: s.start,
                end: s.end,
                next,
            });
            changed = true;
        }
    }

    if !changed {
        return;
    }
    skin.clips = std::sync::Arc::new(clips);
    skin.clip_tags = tags;
    skin.sections = sections;
}

/// Отдельные ассеты клипов (AN2): каждый клип импорта — свой файл
/// `<stem>_<клип>.gean` рядом с источником, как AnimationSequence в UE5 /
/// .anim в Unity — виден в браузере, переносится к другому мешу с тем же
/// именем скелета (см. [`merge_anim_clip_sets`]). Реимпорт источника
/// ПЕРЕЗАПИСЫВАЕТ файлы (семантика UE5: правки клипа живут в source и
/// sidecar `.anim.yaml`). Секции-монтажи не пишутся (перекрывают несколько
/// клипов — остаются inline в .gesk); события, root motion, sync-группы,
/// кривые и теги едут в файле клипа. Повтор имени клипа — суффикс `_2`
/// (файлы Windows регистр не различают — сравнение без него). Ошибка
/// одного файла — warn, импорт меша не срывается.
pub(crate) fn write_clip_assets(
    dir: &Path,
    stem: &str,
    skeleton_name: &str,
    joint_count: usize,
    clips: &[graphon_render::anim::Clip],
    clip_tags: &[Vec<String>],
) {
    let mut used: Vec<String> = Vec::new();
    for (i, clip) in clips.iter().enumerate() {
        let mut base = sanitize_file_part(&clip.name);
        if base.is_empty() {
            base = "clip".to_string();
        }
        let mut file = format!("{stem}_{base}.gean");
        let mut n = 2;
        while used.iter().any(|u| u.eq_ignore_ascii_case(&file)) {
            file = format!("{stem}_{base}_{n}.gean");
            n += 1;
        }
        used.push(file.clone());
        let tags = clip_tags.get(i).cloned().unwrap_or_default();
        if let Err(e) = graphon_render::gem::write_anim_clip(
            &dir.join(&file),
            &clip.name,
            skeleton_name,
            joint_count as u32,
            std::slice::from_ref(clip),
            &[],
            std::slice::from_ref(&tags),
        ) {
            log::warn!("gean {file}: {e}");
        }
    }
}

/// Ассет скелета (52a): `<stem>_<скелет>.gskel` рядом с источником —
/// один скелет на несколько мешей, как Skeleton в UE5. Внутри только SKEL
/// (клипы живут inline в .gesk и в `.gean`). Реимпорт источника
/// ПЕРЕЗАПИСЫВАЕТ файл; меши одного рига дают файлы с одинаковым
/// содержимым. Ошибка записи — warn, импорт не срывается.
pub(crate) fn write_skeleton_asset(
    dir: &Path,
    stem: &str,
    skeleton_name: &str,
    skeleton: &graphon_render::anim::Skeleton,
) {
    let mut base = sanitize_file_part(skeleton_name);
    if base.is_empty() {
        base = "skeleton".to_string();
    }
    let file = format!("{stem}_{base}.gskel");
    if let Err(e) = graphon_render::gem::write_skeleton(&dir.join(&file), skeleton, &[]) {
        log::warn!("gskel {file}: {e}");
    }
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
/// root_motion: [Run]         # дельта корня двигает сущность (32c)
/// sync_groups:               # фазовая синхронизация (51f)
///   Run: локомоция
///   Walk: локомоция
/// curves:                    # треки значений клипа (51g) — кривая вес
///   Attack:                  # клип
///     хитбокс:               # имя кривой (шина anim_curves)
///       - { t: 0.0, v: 0.0 }
///       - { t: 1.4, v: 1.0 }
///       - { t: 2.0, v: 0.0 }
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
    struct SidecarCurveKey {
        t: f32,
        v: f32,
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
        /// Sync-группы (51f): клип → имя группы фазовых часов мира
        /// ([`graphon_render::anim::SyncGroups`]); члены группы ходят
        /// «шаг в шаг», время = групповая фаза × длительность.
        #[serde(default)]
        sync_groups: std::collections::BTreeMap<String, String>,
        /// Кривые параметров (51g): клип → {имя кривой → ключи (t, v)}.
        /// Треки значений (вес хитбокса и т.п.) — шина anim_curves.
        #[serde(default)]
        curves: std::collections::BTreeMap<
            String,
            std::collections::BTreeMap<String, Vec<SidecarCurveKey>>,
        >,
    }

    let sidecar_path = source.with_extension("anim.yaml");
    let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
        return Vec::new();
    };
    let parsed: Sidecar = match serde_yaml_ng::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            log::warn!(
                "gem: {} — sidecar событий не прочитан: {e}",
                sidecar_path.display()
            );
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
        // Sync-группа (51f): имя часов группы.
        if let Some(g) = parsed.sync_groups.get(&clip.name) {
            clip.sync_group = Some(g.clone());
        }
        // Кривые параметров (51g): {имя кривой → ключи (t, v)} — список
        // джойнт-независимых треков значений клипа.
        if let Some(map) = parsed.curves.get(&clip.name) {
            clip.curves = map
                .iter()
                .map(|(name, keys)| graphon_render::anim::AnimCurve {
                    name: name.clone(),
                    times: keys.iter().map(|k| k.t).collect(),
                    values: keys.iter().map(|k| k.v).collect(),
                })
                .collect();
        }
    }
    if applied > 0 {
        log::info!(
            "gem: {} — {applied} событий в клипы",
            sidecar_path.display()
        );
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
        let mut m = graphon_render::pose_mod::FeetLockModifier::new(chain, feet.contact.clone());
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
            let before: usize = clips
                .iter()
                .map(|c| c.channels.iter().map(|ch| ch.times.len()).sum::<usize>())
                .sum();
            let after: usize = reduced
                .iter()
                .map(|c| c.channels.iter().map(|ch| ch.times.len()).sum::<usize>())
                .sum();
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
/// sync_group: локомоция  # спейс-член фазовых часов (51f), опционально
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
        /// Sync-группа (51f): часы мира, фазу которых спейс читает.
        #[serde(default)]
        sync_group: Option<String>,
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
        log::warn!(
            "gem: {} — ни один сэмпл не разрешён",
            sidecar_path.display()
        );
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
        sync_group: parsed.sync_group,
    })
}

/// Секции-монтажи из SIDEcar `<stem>.anim.yaml` рядом с ИСТОЧНИКОМ (51a),
/// того же файла, что и события. Формат (клип-локальные секунды):
///
/// ```yaml
/// sections:
///   - { name: вход, clip: Attack, start: 0.0, end: 0.6, next: удар }
///   - { name: удар, clip: Attack, start: 0.8, end: 1.2 }
/// ```
///
/// `next` — имя секции того же реестра (можно не задать); имена клипов и
/// next резолвятся по индексам (не найдено — warn, запись пропущена; битый
/// next — секция без хвоста). Уходит в .gesk блоком SECT — sidecar нужен
/// только на конверсии, дообывать/менять реестр скриптам не требуется.
/// Файла нет/секций нет — пусто; битый yaml — warn и пусто.
pub(crate) fn load_sections_sidecar(
    source: &Path,
    clips: &[graphon_render::anim::Clip],
) -> Vec<graphon_render::anim::ClipSection> {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct SidecarSection {
        name: String,
        clip: String,
        #[serde(default)]
        start: f32,
        end: Option<f32>, // не задано — до конца клипа
        next: Option<String>,
    }
    #[derive(Deserialize)]
    struct Sidecar {
        #[serde(default)]
        sections: Vec<SidecarSection>,
    }

    let sidecar_path = source.with_extension("anim.yaml");
    let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
        return Vec::new();
    };
    let parsed: Sidecar = match serde_yaml_ng::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            log::warn!(
                "gem: {} — sidecar секций не прочитан: {e}",
                sidecar_path.display()
            );
            return Vec::new();
        }
    };
    if parsed.sections.is_empty() {
        return Vec::new();
    }
    // Проход 1: базовые секции + имя цепочки next. Битая запись (клипа нет,
    // окно вывернуто) — warn и дырка, чтобы slot-индексы реестра остались
    // релевантными для карт next живых секций.
    struct Slot {
        section: graphon_render::anim::ClipSection,
        dead: bool,
        next_name: Option<String>,
    }
    let mut slots: Vec<Slot> = Vec::with_capacity(parsed.sections.len());
    let mut by_name: std::collections::BTreeMap<String, usize> = Default::default();
    for (slot_idx, s) in parsed.sections.into_iter().enumerate() {
        by_name.insert(s.name.clone(), slot_idx);
        let next_name = s.next;
        let (section, dead) = match clips.iter().position(|c| c.name == s.clip) {
            Some(clip) => {
                let end = s.end.unwrap_or(clips[clip].duration);
                if !s.start.is_finite() || !end.is_finite() || end < s.start {
                    log::warn!(
                        "gem: {} — секция «{}»: окно [{}, {}] вывернуто, секция пропущена",
                        sidecar_path.display(),
                        s.name,
                        s.start,
                        end
                    );
                    (
                        graphon_render::anim::ClipSection {
                            name: s.name,
                            clip,
                            start: s.start,
                            end,
                            next: None,
                        },
                        true,
                    )
                } else {
                    (
                        graphon_render::anim::ClipSection {
                            name: s.name,
                            clip,
                            start: s.start,
                            end,
                            next: None,
                        },
                        false,
                    )
                }
            }
            None => {
                log::warn!(
                    "gem: {} — клип «{}» секции «{}» не найден, секция пропущена",
                    sidecar_path.display(),
                    s.clip,
                    s.name
                );
                (
                    graphon_render::anim::ClipSection {
                        name: s.name,
                        clip: 0,
                        start: 0.0,
                        end: 0.0,
                        next: None,
                    },
                    true,
                )
            }
        };
        slots.push(Slot {
            section,
            dead,
            next_name,
        });
    }
    // Проход 2: next — имя секции реестра → её slot-индекс (повтор имён —
    // последний wins; циклы срезает рантайм-резолвер 51a).
    let mut alive: Vec<(usize, graphon_render::anim::ClipSection)> = Vec::new();
    for (slot_idx, slot) in slots.iter().enumerate() {
        if slot.dead {
            continue;
        }
        let mut item = slot.section.clone();
        item.next = slot.next_name.as_deref().and_then(|name| {
            let target = by_name.get(name).copied();
            if target.is_none() {
                log::warn!(
                    "gem: {} — секция «{}»: цепочка next «{name}» не найдена в реестре",
                    sidecar_path.display(),
                    item.name
                );
            }
            target
        });
        alive.push((slot_idx, item));
    }
    // Remap: slot-индексы → компактные индексы выживших.
    let mut remap: Vec<usize> = vec![usize::MAX; slots.len()];
    for (final_idx, (slot_idx, _)) in alive.iter().enumerate() {
        remap[*slot_idx] = final_idx;
    }
    for (_, item) in alive.iter_mut() {
        item.next = item
            .next
            .and_then(|slot_idx| remap.get(slot_idx).copied())
            .filter(|&fi| fi != usize::MAX);
    }
    alive.into_iter().map(|(_, item)| item).collect()
}

/// Теги клипов из sidecar `<stem>.anim.yaml` (51b), того же файла, что и
/// события. Формат:
///
/// ```yaml
/// tags:
///   Run: [run, rifle]
///   Idle: [покой]
/// ```
///
/// Имена клипов резолвятся в индексы (регистр не важен, как GRAPHON_ANIM_CLIP;
/// не найдено — warn, запись пропущена). Уходит в .gesk блоком TAGS на
/// конверсии — sidecar нужен только при импорте. Файла нет/тегов нет —
/// пусто; битый yaml — warn и пусто.
pub(crate) fn load_tags_sidecar(
    source: &Path,
    clips: &[graphon_render::anim::Clip],
) -> Vec<Vec<String>> {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Sidecar {
        #[serde(default)]
        tags: std::collections::BTreeMap<String, Vec<String>>,
    }

    let sidecar_path = source.with_extension("anim.yaml");
    let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
        return Vec::new();
    };
    let parsed: Sidecar = match serde_yaml_ng::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            log::warn!(
                "gem: {} — sidecar тегов не прочитан: {e}",
                sidecar_path.display()
            );
            return Vec::new();
        }
    };
    if parsed.tags.is_empty() {
        return Vec::new();
    }
    let mut out = vec![Vec::new(); clips.len()];
    for (clip_name, tags) in parsed.tags {
        let Some(idx) = clips
            .iter()
            .position(|c| c.name.to_lowercase() == clip_name.to_lowercase())
        else {
            log::warn!(
                "gem: {} — теги писать некуда: клип «{clip_name}» не найден",
                sidecar_path.display()
            );
            continue;
        };
        for tag in tags {
            if !tag.trim().is_empty() {
                out[idx].push(tag);
            }
        }
    }
    out
}

/// Наложить sidecar-покраску (П5а): уровень 0 (LOD0) по точному имени
/// меша, поверх COLOR_0 из source. Несовпадение длин (sidecar от другой
/// геометрии) — warn и пропуск: покраска не роняет конверсию.
fn apply_gem_paint(paint: Option<&PaintSet>, name: &str, cpu: &mut CpuMesh) {
    apply_gem_paint_level(paint, name, 0, &mut cpu.vertices);
}

/// Наложить КОНКРЕТНЫЙ уровень sidecar (П5d): 0 — базовый меш,
/// 1.. — LOD-уровни того же меша (у нативного `.gem` все уровни файла —
/// в одном sidecar-записи; уровни не делят друг друга по диапазонам).
/// Отсутствующий уровень — покраска уровня не применяется.
fn apply_gem_paint_level(
    paint: Option<&PaintSet>,
    name: &str,
    level: usize,
    vertices: &mut Vec<[f32; 15]>,
) {
    let Some(colors) = paint
        .and_then(|p| p.levels_of(name))
        .and_then(|levels| levels.get(level))
    else {
        return;
    };
    if !paint::apply_paint_level(colors, vertices) {
        log::warn!(
            "gem: {name}: sidecar-покраска уровня {level}: {} цветов на {} вершин — пропущена",
            colors.len(),
            vertices.len()
        );
    }
}

/// Сбор LOD-уровней 1..n группы (49b) для записи в файл LOD0: прямое
/// извлечение без скина, sidecar-покраска уровня (ключ — авторское имя
/// субмеши, уровень 0 её записи, П5d), бейк rot/scale узла уровня (BL2;
/// у LOD0 матрицу компонует мир), число секций == LOD0 (иначе drop + warn),
/// кап MAX_MESH_LODS. `settings` — настройки импорта: runtime-конверсия
/// применяет их к уровням, первоклассный экспорт (16c) — нет (экспорт —
/// честная копия source). Возвращает (имя члена, геометрия, поверхности).
fn collect_lod_levels(
    src: &crate::gltf::GltfSource,
    path_str: &str,
    paint: Option<&PaintSet>,
    settings: Option<&crate::asset_ids::ImportSettings>,
    base: &str,
    surface_count: usize,
    levels: &[(u32, String)],
) -> Vec<(String, CpuMesh, Vec<MeshSurface>)> {
    let mut lods = Vec::new();
    for (k, member) in levels.iter().skip(1) {
        if lods.len() + 1 >= graphon_render::mesh::MAX_MESH_LODS {
            log::warn!("lod: «{base}» уровень {k} сверх капа — отброшен");
            break;
        }
        let Ok((mut cpu_k, surfaces_k, mut morphs_k)) =
            crate::gltf::extract_mesh_from(src, path_str, Some(member))
        else {
            log::warn!("lod: «{base}» уровень {k} «{member}» не прочитан — отброшен");
            continue;
        };
        if let Some(s) = settings {
            crate::gltf::apply_import_settings(&mut cpu_k, &mut morphs_k, s);
        }
        apply_gem_paint_level(paint, member, 0, &mut cpu_k.vertices);
        if let Some(m) = crate::gltf::node_rot_scale_of_ref(&format!("file:{path_str}#{member}")) {
            crate::gltf::bake_world_matrix(&mut cpu_k, &m);
        }
        let sc = if surfaces_k.is_empty() {
            1
        } else {
            surfaces_k.len()
        };
        if sc != surface_count {
            log::warn!(
                "lod: «{base}» уровень {k} «{member}» — секций {sc} против {surface_count} у LOD0, отброшен"
            );
            continue;
        }
        lods.push((member.clone(), cpu_k, surfaces_k));
    }
    lods
}

/// Группировка имён визуальных мешей по LOD-суффиксам (49b) для записи
/// файлов: группа ≥2 уровней — один файл на LOD0 (уровни блоками
/// LODS/LODV/LODI), члены группы (в т.ч. за капом перенумерации) своих
/// файлов не получают. Возвращает (группы по имени LOD0, член → имя LOD0).
pub(crate) fn lod_group_maps(
    names: &[String],
) -> (
    std::collections::HashMap<String, (String, Vec<(u32, String)>)>,
    std::collections::HashMap<String, String>,
) {
    let mut groups: std::collections::HashMap<String, (String, Vec<(u32, String)>)> =
        std::collections::HashMap::new();
    let mut member_of: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for name in names {
        if let Some((base, levels)) = crate::world::lod_group_of(names, name) {
            if levels.len() >= 2 {
                let lod0 = levels[0].1.clone();
                if name == &lod0 {
                    groups.insert(lod0, (base, levels));
                } else {
                    member_of.insert(name.clone(), lod0);
                }
            }
        }
    }
    (groups, member_of)
}

/// Конвертирует ВСЕ меши glTF-файла в `.gem` (+ `.gesk` на скелет) и
/// возвращает `LoadedMesh` меша `want` (None — первый). Отпечаток source
/// и sidecar-покраски пишется в `.meta` после успешной записи всех файлов.
fn convert_all(
    meta_source: &Path,
    gltf_path: &Path,
    want: Option<&str>,
) -> Result<LoadedMesh, String> {
    let names = crate::content_browser::read_visual_mesh_names(gltf_path);
    if names.is_empty() {
        return Err(format!(
            "gem: {} — мешей нет или файл не читается",
            gltf_path.display()
        ));
    }
    let want_name = want.map(str::to_string).unwrap_or_else(|| names[0].clone());
    // LOD-группы (49b) → один .gem: субмеши `<base>_LOD<k>` (≥2 уровня в
    // группе) запекаются в файл LOD0 блоками LODS/LODV/LODI; отдельные
    // runtime-.gem членов группы не пишутся.
    let (lod_groups, lod_member_of) = lod_group_maps(&names);
    // Запрос члена группы возвращает группу: файл LOD0 уже несёт уровни.
    let want_name = lod_member_of.get(&want_name).cloned().unwrap_or(want_name);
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
    // П5а: sidecar читается один раз на файл (наложение — по точному
    // имени меша), отпечаток пишется в .meta после записи .gem. Отпечаток
    // снимается сразу даже с битого sidecar — иначе None против Some(фп)
    // зацикливает переконверсию; починка sidecar меняет отпечаток и
    // перекрашивает.
    let paint_set = paint::read_paint_sidecar(meta_source);
    let paint_fp = paint::paint_fingerprint(meta_source);
    // П1: source открывается один раз (полный парс документа и буферов),
    // извлечение мешей идёт по ссылке — N мешей раньше парсились N раз.
    let path_str = gltf_path.to_str().unwrap_or_default();
    let src = crate::gltf::open_gltf_source(gltf_path)?;
    for name in &names {
        if lod_member_of.contains_key(name) {
            continue; // уровень группы — запечён в файл LOD0
        }
        let group = lod_groups.get(name);
        // Скин-путь с фолбэком на статичный; морфы несут оба (16g). Фолбэк
        // не молчит: причина провала скина пишется в лог (иначе битый скин
        // выглядит как «просто статичный меш»).
        let loaded = match crate::gltf::extract_skin_from(&src, path_str, Some(name)) {
            Ok((mut cpu, mut skin, surfaces, mut morphs)) => {
                crate::gltf::apply_import_settings(&mut cpu, &mut morphs, &settings);
                apply_gem_paint(paint_set.as_ref(), name, &mut cpu);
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
                        apply_gem_paint(paint_set.as_ref(), name, &mut cpu);
                        (cpu, None, surfaces, morphs)
                    })
            }
        };
        let Some((cpu, mut skin, surfaces, morphs)) = loaded else {
            continue;
        };
        // Уровни 1..n LOD-группы (49b): общий тракт со сборкой у экспорта
        // (16c) — см. collect_lod_levels.
        let mut lods: Vec<(String, CpuMesh, Vec<MeshSurface>)> = Vec::new();
        if let Some((base, levels)) = group {
            if skin.is_some() || morphs.is_some() {
                log::info!("lod: «{name}» со скином/морфами — уровни не собираются (только LOD0)");
            } else {
                let surface_count = if surfaces.is_empty() {
                    1
                } else {
                    surfaces.len()
                };
                lods = collect_lod_levels(
                    &src,
                    path_str,
                    paint_set.as_ref(),
                    Some(&settings),
                    name,
                    surface_count,
                    levels,
                );
            }
            // Миграция на файловую схему: мусор старой (отдельный .gem на
            // члена группы) удаляется — имена детерминированы fnv1a имени.
            for n in &names {
                if *n == *name {
                    continue;
                }
                if let Some((b, _)) = crate::world::parse_lod_suffix(n) {
                    if b == base.as_str() {
                        let stale = runtime_gem_path(meta_source, uid, n);
                        if stale.is_file() {
                            if let Err(e) = std::fs::remove_file(&stale) {
                                log::warn!(
                                    "lod: мусор старой схемы {} не удалён: {e}",
                                    stale.display()
                                );
                            }
                        }
                    }
                }
            }
        }
        // Коллизии из source (П3): UCX_/UBX_/USP_-субмеши этого меша.
        let mut cols = crate::gltf::collision_shapes_from(&src, path_str, name);
        crate::gltf::apply_import_settings_cols(&mut cols, &settings);
        // Sidecar-события, модификаторы и секции (31b/32a/51a): вшиваются
        // в клипы/скин до записи .gesk и до возврата in-memory меша.
        if let Some(s) = skin.as_mut() {
            let mut clips = (*s.clips).clone();
            let mods = apply_event_sidecar(meta_source, &s.skeleton, &mut clips);
            s.clips = std::sync::Arc::new(clips);
            s.modifiers = mods;
            s.blend_spaces = load_bspace_sidecar(meta_source, &s.clips)
                .into_iter()
                .collect();
            s.sections = load_sections_sidecar(meta_source, &s.clips);
            s.clip_tags = load_tags_sidecar(meta_source, &s.clips);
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
                    &skin.sections,
                    &skin.clip_tags,
                )?;
                // Отдельные файлы клипов (AN2) — рядом с ИСТОЧНИКОМ: merge
                // при загрузке скина берёт .gean из его папки (AN1).
                write_clip_assets(
                    meta_source.parent().unwrap_or_else(|| Path::new(".")),
                    &meta_source
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    &skel_name,
                    skin.skeleton.num_joints(),
                    &reduced,
                    &skin.clip_tags,
                );
                // Ассет скелета (52a) — рядом с source, рядом с .gean.
                write_skeleton_asset(
                    meta_source.parent().unwrap_or_else(|| Path::new(".")),
                    &meta_source
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    &skel_name,
                    &skin.skeleton,
                );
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
        let lod_sources: Vec<gem::GemLodSource> = lods
            .iter()
            .map(|(_, c, s)| gem::GemLodSource {
                cpu: c,
                surfaces: s,
            })
            .collect();
        gem::write_mesh_full(
            &runtime_gem_path(meta_source, uid, name),
            name,
            &cpu,
            &surfaces,
            &lod_sources,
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
                lods: lods
                    .into_iter()
                    .map(|(member, cpu, surfaces)| graphon_render::mesh::MeshLod {
                        name: member,
                        cpu,
                        surfaces,
                    })
                    .collect(),
                cols,
            });
        }
    }

    if !asset_ids::set_runtime_info_with_glb(
        meta_source,
        refreshed.record.hash.unwrap_or_default(),
        Some(asset_ids::settings_fingerprint(&settings)),
        asset_ids::file_fingerprint(gltf_path).unwrap_or_default(),
        paint_fp,
    ) {
        log::warn!(
            "gem: {} — .meta не обновлён, конверсия повторится",
            meta_source.display()
        );
    }
    log::info!(
        "gem: {} → {} мешей в .runtimes",
        gltf_path.display(),
        names.len()
    );
    result.ok_or_else(|| {
        format!(
            "gem: {} — меш «{want_name}» не сконвертирован",
            gltf_path.display()
        )
    })
}

/// Загрузка меша glTF/GLB через runtime-.gem: свежий — читается напрямую,
/// устаревший/битый — конверсия всех мешей файла (glTF парсится заново).
///
/// Канонизация LOD-группы (49b): запрос члена `#base_LODk` резолвится в
/// файл LOD0 — уровни 1..n печёт конверсия в его .gem, отдельных файлов
/// членов нет. Пин уровня ставит `lod_pin_of_ref` на инстанс отдельно,
/// здесь решается только путь к файлу. Парс имён — только для
/// LOD-суффиксных имён (дешёвый отсев по строке без JSON-парса).
pub fn load_via_gem(
    meta_source: &Path,
    gltf_path: &Path,
    want: Option<&str>,
) -> Result<LoadedMesh, String> {
    let started = std::time::Instant::now();
    // Б1 (билд): source не входит в data/ — runtime-.gem рядом с .meta
    // (сборщик кладёт .meta-сайдкары). Свежесть по записанному хэшу не
    // проверить (файла нет) — доверяем билду; имя меша — из ссылки.
    if !meta_source.is_file() {
        return load_runtime_only_gem(meta_source, want);
    }
    // Имя первого меша известно только из файла (synthetic mesh_N — тоже
    // по порядку), поэтому want = None требует дешёвого JSON-парса имён.
    let mut name = match want {
        Some(n) => n.to_string(),
        None => crate::content_browser::read_visual_mesh_names(gltf_path)
            .into_iter()
            .next()
            .ok_or_else(|| format!("gem: {} — мешей нет", gltf_path.display()))?,
    };
    if crate::world::parse_lod_suffix(&name).is_some() {
        let names = crate::content_browser::read_visual_mesh_names(gltf_path);
        if let Some((_, levels)) = crate::world::lod_group_of(&names, &name) {
            if levels.len() >= 2 {
                name = levels[0].1.clone();
            }
        }
    }
    if let Some(gem_path) = fresh_gem_path(meta_source, gltf_path, &name) {
        match load_gem_full(&gem_path) {
            Ok(found) => {
                log::debug!("gem ← {}: {:.1?}", gem_path.display(), started.elapsed());
                return Ok(found);
            }
            // Битый/неполный .gem — не ошибка загрузки, а повод переконвертировать.
            Err(err) => {
                log::warn!(
                    "gem: {} битый ({err}) — переконвертирую",
                    gem_path.display()
                )
            }
        }
    }
    convert_all(meta_source, gltf_path, Some(&name))
}

/// Загрузка runtime-.gem без исходника (Б1, билд): .meta-сайдкар source →
/// uid → `.runtimes/<hex>/<uid>_<fnv имени>.gem`. Имя берётся из ссылки
/// (`want`), LOD-ссылки канонизируются эвристикой (base / base_LOD0 —
/// имена из источника недоступны). Ничего не нашлось — ошибка с понятным
/// текстом (сборка битая: runtime не доехал).
fn load_runtime_only_gem(meta_source: &Path, want: Option<&str>) -> Result<LoadedMesh, String> {
    let meta = asset_ids::read_meta(meta_source).ok_or_else(|| {
        format!(
            "gem: {} — нет ни источника, ни .meta-сайдкара",
            meta_source.display()
        )
    })?;
    // Кандидаты имён: само want, LOD-база, LOD0-член группы.
    let mut names: Vec<String> = Vec::new();
    if let Some(w) = want {
        names.push(w.to_string());
        if let Some((base, _)) = crate::world::parse_lod_suffix(w) {
            names.push(base.clone());
            names.push(format!("{base}_LOD0"));
        }
    }
    names.sort();
    names.dedup();
    for n in &names {
        let gem = runtime_gem_path(meta_source, meta.uid, n);
        if gem.is_file() {
            log::debug!("gem ← runtime {} (источника в билде нет)", gem.display());
            return load_gem_full(&gem);
        }
    }
    // want не задан / имена не подошли — первый .gem из runtime-папки.
    let dir = runtime_dir(meta_source, meta.uid);
    if let Ok(read) = std::fs::read_dir(&dir) {
        let mut gems: Vec<PathBuf> = read
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gem")))
            .collect();
        gems.sort();
        if let Some(gem) = gems.first() {
            log::warn!(
                "gem: имя меша не разрешилось ({want:?}) — беру первый runtime: {}",
                gem.display()
            );
            return load_gem_full(gem);
        }
    }
    Err(format!(
        "gem: {} — источника нет, runtime-.gem не найден (uid {:016x})",
        meta_source.display(),
        meta.uid
    ))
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
    /// LOD-уровни 1..n группы (49b) — у файла LOD0; пусто — одноуровневый.
    pub lods: Vec<graphon_render::mesh::MeshLod>,
}

/// Запечь мировую матрицу в коллизионные формы (BL2-экспорт статики):
/// центры и точки — как вершины; полуразмеры бокса и радиус сферы —
/// по длинам столбцов 3×3 (ось-выровненная аппроксимация масштаба).
fn bake_world_matrix_cols(cols: &mut [graphon_render::gem::CollisionShape], m: &glam::Mat4) {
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
        (*m * glam::Vec4::new(p[0], p[1], p[2], 1.0))
            .truncate()
            .to_array()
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
/// LOD-группа (49b) печётся одним файлом — `<stem>_<имя LOD0>.gem` с
/// уровнями 1..n (те же правила, что у runtime-конверсии: покраска уровня
/// по имени субмеши, BL2-бейк узла, число секций == LOD0, кап уровней);
/// мусор прежней схемы (по файлу на члена) удаляется. Повторный экспорт
/// ПЕРЕЗАПИСЫВАЕТ свои канонические имена (как реимпорт Unigine): источник
/// изменился — файлы обновляются, мусор не копится.
/// `paint_owner` — файл, чей sidecar `<paint_owner>.paint` несёт цвета
/// (П5а): для .blend это .blend, а не промежуточный GLB; для glTF — сами
/// source. Наложение — уровень 0 (LOD0) по точному имени меша, уровни
/// 1..n — по имени субмеши-члена (П5d).
pub fn export_source_gems(source: &Path, paint_owner: &Path) -> Result<Vec<ExportedMesh>, String> {
    let names = crate::content_browser::read_visual_mesh_names(source);
    if names.is_empty() {
        return Err(format!(
            "gem: {} — мешей нет или файл не читается",
            source.display()
        ));
    }
    let stem = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mesh".to_string());
    let dir = source.parent().unwrap_or(Path::new(".")).to_path_buf();

    let mut written_skeletons: Vec<(String, String)> = Vec::new();
    let mut out = Vec::new();
    // П5а: sidecar читается один раз на файл (как в convert_all): уровень 0
    // (LOD0) — по имени меша, уровни 1..n — по имени субмеши-члена (П5d).
    let paint_set = paint::read_paint_sidecar(paint_owner);
    // П1: один парс source на весь экспорт (как в convert_all).
    let src = crate::gltf::open_gltf_source(source)?;
    let path_str = source.to_str().unwrap_or_default();
    // LOD-группы (49b) → один .gem на группу (файл LOD0 несёт уровни).
    let (lod_groups, lod_member_of) = lod_group_maps(&names);
    for name in &names {
        if lod_member_of.contains_key(name) {
            continue; // уровень группы — запечён в файл LOD0
        }
        let group = lod_groups.get(name);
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
        let Some((mut cpu, mut skin, surfaces, morphs)) = loaded else {
            continue;
        };
        apply_gem_paint(paint_set.as_ref(), name, &mut cpu);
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
            s.clip_tags = load_tags_sidecar(source, &s.clips);
        }
        // Первоклассный .gem (BL2): у статики поворот и масштаб автора
        // запекаются в вершины экспорта, пивот остаётся в нуле; у скина
        // геометрия остаётся в пространстве арматуры. Коллизии (П3) —
        // в то же пространство, что и геометрия.
        if skin.is_none() {
            let ref_str = format!("file:{}#{name}", source.display());
            if let Some(m) = crate::gltf::node_rot_scale_of_ref(&ref_str) {
                crate::gltf::bake_world_matrix(&mut cpu, &m);
                bake_world_matrix_cols(&mut cols, &m);
            }
        }
        // Уровни 1..n LOD-группы (49b) — общий тракт с runtime-конверсией,
        // без настроек импорта (экспорт — честная копия source).
        let mut lods: Vec<(String, CpuMesh, Vec<MeshSurface>)> = Vec::new();
        if let Some((base, levels)) = group {
            if skin.is_some() || morphs.is_some() {
                log::info!("lod: «{name}» со скином/морфами — уровни не собираются (только LOD0)");
            } else {
                let surface_count = if surfaces.is_empty() {
                    1
                } else {
                    surfaces.len()
                };
                lods = collect_lod_levels(
                    &src,
                    path_str,
                    paint_set.as_ref(),
                    None,
                    name,
                    surface_count,
                    levels,
                );
            }
            // Миграция на файловую схему: пофайловые экспорты членов группы
            // (прежняя схема) удаляются — имена детерминированы правилом
            // `<stem>_<имя>.gem`.
            for n in &names {
                if *n == *name {
                    continue;
                }
                if let Some((b, _)) = crate::world::parse_lod_suffix(n) {
                    if b == base.as_str() {
                        let stale = dir.join(format!("{stem}_{}.gem", sanitize_file_part(n)));
                        if stale.is_file() {
                            if let Err(e) = std::fs::remove_file(&stale) {
                                log::warn!(
                                    "gem: мусор старой схемы {} не удалён: {e}",
                                    stale.display()
                                );
                            }
                        }
                    }
                }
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
                        &skin.sections,
                        &skin.clip_tags,
                    )?;
                    // Отдельные файлы клипов (AN2) — рядом с .gem/.gesk.
                    write_clip_assets(
                        &dir,
                        &stem,
                        &skel_name,
                        skin.skeleton.num_joints(),
                        &reduced,
                        &skin.clip_tags,
                    );
                    // Ассет скелета (52a) — рядом с .gem/.gesk/.gean.
                    write_skeleton_asset(&dir, &stem, &skel_name, &skin.skeleton);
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
        let lod_sources: Vec<graphon_render::gem::GemLodSource> = lods
            .iter()
            .map(|(_, c, s)| graphon_render::gem::GemLodSource {
                cpu: c,
                surfaces: s,
            })
            .collect();
        graphon_render::gem::write_mesh_full(
            &path,
            name,
            &cpu,
            &surfaces,
            &lod_sources,
            skin_src.as_ref(),
            morphs.as_ref(),
            &cols,
        )?;
        out.push(ExportedMesh {
            path,
            name: name.clone(),
            cpu,
            skin,
            morphs: morphs.map(std::sync::Arc::new),
            surfaces,
            cols,
            lods: lods
                .into_iter()
                .map(|(member, cpu, surfaces)| graphon_render::mesh::MeshLod {
                    name: member,
                    cpu,
                    surfaces,
                })
                .collect(),
        });
    }
    if out.is_empty() {
        return Err(format!(
            "gem: {} — ни один меш не экспортирован",
            source.display()
        ));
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
            curves: Vec::new(),
            sync_group: None,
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
        assert!(matches!(
            mods[0],
            graphon_render::pose_mod::PoseModifier::Aim(_)
        ));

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

    /// Секции-монтажи из sidecar (51a): резолв клипов/next по именам,
    /// дефолт конца — длительность клипа, битые записи пропускаются с
    /// сохранением индексов реестра.
    #[test]
    fn sidecar_sections_resolve_names_and_defaults() {
        let dir = std::env::temp_dir().join(format!("ge_sect_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "sections:\n  - { name: вход, clip: Attack, start: 0.0, end: 0.6, next: удар }\n  - { name: удар, clip: Attack, start: 0.8 }\n  - { name: битый, clip: Может vanish, start: 0.0 }\n  - { name: вывернуто, clip: Attack, start: 2.0, end: 1.0, next: вход }\n  - { name: луп, clip: Attack, start: 0.2, end: 0.5, next: нет таковой }\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let clips = vec![mk("Attack", 2.0)];
        let sections = load_sections_sidecar(&source, &clips);
        // Битое имя/вывернутое окно/битый next-имя: выходят из реестра, но
        // слоты их съедаются — индексы живых не разъехались.
        assert_eq!(sections.len(), 3, "{sections:?}");
        assert_eq!(sections[0].name, "вход");
        assert_eq!(sections[0].clip, 0);
        assert!((sections[0].start - 0.0).abs() < 1e-6);
        assert!((sections[0].end - 0.6).abs() < 1e-6);
        assert_eq!(sections[0].next, Some(1), "next по имени → «удар»");
        // «удар»: нет end — дефолт до конца клипа (2.0).
        assert_eq!(sections[1].name, "удар");
        assert!((sections[1].end - 2.0).abs() < 1e-6);
        assert_eq!(sections[1].next, None);
        // «луп»: битая цепочка next отсечена.
        assert_eq!(sections[2].name, "луп");
        assert_eq!(sections[2].next, None);

        // Нет секций в sidecar — пусто.
        std::fs::write(dir.join("hero.anim.yaml"), "root_motion: [Attack]\n").unwrap();
        assert!(load_sections_sidecar(&source, &clips).is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Теги клипов из sidecar (51b): резолв клипов по именам (регистр не
    /// важен), битые записи пропускаются, пусто — размер по клипам.
    #[test]
    fn sidecar_tags_resolve_names() {
        let dir = std::env::temp_dir().join(format!("ge_tags_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "tags:\n  run: [run, rifle]\n  ЗАСЕХ: []\n  никогда: [нельзя]\n  Idle:\n    - покой\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let clips = vec![mk("Run", 3.0), mk("Idle", 2.0)];
        let tags = load_tags_sidecar(&source, &clips);
        assert_eq!(tags.len(), 2, "выровнен по клипам: {tags:?}");
        assert_eq!(tags[0].len(), 2);
        assert_eq!(tags[0][1], "rifle");
        assert_eq!(tags[1], vec!["покой".to_string()], "сценарный список");

        // Нет тегов в sidecar — пусто (размер пустой, не по клипам).
        std::fs::write(dir.join("hero.anim.yaml"), "root_motion: [Run]\n").unwrap();
        assert!(load_tags_sidecar(&source, &clips).is_empty());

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
            curves: Vec::new(),
            sync_group: None,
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
                curves: Vec::new(),
                sync_group: None,
            },
            graphon_render::anim::Clip {
                name: "Run".into(),
                duration: 1.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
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

    /// Sidecar `.anim.yaml`: sync-группы (51f) — клип → имя часов мира;
    /// клип вне списка остаётся без группы.
    #[test]
    fn sidecar_sync_groups_mapping() {
        let dir = std::env::temp_dir().join(format!("ge_sg_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "sync_groups:\n  Run: локомоция\n  Walk: локомоция\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mut clips = vec![mk("Run", 1.0), mk("Idle", 2.0), mk("Walk", 0.5)];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert!(mods.is_empty());
        assert_eq!(clips[0].sync_group.as_deref(), Some("локомоция"));
        assert_eq!(clips[1].sync_group, None, "Idle вне списка — без часов");
        assert_eq!(clips[2].sync_group.as_deref(), Some("локомоция"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.bspace.yaml`: sync_group спейса (51f) — опционально.
    #[test]
    fn sidecar_bspace_sync_group() {
        let dir = std::env::temp_dir().join(format!("ge_bsg_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.bspace.yaml"),
            "sync_group: локомоция\naxes:\n  - { name: Speed, min: 0, max: 600 }\nsamples:\n  - { clip: Run, values: [400] }\n",
        )
        .unwrap();
        let clips = vec![graphon_render::anim::Clip {
            name: "Run".into(),
            duration: 1.0,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: vec![],
            sync_group: None,
        }];
        let space = load_bspace_sidecar(&source, &clips).expect("спейс прочитан");
        assert_eq!(space.sync_group.as_deref(), Some("локомоция"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.anim.yaml`: кривые параметров (51g) — клип → {имя →
    /// ключи (t, v)}; треки значений попадают в клип для шины anim_curves.
    #[test]
    fn sidecar_curves_parse() {
        let dir = std::env::temp_dir().join(format!("ge_cv_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "curves:\n  Attack:\n    хитбокс:\n      - { t: 0.0, v: 0.0 }\n      - { t: 1.4, v: 1.0 }\n      - { t: 2.0, v: 0.0 }\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: vec![],
            sync_group: None,
        };
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mut clips = vec![mk("Attack", 2.0), mk("Idle", 1.0)];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert!(mods.is_empty());
        assert_eq!(clips[0].curves.len(), 1);
        let c = &clips[0].curves[0];
        assert_eq!(c.name, "хитбокс");
        assert_eq!(c.times, vec![0.0, 1.4, 2.0]);
        assert_eq!(c.values, vec![0.0, 1.0, 0.0]);
        assert!(clips[1].curves.is_empty(), "Idle без кривых");
        // Сэмпла клипа: пик в 1.4 — линейная интерполяция сэмплера.
        assert!((clips[0].curve_at("хитбокс", 1.4) - 1.0).abs() < 1e-6);
        assert!(
            (clips[0].curve_at("хитбокс", 0.7) - 0.5).abs() < 1e-6,
            "полувыход"
        );
        assert!(
            (clips[0].curve_at("нет такой", 0.5) - 0.0).abs() < 1e-6,
            "нет кривой — 0"
        );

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
        let (pq, pb) = (
            quant.len() as f64 / raw.len() as f64,
            both.len() as f64 / raw.len() as f64,
        );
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
        let gem_path =
            fresh_gem_path(&source, &source, "fox1").expect("gem свежий после конверсии");
        assert!(gem_path.is_file());
        let lm2 = load_gem_full(&gem_path).expect("gem читается");
        assert_eq!(lm2.cpu.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(lm2.skin.expect("скин").clips.len(), 3);

        // Диспетчер world.rs даёт тот же контент по обычной ссылке.
        let r#ref = format!("file:{}#fox1", source.display());
        let (name, loaded) = crate::world::load_file_mesh_full(&r#ref).expect("диспетчер");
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
    /// k-OBB (прокси GI/PT): .blend дерева проходит полный путь диспетчера
    /// (тот же, что дроп в сцену) и replace_full выводит коробки из
    /// запечённого TriBvh: 10277 треуг. → кап MAX_K_OBB. Регрессия цепочки
    /// source → runtime-.gem → bvh → obb_k на реальном ассете репозитория.
    #[test]
    fn tree_blend_loads_with_k_obb_proxies() {
        let source = repo_path("assets/test_opasity/tree.blend");
        if !source.is_file() {
            return;
        }
        let (_, lm) = crate::world::load_file_mesh_full(&format!(
            "file:{}#Anomaly_tree_01_LOD0",
            source.display()
        ))
        .expect("загрузка дерева");
        assert!(lm.bvh.is_some(), "BVH из runtime-.gem обязан приехать");
        let mut lib = graphon_render::mesh::MeshLibrary::procedural();
        let id = lib.push("tree".into(), lm.cpu.clone());
        assert!(lib.replace_full(
            id,
            lm.cpu,
            lm.skin,
            lm.morphs,
            lm.bvh,
            lm.surfaces,
            lm.lods,
            lm.cols,
        ));
        assert_eq!(
            lib.asset(id).obb_k.len(),
            graphon_render::mesh::MAX_K_OBB,
            "10277 треуг. → кап 8 коробок"
        );
    }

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
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_some(),
            "runtime свежий"
        );

        // Масштаб ×2: старый runtime больше не свеж, переконверсия применяет.
        assert!(asset_ids::set_settings(
            &source,
            &asset_ids::ImportSettings {
                scale: 2.0,
                flip_uv_v: false,
                smooth_normals: false
            }
        ));
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_none(),
            "настройки устарели"
        );
        let scaled = load_via_gem(&source, &source, None).expect("переконверсия");
        assert_eq!(scaled.cpu.vertices.len(), cpu_ref.vertices.len());
        for (a, b) in scaled.cpu.vertices.iter().zip(&cpu_ref.vertices) {
            assert!((a[0] - b[0] * 2.0).abs() < 1e-5, "{a:?} vs {b:?}");
            assert!((a[7] - b[7]).abs() < 1e-6, "V не тронут без flip");
        }
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_some(),
            "снова свежий"
        );

        // Переворот V: v' = 1 − v, без переконверсии геометрии позиций.
        assert!(asset_ids::set_settings(
            &source,
            &asset_ids::ImportSettings {
                scale: 2.0,
                flip_uv_v: true,
                smooth_normals: false
            }
        ));
        let flipped = load_via_gem(&source, &source, None).expect("переконверсия 2");
        for (a, b) in flipped.cpu.vertices.iter().zip(&cpu_ref.vertices) {
            assert!((a[7] - (1.0 - b[7])).abs() < 1e-6, "{a:?} vs {b:?}");
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Отсутствующий source без runtime (.meta-сайдкара и .gem) — внятная
    /// ошибка, а не паника. Б1: сам source в билге может отсутствовать —
    /// тогда нужны .meta + runtime-.gem (см. runtime_only_gem_loads_without_source).
    #[test]
    fn missing_source_is_error() {
        let err = load_via_gem(
            Path::new("нет_такого.gltf"),
            Path::new("нет_такого.gltf"),
            None,
        )
        .unwrap_err();
        assert!(err.contains("источника"), "{err}");
        assert!(err.contains("meta"), "{err}");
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

    /// Sidecar-покраска в конверсии (П5а): без sidecar — белый фон;
    /// появление `.paint` роняет свежесть и перекрашивает runtime;
    /// удаление sidecar возвращает белый. Правка пользовательских данных
    /// переживает реимппорт source — в этом смысл sidecar.
    #[test]
    fn paint_sidecar_recolors_runtime() {
        let dir = std::env::temp_dir().join(format!("ge_gem_paint_{}", std::process::id()));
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

        let lm = load_via_gem(&source, &source, None).expect("конверсия");
        assert_eq!(
            lm.cpu.vertices[0][11..15],
            graphon_render::mesh::VERTEX_COLOR_WHITE
        );
        let count = lm.cpu.vertices.len();

        // Появление sidecar: свежесть роняется до перекраски, потом
        // конверсия с покраской — бит-в-бит цвета на всех вершинах.
        let color = [1.0f32, 0.0, 0.25, 1.0];
        let mut set = PaintSet::new();
        set.set_levels("Crystal", vec![vec![color; count]]);
        paint::write_paint_sidecar(&paint::paint_sidecar_path(&source), &set).unwrap();
        assert!(fresh_gem_path(&source, &source, "Crystal").is_none());
        let painted = load_via_gem(&source, &source, None).expect("перекраска");
        for v in &painted.cpu.vertices {
            assert_eq!(v[11..15], color, "sidecar поверх COLOR_0");
        }

        // Удаление sidecar: runtime снова белый (исчезновение покраски —
        // тоже изменение sidecar).
        std::fs::remove_file(paint::paint_sidecar_path(&source)).unwrap();
        let lm3 = load_via_gem(&source, &source, None).expect("возврат");
        assert_eq!(
            lm3.cpu.vertices[0][11..15],
            graphon_render::mesh::VERTEX_COLOR_WHITE
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Покраска на РОДНОМ .gem (П5c): sidecar `<gem>.paint` ложится на
    /// чтение (ключ — имя header'а), рестарт перекрашивает; без sidecar —
    /// чистый файл; данные чужой геометрии — warn и белый.
    #[test]
    fn paint_sidecar_applies_on_native_gem_load() {
        use graphon_render::mesh::{CpuMesh, VERTEX_COLOR_WHITE};
        use graphon_render::{gem, paint as gp};

        let dir = std::env::temp_dir().join(format!("ge_gem_native_paint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let cpu = CpuMesh {
            vertices: (0..4usize)
                .map(|i| {
                    let mut v = [0.0f32; 15];
                    v[..11].copy_from_slice(&[
                        i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                    ]);
                    v[11..15].copy_from_slice(&VERTEX_COLOR_WHITE);
                    v
                })
                .collect(),
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let path = dir.join("статик.gem");
        gem::write_mesh(&path, "Потолочная_плита", &cpu, &[], None, None).expect("write");

        // Без sidecar — белый.
        let lm = load_gem_full(&path).expect("load");
        assert_eq!(lm.cpu.vertices[0][11..15], VERTEX_COLOR_WHITE);

        // Sidecar с полной историей (кисть пишет всю вершину целиком):
        // перекрашен при загрузке — рестарт не теряет покраску.
        let color = [0.9f32, 0.1, 0.5, 1.0];
        let mut set = gp::PaintSet::new();
        set.set_level("Потолочная_плита", 0, vec![color; 4]);
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &set).unwrap();
        let lm2 = load_gem_full(&path).expect("load painted");
        for v in &lm2.cpu.vertices {
            assert_eq!(v[11..15], color, "sidecar на чтении .gem");
        }

        // Sidecar от другой геометрии (2 цвета на 4 вершины): warn, файл
        // остаётся непокрашенным — загрузка не роняется.
        let mut junk = gp::PaintSet::new();
        junk.set_level("Потолочная_плита", 0, vec![color; 2]);
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &junk).unwrap();
        let lm3 = load_gem_full(&path).expect("load mismatch");
        assert_eq!(lm3.cpu.vertices[0][11..15], VERTEX_COLOR_WHITE);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// П5d: родной `.gem` с LOD-блоками — sidecar-уровень 0 красит cpu,
    /// уровни 1.. красят LOD-блоки файла; разбивка уровней (indices КОЛИЧ.)
    /// честно сохраняется — покраска вершинного цвета не меняет
    /// геометрию/индексы/LOD-диапазоны.
    #[test]
    fn paint_sidecar_lod_levels_on_native_gem_load() {
        use graphon_render::mesh::{CpuMesh, MeshSurface, VERTEX_COLOR_WHITE};
        use graphon_render::{gem, paint as gp};

        let dir = std::env::temp_dir().join(format!("ge_gem_lod_paint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let vertex = |x: f32| {
            let mut v = [0.0f32; 15];
            v[0] = x;
            v[..11].copy_from_slice(&[x, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
            v[11..15].copy_from_slice(&VERTEX_COLOR_WHITE);
            v
        };
        let cpu = CpuMesh {
            vertices: vec![vertex(0.0), vertex(1.0), vertex(2.0), vertex(3.0)],
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let lod1 = CpuMesh {
            vertices: vec![vertex(0.0), vertex(1.5), vertex(3.0)],
            indices: vec![0, 1, 2],
        };
        let path = dir.join("мост.gem");
        let lod_src = gem::GemLodSource {
            cpu: &lod1,
            surfaces: &[MeshSurface {
                name: "плита".into(),
                first_index: 0,
                index_count: 3,
            }],
        };
        gem::write_mesh_full(&path, "Мост", &cpu, &[], &[lod_src], None, None, &[])
            .expect("write с LOD");

        // Sidecar: уровень 0 (4 цвета) + уровень 1 (3 цвета), подряд.
        let base_color = [1.0f32, 0.0, 0.0, 1.0];
        let lod_color = [0.0f32, 0.2, 1.0, 1.0];
        let mut set = gp::PaintSet::new();
        assert!(set.set_level("Мост", 0, vec![base_color; 4]));
        assert!(set.set_level("Мост", 1, vec![lod_color; 3]));
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &set).unwrap();

        let lm = load_gem_full(&path).expect("load");
        assert_eq!(lm.lods.len(), 1, "LOD-блок файла загружен");
        for v in &lm.cpu.vertices {
            assert_eq!(v[11..15], base_color, "level 0 → cpu");
        }
        for v in &lm.lods[0].cpu.vertices {
            assert_eq!(v[11..15], lod_color, "level 1 → LOD-блок");
        }
        // Разбивка уровней не сломана покраской.
        assert_eq!(lm.cpu.indices.len(), 6);
        assert_eq!(lm.lods[0].cpu.indices.len(), 3);

        // Уровень 2 в sidecar при одном LOD-блоке файла — лишний уровень
        // хранится, но loading не заводит несуществующего уровня геометрии.
        assert!(set.set_level("Мост", 2, vec![lod_color; 3]));
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &set).unwrap();
        let lm2 = load_gem_full(&path).expect("load второй раз");
        assert_eq!(lm2.lods.len(), 1, "лишнего уровня не заводится");
        for v in &lm2.cpu.vertices {
            assert_eq!(v[11..15], base_color);
        }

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

        let items = export_source_gems(&source, &source).expect("экспорт");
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
        export_source_gems(&source, &source).expect("повторный экспорт");
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(before.len(), after.len(), "реэкспорт не плодит файлов");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Отдельные ассеты клипов (AN2): экспорт кладёт по
    /// `<stem>_<клип>.gean` на клип рядом с source; merge (AN1) заменяет
    /// inline-клипы содержимым файлов без дублей, правка файла клипа видна
    /// в скине (файл первичнее inline), новый набор дописывает клип.
    #[test]
    fn export_writes_per_clip_gean() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gean_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fox.glb");
        std::fs::copy(&src, &source).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        let mut skin = load_gem_full(&items[0].path)
            .expect(".gem")
            .skin
            .expect("скин на месте");
        let inline = skin.clips.len();
        assert!(inline >= 1, "у fox есть клипы");

        // Каждый клип — отдельный файл рядом с source.
        let geans: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gean"))
            .collect();
        assert_eq!(geans.len(), inline, "клип — отдельный файл");

        // merge: те же имена клипов — замена, число не растёт.
        merge_anim_clip_sets(&mut skin, &dir);
        assert_eq!(skin.clips.len(), inline, "замена без дублей");

        // Файл первичнее inline: правка длительности в .gean доезжает
        // до скина.
        let path = &geans[0];
        let mut set = graphon_render::gem::read_anim_clip(path).expect("чтение .gean");
        assert_eq!(set.clips.len(), 1, "один клип на файл");
        set.clips[0].duration = 1.234;
        graphon_render::gem::write_anim_clip(
            path,
            &set.name,
            &set.skeleton_name,
            set.joint_count,
            &set.clips,
            &set.sections,
            &set.clip_tags,
        )
        .expect("перезапись .gean");
        merge_anim_clip_sets(&mut skin, &dir);
        let patched = skin
            .clips
            .iter()
            .find(|c| c.name == set.clips[0].name)
            .expect("клип на месте");
        assert!(
            (patched.duration - 1.234).abs() < 1e-5,
            "файл первичнее inline"
        );

        // Новый набор с новым именем клипа дописывает клип в книгу скина.
        let mut extra = set.clips[0].clone();
        extra.name = "gean_extra".to_string();
        graphon_render::gem::write_anim_clip(
            &dir.join("fox_extra.gean"),
            "extra",
            &set.skeleton_name,
            set.joint_count,
            std::slice::from_ref(&extra),
            &[],
            &[],
        )
        .expect("запись extra");
        merge_anim_clip_sets(&mut skin, &dir);
        assert_eq!(skin.clips.len(), inline + 1, "новый клип дописан");
        assert!(skin.clips.iter().any(|c| c.name == "gean_extra"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Ассет скелета (52a): write_skeleton_asset пишет
    /// `<stem>_<скелет>.gskel`, read_skeleton читает его обратно
    /// (только SKEL, клипов нет), повторная запись ПЕРЕЗАПИСЫВАЕТ файл.
    #[test]
    fn skeleton_asset_round_trip_and_reimport() {
        let dir = std::env::temp_dir().join(format!("ge_gskel_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let skel = graphon_render::anim::Skeleton {
            name: "mix_test".to_string(),
            parents: vec![-1, 0, 0],
            names: vec!["root".into(), "spine".into(), "head".into()],
            rest_local: vec![Default::default(); 3],
            inverse_binds: vec![glam::Mat4::IDENTITY; 3],
        };
        write_skeleton_asset(&dir, "fox", "mix_test", &skel);
        let path = dir.join("fox_mix_test.gskel");
        assert!(path.is_file(), "файл .gskel записан");

        let (back, clips) = graphon_render::gem::read_skeleton(&path).expect("чтение .gskel");
        assert_eq!(back.name, "mix_test");
        assert_eq!(back.parents, skel.parents);
        assert_eq!(back.names, skel.names);
        assert_eq!(back.num_joints(), 3);
        assert!(clips.is_empty(), "клипы не едут в .gskel");

        // Реимпорт перезаписывает: новая rest-поза доезжает до файла.
        let mut changed = skel.clone();
        changed.rest_local[1].t = glam::Vec3::new(0.0, 2.0, 0.0);
        write_skeleton_asset(&dir, "fox", "mix_test", &changed);
        let (back2, _) = graphon_render::gem::read_skeleton(&path).expect("перечтение");
        assert!(
            (back2.rest_local[1].t.y - 2.0).abs() < 1e-5,
            "перезапись .gskel"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Экспорт источника со скином кладёт .gskel рядом с source (52a):
    /// скелет в файле совпадает со скином .gem по имени и числу джойнтов,
    /// повторный экспорт перезаписывает каноническое имя, файлов не плодит.
    #[test]
    fn export_writes_gskel_next_to_source() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gskel_exp_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fox.glb");
        std::fs::copy(&src, &source).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        let skin = load_gem_full(&items[0].path)
            .expect(".gem")
            .skin
            .expect("скин на месте");
        let base = if skin.skeleton.name.is_empty() {
            "skeleton".to_string()
        } else {
            skin.skeleton.name.clone()
        };
        let expected = dir.join(format!("fox_{}.gskel", sanitize_file_part(&base)));
        assert!(expected.is_file(), ".gskel рядом с source: {:?}", expected);

        let (back, clips) = graphon_render::gem::read_skeleton(&expected).expect("чтение .gskel");
        assert_eq!(back.num_joints(), skin.skeleton.num_joints());
        assert_eq!(back.name, skin.skeleton.name);
        assert!(clips.is_empty(), "клипы остаются в .gesk/.gean");

        // Повторный экспорт — то же каноническое имя, без дублей.
        export_source_gems(&source, &source).expect("реэкспорт");
        let gskels: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gskel"))
            .collect();
        assert_eq!(gskels.len(), 1, "реэкспорт не плодит .gskel");

        // Диспетчер загрузки (52b/52c): .gem рядом со своим .gskel
        // резолвится на ассетный скелет; повторная загрузка — тот же Arc.
        let gem_ref = format!("file:{}", items[0].path.display());
        let (_, a) = crate::world::load_file_mesh_full(&gem_ref).expect("диспетчер");
        let (_, b) = crate::world::load_file_mesh_full(&gem_ref).expect("диспетчер");
        let sa = a.skin.expect("скин на месте");
        let sb = b.skin.expect("скин на месте");
        assert!(
            std::sync::Arc::ptr_eq(&sa.skeleton, &sb.skeleton),
            "оба меша на одном Arc ассетного скелета"
        );
        assert_eq!(sa.skeleton.name, skin.skeleton.name);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Resolve .gskel (52b): встроенный порядок джойнтов (head, spine,
    /// root) отличается от ассетного (root, spine, head) — вершины, каналы
    /// клипов и цепочка модификатора ремапятся по именам; второй скин на
    /// той же папке получает тот же Arc ассета (дедуп).
    #[test]
    fn gskel_resolves_and_remaps_joints() {
        let dir = std::env::temp_dir().join(format!("ge_gskel_res_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let asset = graphon_render::anim::Skeleton {
            name: "sk".into(),
            parents: vec![-1, 0, 1],
            names: vec!["root".into(), "spine".into(), "head".into()],
            rest_local: vec![Default::default(); 3],
            inverse_binds: vec![glam::Mat4::IDENTITY; 3],
        };
        write_skeleton_asset(&dir, "mesh", "sk", &asset);

        let mk_skin = || graphon_render::mesh::SkinAsset {
            joints: vec![[0, 1, 2, 0], [2, 2, 2, 2]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 2],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0, 1],
                names: vec!["head".into(), "spine".into(), "root".into()],
                rest_local: vec![Default::default(); 3],
                inverse_binds: vec![glam::Mat4::IDENTITY; 3],
            }),
            clips: std::sync::Arc::new(vec![graphon_render::anim::Clip {
                name: "Run".into(),
                duration: 1.0,
                channels: vec![graphon_render::anim::Channel {
                    joint: 1, // spine во встроенной нумерации
                    target: graphon_render::anim::ChannelTarget::Translation,
                    interp: graphon_render::anim::Interpolation::Linear,
                    times: vec![],
                    values: Default::default(),
                }],
                events: vec![],
                root_motion: false,
                sync_group: None,
                curves: vec![],
            }]),
            modifiers: vec![graphon_render::pose_mod::PoseModifier::Aim(
                graphon_render::pose_mod::AimModifier::new(vec![0, 2], glam::Vec3::NEG_Z),
            )],
            blend_spaces: vec![],
            sections: vec![],
            clip_tags: vec![],
        };

        let mut skin = mk_skin();
        resolve_skeleton_asset(&mut skin, &dir);
        // head 0→2, spine 1→1, root 2→0.
        assert_eq!(skin.joints[0], [2, 1, 0, 2]);
        assert_eq!(skin.joints[1], [0, 0, 0, 0]);
        assert_eq!(
            skin.clips[0].channels[0].joint, 1,
            "канал spine → 1 в ассете"
        );
        assert_eq!(
            pose_mod_chain(&skin.modifiers[0]),
            &[2, 0],
            "цепочка head,root → 2,0 в ассете"
        );
        assert_eq!(skin.skeleton.names, asset.names);

        // Второй скин на той же папке — тот же Arc ассетного скелета.
        let mut skin2 = mk_skin();
        resolve_skeleton_asset(&mut skin2, &dir);
        assert!(
            std::sync::Arc::ptr_eq(&skin.skeleton, &skin2.skeleton),
            "дедуп Arc через реестр"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Resolve с несовместимым ассетом (52b): нет пары по имени — фолбэк
    /// на встроенный скелет без изменений; inverse-bind парного джойнта
    /// разошёлся — тот же фолбэк.
    #[test]
    fn gskel_incompatible_falls_back() {
        let mk_skin = |ibm_spine: glam::Mat4| graphon_render::mesh::SkinAsset {
            joints: vec![[0, 1, 2, 0]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0, 1],
                names: vec!["head".into(), "spine".into(), "root".into()],
                rest_local: vec![Default::default(); 3],
                inverse_binds: vec![glam::Mat4::IDENTITY, ibm_spine, glam::Mat4::IDENTITY],
            }),
            clips: std::sync::Arc::new(vec![]),
            modifiers: vec![],
            blend_spaces: vec![],
            sections: vec![],
            clip_tags: vec![],
        };

        // 1) В ассете нет «head».
        let dir1 = std::env::temp_dir().join(format!("ge_gskel_fb1_{}", std::process::id()));
        std::fs::create_dir_all(&dir1).unwrap();
        write_skeleton_asset(
            &dir1,
            "mesh",
            "sk",
            &graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0],
                names: vec!["root".into(), "spine".into()],
                rest_local: vec![Default::default(); 2],
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            },
        );
        let mut skin = mk_skin(glam::Mat4::IDENTITY);
        resolve_skeleton_asset(&mut skin, &dir1);
        assert_eq!(skin.skeleton.names[0], "head", "встроенный не заменён");
        assert_eq!(skin.joints[0], [0, 1, 2, 0], "ремапа нет");

        // 2) IBM «spine» разошёлся с ассетом.
        let dir2 = std::env::temp_dir().join(format!("ge_gskel_fb2_{}", std::process::id()));
        std::fs::create_dir_all(&dir2).unwrap();
        write_skeleton_asset(
            &dir2,
            "mesh",
            "sk",
            &graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0, 1],
                names: vec!["root".into(), "spine".into(), "head".into()],
                rest_local: vec![Default::default(); 3],
                inverse_binds: vec![
                    glam::Mat4::IDENTITY,
                    glam::Mat4::from_translation(glam::Vec3::new(0.0, 5.0, 0.0)),
                    glam::Mat4::IDENTITY,
                ],
            },
        );
        let mut skin2 = mk_skin(glam::Mat4::IDENTITY);
        resolve_skeleton_asset(&mut skin2, &dir2);
        assert_eq!(skin2.skeleton.names[0], "head", "встроенный не заменён");
        assert_eq!(skin2.joints[0], [0, 1, 2, 0], "ремапа нет");

        std::fs::remove_dir_all(&dir1).ok();
        std::fs::remove_dir_all(&dir2).ok();
    }

    // ------------------------------------------------------------------
    // LOD-группы (49b) → один .gem: конверсия печёт уровни 1..n в файл
    // LOD0 блоками LODS/LODV/LODI; члены группы отдельно не пишутся.
    // ------------------------------------------------------------------

    /// Запись меша LOD-фикстуры: имя, число секций-примитивов, X-смещение
    /// вершин (уровни различимы), поворот ноды вокруг Z (град.) и масштаб
    /// ноды. Каждая секция — квад в XZ.
    #[derive(Clone)]
    struct LodFixMesh {
        name: &'static str,
        prims: usize,
        x_off: f32,
        rot_z_deg: f32,
        scale: f32,
    }

    /// Пишет tree.gltf/tree.bin: по квад(у/ам) на меш, ноды именуются
    /// именами мешей (поворот/масштаб — на ноде, как у автора сцены).
    fn write_lod_fixture(dir: &Path, meshes: &[LodFixMesh]) -> PathBuf {
        let mut bin: Vec<u8> = Vec::new();
        let mut views = String::new();
        let mut accessors = String::new();
        let mut mesh_json = String::new();
        let mut node_json = String::new();
        let mut acc = 0usize; // индекс первого аксессора примитива
        for (mi, m) in meshes.iter().enumerate() {
            let mut prims = String::new();
            for p in 0..m.prims {
                let x0 = m.x_off + p as f32 * 4.0;
                let pos_off = bin.len() as u32;
                for v in [
                    [x0 - 1.0, 0.0, -1.0],
                    [x0 + 1.0, 0.0, -1.0],
                    [x0 + 1.0, 0.0, 1.0],
                    [x0 - 1.0, 0.0, 1.0],
                ] {
                    for c in v {
                        bin.extend_from_slice(&c.to_le_bytes());
                    }
                }
                let nrm_off = bin.len() as u32;
                for _ in 0..4 {
                    for c in [0.0f32, 1.0, 0.0] {
                        bin.extend_from_slice(&c.to_le_bytes());
                    }
                }
                let idx_off = bin.len() as u32;
                for i in [0u32, 1, 2, 0, 2, 3] {
                    bin.extend_from_slice(&i.to_le_bytes());
                }
                views.push_str(&format!(
                    r#"{{"buffer":0,"byteOffset":{pos_off},"byteLength":48}},{{"buffer":0,"byteOffset":{nrm_off},"byteLength":48}},{{"buffer":0,"byteOffset":{idx_off},"byteLength":24}},"#
                ));
                accessors.push_str(&format!(
                    r#"{{"bufferView":{a},"componentType":5126,"count":4,"type":"VEC3","min":[{min:.1},0.0,-1.0],"max":[{max:.1},0.0,1.0]}},{{"bufferView":{b},"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":{c},"componentType":5125,"count":6,"type":"SCALAR"}},"#,
                    a = acc * 3,
                    b = acc * 3 + 1,
                    c = acc * 3 + 2,
                    min = x0 - 1.0,
                    max = x0 + 1.0,
                ));
                prims.push_str(&format!(
                    r#"{{"attributes":{{"POSITION":{a},"NORMAL":{b}}},"indices":{c},"mode":4}},"#,
                    a = acc * 3,
                    b = acc * 3 + 1,
                    c = acc * 3 + 2,
                ));
                acc += 1;
            }
            prims.pop();
            mesh_json.push_str(&format!(
                r#"{{"name":"{name}","primitives":[{prims}]}},"#,
                name = m.name
            ));
            let mut node = format!(r#"{{"mesh":{mi},"name":"{name}""#, name = m.name);
            if m.rot_z_deg != 0.0 {
                let (s, c) = (m.rot_z_deg.to_radians() * 0.5).sin_cos();
                node.push_str(&format!(r#","rotation":[0.0,0.0,{s:.9},{c:.9}]"#));
            }
            if m.scale != 1.0 {
                node.push_str(&format!(r#","scale":[{s},{s},{s}]"#, s = m.scale));
            }
            node.push('}');
            node_json.push_str(&node);
            node_json.push(',');
        }
        mesh_json.pop();
        node_json.pop();
        views.pop();
        accessors.pop();
        let scene_nodes: String = (0..meshes.len())
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{
  "asset": {{"version": "2.0", "generator": "graphon lod fixture"}},
  "scene": 0,
  "scenes": [{{"nodes": [{scene_nodes}]}}],
  "nodes": [{node_json}],
  "meshes": [{mesh_json}],
  "buffers": [{{"uri": "tree.bin", "byteLength": {}}}],
  "bufferViews": [{views}],
  "accessors": [{accessors}]
}}"#,
            bin.len(),
        );
        std::fs::write(dir.join("tree.gltf"), json).unwrap();
        std::fs::write(dir.join("tree.bin"), &bin).unwrap();
        dir.join("tree.gltf")
    }

    /// Эталон уровня k: то, что делает конверсия группы с геометрией
    /// уровня, — прямое извлечение без скина, настройки (дефолт — no-op),
    /// sidecar-покраска уровня (ключ — имя субмеши, уровень 0 её записи),
    /// бейк rot/scale узла (BL2).
    fn lod_reference(source: &Path, member: &str, paint: Option<&PaintSet>) -> CpuMesh {
        let src = crate::gltf::open_gltf_source(source).expect("source открывается");
        let (mut cpu, _, mut morphs) =
            crate::gltf::extract_mesh_from(&src, source.to_str().unwrap(), Some(member))
                .expect("уровень извлекается");
        crate::gltf::apply_import_settings(&mut cpu, &mut morphs, &Default::default());
        apply_gem_paint_level(paint, member, 0, &mut cpu.vertices);
        if let Some(m) =
            crate::gltf::node_rot_scale_of_ref(&format!("file:{}#{member}", source.display()))
        {
            crate::gltf::bake_world_matrix(&mut cpu, &m);
        }
        cpu
    }

    fn lod_fixture_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ge_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Конверсия группы: Tree_LOD0/1/2 → один .gem; уровни бит-в-бит с
    /// эталоном, sidecar-покраска члена доезжает в LODV, отдельные .gem
    /// членов не пишутся, LOD0 в памяти — без бейка (матрицу компонует мир).
    #[test]
    fn lod_group_bakes_into_single_gem() {
        let dir = lod_fixture_dir("lod_group");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 90.0,
                    scale: 2.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );

        // Sidecar-покраска уровня: ключ — авторское имя субмеши (П5d).
        let green = [0.0f32, 1.0, 0.0, 1.0];
        let mut set = PaintSet::new();
        set.set_level("Tree_LOD1", 0, vec![green; 4]);
        paint::write_paint_sidecar(&paint::paint_sidecar_path(&source), &set).unwrap();

        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия группы");
        assert_eq!(lm.lods.len(), 2, "уровни 1..n собраны");
        assert_eq!(lm.lods[0].name, "Tree_LOD1");
        assert_eq!(lm.lods[1].name, "Tree_LOD2");

        // Один .gem на группу — файл LOD0; члены отдельно не пишутся.
        let uid = asset_ids::read_meta(&source).unwrap().uid;
        let gems: Vec<_> = std::fs::read_dir(runtime_dir(&source, uid))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gem"))
            .collect();
        assert_eq!(gems, vec![runtime_gem_path(&source, uid, "Tree_LOD0")]);
        assert!(!runtime_gem_path(&source, uid, "Tree_LOD1").exists());
        assert!(!runtime_gem_path(&source, uid, "Tree_LOD2").exists());

        // Свежий файл читается напрямую: уровни бит-в-бит, COLV уровней —
        // из sidecar.
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение группы");
        assert_eq!(read.lods.len(), 2);
        let paint_set = paint::read_paint_sidecar(&source);
        for (k, member) in ["Tree_LOD1", "Tree_LOD2"].iter().enumerate() {
            let reference = lod_reference(&source, member, paint_set.as_ref());
            assert_eq!(
                read.lods[k].cpu.vertices,
                reference.vertices,
                "уровень {} бит-в-бит",
                k + 1
            );
            assert_eq!(read.lods[k].cpu.indices, reference.indices);
        }
        assert!(
            read.lods[0].cpu.vertices.iter().all(|v| v[11..15] == green),
            "покраска члена Tree_LOD1 в LODV уровня 1"
        );
        assert!(
            read.lods[1]
                .cpu
                .vertices
                .iter()
                .all(|v| v[11..15] == graphon_render::mesh::VERTEX_COLOR_WHITE),
            "уровень 2 без покраски — белый"
        );

        // LOD0 в памяти (stale-ветка) = прямое извлечение: бейка нет,
        // поворот/масштаб узла компонует мир по ссылке сцены.
        let src = crate::gltf::open_gltf_source(&source).unwrap();
        let (cpu0, _, _) =
            crate::gltf::extract_mesh_from(&src, source.to_str().unwrap(), Some("Tree_LOD0"))
                .unwrap();
        assert_eq!(lm.cpu.indices, cpu0.indices);
        assert_eq!(lm.cpu.vertices, cpu0.vertices, "LOD0 не запечён");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Паритет ссылок: `#base`, `#base_LOD0` и `#base_LODk` дают один
    /// ассет под каноническим ключом `#base`; в библиотеке суффиксные
    /// ссылки регистрируются алиасами (один id); пин уровня из ссылки —
    /// отдельно, геометрию не меняет. Stale-ветка (кэш удалён) даёт тот
    /// же ключ и уровни.
    #[test]
    fn lod_group_refs_resolve_to_same_asset() {
        let dir = lod_fixture_dir("lod_refs");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let ref_base = format!("file:{}#Tree", source.display());
        let ref_lod0 = format!("file:{}#Tree_LOD0", source.display());
        let ref_lod2 = format!("file:{}#Tree_LOD2", source.display());
        for r in [&ref_base, &ref_lod0, &ref_lod2] {
            let (name, lm) = crate::world::load_file_mesh_full(r).expect(r);
            assert_eq!(name, ref_base, "{r}: ключ группы");
            assert_eq!(lm.lods.len(), 2, "{r}: уровни из файла LOD0");
        }
        let (_, a) = crate::world::load_file_mesh_full(&ref_base).expect("#base");
        let (_, b) = crate::world::load_file_mesh_full(&ref_lod2).expect("#base_LOD2");
        assert_eq!(a.cpu.indices, b.cpu.indices);
        assert_eq!(a.lods[0].cpu.indices, b.lods[0].cpu.indices);
        assert_eq!(a.lods[1].cpu.indices, b.lods[1].cpu.indices);
        assert_eq!(crate::world::lod_pin_of_ref(&ref_base), None);
        assert_eq!(crate::world::lod_pin_of_ref(&ref_lod0), Some(0));
        assert_eq!(crate::world::lod_pin_of_ref(&ref_lod2), Some(2));

        // Регистрация в библиотеке (как ensure_file_mesh спавна): ключ —
        // `#base`, суффиксные ссылки — алиасы на тот же id.
        let mut lib = graphon_render::mesh::MeshLibrary::procedural();
        crate::world::ensure_file_mesh(&mut lib, &ref_lod2);
        let id_base = lib.id_of(&ref_base).expect("base зарегистрирован");
        assert_eq!(
            lib.id_of(&ref_lod2),
            Some(id_base),
            "#base_LOD2 — алиас base-ассета"
        );
        crate::world::ensure_file_mesh(&mut lib, &ref_lod0);
        assert_eq!(
            lib.id_of(&ref_lod0),
            Some(id_base),
            "#base_LOD0 — тот же id"
        );
        assert_eq!(
            lib.len(),
            graphon_render::mesh::MeshLibrary::procedural().len() + 1
        );

        // Stale-ветка: кэш удалён — загрузка по члену переконвертирует
        // группу в тот же ключ с теми же уровнями.
        let uid = asset_ids::read_meta(&source).unwrap().uid;
        std::fs::remove_file(runtime_gem_path(&source, uid, "Tree_LOD0")).unwrap();
        let (name, lm) = crate::world::load_file_mesh_full(&ref_lod2).expect("stale #base_LOD2");
        assert_eq!(name, ref_base, "stale: тот же ключ группы");
        assert_eq!(lm.lods.len(), 2, "stale: уровни собраны заново");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Канонизация пути: запрос члена `#base_LODk` при СВЕЖЕМ кэше читает
    /// файл LOD0, а не переконвертирует (отдельных файлов членов нет —
    /// без канонизации load_via_gem ушёл бы в convert_all и упал бы на
    /// записи readonly-файла).
    #[test]
    fn lod_group_member_ref_skips_reconvert() {
        let dir = lod_fixture_dir("lod_fresh");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("кэш свеж");
        // Readonly: переконверсия (запись) теперь невозможна — Ok значит,
        // что загрузка пошла по свежему файлу LOD0.
        let mut perm = std::fs::metadata(&gem_path).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&gem_path, perm).unwrap();
        let lm =
            load_via_gem(&source, &source, Some("Tree_LOD1")).expect("член → свежий файл LOD0");
        assert_eq!(lm.lods.len(), 1, "уровень из файла LOD0");
        let mut perm = std::fs::metadata(&gem_path).unwrap().permissions();
        perm.set_readonly(false);
        std::fs::set_permissions(&gem_path, perm).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Дыра в нумерации (Tree_LOD0 + Tree_LOD2): уровни перенумеровываются
    /// плотно, геометрия уровня 1 — именно Tree_LOD2.
    #[test]
    fn lod_group_hole_renumbered_dense() {
        let dir = lod_fixture_dir("lod_hole");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 1);
        assert_eq!(lm.lods[0].name, "Tree_LOD2");
        let reference = lod_reference(&source, "Tree_LOD2", None);
        assert_eq!(lm.lods[0].cpu.vertices, reference.vertices);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Кап MAX_MESH_LODS: LOD0..LOD4 — четвёртый дополнительный уровень
    /// отброшен с warn, файлом не становится (в файле 3 уровня + LOD0).
    #[test]
    fn lod_group_cap_drops_extra_levels() {
        let dir = lod_fixture_dir("lod_cap");
        let mut meshes = vec![LodFixMesh {
            name: "Tree_LOD0",
            prims: 1,
            x_off: 0.0,
            rot_z_deg: 0.0,
            scale: 1.0,
        }];
        for k in 1..=4 {
            meshes.push(LodFixMesh {
                name: match k {
                    1 => "Tree_LOD1",
                    2 => "Tree_LOD2",
                    3 => "Tree_LOD3",
                    _ => "Tree_LOD4",
                },
                prims: 1,
                x_off: k as f32 * 10.0,
                rot_z_deg: 0.0,
                scale: 1.0,
            });
        }
        let source = write_lod_fixture(&dir, &meshes);
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 3, "уровней 4 с LOD0 — кап MAX_MESH_LODS");
        assert_eq!(lm.lods[2].name, "Tree_LOD3");
        let uid = asset_ids::read_meta(&source).unwrap().uid;
        assert!(
            !runtime_gem_path(&source, uid, "Tree_LOD4").exists(),
            "LOD4 за капом файлом не стал"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Чужое число секций: у LOD1 секций меньше, чем у LOD0, — уровень
    /// отброшен (материалы секций перестали соответствовать), файл
    /// одноуровневый.
    #[test]
    fn lod_group_foreign_surface_count_dropped() {
        let dir = lod_fixture_dir("lod_surf");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 2,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert!(lm.lods.is_empty(), "чужое число секций — уровень отброшен");
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение");
        assert!(read.lods.is_empty(), "файл одноуровневый");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Скин/морфы у LOD0: файл одноуровневый (уровни не собираются),
    /// морфы LOD0 при этом живы.
    #[test]
    fn lod_group_morph_lod0_only() {
        let dir = lod_fixture_dir("lod_morph");
        // Morpher_LOD0 — квад с морф-таргетом (+1 Y), Morpher_LOD1 — plain.
        let mut bin: Vec<u8> = Vec::new();
        let pos_off = bin.len() as u32;
        for v in [
            [-1.0f32, 0.0, -1.0],
            [1.0, 0.0, -1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, 1.0],
        ] {
            for c in v {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let nrm_off = bin.len() as u32;
        for _ in 0..4 {
            for c in [0.0f32, 1.0, 0.0] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let idx_off = bin.len() as u32;
        for i in [0u32, 1, 2, 0, 2, 3] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let tgt_off = bin.len() as u32;
        for _ in 0..4 {
            for c in [0.0f32, 1.0, 0.0] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let json = format!(
            r#"{{
  "asset": {{"version": "2.0", "generator": "graphon lod morph fixture"}},
  "scene": 0,
  "scenes": [{{"nodes": [0, 1]}}],
  "nodes": [
    {{"mesh": 0, "name": "Morpher_LOD0"}},
    {{"mesh": 1, "name": "Morpher_LOD1", "translation": [10, 0, 0]}}
  ],
  "meshes": [
    {{"name": "Morpher_LOD0", "primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 2, "mode": 4, "targets": [{{"POSITION": 3}}]}}]}},
    {{"name": "Morpher_LOD1", "primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 2, "mode": 4}}]}}
  ],
  "buffers": [{{"uri": "morph.bin", "byteLength": {}}}],
  "bufferViews": [
    {{"buffer": 0, "byteOffset": {pos_off}, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": {nrm_off}, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": {idx_off}, "byteLength": 24}},
    {{"buffer": 0, "byteOffset": {tgt_off}, "byteLength": 48}}
  ],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1.0, 0.0, -1.0], "max": [1.0, 0.0, 1.0]}},
    {{"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"}},
    {{"bufferView": 2, "componentType": 5125, "count": 6, "type": "SCALAR"}},
    {{"bufferView": 3, "componentType": 5126, "count": 4, "type": "VEC3"}}
  ]
}}"#,
            bin.len(),
        );
        let source = dir.join("morpher.gltf");
        std::fs::write(&source, json).unwrap();
        std::fs::write(dir.join("morph.bin"), &bin).unwrap();

        let lm = load_via_gem(&source, &source, Some("Morpher_LOD0")).expect("конверсия");
        assert!(lm.morphs.is_some(), "морфы LOD0 на месте");
        assert!(lm.lods.is_empty(), "морфы у LOD0 — уровни не собираются");
        let gem_path = fresh_gem_path(&source, &source, "Morpher_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение");
        assert!(read.morphs.is_some(), "морфы в файле");
        assert!(read.lods.is_empty(), "файл одноуровневый");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Добавление LOD2 к source переконвертирует группу: свежий файл несёт
    /// уже три уровня.
    #[test]
    fn lod_group_reconvert_on_added_level() {
        let dir = lod_fixture_dir("lod_reconv");
        let two = [
            LodFixMesh {
                name: "Tree_LOD0",
                prims: 1,
                x_off: 0.0,
                rot_z_deg: 0.0,
                scale: 1.0,
            },
            LodFixMesh {
                name: "Tree_LOD1",
                prims: 1,
                x_off: 10.0,
                rot_z_deg: 0.0,
                scale: 1.0,
            },
        ];
        let source = write_lod_fixture(&dir, &two);
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 1);

        // Автор добавил LOD2: контент source изменился — runtime устарел.
        let mut three = two.to_vec();
        three.push(LodFixMesh {
            name: "Tree_LOD2",
            prims: 1,
            x_off: 20.0,
            rot_z_deg: 0.0,
            scale: 1.0,
        });
        let source = write_lod_fixture(&dir, &three);
        let lm2 = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("переконверсия");
        assert_eq!(lm2.lods.len(), 2, "LOD2 доехал после переконверсии");
        assert_eq!(lm2.lods[1].name, "Tree_LOD2");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Этап 4 (покраска П5d): кисть по уровням runtime-группы → sync
    /// sidecar пишет записи ПО ИМЕНАМ ЧЛЕНОВ (те же ключи читает конверсия)
    /// → переконверсия подхватывает покраску уровней без потерь.
    #[test]
    fn lod_group_paint_sidecar_roundtrip() {
        let dir = lod_fixture_dir("lod_paint_rt");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let loaded = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(loaded.lods.len(), 2);
        let mut world = crate::world::World::new();
        let id = std::sync::Arc::make_mut(&mut world.meshes)
            .push_full(format!("file:{}#Tree", source.display()), loaded);

        // Кисть: уровень 0 вершина 0 — синий, уровень 1 вершина 0 — красный.
        let blue = [0.0f32, 0.0, 1.0, 1.0];
        let red = [1.0f32, 0.0, 0.0, 1.0];
        let mut levels = std::collections::BTreeMap::new();
        let lvl0: Vec<(u32, [f32; 4])> = vec![(0, blue)];
        let lvl1: Vec<(u32, [f32; 4])> = vec![(0, red)];
        levels.insert(0_usize, lvl0.as_slice());
        levels.insert(1_usize, lvl1.as_slice());
        assert!(std::sync::Arc::make_mut(&mut world.meshes).paint_levels(id, &levels));
        world.sync_paint_sidecar(id).expect("синк");

        // Записи — по именам членов группы (ключи чтения конверсии).
        let set = paint::read_paint_sidecar(&source).expect("sidecar");
        let c0 = set.levels_of("Tree_LOD0").expect("запись LOD0")[0].clone();
        let c1 = set.levels_of("Tree_LOD1").expect("запись уровня 1")[0].clone();
        let c2 = set.levels_of("Tree_LOD2").expect("запись уровня 2")[0].clone();
        assert_eq!(c0[0], blue, "LOD0 под именем субмеши LOD0");
        assert_eq!(c1[0], red, "уровень 1 под именем субмеши LOD1");
        assert!(
            c2.iter()
                .all(|c| *c == graphon_render::mesh::VERTEX_COLOR_WHITE),
            "уровень 2 не тронут — белый"
        );

        // Круг: sidecar устарел конверсию — переконверсия читает те же ключи.
        assert!(
            fresh_gem_path(&source, &source, "Tree_LOD0").is_none(),
            "покраска устарела кэш"
        );
        let re = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("переконверсия");
        assert_eq!(re.cpu.vertices[0][11..15], blue, "LOD0 перекрашен");
        assert_eq!(
            re.lods[0].cpu.vertices[0][11..15],
            red,
            "уровень 1 перекрашен после переконверсии"
        );
        assert_eq!(
            re.lods[1].cpu.vertices[0][11..15],
            graphon_render::mesh::VERTEX_COLOR_WHITE,
            "уровень 2 без покраски"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Первоклассный экспорт (16c) группы LOD: Tree_LOD0/1/2 → один
    /// `tree_Tree_LOD0.gem` с уровнями бит-в-бит (тот же тракт, что у
    /// runtime: покраска уровня по имени субмеши, BL2-бейк узла), COLS от
    /// LOD0 в файле, мусор прежней пофайловой схемы удаляется, повторный
    /// экспорт перезаписывает каноническое имя без плодинга файлов.
    #[test]
    fn lod_group_export_single_gem() {
        let dir = lod_fixture_dir("lod_export");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "UCX_Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 0.5,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 90.0,
                    scale: 2.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        // Мусор прежней схемы: пофайловый экспорт члена.
        std::fs::write(dir.join("tree_Tree_LOD1.gem"), b"stale").unwrap();

        // Покраска уровня: ключ — авторское имя субмеши (П5d).
        let green = [0.0f32, 1.0, 0.0, 1.0];
        let mut set = PaintSet::new();
        set.set_level("Tree_LOD1", 0, vec![green; 4]);
        paint::write_paint_sidecar(&paint::paint_sidecar_path(&source), &set).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        assert_eq!(items.len(), 1, "группа → один ExportedMesh");
        let item = &items[0];
        assert_eq!(
            item.path,
            dir.join("tree_Tree_LOD0.gem"),
            "каноническое имя — файл LOD0"
        );
        assert_eq!(item.name, "Tree_LOD0");
        assert_eq!(item.lods.len(), 2, "уровни в контенте для библиотеки");
        assert_eq!(item.lods[0].name, "Tree_LOD1");
        assert_eq!(item.lods[1].name, "Tree_LOD2");
        assert!(
            !dir.join("tree_Tree_LOD1.gem").exists(),
            "мусор прежней схемы удалён"
        );
        assert!(
            !dir.join("tree_Tree_LOD2.gem").exists(),
            "файл члена не пишется"
        );

        // Файл читается: уровни бит-в-бит с эталоном, COLV уровней из
        // sidecar, COLS от LOD0.
        let read = load_gem_full(&item.path).expect("чтение");
        assert_eq!(read.lods.len(), 2);
        let paint_set = paint::read_paint_sidecar(&source);
        for (k, member) in ["Tree_LOD1", "Tree_LOD2"].iter().enumerate() {
            let reference = lod_reference(&source, member, paint_set.as_ref());
            assert_eq!(
                read.lods[k].cpu.vertices,
                reference.vertices,
                "уровень {} бит-в-бит",
                k + 1
            );
            assert_eq!(read.lods[k].cpu.indices, reference.indices);
        }
        assert!(
            read.lods[0].cpu.vertices.iter().all(|v| v[11..15] == green),
            "покраска члена Tree_LOD1 в LODV уровня 1"
        );
        assert!(!read.cols.is_empty(), "COLS от LOD0 (UCX_-прокси)");

        // LOD0 экспорта без трансформа узла совпадает с прямым извлечением
        // (BL2-бейк при identity — no-op).
        let src = crate::gltf::open_gltf_source(&source).unwrap();
        let (cpu0, _, _) =
            crate::gltf::extract_mesh_from(&src, source.to_str().unwrap(), Some("Tree_LOD0"))
                .unwrap();
        assert_eq!(item.cpu.vertices, cpu0.vertices, "LOD0 экспорта");

        // Повторный экспорт: каноническое имя перезаписано, файлов не прибавилось.
        let count_gems = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().and_then(|e| e.to_str()) == Some("gem"))
                .count()
        };
        let before = count_gems();
        export_source_gems(&source, &source).expect("реэкспорт");
        assert_eq!(count_gems(), before, "реэкспорт не плодит файлы");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Миграция: мусор старой схемы (отдельный .gem на члена группы,
    /// имя детерминировано fnv1a) удаляется при конверсии группы.
    #[test]
    fn lod_group_removes_stale_member_gems() {
        let dir = lod_fixture_dir("lod_migr");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let uid = asset_ids::refresh_meta(&source, MetaKind::Mesh)
            .expect("meta")
            .record
            .uid;
        for member in ["Tree_LOD1", "Tree_LOD2"] {
            let stale = runtime_gem_path(&source, uid, member);
            std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
            std::fs::write(&stale, b"stale").unwrap();
        }
        load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        for member in ["Tree_LOD1", "Tree_LOD2"] {
            assert!(
                !runtime_gem_path(&source, uid, member).exists(),
                "мусор старой схемы {member} удалён"
            );
        }
        assert!(runtime_gem_path(&source, uid, "Tree_LOD0").is_file());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// COLS группы — в локальном пространстве LOD0: прокси UCX_ того же
    /// base, формы переживают файл неизменными.
    #[test]
    fn lod_group_cols_stay_in_lod0_local() {
        let dir = lod_fixture_dir("lod_cols");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "UCX_Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 0.5,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 1, "прокси в группу не входит");
        let reference = {
            let src = crate::gltf::open_gltf_source(&source).unwrap();
            let mut cols =
                crate::gltf::collision_shapes_from(&src, source.to_str().unwrap(), "Tree_LOD0");
            crate::gltf::apply_import_settings_cols(
                &mut cols,
                &crate::asset_ids::ImportSettings::default(),
            );
            cols
        };
        assert_eq!(lm.cols, reference, "COLS в локале LOD0");
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение");
        assert_eq!(read.cols, reference, "COLS пережили файл");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Б1 (билд): source в data/ отсутствует — меш читается из runtime-.gem
    /// по .meta-сайдкару; LOD-ссылки канонизируются к LOD0-файлу.
    #[test]
    fn runtime_only_gem_loads_without_source() {
        let dir = std::env::temp_dir().join(format!("ge_rtonly_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        let uid = asset_ids::refresh_meta(&source, MetaKind::Mesh)
            .expect("meta")
            .record
            .uid;
        let cpu = graphon_render::mesh::CpuMesh {
            vertices: vec![[0.0; 15]; 3],
            indices: vec![0, 1, 2],
        };
        let gem_path = runtime_gem_path(&source, uid, "Hero");
        std::fs::create_dir_all(gem_path.parent().unwrap()).unwrap();
        graphon_render::gem::write_mesh(&gem_path, "Hero", &cpu, &[], None, None).expect("gem");

        // Билд: источник не копируется — остаются .meta и .runtimes.
        std::fs::remove_file(&source).unwrap();

        let lm = load_via_gem(&source, &source, Some("Hero")).expect("по имени");
        assert_eq!(lm.cpu.indices.len(), 3);
        let lod = load_via_gem(&source, &source, Some("Hero_LOD2")).expect("LOD-канон");
        assert_eq!(lod.cpu.indices.len(), 3);
        let first = load_via_gem(&source, &source, None).expect("первый из папки");
        assert_eq!(first.cpu.vertices.len(), 3);

        // Без .meta — понятная ошибка (битая сборка).
        let orphan = dir.join("orphan.glb");
        std::fs::write(&orphan, b"stub").unwrap();
        std::fs::remove_file(&orphan).unwrap();
        let err = load_via_gem(&orphan, &orphan, Some("X")).unwrap_err();
        assert!(err.contains("meta"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
