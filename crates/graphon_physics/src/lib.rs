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
use rapier3d::control::KinematicCharacterController;
use rapier3d::dynamics::{
    CCDSolver, ImpulseJointSet, IntegrationParameters, IslandManager, MultibodyJointSet,
    RigidBodyBuilder, RigidBodyHandle, RigidBodySet,
};
use rapier3d::geometry::CollisionEvent;
use rapier3d::geometry::{
    BroadPhaseMultiSap, ColliderBuilder, ColliderHandle, ColliderSet, NarrowPhase, Ray,
};
use rapier3d::na as nalgebra;
use rapier3d::na::UnitQuaternion;
use rapier3d::pipeline::{ChannelEventCollector, PhysicsPipeline, QueryFilter, QueryPipeline};

/// Трение всех коллайдеров (единое): 0.2 даёт скольжение по пандусу 17°
/// (tan ≈ 0.31) и вдоль стен при толкании; дефолт rapier 0.5 заставлял
/// объекты липнуть к наклонным поверхностям.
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
    /// Треугольная сетка (этап 48): точная геометрия уровней. Вершины
    /// передаются отдельным вызовом [`PhysicsWorld::add_body_mesh`];
    /// `add_body` для Mesh строит пустую сетку-болванку (чтобы вызов без
    /// данных не паниковал). Вид тела любой (52a), но статика
    /// предпочтительна — движение большой сетки дорого в узкой фазе.
    Mesh,
}

/// Запечённая коллизионная форма (П3, блок COLS .gem — зеркало
/// graphon_render::gem::CollisionShape; свой тип — без зависимости
/// физики от рендера). Координаты — в локале меша.
#[derive(Clone, Debug, PartialEq)]
pub enum BakedShape {
    /// Ось-выровненный бокс: центр и полуразмеры.
    Box { center: [f32; 3], half: [f32; 3] },
    /// Сфера.
    Sphere { center: [f32; 3], radius: f32 },
    /// Выпуклая оболочка: точки прокси-геометрии (rapier строит hull).
    Hull(Vec<[f32; 3]>),
}

/// Вид джойнта между телами (52d). Якоря — в локале каждого тела.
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
}

/// Параметры физики ноды (зеркало payload `physics:` в .ges).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyParams {
    pub kind: BodyKind,
    pub collider: ColliderKind,
    /// Масса динамического тела (кг); 0 — масса из объёма коллайдера
    /// (плотность рапира 1.0).
    pub mass: f32,
    /// Трение коллайдера (None — глобальный дефолт [`FRICTION`]).
    pub friction: Option<f32>,
    /// Упругость отскока 0..1 (None — 0, без отскока).
    pub restitution: Option<f32>,
}

impl Default for BodyParams {
    fn default() -> Self {
        Self {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            friction: None,
            restitution: None,
        }
    }
}

/// Тело мира: пара хендлов rapier (авторские параметры — у ноды сцены).
/// scale — масштаб ноды на момент add_body: rapier позу без масштаба
/// держит (он запечён в размер коллайдера), а визуальный трансформ
/// тела ([`PhysicsWorld::body_transform`]) должен его возвращать.
/// kind — для синка позы: rapier двигает только Dynamic; позы Static
/// неизменны, Kinematic — собственность скриптов (move_character —
/// запросный контроллер, rapier-тело не шагает).
#[derive(Clone, Copy, Debug)]
struct BodyEntry {
    rigid: RigidBodyHandle,
    collider: ColliderHandle,
    scale: Vec3,
    kind: BodyKind,
    /// Поза на предыдущем шаге и прирост последнего шага (перенос персонажа
    /// движущейся платформой: скриптовые kinematic-тела обновляются в
    /// step через set_next_kinematic).
    last_pos: Vec3,
    frame_delta: Vec3,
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
    /// Джойнты парами id (52d) — для счётчика и чистки при remove_body
    /// (сами связи рапир убирает вместе с телом).
    joints: Vec<(u64, u64)>,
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
            joints: Vec::new(),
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
        let builder = body_builder(params.kind, params.mass, pos, rot);
        let rigid = self.bodies.insert(builder.build());

