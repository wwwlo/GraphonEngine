//! graphon_jolt: порт ядра Jolt Physics (C++) на чистый Rust.
//!
//! Портирован только основной функционал (жёсткие тела): интеграция,
//! динамическое AABB-дерево (broad phase), narrow phase (SAT/клиппинг
//! примитивов, GJK/EPA для выпуклых, BVH-тримеш), острова, soft-constraint
//! солвер с warm starting (матчинг по feature-id), джойнты
//! (fixed/point/hinge), виртуальный персонаж-капсула, рейкасты (Hull —
//! точный GJK-каст), события контактов (Started/Stopped с импульсом),
//! канальные внешние силы, сон островов (frozen path), CCD
//! (спекулятивные контакты + откат против мешей), многопоточность
//! островов (set_threads, бит-в-бит однопоточный результат). НЕ входит:
//! транспорт/soft body/ragdoll, double precision.
//!
//! Математика — скалярный f32 (Real) поверх glam: детерминизм прежде
//! SIMD (переносимость бит-в-бит между платформами не гарантируется —
//! тот же уровень, что у оригинального Jolt). Порядок обхода тел —
//! индексный массив в порядке вставки, без HashMap в горячем цикле.

pub mod baseline;
pub mod body;
pub mod broad;
pub mod ccd;
pub mod character;
pub mod gjk;
pub mod island;
pub mod jobs;
pub mod math;
pub mod mesh;
pub mod narrow;
pub mod scenes;
pub mod shapes;
pub mod solver;
pub mod stats;
pub mod world;

pub use body::{Body, MotionType};
pub use character::{CharacterMove, CharacterSettings};
pub use math::{Aabb, Real};
pub use shapes::Shape;
pub use stats::StepStats;
pub use world::{
    BodyId, CollisionPair, ContactEvent, ContactEventKind, OverlapHit, PhysicsSnapshot,
    PhysicsSystem, QueryFilter, ShapeCastHit,
};
