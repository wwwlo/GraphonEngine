//! Глобальный рефакторинг тегов (GameplayTags-модель): переименование тега
//! правит все .ges/.gesp (теги объектов) и .geb (ноды HasTag/FindByTag/
//! Chase) под assets/. Round-trip писателей байт-стабилен (golden-тесты
//! scene/behavior_panel), поэтому batch-перезапись безопасна; вотчер сам
//! пересоберёт RefsIndex по новым mtime.
//!
//! Кросс-файлового undo нет (как у переименования шин микшера): защита —
//! превью затронутых файлов в диалоге и отчёт в лог/«Консоль».

use std::path::{Path, PathBuf};

/// Итог переименования: сколько файлов переписано и что пропущено с причиной
/// (битый YAML, файл занят — рефакторинг не прерывается посреди списка).
pub struct RenameReport {
    pub renamed_files: usize,
    pub skipped: Vec<(String, String)>,
}

/// Абсолютный путь файла по rel с assets/-префиксом («assets/x.ges»).
fn abs_of(root: &Path, rel: &str) -> PathBuf {
    let rel = rel.strip_prefix("assets/").unwrap_or(rel);
    root.join(rel)
}

/// Рекурсивный список .ges/.gesp/.geb под корнем — rel-пути с assets/-
/// префиксом, отсортированы (детерминированный отчёт и превью).
pub fn scan_tag_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_dir() {
            walk(root, &p, out);
        } else if ft.is_file() {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            if matches!(ext, "ges" | "gesp" | "geb") {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(format!(
                        "assets/{}",
                        rel.to_string_lossy().replace('\\', "/")
                    ));
                }
            }
        }
    }
}

/// Заменить old→new в тегах сцены (ВСЕ виды сущностей); вернуть число замен.
pub fn rename_in_scene(scene: &mut crate::scene::SceneData, old: &str, new: &str) -> usize {
    let mut n = 0;
    let mut rename = |tags: &mut Vec<String>| {
        for t in tags.iter_mut() {
            if t == old {
                *t = new.to_string();
                n += 1;
            }
        }
    };
    for o in &mut scene.objects {
        rename(&mut o.tags);
    }
    for l in &mut scene.lights {
        rename(&mut l.tags);
    }
    for c in &mut scene.cameras {
        rename(&mut c.tags);
    }
    for g in &mut scene.groups {
        rename(&mut g.tags);
    }
    for e in &mut scene.audio {
        rename(&mut e.tags);
    }
    for pn in &mut scene.particles {
        rename(&mut pn.tags);
    }
    for d in &mut scene.decals {
        rename(&mut d.tags);
    }
    for v in &mut scene.post_volumes {
        rename(&mut v.tags);
    }
    n
}

/// Тег встречается в сцене (любой вид сущности).
fn scene_has_tag(scene: &crate::scene::SceneData, tag: &str) -> bool {
    let mut scan = |tags: &[String]| tags.iter().any(|t| t == tag);
    scene.objects.iter().any(|o| scan(&o.tags))
        || scene.lights.iter().any(|l| scan(&l.tags))
        || scene.cameras.iter().any(|c| scan(&c.tags))
        || scene.groups.iter().any(|g| scan(&g.tags))
        || scene.audio.iter().any(|e| scan(&e.tags))
        || scene.particles.iter().any(|p| scan(&p.tags))
        || scene.decals.iter().any(|d| scan(&d.tags))
        || scene.post_volumes.iter().any(|v| scan(&v.tags))
}

/// Строковые параметры, содержащие теги, у каждого вида ноды.
pub(crate) fn tag_param_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "has-tag" | "find-by-tag" | "add-tag" | "remove-tag" => &["tag"],
        "chase" => &["target_tag", "avoid_tag"],
        "move-to" => &["avoid_tag"],
        "find-target" => &["target_tag"],
        _ => &[],
    }
}

/// Заменить old→new в теговых нодах графа; вернуть число замен.
/// v2: теги — строковые параметры теговых видов (kind по строке).
pub fn rename_in_graph(
    g: &mut crate::behavior_graph::BehaviorGraph,
    old: &str,
    new: &str,
) -> usize {
    let mut n = 0;
    for node in &mut g.nodes {
        for key in tag_param_keys(&node.kind) {
            if let Some(crate::behavior_graph::BgParamValue::Str(tag)) = node.params.get_mut(*key) {
                if *tag == old {
                    *tag = new.to_string();
                    n += 1;
                }
            }
        }
    }
    n
}

