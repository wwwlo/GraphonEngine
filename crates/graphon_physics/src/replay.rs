//! Реплей ввода физики (В2-12): запись мутирующих вызовов адаптера
//! (оп-log) + покадровый хэш состояния ядра, воспроизведение бит-в-бит.
//!
//! Детерминизм ядра (скалярный f32, индексный порядок тел) делает реплей
//! дешёвым: вместо снапшотов сцены хранится поток опов, а сверка идёт
//! по `state_hash()` после каждого шага — файл `.grpl` локализует
//! первый расходящийся шаг. Гарантия бит-в-бит — та же, что у ядра:
//! та же платформа и компилятор (кросс-платформенно хэши могут не
//! совпасть — это свойство f32, а не баг реплея).
//!
//! Покрывает сценарий «тело улетело у пользователя»: пользовательский
//! дамп `.grpl` проигрывается раннером (`examples/replay.rs`) на машине
//! разработчика — поведение воспроизводится исследуемое бит-в-бит.

use std::io;
use std::ops::Deref;
use std::path::Path;

use glam::{Mat4, Vec3};

use crate::jolt_world::{CollisionEvent, PhysicsWorldJolt};
use crate::{BakedShape, BodyParams, JointKind};

/// Оп реплея: одна мутирующая операция адаптера (в порядке вызовов).
/// Запросы (`move_character`, касты) не записываются — они чистые
/// относительно состояния мира.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    SetGravity(Vec3),
    SetLayerMasks([u16; 16]),
    AddBody {
        id: u64,
        params: BodyParams,
        transform: Mat4,
    },
    AddBodyMesh {
        id: u64,
        params: BodyParams,
        transform: Mat4,
        vertices: Vec<[f32; 3]>,
        indices: Vec<[u32; 3]>,
    },
    AddBodyShapes {
        id: u64,
        params: BodyParams,
        transform: Mat4,
        shapes: Vec<BakedShape>,
    },
    AddBodyHull {
        id: u64,
        params: BodyParams,
        transform: Mat4,
        vertices: Vec<[f32; 3]>,
    },
    RemoveBody {
        id: u64,
    },
    AddJoint {
        a: u64,
        b: u64,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
    },
    SetJointMotor {
        index: usize,
        target_velocity: f32,
        target_position: Option<f32>,
        position_gain: f32,
        max_torque: f32,
    },
    ClearJointMotor {
        index: usize,
    },
    SetJointSpring {
        index: usize,
        frequency: f32,
        damping: f32,
        max_torque: f32,
    },
    ClearJointSpring {
        index: usize,
    },
    SetBodyKind {
        id: u64,
        kind: crate::BodyKind,
        mass: f32,
    },
    SetKinematicPose {
        id: u64,
        transform: Mat4,
    },
    /// Честный телепорт тела (pose-match ragdoll): поза немедленно,
    /// скорости в ноль. Код 19: 0..18 заняты (18 — SetBodyKind).
    TeleportBody {
        id: u64,
        transform: Mat4,
    },
    /// Прямая установка скоростей тела (перенос импульса pose-match).
    /// Код 20.
    SetBodyVelocities {
        id: u64,
        lin: Vec3,
        ang: Vec3,
    },
    /// New opcode 25: persistent vehicle mass distribution.
    SetMassDistribution {
        id: u64,
        local_com: Vec3,
        inertia_scale: Vec3,
    },
    /// Opcode 26: persistent dynamic chassis mass from VehicleConfig.
    SetVelocityIterationCap {
        id: u64,
        cap: u8,
    },
    SetBodyMass {
        id: u64,
        mass: f32,
    },
    ApplyForce {
        id: u64,
        force: Vec3,
    },
    ApplyTorque {
        id: u64,
        torque: Vec3,
    },
    ApplyImpulse {
        id: u64,
        impulse: Vec3,
    },
    ApplyAngularImpulse {
        id: u64,
        impulse: Vec3,
    },
    /// Принудительные sleep/wake: опкоды 21/22 (без изменения старых).
    WakeBody {
        id: u64,
    },
    SleepBody {
        id: u64,
    },
    WakeIsland {
        id: u64,
    },
    SleepIsland {
        id: u64,
    },
    /// Шаг: dt + хэш состояния ПОСЛЕ шага (сверка при проигрывании).
    Step {
        dt: f32,
        hash: u64,
    },
}

/// Мир-обёртка с записью реплея: методы-мутации повторяют имена
/// `PhysicsWorldJolt` (делегируют + пишут оп), чтение идёт через
/// `Deref`. `DerefMut` намеренно не дан: неучтённая мутация мира
/// обходом записи — источник молчаливой порчи реплея; буфер событий
/// (`take_collision_events`) — единственный исключение, он детерминирован
/// и зеркалится шагами сам.
pub struct ReplayWorld {
    inner: PhysicsWorldJolt,
    ops: Vec<Op>,
}

impl ReplayWorld {
    pub fn new(gravity: Vec3) -> Self {
        let inner = PhysicsWorldJolt::new(gravity);
        Self {
            inner,
            ops: vec![Op::SetGravity(gravity)],
        }
    }

    /// Поток опов (записанные вызовы в порядке вызова).
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// Дамп реплея на диск (.grpl).
    pub fn write_to(&self, path: impl AsRef<Path>) -> io::Result<()> {
        write_replay(path, &self.ops)
    }

    fn record(&mut self, op: Op) {
        self.ops.push(op);
    }

