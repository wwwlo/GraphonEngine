//! Ragdoll (В2-15): физическая кукла из скелета скин-ноды.
//!
//! Построение (в start_play): для каждой кости скелета с длиной ≥
//! MIN_BONE_LEN — капсульное тело (локальная ось Y вдоль кости,
//! как у капсул ядра), вид Kinematic, поза — бинд. Между телом кости
//! и телом родителя — spherical-джойнт в позиции сустава (head кости).
//! Кости короче порога тела не получают: они едут с родителем
//! (rest-поза компонуется поверх новой мировой позы родителя).
//!
//! Активация (`World::set_ragdoll_active`) переводит тела в Dynamic
//! (ядро set_motion_type восстанавливает массу из формы) — дальше
//! каждый кадр `sync_from_physics` пишет костные позы из тел; палитра
//! скиннинга подменяет ими анимационную позу в extract.
//!
//! Размеры костей в .gskel не живут (только иерархия + rest TRS):
//! длина кости = расстояние до среднего арифметического позиций
//! детей; у листьев — продолжение направления от родителя на среднюю
//! длину костей родителя (эвристика, задокументирована).

use glam::{Mat4, Quat, Vec3};

use graphon_physics::{BodyKind, BodyParams, ColliderKind, JointKind, PhysicsWorld, ReplayWorld};
use graphon_render::anim::{LocalTransform, Skeleton};

/// Позиция из матрицы (glam 0.33 без Mat4::translation).
fn pos(m: Mat4) -> Vec3 {
    m.to_scale_rotation_translation().2
}

/// Кости короче — без собственного тела (едут с родителем).
const MIN_BONE_LEN: f32 = 0.02;
/// Радиус капсулы = доля длины кости.
const RADIUS_FRAC: f32 = 0.25;
const RADIUS_MIN: f32 = 0.015;
const RADIUS_MAX: f32 = 0.06;
/// Плотность «человека» для эвристики массы: масса = объём × 1000
/// (ядро считает из формы с density 1.0 — тела оказались бы в ~1000
/// раз легче реальных, куклу сносило бы ветром). Кламп в разумное.
const DENSITY_HUMAN: f32 = 1000.0;
const MASS_MIN: f32 = 0.3;
const MASS_MAX: f32 = 3.0;

/// Длительность blended-перехода анимация→кукла при активации (сек):
/// вес бленда 0→1 за это время — поза костей из анимации в extract
/// плавно перетекает в физ-позу (иначе мгновенная подмена скачком).
pub(crate) const BLEND_IN_SEC: f32 = 0.25;
/// Smooth transition from the frozen physical pose back to animation.
pub(crate) const RECOVERY_SEC: f32 = 0.5;

/// Лимиты сустава куклы по категории кости (Jolt-подобная таблица
/// человеческого рэгдолла): (ключ в имени кости, swing-конус °,
/// twist ± °). Swing — конус отклонения от бинд-позы, twist —
/// скручивание вокруг оси кости. Порядок важен: «forearm» стоит раньше
/// «arm» — первое совпадение подстроки побеждает.
const BONE_LIMITS_DEG: &[(&str, f32, f32)] = &[
    ("pelvis", 35.0, 20.0),
    ("hip", 35.0, 20.0),
    ("spine", 25.0, 15.0),
    ("chest", 25.0, 15.0),
    ("neck", 30.0, 25.0),
    ("head", 30.0, 25.0),
    ("shoulder", 30.0, 10.0),
    ("clavicle", 30.0, 10.0),
    ("forearm", 60.0, 45.0),
    ("elbow", 60.0, 45.0),
    ("upperarm", 70.0, 45.0),
    ("arm", 70.0, 45.0),
    ("wrist", 50.0, 35.0),
    ("hand", 50.0, 35.0),
    ("thigh", 60.0, 30.0),
    ("leg", 60.0, 30.0),
    ("calf", 50.0, 15.0),
    ("shin", 50.0, 15.0),
    ("knee", 50.0, 15.0),
    ("foot", 30.0, 10.0),
    ("ankle", 30.0, 10.0),
    ("toe", 30.0, 10.0),
];
/// Дефолт для костей вне таблицы.
const DEFAULT_LIMITS_DEG: (f32, f32) = (45.0, 20.0);

/// (swing-конус, twist-диапазон) в радианах для кости по имени.
fn limits_for_bone(name: &str) -> (Option<f32>, Option<(f32, f32)>) {
    let lower = name.to_lowercase();
    let (swing, twist) = BONE_LIMITS_DEG
        .iter()
        .find(|(key, _, _)| lower.contains(key))
        .map(|(_, s, t)| (*s, *t))
        .unwrap_or(DEFAULT_LIMITS_DEG);
    let t = twist.to_radians();
    (Some(swing.to_radians()), Some((-t, t)))
}

/// База виртуальных id тел куклы: ASCII «RGDL» в старших 32 битах —
/// коллизий со случайными uid сущностей (asset_ids::new_uid) практически
/// нет, а совпадения с id соседних нод отсекаются сдвигом node_id.
const RAGDOLL_ID_BASE: u64 = 0x5247_444C_0000_0000;

/// Виртуальный id тела кости.
pub(crate) fn bone_body_id(node_id: u64, joint: usize) -> u64 {
    RAGDOLL_ID_BASE | ((node_id & 0xFFFF_FFFF) << 16) | (joint as u64 & 0xFFFF)
}

/// Живая кукла одной скин-ноды.
pub(crate) struct Ragdoll {
    /// id ноды-владельца (для логов и внешней активации по id).
    pub node_id: u64,
    /// joint → тело (None — кость без тела, едет с родителем).
    body_of: Vec<Option<u64>>,
    /// joint → масса тела (для восстановления при активации).
    body_mass: Vec<f32>,
    /// joint → константный перенос «поза тела → поза кости» (бинд).
    body_to_bone: Vec<Mat4>,
    /// joint → биндовая поза кости (в локале ноды; для безтельных
    /// костей компонуется поверх новой позы родителя).
    bone_bind_local: Vec<Mat4>,
    /// Родитель кости (−1 у корня) — топологический порядок скелета.
    pub(crate) parents: Vec<i32>,
    /// Актуальная локальная поза костей (пишется в палитру из extract).
    pub pose: Vec<LocalTransform>,
    /// Кукла переведена в dynamic (иначе тела kinematic ждут в бинде).
    pub active: bool,
    /// Вес подмены аним-позы физ-позой (0..1; при активации растёт
    /// до 1 за BLEND_IN_SEC — blended-переход анимация→кукла).
    pub blend: f32,
    /// Per-joint physics influence. Zero-weight joints stay kinematic and
    /// follow animation; child dynamic bodies remain jointed to them.
    pub weights: Vec<f32>,
    /// True while the frozen physics pose fades back to animation.
    pub recovering: bool,
    /// The weights at the moment recovery began.
    pub recovery_weights: Vec<f32>,
    pub recovery_elapsed: f32,
    /// Preserve the visible mixed pose if ragdoll stops during blend-in.
    pub recovery_start_blend: f32,
    /// Stable semantic names used by partial-body control.
    pub names: Vec<String>,
    /// Мировые позы костей аниматора прошлого кадра (time_s) — перенос
    /// импульса при активации: скорость кости = (now − prev)/dt. Пишется
    /// каждый кадр Play (update), пока жива кукла.
    pub prev_bone_worlds: Option<(Vec<Mat4>, f32)>,
}

