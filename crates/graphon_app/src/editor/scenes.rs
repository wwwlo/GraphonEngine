//! Реестр загруженных сцен (мультисцена, МС-1): одна активная сцена +
//! аддитивный набор. Провенанс сущностей — сетами id в сессии (World не
//! тронут): каждая сущность мира принадлежит ровно одной LoadedScene.
//!
//! (решения 1, 4, 5, 7 плана multiscene-plan.md)

use super::*;
use std::collections::HashSet;

mod post;

/// Хендл загруженной сцены (индекс-независимый — живёт при закрытии сцен).
pub type SceneHandle = u32;

/// Загруженная сцена: путь, имя, флаг правок, сет id принадлежащих ей
/// сущностей и исходные данные файла. Исходные данные нужны для сейва
/// НЕактивной сцены: аддитивная загрузка её мир-настройки не применяла,
/// поэтому при записи подставляются исходные (солнце/небо/туман/пост…),
/// а не живые настройки активной.
#[derive(Clone)]
pub struct LoadedScene {
    pub handle: SceneHandle,
    pub path: String,
    pub name: String,
    pub dirty: bool,
    pub entity_ids: HashSet<u64>,
    /// Исходная сцена на момент загрузки (мир-настройки для сейва
    /// неактивной; сущности сейв читает из живого мира по entity_ids).
    pub source: crate::scene::SceneData,
}

impl EditorSession {
    /// Хендл активной сцены (мир-настройки и новые сущности — ей).
    pub fn active_scene(&self) -> SceneHandle {
        self.active_scene
    }

    /// Индекс сцены по хендлу (порядок реестра нестабилен — закрытие
    /// сдвигает). None — хендл не из этой сессии (не должно случаться).
    pub fn scene_index(&self, handle: SceneHandle) -> Option<usize> {
        self.scenes.iter().position(|s| s.handle == handle)
    }

    /// Активная сцена (панели, сейв, атрибуция dirty). Паника — только
    /// если реестр пуст (инвариант редактора: засеян загрузкой сцены до
    /// любой команды; см. app.rs).
    pub fn active_scene_ref(&self) -> &LoadedScene {
        &self.scenes[self
            .scene_index(self.active_scene)
            .expect("активная сцена в реестре")]
    }

    pub fn active_scene_mut(&mut self) -> &mut LoadedScene {
        let idx = self
            .scene_index(self.active_scene)
            .expect("активная сцена в реестре");
        &mut self.scenes[idx]
    }

    /// Любая грязная сцена — страж Open/New/Quit спрашивает по факту.
    pub fn any_dirty(&self) -> bool {
        self.scenes.iter().any(|s| s.dirty)
    }

    /// Число грязных сцен (модалка стража: «Сохранить все» при >1).
    pub fn dirty_count(&self) -> usize {
        self.scenes.iter().filter(|s| s.dirty).count()
    }

    /// Грязна ли активная сцена (caption, точка в заголовке). Реестр
    /// пуст (сессия до первой загрузки) — чисто.
    pub fn is_dirty(&self) -> bool {
        self.scene_index(self.active_scene)
            .is_some_and(|i| self.scenes[i].dirty)
    }

    /// Пометить активную сцену грязной: мутаторы вне undo-истории
    /// (attach-операции) и undo::push для контентных команд. Пустой
    /// реестр — no-op (до засеивания загрузкой команд быть не должно).
    pub fn mark_dirty(&mut self) {
        if let Some(i) = self.scene_index(self.active_scene) {
            self.scenes[i].dirty = true;
        }
    }

    /// Регистрация заспавненных сущностей в активной сцене (МС-4):
    /// undo::push зовёт для Add-команд — ВСЕ редакторские спавны идут
    /// через push (иерархия ＋, лента, вьюпорт ПКМ, DnD, префабы).
    pub fn register_scene_entities(&mut self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        if let Some(i) = self.scene_index(self.active_scene) {
            self.scenes[i].entity_ids.extend(ids.iter().copied());
        }
    }

    /// Заменить реестр одной сценой (Open/New/загрузка при старте):
    /// сет id собирается из живого мира — единая точка учёта.
    pub fn reset_scenes(&mut self, path: String, source: &crate::scene::SceneData, world: &World) {
        self.reset_scenes_owned(path, source.clone(), world);
    }