/// Переименовать тег в файле: round-trip парсер→мутация→писатель. Ok(n) —
/// n замен (0 — тега не было, файл не трогаем), Err — файл пропускается.
fn rename_in_file(path: &Path, old: &str, new: &str) -> Result<usize, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("чтение: {e}"))?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext {
        "ges" | "gesp" => {
            let mut scene = crate::scene::SceneData::from_ges_str(
                &text,
                &crate::asset_ids::AssetRegistry::empty(),
            )
            .map_err(|e| format!("парсинг сцены: {e}"))?;
            let n = rename_in_scene(&mut scene, old, new);
            if n > 0 {
                let out = scene
                    .to_ges_string(None)
                    .map_err(|e| format!("сериализация: {e}"))?;
                std::fs::write(path, out).map_err(|e| format!("запись: {e}"))?;
            }
            Ok(n)
        }
        "geb" => {
            let mut g = crate::behavior_graph::load_geb_str(&text)
                .map_err(|e| format!("парсинг графа: {e}"))?;
            let n = rename_in_graph(&mut g, old, new);
            if n > 0 {
                let out = g
                    .to_geb_string()
                    .map_err(|e| format!("сериализация: {e}"))?;
                std::fs::write(path, out).map_err(|e| format!("запись: {e}"))?;
            }
            Ok(n)
        }
        _ => Ok(0),
    }
}

/// Файлы, где тег встречается (превью диалога рефакторинга): каждый
/// кандидат парсится, тег ищется в объектах/нодах. Битые файлы — отдельным
/// списком с причинами (они не помешают рефакторингу, но автор должен видеть).
pub fn files_with_tag(
    root: &Path,
    files: &[String],
    tag: &str,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut hits = Vec::new();
    let mut broken = Vec::new();
    for rel in files {
        let path = abs_of(root, rel);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let found = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
                    "ges" | "gesp" => crate::scene::SceneData::from_ges_str(
                        &text,
                        &crate::asset_ids::AssetRegistry::empty(),
                    )
                    .map(|s| scene_has_tag(&s, tag))
                    .map_err(|e| format!("парсинг сцены: {e}")),
                    "geb" => crate::behavior_graph::load_geb_str(&text)
                        .map(|g| {
                            g.nodes.iter().any(|n| {
                                tag_param_keys(&n.kind)
                                    .iter()
                                    .any(|key| n.param_str(key) == tag)
                            })
                        })
                        .map_err(|e| format!("парсинг графа: {e}")),
                    _ => Ok(false),
                };
                match found {
                    Ok(true) => hits.push(rel.clone()),
                    Ok(false) => {}
                    Err(reason) => broken.push((rel.clone(), reason)),
                }
            }
            Err(e) => broken.push((rel.clone(), format!("чтение: {e}"))),
        }
    }
    (hits, broken)
}

