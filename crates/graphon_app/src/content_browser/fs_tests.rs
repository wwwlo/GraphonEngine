//! Точечные тесты FS-операций Asset Browser (DnD): перенос/копирование
//! файла ассета вместе с .meta/.paint/runtime-кэшем и пакетный отчёт.
//! Временный каталог собственный — без смены CWD и без зависимости от
//! тестовых хелперов соседних модулей.
use super::*;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::asset_ids::{self, ImportSettings, MaterialMode, MetaKind};
use crate::texture_import::TexPreset;

/// Уникальный временный корень: pid + счётчик + тег, без CWD.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "graphon_cbfs_{}_{}_{tag}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"data").unwrap();
}

fn runtime_dir(parent: &Path, uid: u64) -> PathBuf {
    parent
        .join(asset_ids::RUNTIMES_DIR)
        .join(format!("{:02x}", (uid >> 56) as u8))
}

/// Move: файл + .meta (uid) + .paint + runtime-артефакт переезжают вместе,
/// старых копий не остаётся.
#[test]
fn fs_move_keeps_uid_meta_paint_and_runtime() {
    let t = TempRoot::new("mv_all");
    let root = t.0.clone();
    let src = root.join("meshes/hero.glb");
    touch(&src);
    let uid = asset_ids::ensure_uid(&src, MetaKind::Mesh).unwrap();
    let paint_src = graphon_render::paint::paint_sidecar_path(&src);
    std::fs::write(&paint_src, b"paint-set").unwrap();
    let rt_dir = runtime_dir(&root.join("meshes"), uid);
    std::fs::create_dir_all(&rt_dir).unwrap();
    let rt = rt_dir.join(format!("{uid:016x}.glb"));
    std::fs::write(&rt, b"glb").unwrap();

    let new_rel = fs_move(&root, "meshes/hero.glb", "packs").unwrap();
    assert_eq!(new_rel, "packs/hero.glb");
    let dst = root.join(&new_rel);
    assert!(dst.is_file(), "файл на новом месте");
    assert!(!src.exists(), "старого файла нет");
    assert_eq!(
        asset_ids::read_meta(&dst).unwrap().uid,
        uid,
        "uid пережил move"
    );
    assert!(
        !asset_ids::meta_path_of(&src).exists(),
        "старая .meta убрана"
    );
    assert_eq!(
        std::fs::read(graphon_render::paint::paint_sidecar_path(&dst)).unwrap(),
        b"paint-set",
        ".paint переехал"
    );
    assert!(!paint_src.exists(), "старого .paint нет");
    let new_rt = runtime_dir(&root.join("packs"), uid).join(format!("{uid:016x}.glb"));
    assert_eq!(std::fs::read(&new_rt).unwrap(), b"glb", "runtime переехал");
    assert!(!rt.exists(), "старого runtime-файла нет");
    assert!(!rt_dir.exists(), "пустая корзина .runtimes схлопнута");
}

/// Copy: свободное имя, оригинал не тронут, у копии НОВЫЙ uid, настройки
/// импорта/текстуры/материала сохранены, runtime-слой сброшен, .paint
/// скопирован под именем копии.
#[test]
fn fs_copy_gets_unique_name_new_uid_and_settings() {
    let t = TempRoot::new("cp_meta");
    let root = t.0.clone();
    let src = root.join("textures/stone.png");
    touch(&src);
    let old_uid = asset_ids::ensure_uid(&src, MetaKind::Texture).unwrap();
    let settings = ImportSettings {
        scale: 2.5,
        flip_uv_v: true,
        smooth_normals: true,
    };
    assert!(asset_ids::set_settings(&src, &settings));
    assert!(asset_ids::set_material_mode(&src, MaterialMode::Inline));
    let tex = crate::texture_import::TextureSettings {
        preset: "normal".into(),
        invert_g: true,
        quality: "high".into(),
        ..Default::default()
    };
    assert!(asset_ids::set_tex_settings(&src, &tex));
    let paint_src = graphon_render::paint::paint_sidecar_path(&src);
    std::fs::write(&paint_src, b"paint-set").unwrap();
    // Runtime-кэш источника: копия не должна его унаследовать.
    let rt_dir = runtime_dir(&root.join("textures"), old_uid);
    std::fs::create_dir_all(&rt_dir).unwrap();
    std::fs::write(rt_dir.join(format!("{old_uid:016x}.gtex")), b"gtex").unwrap();

    let new_rel = fs_copy(&root, "textures/stone.png", "textures").unwrap();
    assert_eq!(new_rel, "textures/stone_1.png", "свободное имя копии");
    let dst = root.join(&new_rel);
    assert!(dst.is_file());
    assert!(src.is_file(), "оригинал на месте");
    assert_eq!(
        asset_ids::read_meta(&src).unwrap().uid,
        old_uid,
        "uid оригинала не изменился"
    );

    let meta = asset_ids::read_meta(&dst).expect(".meta копии");
    assert_ne!(meta.uid, old_uid, "у копии новый uid");
    assert_ne!(meta.uid, 0);
    assert_eq!(
        meta.settings.as_ref(),
        Some(&settings),
        "настройки сохранены"
    );
    assert_eq!(
        meta.tex.as_ref(),
        Some(&tex),
        "настройки текстуры сохранены"
    );
    assert_eq!(
        meta.material_mode,
        Some(MaterialMode::Inline),
        "режим материала сохранён"
    );
    assert_eq!(meta.runtime_hash, None, "runtime-отпечатки сброшены");
    assert_eq!(
        std::fs::read(graphon_render::paint::paint_sidecar_path(&dst)).unwrap(),
        b"paint-set",
        ".paint скопирован под именем копии"
    );
    let dst_bucket = runtime_dir(&root.join("textures"), meta.uid);
    assert!(
        !dst_bucket.exists() || std::fs::read_dir(&dst_bucket).unwrap().next().is_none(),
        "runtime-кэш копии не создан"
    );
}

/// Copy без .meta у источника: копия получает свежий uid (ensure_uid).
#[test]
fn fs_copy_mints_meta_when_source_has_none() {
    let t = TempRoot::new("cp_bare");
    let root = t.0.clone();
    let src = root.join("textures/raw.png");
    touch(&src);
    let new_rel = fs_copy(&root, "textures/raw.png", "textures").unwrap();
    assert_eq!(new_rel, "textures/raw_1.png");
    let dst = root.join(&new_rel);
    assert!(dst.is_file());
    assert!(
        asset_ids::read_meta(&dst).is_some(),
        ".meta заведена на копии"
    );
    assert!(
        !asset_ids::meta_path_of(&src).exists(),
        "у оригинала .meta не появилась"
    );
}

/// Move-батч: конфликт одного элемента — ошибка, остальные обрабатываются,
/// исходник конфликта и цель не тронуты.
#[test]
fn transfer_batch_rejects_move_collision_atomically() {
    let t = TempRoot::new("batch_move");
    let root = t.0.clone();
    touch(&root.join("meshes/a.glb"));
    touch(&root.join("meshes/b.glb"));
    std::fs::create_dir_all(root.join("dst")).unwrap();
    std::fs::write(root.join("dst/b.glb"), b"target").unwrap();
    let rels = vec!["meshes/a.glb".to_string(), "meshes/b.glb".to_string()];
    let report = transfer_files(&root, &rels, "dst", false);
    assert!(report.pairs.is_empty());
    assert_eq!(report.errors.len(), 1);
    assert!(root.join("meshes/a.glb").is_file() && root.join("meshes/b.glb").is_file());
    assert_eq!(std::fs::read(root.join("dst/b.glb")).unwrap(), b"target");
    assert!(!root.join("dst/a.glb").is_file());
}
/// Copy-батч: keep both через свободные имена; дубли rel и пустой rel
/// пропускаются счётчиком, ошибок нет.
#[test]
fn transfer_copy_keeps_both_and_dedups() {
    let t = TempRoot::new("batch_copy");
    let root = t.0.clone();
    touch(&root.join("a.glb"));
    touch(&root.join("b.glb"));
    std::fs::create_dir_all(root.join("dst")).unwrap();
    touch(&root.join("dst/a.glb"));
    touch(&root.join("dst/b.glb"));
    let rels = vec![
        "a.glb".to_string(),
        "b.glb".to_string(),
        "a.glb".to_string(),
    ];

    let report = transfer_files(&root, &rels, "dst", true);
    assert!(report.errors.is_empty(), "copy не конфликтует: keep both");
    assert_eq!(
        report.pairs,
        vec![
            ("a.glb".to_string(), "dst/a_1.glb".to_string()),
            ("b.glb".to_string(), "dst/b_1.glb".to_string()),
        ]
    );
    assert_eq!(report.skipped, 1, "duplicate skipped");
    assert!(root.join("a.glb").is_file() && root.join("b.glb").is_file());
    assert!(root.join("dst/a.glb").is_file() && root.join("dst/b.glb").is_file());
    assert!(root.join("dst/a_1.glb").is_file() && root.join("dst/b_1.glb").is_file());
}

/// Stem-sidecars: общий `<stem>.anim.yaml` не уносится, пока рядом остался
/// второй source с тем же stem (.glb/.blend); после переноса обоих едет.
/// Copy клонирует sidecars с НОВЫМ stem, оригинал не трогая.
#[test]
fn stem_sidecars_follow_move_and_copy() {
    let t = TempRoot::new("stem_sc");
    let root = t.0.clone();
    touch(&root.join("meshes/hero.glb"));
    touch(&root.join("meshes/hero.blend"));
    std::fs::write(root.join("meshes/hero.anim.yaml"), b"anim").unwrap();
    std::fs::write(root.join("meshes/hero.bspace.yaml"), b"space").unwrap();

    // Первый source переезжает один — общий sidecar остаётся рядом с .blend.
    assert_eq!(
        fs_move(&root, "meshes/hero.glb", "packs").unwrap(),
        "packs/hero.glb"
    );
    assert!(root.join("meshes/hero.anim.yaml").is_file());
    assert!(!root.join("packs/hero.anim.yaml").exists());
    assert!(!root.join("packs/hero.bspace.yaml").exists());

    // Второй source — другой с тем же stem больше нет, sidecars едут.
    assert_eq!(
        fs_move(&root, "meshes/hero.blend", "packs").unwrap(),
        "packs/hero.blend"
    );
    assert!(!root.join("meshes/hero.anim.yaml").exists());
    assert_eq!(
        std::fs::read(root.join("packs/hero.anim.yaml")).unwrap(),
        b"anim"
    );
    assert_eq!(
        std::fs::read(root.join("packs/hero.bspace.yaml")).unwrap(),
        b"space"
    );

    // Copy: sidecars под stem копии (`rig_1`), оригинал не тронут.
    touch(&root.join("meshes/rig.glb"));
    std::fs::write(root.join("meshes/rig.anim.yaml"), b"rig-anim").unwrap();
    let new_rel = fs_copy(&root, "meshes/rig.glb", "meshes").unwrap();
    assert_eq!(new_rel, "meshes/rig_1.glb");
    assert_eq!(
        std::fs::read(root.join("meshes/rig_1.anim.yaml")).unwrap(),
        b"rig-anim",
        "sidecar копии — под новым stem"
    );
    assert!(
        root.join("meshes/rig.anim.yaml").is_file(),
        "оригинальный sidecar на месте"
    );
}