    /// The startup loader transfers its parsed document instead of cloning or rereading it.
    pub(crate) fn reset_scenes_owned(&mut self, path: String, source: crate::scene::SceneData, world: &World) {
        self.grass_drags.clear();
        self.scenes.clear();
        self.selected_scatter_field = None;
        self.scatter_staged_meshes.clear();
        self.scene_registry_generation = self.scene_registry_generation.wrapping_add(1);
        self.next_scene_handle = 1;
        let handle = self.alloc_scene_handle();
        self.active_scene = handle;
        self.scenes.push(LoadedScene {
            handle,
            path: path.clone(),
            name: source.name.clone(),
            dirty: false,
            entity_ids: world_entity_ids(world),
            source,
        });
        self.scene_path = path;
    }

    /// Добавить сцену в реестр (аддитивная загрузка). Сет id — то, что
    /// adopt_scene_additive вернула (сущности уже в мире).
    pub fn push_scene(
        &mut self,
        path: String,
        source: crate::scene::SceneData,
        ids: Vec<u64>,
    ) -> SceneHandle {
        let handle = self.alloc_scene_handle();
        self.scenes.push(LoadedScene {
            handle,
            path: path.clone(),
            name: source.name.clone(),
            dirty: false,
            entity_ids: ids.iter().copied().collect(),
            source,
        });
        handle
    }

    /// Меняем владельца правок. Порядок HDR-эффектов принадлежит сцене;
    /// остальные общие настройки сохраняют существующую семантику.
    pub fn set_active_scene(&mut self, world: &mut World, handle: SceneHandle) {
        if handle == self.active_scene || !self.can_switch_active_scene(world) {
            return;
        }
        if let Some(next) = self.scene_index(handle) {
            if let Some(current) = self.scene_index(self.active_scene) {
                self.scenes[current].capture_post(world);
                let scene = &mut self.scenes[current];
                scene.source.planar_material_bindings.clone_from(&world.planar_material_bindings);
                world.store_inactive_planar_bindings(&scene.entity_ids, &scene.source.planar_material_bindings);
                self.scenes[current]
                    .source
                    .time_of_day
                    .clone_from(&world.time_of_day);
                self.scenes[current].source.fog =
                    crate::scene::SceneFogSettings::from_world_fog(world);
            }
            self.scenes[next].restore_post(world);
            let scene = &self.scenes[next];
            for id in &scene.entity_ids {
                world.inactive_planar_bindings.remove(id);
            }
            world.planar_material_bindings.clone_from(&scene.source.planar_material_bindings);
            world
                .time_of_day
                .clone_from(&self.scenes[next].source.time_of_day);
            world.reset_time_of_day_preview();
            world.time_overrides = Default::default();
            world.apply_scene_fog(&self.scenes[next].source.fog);
            self.grass_drags.clear();
            self.selected_scatter_field = None;
            self.scatter_selected.clear();
            self.active_scene = handle;
            let path = self.active_scene_ref().path.clone();
            self.scene_path = path;
        }
    }

    /// Stop restores the original world's snapshot. Do not assign its
    /// transient settings to another additive scene in the meantime.
    pub fn can_switch_active_scene(&self, world: &World) -> bool {
        !world.playing && !self.sequence_editor.preview
    }

    /// Сцена, владеющая сущностью (секции дерева, атрибуция).
    /// None — id вне реестра (не бывает: спавны регистрируются,
    /// использованный-сет парсера гарантирует покрытие загрузок).
    pub fn scene_of_entity(&self, id: u64) -> Option<SceneHandle> {
        self.scenes
            .iter()
            .find(|s| s.entity_ids.contains(&id))
            .map(|s| s.handle)
    }

    fn alloc_scene_handle(&mut self) -> SceneHandle {
        let h = self.next_scene_handle;
        self.next_scene_handle += 1;
        h
    }
}

