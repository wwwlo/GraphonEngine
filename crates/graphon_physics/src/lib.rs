//! graphon_physics: физическое ядро движка. Симуляция детерминирована
//! (скалярный f32, фиксированный порядок обхода), работает headless.
//!
//! Бэкенд — собственный порт основного функционала Jolt Physics на Rust
//! (крейт `graphon_jolt`): rigid bodies, динамическое AABB-дерево,
//! SAT/клиппинг narrow phase + GJK, острова, soft-constraint солвер с
//! warm starting, джойнты (fixed/point/hinge), виртуальный персонаж.
//! Rapier3d заменён (этап «Порт Jolt», вариант B: отдельный крейт +
//! тонкий адаптер). Граница API — glam: навигация по сущностям по
//! стабильным id u64, трансформы Mat4.
//!
//! Поверхность API — `PhysicsWorld` (бывшая rapier-обёртка, теперь
//! реэкспорт адаптера `jolt_world::PhysicsWorldJolt`): app-слой
//! (play-режим, поведения, инспектор) не менялся при замене бэкенда.
//! Тесты паритета (jolt_tests.rs) повторяют сценарии rapier-эпохи.

#[cfg(test)]
mod jolt_tests;
pub mod jolt_world;

pub use graphon_jolt::{CharacterMove, CharacterSettings};

/// Трение всех коллайдеров (единое): 0.2 даёт скольжение по пандусу 17°
/// (tan ≈ 0.31) и вдоль стен при толкании; дефолт rapier 0.5 заставлял
/// объекты липнуть к наклонным поверхностям (поведение сохранено).
pub const FRICTION: f32 = 0.2;

/// Вид тела (авторский параметр ноды .ges `physics.body`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BodyKind {
    /// Не двигается, коллизии держит (пол, стены).
    #[default]
    Static,
    /// Движется под силами (гравитация, импульсы).
    Dynamic,
    /// Движется скриптом/контроллером, коллизии продавливает (платформы,
    /// персонаж — его капсула ходит через move_character).
    Kinematic,
}

/// Форма коллайдера (авторский параметр ноды `physics.collider`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColliderKind {
    /// Полуразмеры = масштаб ноды × 0.5.
    #[default]
    Box,
    /// Радиус = максимальный масштаб ноды (у процедурной сферы радиус 1).
    Sphere,
    /// Капсула: радиус 0.4 × масштаб X, полувысота 0.5 × масштаб Y.
    Capsule,
    /// Цилиндр: крышки на ±полувысоте (0.5 × масштаб Y), радиус
    /// 0.4 × масштаб X (по образцу капсулы).
    Cylinder,
    /// Конус: apex в +полувысоте, базовый круг радиуса 0.4 × масштаб X
    /// в −полувысоте.
    Cone,
    /// Выпуклая оболочка вершин меша (грубейший LOD): дешевле trimesh
    /// для выпуклых пропсов. Вершины передаются вызовом
    /// [`PhysicsWorld::add_body_hull`]; `add_body` без данных строит
    /// пустую оболочку-болванку (как у Mesh).
    Hull,
    /// Треугольная сетка: точная геометрия уровней. Вершины передаются
    /// отдельным вызовом [`PhysicsWorld::add_body_mesh`]; `add_body` для
    /// Mesh строит пустую сетку-болванку (чтобы вызов без данных не
    /// паниковал). Вид тела любой, но статика предпочтительна — движение
    /// большой сетки дорого в узкой фазе.
    Mesh,
}

/// Запечённая коллизионная форма (блок COLS .gem — зеркало
/// graphon_render::gem::CollisionShape; свой тип — без зависимости
/// физики от рендера). Координаты — в локале меша.
#[derive(Clone, Debug, PartialEq)]
pub enum BakedShape {
    /// Ось-выровненный бокс: центр и полуразмеры.
    Box { center: [f32; 3], half: [f32; 3] },
    /// Сфера.
    Sphere { center: [f32; 3], radius: f32 },
    /// Выпуклая оболочка: точки прокси-геометрии.
    Hull(Vec<[f32; 3]>),
}

/// Read-only геометрия runtime-коллайдера. Размеры уже содержат масштаб
/// исходной scene-ноды: потребитель не должен повторно применять scale.
#[derive(Clone, Debug)]
pub enum ColliderSnapshotShape {
    Sphere {
        radius: f32,
    },
    Box {
        half: Vec3,
    },
    Capsule {
        half_height: f32,
        radius: f32,
    },
    Cylinder {
        half_height: f32,
        radius: f32,
    },
    Cone {
        half_height: f32,
        radius: f32,
    },
    Hull {
        points: Vec<Vec3>,
        /// Ориентированные наружу грани convex hull.
        triangles: Vec<[u32; 3]>,
    },
    Mesh {
        vertices: Vec<Vec3>,
        triangles: Vec<[u32; 3]>,
    },
    Compound {
        children: Vec<ColliderSnapshotChild>,
    },
}

