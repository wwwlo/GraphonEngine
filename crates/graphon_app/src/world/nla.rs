//! Библиотека NLA-композиций .genla в мире: ленивая загрузка по uid
//! (по образцу кривых, world/curves.rs) — аниматоры (поле сцены
//! `animation_nla`), ноды графов и окно «НЛА» догружают ассет при первом
//! обращении; повторный вызов перечитывает файл (сейв окна, вотчер).

use glam::Vec3;
use graphon_render::nla::{NlaAsset, NlaIkTarget};

use super::graph_rel_key;
use super::{NlaPlayback, World};

/// Резолвер рантайм-целей ИК-стрипов NLA (extract / anim_bone_worlds):
/// `World`/`Entity`/`Pin` → точка в пространстве скелета инстанса `idx`
/// (`instance.transform` — уже скомпонованный мир, обращаем его).
/// Entity — поиск ноды по имени (`WorldObject.name`); смещение — в
/// локальных координатах целевой ноды (едет за её поворотом).
/// Pin — захваченный мировой пин из `pins` по имени стрипа (захват —
/// в update, `capture_nla_pin`).
pub(crate) fn resolve_nla_ik_target(
    world: &World,
    idx: usize,
    t: &NlaIkTarget,
    strip: &str,
    pins: &std::collections::HashMap<String, Vec3>,
) -> Option<Vec3> {
    let o = world.instances.get(idx)?;
    let world_inv = o.instance.transform.inverse();
    match t {
        NlaIkTarget::Keys | NlaIkTarget::Runtime => None,
        NlaIkTarget::World { point } => Some(world_inv.transform_point3(Vec3::from(*point))),
        NlaIkTarget::Entity { node, offset } => {
            let goal = world.instances.iter().find(|x| x.name == *node)?;
            let w = goal
                .instance
                .transform
                .transform_point3(Vec3::from(*offset));
            Some(world_inv.transform_point3(w))
        }
        NlaIkTarget::Pin { .. } => {
            let pin = pins.get(strip)?;
            Some(world_inv.transform_point3(*pin))
        }
    }
}

