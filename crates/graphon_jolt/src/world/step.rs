//! impl PhysicsSystem: шаг физики (step_impl), параллельный солвер островов, CCD, события контактов, сон (этап R11: механический вынос из world.rs без изменения логики).
use super::*;
use graphon_runtime_config::Key as RuntimeKey;

impl PhysicsSystem {
    pub fn new(gravity: Vec3) -> Self {
        Self {
            gravity,
            bodies: Vec::new(),
            free: Vec::new(),
            tree: BroadTree::new(),
            leaves: Vec::new(),
            manifolds: Vec::new(),
            joints: Vec::new(),
            cache: HashMap::new(),
            prev_contacts: Vec::new(),
            events: Vec::new(),
            sleep_islands: Vec::new(),
            contact_history: Vec::new(),
            step_counter: 0,
            broadphase_dirty: false,
            layer_masks: [0xFFFF; 16],
            pool: None,
            threads: 0,
            #[cfg(test)]
            debug_contacts: 0,
            #[cfg(test)]
            debug_acc_n: 0.0,
        }
    }

    /// Снимок всей симуляции, пригодный для отката или временного
    /// save-state в памяти. Не меняет состояние мира.
    pub fn snapshot(&self) -> PhysicsSnapshot {
        PhysicsSnapshot {
            gravity: self.gravity,
            bodies: self.bodies.clone(),
            free: self.free.clone(),
            manifolds: self.manifolds.clone(),
            joints: self.joints.clone(),
            cache: self.cache.clone(),
            prev_contacts: self.prev_contacts.clone(),
            events: self.events.clone(),
            sleep_islands: self.sleep_islands.clone(),
            contact_history: self.contact_history.clone(),
            step_counter: self.step_counter,
            broadphase_dirty: self.broadphase_dirty,
            layer_masks: self.layer_masks,
        }
    }

    /// Восстановление точного solver-state после снапшота. Для отличия
    /// от сериализации на диск здесь формы разделяют Arc<Mesh> с копией
    /// сцены, а broad-phase перестраивается из актуальных AABB.
    pub fn restore_snapshot(&mut self, snapshot: &PhysicsSnapshot) {
        self.gravity = snapshot.gravity;
        self.bodies.clone_from(&snapshot.bodies);
        self.free.clone_from(&snapshot.free);
        self.manifolds.clone_from(&snapshot.manifolds);
        self.joints.clone_from(&snapshot.joints);
        self.cache.clone_from(&snapshot.cache);
        self.prev_contacts.clone_from(&snapshot.prev_contacts);
        self.events.clone_from(&snapshot.events);
        self.sleep_islands.clone_from(&snapshot.sleep_islands);
        self.contact_history.clone_from(&snapshot.contact_history);
        self.step_counter = snapshot.step_counter;
        self.layer_masks = snapshot.layer_masks;

        self.tree = BroadTree::new();
        self.leaves = vec![u32::MAX; self.bodies.len()];
        for (index, body) in self.bodies.iter().enumerate() {
            if body.alive {
                let leaf = self.tree.insert(index as u32, body.bounds);
                self.leaves[index] = leaf;
            }
        }
        // При восстановлении topology дерева могла измениться, поэтому
        // следующий шаг обновит moving bounds вне frozen-пути.
        self.broadphase_dirty = true;
        #[cfg(test)]
        {
            self.debug_contacts = 0;
            self.debug_acc_n = 0.0;
        }
    }

    pub fn gravity(&self) -> Vec3 {
        self.gravity
    }

    pub fn set_gravity(&mut self, gravity: Vec3) {
        self.gravity = gravity;
    }

    /// Матрица коллизий слоёв (ПР3): строки-битмаски на слой. Живые
    /// тела перекэшируют свою строку (`Body::layer_mask`).
    pub fn set_layer_masks(&mut self, masks: [u16; 16]) {
        self.layer_masks = masks;
        for b in self.bodies.iter_mut().filter(|b| b.alive) {
            b.layer_mask = masks[b.collision_layer as usize];
        }
    }

    /// Строка матрицы слоя битмаской (капсула персонажа).
    pub(crate) fn layer_mask_of(&self, layer: u8) -> u16 {
        self.layer_masks[layer as usize]
    }

    pub fn body_count(&self) -> usize {
        self.bodies.iter().filter(|b| b.alive).count()
    }

    pub fn is_empty(&self) -> bool {
        self.body_count() == 0
    }

    pub fn body(&self, id: BodyId) -> Option<&Body> {
        self.bodies.get(id.0 as usize).filter(|b| b.alive)
    }

    pub fn body_mut(&mut self, id: BodyId) -> Option<&mut Body> {
        self.bodies.get_mut(id.0 as usize).filter(|b| b.alive)
    }

