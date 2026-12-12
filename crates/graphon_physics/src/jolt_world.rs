//! Адаптер ядра graphon_jolt под публичный API graphon_physics
//! (дословные сигнатуры rapier-обёртки — app-слой не замечает замены).
//!
//! Ответственность адаптера: авторские id сущностей ↔ индексы тел ядра,
//! запекание масштаба ноды в размеры форм (rapier масштаб не хранил —
//! восстанавливаем в body_transform), COMBINE-правила поверхностей
//! (трение — среднее, упругость — максимум), семантика mass (добавка
//! к массе формы, как rapier additional_mass).

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use graphon_jolt::body::{BodySettings, MotionType};
use graphon_jolt::mesh::TriMesh;
use graphon_jolt::shapes::{CompoundChild, Shape};
use graphon_jolt::world::{BodyId, PhysicsSystem, QueryFilter};

use crate::{
    BakedShape, BodyKind, BodyParams, ColliderKind, ColliderSnapshot, ColliderSnapshotChild,
    ColliderSnapshotShape, JointKind, FRICTION,
};

pub use graphon_jolt::ContactEventKind;

/// Событие контакта пары сущностей (author id, как во всём движке).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CollisionEvent {
    pub a: u64,
    pub b: u64,
    pub kind: ContactEventKind,
    /// Суммарный нормальный импульс удара за шаг (Started; Stopped — 0).
    pub impulse: f32,
    /// Средняя точка контакта (мир; Stopped — ноль).
    pub point: Vec3,
}

/// Полный оперативный снимок адаптера: core solver-state, сопоставление
/// author ID, масштаб, слои и последние события. Не изменяет реплей и
/// не предназначен для стабильного файлового формата.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct PhysicsWorldSnapshot {
    core: graphon_jolt::PhysicsSnapshot,
    ids: HashMap<u64, BodyId>,
    order: Vec<u64>,
    scale_of: HashMap<u64, Vec3>,
    events: Vec<CollisionEvent>,
    layer_masks: [u16; 16],
}

impl PhysicsWorldSnapshot {
    /// Формат GPSA v1: author-id mapping + runtime GPSN solver state;
    /// JSON сохраняет значения f32 без потерь, а коллизии и joints
    /// продолжаются с того же шага после восстановления.
    pub fn to_bytes(&self) -> std::io::Result<Vec<u8>> {
        let json = serde_json::to_vec(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut bytes = Vec::with_capacity(json.len() + 8);
        bytes.extend_from_slice(b"GPSA");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&json);
        Ok(bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> std::io::Result<Self> {
        let invalid = |msg: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, msg);
        if bytes.len() < 8 || &bytes[..4] != b"GPSA" {
            return Err(invalid("invalid GPSA header"));
        }
        if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != 1 {
            return Err(invalid("unsupported GPSA snapshot version"));
        }
        if bytes.len() > 256 * 1024 * 1024 {
            return Err(invalid("GPSA snapshot exceeds 256 MiB"));
        }
        let mut snapshot: Self = serde_json::from_slice(&bytes[8..])
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Обязательно валидируем внутренние индексы/коллайдеры GPSN;
        // JSON Deserialize сам по себе гарантирует лишь типы полей.
        let core = graphon_jolt::PhysicsSnapshot::from_bytes(&snapshot.core.to_bytes()?)?;
        snapshot.core = core;
        let mut check = PhysicsSystem::new(Vec3::ZERO);
        check.restore_snapshot(&snapshot.core);
        if snapshot.ids.len() > 1_000_000
            || snapshot
                .order
                .iter()
                .any(|id| !snapshot.ids.contains_key(id))
            || snapshot
                .scale_of
                .keys()
                .any(|id| !snapshot.ids.contains_key(id))
            || snapshot
                .ids
                .iter()
                .any(|(&author_id, &body)| check.body(body).is_none_or(|b| b.user_id != author_id))
        {
            return Err(invalid("GPSA author ID mapping is inconsistent"));
        }
        Ok(snapshot)
    }
}

/// Live Play collider snapshot, including the previous and current fixed-step
/// poses. The GPU deformable solver interpolates the actual Jolt collider on
/// each substep, without changing the rigid body's authoritative state.
#[derive(Clone, Copy, Debug)]
pub struct DeformableColliderProxy {
    pub body_id: u64,
    /// 0 sphere, 1 box, 2 capsule, 3 cylinder, 4 cone, 5 conservative hull/mesh AABB.
    pub shape: u32,
    /// radius for sphere; (radius, half-height) for axial shapes;
    /// half extents for boxes.
    pub dimensions: Vec3,
    pub previous_position: Vec3,
    pub current_position: Vec3,
    pub previous_rotation: Quat,
    pub current_rotation: Quat,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    pub friction: f32,
}

fn emit_deformable_shape(
    out: &mut Vec<DeformableColliderProxy>,
    id: u64,
    shape: &Shape,
    from: (Vec3, Quat),
    to: (Vec3, Quat),
    velocities: (Vec3, Vec3),
    friction: f32,
) {
    if let Shape::Compound { children } = shape {
        for child in children {
            emit_deformable_shape(
                out,
                id,
                &child.shape,
                (from.0 + from.1 * child.translation, from.1 * child.rotation),
                (to.0 + to.1 * child.translation, to.1 * child.rotation),
                (
                    velocities.0 + velocities.1.cross(to.1 * child.translation),
                    velocities.1,
                ),
                friction,
            );
        }
        return;
    }
    let (kind, dimensions, offset) = match shape {
        Shape::Sphere { radius } => (0, Vec3::new(*radius, 0., 0.), Vec3::ZERO),
        Shape::Box { half } => (1, *half, Vec3::ZERO),
        Shape::Capsule {
            radius,
            half_height,
        } => (2, Vec3::new(*radius, *half_height, 0.), Vec3::ZERO),
        Shape::Cylinder {
            radius,
            half_height,
        } => (3, Vec3::new(*radius, *half_height, 0.), Vec3::ZERO),
        Shape::Cone {
            radius,
            half_height,
        } => (4, Vec3::new(*radius, *half_height, 0.), Vec3::ZERO),
        Shape::Hull { .. } | Shape::Mesh { .. } => {
            let bounds = shape.local_bounds();
            if !bounds.min.is_finite() || !bounds.max.is_finite() {
                return;
            }
            (5, bounds.half_extents(), bounds.center())
        }
        Shape::Compound { .. } => unreachable!(),
    };
    if !dimensions.is_finite() || dimensions.min_element() < 0. {
        return;
    }
    out.push(DeformableColliderProxy {
        body_id: id,
        shape: kind,
        dimensions,
        previous_position: from.0 + from.1 * offset,
        current_position: to.0 + to.1 * offset,
        previous_rotation: from.1,
        current_rotation: to.1,
        linear_velocity: velocities.0 + velocities.1.cross(to.1 * offset),
        angular_velocity: velocities.1,
        friction,
    });
}

/// Мир физики поверх graphon_jolt (дроп-ин замена rapier-обёртки).
pub struct PhysicsWorldJolt {
    sys: PhysicsSystem,
    /// Авторский id сущности → тело ядра.
    ids: HashMap<u64, BodyId>,
    /// Порядок вставки (body_ids() — детерминированный обход).
    order: Vec<u64>,
    /// Масштаб ноды на момент add_body (восстанавливаем в body_transform).
    scale_of: HashMap<u64, Vec3>,
    /// Буфер событий контактов последнего шага (Started/Stopped).
    events: Vec<CollisionEvent>,
    /// Матрица коллизий слоёв (ПР3): строка на слой — битмаска. Дефолт —
    /// все слои со всеми; старт Play ставит матрицу проекта.
    layer_masks: [u16; 16],
}

fn collider_snapshot_shape(shape: &Shape) -> ColliderSnapshotShape {
    match shape {
        Shape::Sphere { radius } => ColliderSnapshotShape::Sphere { radius: *radius },
        Shape::Box { half } => ColliderSnapshotShape::Box { half: *half },
        Shape::Capsule {
            half_height,
            radius,
        } => ColliderSnapshotShape::Capsule {
            half_height: *half_height,
            radius: *radius,
        },
        Shape::Cylinder {
            half_height,
            radius,
        } => ColliderSnapshotShape::Cylinder {
            half_height: *half_height,
            radius: *radius,
        },
        Shape::Cone {
            half_height,
            radius,
        } => ColliderSnapshotShape::Cone {
            half_height: *half_height,
            radius: *radius,
        },
        Shape::Hull { points, .. } => ColliderSnapshotShape::Hull {
            points: points.clone(),
            triangles: shape
                .hull_faces()
                .unwrap_or(&[])
                .iter()
                .map(|face| [face[0] as u32, face[1] as u32, face[2] as u32])
                .collect(),
        },
        Shape::Mesh { mesh } => ColliderSnapshotShape::Mesh {
            vertices: mesh.vertices().to_vec(),
            triangles: mesh.triangles().to_vec(),
        },
        Shape::Compound { children } => ColliderSnapshotShape::Compound {
            children: children
                .iter()
                .map(|child| ColliderSnapshotChild {
                    translation: child.translation,
                    rotation: child.rotation,
                    shape: collider_snapshot_shape(&child.shape),
                })
                .collect(),
        },
    }
}

impl PhysicsWorldJolt {
    pub fn new(gravity: Vec3) -> Self {
        Self {
            sys: PhysicsSystem::new(gravity),
            ids: HashMap::new(),
            order: Vec::new(),
            scale_of: HashMap::new(),
            events: Vec::new(),
            layer_masks: [0xFFFF; 16],
        }
    }

