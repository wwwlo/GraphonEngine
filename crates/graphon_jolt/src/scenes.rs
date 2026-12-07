//! Детерминированные сцены для бенчмарков и тестов (В2-12).
//!
//! Конструкторы без rand и прочих недетерминированных источников:
//! все координаты — из индексов/констант, поэтому сцены одинаковы
//! бит-в-бит между прогонами и машинами (на уровне гарантии ядра).
//! Используются бенч-раннером (`examples/bench.rs`), регресс-гейтом и
//! sanity-тестами; app-слой их не трогает.

use glam::{Quat, Vec3};

use crate::body::{BodySettings, MotionType};
use crate::character::CharacterSettings;
use crate::shapes::Shape;
use crate::solver::JointKind;
use crate::world::{BodyId, PhysicsSystem};

/// Фиксированный шаг сцен (совпадает с игровым FIXED в app).
pub const DT: f32 = 1.0 / 60.0;

/// Пол-плита: верх на y = 0 (центр −0.1), симметричен вокруг x = 0.
fn add_floor(sys: &mut PhysicsSystem, half_extent: f32) {
    sys.add_body(BodySettings {
        position: Vec3::new(0.0, -0.1, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(half_extent, 0.1, 6.0),
        },
        motion_type: MotionType::Static,
        friction: 0.6,
        restitution: 0.0,
        mass_override: None,
        user_id: 1,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
}

fn dynamic(sys: &mut PhysicsSystem, shape: Shape, pos: Vec3, uid: u64) -> BodyId {
    sys.add_body(BodySettings {
        position: pos,
        rotation: Quat::IDENTITY,
        shape,
        motion_type: MotionType::Dynamic,
        friction: 0.6,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: uid,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    })
}

/// Стопки-колонки ящиков: `columns` колонок по `levels` ящиков, каждый
/// следующий — гранью на грань предыдущего с микрозазором 2 мм (нижние
/// проседают первыми — без свободных падений и точечных опор: стресс
/// солвера и сон островов, а не тоннелирование). Трение 0.6 — колонны
/// стоят. Пол — широкий, тоннелирования нет по построению.
pub fn box_stack(columns: u32, levels: u32) -> PhysicsSystem {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    add_floor(&mut sys, 30.0);
    let half = 0.5f32;
    let pitch = half * 2.0 + 0.02;
    let lift = half * 2.0 + 0.002;
    let mut uid = 100u64;
    for c in 0..columns {
        let x = (c as f32 - (columns as f32 - 1.0) * 0.5) * pitch;
        for l in 0..levels {
            dynamic(
                &mut sys,
                Shape::Box {
                    half: Vec3::splat(half),
                },
                Vec3::new(x, half + l as f32 * lift, 0.0),
                uid,
            );
            uid += 1;
        }
    }
    sys
}

fn capsule(radius: f32, half_height: f32) -> Shape {
    Shape::Capsule {
        half_height,
        radius,
    }
}

/// Джойнт между телами в точке `at` (мировые координаты; тела собраны
/// без поворота — якорь в локали = точка − центр тела). Возвращает
/// успех добавления.
fn link(
    sys: &mut PhysicsSystem,
    a: BodyId,
    b: BodyId,
    kind: JointKind,
    axis: Vec3,
    limits: Option<(f32, f32)>,
    at: Vec3,
) -> bool {
    let pa = sys.body(a).map(|x| x.position).unwrap_or(Vec3::ZERO);
    let pb = sys.body(b).map(|x| x.position).unwrap_or(Vec3::ZERO);
    sys.add_joint(a, b, kind, at - pa, at - pb, axis, limits, None)
}

/// Один рэгдолл (9 капсул: торс, голова, 2×(плечо+предплечье),
/// 2×(бедро+голень); 9 джойнтов: шея/плечи/тазы — сферические, локти/
/// колени — вращательные). Отдельной ragdoll-системы в ядре нет —
/// композиция тел+джойнтов, как в Jolt-примерах.
///
/// Геометрия собрана БЕЗ начальных пересечений (пересечения на старте
/// дают глубокие проникновения и взрыв солвера): части касаются в
/// точках шарниров. Угловые лимиты revolute НЕ задаём: канал twist один
/// на джойнт, моторы с лимитами не совмещаются (приоритет мотора), а
/// bench-сцене нужны именно моторы. Возвращает id тел и индексы
/// джойнтов (порядок создания: 0 шея, далее по сторонам [−1, +1]:
/// плечо, локоть, таз, колено).
struct HangingRagdoll {
    head: BodyId,
    /// (плечоL, локотьL, тазL, коленоL, плечоR, локотьR, тазR, коленоR).
    joint_base: usize,
}

fn add_hanging_ragdoll(sys: &mut PhysicsSystem, base: Vec3, uid: u64) -> HangingRagdoll {
    let p = |x: f32, y: f32, z: f32| base + Vec3::new(x, y, z);
    let torso = dynamic(sys, capsule(0.16, 0.33), p(0.0, 1.05, 0.0), uid);
    let head = dynamic(sys, capsule(0.12, 0.02), p(0.0, 1.68, 0.0), uid + 1);
    let joint0 = sys.joints().len();
    link(
        sys,
        torso,
        head,
        JointKind::Spherical,
        Vec3::X,
        None,
        p(0.0, 1.54, 0.0),
    );
    for sx in [-1.0f32, 1.0] {
        let right = (sx > 0.0) as u64;
        let arm = dynamic(
            sys,
            capsule(0.05, 0.13),
            p(sx * 0.21, 1.19, 0.0),
            uid + 2 + right,
        );
        let fore = dynamic(
            sys,
            capsule(0.045, 0.14),
            p(sx * 0.21, 0.92, 0.0),
            uid + 4 + right,
        );
        let thigh = dynamic(
            sys,
            capsule(0.07, 0.17),
            p(sx * 0.23, 0.55, 0.0),
            uid + 6 + right,
        );
        let shin = dynamic(
            sys,
            capsule(0.055, 0.16),
            p(sx * 0.23, 0.22, 0.0),
            uid + 8 + right,
        );
        link(
            sys,
            torso,
            arm,
            JointKind::Spherical,
            Vec3::X,
            None,
            p(sx * 0.16, 1.32, 0.0),
        );
        link(
            sys,
            arm,
            fore,
            JointKind::Revolute,
            Vec3::Z,
            None,
            p(sx * 0.21, 1.06, 0.0),
        );
        link(
            sys,
            torso,
            thigh,
            JointKind::Spherical,
            Vec3::X,
            None,
            p(sx * 0.16, 0.72, 0.0),
        );
        link(
            sys,
            thigh,
            shin,
            JointKind::Revolute,
            Vec3::Z,
            None,
            p(sx * 0.23, 0.38, 0.0),
        );
    }
    HangingRagdoll {
        head,
        joint_base: joint0,
    }
}

/// Ряд из `count` рэгдоллов, ВИСЯЩИХ на фикс-джойнтах от статической
/// перекладины: голова привязана к перекладине, тело свисает, моторы
/// локтей/колен (бюджет `max_torque` — стабильный канал В2-6) гоняют
/// руки/ноги навстречу друг другу, острова не засыпают никогда.
/// Bench-нагрузка солвера джойнтов без единого контакта с полом.
///
/// Режим выбран осознанно вне хрупкой для текущего ядра зоны (находка
/// В2-12, фикс — задача ядра): рэгдоллы на полу при опрокидывании
/// давят точечными контактами капсул, а порядок пар broadphase (зависит
/// от числа тел) хаотично меняет исход — капсулы клинит и выталкивает
/// сквозь пол. Здесь контактов с полу нет — тоннелировать нечему.
/// Угловые лимиты revolute исправлены (инвертированный знак канала,
/// В2-12) — но канал twist один на джойнт, моторы с ними не совмещаются
/// (приоритет мотора), поэтому в bench-сцене именно моторы.
pub fn ragdoll_row(count: u32) -> PhysicsSystem {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    const BAR_Y: f32 = 5.0;
    // Перекладина: нижняя грань на y = 4.9, головы привязаны к ней.
    let span = count as f32 * 1.4 + 1.0;
    let bar = sys.add_body(BodySettings {
        position: Vec3::new(0.0, BAR_Y, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(span * 0.5, 0.1, 0.3),
        },
        motion_type: MotionType::Static,
        friction: 0.6,
        restitution: 0.0,
        mass_override: None,
        user_id: 2,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let mut uid = 100u64;
    for i in 0..count {
        let x = (i as f32 - (count as f32 - 1.0) * 0.5) * 1.4;
        // Стоячая геометрия так, чтобы макушка головы касалась перекладины.
        let base = Vec3::new(x, BAR_Y - 0.1 - 1.82, 0.0);
        let rag = add_hanging_ragdoll(&mut sys, base, uid);
        uid += 16;
        link(
            &mut sys,
            bar,
            rag.head,
            JointKind::Fixed,
            Vec3::X,
            None,
            Vec3::new(x, BAR_Y - 0.1, 0.0),
        );
        // Моторы локтей/колен: чётные рэгдоллы гонят левые вперёд,
        // нечётные — правые (соседи двигаются навстречу, волна по ряду).
        let even = i % 2 == 0;
        for (slot, sign) in [(1, 1.0f32), (3, 1.0), (5, -1.0), (7, -1.0)] {
            let side_left = slot == 1 || slot == 3;
            let dir = if side_left == even { sign } else { -sign };
            sys.set_joint_motor(
                rag.joint_base + slot,
                Some(crate::solver::JointMotor {
                    target_velocity: dir * 1.2,
                    target_position: None,
                    position_gain: 0.0,
                    max_torque: 6.0,
                }),
            );
        }
    }
    sys
}

/// Сцена CPU-stress: десятки динамических Hull (консервативный
/// 26-DOP от плотного сферического облака) над статичной плитой.
pub fn hull_stress(count: u32) -> PhysicsSystem {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    add_floor(&mut sys, 50.0);
    let mut points = Vec::new();
    for lat in 0..16 {
        for lon in 0..24 {
            let phi = std::f32::consts::PI * (lat as f32 + 0.5) / 16.0;
            let theta = std::f32::consts::TAU * lon as f32 / 24.0;
            points.push(Vec3::new(
                phi.sin() * theta.cos() * 0.4,
                phi.cos() * 0.45,
                phi.sin() * theta.sin() * 0.4,
            ));
        }
    }
    let hull = Shape::hull_bounded(points, 64);
    for i in 0..count {
        let x = (i % 16) as f32 * 1.15 - 8.0;
        let z = (i / 16) as f32 * 1.15 - 2.0;
        dynamic(
            &mut sys,
            hull.clone(),
            Vec3::new(x, 2.0, z),
            1000 + i as u64,
        );
    }
    sys
}

/// Сцена CPU-stress: иерархические Compound, которые разворачиваются
/// при Body::new. Проверяет, что десятки дочерних форм не пропадают.
pub fn compound_stress(count: u32) -> PhysicsSystem {
    use crate::shapes::CompoundChild;
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    add_floor(&mut sys, 50.0);
    let mut children = Vec::new();
    for i in 0..4 {
        let mut leaves = Vec::new();
        for j in 0..4 {
            leaves.push(CompoundChild {
                shape: Shape::Box {
                    half: Vec3::splat(0.15),
                },
                rotation: Quat::IDENTITY,
                translation: Vec3::new(j as f32 * 0.3 - 0.45, i as f32 * 0.01, 0.0),
            });
        }
        children.push(CompoundChild {
            shape: Shape::Compound { children: leaves },
            rotation: Quat::IDENTITY,
            translation: Vec3::new(0.0, 0.0, i as f32 * 0.35 - 0.525),
        });
    }
    for i in 0..count {
        let x = (i % 12) as f32 * 2.0 - 10.0;
        let z = (i / 12) as f32 * 2.0 - 2.0;
        dynamic(
            &mut sys,
            Shape::Compound {
                children: children.clone(),
            },
            Vec3::new(x, 2.0, z),
            2000 + i as u64,
        );
    }
    sys
}

/// Сцена CPU-stress: перемещаемые Triangle Mesh с умеренным числом
/// треугольников (heavy BVH и mesh-convex narrow phase).
pub fn dynamic_mesh_stress(count: u32) -> PhysicsSystem {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    add_floor(&mut sys, 50.0);
    let mut vertices = Vec::new();
    for y in 0..12 {
        for x in 0..12 {
            vertices.push(Vec3::new(
                x as f32 * 0.09 - 0.5,
                0.05 * ((x + y) as f32 * 0.5).sin(),
                y as f32 * 0.09 - 0.5,
            ));
        }
    }
    let mut triangles = Vec::new();
    for y in 0..11u32 {
        for x in 0..11u32 {
            let a = y * 12 + x;
            triangles.push([a, a + 1, a + 12]);
            triangles.push([a + 1, a + 13, a + 12]);
        }
    }
    let mesh = std::sync::Arc::new(crate::mesh::TriMesh::new(vertices, triangles));
    for i in 0..count {
        let x = (i % 8) as f32 * 2.0 - 7.0;
        let z = (i / 8) as f32 * 2.0 - 2.0;
        dynamic(
            &mut sys,
            Shape::Mesh { mesh: mesh.clone() },
            Vec3::new(x, 1.0, z),
            3000 + i as u64,
        );
    }
    sys
}

/// Сцена CPU-stress: последовательно связанные динамические боксы,
/// начальная сборка без проникновений (joint solver, islands, sleep).
pub fn joint_chain(links: u32) -> PhysicsSystem {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    let anchor = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 5.0, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::splat(0.2),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 4000,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let mut prev = anchor;
    for i in 0..links {
        let pos = Vec3::new(0.0, 4.5 - i as f32 * 0.5, 0.0);
        let id = dynamic(
            &mut sys,
            Shape::Box {
                half: Vec3::splat(0.2),
            },
            pos,
            4001 + i as u64,
        );
        let at = Vec3::new(0.0, 4.75 - i as f32 * 0.5, 0.0);
        link(&mut sys, prev, id, JointKind::Spherical, Vec3::X, None, at);
        prev = id;
    }
    sys
}

/// 64 ragdolls (640 динамических тел + статичный якорь), для отдельного
/// масштабного замера solver; слишком тяжела для обычного smoke suite.
pub fn ragdoll_64() -> PhysicsSystem {
    ragdoll_row(64)
}

/// Множество независимых virtual characters над общим деревом BVH.
/// Не создаёт реальные dynamic bodies; нагрузка приходится на запросы.
pub struct CharacterCrowd {
    pub sys: PhysicsSystem,
    positions: Vec<Vec3>,
    settings: CharacterSettings,
}

impl CharacterCrowd {
    pub fn tick(&mut self, step: u32) -> crate::stats::StepStats {
        let dir = if (step / 360) % 2 == 0 { 1.0 } else { -1.0 };
        for pos in &mut self.positions {
            let desired = Vec3::new(dir * 0.06, -0.04, 0.0);
            let result =
                self.sys
                    .move_capsule_ex(None, *pos, desired, 0.3, 0.6, DT, &self.settings);
            *pos += result.delta;
        }
        self.sys.step_profile(DT)
    }

    pub fn count(&self) -> usize {
        self.positions.len()
    }
}

pub fn character_crowd(count: u32) -> CharacterCrowd {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    add_floor(&mut sys, 50.0);
    let mut positions = Vec::new();
    for i in 0..count {
        positions.push(Vec3::new(
            -9.0 - (i / 16) as f32 * 1.5,
            0.9,
            (i % 16) as f32 * 0.65 - 4.8,
        ));
    }
    CharacterCrowd {
        sys,
        positions,
        settings: CharacterSettings::default(),
    }
}

/// Трек для виртуального персонажа: пол, лестница из 6 ступеней, пандус
/// 20° вниз, и две kinematic-платформы, качающиеся над коридором (нагрузка
/// на запросы капсулы). Капсула в мире тела не имеет — позой ведёт
/// вызывающий: `pos += delta` из `drive`.
pub struct ParkourTrack {
    /// Мир трека (pub для прямого доступа бенчей: step_profile,
    /// set_threads, state_hash).
    pub sys: PhysicsSystem,
    /// Стартовая позиция капсулы (центр).
    pub character_start: Vec3,
    platforms: Vec<BodyId>,
    settings: CharacterSettings,
    vy: f32,
}

impl ParkourTrack {
    /// Длина прогона «туда-обратно» в шагах.
    pub const TOTAL_STEPS: usize = 720;

    /// Ход сцены на шаг `step`: платформы на свою фазу, затем запрос
    /// движения капсулы. Вызывать ДО `sys.step(dt)`; возвращает фактический
    /// сдвиг капсулы и grounded (позу капсулы вызывающий накапливает сам).
    pub fn drive(&mut self, pos: Vec3, step: usize) -> (Vec3, bool) {
        let t = step as f32 * DT;
        for (k, &p) in self.platforms.iter().enumerate() {
            let phase = k as f32 * 1.7;
            let y = 2.2 + 0.2 * (t * 1.3 + phase).sin();
            let x = 8.0 + k as f32 * 5.0;
            self.sys
                .set_kinematic_pose(p, Vec3::new(x, y, 0.0), Quat::IDENTITY);
        }
        // Бег туда-обратно вдоль X; вертикаль — гравитация (накопитель
        // vy, как у скриптов персонажа в app: опора съедает падение).
        let leg = (step / 360) % 2;
        let dir = if leg == 0 { 1.0f32 } else { -1.0 };
        self.vy -= 9.81 * DT;
        let desired = Vec3::new(dir * 3.5 * DT, self.vy * DT, 0.0);
        let m = self
            .sys
            .move_capsule_ex(None, pos, desired, 0.35, 0.55, DT, &self.settings);
        if m.grounded && self.vy < 0.0 {
            self.vy = 0.0;
        }
        (m.delta, m.grounded)
    }
}

/// Сборка трека: пол 0..30 м, лестница x≈2.0..4.4 (ступень 0.25 — меньше
/// max_step_height), пандус 20° к x≈8, далее коридор под платформами.
pub fn parkour_track() -> ParkourTrack {
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    add_floor(&mut sys, 40.0);
    // Лестница: 6 ступеней по 0.25 высотой, 0.4 глубиной, шириной 2 (z ±1).
    for i in 0..6u32 {
        let h = 0.25 * (i + 1) as f32;
        sys.add_body(BodySettings {
            position: Vec3::new(2.2 + i as f32 * 0.4, h * 0.5, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(0.2, h * 0.5, 1.0),
            },
            motion_type: MotionType::Static,
            friction: 0.8,
            restitution: 0.0,
            mass_override: None,
            user_id: 10 + i as u64,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
    }
    // Пандус вниз 20°: статичный повёрнутый бокс от верха лестницы (y=1.5).
    let ramp_len = 4.4f32;
    let drop = ramp_len * 0.5 * 20.0f32.to_radians().tan();
    sys.add_body(BodySettings {
        position: Vec3::new(6.6, 1.5 - drop, 0.0),
        rotation: Quat::from_rotation_z(-20.0f32.to_radians()),
        shape: Shape::Box {
            half: Vec3::new(ramp_len * 0.5, 0.1, 1.0),
        },
        motion_type: MotionType::Static,
        friction: 0.8,
        restitution: 0.0,
        mass_override: None,
        user_id: 30,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    // Две kinematic-платформы над коридором (x≈8 и x≈13), качаются
    // вертикально — запросы капсулы их видят.
    let mut platforms = Vec::new();
    for k in 0..2u32 {
        platforms.push(sys.add_body(BodySettings {
            position: Vec3::new(8.0 + k as f32 * 5.0, 2.2, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(1.5, 0.1, 1.5),
            },
            motion_type: MotionType::Kinematic,
            friction: 0.5,
            restitution: 0.0,
            mass_override: None,
            user_id: 40 + k as u64,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }));
    }
    ParkourTrack {
        sys,
        character_start: Vec3::new(0.5, 0.9, 0.0),
        platforms,
        settings: CharacterSettings {
            max_slope_angle: 50.0f32.to_radians(),
            max_step_height: 0.3,
            stick_to_floor: true,
            stick_distance: 0.3,
        },
        vy: 0.0,
    }
}

#[cfg(test)]
mod stress_tests {
    use super::*;

    fn assert_same_single_and_parallel(mut source: PhysicsSystem, steps: usize) {
        let snapshot = source.snapshot();
        let mut parallel = PhysicsSystem::new(Vec3::ZERO);
        parallel.restore_snapshot(&snapshot);
        parallel.set_threads(2);
        for frame in 0..steps {
            source.step(DT);
            parallel.step(DT);
            assert_eq!(
                source.state_hash(),
                parallel.state_hash(),
                "stress ST/MT diverged at frame {frame}"
            );
            assert!(source.body_count() > 0);
        }
    }

    #[test]
    fn new_stress_scenes_preserve_mt_parity() {
        assert_same_single_and_parallel(hull_stress(12), 12);
        assert_same_single_and_parallel(compound_stress(12), 12);
        assert_same_single_and_parallel(dynamic_mesh_stress(6), 12);
        assert_same_single_and_parallel(joint_chain(12), 12);
        assert_same_single_and_parallel(ragdoll_row(8), 12);
    }

    #[test]
    fn large_ragdoll_and_virtual_character_crowd_are_finite() {
        let mut ragdolls = ragdoll_64();
        assert_eq!(ragdolls.body_count(), 64 * 10 + 1);
        for _ in 0..3 {
            ragdolls.step(DT);
        }
        let mut crowd = character_crowd(64);
        assert_eq!(crowd.count(), 64);
        for frame in 0..20 {
            let _ = crowd.tick(frame);
        }
        assert!(crowd.positions.iter().all(|p| p.is_finite()));
    }
}