/// Copy текстуры с суффиксом `_1`: пресет имени копии сам по себе стал бы
/// Albedo, но фактические `tex_settings_of(src)` пинятся в .meta копии.
#[test]
fn copy_texture_pins_effective_preset() {
    let t = TempRoot::new("tex_pin");
    let root = t.0.clone();
    let src = root.join("textures/wall_normal.png");
    touch(&src);
    assert_eq!(
        crate::texture_import::tex_settings_of(&src).preset(),
        TexPreset::Normal,
        "исходный постфикс — normal"
    );

    let new_rel = fs_copy(&root, "textures/wall_normal.png", "textures").unwrap();
    assert_eq!(new_rel, "textures/wall_normal_1.png");
    let dst = root.join(&new_rel);
    let meta = asset_ids::read_meta(&dst).expect(".meta копии");
    let pinned = meta.tex.expect("tex копии запинен");
    assert_eq!(pinned.preset(), TexPreset::Normal);
    assert_eq!(
        crate::texture_import::default_settings_for("wall_normal_1.png", "png").preset(),
        TexPreset::Albedo,
        "постфикс `_1` сам по себе сменил бы пресет"
    );
    assert_eq!(
        crate::texture_import::tex_settings_of(&dst).preset(),
        TexPreset::Normal,
        "фактический пресет копии сохранён"
    );
}

/// Батч-ретаргет: сцена и граф переехали вместе; session.refs ещё хранит
/// старый rel сцены-юзера — он отображается через pairs до чтения файла.
#[test]
fn batch_retarget_maps_moved_scene_user() {
    let t = TempRoot::new("batch_refs");
    let root = t.0.clone();
    std::fs::create_dir_all(root.join("scenes")).unwrap();
    std::fs::create_dir_all(root.join("shader_graphs")).unwrap();
    let scene_old = "scenes/s.ges";
    let scene_new = "scenes/s2.ges";
    std::fs::write(
        root.join(scene_old),
        scene_with_shader("shader_graphs/g.gsg"),
    )
    .unwrap();
    std::fs::rename(root.join(scene_old), root.join(scene_new)).unwrap();

    let mut session = crate::editor::test_session();
    session
        .refs
        .users_of
        .insert("shader_graphs/g.gsg".into(), vec![scene_old.into()]);
    session.refs_dirty = false;
    let pairs = vec![
        (
            "shader_graphs/g.gsg".to_string(),
            "shader_graphs/g2.gsg".to_string(),
        ),
        (scene_old.to_string(), scene_new.to_string()),
    ];
    retarget_instance_parents_batch(&root, &mut session, &pairs);

    let text = std::fs::read_to_string(root.join(scene_new)).expect("сцена на новом месте");
    assert!(
        text.contains("shader_graphs/g2.gsg"),
        "слот шейдера переписан в переехавшей сцене: {text}"
    );
    assert!(
        !text.contains("shader_graphs/g.gsg"),
        "старого пути нет: {text}"
    );
}

/// Сцена с одним объектом и слотом шейдера (путь-строка).
fn scene_with_shader(shader: &str) -> String {
    concat!(
        "scene: { version: 1, name: 'ретаргет' }\n",
        "settings:\n",
        "  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }\n",
        "  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }\n",
        "  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }\n",
        "nodes:\n",
        "  - id: 1\n",
        "    name: А\n",
        "    mesh:\n",
        "      source: { path: procedural:cube }\n",
        "      material:\n",
        "        shader: { uid: 0, path: shader_graphs/gr.gsg }\n",
    )
    .replace("shader_graphs/gr.gsg", shader)
}

/// Ошибка переноса .meta — Err элемента, основной файл и его .meta не
/// тронуты (перенос .meta выполняется до файла).
#[test]
fn fs_move_meta_failure_keeps_source() {
    let t = TempRoot::new("mv_meta_err");
    let root = t.0.clone();
    let src = root.join("meshes/hero.glb");
    touch(&src);
    asset_ids::ensure_uid(&src, MetaKind::Mesh).unwrap();
    // Каталог на месте целевой .meta ломает rename sidecar.
    std::fs::create_dir_all(root.join("packs/hero.glb.meta")).unwrap();

    let err = fs_move(&root, "meshes/hero.glb", "packs").unwrap_err();
    assert!(err.contains(".meta"), "ошибка называет .meta: {err}");
    assert!(src.is_file(), "основной файл остался");
    assert!(
        asset_ids::meta_path_of(&src).is_file(),
        ".meta осталась рядом"
    );
    assert!(!root.join("packs/hero.glb").exists(), "цель не создана");
}

/// Нет .meta и её нельзя завести на новом месте — основной файл
/// откатывается, успешного move без uid нет.
#[test]
fn fs_move_rolls_back_when_uid_cannot_be_created() {
    let t = TempRoot::new("mv_uid_err");
    let root = t.0.clone();
    let src = root.join("meshes/orphan.glb");
    touch(&src);
    std::fs::create_dir_all(root.join("packs/orphan.glb.meta")).unwrap();

    let err = fs_move(&root, "meshes/orphan.glb", "packs").unwrap_err();
    assert!(err.contains(".meta"), "ошибка называет .meta: {err}");
    assert!(src.is_file(), "основной файл откатился");
    assert!(!root.join("packs/orphan.glb").exists(), "на цели файла нет");
}

/// Папки в наборе rel (имя с точкой) — skipped, а не ложная ошибка.
#[test]
fn transfer_moves_directory_with_dot_in_name() {
    let t = TempRoot::new("move_dir");
    let root = t.0.clone();
    std::fs::create_dir_all(root.join("pack.v2")).unwrap();
    std::fs::create_dir_all(root.join("dst")).unwrap();
    let rels = vec!["pack.v2".to_string()];
    let report = transfer_files(&root, &rels, "dst", false);
    assert!(report.errors.is_empty());
    assert_eq!(report.pairs, vec![("pack.v2".into(), "dst/pack.v2".into())]);
    assert!(!root.join("pack.v2").exists() && root.join("dst/pack.v2").is_dir());
}

#[test]
fn folder_operations_reject_unsafe_paths_and_names() {
    let t = TempRoot::new("folder_path_guard");
    let root = t.0.join("assets");
    std::fs::create_dir_all(root.join("pack")).unwrap();
    let outside = t.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    touch(&outside.join("witness.png"));
    for invalid in [
        "",
        ".",
        "..",
        "../outside",
        "pack/../../outside",
        "/absolute",
        "C:/absolute",
        "pack\\..\\outside",
    ] {
        assert!(fs_delete_folder(&root, invalid).is_err(), "{invalid}");
        assert!(
            fs_rename_dir(&root, invalid, "renamed").is_err(),
            "{invalid}"
        );
    }
    for name in [
        "CON", "nul.txt", "COM1", "LPT2.png", "new.", "new ", "x:y", "a#b", "a*b",
    ] {
        assert!(!valid_entry_name(name), "{name}");
        assert!(fs_rename_dir(&root, "pack", name).is_err(), "{name}");
    }
    assert!(root.join("pack").is_dir());
    assert!(outside.join("witness.png").is_file());
}

#[cfg(unix)]
#[test]
fn folder_operations_refuse_links_to_other_trees() {
    let t = TempRoot::new("folder_symlink_guard");
    let root = t.0.join("assets");
    let other = t.0.join("other");
    std::fs::create_dir_all(root.join("pack")).unwrap();
    std::fs::create_dir_all(other.join("nested")).unwrap();
    touch(&other.join("nested/witness.png"));
    std::os::unix::fs::symlink(&other, root.join("pack/redirect")).unwrap();
    assert!(fs_delete_folder(&root, "pack/redirect/nested").is_err());
    assert!(fs_delete_folder(&root, "pack").is_err());
    assert!(fs_rename_dir(&root, "pack", "new").is_err());
    assert!(other.join("nested/witness.png").is_file());
    assert!(crate::asset_ids::AssetRegistry::scan(&root).is_empty());
    assert!(crate::asset_db::AssetDatabase::scan(&root).is_empty());
    assert!(!crate::asset_ids::meta_path_of(&other.join("nested/witness.png")).exists());
}

#[test]
fn new_folder_refuses_file_parent_and_invalid_destination() {
    let t = TempRoot::new("new_folder_error");
    touch(&t.0.join("file.png"));
    assert!(new_folder_at(&t.0, "file.png").is_err());
    assert!(new_folder_at(&t.0, "../escape").is_err());
    assert!(!t.0.join("file.png/Новая папка").exists());
}

#[test]
fn delete_warning_includes_only_external_users_of_subtree() {
    let mut index = crate::refs_index::RefsIndex::default();
    index.users_of.insert(
        "pack/sub/g.gsg".into(),
        vec!["pack/s.ges".into(), "other/s.ges".into()],
    );
    index.users_of.insert(
        "pack/a.png".into(),
        vec!["other/s.ges".into(), "project.gproj".into()],
    );
    index.users_of.insert(
        "pack-other/a.png".into(),
        vec!["other/untouched.ges".into()],
    );
    assert_eq!(
        deletion_users(&index, &[("pack".into(), true)]),
        vec!["other/s.ges", "project.gproj"]
    );
}