/// Все id сущностей живого мира (сборка сета единственной загруженной
/// сцены). Те же коллекции, что у from_world: объекты/пустышки/свет/
/// камеры/эмиттеры/частицы/декали/пост-вольюмы + связи префабов.
pub fn world_entity_ids(world: &World) -> HashSet<u64> {
    let mut ids = HashSet::with_capacity(world.total_entities());
    ids.extend(world.instances.iter().map(|o| o.id));
    ids.extend(world.authored_prefab_ids());
    ids.extend(world.scene_scatter.iter().map(|f| f.owner.id));
    ids.extend(world.groups.iter().map(|g| g.id));
    ids.extend(world.lights.iter().map(|l| l.id));
    ids.extend(world.cameras.iter().map(|c| c.id));
    ids.extend(world.emitters.iter().map(|e| e.id));
    ids.extend(world.particles.iter().map(|p| p.id));
    ids.extend(world.decals.iter().map(|d| d.id));
    ids.extend(world.post_volumes.iter().map(|v| v.id));
    ids.extend(world.fog_volume_nodes.iter().map(|v| v.id));
    ids.extend(world.reflection_probe_nodes.iter().map(|v| v.id));
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_world() -> World {
        World::from_scene(&crate::scene::SceneData::demo())
    }

    /// МС-1: реестр стартует с одной чистой сценой, сет покрывает мир.
    #[test]
    fn registry_starts_with_single_clean_scene() {
        let world = demo_world();
        let mut session = test_session();
        let scene = crate::scene::SceneData::demo();
        session.reset_scenes("demo.ges".into(), &scene, &world);
        assert_eq!(session.scenes.len(), 1);
        assert!(!session.is_dirty());
        assert!(!session.any_dirty());
        assert_eq!(session.active_scene_ref().path, "demo.ges");
        // Сет покрывает ВСЕ сущности демо-мира.
        for o in &world.instances {
            assert!(session.scenes[0].entity_ids.contains(&o.id));
        }
        let total = world.instances.len()
            + world.groups.len()
            + world.lights.len()
            + world.cameras.len()
            + world.emitters.len()
            + world.particles.len()
            + world.decals.len()
            + world.post_volumes.len()
            + world.fog_volume_nodes.len()
            + world.reflection_probe_nodes.len();
        assert_eq!(session.scenes[0].entity_ids.len(), total);
    }

    /// МС-1: атрибуция dirty — пометка активной, any_dirty по любой.
    #[test]
    fn dirty_attributed_to_active_scene() {
        let mut world = demo_world();
        let mut session = test_session();
        session.reset_scenes("a.ges".into(), &crate::scene::SceneData::demo(), &world);
        // Вторая сцена (аддитив) — чистая.
        session.push_scene("b.ges".into(), crate::scene::SceneData::demo(), vec![42]);
        assert!(!session.any_dirty());
        session.mark_dirty();
        assert!(session.is_dirty(), "активная грязна");
        assert!(session.any_dirty());
        assert!(!session.scenes[1].dirty, "вторая чиста");
        // Смена активной: грязный флаг остался у первой.
        let second = session.scenes[1].handle;
        session.set_active_scene(&mut world, second);
        assert!(!session.is_dirty(), "новая активная чиста");
        assert!(session.any_dirty(), "любая грязная — да");
        assert_eq!(session.scene_path, "b.ges", "scene_path — зеркало активной");
    }

    #[test]
    fn time_of_day_additive_owner_keeps_its_authored_clock_and_not_preview() {
        use crate::scene::SceneData;
        let a = SceneData::empty();
        let mut world = World::from_scene(&a);
        let mut session = test_session();
        session.reset_scenes("a.ges".into(), &a, &world);
        let a_id = session.active_scene();
        let mut b = SceneData::empty();
        b.time_of_day.clock.initial_local.hour = 3;
        let b_id = session.push_scene("b.ges".into(), b, vec![]);
        session.set_active_scene(&mut world, b_id);
        let mut edited = world.time_of_day.clone();
        assert_eq!(edited.clock.initial_local.hour, 3);
        edited.clock.initial_local.hour = 7;
        assert!(world.set_time_of_day_settings(edited.clone()));
        let initial = world.time_state.utc_micros();
        assert!(world.preview_time_of_day(initial + 1_234_567));
        session.set_active_scene(&mut world, a_id);
        assert_eq!(world.time_of_day, a.time_of_day);
        assert!(!world.time_of_day_preview_playing());
        let mut inactive = SceneData::from_world_subset(&world, &session.scenes[1].entity_ids);
        inactive.apply_settings_from(&session.scenes[1].source);
        let saved = inactive.to_ges_string(None).unwrap();
        assert_eq!(
            SceneData::from_ges_str(&saved, &world.assets)
                .unwrap()
                .time_of_day,
            edited
        );
        session.set_active_scene(&mut world, b_id);
        assert_eq!(world.time_state.utc_micros(), initial);
        assert_eq!(world.time_of_day, edited);
        world.start_play();
        session.set_active_scene(&mut world, a_id);
        assert_eq!(
            session.active_scene(),
            b_id,
            "Play must not change authored owner"
        );
    }

    #[test]
    fn fog_additive_owner_settings_and_subset_roundtrip() {
        use crate::scene::{FogMediumMode, SceneData};
        let reg = crate::asset_ids::AssetRegistry::empty();
        let mut a = SceneData::demo();
        a.fog.global_enabled = Some(false);
        a.fog.local_enabled = true;
        let mut world = World::from_scene_in(&a, &reg);
        let mut session = test_session();
        session.reset_scenes("a.ges".into(), &a, &world);
        let a_handle = session.active_scene();
        let mut b = SceneData::demo();
        b.fog.global_enabled = Some(true);
        b.fog.local_enabled = false;
        b.fog.base_height = 7.0;
        b.fog_volumes.truncate(1);
        b.fog_volumes[0].medium.mode = FogMediumMode::Box;
        b.fog_volumes[0].parent = b.objects.first().map(|o| o.id);
        let mut used = world_entity_ids(&world);
        let parsed =
            SceneData::from_ges_str_with_used(&b.to_ges_string(None).unwrap(), &reg, &mut used)
                .unwrap();
        let id = parsed.fog_volumes[0].id;
        assert!(!a.fog_volumes.iter().any(|v| v.id == id));
        let ids = world.adopt_scene_additive(World::from_scene_in(&parsed, &reg));
        let b_handle = session.push_scene("b.ges".into(), parsed.clone(), ids);
        assert!(session.scenes[1].entity_ids.contains(&id));
        assert_eq!(world.fog_volume_nodes.len(), a.fog_volumes.len() + 1);
        assert!(!world.fog_enabled && world.local_fog_enabled);
        session.set_active_scene(&mut world, b_handle);
        assert!(world.fog_enabled && !world.local_fog_enabled);
        assert_eq!(world.fog.base_height, 7.0);
        world.set_global_fog_enabled(false);
        world.fog.base_height = 9.0;
        world.local_fog_enabled = true;
        let edited = world
            .fog_volume_nodes
            .iter_mut()
            .find(|v| v.id == id)
            .unwrap();
        edited.density = 0.25;
        session.set_active_scene(&mut world, a_handle);
        assert!(!world.fog_enabled && world.local_fog_enabled);
        assert_eq!(world.fog.base_height, 0.0);
        let mut subset = SceneData::from_world_subset(&world, &session.scenes[1].entity_ids);
        subset.apply_settings_from(&session.scenes[1].source);
        assert_eq!(subset.fog.base_height, 9.0);
        assert_eq!(subset.fog.global_enabled, Some(false));
        assert_eq!(subset.fog_volumes.len(), 1);
        assert_eq!(subset.fog_volumes[0].density, 0.25);
        assert_eq!(subset.fog_volumes[0].parent, parsed.fog_volumes[0].parent);
        let back = SceneData::from_ges_str(&subset.to_ges_string(None).unwrap(), &reg).unwrap();
        assert_eq!(back.fog_volumes, subset.fog_volumes);
        let a_subset = SceneData::from_world_subset(&world, &session.scenes[0].entity_ids);
        assert_eq!(a_subset.fog_volumes.len(), a.fog_volumes.len());
        session.set_active_scene(&mut world, b_handle);
        assert_eq!(world.fog.base_height, 9.0);
        assert!(!world.fog_enabled && world.local_fog_enabled);
        assert_eq!(world.fog_volume_nodes.len(), a.fog_volumes.len() + 1);
        let removed = session.scenes[1].entity_ids.clone();
        world.remove_entities_by_ids(&removed);
        assert_eq!(world.fog_volume_nodes.len(), a.fog_volumes.len());
    }

    /// МС-1: регистрация спавна идёт в активную сцену.
    #[test]
    fn spawned_ids_register_in_active_scene() {
        let mut world = demo_world();
        let mut session = test_session();
        session.reset_scenes("a.ges".into(), &crate::scene::SceneData::demo(), &world);
        session.push_scene("b.ges".into(), crate::scene::SceneData::demo(), vec![7]);
        session.set_active_scene(&mut world, session.scenes[1].handle);
        session.register_scene_entities(&[100, 200]);
        assert!(session.scenes[1].entity_ids.contains(&100));
        assert!(session.scenes[1].entity_ids.contains(&200));
        assert!(!session.scenes[0].entity_ids.contains(&100));
    }

    /// МС-1: сцена сущности — владелец по id.
    #[test]
    fn scene_of_entity_finds_owner() {
        let world = demo_world();
        let mut session = test_session();
        session.reset_scenes("a.ges".into(), &crate::scene::SceneData::demo(), &world);
        let handle_b =
            session.push_scene("b.ges".into(), crate::scene::SceneData::demo(), vec![42]);
        let some_id = world.instances[0].id;
        assert_eq!(
            session.scene_of_entity(some_id),
            Some(session.scenes[0].handle)
        );
        assert_eq!(session.scene_of_entity(42), Some(handle_b));
        assert_eq!(session.scene_of_entity(999_999), None);
    }
}
