//! Физический мир (порт Jolt PhysicsSystem::Update, упрощённый,
//! однопоточный): интеграция скоростей → broad phase → narrow phase →
//! острова → солвер скоростей → интеграция поз → позиционный проход.
//!
//! Хранилище тел — плотный Vec<Body> со слотами: remove помечает слот
//! мёртвым (motion Static + alive=false), слоты переиспользуются —
//! порядок обхода (индексный) детерминирован, ссылки на тела стабильны.

use std::collections::HashMap;

use glam::{Mat3, Quat, Vec3};

use crate::body::{Body, BodySettings, MotionType};
use crate::broad::BroadTree;
use crate::island::build_islands;
use crate::jobs::JobPool;
use crate::math::integrate_rotation;
use crate::narrow::{collide_bodies, ContactManifold};
use crate::shapes::Shape;
use crate::stats::StepStats;
use crate::solver::{
    prepare_contacts, solve_position_contacts, solve_position_joints, CachedContactPoint,
    ContactConstraint, JointData, JointKind, JointMotor, JointSpring, POSITION_ITERATIONS,
    VELOCITY_ITERATIONS,
};

/// Идентификатор тела (стабильный индекс слота).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct BodyId(pub u32);

/// Пара тел (индексы, a < b), давшая контакт в этом шаге.
pub type CollisionPair = (u32, u32);

/// Фаза контакта пары.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ContactEventKind {
    /// Пара появилась в множестве manifold'ов шага.
    Started,
    /// Пара исчезла из множества (расстались, удалили тело, остров уснул).
    Stopped,
}

/// Событие контакта пары тел (буфер шага, забирается через step/take).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ContactEvent {
    pub body_a: u32,
    pub body_b: u32,
    pub kind: ContactEventKind,
    /// Суммарный нормальный импульс контакта за шаг (только Started —
    /// солвер уже отработал; Stopped/удаление — 0).
    pub impulse: f32,
    /// Средняя мировая точка контакта (Stopped — ноль).
    pub point: Vec3,
}

// ─── Сон островов (В2-2; по мотивам Jolt mSleep* defaults) ─────────────
/// Линейная скорость ниже порога (м/с) — кандидат в сон.
pub const SLEEP_LINEAR_VELOCITY: f32 = 0.03;
/// Угловая скорость ниже порога (рад/с) — кандидат в сон.
pub const SLEEP_ANGULAR_VELOCITY: f32 = 0.08;
/// Шагов ниже порогов подряд до засыпания острова (~0.5 с при 60 Гц).
pub const SLEEP_STEPS: u16 = 30;
/// Шагов помним контактные пары как рёбра островов (окно истории).
const CONTACT_HISTORY_WINDOW: u32 = 15;