    /// Число потоков ядра — конфигурация исполнения, а НЕ состояние
    /// симуляции: в оп-лог не пишется (поток не влияет на результат
    /// бит-в-бит), делегируется напрямую. `threads()` доступен через
    /// `Deref`.
    pub fn set_threads(&mut self, threads: usize) {
        self.inner.set_threads(threads);
    }

    pub fn add_body(&mut self, id: u64, params: &BodyParams, transform: Mat4) {
        self.record(Op::AddBody {
            id,
            params: *params,
            transform,
        });
        self.inner.add_body(id, params, transform);
    }

    pub fn add_body_mesh(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        vertices: &[[f32; 3]],
        indices: &[[u32; 3]],
    ) {
        self.record(Op::AddBodyMesh {
            id,
            params: *params,
            transform,
            vertices: vertices.to_vec(),
            indices: indices.to_vec(),
        });
        self.inner
            .add_body_mesh(id, params, transform, vertices, indices);
    }

    pub fn add_body_shapes(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        shapes: &[BakedShape],
    ) {
        self.record(Op::AddBodyShapes {
            id,
            params: *params,
            transform,
            shapes: shapes.to_vec(),
        });
        self.inner.add_body_shapes(id, params, transform, shapes);
    }

    pub fn add_body_hull(
        &mut self,
        id: u64,
        params: &BodyParams,
        transform: Mat4,
        vertices: &[[f32; 3]],
    ) {
        self.record(Op::AddBodyHull {
            id,
            params: *params,
            transform,
            vertices: vertices.to_vec(),
        });
        self.inner.add_body_hull(id, params, transform, vertices);
    }

    pub fn remove_body(&mut self, id: u64) -> bool {
        let removed = self.inner.remove_body(id);
        if removed {
            self.record(Op::RemoveBody { id });
        }
        removed
    }

    pub fn step(&mut self, dt: f32) {
        self.inner.step(dt);
        let hash = self.inner.state_hash();
        self.record(Op::Step { dt, hash });
    }

    pub fn set_gravity(&mut self, gravity: Vec3) {
        self.record(Op::SetGravity(gravity));
        self.inner.set_gravity(gravity);
    }

    pub fn set_layer_masks(&mut self, masks: [u16; 16]) {
        self.record(Op::SetLayerMasks(masks));
        self.inner.set_layer_masks(masks);
    }

    pub fn add_joint(
        &mut self,
        a: u64,
        b: u64,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
    ) -> bool {
        let added = self.inner.add_joint(a, b, kind, anchor_a, anchor_b);
        if added {
            self.record(Op::AddJoint {
                a,
                b,
                kind,
                anchor_a,
                anchor_b,
            });
        }
        added
    }

    pub fn set_joint_motor(
        &mut self,
        joint_index: usize,
        target_velocity: f32,
        target_position: Option<f32>,
        position_gain: f32,
        max_torque: f32,
    ) -> bool {
        let ok = self.inner.set_joint_motor(
            joint_index,
            target_velocity,
            target_position,
            position_gain,
            max_torque,
        );
        if ok {
            self.record(Op::SetJointMotor {
                index: joint_index,
                target_velocity,
                target_position,
                position_gain,
                max_torque,
            });
        }
        ok
    }

    pub fn clear_joint_motor(&mut self, joint_index: usize) -> bool {
        let ok = self.inner.clear_joint_motor(joint_index);
        if ok {
            self.record(Op::ClearJointMotor { index: joint_index });
        }
        ok
    }

    pub fn set_joint_spring(
        &mut self,
        joint_index: usize,
        frequency: f32,
        damping: f32,
        max_torque: f32,
    ) -> bool {
        let ok = self
            .inner
            .set_joint_spring(joint_index, frequency, damping, max_torque);
        if ok {
            self.record(Op::SetJointSpring {
                index: joint_index,
                frequency,
                damping,
                max_torque,
            });
        }
        ok
    }

    pub fn clear_joint_spring(&mut self, joint_index: usize) -> bool {
        let ok = self.inner.clear_joint_spring(joint_index);
        if ok {
            self.record(Op::ClearJointSpring { index: joint_index });
        }
        ok
    }

    /// Смена вида тела (В2-15, ragdoll-активация) — прокси с логом,
    /// как остальные мутации (иначе реплей не воспроизвёл бы активацию).
    pub fn set_body_kind(&mut self, id: u64, kind: crate::BodyKind, mass: f32) -> bool {
        let ok = self.inner.set_body_kind(id, kind, mass);
        if ok {
            self.record(Op::SetBodyKind { id, kind, mass });
        }
        ok
    }

    pub fn set_kinematic_pose(&mut self, id: u64, transform: Mat4) -> bool {
        let ok = self.inner.set_kinematic_pose(id, transform);
        if ok {
            self.record(Op::SetKinematicPose { id, transform });
        }
        ok
    }

    /// Честный телепорт тела (pose-match ragdoll при активации) —
    /// прокси с логом, как остальные мутации.
    pub fn teleport_body(&mut self, id: u64, transform: Mat4) -> bool {
        let ok = self.inner.teleport_body(id, transform);
        if ok {
            self.record(Op::TeleportBody { id, transform });
        }
        ok
    }

    /// Перенос импульса (прямая установка скоростей) — прокси с логом.
    pub fn set_body_velocities(&mut self, id: u64, lin: Vec3, ang: Vec3) -> bool {
        let ok = self.inner.set_body_velocities(id, lin, ang);
        if ok {
            self.record(Op::SetBodyVelocities { id, lin, ang });
        }
        ok
    }