#[test]
fn folder_rename_updates_nested_browser_state_and_editor_paths() {
    let mut session = crate::editor::test_session();
    session.scene_path = "assets/pack/sub/s.ges".into();
    session.shader_editing = Some("pack/sub/g.gsg".into());
    session.behavior_editing = Some("pack/sub/b.geb".into());
    session.ui_tabs = vec!["pack/sub/a.gui".into(), "pack-other/b.gui".into()];
    let t = TempRoot::new("rename_browser_navigation");
    std::fs::create_dir_all(t.0.join("pack/sub")).unwrap();
    assert!(session.browser.navigate_in(&t.0, "pack/sub"));
    session
        .browser
        .expanded
        .extend(["pack".into(), "pack/sub".into(), "pack-other".into()]);
    session.browser.select_single("file:pack/sub/a.gem#Part");
    session.browser.settings.favorite_folders = vec!["pack/sub".into(), "pack-other".into()];
    session.browser.settings.favorite_assets = vec!["pack/sub/a.gem".into()];
    retarget_open_editors(&mut session, "pack", "bag");
    session.browser.remap_folder_state("pack", "bag");
    assert_eq!(session.scene_path, "assets/bag/sub/s.ges");
    assert_eq!(session.shader_editing.as_deref(), Some("bag/sub/g.gsg"));
    assert_eq!(session.behavior_editing.as_deref(), Some("bag/sub/b.geb"));
    assert_eq!(session.ui_tabs, ["bag/sub/a.gui", "pack-other/b.gui"]);
    assert_eq!(session.browser.cwd, "bag/sub");
    assert_eq!(
        session.browser.selected.as_deref(),
        Some("file:bag/sub/a.gem#Part")
    );
    assert!(session.browser.expanded.contains("bag/sub"));
    assert!(!session.browser.expanded.contains("pack/sub"));
    assert_eq!(
        session.browser.settings.favorite_folders,
        ["bag/sub", "pack-other"]
    );
    assert_eq!(session.browser.settings.favorite_assets, ["bag/sub/a.gem"]);
}

#[test]
fn folder_rename_retargets_scene_and_graph_moving_together() {
    let t = TempRoot::new("folder_refs");
    let root = &t.0;
    let scene = scene_with_shader("pack/sub/g.gsg");
    touch(&root.join("pack/sub/g.gsg"));
    std::fs::write(root.join("pack/s.ges"), &scene).unwrap();
    let uid = asset_ids::ensure_uid(&root.join("pack/sub/g.gsg"), MetaKind::ShaderGraph).unwrap();
    let index = crate::refs_index::RefsIndex::build(root);
    let rel = rename_folder_transaction(root, &index, "pack", "bag", &[]).unwrap();
    assert_eq!(rel, "bag");
    assert_eq!(
        asset_ids::read_meta(&root.join("bag/sub/g.gsg"))
            .unwrap()
            .uid,
        uid
    );
    let moved_scene = std::fs::read_to_string(root.join("bag/s.ges")).unwrap();
    assert!(moved_scene.contains("bag/sub/g.gsg"));
    assert!(!moved_scene.contains("pack/sub/g.gsg"));
}

#[test]
fn folder_rename_preflight_failure_leaves_tree_and_references_intact() {
    let t = TempRoot::new("folder_rename_preflight");
    let root = &t.0;
    touch(&root.join("pack/sub/g.gsg"));
    let bad = "unknown_reference: pack/sub/g.gsg\n";
    std::fs::write(root.join("unknown.gsg"), bad).unwrap();
    let index = crate::refs_index::RefsIndex::build(root);
    assert!(rename_folder_transaction(root, &index, "pack", "bag", &[]).is_err());
    assert!(root.join("pack/sub/g.gsg").is_file());
    assert!(!root.join("bag").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("unknown.gsg")).unwrap(),
        bad
    );
}

#[test]
fn folder_rename_retargets_uid_path_and_path_only_material_refs() {
    let t = TempRoot::new("folder_rename_material_ref");
    let root = &t.0;
    touch(&root.join("pack/t.png"));
    touch(&root.join("pack/sub/g.gsg"));
    // The test uses an explicit empty index to prove preflight does not rely
    // solely on diagnostic coverage (a .gsm reference is not indexed).
    let source = "parent: { uid: 19, path: pack/sub/g.gsg }\ntexture: { path: pack/t.png }\nname: unchanged\n";
    std::fs::write(root.join("a.gsm"), source).unwrap();
    let index = crate::refs_index::RefsIndex::default();
    assert_eq!(
        rename_folder_transaction(root, &index, "pack", "bag", &[]).unwrap(),
        "bag"
    );
    let saved = std::fs::read_to_string(root.join("a.gsm")).unwrap();
    assert!(saved.contains("bag/sub/g.gsg"));
    assert!(saved.contains("bag/t.png"));
    assert!(saved.contains("uid: 19"));
    assert!(!saved.contains("pack/"));
}

#[test]
fn folder_rename_refuses_to_overwrite_an_open_dependent_document() {
    let t = TempRoot::new("folder_open_dependent");
    let root = &t.0;
    touch(&root.join("pack/g.gsg"));
    let scene = scene_with_shader("pack/g.gsg");
    std::fs::write(root.join("current.ges"), &scene).unwrap();
    let index = crate::refs_index::RefsIndex::build(root);
    assert!(
        rename_folder_transaction(root, &index, "pack", "bag", &["assets/current.ges".into()])
            .is_err()
    );
    assert!(root.join("pack/g.gsg").is_file());
    assert_eq!(
        std::fs::read_to_string(root.join("current.ges")).unwrap(),
        scene
    );
}

#[test]
fn folder_reference_preflight_rejects_ambiguous_and_missing_paths() {
    let t = TempRoot::new("folder_ambiguous_ref");
    let root = &t.0;
    touch(&root.join("pack/t.png"));
    let index = crate::refs_index::RefsIndex::default();
    for value in [
        "source: pack/t.png\n",
        "texture: { path: pack/missing.png }\n",
    ] {
        std::fs::write(root.join("a.gsm"), value).unwrap();
        assert!(rename_folder_transaction(root, &index, "pack", "bag", &[]).is_err());
        assert!(root.join("pack/t.png").is_file());
        assert_eq!(std::fs::read_to_string(root.join("a.gsm")).unwrap(), value);
    }
}

#[test]
fn folder_reference_preflight_includes_loaded_and_draft_documents() {
    let mut session = crate::editor::test_session();
    session.shader_panel.loaded = Some("pack/loaded.gsg".into());
    session.behavior_panel.loaded = Some("pack/loaded.geb".into());
    session.ui_panel.loaded = Some("pack/loaded.gui".into());
    session.curve_draft_rel = Some("pack/draft.gecv".into());
    session.nla_draft_rel = Some("pack/draft.genla".into());
    session.machine_draft_rel = Some("pack/draft.geam".into());
    session.sequence_draft_rel = Some("pack/draft.geseq".into());
    let open = open_reference_documents(&session);
    for rel in [
        "pack/loaded.gsg",
        "pack/loaded.geb",
        "pack/loaded.gui",
        "pack/draft.gecv",
        "pack/draft.genla",
        "pack/draft.geam",
        "pack/draft.geseq",
    ] {
        assert!(open.iter().any(|path| path == rel), "{rel}");
    }
}

#[test]
fn reference_preflight_does_not_backfill_metadata() {
    let t = TempRoot::new("refs_read_only");
    let asset = t.0.join("t.png");
    touch(&asset);
    let meta = crate::asset_ids::meta_path_of(&asset);
    assert!(!meta.exists());
    let _ = crate::refs_index::RefsIndex::build_with_project(
        &t.0,
        &crate::project::ProjectSettings::default(),
    );
    assert!(!meta.exists());
}