        let half = |v: f32| v.max(1e-3);
        // Трение — скольжение: глобальный дефолт 0.2 (ящики съезжают с
        // пандуса 17°, авторский — через BodyParams.friction). События
        // столкновений — только у коллайдеров с флагом ActiveEvents.
        let surface = (params.friction, params.restitution);
        let shape = match params.collider {
            ColliderKind::Box => with_surface(
                ColliderBuilder::cuboid(
                    half(scale.x * 0.5),
                    half(scale.y * 0.5),
                    half(scale.z * 0.5),
                ),
                surface,
            )
            .active_events(rapier3d::pipeline::ActiveEvents::COLLISION_EVENTS)
            .build(),
            ColliderKind::Sphere => with_surface(
                ColliderBuilder::ball(half(scale.x.max(scale.y).max(scale.z) * 0.5)),
                surface,
            )
            .active_events(rapier3d::pipeline::ActiveEvents::COLLISION_EVENTS)
            .build(),
            ColliderKind::Capsule => with_surface(
                ColliderBuilder::capsule_y(half(scale.y * 0.5), half(scale.x * 0.4)),
                surface,
            )
            .active_events(rapier3d::pipeline::ActiveEvents::COLLISION_EVENTS)
            .build(),
            // Без данных сетки не построить: пустой TriMesh честно ни с чем
            // не сталкивается (реальные данные — только через add_body_mesh).
            ColliderKind::Mesh => match ColliderBuilder::trimesh(Vec::new(), Vec::new()) {
                Ok(b) => with_surface(b, surface).build(),
                Err(_) => ColliderBuilder::ball(1e-3).build(),
            },
        };
        let collider = self
            .colliders
            .insert_with_parent(shape, rigid, &mut self.bodies);
        let pos = pos_of(&self.bodies, rigid);
        self.entries.insert(
            id,
            BodyEntry {
                rigid,
                collider,
                scale,
                kind: params.kind,
                last_pos: pos,
                frame_delta: Vec3::ZERO,
            },
        );
        self.order.push(id);
        self.query.update(&self.colliders);
    }

    /// Тело с коллайдером-сеткой (этап 48): точная триангулированная
    /// геометрия (уровни). Вершины — в ЛОКАЛЕ меша, масштаб ноды
    /// запекается здесь же; лучше static (движение сетки не синхронизирует
    /// BVH дешёво, но легально).
    pub fn add_body_mesh(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        vertices: &[[f32; 3]],
        indices: &[[u32; 3]],
    ) {
        self.remove_body(id);
        let (pos, rot, scale) = decompose(transform);
        // shortcut: движущийся тримеш >50k вершин не гейтится — узкая фаза
        // дорогая; апгрейдить на cook/упрощение коллайдера, когда такой
        // уровень завяжут на кинематику/динамику.
        if params.kind != BodyKind::Static && vertices.len() > 50_000 {
            log::warn!(
                "физика: движущийся trimesh из {} вершин — узкая фаза будет дорогой",
                vertices.len()
            );
        }
        let builder = body_builder(params.kind, params.mass, pos, rot);
        let rigid = self.bodies.insert(builder.build());
        use rapier3d::prelude::Point;
        let scaled: Vec<Point<f32>> = vertices
            .iter()
            .map(|v| Point::new(v[0] * scale.x, v[1] * scale.y, v[2] * scale.z))
            .collect();
        // Пустая/невалидная сетка — болванка без коллизий, не паника.
        let surface = (params.friction, params.restitution);
        let shape = match ColliderBuilder::trimesh(scaled, indices.to_vec()) {
            _ if indices.is_empty() || vertices.is_empty() => with_surface(
                ColliderBuilder::trimesh(Vec::new(), Vec::new())
                    .unwrap_or_else(|_| ColliderBuilder::ball(1e-3)),
                surface,
            )
            .build(),
            b => with_surface(b.expect("сетка валидна"), surface).build(),
        };
        let collider = self
            .colliders
            .insert_with_parent(shape, rigid, &mut self.bodies);
        let pos = pos_of(&self.bodies, rigid);
        self.entries.insert(
            id,
            BodyEntry {
                rigid,
                collider,
                scale,
                kind: params.kind,
                last_pos: pos,
                frame_delta: Vec3::ZERO,
            },
        );
        self.order.push(id);
        self.query.update(&self.colliders);
    }

    /// Тело с коллайдерами из ассета (П3, блок COLS .gem): compound из
    /// запечённых форм в локале меша, масштаб ноды запекается как в
    /// add_body_mesh. Hull — выпуклая оболочка точек (вырожденная — warn
    /// и пропуск куска). Лучше static, но легально любой вид тела.
    pub fn add_body_shapes(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        shapes: &[BakedShape],
    ) {
        self.remove_body(id);
        let (pos, rot, scale) = decompose(transform);
        let builder = body_builder(params.kind, params.mass, pos, rot);
        let rigid = self.bodies.insert(builder.build());
        use rapier3d::prelude::Point;
        let iso = |c: [f32; 3], s: Vec3| {
            nalgebra::Isometry3::translation(c[0] * s.x, c[1] * s.y, c[2] * s.z)
        };
        let mut parts: Vec<(nalgebra::Isometry3<f32>, rapier3d::geometry::SharedShape)> =
            Vec::new();
        for shape in shapes {
            match shape {
                BakedShape::Box { center, half } => {
                    let sh = rapier3d::geometry::SharedShape::cuboid(
                        (half[0] * scale.x).max(1e-3),
                        (half[1] * scale.y).max(1e-3),
                        (half[2] * scale.z).max(1e-3),
                    );
                    parts.push((iso(*center, scale), sh));
                }
                BakedShape::Sphere { center, radius } => {
                    let sh = rapier3d::geometry::SharedShape::ball((radius * scale.x).max(1e-3));
                    parts.push((iso(*center, scale), sh));
                }
                BakedShape::Hull(points) => {
                    let scaled: Vec<Point<f32>> = points
                        .iter()
                        .map(|p| Point::new(p[0] * scale.x, p[1] * scale.y, p[2] * scale.z))
                        .collect();
                    match rapier3d::geometry::SharedShape::convex_hull(&scaled) {
                        Some(hull) => parts.push((nalgebra::Isometry3::identity(), hull)),
                        None => log::warn!(
                            "физика: вырожденный hull из {} точек — кусок пропущен",
                            points.len()
                        ),
                    }
                }
            }
        }
        // Пустой/без валидных кусков — болванка без коллизий, не паника.
        let surface = (params.friction, params.restitution);
        let shape = if parts.is_empty() {
            with_surface(
                ColliderBuilder::trimesh(Vec::new(), Vec::new())
                    .unwrap_or_else(|_| ColliderBuilder::ball(1e-3)),
                surface,
            )
            .build()
        } else {
            with_surface(ColliderBuilder::compound(parts), surface).build()
        };
        let collider = self
            .colliders
            .insert_with_parent(shape, rigid, &mut self.bodies);
        let pos = pos_of(&self.bodies, rigid);
        self.entries.insert(
            id,
            BodyEntry {
                rigid,
                collider,
                scale,
                kind: params.kind,
                last_pos: pos,
                frame_delta: Vec3::ZERO,
            },
        );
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
        self.joints.retain(|(a, b)| *a != id && *b != id);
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
        // Прирост позы тел за шаг (перенос персонажа платформой): скрипт
        // задал kinematic-позу через set_next_kinematic — она применилась
        // здесь; Dynamic считаются по симуляции.
        let ids: Vec<u64> = self.order.clone();
        for id in ids {
            let Some(entry) = self.entries.get_mut(&id) else {
                continue;
            };
            let cur = pos_of(&self.bodies, entry.rigid);
            entry.frame_delta = cur - entry.last_pos;
            entry.last_pos = cur;
        }
    }

    /// Прирост позы кинематического тела за последний шаг — перенос стоящей
    /// на нём сущности (платформы-маятники, лифты). `id` — сущность
    /// персонажа (её собственное тело исключено: иначе луч из ног бьёт в
    /// свою капсулу, перенос добавляет её же дельту — движение растёт
    /// экспоненциально и персонаж пробивает стены). `pos` — точка У НОГ
    /// (луч вниз до 0.35 м). None — под точкой нет чужого kinematic-тела.
    pub fn ground_delta(&mut self, id: u64, pos: Vec3) -> Option<Vec3> {
        let down = Ray::new(to_na_point(pos), to_na_vec(Vec3::NEG_Y));
        let filter = match self.entries.get(&id) {
            Some(entry) => QueryFilter::default().exclude_rigid_body(entry.rigid),
            None => QueryFilter::default(),
        };
        let hit = self
            .query
            .cast_ray(&self.bodies, &self.colliders, &down, 0.35, true, filter)?;
        let hit_id = self
            .entries
            .iter()
            .find(|(_, e)| e.collider == hit.0)
            .map(|(id, _)| *id)?;
        self.entries
            .get(&hit_id)
            .filter(|e| e.kind == BodyKind::Kinematic)
            .map(|e| e.frame_delta)
    }

    fn collider_id(&self, handle: rapier3d::geometry::ColliderHandle) -> Option<u64> {
        self.entries
            .iter()
            .find(|(_, e)| e.collider == handle)
            .map(|(id, _)| *id)
    }

    /// Джойнт между телами (52d): false — одного из id нет в мире.
    /// Якоря — в локале тел. Удаление тела чистит его джойнты вместе
    /// с ним (bodies.remove передаёт оба джойнт-сета).
    pub fn add_joint(
        &mut self,
        a: u64,
        b: u64,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
    ) -> bool {
        let (Some(ea), Some(eb)) = (self.entries.get(&a), self.entries.get(&b)) else {
            return false;
        };
        use rapier3d::dynamics::{FixedJointBuilder, RevoluteJointBuilder, SphericalJointBuilder};
        use rapier3d::na::Unit;
        let na = to_na_point(anchor_a);
        let nb = to_na_point(anchor_b);
        let data: rapier3d::dynamics::GenericJoint = match kind {
            // Контакты между связанными телами выключены: соседние куски
            // фиксед-связки воюют солвером, маятник заметает свой якорь.
            JointKind::Fixed => FixedJointBuilder::new()
                .local_anchor1(na)
                .local_anchor2(nb)
                .contacts_enabled(false)
                .build()
                .into(),
            JointKind::Spherical => SphericalJointBuilder::new()
                .local_anchor1(na)
                .local_anchor2(nb)
                .contacts_enabled(false)
                .build()
                .into(),
            JointKind::Revolute { axis, limits } => {
                let axis = Unit::new_normalize(to_na_vec(axis.normalize_or_zero()));
                let mut b = RevoluteJointBuilder::new(axis)
                    .local_anchor1(na)
                    .local_anchor2(nb)
                    .contacts_enabled(false);
                if let Some((min, max)) = limits {
                    b = b.limits([min, max]);
                }
                b.build().into()
            }
        };
        self.impulse_joints.insert(ea.rigid, eb.rigid, data, true);
        self.joints.push((a, b));
        true
    }

    /// Число джойнтов (панель/тесты).
    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    /// Начатые столкновения последнего шага (пары id) и очистка буфера.
    pub fn take_collision_starts(&mut self) -> Vec<(u64, u64)> {
        std::mem::take(&mut self.collision_starts)
    }

    /// Движение «персонажа» с коллизиями (этап 23): виртуальная капсула
    /// в позе `pos`, желаемый сдвиг за кадр → фактический (со скольжением
    /// по стенам и стопом в пол) + флаг «стоит на земле». id — сущность
    /// персонажа: её собственное тело исключается из запроса (коллайдер
    /// персонажа стоит в мире, без исключения первый же шаг блокируется
    /// самим собой). Тело в PhysicsWorld не заводится — позицию
    /// интегрирует зовущий.
    pub fn move_character(
        &mut self,
        id: u64,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> (Vec3, bool) {
        self.query.update(&self.colliders);
        let controller = KinematicCharacterController::default();
        let shape =
            rapier3d::geometry::SharedShape::capsule_y(half_height.max(1e-3), radius.max(1e-3));
        let iso = nalgebra::Isometry3::translation(pos.x, pos.y, pos.z);
        let filter = match self.entries.get(&id) {
            Some(entry) => QueryFilter::default().exclude_rigid_body(entry.rigid),
            None => QueryFilter::default(),
        };
        let result = controller.move_shape(
            dt,
            &self.bodies,
            &self.colliders,
            &self.query,
            &*shape.0,
            &iso,
            to_na_vec(desired),
            filter,
            |_| {},
        );
        (from_na_vec(&result.translation), result.grounded)
    }

    /// Поза kinematic-тела из скрипта (set_next_kinematic — применит
    /// следующий step): коллайдер персонажа следует за сущностью, иначе
    /// запросы и рейкасты видят его на стартовой позиции. false — id не
    /// kinematic-тело.
    pub fn set_kinematic_pose(&mut self, id: u64, transform: Mat4) -> bool {
        let Some(entry) = self.entries.get(&id) else {
            return false;
        };
        if entry.kind != BodyKind::Kinematic {
            return false;
        }
        let Some(body) = self.bodies.get_mut(entry.rigid) else {
            return false;
        };
        let (pos, rot, _) = decompose(transform);
        body.set_next_kinematic_translation(to_na_vec(pos));
        body.set_next_kinematic_rotation(to_na_quat(rot));
        true
    }

    /// Мировая матрица тела (None — id неизвестен). Масштаб — тот, с
    /// которым тело заводилось (rapier его не хранит): без него синк позы
    /// в объект схлопывал бы масштаб ноды на первом же кадре Play.
    pub fn body_transform(&self, id: u64) -> Option<Mat4> {
        let entry = self.entries.get(&id)?;
        let body = self.bodies.get(entry.rigid)?;
        let pos = from_na_vec(body.translation());
        let rot = from_na_quat(body.rotation());
        Some(Mat4::from_rotation_translation(rot, pos) * Mat4::from_scale(entry.scale))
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
        Some((
            id,
            intersection.time_of_impact,
            from_na_vec(&intersection.normal),
        ))
    }

    /// id тел в порядке вставки (детерминизм тестов).
    pub fn body_ids(&self) -> &[u64] {
        &self.order
    }

    /// Вид тела по id сущности (None — тела нет).
    pub fn body_kind(&self, id: u64) -> Option<BodyKind> {
        self.entries.get(&id).map(|e| e.kind)
    }

    /// id тел, чью позу rapier реально симулирует (Dynamic): Static
    /// неизменны, Kinematic двигает зовущий (скрипты/контроллер) — синк
    /// позы из rapier откатывал бы их на стартовую (игрок замирал).
    /// Тип тела (тесты/панель). None — тела с таким id нет.
    pub fn body_kind_of(&self, id: u64) -> Option<BodyKind> {
        self.entries.get(&id).map(|e| e.kind)
    }

    /// Капсула ли коллайдер тела (тесты): форма опрашивается у rapier.
    pub fn collider_is_capsule(&self, id: u64) -> bool {
        use rapier3d::prelude::TypedShape;
        self.entries
            .get(&id)
            .and_then(|e| self.colliders.get(e.collider))
            .map(|c| matches!(c.shape().as_typed_shape(), TypedShape::Capsule(_)))
            .unwrap_or(false)
    }

    pub fn simulated_body_ids(&self) -> Vec<u64> {
        self.order
            .iter()
            .copied()
            .filter(|&id| self.body_kind(id) == Some(BodyKind::Dynamic))
            .collect()
    }
}