/// Физический мир.
pub struct PhysicsSystem {
    gravity: Vec3,
    bodies: Vec<Body>,
    free: Vec<u32>,
    tree: BroadTree,
    /// Лист дерева на слот (u32::MAX — нет).
    leaves: Vec<u32>,
    manifolds: Vec<ContactManifold>,
    joints: Vec<JointData>,
    cache: HashMap<CollisionPair, Vec<CachedContactPoint>>,
    prev_contacts: Vec<CollisionPair>,
    events: Vec<ContactEvent>,
    /// Спящие острова: состав на момент засыпания (пока остров спит,
    /// manifold'ов у него нет — острова по контактам его не видят; будим
    /// целиком по записи, как Jolt держит island sleep state).
    sleep_islands: Vec<Vec<u32>>,
    /// История контактных пар (a, b, шаг появления): рёбра островов.
    /// Одношаговые/короткие margin-разрывы контакта при оседании стопок
    /// иначе рвали остров на синглтоны в момент засыпания — ярусы
    /// засыпали поодиночке и будились поодиночке.
    contact_history: Vec<(u32, u32, u32)>,
    /// Счётчик шагов (для окна истории).
    step_counter: u32,
    /// Сцена менялась вне шага (add/remove body, kinematic-поза) —
    /// запрещает frozen-путь на ближайшем шаге.
    broadphase_dirty: bool,
    /// Матрица коллизий слоёв (ПР3): строка на слой — битмаска целевых
    /// слоёв (бит b = слой b). Дефолт — все слои со всеми (0xFFFF).
    /// Кэш строки живёт на теле (`Body::layer_mask`) и обновляется
    /// `set_layer_masks`.
    layer_masks: [u16; 16],
    /// Пул потоков (В2-4): None — однопоточный дефолт (детерминизм
    /// тестов); set_threads(>1) включает параллельные narrow/solve.
    pool: Option<JobPool>,
    /// Число потоков (0/1 — однопоточный режим).
    threads: usize,
    /// Отладка (cfg(test)): число контактных ограничений и сумма acc_n.
    #[cfg(test)]
    debug_contacts: usize,
    #[cfg(test)]
    debug_acc_n: f32,
}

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
        self.wake_island_of(id);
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
        self.wake_island_of(id);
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

    /// Тело спит (остров уснул). Удалённое/не-существующее — false.
    pub fn is_sleeping(&self, id: BodyId) -> bool {
        self.body(id).map(|b| b.sleeping).unwrap_or(false)
    }

    /// Джойнт между телами. Якоря — в локалях тел, ось — локаль A.
    pub fn add_joint(
        &mut self,
        a: BodyId,
        b: BodyId,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
        axis_a: Vec3,
        limits: Option<(f32, f32)>,
    ) -> bool {
        if a == b {
            return false;
        }
        let (Some(ba), Some(bb)) = (self.body(a), self.body(b)) else {
            return false;
        };
        // Нулевой угол шарнира — текущая относительная ориентация.
        let q0 = ba.rotation.inverse() * bb.rotation;
        self.joints.push(JointData {
            body_a: a.0,
            body_b: b.0,
            kind,
            anchor_a,
            anchor_b,
            axis_a: axis_a.normalize_or_zero(),
            limits,
            q0,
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
            }
            #[cfg(test)]
            {
                self.debug_contacts = 0;
                self.debug_acc_n = 0.0;
            }
            return &self.events;
        }

        // Снимок поз для frame_delta (в конце шага).
        let t0 = stats.as_ref().map(|_| std::time::Instant::now());
        let snapshot: Vec<(u32, Vec3)> = self
            .bodies
            .iter()
            .filter(|b| b.alive)
            .map(|b| (b.index, b.position))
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
        if self.pool.is_some() && pairs.len() >= PAR_PAIRS_MIN {
            let chunks = (self.threads * 2).min(pairs.len());
            let per = pairs.len().div_ceil(chunks);
            let slots: Vec<std::sync::Mutex<Vec<(usize, ContactManifold)>>> = (0..chunks)
                .map(|_| std::sync::Mutex::new(Vec::new()))
                .collect();
            let bodies = &self.bodies;
            self.pool
                .as_ref()
                .expect("проверено выше")
                .run(chunks, &|c| {
                    let lo = c * per;
                    let hi = ((c + 1) * per).min(pairs.len());
                    let mut out = Vec::new();
                    for i in lo..hi {
                        let (ia, ib) = pairs[i];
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
        if mt_step {
            self.solve_islands_parallel(&islands, &mut contacts, &ccd_seq, dt);
        } else {
            for island in &islands {
                // Спящий остров решать нечего: manifold'ов у него нет (пары
                // «спит+спит» не строились), джойнты держит кэш warm starting.
                if island.iter().all(|&i| self.bodies[i as usize].sleeping) {
                    continue;
                }
                let n = self.bodies.len();
                let mut in_island = vec![false; n];
                for &i in island {
                    in_island[i as usize] = true;
                }
                let contact_idx: Vec<usize> = (0..contacts.len())
                    .filter(|&i| {
                        in_island[contacts[i].body_a as usize]
                            || in_island[contacts[i].body_b as usize]
                    })
                    .collect();
                let joint_idx: Vec<usize> = (0..self.joints.len())
                    .filter(|&i| {
                        in_island[self.joints[i].body_a as usize]
                            || in_island[self.joints[i].body_b as usize]
                    })
                    .collect();
                self.solve_island(&mut contacts, &contact_idx, &joint_idx, dt);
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
                    body.position += body.linear_velocity * dt;
                    body.rotation = integrate_rotation(body.rotation, body.angular_velocity, dt);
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
            for island in &islands {
                if island.iter().all(|&i| self.bodies[i as usize].sleeping) {
                    continue;
                }
                let n = self.bodies.len();
                let mut in_island = vec![false; n];
                for &i in island {
                    in_island[i as usize] = true;
                }
                let island_joints: Vec<&JointData> = self
                    .joints
                    .iter()
                    .filter(|j| in_island[j.body_a as usize] || in_island[j.body_b as usize])
                    .collect();
                for _ in 0..POSITION_ITERATIONS {
                    for ci in 0..contacts.len() {
                        let c = &contacts[ci];
                        if in_island[c.body_a as usize] || in_island[c.body_b as usize] {
                            solve_position_contacts(&mut self.bodies, &mut contacts[ci]);
                        }
                    }
                    solve_position_joints(&mut self.bodies, &island_joints);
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
        for (i, old_pos) in snapshot {
            let body = &mut self.bodies[i as usize];
            if body.alive {
                body.frame_delta = body.position - old_pos;
            }
        }
        self.cache.clear();
        for c in &contacts {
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
                })
                .collect();
            self.cache.insert((c.body_a, c.body_b), pts);
        }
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
            eat(&[b.sleeping as u8]);
        }
        eat(&self.step_counter.to_le_bytes());
        h
    }

    /// Решение острова по скоростям: warm start + итерации.
    fn solve_island(
        &mut self,
        contacts: &mut [ContactConstraint],
        contact_idx: &[usize],
        joint_idx: &[usize],
        dt: f32,
    ) {
        // Warm start: применяем накопленные импульсы к скоростям.
        for &ci in contact_idx {
            let points: Vec<(u32, u32, Vec3, Vec3, Vec3, Vec3, f32, f32, f32)> = contacts[ci]
                .points
                .iter()
                .map(|p| {
                    (
                        contacts[ci].body_a,
                        contacts[ci].body_b,
                        p.r_a,
                        p.r_b,
                        p.normal,
                        p.t1,
                        p.acc_n,
                        p.acc_t1,
                        p.acc_t2,
                    )
                })
                .collect();
            for (ba, bb, r_a, r_b, n, t1, acc_n, acc_t1, acc_t2) in points {
                let t2 = n.cross(t1).normalize_or_zero();
                let (a, b) = two_mut(&mut self.bodies, ba, bb);
                apply_impulse(a, -(n * acc_n), r_a);
                apply_impulse(b, n * acc_n, r_b);
                let jt = t1 * acc_t1 + t2 * acc_t2;
                apply_impulse(a, -jt, r_a);
                apply_impulse(b, jt, r_b);
            }
        }
        for &ji in joint_idx {
            let (ba, bb, anchor_a, anchor_b, axis_a, acc) = {
                let j = &self.joints[ji];
                (j.body_a, j.body_b, j.anchor_a, j.anchor_b, j.axis_a, j.acc)
            };
            let (r_a, r_b, axis_world) = {
                let a = &self.bodies[ba as usize];
                let b = &self.bodies[bb as usize];
                (
                    a.rotation * anchor_a,
                    b.rotation * anchor_b,
                    a.rotation * axis_a,
                )
            };
            let lin = Vec3::new(acc[0], acc[1], acc[2]);
            let (x, z) = tangent_axes(axis_world);
            let ang_a = x * acc[3] + z * acc[4] + axis_world.normalize_or_zero() * acc[5];
            let (a, b) = two_mut(&mut self.bodies, ba, bb);
            apply_impulse(a, -lin, r_a);
            apply_impulse(b, lin, r_b);
            apply_angular(a, -ang_a);
            apply_angular(b, ang_a);
        }
        // Итерации.
        for _ in 0..VELOCITY_ITERATIONS {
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
        // Warm start: применяем накопленные импульсы к скоростям.
        for c in contacts.iter() {
            let points: Vec<(u32, u32, Vec3, Vec3, Vec3, Vec3, f32, f32, f32)> = c
                .points
                .iter()
                .map(|p| {
                    (
                        c.body_a, c.body_b, p.r_a, p.r_b, p.normal, p.t1, p.acc_n, p.acc_t1,
                        p.acc_t2,
                    )
                })
                .collect();
            for (ba, bb, r_a, r_b, n, t1, acc_n, acc_t1, acc_t2) in points {
                let t2 = n.cross(t1).normalize_or_zero();
                let (a, b) = two_mut(bodies, ba, bb);
                apply_impulse(a, -(n * acc_n), r_a);
                apply_impulse(b, n * acc_n, r_b);
                let jt = t1 * acc_t1 + t2 * acc_t2;
                apply_impulse(a, -jt, r_a);
                apply_impulse(b, jt, r_b);
            }
        }
        for j in joints.iter() {
            let (ba, bb, anchor_a, anchor_b, axis_a, acc) =
                (j.body_a, j.body_b, j.anchor_a, j.anchor_b, j.axis_a, j.acc);
            let (r_a, r_b, axis_world) = {
                let a = &bodies[ba as usize];
                let b = &bodies[bb as usize];
                (
                    a.rotation * anchor_a,
                    b.rotation * anchor_b,
                    a.rotation * axis_a,
                )
            };
            let lin = Vec3::new(acc[0], acc[1], acc[2]);
            let (x, z) = tangent_axes(axis_world);
            let ang_a = x * acc[3] + z * acc[4] + axis_world.normalize_or_zero() * acc[5];
            let (a, b) = two_mut(bodies, ba, bb);
            apply_impulse(a, -lin, r_a);
            apply_impulse(b, lin, r_b);
            apply_angular(a, -ang_a);
            apply_angular(b, ang_a);
        }
        for _ in 0..VELOCITY_ITERATIONS {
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
                    for li in lo..hi {
                        if chunk.skip_integrate.contains(&(li as u32)) {
                            continue;
                        }
                        let b = &mut bodies[li];
                        if b.motion_type == MotionType::Dynamic && !b.sleeping {
                            b.position += b.linear_velocity * dt;
                            b.rotation = integrate_rotation(b.rotation, b.angular_velocity, dt);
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
    fn solve_contact_channels(bodies: &mut [Body], c: &mut ContactConstraint) {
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
    fn solve_joint_channels(bodies: &mut [Body], j: &mut JointData, dt: f32) {
        let (ba, bb) = (j.body_a, j.body_b);
        let (r_a, r_b, axis_world) = {
            let a = &bodies[ba as usize];
            let b = &bodies[bb as usize];
            (
                a.rotation * j.anchor_a,
                b.rotation * j.anchor_b,
                (a.rotation * j.axis_a).normalize_or_zero(),
            )
        };
        for (dir, is_linear, idx) in joint_channels(j.kind, axis_world) {
            let (a, b) = two_mut(bodies, ba, bb);
            // ЭКСПЕРИМЕНТ: трассировка первых шагов маятника.
            if std::env::var("JOLT_TRACE").is_ok() && idx < 3 {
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
                if std::env::var("JOLT_TRACE").is_ok() {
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
                // (a: −dir·λ, b: +dir·λ) даёт Δw_rel = −λ·k, значит к
                // целевой скорости τ импульс λ = (w_rel − τ)/k — та же
                // форма, что у мотора. Знак инвертировать НЕЛЬЗЯ: (τ −
                // w_rel)/k разгоняет относительное вращение (положительная
                // обратная связь, взрыв солвера за ~50 шагов — находка
                // В2-12). Кламп — односторонний, по стороне возврата.
                let rate = 2.0;
                let acc0 = j.acc[5];
                let acc_new = if theta > max {
                    // Перегиб за верх: τ отрицательна (θ уменьшаем);
                    // толкаем только с положительной стороны импульса.
                    (acc0 + (w_rel + (theta - max) * rate) / k).max(0.0)
                } else if theta < min {
                    (acc0 + (w_rel + (theta - min) * rate) / k).min(0.0)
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
            if std::env::var("JOLT_TRACE").is_ok() {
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
        let mut best: Option<(u32, f32, Vec3)> = None;
        let mut limit = max_toi;
        let dir_n = dir.normalize_or_zero();
        self.tree.ray_traverse(origin, dir_n, limit, |idx| {
            if Some(BodyId(idx)) == exclude {
                return true;
            }
            let body = &self.bodies[idx as usize];
            if !body.alive {
                return true;
            }
            if (1u16 << body.collision_layer) & mask == 0 {
                return true;
            }
            // Сенсоры невидимы для лучей (как в Jolt: trigger-объёмы не
            // блокируют хитскан и клики геймплея).
            if body.is_sensor {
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

/// Одна пара тел в narrow phase (общий код однопоточного и параллельного
/// путей): обычный контакт, иначе — при CCD-режиме муваера — спекулятивный
/// каст вдоль траектории (ccd.rs).
fn collide_pair_step(a: &Body, b: &Body, dt: f32) -> Option<ContactManifold> {
    if a.sleeping && b.sleeping {
        return None;
    }
    // Сенсор-сенсор: события не нужны (как в Jolt) — пару не строим.
    if a.is_sensor && b.is_sensor {
        return None;
    }
    if let Some(m) = collide_bodies(a, b) {
        return Some(m);
    }
    // Сенсорные пары без спекулятивного CCD: сенсор ничего не останавливает
    // (иначе быстрый мувер «цеплялся» бы за триггер-объём).
    if a.is_sensor || b.is_sensor {
        return None;
    }
    let cast = if crate::ccd::needs_ccd(a, dt) {
        crate::ccd::speculative_manifold(a, b, a.linear_velocity * dt)
    } else if crate::ccd::needs_ccd(b, dt) {
        crate::ccd::speculative_manifold(b, a, b.linear_velocity * dt).map(|mut m| {
            // Мувер был B: разворачиваем пару к каноническому порядку
            // индексов (normal из A в B сохраняется инверсией вместе с
            // точками).
            m.body_a = a.index;
            m.body_b = b.index;
            let p = &mut m.points[0];
            p.normal = -p.normal;
            let tmp = p.point1;
            p.point1 = p.point2;
            p.point2 = tmp;
            m
        })
    } else {
        None
    };
    cast
}

/// Рейкаст по форме (локально): (t, локальная нормаль поверхности).
fn ray_cast_shape(shape: &Shape, origin: Vec3, dir: Vec3, max_t: f32) -> Option<(f32, Vec3)> {
    match shape {
        Shape::Sphere { radius } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            Some((t, (hit / *radius).normalize_or_zero()))
        }
        Shape::Box { half } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            let d = hit.abs() / half.max(Vec3::splat(1e-6));
            let axis = if d.x >= d.y && d.x >= d.z {
                0
            } else if d.y >= d.z {
                1
            } else {
                2
            };
            let mut n = Vec3::ZERO;
            n[axis] = if hit[axis] >= 0.0 { 1.0 } else { -1.0 };
            Some((t, n))
        }
        Shape::Capsule {
            half_height,
            radius: _,
        } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            let axis_p = hit.clamp(
                Vec3::new(0.0, -*half_height, 0.0),
                Vec3::new(0.0, *half_height, 0.0),
            );
            let radial = hit - axis_p;
            // На колпачке радиальная составляющая ~0 — берём ось y.
            let n = if radial.length_squared() < 1e-8 {
                Vec3::Y * if hit.y >= 0.0 { 1.0 } else { -1.0 }
            } else {
                radial.normalize_or_zero()
            };
            Some((t, n))
        }
        Shape::Cylinder {
            half_height,
            radius,
        } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            let radial = Vec3::new(hit.x, 0.0, hit.z);
            // Крышка (|y| = hh внутри диска) — нормаль ±Y, иначе бок.
            let n = if hit.y.abs() >= *half_height - 1e-4
                && radial.length_squared() <= radius * radius + 1e-4
            {
                Vec3::Y * if hit.y >= 0.0 { 1.0 } else { -1.0 }
            } else {
                radial.normalize_or_zero()
            };
            Some((t, n))
        }
        Shape::Cone {
            half_height,
            radius,
        } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            if hit.y <= -*half_height + 1e-4 {
                // База — нормаль вниз.
                return Some((t, -Vec3::Y));
            }
            // Бок: нормаль — градиент f = |xz|² − ρ(y)² (ρ линейна по y).
            let k = radius * radius / (4.0 * half_height * half_height);
            let mut n = Vec3::new(2.0 * hit.x, 2.0 * k * (*half_height - hit.y), 2.0 * hit.z)
                .normalize_or_zero();
            if n.dot(dir) > 0.0 {
                n = -n;
            }
            Some((t, n))
        }
        Shape::Hull { .. } => {
            // В2-5: точный каст с нормалью поверхности (GJK-каст);
            // фолбэк — v1-аппроксимация по локальному AABB.
            if let Some((t, n)) = shape.ray_cast_local_exact(origin, dir, max_t) {
                return Some((t, n));
            }
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            // v1: нормаль по AABB-аппроксимации (см. shapes.rs).
            let b = shape.local_bounds();
            let hit = origin + dir * t - b.center();
            let he = b.half_extents();
            let d = hit.abs() / he.max(Vec3::splat(1e-6));
            let axis = if d.x >= d.y && d.x >= d.z {
                0
            } else if d.y >= d.z {
                1
            } else {
                2
            };
            let mut n = Vec3::ZERO;
            n[axis] = if hit[axis] >= 0.0 { 1.0 } else { -1.0 };
            Some((t, n))
        }
        Shape::Compound { children } => {
            let mut best: Option<(f32, Vec3)> = None;
            for c in children {
                let inv = c.rotation.inverse();
                let lo = inv * (origin - c.translation);
                let ld = inv * dir;
                if let Some((t, n)) = ray_cast_shape(&c.shape, lo, ld, max_t) {
                    if best.map_or(true, |(bt, _)| t < bt) {
                        best = Some((t, c.rotation * n));
                    }
                }
            }
            best
        }
        Shape::Mesh { mesh } => mesh.ray_cast(origin, dir, max_t),
    }
}

/// Пара тел из слайса (a ≠ b; слоты живые на момент вызова).
fn two_mut(bodies: &mut [Body], a: u32, b: u32) -> (&mut Body, &mut Body) {
    debug_assert_ne!(a, b);
    let (a, b) = (a as usize, b as usize);
    assert!(
        a < bodies.len() && b < bodies.len(),
        "two_mut вне среза: a={a} b={b} len={}",
        bodies.len()
    );
    if a < b {
        let (l, r) = bodies.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = bodies.split_at_mut(a);
        (&mut r[0], &mut l[b])
    }
}

fn apply_impulse(body: &mut Body, j: Vec3, r: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    body.linear_velocity += j * body.inverse_mass;
    body.angular_velocity += body.inverse_inertia_world * r.cross(j);
}

fn apply_angular(body: &mut Body, j: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    body.angular_velocity += body.inverse_inertia_world * j;
}

/// Угловой импульс j с компенсацией в точке p: ω += I⁻¹·j и такой
/// линейный импульс, что точка p не меняет скорости (тело вращается
/// вокруг оси через p, а не центра масс). Для twist-каналов джойнтов
/// (В2-6): некомпенсированная пара сдвигает якорную точку, и линейные
/// каналы джойнта (ответив импульсом с плечом) гонят twist (наблюдено:
/// ω уходит в ~2× цели). Warm start мотора обязан повторять тот же
/// закон приложения, иначе эффект двоится.
fn apply_angular_about(body: &mut Body, j: Vec3, p: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    let d_omega = body.inverse_inertia_world * j;
    body.angular_velocity += d_omega;
    let dv = d_omega.cross(body.position - p);
    body.linear_velocity += dv;
}

fn rel_vel(a: &Body, b: &Body, r_a: Vec3, r_b: Vec3) -> Vec3 {
    (a.linear_velocity + a.angular_velocity.cross(r_a))
        - (b.linear_velocity + b.angular_velocity.cross(r_b))
}

fn eff_mass(
    n: Vec3,
    r_a: Vec3,
    r_b: Vec3,
    inv_ma: f32,
    inv_mb: f32,
    inv_i_a: &Mat3,
    inv_i_b: &Mat3,
) -> f32 {
    let ra_x_n = r_a.cross(n);
    let rb_x_n = r_b.cross(n);
    inv_ma + inv_mb + ra_x_n.dot(*inv_i_a * ra_x_n) + rb_x_n.dot(*inv_i_b * rb_x_n)
}

fn tangent_axes(axis_world: Vec3) -> (Vec3, Vec3) {
    let x = if axis_world.abs().y < 0.9 {
        axis_world.cross(Vec3::Y).normalize_or_zero()
    } else {
        axis_world.cross(Vec3::X).normalize_or_zero()
    };
    let z = axis_world.cross(x).normalize_or_zero();
    (x, z)
}

fn joint_channels(kind: JointKind, axis_world: Vec3) -> Vec<(Vec3, bool, usize)> {
    let (x, z) = tangent_axes(axis_world);
    let mut ch = Vec::with_capacity(6);
    for k in 0..3 {
        ch.push((
            Vec3::new(
                if k == 0 { 1.0 } else { 0.0 },
                if k == 1 { 1.0 } else { 0.0 },
                if k == 2 { 1.0 } else { 0.0 },
            ),
            true,
            k,
        ));
    }
    match kind {
        JointKind::Fixed => {
            ch.push((x, false, 3));
            ch.push((z, false, 4));
            ch.push((axis_world, false, 5));
        }
        JointKind::Revolute => {
            ch.push((x, false, 3));
            ch.push((z, false, 4));
        }
        JointKind::Spherical => {}
    }
    ch
}

#[cfg(test)]
mod debug_scenarios {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    /// Отладка: куб падает на пол — траектория, manifold'ы, скорости.
    #[test]
    #[ignore]
    fn debug_box_landing() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 3.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0), // shape mass 1 + 1 = 2, как rapier
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        for i in 0..180 {
            ps.step(1.0 / 60.0);
            if i % 20 == 0 || i > 160 {
                let b = ps.body(BodyId(1)).unwrap();
                let m = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "({},{})pen{:.4}n{:?}pts{}",
                            m.body_a,
                            m.body_b,
                            m.points[0].penetration,
                            m.points[0].normal,
                            m.points.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let (lv, av) = ps.debug_velocities(BodyId(1)).unwrap();
                println!("step {i}: y={:.4} lv={lv:?} av={av:?} | {m}", b.position.y);
            }
        }
    }

    /// Отладка: маятник — траектория (поиск NaN).
    #[test]
    #[ignore]
    fn debug_pendulum() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 5.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(1.0, 5.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_joint(
            BodyId(0),
            BodyId(1),
            JointKind::Revolute,
            Vec3::ZERO,
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::Z,
            None,
        );
        for i in 0..240 {
            ps.step(1.0 / 60.0);
            if i < 12 {
                let b = ps.body(BodyId(1)).unwrap();
                let (lv, av) = ps.debug_velocities(BodyId(1)).unwrap();
                let man = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "({},{})pts{}pen{:.6}n{:?}",
                            m.body_a,
                            m.body_b,
                            m.points.len(),
                            m.points[0].penetration,
                            m.points[0].normal
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("step {i}: pos=({:.5},{:.5}) lv=({:.5},{:.5},{:.5}) av=({:.5},{:.5},{:.5}) | {man}", b.position.x, b.position.y, lv.x, lv.y, lv.z, av.x, av.y, av.z);
            } else if i % 20 == 0 {
                let b = ps.body(BodyId(1)).unwrap();
                println!("step {i}: pos={:?} rot={:?}", b.position, b.rotation);
            }
        }
    }
}

#[cfg(test)]
mod debug_scenarios2 {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    fn box_body(pos: Vec3, mass: f32, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(mass),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Отладка: стопка двух кубов на полу.
    #[test]
    #[ignore]
    fn debug_stack() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(box_body(Vec3::new(0.0, 1.0, 0.0), 2.0, 2));
        ps.add_body(box_body(Vec3::new(0.0, 2.5, 0.0), 2.0, 3));
        for i in 0..120 {
            ps.step(1.0 / 60.0);
            if i % 10 == 0 {
                let b2 = ps.body(BodyId(1)).unwrap();
                let b3 = ps.body(BodyId(2)).unwrap();
                let m = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "({},{})pen{:.4}n{:?}pts{}",
                            m.body_a,
                            m.body_b,
                            m.points[0].penetration,
                            m.points[0].normal,
                            m.points.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "step {i}: b2=({:.3},{:.3},{:.3}) b3=({:.3},{:.3},{:.3}) | {m}",
                    b2.position.x,
                    b2.position.y,
                    b2.position.z,
                    b3.position.x,
                    b3.position.y,
                    b3.position.z
                );
            }
        }
    }
}

#[cfg(test)]
mod debug_joint {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    /// Бисекция: один вызов solve_joint_channels на покоящемся маятнике.
    #[test]
    #[ignore]
    fn debug_joint_one_call() {
        let mut bodies = vec![
            Body::new(BodySettings {
                position: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
            Body::new(BodySettings {
                position: Vec3::new(1.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: Some(2.0),
                user_id: 2,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
        ];
        bodies[1].linear_velocity = Vec3::new(0.0, -0.1635, 0.0); // после гравитации
        let mut j = JointData {
            body_a: 0,
            body_b: 1,
            kind: JointKind::Revolute,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::new(-1.0, 0.0, 0.0),
            axis_a: Vec3::Z,
            limits: None,
            q0: Quat::IDENTITY,
            acc: [0.0; 6],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        };
        for it in 0..3 {
            PhysicsSystem::solve_joint_channels(&mut bodies, &mut j, 1.0 / 60.0);
            println!(
                "iter {it}: lv={:?} av={:?} acc={:?}",
                bodies[1].linear_velocity, bodies[1].angular_velocity, j.acc
            );
        }
        // Теперь тот же сценарий, но с manifold'ом касания (pen=0)
        // между ящиками — как в реальном шаге.
        let mut bodies = vec![
            Body::new(BodySettings {
                position: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
            Body::new(BodySettings {
                position: Vec3::new(1.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: Some(2.0),
                user_id: 2,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
        ];
        bodies[1].linear_velocity = Vec3::new(0.0, -0.1635, 0.0);
        let mut j = JointData {
            body_a: 0,
            body_b: 1,
            kind: JointKind::Revolute,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::new(-1.0, 0.0, 0.0),
            axis_a: Vec3::Z,
            limits: None,
            q0: Quat::IDENTITY,
            acc: [0.0; 6],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        };
        // Manifold касания: 4 точки на плоскости x=0.5, normal из A в B = +X.
        let mut contact = ContactConstraint {
            body_a: 0,
            body_b: 1,
            friction: 0.2,
            restitution: 0.0,
            points: [(-0.5, -0.5), (-0.5, 0.5), (0.5, -0.5), (0.5, 0.5)]
                .iter()
                .map(|&(dy, dz)| {
                    let mid = Vec3::new(0.5, 5.0 + dy, dz);
                    crate::solver::ContactConstraintPoint {
                        position: mid,
                        r_a: mid - bodies[0].position,
                        r_b: mid - bodies[1].position,
                        normal: Vec3::X,
                        penetration: 0.0,
                        t1: Vec3::X.cross(Vec3::Y).normalize_or_zero(),
                        k_n: 1.0,
                        k_t1: 1.0,
                        k_t2: 1.0,
                        acc_n: 0.0,
                        acc_t1: 0.0,
                        acc_t2: 0.0,
                        restitution_target: 0.0,
                        pos_applied: 0.0,
                        feature: 0,
                    }
                })
                .collect(),
        };
        for it in 0..5 {
            PhysicsSystem::solve_contact_channels(&mut bodies, &mut contact);
            PhysicsSystem::solve_joint_channels(&mut bodies, &mut j, 1.0 / 60.0);
            println!(
                "CJ iter {it}: lv={:?} av={:?}",
                bodies[1].linear_velocity, bodies[1].angular_velocity
            );
        }
    }
}

#[cfg(test)]
mod debug_friction {
    use super::*;
    use crate::body::BodySettings;
    use crate::mesh::TriMesh;
    use crate::shapes::Shape;
    use std::sync::Arc;

    /// Трение в чистом виде: куб на полу с начальной скоростью 1 м/с
    /// при μ=0.2 должен остановиться за ~0.51 с (31 шаг).
    #[test]
    #[ignore]
    fn debug_friction_slide() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 0.5, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(1.0, 0.0, 0.0);
        for i in 0..80 {
            ps.step(1.0 / 60.0);
            if i % 10 == 0 || i < 3 {
                let b = ps.body(BodyId(1)).unwrap();
                let (nc, acc) = ps.debug_contact_solver();
                println!(
                    "step {i}: x={:.4} vx={:.4} contacts={nc} acc_n={acc:.4}",
                    b.position.x, b.linear_velocity.x
                );
            }
        }
    }

    /// Перенос кинематик-платформой-тримешем: куб стоит, платформа
    /// ползёт +x — печать позиции и manifold'ов.
    #[test]
    #[ignore]
    fn debug_carry() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let (verts, indices) = crate::mesh::box_trimesh([0.0, 0.2, 0.0], [5.0, 0.2, 1.5]);
        ps.add_body(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Mesh {
                mesh: Arc::new(TriMesh::new(verts, indices)),
            },
            motion_type: MotionType::Kinematic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 0.95, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        for i in 0..40 {
            let x = 0.02 * (i as f32 + 1.0);
            ps.set_kinematic_pose(BodyId(0), Vec3::new(x, 0.0, 0.0), Quat::IDENTITY);
            ps.step(1.0 / 60.0);
            if i < 8 {
                // Прямой прогон narrow phase в обход шага: broad или narrow виноват?
                let (a, b) = (&ps.bodies()[0], &ps.bodies()[1]);
                let direct = crate::narrow::collide_bodies(a, b);
                let (nc, acc) = ps.debug_contact_solver();
                let (lv, _) = ps.debug_velocities(BodyId(1)).unwrap();
                println!(
                    "step {i}: manifolds={} contacts={nc} acc_n={acc:.4} lv={lv:?} direct={:?}",
                    ps.debug_manifolds().len(),
                    direct.map(|m| (m.points.len(), m.points[0].penetration)),
                );
            }
            if i % 5 == 0 {
                let b = ps.body(BodyId(1)).unwrap();
                let (lv, av) = ps.debug_velocities(BodyId(1)).unwrap();
                let info = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "pen{:.4}n{:?}pts{}",
                            m.points[0].penetration,
                            m.points[0].normal,
                            m.points.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "step {i}: cube=({:.3},{:.3},{:.3}) lv={lv:?} av={av:.3?} | {info}",
                    b.position.x, b.position.y, b.position.z
                );
            }
        }
    }
}

#[cfg(test)]
mod debug_joint2 {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    /// Один вызов solve_joint_channels на состоянии с малой rotation
    /// (после интеграции) — проверка канала вне шага.
    #[test]
    #[ignore]
    fn debug_joint_rotated_state() {
        let rot = Quat::from_rotation_z(-0.0023357118);
        let mut bodies = vec![
            Body::new(BodySettings {
                position: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
            Body::new(BodySettings {
                position: Vec3::new(1.0, 4.99766, -0.00017),
                rotation: rot,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: Some(2.0),
                user_id: 2,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
        ];
        // Состояние «после warm start» шага 1: пара vy=ωz=-0.2802.
        bodies[1].linear_velocity = Vec3::new(0.0, -0.28028572, 0.0);
        bodies[1].angular_velocity = Vec3::new(0.0, 0.0, -0.2802854);
        let mut j = JointData {
            body_a: 0,
            body_b: 1,
            kind: JointKind::Revolute,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::new(-1.0, 0.0, 0.0),
            axis_a: Vec3::Z,
            limits: None,
            q0: Quat::IDENTITY,
            acc: [0.0, 0.04671429, 0.0, 0.0, 0.0, 0.0],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        };
        for it in 0..3 {
            PhysicsSystem::solve_joint_channels(&mut bodies, &mut j, 1.0 / 60.0);
            println!(
                "iter {it}: lv={:?} av={:?} acc={:?}",
                bodies[1].linear_velocity, bodies[1].angular_velocity, j.acc
            );
        }
    }
}

#[cfg(test)]
mod v2_event_and_force_tests {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    fn floor_settings() -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    fn box_settings(y: f32, mass: f32) -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, y, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(mass),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Started при первом касании, повторных Started нет (покой).
    #[test]
    fn started_fires_once_on_landing() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(1.0, 1.0));
        let mut starts = 0;
        let mut first_impulse = 0.0f32;
        for _ in 0..120 {
            for ev in ps.step(DT) {
                if ev.kind == ContactEventKind::Started {
                    starts += 1;
                    if first_impulse == 0.0 {
                        first_impulse = ev.impulse;
                    }
                }
            }
        }
        assert_eq!(starts, 1, "одно касание — один Started");
        // Скорость удара из 0.5 м: √(2·9.81·0.5) ≈ 3.13, импульс ≈ m·v.
        assert!(
            first_impulse > 2.0 && first_impulse < 4.5,
            "импульс касания правдоподобен: {first_impulse}"
        );
    }

    /// Stopped при расхождении пар: пока тела бодрствуют, удаление пола
    /// даёт Stopped; после засыпания пара уже завершилась (Stopped ушёл на
    /// переходе в frozen) — удаление дубля не генерирует.
    #[test]
    fn stopped_fires_when_pair_separates() {
        // Сценарий 1: пары бодрствуют (ударные скорости, сна нет).
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(3.0, 1.0)); // падает, контакт ~шаг 42
        let mut touched = false;
        for _ in 0..120 {
            for ev in ps.step(DT) {
                if ev.kind == ContactEventKind::Started {
                    touched = true;
                }
            }
            if touched {
                break;
            }
        }
        assert!(touched, "был контакт");
        assert!(ps.remove_body(BodyId(0)));
        let stopped = ps
            .events
            .iter()
            .filter(|e| e.kind == ContactEventKind::Stopped)
            .count();
        assert_eq!(stopped, 1, "удаление пола будящей пары — Stopped");
        assert_eq!(
            (ps.events[0].body_a, ps.events[0].body_b),
            (0, 1),
            "Stopped по паре (пол, ящик)"
        );

        // Сценарий 2: покой → сон; Stopped приходит переходом в frozen.
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(0.5, 1.0));
        let mut sleep_stopped = 0;
        for _ in 0..90 {
            for ev in ps.step(DT) {
                if ev.kind == ContactEventKind::Stopped {
                    sleep_stopped += 1;
                }
            }
        }
        assert_eq!(sleep_stopped, 1, "засыпание завершило пару (Stopped×1)");
        // Повторных Stopped на frozen-шагах нет.
        for _ in 0..10 {
            for ev in ps.step(DT) {
                assert_ne!(ev.kind, ContactEventKind::Stopped, "без дублей");
            }
        }
    }

    /// apply_force тратится за шаг: двойная противогравитационная сила
    /// поднимает покоящийся ящик; без повторного вызова — падает.
    #[test]
    fn apply_force_lifts_and_channel_resets() {
        let g = Vec3::new(0.0, -9.81, 0.0);
        let mut ps = PhysicsSystem::new(g);
        ps.add_body(floor_settings());
        ps.add_body(box_settings(0.5, 2.0));
        for _ in 0..30 {
            ps.step(DT);
        }
        let rest_y = ps.body(BodyId(1)).unwrap().position.y;
        // Двойная против гравитации сила (m·g вверх × 2).
        let lift = -g * 2.0 * 2.0;
        for _ in 0..30 {
            assert!(ps.apply_force(BodyId(1), lift));
            ps.step(DT);
        }
        let lifted_y = ps.body(BodyId(1)).unwrap().position.y;
        assert!(
            lifted_y > rest_y + 0.5,
            "сила подняла ящик: rest={rest_y}, now={lifted_y}"
        );
        // Канал пуст: без apply_force ящик оседает обратно.
        for _ in 0..90 {
            ps.step(DT);
        }
        let settled_y = ps.body(BodyId(1)).unwrap().position.y;
        assert!(
            (settled_y - rest_y).abs() < 0.1,
            "канал сил не залип: вернулся к {settled_y}"
        );
    }

    /// apply_impulse — мгновенный скачок скорости Δv = J/m.
    #[test]
    fn apply_impulse_changes_velocity() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO); // без гравитации
        ps.add_body(box_settings(0.0, 2.0));
        assert!(ps.apply_impulse(BodyId(0), Vec3::new(2.0, 0.0, 0.0)));
        assert!((ps.body(BodyId(0)).unwrap().linear_velocity.x - 1.0).abs() < 1e-5);
        // Не-dynamic: отказ, мир не падает.
        assert!(!ps.apply_impulse(BodyId(9_999), Vec3::X));
        ps.step(DT);
        let x = ps.body(BodyId(0)).unwrap().position.x;
        assert!(
            (x - 1.0 * DT).abs() < 1e-4,
            "скорость проинтегрирована: x={x}"
        );
    }

    /// Сила на static/kinematic — отказ без паники.
    #[test]
    fn forces_reject_non_dynamic() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        assert!(!ps.apply_force(BodyId(0), Vec3::Y));
        assert!(!ps.apply_torque(BodyId(0), Vec3::Y));
        assert!(!ps.apply_impulse(BodyId(0), Vec3::Y));
        assert!(!ps.apply_angular_impulse(BodyId(0), Vec3::Y));
    }
}

#[cfg(test)]
mod v2_sleep_tests {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    fn floor_settings() -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    fn box_settings(pos: Vec3, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Диагностика сна: момент засыпания каждого яруса 3-стопки.
    #[test]
    #[ignore]
    fn debug_sleep_state() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 2));
        ps.add_body(box_settings(Vec3::new(0.0, 1.5, 0.0), 3));
        ps.add_body(box_settings(Vec3::new(0.0, 2.5, 0.0), 4));
        let mut slept_at = [None; 3];
        for i in 0..300 {
            ps.step(DT);
            if (160..250).contains(&i) && i % 5 == 0 {
                let mans: Vec<(u32, u32)> = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| (m.body_a, m.body_b))
                    .collect();
                let hist: Vec<(u32, u32)> =
                    ps.contact_history.iter().map(|&(a, b, _)| (a, b)).collect();
                println!(
                    "step {i}: mans={mans:?} hist={hist:?} steps={:?}",
                    [
                        ps.body(BodyId(1)).unwrap().sleep_steps,
                        ps.body(BodyId(2)).unwrap().sleep_steps,
                        ps.body(BodyId(3)).unwrap().sleep_steps,
                    ]
                );
            }
            for (k, id) in [BodyId(1), BodyId(2), BodyId(3)].iter().enumerate() {
                let b = ps.body(*id).unwrap();
                if b.sleeping && slept_at[k].is_none() {
                    slept_at[k] = Some(i);
                }
            }
        }
        println!("заснули на шагах: {slept_at:?}");
        for (name, id) in [("низ", BodyId(1)), ("сред", BodyId(2)), ("верх", BodyId(3))]
        {
            let b = ps.body(id).unwrap();
            println!(
                "{name}: lv={:?} av_len={:e} steps={} sleeping={}",
                b.linear_velocity,
                b.angular_velocity.length(),
                b.sleep_steps,
                b.sleeping
            );
        }
        println!("sleep_islands: {:?}", ps.sleep_islands);
        ps.apply_impulse(BodyId(3), Vec3::new(2.0, 0.0, 0.0));
        println!(
            "после импульса: {:?}",
            (1..4)
                .map(|i| ps.body(BodyId(i)).unwrap().sleeping)
                .collect::<Vec<_>>()
        );
        println!("sleep_islands после: {:?}", ps.sleep_islands);
    }

    /// Покоящийся ящик засыпает; импульс будит его сразу (до шага).
    #[test]
    fn resting_box_falls_asleep_and_impulse_wakes() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 2));
        for _ in 0..120 {
            ps.step(DT);
        }
        assert!(ps.is_sleeping(BodyId(1)), "ящик в покое уснул");
        let y_asleep = ps.body(BodyId(1)).unwrap().position.y;
        // Спит дальше: поза не дрейфует под гравитацией.
        for _ in 0..60 {
            ps.step(DT);
        }
        assert_eq!(
            ps.body(BodyId(1)).unwrap().position.y,
            y_asleep,
            "спящий не интегрируется"
        );
        assert!(ps.apply_impulse(BodyId(1), Vec3::new(0.5, 0.0, 0.0)));
        assert!(!ps.is_sleeping(BodyId(1)), "импульс будит немедленно");
    }

    /// Удар по верхнему ящику пары будит оба (один спящий остров).
    #[test]
    fn sleeping_stack_wakes_from_impact() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        // Тело 0 — пол; пара — тела 1 (низ) и 2 (верх).
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 10));
        ps.add_body(box_settings(Vec3::new(0.0, 1.5, 0.0), 11));
        for _ in 0..300 {
            ps.step(DT);
        }
        // Пара должна уснуть ОДНИМ островом (если разъехалась — сценарий
        // выродился, см. debug_sleep_state).
        let record = ps
            .sleep_islands
            .iter()
            .find(|m| m.len() > 1 && m.contains(&2))
            .expect("пара уснула одним островом");
        assert!(record.contains(&1), "остров пары: низ+верх");
        // Снаряд в верхний ящик.
        ps.apply_impulse(BodyId(2), Vec3::new(2.0, 0.0, 0.0));
        assert!(
            [1, 2].iter().all(|&i| !ps.is_sleeping(BodyId(i))),
            "удар будит весь остров пары"
        );
        for _ in 0..30 {
            ps.step(DT);
        }
        let moved = ps.body(BodyId(2)).unwrap().position.x;
        assert!(moved > 0.05, "верхний ящик сдвинут ударом: {moved}");
    }

    /// Контакт с бодрствующим будит спящего (снаряд падает на спящий ящик).
    #[test]
    fn contact_with_awake_wakes_sleeping() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 2)); // нижний
        for _ in 0..150 {
            ps.step(DT);
        }
        assert!(ps.is_sleeping(BodyId(1)), "нижний уснул");
        // Снаряд появляется над спящим — падает и будит контактом.
        ps.add_body(box_settings(Vec3::new(0.0, 3.0, 0.0), 3));
        let mut wake_step = None;
        for step in 0..240 {
            ps.step(DT);
            if !ps.is_sleeping(BodyId(1)) {
                wake_step = Some(step);
                break;
            }
        }
        assert!(
            wake_step.is_some(),
            "падение снаряда разбудило спящего контактом"
        );
    }

    /// Стресс: 200 ящиков сеткой засыпают все; шаг в сне существенно
    /// дешевле шага на старте (narrow+solve пропускаются).
    #[test]
    fn stress_200_bodies_sleep_and_step_cheaper() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(25.0, 0.1, 25.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        // Сетка 20×20 = 400 ящиков монослоем на полу (без стопок:
        // стопки при оседании скользят и будят соседей — для тайминга
        // нужен чистый «все спят vs все бодрствуют»).
        let mut uid = 100u64;
        for ix in 0..20 {
            for iz in 0..20 {
                let x = ix as f32 * 2.2 - 21.0;
                let z = iz as f32 * 2.2 - 21.0;
                ps.add_body(box_settings(Vec3::new(x, 0.5, z), uid));
                uid += 1;
            }
        }
        assert_eq!(ps.body_count(), 1 + 400);

        // Замер медианы серии шагов (мс/шаг): 3 серии по n, медиана.
        let time_steps = |ps: &mut PhysicsSystem, n: usize| {
            let mut times = Vec::new();
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                for _ in 0..n {
                    ps.step(DT);
                }
                times.push(t0.elapsed().as_secs_f64() / n as f64);
            }
            times.sort_by(|a, b| a.total_cmp(b));
            times[1]
        };
        // Фаза 1: всё бодрствует (шаги 0..30 — засыпание раньше ~31 шага
        // невозможно: счётчику нужно 30 тихих шагов). Контакты с полом
        // рождаются и решаются.
        let t_awake = time_steps(&mut ps, 10);

        // Фаза 2: досыпаем до полного сна (бюджет с запасом).
        let mut slept = 0;
        for _ in 0..600 {
            ps.step(DT);
            slept = (1..ps.body_count() as u32)
                .filter(|&i| ps.is_sleeping(BodyId(i)))
                .count();
            if slept == 400 {
                break;
            }
        }
        assert_eq!(slept, 400, "все 400 ящиков уснули");
        // Фаза 2: frozen-шаги (narrow/solve/islands пропущены).
        let t_asleep = time_steps(&mut ps, 20);
        assert!(
            t_asleep < t_awake * 0.5,
            "шаг в сне дешевле: awake={t_awake:.3e}s asleep={t_asleep:.3e}s"
        );
    }
}

#[cfg(test)]
mod v2_ccd_tests {
    use super::*;
    use crate::body::BodySettings;
    use crate::mesh::TriMesh;
    use crate::shapes::Shape;
    use std::sync::Arc;

    const DT: f32 = 1.0 / 60.0;

    fn settings(shape: Shape, pos: Vec3, motion_type: MotionType, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Стрела-ящик 50 м/с не пролетает сквозь тонкую стену 0.2
    /// (спекулятивный контакт останавливает в том же шаге).
    #[test]
    fn fast_box_stopped_by_thin_wall() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        // Стена 0.2 толщиной: центр x=0, грани ±0.1.
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(0.1, 2.0, 2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        // Стрела 0.1 толщиной с x=-2, скорость 50 м/с (+X).
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::splat(0.05),
            },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for _ in 0..30 {
            ps.step(DT);
        }
        let b = ps.body(BodyId(1)).unwrap();
        assert!(
            b.position.x < -0.05,
            "стрела не прошла сквозь стену: x={}",
            b.position.x
        );
        assert!(
            b.linear_velocity.x <= 0.1,
            "скорость по X погашена: {}",
            b.linear_velocity.x
        );
    }

    /// Быстрая сфера против той же стены (покрытие сфер).
    #[test]
    #[ignore]
    fn debug_fast_sphere_steps() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(0.1, 2.0, 2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Sphere { radius: 0.05 },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for i in 0..8 {
            ps.step(DT);
            let b = ps.body(BodyId(1)).unwrap();
            let mans: Vec<String> = ps
                .debug_manifolds()
                .iter()
                .map(|m| {
                    format!(
                        "({},{})pen{:.4}n{:?}",
                        m.body_a, m.body_b, m.points[0].penetration, m.points[0].normal
                    )
                })
                .collect();
            println!(
                "step {i}: x={:.4} vx={:.2} | {}",
                b.position.x,
                b.linear_velocity.x,
                mans.join(" ")
            );
        }
    }

    /// Быстрая сфера против той же стены (покрытие сфер).
    #[test]
    fn fast_sphere_stopped_by_thin_wall() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(0.1, 2.0, 2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Sphere { radius: 0.05 },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for _ in 0..30 {
            ps.step(DT);
        }
        let b = ps.body(BodyId(1)).unwrap();
        assert!(
            b.position.x < -0.05,
            "сфера не прошла сквозь стену: x={}",
            b.position.x
        );
    }

    /// Быстрый ящик против тримеш-стены — субшаговый откат (clamping).
    #[test]
    fn fast_box_stopped_by_mesh_wall() {
        // Тонкий тримеш-бокс 0.2×4×4 (центр в нуле).
        let (verts, indices) = crate::mesh::box_trimesh([0.0, 0.0, 0.0], [0.1, 2.0, 2.0]);
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        ps.add_body(settings(
            Shape::Mesh {
                mesh: Arc::new(TriMesh::new(verts, indices)),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::splat(0.05),
            },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for _ in 0..30 {
            ps.step(DT);
        }
        let b = ps.body(BodyId(1)).unwrap();
        assert!(
            b.position.x < -0.05,
            "ящик не прошел сквозь меш-стену: x={}",
            b.position.x
        );
    }

    /// Медленное тело не задевает CCD-путь (регресс: обычный контакт).
    #[test]
    fn slow_body_unaffected_by_ccd_path() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            Vec3::new(0.0, -0.1, 0.0),
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::new(0.0, 1.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        for _ in 0..120 {
            ps.step(DT);
        }
        let y = ps.body(BodyId(1)).unwrap().position.y;
        assert!((y - 0.5).abs() < 0.05, "обычное падение не сломано: y={y}");
    }
}

#[cfg(test)]
mod v2_mt_tests {
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    /// Локализация расхождения MT vs single: первый расходящийся шаг.
    #[test]
    #[ignore]
    fn debug_mt_divergence() {
        let build = || {
            let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
            ps.add_body(BodySettings {
                position: Vec3::new(0.0, -0.1, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::new(10.0, 0.1, 10.0),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            });
            for i in 0..4 {
                ps.add_body(BodySettings {
                    position: Vec3::new(i as f32 * 3.0, 0.6, 0.0),
                    rotation: Quat::IDENTITY,
                    shape: Shape::Box {
                        half: Vec3::splat(0.5),
                    },
                    motion_type: MotionType::Dynamic,
                    friction: 0.2,
                    restitution: 0.0,
                    mass_override: Some(1.0),
                    user_id: 100 + i,
                    collision_layer: 0,
                    layer_mask: 0xFFFF,
                    is_sensor: false,
                });
            }
            ps
        };
        let mut single = build();
        let mut mt = build();
        mt.set_threads(4);
        for step in 0..60 {
            single.step(DT);
            mt.step(DT);
            for i in 0..single.body_count() as u32 {
                let a = single.body(BodyId(i)).unwrap();
                let b = mt.body(BodyId(i)).unwrap();
                if a.position != b.position || a.linear_velocity != b.linear_velocity {
                    let (ca, aa) = single.debug_contact_solver();
                    let (cb, ab) = mt.debug_contact_solver();
                    println!(
                        "diverge step {step} body {i}:\n  single p={:?} v={:?} contacts={ca} acc={aa:.5}\n  mt     p={:?} v={:?} contacts={cb} acc={ab:.5}",
                        a.position, a.linear_velocity, b.position, b.linear_velocity
                    );
                    let ma: Vec<String> = single
                        .debug_manifolds()
                        .iter()
                        .map(|m| {
                            format!(
                                "({},{})pen{:.4}",
                                m.body_a, m.body_b, m.points[0].penetration
                            )
                        })
                        .collect();
                    let mb: Vec<String> = mt
                        .debug_manifolds()
                        .iter()
                        .map(|m| {
                            format!(
                                "({},{})pen{:.4}",
                                m.body_a, m.body_b, m.points[0].penetration
                            )
                        })
                        .collect();
                    println!("manifolds single: {ma:?}\nmanifolds mt:     {mb:?}");
                    panic!("расхождение");
                }
            }
        }
        println!("60 шагов бит-в-бит совпали");
    }

    fn build_drop_scene() -> PhysicsSystem {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(40.0, 0.1, 40.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        // 500 ящиков решёткой (5 слоёв по 100) — много островов на старте.
        let mut uid = 100u64;
        for layer in 0..5 {
            for ix in 0..10 {
                for iz in 0..10 {
                    ps.add_body(BodySettings {
                        position: Vec3::new(
                            ix as f32 * 2.2 - 10.0,
                            0.6 + layer as f32 * 1.05,
                            iz as f32 * 2.2 - 10.0,
                        ),
                        rotation: Quat::IDENTITY,
                        shape: Shape::Box {
                            half: Vec3::splat(0.5),
                        },
                        motion_type: MotionType::Dynamic,
                        friction: 0.2,
                        restitution: 0.0,
                        mass_override: Some(1.0),
                        user_id: uid,
                        collision_layer: 0,
                        layer_mask: 0xFFFF,
                        is_sensor: false,
                    });
                    uid += 1;
                }
            }
        }
        ps
    }

    fn run_and_collect(ps: &mut PhysicsSystem, steps: usize) -> Vec<(u64, Vec3)> {
        let mut out = Vec::new();
        for _ in 0..steps {
            ps.step(DT);
            ps.take_pending_events();
        }
        for &g in &ps.body_indices() {
            let b = ps.body(BodyId(g)).unwrap();
            out.push((b.user_id, b.position));
        }
        out
    }

    /// Многопоточный шаг бит-в-бит повторяет однопоточный (острова
    /// независимы; порядок операций внутри острова тот же).
    #[test]
    fn multithreaded_step_matches_single_thread_bit_exact() {
        // Быстрая локализация: расхождение с первого шага или накопление?
        for steps in [5, 10, 15, 20, 25, 30, 40, 60, 90] {
            let single = {
                let mut ps = build_drop_scene();
                run_and_collect(&mut ps, steps)
            };
            let mt = {
                let mut ps = build_drop_scene();
                ps.set_threads(4);
                run_and_collect(&mut ps, steps)
            };
            for ((ia, pa), (ib, pb)) in single.iter().zip(mt.iter()) {
                assert_eq!(ia, ib, "порядок тел совпадает (steps={steps})");
                assert_eq!(
                    pa, pb,
                    "позы бит-в-бит: id {ia}, steps={steps}\n single={pa:?}\n mt={pb:?}"
                );
            }
        }
    }

    /// Бенчмарк плана: падение 500 ящиков ускоряется с потоками.
    /// Генеральный прогон (обе фазы по сериям, медиана).
    #[test]
    fn bench_500_boxes_falls_faster_with_threads() {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(8);
        if threads < 4 {
            eprintln!("ядра < 4 — пропуск бенчмарка");
            return;
        }
        let time = |mt: bool| {
            let mut ps = build_drop_scene();
            if mt {
                ps.set_threads(threads);
            }
            // Разогрев 5 шагов вне замера.
            for _ in 0..5 {
                ps.step(DT);
            }
            let mut times = Vec::new();
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                for _ in 0..40 {
                    ps.step(DT);
                }
                times.push(t0.elapsed().as_secs_f64() / 40.0);
            }
            times.sort_by(|a, b| a.total_cmp(b));
            times[1]
        };
        let single = time(false);
        let mt = time(true);
        eprintln!("500 ящиков: 1 поток {single:.3e} с/шаг, {threads} потоков {mt:.3e} с/шаг");
        assert!(
            mt < single * 0.75,
            "ускорение недостаточно: single={single:.3e} mt={mt:.3e}"
        );
    }
}

#[cfg(test)]
mod v2_robustness_tests {
    use super::*;
    use crate::body::BodySettings;
    use crate::mesh::TriMesh;
    use crate::shapes::Shape;
    use std::sync::Arc;

    const DT: f32 = 1.0 / 60.0;

    /// Ящик на тонком меш-слебе: edge-edge контакты (В2-5) дают
    /// manifold больше одной точки — стабильность на тонких стенах.
    #[test]
    fn box_on_mesh_slab_has_edge_contacts() {
        // Слеб 2×0.1×2 (тримеш-бокс).
        let (verts, indices) = crate::mesh::box_trimesh([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]);
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Mesh {
                mesh: Arc::new(TriMesh::new(verts, indices)),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 0.6, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        let mut max_points = 0;
        let mut rest_y = 0.0;
        for _ in 0..60 {
            ps.step(DT);
            for m in ps.debug_manifolds() {
                max_points = max_points.max(m.points.len());
            }
            rest_y = ps.body(BodyId(1)).unwrap().position.y;
        }
        assert!(
            (rest_y - 0.5).abs() < 0.08,
            "ящик лежит на слебе: y={rest_y}"
        );
        assert!(
            max_points >= 2,
            "edge-edge контакты добавляют точки (manifold {max_points} ≥ 2)"
        );
    }
}

#[cfg(test)]
mod v2_actuator_tests {
    //! Моторы и пружины джойнтов (В2-6).
    use super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    fn add_box(ps: &mut PhysicsSystem, pos: Vec3, mass: f32, dynamic: bool) -> BodyId {
        ps.add_body(BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: if dynamic {
                MotionType::Dynamic
            } else {
                MotionType::Static
            },
            friction: 0.2,
            restitution: 0.0,
            mass_override: if dynamic { Some(mass) } else { None },
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    /// Статичная точка опоры: МАЛЕНЬКИЙ бокс (half=0.1) в начале
    /// координат. Брусок крепится плечом 0.7 (ближняя грань на дистанции
    /// 0.2 от оси — дальше диагонали опоры 0.141): ни в покое, ни при
    /// размахе контакта с опорой нет — иначе контакт дрался бы с
    /// twist-каналом джойнта каждую итерацию.
    fn add_anchor(ps: &mut PhysicsSystem) -> BodyId {
        ps.add_body(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.1),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    /// Плечо маятника (центр бруска) и локальный якорь бруска.
    const ARM: f32 = 0.7;
    const ANCHOR_B: Vec3 = Vec3::new(-0.7, 0.0, 0.0);

    /// Угол шарнира Revolute между a и b (та же формула, что в лимитах
    /// и актуаторах).
    fn hinge_angle(ps: &PhysicsSystem, ji: usize) -> f32 {
        let j = &ps.joints()[ji];
        let a = &ps.bodies[j.body_a as usize];
        let b = &ps.bodies[j.body_b as usize];
        let q_rel = a.rotation.inverse() * b.rotation;
        let q_delta = q_rel * j.q0.inverse();
        let axis_w = a.rotation * j.axis_a;
        let twist = axis_w.dot(Vec3::new(q_delta.x, q_delta.y, q_delta.z));
        2.0 * twist.atan2(q_delta.w)
    }

    /// Маятник: статика-стойка в начале координат, брусок (m=2) на
    /// шарнире с осью Z. Якоря СОВПАДАЮТ в начале координат (как в
    /// реальных сценах: b центрирован так, что его локальный якорь
    /// (-0.5,0,0) сидит в точке шарнира) — иначе позиционный снап
    /// несовпавших якорей порождает тепловой импульс. В покое брусок
    /// горизонтален, центр на +X. Гравитация крутит его вниз; мотор с
    /// целевым углом 0 обязан держать почти горизонт.
    #[test]
    fn motor_holds_pendulum_against_gravity() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(ARM, 0.0, 0.0), 2.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 0.0,
                target_position: Some(0.0),
                position_gain: 12.0,
                max_torque: 500.0,
            })
        ));
        for _ in 0..240 {
            ps.step(DT);
        }
        let theta = hinge_angle(&ps, 0);
        assert!(
            theta.abs() < 0.15,
            "мотор держит брусок против гравитации: |θ| = {}",
            theta.abs()
        );
        // И контроль: без мотора брусок свисает вниз (θ → −π/2). Маятник
        // осциллирует — меряем наиболее низкую точку качания, а не снимок
        // в фиксированный момент.
        let mut ps2 = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a2 = add_anchor(&mut ps2);
        let b2 = add_box(&mut ps2, Vec3::new(ARM, 0.0, 0.0), 2.0, true);
        assert!(ps2.add_joint(
            a2,
            b2,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None
        ));
        let mut min_theta = 0.0f32;
        for _ in 0..240 {
            ps2.step(DT);
            min_theta = min_theta.min(hinge_angle(&ps2, 0));
        }
        assert!(
            min_theta < -1.2,
            "без мотора маятник проходит низ дуги: min θ = {min_theta}"
        );
    }

    /// Скоростной режим: без гравитации мотор разгоняет брусок до
    /// target_velocity ≈ 2 рад/с вокруг оси шарнира.
    #[test]
    fn motor_spins_to_target_velocity() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(ARM, 0.0, 0.0), 1.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 2.0,
                target_position: None,
                position_gain: 0.0,
                max_torque: 100.0,
            })
        ));
        for _ in 0..240 {
            ps.step(DT);
        }
        let j = &ps.joints()[0];
        let w_rel = (ps.bodies[j.body_a as usize].angular_velocity
            - ps.bodies[j.body_b as usize].angular_velocity)
            .dot(j.axis_a);
        assert!(
            (w_rel + 2.0).abs() < 0.2,
            "относительная скорость ≈ −2 рад/с (b крутится +): {w_rel}"
        );
    }

    /// Пружина на Spherical: выведенное из q0 тело возвращается и при
    /// критическом демпфировании не раскачивается. Без гравитации:
    /// равновесие пружины — ровно q0 (с гравитацией был бы статический
    /// прогиб, смешивающий проверку).
    #[test]
    fn spring_returns_and_damps_pendulum() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_anchor(&mut ps);
        // b создан повёрнутым на 60° вокруг Z — q0 фиксирует именно это
        // смещение, пружина тянет к нему (а не к нулевой ориентации).
        // Якорь b в начале координат (совпадает с якорем a).
        let rot0 = Quat::from_axis_angle(Vec3::Z, 1.047);
        let b = ps.add_body(BodySettings {
            position: rot0 * Vec3::new(ARM, 0.0, 0.0),
            rotation: rot0,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Spherical,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::X,
            None
        ));
        assert!(ps.set_joint_spring(
            0,
            Some(JointSpring {
                frequency: 1.5,
                damping: 1.0,
                max_torque: 0.0
            })
        ));
        // Резкий поворот b на +50° относительно q0 — со сдвигом позиции
        // так, чтобы якорь остался в точке шарнира (без снапа-провала).
        let rot1 = Quat::from_axis_angle(Vec3::Z, 0.873) * rot0;
        ps.bodies[b.0 as usize].rotation = rot1;
        ps.bodies[b.0 as usize].position = rot1 * Vec3::new(ARM, 0.0, 0.0);
        let mut max_dev = 0.0f32;
        for _ in 0..360 {
            ps.step(DT);
            // Отклонение от q0 (мировой угол поворота b против a·q0).
            let j = &ps.joints()[0];
            let a_rot = ps.bodies[j.body_a as usize].rotation;
            let b_rot = ps.bodies[j.body_b as usize].rotation;
            let q_err = (a_rot * j.q0) * b_rot.inverse();
            let dev = 2.0 * q_err.xyz().length().atan2(q_err.w.abs());
            max_dev = max_dev.max(dev);
        }
        let j = &ps.joints()[0];
        let a_rot = ps.bodies[j.body_a as usize].rotation;
        let b_rot = ps.bodies[j.body_b as usize].rotation;
        let q_err = (a_rot * j.q0) * b_rot.inverse();
        let dev_final = 2.0 * q_err.xyz().length().atan2(q_err.w.abs());
        assert!(
            max_dev > 0.2,
            "пружина реально двигает тело (max отклонение {max_dev})"
        );
        assert!(
            dev_final < 0.05,
            "пружина вернула тело к q0: остаток {dev_final}"
        );
    }

    /// max_torque = 0 у мотора: кламп импульса нулевой — привод ничего
    /// не двигает (документируем семантику «0 = выключен»).
    #[test]
    fn motor_zero_max_torque_does_nothing() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(ARM, 0.0, 0.0), 1.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 5.0,
                target_position: None,
                position_gain: 0.0,
                max_torque: 0.0,
            })
        ));
        for _ in 0..60 {
            ps.step(DT);
        }
        let w = ps.bodies[b.0 as usize].angular_velocity.length();
        assert!(w < 1e-3, "мотор с max_torque=0 не крутит: |ω| = {w}");
    }

    /// Джойнт с активным мотором не даёт острову заснуть (привод двери
    /// не «замерзает» через SLEEP_STEPS шагов).
    #[test]
    fn motor_keeps_island_awake() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(1.0, 0.0, 0.0), 1.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 0.0,
                target_position: None,
                position_gain: 0.0,
                max_torque: 0.0, // даже «пустой» мотор держит бодрствование
            })
        ));
        for _ in 0..(SLEEP_STEPS as usize + 60) {
            ps.step(DT);
        }
        assert!(!ps.is_sleeping(b), "тело с активным мотором не засыпает");
    }

    /// Слои коллизий (ПР3): выключенная ячейка матрицы роняет пару —
    /// manifold'ов нет и динамики в разных островах; включённая ячейка
    /// даёт контакт и общий остров. Фильтр одноточечный (оба пути
    /// narrow phase едут по одному вектору пар).
    #[test]
    fn layer_matrix_filters_pairs_and_islands() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_box(&mut ps, Vec3::new(0.0, 0.0, 0.0), 0.5, true);
        let b = add_box(&mut ps, Vec3::new(0.0, 0.9, 0.0), 0.5, true);
        ps.body_mut(a).unwrap().collision_layer = 0;
        ps.body_mut(b).unwrap().collision_layer = 1;
        // Матрица: 0 ↔ 1 выключено (симметрично, как нормализует проект).
        let mut masks = [0xFFFFu16; 16];
        masks[0] &= !(1 << 1);
        masks[1] &= !(1 << 0);
        ps.set_layer_masks(masks);
        for _ in 0..4 {
            ps.step(DT);
        }
        assert!(
            ps.debug_manifolds().is_empty(),
            "пары слоёв 0/1 нет — manifold'ов нет"
        );
        let (ia, ib) = (ps.body(a).unwrap().island, ps.body(b).unwrap().island);
        assert_ne!(ia, ib, "острова раздельны: {ia} vs {ib}");
        // Включаем ячейку — контакт и общий остров. Солвер разводит
        // кубы за несколько шагов — фиксируем факт контакта на фазе.
        ps.set_layer_masks([0xFFFF; 16]);
        let (mut contacted, mut same_island) = (false, false);
        for _ in 0..4 {
            ps.step(DT);
            contacted |= !ps.debug_manifolds().is_empty();
            same_island |= ps.body(a).unwrap().island == ps.body(b).unwrap().island;
        }
        assert!(contacted, "ячейка включена — контакт есть");
        assert!(same_island, "общий остров у пары с контактом");
    }
}

