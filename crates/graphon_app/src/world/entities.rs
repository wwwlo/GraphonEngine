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
                if let Some(s) = self.instances.get_mut(i) {
                    *s = v;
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
                    *s = v;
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
    /// Структурные мутации списка сдвигают слоты; без компенсации аниматор
    /// едет на чужую сущность (тихо) или за границу списка — паника в
    /// World::update (play.rs индексирует instances[animator.instance] без
    /// гварда). Эталон пересбора — multiscene.rs remove_nodes; пересбор
    /// здесь нельзя — убьёт живой плейбек/NLA-назначения. Вызов обязателен
    /// на КАЖДОЙ мутации списка instances (optimistic-apply редактора,
    /// replay undo/redo, runtime-destroy).
    pub(crate) fn note_instance_inserted(&mut self, idx: usize) {
        for a in &mut self.animators {
            if a.instance >= idx {
                a.instance += 1;
            }
        }
    }

    /// Пара к note_instance_inserted для удаления. Аниматор удалённой
    /// сущности теряется (снимок WorldObject аниматор не несёт) — undo
    /// вернёт меш без аниматора, как после перезагрузки сцены.
    pub(crate) fn note_instance_removed(&mut self, idx: usize) {
        self.animators.retain(|a| a.instance != idx);
        for a in &mut self.animators {
            if a.instance > idx {
                a.instance -= 1;
            }
        }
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
                self.post_volumes.insert(i, v);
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
                    self.note_instance_removed(i);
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
                    Some(EntityValue::PostVolume(self.post_volumes.remove(i)))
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
