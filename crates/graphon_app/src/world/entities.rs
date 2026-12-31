//! Доступ к сущностям по слотам: get/set/insert/remove_entity,
//! имена, связи префабов, позиции эмиттеров/частиц.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

impl World {
    /// Связь сущности с шаблоном (None — сущность обычная).
    pub fn link_of(&self, id: u64) -> Option<PrefabLink> {
        self.prefab_links.get(&id).copied()
    }

    /// Связана ли сущность с префаб-инстансом (для партиции from_world).
    pub fn is_prefab_linked(&self, id: EntityId) -> bool {
        let raw = match id {
            EntityId::Object(v)
            | EntityId::Light(v)
            | EntityId::Decal(v)
            | EntityId::Emitter(v)
            | EntityId::Particles(v)
            | EntityId::Group(v)
            | EntityId::Camera(v)
            | EntityId::PostVolume(v)
            | EntityId::FogVolume(v)
            | EntityId::ReflectionProbe(v) => v,
        };
        self.prefab_links.contains_key(&raw)
    }

    /// Индекс инстанса по его id.
    pub fn instance_index(&self, instance_id: u64) -> Option<usize> {
        self.prefab_instances
            .iter()
            .position(|i| i.instance_id == instance_id)
    }

    /// Слот сущности по стабильному id (для правок и структурных команд).
    pub fn slot_of(&self, id: EntityId) -> Option<EntitySlot> {
        match id {
            EntityId::Object(v) => self
                .instances
                .iter()
                .position(|o| o.id == v)
                .map(EntitySlot::Object),
            EntityId::Light(v) => self
                .lights
                .iter()
                .position(|l| l.id == v)
                .map(EntitySlot::Light),
            EntityId::Decal(v) => self
                .decals
                .iter()
                .position(|d| d.id == v)
                .map(EntitySlot::Decal),
            EntityId::Emitter(v) => self
                .emitters
                .iter()
                .position(|e| e.id == v)
                .map(EntitySlot::Emitter),
            EntityId::Particles(v) => self
                .particles
                .iter()
                .position(|p| p.id == v)
                .map(EntitySlot::Particles),
            EntityId::Group(v) => self
                .groups
                .iter()
                .position(|g| g.id == v)
                .map(EntitySlot::Group),
            EntityId::Camera(v) => self
                .cameras
                .iter()
                .position(|c| c.id == v)
                .map(EntitySlot::Camera),
            EntityId::PostVolume(v) => self
                .post_volumes
                .iter()
                .position(|vol| vol.id == v)
                .map(EntitySlot::PostVolume),
            EntityId::FogVolume(v) => self
                .fog_volume_nodes
                .iter()
                .position(|vol| vol.id == v)
                .map(EntitySlot::FogVolume),
            EntityId::ReflectionProbe(v) => self
                .reflection_probe_nodes
                .iter()
                .position(|p| p.id == v)
                .map(EntitySlot::ReflectionProbe),
        }
    }

    /// Имя сущности по стабильному id без знания её типа (подписи-ссылки
    /// в панелях: «частицы ← имя родителя» и т.п.). None — id не найден.
    pub fn entity_name_of(&self, id: u64) -> Option<String> {
        [
            EntityId::Object(id),
            EntityId::Group(id),
            EntityId::Camera(id),
            EntityId::PostVolume(id),
            EntityId::FogVolume(id),
            EntityId::ReflectionProbe(id),
            EntityId::Light(id),
            EntityId::Decal(id),
            EntityId::Emitter(id),
            EntityId::Particles(id),
        ]
        .into_iter()
        .find_map(|e| self.slot_of(e))
        .map(|slot| self.entity_name(slot))
    }

