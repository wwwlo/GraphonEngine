//! Сборщик зависимостей билда (Б2): сцены билда из project.gproj →
//! RefsIndex → транзитивное замыкание (сцена → меши/материалы/небо/звуки;
//! .geb → аудио) → манифест файлов для упаковки (Б3).
//!
//! Источники (.blend/.glb/.png) в манифест НЕ входят — вместо них их
//! runtime-формы: `.runtimes/**` меша, `.gtex` текстуры, HDRI как есть
//! (sky_env читает .exr/.hdr напрямую). К каждому ассету — его .meta.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::asset_ids;
use crate::project::ProjectSettings;
use crate::refs_index::RefsIndex;

/// Один файл билда: откуда копировать (дерево редактора) и куда — rel-путь
/// под data/assets/ сборки (та же структура, что в редакторе: плеер резолвит
/// runtime-пути по .meta-сайдкару независимо от того, есть ли source).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildEntry {
    pub src: PathBuf,
    pub dst: String,
}

/// Манифест билда: файлы для копирования + предупреждения (недостающие
/// ассеты, несконвертированные runtime и пр.). Сборка не падает на
/// предупреждениях — автор видит список в консоли сборки.
#[derive(Clone, Debug, Default)]
pub struct BuildPlan {
    pub entries: Vec<BuildEntry>,
    pub warnings: Vec<String>,
    /// Сцены, вошедшие в замыкание (rel-пути, отсортированы) — для лога
    /// сборки и проверок «стартовая доехала до билда».
    pub scenes: Vec<String>,
}

impl BuildPlan {
    /// Число файлов манифеста (диагностика сборки, дельта-обновления).
    pub fn file_count(&self) -> usize {
        self.entries.len()
    }

    /// Есть ли файл с данным dst (тесты, дедуп-проверки).
    pub fn contains_dst(&self, dst: &str) -> bool {
        self.entries.iter().any(|e| e.dst == dst)
    }
}

/// Транзитивное замыкание зависимостей сцен билда. `assets_root` — корень
/// дерева ассетов редактора (обычно `asset_ids::ASSETS_ROOT`).
pub fn collect(project: &ProjectSettings, assets_root: &Path) -> Result<BuildPlan, String> {
    // Сцены билда: uid в приоритете, путь — фолбэк (семантика загрузчика).
    // A real Player build backfills missing metadata; read-only browser
    // dependency preflight uses RefsIndex::build instead. Reuse this registry
    // throughout the closure so newly assigned IDs and source paths agree.
    let registry = asset_ids::AssetRegistry::scan(assets_root);
    let mut warnings: Vec<String> = Vec::new();
    let mut queue: Vec<String> = Vec::new();
    let mut seen_scenes: BTreeSet<String> = BTreeSet::new();
    for r in &project.scenes {
        match crate::project::resolve_scene_path(r, &registry) {
            Some(p) => push_scene(
                &mut queue,
                &mut seen_scenes,
                &mut warnings,
                &p,
                "сцена билда",
            ),
            None => warnings.push(format!(
                "сцена билда «{}» не разрешена (uid {}) — пропуск",
                r.path, r.uid
            )),
        }
    }
    // Стартовая обязана оказаться в билде, даже если автор не добавил её
    // в список сцен: иначе плееру нечего запускать и он молча уходит в
    // демо. Не разрешилась — предупреждение (плеер возьмёт путь-фолбэк).
    if let Some(r) = &project.start_scene {
        match crate::project::resolve_scene_path(r, &registry) {
            Some(p) => {
                let rel = rel_of(&p);
                if !seen_scenes.contains(&rel) {
                    log::info!("сборка: стартовая сцена {rel} не была в списке — добавлена в билд");
                    push_scene(
                        &mut queue,
                        &mut seen_scenes,
                        &mut warnings,
                        &p,
                        "стартовая сцена",
                    );
                }
            }
            None => warnings.push(format!(
                "стартовая сцена «{}» не разрешена (uid {}) — плеер возьмёт путь-фолбэк",
                r.path, r.uid
            )),
        }
    }
    if queue.is_empty() {
        return Err(
            "в проекте нет сцен билда: добавьте сцены в окне «Проект» → «Сцены» \
             (или назначьте стартовую радиокнопкой)"
                .into(),
        );
    }
    queue.sort();
    log::info!("сборка: сцены билда: {}", queue.join(", "));

    let mut index = RefsIndex::build_using_registry(assets_root, &registry);
    // Таблица surfaces project.gproj (footsteps): звук может жить только в
    // проекте — без этой записи манифест теряет его. Тот же резолв uid→путь
    // по реестру с фолбэком на путь; procedural:* и дубли отсеивает индекс.
    index.add_project_usage(project, &registry);
    let mut plan = BuildPlan {
        entries: Vec::new(),
        warnings,
        scenes: queue.clone(),
    };
    let mut files: BTreeSet<String> = BTreeSet::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    // Звуки surfaces — корневые зависимости наравне со сценами (не сцены:
    // в лог «сцены билда» выше не попадают).
    queue.extend(
        index
            .uses_of(crate::refs_index::PROJECT_USER)
            .iter()
            .cloned(),
    );
    queue.sort();

    while let Some(rel) = queue.pop() {
        if !visited.insert(rel.clone()) {
            continue;
        }
        if let Some(errors) = index.component_errors.get(&rel) {
            return Err(format!("{rel}: {}", errors.join("; ")));
        }
        if let Some(messages) = index.diagnostics.get(&rel) {
            plan.warnings.extend(messages.iter().map(|message| format!("{rel}: {message}")));
        }
        let Some(src) = asset_ids::checked_index_path(assets_root, &rel) else {
            plan.warnings.push(format!("{rel}: небезопасный путь ассета — в билд не попадёт"));
            continue;
        };
        if !src.is_file() {
            plan.warnings
                .push(format!("{rel}: файла нет на диске — в билд не попадёт"));
            continue;
        }
        // Источники конвертируемых типов сами в билг не идут — только их
        // .meta (uid-резолв плеера читает его по пути источника) и
        // runtime-формы из expand_asset. HDRI (.exr/.hdr) и прочее — как есть.
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Generated fields travel only as validated runtime payloads, with identity in
        // uids.map; never copy their editable project path as a second payload.
        // A linked component cannot start in Player on a malformed .geb.
        // Validate once per reachable graph, not once per instance.
        if ext == "geb" && index.users_of(&rel).iter().any(|owner| owner.to_ascii_lowercase().ends_with(".gcs")) {
            let bytes=std::fs::read_to_string(&src).map_err(|e|format!("{rel}: {e}"))?;
            graphon_behavior::BehaviorGraph::from_geb_str(&bytes).map_err(|e|format!("{rel}: {e}"))?;
        }
        if ext == "gefog" {
            continue;
        }
        if index.baked_fog_scenes.contains(&rel) {
            for entry in crate::fog_asset::collect_fields(assets_root, &rel, &registry)? {
                add_file(&mut plan, &mut files, entry.src, entry.dst);
            }
        }
        let source_converted = matches!(
            ext.as_str(),
            "glb" | "gltf" | "blend" | "png" | "jpg" | "jpeg" | "tga"
        );
        if ext == "gtex" && !crate::texture_import::current_cooked_header(&src) {
            return Err(format!(
                "{rel}: obsolete or invalid .gtex; reimport from the original texture before packaging"
            ));
        }
        if !source_converted {
            add_file(&mut plan, &mut files, src.clone(), rel.clone());
        }
        // .meta-сайдкар обязателен: плеер резолвит uid по нему.
        let meta_src = asset_ids::meta_path_of(&src);
        let meta_dst = asset_ids::meta_path_of(Path::new(&rel))
            .to_string_lossy()
            .replace('\\', "/");
        if asset_ids::asset_scan_metadata(&meta_src).is_some_and(|m| m.is_file()) {
            add_file(&mut plan, &mut files, meta_src, meta_dst);
        } else if ext != "gei" {
            // Generated scene sidecars are addressed by checked path + revision, not UID.
            plan.warnings
                .push(format!("{rel}: нет .meta-сайдкара — uid-ссылки развалятся"));
        }
        // Расширение по типу: runtime-формы вместо источников.
        for (extra_src, extra_dst) in expand_asset(assets_root, &rel, &src, &mut plan.warnings)? {
            add_file(&mut plan, &mut files, extra_src, extra_dst);
        }
        // Транзитивно: что ещё нужно этому файлу (материалы → текстуры,
        // .geb → звуки, инстансы → префабы и т.д.).
        for dep in index.uses_of(&rel) {
            if let Some(&also_cooked) = index.raw_mask_sources.get(&rel).and_then(|m| m.get(dep)) {
                // Raw source is required only on this edge. An unrelated scene's mask
                // must not cause another texture source to ship with a player.
                add_mask_source(assets_root, dep, &mut plan, &mut files);
                if !also_cooked {
                    continue;
                }
            }
            queue.push(dep.clone());
        }
    }

    plan.entries.sort_by(|a, b| a.dst.cmp(&b.dst));
    Ok(plan)
}

