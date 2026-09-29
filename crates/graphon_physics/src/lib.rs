//! graphon_physics (этап 22): обёртка мира физики над rapier3d.
//!
//! Граница API — glam (как во всём движке): навигация по сущностям по
//! стабильным id u64, трансформы — Mat4. nalgebra/rapier остаются внутри.
//! Симуляция детерминирована (rapier f32), работает headless — тесты гоняют
//! реальные падения/коллизии без GPU. Подсистемы пайплайна (острова,
//! broad/narrow phase, джойнты, CCD, query) живут в мире постоянно — как
//! требует жизненный цикл rapier.

use std::collections::HashMap;

use glam::{Mat4, Quat, Vec3};
use rapier3d::dynamics::{
    CCDSolver, ImpulseJointSet, IntegrationParameters, IslandManager, MultibodyJointSet,
    RigidBodyBuilder, RigidBodyHandle, RigidBodySet,
};
use rapier3d::geometry::{
    BroadPhaseMultiSap, ColliderBuilder, ColliderHandle, ColliderSet, NarrowPhase, Ray,
};
use rapier3d::na as nalgebra;
use rapier3d::na::UnitQuaternion;
use rapier3d::control::KinematicCharacterController;
use rapier3d::geometry::CollisionEvent;
use rapier3d::pipeline::{
    ChannelEventCollector, PhysicsPipeline, QueryFilter, QueryPipeline,
};

/// Вид тела (авторский параметр ноды .ges `physics.body`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BodyKind {
    /// Не двигается, коллизии держит (пол, стены).
    #[default]
    Static,
    /// Движется под силами (гравитация, импульсы).
    Dynamic,
    /// Движется скриптом/контроллером, коллизии продавливает (платформы,
    /// персонаж — этап 23).
    Kinematic,
}

/// Форма коллайдера (авторский параметр ноды `physics.collider`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColliderKind {
    /// Полуразмеры = масштаб ноды × 0.5.
    #[default]
    Box,
    /// Радиус = 0.5 × максимальный масштаб ноды.
    Sphere,
    /// Капсула: радиус 0.4 × масштаб X, полувысота 0.5 × масштаб Y.
    Capsule,
}

/// Параметры физики ноды (зеркало payload `physics:` в .ges).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyParams {
    pub kind: BodyKind,
    pub collider: ColliderKind,
    /// Масса динамического тела (кг).
    pub mass: f32,
}

impl Default for BodyParams {
    fn default() -> Self {
        Self { kind: BodyKind::Static, collider: ColliderKind::Box, mass: 1.0 }
    }
}

/// Тело мира: пара хендлов rapier (авторские параметры — у ноды сцены).
#[derive(Clone, Copy, Debug)]
struct BodyEntry {
    rigid: RigidBodyHandle,
    collider: ColliderHandle,
}

/// Физический мир: тела по стабильным id сущностей, гравитация, шаг.
pub struct PhysicsWorld {
    gravity: Vec3,
    bodies: RigidBodySet,
    colliders: ColliderSet,
    islands: IslandManager,
    broad_phase: BroadPhaseMultiSap,
    narrow_phase: NarrowPhase,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    ccd_solver: CCDSolver,
    query: QueryPipeline,
    pipeline: PhysicsPipeline,
    integration: IntegrationParameters,
    events: ChannelEventCollector,
    /// Приёмник событий столкновений (crossbeam, реэкспорт rapier).
    collision_rx: rapier3d::crossbeam::channel::Receiver<CollisionEvent>,
    /// Начатые столкновения последнего шага: пары id сущностей.
    collision_starts: Vec<(u64, u64)>,
    entries: HashMap<u64, BodyEntry>,
    /// Порядок вставки — детерминированный обход для тестов/логов.
    order: Vec<u64>,
}

impl PhysicsWorld {
    /// Мир с гравитацией (м/с²; дефолт сцены — (0, −9.81, 0)).
    pub fn new(gravity: Vec3) -> Self {
        let (collision_tx, collision_rx) = rapier3d::crossbeam::channel::unbounded();
        let (force_tx, force_rx) = rapier3d::crossbeam::channel::unbounded();
        let _ = force_rx; // силы событий пока не читаем
        Self {
            collision_rx,
            events: ChannelEventCollector::new(collision_tx, force_tx),
            gravity,
            bodies: RigidBodySet::new(),
            colliders: ColliderSet::new(),
            islands: IslandManager::new(),
            broad_phase: BroadPhaseMultiSap::new(),
            narrow_phase: NarrowPhase::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            ccd_solver: CCDSolver::new(),
            query: QueryPipeline::new(),
            pipeline: PhysicsPipeline::new(),
            integration: IntegrationParameters::default(),
            collision_starts: Vec::new(),
            entries: HashMap::new(),
            order: Vec::new(),
        }
    }