// ─── Конверсия glam ↔ nalgebra (rapier::na — та же версия, что у рапира) ──

/// Rigid-тело под вид и массу (общий хелпер add_body/add_body_mesh/
/// add_body_shapes): mass <= 0 у Dynamic — масса из объёма коллайдера
/// (плотность рапира 1.0), mass > 0 — явная дополнительная масса.
/// Static/Kinematic массу не читают. Поворот билдера — ось-угол.
fn body_builder(kind: BodyKind, mass: f32, pos: Vec3, rot: Quat) -> RigidBodyBuilder {
    let mut builder = match kind {
        BodyKind::Static => RigidBodyBuilder::fixed(),
        BodyKind::Dynamic => RigidBodyBuilder::dynamic(),
        BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
    };
    if kind == BodyKind::Dynamic && mass > 0.0 {
        builder = builder.additional_mass(mass.max(1e-3));
    }
    builder
        .translation(to_na_vec(pos))
        .rotation(to_na_quat(rot).scaled_axis())
}

/// Трение/упругость коллайдера: None в параметрах — глобальные дефолты
/// ([`FRICTION`], 0 = без отскока). Заданная упругость комбинируется по
/// Max (дефолт рапира Average съедал бы её вдвое об нулевой пол):
/// авторский «мяч 0.8» отскакивает ото всего.
fn with_surface(b: ColliderBuilder, surface: (Option<f32>, Option<f32>)) -> ColliderBuilder {
    let b = b.friction(surface.0.unwrap_or(FRICTION));
    match surface.1 {
        Some(r) => b
            .restitution(r)
            .restitution_combine_rule(rapier3d::dynamics::CoefficientCombineRule::Max),
        None => b.restitution(0.0),
    }
}