fn add_mask_source(root: &Path, rel: &str, plan: &mut BuildPlan, files: &mut BTreeSet<String>) {
    let source = root.join(rel);
    let meta = asset_ids::meta_path_of(&source);
    let meta_dst = asset_ids::meta_path_of(Path::new(rel))
        .to_string_lossy()
        .replace('\\', "/");
    let trusted = root.canonicalize().ok();
    for (path, dst) in [(source, rel.to_string()), (meta, meta_dst)] {
        let safe = path
            .canonicalize()
            .ok()
            .zip(trusted.as_ref())
            .is_some_and(|(file, root)| file.starts_with(root) && file.is_file());
        if safe {
            add_file(plan, files, path, dst);
        } else {
            plan.warnings
                .push(format!("{dst}: нет доступного файла маски"));
        }
    }
}

fn add_file(plan: &mut BuildPlan, files: &mut BTreeSet<String>, src: PathBuf, dst: String) {
    if files.insert(dst.clone()) {
        plan.entries.push(BuildEntry { src, dst });
    }
}

/// Дедуп-постановка сцены в очередь замыкания.
fn push_scene(
    queue: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    warnings: &mut Vec<String>,
    p: &str,
    what: &str,
) {
    let rel = rel_of(p);
    if seen.insert(rel.clone()) {
        queue.push(rel);
    } else {
        warnings.push(format!("{what} «{p}» дублируется в списке — пропуск"));
    }
}

/// rel-путь внутри assets/ из пути project.gproj ("scenes/x.ges" или
/// "assets/scenes/x.ges" — обе формы встречаются).
fn rel_of(p: &str) -> String {
    let norm = p.replace('\\', "/");
    norm.strip_prefix("assets/")
        .map_or(norm.clone(), str::to_string)
}

/// Дополнительные файлы ассета по его типу (Б2):
/// - источники мешей (.glb/.gltf/.blend): всё их `.runtimes/**` (.gem/.gesk)
///   плюс одноимённые sibling-ассеты `.gean`/`.gskel`;
/// - текстуры (.png/.jpg/.tga): их `.gtex` из `.runtimes` (по uid из .meta);
/// - HDRI (.exr/.hdr): сам файл — уже добавлен, это и есть runtime-форма;
/// - всё остальное (сцены, звуки, .gsg/.gmat/.gdm/.geb/.gsf/.gean):
///   сам файл — тоже runtime-форма, добавлять нечего.
fn expand_asset(
    assets_root: &Path,
    rel: &str,
    src: &Path,
    warnings: &mut Vec<String>,
) -> Result<Vec<(PathBuf, String)>, String> {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut out = Vec::new();
    match ext.as_str() {
        "glb" | "gltf" | "blend" => {
            // .runtimes рядом с источником — все uid-именованные файлы
            // (.gem мешей, .gesk скелетов). Сайдкары им не нужны: плеер
            // ищет их по конвенции пути, реестр .runtimes не сканирует.
            let rt = src
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(asset_ids::RUNTIMES_DIR);
            let rt_rel = Path::new(rel)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(
                    || asset_ids::RUNTIMES_DIR.to_string(),
                    |p| {
                        format!(
                            "{}/{RUNTIMES}",
                            p.display(),
                            RUNTIMES = asset_ids::RUNTIMES_DIR
                        )
                    },
                );
            collect_tree(&rt, &rt_rel, &mut out);
            let found_runtime = !out.is_empty();
            // Одноимённые sibling-ассеты: наборы клипов и скелеты рядом
            // с мешем (merge_anim_clips/resolve_skeleton_asset читают их
            // из папки источника — плееру они нужны как файлы) + их .meta.
            for (sib, sib_ext) in sibling_with_ext(src, "gean")
                .into_iter()
                .chain(sibling_with_ext(src, "gskel"))
            {
                if !asset_ids::asset_scan_metadata(&sib).is_some_and(|m| m.is_file()) {
                    continue;
                }
                let sib_rel = Path::new(rel)
                    .with_extension(&sib_ext)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((sib.clone(), sib_rel.clone()));
                let sib_meta = asset_ids::meta_path_of(&sib);
                if asset_ids::asset_scan_metadata(&sib_meta).is_some_and(|m| m.is_file()) {
                    out.push((
                        sib_meta,
                        asset_ids::meta_path_of(Path::new(&sib_rel))
                            .to_string_lossy()
                            .replace('\\', "/"),
                    ));
                }
            }
            if !found_runtime {
                warnings.push(format!(
                    "{rel}: нет .runtimes (меш не сконвертирован) — откройте сцену в редакторе"
                ));
            }
        }
        "png" | "jpg" | "jpeg" | "tga" => {
            let Some(meta) = asset_ids::read_meta(src) else {
                return Ok(out); // предупреждение о .meta уже выше
            };
            let gtex = crate::texture_import::runtime_gtex_path(src, meta.uid);
            // The authored path was checked above, but a generated .runtimes path
            // can still contain a redirected directory. Never read or rebuild there.
            let trusted = assets_root.canonicalize().map_err(|e| e.to_string())?;
            if gtex.is_file() && !gtex.canonicalize().is_ok_and(|p| p.starts_with(&trusted)) {
                warnings.push(format!("{rel}: недопустимый путь runtime-текстуры"));
            } else if gtex.is_file() {
                if !crate::texture_import::current_cooked_header(&gtex) {
                    crate::texture_import::ensure_gtex(src).map_err(|e| {
                        format!("{rel}: cannot rebuild obsolete texture for packaging: {e}")
                    })?;
                }
                let gtex_rel = gtex
                    .strip_prefix(assets_root)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| gtex.to_string_lossy().replace('\\', "/"));
                out.push((gtex, gtex_rel));
            } else {
                warnings.push(format!(
                    "{rel}: нет .gtex (текстура не сконвертирована) — откройте сцену в редакторе"
                ));
            }
        }
        _ => {}
    }
    Ok(out)
}