    pub fn gravity(&self) -> Vec3 {
        self.gravity
    }

    pub fn set_gravity(&mut self, gravity: Vec3) {
        self.gravity = gravity;
    }

    /// Число тел (панель/тесты).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Добавить тело по id сущности: трансформ — мировая матрица ноды
    /// (масштаб в rapier не идёт — размеры коллайдера выводятся из него
    /// здесь). Повторный id — тело заменяется (спавн/реимпорт).
    pub fn add_body(&mut self, id: u64, params: &BodyParams, transform: Mat4) {
        self.remove_body(id);
        let (pos, rot, scale) = decompose(transform);
        let mut builder = match params.kind {
            BodyKind::Static => RigidBodyBuilder::fixed(),
            BodyKind::Dynamic => RigidBodyBuilder::dynamic(),
            BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
        };
        builder = builder
            .translation(to_na_vec(pos))
            // 3D-поворот билдера — ось-угол (rotation vector).
            .rotation(to_na_quat(rot).scaled_axis());
        if params.kind == BodyKind::Dynamic {
            builder = builder.additional_mass(params.mass.max(1e-3));
        }
        let rigid = self.bodies.insert(builder.build());

        let half = |v: f32| v.max(1e-3);
        // События столкновений — только у коллайдеров с флагом ActiveEvents.
        let shape = match params.collider {
            ColliderKind::Box => ColliderBuilder::cuboid(
                half(scale.x * 0.5),
                half(scale.y * 0.5),
                half(scale.z * 0.5),
            )
            .active_events(rapier3d::pipeline::ActiveEvents::COLLISION_EVENTS)
            .build(),
            ColliderKind::Sphere => {
                ColliderBuilder::ball(half(scale.x.max(scale.y).max(scale.z) * 0.5))
                    .active_events(rapier3d::pipeline::ActiveEvents::COLLISION_EVENTS)
                    .build()
            }
            ColliderKind::Capsule => ColliderBuilder::capsule_y(
                half(scale.y * 0.5),
                half(scale.x * 0.4),
            )
            .active_events(rapier3d::pipeline::ActiveEvents::COLLISION_EVENTS)
            .build(),
        };
        let collider = self.colliders.insert_with_parent(shape, rigid, &mut self.bodies);
        self.entries.insert(id, BodyEntry { rigid, collider });
        self.order.push(id);
        self.query.update(&self.colliders);
    }

    /// Убрать тело по id (false — не было).
    pub fn remove_body(&mut self, id: u64) -> bool {
        let Some(entry) = self.entries.remove(&id) else {
            return false;
        };
        self.bodies.remove(
            entry.rigid,
            &mut self.islands,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            true,
        );
        self.order.retain(|&x| x != id);
        self.query.update(&self.colliders);
        true
    }

    /// Шаг симуляции (детерминированный f32). Начатые столкновения
    /// собираются в буфер — [`PhysicsWorld::take_collision_starts`].
    pub fn step(&mut self, dt: f32) {
        self.integration.dt = dt;
        self.pipeline.step(
            &to_na_vec(self.gravity),
            &self.integration,
            &mut self.islands,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.bodies,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.ccd_solver,
            Some(&mut self.query),
            &(),
            &self.events,
        );
        self.collision_starts.clear();
        while let Ok(event) = self.collision_rx.try_recv() {
            if let CollisionEvent::Started(ha, hb, _) = event {
                if let (Some(ida), Some(idb)) = (self.collider_id(ha), self.collider_id(hb)) {
                    self.collision_starts.push((ida, idb));
                }
            }
        }
    }

    fn collider_id(&self, handle: rapier3d::geometry::ColliderHandle) -> Option<u64> {
        self.entries
            .iter()
            .find(|(_, e)| e.collider == handle)
            .map(|(id, _)| *id)
    }

    /// Начатые столкновения последнего шага (пары id) и очистка буфера.
    pub fn take_collision_starts(&mut self) -> Vec<(u64, u64)> {
        std::mem::take(&mut self.collision_starts)
    }