#[cfg(windows)]
#[test]
fn windows_junction_is_not_traversed_by_folder_operations_or_scans() {
    let t = TempRoot::new("folder_junction_guard");
    let root = t.0.join("assets");
    let outside = t.0.join("outside");
    std::fs::create_dir_all(root.join("pack")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    touch(&outside.join("witness.png"));
    std::fs::write(outside.join("outside.gsg"), "texture: assets/t.png\n").unwrap();
    let junction = root.join("pack").join("redirect");
    // Junction creation in this controlled temporary fixture does not
    // require symbolic-link privileges, unlike symlink_dir on Windows.
    let output = std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .output()
        .expect("cmd.exe");
    assert!(
        output.status.success(),
        "mklink /J: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Collect results before removing the fixture link. No recursive
    // deletion is used on the junction.
    let rename_rejected = fs_rename_dir(&root, "pack", "bag").is_err();
    let delete_rejected = fs_delete_folder(&root, "pack/redirect").is_err();
    let index = crate::refs_index::RefsIndex::build(&root);
    let registry = crate::asset_ids::AssetRegistry::scan(&root);
    let database = crate::asset_db::AssetDatabase::scan(&root);
    let mut dirs = Vec::new();
    walk_dirs(&root, "", &mut dirs);
    let search_guard = search_all(&root, "witness").is_empty()
        && scan_dir(&root, "pack/redirect").is_empty()
        && !dirs.iter().any(|d| d.contains("redirect"));
    let explorer_rejected = explorer_command(&root, "pack/redirect/witness.png").is_err()
        && explorer_command(&root, "pack/redirect").is_err();
    let navigation_rejected = !Browser::default().navigate_in(&root, "pack/redirect");
    for link in [junction, root.join("bag").join("redirect")] {
        if let Ok(meta) = std::fs::symlink_metadata(&link) {
            assert!(is_redirected(&meta), "fixture link is not a reparse point");
            std::fs::remove_dir(&link).expect("remove fixture junction only");
        }
    }
    assert!(rename_rejected && delete_rejected);
    assert!(search_guard && explorer_rejected && navigation_rejected);
    assert!(!index.uses_of.contains_key("pack/redirect/outside.gsg"));
    assert!(registry.is_empty());
    assert!(database.is_empty());
    assert!(outside.join("witness.png").is_file());
    assert!(!crate::asset_ids::meta_path_of(&outside.join("witness.png")).exists());
}

#[test]
fn typed_project_references_warn_for_delete_and_block_rename_without_writes() {
    let t = TempRoot::new("folder_project_refs");
    let root = &t.0;
    let main = root.join("pack/main.ges");
    let other = root.join("pack/other.ges");
    let input = root.join("pack/play.geim");
    let cursor = root.join("pack/cursor.png");
    let water = root.join("pack/water.gmat");
    std::fs::create_dir_all(root.join("pack")).unwrap();
    std::fs::write(&main, scene_with_shader("external.gsg")).unwrap();
    std::fs::write(&other, scene_with_shader("external.gsg")).unwrap();
    touch(&input);
    touch(&cursor);
    touch(&water);
    let water_uid = crate::asset_ids::ensure_uid(&water, MetaKind::Material).unwrap();
    let water_meta = crate::asset_ids::meta_path_of(&water);
    let water_before = std::fs::read(&water_meta).unwrap();
    let uid = crate::asset_ids::ensure_uid(&main, MetaKind::Scene).unwrap();
    let meta = crate::asset_ids::meta_path_of(&main);
    let before = std::fs::read(&meta).unwrap();
    let mut project = crate::project::ProjectSettings::default();
    project.start_scene = Some(crate::scene::GesRef {
        uid,
        path: String::new(),
    });
    project.scenes.push(crate::scene::GesRef {
        uid: 0,
        path: "pack/other.ges".into(),
    });
    project.input_map = Some("pack/play.geim".into());
    project.cursor = "pack/cursor.png".into();
    project.water_material = Some(crate::scene::GesRef {
        uid: water_uid,
        path: "stale/water.gmat".into(),
    });
    let original_project = project.clone();

    let index = crate::refs_index::RefsIndex::build_with_project(root, &project);
    for rel in [
        "pack/main.ges",
        "pack/other.ges",
        "pack/play.geim",
        "pack/cursor.png",
        "pack/water.gmat",
    ] {
        assert!(
            index
                .users_of(rel)
                .iter()
                .any(|u| u == crate::refs_index::PROJECT_USER),
            "{rel}"
        );
    }
    assert_eq!(
        deletion_users(&index, &[("pack".into(), true)]),
        vec![crate::refs_index::PROJECT_USER]
    );
    let error = rename_folder_transaction(root, &index, "pack", "bag", &[]).unwrap_err();
    assert!(error.contains("project.gproj"), "{error}");
    assert_eq!(project, original_project);
    assert_eq!(std::fs::read(&meta).unwrap(), before);
    assert!(water.is_file());
    assert_eq!(std::fs::read(&water_meta).unwrap(), water_before);
    for path in [&other, &input, &cursor] {
        assert!(path.is_file());
        assert!(!crate::asset_ids::meta_path_of(path).exists());
    }
    assert!(!root.join("bag").exists());
}

#[test]
fn batch_move_folder_preserves_uid_and_normalizes_children() {
    let t = TempRoot::new("batch_folder_move");
    let root = &t.0;
    let file = root.join("pack/sub/a.png");
    touch(&file);
    let uid = asset_ids::ensure_uid(&file, MetaKind::Texture).unwrap();
    let runtime = runtime_dir(file.parent().unwrap(), uid).join(format!("{uid:016x}.gtex"));
    touch(&runtime);
    std::fs::create_dir_all(root.join("dst")).unwrap();
    let report = transfer_files(
        root,
        &["pack/sub/a.png".into(), "pack".into()],
        "dst",
        false,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.pairs, vec![("pack".into(), "dst/pack".into())]);
    assert!(!root.join("pack").exists());
    let moved = root.join("dst/pack/sub/a.png");
    assert_eq!(asset_ids::read_meta(&moved).unwrap().uid, uid);
    assert!(runtime_dir(moved.parent().unwrap(), uid)
        .join(format!("{uid:016x}.gtex"))
        .is_file());
}

#[test]
fn batch_copy_folders_remaps_cross_sibling_uid_path_without_copying_runtime() {
    let t = TempRoot::new("batch_folder_copy");
    let root = &t.0;
    let graph = root.join("graphs/g.gsg");
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    let graph_doc = graphon_render::ShaderGraph::new_surface("fixture");
    std::fs::write(&graph, graph_doc.to_gsg_string().unwrap()).unwrap();
    let old_uid = asset_ids::ensure_uid(&graph, MetaKind::ShaderGraph).unwrap();
    let texture = root.join("graphs/t.png");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    std::fs::copy(repo.join("assets/textures/grid.png"), &texture).unwrap();
    let tex_uid = asset_ids::ensure_uid(&texture, MetaKind::Texture).unwrap();
    touch(&runtime_dir(texture.parent().unwrap(), tex_uid).join(format!("{tex_uid:016x}.gtex")));
    let mat = root.join("materials/m.gmat");
    std::fs::create_dir_all(mat.parent().unwrap()).unwrap();
    let document = crate::graphon_material::GraphonMaterial {
        name: "fixture".into(),
        shader: Some(crate::scene::GesRef {
            uid: old_uid,
            path: "graphs/g.gsg".into(),
        }),
        texture: Some(crate::scene::GesRef {
            uid: tex_uid,
            path: "graphs/t.png".into(),
        }),
        ..Default::default()
    };
    let source = document.to_gmat_string().unwrap();
    std::fs::write(&mat, &source).unwrap();
    let mat_uid = asset_ids::ensure_uid(&mat, MetaKind::Material).unwrap();
    std::fs::create_dir_all(root.join("dest")).unwrap();
    let report = transfer_files(root, &["graphs".into(), "materials".into()], "dest", true);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.pairs.len(), 2);
    let copied_graph = asset_ids::read_meta(&root.join("dest/graphs/g.gsg"))
        .unwrap()
        .uid;
    let copied_tex = asset_ids::read_meta(&root.join("dest/graphs/t.png"))
        .unwrap()
        .uid;
    assert_ne!(copied_graph, old_uid);
    assert_ne!(copied_tex, tex_uid);
    assert_ne!(
        asset_ids::read_meta(&root.join("dest/materials/m.gmat"))
            .unwrap()
            .uid,
        mat_uid
    );
    let saved = std::fs::read_to_string(root.join("dest/materials/m.gmat")).unwrap();
    let copied = crate::graphon_material::GraphonMaterial::from_gmat_str(&saved).unwrap();
    let shader = copied.shader.unwrap();
    let tex = copied.texture.unwrap();
    assert_eq!(
        (shader.uid, shader.path.as_str()),
        (copied_graph, "dest/graphs/g.gsg")
    );
    assert_eq!(
        (tex.uid, tex.path.as_str()),
        (copied_tex, "dest/graphs/t.png")
    );
    assert_eq!(std::fs::read_to_string(&mat).unwrap(), source);
    assert_eq!(
        std::fs::read(&texture).unwrap(),
        std::fs::read(root.join("dest/graphs/t.png")).unwrap()
    );
    assert!(!root.join("dest/graphs/.runtimes").exists());
}
#[test]
fn batch_transfer_rejects_collision_before_any_move() {
    let t = TempRoot::new("atomic_move_collision");
    let root = &t.0;
    touch(&root.join("a/a.png"));
    touch(&root.join("b/b.png"));
    std::fs::create_dir_all(root.join("dst/b")).unwrap();
    let report = transfer_files(root, &["a/a.png".into(), "b".into()], "dst", false);
    assert!(!report.errors.is_empty());
    assert!(report.pairs.is_empty());
    assert!(root.join("a/a.png").is_file() && root.join("b/b.png").is_file());
    assert!(!root.join("dst/a.png").exists());
}

#[test]
fn batch_copy_uid_only_and_external_refs_and_conflict() {
    let t = TempRoot::new("batch_uid_refs");
    let root = &t.0;
    touch(&root.join("pack/a.gsg"));
    touch(&root.join("pack-other/b.gsg"));
    let a_uid = asset_ids::ensure_uid(&root.join("pack/a.gsg"), MetaKind::ShaderGraph).unwrap();
    let b_uid =
        asset_ids::ensure_uid(&root.join("pack-other/b.gsg"), MetaKind::ShaderGraph).unwrap();
    let original =
        format!("parent: {{ uid: {a_uid} }}\nshader: {{ uid: {b_uid}, path: pack-other/b.gsg }}\n");
    std::fs::write(root.join("pack/a.gsm"), &original).unwrap();
    std::fs::create_dir_all(root.join("dest")).unwrap();
    let report = transfer_files(root, &["pack".into()], "dest", true);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let new_uid = asset_ids::read_meta(&root.join("dest/pack/a.gsg"))
        .unwrap()
        .uid;
    assert_ne!(a_uid, new_uid);
    let saved = std::fs::read_to_string(root.join("dest/pack/a.gsm")).unwrap();
    let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&saved).unwrap();
    assert_eq!(yaml["parent"]["uid"].as_u64(), Some(new_uid));
    assert_eq!(yaml["parent"]["path"].as_str(), Some("dest/pack/a.gsg"));
    assert_eq!(yaml["shader"]["uid"].as_u64(), Some(b_uid));
    assert_eq!(yaml["shader"]["path"].as_str(), Some("pack-other/b.gsg"));
    assert_eq!(
        std::fs::read_to_string(root.join("pack/a.gsm")).unwrap(),
        original
    );
    let conflicting = format!("shader: {{ uid: {a_uid}, path: pack-other/b.gsg }}\n");
    std::fs::write(root.join("pack/a.gsm"), &conflicting).unwrap();
    let rejected = transfer_files(root, &["pack".into()], "dest", true);
    assert!(
        !rejected.errors.is_empty() && rejected.pairs.is_empty(),
        "{rejected:?}"
    );
    assert!(!root.join("dest/pack_1").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("pack/a.gsm")).unwrap(),
        conflicting
    );
}