    /// Теги сущности ЛЮБОГО типа по стабильному id (None — сущности нет
    /// в мире). Единая точка чтения: HasTag/FindByTag/фильтр «Иерархии».
    pub fn tags_of(&self, id: u64) -> Option<&[String]> {
        macro_rules! scan {
            ($($vec:ident),*) => {
                $(if let Some(x) = self.$vec.iter().find(|x| x.id == id) {
                    return Some(x.tags.as_slice());
                })*
            };
        }
        scan!(
            instances,
            lights,
            cameras,
            groups,
            emitters,
            particles,
            decals,
            post_volumes,
            fog_volume_nodes,
            reflection_probe_nodes
        );
        let _ = id;
        None
    }

    /// Мутабельная пара [`World::tags_of`]: дать/снять тег нодами графов.
    pub fn tags_of_mut(&mut self, id: u64) -> Option<&mut Vec<String>> {
        macro_rules! scan {
            ($($vec:ident),*) => {
                $(if let Some(x) = self.$vec.iter_mut().find(|x| x.id == id) {
                    return Some(&mut x.tags);
                })*
            };
        }
        scan!(
            instances,
            lights,
            cameras,
            groups,
            emitters,
            particles,
            decals,
            post_volumes,
            fog_volume_nodes,
            reflection_probe_nodes
        );
        let _ = id;
        None
    }

    /// Имя сущности по слоту (лог выбора, значки редактора — этап 26):
    /// авторское из сцены; у декалей имён нет — «Декаль {id}».
    pub fn entity_name(&self, slot: EntitySlot) -> String {
        match slot {
            EntitySlot::Object(i) => self
                .instances
                .get(i)
                .map_or_else(|| "объект".into(), |o| o.name.clone()),
            EntitySlot::Light(i) => self
                .lights
                .get(i)
                .map_or_else(|| "огонь".into(), |l| l.name.clone()),
            EntitySlot::Emitter(i) => self
                .emitters
                .get(i)
                .map_or_else(|| "эмиттер".into(), |e| e.name.clone()),
            EntitySlot::Particles(i) => self
                .particles
                .get(i)
                .map_or_else(|| "частицы".into(), |p| p.name.clone()),
            EntitySlot::Group(i) => self
                .groups
                .get(i)
                .map_or_else(|| "пустышка".into(), |g| g.name.clone()),
            EntitySlot::Camera(i) => self
                .cameras
                .get(i)
                .map_or_else(|| "камера".into(), |c| c.name.clone()),
            EntitySlot::Decal(i) => self
                .decals
                .get(i)
                .map_or_else(|| "декаль".to_string(), |d| format!("Декаль {}", d.id)),
            EntitySlot::PostVolume(i) => self
                .post_volumes
                .get(i)
                .map_or_else(|| "пост-вольюм".into(), |v| v.name.clone()),
            EntitySlot::FogVolume(i) => self
                .fog_volume_nodes
                .get(i)
                .map_or_else(|| "туманный объём".into(), |v| v.name.clone()),
            EntitySlot::ReflectionProbe(i) => self
                .reflection_probe_nodes
                .get(i)
                .map_or_else(|| "проба отражений".into(), |v| v.name.clone()),
        }
    }

    /// Снимок значения сущности по слоту.
    pub fn get_entity(&self, slot: EntitySlot) -> Option<EntityValue> {
        Some(match slot {
            EntitySlot::Object(i) => EntityValue::Object(self.instances.get(i)?.clone()),
            EntitySlot::Light(i) => EntityValue::Light(self.lights.get(i)?.clone()),
            EntitySlot::Decal(i) => EntityValue::Decal(self.decals.get(i)?.clone()),
            EntitySlot::Emitter(i) => EntityValue::Emitter(self.emitters.get(i)?.clone()),
            EntitySlot::Particles(i) => EntityValue::Particles(self.particles.get(i)?.clone()),
            EntitySlot::Group(i) => EntityValue::Group(self.groups.get(i)?.clone()),
            EntitySlot::Camera(i) => EntityValue::Camera(self.cameras.get(i)?.clone()),
            EntitySlot::PostVolume(i) => EntityValue::PostVolume(self.post_volumes.get(i)?.clone()),
            EntitySlot::FogVolume(i) => {
                EntityValue::FogVolume(self.fog_volume_nodes.get(i)?.clone())
            }
            EntitySlot::ReflectionProbe(i) => {
                EntityValue::ReflectionProbe(self.reflection_probe_nodes.get(i)?.clone())
            }
        })
    }