    /// Движение «персонажа» с коллизиями (этап 23): виртуальная капсула
    /// в позе `pos`, желаемый сдвиг за кадр → фактический (со скольжением
    /// по стенам и стопом в пол) + флаг «стоит на земле».
    /// Тело в PhysicsWorld не заводится — позицию интегрирует зовущий.
    pub fn move_character(
        &mut self,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> (Vec3, bool) {
        self.query.update(&self.colliders);
        let controller = KinematicCharacterController::default();
        let shape = rapier3d::geometry::SharedShape::capsule_y(
            half_height.max(1e-3),
            radius.max(1e-3),
        );
        let iso = nalgebra::Isometry3::translation(pos.x, pos.y, pos.z);
        let result = controller.move_shape(
            dt,
            &self.bodies,
            &self.colliders,
            &self.query,
            &*shape.0,
            &iso,
            to_na_vec(desired),
            QueryFilter::default(),
            |_| {},
        );
        (from_na_vec(&result.translation), result.grounded)
    }

    /// Мировая матрица тела (None — id неизвестен).
    pub fn body_transform(&self, id: u64) -> Option<Mat4> {
        let entry = self.entries.get(&id)?;
        let body = self.bodies.get(entry.rigid)?;
        let pos = from_na_vec(body.translation());
        let rot = from_na_quat(body.rotation());
        Some(Mat4::from_rotation_translation(rot, pos))
    }

    /// Позиция тела (панель/дебаг).
    pub fn body_position(&self, id: u64) -> Option<Vec3> {
        let entry = self.entries.get(&id)?;
        let body = self.bodies.get(entry.rigid)?;
        Some(from_na_vec(body.translation()))
    }

    /// Gameplay-рейкаст: (id, дистанция, нормаль) по коллайдерам мира.
    /// Отделён от рендерного BVH (тот — про GI/пикинг редактора).
    pub fn cast_ray(&mut self, origin: Vec3, dir: Vec3, max_toi: f32) -> Option<(u64, f32, Vec3)> {
        self.query.update(&self.colliders);
        let ray = Ray::new(to_na_point(origin), to_na_vec(dir.normalize_or_zero()));
        let hit = self.query.cast_ray_and_get_normal(
            &self.bodies,
            &self.colliders,
            &ray,
            max_toi,
            true,
            QueryFilter::default(),
        )?;
        let (collider_handle, intersection) = hit;
        let id = self
            .entries
            .iter()
            .find(|(_, e)| e.collider == collider_handle)
            .map(|(id, _)| *id)?;
        Some((id, intersection.time_of_impact, from_na_vec(&intersection.normal)))
    }

    /// id тел в порядке вставки (детерминизм тестов).
    pub fn body_ids(&self) -> &[u64] {
        &self.order
    }
}

// ─── Конверсия glam ↔ nalgebra (rapier::na — та же версия, что у рапира) ──

fn to_na_vec(v: Vec3) -> nalgebra::Vector3<f32> {
    nalgebra::vector![v.x, v.y, v.z]
}

fn to_na_point(v: Vec3) -> nalgebra::Point3<f32> {
    nalgebra::point![v.x, v.y, v.z]
}

fn from_na_vec(v: &nalgebra::Vector3<f32>) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn from_na_point(v: &nalgebra::Point3<f32>) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn to_na_quat(q: Quat) -> UnitQuaternion<f32> {
    UnitQuaternion::from_quaternion(nalgebra::Quaternion::new(q.w, q.x, q.y, q.z))
}

fn from_na_quat(q: &UnitQuaternion<f32>) -> Quat {
    let q = q.as_ref();
    Quat::from_xyzw(q.i, q.j, q.k, q.w)
}

/// TRS-декомпозиция на границе (объекты собраны trs() — разбор точен).
fn decompose(m: Mat4) -> (Vec3, Quat, Vec3) {
    let (scale, rot, pos) = m.to_scale_rotation_translation();
    (pos, rot, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Куб падает на статичный пол и останавливается на его высоте.
    #[test]
    fn dynamic_box_lands_on_static_floor() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        // Пол: бокс 10×0.2×10 с верхом на y=0 (центр −0.1).
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        // Куб 1×1×1 на высоте 3.
        let cube = Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0));
        let dyn_params = BodyParams { kind: BodyKind::Dynamic, ..Default::default() };
        world.add_body(2, &dyn_params, cube);

