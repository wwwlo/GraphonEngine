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
    // Older prebuilt .gem assets may have geometry but no baked TRIS block.
    // Rehydrate the acceleration structure rather than silently dropping
    // scene picking, GI proxies and k-OBB collision proxies.
    let bvh = mesh.bvh.or_else(|| {
        (!mesh.cpu.indices.is_empty()).then(|| {
            log::warn!(
                "gem: {} has no baked BVH; rebuilding from triangles",
                path.display()
            );
            graphon_render::tri_bvh::TriBvh::build(&mesh.cpu)
        })
    });
    Ok(LoadedMesh {
        cpu: mesh.cpu,
        skin,
        morphs: mesh.morphs.map(std::sync::Arc::new),
        bvh,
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

/// Clips for .gesk/.gean conversion. Optional resampling and key
/// reduction happen on a copy: source/editor keys stay untouched.
fn clips_for_write(clips: &[graphon_render::anim::Clip]) -> Vec<graphon_render::anim::Clip> {
    let hz = gesk_resample_hz();
    let tolerance = std::env::var("GRAPHON_GESK_KEY_TOLERANCE")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0);
    if hz.is_none() && tolerance.is_none() {
        return clips.to_vec();
    }

    let before: usize = clips
        .iter()
        .map(|c| c.channels.iter().map(|ch| ch.times.len()).sum::<usize>())
        .sum();
    let mut optimized: Vec<_> = clips
        .iter()
        .map(|clip| {
            hz.map(|rate| clip.resampled(rate))
                .unwrap_or_else(|| clip.clone())
        })
        .collect();
    if let Some(tol) = tolerance {
        for clip in &mut optimized {
            clip.reduce_redundant_keys(tol);
        }
    }
    let after: usize = optimized
        .iter()
        .map(|c| c.channels.iter().map(|ch| ch.times.len()).sum::<usize>())
        .sum();
    log::info!("gem: сжатие ключей {before} → {after}, resample={hz:?}, tolerance={tolerance:?}");
    optimized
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
    vertices: &mut Vec<[f32; 16]>,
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
    // uid source: uids.map (Б6) в билде, .meta-сайдкар — фолбэк (старые
    // билды и dev-режим).
    let uid = match asset_ids::global_uid_of(meta_source) {
        Some(u) => u,
        None => asset_ids::read_meta(meta_source)
            .map(|m| m.uid)
            .ok_or_else(|| {
                format!(
                    "gem: {} — нет ни источника, ни записи в uids.map",
                    meta_source.display()
                )
            })?,
    };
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
        let gem = runtime_gem_path(meta_source, uid, n);
        if gem.is_file() {
            log::debug!("gem ← runtime {} (источника в билде нет)", gem.display());
            return load_gem_full(&gem);
        }
    }
    // want не задан / имена не подошли — первый .gem из runtime-папки.
    let dir = runtime_dir(meta_source, uid);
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
        "gem: {} — источника нет, runtime-.gem не найден (uid {uid:016x})",
        meta_source.display(),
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
/// `paint_owner` — файл-ВЛАДЕЛЕЦ: рядом с ним пишутся первоклассные .gem/
/// .gesk (для .blend это сам .blend, а не runtime-GLB — иначе ассеты
/// прятались бы в `.runtimes/`), и чей sidecar `<paint_owner>.paint` несёт
/// цвета (П5а): для .blend это .blend, а не промежуточный GLB; для glTF —
/// сами source. Наложение — уровень 0 (LOD0) по точному имени меша, уровни
/// 1..n — по имени субмеши-члена (П5d).
pub fn export_source_gems(source: &Path, paint_owner: &Path) -> Result<Vec<ExportedMesh>, String> {
    let names = crate::content_browser::read_visual_mesh_names(source);
    if names.is_empty() {
        return Err(format!(
            "gem: {} — мешей нет или файл не читается",
            source.display()
        ));
    }
    // Имена/геометрия читаются из source (для .blend — runtime-GLB), а
    // пишется всё рядом с владельцем (BL6: автоэкспорт .blend).
    let stem = paint_owner
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mesh".to_string());
    let dir = paint_owner.parent().unwrap_or(Path::new(".")).to_path_buf();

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
mod tests;