    /// Запись значения сущности по слоту (без recompute — забота зовущего).
    pub fn set_entity(&mut self, slot: EntitySlot, value: EntityValue) {
        match (slot, value) {
            (EntitySlot::Object(i), EntityValue::Object(v)) => {
                if self.instances.get(i).is_some_and(|old| self.simulation_behavior_assignment_locked(old.id)
                    && self.linked_component_assignment_changed(old,&v)) {
                    log::warn!("Назначение компонента заблокировано переходом A-Life");
                    return;
                }
                if let Some(s) = self.instances.get_mut(i) {
                    let identity_changed = s.id != v.id;
                    let binding_changed = s.instance.mesh != v.instance.mesh || identity_changed;
                    let id=v.id;
                    let old_id=s.id;
                    let components_changed=self.playing && (identity_changed || s.component_metadata!=v.component_metadata
                        || s.behavior_graph!=v.behavior_graph || s.gameplay!=v.gameplay || s.interactable!=v.interactable);
                    *s = v;
                    if binding_changed {
                        if identity_changed {
                            self.animators.retain(|a| a.instance != i);
                        }
                        self.ensure_animator(i);
                    }
                    if components_changed {
                        if identity_changed {self.sync_object_components(old_id);}
                        self.sync_object_components(id);
                    }
                }
            }
            (EntitySlot::Light(i), EntityValue::Light(v)) => {
                if let Some(s) = self.lights.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Decal(i), EntityValue::Decal(v)) => {
                if let Some(s) = self.decals.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Emitter(i), EntityValue::Emitter(v)) => {
                if let Some(s) = self.emitters.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Particles(i), EntityValue::Particles(v)) => {
                if let Some(s) = self.particles.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Group(i), EntityValue::Group(v)) => {
                if let Some(s) = self.groups.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Camera(i), EntityValue::Camera(v)) => {
                if let Some(s) = self.cameras.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::PostVolume(i), EntityValue::PostVolume(v)) => {
                if let Some(s) = self.post_volumes.get_mut(i) {
                    let changed = s.profile.resources != v.profile.resources
                        || (s.profile == Default::default()) != (v.profile == Default::default());
                    *s = v;
                    if changed {
                        let stack = s.profile.resources.post_stack.clone();
                        self.preload_camera_post_stack(&stack);
                        self.sync_local_post_inputs();
                    }
                }
            }
            (EntitySlot::FogVolume(i), EntityValue::FogVolume(v)) => {
                if let Some(s) = self.fog_volume_nodes.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::ReflectionProbe(i), EntityValue::ReflectionProbe(v)) => {
                if let Some(s) = self.reflection_probe_nodes.get_mut(i) {
                    *s = v;
                }
            }
            _ => log::warn!("set_entity: слот и значение разных типов"),
        }
    }