    /// Set authored chassis mass. Replay records an explicit operation so it is deterministic.
    pub fn set_velocity_iteration_cap(&mut self, id: u64, cap: u8) -> bool {
        if self.inner.velocity_iteration_cap(id) == Some(cap) {
            return true;
        }
        let ok = self.inner.set_velocity_iteration_cap(id, cap);
        if ok {
            self.record(Op::SetVelocityIterationCap { id, cap });
        }
        ok
    }
    pub fn set_body_mass(&mut self, id: u64, mass: f32) -> bool {
        let ok = self.inner.set_body_mass(id, mass);
        if ok {
            self.record(Op::SetBodyMass { id, mass });
        }
        ok
    }

    /// Update the real Jolt mass properties and record it for replay.
    pub fn set_mass_distribution(&mut self, id: u64, local_com: Vec3, inertia_scale: Vec3) -> bool {
        let ok = self
            .inner
            .set_mass_distribution(id, local_com, inertia_scale);
        if ok {
            self.record(Op::SetMassDistribution {
                id,
                local_com,
                inertia_scale,
            });
        }
        ok
    }

    pub fn apply_force(&mut self, id: u64, force: Vec3) -> bool {
        let ok = self.inner.apply_force(id, force);
        if ok {
            self.record(Op::ApplyForce { id, force });
        }
        ok
    }

    /// Мировая сила в точке: F + (point-center) × F. Две стандартные
    /// операции в оп-логе; формат реплея и порядок мутаций не меняются.
    pub fn apply_force_at_point(&mut self, id: u64, force: Vec3, point: Vec3) -> bool {
        if !force.is_finite()
            || !point.is_finite()
            || self.inner.body_kind(id) != Some(crate::BodyKind::Dynamic)
        {
            return false;
        }
        let Some(center) = self.inner.body_center_of_mass_world(id) else {
            return false;
        };
        let torque = (point - center).cross(force);
        if !torque.is_finite() {
            return false;
        }
        self.apply_force(id, force) && self.apply_torque(id, torque)
    }

    pub fn apply_torque(&mut self, id: u64, torque: Vec3) -> bool {
        let ok = self.inner.apply_torque(id, torque);
        if ok {
            self.record(Op::ApplyTorque { id, torque });
        }
        ok
    }

    pub fn apply_impulse(&mut self, id: u64, impulse: Vec3) -> bool {
        let ok = self.inner.apply_impulse(id, impulse);
        if ok {
            self.record(Op::ApplyImpulse { id, impulse });
        }
        ok
    }

    pub fn apply_angular_impulse(&mut self, id: u64, impulse: Vec3) -> bool {
        let ok = self.inner.apply_angular_impulse(id, impulse);
        if ok {
            self.record(Op::ApplyAngularImpulse { id, impulse });
        }
        ok
    }

    pub fn wake_body(&mut self, id: u64) -> bool {
        let ok = self.inner.wake_body(id);
        if ok {
            self.record(Op::WakeBody { id });
        }
        ok
    }

    pub fn sleep_body(&mut self, id: u64) -> bool {
        let ok = self.inner.sleep_body(id);
        if ok {
            self.record(Op::SleepBody { id });
        }
        ok
    }

    pub fn wake_island(&mut self, id: u64) -> bool {
        let ok = self.inner.wake_island(id);
        if ok {
            self.record(Op::WakeIsland { id });
        }
        ok
    }

    pub fn sleep_island(&mut self, id: u64) -> bool {
        let ok = self.inner.sleep_island(id);
        if ok {
            self.record(Op::SleepIsland { id });
        }
        ok
    }

    /// Буфер событий последнего шага — без записи в реплей: события
    /// детерминированный вывод шага и воспроизводятся им самим.
    pub fn take_collision_events(&mut self) -> Vec<CollisionEvent> {
        self.inner.take_collision_events()
    }

    // ─── Запросные &mut-методы адаптера (чистые, не пишутся в реплей) ─────
    // В адаптере объявлены `&mut self`, хотя мир не мутируют — зеркалим
    // для совместимости вызовов (app ходит через as_mut()).

    pub fn cast_ray(&mut self, origin: Vec3, dir: Vec3, max_toi: f32) -> Option<(u64, f32, Vec3)> {
        self.inner.cast_ray(origin, dir, max_toi)
    }

    pub fn cast_ray_masked(
        &mut self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        mask: u16,
    ) -> Option<(u64, f32, Vec3)> {
        self.inner.cast_ray_masked(origin, dir, max_toi, mask)
    }

    /// Рейкаст с маской и исключением тела стрелка (паритет с ядром).
    pub fn cast_ray_masked_ex(
        &mut self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        mask: u16,
        exclude: Option<u64>,
    ) -> Option<(u64, f32, Vec3)> {
        self.inner
            .cast_ray_masked_ex(origin, dir, max_toi, mask, exclude)
    }