impl World {
    /// Загрузка .genla в мир: uid из sidecar .meta (ensure_uid) — стабильный
    /// между перезапусками; повторная загрузка того же пути обновляет ассет
    /// по тому же uid (сейв окна «НЛА»/реимпорт). Ошибка наружу, старый
    /// ассет под uid не затирается (битый файл не роняет аниматоры).
    pub fn load_nla_asset(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::NlaComposition)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: {e}"))?;
        let asset = NlaAsset::from_genla_str(&text).map_err(|e| format!("{path}: {e}"))?;
        self.nla_assets.insert(uid, asset);
        self.nla_paths.insert(uid, graph_rel_key(path));
        self.touch();
        Ok(uid)
    }

    /// uid загруженной .genla по rel-пути ассета (панель/браузер).
    pub fn nla_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.nla_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Композиция по uid; не загружена — None (extract тогда просто
    /// пропускает NLA-слой, клипы контроллера играют как есть).
    pub fn nla_asset(&self, uid: u64) -> Option<&NlaAsset> {
        self.nla_assets.get(&uid)
    }

    /// Назначить NLA-композицию аниматору инстанса (индекс в `instances`):
    /// загружает ассет (уже загружен — тот же uid), стартует плейбек с нуля.
    /// touch() в любом случае: назначение/снятие — авторская правка
    /// (иначе повторный pick уже загруженного ассета не помечал сцену грязной).
    pub fn play_nla(&mut self, instance: usize, rel: &str) -> Result<(), String> {
        let uid = match self.nla_uid_of(rel) {
            Some(uid) => uid,
            None => self.load_nla_asset(rel)?,
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return Err(format!("NLA «{rel}»: у инстанса {instance} нет аниматора"));
        };
        a.nla = Some(NlaPlayback::new(uid));
        self.touch();
        Ok(())
    }

    /// Снять NLA-композицию с аниматора инстанса (клипы контроллера — как есть).
    pub fn stop_nla(&mut self, instance: usize) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) {
            a.nla = None;
            self.touch();
        }
    }

    /// Нода «Играть NLA»: «путь» — rel-путь .genla; цель 0 — сущность графа.
    pub(crate) fn bg_play_nla(&mut self, id: u64, rel: &str) {
        let what = rel.trim();
        if what.is_empty() {
            return;
        }
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        if let Err(e) = self.play_nla(idx, what) {
            log::warn!("behavior: {e}");
        }
    }

    /// Нода «Остановить NLA»: снять композицию с аниматора цели.
    pub(crate) fn bg_stop_nla(&mut self, id: u64) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        self.stop_nla(idx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("graphon_nla_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(&base).unwrap();
            Self(base)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Замок CWD + корень репо на время теста: пути ассетов относительные
    /// (ASSETS_ROOT="assets"), параллельные cwd-тесты (сцены/сейвы/браузер)
    /// подкладывают свой корень — без общего замка запись/чтение ассета
    /// разлетается по чужому CWD (флаки 11-18: nla_thrash/load_uid/gsm).
    struct CwdGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev: std::path::PathBuf,
    }
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.prev);
        }
    }
    fn cwd_lock_guard() -> CwdGuard {
        let lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        std::env::set_current_dir(&root).unwrap();
        CwdGuard {
            _lock: lock,
            prev,
        }
    }

    /// Загрузка .genla даёт стабильный uid; повторная — обновляет по тому же.
    #[test]
    fn load_nla_asset_uid_stable_and_refresh() {
        let _cwd = cwd_lock_guard();
        let tmp = TempDir::new("load");
        let dir = tmp.0.join("anims");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("idle.genla");
        std::fs::write(&path, "fps: 24\nlength_frames: 48\n").unwrap();

        // resolve_asset_path ищет от CWD-ROOT (assets/): грузим напрямую
        // через тот же путь, что вернёт резолв — для теста кладём файл в CWD.
        let cwd_asset =
            std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("anims/__nla_test_idle.genla");
        std::fs::create_dir_all(cwd_asset.parent().unwrap()).unwrap();
        std::fs::write(&cwd_asset, "fps: 24\nlength_frames: 48\n").unwrap();
        let rel = "anims/__nla_test_idle.genla";

        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let uid = world.load_nla_asset(rel).expect("первый загруз");
        assert_ne!(uid, 0);
        assert!(world.nla_asset(uid).is_some());
        assert_eq!(world.nla_uid_of(rel), Some(uid));
        // Повторная загрузка — тот же uid, ассет обновлён.
        std::fs::write(&cwd_asset, "fps: 30\nlength_frames: 60\n").unwrap();
        let uid2 = world.load_nla_asset(rel).expect("перезагруз");
        assert_eq!(uid, uid2);
        assert_eq!(world.nla_asset(uid).unwrap().fps, 30);
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
    }

    /// Полный тракт: play_nla назначает аниматору, update тикает часы,
    /// extract оценивает монтаж — палитра скиннинга уходит от бинд-позы.
    #[test]
    fn playback_ticks_and_extract_applies_nla() {
        // Мини-риг из двух джойнтов на демо-инстансе (как тесты world/anim.rs).
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.animators.clear();
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });

        // REP-стрип поворота кончика на 90° вокруг Z — палитра обязана
        // уйти от единичной бинд-матрицы этого джойнта.
        let cwd_asset =
            std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("anims/__nla_test_it.genla");
        std::fs::create_dir_all(cwd_asset.parent().unwrap()).unwrap();
        std::fs::write(
            &cwd_asset,
            "skeleton: мини\nfps: 24\nlength_frames: 48\nlanes:\n  - name: поворот\n    bone: кончик\n    strips:\n      - name: захват\n        channel: rot\n        mode: rep\n        kind: keys\n        start: 0\n        end: 48\n        axis: [0.0, 0.0, 1.0]\n        keys:\n          - [0.0, 90.0]\n",
        )
        .unwrap();
        let rel = "anims/__nla_test_it.genla";

        let base = world.extract(1.0, 50.0, 0.1, 80.0);
        world.play_nla(0, rel).expect("назначение NLA");
        assert!(world.animators[0].nla.is_some());
        world.update(1.0 / 60.0);
        assert!(
            (world.animators[0].nla.as_ref().unwrap().time - 1.0 / 60.0).abs() < 1e-6,
            "часы тикнули"
        );
        let driven = world.extract(1.0, 50.0, 0.1, 80.0);
        assert_eq!(base.skin_palette.len(), driven.skin_palette.len());
        let joint1 = 1; // mat4 джойнта 1 («кончик») — второй блок палитры
        assert_ne!(
            base.skin_palette[joint1].to_cols_array(),
            driven.skin_palette[joint1].to_cols_array(),
            "NLA изменила палитру джойнта «кончик»"
        );
        // Снятие — палитра возвращается к бинду.
        world.stop_nla(0);
        let cleared = world.extract(1.0, 50.0, 0.1, 80.0);
        assert_eq!(
            base.skin_palette[joint1].to_cols_array(),
            cleared.skin_palette[joint1].to_cols_array(),
            "stop_nla вернул бинд-позу"
        );
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
    }

    /// Назначение пикером инспектора (play_nla) переживает Ctrl+S:
    /// from_world пишет .genla-ссылку в объект сцены; снятие — стирает.
    #[test]
    fn assigned_nla_persists_to_scene() {
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let mesh = std::sync::Arc::make_mut(&mut world.meshes).push_skinned(
            "мини".into(),
            graphon_render::mesh::cube(),
            skin,
        );
        world.instances[0].instance.mesh = mesh;
        world.animators.clear();
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
        let cwd_asset = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
            .join("anims/__nla_test_persist.genla");
        std::fs::create_dir_all(cwd_asset.parent().unwrap()).unwrap();
        std::fs::write(&cwd_asset, "fps: 24\nlength_frames: 48\n").unwrap();
        let rel = "anims/__nla_test_persist.genla";
        let name = world.instances[0].name.clone();

        world.play_nla(0, rel).expect("назначение NLA");
        let scene = crate::scene::SceneData::from_world(&world);
        let obj = scene
            .objects
            .iter()
            .find(|o| o.name == name)
            .expect("объект в сцене");
        assert_eq!(
            obj.animation_nla.as_ref().map(|g| g.path.as_str()),
            Some(rel),
            "назначенная .genla пишется в объект сцены"
        );
        world.stop_nla(0);
        let scene = crate::scene::SceneData::from_world(&world);
        let obj = scene.objects.iter().find(|o| o.name == name).unwrap();
        assert!(
            obj.animation_nla.is_none(),
            "снятие стирает поле из объекта сцены"
        );
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
    }

    /// Мини-мир: демо-инстанс 0 со скином rig'а ноги (3 джойнта) и
    /// аниматором с NLA-плейбеком. Остальное — как в тесте выше.
    fn world_with_leg_rig() -> World {
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let t = |v: [f32; 3]| graphon_render::anim::LocalTransform {
            s: glam::Vec3::ONE,
            r: glam::Quat::IDENTITY,
            t: glam::Vec3::from(v),
        };
        let rest = vec![t([0.0; 3]), t([0.0, -1.0, 0.0]), t([0.0, -1.0, 0.0])];
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "нога".into(),
                parents: vec![-1, 0, 1],
                names: vec!["hip".into(), "knee".into(), "foot".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY; 3],
            }),
            clips: std::sync::Arc::new(vec![]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("нога".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.animators.clear();
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: Some(NlaPlayback::new(7)),
            machine: None,
            skeleton_asset: None,
        });
        world
    }

    /// Пин FeetLock-стрипа захватывается на входе в окно (конец цепи,
    /// прижатый к полу + floor_offset) и сбрасывается на выходе.
    #[test]
    fn pin_strip_captures_on_window_entry_and_releases() {
        let mut world = world_with_leg_rig();
        // Композиция с пин-стрипом на окне 0..10 кадров (fps 24).
        let mut asset = graphon_render::nla::NlaAsset::new_empty();
        asset.fps = 24;
        asset.length_frames = 48;
        asset.lanes.push(graphon_render::nla::NlaLane {
            name: "опора".into(),
            bone: "foot".into(),
            solo: false,
            mute: false,
            strips: vec![graphon_render::nla::NlaStrip {
                name: "пин".into(),
                kind: graphon_render::nla::NlaKind::Ik,
                target: graphon_render::nla::NlaIkTarget::Pin { floor_offset: 0.05 },
                start: 0,
                end: 10,
                ..Default::default()
            }],
        });
        world.nla_assets.insert(7, asset);

        world.update(1.0 / 60.0);
        let pb = world.animators[0].nla.as_ref().unwrap();
        let pin = pb.pins.get("пин").expect("пин захвачен в окне");
        // Стопа в rest: model (0,-2,0); пин — под ней или ниже (пол рейкастом
        // из чужих мешей сцены), X/Z совпадают, высота = floor + 0.05.
        assert!(
            (pin.x - 0.0).abs() < 1e-3 && (pin.z - 0.0).abs() < 1e-3,
            "XZ пина: {pin:?}"
        );
        assert!(
            pin.y <= -2.0 + 0.05 + 1e-3,
            "пин не выше стопы + offset: {pin:?}"
        );

        // За окном (frame > 10) — пин сброшен.
        world.animators[0].nla.as_mut().unwrap().time = 0.45; // 10.8 кадра
        world.update(1.0 / 60.0);
        assert!(
            world.animators[0].nla.as_ref().unwrap().pins.is_empty(),
            "пин сброшен за окном"
        );
    }

    /// Нода «Цель IK NLA» пишет/снимает рантайм-оверрайд цели «скрипт»:
    /// снятие — начало отвода (запись живёт, пока вес дотикает).
    #[test]
    fn bg_set_nla_ik_target_sets_and_releases() {
        let mut world = world_with_leg_rig();
        let id = world.instances[0].id;
        let own_name = world.instances[0].name.clone();
        world.bg_set_nla_ik_target(id, " хват ", Some(id));
        let pb = world.animators[0].nla.as_ref().unwrap();
        assert_eq!(
            pb.ik_overrides.get("хват"),
            Some(&graphon_render::nla::NlaIkOverride {
                target: graphon_render::nla::NlaIkTarget::Entity {
                    node: own_name,
                    offset: [0.0; 3],
                },
                weight: 0.0,
                active: true,
            }),
            "имя стрипа подрезано, цель — по имени ноды, захват с нулевого веса"
        );
        // Снятие — начало отвода: запись остаётся (вес дотикает в update).
        world.bg_set_nla_ik_target(id, "хват", None);
        let pb = world.animators[0].nla.as_ref().unwrap();
        let o = pb
            .ik_overrides
            .get("хват")
            .expect("запись живёт до дотикания");
        assert!(!o.active, "оверрайд снят");
        // Пустое имя — no-op без паники.
        world.bg_set_nla_ik_target(id, "   ", Some(id));
        // Без NLA-плейбека — no-op (не паника).
        world.animators[0].nla = None;
        world.bg_set_nla_ik_target(id, "хват", Some(id));
    }

    /// Плавный захват/отвод: вес разгоняется до 1.0 с IK_TARGET_FADE_IN,
    /// после снятия дотикает до нуля с IK_TARGET_FADE_OUT и запись
    /// удаляется; повторный захват во время отвода возобновляет с
    /// текущего веса.
    #[test]
    fn nla_ik_override_fades_out_smoothly() {
        let mut world = world_with_leg_rig();
        let id = world.instances[0].id;
        let dt = 1.0 / 60.0;
        world.bg_set_nla_ik_target(id, "хват", Some(id));
        // Разгон 4/с: 30 кадров ≥ 0.25 с.
        for _ in 0..30 {
            world.update(dt);
        }
        let o = &world.animators[0].nla.as_ref().unwrap().ik_overrides["хват"];
        assert_eq!(o.weight, 1.0, "захват дошёл до 1.0: {o:?}");
        // Снятие → отвод 6/с = 0.1/кадр: после 1 кадра 0.9, запись жива.
        world.bg_set_nla_ik_target(id, "хват", None);
        world.update(dt);
        let pb = world.animators[0].nla.as_ref().unwrap();
        let o = pb.ik_overrides.get("хват").expect("отвод ещё идёт");
        assert!(!o.active && (o.weight - 0.9).abs() < 1e-3, "вес: {o:?}");
        // Повторный захват во время отвода — возобновление с 0.9 вверх.
        world.bg_set_nla_ik_target(id, "хват", Some(id));
        world.update(dt);
        let o = &world.animators[0].nla.as_ref().unwrap().ik_overrides["хват"];
        assert!(
            o.active && (o.weight - (0.9 + 4.0 / 60.0)).abs() < 1e-3,
            "догон с текущего веса: {o:?}"
        );
        // Снять окончательно: 11 кадров × 0.1 ≥ 1.0 → запись удалена.
        world.bg_set_nla_ik_target(id, "хват", None);
        for _ in 0..11 {
            world.update(dt);
        }
        assert!(
            world.animators[0]
                .nla
                .as_ref()
                .unwrap()
                .ik_overrides
                .is_empty(),
            "запись удалена после дотикания"
        );
    }

    /// Удалённая нода-цель снимает оверрайд (отвод вместо обреза).
    #[test]
    fn nla_ik_override_releases_when_target_node_gone() {
        let mut world = world_with_leg_rig();
        let id = world.instances[0].id;
        world.animators[0]
            .nla
            .as_mut()
            .unwrap()
            .ik_overrides
            .insert(
                "хват".into(),
                graphon_render::nla::NlaIkOverride {
                    target: graphon_render::nla::NlaIkTarget::Entity {
                        node: "призрак".into(),
                        offset: [0.0; 3],
                    },
                    weight: 1.0,
                    active: true,
                },
            );
        world.update(1.0 / 60.0);
        let pb = world.animators[0].nla.as_ref().unwrap();
        match pb.ik_overrides.get("хват") {
            Some(o) => assert!(!o.active, "призрак снял оверрайд: {o:?}"),
            None => panic!("вес 1.0 → запись дотикает, а не исчезает мгновенно"),
        }
        for _ in 0..11 {
            world.update(1.0 / 60.0);
        }
        assert!(world.animators[0]
            .nla
            .as_ref()
            .unwrap()
            .ik_overrides
            .is_empty());
    }

    /// Резолвер: пин из мапы и точка мира переводятся в пространство
    /// скелета инстанса (обратный instance.transform).
    #[test]
    fn resolve_nla_ik_target_world_and_pin() {
        let world = world_with_leg_rig();
        let w = world.instances[0].instance.transform;
        let pin_w = glam::Vec3::new(1.0, -2.0, 0.25);
        let pins: std::collections::HashMap<String, glam::Vec3> =
            std::collections::HashMap::from([("пин".to_string(), pin_w)]);
        let got = resolve_nla_ik_target(
            &world,
            0,
            &graphon_render::nla::NlaIkTarget::Pin { floor_offset: 0.0 },
            "пин",
            &pins,
        )
        .unwrap();
        assert!(
            (got - w.inverse().transform_point3(pin_w)).length() < 1e-4,
            "пин → пространство скелета: {got:?}"
        );
        // Нет пина — None.
        assert!(resolve_nla_ik_target(
            &world,
            0,
            &graphon_render::nla::NlaIkTarget::Pin { floor_offset: 0.0 },
            "другой",
            &pins,
        )
        .is_none());
    }

    /// Стресс: 1000 тиков с хаотичными stop/play/seek не портят состояние —
    /// после фиксации времени палитра совпадает с «чистым» прогоном
    /// побайтово (детерминизм оценки).
    #[test]
    fn nla_playback_thrash_stays_deterministic() {
        // Путь ассета относительный (ASSETS_ROOT="assets") — CWD под общим
        // замком: параллельные cwd-тесты (сцены/сейвы) иначе подкладывают
        // свой корень и запись/чтение ассета разлетается (флак 11-18).
        let _cwd = cwd_lock_guard();
        let cwd_asset = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
            .join("anims/__nla_test_thrash.genla");
        std::fs::create_dir_all(cwd_asset.parent().unwrap()).unwrap();
        std::fs::write(
            &cwd_asset,
            "skeleton: нога\nfps: 24\nlength_frames: 48\nlanes:\n  - name: поворот\n    bone: foot\n    strips:\n      - name: захват\n        channel: rot\n        mode: rep\n        kind: keys\n        start: 0\n        end: 48\n        axis: [0.0, 0.0, 1.0]\n        keys:\n          - [0.0, 90.0]\n",
        )
        .unwrap();
        let rel = "anims/__nla_test_thrash.genla";
        let run = |thrash: bool| {
            let mut world = world_with_leg_rig();
            world.play_nla(0, rel).expect("назначение NLA");
            if thrash {
                for i in 0..1000 {
                    match i % 5 {
                        0 => world.stop_nla(0),
                        1 => world.play_nla(0, rel).unwrap(),
                        2 => world.seek_anim(0.25),
                        _ => {}
                    }
                    world.update(1.0 / 60.0);
                }
            }
            world.seek_anim(0.5);
            world.update(1.0 / 60.0);
            world.extract(1.0, 50.0, 0.1, 80.0).skin_palette
        };
        let thrashed = run(true);
        let clean = run(false);
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
        assert_eq!(thrashed.len(), clean.len());
        assert!(
            thrashed
                .iter()
                .zip(clean.iter())
                .all(|(a, b)| a.to_cols_array() == b.to_cols_array()),
            "палитра после thrash ≡ чистому прогону"
        );
    }

    /// Пользовательские NLA-ассеты из репо (ручной монтаж 13.11): .genla
    /// парсится, забейканный .gean имеет магию GEAN. skip-if-missing —
    /// файлы ручные и могут быть удалены без связи с NLA.
    #[test]
    fn user_nla_assets_parse() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let genla = root.join("assets/Новая NLA-композиция.genla");
        if !genla.exists() {
            eprintln!("skip: нет {}", genla.display());
            return;
        }
        let text = std::fs::read_to_string(&genla).unwrap();
        let asset = graphon_render::nla::NlaAsset::from_genla_str(&text)
            .unwrap_or_else(|e| panic!("{genla:?}: {e}"));
        assert_eq!(asset.fps, 30);
        assert_eq!(asset.length_frames, 100);
        assert_eq!(asset.lanes.len(), 3, "дорожки Bone/Bone.001/Bone.002");
        let gean = root.join("assets/meshes/Новая_NLA-композиция.gean");
        if !gean.exists() {
            eprintln!("skip: нет {}", gean.display());
            return;
        }
        let bytes = std::fs::read(&gean).unwrap();
        assert_eq!(&bytes[..4], b"GEAN", "магия .gean");
    }
}