    pub fn snapshot(&self) -> PhysicsWorldSnapshot {
        PhysicsWorldSnapshot {
            core: self.sys.snapshot(),
            ids: self.ids.clone(),
            order: self.order.clone(),
            scale_of: self.scale_of.clone(),
            events: self.events.clone(),
            layer_masks: self.layer_masks,
        }
    }

    pub fn save_snapshot_to_file(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        std::fs::write(path, self.snapshot().to_bytes()?)
    }

    pub fn load_snapshot_from_file(
        &mut self,
        path: impl AsRef<std::path::Path>,
    ) -> std::io::Result<()> {
        let data = std::fs::read(path)?;
        let snapshot = PhysicsWorldSnapshot::from_bytes(&data)?;
        self.restore_snapshot(&snapshot);
        Ok(())
    }

    /// Откат симуляции вместе с author-id mapping без смены thread pool.
    pub fn restore_snapshot(&mut self, snapshot: &PhysicsWorldSnapshot) {
        self.sys.restore_snapshot(&snapshot.core);
        self.ids.clone_from(&snapshot.ids);
        self.order.clone_from(&snapshot.order);
        self.scale_of.clone_from(&snapshot.scale_of);
        self.events.clone_from(&snapshot.events);
        self.layer_masks = snapshot.layer_masks;
    }

    /// Матрица коллизий слоёв (ПР3): строки-битмаски; живые тела ядра
    /// перекэшируют свою строку.
    pub fn set_layer_masks(&mut self, masks: [u16; 16]) {
        self.layer_masks = masks;
        self.sys.set_layer_masks(masks);
    }

    /// Число рабочих потоков ядра (0/1 — последовательный режим).
    /// Значение больше 1 включает параллельные narrow phase и островной
    /// солвер; результат бит-в-бит тот же (острова независимы), что и у
    /// одного потока.
    pub fn set_threads(&mut self, threads: usize) {
        self.sys.set_threads(threads);
    }

    /// Текущее число потоков ядра (0 — не задано, последовательный режим).
    pub fn threads(&self) -> usize {
        self.sys.threads()
    }

    pub fn gravity(&self) -> Vec3 {
        self.sys.gravity()
    }

    pub fn set_gravity(&mut self, gravity: Vec3) {
        self.sys.set_gravity(gravity);
    }

    /// Снимок состояния мира (В2-12): FNV-хэш тел ядра — сверка прогонов
    /// и покадровая проверка реплея.
    pub fn state_hash(&self) -> u64 {
        self.sys.state_hash()
    }