#[test]
fn batch_move_multiple_roots_rewrites_external_scene_once() {
    let t = TempRoot::new("batch_move_refs");
    let root = &t.0;
    touch(&root.join("graphs/g.gsg"));
    let uid = asset_ids::ensure_uid(&root.join("graphs/g.gsg"), MetaKind::ShaderGraph).unwrap();
    std::fs::write(root.join("view.ges"), scene_with_shader("graphs/g.gsg")).unwrap();
    std::fs::create_dir_all(root.join("scenes")).unwrap();
    std::fs::write(root.join("scenes/s.ges"), scene_with_shader("graphs/g.gsg")).unwrap();
    std::fs::create_dir_all(root.join("dest")).unwrap();
    let result = transfer_files(root, &["graphs".into(), "scenes".into()], "dest", false);
    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(
        asset_ids::read_meta(&root.join("dest/graphs/g.gsg"))
            .unwrap()
            .uid,
        uid
    );
    for rel in ["view.ges", "dest/scenes/s.ges"] {
        let saved = std::fs::read_to_string(root.join(rel)).unwrap();
        assert!(saved.contains("dest/graphs/g.gsg"));
        let scene =
            crate::scene::SceneData::from_ges_str(&saved, &asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(
            scene.objects[0].material.shader.as_deref(),
            Some("assets/dest/graphs/g.gsg")
        );
    }
}

#[test]
fn batch_folder_rejects_root_descendant_and_preserves_empty_dirs() {
    let t = TempRoot::new("batch_folder_guard");
    let root = &t.0;
    std::fs::create_dir_all(root.join("pack/sub/empty")).unwrap();
    for copy in [false, true] {
        assert!(!transfer_files(root, &[String::new()], "pack", copy)
            .errors
            .is_empty());
        assert!(!transfer_files(root, &["pack".into()], "pack/sub", copy)
            .errors
            .is_empty());
    }
    let copied = transfer_files(root, &["pack".into()], "", true);
    assert!(copied.errors.is_empty(), "{copied:?}");
    assert_eq!(copied.pairs, vec![("pack".into(), "pack_1".into())]);
    assert!(root.join("pack_1/sub/empty").is_dir());
}

#[test]
fn batch_gltf_relative_buffers_require_preserved_resolution() {
    let t = TempRoot::new("batch_gltf_dependencies");
    let root = &t.0;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let fixture = repo.join("assets/meshes");
    std::fs::create_dir_all(root.join("pack")).unwrap();
    std::fs::create_dir_all(root.join("dest")).unwrap();
    for file in ["crystal.gltf", "crystal.bin"] {
        std::fs::copy(fixture.join(file), root.join("pack").join(file)).unwrap();
    }
    let refused = transfer_files(root, &["pack/crystal.gltf".into()], "dest", true);
    assert!(
        !refused.errors.is_empty() && refused.pairs.is_empty(),
        "{refused:?}"
    );
    assert!(!root.join("dest/crystal.gltf").exists());
    let copied = transfer_files(root, &["pack".into()], "dest", true);
    assert!(copied.errors.is_empty(), "{copied:?}");
    assert!(root.join("dest/pack/crystal.gltf").is_file());
    assert_eq!(
        std::fs::read(root.join("dest/pack/crystal.bin")).unwrap(),
        std::fs::read(root.join("pack/crystal.bin")).unwrap()
    );
}

#[test]
fn explicit_file_and_folder_rename_are_atomic_and_retarget_sibling_and_external_refs() {
    let t = TempRoot::new("batch_explicit_rename");
    let root = &t.0;
    let graph = root.join("pack/g.gsg");
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    let graph_doc = graphon_render::ShaderGraph::new_surface("fixture");
    std::fs::write(&graph, graph_doc.to_gsg_string().unwrap()).unwrap();
    let uid = asset_ids::ensure_uid(&graph, MetaKind::ShaderGraph).unwrap();
    touch(&root.join("pack/taken.gsg"));
    let mat = crate::graphon_material::GraphonMaterial {
        name: "fixture".into(),
        shader: Some(crate::scene::GesRef {
            uid: 0,
            path: "pack/g.gsg".into(),
        }),
        ..Default::default()
    };
    let source = mat.to_gmat_string().unwrap();
    std::fs::write(root.join("pack/m.gmat"), &source).unwrap();
    let mut uid_mat = mat;
    uid_mat.shader.as_mut().unwrap().uid = uid;
    std::fs::write(
        root.join("pack/uid.gmat"),
        uid_mat.to_gmat_string().unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("view.ges"), scene_with_shader("pack/g.gsg")).unwrap();
    let index = crate::refs_index::RefsIndex::build(root);
    assert!(rename_entry_in(root, &index, "pack/g.gsg", "taken.gsg", &[]).is_err());
    assert!(graph.is_file());
    assert!(!root.join("pack/taken_1.gsg").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("pack/m.gmat")).unwrap(),
        source
    );
    assert_eq!(
        rename_entry_in(root, &index, "pack/g.gsg", "final.gsg", &[]).unwrap(),
        "pack/final.gsg"
    );
    assert!(!graph.exists());
    assert_eq!(
        asset_ids::read_meta(&root.join("pack/final.gsg"))
            .unwrap()
            .uid,
        uid
    );
    let index = crate::refs_index::RefsIndex::build(root);
    assert_eq!(
        rename_entry_in(root, &index, "pack", "renamed", &[]).unwrap(),
        "renamed"
    );
    let saved = std::fs::read_to_string(root.join("renamed/m.gmat")).unwrap();
    let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(&saved).unwrap();
    let shader = mat.shader.unwrap();
    assert_eq!((shader.uid, shader.path.as_str()), (0, "renamed/final.gsg"));
    let saved = std::fs::read_to_string(root.join("renamed/uid.gmat")).unwrap();
    let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(&saved).unwrap();
    let shader = mat.shader.unwrap();
    assert_eq!(
        (shader.uid, shader.path.as_str()),
        (uid, "renamed/final.gsg")
    );
    let saved = std::fs::read_to_string(root.join("view.ges")).unwrap();
    let scene =
        crate::scene::SceneData::from_ges_str(&saved, &asset_ids::AssetRegistry::empty()).unwrap();
    assert_eq!(
        scene.objects[0].material.shader.as_deref(),
        Some("assets/renamed/final.gsg")
    );
    assert_eq!(
        asset_ids::read_meta(&root.join("renamed/final.gsg"))
            .unwrap()
            .uid,
        uid
    );
}

#[test]
fn batch_copy_preserves_valid_external_uid_with_stale_fallback_exactly() {
    let t = TempRoot::new("batch_external_stale_ref");
    let root = &t.0;
    touch(&root.join("pack-other/b.gsg"));
    let uid = asset_ids::ensure_uid(&root.join("pack-other/b.gsg"), MetaKind::ShaderGraph).unwrap();
    std::fs::create_dir_all(root.join("pack")).unwrap();
    std::fs::create_dir_all(root.join("dest")).unwrap();
    let mat = crate::graphon_material::GraphonMaterial {
        shader: Some(crate::scene::GesRef {
            uid,
            path: "pack/missing.gsg".into(),
        }),
        ..Default::default()
    };
    let source = mat.to_gmat_string().unwrap();
    std::fs::write(root.join("pack/m.gmat"), &source).unwrap();
    let report = transfer_files(root, &["pack".into()], "dest", true);
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(
        std::fs::read_to_string(root.join("dest/pack/m.gmat")).unwrap(),
        source
    );
    assert_eq!(
        std::fs::read_to_string(root.join("pack/m.gmat")).unwrap(),
        source
    );
}