    /// Four-ray fused query is read-only despite the adapter's &mut API.
    /// It must be available through ReplayWorld without DerefMut.
    pub fn cast_ray_batch4_masked_ex(
        &mut self,
        rays: [(Vec3, Vec3, f32, u16, Option<u64>); 4],
    ) -> [Option<(u64, f32, Vec3)>; 4] {
        self.inner.cast_ray_batch4_masked_ex(rays)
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
        self.inner
            .move_character(id, pos, desired, radius, half_height, dt)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn move_character_ex(
        &mut self,
        id: u64,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: &crate::CharacterSettings,
    ) -> crate::CharacterMove {
        self.inner
            .move_character_ex(id, pos, desired, radius, half_height, dt, settings)
    }

    /// Опциональное выталкивание динамических тел записывает фактически
    /// применённый импульс в replay. Сам запрос движения остаётся чистым.
    #[allow(clippy::too_many_arguments)]
    pub fn move_character_push_ex(
        &mut self,
        id: u64,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: &crate::CharacterSettings,
        push_force: f32,
    ) -> (crate::CharacterMove, Option<(u64, Vec3)>) {
        let (movement, pushed) = self.inner.move_character_push_ex(
            id,
            pos,
            desired,
            radius,
            half_height,
            dt,
            settings,
            push_force,
        );
        if let Some((id, impulse)) = pushed {
            self.record(Op::ApplyImpulse { id, impulse });
        }
        (movement, pushed)
    }

    pub fn ground_delta(&mut self, id: u64, pos: Vec3) -> Option<Vec3> {
        self.inner.ground_delta(id, pos)
    }

    pub fn ground_motion_at(&mut self, id: u64, feet: Vec3, point: Vec3) -> Option<(Vec3, Vec3)> {
        self.inner.ground_motion_at(id, feet, point)
    }
}

impl Deref for ReplayWorld {
    type Target = PhysicsWorldJolt;
    fn deref(&self) -> &PhysicsWorldJolt {
        &self.inner
    }
}

/// Расхождение при проигрывании реплея.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReplayDivergence {
    /// Индекс расходящегося опа в потоке.
    pub op_index: usize,
    /// Номер шага (счёт только Step-опов).
    pub step: usize,
    /// Хэш, записанный при захвате.
    pub expected: u64,
    /// Хэш, полученный при проигрывании.
    pub actual: u64,
}

/// Проигрывание оп-лога в свежем мире со сверкой хэшей после каждого
/// шага. Возвращает число проигранных шагов; при расхождении — Err с
/// локализацией (первый расходящийся шаг).
pub fn replay(ops: &[Op]) -> Result<usize, ReplayDivergence> {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    let mut step = 0usize;
    for (op_index, op) in ops.iter().enumerate() {
        match op {
            Op::SetGravity(g) => world.set_gravity(*g),
            Op::SetLayerMasks(m) => world.set_layer_masks(*m),
            Op::AddBody {
                id,
                params,
                transform,
            } => world.add_body(*id, params, *transform),
            Op::AddBodyMesh {
                id,
                params,
                transform,
                vertices,
                indices,
            } => world.add_body_mesh(*id, params, *transform, vertices, indices),
            Op::AddBodyShapes {
                id,
                params,
                transform,
                shapes,
            } => world.add_body_shapes(*id, params, *transform, shapes),
            Op::AddBodyHull {
                id,
                params,
                transform,
                vertices,
            } => world.add_body_hull(*id, params, *transform, vertices),
            Op::RemoveBody { id } => {
                world.remove_body(*id);
            }
            Op::AddJoint {
                a,
                b,
                kind,
                anchor_a,
                anchor_b,
            } => {
                world.add_joint(*a, *b, *kind, *anchor_a, *anchor_b);
            }
            Op::SetJointMotor {
                index,
                target_velocity,
                target_position,
                position_gain,
                max_torque,
            } => {
                world.set_joint_motor(
                    *index,
                    *target_velocity,
                    *target_position,
                    *position_gain,
                    *max_torque,
                );
            }
            Op::ClearJointMotor { index } => {
                world.clear_joint_motor(*index);
            }
            Op::SetJointSpring {
                index,
                frequency,
                damping,
                max_torque,
            } => {
                world.set_joint_spring(*index, *frequency, *damping, *max_torque);
            }
            Op::ClearJointSpring { index } => {
                world.clear_joint_spring(*index);
            }
            Op::SetKinematicPose { id, transform } => {
                world.set_kinematic_pose(*id, *transform);
            }
            Op::TeleportBody { id, transform } => {
                world.teleport_body(*id, *transform);
            }
            Op::SetBodyVelocities { id, lin, ang } => {
                world.set_body_velocities(*id, *lin, *ang);
            }
            Op::SetBodyKind { id, kind, mass } => {
                world.set_body_kind(*id, *kind, *mass);
            }
            Op::SetVelocityIterationCap { id, cap } => {
                world.set_velocity_iteration_cap(*id, *cap);
            }
            Op::SetBodyMass { id, mass } => {
                world.set_body_mass(*id, *mass);
            }
            Op::SetMassDistribution {
                id,
                local_com,
                inertia_scale,
            } => {
                world.set_mass_distribution(*id, *local_com, *inertia_scale);
            }
            Op::ApplyForce { id, force } => {
                world.apply_force(*id, *force);
            }
            Op::ApplyTorque { id, torque } => {
                world.apply_torque(*id, *torque);
            }
            Op::ApplyImpulse { id, impulse } => {
                world.apply_impulse(*id, *impulse);
            }
            Op::ApplyAngularImpulse { id, impulse } => {
                world.apply_angular_impulse(*id, *impulse);
            }
            Op::WakeBody { id } => {
                world.wake_body(*id);
            }
            Op::SleepBody { id } => {
                world.sleep_body(*id);
            }
            Op::WakeIsland { id } => {
                world.wake_island(*id);
            }
            Op::SleepIsland { id } => {
                world.sleep_island(*id);
            }
            Op::Step { dt, hash } => {
                world.step(*dt);
                step += 1;
                let actual = world.state_hash();
                if actual != *hash {
                    return Err(ReplayDivergence {
                        op_index,
                        step,
                        expected: *hash,
                        actual,
                    });
                }
            }
        }
    }
    Ok(step)
}

// ─── Бинарный формат .grpl (little-endian, без зависимостей) ─────────────
//
// Файл: magic "GRPL" + u32 версия + u64 число опов + поток опов.
// f32 пишутся побитово (to_bits) — round-trip значений точный.