/// Full physical state of an authored ragdoll while its region is dormant.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct RegionalRagdollState {
    pub entity: u64,
    names: Vec<String>,
    active: bool,
    blend: f32,
    weights: Vec<f32>,
    recovering: bool,
    recovery_weights: Vec<f32>,
    recovery_elapsed: f32,
    recovery_start_blend: f32,
    pose: Vec<RegionalBonePose>,
    bodies: Vec<RegionalBoneBody>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct RegionalBonePose {
    t: [f32; 3],
    r: [f32; 4],
    s: [f32; 3],
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct RegionalBoneBody {
    joint: usize,
    pose: [f32; 16],
    linear: [f32; 3],
    angular: [f32; 3],
}
impl RegionalRagdollState {
    pub(crate) fn valid(&self) -> bool {
        let n = self.names.len();
        let mut joints = std::collections::BTreeSet::new();
        self.entity != 0
            && self.pose.len() == n
            && self.weights.len() == n
            && self.recovery_weights.len() == n
            && [self.blend, self.recovery_start_blend]
                .iter()
                .chain(&self.weights)
                .chain(&self.recovery_weights)
                .all(|x| x.is_finite() && (0. ..=1.).contains(x))
            && self.recovery_elapsed.is_finite()
            && self.recovery_elapsed >= 0.
            && self.pose.iter().all(|p| {
                p.t.iter().chain(&p.r).chain(&p.s).all(|x| x.is_finite())
                    && (Quat::from_array(p.r).length_squared() - 1.).abs() < 1e-3
            })
            && self.bodies.iter().all(|b| {
                b.joint < n
                    && joints.insert(b.joint)
                    && b.pose
                        .iter()
                        .chain(&b.linear)
                        .chain(&b.angular)
                        .all(|x| x.is_finite())
            })
    }
}
impl Ragdoll {
    pub(crate) fn capture_regional(
        &self,
        phys: &ReplayWorld,
        visible_pose: &[LocalTransform],
    ) -> Option<RegionalRagdollState> {
        let mut bodies = Vec::new();
        for (joint, id) in self.body_of.iter().enumerate() {
            let Some(id) = id else { continue };
            let pose = phys.body_transform(*id)?;
            let (linear, angular) = phys.body_velocities(*id)?;
            bodies.push(RegionalBoneBody {
                joint,
                pose: pose.to_cols_array(),
                linear: linear.to_array(),
                angular: angular.to_array(),
            });
        }
        let state = RegionalRagdollState {
            entity: self.node_id,
            names: self.names.clone(),
            active: self.active,
            blend: self.blend,
            weights: self.weights.clone(),
            recovering: self.recovering,
            recovery_weights: self.recovery_weights.clone(),
            recovery_elapsed: self.recovery_elapsed,
            recovery_start_blend: self.recovery_start_blend,
            pose: visible_pose
                .iter()
                .map(|p| RegionalBonePose {
                    t: p.t.to_array(),
                    r: p.r.to_array(),
                    s: p.s.to_array(),
                })
                .collect(),
            bodies,
        };
        state.valid().then_some(state)
    }
    pub(crate) fn restore_regional(
        &mut self,
        phys: &mut ReplayWorld,
        state: &RegionalRagdollState,
    ) -> bool {
        if !state.valid()
            || state.entity != self.node_id
            || state.names != self.names
            || state.bodies.len() != self.num_bodies()
        {
            return false;
        }
        if state
            .bodies
            .iter()
            .any(|b| self.body_of[b.joint].is_none_or(|id| phys.body_kind(id).is_none()))
        {
            return false;
        }
        for b in &state.bodies {
            let id = self.body_of[b.joint].unwrap();
            let dynamic = state.active && state.weights[b.joint] > 1e-4;
            let kind = if dynamic {
                BodyKind::Dynamic
            } else {
                BodyKind::Kinematic
            };
            if !phys.set_body_kind(id, kind, if dynamic { self.body_mass[b.joint] } else { 0. })
                || !phys.teleport_body(id, Mat4::from_cols_array(&b.pose))
                || !phys.set_body_velocities(
                    id,
                    Vec3::from_array(b.linear),
                    Vec3::from_array(b.angular),
                )
            {
                return false;
            }
        }
        self.active = state.active;
        self.blend = state.blend;
        self.weights.clone_from(&state.weights);
        self.recovering = state.recovering;
        self.recovery_weights.clone_from(&state.recovery_weights);
        self.recovery_elapsed = state.recovery_elapsed;
        self.recovery_start_blend = state.recovery_start_blend;
        self.pose = state
            .pose
            .iter()
            .map(|p| LocalTransform {
                t: Vec3::from_array(p.t),
                r: Quat::from_array(p.r),
                s: Vec3::from_array(p.s),
            })
            .collect();
        self.prev_bone_worlds = None;
        true
    }

    /// Drop every physical bone, including its joints, before the owning entity disappears.
    pub(crate) fn remove_bodies(&self, physics: &mut ReplayWorld) {
        for id in self.body_of.iter().flatten() {
            physics.remove_body(*id);
        }
    }

    /// Число физических тел куклы.
    pub fn num_bodies(&self) -> usize {
        self.body_of.iter().filter(|b| b.is_some()).count()
    }

    /// id ноды (для World::set_ragdoll_active).
    pub fn node_id(&self) -> u64 {
        self.node_id
    }
}

/// Мировая бинд-поза костей: локальная бинд-поза скелета, компонованная
/// трансформом ноды (кости скелета — в локале меша).
fn bone_bind_worlds(node_world: Mat4, skeleton: &Skeleton) -> Vec<Mat4> {
    skeleton
        .model_pose(&skeleton.rest_local)
        .iter()
        .map(|m| node_world * m)
        .collect()
}

/// Построение куклы: тела костей (kinematic, бинд) + spherical-джойнты
/// к родительским костям. Возвращает runtime-запись; тела добавлены в phys.
pub(crate) fn build(
    node_id: u64,
    node_world: Mat4,
    skeleton: &Skeleton,
    phys: &mut ReplayWorld,
) -> Ragdoll {
    let n = skeleton.num_joints();
    let bind = bone_bind_worlds(node_world, skeleton);
    // Средняя длина «по уровню» для листьев: среднее расстояние
    // родитель→ребёнок по всем костям с детьми.
    let mut sum_len = 0.0f32;
    let mut count_len = 0usize;
    for (i, &p) in skeleton.parents.iter().enumerate() {
        if p >= 0 {
            sum_len += (pos(bind[i]) - pos(bind[p as usize])).length();
            count_len += 1;
        }
    }
    let avg_len = if count_len > 0 {
        sum_len / count_len as f32
    } else {
        0.1
    };
    let mut body_of = vec![None; n];
    let mut body_mass = vec![0.0f32; n];
    let mut body_to_bone = vec![Mat4::IDENTITY; n];
    let mut body_worlds = vec![Mat4::IDENTITY; n];
    for j in 0..n {
        let head = pos(bind[j]);
        // Хвост: среднее позиций детей; у листа — продолжение
        // направления «родитель → кость» на среднюю длину.
        let children: Vec<usize> = (0..n)
            .filter(|&i| skeleton.parents[i] == j as i32)
            .collect();
        let tail = if !children.is_empty() {
            let sum: Vec3 = children.iter().map(|&c| pos(bind[c])).sum();
            sum / children.len() as f32
        } else {
            let dir = if skeleton.parents[j] >= 0 {
                let ph = pos(bind[skeleton.parents[j] as usize]);
                (head - ph).normalize_or_zero()
            } else {
                Vec3::Y
            };
            head + dir * avg_len
        };
        let axis_vec = tail - head;
        let len = axis_vec.length();
        if len < MIN_BONE_LEN {
            continue; // мелкая кость — без тела
        }
        let dir = axis_vec / len;
        let radius = (len * RADIUS_FRAC).clamp(RADIUS_MIN, RADIUS_MAX);
        let half_height = (len * 0.5 - radius).max(0.0);
        let center = (head + tail) * 0.5;
        let rot = Quat::from_rotation_arc(Vec3::Y, dir);
        let body_world = Mat4::from_rotation_translation(rot, center);
        // Масса: объём капсулы × плотность человека, в клампе.
        let volume =
            std::f32::consts::PI * radius * radius * (2.0 * half_height + 4.0 * radius / 3.0);
        let mass = (volume * DENSITY_HUMAN).clamp(MASS_MIN, MASS_MAX);
        let params = BodyParams {
            kind: BodyKind::Kinematic,
            collider: ColliderKind::Capsule,
            mass,
            friction: Some(0.8),
            restitution: None,
            // Авторский размер капсулы: x — радиус, y — полувысота
            // (конвенция derived_size).
            size: Some([radius, half_height, 0.0]),
            collision_layer: 0,
            sensor: false,

            ..Default::default()
        };
        let id = bone_body_id(node_id, j);
        phys.add_body(id, &params, body_world);
        body_of[j] = Some(id);
        body_mass[j] = mass;
        body_worlds[j] = body_world;
        body_to_bone[j] = body_world.inverse() * bind[j];
    }
    // Джойнты: кость → БЛИЖАЙШИЙ ПРЕДОК С ТЕЛОМ (промежуточные мелкие
    // кости без тела пропускаем — иначе кластер с телами «отрывался» бы
    // от куклы без единого джойнта). SwingTwist в позиции сустава =
    // head кости (мир): twist вокруг оси кости, swing-конус от
    // бинд-позы — лимиты по таблице категорий.
    for j in 0..n {
        let Some(body) = body_of[j] else {
            continue;
        };
        let mut p = skeleton.parents[j];
        while p >= 0 && body_of[p as usize].is_none() {
            p = skeleton.parents[p as usize];
        }
        if p < 0 {
            continue; // корневая кость куклы — свободна
        }
        let p = p as usize;
        let parent_body = body_of[p].expect("остановились на теле");
        let joint_at = pos(bind[j]);
        let anchor_in_body = (body_worlds[j].inverse() * joint_at.extend(1.0)).truncate();
        let anchor_in_parent = (body_worlds[p].inverse() * joint_at.extend(1.0)).truncate();
        // Ось twist — направление кости parent→child (мир) в локале
        // тела-родителя (дегенерат — по оси Y родителя).
        let parent_rot = body_worlds[p].to_scale_rotation_translation().1;
        let bone_dir = (pos(bind[j]) - pos(bind[p])).normalize_or_zero();
        let axis = if bone_dir.length_squared() > 1e-8 {
            (parent_rot.inverse() * bone_dir).normalize()
        } else {
            Vec3::Y
        };
        let (swing, twist) = limits_for_bone(&skeleton.names[j]);
        phys.add_joint(
            parent_body,
            body,
            JointKind::SwingTwist { axis, swing, twist },
            anchor_in_parent,
            anchor_in_body,
        );
    }
    Ragdoll {
        node_id,
        body_of,
        body_mass,
        body_to_bone,
        bone_bind_local: skeleton
            .rest_local
            .iter()
            .map(|lt| Mat4::from_scale_rotation_translation(lt.s, lt.r, lt.t))
            .collect(),
        parents: skeleton.parents.clone(),
        pose: skeleton.rest_local.clone(),
        active: false,
        blend: 0.0,
        weights: vec![0.0; n],
        recovering: false,
        recovery_weights: vec![0.0; n],
        recovery_elapsed: 0.0,
        recovery_start_blend: 0.0,
        names: skeleton.names.clone(),
        prev_bone_worlds: None,
    }
}

/// Перевод всех тел куклы в dynamic (активация). Возвращает число тел.
/// Бленд сброшен — переход анимация→кукла начинается с чистого листа.
pub(crate) fn activate(rd: &mut Ragdoll, phys: &mut ReplayWorld) -> usize {
    let mut n = 0;
    for (j, &body) in rd.body_of.iter().enumerate() {
        if let Some(id) = body {
            if phys.set_body_kind(id, BodyKind::Dynamic, rd.body_mass[j]) {
                n += 1;
            }
        }
    }
    rd.active = n > 0;
    rd.blend = 0.0;
    rd.recovering = false;
    rd.recovery_elapsed = 0.0;
    rd.weights.fill(1.0);
    n
}

/// Перевод всех тел куклы обратно в kinematic (деактивация): тела
/// замирают в текущей позе, гравитация/контакты на них не действуют.
/// Позы костей снова берутся из аниматора — World вместе с деактивацией
/// удаляет запись `ragdoll_poses` (extract подменяет позу, пока запись
/// жива). Возвращает число тел.
pub(crate) fn deactivate(rd: &mut Ragdoll, phys: &mut ReplayWorld) -> usize {
    let mut n = 0;
    for &body in rd.body_of.iter() {
        if let Some(id) = body {
            if phys.set_body_kind(id, BodyKind::Kinematic, 0.0) {
                n += 1;
            }
        }
    }
    rd.active = false;
    rd.recovering = n > 0 && rd.weights.iter().any(|&w| w > 0.0);
    rd.recovery_weights.clone_from(&rd.weights);
    rd.recovery_elapsed = 0.0;
    rd.recovery_start_blend = rd.blend;
    rd.blend = if rd.recovering {
        rd.recovery_start_blend
    } else {
        0.0
    };
    n
}

/// Partial ragdoll activation. A body with zero influence is driven by
/// the animation every physics step, not left at its bind pose.
pub(crate) fn set_joint_weight(
    rd: &mut Ragdoll,
    phys: &mut ReplayWorld,
    joint: usize,
    value: f32,
    bone_world_anim: Option<&[Mat4]>,
) -> bool {
    if joint >= rd.weights.len() || rd.body_of[joint].is_none() || !value.is_finite() {
        return false;
    }
    let weight = value.clamp(0.0, 1.0);
    let previously_active = rd.active;
    let previous_weights = rd.weights.clone();
    let was = rd.weights[joint] > 1e-4;
    let now = weight > 1e-4;
    if let Some(id) = rd.body_of[joint] {
        if was != now {
            if now {
                if let Some(bones) = bone_world_anim {
                    if let Some(&pose) = bones.get(joint) {
                        phys.teleport_body(id, pose * rd.body_to_bone[joint].inverse());
                    }
                }
                phys.set_body_kind(id, BodyKind::Dynamic, rd.body_mass[joint]);
            } else {
                phys.set_body_kind(id, BodyKind::Kinematic, 0.0);
            }
        }
    }
    rd.weights[joint] = weight;
    rd.active = rd.weights.iter().any(|&w| w > 1e-4);
    if rd.active {
        if !previously_active {
            rd.blend = 0.0;
        }
        rd.recovering = false;
        rd.recovery_elapsed = 0.0;
    } else if previously_active {
        rd.recovery_weights = previous_weights;
        rd.recovering = true;
        rd.recovery_elapsed = 0.0;
        rd.recovery_start_blend = rd.blend;
    }
    true
}

/// Move kinematic bones to the animated pose before the physics solver.
/// This keeps partially simulated chains attached to a moving character.
pub(crate) fn follow_animation(rd: &Ragdoll, bone_world_anim: &[Mat4], phys: &mut ReplayWorld) {
    for (j, &body) in rd.body_of.iter().enumerate() {
        let (Some(id), Some(&bone)) = (body, bone_world_anim.get(j)) else {
            continue;
        };
        if !rd.active || rd.weights[j] <= 1e-4 {
            phys.set_kinematic_pose(id, bone * rd.body_to_bone[j].inverse());
        }
    }
}

/// Keep the physics result for the full recovery interval. A smoothstep
/// weight prevents the sudden pose snap of the former immediate deactivation.
pub(crate) fn advance_recovery(rd: &mut Ragdoll, dt: f32) -> bool {
    if !rd.recovering {
        return false;
    }
    rd.recovery_elapsed += dt.max(0.0);
    let t = (rd.recovery_elapsed / RECOVERY_SEC).clamp(0.0, 1.0);
    let eased = t * t * (3.0 - 2.0 * t);
    rd.blend = rd.recovery_start_blend * (1.0 - eased);
    if t >= 1.0 {
        rd.recovering = false;
        rd.blend = 0.0;
        rd.weights.fill(0.0);
        return true;
    }
    false
}

/// Effective visual influence of the root bone; root motion is suppressed
/// only for the physically controlled share of the character.
pub(crate) fn root_motion_scale(rd: &Ragdoll) -> f32 {
    if !rd.active && !rd.recovering {
        return 1.0;
    }
    let weights = if rd.recovering {
        &rd.recovery_weights
    } else {
        &rd.weights
    };
    1.0 - (weights.first().copied().unwrap_or(0.0) * rd.blend).clamp(0.0, 1.0)
}

/// Blend each bone independently (including attached unbodied bones).
pub(crate) fn blend_pose_weighted(
    anim: &mut [LocalTransform],
    phys: &[LocalTransform],
    blend: f32,
    joint_weights: &[f32],
) {
    for ((a, p), weight) in anim.iter_mut().zip(phys).zip(joint_weights) {
        let amount = (blend * *weight).clamp(0.0, 1.0);
        if amount >= 1.0 {
            *a = *p;
        } else if amount > 0.0 {
            a.t = a.t.lerp(p.t, amount);
            a.r = a.r.slerp(p.r, amount);
            a.s = a.s.lerp(p.s, amount);
        }
    }
}

/// Взвешенная подмена анимационной позы физ-позой (blended-переход
/// при активации): при w=0 анимация как есть, при w=1 — чистая физика.
/// Вес наращивается в play_physics_step от 0 до 1 за BLEND_IN_SEC.
pub(crate) fn blend_pose(anim: &mut [LocalTransform], phys: &[LocalTransform], w: f32) {
    for (a, p) in anim.iter_mut().zip(phys.iter()) {
        if w >= 1.0 {
            *a = *p;
        } else if w > 0.0 {
            a.t = a.t.lerp(p.t, w);
            a.r = a.r.slerp(p.r, w);
            a.s = a.s.lerp(p.s, w);
        }
    }
}

/// Position of the simulated root joint in world space. Used to move
/// the animation actor to the fallen body before transitioning to get-up.
pub(crate) fn simulated_root_position(rd: &Ragdoll, phys: &ReplayWorld) -> Option<(usize, Vec3)> {
    let root = rd.parents.iter().position(|parent| *parent < 0)?;
    let body = rd.body_of.get(root).copied().flatten()?;
    let pose = phys.body_transform(body)? * rd.body_to_bone[root];
    Some((root, pos(pose)))
}

/// Pose-match при активации: телепорт тел куклы из бинд-позы в текущую
/// анимационную позу костей (тела kinematic — ждут в бинде с start_play,
/// иначе переход шёл бы из анимации в бинд, «выпрямление»). Вызывать ДО
/// activate. `bone_world_anim` — мировые матрицы костей из позы аниматора
/// (node_world × model_pose). Возвращает число тел.
pub(crate) fn match_pose(
    rd: &mut Ragdoll,
    bone_world_anim: &[Mat4],
    phys: &mut ReplayWorld,
) -> usize {
    let mut n = 0;
    for (j, &body) in rd.body_of.iter().enumerate() {
        let (Some(id), Some(&bw)) = (body, bone_world_anim.get(j)) else {
            continue;
        };
        // Инвариант sync_from_physics: bone_world = body_world × body_to_bone
        // → body_world = bone_world × body_to_bone⁻¹.
        if phys.teleport_body(id, bw * rd.body_to_bone[j].inverse()) {
            n += 1;
        }
    }
    n
}

/// Перенос импульса при активации (после activate — тела dynamic):
/// линейная скорость тела — скорость его центра (дельта мира тела / dt),
/// угловая — из дельты вращения кости. Малый угол за кадр → ω ≈ 2·xyz(Δq)·
/// sign(w)/dt (устойчивая форма, без acos/axis). Снимок prev одноразовый
/// (take). Возвращает число тел.
pub(crate) fn transfer_impulse(
    rd: &mut Ragdoll,
    bone_world_now: &[Mat4],
    now_time: f32,
    phys: &mut ReplayWorld,
) -> usize {
    let Some((prev, prev_time)) = rd.prev_bone_worlds.take() else {
        return 0;
    };
    let dt = now_time - prev_time;
    if dt <= 1e-5 {
        return 0;
    }
    let mut n = 0;
    for (j, &body) in rd.body_of.iter().enumerate() {
        let (Some(id), Some(&now), Some(&was)) = (body, bone_world_now.get(j), prev.get(j)) else {
            continue;
        };
        // Центр тела = поза кости × константный перенос (см. sync_from_physics).
        let lin = (pos(now * rd.body_to_bone[j]) - pos(was * rd.body_to_bone[j])) / dt;
        let (_, r_now, _) = now.to_scale_rotation_translation();
        let (_, r_was, _) = was.to_scale_rotation_translation();
        let dq = (r_now * r_was.inverse()).normalize();
        let dq = if dq.w < 0.0 { -dq } else { dq };
        let ang = dq.xyz() * (2.0 / dt);
        if phys.set_body_velocities(id, lin, ang) {
            n += 1;
        }
    }
    n
}

/// Синк поз костей из тел: для тел — мир тела × константный перенос;
/// для безтельных костей — rest-поза компонуется поверх нового мира
/// родителя. Корневая кость компонуется поверх мирового трансформа
/// ноды. Результат — локальные позы (для палитры скиннинга).
pub(crate) fn sync_from_physics(rd: &mut Ragdoll, phys: &PhysicsWorld, node_world: Mat4) {
    let n = rd.body_of.len();
    let mut bone_world = vec![Mat4::IDENTITY; n];
    for j in 0..n {
        let parent_world = match rd.parents[j] {
            p if p >= 0 => bone_world[p as usize],
            _ => node_world,
        };
        let world = if let Some(id) = rd.body_of[j] {
            match phys.body_transform(id) {
                Some(bw) => bw * rd.body_to_bone[j],
                None => parent_world * rd.bone_bind_local[j],
            }
        } else {
            parent_world * rd.bone_bind_local[j]
        };
        bone_world[j] = world;
        let local_mat = parent_world.inverse() * world;
        let (s, r, t) = local_mat.to_scale_rotation_translation();
        rd.pose[j] = LocalTransform { t, r, s };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_skeleton() -> Skeleton {
        // Цепочка из 3 костей по Y: root (0,0,0) → a (0,0.3,0) → b (0,0.6,0).
        Skeleton {
            name: "t".into(),
            parents: vec![-1, 0, 1],
            names: vec!["root".into(), "a".into(), "b".into()],
            rest_local: vec![
                LocalTransform {
                    t: Vec3::ZERO,
                    r: Quat::IDENTITY,
                    s: Vec3::ONE,
                },
                LocalTransform {
                    t: Vec3::new(0.0, 0.3, 0.0),
                    r: Quat::IDENTITY,
                    s: Vec3::ONE,
                },
                LocalTransform {
                    t: Vec3::new(0.0, 0.3, 0.0),
                    r: Quat::IDENTITY,
                    s: Vec3::ONE,
                },
            ],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        }
    }

    #[test]
    fn alife_ragdoll_residency_round_trip_keeps_partial_motion() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0., -9.81, 0.));
        let mut rd = build(7, Mat4::IDENTITY, &skel, &mut phys);
        assert!(set_joint_weight(&mut rd, &mut phys, 1, 0.7, None));
        rd.blend = 0.4;
        let id = bone_body_id(7, 1);
        assert!(phys.set_body_velocities(id, Vec3::X, Vec3::Z));
        let before = phys.body_transform(id).unwrap();
        let saved = rd.capture_regional(&phys, &rd.pose).unwrap();
        let yaml = serde_yaml_ng::to_string(&saved).unwrap();
        let saved: RegionalRagdollState = serde_yaml_ng::from_str(&yaml).unwrap();
        rd.remove_bodies(&mut phys);
        assert_eq!(phys.len(), 0);
        let mut restored = build(7, Mat4::IDENTITY, &skel, &mut phys);
        assert!(restored.restore_regional(&mut phys, &saved));
        assert_eq!(restored.weights, vec![0., 0.7, 0.]);
        assert!(restored.active);
        assert_eq!(restored.blend, 0.4);
        assert_eq!(phys.body_kind(id), Some(BodyKind::Dynamic));
        assert_eq!(
            phys.body_kind(bone_body_id(7, 0)),
            Some(BodyKind::Kinematic)
        );
        assert_eq!(phys.body_velocities(id).unwrap(), (Vec3::X, Vec3::Z));
        assert!((phys.body_transform(id).unwrap().w_axis - before.w_axis).length() < 1e-5);
        assert_eq!(phys.joint_count(), 2);
    }

    #[test]
    fn builds_capsule_chain_with_swing_twist_joints() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let rd = build(7, Mat4::IDENTITY, &skel, &mut phys);
        assert_eq!(rd.num_bodies(), 3, "тело на каждую кость цепочки");
        assert_eq!(
            phys.joint_count(),
            2,
            "swing-twist-джойнт на каждую пару родитель-ребёнок"
        );
        // Массы в клампе разумном.
        for (j, &m) in rd.body_mass.iter().enumerate() {
            if rd.body_of[j].is_some() {
                assert!((MASS_MIN..=MASS_MAX).contains(&m), "mass[{j}]={m}");
            }
        }
        // Ось тела средней кости вдоль кости (мировая Y).
        let mid = phys.body_transform(bone_body_id(7, 1)).expect("тело есть");
        let (_s, rot, pos) = mid.to_scale_rotation_translation();
        let body_y = rot * Vec3::Y;
        assert!(
            body_y.dot(Vec3::Y) > 0.99,
            "ось капсулы вдоль кости: {body_y:?}"
        );
        assert!(
            (pos.y - 0.45).abs() < 1e-3,
            "центр капсулы — середина кости: {pos:?}"
        );
    }

    #[test]
    fn limits_for_bone_categories() {
        use std::f32::consts::PI;
        // Категории: thigh — 60°/±30°, forearm раньше arm (60°/±45°,
        // не плечевые 70°), head — 30°/±25°.
        let (s, t) = limits_for_bone("mixamorig:LeftThigh");
        assert!(
            (s.unwrap() - PI / 3.0).abs() < 1e-4,
            "thigh swing 60°: {s:?}"
        );
        assert!(
            (t.unwrap().1 - PI / 6.0).abs() < 1e-4,
            "thigh twist 30°: {t:?}"
        );
        let (s, t) = limits_for_bone("Bip01 L Forearm");
        assert!(
            (s.unwrap() - 60.0f32.to_radians()).abs() < 1e-4,
            "forearm swing 60° (не arm): {s:?}"
        );
        assert!((t.unwrap().1 - 45.0f32.to_radians()).abs() < 1e-4);
        let (s, t) = limits_for_bone("Head");
        assert!((s.unwrap() - 30.0f32.to_radians()).abs() < 1e-4);
        assert!((t.unwrap().1 - 25.0f32.to_radians()).abs() < 1e-4);
        // Прочие кости — дефолт 45°/±20°.
        let (s, t) = limits_for_bone("корешок_без_категории");
        assert!(
            (s.unwrap() - 45.0f32.to_radians()).abs() < 1e-4,
            "дефолт: {s:?}"
        );
        assert!((t.unwrap().1 - 20.0f32.to_radians()).abs() < 1e-4);
    }

    /// Play-смоук (В2-15): нода с флагом ragdoll в start_play получает
    /// куклу (kinematic, позы = бинд); set_ragdoll_active переводит тела
    /// в dynamic — после тиков костные позы пишутся из физики.
    #[test]
    fn play_builds_and_activates_ragdoll() {
        use crate::asset_ids::AssetRegistry;
        use crate::scene::SceneData;
        let mut world =
            crate::world::World::from_scene_in(&SceneData::demo(), &AssetRegistry::empty());
        let rest = vec![
            LocalTransform::default(),
            LocalTransform {
                t: Vec3::new(0.0, 0.4, 0.0),
                ..Default::default()
            },
        ];
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.instances[0].ragdoll = true;
        world.start_play();
        assert_eq!(world.ragdolls.len(), 1, "кукла построена");
        let node_id = world.instances[0].id;
        let rd = world.ragdolls.values().next().expect("кукла");
        assert_eq!(rd.num_bodies(), 2, "тело на каждую кость");
        assert!(!rd.active, "до активации — kinematic");
        assert!(world.set_ragdoll_active(node_id, true) >= 2, "активация");
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        let pose = world
            .ragdoll_poses
            .values()
            .next()
            .expect("позы пишутся после активации")
            .clone();
        // Падение проверяем по МИРОВОЙ позе кости (локальные позы цепочки
        // падают вместе и остаются ≈ бинду — кукла в воздухе не складывается).
        let models = {
            let rd = world.ragdolls.values().next().expect("кукла");
            let skel_parents = rd.parents.clone();
            let mut models = Vec::new();
            for (i, lt) in pose.iter().enumerate() {
                let m = Mat4::from_scale_rotation_translation(lt.s, lt.r, lt.t);
                models.push(match skel_parents[i] {
                    p if p >= 0 => models[p as usize] * m,
                    _ => m,
                });
            }
            models
        };
        assert!(
            models[1].to_scale_rotation_translation().2.y < 0.2,
            "кончик кости падает: y={}",
            models[1].to_scale_rotation_translation().2.y
        );
        world.stop_play();
        assert!(world.ragdolls.is_empty(), "стоп сносит куклы");
    }

    /// Смок на реальном ассете (В2-15): humantest_A_root.gskel парсится,
    /// кукла строится (десятки костей → тела). Путь — от workspace root
    /// (CARGO_MANIFEST_DIR → ancestors(2)), как у остальных asset-тестов.
    #[test]
    fn humantest_skeleton_builds_ragdoll() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root");
        let path = root.join("assets/meshes/humantest_A_root.gskel");
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!(
                    "смок пропущен: {} не читается ({e}) — untracked-ассет ещё не в дереве",
                    path.display()
                );
                return;
            }
        };
        let (skeleton, _clips) =
            graphon_render::gem::read_skeleton_bytes(&bytes).expect("gskel парсится");
        assert!(
            skeleton.num_joints() >= 10,
            "у персонажа ожидается развитый скелет: {}",
            skeleton.num_joints()
        );
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let rd = build(42, Mat4::IDENTITY, &skeleton, &mut phys);
        assert!(
            rd.num_bodies() >= 10,
            "тела у костей с длиной ≥ MIN_BONE_LEN: {}",
            rd.num_bodies()
        );
        assert!(phys.joint_count() >= rd.num_bodies() - 1);
    }

    #[test]
    fn activation_makes_bodies_fall() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let mut rd = build(7, Mat4::IDENTITY, &skel, &mut phys);
        assert_eq!(activate(&mut rd, &mut phys), 3);
        assert!(rd.active);
        for step in 0..120 {
            let _ = step;
            phys.step(1.0 / 60.0);
        }
        sync_from_physics(&mut rd, &phys, Mat4::IDENTITY);
        // Кукла упала: конечная кость ниже бинда (бинд y=0.6).
        let tip = rd.pose[2].t;
        assert!(
            tip.y < 0.55,
            "после активации кости падают: tip.y={}",
            tip.y
        );
    }

    /// Деактивация (выкл нодой Ragdoll): тела возвращаются в kinematic,
    /// поза куклы замирает (гравитация дальше не тянет).
    #[test]
    fn deactivate_freezes_bodies() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let mut rd = build(7, Mat4::IDENTITY, &skel, &mut phys);
        assert_eq!(activate(&mut rd, &mut phys), 3);
        for _ in 0..30 {
            phys.step(1.0 / 60.0);
        }
        sync_from_physics(&mut rd, &phys, Mat4::IDENTITY);
        let fallen = rd.pose[2].t;
        assert!(fallen.y < 0.55, "падает до деактивации: tip.y={}", fallen.y);
        assert_eq!(deactivate(&mut rd, &mut phys), 3);
        assert!(!rd.active);
        for _ in 0..30 {
            phys.step(1.0 / 60.0);
        }
        sync_from_physics(&mut rd, &phys, Mat4::IDENTITY);
        assert!(
            (rd.pose[2].t - fallen).length() < 1e-4,
            "после деактивации поза замерзла: {:?} vs {:?}",
            rd.pose[2].t,
            fallen
        );
    }

    /// Нода Ragdoll из behavior-графа (активация по событию): цепочка
    /// OnStart → Ragdoll(вкл) → Delay → Ragdoll(выкл). После первого тика
    /// кукла активна и позы пишутся; после созревания Delay — выключена,
    /// запись поз вынесена (позы снова из аниматора).
    #[test]
    fn behavior_node_toggles_ragdoll() {
        use crate::asset_ids::AssetRegistry;
        use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgEdge, BgNodeKind};
        use crate::scene::SceneData;
        let mut world =
            crate::world::World::from_scene_in(&SceneData::demo(), &AssetRegistry::empty());
        // Мини-скелет из двух костей (как в play_builds_and_activates_ragdoll).
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: vec![
                    LocalTransform::default(),
                    LocalTransform {
                        t: Vec3::new(0.0, 0.4, 0.0),
                        ..Default::default()
                    },
                ],
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.instances[0].ragdoll = true;
        // Граф: OnStart → Ragdoll(вкл) → Delay(0.1) → Ragdoll(выкл).
        let mut g = BehaviorGraph::new("кукла по событию");
        g.nodes = vec![
            node_from_kind(BgNodeKind::OnStart, 1, [0.0, 0.0]),
            node_from_kind(BgNodeKind::Ragdoll { active: true }, 2, [160.0, 0.0]),
            node_from_kind(BgNodeKind::Delay { seconds: 0.1 }, 3, [320.0, 0.0]),
            node_from_kind(BgNodeKind::Ragdoll { active: false }, 4, [480.0, 0.0]),
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
        ];
        world.behavior_graphs.insert(9, g);
        world.instances[0].behavior_graph = vec![9];

        world.start_play();
        world.update(1.0 / 60.0);
        assert!(
            world.ragdolls.values().next().expect("кукла").active,
            "OnStart → Ragdoll(вкл): кукла активна"
        );
        assert_eq!(world.ragdoll_poses.len(), 1, "позы пишутся из физики");
        for _ in 0..20 {
            world.update(1.0 / 60.0);
        }
        assert!(
            !world.ragdolls.values().next().expect("кукла").active,
            "Delay созрел → Ragdoll(выкл): кукла выключена"
        );
        assert!(
            world.ragdolls.values().next().expect("кукла").recovering,
            "после Ragdoll должна сохраняться физическая поза на переход"
        );
        for _ in 0..40 {
            world.update(1.0 / 60.0);
        }
        assert!(
            world.ragdoll_poses.is_empty(),
            "после восстановления физическая поза снята"
        );
        world.stop_play();
    }

    /// Blended-переход анимация→кукла: после активации вес blend растёт
    /// от 0 до 1 за BLEND_IN_SEC (поза перетекает, а не скачком); деактивация
    /// вес сбрасывает (повторная активация — снова плавно).
    #[test]
    fn blend_in_progresses_then_locks() {
        use crate::asset_ids::AssetRegistry;
        use crate::scene::SceneData;
        let mut world =
            crate::world::World::from_scene_in(&SceneData::demo(), &AssetRegistry::empty());
        // Мини-скелет из двух костей (как в play_builds_and_activates_ragdoll).
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: vec![
                    LocalTransform::default(),
                    LocalTransform {
                        t: Vec3::new(0.0, 0.4, 0.0),
                        ..Default::default()
                    },
                ],
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.instances[0].ragdoll = true;

        world.start_play();
        let node_id = world.instances[0].id;
        assert!(world.set_ragdoll_active(node_id, true) >= 2, "активация");
        let dt = 1.0 / 60.0;
        world.update(dt);
        let w = world.ragdolls.values().next().expect("кукла").blend;
        assert!(
            w > 0.0 && w < 1.0,
            "первый кадр — переход в разгаре: blend={w}"
        );
        for _ in 0..20 {
            world.update(dt);
        }
        assert_eq!(
            world.ragdolls.values().next().expect("кукла").blend,
            1.0,
            "после BLEND_IN_SEC вес сидит на чистой физике"
        );
        // Deactivation freezes the physical pose then fades it back to
        // animation; there must be no instantaneous snap at t=0.
        assert!(world.set_ragdoll_active(node_id, false) >= 2, "деактивация");
        assert_eq!(world.ragdolls.values().next().expect("кукла").blend, 1.0);
        world.update(dt);
        let fade = world.ragdolls.values().next().expect("кукла").blend;
        assert!(fade > 0.0 && fade < 1.0, "поза ещё плавно возвращается");
        for _ in 0..40 {
            world.update(dt);
        }
        assert_eq!(world.ragdolls.values().next().expect("кукла").blend, 0.0);
        world.stop_play();
    }

    /// Взвешенная подмена позы (blended-переход): w=0 — анимация как есть,
    /// w=0.5 — середина по t/s и slerp по r, w=1 — чистая физ-поза.
    #[test]
    fn blend_pose_weights() {
        let anim = vec![
            LocalTransform {
                t: Vec3::ZERO,
                r: Quat::IDENTITY,
                s: Vec3::ONE,
            },
            LocalTransform {
                t: Vec3::new(0.0, 0.4, 0.0),
                r: Quat::IDENTITY,
                s: Vec3::ONE,
            },
        ];
        let phys = vec![
            LocalTransform {
                t: Vec3::new(1.0, 0.0, 0.0),
                r: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                s: Vec3::splat(2.0),
            },
            LocalTransform {
                t: Vec3::new(0.0, 1.0, 0.0),
                r: Quat::IDENTITY,
                s: Vec3::splat(0.5),
            },
        ];
        // w=0: анимация не тронута.
        let mut m = anim.clone();
        blend_pose(&mut m, &phys, 0.0);
        assert_eq!(m, anim);
        // w=1: чистая физика.
        let mut m = anim.clone();
        blend_pose(&mut m, &phys, 1.0);
        assert_eq!(m, phys);
        // w=0.5: середина по t/s; кость 0 поворачивается на 45°.
        let mut m = anim.clone();
        blend_pose(&mut m, &phys, 0.5);
        assert!((m[0].t.x - 0.5).abs() < 1e-6, "t: {:?}", m[0].t);
        assert!((m[1].s.x - 0.75).abs() < 1e-6, "s: {:?}", m[1].s);
        // to_euler(YXZ) возвращает (yaw, pitch, roll): yaw — .0.
        let yaw = m[0].r.to_euler(glam::EulerRot::YXZ).0;
        assert!(
            (yaw - std::f32::consts::FRAC_PI_4).abs() < 1e-5,
            "slerp 0→90° даёт 45°: {yaw}"
        );
    }

    /// Pose-match при активации: тела телепортируются из бинда в заданную
    /// анимационную позу костей (иначе кукла «выпрямлялась» бы в бинд).
    #[test]
    fn match_pose_teleports_bodies_to_anim() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let mut rd = build(7, Mat4::IDENTITY, &skel, &mut phys);
        // До: центр капсулы средней кости — середина бинд-кости (0, 0.45, 0).
        let before = phys
            .body_transform(bone_body_id(7, 1))
            .expect("тело есть")
            .to_scale_rotation_translation()
            .2;
        assert!((before.x - 0.0).abs() < 1e-4, "бинд: {before:?}");
        // Аним-поза: средняя кость сдвинута на +X на 1.0 (дети едут с ней).
        let mut local = skel.rest_local.clone();
        local[1].t.x = 1.0;
        let worlds = skel.model_pose(&local);
        assert_eq!(match_pose(&mut rd, &worlds, &mut phys), 3, "все тела");
        // После: капсула средней кости — посередине сдвинутой кости.
        let after = phys
            .body_transform(bone_body_id(7, 1))
            .expect("тело есть")
            .to_scale_rotation_translation()
            .2;
        assert!(
            (after - Vec3::new(1.0, 0.45, 0.0)).length() < 1e-4,
            "тело в аним-позе: {after:?}"
        );
    }

    /// Перенос импульса при активации: тела получают скорости костей —
    /// линейную (дельта центра тела / dt) и угловую (дельта вращения кости).
    #[test]
    fn transfer_impulse_gives_bone_velocities() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let mut rd = build(7, Mat4::IDENTITY, &skel, &mut phys);
        // За dt = 1/60 кость сдвинулась на 2/60 м (скорость 2 м/с по X)
        // и повернулась вокруг Y на 3/60 рад (угловая 3 рад/с).
        let dt = 1.0 / 60.0;
        let mut local_now = skel.rest_local.clone();
        local_now[1].t.x = 2.0 * dt;
        local_now[1].r = Quat::from_rotation_y(3.0 * dt);
        let prev = skel.model_pose(&skel.rest_local);
        let now = skel.model_pose(&local_now);
        rd.prev_bone_worlds = Some((prev, 0.0));
        assert_eq!(
            transfer_impulse(&mut rd, &now, dt, &mut phys),
            3,
            "все тела"
        );
        let (lin, ang) = phys.body_velocities(bone_body_id(7, 1)).expect("скорость");
        assert!((lin.x - 2.0).abs() < 1e-2, "линейная: {lin:?}");
        assert!(
            (lin.y - 0.0).abs() < 1e-2 && (lin.z - 0.0).abs() < 1e-2,
            "поперёк кости скорости нет: {lin:?}"
        );
        assert!(
            (ang.y - 3.0).abs() < 1e-2,
            "угловая вокруг Y кости: {ang:?}"
        );
        // Снимок одноразовый: повторный вызов ничего не переносит.
        assert_eq!(transfer_impulse(&mut rd, &now, dt, &mut phys), 0);
    }
    #[test]
    fn partial_ragdoll_controls_bone_weights_and_root_motion_independently() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
        let mut rd = build(92, Mat4::IDENTITY, &skel, &mut phys);
        let worlds = bone_bind_worlds(Mat4::IDENTITY, &skel);
        assert!(set_joint_weight(&mut rd, &mut phys, 2, 0.8, Some(&worlds)));
        assert!(rd.active);
        rd.blend = 1.0;
        assert_eq!(rd.weights, vec![0.0, 0.0, 0.8]);
        assert_eq!(
            root_motion_scale(&rd),
            1.0,
            "upper-body physics must preserve locomotion"
        );
        assert!(set_joint_weight(&mut rd, &mut phys, 0, 1.0, Some(&worlds)));
        assert_eq!(
            root_motion_scale(&rd),
            0.0,
            "simulated root owns actor movement"
        );
        assert!(set_joint_weight(&mut rd, &mut phys, 0, 0.0, Some(&worlds)));
        assert_eq!(root_motion_scale(&rd), 1.0);
        assert!(set_joint_weight(&mut rd, &mut phys, 2, 0.0, Some(&worlds)));
        assert!(!rd.active);
        assert!(rd.recovering);
        assert_eq!(rd.recovery_weights[2], 0.8);
        assert!(advance_recovery(&mut rd, RECOVERY_SEC * 0.5) == false);
        assert!(rd.blend > 0.0 && rd.blend < 1.0);
        assert!(advance_recovery(&mut rd, RECOVERY_SEC));
        assert_eq!(rd.blend, 0.0);
        assert!(!rd.recovering);
    }

    #[test]
    fn per_joint_blending_leaves_uncontrolled_bones_animated() {
        let mut animated = vec![
            LocalTransform {
                t: Vec3::ZERO,
                ..Default::default()
            },
            LocalTransform {
                t: Vec3::Y,
                ..Default::default()
            },
            LocalTransform {
                t: Vec3::Y * 2.0,
                ..Default::default()
            },
        ];
        let physics = vec![
            LocalTransform {
                t: Vec3::X,
                ..Default::default()
            },
            LocalTransform {
                t: Vec3::X,
                ..Default::default()
            },
            LocalTransform {
                t: Vec3::X,
                ..Default::default()
            },
        ];
        blend_pose_weighted(&mut animated, &physics, 1.0, &[0.0, 0.5, 1.0]);
        assert_eq!(animated[0].t, Vec3::ZERO);
        assert_eq!(animated[1].t, (Vec3::Y + Vec3::X) * 0.5);
        assert_eq!(animated[2].t, Vec3::X);
    }

    #[test]
    fn recovery_envelope_monotonically_releases_pose() {
        let skel = test_skeleton();
        let mut phys = ReplayWorld::new(Vec3::ZERO);
        let mut rd = build(91, Mat4::IDENTITY, &skel, &mut phys);
        assert!(activate(&mut rd, &mut phys) > 0);
        // Simulate the completed blend-in before validating full-weight recovery.
        rd.blend = 1.0;
        assert!(deactivate(&mut rd, &mut phys) > 0);
        assert_eq!(rd.blend, 1.0);
        let mut prev = rd.blend;
        for _ in 0..40 {
            advance_recovery(&mut rd, 1.0 / 60.0);
            assert!(rd.blend <= prev + 1e-6);
            prev = rd.blend;
        }
        assert_eq!(rd.blend, 0.0);
        assert!(!rd.recovering);
    }

    #[test]
    fn world_partial_ragdoll_api_controls_named_subtrees() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let skel = test_skeleton();
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(skel),
            clips: std::sync::Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let mesh = std::sync::Arc::make_mut(&mut world.meshes).push_skinned(
            "partial-rig".into(),
            graphon_render::mesh::cube(),
            skin,
        );
        world.instances[0].instance.mesh = mesh;
        world.instances[0].ragdoll = true;
        world.start_play();
        let actor = world.instances[0].id;
        assert!(world.set_ragdoll_bone_weight(actor, "b", 0.6));
        assert_eq!(world.ragdoll_bone_weight(actor, "b"), Some(0.6));
        assert_eq!(world.ragdoll_bone_weight(actor, "root"), Some(0.0));
        assert_eq!(world.set_ragdoll_subtree_weight(actor, "a", 1.0), 2);
        assert_eq!(world.ragdoll_bone_weight(actor, "a"), Some(1.0));
        assert_eq!(world.ragdoll_bone_weight(actor, "b"), Some(1.0));
        assert_eq!(world.ragdoll_bone_weight(actor, "root"), Some(0.0));
        for _ in 0..5 {
            world.update(1.0 / 60.0);
        }
        assert_eq!(world.set_ragdoll_subtree_weight(actor, "a", 0.0), 2);
        assert!(world.ragdolls.get(&0).unwrap().recovering);
        world.stop_play();
    }
}