#[test]
fn camera_post_stack_asset_copy_move_build_and_delete_index() {
    use crate::scene::{CameraPostEntry, GesRef, SceneData};
    use graphon_render::shader_graph::SgParamValue;
    let temp = TempRoot::new("camera_post_assets");
    let root = &temp.0;
    let graph = root.join("pack/fx.gsg");
    let texture = root.join("pack/lut.png");
    let external = root.join("outside.gsg");
    touch(&graph);
    touch(&texture);
    touch(&external);
    std::fs::create_dir_all(root.join("dest")).unwrap();
    let uid = asset_ids::ensure_uid(&graph, MetaKind::ShaderGraph).unwrap();
    let external_uid = asset_ids::ensure_uid(&external, MetaKind::ShaderGraph).unwrap();
    let mut scene = crate::scene::tests::scene_with_camera();
    let entry = CameraPostEntry {
        graph: GesRef {
            uid,
            path: "pack/fx.gsg".into(),
        },
        params: std::collections::BTreeMap::from([
            (
                "normal".into(),
                serde_yaml_ng::from_str::<SgParamValue>("pack/lut.png").unwrap(),
            ),
            (
                "arbitrary key".into(),
                serde_yaml_ng::from_str(
                    "{path: assets/pack/lut.png, tiling: [3, 5], offset: [1, 2]}",
                )
                .unwrap(),
            ),
        ]),
    };
    scene.cameras[0].post_stack = vec![
        entry,
        CameraPostEntry {
            graph: GesRef {
                uid: external_uid,
                path: "outside.gsg".into(),
            },
            params: Default::default(),
        },
        CameraPostEntry {
            graph: GesRef {
                uid: 9193,
                path: "pack/fx.gsg".into(),
            },
            params: Default::default(),
        },
    ];
    let original = scene.to_ges_string(None).unwrap();
    let source = root.join("pack/camera.ges");
    std::fs::write(&source, &original).unwrap();
    let index = crate::refs_index::RefsIndex::build(root);
    for rel in ["pack/fx.gsg", "pack/lut.png", "outside.gsg"] {
        assert!(
            index.uses_of("pack/camera.ges").iter().any(|r| r == rel),
            "{rel}"
        );
        assert_eq!(
            deletion_users(&index, &[(rel.into(), false)]),
            ["pack/camera.ges"]
        );
    }
    let project = crate::project::ProjectSettings {
        scenes: vec![GesRef {
            uid: 0,
            path: "pack/camera.ges".into(),
        }],
        ..Default::default()
    };
    let plan = crate::build::collect::collect(&project, root).unwrap();
    assert!(plan.contains_dst("pack/fx.gsg") && plan.contains_dst("outside.gsg"));
    // The converted PNG source is never shipped; its metadata is.
    assert!(plan.contains_dst("pack/lut.png.meta"));
    let report = transfer_files(root, &["pack".into()], "dest", true);
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(std::fs::read_to_string(&source).unwrap(), original);
    let cloned_uid = asset_ids::read_meta(&root.join("dest/pack/fx.gsg"))
        .unwrap()
        .uid;
    assert_ne!(cloned_uid, uid);
    let verify = |prefix: &str| {
        let rel = format!("{prefix}/camera.ges");
        let s = SceneData::load(
            root.join(rel).to_str().unwrap(),
            &asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let stack = &s.cameras[0].post_stack;
        assert_eq!(stack.len(), 3);
        assert_eq!(
            stack[0].graph,
            GesRef {
                uid: cloned_uid,
                path: format!("{prefix}/fx.gsg")
            }
        );
        for (name, expected) in [
            ("normal", format!("{prefix}/lut.png")),
            ("arbitrary key", format!("assets/{prefix}/lut.png")),
        ] {
            let SgParamValue::Texture(t) = &stack[0].params[name] else {
                panic!("missing texture")
            };
            assert_eq!(t.path, expected);
            if name == "arbitrary key" {
                assert_eq!(t.tiling, [3., 5.]);
                assert_eq!(t.offset, [1., 2.]);
            }
        }
        assert_eq!(stack[1].graph.uid, external_uid);
        assert_eq!(stack[1].graph.path, "outside.gsg");
        assert_eq!(
            stack[2].graph,
            GesRef {
                uid: 9193,
                path: "pack/fx.gsg".into()
            }
        );
    };
    verify("dest/pack");
    let idx = crate::refs_index::RefsIndex::build(root);
    rename_entry_in(root, &idx, "dest/pack", "moved", &[]).unwrap();
    verify("dest/moved");
}

#[test]
fn camera_post_stack_real_folder_rename_does_not_restore_stale_undo_paths() {
    use crate::scene::{CameraPostEntry, GesRef};
    use graphon_render::shader_graph::SgParamValue;
    let temp = TempRoot::new("camera_post_undo_move");
    let root = &temp.0;
    touch(&root.join("pack/fx.gsg"));
    touch(&root.join("pack/lut.png"));
    let uid = asset_ids::ensure_uid(&root.join("pack/fx.gsg"), MetaKind::ShaderGraph).unwrap();
    let entry = |prefix: &str, gain| CameraPostEntry {
        graph: GesRef {
            uid,
            path: format!("{prefix}/fx.gsg"),
        },
        params: std::collections::BTreeMap::from([
            ("gain".into(), SgParamValue::Scalar(gain)),
            (
                "lut".into(),
                SgParamValue::Texture(graphon_render::shader_graph::SgTexture {
                    path: format!("{prefix}/lut.png"),
                    ..Default::default()
                }),
            ),
        ]),
    };
    let mut scene = crate::scene::tests::scene_with_camera();
    let camera = scene.cameras[0].id;
    let mut world = World::from_scene(&scene);
    let mut session = crate::editor::test_session();
    world.assets = asset_ids::AssetRegistry::scan_read_only(root);
    scene.cameras[0].post_stack = vec![entry("pack", 1.0)];
    session.reset_scenes("owner.ges".into(), &scene, &world);
    let owner = session.active_scene;
    world.cameras[0].post_stack = vec![entry("pack", 2.0)];
    session.push(crate::editor::Command::CameraPostStack {
        owner,
        camera,
        before: vec![entry("pack", 1.0)],
        after: world.cameras[0].post_stack.clone(),
        gesture: None,
    });
    let rename = |world: &mut World, session: &mut EditorSession, from: &str, to: &str| {
        let index = crate::refs_index::RefsIndex::build(root);
        let new = rename_entry_in(root, &index, from, to, &[]).unwrap();
        assert_eq!(new, to);
        super::fs_ops::retarget_live_camera_stacks(world, session, from, &new);
        world.assets = asset_ids::AssetRegistry::scan_read_only(root);
    };
    rename(&mut world, &mut session, "pack", "moved");
    session.undo(&mut world);
    assert_eq!(world.cameras[0].post_stack, vec![entry("moved", 1.0)]);
    rename(&mut world, &mut session, "moved", "final");
    session.redo(&mut world);
    assert_eq!(world.cameras[0].post_stack, vec![entry("final", 2.0)]);
    assert_eq!(session.active_scene, owner);
    assert_eq!(world.cameras[0].id, camera);
    assert!(root.join("final/lut.png").is_file());
}

#[test]
fn advanced_post_lut_copy_move_build_delete_and_runtime_reload() {
    use crate::{
        scene::{GesRef, SceneData},
        world::World,
    };
    use std::sync::Arc;
    let temp = TempRoot::new("advanced_post_lut");
    let root = &temp.0;
    let path = root.join("pack/look.cube");
    assert_eq!(classify("look.cube"), Some(AssetKind::ColorLut));
    assert_eq!(subdir_of(AssetKind::ColorLut), "color_luts");
    touch(&path);
    let identity = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    std::fs::write(&path, identity).unwrap();
    let uid = asset_ids::ensure_uid(&path, MetaKind::ColorLut).unwrap();
    let mut scene = SceneData::empty();
    let asset = GesRef {
        uid,
        path: "pack/look.cube".into(),
    };
    scene.advanced_post.lut_asset = Some(asset.clone());
    scene.advanced_post.lut3d.enabled = true;
    let document = root.join("pack/camera.ges");
    scene.save_ges(document.to_str().unwrap(), None).unwrap();
    let reg = asset_ids::AssetRegistry::scan(root);
    let mut world = World::from_scene_in(&SceneData::empty(), &reg);
    world.post.lut3d = scene.advanced_post.lut3d;
    world.scene_lut.selected = Some(asset.clone());
    world.reload_scene_lut_in(root);
    let table = world.scene_lut.table.clone().expect("loaded cube");
    assert_eq!(table.size(), 2);
    // Disk changes do not affect snapshots before the corresponding watcher event.
    std::fs::write(&path, "LUT_3D_SIZE 2\n0 0 0").unwrap();
    world.reload_selected_lut_if_changed(root, "elsewhere.cube");
    let snap = world.extract(1., 60., 0.1, 100.);
    assert!(Arc::ptr_eq(&table, snap.lut3d_asset.as_ref().unwrap()));
    world.reimport_asset_in(root, "pack/look.cube").unwrap();
    assert!(world.scene_lut.table.is_none() && world.scene_lut.error.is_some());
    std::fs::write(&path, identity.replacen("0 0 0", "1 0 0", 1)).unwrap();
    world.reimport_asset_in(root, "pack/look.cube").unwrap();
    assert_ne!(table.key(), world.scene_lut.table.as_ref().unwrap().key());
    let index = crate::refs_index::RefsIndex::build(root);
    assert_eq!(
        deletion_users(&index, &[("pack/look.cube".into(), false)]),
        ["pack/camera.ges"]
    );
    let project = crate::project::ProjectSettings {
        scenes: vec![GesRef {
            uid: 0,
            path: "pack/camera.ges".into(),
        }],
        ..Default::default()
    };
    let build = crate::build::collect::collect(&project, root).unwrap();
    assert!(build.contains_dst("pack/look.cube") && build.contains_dst("pack/look.cube.meta"));
    std::fs::create_dir(root.join("dest")).unwrap();
    let report = transfer_files(root, &["pack".into()], "dest", true);
    assert!(report.errors.is_empty(), "{report:?}");
    let duplicate = asset_ids::read_meta(&root.join("dest/pack/look.cube"))
        .unwrap()
        .uid;
    assert_ne!(duplicate, uid);
    let verify = |prefix: &str, expected_uid: u64| {
        let path = root.join(prefix).join("camera.ges");
        let s =
            SceneData::load(path.to_str().unwrap(), &asset_ids::AssetRegistry::empty()).unwrap();
        assert_eq!(
            s.advanced_post.lut_asset,
            Some(GesRef {
                uid: expected_uid,
                path: format!("{prefix}/look.cube")
            })
        );
    };
    verify("pack", uid);
    verify("dest/pack", duplicate);
    let index = crate::refs_index::RefsIndex::build(root);
    rename_entry_in(root, &index, "dest/pack", "moved", &[]).unwrap();
    verify("dest/moved", duplicate);
    // Removing or replacing selected data must invalidate immediately, never reuse the previous LUT.
    std::fs::remove_file(&path).unwrap();
    world.reload_selected_lut_if_changed(root, "pack/look.cube");
    assert!(world.scene_lut.table.is_none());
    std::fs::copy(root.join("dest/moved/look.cube"), &path).unwrap();
    std::fs::copy(
        asset_ids::meta_path_of(&root.join("dest/moved/look.cube")),
        asset_ids::meta_path_of(&path),
    )
    .unwrap();
    world.reload_selected_lut_if_changed(root, "pack/look.cube");
    assert!(
        world.scene_lut.table.is_none(),
        "reused path must not hijack LUT UID"
    );
}

#[test]
fn lens_post_dirt_asset_uses_source_pixels_and_preserves_identity_across_build_copy_and_reload() {
    use crate::{
        scene::{GesRef, SceneData},
        world::World,
    };
    use std::sync::Arc;
    let temp = TempRoot::new("optics_dirt");
    let root = &temp.0;
    let path = root.join("pack/dust.png");
    touch(&path);
    let save_mask = |value: u8| {
        let image = image::GrayImage::from_raw(2, 2, vec![0, value, 128, 255]).unwrap();
        image.save(&path).unwrap();
    };
    save_mask(62);
    let uid = asset_ids::ensure_uid(&path, MetaKind::Texture).unwrap();
    let mut scene = SceneData::empty();
    let reference = GesRef {
        uid,
        path: "pack/dust.png".into(),
    };
    scene.advanced_post.dirt_mask = Some(reference.clone());
    scene.advanced_post.lens_dirt.enabled = true;
    let cube_path = root.join("pack/look.cube");
    let identity = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    std::fs::write(&cube_path, identity).unwrap();
    let cube_uid = asset_ids::ensure_uid(&cube_path, MetaKind::ColorLut).unwrap();
    scene.advanced_post.lut_asset = Some(GesRef {
        uid: cube_uid,
        path: "pack/look.cube".into(),
    });
    let document = root.join("pack/camera.ges");
    scene.save_ges(document.to_str().unwrap(), None).unwrap();
    let reg = asset_ids::AssetRegistry::scan(root);
    let mut world = World::from_scene_in(&SceneData::empty(), &reg);
    world.post.lens_dirt = scene.advanced_post.lens_dirt;
    world.scene_dirt.selected = Some(reference.clone());
    world.reload_scene_dirt_in(root);
    let mask = world.scene_dirt.mask.clone().expect("loaded mask");
    assert_eq!(mask.dimensions(), (2, 2));
    assert_eq!(mask.luma8(), &[0, 62, 128, 255]);

    std::fs::write(&path, b"broken PNG").unwrap();
    world.reload_selected_dirt_if_changed(root, "another.png");
    let snap = world.extract(1., 60., 0.1, 100.);
    assert!(Arc::ptr_eq(&mask, snap.lens_dirt_mask.as_ref().unwrap()));
    // A broken selected source must not retain old pixels or use built-in dust.
    let _ = world.reimport_asset_in(root, "pack/dust.png");
    assert!(world.scene_dirt.mask.is_none() && world.scene_dirt.error.is_some());
    assert!(!world.extract(1., 60., 0.1, 100.).post.lens_dirt.enabled);
    assert!(world.advanced_post_state().lens_dirt.enabled);
    save_mask(10);
    world.reload_selected_dirt_if_changed(root, "pack/dust.png");
    let replacement = world.scene_dirt.mask.as_ref().unwrap();
    assert_ne!(mask.key(), replacement.key());
    assert_eq!(replacement.luma8()[1], 10);

    let index = crate::refs_index::RefsIndex::build(root);
    assert_eq!(
        deletion_users(&index, &[("pack/dust.png".into(), false)]),
        ["pack/camera.ges"]
    );
    let project = crate::project::ProjectSettings {
        scenes: vec![GesRef {
            uid: 0,
            path: "pack/camera.ges".into(),
        }],
        ..Default::default()
    };
    let unrelated_path = root.join("other/unreferenced.png");
    touch(&unrelated_path);
    std::fs::copy(&path, &unrelated_path).unwrap();
    let unrelated_uid = asset_ids::ensure_uid(&unrelated_path, MetaKind::Texture).unwrap();
    let mut unrelated = SceneData::empty();
    unrelated.advanced_post.dirt_mask = Some(GesRef {
        uid: unrelated_uid,
        path: "other/unreferenced.png".into(),
    });
    unrelated
        .save_ges(root.join("other/other.ges").to_str().unwrap(), None)
        .unwrap();
    let build = crate::build::collect::collect(&project, root).unwrap();
    assert!(
        !build.contains_dst("other/unreferenced.png")
            && !build.contains_dst("other/unreferenced.png.meta")
    );
    assert!(build.contains_dst("pack/dust.png") && build.contains_dst("pack/dust.png.meta"));
    // The same CPU loader reads only the copied Player tree (no Editor source fallback).
    let packed = TempRoot::new("optics_player");
    let project_src = packed.0.join("source.gproj");
    project.save(&project_src).unwrap();
    let out = packed.0.join("build");
    crate::build::package::package(
        &build,
        &project_src,
        &packed.0.join("no-audio.dll"),
        &out,
        "qa",
        &Default::default(),
    )
    .unwrap();
    let data = out.join("data");
    let package_assets = data.join("assets");
    assert!(
        !package_assets.join("pack/dust.png.meta").exists()
            && !package_assets.join("pack/look.cube.meta").exists()
    );
    // An ordinary editor registry may never authorize an absent sidecar.
    world.reload_scene_dirt_in(&package_assets);
    assert!(world.scene_dirt.mask.is_none());
    let saved_registry = world.assets.clone();
    world.assets = asset_ids::AssetRegistry::from_uids(
        &std::fs::read_to_string(data.join("uids.map")).unwrap(),
    )
    .unwrap();
    world.reload_scene_dirt_in(&package_assets);
    assert_eq!(
        world.scene_dirt.mask.as_ref().unwrap().luma8(),
        &[0, 10, 128, 255]
    );
    world.scene_lut.selected = scene.advanced_post.lut_asset.clone();
    world.reload_scene_lut_in(&package_assets);
    assert_eq!(world.scene_lut.table.as_ref().unwrap().size(), 2);
    // A present, conflicting editor sidecar cannot fall back to a package UID.
    std::fs::write(
        package_assets.join("pack/dust.png.meta"),
        "uid: 3\nkind: Texture",
    )
    .unwrap();
    world.reload_scene_dirt_in(&package_assets);
    assert!(world.scene_dirt.mask.is_none());
    world.assets = saved_registry;

    std::fs::create_dir(root.join("dest")).unwrap();
    let report = transfer_files(root, &["pack".into()], "dest", true);
    assert!(report.errors.is_empty(), "{report:?}");
    let duplicate = asset_ids::read_meta(&root.join("dest/pack/dust.png"))
        .unwrap()
        .uid;
    assert_ne!(duplicate, uid);
    let verify = |prefix: &str, expected_uid: u64| {
        let p = root.join(prefix).join("camera.ges");
        let s = SceneData::load(p.to_str().unwrap(), &asset_ids::AssetRegistry::empty()).unwrap();
        assert_eq!(
            s.advanced_post.dirt_mask,
            Some(GesRef {
                uid: expected_uid,
                path: format!("{prefix}/dust.png")
            })
        );
    };
    verify("pack", uid);
    verify("dest/pack", duplicate);
    let index = crate::refs_index::RefsIndex::build(root);
    rename_entry_in(root, &index, "dest/pack", "moved", &[]).unwrap();
    verify("dest/moved", duplicate);
    std::fs::copy(
        asset_ids::meta_path_of(&root.join("dest/moved/dust.png")),
        asset_ids::meta_path_of(&path),
    )
    .unwrap();
    world.reload_selected_dirt_if_changed(root, "pack/dust.png");
    assert!(
        world.scene_dirt.mask.is_none(),
        "reused path must not hijack mask UID"
    );
    std::fs::remove_file(&path).unwrap();
    world.reload_selected_dirt_if_changed(root, "pack/dust.png");
    assert!(
        world.scene_dirt.mask.is_none()
            && !world.extract(1., 60., 0.1, 100.).post.lens_dirt.enabled
    );
}

#[test]
fn local_post_two_masks_build_copy_rename_and_roundtrip_uid_references() {
    use crate::scene::{GesRef, LocalPostInput, SceneData, ScenePostVolume};
    let temp = TempRoot::new("local_optics_graph");
    let root = &temp.0;
    let pack = root.join("pack");
    std::fs::create_dir_all(&pack).unwrap();
    let mut scene = SceneData::empty();
    let mut ids = Vec::new();
    for (i, name) in ["one", "two"].into_iter().enumerate() {
        let path = format!("pack/{name}.png");
        image::GrayImage::from_raw(1, 1, vec![120 + i as u8])
            .unwrap()
            .save(root.join(&path))
            .unwrap();
        let uid = asset_ids::ensure_uid(&root.join(&path), MetaKind::Texture).unwrap();
        ids.push(uid);
        let mut profile = crate::scene::LocalPostProfile::default();
        profile.resources.dirt_mask = Some(LocalPostInput::Asset(GesRef { uid, path }));
        scene.post_volumes.push(ScenePostVolume {
            id: 500 + i as u64,
            name: name.into(),
            tags: vec![],
            parent: None,
            pos: [0.; 3],
            rot_x: 0.,
            rot_y: 0.,
            rot_z: 0.,
            scale: [1.; 3],
            unbound: true,
            priority: i as f32,
            blend_radius: 1.,
            blend_weight: 1.,
            settings: Default::default(),
            shape: Default::default(),
            profile,
        });
    }
    let file = pack.join("zones.ges");
    scene.save_ges(file.to_str().unwrap(), None).unwrap();
    let project = crate::project::ProjectSettings {
        scenes: vec![GesRef {
            uid: 0,
            path: "pack/zones.ges".into(),
        }],
        ..Default::default()
    };
    let plan = crate::build::collect::collect(&project, root).unwrap();
    assert!(
        plan.contains_dst("pack/one.png") && plan.contains_dst("pack/two.png"),
        "ship original source images for both masks"
    );
    std::fs::create_dir(root.join("dest")).unwrap();
    let report = transfer_files(root, &["pack".into()], "dest", true);
    assert!(report.errors.is_empty(), "{report:?}");
    let from = |file: &Path| {
        SceneData::load(file.to_str().unwrap(), &asset_ids::AssetRegistry::empty()).unwrap()
    };
    let check = |s: SceneData, dir: &str, old: bool| {
        for (i, (v, name)) in s.post_volumes.iter().zip(["one", "two"]).enumerate() {
            let a = v
                .profile
                .resources
                .dirt_mask
                .as_ref()
                .unwrap()
                .asset()
                .unwrap();
            assert_eq!(a.path, format!("{dir}/{name}.png"));
            assert_eq!(
                asset_ids::read_meta(&root.join(&a.path)).unwrap().uid,
                a.uid
            );
            assert_eq!(a.uid == ids[i], old);
        }
    };
    check(from(&file), "pack", true);
    check(from(&root.join("dest/pack/zones.ges")), "dest/pack", false);
    let index = crate::refs_index::RefsIndex::build(root);
    rename_entry_in(root, &index, "dest/pack", "moved", &[]).unwrap();
    check(
        from(&root.join("dest/moved/zones.ges")),
        "dest/moved",
        false,
    );
}

#[test]
fn cloud_thickness_map_lifecycle_and_packaged_player() {
    use crate::{
        project::ProjectSettings,
        scene::{GesRef, SceneData},
        world::{SkyMode, World},
    };
    use graphon_render::atmosphere::{AuroraMode, CloudMode};
    let temp = TempRoot::new("cloud_mask");
    let root = &temp.0;
    let path = root.join("cloud.png");
    let write = |path: &std::path::Path, width, height, pixels| {
        image::GrayImage::from_raw(width, height, pixels)
            .unwrap()
            .save(path)
            .unwrap()
    };
    write(&path, 2, 1, vec![0, 255]);
    let uid = asset_ids::ensure_uid(&path, MetaKind::Texture).unwrap();
    let reg = asset_ids::AssetRegistry::scan_read_only(root);
    let mut scene = SceneData::empty();
    scene.sky_mode = SkyMode::Atmosphere;
    scene.cloud_thickness_map = Some(GesRef {
        uid,
        path: "cloud.png".into(),
    });
    scene.atmosphere.clouds.thickness_map_scale_m = 781.;
    let scene_file = root.join("view.ges");
    scene.save_ges(scene_file.to_str().unwrap(), None).unwrap();
    let mut world = World::from_scene_in(&scene, &reg);
    let snap = |w: &World| w.extract(1., 60., 0.1, 100.).cloud_thickness_map;
    assert!(snap(&world).is_none());
    assert!(
        world.cloud_thickness.error.is_none(),
        "disabled asset not decoded"
    );
    world.atmosphere.clouds.mode = CloudMode::Static;
    world.reload_cloud_thickness_in(root);
    let first = snap(&world).unwrap();
    assert_eq!(&first.gray8[..], &[0, 255]);
    assert!(std::sync::Arc::ptr_eq(
        &first.gray8,
        &snap(&world).unwrap().gray8
    ));
    write(&path, 1, 2, vec![0, 255]);
    world.reload_cloud_thickness_if_changed(root, "other.png");
    assert_eq!(snap(&world).unwrap().key, first.key);
    world.reload_cloud_thickness_if_changed(root, "cloud.png");
    let rotated = snap(&world).unwrap();
    assert_eq!((rotated.width, rotated.height), (1, 2));
    assert_ne!(rotated.key, first.key);
    write(&path, 1, 2, vec![35, 194]);
    world.reload_cloud_thickness_if_changed(root, "cloud.png");
    assert_ne!(rotated.key, snap(&world).unwrap().key);
    // Loss/corruption clears old pixels; the authored reference remains repairable.
    std::fs::write(&path, b"bad png").unwrap();
    let _ = world.reimport_asset_in(root, "cloud.png");
    assert!(snap(&world).is_none() && world.cloud_thickness.error.is_some());
    write(&path, 1, 2, vec![35, 194]);
    world.reload_cloud_thickness_if_changed(root, "cloud.png");
    assert_eq!(&snap(&world).unwrap().gray8[..], &[35, 194]);
    world.atmosphere.aurora.mode = AuroraMode::Volumetric;
    world.sync_cloud_thickness_in(root);
    assert!(snap(&world).is_none());
    let saved = SceneData::from_world(&world);
    assert_eq!(saved.cloud_thickness_map, scene.cloud_thickness_map);
    assert_eq!(saved.atmosphere.clouds.thickness_map_scale_m, 781.);
    world.atmosphere.aurora.mode = AuroraMode::Off;
    world.atmosphere.clouds.coverage = 0.;
    world.sync_cloud_thickness_in(root);
    assert!(snap(&world).is_none());
    world.atmosphere.clouds.coverage = 1.;
    world.atmosphere.clouds.density = 0.;
    world.sync_cloud_thickness_in(root);
    assert!(snap(&world).is_none());
    world.atmosphere.clouds.density = 1.;
    world.sync_cloud_thickness_in(root);
    assert!(snap(&world).is_some());
    let new = root.join("moved.png");
    std::fs::rename(&path, &new).unwrap();
    std::fs::rename(
        asset_ids::meta_path_of(&path),
        asset_ids::meta_path_of(&new),
    )
    .unwrap();
    world.assets = asset_ids::AssetRegistry::scan_read_only(root);
    world.reload_cloud_thickness_in(root);
    assert_eq!(
        world.cloud_thickness.selected.as_ref().unwrap().path,
        "moved.png"
    );
    assert_eq!(&snap(&world).unwrap().gray8[..], &[35, 194]);
    let project = ProjectSettings {
        scenes: vec![GesRef {
            uid: 0,
            path: "view.ges".into(),
        }],
        ..Default::default()
    };
    let build = crate::build::collect::collect(&project, root).unwrap();
    assert!(build.contains_dst("moved.png") && build.contains_dst("moved.png.meta"));
    let packaged = TempRoot::new("cloud_mask_player");
    let project_src = packaged.0.join("project.gproj");
    project.save(&project_src).unwrap();
    let out = packaged.0.join("build");
    crate::build::package::package(
        &build,
        &project_src,
        &packaged.0.join("no-audio.dll"),
        &out,
        "qa",
        &Default::default(),
    )
    .unwrap();
    let data = out.join("data");
    let assets = data.join("assets");
    assert!(!assets.join("moved.png.meta").exists());
    world.assets = asset_ids::AssetRegistry::from_uids(
        &std::fs::read_to_string(data.join("uids.map")).unwrap(),
    )
    .unwrap();
    world.reload_cloud_thickness_in(&assets);
    assert_eq!(&snap(&world).unwrap().gray8[..], &[35, 194]);
    std::fs::write(
        asset_ids::meta_path_of(&assets.join("moved.png")),
        "uid: 73\nkind: Texture",
    )
    .unwrap();
    world.reload_cloud_thickness_if_changed(&assets, "moved.png");
    assert!(
        snap(&world).is_none(),
        "reused path cannot hijack a selected UID"
    );
}

/// Старый предел 999 возвращал занятый исходный путь.
#[test]
fn unique_dest_does_not_wrap_to_occupied_name() {
    let t = TempRoot::new("many_names");
    let dir = &t.0;
    for index in 0..1000 {
        let name = if index == 0 {
            "asset.png".to_string()
        } else {
            format!("asset_{index}.png")
        };
        touch(&dir.join(name));
    }
    assert_eq!(
        unique_dest(dir, "asset.png").unwrap(),
        dir.join("asset_1000.png")
    );
    assert!(unique_dest(dir, "../escape.png").is_err());
}

/// Даже осиротевшая .meta блокирует имя, иначе копия могла бы
/// унаследовать чужой UID или перезаписать чужие настройки.
#[test]
fn fs_copy_skips_name_with_orphan_meta() {
    let t = TempRoot::new("orphan_meta");
    let root = &t.0;
    touch(&root.join("sources/hero.glb"));
    std::fs::create_dir_all(root.join("dst")).unwrap();
    std::fs::write(root.join("dst/hero.glb.meta"), b"foreign").unwrap();

    let new_rel = fs_copy(root, "sources/hero.glb", "dst").unwrap();
    assert_eq!(new_rel, "dst/hero_1.glb");
    assert_eq!(
        std::fs::read(root.join("dst/hero.glb.meta")).unwrap(),
        b"foreign"
    );
    assert!(asset_ids::read_meta(&root.join(&new_rel)).is_some());
}

/// Коллизия .paint не должна оставлять переехавшую часть операции.
#[test]
fn fs_move_rejects_sidecar_collision_before_mutation() {
    let t = TempRoot::new("sidecar_collision");
    let root = &t.0;
    let src = root.join("sources/hero.glb");
    let dst = root.join("dst/hero.glb");
    touch(&src);
    let uid = asset_ids::ensure_uid(&src, MetaKind::Mesh).unwrap();
    let paint_src = graphon_render::paint::paint_sidecar_path(&src);
    touch(&paint_src);
    let paint_dst = graphon_render::paint::paint_sidecar_path(&dst);
    std::fs::create_dir_all(paint_dst.parent().unwrap()).unwrap();
    std::fs::write(&paint_dst, b"foreign").unwrap();

    let error = fs_move(root, "sources/hero.glb", "dst").unwrap_err();
    assert!(error.contains("уже существует"), "{error}");
    assert!(src.is_file() && paint_src.is_file());
    assert_eq!(asset_ids::read_meta(&src).unwrap().uid, uid);
    assert!(!dst.exists());
    assert_eq!(std::fs::read(&paint_dst).unwrap(), b"foreign");
}

/// Конфликт runtime-артефакта того же UID также проверяется заранее.
#[test]
fn fs_move_rejects_runtime_collision_before_mutation() {
    let t = TempRoot::new("runtime_collision");
    let root = &t.0;
    let src = root.join("sources/hero.glb");
    touch(&src);
    let uid = asset_ids::ensure_uid(&src, MetaKind::Mesh).unwrap();
    let file_name = format!("{uid:016x}.gem");
    let old_bucket = runtime_dir(&root.join("sources"), uid);
    let new_bucket = runtime_dir(&root.join("dst"), uid);
    std::fs::create_dir_all(&old_bucket).unwrap();
    std::fs::create_dir_all(&new_bucket).unwrap();
    std::fs::write(old_bucket.join(&file_name), b"original").unwrap();
    std::fs::write(new_bucket.join(&file_name), b"foreign").unwrap();

    let error = fs_move(root, "sources/hero.glb", "dst").unwrap_err();
    assert!(error.contains("уже существует"), "{error}");
    assert!(src.is_file());
    assert!(asset_ids::meta_path_of(&src).is_file());
    assert!(!root.join("dst/hero.glb").exists());
    assert_eq!(
        std::fs::read(old_bucket.join(&file_name)).unwrap(),
        b"original"
    );
    assert_eq!(
        std::fs::read(new_bucket.join(&file_name)).unwrap(),
        b"foreign"
    );
}

/// A browser transaction updates both UID lookup paths, persistent tags, and
/// rewritten documents. An unannounced sibling stays untouched (no full scan).
#[test]
fn batch_move_reconciles_only_changed_subtrees_and_external_documents() {
    let t = TempRoot::new("batch_index");
    let root = &t.0;
    touch(&root.join("graphs/g.gsg"));
    std::fs::write(root.join("view.ges"), scene_with_shader("graphs/g.gsg")).unwrap();
    std::fs::create_dir(root.join("dst")).unwrap();
    let registry = asset_ids::AssetRegistry::scan(root);
    let mut world = World::from_scene_in(&crate::scene::SceneData::empty(), &registry);
    world.asset_db = crate::asset_db::AssetDatabase::scan(root);
    let uid = world.asset_db.by_rel["graphs/g.gsg"];
    assert!(world
        .asset_db
        .set_tags(root, "graphs/g.gsg", &["Lighting".into()]));
    let old_hash = world.asset_db.records["view.ges"].hash;
    touch(&root.join("unannounced/new.png"));

    let report = transfer_files(root, &["graphs".into()], "dst", false);
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.rewritten, ["view.ges"]);
    fs_ops::sync_transfer_index(root, &mut world, &report.pairs, false, &report.rewritten);
    assert_eq!(world.assets.uid_of("dst/graphs/g.gsg"), Some(uid));
    assert!(world.assets.uid_of("graphs/g.gsg").is_none());
    let restored = crate::asset_db::AssetDatabase::load_persistent(root).unwrap();
    let entry = &restored.records["dst/graphs/g.gsg"];
    assert_eq!(entry.uid, uid);
    assert_eq!(entry.tags, ["Lighting"]);
    assert_ne!(restored.records["view.ges"].hash, old_hash);
    assert!(!restored.records.contains_key("graphs/g.gsg"));
    assert!(!restored.records.contains_key("unannounced/new.png"));
}

