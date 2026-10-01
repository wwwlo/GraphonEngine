//! Undo/redo: enum Command (27 вариантов), apply_command и
//! семейство push_* со слиянием цепочек ползунков.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

/// Команда undo/redo. Хранит полные снимки [`WorldObject`] — копия дешёвая
/// (строка + матрицы + материал), зато разворачивается любая правка
/// (трансформ, материал, имя) без знания её типа.
#[derive(Clone)]
pub(crate) enum Command {
    /// Правка объекта: было → стало.
    Edit { idx: usize, before: WorldObject, after: WorldObject },
    /// Правка точечного огня (этап 8): было → стало.
    Light { idx: usize, before: PointLight, after: PointLight },
    /// Спавн точечного огня (этап 24c): undo — удалить, redo — вернуть.
    LightAdd { idx: usize, light: PointLight },
    /// Спавн декали (этап 24c): undo — удалить (с id из параллельного
    /// вектора), redo — вернуть.
    DecalAdd { idx: usize, decal: DecalSnapshot, id: u64 },
    /// Правка декали (этап 26): было → стало (id неизменен).
    Decal { idx: usize, before: DecalSnapshot, after: DecalSnapshot },
    /// Пачка команд одной операцией (мультиселект-удаление 24e,
    /// вставка копипастом): redo — по порядку, undo — в обратном.
    Batch { cmds: Vec<Command> },
    /// Правка солнца (этап 8): было → стало.
    Sun { before: DirectionalSnapshot, after: DirectionalSnapshot },
    /// Правка заполняющего света (этап 8): было → стало.
    Ambient { sky_before: Vec3, sky_after: Vec3, ground_before: Vec3, ground_after: Vec3 },
    /// Правка эмиттера звука (этап 11c): было → стало.
    Emitter { idx: usize, before: AudioEmitter, after: AudioEmitter },
    /// Назначение шейдер-графа материалу (SG5): uid 0 = дефолтная поверхность.
    ShaderAssign { idx: usize, before: u64, after: u64 },
    /// Назначение визуального скрипта сущности (23b): None — снят.
    BehaviorAssign { idx: usize, before: Option<u64>, after: Option<u64> },
    /// Правка шейдер-графа (SG6): снапшоты YAML-текста .gsg по rel-пути.
    ShaderGraph { rel: String, before: String, after: String },
    /// Правка визуального скрипта (23b): снапшоты YAML-текста .geb.
    BehaviorGraph { rel: String, before: String, after: String },
    /// Спавн эмиттера (этап 11d): undo — удалить по индексу, redo — вернуть.
    EmitterAdd { idx: usize, emitter: AudioEmitter },
    /// Правка партикл-системы (этап 17): было → стало.
    Particles { idx: usize, before: ParticlesNode, after: ParticlesNode },
    /// Спавн партикл-системы (этап 17).
    ParticlesAdd { idx: usize, node: ParticlesNode },
    /// Удаление партикл-системы (этап 17).
    ParticlesDelete { idx: usize, node: ParticlesNode },
    /// Правка пустышки (этап 20): было → стало.
    Group { idx: usize, before: GroupNode, after: GroupNode },
    /// Спавн пустышки (этап 20).
    GroupAdd { idx: usize, node: GroupNode },
    /// Удаление пустышки (этап 20; дети остаются отвязанными — как у
    /// объектов, отвязка детей в историю не входит).
    GroupDelete { idx: usize, node: GroupNode },
    /// Правка камеры (этап 21): было → стало.
    Camera { idx: usize, before: CameraNode, after: CameraNode },
    /// Спавн камеры (этап 21).
    CameraAdd { idx: usize, node: CameraNode },
    /// Удаление камеры (этап 21).
    CameraDelete { idx: usize, node: CameraNode },
    /// Правка глобальных настроек звука (этап 11c): было → стало.
    AudioSettings { before: AudioSettings, after: AudioSettings },
    /// Правка пост-цепочки (SG7c): упорядоченные uid до/после (состав и
    /// порядок fullscreen-эффектов до тонмапа).
    PostStack { before: Vec<u64>, after: Vec<u64> },
    /// Оверрайды параметров пост-графа (SG9): карта до/после.
    PostParams {
        uid: u64,
        before: BTreeMap<String, SgParamValue>,
        after: BTreeMap<String, SgParamValue>,
    },
    /// Добавление (undo — удалить по индексу, redo — вставить обратно).
    Add { idx: usize, obj: WorldObject },
    /// Удаление (undo — вставить по индексу, redo — удалить).
    Delete { idx: usize, obj: WorldObject },
    /// Правка сущности префаб-инстанса (этап 14b): значение сущности +
    /// список патчей инстанса (diff против шаблона уже свёрнут в патчи).
    PatchEdit {
        slot: EntitySlot,
        before: EntityValue,
        after: EntityValue,
        instance: usize,
        patches_before: Vec<GesPatch>,
        patches_after: Vec<GesPatch>,
    },
    /// Структурное изменение префабов (этап 14b): спавн/создание/удаление
    /// инстанса, add/remove ноды внутри, обновление из префаба, apply.
    /// Вставки/удаления сущностей хранят слоты на момент операции —
    /// LIFO-порядок применения держится на порядке списков (removes
    /// снимаются по убыванию индексов внутри каждого вектора).
    PrefabStructural {
        inserts: Vec<(EntitySlot, EntityValue)>,
        removes: Vec<(EntitySlot, EntityValue)>,
        instances_before: Vec<PrefabInstance>,
        instances_after: Vec<PrefabInstance>,
    },
}