    /// Шаг с профилированием фаз (В2-12): тайминги фаз шага и счётчики
    /// нагрузки (`graphon_jolt::StepStats`) — бенчи и диагностика.
    pub fn step_profile(&mut self, dt: f32) -> graphon_jolt::StepStats {
        self.sys.step_profile(dt)
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Трение/упругость тела: None → глобальные дефолты ([`FRICTION`], 0).
    fn surface(params: &BodyParams) -> (f32, f32) {
        (
            params.friction.unwrap_or(FRICTION),
            params.restitution.unwrap_or(0.0),
        )
    }

    /// Форма примитива из ColliderKind + масштаб + авторский оверрайд
    /// размера (None — размер выводится из scale ноди, см.
    /// [`crate::derived_size`]).
    fn primitive_shape(collider: ColliderKind, scale: Vec3, size: Option<[f32; 3]>) -> Shape {
        let half = |v: f32| v.max(1e-3);
        let s = size.unwrap_or_else(|| crate::derived_size(collider, scale));
        match collider {
            ColliderKind::Box => Shape::Box {
                half: Vec3::new(half(s[0]), half(s[1]), half(s[2])),
            },
            ColliderKind::Sphere => Shape::Sphere { radius: half(s[0]) },
            ColliderKind::Capsule => Shape::Capsule {
                half_height: half(s[1]),
                radius: half(s[0]),
            },
            ColliderKind::Cylinder => Shape::Cylinder {
                half_height: half(s[1]),
                radius: half(s[0]),
            },
            // Apex в +hh: тело «стоит» на базовом круге.
            ColliderKind::Cone => Shape::Cone {
                half_height: half(s[1]),
                radius: half(s[0]),
            },
            // Без данных сетки не построить: пустой TriMesh честно ни с
            // чем не сталкивается (данные — только через add_body_mesh).
            ColliderKind::Mesh => Shape::Mesh {
                mesh: Arc::new(TriMesh::new(Vec::new(), Vec::new())),
            },
            // Пустая оболочка-болванка (как у Mesh): данные — через
            // add_body_hull.
            ColliderKind::Hull => Shape::hull(Vec::new()),
        }
    }

    fn insert(&mut self, id: u64, params: &BodyParams, transform: Mat4, shape: Shape) {
        self.remove_body(id);
        let (pos, rot, scale) = decompose(transform);
        let (friction, restitution) = Self::surface(params);
        // rapier: mass > 0 у Dynamic — additional_mass (ДОБАВКА к массе
        // формы при плотности 1.0). Повторяем: считаем массу формы здесь
        // и отдаём ядру итог.
        let mass_override = match params.kind {
            BodyKind::Dynamic if params.mass > 0.0 => {
                let mp = shape.mass_properties(1.0);
                Some(mp.mass + params.mass)
            }
            _ => None,
        };
        let motion_type = match params.kind {
            BodyKind::Static => MotionType::Static,
            BodyKind::Dynamic => MotionType::Dynamic,
            BodyKind::Kinematic => MotionType::Kinematic,
        };
        let body_id = self.sys.add_body(BodySettings {
            position: pos,
            rotation: rot,
            shape,
            motion_type,
            friction,
            restitution,
            mass_override,
            user_id: id,
            // Слои коллизий (ПР3): слой тела + кэш строки матрицы.
            collision_layer: params.collision_layer,
            layer_mask: self.layer_masks[params.collision_layer as usize],
            is_sensor: params.sensor,
        });
        self.ids.insert(id, body_id);
        self.scale_of.insert(id, scale);
        self.order.push(id);
    }

    pub fn add_body(&mut self, id: u64, params: &BodyParams, transform: Mat4) {
        let (_, _, scale) = decompose(transform);
        let shape = Self::primitive_shape(params.collider, scale, params.size);
        self.insert(id, params, transform, shape);
    }

    /// Тело с коллайдером-сеткой: точная триангулированная геометрия
    /// (уровни). Масштаб ноды запекается в вершины (как rapier-версия).
    pub fn add_body_mesh(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        vertices: &[[f32; 3]],
        indices: &[[u32; 3]],
    ) {
        let (_, _, scale) = decompose(transform);
        if params.kind != BodyKind::Static && vertices.len() > 50_000 {
            log::warn!(
                "физика: движущийся trimesh из {} вершин — узкая фаза будет дорогой",
                vertices.len()
            );
        }
        let scaled: Vec<Vec3> = vertices
            .iter()
            .map(|v| Vec3::new(v[0] * scale.x, v[1] * scale.y, v[2] * scale.z))
            .collect();
        // Dynamic concave meshes с десятками тысяч треугольников
        // непригодны для real-time narrow phase. Вместо построения
        // дорогого движущегося BVH используем консервативный AABB
        // compound: содержит исходную геометрию, но заполняет пустоты.
        // Для точной формы автор должен использовать baked COLS.
        const DYNAMIC_MESH_VERT_LIMIT: usize = 50_000;
        const DYNAMIC_MESH_TRI_LIMIT: usize = 75_000;
        if params.kind == BodyKind::Dynamic
            && !scaled.is_empty()
            && (scaled.len() > DYNAMIC_MESH_VERT_LIMIT || indices.len() > DYNAMIC_MESH_TRI_LIMIT)
        {
            let mut bounds = graphon_jolt::Aabb::invalid();
            for &p in &scaled {
                bounds.include_point(p);
            }
            let child = CompoundChild {
                rotation: Quat::IDENTITY,
                translation: bounds.center(),
                shape: Shape::Box {
                    half: bounds.half_extents().max(Vec3::splat(1e-3)),
                },
            };
            log::warn!(
                "физика: dynamic trimesh {} вершин / {} треугольников превышает лимит;                  применён консервативный AABB collider (для точности используйте COLS)",
                scaled.len(), indices.len()
            );
            self.insert(
                id,
                params,
                transform,
                Shape::Compound {
                    children: vec![child],
                },
            );
            return;
        }
        let tris: Vec<[u32; 3]> = indices.to_vec();
        let shape = Shape::Mesh {
            mesh: Arc::new(TriMesh::new(scaled, tris)),
        };
        self.insert(id, params, transform, shape);
    }

    /// Тело с коллайдером-выпуклой-оболочкой: вершины меша (грубейший
    /// LOD рендера) как облако точек, масштаб запекается (как в
    /// add_body_mesh). Для выпуклых пропсов — дешевле trimesh: support
    /// O(n) вместо BVH-прохода. shortcut: точки без квантования/капа —
    /// пропсы обычно до нескольких тысяч вершин; при десятках тысяч
    /// брать декимацию LOD'а или кап.
    pub fn add_body_hull(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        vertices: &[[f32; 3]],
    ) {
        let (_, _, scale) = decompose(transform);
        if params.kind != BodyKind::Static && vertices.len() > 50_000 {
            log::warn!(
                "физика: движущийся hull из {} точек — support O(n) в GJK дорожает",
                vertices.len()
            );
        }
        let points: Vec<Vec3> = vertices
            .iter()
            .map(|v| Vec3::new(v[0] * scale.x, v[1] * scale.y, v[2] * scale.z))
            .collect();
        let shape = if params.kind != BodyKind::Static && points.len() > 64 {
            log::warn!(
                "физика: moving Hull {} вершин — консервативный 26-DOP LOD с ≤64 вершинами;                  для точного контакта используйте baked COLS",
                points.len()
            );
            Shape::hull_bounded(points, 64)
        } else {
            Shape::hull(points)
        };
        self.insert(id, params, transform, shape);
    }

    /// Тело с коллайдерами из ассета (блок COLS .gem): compound из
    /// запечённых форм в локале меша, масштаб запекается как в
    /// add_body_mesh. Вырожденный hull — warn и пропуск куска.
    pub fn add_body_shapes(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        shapes: &[BakedShape],
    ) {
        let (_, _, scale) = decompose(transform);
        let mut children: Vec<CompoundChild> = Vec::new();
        for s in shapes {
            match s {
                BakedShape::Box { center, half } => {
                    children.push(CompoundChild {
                        rotation: Quat::IDENTITY,
                        translation: Vec3::new(
                            center[0] * scale.x,
                            center[1] * scale.y,
                            center[2] * scale.z,
                        ),
                        shape: Shape::Box {
                            half: Vec3::new(
                                (half[0] * scale.x).max(1e-3),
                                (half[1] * scale.y).max(1e-3),
                                (half[2] * scale.z).max(1e-3),
                            ),
                        },
                    });
                }
                BakedShape::Sphere { center, radius } => {
                    children.push(CompoundChild {
                        rotation: Quat::IDENTITY,
                        translation: Vec3::new(
                            center[0] * scale.x,
                            center[1] * scale.y,
                            center[2] * scale.z,
                        ),
                        shape: Shape::Sphere {
                            radius: (radius * scale.x).max(1e-3),
                        },
                    });
                }
                BakedShape::Hull(points) => {
                    if points.len() < 4 {
                        log::warn!(
                            "физика: вырожденный hull из {} точек — кусок пропущен",
                            points.len()
                        );
                        continue;
                    }
                    let scaled: Vec<Vec3> = points
                        .iter()
                        .map(|p| Vec3::new(p[0] * scale.x, p[1] * scale.y, p[2] * scale.z))
                        .collect();
                    children.push(CompoundChild {
                        rotation: Quat::IDENTITY,
                        translation: Vec3::ZERO,
                        shape: if params.kind != BodyKind::Static && scaled.len() > 64 {
                            Shape::hull_bounded(scaled, 64)
                        } else {
                            Shape::hull(scaled)
                        },
                    });
                }
            }
        }
        let shape = Shape::Compound { children };
        self.insert(id, params, transform, shape);
    }

    pub fn remove_body(&mut self, id: u64) -> bool {
        let Some(body_id) = self.ids.remove(&id) else {
            return false;
        };
        self.sys.remove_body(body_id);
        self.scale_of.remove(&id);
        self.order.retain(|&x| x != id);
        // Stopped по парам удалённого тела — сразу в буфер событий.
        let removed = (body_id.0, id);
        for ev in self.sys.take_pending_events() {
            self.push_event(ev, Some(removed));
        }
        true
    }

    pub fn step(&mut self, dt: f32) {
        self.events.clear();
        // Межшаговые события (Stopped при remove_body) живут в буфере ядра
        // до step — забираем до того, как он его почистит.
        let mut pending = self.sys.take_pending_events();
        pending.extend_from_slice(self.sys.step(dt));
        for ev in pending {
            self.push_event(ev, None);
        }
    }

    /// Событие ядра → author id сущностей. `removed` — слот и author id
    /// только что удалённого тела (сторона Stopped-события может ссылаться
    /// на мёртвый слот — маппим через fallback).
    fn push_event(&mut self, ev: graphon_jolt::ContactEvent, removed: Option<(u32, u64)>) {
        let user_of = |idx: u32| -> Option<u64> {
            self.sys
                .body(BodyId(idx))
                .map(|b| b.user_id)
                .or_else(|| removed.filter(|&(slot, _)| slot == idx).map(|(_, uid)| uid))
        };
        let (Some(a), Some(b)) = (user_of(ev.body_a), user_of(ev.body_b)) else {
            return;
        };
        self.events.push(CollisionEvent {
            a,
            b,
            kind: ev.kind,
            impulse: ev.impulse,
            point: ev.point,
        });
    }

    pub fn take_collision_events(&mut self) -> Vec<CollisionEvent> {
        std::mem::take(&mut self.events)
    }

    /// Сила на сущность на текущий шаг (канал: вызывать каждый шаг).
    pub fn apply_force(&mut self, id: u64, force: Vec3) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.apply_force(body, force)
    }