    /// Аниматоры — индексные: `Animator.instance` — слот в `instances`.
    /// Создать аниматор скелетного объекта без зависимости от порядка
    /// вызовов UI/Undo. Повторный вызов не сбрасывает действующий playback.
    pub(crate) fn ensure_animator(&mut self, idx: usize) {
        let Some(object) = self.instances.get(idx) else {
            return;
        };
        let mesh = object.instance.mesh;
        let Some(skin) = self.meshes.skin_of(mesh) else {
            // A mesh reassignment can turn an animated object into a static
            // object. Keeping the old controller would apply an alien palette.
            self.animators.retain(|a| a.instance != idx);
            return;
        };
        if self
            .animators
            .iter()
            .any(|a| a.instance == idx && a.mesh == mesh)
        {
            return;
        }
        self.animators.retain(|a| a.instance != idx);
        let mut controller = LayeredAnimator::new(skin.skeleton.rest_local.clone());
        controller.set_modifiers(skin.modifiers.clone());
        if !skin.clips.is_empty() {
            controller.play_on(0, 0, 0.5);
        }
        self.animators.push(Animator {
            instance: idx,
            mesh,
            controller,
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
    }

    /// Копия настроек и плейбека исходного скин-объекта для Duplicate.
    /// У новой сущности собственный контроллер, но те же назначения.
    pub(crate) fn duplicate_animator(&mut self, source: usize, target: usize) {
        let Some(mut copy) = self
            .animators
            .iter()
            .find(|a| a.instance == source)
            .cloned()
        else {
            return;
        };
        if self
            .instances
            .get(target)
            .is_none_or(|o| o.instance.mesh != copy.mesh)
        {
            return;
        }
        copy.instance = target;
        self.animators.retain(|a| a.instance != target);
        self.animators.push(copy);
    }

    /// Вызвать ПОСЛЕ вставки объекта. Поддерживает Undo, Redo,
    /// вставку из буфера и обычный spawn. История привязана к id,
    /// поэтому при смене индексов не восстанавливается чужой Animator.
    pub(crate) fn note_instance_inserted(&mut self, idx: usize) {
        if self.playing {if let Some(o)=self.instances.get(idx){self.sync_object_components(o.id);}}
        for a in &mut self.animators {
            if a.instance >= idx {
                a.instance += 1;
            }
        }
        if let Some(rd) = self.ragdolls.remove(&idx) {
            if let Some(physics) = self.play_physics.as_mut() {
                rd.remove_bodies(physics);
            }
        }
        self.ragdolls = self
            .ragdolls
            .drain()
            .map(|(i, r)| (if i > idx { i - 1 } else { i }, r))
            .collect();
        self.ragdoll_poses = self
            .ragdoll_poses
            .drain()
            .filter_map(|(i, p)| (i != idx).then_some((if i > idx { i - 1 } else { i }, p)))
            .collect();
        self.skeleton_warned = self
            .skeleton_warned
            .drain()
            .map(|(i, uid)| (if i >= idx { i + 1 } else { i }, uid))
            .collect();
        if let Some(obj) = self.instances.get(idx) {
            if let Some(mut saved) = self.animator_undo_cache.remove(&obj.id) {
                if saved.mesh == obj.instance.mesh && self.meshes.skin_of(saved.mesh).is_some() {
                    saved.instance = idx;
                    self.animators.push(saved);
                    return;
                }
            }
        }
        self.ensure_animator(idx);
    }

    /// Вызвать ПОСЛЕ удаления. id берётся из удалённого WorldObject:
    /// по текущему индексу в instances его уже нет.
    pub(crate) fn note_instance_removed(&mut self, idx: usize, removed_id: u64) {
        if self.playing {
            self.component_inputs.remove(&removed_id);
            self.component_ranges.update(removed_id, 0.);
            // Legacy ad-hoc (unassigned) runtimes expose their final variables
            // until the next scheduler pass; its owner check then drops them
            // without ticking. Authored components detach immediately.
            self.play_bg.retain(|p| p.entity != removed_id || p.component_id == 0);
        }
        if let Some(pos) = self.animators.iter().position(|a| a.instance == idx) {
            let removed = self.animators.remove(pos);
            if !self.playing {
                self.animator_undo_cache.insert(removed_id, removed);
            }
        }
        for a in &mut self.animators {
            if a.instance > idx {
                a.instance -= 1;
            }
        }
        self.skeleton_warned = self
            .skeleton_warned
            .drain()
            .filter_map(|(i, uid)| (i != idx).then_some((if i > idx { i - 1 } else { i }, uid)))
            .collect();
    }

    /// Вставка сущности по слоту (undo/redo структурных команд).
    pub fn insert_entity(&mut self, slot: EntitySlot, value: EntityValue) {
        match (slot, value) {
            (EntitySlot::Object(i), EntityValue::Object(v)) => {
                let i = i.min(self.instances.len());
                self.instances.insert(i, v);
                self.note_instance_inserted(i);
            }
            (EntitySlot::Light(i), EntityValue::Light(v)) => {
                let i = i.min(self.lights.len());
                self.lights.insert(i, v);
            }
            (EntitySlot::Decal(i), EntityValue::Decal(v)) => {
                let i = i.min(self.decals.len());
                self.decals.insert(i, v);
            }
            (EntitySlot::Emitter(i), EntityValue::Emitter(v)) => {
                let i = i.min(self.emitters.len());
                self.emitters.insert(i, v);
            }
            (EntitySlot::Particles(i), EntityValue::Particles(v)) => {
                let i = i.min(self.particles.len());
                self.particles.insert(i, v);
            }
            (EntitySlot::Group(i), EntityValue::Group(v)) => {
                let i = i.min(self.groups.len());
                self.groups.insert(i, v);
            }
            (EntitySlot::Camera(i), EntityValue::Camera(v)) => {
                let i = i.min(self.cameras.len());
                self.cameras.insert(i, v);
            }
            (EntitySlot::PostVolume(i), EntityValue::PostVolume(v)) => {
                let i = i.min(self.post_volumes.len());
                self.preload_camera_post_stack(&v.profile.resources.post_stack);
                self.post_volumes.insert(i, v);
                self.sync_local_post_inputs();
            }
            (EntitySlot::FogVolume(i), EntityValue::FogVolume(v)) => {
                let i = i.min(self.fog_volume_nodes.len());
                self.fog_volume_nodes.insert(i, v);
            }
            (EntitySlot::ReflectionProbe(i), EntityValue::ReflectionProbe(v)) => {
                let i = i.min(self.reflection_probe_nodes.len());
                self.reflection_probe_nodes.insert(i, v);
            }
            _ => log::warn!("insert_entity: слот и значение разных типов"),
        }
    }

    /// Удаление сущности по слоту (возврат снимка для undo).
    pub fn remove_entity(&mut self, slot: EntitySlot) -> Option<EntityValue> {
        match slot {
            EntitySlot::Object(i) => {
                if i < self.instances.len() {
                    let removed = self.instances.remove(i);
                    self.play_vehicle_wheel_visuals.remove(&removed.id);
                    self.play_vehicle_wheel_visuals
                        .retain(|_, visual| visual.chassis != removed.id);
                    self.note_instance_removed(i, removed.id);
                    Some(EntityValue::Object(removed))
                } else {
                    None
                }
            }
            EntitySlot::Light(i) => {
                if i < self.lights.len() {
                    Some(EntityValue::Light(self.lights.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Decal(i) => {
                if i < self.decals.len() {
                    Some(EntityValue::Decal(self.decals.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Emitter(i) => {
                if i < self.emitters.len() {
                    Some(EntityValue::Emitter(self.emitters.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Particles(i) => {
                if i < self.particles.len() {
                    Some(EntityValue::Particles(self.particles.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Group(i) => {
                if i < self.groups.len() {
                    Some(EntityValue::Group(self.groups.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Camera(i) => {
                if i < self.cameras.len() {
                    Some(EntityValue::Camera(self.cameras.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::PostVolume(i) => {
                if i < self.post_volumes.len() {
                    let v = self.post_volumes.remove(i);
                    self.sync_local_post_inputs();
                    Some(EntityValue::PostVolume(v))
                } else {
                    None
                }
            }
            EntitySlot::FogVolume(i) => {
                if i < self.fog_volume_nodes.len() {
                    Some(EntityValue::FogVolume(self.fog_volume_nodes.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::ReflectionProbe(i) => {
                if i < self.reflection_probe_nodes.len() {
                    Some(EntityValue::ReflectionProbe(
                        self.reflection_probe_nodes.remove(i),
                    ))
                } else {
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod animator_lifecycle_tests {
    use super::*;
    use graphon_render::anim::{Clip, LocalTransform, Skeleton};
    use graphon_render::mesh::SkinAsset;
    use std::sync::Arc;

    fn rigged_world() -> World {
        let mut world = World::from_scene(&SceneData::demo());
        let rest = vec![LocalTransform::default(), LocalTransform::default()];
        let skin = SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]],
            skeleton: Arc::new(Skeleton {
                name: "test".into(),
                parents: vec![-1, 0],
                names: vec!["root".into(), "tip".into()],
                rest_local: rest,
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: Arc::new(vec![Clip {
                name: "walk".into(),
                duration: 1.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
                sync_group: None,
                curves: vec![],
            }]),
            modifiers: vec![],
            blend_spaces: vec![],
            sections: vec![],
            clip_tags: vec![vec![]],
        };
        let mesh = Arc::make_mut(&mut world.meshes).push_skinned(
            "lifecycle-test".into(),
            graphon_render::mesh::cube(),
            skin,
        );
        world.instances[0].instance.mesh = mesh;
        world.ensure_animator(0);
        world
    }

    #[test]
    fn deleted_object_undo_restores_animator_runtime_state() {
        let mut world = rigged_world();
        let id = world.instances[0].id;
        world
            .animators
            .iter_mut()
            .find(|a| a.instance == 0)
            .unwrap()
            .controller
            .root_motion = true;
        let removed = world.remove_entity(EntitySlot::Object(0)).unwrap();
        assert!(world
            .animators
            .iter()
            .all(|a| a.instance < world.instances.len()));
        world.insert_entity(EntitySlot::Object(0), removed);
        let restored = world.animators.iter().find(|a| a.instance == 0).unwrap();
        assert!(restored.controller.root_motion);
        assert!(
            restored.controller.layers()[0]
                .controller
                .active_clips()
                .len()
                > 0
        );
        assert!(world.animator_undo_cache.get(&id).is_none());
    }

    #[test]
    fn inserting_before_skinned_object_shifts_animator_and_duplicate_is_independent() {
        let mut world = rigged_world();
        let mesh = world.instances[0].instance.mesh;
        let original_id = world.instances[0].id;
        let mut copy = world.instances[0].clone();
        copy.id = crate::scene::new_scene_id();
        world.insert_entity(EntitySlot::Object(0), EntityValue::Object(copy));
        assert_eq!(world.animators.iter().filter(|a| a.mesh == mesh).count(), 2);
        let old_index = world
            .instances
            .iter()
            .position(|o| o.id == original_id)
            .unwrap();
        assert_eq!(old_index, 1);
        assert!(world.animators.iter().any(|a| a.instance == old_index));
        world.duplicate_animator(old_index, 0);
        assert!(world.animators.iter().any(|a| a.instance == 0));
        assert_eq!(world.animators.iter().filter(|a| a.mesh == mesh).count(), 2);
    }

    #[test]
    fn changing_mesh_rebinds_and_removes_incompatible_animator() {
        let mut world = rigged_world();
        let rigged = world.instances[0].instance.mesh;
        let slot = EntitySlot::Object(0);
        let mut changed = match world.get_entity(slot).unwrap() {
            EntityValue::Object(o) => o,
            _ => unreachable!(),
        };
        changed.instance.mesh = graphon_render::mesh::MeshId::CUBE;
        world.set_entity(slot, EntityValue::Object(changed.clone()));
        assert!(world.animators.iter().all(|a| a.instance != 0));
        changed.instance.mesh = rigged;
        world.set_entity(slot, EntityValue::Object(changed));
        assert_eq!(
            world.animators.iter().filter(|a| a.instance == 0).count(),
            1
        );
    }

    #[test]
    fn runtime_removal_does_not_accumulate_undo_animators() {
        let mut world = rigged_world();
        let id = world.instances[0].id;
        world.playing = true;
        let removed = world.remove_entity(EntitySlot::Object(0));
        assert!(removed.is_some());
        assert!(!world.animator_undo_cache.contains_key(&id));
    }
}