#[cfg(test)]
mod v2_bench_tests;

#[cfg(test)]
mod shape_stability_tests {
    use super::*;
    use crate::body::BodySettings;

    fn settings(shape: Shape, pos: Vec3, motion_type: MotionType) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Динамический цилиндр падает на статический ящичный пол и оседает.
    /// shortcut: единичный GJK-контакт (общий fallback narrow.rs) — оседание
    /// менее стабильно, чем у бокса (клиппинг граней); эскалация — парный
    /// cylinder_box по образцу capsule_box, если покой «плывёт» в сценах.
    #[test]
    fn dynamic_cylinder_settles_on_static_floor() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.5, 5.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            MotionType::Static,
        ));
        let cyl = sys.add_body(settings(
            Shape::Cylinder {
                half_height: 0.5,
                radius: 0.5,
            },
            Vec3::new(0.0, 2.0, 0.0),
            MotionType::Dynamic,
        ));
        for _ in 0..300 {
            sys.step(1.0 / 60.0);
        }
        let b = sys.body(cyl).expect("тело живо");
        // Осел на полу: нижняя кромка ~0 (пенетрации в пол нет), не укатился.
        assert!(
            b.position.y > 0.3 && b.position.y < 0.7,
            "цилиндр осел на полу: y={}",
            b.position.y
        );
        assert!(
            b.position.x.abs() < 0.3 && b.position.z.abs() < 0.3,
            "не укатился: {:?}",
            b.position
        );
        assert!(
            b.linear_velocity.length() < 0.5,
            "успокоился: v={:?}",
            b.linear_velocity
        );
    }

    /// Конус падает базой вниз на низкую высоту и оседает.
    #[test]
    fn dynamic_cone_settles_on_static_floor() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.5, 5.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            MotionType::Static,
        ));
        let cone = sys.add_body(settings(
            Shape::Cone {
                half_height: 0.5,
                radius: 0.5,
            },
            Vec3::new(0.0, 1.2, 0.0),
            MotionType::Dynamic,
        ));
        for _ in 0..300 {
            sys.step(1.0 / 60.0);
        }
        let b = sys.body(cone).expect("тело живо");
        // База на полу: низ ~0 (база в −hh от центра, CoM ниже геомцентра).
        assert!(
            b.position.y > 0.2 && b.position.y < 0.8,
            "конус осел на полу: y={}",
            b.position.y
        );
        assert!(
            b.position.x.abs() < 0.3 && b.position.z.abs() < 0.3,
            "не укатился: {:?}",
            b.position
        );
        assert!(
            b.linear_velocity.length() < 0.5,
            "успокоился: v={:?}",
            b.linear_velocity
        );
    }
}