#[test]
fn import_publish_never_replaces_meta_created_during_staging() {
    let t = TempRoot::new("late_meta");
    let dst = t.0.join("tile.png");
    let foreign = asset_ids::meta_path_of(&dst);
    let result = fs_ops::publish_file_bundle(&dst, |path| {
        touch(path);
        asset_ids::ensure_uid(path, MetaKind::Texture).unwrap();
        std::fs::write(&foreign, b"created by another import").unwrap();
        Ok(())
    });
    assert!(result.is_err());
    assert!(!dst.exists());
    assert_eq!(
        std::fs::read(foreign).unwrap(),
        b"created by another import"
    );
    assert_eq!(std::fs::read_dir(&t.0).unwrap().count(), 1);
}

#[test]
fn copying_component_type_and_profile_mints_distinct_type_and_retargets_uid() {
    let t=TempRoot::new("copy_component_assets"); let root=&t.0;
    let src="gameplay_components/src";
    let dest="gameplay_components/dest";
    std::fs::create_dir_all(root.join(src)).unwrap();
    std::fs::create_dir_all(root.join(dest)).unwrap();
    let schema=format!("{src}/door.gcs");
    let profile=format!("{src}/preset.gcp");
    std::fs::write(root.join(&schema),"name: Door\nbehavior: {uid: 52, path: behaviors/Door.geb}\n").unwrap();
    let uid=asset_ids::ensure_uid(&root.join(&schema),MetaKind::GameplaySchema).unwrap();
    std::fs::write(root.join(&profile),format!("schema: {{uid: {uid}, path: {schema}}}\ncomponent: Door\nvalues: {{}}\n")).unwrap();
    let original=std::fs::read(root.join(&profile)).unwrap();
    let result=transfer_files(root,&[src.into()],dest,true);
    assert!(result.errors.is_empty(),"{result:?}");
    let target=format!("{dest}/src/door.gcs");
    let new_uid=asset_ids::read_meta(&root.join(&target)).unwrap().uid;
    assert_ne!(uid,new_uid);
    let cloned:crate::scene::GameplaySchema=serde_yaml_ng::from_slice(&std::fs::read(root.join(&target)).unwrap()).unwrap();
    let shared:crate::scene::GameplayProfile=serde_yaml_ng::from_slice(&std::fs::read(root.join(dest).join("src/preset.gcp")).unwrap()).unwrap();
    assert_ne!(cloned.name,"Door");
    assert_eq!(shared.component,cloned.name);
    assert_eq!(shared.schema.uid,new_uid);
    assert_eq!(shared.schema.path,target);
    assert_eq!(std::fs::read(root.join(&profile)).unwrap(),original);
}