    /// Индексы живых тел в порядке вставки (детерминированный обход).
    pub fn body_indices(&self) -> Vec<u32> {
        self.bodies
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.alive.then_some(i as u32))
            .collect()
    }

    /// Добавить тело.
    pub fn add_body(&mut self, settings: BodySettings) -> BodyId {
        let mut body = Body::new(settings);
        let index = if let Some(i) = self.free.pop() {
            body.index = i;
            self.bodies[i as usize] = body;
            i
        } else {
            let i = self.bodies.len() as u32;
            body.index = i;
            self.bodies.push(body);
            self.leaves.push(u32::MAX);
            i
        };
        let bounds = self.bodies[index as usize].bounds;
        let leaf = self.tree.insert(index, bounds);
        self.leaves[index as usize] = leaf;
        self.broadphase_dirty = true;
        BodyId(index)
    }

    /// Убрать тело: дерево, джойнты, кэш контактов.
    pub fn remove_body(&mut self, id: BodyId) -> bool {
        let Some(body) = self.bodies.get_mut(id.0 as usize) else {
            return false;
        };
        if !body.alive {
            return false;
        }
        body.alive = false;
        body.motion_type = MotionType::Static; // острова/пары его игнорируют
        self.free.push(id.0);
        // Контакты удаляемого тела завершаются Stopped (как contact
        // removed у Jolt — отвязка геймплейных эффектов от тела).
        for &(a, b) in &self.prev_contacts {
            if a == id.0 || b == id.0 {
                self.events.push(ContactEvent {
                    body_a: a,
                    body_b: b,
                    kind: ContactEventKind::Stopped,
                    impulse: 0.0,
                    point: Vec3::ZERO,
                });
            }
        }
        let leaf = self.leaves[id.0 as usize];
        if leaf != u32::MAX {
            self.tree.remove(leaf);
            self.leaves[id.0 as usize] = u32::MAX;
        }
        // Джойнты с участием тела удаляются вместе с ним.
        self.joints.retain(|j| j.body_a != id.0 && j.body_b != id.0);
        self.cache.retain(|&(a, b), _| a != id.0 && b != id.0);
        self.prev_contacts.retain(|&(a, b)| a != id.0 && b != id.0);
        // История рёбер островов: пара с удалённым телом недопустима —
        // слот переиспользуется, иначе новое тело унаследовало бы рёбра.
        self.contact_history
            .retain(|&(a, b, _)| a != id.0 && b != id.0);
        // Спящие острова без удалённого тела; пустые записи снимаем.
        for members in &mut self.sleep_islands {
            members.retain(|&i| i != id.0);
        }
        self.sleep_islands.retain(|m| !m.is_empty());
        self.broadphase_dirty = true;
        true
    }

    /// События, накопленные ВНЕ шага (Stopped при remove_body). step()
    /// буфер в начале чистит — между вызовами забирать отсюда.
    pub fn take_pending_events(&mut self) -> Vec<ContactEvent> {
        std::mem::take(&mut self.events)
    }

    /// Поза kinematic-тела из скрипта: откладывается — step применит
    /// после снимка поз (frame_delta честный, перенос платформами).
    /// false — тела нет/не kinematic.
    pub fn set_kinematic_pose(&mut self, id: BodyId, position: Vec3, rotation: Quat) -> bool {
        if self.body(id).map(|b| b.motion_type) != Some(MotionType::Kinematic) {
            return false;
        }
        self.body_mut(id).expect("проверено выше").kinematic_target = Some((position, rotation));
        self.broadphase_dirty = true;
        true
    }

    /// Смена вида тела (В2-15, ragdoll-активация): kinematic → dynamic
    /// восстанавливает массу/инерцию из формы (density 1.0) с опциональным
    /// переопределением массы; dynamic → kinematic/static обнуляет
    /// массовые свойства и скорости. Тело будится (острова перестроятся).
    pub fn set_motion_type(
        &mut self,
        id: BodyId,
        motion_type: MotionType,
        mass_override: Option<f32>,
    ) -> bool {
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if b.motion_type == motion_type {
            return true;
        }
        b.motion_type = motion_type;
        match motion_type {
            MotionType::Dynamic => {
                let crate::shapes::MassProperties { mass, inertia } = b.shape.mass_properties(1.0);
                let (mass, inertia) = match mass_override {
                    Some(m) => {
                        let ratio = m / mass.max(1e-6);
                        (m, inertia * ratio)
                    }
                    None => (mass, inertia),
                };
                b.inverse_mass = 1.0 / mass.max(1e-3);
                b.local_inverse_inertia = Vec3::new(
                    if inertia.x > 1e-6 {
                        1.0 / inertia.x
                    } else {
                        0.0
                    },
                    if inertia.y > 1e-6 {
                        1.0 / inertia.y
                    } else {
                        0.0
                    },
                    if inertia.z > 1e-6 {
                        1.0 / inertia.z
                    } else {
                        0.0
                    },
                ) / b.inertia_scale;
            }
            MotionType::Static | MotionType::Kinematic => {
                b.inverse_mass = 0.0;
                b.local_inverse_inertia = Vec3::ZERO;
                b.linear_velocity = Vec3::ZERO;
                b.angular_velocity = Vec3::ZERO;
            }
        }
        b.inverse_inertia_world =
            crate::math::world_inverse_inertia(b.rotation, b.local_inverse_inertia);
        b.sleeping = false;
        b.sleep_steps = 0;
        self.wake_island_of(id);
        self.broadphase_dirty = true;
        true
    }

    /// Прямая установка скоростей тела (перенос импульса pose-match ragdoll
    /// при активации): позу не трогает, вид не меняет; тело будится.
    /// false — тела нет/не живо.
    pub fn set_velocities(&mut self, id: BodyId, lin: Vec3, ang: Vec3) -> bool {
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if !b.alive {
            return false;
        }
        b.linear_velocity = lin;
        b.angular_velocity = ang;
        b.sleeping = false;
        b.sleep_steps = 0;
        self.wake_island_of(id);
        true
    }

    /// Честный телепорт тела (pose-match ragdoll при активации): поза
    /// выставляется немедленно, скорости в ноль. НЕ set_kinematic_pose —
    /// тот откладывает позу до шага и выставляет скорость дельты телепорта
    /// (куклу бы унесло). Вид тела не меняется; тело будится.
    pub fn teleport_body(&mut self, id: BodyId, position: Vec3, rotation: Quat) -> bool {
        let Some(index) = self.body(id).map(|b| b.index) else {
            return false;
        };
        {
            let b = &mut self.bodies[index as usize];
            if !b.alive {
                return false;
            }
            b.position = position;
            b.rotation = rotation;
            b.linear_velocity = Vec3::ZERO;
            b.angular_velocity = Vec3::ZERO;
            b.kinematic_target = None;
            b.update_derived(Vec3::ZERO);
            b.sleeping = false;
            b.sleep_steps = 0;
        }
        let leaf = self.leaves[index as usize];
        if leaf != u32::MAX {
            let bounds = self.bodies[index as usize].bounds;
            self.tree.update(leaf, bounds);
        }
        self.wake_island_of(id);
        self.broadphase_dirty = true;
        true
    }

    /// Change dynamic body mass without changing collider, COM, pose or velocity.
    /// Preserves the inertia shape and authored inertia multipliers.
    pub fn set_body_mass(&mut self, id: BodyId, mass: f32) -> bool {
        if !mass.is_finite() || !(1.0..=100_000.0).contains(&mass) {
            return false;
        }
        let Some(body) = self.body_mut(id) else {
            return false;
        };
        if body.motion_type != MotionType::Dynamic || body.inverse_mass <= 0.0 {
            return false;
        }
        let old_mass = 1.0 / body.inverse_mass;
        let inertia_factor = old_mass / mass;
        body.inverse_mass = 1.0 / mass;
        body.local_inverse_inertia *= inertia_factor;
        body.update_derived(Vec3::ZERO);
        self.wake_island_of(id);
        true
    }

    /// Change the *physical* COM and per-axis inertia without changing the
    /// collider's world transform. Applied only to live dynamic bodies.
    /// This is a persistent mass-property edit, not a corrective torque.
    pub fn set_mass_distribution(
        &mut self,
        id: BodyId,
        local_com: Vec3,
        inertia_scale: Vec3,
    ) -> bool {
        if !local_com.is_finite()
            || !inertia_scale.is_finite()
            || local_com.abs().max_element() > 100.0
            || inertia_scale.min_element() < 0.05
            || inertia_scale.max_element() > 20.0
        {
            return false;
        }
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if b.motion_type != MotionType::Dynamic {
            return false;
        }
        let previous_center = b.center_of_mass_world();
        let base_inverse_inertia = b.local_inverse_inertia * b.inertia_scale;
        b.center_of_mass_offset = local_com;
        b.inertia_scale = inertia_scale;
        b.local_inverse_inertia = base_inverse_inertia / inertia_scale;
        // Preserve world-space velocity at the original chassis origin when
        // moving the mass centre of a spinning body.
        let movement = b.center_of_mass_world() - previous_center;
        b.linear_velocity += b.angular_velocity.cross(movement);
        b.update_derived(Vec3::ZERO);
        self.wake_island_of(id);
        true
    }

    /// Приложить силу к динамическому телу на текущий шаг (накопительно).
    /// Канальная семантика: интегратор тратит силу и обнуляет — вызывать
    /// каждый шаг, как ввод управления. false — тела нет/не dynamic.
    pub fn apply_force(&mut self, id: BodyId, force: Vec3) -> bool {
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if b.motion_type != MotionType::Dynamic {
            return false;
        }
        b.force += force;
        if b.sleeping {
            self.wake_island_of(id);
        } else {
            // Awake bodies are outside the sleeping-island records.
            b.sleep_steps = 0;
        }
        true
    }

    /// Приложить момент силы (torque) к телу на текущий шаг (накопительно,
    /// как [`PhysicsSystem::apply_force`]).
    pub fn apply_torque(&mut self, id: BodyId, torque: Vec3) -> bool {
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if b.motion_type != MotionType::Dynamic {
            return false;
        }
        b.torque += torque;
        if b.sleeping {
            self.wake_island_of(id);
        } else {
            // Awake bodies are outside the sleeping-island records.
            b.sleep_steps = 0;
        }
        true
    }

    /// Мгновенный импульс: скачок скорости Δv = J/m (персистентен —
    /// меняет саму скорость, как удар). false — тела нет/не dynamic.
    pub fn apply_impulse(&mut self, id: BodyId, impulse: Vec3) -> bool {
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if b.motion_type != MotionType::Dynamic {
            return false;
        }
        b.linear_velocity += impulse * b.inverse_mass;
        self.wake_island_of(id);
        true
    }

    /// Мгновенный угловой импульс (Δω = I⁻¹·J).
    pub fn apply_angular_impulse(&mut self, id: BodyId, impulse: Vec3) -> bool {
        let Some(b) = self.body_mut(id) else {
            return false;
        };
        if b.motion_type != MotionType::Dynamic {
            return false;
        }
        b.angular_velocity += b.inverse_inertia_world * impulse;
        self.wake_island_of(id);
        true
    }

    /// Разбудить остров тела: по записи спящего острова (весь состав) —
    /// либо одиночное тело, если записи нет. Пробуждение — от импульса/
    /// силы/контакта; запись снимается, дальше островы строятся контактами.
    fn wake_island_of(&mut self, id: BodyId) {
        let record = self.sleep_islands.iter().position(|m| m.contains(&id.0));
        if let Some(k) = record {
            let members = self.sleep_islands.swap_remove(k);
            for i in members {
                let b = &mut self.bodies[i as usize];
                if b.alive {
                    b.sleeping = false;
                    b.sleep_steps = 0;
                }
            }
            return;
        }
        let b = &mut self.bodies[id.0 as usize];
        if b.alive {
            b.sleeping = false;
            b.sleep_steps = 0;
        }
    }

    /// Явное пробуждение динамического тела и его спящего острова.
    /// Возвращает false для удалённых и нединамических тел.
    pub fn wake_body(&mut self, id: BodyId) -> bool {
        if self
            .body(id)
            .is_none_or(|b| b.motion_type != MotionType::Dynamic)
        {
            return false;
        }
        self.wake_island_of(id);
        self.broadphase_dirty = true;
        true
    }

    /// Принудительный сон отдельного (не соединённого constraints)
    /// динамического тела. Для активных контактных островов возврат
    /// false предотвращает частичное усыпление стопки или ragdoll.
    pub fn sleep_body(&mut self, id: BodyId) -> bool {
        if self
            .body(id)
            .is_none_or(|b| b.motion_type != MotionType::Dynamic)
        {
            return false;
        }
        if self
            .joints
            .iter()
            .any(|j| j.body_a == id.0 || j.body_b == id.0)
            || self
                .manifolds
                .iter()
                .any(|m| !m.is_sensor && (m.body_a == id.0 || m.body_b == id.0))
        {
            return false;
        }
        let b = &mut self.bodies[id.0 as usize];
        b.sleeping = true;
        b.sleep_steps = SLEEP_STEPS;
        b.linear_velocity = Vec3::ZERO;
        b.angular_velocity = Vec3::ZERO;
        b.force = Vec3::ZERO;
        b.torque = Vec3::ZERO;
        if !self
            .sleep_islands
            .iter()
            .any(|members| members.contains(&id.0))
        {
            self.sleep_islands.push(vec![id.0]);
        }
        self.broadphase_dirty = true;
        true
    }

    /// Усыпить весь сформированный динамический остров атомарно.
    /// Возвращает false, если есть работающий мотор/пружина либо
    /// контакт с другим бодрствующим динамическим островом.
    pub fn sleep_island(&mut self, id: BodyId) -> bool {
        let Some(body) = self.body(id) else {
            return false;
        };
        if body.motion_type != MotionType::Dynamic {
            return false;
        }
        let island = body.island;
        let mut members: Vec<u32> = self
            .bodies
            .iter()
            .filter(|b| {
                b.alive
                    && b.motion_type == MotionType::Dynamic
                    && (b.index == id.0 || (island != u32::MAX && b.island == island))
            })
            .map(|b| b.index)
            .collect();
        members.sort_unstable();
        if self.joints.iter().any(|j| {
            (members.binary_search(&j.body_a).is_ok() || members.binary_search(&j.body_b).is_ok())
                && (j.motor.is_some() || j.spring.is_some())
        }) {
            return false;
        }
        // Не создаём частично уснувших связанных островов, если
        // topology устарела после добавления контакта/джойнта.
        if self.joints.iter().any(|j| {
            let a = members.binary_search(&j.body_a).is_ok();
            let b = members.binary_search(&j.body_b).is_ok();
            if a == b {
                return false;
            }
            let other = if a { j.body_b } else { j.body_a };
            self.bodies[other as usize].motion_type == MotionType::Dynamic
        }) {
            return false;
        }
        for &i in &members {
            let b = &mut self.bodies[i as usize];
            b.sleeping = true;
            b.sleep_steps = SLEEP_STEPS;
            b.linear_velocity = Vec3::ZERO;
            b.angular_velocity = Vec3::ZERO;
            b.force = Vec3::ZERO;
            b.torque = Vec3::ZERO;
        }
        self.sleep_islands
            .retain(|group| !group.iter().any(|i| members.binary_search(i).is_ok()));
        self.sleep_islands.push(members);
        self.broadphase_dirty = true;
        true
    }

    /// Разбудить записанный спящий остров целиком, не только тело.
    pub fn wake_island(&mut self, id: BodyId) -> bool {
        if self
            .body(id)
            .is_none_or(|b| b.motion_type != MotionType::Dynamic)
        {
            return false;
        }
        self.wake_island_of(id);
        self.broadphase_dirty = true;
        true
    }

    /// Тело спит (остров уснул). Удалённое/не-существующее — false.
    pub fn is_sleeping(&self, id: BodyId) -> bool {
        self.body(id).map(|b| b.sleeping).unwrap_or(false)
    }

    /// Джойнт между телами. Якоря — в локалях тел, ось — локаль A.
    /// `swing_limit` (рад) — только SwingTwist: конус отклонения от
    /// покоя; twist-диапазон передаётся в `limits`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_joint(
        &mut self,
        a: BodyId,
        b: BodyId,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
        axis_a: Vec3,
        limits: Option<(f32, f32)>,
        swing_limit: Option<f32>,
    ) -> bool {
        if a == b {
            return false;
        }
        let (Some(ba), Some(bb)) = (self.body(a), self.body(b)) else {
            return false;
        };
        // Нулевой угол шарнира — текущая относительная ориентация.
        let q0 = ba.rotation.inverse() * bb.rotation;
        // Дистанционный джойнт без явных пределов держит дистанцию
        // создания (как q0 для углов).
        let d0 = ((bb.position + bb.rotation * anchor_b) - (ba.position + ba.rotation * anchor_a))
            .length();
        self.joints.push(JointData {
            body_a: a.0,
            body_b: b.0,
            kind,
            anchor_a,
            anchor_b,
            axis_a: axis_a.normalize_or_zero(),
            limits,
            swing_limit,
            q0,
            d0,
            acc: [0.0; 6],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        });
        true
    }

    /// Список джойнтов (индексы — порядок создания; для
    /// set_joint_motor/set_joint_spring).
    pub fn joints(&self) -> &[JointData] {
        &self.joints
    }

    /// Установить/снять мотор шарнирного джойнта (В2-6). Установка будит
    /// оба тела: привод должен начать работать немедленно.
    pub fn set_joint_motor(&mut self, index: usize, motor: Option<JointMotor>) -> bool {
        if index >= self.joints.len() {
            return false;
        }
        self.joints[index].motor = motor;
        if motor.is_some() {
            self.wake_island_of(BodyId(self.joints[index].body_a));
            self.wake_island_of(BodyId(self.joints[index].body_b));
        }
        true
    }

    /// Установить/снять угловую пружину джойнта (В2-6).
    pub fn set_joint_spring(&mut self, index: usize, spring: Option<JointSpring>) -> bool {
        if index >= self.joints.len() {
            return false;
        }
        self.joints[index].spring = spring;
        if spring.is_some() {
            self.wake_island_of(BodyId(self.joints[index].body_a));
            self.wake_island_of(BodyId(self.joints[index].body_b));
        }
        true
    }

    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    /// Число потоков исполнения (0/1 — однопоточный дефолт). >1 —
    /// создаётся пул; narrow phase и островной солвер идут параллельно
    /// с бит-в-бит тем же результатом (острова независимы; задачи
    /// пишут в раздельные слоты, слияние последовательное).
    pub fn set_threads(&mut self, threads: usize) {
        // 0/1 — последовательный режим. Не позволяем публичному API
        // создавать тысячи worker threads от ошибочного параметра.
        let threads = threads.min(16);
        if self.threads == threads {
            return;
        }
        self.threads = threads;
        self.pool = if threads > 1 {
            Some(JobPool::new(threads))
        } else {
            None
        };
    }

    /// Текущее число потоков (0 — не задано, однопоточный режим).
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Шаг симуляции. Буфер событий шага (Started/Stopped с импульсом)
    /// доступен через возвращаемый срез до следующего шага/забора.
    pub fn step(&mut self, dt: f32) -> &[ContactEvent] {
        self.step_impl(dt, None)
    }

    /// Шаг с профилированием фаз (В2-12): те же вычисления и события,
    /// плюс тайминги фаз и счётчики нагрузки (`StepStats`). Для бенчей
    /// и диагностики; в горячем игровом цикле — `step` (таймеры не
    /// читаются, счётчики не считаются).
    pub fn step_profile(&mut self, dt: f32) -> StepStats {
        let t0 = std::time::Instant::now();
        let mut s = StepStats::default();
        self.step_impl(dt, Some(&mut s));
        s.total_us = t0.elapsed().as_micros() as f64;
        s
    }

    fn step_impl(&mut self, dt: f32, mut stats: Option<&mut StepStats>) -> &[ContactEvent] {
        self.events.clear();
        let dt = dt.max(1e-6);

        // Frozen-путь: все динамики спят и сцена с прошлого шага не менялась
        // (флаг broadphase_dirty: add/remove body, kinematic-поза). Нечего
        // ни с кем столкнуть, ничего не интегрируется — broad phase, острова,
        // солвер и поз-проход пропускаются целиком; остаётся O(n) обнулений.
        // Пары, висевшие до засыпания, завершаются Stopped (как у Jolt при
        // contact removed на сне).
        let frozen = !self.broadphase_dirty
            && !self
                .bodies
                .iter()
                .any(|b| b.alive && b.motion_type == MotionType::Dynamic && !b.sleeping);
        self.broadphase_dirty = false;
        if frozen {
            if let Some(s) = stats.as_mut() {
                s.frozen = true;
            }
            self.step_counter = self.step_counter.wrapping_add(1);
            self.manifolds.clear();
            for &(a, b) in &self.prev_contacts {
                self.events.push(ContactEvent {
                    body_a: a,
                    body_b: b,
                    kind: ContactEventKind::Stopped,
                    impulse: 0.0,
                    point: Vec3::ZERO,
                });
            }
            self.prev_contacts.clear();
            self.cache.clear();
            for b in self.bodies.iter_mut().filter(|b| b.alive) {
                b.frame_delta = Vec3::ZERO;
                b.frame_rotation_delta = Quat::IDENTITY;
            }
            #[cfg(test)]
            {
                self.debug_contacts = 0;
                self.debug_acc_n = 0.0;
            }
            return &self.events;
        }

        // Снимок поз для frame_delta/frame_rotation_delta (в конце шага).
        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        let snapshot: Vec<(u32, Vec3, Quat)> = self
            .bodies
            .iter()
            .filter(|b| b.alive)
            .map(|b| (b.index, b.position, b.rotation))
            .collect();

        // 1b. Отложенные kinematic-позы применяем ПОСЛЕ снимка:
        // frame_delta = new − old (как set_next_kinematic у rapier).
        // Скорость тела на шаг = дельта/dt: position-based kinematic в
        // rapier так передаёт движение солверу — иначе трение платформы
        // не тащит стоящие на ней тела (носитель «телепортируется»
        // сквозь них, продавливая боковой гранью).
        for body in self.bodies.iter_mut().filter(|b| b.alive) {
            if let Some((pos, rot)) = body.kinematic_target.take() {
                let delta = pos - body.position;
                body.position = pos;
                body.rotation = rot;
                // Скорость — только для контактов шага (inv_mass = 0,
                // импульсы позу тела не меняют; интеграцию kinematic
                // не проходит).
                body.linear_velocity = delta / dt;
                body.update_derived(Vec3::ZERO);
                let leaf = self.leaves[body.index as usize];
                if leaf != u32::MAX {
                    let bounds = body.bounds;
                    self.tree.update(leaf, bounds);
                }
            }
        }

        // 1. Интеграция скоростей (гравитация + внешние силы/моменты канала;
        // демпфирования нет — как в rapier-версии с дефолтными телами).
        // Силы тратятся здесь: шаг применил — канал пуст (apply_force
        // вызывается каждый шаг, импульсы — через apply_impulse).
        for body in self.bodies.iter_mut().filter(|b| b.alive) {
            if body.motion_type == MotionType::Dynamic {
                // Спящие тела не интегрируются: гравитация не копится,
                // поза заморожена до пробуждения.
                if body.sleeping {
                    body.force = Vec3::ZERO;
                    body.torque = Vec3::ZERO;
                    continue;
                }
                body.linear_velocity += (self.gravity + body.force * body.inverse_mass) * dt;
                body.angular_velocity += body.inverse_inertia_world * (body.torque * dt);
            }
            body.force = Vec3::ZERO;
            body.torque = Vec3::ZERO;
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(0, t0.elapsed());
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 2. Предиктивные боксы движения + обновление дерева. Спящие тела
        // не двигаются — боксы и лист дерева не трогаем. Гистерезис CCD —
        // пока скорость на теле: быстрые остаются в CCD-режиме до
        // успокоения (иначе после первого клампа CCD отключался бы
        // посреди пролёта сквозь стену).
        for body in self.bodies.iter_mut().filter(|b| b.alive) {
            if body.sleeping {
                continue;
            }
            if body.motion_type == MotionType::Dynamic {
                crate::ccd::update_ccd_state(body, dt);
            }
            let motion = if body.motion_type == MotionType::Dynamic {
                body.linear_velocity * dt
            } else {
                Vec3::ZERO
            };
            body.update_derived(motion);
            let leaf = self.leaves[body.index as usize];
            if leaf != u32::MAX {
                let bounds = body.bounds;
                self.tree.update(leaf, bounds);
            }
        }

        // 3. Broad phase: пары пересекающихся боксов движения.
        let bounds_list: Vec<(u32, crate::math::Aabb)> = self
            .bodies
            .iter()
            .filter(|b| b.alive)
            .map(|b| (b.index, b.bounds))
            .collect();
        let mut pairs = self.tree.collect_pairs(&bounds_list);
        // Слои коллизий (ПР3): пара с выключенной ячейкой матрицы не
        // проживает — manifold'ов, событий и острова нет. Оба пути
        // narrow phase (serial и parallel) едут по этому вектору пар,
        // поэтому фильтр одноточечный.
        pairs.retain(|&(ia, ib)| {
            let (a, b) = (&self.bodies[ia as usize], &self.bodies[ib as usize]);
            a.layer_mask & (1u16 << b.collision_layer) != 0
        });
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(1, t0.elapsed());
            s.pairs = pairs.len();
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 4. Narrow phase. Пары «спит+спит» пропускаются; обычного контакта
        // нет, а dynamic в CCD-режиме — спекулятивный manifold по касту
        // вдоль траектории (ccd.rs; выпуклая цель, меши — откатом).
        // Параллельный путь (пул): чистая функция пар, чанки пишут в
        // раздельные слоты, слияние по индексу пары — порядок manifold'ов
        // тот же, бит-в-бит.
        self.manifolds.clear();
        const PAR_PAIRS_MIN: usize = 32;
        if let Some(pool) = self.pool.as_ref().filter(|_| pairs.len() >= PAR_PAIRS_MIN) {
            let chunks = (self.threads * 2).min(pairs.len());
            let per = pairs.len().div_ceil(chunks);
            let slots: Vec<std::sync::Mutex<Vec<(usize, ContactManifold)>>> = (0..chunks)
                .map(|_| std::sync::Mutex::new(Vec::new()))
                .collect();
            let bodies = &self.bodies;
            pool.run(chunks, &|c| {
                let lo = c * per;
                let hi = ((c + 1) * per).min(pairs.len());
                let mut out = Vec::new();
                for (i, &(ia, ib)) in pairs.iter().enumerate().take(hi).skip(lo) {
                    if let Some(m) =
                        collide_pair_step(&bodies[ia as usize], &bodies[ib as usize], dt)
                    {
                        out.push((i, m));
                    }
                }
                slots[c].lock().expect("слот narrow").extend(out);
            });
            let mut flat: Vec<(usize, ContactManifold)> = Vec::new();
            for slot in &slots {
                flat.extend(std::mem::take(&mut *slot.lock().expect("слот narrow")));
            }
            flat.sort_by_key(|&(i, _)| i);
            self.manifolds.extend(flat.into_iter().map(|(_, m)| m));
        } else {
            for &(ia, ib) in &pairs {
                let (a, b) = (&self.bodies[ia as usize], &self.bodies[ib as usize]);
                if let Some(m) = collide_pair_step(a, b, dt) {
                    self.manifolds.push(m);
                }
            }
        }
        // В2-13: контактная персистентность. Точки, подтверждённые narrow
        // phase недавно, но не найденные в этом шаге (миграция контакта
        // по стыку соседних тел, микроотрыв качки), живут ещё
        // CONTACT_RETAIN_STEPS шагов: восстанавливаем manifold с нулевой
        // глубиной — гасит сближение и не рвёт warm starting (как
        // удержание точек в ContactConstraintManager Jolt). Спящие пары
        // не трогаем (манифолды спящим не нужны), сенсоры не кэшируются
        // (constraint пустой → в кэш не пишется). Ретенция в общем коде
        // после слияния чанков — оба пути (serial/MT) идентичны,
        // детерминизм сохранён (обход pairs — фиксированный вектор).
        if !self.cache.is_empty() {
            let have: std::collections::HashSet<(u32, u32)> = self
                .manifolds
                .iter()
                .map(|m| (m.body_a, m.body_b))
                .collect();
            for &(ia, ib) in &pairs {
                if have.contains(&(ia, ib)) {
                    continue;
                }
                let (a, b) = (&self.bodies[ia as usize], &self.bodies[ib as usize]);
                if (a.sleeping && b.sleeping) || (a.is_sensor && b.is_sensor) {
                    continue;
                }
                let Some(cached) = self.cache.get(&(ia, ib)) else {
                    continue;
                };
                let points: Vec<crate::narrow::ContactPoint> = cached
                    .iter()
                    .filter(|c| c.age < CONTACT_RETAIN_STEPS)
                    .map(|c| crate::narrow::ContactPoint {
                        point1: c.position,
                        point2: c.position,
                        normal: c.normal,
                        penetration: 0.0,
                        feature: c.feature,
                    })
                    .collect();
                if !points.is_empty() {
                    self.manifolds.push(ContactManifold {
                        body_a: ia,
                        body_b: ib,
                        points,
                        is_sensor: false,
                        retained: true,
                        friction: 0.5 * (a.friction + b.friction),
                        restitution: a.restitution.max(b.restitution),
                    });
                }
            }
        }
        self.manifolds.sort_by_key(|m| (m.body_a, m.body_b));
        let current: Vec<CollisionPair> = self
            .manifolds
            .iter()
            .map(|m| (m.body_a, m.body_b))
            .collect();
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(2, t0.elapsed());
            s.manifolds = self.manifolds.len();
        }

        // 5. События Started/Stopped считаем ПОСЛЕ солва (п.8): Started
        // несёт суммарный нормальный импульс решения (Σ acc_n точек
        // manifold'а). Контакты 1:1 с manifold'ами (prepare_contacts).

        // 6. Острова. Рёбра — manifold'ы, джойнты и история контактных пар
        // (окно CONTACT_HISTORY_WINDOW): короткие margin-разрывы контакта
        // при оседании стопок иначе рвали остров на синглтоны в момент
        // засыпания — ярусы засыпали поодиночке и будились поодиночке.
        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        self.step_counter = self.step_counter.wrapping_add(1);
        self.contact_history
            .retain(|&(_, _, at)| self.step_counter - at <= CONTACT_HISTORY_WINDOW);
        // Сенсорные пары в историю островов не идут: триггер-объём не
        // связывает тела островом и не держит их бодрствующими.
        self.contact_history.extend(
            self.manifolds
                .iter()
                .filter(|m| !m.is_sensor)
                .map(|m| (m.body_a, m.body_b, self.step_counter)),
        );
        let mut edges: Vec<(u32, u32)> = self.joints.iter().map(|j| (j.body_a, j.body_b)).collect();
        edges.extend(self.contact_history.iter().map(|&(a, b, _)| (a, b)));
        let islands = build_islands(&self.bodies, &self.manifolds, &edges);
        // Индексы островов на тела: пробуждение идёт по острову (тела вне
        // шага — u32::MAX, wake обрабатывает отдельно).
        for b in self.bodies.iter_mut().filter(|b| b.alive) {
            b.island = u32::MAX;
        }
        for (k, island) in islands.iter().enumerate() {
            for &i in island {
                self.bodies[i as usize].island = k as u32;
            }
        }

        // 6b. Контакт с «живым» будит спящего: динамик бодрствует или
        // kinematic реально движется в этом шаге (платформа увозит/врезается).
        // Статика и стоящий kinematic НЕ будят — иначе ящик на полу не
        // уснёт никогда (пол «не спит» формально).
        let wakes = |b: &Body| match b.motion_type {
            MotionType::Dynamic => !b.sleeping,
            MotionType::Kinematic => b.linear_velocity.length_squared() > 1e-8,
            MotionType::Static => false,
        };
        let mut to_wake: Vec<u32> = Vec::new();
        for m in &self.manifolds {
            // Сенсор не будит: пролет через триггер не должен разбудить
            // спящее тело (Jolt: sensors don't prevent sleeping).
            if m.is_sensor {
                continue;
            }
            let a = &self.bodies[m.body_a as usize];
            let b = &self.bodies[m.body_b as usize];
            if a.sleeping && wakes(b) {
                to_wake.push(m.body_a);
            } else if b.sleeping && wakes(a) {
                to_wake.push(m.body_b);
            }
        }
        for idx in to_wake {
            self.wake_island_of(BodyId(idx));
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(3, t0.elapsed());
            s.islands = islands.len();
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 7. Подготовка контактов (warm start данные из кэша; dt — для
        // спекулятивных точек CCD: цель-кламп сближения за шаг).
        let mut contacts = prepare_contacts(&self.manifolds, &self.bodies, &self.cache, dt);

        // 7b. Актуаторы джойнтов (В2-6): бюджеты импульса мотора/пружины
        // — на шаг (накопители НЕ реплеятся warm start'ом: импульс
        // целевой-скоростного привода не персистентен, накопление между
        // шагами даёт разгон; кламп ±max_torque·dt — бюджет шага).
        for j in self.joints.iter_mut() {
            j.motor_acc = 0.0;
            j.spring_acc = 0.0;
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(4, t0.elapsed());
            s.contact_points = contacts.iter().map(|c| c.points.len()).sum();
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 8. Солвер по скоростям (острова по очереди). Ограничение
        // решается, если ХОТЯ БЫ ОДНО из тел в острове: статика и
        // kinematic в остров не входят, но контакт динамики со статикой
        // — основной случай (пол!). Пул включён и бодрствующих островов
        // больше одного — параллельный путь (бит-в-бит тот же результат:
        // острова независимы, решаются на пермутированных клонах тел).
        let active_islands = islands
            .iter()
            .filter(|isl| !isl.iter().all(|&i| self.bodies[i as usize].sleeping))
            .count();
        // Меши в мире + быстрые (CCD) тела: при MT-пути их интеграция
        // остаётся последовательной (clamping ходит по дереву/снимкам
        // мешей — не переносится на клоны), поэтому чанки их пропускают.
        let meshes_present = self
            .bodies
            .iter()
            .any(|b| b.alive && matches!(b.shape, Shape::Mesh { .. }));
        let mt_step = self.pool.is_some() && active_islands > 1;
        let ccd_seq: Vec<bool> = self
            .bodies
            .iter()
            .map(|b| {
                meshes_present
                    && b.alive
                    && b.motion_type == MotionType::Dynamic
                    && !b.sleeping
                    && b.ccd_active
            })
            .collect();
        // Индексы constraints по островам строятся ОДИН раз за шаг.
        // Ранее каждый остров выделял bool[bodies.len()] и повторно
        // сканировал все contacts/joints, затем position pass делал
        // тот же полный перебор на каждой итерации.
        let mut island_contacts: Vec<Vec<usize>> = vec![Vec::new(); islands.len()];
        let mut island_joints: Vec<Vec<usize>> = vec![Vec::new(); islands.len()];
        if !mt_step {
            for (i, c) in contacts.iter().enumerate() {
                let a = self.bodies[c.body_a as usize].island;
                let b = self.bodies[c.body_b as usize].island;
                if a != u32::MAX {
                    island_contacts[a as usize].push(i);
                }
                if b != u32::MAX && b != a {
                    island_contacts[b as usize].push(i);
                }
            }
            for (i, j) in self.joints.iter().enumerate() {
                let a = self.bodies[j.body_a as usize].island;
                let b = self.bodies[j.body_b as usize].island;
                if a != u32::MAX {
                    island_joints[a as usize].push(i);
                }
                if b != u32::MAX && b != a {
                    island_joints[b as usize].push(i);
                }
            }
        }
        if mt_step {
            self.solve_islands_parallel(&islands, &mut contacts, &ccd_seq, dt);
        } else {
            for (k, island) in islands.iter().enumerate() {
                if island.iter().all(|&i| self.bodies[i as usize].sleeping) {
                    continue;
                }
                self.solve_island(&mut contacts, &island_contacts[k], &island_joints[k], dt);
            }
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(5, t0.elapsed());
            s.active_islands = active_islands;
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 8c. Сон: счётчики — по пост-солверным скоростям (импульс шага уже
        // учтён), затем засыпание целых островов. Заморозка обнуляет
        // скорости: пробуждение начнётся с чистого листа (как Jolt).
        let lin_sq = SLEEP_LINEAR_VELOCITY * SLEEP_LINEAR_VELOCITY;
        let ang_sq = SLEEP_ANGULAR_VELOCITY * SLEEP_ANGULAR_VELOCITY;
        // Тела джойнтов с активными актуаторами не дают острову заснуть.
        let mut actuator_body: Vec<bool> = vec![false; self.bodies.len()];
        for j in &self.joints {
            if j.motor.is_some() || j.spring.is_some() {
                actuator_body[j.body_a as usize] = true;
                actuator_body[j.body_b as usize] = true;
            }
        }
        for b in self
            .bodies
            .iter_mut()
            .filter(|b| b.alive && b.motion_type == MotionType::Dynamic && !b.sleeping)
        {
            let quiet = b.linear_velocity.length_squared() < lin_sq
                && b.angular_velocity.length_squared() < ang_sq;
            b.sleep_steps = if quiet {
                b.sleep_steps.saturating_add(1)
            } else {
                0
            };
        }
        for island in &islands {
            let any_awake = island.iter().any(|&i| !self.bodies[i as usize].sleeping);
            // Актуатор держит остров бодрствующим (иначе привод двери
            // «замерзал» бы через SLEEP_STEPS шагов).
            let has_actuator = island
                .iter()
                .any(|&i| actuator_body.get(i as usize).copied().unwrap_or(false));
            let all_ready = island
                .iter()
                .all(|&i| self.bodies[i as usize].sleep_steps >= SLEEP_STEPS);
            if any_awake && all_ready && !has_actuator {
                for &i in island {
                    let b = &mut self.bodies[i as usize];
                    b.sleeping = true;
                    b.sleep_steps = SLEEP_STEPS;
                    b.linear_velocity = Vec3::ZERO;
                    b.angular_velocity = Vec3::ZERO;
                    b.force = Vec3::ZERO;
                    b.torque = Vec3::ZERO;
                }
                // Состав запоминаем: пока остров спит, контактов у него
                // нет и build_islands его не восстановит — будка идёт
                // по записи (Jolt: island sleep state персистентен).
                self.sleep_islands.push(island.clone());
            }
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(6, t0.elapsed());
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 8b. События контактов: Started (пары новые относительно прошлого
        // шага) с импульсом решения, Stopped (исчезнувшие). Детерминизм:
        // обход manifold'ов отсортирован, prev_contacts — тоже.
        for (i, m) in self.manifolds.iter().enumerate() {
            let pair = (m.body_a, m.body_b);
            if !self.prev_contacts.contains(&pair) {
                let c = &contacts[i];
                let impulse: f32 = c.points.iter().map(|p| p.acc_n).sum();
                let point = if c.points.is_empty() {
                    Vec3::ZERO
                } else {
                    c.points.iter().map(|p| p.position).sum::<Vec3>() / c.points.len() as f32
                };
                self.events.push(ContactEvent {
                    body_a: pair.0,
                    body_b: pair.1,
                    kind: ContactEventKind::Started,
                    impulse,
                    point,
                });
            }
        }
        for &pair in &self.prev_contacts {
            if !current.contains(&pair) {
                self.events.push(ContactEvent {
                    body_a: pair.0,
                    body_b: pair.1,
                    kind: ContactEventKind::Stopped,
                    impulse: 0.0,
                    point: Vec3::ZERO,
                });
            }
        }
        self.prev_contacts = current;
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(7, t0.elapsed());
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 9. Интеграция поз (динамика; спящие заморожены). Быстрые тела
        // против меш-целей идут субшаговым откатом (CCD clamping, ccd.rs) —
        // спекулятивные контакты меши не покрывают. Снимки мешей — до
        // мутабельного прохода (форма клонируется через Arc — дёшево).
        let meshes: Vec<crate::ccd::MeshRef> = self
            .bodies
            .iter()
            .filter(|b| b.alive && matches!(b.shape, Shape::Mesh { .. }))
            .map(|b| crate::ccd::MeshRef {
                shape: b.shape.clone(),
                pos: b.position,
                rot: b.rotation,
                index: b.index,
                friction: b.friction,
            })
            .collect();
        for body in self.bodies.iter_mut().filter(|b| b.alive) {
            if body.motion_type == MotionType::Dynamic && !body.sleeping {
                // MT-путь: всё, кроме CCD-последовательных тел, уже
                // проинтегрировано в чанках (вместе с поз-проходом).
                if mt_step && !ccd_seq[body.index as usize] {
                    continue;
                }
                if !meshes.is_empty() && crate::ccd::needs_ccd(body, dt) {
                    crate::ccd::integrate_with_mesh_clamp(body, dt, &self.tree, &meshes);
                } else {
                    body.integrate_pose(dt);
                }
            }
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(8, t0.elapsed());
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 10. Позиционный проход по островам (тела уже на новых позах).
        // MT-путь сделал его в чанках (после интеграции каждого острова —
        // перестановка законна: шаги независимы по островам).
        if !mt_step {
            for (k, island) in islands.iter().enumerate() {
                if island.iter().all(|&i| self.bodies[i as usize].sleeping) {
                    continue;
                }
                let joints: Vec<&JointData> =
                    island_joints[k].iter().map(|&i| &self.joints[i]).collect();
                for _ in 0..POSITION_ITERATIONS {
                    for &ci in &island_contacts[k] {
                        solve_position_contacts(&mut self.bodies, &mut contacts[ci]);
                    }
                    solve_position_joints(&mut self.bodies, &joints);
                }
            }
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(9, t0.elapsed());
        }

        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        // 11. Финал: frame_delta, кэш warm starting, derived.
        #[cfg(test)]
        {
            self.debug_contacts = contacts.len();
            self.debug_acc_n = contacts
                .iter()
                .flat_map(|c| c.points.iter())
                .map(|p| p.acc_n)
                .sum();
        }
        for (i, old_pos, old_rot) in snapshot {
            let body = &mut self.bodies[i as usize];
            if body.alive {
                body.frame_delta = body.position - old_pos;
                body.frame_rotation_delta = (body.rotation * old_rot.inverse()).normalize();
            }
        }
        // Кэш warm starting с контактной персистентностью (В2-13): точки
        // решённых контактов — свежие (age 0, глубина из решения);
        // записи пар без контакта в этом шаге стареют (age+1, глубина
        // обнуляется — иначе «вечная глубина» держала бы тела) и живут,
        // пока age ≤ CONTACT_RETAIN_STEPS. Пустые (сенсорные) не пишем.
        let mut next: HashMap<(u32, u32), Vec<CachedContactPoint>> =
            HashMap::with_capacity(self.cache.len());
        for c in &contacts {
            // Retained не пишем: иначе точка самоподдерживается через
            // солвер бессрочно (зомби-контакт), а её накопленный импульс
            // взрывает сцены с джойнтами (регрессия В2-13 в ragdoll_row).
            if c.points.is_empty() || c.retained {
                continue;
            }
            let pts: Vec<CachedContactPoint> = c
                .points
                .iter()
                .map(|p| CachedContactPoint {
                    position: p.position,
                    normal: p.normal,
                    acc_n: p.acc_n,
                    acc_t1: p.acc_t1,
                    acc_t2: p.acc_t2,
                    feature: p.feature,
                    age: 0,
                    penetration: p.penetration.max(0.0),
                })
                .collect();
            next.insert((c.body_a, c.body_b), pts);
        }
        for (key, pts) in std::mem::take(&mut self.cache) {
            if next.contains_key(&key) {
                continue;
            }
            let aged: Vec<CachedContactPoint> = pts
                .into_iter()
                .filter_map(|mut p| {
                    if p.age >= CONTACT_RETAIN_STEPS {
                        None
                    } else {
                        p.age += 1;
                        p.penetration = 0.0;
                        Some(p)
                    }
                })
                .collect();
            if !aged.is_empty() {
                next.insert(key, aged);
            }
        }
        self.cache = next;
        for body in self.bodies.iter_mut().filter(|b| b.alive) {
            body.update_derived(Vec3::ZERO);
        }
        if let Some(s) = stats.as_mut() {
            s.events = self.events.len();
            s.active_bodies = self
                .bodies
                .iter()
                .filter(|b| b.alive && b.motion_type == MotionType::Dynamic && !b.sleeping)
                .count();
        }
        if let (Some(t0), Some(s)) = (t0, stats.as_mut()) {
            s.set_phase(10, t0.elapsed());
        }

        &self.events
    }

    /// Снимок состояния мира для сверки прогонов (В2-12): FNV-1a по
    /// живым телам в индексном порядке (поза, ориентация, скорости,
    /// флаг сна) + шаговый счётчик. Детерминирован бит-в-бит на одной
    /// платформе/компиляторе (уровень гарантии ядра) — реплей сверяет
    /// хэши покадрово и локализует первый расходящийся шаг.
    pub fn state_hash(&self) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut h = FNV_OFFSET;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u64;
                h = h.wrapping_mul(FNV_PRIME);
            }
        };
        for b in &self.bodies {
            if !b.alive {
                continue;
            }
            eat(&b.index.to_le_bytes());
            eat(&(b.motion_type as u32).to_le_bytes());
            for v in b.position.to_array() {
                eat(&v.to_bits().to_le_bytes());
            }
            for v in b.rotation.to_array() {
                eat(&v.to_bits().to_le_bytes());
            }
            for v in b.linear_velocity.to_array() {
                eat(&v.to_bits().to_le_bytes());
            }
            for v in b.angular_velocity.to_array() {
                eat(&v.to_bits().to_le_bytes());
            }
            // Preserve legacy hashes for unconfigured bodies while including
            // real mass-property edits in new snapshots and replay checks.
            if b.center_of_mass_offset != Vec3::ZERO || b.inertia_scale != Vec3::ONE {
                eat(b"COMI");
                for v in b.center_of_mass_offset.to_array() {
                    eat(&v.to_bits().to_le_bytes());
                }
                for v in b.inertia_scale.to_array() {
                    eat(&v.to_bits().to_le_bytes());
                }
            }
            if b.velocity_iteration_cap != 0 {
                eat(b"VLOD");
                eat(&[b.velocity_iteration_cap]);
            }
            eat(&[b.sleeping as u8]);
        }
        eat(&self.step_counter.to_le_bytes());
        h
    }

    /// Решение острова по скоростям: warm start + итерации.
    fn contact_iteration_cap(bodies: &[Body], c: &ContactConstraint) -> usize {
        let a = &bodies[c.body_a as usize];
        let b = &bodies[c.body_b as usize];
        let dynamic = match (a.motion_type, b.motion_type) {
            (MotionType::Dynamic, MotionType::Static) => a,
            (MotionType::Static, MotionType::Dynamic) => b,
            _ => return VELOCITY_ITERATIONS,
        };
        if dynamic.ccd_active || dynamic.velocity_iteration_cap == 0 {
            VELOCITY_ITERATIONS
        } else {
            usize::from(dynamic.velocity_iteration_cap).clamp(4, VELOCITY_ITERATIONS)
        }
    }
    fn solve_island(
        &mut self,
        contacts: &mut [ContactConstraint],
        contact_idx: &[usize],
        joint_idx: &[usize],
        dt: f32,
    ) {
        // Warm start без Vec на каждый contact: входные данные лежат
        // в &contacts, скорости меняются в отдельном срезе bodies.
        for &ci in contact_idx {
            let c = &contacts[ci];
            for p in &c.points {
                let t2 = p.normal.cross(p.t1).normalize_or_zero();
                let (a, b) = two_mut(&mut self.bodies, c.body_a, c.body_b);
                apply_impulse(a, -(p.normal * p.acc_n), p.r_a);
                apply_impulse(b, p.normal * p.acc_n, p.r_b);
                let jt = p.t1 * p.acc_t1 + t2 * p.acc_t2;
                apply_impulse(a, -jt, p.r_a);
                apply_impulse(b, jt, p.r_b);
            }
        }
        for &ji in joint_idx {
            let j = &self.joints[ji];
            Self::apply_joint_warm_start(&mut self.bodies, j);
        }
        // Итерации.
        let iterations = if joint_idx.is_empty() {
            contact_idx
                .iter()
                .map(|&ci| Self::contact_iteration_cap(&self.bodies, &contacts[ci]))
                .max()
                .unwrap_or(VELOCITY_ITERATIONS)
        } else {
            VELOCITY_ITERATIONS
        };
        for _ in 0..iterations {
            for &ci in contact_idx {
                Self::solve_contact_channels(&mut self.bodies, &mut contacts[ci]);
            }
            for &ji in joint_idx {
                Self::solve_joint_channels(&mut self.bodies, &mut self.joints[ji], dt);
            }
        }
    }

    /// Решение острова на локальном срезе тел (параллельный путь,
    /// В2-4): те же операции в том же порядке, что solve_island —
    /// результат бит-в-бит совпадает с однопоточным.
    fn solve_island_local(
        bodies: &mut [Body],
        contacts: &mut [ContactConstraint],
        joints: &mut [JointData],
        dt: f32,
    ) {
        // Тот же порядок импульсов, что и последовательный солвер;
        // heap allocation для временных копий контактных точек не нужен.
        for c in contacts.iter() {
            for p in &c.points {
                let t2 = p.normal.cross(p.t1).normalize_or_zero();
                let (a, b) = two_mut(bodies, c.body_a, c.body_b);
                apply_impulse(a, -(p.normal * p.acc_n), p.r_a);
                apply_impulse(b, p.normal * p.acc_n, p.r_b);
                let jt = p.t1 * p.acc_t1 + t2 * p.acc_t2;
                apply_impulse(a, -jt, p.r_a);
                apply_impulse(b, jt, p.r_b);
            }
        }
        for j in joints.iter() {
            Self::apply_joint_warm_start(bodies, j);
        }
        let iterations = if joints.is_empty() {
            contacts
                .iter()
                .map(|c| Self::contact_iteration_cap(bodies, c))
                .max()
                .unwrap_or(VELOCITY_ITERATIONS)
        } else {
            VELOCITY_ITERATIONS
        };
        for _ in 0..iterations {
            for c in contacts.iter_mut() {
                Self::solve_contact_channels(bodies, c);
            }
            for j in joints.iter_mut() {
                Self::solve_joint_channels(bodies, j, dt);
            }
        }
    }

    /// Параллельное решение островов (В2-4). Участники островов (их
    /// динамики + статика/kinematic из контактов и джойнтов) клонируются
    /// в пермутированный массив — диапазоны островов непересекающиеся,
    /// чанки решаются пулом на своих срезах, скорости и аккумуляторы
    /// пишутся обратно. Детерминизм не меняется: остров независим, те же
    /// операции в том же порядке, что и в однопоточном solve_island.
    fn solve_islands_parallel(
        &mut self,
        islands: &[Vec<u32>],
        contacts: &mut [ContactConstraint],
        ccd_seq: &[bool],
        dt: f32,
    ) {
        struct LocalWork {
            range: (usize, usize), // в координатах чанка
            contacts: Vec<ContactConstraint>,
            contact_globals: Vec<usize>,
            joints: Vec<JointData>,
            joint_globals: Vec<usize>,
        }
        struct Chunk {
            permuted: Vec<Body>,
            order: Vec<u32>, // локальный индекс -> глобальный
            works: Vec<LocalWork>,
            /// Локальные индексы тел, чья интеграция остаётся на
            /// последовательный путь (CCD против мешей).
            skip_integrate: Vec<u32>,
        }
        let n = self.bodies.len();
        let awake = |isl: &Vec<u32>| isl.iter().any(|&i| !self.bodies[i as usize].sleeping);

        // Владелец ограничения — остров динамической стороны.
        let mut island_of = vec![u32::MAX; n];
        for (k, isl) in islands.iter().enumerate() {
            if !awake(isl) {
                continue;
            }
            for &i in isl {
                island_of[i as usize] = k as u32;
            }
        }
        let owner = |a: u32, b: u32| {
            let oa = island_of[a as usize];
            if oa != u32::MAX {
                oa
            } else {
                island_of[b as usize]
            }
        };
        let contact_owner: Vec<u32> = contacts.iter().map(|c| owner(c.body_a, c.body_b)).collect();
        let joint_owner: Vec<u32> = self
            .joints
            .iter()
            .map(|j| owner(j.body_a, j.body_b))
            .collect();

        // Активные острова: участники (канонический порядок — по
        // возрастанию глобального индекса), диапазоны в общем order.
        let active: Vec<usize> = (0..islands.len()).filter(|&k| awake(&islands[k])).collect();
        let mut order: Vec<u32> = Vec::new();
        let mut rank = vec![u32::MAX; n];
        let mut works: Vec<LocalWork> = Vec::with_capacity(active.len());
        for &k in &active {
            let mut participants: Vec<u32> = islands[k].clone();
            for (ci, &o) in contact_owner.iter().enumerate() {
                if o as usize == k {
                    participants.push(contacts[ci].body_a);
                    participants.push(contacts[ci].body_b);
                }
            }
            for (ji, &o) in joint_owner.iter().enumerate() {
                if o as usize == k {
                    participants.push(self.joints[ji].body_a);
                    participants.push(self.joints[ji].body_b);
                }
            }
            participants.sort_unstable();
            participants.dedup();
            let start = order.len();
            for (li, &p) in participants.iter().enumerate() {
                rank[p as usize] = (start + li) as u32;
            }
            order.extend_from_slice(&participants);
            let remap = |g: u32| rank[g as usize];
            let c_glbs: Vec<usize> = (0..contacts.len())
                .filter(|&ci| contact_owner[ci] as usize == k)
                .collect();
            let c_loc: Vec<ContactConstraint> = c_glbs
                .iter()
                .map(|&ci| {
                    let mut c = contacts[ci].clone();
                    c.body_a = remap(c.body_a);
                    c.body_b = remap(c.body_b);
                    c
                })
                .collect();
            let j_glbs: Vec<usize> = (0..self.joints.len())
                .filter(|&ji| joint_owner[ji] as usize == k)
                .collect();
            let j_loc: Vec<JointData> = j_glbs
                .iter()
                .map(|&ji| {
                    let mut j = self.joints[ji].clone();
                    j.body_a = remap(j.body_a);
                    j.body_b = remap(j.body_b);
                    j
                })
                .collect();
            works.push(LocalWork {
                range: (start, order.len()),
                contacts: c_loc,
                contact_globals: c_glbs,
                joints: j_loc,
                joint_globals: j_glbs,
            });
        }

        // Отладка remap: все локальные индексы внутри диапазона острова.
        for w in &works {
            for c in &w.contacts {
                assert!(
                    c.body_a >= w.range.0 as u32
                        && c.body_a < w.range.1 as u32
                        && c.body_b >= w.range.0 as u32
                        && c.body_b < w.range.1 as u32,
                    "ремап контакта вне острова: a={} b={} range={:?}",
                    c.body_a,
                    c.body_b,
                    w.range
                );
            }
            for j in &w.joints {
                assert!(
                    j.body_a >= w.range.0 as u32
                        && j.body_a < w.range.1 as u32
                        && j.body_b >= w.range.0 as u32
                        && j.body_b < w.range.1 as u32,
                    "ремап джойнта вне острова: a={} b={} range={:?}",
                    j.body_a,
                    j.body_b,
                    w.range
                );
            }
        }

        // Пермутация тел и разбиение на чанки (острова чанку идут
        // подряд — участники чанка непрерывны в order).
        let permuted: Vec<Body> = order
            .iter()
            .map(|&g| self.bodies[g as usize].clone())
            .collect();
        let threads = self.threads.max(2);
        let nchunks = (threads * 2).min(active.len()).max(1);
        let per = active.len().div_ceil(nchunks);
        let mut works: std::vec::IntoIter<LocalWork> = works.into_iter();
        let mut chunks: Vec<Chunk> = Vec::new();
        for c in 0..nchunks {
            let lo = c * per;
            let hi = ((c + 1) * per).min(active.len());
            if lo >= hi {
                continue;
            }
            let count = hi - lo;
            let works_chunk: Vec<LocalWork> = works.by_ref().take(count).collect();
            // Индексы контактов/джойнтов — в координатах ГЛОБАЛЬНОГО
            // order; участники чанка — его непрерывный срез [pos_lo, pos_hi),
            // поэтому индексы островов чанка адресуются внутри среза как
            // (global − pos_lo): сдвигаем И ДИАПАЗОНЫ, И ИНДЕКСЫ.
            let pos_lo = works_chunk.first().map(|w| w.range.0).unwrap_or(0);
            let pos_hi = works_chunk.last().map(|w| w.range.1).unwrap_or(pos_lo);
            let mut works_chunk: Vec<LocalWork> = works_chunk
                .into_iter()
                .map(|mut w| {
                    w.range.0 -= pos_lo;
                    w.range.1 -= pos_lo;
                    for c in &mut w.contacts {
                        c.body_a -= pos_lo as u32;
                        c.body_b -= pos_lo as u32;
                    }
                    for j in &mut w.joints {
                        j.body_a -= pos_lo as u32;
                        j.body_b -= pos_lo as u32;
                    }
                    w
                })
                .collect();
            chunks.push(Chunk {
                permuted: permuted[pos_lo..pos_hi].to_vec(),
                order: order[pos_lo..pos_hi].to_vec(),
                skip_integrate: order[pos_lo..pos_hi]
                    .iter()
                    .enumerate()
                    .filter(|(_, &g)| ccd_seq[g as usize])
                    .map(|(li, _)| li as u32)
                    .collect(),
                works: std::mem::take(&mut works_chunk),
            });
        }

        // Параллельное решение чанков (данные по значению; поля Chunk
        // непересекающиеся — disjoint borrows внутри замыкания). Каждый
        // остров чанка решается на срезе своего диапазона.
        let results = self
            .pool
            .as_ref()
            .expect("параллельный путь — пул есть")
            .run_collect(chunks, &|mut chunk: Chunk| {
                // Индексы работ — в координатах ЧАНКА (сдвинуты на pos_lo);
                // острова чанка решаются последовательно на общем срезе —
                // их тела непересекающиеся. Порядок (solve → integrate →
                // поз-проход) поостровной; относительно однопоточного
                // (solve* → integrate* → поз-проход*) перестановка —
                // операции независимы по островам, бит-в-бит тот же
                // результат.
                let bodies = &mut chunk.permuted;
                for wi in 0..chunk.works.len() {
                    let (lo, hi) = chunk.works[wi].range;
                    let work = &mut chunk.works[wi];
                    Self::solve_island_local(bodies, &mut work.contacts, &mut work.joints, dt);
                    for (li, b) in bodies.iter_mut().enumerate().take(hi).skip(lo) {
                        if chunk.skip_integrate.contains(&(li as u32)) {
                            continue;
                        }
                        if b.motion_type == MotionType::Dynamic && !b.sleeping {
                            b.integrate_pose(dt);
                        }
                    }
                    let joint_refs: Vec<&JointData> = work.joints.iter().collect();
                    for _ in 0..POSITION_ITERATIONS {
                        for c in work.contacts.iter_mut() {
                            solve_position_contacts(bodies, c);
                        }
                        solve_position_joints(bodies, &joint_refs);
                    }
                }
                chunk
            });

        // Обратная запись: позы и скорости динамиков (интеграция и
        // поз-проход прошли на клонах), аккумуляторы контактов (для
        // кэша warm starting) и джойнтов.
        for chunk in results {
            for (li, &g) in chunk.order.iter().enumerate() {
                let slot = &mut self.bodies[g as usize];
                if slot.motion_type == MotionType::Dynamic {
                    slot.position = chunk.permuted[li].position;
                    slot.rotation = chunk.permuted[li].rotation;
                    slot.linear_velocity = chunk.permuted[li].linear_velocity;
                    slot.angular_velocity = chunk.permuted[li].angular_velocity;
                }
            }
            for work in chunk.works {
                // Только аккумуляторы — в оригинальные контракты (у клонов
                // body_a/body_b ремаплены в локальные индексы чанка: их
                // нельзя возвращать в мир, поз-проход читал бы чужие тела).
                for (li, &g) in work.contact_globals.iter().enumerate() {
                    let src = &work.contacts[li];
                    let dst = &mut contacts[g];
                    for (pi, sp) in src.points.iter().enumerate() {
                        dst.points[pi].acc_n = sp.acc_n;
                        dst.points[pi].acc_t1 = sp.acc_t1;
                        dst.points[pi].acc_t2 = sp.acc_t2;
                    }
                }
                for (li, &g) in work.joint_globals.iter().enumerate() {
                    self.joints[g].acc = work.joints[li].acc;
                }
            }
        }
    }

    /// Контакт: нормальный канал + два касательных (одна точка).
    pub(crate) fn solve_contact_channels(bodies: &mut [Body], c: &mut ContactConstraint) {
        for pi in 0..c.points.len() {
            let (ba, bb) = (c.body_a, c.body_b);
            let (r_a, r_b, n, t1, k_n, friction, target) = {
                let p = &c.points[pi];
                (
                    p.r_a,
                    p.r_b,
                    p.normal,
                    p.t1,
                    p.k_n,
                    c.friction,
                    p.restitution_target,
                )
            };
            let (a, b) = two_mut(bodies, ba, bb);
            let vn = rel_vel(a, b, r_a, r_b).dot(n);
            // Сближение ⇔ vn > 0 (нормаль «из A в B»): импульс ведёт
            // vn к target (0 в покое, −restitution·vn при отскоке).
            let dl = (vn - target) / k_n;
            let acc0 = c.points[pi].acc_n;
            let acc_new = (acc0 + dl).max(0.0);
            let lam = acc_new - acc0;
            c.points[pi].acc_n = acc_new;
            if lam != 0.0 {
                let jn = n * lam;
                apply_impulse(a, -jn, r_a);
                apply_impulse(b, jn, r_b);
            }
            let max_t = friction * c.points[pi].acc_n;
            let t2 = n.cross(t1).normalize_or_zero();
            // Трение: тот же паттерн импульса, что у нормали (−t·λ на A,
            // +t·λ на B) даёт Δvt = −λ·k — значит λ = +vt/k (инверсия
            // противоположна нормальному каналу!).
            for (t, k, is_t1) in [
                (t1, c.points[pi].k_t1, true),
                (t2, c.points[pi].k_t2, false),
            ] {
                let vt = rel_vel(a, b, r_a, r_b).dot(t);
                let acc0 = if is_t1 {
                    c.points[pi].acc_t1
                } else {
                    c.points[pi].acc_t2
                };
                let acc_new = (acc0 + vt / k).clamp(-max_t, max_t);
                let lam = acc_new - acc0;
                if is_t1 {
                    c.points[pi].acc_t1 = acc_new;
                } else {
                    c.points[pi].acc_t2 = acc_new;
                }
                if lam != 0.0 {
                    let jt = t * lam;
                    apply_impulse(a, -jt, r_a);
                    apply_impulse(b, jt, r_b);
                }
            }
        }
    }

    /// Джойнт: каналы по скоростям + twist-канал (мотор или лимиты
    /// Revolute) + мягкий пружинный канал к q0 (В2-6). dt нужен
    /// пружине (CFM-демпфирование) и мотору (кламп max_torque·dt).
    /// Warm start джойнта (В2-14): накопленные импульсы применяются ПО
    /// НАПРАВЛЕНИЯМ КАНАЛОВ (joint_channels) — не как мировые
    /// компоненты XYZ: у Slider каналы вдоль tangent-осей и оси
    /// скольжения, у Distance — вдоль текущей нормали «из A в B» (как
    /// в solve; без предиктива — скорости ещё не сдвинуты гравитацией
    /// этого шага). Мировая интерпретация acc[0..3] рассинхронилась с
    /// каналами и давала лавину накопителя (находка
    /// debug_distance_blowup: acc ~ −1e17 при покое).
    fn apply_joint_warm_start(bodies: &mut [Body], j: &JointData) {
        let (ba, bb) = (j.body_a, j.body_b);
        let (r_a, r_b) = {
            let a = &bodies[ba as usize];
            let b = &bodies[bb as usize];
            (a.rotation * j.anchor_a, b.rotation * j.anchor_b)
        };
        let axis_world = if j.kind == JointKind::Distance {
            let a = &bodies[ba as usize];
            let b = &bodies[bb as usize];
            ((b.position + r_b) - (a.position + r_a)).normalize_or_zero()
        } else {
            let a = &bodies[ba as usize];
            (a.rotation * j.axis_a).normalize_or_zero()
        };
        let channels = joint_channels(j.kind, axis_world);
        for (dir, is_linear, idx) in channels {
            let lam = j.acc[idx];
            if lam == 0.0 {
                continue;
            }
            let (a, b) = two_mut(bodies, ba, bb);
            if is_linear {
                apply_impulse(a, -dir * lam, r_a);
                apply_impulse(b, dir * lam, r_b);
            } else {
                apply_angular(a, -dir * lam);
                apply_angular(b, dir * lam);
            }
        }
        // Каналы, живущие вне joint_channels (решаются отдельными
        // блоками solve, но тёплый старт обязан применить их накопленный
        // импульс — как делал прежний мировой warm start):
        // Revolute — twist-лимит (acc[5]), Slider — ход (acc[2]).
        let extra: Option<(Vec3, bool, f32)> = match j.kind {
            JointKind::Revolute => Some((axis_world, false, j.acc[5])),
            JointKind::Slider => Some((axis_world, true, j.acc[2])),
            _ => None,
        };
        if let Some((dir, is_linear, lam)) = extra {
            if lam != 0.0 {
                let (a, b) = two_mut(bodies, ba, bb);
                if is_linear {
                    apply_impulse(a, -dir * lam, r_a);
                    apply_impulse(b, dir * lam, r_b);
                } else {
                    apply_angular(a, -dir * lam);
                    apply_angular(b, dir * lam);
                }
            }
        }
        // SwingTwist: twist-лимит (acc[3]) вдоль оси кости + swing-конус
        // (acc[4]) вдоль текущей swing-оси — оба из текущей позы, зеркалят
        // solve_joint_channels.
        if j.kind == JointKind::SwingTwist {
            let s_axis = {
                let a = &bodies[ba as usize];
                let b = &bodies[bb as usize];
                let q_delta = (a.rotation.inverse() * b.rotation) * j.q0.inverse();
                let (_, _, axis_s) = swing_twist_decompose(q_delta, j.axis_a);
                a.rotation * axis_s
            };
            for (dir, lam) in [(axis_world, j.acc[3]), (s_axis, j.acc[4])] {
                if lam != 0.0 {
                    let (a, b) = two_mut(bodies, ba, bb);
                    apply_angular(a, -dir * lam);
                    apply_angular(b, dir * lam);
                }
            }
        }
    }

    pub(crate) fn solve_joint_channels(bodies: &mut [Body], j: &mut JointData, dt: f32) {
        let (ba, bb) = (j.body_a, j.body_b);
        let (r_a, r_b) = {
            let a = &bodies[ba as usize];
            let b = &bodies[bb as usize];
            (a.rotation * j.anchor_a, b.rotation * j.anchor_b)
        };
        // В2-14: Distance решается вдоль нормали «из A в B» между
        // якорями; axis_a для него не используется. Нормаль —
        // ПРЕДИКТИВНАЯ (на конец шага): при быстром качании нормаль
        // вращается (dθ = v·dt/r), и импульс вдоль нормали НАЧАЛА
        // шага получает тангенциальную составляющую ∝ λ·dθ — при
        // центростремительном λ ~ m·v²·dt/r это положительная
        // обратная связь (накачка энергии, взрыв скорости за ~20 шагов
        // при v=4 м/с — найдено трассировкой debug_distance_blowup).
        let axis_world = if j.kind == JointKind::Distance {
            let a = &bodies[ba as usize];
            let b = &bodies[bb as usize];
            let base = (b.position + r_b) - (a.position + r_a);
            let d = base.length();
            // Предиктив ограничен половиной расстояния: при большой
            // (в т.ч. тёплой от warm start) радиальной скорости точка
            // за шаг перескакивает через якорь, нормаль разворачивается
            // и накопитель удваивается каждый шаг (лавина acc ~ 1e17
            // в покое — находка debug_distance_blowup).
            let off_b = (b.linear_velocity * dt).clamp_length_max(0.5 * d.max(1e-6));
            let off_a = (a.linear_velocity * dt).clamp_length_max(0.5 * d.max(1e-6));
            (base + off_b - off_a).normalize_or_zero()
        } else {
            let a = &bodies[ba as usize];
            (a.rotation * j.axis_a).normalize_or_zero()
        };
        for (dir, is_linear, idx) in joint_channels(j.kind, axis_world) {
            let (a, b) = two_mut(bodies, ba, bb);
            // ЭКСПЕРИМЕНТ: трассировка первых шагов маятника.
            if RuntimeKey::JoltTrace.enabled() && idx < 3 {
                eprintln!(
                    "  ch{idx} lin={is_linear} dir={dir:?} cdot_in={:?} acc0={} | va={:?} wa={:?} vb={:?} wb={:?} ra={:?} rb={:?}",
                    if is_linear {
                        rel_vel(a, b, r_a, r_b).dot(dir)
                    } else {
                        (a.angular_velocity - b.angular_velocity).dot(dir)
                    },
                    j.acc[idx],
                    a.linear_velocity, a.angular_velocity,
                    b.linear_velocity, b.angular_velocity, r_a, r_b
                );
            }
            // Эффективная масса канала: для линейного — полная формула
            // с плечами; для углового — только тензоры инерции
            // (k = dir·(I_a⁻¹+I_b⁻¹)·dir), иначе переоценка в разы
            // расходит Гаусса-Зейделя.
            let k = if is_linear {
                let inv_ma = if a.motion_type == MotionType::Dynamic {
                    a.inverse_mass
                } else {
                    0.0
                };
                let inv_mb = if b.motion_type == MotionType::Dynamic {
                    b.inverse_mass
                } else {
                    0.0
                };
                eff_mass(
                    dir,
                    r_a,
                    r_b,
                    inv_ma,
                    inv_mb,
                    &a.inverse_inertia_world,
                    &b.inverse_inertia_world,
                )
                .max(1e-6)
            } else {
                ((a.inverse_inertia_world * dir).dot(dir)
                    + (b.inverse_inertia_world * dir).dot(dir))
                .max(1e-6)
            };
            let cdot = if is_linear {
                rel_vel(a, b, r_a, r_b).dot(dir)
            } else {
                (a.angular_velocity - b.angular_velocity).dot(dir)
            };
            let acc0 = j.acc[idx];
            let acc = acc0 + cdot / k;
            j.acc[idx] = acc;
            let lam = acc - acc0;
            if lam != 0.0 {
                if is_linear {
                    apply_impulse(a, -dir * lam, r_a);
                    apply_impulse(b, dir * lam, r_b);
                } else {
                    apply_angular(a, -dir * lam);
                    apply_angular(b, dir * lam);
                }
            }
        }
        // Лимиты хода Slider (В2-14): неравенство по метрам вдоль оси
        // (acc[2]). Знаки зеркальны revolute-twist: ход x = (wb−wa)·axis
        // измерен «из B в A», поэтому перегиб вверх тянет λ ≤ 0 (в twist
        // θ измерен «из A в B» — перегиб тянет λ ≥ 0). Односторонний
        // кламп — по стороне возврата, как у twist (находка В2-12:
        // инверсия знака разгоняет относительное движение).
        if j.kind == JointKind::Slider {
            if let Some((min, max)) = j.limits {
                let (x, cdot, k) = {
                    let a = &bodies[ba as usize];
                    let b = &bodies[bb as usize];
                    let off = (b.position + r_b) - (a.position + r_a);
                    let inv_ma = if a.motion_type == MotionType::Dynamic {
                        a.inverse_mass
                    } else {
                        0.0
                    };
                    let inv_mb = if b.motion_type == MotionType::Dynamic {
                        b.inverse_mass
                    } else {
                        0.0
                    };
                    let k_lin = eff_mass(
                        axis_world,
                        r_a,
                        r_b,
                        inv_ma,
                        inv_mb,
                        &a.inverse_inertia_world,
                        &b.inverse_inertia_world,
                    )
                    .max(1e-6);
                    (
                        off.dot(axis_world),
                        rel_vel(a, b, r_a, r_b).dot(axis_world),
                        k_lin,
                    )
                };
                let rate = 2.0;
                let acc0 = j.acc[2];
                let acc_new = if x > max {
                    (acc0 + (cdot - (x - max) * rate) / k).min(0.0)
                } else if x < min {
                    (acc0 + (cdot - (x - min) * rate) / k).max(0.0)
                } else {
                    acc0 * 0.8
                };
                let lam = acc_new - acc0;
                j.acc[2] = acc_new;
                if lam != 0.0 {
                    let (a, b) = two_mut(bodies, ba, bb);
                    apply_impulse(a, -axis_world * lam, r_a);
                    apply_impulse(b, axis_world * lam, r_b);
                }
            }
        }
        // Twist-канал Revolute: мотор (В2-6) имеет приоритет над лимитами
        // (привод важнее упора); оба живут в acc[5].
        if j.kind == JointKind::Revolute {
            let (theta, w_rel, k) = {
                let a = &bodies[ba as usize];
                let b = &bodies[bb as usize];
                let q_rel = a.rotation.inverse() * b.rotation;
                let q_delta = q_rel * j.q0.inverse();
                let axis_w = a.rotation * j.axis_a;
                let twist = axis_w.dot(Vec3::new(q_delta.x, q_delta.y, q_delta.z));
                let k_ang = ((a.inverse_inertia_world * axis_world).dot(axis_world)
                    + (b.inverse_inertia_world * axis_world).dot(axis_world))
                .max(1e-6);
                (
                    2.0 * twist.atan2(q_delta.w),
                    (a.angular_velocity - b.angular_velocity).dot(axis_world),
                    k_ang,
                )
            };
            if let Some(m) = j.motor {
                // Целевая скорость: скоростная часть + подход к углу.
                let mut w_target = -m.target_velocity;
                if let Some(tp) = m.target_position {
                    let mut err = tp - theta;
                    while err > std::f32::consts::PI {
                        err -= 2.0 * std::f32::consts::PI;
                    }
                    while err < -std::f32::consts::PI {
                        err += 2.0 * std::f32::consts::PI;
                    }
                    // θ̇_b = −w_rel: положительный gain тянет θ к цели.
                    w_target -= m.position_gain * err;
                }
                let max_imp = m.max_torque.max(0.0) * dt;
                // motor_acc обнуляется в начале шага (step): кламп —
                // бюджет импульса шага, warm start не реплеит мотор.
                // Знак: конвенция канала (a: −dir·λ, b: +dir·λ) тянет
                // w_rel к нулю при λ = cdot/k; цель w_target — это bias,
                // значит λ = (w_rel − w_target)/k.
                let acc0 = j.motor_acc;
                let acc = (acc0 + (w_rel - w_target) / k).clamp(-max_imp, max_imp);
                j.motor_acc = acc;
                let lam = acc - acc0;
                if RuntimeKey::JoltTrace.enabled() {
                    eprintln!(
                        "  motor θ={theta:.4} w_rel={w_rel:.4} target={w_target:.4} lam={lam:.5}"
                    );
                }
                if lam != 0.0 {
                    let (a, b) = two_mut(bodies, ba, bb);
                    // Компенсация в СОБСТВЕННОМ якоре каждого тела: тогда
                    // скорость материальной якорной точки тела не меняется
                    // вообще (при любом совпадении якорей), линейные каналы
                    // джойнта молчат — twist не гасится (В2-6).
                    apply_angular_about(a, -axis_world * lam, a.position + r_a);
                    apply_angular_about(b, axis_world * lam, b.position + r_b);
                }
            } else if let Some((min, max)) = j.limits {
                // Неравенство по углу (последовательный импульс): цель —
                // только в сторону возврата в диапазон. Конвенция канала
                // (a: −dir·λ, b: +dir·λ) даёт Δw_rel = −λ·k, и θ̇ = −w_rel
                // (как у мотора выше), значит для возврата цель
                // w_rel* = (θ−граница)·rate — ИМПУЛЬС λ = (w_rel − w_rel*)/k
                // с клампом по стороне возврата (верх: ≤ 0, низ: ≥ 0).
                // Прежний вариант (w_rel + err·rate) с зеркальными
                // клампами давал положительную обратную связь: лимит
                // либо молчал (быстрый перелёт), либо разгонял дальше
                // (ловится реальным маятником, а не висящим в покое).
                let rate = 2.0;
                let acc0 = j.acc[5];
                let acc_new = if theta > max {
                    (acc0 + (w_rel - (theta - max) * rate) / k).min(0.0)
                } else if theta < min {
                    (acc0 + (w_rel - (theta - min) * rate) / k).max(0.0)
                } else {
                    // В диапазоне: накопленный импульс затухает (лимит
                    // неактивен, warm start не держит).
                    acc0 * 0.8
                };
                let lam = acc_new - acc0;
                j.acc[5] = acc_new;
                if lam != 0.0 {
                    let (a, b) = two_mut(bodies, ba, bb);
                    apply_angular(a, -axis_world * lam);
                    apply_angular(b, axis_world * lam);
                }
            }
        }
        // SwingTwist (лимиты куклы): twist-диапазон в acc[3] вдоль оси
        // кости + swing-конус в acc[4] вдоль текущей swing-оси (только
        // верхняя граница). Форма — по образцу twist-лимита Revolute:
        // цель только в сторону возврата, односторонний кламп, знак
        // (acc0 + (w_rel + err·rate)/k) инвертировать нельзя (В2-12).
        if j.kind == JointKind::SwingTwist {
            let (theta_t, theta_s, s_axis_world) = {
                let a = &bodies[ba as usize];
                let b = &bodies[bb as usize];
                let q_delta = (a.rotation.inverse() * b.rotation) * j.q0.inverse();
                let (tt, ts, sa) = swing_twist_decompose(q_delta, j.axis_a);
                (tt, ts, a.rotation * sa)
            };
            let rate = 2.0;
            if let Some((tmin, tmax)) = j.limits {
                let (w_rel, k) = {
                    let a = &bodies[ba as usize];
                    let b = &bodies[bb as usize];
                    (
                        (a.angular_velocity - b.angular_velocity).dot(axis_world),
                        ((a.inverse_inertia_world * axis_world).dot(axis_world)
                            + (b.inverse_inertia_world * axis_world).dot(axis_world))
                        .max(1e-6),
                    )
                };
                let acc0 = j.acc[3];
                let acc_new = if theta_t > tmax {
                    (acc0 + (w_rel - (theta_t - tmax) * rate) / k).min(0.0)
                } else if theta_t < tmin {
                    (acc0 + (w_rel - (theta_t - tmin) * rate) / k).max(0.0)
                } else {
                    acc0 * 0.8
                };
                let lam = acc_new - acc0;
                j.acc[3] = acc_new;
                if lam != 0.0 {
                    let (a, b) = two_mut(bodies, ba, bb);
                    apply_angular(a, -axis_world * lam);
                    apply_angular(b, axis_world * lam);
                }
            }
            if let Some(smax) = j.swing_limit {
                let (w_rel, k) = {
                    let a = &bodies[ba as usize];
                    let b = &bodies[bb as usize];
                    (
                        (a.angular_velocity - b.angular_velocity).dot(s_axis_world),
                        ((a.inverse_inertia_world * s_axis_world).dot(s_axis_world)
                            + (b.inverse_inertia_world * s_axis_world).dot(s_axis_world))
                        .max(1e-6),
                    )
                };
                let acc0 = j.acc[4];
                let acc_new = if theta_s > smax {
                    (acc0 + (w_rel - (theta_s - smax) * rate) / k).min(0.0)
                } else {
                    acc0 * 0.8
                };
                let lam = acc_new - acc0;
                j.acc[4] = acc_new;
                if lam != 0.0 {
                    let (a, b) = two_mut(bodies, ba, bb);
                    apply_angular(a, -s_axis_world * lam);
                    apply_angular(b, s_axis_world * lam);
                }
            }
        }
        // Пружина к q0 (В2-6): мягкий угловой канал по направлению
        // ошибочной ротации. Полу-имплицитный разворот пружинного
        // осциллятора: g — CFM-демпфирование (момент ∝ 1/(1+g)),
        // bias β·ψ/dt — позиционная обратная связь. Устойчиво при
        // 2ζωₙ·dt < 1 (60 Гц, ζ=1 → до ~4.8 Гц; документировано).
        if let Some(s) = j.spring {
            let (e, w_rel, k) = {
                let a = &bodies[ba as usize];
                let b = &bodies[bb as usize];
                let q_err = (a.rotation * j.q0) * b.rotation.inverse();
                let sgn = if q_err.w < 0.0 { -1.0 } else { 1.0 };
                let e = Vec3::new(q_err.x, q_err.y, q_err.z) * 2.0 * sgn;
                let w_rel = a.angular_velocity - b.angular_velocity;
                let dir = if e.length_squared() > 1e-12 {
                    e.normalize()
                } else {
                    Vec3::X
                };
                let k = ((a.inverse_inertia_world * dir).dot(dir)
                    + (b.inverse_inertia_world * dir).dot(dir))
                .max(1e-6);
                (e, w_rel, k)
            };
            let psi = e.length();
            let w_n = 2.0 * std::f32::consts::PI * s.frequency.max(0.0);
            let g = if psi > 1e-9 || w_rel.length_squared() > 0.0 {
                let x = 2.0 * s.damping.max(0.0) * w_n * dt;
                if x >= 0.95 {
                    19.0
                } else {
                    x / (1.0 - x)
                }
            } else {
                0.0
            };
            let beta = w_n * w_n * dt * dt * (1.0 + g);
            let dir = e.normalize_or_zero();
            let cdot = if dir.length_squared() > 1e-12 {
                w_rel.dot(dir)
            } else {
                0.0
            };
            // Мягкая эффективная масса: k·(1+g); bias тянет ψ к нулю.
            let bias = beta * psi / dt;
            let k_soft = k * (1.0 + g);
            let acc0 = j.spring_acc;
            let max_imp = if s.max_torque > 0.0 {
                s.max_torque * dt
            } else {
                f32::INFINITY
            };
            let acc = (acc0 + (cdot + bias) / k_soft).clamp(-max_imp, max_imp);
            j.spring_acc = acc;
            let lam = acc - acc0;
            if RuntimeKey::JoltTrace.enabled() {
                eprintln!(
                    "  spring ψ={psi:.4} cdot={cdot:.4} bias={bias:.4} g={g:.3} lam={lam:.5}"
                );
            }
            if lam != 0.0 && dir.length_squared() > 1e-12 {
                let (a, b) = two_mut(bodies, ba, bb);
                // Компенсация в якорях (как у мотора): пружина не должна
                // сдвигать якорные точки.
                apply_angular_about(a, -dir * lam, a.position + r_a);
                apply_angular_about(b, dir * lam, b.position + r_b);
            }
        }
    }

    /// Gameplay-рейкаст: ближайший хит по коллайдерам мира. mask —
    /// битмаска целевых слоёв (строка матрицы стрелка; u16::MAX — все).
    pub fn cast_ray(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        exclude: Option<BodyId>,
        mask: u16,
    ) -> Option<(BodyId, f32, Vec3)> {
        self.cast_ray_filtered(origin, dir, max_toi, QueryFilter::new(mask, exclude, false))
    }

    /// Fused batch raycast для четырёх лучей. Broad phase обходится
    /// один раз через `BroadTree::ray_traverse4`; на leaf narrow-phase
    /// запускается только для лучей, чья 4-битная маска пересекла AABB.
    /// Порядок лучей во входе и результате сохраняется.
    pub fn cast_ray_batch4(
        &self,
        origins: [Vec3; 4],
        dirs: [Vec3; 4],
        max_toi: [f32; 4],
        filters: [QueryFilter; 4],
    ) -> [Option<(BodyId, f32, Vec3)>; 4] {
        let valid: [bool; 4] = std::array::from_fn(|i| {
            max_toi[i] >= 0.0
                && max_toi[i].is_finite()
                && origins[i].is_finite()
                && dirs[i].is_finite()
                && dirs[i].length_squared() >= 1e-16
        });
        let dirs_n: [Vec3; 4] = std::array::from_fn(|i| {
            if valid[i] {
                dirs[i].normalize_or_zero()
            } else {
                Vec3::ZERO
            }
        });
        let broad_limits: [f32; 4] =
            std::array::from_fn(|i| if valid[i] { max_toi[i] } else { 0.0 });
        let mut limits = broad_limits;
        let mut best: [Option<(BodyId, f32, Vec3)>; 4] = [None; 4];

        self.tree
            .ray_traverse4(origins, dirs_n, broad_limits, |index, mask| {
                let id = BodyId(index);
                let body = &self.bodies[index as usize];
                let inv = body.rotation.inverse();
                for ray in 0..4 {
                    let bit = 1_u8 << ray;
                    if mask & bit == 0 || !valid[ray] || !filters[ray].accepts(id, body) {
                        continue;
                    }
                    let local_origin = inv * (origins[ray] - body.position);
                    let local_dir = inv * dirs_n[ray];
                    if let Some((t, normal_local)) =
                        ray_cast_shape(&body.shape, local_origin, local_dir, limits[ray])
                    {
                        if t <= limits[ray] {
                            best[ray] = Some((id, t, body.rotation * normal_local));
                            limits[ray] = t;
                        }
                    }
                }
                true
            });
        best
    }

    /// Обобщённый raycast с фильтром motion type, сенсоров, слоёв и
    /// исключённого тела; старый API по умолчанию игнорирует сенсоры.
    pub fn cast_ray_filtered(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        filter: QueryFilter,
    ) -> Option<(BodyId, f32, Vec3)> {
        if max_toi < 0.0
            || !max_toi.is_finite()
            || !origin.is_finite()
            || !dir.is_finite()
            || dir.length_squared() < 1e-16
        {
            return None;
        }
        let mut best: Option<(u32, f32, Vec3)> = None;
        let mut limit = max_toi;
        let dir_n = dir.normalize_or_zero();
        self.tree.ray_traverse(origin, dir_n, limit, |idx| {
            let body = &self.bodies[idx as usize];
            if !filter.accepts(BodyId(idx), body) {
                return true;
            }
            let inv = body.rotation.inverse();
            let lo = inv * (origin - body.position);
            let ld = inv * dir_n;
            if let Some((t, n_local)) = ray_cast_shape(&body.shape, lo, ld, limit) {
                if t <= limit {
                    best = Some((idx, t, body.rotation * n_local));
                    limit = t;
                }
            }
            true
        });
        best.map(|(i, t, n)| (BodyId(i), t, n))
    }

    /// Прирост позы тела за последний шаг (перенос платформами).
    pub fn body_frame_delta(&self, id: BodyId) -> Option<Vec3> {
        self.body(id).map(|b| b.frame_delta)
    }

    /// Прирост вращения тела за последний шаг (new * old⁻¹).
    pub fn body_frame_rotation_delta(&self, id: BodyId) -> Option<Quat> {
        self.body(id).map(|b| b.frame_rotation_delta)
    }

    /// Отладка тестов: manifold'ы последнего шага.
    #[cfg(test)]
    pub fn debug_manifolds(&self) -> &[ContactManifold] {
        &self.manifolds
    }

    /// Отладка тестов: число контактных ограничений и суммарный
    /// накопленный нормальный импульс последнего шага.
    #[cfg(test)]
    pub fn debug_contact_solver(&self) -> (usize, f32) {
        (self.debug_contacts, self.debug_acc_n)
    }

    /// Отладка тестов: скорости тела.
    #[cfg(test)]
    pub fn debug_velocities(&self, id: BodyId) -> Option<(Vec3, Vec3)> {
        self.body(id)
            .map(|b| (b.linear_velocity, b.angular_velocity))
    }

    /// Доступ к телам для модуля персонажа (crate-private).
    pub(crate) fn bodies(&self) -> &[Body] {
        &self.bodies
    }

    pub(crate) fn tree(&self) -> &BroadTree {
        &self.tree
    }
}