const MAGIC: &[u8; 4] = b"GRPL";
// v5 adds opcode 25 for COM/inertia configuration. v3/v4 stay readable.
const VERSION: u32 = 5;
const OLDEST_READABLE_VERSION: u32 = 3;

fn push_u8(buf: &mut Vec<u8>, v: u8) {
    buf.push(v);
}
fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_f32(buf: &mut Vec<u8>, v: f32) {
    push_u32(buf, v.to_bits());
}
fn push_vec3(buf: &mut Vec<u8>, v: Vec3) {
    for x in v.to_array() {
        push_f32(buf, x);
    }
}
fn push_mat4(buf: &mut Vec<u8>, m: Mat4) {
    for x in m.to_cols_array() {
        push_f32(buf, x);
    }
}
fn push_opt_f32(buf: &mut Vec<u8>, v: Option<f32>) {
    match v {
        Some(x) => {
            push_u8(buf, 1);
            push_f32(buf, x);
        }
        None => push_u8(buf, 0),
    }
}

fn push_params(buf: &mut Vec<u8>, p: &BodyParams) {
    push_u8(buf, p.kind as u8);
    push_u8(buf, p.collider as u8);
    push_f32(buf, p.mass);
    push_opt_f32(buf, p.friction);
    push_opt_f32(buf, p.restitution);
    push_u8(buf, p.collision_layer);
    // v2: авторский размер коллайдера (None — из масштаба ноды).
    match p.size {
        Some(s) => {
            push_u8(buf, 1);
            for x in s {
                push_f32(buf, x);
            }
        }
        None => push_u8(buf, 0),
    }
    // v3: флаг сенсора/триггера.
    push_u8(buf, p.sensor as u8);
}

fn push_joint_kind(buf: &mut Vec<u8>, k: &JointKind) {
    match k {
        JointKind::Fixed => push_u8(buf, 0),
        JointKind::Revolute { axis, limits } => {
            push_u8(buf, 1);
            push_vec3(buf, *axis);
            match limits {
                Some((lo, hi)) => {
                    push_u8(buf, 1);
                    push_f32(buf, *lo);
                    push_f32(buf, *hi);
                }
                None => push_u8(buf, 0),
            }
        }
        JointKind::Spherical => push_u8(buf, 2),
        // В2-14: slider/distance. Slider — как revolute (ось+лимиты),
        // distance — два f32 (min, max; 0/0 = фикс из позы).
        JointKind::Slider { axis, limits } => {
            push_u8(buf, 3);
            push_vec3(buf, *axis);
            match limits {
                Some((lo, hi)) => {
                    push_u8(buf, 1);
                    push_f32(buf, *lo);
                    push_f32(buf, *hi);
                }
                None => push_u8(buf, 0),
            }
        }
        JointKind::Distance { min, max } => {
            push_u8(buf, 4);
            push_f32(buf, *min);
            push_f32(buf, *max);
        }
        // SwingTwist (лимиты куклы): ось + конус swing (opt) + twist (opt).
        JointKind::SwingTwist { axis, swing, twist } => {
            push_u8(buf, 5);
            push_vec3(buf, *axis);
            match swing {
                Some(s) => {
                    push_u8(buf, 1);
                    push_f32(buf, *s);
                }
                None => push_u8(buf, 0),
            }
            match twist {
                Some((lo, hi)) => {
                    push_u8(buf, 1);
                    push_f32(buf, *lo);
                    push_f32(buf, *hi);
                }
                None => push_u8(buf, 0),
            }
        }
    }
}

fn push_baked(buf: &mut Vec<u8>, s: &BakedShape) {
    match s {
        BakedShape::Box { center, half } => {
            push_u8(buf, 0);
            for c in center {
                push_f32(buf, *c);
            }
            for h in half {
                push_f32(buf, *h);
            }
        }
        BakedShape::Sphere { center, radius } => {
            push_u8(buf, 1);
            for c in center {
                push_f32(buf, *c);
            }
            push_f32(buf, *radius);
        }
        BakedShape::Hull(points) => {
            push_u8(buf, 2);
            push_u32(buf, points.len() as u32);
            for p in points {
                for x in p {
                    push_f32(buf, *x);
                }
            }
        }
    }
}