        // 3 секунды шагами 1/60 — куб обязан успеть упасть и успокоиться.
        for _ in 0..180 {
            world.step(1.0 / 60.0);
        }
        let y = world.body_position(2).unwrap().y;
        // Верх пола y=0, полкуба 0.5 → центр ≈ 0.5 (± толеранс отскока).
        assert!((y - 0.5).abs() < 0.05, "куб лежит на полу: y = {y}, ожидалось ≈ 0.5");
        // Статичный пол не двигается.
        assert!((world.body_position(1).unwrap().y + 0.1).abs() < 1e-5);
    }

    /// Рейкаст вниз бьёт пол, мимо — нет; нормаль вверх; id совпадает.
    #[test]
    fn raycast_hits_floor() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(7, &BodyParams::default(), floor);

        let (id, toi, normal) = world
            .cast_ray(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
            .expect("рейкаст бьёт пол");
        assert_eq!(id, 7);
        assert!((toi - 5.0).abs() < 1e-3, "дистанция до верха пола: {toi}");
        assert!(normal.y > 0.9, "нормаль вверх: {normal}");

        // Мимо геометрии.
        assert!(world.cast_ray(Vec3::new(50.0, 5.0, 0.0), Vec3::NEG_Y, 100.0).is_none());
    }

    /// Два динамических тела сталкиваются: падающий куб сталкивается с
    /// лежащим (тела разъезжаются).
    #[test]
    fn dynamic_bodies_collide() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        let dyn_params = BodyParams { kind: BodyKind::Dynamic, ..Default::default() };
        // Один лежит на полу, второй падает точно сверху.
        world.add_body(2, &dyn_params, Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)));
        world.add_body(3, &dyn_params, Mat4::from_translation(Vec3::new(0.0, 2.5, 0.0)));
        for _ in 0..240 {
            world.step(1.0 / 60.0);
        }
        let p2 = world.body_position(2).unwrap();
        let p3 = world.body_position(3).unwrap();
        // Идеально центрированная стопка физически стабильна — валидны оба
        // исхода: куб-3 либо лежит СВЕРХУ куба-2 (≈ +1.0), либо съехал
        // вбок при опрокидывании. Провалиться сквозь друг друга он не мог.
        let drift = (p3.x - p2.x).abs() + (p3.z - p2.z).abs();
        let stacked = (p3.y - (p2.y + 1.0)).abs() < 0.15;
        assert!(
            stacked || drift > 0.05,
            "столкновение разрешено: стопка или разъезд (p2={p2}, p3={p3})"
        );
        // Нижний куб стоит на полу (верх пола y=0, полкуба 0.5).
        assert!((p2.y - 0.5).abs() < 0.6, "нижний куб у пола: {p2}");
    }

    /// remove_body убирает тело: рейкаст сквозь него проходит.
    #[test]
    fn remove_body_clears_collision() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let wall = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0))
            * Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0));
        world.add_body(5, &BodyParams::default(), wall);
        assert!(world.cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0).is_some());
        assert!(world.remove_body(5));
        assert!(!world.remove_body(5), "повторное удаление — false");
        assert!(world.is_empty());
        assert!(world.cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0).is_none());
    }

    /// Событие столкновения: падающий куб касается пола — пара (куб, пол)
    /// в буфере начатых.
    #[test]
    fn collision_start_events_fire() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        let dyn_params = BodyParams { kind: BodyKind::Dynamic, ..Default::default() };
        world.add_body(2, &dyn_params, Mat4::from_translation(Vec3::new(0.0, 1.2, 0.0)));
        let mut seen = false;
        for _ in 0..90 {
            world.step(1.0 / 60.0);
            for (a, b) in world.take_collision_starts() {
                if (a == 1 && b == 2) || (a == 2 && b == 1) {
                    seen = true;
                }
            }
            if seen {
                break;
            }
        }
        assert!(seen, "столкновение куб-пол поймано");
    }

    /// Персонаж (капсула) ходит по полу, гравитация тянет, стоп в полу.
    #[test]
    fn character_walks_on_floor() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        // Персонаж: капсула r=0.4, полувысота 0.5, старт на высоте 3.
        let mut pos = Vec3::new(0.0, 3.0, 0.0);
        let mut grounded = false;
        for _ in 0..120 {
            let (d, g) = world.move_character(
                pos,
                Vec3::new(0.0, -9.81 * (1.0 / 60.0), 0.0),
                0.4,
                0.5,
                1.0 / 60.0,
            );
            pos += d;
            grounded = g;
        }
        // Пол на y=0: низ капсулы = pos.y − 0.5 − 0.4 ≈ 0 → pos.y ≈ 0.9.
        assert!(grounded, "персонаж на земле");
        assert!((pos.y - 0.9).abs() < 0.1, "стоп в полу: y = {pos}");
        // Шаг вперёд: перемещение по X при коллизиях не блокировано.
        let before = pos;
        let (d, _) = world.move_character(
            pos,
            Vec3::new(2.0 * (1.0 / 60.0), 0.0, 0.0),
            0.4,
            0.5,
            1.0 / 60.0,
        );
        pos += d;
        assert!(pos.x > before.x + 0.02, "ходьба работает: dx = {}", pos.x - before.x);
    }

    /// Сфера строится и коллизит: падает на пол и останавливается на r.
    #[test]
    fn sphere_shape_works() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        let sphere = BodyParams {
            kind: BodyKind::Dynamic,
            collider: ColliderKind::Sphere,
            mass: 2.0,
        };
        world.add_body(2, &sphere, Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)));
        for _ in 0..120 {
            world.step(1.0 / 60.0);
        }
        // Сфера r=0.5 лежит центром на 0.5.
        let y = world.body_position(2).unwrap().y;
        assert!((y - 0.5).abs() < 0.05, "сфера на полу: y = {y}");
    }
}