    /// Момент силы на текущий шаг (канал, как apply_force).
    pub fn apply_torque(&mut self, id: u64, torque: Vec3) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.apply_torque(body, torque)
    }

    /// Set physical mass at runtime, preserving authored COM and inertia shape.
    pub fn set_body_mass(&mut self, id: u64, mass: f32) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.set_body_mass(body, mass)
    }

    /// Persistent runtime mass properties of a dynamic chassis. The visual
    /// transform and collider placement are unchanged.
    pub fn set_mass_distribution(&mut self, id: u64, local_com: Vec3, inertia_scale: Vec3) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys
            .set_mass_distribution(body, local_com, inertia_scale)
    }

    /// The physical centre of mass in world space (not the shape origin).
    /// Runtime COM/inertia overrides needed when recreating an LOD body.
    pub fn body_mass_distribution(&self, id: u64) -> Option<(Vec3, Vec3)> {
        let body = self.sys.body(*self.ids.get(&id)?)?;
        Some((body.center_of_mass_offset, body.inertia_scale))
    }

    /// The frame-boundary adapter must not discard accumulated forces.
    pub fn body_has_pending_forces(&self, id: u64) -> bool {
        self.ids
            .get(&id)
            .and_then(|body| self.sys.body(*body))
            .is_some_and(|b| b.force != Vec3::ZERO || b.torque != Vec3::ZERO)
    }

    pub fn body_center_of_mass_world(&self, id: u64) -> Option<Vec3> {
        let body = self.sys.body(*self.ids.get(&id)?)?;
        Some(body.center_of_mass_world())
    }

    /// Мгновенный импульс: Δv = J/m (меняет скорость сразу и навсегда).
    pub fn apply_impulse(&mut self, id: u64, impulse: Vec3) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.apply_impulse(body, impulse)
    }

    /// Мгновенный угловой импульс.
    pub fn apply_angular_impulse(&mut self, id: u64, impulse: Vec3) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.apply_angular_impulse(body, impulse)
    }

    /// Точные пересечения с формами в Play. Порядок результатов —
    /// author entity ID; depth > 0 в метрах. Sensor определяется
    /// явным флагом, exclude — author ID вызывающей сущности.
    fn overlap_entities(&self, hits: Vec<graphon_jolt::OverlapHit>) -> Vec<(u64, f32)> {
        let mut results: Vec<_> = hits
            .into_iter()
            .filter_map(|hit| {
                self.sys
                    .body(hit.body)
                    .map(|body| (body.user_id, hit.depth))
            })
            .collect();
        results.sort_by_key(|&(id, _)| id);
        results
    }

    /// Query the actual cooked collider at a translated pose. Unlike
    /// testing a visual mesh AABB, this respects compound/primitive shapes.
    pub fn overlap_body_translated(&self, id: u64, delta: Vec3) -> Option<Vec<(u64, f32)>> {
        self.overlap_body_transformed(id, Mat4::from_translation(delta), Quat::IDENTITY)
    }

    /// Test the cooked collider under the same rigid map as the transfer.
    pub fn overlap_body_transformed(
        &self,
        id: u64,
        motion: Mat4,
        rotation: Quat,
    ) -> Option<Vec<(u64, f32)>> {
        if !motion.is_finite()
            || !rotation.is_finite()
            || (rotation.length_squared() - 1.).abs() > 1e-4
        {
            return None;
        }
        let body_id = *self.ids.get(&id)?;
        let b = self.sys.body(body_id)?;
        if b.is_sensor {
            return Some(Vec::new());
        }
        Some(self.overlap_entities(self.sys.overlap_shape(
            &b.shape,
            motion.transform_point3(b.position),
            rotation * b.rotation,
            Some(body_id),
            b.layer_mask,
            false,
        )))
    }

    pub fn overlap_sphere(
        &self,
        center: Vec3,
        radius: f32,
        mask: u16,
        include_sensors: bool,
        exclude: Option<u64>,
    ) -> Vec<(u64, f32)> {
        let excluded = exclude.and_then(|id| self.ids.get(&id).copied());
        self.overlap_entities(self.sys.overlap_sphere(
            center,
            radius,
            excluded,
            mask,
            include_sensors,
        ))
    }

    pub fn overlap_box(
        &self,
        center: Vec3,
        half: Vec3,
        rotation: Quat,
        mask: u16,
        include_sensors: bool,
        exclude: Option<u64>,
    ) -> Vec<(u64, f32)> {
        let excluded = exclude.and_then(|id| self.ids.get(&id).copied());
        self.overlap_entities(self.sys.overlap_box(
            center,
            half,
            rotation,
            excluded,
            mask,
            include_sensors,
        ))
    }

    pub fn overlap_capsule(
        &self,
        center: Vec3,
        radius: f32,
        half_height: f32,
        rotation: Quat,
        mask: u16,
        include_sensors: bool,
        exclude: Option<u64>,
    ) -> Vec<(u64, f32)> {
        let excluded = exclude.and_then(|id| self.ids.get(&id).copied());
        self.overlap_entities(self.sys.overlap_capsule(
            center,
            radius,
            half_height,
            rotation,
            excluded,
            mask,
            include_sensors,
        ))
    }

    pub fn overlap_aabb(
        &self,
        min: Vec3,
        max: Vec3,
        mask: u16,
        include_sensors: bool,
        exclude: Option<u64>,
    ) -> Vec<u64> {
        let excluded = exclude.and_then(|id| self.ids.get(&id).copied());
        let mut ids: Vec<_> = self
            .sys
            .overlap_aabb(
                graphon_jolt::Aabb::new(min, max),
                excluded,
                mask,
                include_sensors,
            )
            .into_iter()
            .filter_map(|id| self.sys.body(id).map(|b| b.user_id))
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Точный непрерывный sweep выпуклой формы. toi — доля смещения
    /// displacement, normal — из query-shape в препятствие.
    #[allow(clippy::too_many_arguments)]
    pub fn shape_cast(
        &self,
        moving: &Shape,
        from: Vec3,
        rotation: Quat,
        displacement: Vec3,
        mask: u16,
        include_sensors: bool,
        exclude: Option<u64>,
    ) -> Option<(u64, f32, Vec3, Vec3)> {
        let excluded = exclude.and_then(|id| self.ids.get(&id).copied());
        let hit = self.sys.shape_cast(
            moving,
            from,
            rotation,
            displacement,
            excluded,
            mask,
            include_sensors,
        )?;
        let author_id = self.sys.body(hit.body)?.user_id;
        Some((author_id, hit.toi, hit.normal, hit.point))
    }

    pub fn shape_cast_sphere(
        &self,
        from: Vec3,
        radius: f32,
        displacement: Vec3,
        mask: u16,
        exclude: Option<u64>,
    ) -> Option<(u64, f32, Vec3, Vec3)> {
        if radius <= 0.0 {
            return None;
        }
        self.shape_cast(
            &Shape::Sphere { radius },
            from,
            Quat::IDENTITY,
            displacement,
            mask,
            false,
            exclude,
        )
    }

    /// Дельта kinematic-носителя под точкой у ног (перенос платформами).
    pub fn ground_delta(&mut self, id: u64, pos: Vec3) -> Option<Vec3> {
        let body_id = self.kinematic_ground(id, pos)?;
        self.sys.body_frame_delta(body_id)
    }

    /// Перенос точки носителем за последний physics step, включая вращение
    /// вокруг его центра. Возвращает (сдвиг точки, линейная дельта центра).
    pub fn ground_motion_at(&mut self, id: u64, feet: Vec3, point: Vec3) -> Option<(Vec3, Vec3)> {
        let body_id = self.kinematic_ground(id, feet)?;
        let body = self.sys.body(body_id)?;
        let delta = body.frame_delta;
        let old_center = body.position - delta;
        let rotated = body.position + body.frame_rotation_delta * (point - old_center);
        Some((rotated - point, delta))
    }

    fn kinematic_ground(&self, id: u64, pos: Vec3) -> Option<graphon_jolt::BodyId> {
        let exclude = self.ids.get(&id).copied();
        // Слои (ПР3): проба видит слои строки матрицы сущности.
        let mask = exclude
            .and_then(|b| self.sys.body(b))
            .map_or(0xFFFF, |b| self.layer_masks[b.collision_layer as usize]);
        let (hit, _, _) = self.sys.cast_ray(pos, Vec3::NEG_Y, 0.35, exclude, mask)?;
        let hit_author = self.sys.body(hit).map(|b| b.user_id)?;
        let body_id = *self.ids.get(&hit_author)?;
        if self.sys.body(body_id).map(|b| b.motion_type) != Some(MotionType::Kinematic) {
            return None;
        }
        Some(body_id)
    }

    pub fn add_joint(
        &mut self,
        a: u64,
        b: u64,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
    ) -> bool {
        let (Some(ba), Some(bb)) = (self.ids.get(&a).copied(), self.ids.get(&b).copied()) else {
            return false;
        };
        let (core, axis, limits, swing_limit) = match kind {
            JointKind::Fixed => (graphon_jolt::solver::JointKind::Fixed, Vec3::X, None, None),
            JointKind::Spherical => (
                graphon_jolt::solver::JointKind::Spherical,
                Vec3::X,
                None,
                None,
            ),
            JointKind::Revolute { axis, limits } => (
                graphon_jolt::solver::JointKind::Revolute,
                axis,
                limits,
                None,
            ),
            JointKind::Slider { axis, limits } => {
                (graphon_jolt::solver::JointKind::Slider, axis, limits, None)
            }
            // Лимиты метрах; 0/0 — жёсткая дистанция создания (d0 в ядре).
            JointKind::Distance { min, max } => (
                graphon_jolt::solver::JointKind::Distance,
                Vec3::X,
                if min > 0.0 || max > 0.0 {
                    Some((min, max))
                } else {
                    None
                },
                None,
            ),
            // SwingTwist: конус отклонения — в swing_limit ядра,
            // twist-диапазон — в limits.
            JointKind::SwingTwist { axis, swing, twist } => (
                graphon_jolt::solver::JointKind::SwingTwist,
                axis,
                twist,
                swing,
            ),
        };
        self.sys
            .add_joint(ba, bb, core, anchor_a, anchor_b, axis, limits, swing_limit)
    }

    pub fn joint_count(&self) -> usize {
        self.sys.joint_count()
    }

    /// Мотор шарнирного джойнта (В2-6): target_velocity рад/с;
    /// target_position — целевой угол в рад (None — чисто скоростной
    /// режим); position_gain — агрессия подхода к углу (1/с);
    /// max_torque — кламп момента (Н·м), 0 отключает привод.
    pub fn set_joint_motor(
        &mut self,
        joint_index: usize,
        target_velocity: f32,
        target_position: Option<f32>,
        position_gain: f32,
        max_torque: f32,
    ) -> bool {
        self.sys.set_joint_motor(
            joint_index,
            Some(graphon_jolt::solver::JointMotor {
                target_velocity,
                target_position,
                position_gain,
                max_torque,
            }),
        )
    }

    /// Снять мотор с джойнта.
    pub fn clear_joint_motor(&mut self, joint_index: usize) -> bool {
        self.sys.set_joint_motor(joint_index, None)
    }

    /// Угловая пружина джойнта (В2-6): frequency — собственная частота
    /// (Гц), damping — 1 критическое, max_torque ≤ 0 — без клампа.
    /// Мягко тянет относительную ориентацию к позе создания джойнта.
    pub fn set_joint_spring(
        &mut self,
        joint_index: usize,
        frequency: f32,
        damping: f32,
        max_torque: f32,
    ) -> bool {
        self.sys.set_joint_spring(
            joint_index,
            Some(graphon_jolt::solver::JointSpring {
                frequency,
                damping,
                max_torque,
            }),
        )
    }

    /// Снять пружину с джойнта.
    pub fn clear_joint_spring(&mut self, joint_index: usize) -> bool {
        self.sys.set_joint_spring(joint_index, None)
    }

    pub fn move_character(
        &mut self,
        id: u64,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> (Vec3, bool) {
        let exclude = self.ids.get(&id).copied();
        self.sys
            .move_capsule(exclude, pos, desired, radius, half_height, dt)
    }

    /// В2-10: ход персонажа с настройками (лимит уклона рад, высота
    /// ступеньки, stick-to-floor и его дистанция). Возвращает полный
    /// результат, включая опору, нормаль, step-up и контакт с потолком.
    #[allow(clippy::too_many_arguments)]
    pub fn move_character_ex(
        &mut self,
        id: u64,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: &graphon_jolt::CharacterSettings,
    ) -> graphon_jolt::CharacterMove {
        let exclude = self.ids.get(&id).copied();
        self.sys
            .move_capsule_ex(exclude, pos, desired, radius, half_height, dt, settings)
    }

    /// Опциональное физическое взаимодействие виртуального персонажа:
    /// контроллер вычисляет тот же ход, что и move_character_ex, но
    /// перед ним continuous sweep ищет ТОЛЬКО динамические тела.
    /// Статика и движущаяся платформа не прячут толкаемый объект.
    /// push_force (Н) преобразуется в импульс за dt, ограниченный
    /// положительной горизонтальной компонентой движения к контакту.
    /// Возвращаем applied impulse для записи в replay на уровне обёртки.
    #[allow(clippy::too_many_arguments)]
    pub fn move_character_push_ex(
        &mut self,
        id: u64,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: &graphon_jolt::CharacterSettings,
        push_force: f32,
    ) -> (graphon_jolt::CharacterMove, Option<(u64, Vec3)>) {
        let movement = self.move_character_ex(id, pos, desired, radius, half_height, dt, settings);
        if !dt.is_finite()
            || dt <= 0.0
            || !push_force.is_finite()
            || push_force <= 0.0
            || !desired.is_finite()
            || desired.length_squared() < 1e-10
            || radius <= 0.0
            || half_height < 0.0
        {
            return (movement, None);
        }
        let exclude = self.ids.get(&id).copied();
        let mask = exclude
            .and_then(|b| self.sys.body(b))
            .map_or(0xFFFF, |b| self.layer_masks[b.collision_layer as usize]);
        let shape = Shape::Capsule {
            half_height,
            radius,
        };
        let Some(hit) =
            self.sys
                .shape_cast_dynamic(&shape, pos, Quat::IDENTITY, desired, exclude, mask)
        else {
            return (movement, None);
        };
        // Нельзя прикладывать импульс к телу ЗА статической стеной:
        // dynamic-only sweep сам по себе видит её насквозь. Сверяем
        // точку динамического контакта с фактическим ходом капсулы,
        // уже ограниченным всеми препятствиями (стенами, ступенями).
        let motion = Vec3::new(desired.x, 0.0, desired.z).normalize_or_zero();
        let travelled = Vec3::new(movement.delta.x, 0.0, movement.delta.z)
            .dot(motion)
            .max(0.0);
        let target_distance = hit.toi * Vec3::new(desired.x, 0.0, desired.z).length();
        let slop = (radius * 0.15).min(0.05);
        if target_distance > travelled + slop {
            return (movement, None);
        }
        let direction = Vec3::new(hit.normal.x, 0.0, hit.normal.z).normalize_or_zero();
        let alignment = direction.dot(motion).max(0.0);
        if alignment <= 1e-4 {
            return (movement, None);
        }
        let impulse = direction * (push_force * dt * alignment);
        let Some(author_id) = self.sys.body(hit.body).map(|body| body.user_id) else {
            return (movement, None);
        };
        if !self.apply_impulse(author_id, impulse) {
            return (movement, None);
        }
        (movement, Some((author_id, impulse)))
    }

    /// Авторский id тела опоры из результата хода персонажа. Маппинг тот
    /// же, что в `cast_ray` (через `Body::user_id`); без опоры → None.
    pub fn character_ground_entity(&self, movement: &graphon_jolt::CharacterMove) -> Option<u64> {
        if !movement.grounded {
            return None;
        }
        let body = movement.ground_body?;
        self.sys.body(body).map(|b| b.user_id)
    }

    /// Можно ли выпрямить капсулу с сохранением положения ступней.
    pub fn can_stand_character(
        &self,
        id: u64,
        pos: Vec3,
        radius: f32,
        current_half_height: f32,
        standing_half_height: f32,
    ) -> bool {
        let exclude = self.ids.get(&id).copied();
        self.sys.can_resize_capsule(
            exclude,
            pos,
            radius,
            current_half_height,
            standing_half_height,
        )
    }

    /// Смена вида тела (В2-15, ragdoll-активация): kinematic → dynamic
    /// восстанавливает массу/инерцию формы (mass — переопределение массы
    /// кг; ≤ 0 — масса из объёма, density 1.0). Возвращает false — тела
    /// нет.
    pub fn set_body_kind(&mut self, id: u64, kind: BodyKind, mass: f32) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        let core = match kind {
            BodyKind::Static => MotionType::Static,
            BodyKind::Dynamic => MotionType::Dynamic,
            BodyKind::Kinematic => MotionType::Kinematic,
        };
        self.sys
            .set_motion_type(body, core, if mass > 0.0 { Some(mass) } else { None })
    }

    pub fn set_kinematic_pose(&mut self, id: u64, transform: Mat4) -> bool {
        let Some(body_id) = self.ids.get(&id).copied() else {
            return false;
        };
        let (pos, rot, _) = decompose(transform);
        self.sys.set_kinematic_pose(body_id, pos, rot)
    }

    /// Честный телепорт тела (pose-match ragdoll при активации): поза
    /// немедленно, скорости в ноль (set_kinematic_pose не подходит —
    /// откладывает позу до шага и даёт телу скорость дельты телепорта).
    pub fn teleport_body(&mut self, id: u64, transform: Mat4) -> bool {
        let Some(body_id) = self.ids.get(&id).copied() else {
            return false;
        };
        let (pos, rot, _) = decompose(transform);
        self.sys.teleport_body(body_id, pos, rot)
    }

    /// Прямая установка скоростей тела (перенос импульса pose-match ragdoll).
    pub fn set_body_velocities(&mut self, id: u64, lin: Vec3, ang: Vec3) -> bool {
        let Some(body_id) = self.ids.get(&id).copied() else {
            return false;
        };
        self.sys.set_velocities(body_id, lin, ang)
    }

    /// Скорости тела (м/с, рад/с) — чтение для тестов и инструментов.
    pub fn body_velocities(&self, id: u64) -> Option<(Vec3, Vec3)> {
        let body_id = *self.ids.get(&id)?;
        self.sys
            .body(body_id)
            .map(|b| (b.linear_velocity, b.angular_velocity))
    }

    pub fn body_transform(&self, id: u64) -> Option<Mat4> {
        let body_id = *self.ids.get(&id)?;
        let body = self.sys.body(body_id)?;
        let scale = *self.scale_of.get(&id)?;
        Some(
            Mat4::from_rotation_translation(body.rotation, body.position) * Mat4::from_scale(scale),
        )
    }

    /// Масса в кг; для static и kinematic возвращает 0.
    pub fn body_mass(&self, id: u64) -> Option<f32> {
        let b = self.sys.body(*self.ids.get(&id)?)?;
        Some(if b.inverse_mass > 0.0 {
            1.0 / b.inverse_mass
        } else {
            0.0
        })
    }

    /// Полный read-only снимок формы и движения runtime-коллайдера.
    pub fn collider_snapshot(&self, id: u64) -> Option<ColliderSnapshot> {
        let body = self.sys.body(*self.ids.get(&id)?)?;
        Some(ColliderSnapshot {
            entity_id: body.user_id,
            position: body.position,
            rotation: body.rotation,
            previous_position: body.position - body.frame_delta,
            previous_rotation: body.frame_rotation_delta.inverse() * body.rotation,
            // Snapshot velocity is at the shape origin, not the center of mass.
            linear_velocity: body.linear_velocity
                + body
                    .angular_velocity
                    .cross(body.position - body.center_of_mass_world()),
            angular_velocity: body.angular_velocity,
            friction: body.friction,
            collision_layer: body.collision_layer,
            layer_mask: body.layer_mask,
            sensor: body.is_sensor,
            shape: collider_snapshot_shape(&body.shape),
        })
    }

    /// Снимки в стабильном порядке вставки тел. Сенсоры также возвращаются:
    /// конкретная внешняя collision system сама решает, участвуют ли они.
    pub fn collider_snapshots(&self) -> Vec<ColliderSnapshot> {
        self.order
            .iter()
            .filter_map(|&id| self.collider_snapshot(id))
            .collect()
    }

    /// Физические свойства поверхности runtime-тела.
    pub fn body_surface(&self, id: u64) -> Option<(f32, f32)> {
        let body = self.sys.body(*self.ids.get(&id)?)?;
        Some((body.friction, body.restitution))
    }

    /// Масса и диагональ тензора инерции в локальном пространстве тела.
    /// Для static/kinematic возвращаются нули, как и для body_mass.
    pub fn body_mass_properties(&self, id: u64) -> Option<(f32, Vec3, Vec3)> {
        let body = self.sys.body(*self.ids.get(&id)?)?;
        let mass = if body.inverse_mass > 0.0 {
            1.0 / body.inverse_mass
        } else {
            0.0
        };
        let inverse = body.local_inverse_inertia;
        let inertia = Vec3::new(
            if inverse.x > 0.0 {
                1.0 / inverse.x
            } else {
                0.0
            },
            if inverse.y > 0.0 {
                1.0 / inverse.y
            } else {
                0.0
            },
            if inverse.z > 0.0 {
                1.0 / inverse.z
            } else {
                0.0
            },
        );
        Some((mass, inertia, inverse))
    }

    /// Скорость мировой точки тела: v + omega × r.
    pub fn body_velocity_at_point(&self, id: u64, point: Vec3) -> Option<Vec3> {
        if !point.is_finite() {
            return None;
        }
        let b = self.sys.body(*self.ids.get(&id)?)?;
        Some(b.linear_velocity + b.angular_velocity.cross(point - b.center_of_mass_world()))
    }

    /// Поза до последнего fixed-step в той же системе, что `body_transform`.
    /// Используется только render-интерполяцией; simulation-состояние не меняется.
    pub fn body_previous_transform(&self, id: u64) -> Option<Mat4> {
        let body_id = *self.ids.get(&id)?;
        let body = self.sys.body(body_id)?;
        let scale = *self.scale_of.get(&id)?;
        let rotation = body.frame_rotation_delta.inverse() * body.rotation;
        let position = body.position - body.frame_delta;
        Some(Mat4::from_rotation_translation(rotation, position) * Mat4::from_scale(scale))
    }

    pub fn body_position(&self, id: u64) -> Option<Vec3> {
        let body_id = *self.ids.get(&id)?;
        self.sys.body(body_id).map(|b| b.position)
    }

    /// Рейкаст без учёта слоёв (все слои) — тесты и инструменты.
    pub fn cast_ray(&mut self, origin: Vec3, dir: Vec3, max_toi: f32) -> Option<(u64, f32, Vec3)> {
        self.cast_ray_masked(origin, dir, max_toi, 0xFFFF)
    }

    /// Рейкаст с битмаской целевых слоёв (ПР3): gameplay-лучи идут
    /// со строкой матрицы слоя стрелка.
    pub fn cast_ray_masked(
        &mut self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        mask: u16,
    ) -> Option<(u64, f32, Vec3)> {
        self.cast_ray_masked_ex(origin, dir, max_toi, mask, None)
    }

    /// Рейкаст с маской и исключением тела (авторский id стрелка): луч из
    /// своей капсулы не должен попадать в себя. Нет тела у id — без
    /// исключения (игрок-капсула телом не является).
    pub fn cast_ray_masked_ex(
        &mut self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        mask: u16,
        exclude: Option<u64>,
    ) -> Option<(u64, f32, Vec3)> {
        let exclude = exclude.and_then(|id| self.ids.get(&id).copied());
        let (hit, t, n) = self.sys.cast_ray(origin, dir, max_toi, exclude, mask)?;
        let author = self.sys.body(hit)?.user_id;
        Some((author, t, n))
    }

    /// Fused batch raycast для четырёх лучей. В отличие от четырёх
    /// вызовов `cast_ray_masked_ex`, ядро обходит BroadTree один раз.
    pub fn cast_ray_batch4_masked_ex(
        &mut self,
        rays: [(Vec3, Vec3, f32, u16, Option<u64>); 4],
    ) -> [Option<(u64, f32, Vec3)>; 4] {
        let origins = std::array::from_fn(|i| rays[i].0);
        let dirs = std::array::from_fn(|i| rays[i].1);
        let max_toi = std::array::from_fn(|i| rays[i].2);
        let filters = std::array::from_fn(|i| {
            let exclude = rays[i].4.and_then(|id| self.ids.get(&id).copied());
            QueryFilter::new(rays[i].3, exclude, false)
        });
        let hits = self.sys.cast_ray_batch4(origins, dirs, max_toi, filters);
        std::array::from_fn(|i| {
            hits[i]
                .and_then(|(body, t, normal)| self.sys.body(body).map(|b| (b.user_id, t, normal)))
        })
    }

    pub fn body_ids(&self) -> &[u64] {
        &self.order
    }

    /// Export the *actual* Jolt bodies used by Play, including shape sizes,
    /// compound child transforms, rigid motion and both fixed-step poses.
    /// Sensors are excluded; hull/mesh shapes are conservative local OBB
    /// proxies (exact triangle contacts belong to the mesh/SDF stage).
    /// Caller may reuse the vector across frames to avoid allocations.
    pub fn write_deformable_colliders(&self, out: &mut Vec<DeformableColliderProxy>) {
        out.clear();
        for &id in &self.order {
            let Some(body_id) = self.ids.get(&id) else {
                continue;
            };
            let Some(body) = self.sys.body(*body_id) else {
                continue;
            };
            if body.is_sensor {
                continue;
            }
            let previous_rotation = body.frame_rotation_delta.inverse() * body.rotation;
            let previous_position = body.position - body.frame_delta;
            emit_deformable_shape(
                out,
                id,
                &body.shape,
                (previous_position, previous_rotation),
                (body.position, body.rotation),
                (body.linear_velocity, body.angular_velocity),
                body.friction,
            );
        }
    }

    pub fn velocity_iteration_cap(&self, id: u64) -> Option<u8> {
        Some(self.sys.body(*self.ids.get(&id)?)?.velocity_iteration_cap)
    }
    pub fn set_velocity_iteration_cap(&mut self, id: u64, cap: u8) -> bool {
        if cap != 0 && !(4..=10).contains(&cap) {
            return false;
        }
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        let Some(b) = self.sys.body_mut(body) else {
            return false;
        };
        b.velocity_iteration_cap = cap;
        true
    }

    pub fn body_kind(&self, id: u64) -> Option<BodyKind> {
        let body_id = *self.ids.get(&id)?;
        let mt = self.sys.body(body_id)?.motion_type;
        Some(match mt {
            MotionType::Static => BodyKind::Static,
            MotionType::Dynamic => BodyKind::Dynamic,
            MotionType::Kinematic => BodyKind::Kinematic,
        })
    }

    pub fn body_kind_of(&self, id: u64) -> Option<BodyKind> {
        self.body_kind(id)
    }

    pub fn collider_is_capsule(&self, id: u64) -> bool {
        let Some(body_id) = self.ids.get(&id).copied() else {
            return false;
        };
        matches!(
            self.sys.body(body_id).map(|b| &b.shape),
            Some(Shape::Capsule { .. })
        )
    }

    pub fn simulated_body_ids(&self) -> Vec<u64> {
        self.order
            .iter()
            .copied()
            .filter(|&id| self.body_kind(id) == Some(BodyKind::Dynamic))
            .collect()
    }

    /// Будит динамическое тело вместе с записанным спящим островом.
    pub fn wake_body(&mut self, id: u64) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.wake_body(body)
    }

    /// Принудительный сон только изолированной динамики. Для тел с
    /// джойнтами или живыми контактами возвращает false, чтобы не
    /// частично уснуть при работающем solver.
    pub fn sleep_body(&mut self, id: u64) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.sleep_body(body)
    }

    pub fn sleep_island(&mut self, id: u64) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.sleep_island(body)
    }

    pub fn wake_island(&mut self, id: u64) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.wake_island(body)
    }

    /// Тело сущности спит (остров уснул). Нет тела — false.
    pub fn is_sleeping(&self, id: u64) -> bool {
        let Some(&body) = self.ids.get(&id) else {
            return false;
        };
        self.sys.is_sleeping(body)
    }
}