fn encode_op(buf: &mut Vec<u8>, op: &Op) {
    match op {
        Op::SetGravity(g) => {
            push_u8(buf, 0);
            push_vec3(buf, *g);
        }
        Op::SetLayerMasks(m) => {
            push_u8(buf, 1);
            for x in m {
                push_u16(buf, *x);
            }
        }
        Op::AddBody {
            id,
            params,
            transform,
        } => {
            push_u8(buf, 2);
            push_u64(buf, *id);
            push_params(buf, params);
            push_mat4(buf, *transform);
        }
        Op::AddBodyMesh {
            id,
            params,
            transform,
            vertices,
            indices,
        } => {
            push_u8(buf, 3);
            push_u64(buf, *id);
            push_params(buf, params);
            push_mat4(buf, *transform);
            push_u32(buf, vertices.len() as u32);
            for v in vertices {
                for x in v {
                    push_f32(buf, *x);
                }
            }
            push_u32(buf, indices.len() as u32);
            for i in indices {
                for x in i {
                    push_u32(buf, *x);
                }
            }
        }
        Op::AddBodyShapes {
            id,
            params,
            transform,
            shapes,
        } => {
            push_u8(buf, 4);
            push_u64(buf, *id);
            push_params(buf, params);
            push_mat4(buf, *transform);
            push_u32(buf, shapes.len() as u32);
            for s in shapes {
                push_baked(buf, s);
            }
        }
        Op::AddBodyHull {
            id,
            params,
            transform,
            vertices,
        } => {
            push_u8(buf, 17);
            push_u64(buf, *id);
            push_params(buf, params);
            push_mat4(buf, *transform);
            push_u32(buf, vertices.len() as u32);
            for v in vertices {
                for x in v {
                    push_f32(buf, *x);
                }
            }
        }
        Op::RemoveBody { id } => {
            push_u8(buf, 5);
            push_u64(buf, *id);
        }
        Op::AddJoint {
            a,
            b,
            kind,
            anchor_a,
            anchor_b,
        } => {
            push_u8(buf, 6);
            push_u64(buf, *a);
            push_u64(buf, *b);
            push_joint_kind(buf, kind);
            push_vec3(buf, *anchor_a);
            push_vec3(buf, *anchor_b);
        }
        Op::SetJointMotor {
            index,
            target_velocity,
            target_position,
            position_gain,
            max_torque,
        } => {
            push_u8(buf, 7);
            push_u32(buf, *index as u32);
            push_f32(buf, *target_velocity);
            push_opt_f32(buf, *target_position);
            push_f32(buf, *position_gain);
            push_f32(buf, *max_torque);
        }
        Op::ClearJointMotor { index } => {
            push_u8(buf, 8);
            push_u32(buf, *index as u32);
        }
        Op::SetJointSpring {
            index,
            frequency,
            damping,
            max_torque,
        } => {
            push_u8(buf, 9);
            push_u32(buf, *index as u32);
            push_f32(buf, *frequency);
            push_f32(buf, *damping);
            push_f32(buf, *max_torque);
        }
        Op::ClearJointSpring { index } => {
            push_u8(buf, 10);
            push_u32(buf, *index as u32);
        }
        Op::SetKinematicPose { id, transform } => {
            push_u8(buf, 11);
            push_u64(buf, *id);
            push_mat4(buf, *transform);
        }
        Op::TeleportBody { id, transform } => {
            // Код 19: 0..18 заняты (16 — Step, 17 — AddBodyHull, 18 — SetBodyKind).
            push_u8(buf, 19);
            push_u64(buf, *id);
            push_mat4(buf, *transform);
        }
        Op::SetBodyVelocities { id, lin, ang } => {
            // Код 20.
            push_u8(buf, 20);
            push_u64(buf, *id);
            push_vec3(buf, *lin);
            push_vec3(buf, *ang);
        }
        Op::SetBodyKind { id, kind, mass } => {
            // Код 18: 0..17 заняты (16 — Step, 17 — AddBodyHull).
            push_u8(buf, 18);
            push_u64(buf, *id);
            push_u8(
                buf,
                match kind {
                    crate::BodyKind::Static => 0,
                    crate::BodyKind::Dynamic => 1,
                    crate::BodyKind::Kinematic => 2,
                },
            );
            push_f32(buf, *mass);
        }
        Op::SetVelocityIterationCap { id, cap } => {
            push_u8(buf, 27);
            push_u64(buf, *id);
            push_u8(buf, *cap);
        }
        Op::SetBodyMass { id, mass } => {
            push_u8(buf, 26);
            push_u64(buf, *id);
            push_f32(buf, *mass);
        }
        Op::SetMassDistribution {
            id,
            local_com,
            inertia_scale,
        } => {
            push_u8(buf, 25);
            push_u64(buf, *id);
            push_vec3(buf, *local_com);
            push_vec3(buf, *inertia_scale);
        }
        Op::ApplyForce { id, force } => {
            push_u8(buf, 12);
            push_u64(buf, *id);
            push_vec3(buf, *force);
        }
        Op::ApplyTorque { id, torque } => {
            push_u8(buf, 13);
            push_u64(buf, *id);
            push_vec3(buf, *torque);
        }
        Op::ApplyImpulse { id, impulse } => {
            push_u8(buf, 14);
            push_u64(buf, *id);
            push_vec3(buf, *impulse);
        }
        Op::ApplyAngularImpulse { id, impulse } => {
            push_u8(buf, 15);
            push_u64(buf, *id);
            push_vec3(buf, *impulse);
        }
        Op::WakeBody { id } => {
            push_u8(buf, 21);
            push_u64(buf, *id);
        }
        Op::SleepBody { id } => {
            push_u8(buf, 22);
            push_u64(buf, *id);
        }
        Op::WakeIsland { id } => {
            push_u8(buf, 23);
            push_u64(buf, *id);
        }
        Op::SleepIsland { id } => {
            push_u8(buf, 24);
            push_u64(buf, *id);
        }
        Op::Step { dt, hash } => {
            push_u8(buf, 16);
            push_f32(buf, *dt);
            push_u64(buf, *hash);
        }
    }
}

/// Сериализация потока опов в байты (.grpl).
pub fn encode_replay(ops: &[Op]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(MAGIC);
    push_u32(&mut buf, VERSION);
    push_u64(&mut buf, ops.len() as u64);
    for op in ops {
        encode_op(&mut buf, op);
    }
    buf
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.bytes.len() - self.pos < n {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "обрезанный файл реплея",
            ));
        }
        let s = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> io::Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn vec3(&mut self) -> io::Result<Vec3> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
    fn mat4(&mut self) -> io::Result<Mat4> {
        let mut c = [0f32; 16];
        for x in &mut c {
            *x = self.f32()?;
        }
        Ok(Mat4::from_cols_array(&c))
    }
    fn opt_f32(&mut self) -> io::Result<Option<f32>> {
        Ok(if self.u8()? != 0 {
            Some(self.f32()?)
        } else {
            None
        })
    }
}

