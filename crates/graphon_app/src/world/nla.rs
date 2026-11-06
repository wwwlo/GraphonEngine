//! Библиотека NLA-композиций .genla в мире: ленивая загрузка по uid
//! (по образцу кривых, world/curves.rs) — аниматоры (поле сцены
//! `animation_nla`), ноды графов и окно «НЛА» догружают ассет при первом
//! обращении; повторный вызов перечитывает файл (сейв окна, вотчер).

use graphon_render::nla::NlaAsset;

use super::graph_rel_key;
use super::{NlaPlayback, World};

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
    pub fn play_nla(&mut self, instance: usize, rel: &str) -> Result<(), String> {
        let uid = match self.nla_uid_of(rel) {
            Some(uid) => uid,
            None => self.load_nla_asset(rel)?,
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return Err(format!("NLA «{rel}»: у инстанса {instance} нет аниматора"));
        };
        a.nla = Some(NlaPlayback::new(uid));
        Ok(())
    }

    /// Снять NLA-композицию с аниматора инстанса (клипы контроллера — как есть).
    pub fn stop_nla(&mut self, instance: usize) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) {
            a.nla = None;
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
            let base = std::env::temp_dir().join(format!(
                "graphon_nla_{tag}_{}",
                std::process::id()
            ));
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

    /// Загрузка .genla даёт стабильный uid; повторная — обновляет по тому же.
    #[test]
    fn load_nla_asset_uid_stable_and_refresh() {
        let tmp = TempDir::new("load");
        let dir = tmp.0.join("anims");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("idle.genla");
        std::fs::write(&path, "fps: 24\nlength_frames: 48\n").unwrap();

        // resolve_asset_path ищет от CWD-ROOT (assets/): грузим напрямую
        // через тот же путь, что вернёт резолв — для теста кладём файл в CWD.
        let cwd_asset = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
            .join("anims/__nla_test_idle.genla");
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
        });

        // REP-стрип поворота кончика на 90° вокруг Z — палитра обязана
        // уйти от единичной бинд-матрицы этого джойнта.
        let cwd_asset = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
            .join("anims/__nla_test_it.genla");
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
}
