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
fn transfer_batch_continues_after_move_collision() {
    let t = TempRoot::new("batch_move");
    let root = t.0.clone();
    touch(&root.join("meshes/a.glb"));
    touch(&root.join("meshes/b.glb"));
    std::fs::create_dir_all(root.join("dst")).unwrap();
    std::fs::write(root.join("dst/b.glb"), b"target").unwrap();
    let rels = vec!["meshes/a.glb".to_string(), "meshes/b.glb".to_string()];

    let report = transfer_files(&root, &rels, "dst", false);
    assert_eq!(
        report.pairs,
        vec![("meshes/a.glb".to_string(), "dst/a.glb".to_string())],
        "успешный элемент попал в пары"
    );
    assert_eq!(report.errors.len(), 1, "конфликт — ошибка элемента");
    assert!(report.errors[0].contains("уже существует"));
    assert_eq!(report.skipped, 0);
    assert!(root.join("meshes/b.glb").is_file(), "исходник не тронут");
    assert_eq!(
        std::fs::read(root.join("dst/b.glb")).unwrap(),
        b"target",
        "цель конфликта не затёрта"
    );
    assert!(root.join("dst/a.glb").is_file());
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
        String::new(),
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
    assert_eq!(report.skipped, 2, "дубль и пустой rel пропущены");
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
fn transfer_skips_directories_as_skipped() {
    let t = TempRoot::new("skip_dir");
    let root = t.0.clone();
    std::fs::create_dir_all(root.join("pack.v2")).unwrap();
    let rels = vec!["pack.v2".to_string()];
    let report = transfer_files(&root, &rels, "dst", false);
    assert!(report.pairs.is_empty());
    assert!(report.errors.is_empty(), "папка не должна давать ошибку");
    assert_eq!(report.skipped, 1);
    assert!(root.join("pack.v2").is_dir(), "папка на месте");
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
    assert_eq!(std::fs::read(root.join("dst/hero.glb.meta")).unwrap(), b"foreign");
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
    assert_eq!(std::fs::read(old_bucket.join(&file_name)).unwrap(), b"original");
    assert_eq!(std::fs::read(new_bucket.join(&file_name)).unwrap(), b"foreign");
}