/// Лист/узел compound в локальной системе родительского rigid body.
#[derive(Clone, Debug)]
pub struct ColliderSnapshotChild {
    pub translation: Vec3,
    pub rotation: Quat,
    pub shape: ColliderSnapshotShape,
}

/// Снимок коллайдера одного физического тела для внешних collision systems.
/// Это копия геометрии/состояния, не дающая доступ к mutable rigid solver.
#[derive(Clone, Debug)]
pub struct ColliderSnapshot {
    pub entity_id: u64,
    pub position: Vec3,
    pub rotation: Quat,
    /// Authoritative pose at the beginning of the latest Jolt fixed step.
    pub previous_position: Vec3,
    pub previous_rotation: Quat,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    pub friction: f32,
    pub collision_layer: u8,
    /// Кэш строки матрицы collision layers для этого тела.
    pub layer_mask: u16,
    pub sensor: bool,
    pub shape: ColliderSnapshotShape,
}

/// Вид джойнта между телами. Якоря — в локале каждого тела.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind {
    /// Жёсткая связь (якоря совпадают всё время).
    Fixed,
    /// Шарнир: вращение вокруг оси (в локале тела A); limits — углы в
    /// радианах, None — без ограничений.
    Revolute {
        axis: Vec3,
        limits: Option<(f32, f32)>,
    },
    /// Сферический (свобода вращения вокруг точки).
    Spherical,
    /// Призматический (В2-14): скольжение вдоль оси (локаль тела A);
    /// limits — ход в метрах (None — свободный ход), вращение заперто.
    Slider {
        axis: Vec3,
        limits: Option<(f32, f32)>,
    },
    /// Дистанционный (В2-14): расстояние между якорями в пределах
    /// [min, max] метров; min == max — жёсткая дистанция (маятник).
    Distance { min: f32, max: f32 },
    /// Swing-twist (лимиты куклы): сферический шарнир с конусом
    /// отклонения `swing` (рад от покоя) и диапазоном скручивания
    /// `twist` вокруг оси кости (рад). Ось — в локале тела A.
    SwingTwist {
        axis: Vec3,
        swing: Option<f32>,
        twist: Option<(f32, f32)>,
    },
}

/// Tire-road surface preset (independent of Jolt contact friction).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VehicleSurface {
    #[default]
    Generic,
    Asphalt,
    WetAsphalt,
    Dirt,
    Gravel,
    Grass,
    Ice,
}
impl VehicleSurface {
    pub const ALL: [Self; 7] = [
        Self::Generic,
        Self::Asphalt,
        Self::WetAsphalt,
        Self::Dirt,
        Self::Gravel,
        Self::Grass,
        Self::Ice,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Generic => "Default / collider friction",
            Self::Asphalt => "Asphalt (dry)",
            Self::WetAsphalt => "Asphalt (wet)",
            Self::Dirt => "Dirt",
            Self::Gravel => "Gravel",
            Self::Grass => "Grass",
            Self::Ice => "Ice",
        }
    }
    /// Longitudinal and lateral friction coefficients.
    pub fn grip(self, collider_friction: f32) -> (f32, f32) {
        match self {
            Self::Generic => (collider_friction, collider_friction),
            Self::Asphalt => (1.0, 1.0),
            Self::WetAsphalt => (0.65, 0.60),
            Self::Dirt => (0.65, 0.55),
            Self::Gravel => (0.70, 0.62),
            Self::Grass => (0.45, 0.38),
            Self::Ice => (0.09, 0.075),
        }
    }
}

/// Параметры физики ноды (зеркало payload `physics:` в .ges).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyParams {
    pub kind: BodyKind,
    pub collider: ColliderKind,
    /// Масса динамического тела (кг); 0 — масса из объёма коллайдера
    /// (плотность 1.0); > 0 — добавка к массе формы (как rapier
    /// additional_mass).
    pub mass: f32,
    /// Трение коллайдера (None — глобальный дефолт [`FRICTION`]).
    pub friction: Option<f32>,
    pub vehicle_surface: VehicleSurface,
    /// Optional per-axis tire-road grip coefficients; None uses surface preset.
    pub vehicle_grip_longitudinal: Option<f32>,
    pub vehicle_grip_lateral: Option<f32>,
    /// Упругость отскока 0..1 (None — 0, без отскока).
    pub restitution: Option<f32>,
    /// Авторский размер коллайдера (None — выводится из масштаба ноды:
    /// box scale×0.5, sphere max(scale), capsule/cylinder/cone 0.4×x/0.5×y).
    /// Some — оверрайд: box — полуразмеры xyz, sphere — радиус в x,
    /// capsule/cylinder/cone — радиус в x, полувысота в y. На mesh и hull
    /// не действует (размер из запечённой геометрии).
    pub size: Option<[f32; 3]>,
    /// Слой коллизий (ПР3): индекс в матрице слоёв проекта (0 — default).
    /// Физика Play переводит его в collision_layer тела; касты уважают
    /// матрицу коллизий слоёв.
    pub collision_layer: u8,
    /// Сенсор/триггер: тело не оказывает сопротивления (пролетают
    /// насквозь, лучи игнорируют), события столкновений продолжают fire.
    pub sensor: bool,
}