/// TRS-декомпозиция на границе (объекты собраны trs() — разбор точен).
fn decompose(m: Mat4) -> (Vec3, Quat, Vec3) {
    let (scale, rot, pos) = m.to_scale_rotation_translation();
    (pos, rot, scale)
}

#[cfg(test)]
mod vehicle_mass_config_tests {
    use super::*;

    #[test]
    fn exact_dynamic_mass_preserves_pose_velocity_and_inertia_ratios() {
        let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
        world.add_body(
            7,
            &BodyParams {
                kind: BodyKind::Dynamic,
                collider: ColliderKind::Box,
                mass: 12.0,
                ..BodyParams::default()
            },
            Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
        );
        assert!(world.set_body_velocities(7, Vec3::new(2.0, 0.0, 0.0), Vec3::Y));
        let old_mass_props = world.body_mass_properties(7).unwrap();
        let old_pose = world.body_transform(7).unwrap();
        let old_velocities = world.body_velocities(7).unwrap();

        assert!(world.set_body_mass(7, 37.0));
        let (mass, inertia, _) = world.body_mass_properties(7).unwrap();
        assert!((mass - 37.0).abs() < 1e-4);
        let multiplier = mass / old_mass_props.0;
        assert!((inertia.x - old_mass_props.1.x * multiplier).abs() < 1e-4);
        assert!((inertia.y - old_mass_props.1.y * multiplier).abs() < 1e-4);
        assert_eq!(world.body_transform(7).unwrap(), old_pose);
        assert_eq!(world.body_velocities(7).unwrap(), old_velocities);
        assert!(!world.set_body_mass(7, f32::NAN));
        assert!(!world.set_body_mass(7, -1.0));
        assert!((world.body_mass(7).unwrap() - 37.0).abs() < 1e-4);
    }
}