fn read_params(r: &mut Reader) -> io::Result<BodyParams> {
    let kind = match r.u8()? {
        0 => crate::BodyKind::Static,
        1 => crate::BodyKind::Dynamic,
        2 => crate::BodyKind::Kinematic,
        t => return Err(bad(t, "BodyKind")),
    };
    let collider = match r.u8()? {
        0 => crate::ColliderKind::Box,
        1 => crate::ColliderKind::Sphere,
        2 => crate::ColliderKind::Capsule,
        3 => crate::ColliderKind::Mesh,
        4 => crate::ColliderKind::Cylinder,
        5 => crate::ColliderKind::Cone,
        6 => crate::ColliderKind::Hull,
        t => return Err(bad(t, "ColliderKind")),
    };
    let mass = r.f32()?;
    let friction = r.opt_f32()?;
    let restitution = r.opt_f32()?;
    let collision_layer = r.u8()?;
    // v2: размер коллайдера (у v1 запись кончилась раньше — чтение не
    // доходит сюда: файл отсекается по VERSION).
    let size = if r.u8()? != 0 {
        Some([r.f32()?, r.f32()?, r.f32()?])
    } else {
        None
    };
    // v3: сенсор/триггер.
    let sensor = r.u8()? != 0;
    Ok(BodyParams {
        kind,
        collider,
        mass,
        friction,
        // Existing replay v3-v5 body records do not encode tire-road
        // coefficients. Preserve the legacy Generic fallback on decode.
        vehicle_surface: crate::VehicleSurface::Generic,
        vehicle_grip_longitudinal: None,
        vehicle_grip_lateral: None,
        restitution,
        size,
        collision_layer,
        sensor,
    })
}

fn bad(tag: u8, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("неизвестный тег {tag} ({what})"),
    )
}

fn read_joint_kind(r: &mut Reader) -> io::Result<JointKind> {
    Ok(match r.u8()? {
        0 => JointKind::Fixed,
        1 => {
            let axis = r.vec3()?;
            let limits = if r.u8()? != 0 {
                Some((r.f32()?, r.f32()?))
            } else {
                None
            };
            JointKind::Revolute { axis, limits }
        }
        2 => JointKind::Spherical,
        3 => {
            let axis = r.vec3()?;
            let limits = if r.u8()? != 0 {
                Some((r.f32()?, r.f32()?))
            } else {
                None
            };
            JointKind::Slider { axis, limits }
        }
        4 => {
            let min = r.f32()?;
            let max = r.f32()?;
            JointKind::Distance { min, max }
        }
        5 => {
            let axis = r.vec3()?;
            let swing = if r.u8()? != 0 { Some(r.f32()?) } else { None };
            let twist = if r.u8()? != 0 {
                Some((r.f32()?, r.f32()?))
            } else {
                None
            };
            JointKind::SwingTwist { axis, swing, twist }
        }
        t => return Err(bad(t, "JointKind")),
    })
}

fn read_baked(r: &mut Reader) -> io::Result<BakedShape> {
    Ok(match r.u8()? {
        0 => {
            let center = [r.f32()?, r.f32()?, r.f32()?];
            let half = [r.f32()?, r.f32()?, r.f32()?];
            BakedShape::Box { center, half }
        }
        1 => {
            let center = [r.f32()?, r.f32()?, r.f32()?];
            let radius = r.f32()?;
            BakedShape::Sphere { center, radius }
        }
        2 => {
            let n = r.u32()? as usize;
            let mut points = Vec::with_capacity(n);
            for _ in 0..n {
                points.push([r.f32()?, r.f32()?, r.f32()?]);
            }
            BakedShape::Hull(points)
        }
        t => return Err(bad(t, "BakedShape")),
    })
}

/// Десериализация потока опов из байт (.grpl).
pub fn decode_replay(bytes: &[u8]) -> io::Result<Vec<Op>> {
    let mut r = Reader { bytes, pos: 0 };
    if r.take(4)? != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "нет магии GRPL — не файл реплея",
        ));
    }
    let version = r.u32()?;
    if !(OLDEST_READABLE_VERSION..=VERSION).contains(&version) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "версия формата {version}, поддерживаются {OLDEST_READABLE_VERSION}..={VERSION}"
            ),
        ));
    }
    let count = r.u64()? as usize;
    let mut ops = Vec::with_capacity(count.min(1 << 20));
    for _ in 0..count {
        ops.push(decode_op(&mut r)?);
    }
    Ok(ops)
}