impl Default for BodyParams {
    fn default() -> Self {
        Self {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            friction: None,
            vehicle_surface: VehicleSurface::Generic,
            vehicle_grip_longitudinal: None,
            vehicle_grip_lateral: None,
            restitution: None,
            size: None,
            collision_layer: 0,
            sensor: false,
        }
    }
}

impl BodyParams {
    pub fn vehicle_grip(self, collider_friction: f32) -> (f32, f32) {
        let (long, lat) = self.vehicle_surface.grip(collider_friction);
        let safe = |value: f32| {
            if value.is_finite() {
                value.clamp(0.0, 4.0)
            } else {
                0.0
            }
        };
        (
            safe(self.vehicle_grip_longitudinal.unwrap_or(long)),
            safe(self.vehicle_grip_lateral.unwrap_or(lat)),
        )
    }
}

/// Размер коллайдера, выведенный из масштаба ноды (поведение при
/// `BodyParams.size == None`): box — полуразмеры scale×0.5, sphere —
/// радиус max(scale) в x, capsule — радиус 0.4×scale.x в x и
/// полувысота 0.5×scale.y в y. Те же формулы в ядре
/// (`jolt_world::primitive_shape`); инспектор и ручки вьюпорта показывают
/// и материализуют оверрайд из этих значений.
pub fn derived_size(collider: ColliderKind, scale: Vec3) -> [f32; 3] {
    match collider {
        ColliderKind::Box => [scale.x * 0.5, scale.y * 0.5, scale.z * 0.5],
        ColliderKind::Sphere => [scale.x.max(scale.y).max(scale.z), 0.0, 0.0],
        ColliderKind::Capsule | ColliderKind::Cylinder | ColliderKind::Cone => {
            [scale.x * 0.4, scale.y * 0.5, 0.0]
        }
        // Размер из запечённой геометрии — из масштаба не выводится.
        ColliderKind::Hull | ColliderKind::Mesh => [0.0; 3],
    }
}

#[cfg(test)]
mod vehicle_surface_tests {
    use super::{BodyParams, VehicleSurface};

    #[test]
    fn asphalt_and_ice_have_visibly_different_tire_grip() {
        let pavement = BodyParams {
            vehicle_surface: VehicleSurface::Asphalt,
            ..Default::default()
        };
        let ice = BodyParams {
            vehicle_surface: VehicleSurface::Ice,
            ..Default::default()
        };
        let (p_long, p_lat) = pavement.vehicle_grip(0.2);
        let (i_long, i_lat) = ice.vehicle_grip(0.2);
        assert!(p_long > 8.0 * i_long);
        assert!(p_lat > 8.0 * i_lat);
    }

    #[test]
    fn explicit_directional_grip_does_not_change_collider_friction() {
        let body = BodyParams {
            friction: Some(0.3),
            vehicle_surface: VehicleSurface::Dirt,
            vehicle_grip_longitudinal: Some(0.8),
            vehicle_grip_lateral: Some(0.25),
            ..Default::default()
        };
        assert_eq!(body.vehicle_grip(0.3), (0.8, 0.25));
        assert_eq!(body.friction, Some(0.3));
        assert_eq!(BodyParams::default().vehicle_grip(0.2), (0.2, 0.2));
    }

    #[test]
    fn zero_grip_override_is_not_replaced_by_default() {
        let ice = BodyParams {
            vehicle_surface: VehicleSurface::Ice,
            vehicle_grip_longitudinal: Some(0.0),
            vehicle_grip_lateral: Some(f32::NAN),
            ..Default::default()
        };
        assert_eq!(ice.vehicle_grip(0.9), (0.0, 0.0));
    }
}

// glam-типы в публичном API (трансформы Mat4/Vec3 — как во всём движке).
use glam::{Quat, Vec3};

pub mod replay;

#[cfg(test)]
mod replay_tests;

pub use jolt_world::ContactEventKind;
/// Мир физики: `PhysicsWorld` — адаптер ядра graphon_jolt с API,
/// идентичным прежней rapier-обёртке (app-слой не менялся).
pub use jolt_world::{CollisionEvent, DeformableColliderProxy, PhysicsWorldJolt as PhysicsWorld};
pub use replay::ReplayWorld;