fn to_na_vec(v: Vec3) -> nalgebra::Vector3<f32> {
    nalgebra::vector![v.x, v.y, v.z]
}

fn to_na_point(v: Vec3) -> nalgebra::Point3<f32> {
    nalgebra::point![v.x, v.y, v.z]
}

fn from_na_vec(v: &nalgebra::Vector3<f32>) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn to_na_quat(q: Quat) -> UnitQuaternion<f32> {
    UnitQuaternion::from_quaternion(nalgebra::Quaternion::new(q.w, q.x, q.y, q.z))
}

fn from_na_quat(q: &UnitQuaternion<f32>) -> Quat {
    let q = q.as_ref();
    Quat::from_xyzw(q.i, q.j, q.k, q.w)
}

/// Позиция тела по хендлу (ноль, если тело исчезло — гонки с remove_body).
fn pos_of(bodies: &RigidBodySet, handle: RigidBodyHandle) -> Vec3 {
    bodies
        .get(handle)
        .map(|b| from_na_vec(b.translation()))
        .unwrap_or(Vec3::ZERO)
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
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(2, &dyn_params, cube);

        // 3 секунды шагами 1/60 — куб обязан успеть упасть и успокоиться.
        for _ in 0..180 {
            world.step(1.0 / 60.0);
        }
        let y = world.body_position(2).unwrap().y;
        // Верх пола y=0, полкуба 0.5 → центр ≈ 0.5 (± толеранс отскока).
        assert!(
            (y - 0.5).abs() < 0.05,
            "куб лежит на полу: y = {y}, ожидалось ≈ 0.5"
        );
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
        assert!(world
            .cast_ray(Vec3::new(50.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
            .is_none());
    }

    /// Два динамических тела сталкиваются: падающий куб сталкивается с
    /// лежащим (тела разъезжаются).
    #[test]
    fn dynamic_bodies_collide() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        // Один лежит на полу, второй падает точно сверху.
        world.add_body(
            2,
            &dyn_params,
            Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
        );
        world.add_body(
            3,
            &dyn_params,
            Mat4::from_translation(Vec3::new(0.0, 2.5, 0.0)),
        );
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

    /// Масштаб ноды переживает симуляцию: body_transform возвращает позу
    /// С масштабом, с которым тело заводилось (иначе синк позы в объект
    /// схлопывал визуальный масштаб на первом кадре Play).
    #[test]
    fn body_transform_keeps_scale() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        // Статичный «пол арены» 20×1×20 — как в test_play.ges.
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))
            * Mat4::from_scale(Vec3::new(20.0, 1.0, 20.0));
        world.add_body(1, &BodyParams::default(), floor);
        // Динамический ящик с неравномерным масштабом.
        let box_m = Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0))
            * Mat4::from_scale(Vec3::new(3.0, 2.0, 0.5));
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(2, &dyn_params, box_m);

        // Масштаб виден сразу и не теряется после шагов симуляции.
        for (id, want) in [
            (1, Vec3::new(20.0, 1.0, 20.0)),
            (2, Vec3::new(3.0, 2.0, 0.5)),
        ] {
            let m = world.body_transform(id).expect("тело есть");
            let (_, _, s) = decompose(m);
            assert_eq!(s, want, "масштаб тела {id} до шагов");
        }
        for _ in 0..60 {
            world.step(1.0 / 60.0);
        }
        let m = world.body_transform(2).expect("ящик жив");
        let (_, _, s) = decompose(m);
        let pos = world.body_position(2).expect("позиция есть");
        // Поза после шагов идёт через quat→mat — допуск f32 (не бит-в-бит).
        assert!(
            (s - Vec3::new(3.0, 2.0, 0.5)).abs().max_element() < 1e-4,
            "масштаб ящика после падения: {s}"
        );
        assert!(
            pos.y > 1.0,
            "ящик лёг на пол 20×1 (верх y=0, полвысоты 1): {pos}"
        );
    }

    /// Перенос носителем: kinematic-платформа, сдвинутая set_kinematic_pose,
    /// рапортует прирост позы за шаг; ground_delta бьёт лучом в ноги и
    /// возвращает дельту платформы под точкой. Собственное тело персонажа
    /// исключено: раньше луч бил в свою капсулу, перенос удваивал движение
    /// каждый кадр (разгон и провал сквозь пол).
    #[test]
    fn kinematic_delta_and_ground_carry() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let platform = Mat4::from_translation(Vec3::new(0.0, 0.75, 0.0))
            * Mat4::from_scale(Vec3::new(3.0, 0.5, 2.0));
        let kin = BodyParams {
            kind: BodyKind::Kinematic,
            collider: ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        };
        world.add_body(1, &kin, platform);
        // Персонаж: kinematic-капсула у ног на платформе (по конвенции
        // движка она следует за сущностью).
        let capsule = BodyParams {
            kind: BodyKind::Kinematic,
            collider: ColliderKind::Capsule,
            mass: 1.0,
            ..Default::default()
        };
        world.add_body(
            2,
            &capsule,
            Mat4::from_translation(Vec3::new(0.0, 1.95, 0.0)),
        );

        // Шаг без движения — дельта платформы ноль, а не дельта капсулы.
        world.step(1.0 / 60.0);
        assert_eq!(
            world.ground_delta(2, Vec3::new(0.0, 1.15, 0.0)),
            Some(Vec3::ZERO),
            "стоит — дельта ноль"
        );

        // Скрипт сдвинул платформу на +0.05: дельта шага видна под точкой,
        // собственная капсула персонажа луч не перехватывает.
        world.set_kinematic_pose(
            1,
            Mat4::from_translation(Vec3::new(0.05, 0.75, 0.0))
                * Mat4::from_scale(Vec3::new(3.0, 0.5, 2.0)),
        );
        world.step(1.0 / 60.0);
        let d = world
            .ground_delta(2, Vec3::new(0.05, 1.15, 0.0))
            .expect("платформа под точкой");
        assert!((d.x - 0.05).abs() < 1e-4, "дельта носителя: {d:?}");
        // Мимо платформы — None.
        assert_eq!(
            world.ground_delta(2, Vec3::new(50.0, 1.1, 0.0)),
            None,
            "мимо носителя"
        );
    }

    /// Трение 0.2: ящик на пандусе 17° (rot_z −0.3, как в test_play)
    /// съезжает — дефолт rapier 0.5 заставлял его липнуть. rot_z −0.3
    /// наклоняет ось X: высокий конец — −X, скат — к +X.
    #[test]
    fn box_slides_down_ramp() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let ramp =
            Mat4::from_rotation_translation(Quat::from_rotation_z(-0.3), Vec3::new(0.0, 0.75, 0.0))
                * Mat4::from_scale(Vec3::new(5.0, 0.4, 2.5));
        world.add_body(1, &BodyParams::default(), ramp);
        // Ящик у высокого конца (−X), над поверхностью склона.
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(
            2,
            &dyn_params,
            Mat4::from_translation(Vec3::new(-1.5, 1.6, 0.0)),
        );
        for _ in 0..120 {
            world.step(1.0 / 60.0);
        }
        let p = world.body_position(2).expect("ящик жив");
        // 2 с скольжения ≈ 1.4 м от старта −1.5 → x заметно правее, ещё на
        // пандусе (низкий конец x ≈ +2.4).
        assert!(p.x > 0.2, "ящик съезжает к +X: {p:?}");
        assert!(p.y > 0.5, "ещё на пандусе, не сорвался: y = {p:?}");
    }

    /// remove_body убирает тело: рейкаст сквозь него проходит.
    #[test]
    fn remove_body_clears_collision() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let wall = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0))
            * Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0));
        world.add_body(5, &BodyParams::default(), wall);
        assert!(world
            .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0)
            .is_some());
        assert!(world.remove_body(5));
        assert!(!world.remove_body(5), "повторное удаление — false");
        assert!(world.is_empty());
        assert!(world
            .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0)
            .is_none());
    }

    /// Событие столкновения: падающий куб касается пола — пара (куб, пол)
    /// в буфере начатых.
    #[test]
    fn collision_start_events_fire() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        world.add_body(1, &BodyParams::default(), floor);
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(
            2,
            &dyn_params,
            Mat4::from_translation(Vec3::new(0.0, 1.2, 0.0)),
        );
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
                99,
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
            99,
            pos,
            Vec3::new(2.0 * (1.0 / 60.0), 0.0, 0.0),
            0.4,
            0.5,
            1.0 / 60.0,
        );
        pos += d;
        assert!(
            pos.x > before.x + 0.02,
            "ходьба работает: dx = {}",
            pos.x - before.x
        );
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
            ..Default::default()
        };
        world.add_body(2, &sphere, Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)));
        for _ in 0..120 {
            world.step(1.0 / 60.0);
        }
        // Сфера r=0.5 лежит центром на 0.5.
        let y = world.body_position(2).unwrap().y;
        assert!((y - 0.5).abs() < 0.05, "сфера на полу: y = {y}");
    }

    /// Запечённые формы (П3): compound из бокса-пола и куб-«стол», стоящий
    /// в стороне. Динамический куб ложится на пол (составная форма держит),
    /// рейкасты бьют в оба куска и мимо.
    #[test]
    fn baked_shapes_compound_collides() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let shapes = vec![
            BakedShape::Box {
                center: [0.0, -0.1, 0.0],
                half: [5.0, 0.1, 5.0],
            },
            BakedShape::Box {
                center: [3.0, 0.5, 0.0],
                half: [0.5, 0.5, 0.5],
            },
        ];
        world.add_body_shapes(1, &BodyParams::default(), Mat4::IDENTITY, &shapes);
        // Куб на пол — Compound-коллайдер обязан остановить на высоте пола.
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(
            2,
            &dyn_params,
            Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
        );
        for _ in 0..180 {
            world.step(1.0 / 60.0);
        }
        let y = world.body_position(2).unwrap().y;
        assert!((y - 0.5).abs() < 0.05, "куб на полу из COLS: y = {y}");
        // Рейкасты: оба куска ловят, мимо — нет; id один и тот же (одно тело).
        for (x, hit) in [(-2.0, true), (3.0, true), (50.0, false)] {
            let got = world.cast_ray(Vec3::new(x, 5.0, 0.0), Vec3::NEG_Y, 100.0);
            assert_eq!(got.is_some(), hit, "рейкаст x={x}: {got:?}");
            if let Some((id, _, _)) = got {
                assert_eq!(id, 1);
            }
        }
        // Вырожденный hull (меньше 4 непланарных точек) — не паника: тело
        // создаётся с болванкой-коллайдером.
        world.add_body_shapes(
            3,
            &BodyParams::default(),
            Mat4::IDENTITY,
            &[BakedShape::Hull(vec![
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
            ])],
        );
        assert_eq!(world.body_ids().len(), 3, "id 3 добавлен");
    }

    /// Тримеш бокса (центр, полуразмеры): 8 вершин / 12 треугольников.
    fn box_trimesh(center: [f32; 3], half: [f32; 3]) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let [cx, cy, cz] = center;
        let [hx, hy, hz] = half;
        let verts = vec![
            [cx - hx, cy - hy, cz - hz],
            [cx + hx, cy - hy, cz - hz],
            [cx + hx, cy + hy, cz - hz],
            [cx - hx, cy + hy, cz - hz],
            [cx - hx, cy - hy, cz + hz],
            [cx + hx, cy - hy, cz + hz],
            [cx + hx, cy + hy, cz + hz],
            [cx - hx, cy + hy, cz + hz],
        ];
        let indices = vec![
            [0, 2, 1],
            [0, 3, 2], // -z
            [4, 5, 6],
            [4, 6, 7], // +z
            [0, 4, 7],
            [0, 7, 3], // -x
            [1, 2, 6],
            [1, 6, 5], // +x
            [0, 1, 5],
            [0, 5, 4], // -y
            [3, 2, 6],
            [3, 6, 7], // +y
        ];
        (verts, indices)
    }

    /// 52a: тримеш-тело любого вида — кинематик-сетка двигается
    /// set_kinematic_pose, рейкаст следует за ней.
    #[test]
    fn kinematic_mesh_moves_and_raycast_follows() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let (verts, indices) = box_trimesh([0.0, 1.0, 0.0], [0.5, 1.0, 0.5]);
        world.add_body_mesh(1, &BodyParams { kind: BodyKind::Kinematic, ..Default::default() }, Mat4::IDENTITY, &verts, &indices);
        assert!(
            world
                .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0)
                .is_some(),
            "стена на месте"
        );
        // Сдвиг стены на +6 (поза тела — мировая, сетка в локале нуля).
        world.set_kinematic_pose(1, Mat4::from_translation(Vec3::new(6.0, 0.0, 0.0)));
        world.step(1.0 / 60.0);
        assert!(
            world
                .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 4.0)
                .is_none(),
            "на старом месте пусто"
        );
        assert!(
            world
                .cast_ray(Vec3::new(2.0, 1.0, 0.0), Vec3::X, 50.0)
                .is_some(),
            "рейкаст следует за сеткой"
        );
    }

    /// 52a: динамический куб на кинематик-платформе из сетки едет с ней
    /// (контакты + трение), не проваливаясь сквозь треугольники.
    #[test]
    fn dynamic_cube_carried_by_kinematic_mesh() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        // Платформа-сетка: верх на y=0.4, длинная — с запасом на проскальзывание.
        let (pverts, pinds) = box_trimesh([0.0, 0.2, 0.0], [5.0, 0.2, 1.5]);
        world.add_body_mesh(1, &BodyParams { kind: BodyKind::Kinematic, ..Default::default() }, Mat4::IDENTITY, &pverts, &pinds);
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(
            2,
            &dyn_params,
            Mat4::from_translation(Vec3::new(0.0, 0.95, 0.0)),
        );
        // Платформа ползёт +0.02 за шаг (1.2 м/с), полтора метра пути.
        for i in 0..90 {
            let x = 0.02 * (i as f32 + 1.0);
            world.set_kinematic_pose(1, Mat4::from_translation(Vec3::new(x, 0.0, 0.0)));
            world.step(1.0 / 60.0);
        }
        let p = world.body_position(2).unwrap();
        assert!(p.x > 0.5, "куб утащен платформой: {p:?}");
        assert!(p.y > 0.4 && p.y < 2.0, "куб на платформе, не сквозь: {p:?}");
    }

    /// 52b: авторские трение/упругость доходят до коллайдера. Мяч с
    /// restitution 0.8 после первого касания отскакивает выше 1.2 м,
    /// такой же без упругости — почти не подскакивает.
    #[test]
    fn restitution_params_apply() {
        let floor = Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0))
            * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0));
        let drop = |restitution: Option<f32>| {
            let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
            world.add_body(1, &BodyParams::default(), floor);
            // Сфера: контакт-точка с restitution, без плоских солвер-артефаксов
            // бокса (бокс на плоский бокс подскакивает на коррекции).
            let params = BodyParams {
                kind: BodyKind::Dynamic,
                collider: ColliderKind::Sphere,
                restitution,
                ..Default::default()
            };
            world.add_body(2, &params, Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)));
            let mut touched = false;
            let mut rebound = 0.0f32;
            for _ in 0..240 {
                world.step(1.0 / 60.0);
                let y = world.body_position(2).unwrap().y;
                let was = touched;
                if y < 0.6 {
                    touched = true;
                }
                // Реbound — с кадра ПОСЛЕ касания: сам кадр касания ловит
                // падающее тело в полёте (иначе «отскок» = точка пересечения).
                if was {
                    rebound = rebound.max(y);
                }
            }
            (touched, rebound)
        };
        let (touched, bounce) = drop(Some(0.8));
        assert!(touched, "мяч коснулся пола");
        assert!(bounce > 1.2, "отскок с restitution 0.8: {bounce}");
        let (_, dead) = drop(None);
        assert!(dead < 0.55, "без упругости отскока нет (покой ~0.5): {dead}");
    }

    /// 52d: fixed держит дистанцию и уходит с телом при remove_body.
    #[test]
    fn fixed_joint_holds_and_cleans_up() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(1, &dyn_params, Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0)));
        world.add_body(2, &dyn_params, Mat4::from_translation(Vec3::new(1.0, 5.0, 0.0)));
        assert!(world.add_joint(
            1,
            2,
            JointKind::Fixed,
            Vec3::new(0.5, 0.0, 0.0),
            Vec3::new(-0.5, 0.0, 0.0),
        ));
        assert!(
            !world.add_joint(1, 99, JointKind::Fixed, Vec3::ZERO, Vec3::ZERO),
            "нет второго тела — false"
        );
        for _ in 0..60 {
            world.step(1.0 / 60.0);
        }
        let (p1, p2) = (
            world.body_position(1).unwrap(),
            world.body_position(2).unwrap(),
        );
        let d = (p2 - p1).length();
        assert!((d - 1.0).abs() < 0.15, "fixed держит дистанцию: {d}");
        assert_eq!(world.joint_count(), 1);
        assert!(world.remove_body(2));
        assert_eq!(world.joint_count(), 0, "джойнт ушёл вместе с телом");
    }

    /// 52d: revolute-маятник качается под гравитацией, сохраняя длину
    /// связки (контакты между телами выключены — груз заметает якорь).
    #[test]
    fn revolute_pendulum_swing() {
        let mut world = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let dyn_params = BodyParams {
            kind: BodyKind::Dynamic,
            ..Default::default()
        };
        world.add_body(1, &BodyParams::default(), Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0)));
        world.add_body(2, &dyn_params, Mat4::from_translation(Vec3::new(1.0, 5.0, 0.0)));
        assert!(world.add_joint(
            1,
            2,
            JointKind::Revolute {
                axis: Vec3::Z,
                limits: None,
            },
            Vec3::ZERO,
            Vec3::new(-1.0, 0.0, 0.0),
        ));
        // Период маятника L=1 ~ 2 c — момент t может застать груз на подъёме,
        // поэтому следим, что он проходил низ дуги (якорь на y=5, низ y=4).
        let mut min_y = f32::MAX;
        for _ in 0..240 {
            world.step(1.0 / 60.0);
            min_y = min_y.min(world.body_position(2).unwrap().y);
        }
        let p2 = world.body_position(2).unwrap();
        let reach = (p2 - Vec3::new(0.0, 5.0, 0.0)).length();
        assert!((reach - 1.0).abs() < 0.2, "маятник держит длину: {reach}");
        assert!(min_y < 4.1, "груз проходил низ дуги: {min_y}");
    }
}