#[cfg(test)]
mod sensor_tests {
    use super::*;
    use crate::body::BodySettings;

    fn settings(shape: Shape, pos: Vec3, motion_type: MotionType) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Сенсор-объём: сфера проваливается насквозь, Started/Stopped fire,
    /// импульса нет (пустое ограничение — солвер не решал).
    #[test]
    fn dynamic_body_falls_through_sensor_with_events() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        // Сенсорный объём 4×4×4, центр y=0 (снизу −2, сверху 2).
        let trigger = sys.add_body(BodySettings {
            is_sensor: true,
            ..settings(
                Shape::Box {
                    half: Vec3::splat(2.0),
                },
                Vec3::new(0.0, 0.0, 0.0),
                MotionType::Static,
            )
        });
        let ball = sys.add_body(settings(
            Shape::Sphere { radius: 0.5 },
            Vec3::new(0.0, 6.0, 0.0),
            MotionType::Dynamic,
        ));
        let mut saw_start = false;
        let mut start_impulse = 0.0f32;
        let mut saw_stop = false;
        let mut fell_through = false;
        for step in 0..600 {
            let events = sys.step(1.0 / 60.0);
            for e in events {
                if e.body_a == trigger.0 || e.body_b == trigger.0 {
                    match e.kind {
                        ContactEventKind::Started => {
                            saw_start = true;
                            start_impulse = e.impulse;
                        }
                        ContactEventKind::Stopped => saw_stop = true,
                    }
                }
            }
            let y = sys.body(ball).expect("тело живо").position.y;
            if step > 60 && y < -3.0 {
                fell_through = true;
                break;
            }
        }
        assert!(saw_start, "Started сенсора fire");
        assert!(saw_stop, "Stopped сенсора fire");
        assert!(start_impulse.abs() < 1e-6, "импульс сенсора 0: {start_impulse}");
        assert!(fell_through, "сфера провалилась сквозь триггер");
    }

    /// Сенсор-сенсор: пары не строятся — событий нет.
    #[test]
    fn sensor_sensor_pair_is_silent() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let sensorize = |s: BodySettings| BodySettings {
            is_sensor: true,
            ..s
        };
        sys.add_body(sensorize(settings(
            Shape::Box {
                half: Vec3::splat(2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
        )));
        // Kinematic-сенсор опускается внутрь статического.
        sys.add_body(sensorize(settings(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::new(0.0, 3.0, 0.0),
            MotionType::Kinematic,
        )));
        let mut any_event = false;
        for _ in 0..120 {
            let events = sys.step(1.0 / 60.0);
            if !events.is_empty() {
                any_event = true;
            }
        }
        assert!(!any_event, "сенсор-сенсор молчит");
    }

    /// Лучи не видят сенсоры.
    #[test]
    fn cast_ray_ignores_sensors() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(BodySettings {
            is_sensor: true,
            ..settings(
                Shape::Box {
                    half: Vec3::splat(2.0),
                },
                Vec3::ZERO,
                MotionType::Static,
            )
        });
        // Луч горизонтально через центр сенсора — промах.
        let hit = sys.cast_ray(Vec3::new(-5.0, 0.0, 0.0), Vec3::X, 100.0, None, 0xFFFF);
        assert!(hit.is_none(), "сенсор прозрачен для луча");
        // Контроль: твёрдый бокс на том же месте бьётся.
        sys.add_body(settings(
            Shape::Box {
                half: Vec3::splat(2.0),
            },
            Vec3::new(0.0, 10.0, 0.0),
            MotionType::Static,
        ));
        let hit = sys.cast_ray(Vec3::new(-5.0, 10.0, 0.0), Vec3::X, 100.0, None, 0xFFFF);
        assert!(hit.is_some(), "твёрдое тело бьётся лучом");
    }

    /// Сенсор не будит спящее тело: спящая сфера внутри триггер-объёма
    /// остаётся спящей (манифолд есть, пробуждения нет).
    #[test]
    fn sensor_does_not_wake_sleeping_body() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = sys.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.5, 5.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            MotionType::Static,
        ));
        let ball = sys.add_body(settings(
            Shape::Sphere { radius: 0.5 },
            Vec3::new(0.0, 2.0, 0.0),
            MotionType::Dynamic,
        ));
        // Осыпание и засыпание на полу.
        for _ in 0..600 {
            sys.step(1.0 / 60.0);
        }
        assert!(
            sys.body(ball).expect("тело живо").sleeping,
            "сфера уснула на полу"
        );
        // Сенсор накрывает спящую сферу сверху.
        let trigger = sys.add_body(BodySettings {
            is_sensor: true,
            ..settings(
                Shape::Box {
                    half: Vec3::splat(2.0),
                },
                Vec3::new(0.0, 3.0, 0.0),
                MotionType::Static,
            )
        });
        let _ = floor;
        for _ in 0..60 {
            sys.step(1.0 / 60.0);
            assert!(
                sys.body(ball).expect("тело живо").sleeping,
                "сенсор не будит спящую сферу"
            );
        }
        let _ = trigger;
    }
}