fn decode_op(r: &mut Reader) -> io::Result<Op> {
    Ok(match r.u8()? {
        0 => Op::SetGravity(r.vec3()?),
        1 => {
            let mut m = [0u16; 16];
            for x in &mut m {
                *x = r.u16()?;
            }
            Op::SetLayerMasks(m)
        }
        2 => {
            let id = r.u64()?;
            let params = read_params(r)?;
            let transform = r.mat4()?;
            Op::AddBody {
                id,
                params,
                transform,
            }
        }
        3 => {
            let id = r.u64()?;
            let params = read_params(r)?;
            let transform = r.mat4()?;
            let nv = r.u32()? as usize;
            let mut vertices = Vec::with_capacity(nv.min(1 << 22));
            for _ in 0..nv {
                vertices.push([r.f32()?, r.f32()?, r.f32()?]);
            }
            let ni = r.u32()? as usize;
            let mut indices = Vec::with_capacity(ni.min(1 << 22));
            for _ in 0..ni {
                indices.push([r.u32()?, r.u32()?, r.u32()?]);
            }
            Op::AddBodyMesh {
                id,
                params,
                transform,
                vertices,
                indices,
            }
        }
        4 => {
            let id = r.u64()?;
            let params = read_params(r)?;
            let transform = r.mat4()?;
            let ns = r.u32()? as usize;
            let mut shapes = Vec::with_capacity(ns.min(1 << 16));
            for _ in 0..ns {
                shapes.push(read_baked(r)?);
            }
            Op::AddBodyShapes {
                id,
                params,
                transform,
                shapes,
            }
        }
        5 => Op::RemoveBody { id: r.u64()? },
        6 => {
            let a = r.u64()?;
            let b = r.u64()?;
            let kind = read_joint_kind(r)?;
            let anchor_a = r.vec3()?;
            let anchor_b = r.vec3()?;
            Op::AddJoint {
                a,
                b,
                kind,
                anchor_a,
                anchor_b,
            }
        }
        7 => Op::SetJointMotor {
            index: r.u32()? as usize,
            target_velocity: r.f32()?,
            target_position: r.opt_f32()?,
            position_gain: r.f32()?,
            max_torque: r.f32()?,
        },
        8 => Op::ClearJointMotor {
            index: r.u32()? as usize,
        },
        9 => Op::SetJointSpring {
            index: r.u32()? as usize,
            frequency: r.f32()?,
            damping: r.f32()?,
            max_torque: r.f32()?,
        },
        10 => Op::ClearJointSpring {
            index: r.u32()? as usize,
        },
        11 => Op::SetKinematicPose {
            id: r.u64()?,
            transform: r.mat4()?,
        },
        19 => Op::TeleportBody {
            id: r.u64()?,
            transform: r.mat4()?,
        },
        20 => Op::SetBodyVelocities {
            id: r.u64()?,
            lin: r.vec3()?,
            ang: r.vec3()?,
        },
        27 => Op::SetVelocityIterationCap {
            id: r.u64()?,
            cap: r.u8()?,
        },
        26 => Op::SetBodyMass {
            id: r.u64()?,
            mass: r.f32()?,
        },
        25 => Op::SetMassDistribution {
            id: r.u64()?,
            local_com: r.vec3()?,
            inertia_scale: r.vec3()?,
        },
        12 => Op::ApplyForce {
            id: r.u64()?,
            force: r.vec3()?,
        },
        13 => Op::ApplyTorque {
            id: r.u64()?,
            torque: r.vec3()?,
        },
        14 => Op::ApplyImpulse {
            id: r.u64()?,
            impulse: r.vec3()?,
        },
        18 => {
            let id = r.u64()?;
            let kind = match r.u8()? {
                0 => crate::BodyKind::Static,
                1 => crate::BodyKind::Dynamic,
                2 => crate::BodyKind::Kinematic,
                t => return Err(bad(t, "BodyKind")),
            };
            let mass = r.f32()?;
            Op::SetBodyKind { id, kind, mass }
        }
        15 => Op::ApplyAngularImpulse {
            id: r.u64()?,
            impulse: r.vec3()?,
        },
        21 => Op::WakeBody { id: r.u64()? },
        22 => Op::SleepBody { id: r.u64()? },
        23 => Op::WakeIsland { id: r.u64()? },
        24 => Op::SleepIsland { id: r.u64()? },
        17 => {
            let id = r.u64()?;
            let params = read_params(r)?;
            let transform = r.mat4()?;
            let nv = r.u32()? as usize;
            let mut vertices = Vec::with_capacity(nv.min(1 << 22));
            for _ in 0..nv {
                vertices.push([r.f32()?, r.f32()?, r.f32()?]);
            }
            Op::AddBodyHull {
                id,
                params,
                transform,
                vertices,
            }
        }
        16 => Op::Step {
            dt: r.f32()?,
            hash: r.u64()?,
        },
        t => return Err(bad(t, "Op")),
    })
}

/// Дамп потока опов в файл `.grpl`.
pub fn write_replay(path: impl AsRef<Path>, ops: &[Op]) -> io::Result<()> {
    std::fs::write(path.as_ref(), encode_replay(ops))
}

/// Загрузка потока опов из файла `.grpl`.
pub fn read_replay(path: impl AsRef<Path>) -> io::Result<Vec<Op>> {
    decode_replay(&std::fs::read(path.as_ref())?)
}

#[cfg(test)]
mod vehicle_mass_replay_tests {
    use super::*;

    #[test]
    fn solver_quality_replay_roundtrip() {
        let mut w = ReplayWorld::new(Vec3::new(0., -9.81, 0.));
        let params = BodyParams {
            kind: crate::BodyKind::Dynamic,
            ..Default::default()
        };
        w.add_body(7, &params, Mat4::from_translation(Vec3::Y * 3.));
        assert!(w.set_velocity_iteration_cap(7, 4));
        assert!(!w.set_velocity_iteration_cap(7, 1));
        assert_eq!(w.velocity_iteration_cap(7), Some(4));
        w.step(1. / 60.);
        assert!(w.set_velocity_iteration_cap(7, 0));
        w.step(1. / 60.);
        let ops = decode_replay(&encode_replay(w.ops())).unwrap();
        assert_eq!(replay(&ops).unwrap(), 2);
    }
    #[test]
    fn mass_update_opcode_roundtrips_with_legacy_replay_format() {
        let bytes = encode_replay(&[Op::SetBodyMass { id: 7, mass: 38.0 }]);
        let ops = decode_replay(&bytes).unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(&ops[0], Op::SetBodyMass { id: 7, mass } if (*mass - 38.0).abs() < 1e-5));
    }
}
