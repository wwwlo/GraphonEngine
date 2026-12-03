//! Интеграционный смоук loose-модов: временная установка `<exe>/data` +
//! `<exe>/mods`, старт `World::new` и выбор `startup_scene` мода. Отдельный
//! тестовый бинарник — глобальные `uids`/mounts не пересекаются с lib-тестами.

use std::path::PathBuf;

struct TempInstall {
    root: PathBuf,
    prev_cwd: PathBuf,
}

impl TempInstall {
    fn new() -> Self {
        let prev_cwd = std::env::current_dir().unwrap();
        let p = std::env::temp_dir().join(format!(
            "graphon_mods_install_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self { root: p, prev_cwd }
    }

    fn write(&self, rel: &str, body: &str) -> PathBuf {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, body).unwrap();
        p
    }

    fn scene(&self, rel: &str, name: &str) {
        let mut scene = graphon_app::scene::SceneData::empty();
        scene.name = name.into();
        self.write(rel, &scene.to_ges_string(None).unwrap());
    }
}

impl Drop for TempInstall {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.prev_cwd);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn uids(rows: &[(u64, &str)]) -> String {
    let mut s = String::from("entries:\n");
    for (uid, rel) in rows {
        s.push_str(&format!("  - rel: {rel}\n    uid: {uid}\n"));
    }
    s
}

#[test]
fn mod_startup_scene_and_uid_override_load_in_player_world() {
    for key in ["GRAPHON_MODS", "GRAPHON_PROJECT", "GRAPHON_SCENE"] {
        std::env::remove_var(key);
    }
    let t = TempInstall::new();
    t.scene("data/assets/scenes/demo.ges", "base_demo");
    t.scene("mods/m/assets/scenes/__mod_start.ges", "mod_start");
    t.write(
        "data/uids.map",
        &uids(&[(1, "scenes/demo.ges"), (2, "scenes/__mod_start.ges")]),
    );
    t.write("mods/m/uids.map", &uids(&[(10, "scenes/__mod_start.ges")]));
    t.write(
        "data/project.gproj",
        &graphon_app::project::ProjectSettings::default()
            .to_gproj_string()
            .unwrap(),
    );
    t.write(
        "mods/m/mod.yaml",
        "id: m\nname: Mod\nversion: '1.0'\nstartup_scene: scenes/__mod_start.ges\n",
    );
    t.write("mods/load_order.yaml", "version: 1\nmods:\n  - id: m\n");

    std::env::set_current_dir(t.root.join("data")).unwrap();
    let report = graphon_app::mods::init_player(&t.root);
    assert_eq!(report.loaded, vec!["m"]);

    let mut world = graphon_app::world::World::new();
    assert_eq!(
        graphon_app::asset_mounts::resolve_asset("scenes/__mod_start.ges"),
        Some(t.root.join("mods/m/assets/scenes/__mod_start.ges"))
    );
    assert_eq!(world.assets.path_of(10), Some("scenes/__mod_start.ges"));

    graphon_app::app::load_start_scene(&mut world);
    assert_eq!(world.scene_name, "mod_start");
    assert!(
        world
            .scene_path
            .replace('\\', "/")
            .contains("__mod_start.ges"),
        "путь сцены: {}",
        world.scene_path
    );

    // База и мод сосуществуют: uid базы жив, путь мода — победитель.
    assert_eq!(world.assets.path_of(1), Some("scenes/demo.ges"));
    assert_eq!(world.assets.path_of(2), Some("scenes/__mod_start.ges"));
}
