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
use crate::solver::{
    prepare_contacts, solve_position_contacts, solve_position_joints, swing_twist_decompose,
    CachedContactPoint, ContactConstraint, JointData, JointKind, JointMotor, JointSpring,
    POSITION_ITERATIONS, VELOCITY_ITERATIONS,
};
use crate::stats::StepStats;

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
/// Контактная персистентность (В2-13): точка warm-start кэша живёт
/// столько шагов без подтверждения narrow phase. За это время пара,
/// потерявшая касание на шаг (миграция контакта по стыку соседних тел,
/// микроотрыв при качке), восстанавливает manifold с нулевой глубиной
/// (гасит сближение, не теряет накопленный импульс) — как удержание
/// точек в ContactConstraintManager Jolt.
const CONTACT_RETAIN_STEPS: u8 = 4;

/// Полный оперативный снимок состояния симуляции (в памяти).
/// Содержит тела/формы, связи, накопленные импульсы, контакты, сон,
/// кэш narrow phase и тайминг. При восстановлении BVH пересоздаётся
/// из сохранённых world AABB. Конфигурация worker pool не входит в
/// состояние симуляции.
#[derive(Clone)]
pub struct PhysicsSnapshot {
    gravity: Vec3,
    bodies: Vec<Body>,
    free: Vec<u32>,
    manifolds: Vec<ContactManifold>,
    joints: Vec<JointData>,
    cache: HashMap<CollisionPair, Vec<CachedContactPoint>>,
    prev_contacts: Vec<CollisionPair>,
    events: Vec<ContactEvent>,
    sleep_islands: Vec<Vec<u32>>,
    contact_history: Vec<(u32, u32, u32)>,
    step_counter: u32,
    broadphase_dirty: bool,
    layer_masks: [u16; 16],
}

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

// === этап R11: механический вынос из world.rs без изменения логики ===
pub(crate) mod query;
mod step;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod v2_bench_tests;

pub(crate) use query::*;
pub use query::{OverlapHit, QueryFilter, ShapeCastHit};