/// Все файлы дерева (рекурсивно) как пары (abs, rel-под-префиксом).
fn collect_tree(dir: &Path, rel_prefix: &str, out: &mut Vec<(PathBuf, String)>) {
    if !asset_ids::asset_scan_metadata(dir).is_some_and(|m| m.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(ft) = asset_ids::asset_scan_metadata(&e.path()) else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = format!("{rel_prefix}/{name}");
        if ft.is_dir() {
            collect_tree(&e.path(), &rel, out);
        } else if !e
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gtex"))
            || crate::texture_import::current_cooked_header(&e.path())
        {
            // Keep valid embedded texture runtimes, but a shared runtime tree
            // also contains orphan caches which must not bypass texture migration.
            out.push((e.path(), rel));
        }
    }
}

/// Sibling-файл с тем же stem и другим расширением: (путь, расширение).
fn sibling_with_ext(src: &Path, ext: &str) -> Option<(PathBuf, String)> {
    let stem = src.file_stem()?.to_str()?;
    let dir = src.parent()?;
    Some((dir.join(format!("{stem}.{ext}")), ext.to_string()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) struct Tree {
        pub root: PathBuf,
    }

    impl Tree {
        pub(crate) fn assets(&self) -> PathBuf {
            self.root.join("assets")
        }
        pub(crate) fn project(&self) -> PathBuf {
            self.root.join("project.gproj")
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn write_test_gtex(path: &Path) {
        use crate::tex_codec::{GtexFormat, GtexImage, GtexLevel, write_gtex};
        write_gtex(
            path,
            &GtexImage {
                format: GtexFormat::Rgba8,
                srgb: false,
                invert_g: false,
                width: 1,
                height: 1,
                levels: vec![GtexLevel {
                    width: 1,
                    height: 1,
                    data: vec![0; 4],
                }],
            },
        )
        .unwrap();
    }

    #[test]
    fn component_type_profile_and_graph_survive_sidecar_free_player_build() {
        let t = golden_tree("gameplay_component_package");
        let a = t.assets();
        let data = "gameplay_components/nested";
        std::fs::create_dir_all(a.join(data)).unwrap();
        let schema = format!("{data}/UnrelatedFilename.gcs");
        let profile = format!("{data}/Preset.gcp");
        let graph = "behaviors/component.geb";
        let graph_asset = graphon_behavior::BehaviorGraph::new("Test").to_geb_string().unwrap();
        std::fs::write(a.join(graph), graph_asset).unwrap();
        let graph_uid = asset_ids::ensure_uid(&a.join(graph), asset_ids::MetaKind::BehaviorGraph).unwrap();
        std::fs::write(a.join(&schema), format!("name: TestComponent\nbehavior: {{uid: {graph_uid}, path: behaviors/old.geb}}\n")).unwrap();
        let schema_uid = asset_ids::ensure_uid(&a.join(&schema), asset_ids::MetaKind::GameplaySchema).unwrap();
        std::fs::write(a.join(&profile), format!("schema: {{uid: {schema_uid}, path: {schema}}}\ncomponent: TestComponent\nvalues: {{}}\n")).unwrap();
        let profile_uid = asset_ids::ensure_uid(&a.join(&profile), asset_ids::MetaKind::GameplayProfile).unwrap();
        let mut scene = crate::scene::SceneData::demo();
        scene.objects[0].gameplay.insert("TestComponent".into(), Default::default());
        scene.objects[0].component_metadata.set_linked_schema("TestComponent",Some(ges(schema_uid, &schema)));
        let link = ges(profile_uid, &profile);
        scene.objects[0].component_metadata.set_profile("TestComponent", Some(link.clone()));
        std::fs::write(a.join("scenes/main.ges"), scene.to_ges_string(None).unwrap()).unwrap();
        std::fs::write(a.join(data).join("unused.gcs"), "name: Unused\n").unwrap();
        let mut project = ProjectSettings::default();
        project.scenes.push(ges(0, "scenes/main.ges"));
        let plan = collect(&project, &a).unwrap();
        for path in [schema.as_str(), profile.as_str(), graph] { assert!(plan.contains_dst(path), "{path}"); }
        assert!(!plan.contains_dst(&format!("{data}/unused.gcs")));
        let out = t.root.join("out");
        let dll = t.root.join("fake_OpenAL32.dll");
        std::fs::write(&dll, b"dll").unwrap();
        super::super::package::package(&plan, &t.project(), &dll, &out, "1.0", &Default::default()).unwrap();
        let ids = asset_ids::AssetRegistry::from_uids(&std::fs::read_to_string(out.join("data/uids.map")).unwrap()).unwrap();
        for (uid,path) in [(schema_uid, schema.as_str()),(profile_uid,profile.as_str()),(graph_uid,graph)] {
            assert_eq!(ids.path_of(uid),Some(path));
            assert!(!asset_ids::meta_path_of(&out.join("data/assets").join(path)).exists());
        }
        let loaded = crate::scene::GameplaySchemaRegistry::load_dir_with_assets(&out.join("data/assets/gameplay_components"), &ids).unwrap();
        assert_eq!(loaded.bound_behavior("TestComponent").map(|r| r.uid), Some(graph_uid));
        assert!(loaded.profile_values("TestComponent", &link).is_ok());

        // A duplicate graph UID must not become an arbitrary last-scanned .geb.
        let twin=a.join("behaviors/twin.geb");
        std::fs::copy(a.join(graph),&twin).unwrap();
        std::fs::copy(asset_ids::meta_path_of(&a.join(graph)),asset_ids::meta_path_of(&twin)).unwrap();
        assert!(collect(&project,&a).unwrap_err().contains(&format!("Ambiguous component dependency UID {graph_uid}")));
        std::fs::remove_file(asset_ids::meta_path_of(&twin)).unwrap();
        std::fs::remove_file(twin).unwrap();

        // Recreate a same-name schema and even its old path under a different UID:
        // a previously attached type is missing, never rebound by filename or name.
        scene.objects[0].component_metadata.set_profile("TestComponent",None);
        std::fs::write(a.join("scenes/main.ges"),scene.to_ges_string(None).unwrap()).unwrap();
        std::fs::remove_file(asset_ids::meta_path_of(&a.join(&schema))).unwrap();
        assert_ne!(asset_ids::ensure_uid(&a.join(&schema),asset_ids::MetaKind::GameplaySchema),Some(schema_uid));
        assert!(collect(&project,&a).unwrap_err().contains(&schema_uid.to_string()));
    }

    fn write_meta(dir: &Path, name: &str, uid: u64) {
        std::fs::write(dir.join(format!("{name}.meta")), format!("uid: {uid}\n")).unwrap();
    }

    fn ges(uid: u64, path: &str) -> crate::scene::GesRef {
        crate::scene::GesRef {
            uid,
            path: path.into(),
        }
    }

    /// Сцена «золотого» проекта: файл-меш с картами и .gmat, HDRI-небо,
    /// декаль с .gdm, эмиттер звука, поведение на объекте.
    fn scene_yaml() -> String {
        let mut s = String::from(
            "scene:\n  version: 1\n  name: golden\nsettings:\n  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n  sun: { dir: [0.5, 0.48, 0.7], color: [1, 1, 1], intensity: 1 }\n  ambient: { sky: [0.1, 0.1, 0.1], sky_gain: 0.1, ground: [0.1, 0.1, 0.1], ground_gain: 0.1 }\n  sky_mode: hdri\n  sky_env: textures/HDRI/sky.exr\nnodes:\n",
        );
        // Меш: источник с #именем, карты, .gmat, поведение на объекте.
        s.push_str(
            "  - id: 1\n    name: hero\n    kind: mesh\n    mesh:\n      source: { path: \"file:meshes/hero.glb#Hero\" }\n      material:\n        albedo: [1, 1, 1]\n        texture: { path: \"textures/alb.png\" }\n        texture_normal: { path: \"textures/nrm.png\" }\n        material: { path: \"materials/m.gmat\" }\n    behavior_graph: { path: behaviors/step.geb }\n",
        );
        // Декаль с .gdm.
        s.push_str(
            "  - id: 2\n    name: spot\n    kind: decal\n    decal:\n      diameter: 2.0\n      color: [1, 1, 1]\n      alpha: 1.0\n      roughness: 0.5\n      material: { path: \"decals/d.gdm\" }\n",
        );
        // Эмиттер звука (сцена тянет звук напрямую, .geb — транзитивно).
        s.push_str(
            "  - id: 3\n    name: steps\n    kind: audio\n    transform: {}\n    audio:\n      buffer: { path: \"assets/sounds/step.wav\" }\n      gain: 1.0\n      pitch: 1.0\n      looping: false\n      reference_distance: 1.0\n      max_distance: 30.0\n      send_reverb: 0.0\n      send_echo: 0.0\n      occlusion: 0.0\n",
        );
        s
    }

    /// Temp-дерево «золотого» проекта со всеми видами ассетов и их
    /// runtime-формами. Переиспользуется тестом упаковки (Б3).
    pub(crate) fn golden_tree(tag: &str) -> Tree {
        let root = std::env::temp_dir().join(format!("graphon_build_{}_{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = root.join("assets");
        std::fs::create_dir_all(&a).unwrap();

        std::fs::create_dir_all(a.join("scenes")).unwrap();
        let scene = scene_yaml();
        // Fail-fast: сцена обязана парситься тем же парсером, что читает
        // её refs_index — иначе замыкание молча пустое.
        crate::scene::SceneData::from_ges_str(&scene, &asset_ids::AssetRegistry::empty())
            .expect("golden-сцена парсится");
        std::fs::write(a.join("scenes/main.ges"), scene).unwrap();
        write_meta(&a.join("scenes"), "main.ges", 100);

        // Меш: источник + .runtimes + sibling-клипы.
        std::fs::create_dir_all(a.join("meshes/.runtimes/ab")).unwrap();
        std::fs::write(a.join("meshes/hero.glb"), b"glb").unwrap();
        write_meta(&a.join("meshes"), "hero.glb", 7);
        std::fs::write(a.join("meshes/.runtimes/ab/hero.gem"), b"gem").unwrap();
        std::fs::write(a.join("meshes/.runtimes/ab/hero.gesk"), b"gesk").unwrap();
        std::fs::write(a.join("meshes/hero.gean"), b"gean").unwrap();
        write_meta(&a.join("meshes"), "hero.gean", 8);

        // Текстуры: источники + .gtex по uid из .meta.
        std::fs::create_dir_all(a.join("textures")).unwrap();
        for (name, uid) in [("alb.png", 5u64), ("nrm.png", 6)] {
            std::fs::write(a.join(format!("textures/{name}")), b"png").unwrap();
            write_meta(&a.join("textures"), name, uid);
            let gtex_dir = a.join(format!("textures/.runtimes/{:02x}", uid >> 56));
            std::fs::create_dir_all(&gtex_dir).unwrap();
            write_test_gtex(&gtex_dir.join(format!("{uid:016x}.gtex")));
        }
        // HDRI: runtime-форма — сам файл.
        std::fs::create_dir_all(a.join("textures/HDRI")).unwrap();
        std::fs::write(a.join("textures/HDRI/sky.exr"), b"exr").unwrap();
        write_meta(&a.join("textures/HDRI"), "sky.exr", 9);

        // Звук + поведение, ссылающееся на звук (транзитивно в билд).
        std::fs::create_dir_all(a.join("sounds")).unwrap();
        std::fs::write(a.join("sounds/step.wav"), b"wav").unwrap();
        write_meta(&a.join("sounds"), "step.wav", 10);
        std::fs::create_dir_all(a.join("behaviors")).unwrap();
        std::fs::write(
            a.join("behaviors/step.geb"),
            "nodes:\n  - kind: play-sound\n    buffer: assets/sounds/step.wav\n",
        )
        .unwrap();
        write_meta(&a.join("behaviors"), "step.geb", 11);

        // Материалы: .gmat со слотами, .gdm декали.
        std::fs::create_dir_all(a.join("materials")).unwrap();
        let mut m = crate::graphon_material::GraphonMaterial::new("m");
        m.texture = Some(ges(0, "textures/alb.png"));
        m.texture_normal = Some(ges(0, "textures/nrm.png"));
        std::fs::write(a.join("materials/m.gmat"), m.to_gmat_string().unwrap()).unwrap();
        write_meta(&a.join("materials"), "m.gmat", 12);
        std::fs::create_dir_all(a.join("decals")).unwrap();
        let mut d = crate::graphon_material::DecalMaterial::default();
        d.albedo = Some(ges(0, "textures/alb.png"));
        std::fs::write(a.join("decals/d.gdm"), d.to_gdm_string().unwrap()).unwrap();
        write_meta(&a.join("decals"), "d.gdm", 13);

        std::fs::write(root.join("project.gproj"), "name: Golden\n").unwrap();
        Tree { root }
    }

    /// Б2: замыкание сцены билда включает runtime-формы (gem/gesk/gtex),
    /// HDRI как файл, звук из эмиттера и из .geb, материалы — и не включает
    /// исходники. Сирот нет (все src на диске), дублей нет.
    #[test]
    fn packaging_recooks_legacy_bc_and_skips_orphan_sibling() {
        let tree = golden_tree("legacy_bc");
        let a = tree.assets();
        let source = a.join("textures/nrm.png");
        let name = "textures/nrm.png";
        let runtime = crate::texture_import::runtime_gtex_path(&source, 6);
        let mut old = std::fs::read(&runtime).unwrap();
        old[8..12].copy_from_slice(&5u32.to_le_bytes());
        std::fs::write(&runtime, &old).unwrap();
        let orphan = a.join("meshes/.runtimes/ab/orphan.gtex");
        std::fs::write(&orphan, &old).unwrap();
        // The golden tree's dummy PNG cannot be recovered; do not ship it silently.
        assert!(expand_asset(&a, name, &source, &mut vec![]).is_err());
        assert_eq!(std::fs::read(&runtime).unwrap(), old);
        {
            let f = std::fs::File::create(&source).unwrap();
            let mut png = png::Encoder::new(f, 4, 4);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()
                .unwrap()
                .write_image_data(&[127, 137, 254, 255].repeat(16))
                .unwrap();
        }
        let settings = crate::texture_import::TextureSettings {
            preset: "normal".into(),
            ..Default::default()
        };
        assert!(asset_ids::set_tex_settings(&source, &settings));
        let entries = expand_asset(&a, name, &source, &mut vec![]).unwrap();
        assert!(entries.iter().any(|(path, _)| path == &runtime));
        let bytes = std::fs::read(&runtime).unwrap();
        assert_eq!(&bytes[4..8], &2u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &5u32.to_le_bytes());
        let embedded = a.join("meshes/.runtimes/ab/embedded.gtex");
        write_test_gtex(&embedded);
        let mesh = expand_asset(
            &a,
            "meshes/hero.glb",
            &a.join("meshes/hero.glb"),
            &mut vec![],
        )
        .unwrap();
        assert!(!mesh.iter().any(|(path, _)| path == &orphan));
        assert!(mesh.iter().any(|(path, _)| path == &embedded));
        assert!(orphan.exists());
    }

    #[test]
    fn closure_includes_runtime_and_excludes_sources() {
        let t = golden_tree("closure");
        let mut p = ProjectSettings::default();
        p.scenes.push(ges(0, "scenes/main.ges"));
        let plan = collect(&p, &t.assets()).expect("collect");
        assert!(
            plan.warnings.is_empty(),
            "предупреждений быть не должно: {:?}",
            plan.warnings
        );
        let has = |dst: &str| plan.contains_dst(dst);

        // Сцена + сайдкар.
        assert!(has("scenes/main.ges") && has("scenes/main.ges.meta"));
        // Меш: runtime-формы + sibling-клипы; источник не входит.
        assert!(has("meshes/.runtimes/ab/hero.gem"));
        assert!(has("meshes/.runtimes/ab/hero.gesk"));
        assert!(has("meshes/hero.gean") && has("meshes/hero.gean.meta"));
        assert!(!has("meshes/hero.glb"), "источник меша вне билда");
        assert!(
            has("meshes/hero.glb.meta"),
            ".meta источника нужен: плеер резолвит runtime-.gem по uid из него"
        );
        // Текстуры: .gtex вместо источников; HDRI — сам файл.
        assert!(has("textures/.runtimes/00/0000000000000005.gtex"));
        assert!(has("textures/.runtimes/00/0000000000000006.gtex"));
        assert!(!has("textures/alb.png") && !has("textures/nrm.png"));
        assert!(
            has("textures/alb.png.meta"),
            ".meta источника нужен: плеер находит .gtex по uid из него"
        );
        assert!(has("textures/HDRI/sky.exr") && has("textures/HDRI/sky.exr.meta"));
        // Звук (эмиттер + транзитивно через .geb) и сами ассеты.
        assert!(has("sounds/step.wav") && has("sounds/step.wav.meta"));
        assert!(has("behaviors/step.geb"));
        assert!(has("materials/m.gmat") && has("decals/d.gdm"));
        assert!(
            !has("textures/.runtimes/00/0000000000000005.gtex.meta"),
            "у .gtex нет .meta"
        );

        // Нет дублей, нет сирот: каждый src существует.
        let dsts: BTreeSet<_> = plan.entries.iter().map(|e| e.dst.clone()).collect();
        assert_eq!(dsts.len(), plan.entries.len(), "дублей dst нет");
        for e in &plan.entries {
            assert!(e.src.is_file(), "src на диске: {}", e.src.display());
        }
    }

    #[test]
    fn prefab_graph_player_cooks_nested_variant_assets_without_flattening() {
        let t = golden_tree("prefab_variant_player");
        let a = t.assets();
        let header = scene_yaml().split_once("nodes:\n").unwrap().0.to_owned();
        let dir = a.join("prefabs");
        std::fs::create_dir_all(&dir).unwrap();
        let base = format!("{header}nodes:\n  - id: 1\n    name: base\n    kind: mesh\n    mesh: {{source: {{path: 'procedural:cube'}}, material: {{albedo: [1,1,1]}}}}\n");
        std::fs::write(dir.join("base.gesp"),base).unwrap();
        write_meta(&dir,"base.gesp",101);
        let variant=crate::world::prefab_graph::variant_bytes(&ges(101,"prefabs/renamed.gesp"),&[
            crate::scene::GesPatch::Set{node:1,prop:"material.texture".into(),value:"textures/nrm.png".into()}
        ]).unwrap();
        std::fs::write(dir.join("variant.gesp"),&variant).unwrap();
        write_meta(&dir,"variant.gesp",102);
        let instance=|id:u64,uid:u64,source:&str| format!("{header}nodes:\n  - id: {id}\n    name: link\n    kind: instance\n    instance:\n      source: {{uid: {uid}, path: {source}}}\n");
        std::fs::write(dir.join("building.gesp"),instance(20,102,"prefabs/variant.gesp")).unwrap();
        write_meta(&dir,"building.gesp",103);
        std::fs::write(a.join("scenes/main.ges"),instance(30,103,"prefabs/building.gesp")).unwrap();
        let mut project=ProjectSettings::default();
        project.scenes.push(ges(100,"scenes/main.ges"));
        let plan=collect(&project,&a).unwrap();
        for path in ["prefabs/base.gesp","prefabs/variant.gesp","prefabs/building.gesp","textures/.runtimes/00/0000000000000006.gtex"] {
            assert!(plan.contains_dst(path),"missing {path}: {:?}",plan.warnings);
        }
        assert!(plan.warnings.is_empty(),"{:?}",plan.warnings);
        assert_eq!(std::fs::read(dir.join("variant.gesp")).unwrap(),variant);
    }

    #[test]
    fn prefab_p0_player_closure_includes_effective_patch_assets() {
        let t = golden_tree("prefab_p0_closure");
        let a = t.assets();
        let header = scene_yaml().split_once("nodes:\n").unwrap().0.to_owned();
        std::fs::create_dir_all(a.join("prefabs")).unwrap();
        let template = format!("{header}nodes:\n  - id: 1\n    name: base\n    kind: mesh\n    mesh: {{source: {{path: 'procedural:cube'}}, material: {{albedo: [1,1,1]}}}}\n");
        std::fs::write(a.join("prefabs/base.gesp"), template).unwrap();
        write_meta(&a.join("prefabs"), "base.gesp", 101);
        let stage = format!("{header}{}", r#"nodes:
  - id: 20
    name: patched
    kind: instance
    instance:
      source: {uid: 101, path: prefabs/base.gesp}
      patches:
        - {op: set, node: 1, prop: mesh.source, value: 'meshes/hero.glb#Hero'}
        - {op: set, node: 1, prop: material.texture, value: textures/nrm.png}
        - {op: set, node: 1, prop: name, value: decals/d.gdm}
        - op: add
          node: 1
          child:
            id: 2
            name: child
            kind: mesh
            mesh:
              source: {path: 'procedural:cube'}
              material: {albedo: [1,1,1], material: {uid: 12, path: materials/before_rename.gmat}}
  - id: 21
    name: second
    kind: instance
    instance:
      source: {uid: 101, path: prefabs/before_rename.gesp}
      patches:
        - {op: set, node: 1, prop: behavior_graph, value: behaviors/step.geb}
"#);
        // An independent edge: the Add-only material is the only source of alb.png.
        let mut mat = crate::graphon_material::GraphonMaterial::new("material");
        mat.texture = Some(ges(5, "textures/before_rename.png"));
        std::fs::write(a.join("materials/m.gmat"), mat.to_gmat_string().unwrap()).unwrap();
        std::fs::write(a.join("scenes/main.ges"), &stage).unwrap();
        crate::scene::SceneData::from_ges_str(&stage, &asset_ids::AssetRegistry::empty()).unwrap();
        let mut p = ProjectSettings::default();
        p.scenes.push(ges(100, "scenes/main.ges"));
        let plan = collect(&p, &a).unwrap();
        for dst in [
            "prefabs/base.gesp", "materials/m.gmat", "meshes/.runtimes/ab/hero.gem",
            "behaviors/step.geb", "sounds/step.wav",
            "textures/.runtimes/00/0000000000000005.gtex",
            "textures/.runtimes/00/0000000000000006.gtex",
        ] {
            assert!(plan.contains_dst(dst), "missing {dst}: {:?}", plan.warnings);
        }
        assert!(!plan.contains_dst("decals/d.gdm"), "a display name is not an asset");
        assert!(!plan.contains_dst("meshes/hero.glb") && !plan.contains_dst("textures/nrm.png"));
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);

        let out = t.root.join("player");
        crate::build::package::package(&plan, &t.project(), &t.root.join("unused_dll"), &out, "prefab", &Default::default()).unwrap();
        let data = out.join("data");
        let uids = std::fs::read_to_string(data.join("uids.map")).unwrap();
        let player_registry = asset_ids::AssetRegistry::from_uids(&uids).unwrap();
        assert_eq!(player_registry.path_of(12), Some("materials/m.gmat"));
        assert_eq!(player_registry.path_of(101), Some("prefabs/base.gesp"));
        for dst in ["materials/m.gmat", "meshes/.runtimes/ab/hero.gem",
            "textures/.runtimes/00/0000000000000005.gtex", "sounds/step.wav"] {
            assert_eq!(std::fs::read(a.join(dst)).unwrap(), std::fs::read(data.join("assets").join(dst)).unwrap());
        }
        let missing = stage.replace("uid: 101, path: prefabs/base.gesp", "uid: 182, path: prefabs/missing.gesp");
        std::fs::write(a.join("scenes/main.ges"), missing).unwrap();
        let not_found = collect(&p, &a).unwrap();
        assert!(not_found.warnings.iter().any(|w| w.contains("prefabs/missing.gesp")));
        assert!(!not_found.contains_dst("materials/m.gmat"));

        // A missing allowed edge is diagnosed, an outside path is never copied.
        std::fs::write(t.root.join("outside.wav"), b"must stay outside").unwrap();
        let bad = stage.replace("textures/nrm.png", "../outside.wav")
            .replace("meshes/hero.glb#Hero", "meshes/missing.glb#Hero");
        std::fs::write(a.join("scenes/main.ges"), &bad).unwrap();
        let plan = collect(&p, &a).unwrap();
        assert!(plan.warnings.iter().any(|w| w.contains("meshes/missing.glb")));
        let canonical = a.canonicalize().unwrap();
        assert!(plan.entries.iter().all(|e| e.src.canonicalize().unwrap().starts_with(&canonical)));
        assert!(plan.warnings.iter().any(|w| w.contains("outside.wav")));

        // A syntactically valid but ambiguous template must not be silently remapped.
        std::fs::write(a.join("scenes/main.ges"), &stage).unwrap();
        let ambiguous = format!("{header}nodes:\n  - {{id: 1, name: first, kind: group}}\n  - {{id: 1, name: second, kind: group}}\n");
        std::fs::write(a.join("prefabs/base.gesp"), ambiguous).unwrap();
        let duplicate = collect(&p, &a).unwrap();
        assert!(duplicate.warnings.iter().any(|w| w.contains("prefabs/base.gesp") && w.contains("ID 1")));
        assert!(!duplicate.contains_dst("materials/m.gmat"));

        // A corrupt reachable template is actionable, not a silently empty closure.
        std::fs::write(a.join("prefabs/base.gesp"), ": [not a document").unwrap();
        let broken = collect(&p, &a).unwrap();
        assert!(broken.warnings.iter().any(|w| w.contains("prefabs/base.gesp")));
        assert!(!broken.contains_dst("materials/m.gmat"));
    }

    /// Particle `.gmat → .gsg` и texture override в params доходят до билда.
    #[test]
    fn particle_material_closure_includes_graph_and_param_texture() {
        let t = golden_tree("particle_material");
        let a = t.assets();
        std::fs::write(
            a.join("scenes/main.ges"),
            "scene:\n  version: 1\n  name: particles\nsettings:\n  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\nnodes:\n  - id: 50\n    name: Smoke\n    kind: particles\n    particles:\n      material: { path: materials/particle.gmat }\n",
        )
        .unwrap();
        std::fs::create_dir_all(a.join("shader_graphs")).unwrap();
        std::fs::write(
            a.join("shader_graphs/particle.gsg"),
            "version: 2\nkind: particle\nname: particle\nparams:\n- name: tex\n  default: ''\nnodes:\n- id: 1\n  pos: [0.0, 0.0]\n  kind: particle-output\n- id: 2\n  pos: [0.0, 160.0]\n  kind: param-texture\n  name: tex\nedges: []\n",
        )
        .unwrap();
        write_meta(&a.join("shader_graphs"), "particle.gsg", 80);
        let mut material = crate::graphon_material::GraphonMaterial::new("particle");
        material.shader = Some(ges(80, "shader_graphs/particle.gsg"));
        material.sg_params.insert(
            "tex".into(),
            graphon_render::shader_graph::SgParamValue::Texture(
                graphon_render::shader_graph::SgTexture {
                    path: "textures/particle_param.png".into(),
                    ..Default::default()
                },
            ),
        );
        std::fs::write(
            a.join("materials/particle.gmat"),
            material.to_gmat_string().unwrap(),
        )
        .unwrap();
        write_meta(&a.join("materials"), "particle.gmat", 81);
        std::fs::write(a.join("textures/particle_param.png"), b"png").unwrap();
        write_meta(&a.join("textures"), "particle_param.png", 82);
        let gtex = a.join("textures/.runtimes/00/0000000000000052.gtex");
        std::fs::create_dir_all(gtex.parent().unwrap()).unwrap();
        write_test_gtex(&gtex);

        let mut project = ProjectSettings::default();
        project.scenes.push(ges(0, "scenes/main.ges"));
        let plan = collect(&project, &a).expect("particle collect");
        assert!(plan.contains_dst("materials/particle.gmat"));
        assert!(plan.contains_dst("shader_graphs/particle.gsg"));
        assert!(plan.contains_dst("textures/.runtimes/00/0000000000000052.gtex"));
        assert!(!plan.contains_dst("textures/particle_param.png"));
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
    }

    /// Б6: нода «Загрузить сцену» — сцена из параметра .geb попадает в
    /// билд (RefsIndex эвристика строк собирает rel-путь .ges).
    #[test]
    fn load_scene_reference_pulls_scene() {
        let t = golden_tree("loadscene");
        std::fs::write(
            t.assets().join("behaviors/step.geb"),
            "nodes:\n  - kind: load-scene\n    params:\n      scene: scenes/next.ges\n",
        )
        .unwrap();
        std::fs::write(
            t.assets().join("scenes/next.ges"),
            "scene:\n  version: 1\n  name: next\nnodes: []\n",
        )
        .unwrap();
        write_meta(&t.assets().join("scenes"), "next.ges", 200);
        let mut p = ProjectSettings::default();
        p.scenes.push(ges(0, "scenes/main.ges"));
        let plan = collect(&p, &t.assets()).expect("collect");
        assert!(
            plan.contains_dst("scenes/next.ges"),
            "сцена из «Загрузить сцену» в билде: {:?}",
            plan.scenes
        );
        assert!(plan.contains_dst("scenes/next.ges.meta"));
    }

    /// Footsteps: звук таблицы surfaces живёт только в project.gproj (сцены
    /// его не упоминают) — всё равно обязан попасть в манифест и uids.map.
    /// uid резолвится через реестр (путь-фолбэк), procedural:* и
    /// отсутствующие файлы не ломают сборку.
    #[test]
    fn build_collect_includes_project_surface_sounds() {
        use crate::project::{SurfaceClip, SurfaceDefinition, SurfaceSoundSet};

        let t = golden_tree("surface_sounds");
        std::fs::write(t.assets().join("sounds/gravel.wav"), b"wav").unwrap();
        write_meta(&t.assets().join("sounds"), "gravel.wav", 77);
        let clip = |uid: u64, path: &str| SurfaceClip {
            source: ges(uid, path),
            weight: 1.0,
            gain: 1.0,
            pitch: 1.0,
            trim_start: 0.0,
            trim_end: 0.0,
        };
        let mut p = ProjectSettings::default();
        p.scenes.push(ges(0, "scenes/main.ges"));
        // Первый клип — устаревший путь при живом uid: резолв обязан взять
        // путь из реестра. Второй — тот же файл путём (дедуп после резолва).
        p.surfaces.push(SurfaceDefinition {
            name: "gravel".into(),
            walk: SurfaceSoundSet {
                clips: vec![
                    clip(77, "sounds/stale_name.wav"),
                    clip(0, "sounds/gravel.wav"),
                ],
                ..Default::default()
            },
            ..Default::default()
        });

        let plan = collect(&p, &t.assets()).expect("collect");
        assert!(
            plan.contains_dst("sounds/gravel.wav"),
            "звук surfaces в манифесте: {:?}",
            plan.entries.iter().map(|e| &e.dst).collect::<Vec<_>>()
        );
        assert!(
            plan.contains_dst("sounds/gravel.wav.meta"),
            "сайдкар звука surfaces в манифесте"
        );
        assert!(
            !plan.contains_dst("sounds/stale_name.wav"),
            "устаревший путь не должен попасть в билд"
        );
        assert!(
            plan.warnings.is_empty(),
            "предупреждений нет: {:?}",
            plan.warnings
        );
        let rows = crate::build::uids::rows(&plan);
        assert!(
            rows.iter()
                .any(|(rel, uid)| rel == "sounds/gravel.wav" && *uid == 77),
            "uid звука surfaces в uids.map: {rows:?}"
        );

        // procedural:* — мимо; отсутствующий файл — предупреждение, без паники.
        p.surfaces[0].run.clips = vec![clip(0, "procedural:tone"), clip(0, "sounds/missing.wav")];
        let plan = collect(&p, &t.assets()).expect("collect с отсутствующим звуком");
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("sounds/missing.wav")),
            "отсутствующий звук предупреждает: {:?}",
            plan.warnings
        );
        assert!(!plan.contains_dst("sounds/missing.wav"));
        assert!(
            !plan.warnings.iter().any(|w| w.contains("procedural:")),
            "procedural:* не ассет: {:?}",
            plan.warnings
        );
    }

    /// Б2: пустой список сцен без стартовой — ошибка с подсказкой, куда
    /// добавлять сцены (окно «Проект»).
    #[test]
    fn no_build_scenes_is_error() {
        let t = golden_tree("noscenes");
        let err = collect(&ProjectSettings::default(), &t.assets()).unwrap_err();
        assert!(err.contains("сцен"), "{err}");
        assert!(err.contains("Проект"), "подсказка куда: {err}");
    }

    /// Б4: список сцен пуст, но стартовая задана — билд собирает стартовую
    /// («собрать указанную сцену», а не ошибка/демо).
    #[test]
    fn start_scene_alone_is_built() {
        let t = golden_tree("startonly");
        let mut p = ProjectSettings::default();
        p.start_scene = Some(ges(0, "scenes/main.ges"));
        let plan = collect(&p, &t.assets()).expect("collect по стартовой");
        assert_eq!(plan.scenes, vec!["scenes/main.ges".to_string()]);
        assert!(
            plan.contains_dst("scenes/main.ges"),
            "стартовая в манифесте"
        );
        assert!(
            plan.warnings.is_empty(),
            "предупреждений нет: {:?}",
            plan.warnings
        );
    }

    /// Волна .gsf-4: .gsf-зависимости вызовов доезжают до пака, включая
    /// вложенные (.gsf → .gsf) — раньше обход индекса собирал только .gsg,
    /// и тело вложенной функции в билд не попадало.
    #[test]
    fn gsf_fn_deps_reach_the_pack() {
        use graphon_render::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind, ShaderGraph};
        let t = golden_tree("gsfdeps");
        std::fs::create_dir_all(t.assets().join("shader_graphs/functions")).unwrap();
        write_meta(&t.assets().join("shader_graphs/functions"), "outer.gsf", 60);
        write_meta(&t.assets().join("shader_graphs/functions"), "inner.gsf", 61);
        write_meta(&t.assets().join("shader_graphs"), "consumer.gsg", 62);
        // inner: passthrough (выход из new_function без входов).
        let inner = ShaderGraph::new_function("inner");
        // outer: вызывает inner (uid 0 — резолв по пути).
        let mut outer = ShaderGraph::new_function("outer");
        outer.nodes.push(SgNode::new(
            2,
            [40.0, 40.0],
            SgNodeKind::FunctionCall {
                name: "inner".into(),
                uid: 0,
                path: "shader_graphs/functions/inner.gsf".into(),
                args: vec![],
                rets: vec![SgFnPin {
                    name: "out".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        outer.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        // consumer: surface, вызывает outer.
        let mut consumer = ShaderGraph::new_surface("consumer");
        consumer.nodes.push(SgNode::new(
            2,
            [40.0, 40.0],
            SgNodeKind::FunctionCall {
                name: "outer".into(),
                uid: 0,
                path: "shader_graphs/functions/outer.gsf".into(),
                args: vec![],
                rets: vec![SgFnPin {
                    name: "out".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        consumer.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        std::fs::write(
            t.assets().join("shader_graphs/functions/inner.gsf"),
            inner.to_gsg_string().unwrap(),
        )
        .unwrap();
        std::fs::write(
            t.assets().join("shader_graphs/functions/outer.gsf"),
            outer.to_gsg_string().unwrap(),
        )
        .unwrap();
        std::fs::write(
            t.assets().join("shader_graphs/consumer.gsg"),
            consumer.to_gsg_string().unwrap(),
        )
        .unwrap();
        // Сцена: inline-материал с шейдером consumer.gsg.
        let scene = "scene:
  version: 1
  name: gsfnodes
settings:
  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }
  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }
  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }
nodes:
  - id: 1
    name: a
    kind: mesh
    mesh:
      source: { path: \"procedural:cube\" }
      material: { albedo: [1,1,1], shader: { path: \"shader_graphs/consumer.gsg\" } }
";
        std::fs::write(t.assets().join("scenes/gsfnodes.ges"), scene).unwrap();
        write_meta(&t.assets().join("scenes"), "gsfnodes.ges", 63);
        let mut p = ProjectSettings::default();
        p.scenes.push(ges(0, "scenes/gsfnodes.ges"));
        let plan = collect(&p, &t.assets()).expect("collect");
        assert!(
            plan.contains_dst("shader_graphs/consumer.gsg"),
            "потребитель в паке"
        );
        assert!(
            plan.contains_dst("shader_graphs/functions/outer.gsf"),
            "тело вызова .gsg → .gsf в паке"
        );
        assert!(
            plan.contains_dst("shader_graphs/functions/inner.gsf"),
            "вложенное тело .gsf → .gsf доехало: {:?}",
            plan.entries.iter().map(|e| &e.dst).collect::<Vec<_>>()
        );
    }

    /// Б4: стартовая НЕ в списке сцен — всё равно попадает в замыкание,
    /// иначе плееру нечего было бы запускать (молчаливый откат на демо).
    #[test]
    fn start_scene_outside_list_is_added() {
        let t = golden_tree("startextra");
        let mut p = ProjectSettings::default();
        p.scenes.push(ges(0, "scenes/main.ges"));
        p.start_scene = Some(ges(0, "scenes/main.ges"));
        // Та же сцена и так в списке — дублей и варнингов быть не должно.
        let plan = collect(&p, &t.assets()).expect("collect");
        assert_eq!(plan.scenes.len(), 1, "без дублей: {:?}", plan.scenes);
        // Второй файл сцены, чтобы стартовая отличалась от списка: кладем
        // копию под другим именем и указываем её стартовой.
        std::fs::copy(
            t.assets().join("scenes/main.ges"),
            t.assets().join("scenes/alt.ges"),
        )
        .unwrap();
        std::fs::write(t.assets().join("scenes/alt.ges.meta"), "uid: 101\n").unwrap();
        let mut p2 = ProjectSettings::default();
        p2.scenes.push(ges(0, "scenes/main.ges"));
        p2.start_scene = Some(ges(0, "scenes/alt.ges"));
        let plan2 = collect(&p2, &t.assets()).expect("collect 2");
        assert_eq!(
            plan2.scenes,
            vec!["scenes/alt.ges".to_string(), "scenes/main.ges".to_string()],
            "стартовая вне списка добавлена: {:?}",
            plan2.scenes
        );
    }
}