/// Все теги контента (объекты сцен/префабов + теговые ноды графов), не
/// входящие в known (словарь проекта + системные) — для «Собрать из
/// контента». Битые файлы пропускаются (RefsIndex покажет свои диагностики).
pub fn collect_unknown_tags(
    root: &Path,
    files: &[String],
    known: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for rel in files {
        let Ok(text) = std::fs::read_to_string(abs_of(root, rel)) else {
            continue;
        };
        let mut add = |t: &str| {
            if !t.is_empty() && !known.contains(t) && !out.iter().any(|x| x == t) {
                out.push(t.to_string());
            }
        };
        match rel.rsplit('.').next().unwrap_or("") {
            "ges" | "gesp" => {
                if let Ok(s) = crate::scene::SceneData::from_ges_str(
                    &text,
                    &crate::asset_ids::AssetRegistry::empty(),
                ) {
                    let mut scan = |tags: &[String]| {
                        for t in tags {
                            add(t);
                        }
                    };
                    for o in &s.objects {
                        scan(&o.tags);
                    }
                    for l in &s.lights {
                        scan(&l.tags);
                    }
                    for c in &s.cameras {
                        scan(&c.tags);
                    }
                    for g in &s.groups {
                        scan(&g.tags);
                    }
                    for e in &s.audio {
                        scan(&e.tags);
                    }
                    for pn in &s.particles {
                        scan(&pn.tags);
                    }
                    for d in &s.decals {
                        scan(&d.tags);
                    }
                    for v in &s.post_volumes {
                        scan(&v.tags);
                    }
                }
            }
            "geb" => {
                if let Ok(g) = crate::behavior_graph::load_geb_str(&text) {
                    for n in &g.nodes {
                        for key in tag_param_keys(&n.kind) {
                            add(n.param_str(key));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out.sort();
    out
}

/// Batch-переименование по списку файлов. exclude — rel-путь открытой сцены:
/// её диск не трогаем (у автора могут быть несохранённые правки; живой мир
/// переименовывает вызывающий, сцена помечается dirty).
pub fn rename_tag_in_files(
    root: &Path,
    files: &[String],
    old: &str,
    new: &str,
    exclude: Option<&str>,
) -> RenameReport {
    let mut report = RenameReport {
        renamed_files: 0,
        skipped: Vec::new(),
    };
    for rel in files {
        if exclude.is_some_and(|x| x == rel) {
            continue;
        }
        match rename_in_file(&abs_of(root, rel), old, new) {
            Ok(0) => {}
            Ok(_) => report.renamed_files += 1,
            Err(reason) => report.skipped.push((rel.clone(), reason)),
        }
    }
    report
}

/// Переименовать тег в ЖИВОМ мире (открытая сцена): инстансы + загруженные
/// графы + запись словаря проекта. Возвращает число замен; мир трогается
/// (dirty) только при реальных заменах.
pub fn rename_tag_in_world(world: &mut crate::world::World, old: &str, new: &str) -> usize {
    let mut n = 0;
    for o in &mut world.instances {
        for t in o.tags.iter_mut() {
            if t == old {
                *t = new.to_string();
                n += 1;
            }
        }
    }
    for g in world.behavior_graphs.values_mut() {
        n += rename_in_graph(g, old, new);
    }
    if let Some(i) = world.project.tags.iter().position(|t| t == old) {
        world.project.tags[i] = new.to_string();
        world.project.tags.sort();
    }
    if n > 0 {
        world.tag_version += 1;
        world.touch();
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Дерево в temp: сцена с тегами, граф с теговыми нодами. Проверяем
    /// скан, превью, batch-переименование и отсутствие потерь round-trip.
    #[test]
    fn rename_flow_hits_scene_and_graph() {
        let dir =
            std::env::temp_dir().join(format!("graphon_tag_ops_{}_{}", std::process::id(), "flow"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.ges"),
            "scene: { version: 1, name: t }\nsettings:\n  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }\n  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }\n  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }\nnodes:\n  - id: 1\n    name: А\n    tags: [goblin]\n    mesh:\n      source: { path: procedural:cube }\n  - id: 2\n    name: Камера\n    kind: camera\n    tags: [goblin]\n    camera: {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("b.geb"),
            "version: 1\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: has-tag\n    tag: goblin\n  - id: 2\n    pos: [0.0, 0.0]\n    kind: chase\n    target_tag: goblin\n    avoid_tag: goblin\n    speed: 2.0\n    attack_range: 1.5\n    attack_damage: 10.0\n    attack_rate: 1.0\n    radius: 0.3\n    half_height: 0.9\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("d.geb"),
            "version: 2\nname: d\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: find-target\n    params:\n      target_tag: goblin\n  - id: 2\n    pos: [0.0, 0.0]\n    kind: move-to\n    params:\n      avoid_tag: goblin\n",
        )
        .unwrap();
        std::fs::write(dir.join("c.txt"), "не ассет").unwrap();

        let files = scan_tag_files(&dir);
        assert_eq!(files.len(), 3, "только ges/geb: {files:?}");

        let (hits, broken) = files_with_tag(&dir, &files, "goblin");
        assert_eq!(hits.len(), 3, "{hits:?}");
        assert!(broken.is_empty(), "{broken:?}");
        let (hits2, _) = files_with_tag(&dir, &files, "orc");
        assert!(hits2.is_empty());

        let report = rename_tag_in_files(&dir, &files, "goblin", "orc", None);
        assert_eq!(report.renamed_files, 3, "{:?}", report.skipped);
        assert!(report.skipped.is_empty());

        // Повторное чтение: теги заменены, старый не остался.
        let text = std::fs::read_to_string(dir.join("a.ges")).unwrap();
        assert!(text.contains("orc"), "{text}");
        assert!(
            !text.contains("goblin"),
            "старый тег не должен остаться: {text}"
        );
        // Рефакторинг тронул и не-меш сущность (камера).
        let scene =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(
            scene.cameras[0].tags,
            vec!["orc".to_string()],
            "тег камеры переименован"
        );
        let g = crate::behavior_graph::load_geb_str(
            &std::fs::read_to_string(dir.join("b.geb")).unwrap(),
        )
        .unwrap();
        use crate::behavior_graph::BgNodeKind;
        assert!(matches!(
            crate::behavior_graph::kind_of(&g.nodes[0]),
            Some(BgNodeKind::HasTag { tag, .. }) if tag == "orc"
        ));
        assert!(matches!(
            crate::behavior_graph::kind_of(&g.nodes[1]),
            Some(BgNodeKind::Chase { target_tag, .. }) if target_tag == "orc"
        ));
        assert!(matches!(
            g.nodes[1].params.get("avoid_tag"),
            Some(crate::behavior_graph::BgParamValue::Str(tag)) if tag == "orc"
        ));
        // v2 find-target: params.target_tag переименован тем же проходом.
        let d = crate::behavior_graph::load_geb_str(
            &std::fs::read_to_string(dir.join("d.geb")).unwrap(),
        )
        .unwrap();
        assert!(
            matches!(
                d.nodes[0].params.get("target_tag"),
                Some(crate::behavior_graph::BgParamValue::Str(tag)) if tag == "orc"
            ),
            "find-target переименован: {:?}",
            d.nodes[0].params
        );
        assert!(
            matches!(
                d.nodes[1].params.get("avoid_tag"),
                Some(crate::behavior_graph::BgParamValue::Str(tag)) if tag == "orc"
            ),
            "move-to.avoid_tag переименован: {:?}",
            d.nodes[1].params
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Битый кандидат не роняет рефакторинг: файл уходит в skipped с причиной,
    /// остальные переписываются.
    #[test]
    fn rename_skips_broken_file() {
        let dir = std::env::temp_dir().join(format!(
            "graphon_tag_ops_{}_{}",
            std::process::id(),
            "broken"
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bad.ges"), "not: [valid").unwrap();
        std::fs::write(
            dir.join("good.ges"),
            "scene: { version: 1, name: t }\nsettings:\n  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }\n  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }\n  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }\nnodes:\n  - id: 1\n    name: А\n    tags: [goblin]\n    mesh:\n      source: { path: procedural:cube }\n",
        )
        .unwrap();
        let files = scan_tag_files(&dir);
        let report = rename_tag_in_files(&dir, &files, "goblin", "orc", None);
        assert_eq!(report.renamed_files, 1);
        assert_eq!(report.skipped.len(), 1, "{:?}", report.skipped);
        assert!(report.skipped[0].0.ends_with("bad.ges"));
        let (hits, broken) = files_with_tag(&dir, &files, "goblin");
        assert!(hits.is_empty(), "{hits:?}");
        assert_eq!(broken.len(), 1, "битый определяется при превью: {broken:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// collect_unknown_tags: известные (словарь+системные) отфильтрованы,
    /// дубли схлоплены, результат отсортирован.
    #[test]
    fn collect_filters_known_and_dedupes() {
        let dir = std::env::temp_dir().join(format!(
            "graphon_tag_ops_{}_{}",
            std::process::id(),
            "collect"
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.ges"),
            "scene: { version: 1, name: t }\nsettings:\n  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }\n  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }\n  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }\nnodes:\n  - id: 1\n    name: А\n    tags: [player, goblin]\n    mesh:\n      source: { path: procedural:cube }\n  - id: 2\n    name: Б\n    tags: [goblin]\n    mesh:\n      source: { path: procedural:cube }\n",
        )
        .unwrap();
        let known: std::collections::HashSet<String> = ["player".to_string()].into_iter().collect();
        let files = scan_tag_files(&dir);
        let tags = collect_unknown_tags(&dir, &files, &known);
        assert_eq!(tags, vec!["goblin".to_string()], "{tags:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