/// Применение команды (undo=false) или её разворот (undo=true). Ошибки
/// индексов не паникуют — история может ссылаться на мир после загрузки.
///
/// Консистентность индексов держится на LIFO-порядке: каждый разворот
/// восстанавливает ровно то состояние, в котором записывался индекс
/// следующей команды (структурные Add/Delete при развороте сдвигают
/// индексы ровно обратно).
pub(crate) fn apply_command(world: &mut World, cmd: &Command, undo: bool) -> Result<(), String> {
    match *cmd {
        Command::Edit { idx, ref before, ref after } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::Light { idx, ref before, ref after } => {
            let slot = world.lights.get_mut(idx).ok_or("огонь вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::Decal { idx, ref before, ref after } => {
            let slot = world.decals.get_mut(idx).ok_or("декаль вне сцены")?;
            *slot = if undo { *before } else { *after };
        }
        Command::LightAdd { idx, ref light } => {
            if undo {
                if idx >= world.lights.len() {
                    return Err("индекс огня вне сцены".into());
                }
                world.lights.remove(idx);
            } else if idx > world.lights.len() {
                return Err("индекс огня вне сцены".into());
            } else {
                world.lights.insert(idx, light.clone());
            }
        }
        Command::DecalAdd { idx, ref decal, id } => {
            if undo {
                if idx >= world.decals.len() {
                    return Err("индекс декали вне сцены".into());
                }
                world.decals.remove(idx);
                world.decal_ids.remove(idx);
            } else if idx > world.decals.len() {
                return Err("индекс декали вне сцены".into());
            } else {
                world.decals.insert(idx, *decal);
                world.decal_ids.insert(idx, id);
            }
        }
        Command::Sun { ref before, ref after } => {
            world.sun = if undo { *before } else { *after };
        }
        Command::Ambient {
            sky_before,
            sky_after,
            ground_before,
            ground_after,
        } => {
            world.ambient_sky = if undo { sky_before } else { sky_after };
            world.ambient_ground = if undo { ground_before } else { ground_after };
        }
        Command::PostParams { uid, ref before, ref after } => {
            let map = if undo { before.clone() } else { after.clone() };
            world.post_sg_params.insert(uid, map);
            world.touch();
        }
        Command::PostStack { ref before, ref after } => {
            world.post_graph_uids = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::Emitter { idx, ref before, ref after } => {
            let slot = world.emitters.get_mut(idx).ok_or("эмиттер вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::ShaderAssign { idx, before, after } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.instance.material.shader = if undo { before } else { after };
            world.touch();
        }
        Command::BehaviorAssign { idx, before, after } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.behavior_graph = if undo { before } else { after };
            world.touch();
        }
        Command::BehaviorGraph { ref rel, ref before, ref after } => {
            world.store_behavior_graph(rel, if undo { before } else { after })?;
        }
        Command::ShaderGraph { ref rel, ref before, ref after } => {
            world.store_shader_graph(rel, if undo { before } else { after })?;
        }
        Command::EmitterAdd { idx, ref emitter } => {
            if undo {
                if idx >= world.emitters.len() {
                    return Err("индекс эмиттера вне сцены".into());
                }
                world.emitters.remove(idx);
            } else if idx > world.emitters.len() {
                return Err("индекс эмиттера вне сцены".into());
            } else {
                world.emitters.insert(idx, emitter.clone());
            }
        }
        Command::Batch { ref cmds } => {
            if undo {
                for c in cmds.iter().rev() {
                    apply_command(world, c, true)?;
                }
            } else {
                for c in cmds {
                    apply_command(world, c, false)?;
                }
            }
        }
        Command::Particles { idx, ref before, ref after } => {
            let slot = world.particles.get_mut(idx).ok_or("частицы вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::ParticlesAdd { idx, ref node } => {
            if undo {
                if idx >= world.particles.len() {
                    return Err("индекс частиц вне сцены".into());
                }
                world.particles.remove(idx);
            } else if idx > world.particles.len() {
                return Err("индекс частиц вне сцены".into());
            } else {
                world.particles.insert(idx, node.clone());
            }
        }
        Command::ParticlesDelete { idx, ref node } => {
            if undo {
                if idx > world.particles.len() {
                    return Err("индекс частиц вне сцены".into());
                }
                world.particles.insert(idx, node.clone());
            } else if idx >= world.particles.len() {
                return Err("индекс частиц вне сцены".into());
            } else {
                world.particles.remove(idx);
            }
        }
        Command::Group { idx, ref before, ref after } => {
            let slot = world.groups.get_mut(idx).ok_or("пустышка вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::GroupAdd { idx, ref node } => {
            if undo {
                if idx >= world.groups.len() {
                    return Err("индекс пустышки вне сцены".into());
                }
                world.groups.remove(idx);
            } else if idx > world.groups.len() {
                return Err("индекс пустышки вне сцены".into());
            } else {
                world.groups.insert(idx, node.clone());
            }
        }
        Command::GroupDelete { idx, ref node } => {
            if undo {
                if idx > world.groups.len() {
                    return Err("индекс пустышки вне сцены".into());
                }
                world.groups.insert(idx, node.clone());
            } else if idx >= world.groups.len() {
                return Err("индекс пустышки вне сцены".into());
            } else {
                world.groups.remove(idx);
            }
        }
        Command::Camera { idx, ref before, ref after } => {
            let slot = world.cameras.get_mut(idx).ok_or("камера вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::CameraAdd { idx, ref node } => {
            if undo {
                if idx >= world.cameras.len() {
                    return Err("индекс камеры вне сцены".into());
                }
                world.cameras.remove(idx);
            } else if idx > world.cameras.len() {
                return Err("индекс камеры вне сцены".into());
            } else {
                world.cameras.insert(idx, node.clone());
            }
        }
        Command::CameraDelete { idx, ref node } => {
            if undo {
                if idx > world.cameras.len() {
                    return Err("индекс камеры вне сцены".into());
                }
                world.cameras.insert(idx, node.clone());
            } else if idx >= world.cameras.len() {
                return Err("индекс камеры вне сцены".into());
            } else {
                world.cameras.remove(idx);
            }
        }
        Command::AudioSettings { ref before, ref after } => {
            world.audio = if undo { before.clone() } else { after.clone() };
        }
        Command::Add { idx, ref obj } => {
            if undo {
                if idx >= world.instances.len() {
                    return Err("индекс вне сцены".into());
                }
                world.instances.remove(idx);
            } else if idx > world.instances.len() {
                return Err("индекс вне сцены".into());
            } else {
                world.instances.insert(idx, obj.clone());
            }
        }
        Command::Delete { idx, ref obj } => {
            if undo {
                if idx > world.instances.len() {
                    return Err("индекс вне сцены".into());
                }
                world.instances.insert(idx, obj.clone());
            } else if idx >= world.instances.len() {
                return Err("индекс вне сцены".into());
            } else {
                world.instances.remove(idx);
            }
        }
        Command::PatchEdit {
            slot,
            ref before,
            ref after,
            instance,
            ref patches_before,
            ref patches_after,
        } => {
            world.set_entity(slot, if undo { before.clone() } else { after.clone() });
            if let Some(inst) = world.prefab_instances.get_mut(instance) {
                inst.patches = if undo { patches_before.clone() } else { patches_after.clone() };
            } else {
                return Err("инстанс префаба не найден".into());
            }
        }
        Command::PrefabStructural {
            ref inserts,
            ref removes,
            ref instances_before,
            ref instances_after,
        } => {
            let (first, second, target) = if undo {
                // Undo: снять вставленное (в обратном порядке), вернуть
                // удалённое (в обратном порядке списку — исходные индексы),
                // откатить список инстансов.
                (inserts, removes, instances_before)
            } else {
                // Redo: снять удалённое (в порядке списка), вставить
                // вставленное, применить список инстансов.
                (removes, inserts, instances_after)
            };
            for (slot, _) in first.iter() {
                world.remove_entity(*slot);
            }
            for (slot, value) in second.iter().rev() {
                world.insert_entity(*slot, value.clone());
            }
            world.prefab_instances = target.clone();
            world.rebuild_prefab_links();
        }
    }
    // Иерархия (этап 10): восстановленные/сдвинутые объекты получают свежие
    // мировые матрицы из local — дети едут за восстановленным родителем.
    world.recompute_hierarchy();
    world.touch();
    Ok(())
}

/// Имя по мешу для спавна.
pub(crate) fn mesh_name_ru(mesh: &str) -> &'static str {
    match mesh {
        "plane" => "Плоскость",
        "cube" => "Куб",
        "sphere" => "Сфера",
        _ => "Меш",
    }
}


impl EditorSession {
    /// Обычная команда (структурная): история вперёд, redo сбрасывается.
    pub(crate) fn push(&mut self, cmd: Command) {
        self.undo.push(cmd);
        self.redo.clear();
    }

    /// Правка объекта с ПОГЛОЩЕНИЕМ непрерывной цепочки: драг гизмо и
    /// ползунки инспектора меняют объект каждый кадр — без слияния история
    /// захлёбывается микрокомандами. Признак цепочки: та же правка «стало»
    /// совпадает с «было» следующего шага (индекс, имя, трансформ).
    pub(crate) fn push_edit(&mut self, idx: usize, before: WorldObject, after: WorldObject) {
        if let Some(Command::Edit { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx
                && last_after.name == before.name
                && last_after.instance.transform == before.instance.transform
            {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Edit { idx, before, after });
    }

    /// Правка огня с поглощением непрерывной цепочки (ползунки кадр за
    /// кадром). Снимки нормализуют pulse=1.0 — дыхание огней анимируется
    /// само и в историю не попадает.
    pub(crate) fn push_light(&mut self, idx: usize, before: PointLight, after: PointLight) {
        let (before, after) = (
            PointLight { pulse: 1.0, ..before },
            PointLight { pulse: 1.0, ..after },
        );
        if let Some(Command::Light { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Light { idx, before, after });
    }

    /// Правка декали с поглощением непрерывной цепочки (этап 26, гизмо и
    /// «Сведения»): слияние по индексу, как у огней.
    pub(crate) fn push_decal(&mut self, idx: usize, id: u64, before: DecalSnapshot, after: DecalSnapshot) {
        let _ = id; // id декали правками не меняется, в команду не входит
        if let Some(Command::Decal { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Decal { idx, before, after });
    }

    /// Правка камеры с поглощением непрерывной цепочки (ползунки fov и пр.).
    pub(crate) fn push_camera(&mut self, idx: usize, before: CameraNode, after: CameraNode) {
        if let Some(Command::Camera { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Camera { idx, before, after });
    }

    /// Правка солнца с поглощением непрерывной цепочки.
    pub(crate) fn push_sun(&mut self, before: DirectionalSnapshot, after: DirectionalSnapshot) {
        if let Some(Command::Sun { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::Sun { before, after });
    }

    /// Правка заполняющего света с поглощением непрерывной цепочки.
    pub(crate) fn push_ambient(&mut self, sky_before: Vec3, sky_after: Vec3, ground_before: Vec3, ground_after: Vec3) {
        if let Some(Command::Ambient { sky_after: last_sky, ground_after: last_ground, .. }) =
            self.undo.last_mut()
        {
            *last_sky = sky_after;
            *last_ground = ground_after;
            return;
        }
        self.push(Command::Ambient {
            sky_before,
            sky_after,
            ground_before,
            ground_after,
        });
    }

    /// Правка эмиттера звука с поглощением непрерывной цепочки (этап 11c).
    pub(crate) fn push_emitter(&mut self, idx: usize, before: AudioEmitter, after: AudioEmitter) {
        if let Some(Command::Emitter { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Emitter { idx, before, after });
    }

    /// Правка партикл-системы с поглощением непрерывной цепочки (этап 17).
    /// Кривые тянут много микроправок — слияние по индексу без сравнения
    /// содержимого (как push_light).
    pub(crate) fn push_particles(&mut self, idx: usize, before: ParticlesNode, after: ParticlesNode) {
        if let Some(Command::Particles { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Particles { idx, before, after });
    }

    /// Назначение шейдер-графа материалу с поглощением цепочки (SG5):
    /// драги на тот же объект сливаются в одну команду.
    pub(crate) fn push_shader_assign(&mut self, idx: usize, before: u64, after: u64) {
        if let Some(Command::ShaderAssign { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::ShaderAssign { idx, before, after });
    }

    /// Назначение скрипта с merge подряд идущих правок одной сущности.
    pub(crate) fn push_behavior_assign(
        &mut self,
        idx: usize,
        before: Option<u64>,
        after: Option<u64>,
    ) {
        if let Some(Command::BehaviorAssign { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::BehaviorAssign { idx, before, after });
    }

    /// Вешает визуальный скрипт на сущность (uid None — снять).
    pub fn assign_behavior(&mut self, world: &mut World, instance: usize, uid: Option<u64>) {
        let Some(slot) = world.instances.get(instance) else { return };
        let before = slot.behavior_graph;
        if before == uid {
            return;
        }
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.behavior_graph = uid;
        }
        world.touch();
        self.push_behavior_assign(instance, before, uid);
    }

    /// Правка шейдер-графа с поглощением цепочки (SG6): последовательные
    /// правки одного ассета сливаются в одну команду.
    pub(crate) fn push_shader_graph(&mut self, rel: String, before: String, after: String) {
        if let Some(Command::ShaderGraph { rel: last_rel, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_rel == rel {
                *last_after = after;
                return;
            }
        }
        self.push(Command::ShaderGraph { rel, before, after });
    }

    /// Правка визуального скрипта с merge подряд идущих правок одного .geb.
    pub(crate) fn push_behavior_graph(&mut self, rel: String, before: String, after: String) {
        if let Some(Command::BehaviorGraph { rel: last_rel, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_rel == rel {
                *last_after = after;
                return;
            }
        }
        self.push(Command::BehaviorGraph { rel, before, after });
    }

    /// Назначить шейдер-граф объекту (SG5): cmd + touch.
    pub fn assign_shader(&mut self, world: &mut World, instance: usize, uid: u64) {
        let Some(slot) = world.instances.get(instance) else { return };
        let before = slot.instance.material.shader;
        if before == uid {
            return;
        }
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.instance.material.shader = uid;
        }
        world.touch();
        self.push_shader_assign(instance, before, uid);
    }

    /// Правка глобальных настроек звука с поглощением цепочки (этап 11c).
    /// Как у солнца: сливается с последней командой настроек независимо
    /// от вклинившихся правок эмиттеров.
    pub(crate) fn push_audio(&mut self, before: AudioSettings, after: AudioSettings) {
        if let Some(Command::AudioSettings { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::AudioSettings { before, after });
    }

    /// Правка пост-цепочки (SG7c): состав и порядок fullscreen-графов.
    /// Один клик — одна команда (слитно с соседней, если это тоже стек —
    /// последовательные правки списка схлопываются в одну).
    /// Оверрайды параметров пост-графа (SG9): непрерывные правки
    /// схлопываются в один шаг.
    pub fn push_post_params(
        &mut self,
        world: &mut World,
        uid: u64,
        after: BTreeMap<String, SgParamValue>,
    ) {
        let before = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
        if before == after {
            return;
        }
        world.set_post_sg_params(uid, after.clone());
        if let Some(Command::PostParams { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::PostParams { uid, before, after });
    }

    pub fn push_post(&mut self, world: &mut World, after: Vec<u64>) {
        let before = world.post_graph_uids.clone();
        if before == after {
            return;
        }
        world.post_graph_uids = after.clone();
        world.touch();
        if let Some(Command::PostStack { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::PostStack { before, after });
    }

    /// Добавить .gsg в конец пост-цепочки (SG7c; контекст-меню тайла).
    /// Не пост-граф — отказ с сообщением.
    pub fn add_post_graph(&mut self, world: &mut World, rel: &str) {
        match world.load_shader_graph(rel) {
            Ok(uid) => {
                let kind = world.shader_graphs.get(&uid).map(|g| g.kind);
                if kind == Some(graphon_render::SgKind::Post) {
                    if world.post_graph_uids.contains(&uid) {
                        log::info!("«{rel}» уже в пост-цепочке");
                        return;
                    }
                    let mut after = world.post_graph_uids.clone();
                    after.push(uid);
                    self.push_post(world, after);
                    log::info!("«{rel}» добавлен в пост-цепочку");
                } else {
                    log::info!("«{rel}» — не пост-граф ({kind:?}): нужен класс Post");
                }
            }
            Err(e) => log::warn!("{e}"),
        }
    }

    /// Единая точка правки сущности (этап 14b): обычные уходят в прежние
    /// Edit/Light/Emitter, сущности префаб-инстанса — в PatchEdit со
    /// свежим диффом против шаблона (иначе Ctrl+S, пишущий патчи, потерял
    /// бы правку). Непрерывные цепочки ползунков сливаются в обоих случаях.
    pub(crate) fn push_entity_edit(
        &mut self,
        world: &mut World,
        slot: EntitySlot,
        before: EntityValue,
        after: EntityValue,
    ) {
        let Some(link) = world.link_of(before.id()) else {
            match (slot, before, after) {
                (EntitySlot::Object(i), EntityValue::Object(b), EntityValue::Object(a)) => {
                    self.push_edit(i, b, a);
                }
                (EntitySlot::Light(i), EntityValue::Light(b), EntityValue::Light(a)) => {
                    self.push_light(i, b, a);
                }
                (EntitySlot::Emitter(i), EntityValue::Emitter(b), EntityValue::Emitter(a)) => {
                    self.push_emitter(i, b, a);
                }
                (EntitySlot::Particles(i), EntityValue::Particles(b), EntityValue::Particles(a)) => {
                    self.push_particles(i, b, a);
                }
                (EntitySlot::Decal(i), EntityValue::Decal(b, bid), EntityValue::Decal(a, _)) => {
                    self.push_decal(i, bid, b, a);
                }
                (EntitySlot::Group(i), EntityValue::Group(b), EntityValue::Group(a)) => {
                    self.push(Command::Group { idx: i, before: b, after: a });
                }
                (EntitySlot::Camera(i), EntityValue::Camera(b), EntityValue::Camera(a)) => {
                    self.push_camera(i, b, a);
                }
                _ => log::warn!("push_entity_edit: слот и значение разных типов"),
            }
            return;
        };
        let Some(instance) = world.instance_index(link.instance_id) else {
            log::warn!("push_entity_edit: инстанс {} не найден", link.instance_id);
            return;
        };
        let diffs = world.entity_template_diff(link, &after);
        let patches_before = world.prefab_instances[instance].patches.clone();
        let mut patches_after = patches_before.clone();
        crate::scene::upsert_set_patches(&mut patches_after, link.template_id, diffs);
        // Живые патчи обновляются СРАЗУ (Ctrl+S пишет их), команда — для undo.
        if let Some(inst) = world.prefab_instances.get_mut(instance) {
            inst.patches = patches_after.clone();
        }
        if let Some(Command::PatchEdit {
            slot: last_slot,
            after: last_after,
            patches_after: last_patches,
            ..
        }) = self.undo.last_mut()
        {
            if *last_slot == slot {
                *last_after = after;
                *last_patches = patches_after;
                return;
            }
        }
        self.push(Command::PatchEdit {
            slot,
            before,
            after,
            instance,
            patches_before,
            patches_after,
        });
    }

    /// Отмена последней команды.
    pub fn undo(&mut self, world: &mut World) {
        let Some(cmd) = self.undo.pop() else {
            log::info!("undo: история пуста");
            return;
        };
        match apply_command(world, &cmd, true) {
            Ok(()) => {
                self.redo.push(cmd);
                self.sync_selection(world);
                log::info!("undo ({} назад, {} вперёд)", self.undo.len(), self.redo.len());
            }
            Err(e) => log::warn!("undo: {e}"),
        }
    }

    /// Повтор отменённой команды.
    pub fn redo(&mut self, world: &mut World) {
        let Some(cmd) = self.redo.pop() else {
            log::info!("redo: нечего возвращать");
            return;
        };
        match apply_command(world, &cmd, false) {
            Ok(()) => {
                self.undo.push(cmd);
                self.sync_selection(world);
                log::info!("redo ({} назад, {} вперёд)", self.undo.len(), self.redo.len());
            }
            Err(e) => log::warn!("redo: {e}"),
        }
    }
}
