//! Поз-модификаторы (этапы 32a–32b): процедурный пост-пасс поверх бленда
//! слоёв.
//!
//! Аналог PoseModifier CryAnimation (PoseBlenderAim/Look, LimbIk, FeetLock):
//! применяется в [`crate::anim::LayeredAnimator::evaluate`] ПОСЛЕ слияния
//! слоёв и ДО палитры скиннинга. Отличие от CryEngine — осознанное: aim/look
//! не авторские позы-ассеты, а процедурный доворот цепочки джойнтов к цели
//! (как IKAim в ozz) с фейдами и лимитом угловой скорости — аналог
//! `IAnimationPoseBlenderDir` (SetFadeInSpeed / SetPolarCoordinatesMaxRadiansPerSecond).
//!
//! Aim/Look (32a): полный свинг Q (кратчайшая дуга от текущего направления
//! «взгляда» последнего джойнта к цели) делится поровну между n джойнтами
//! цепочки — `slerp(I, Q, 1/n)` даёт точную долю дуги (кватернионная степень
//! на той же геодезической). Инъекция мирового дельта-поворота в джойнт:
//! `local = P⁻¹ · dq · P · local` (P — мировой поворот родителя). Цепочка
//! обрабатывается от базы к концу с обновлением мировых поворотов — потомки
//! (в том числе вне цепочки) наследуют доворот.
//!
//! TwoBoneIk (32b): аналитический IK двух костей (Дж. Лоуренс) — кламп
//! дистанции до достижимой, положение колена по теореме косинусов + полюс
//! (точка, к которой выгибается сустав; None — текущее положение, плоскость
//! изгиба не меняется). Коррекция — те же инъекции мировых дельта-поворотов.
//!
//! FeetLock (32b): окна опоры — ГОТОВЫЕ события клипа [t..t_end] из sidecar
//! (событие «шаг» = фаза контакта). В начале контакта стопа пинится к миру
//! (X/Z — как стоит, Y — пол под ней от CPU-рейкаста по TriBvh, который
//! подаёт мир), до конца окна нога дожимается two-bone IK к пину. MVP: одна
//! опора на ногу, наклоны пола не учитываются.
//!
//! Разделение конфиг/состояние: модификаторы — только конфигурация
//! (цепочки, оси, фейды), лежат в скин-ассете и уезжают в рендер-поток
//! вместе с [`crate::mesh::MeshLibrary`] — поэтому `Sync`, без interior
//! mutability. Сглаживание ([`PoseState`]: цель/пин в пространстве скелета,
//! вес, контакт) живёт в аниматоре инстанса (`RefCell` рядом с конфигами) —
//! мир на главном потоке, а `evaluate` остаётся `&self` (extract — чистый
//! снапшот, конвенция этапа 13/R4).

use glam::{Quat, Vec3};

use crate::anim::{LocalTransform, Skeleton};

/// Authorable joint rotation envelope, expressed in degrees relative to the
/// skeleton's rest-local rotation. Limits run after procedural IK so the
/// final skinning pose cannot escape the configured range.
#[derive(Clone, Debug)]
pub struct JointAngleLimit {
    pub joint: u16,
    pub min_deg: Vec3,
    pub max_deg: Vec3,
    pub enabled: bool,
}

/// An authored, local-space two-bone target independent of runtime entities.
/// The chain must be exactly parent -> child -> child; invalid chains are
/// skipped rather than affecting an unrelated part of the skeleton.
#[derive(Clone, Debug)]
pub struct AuthoredIkChain {
    pub joints: [u16; 3],
    pub target: Vec3,
    pub pole: Option<Vec3>,
    pub weight: f32,
    pub enabled: bool,
}

/// Deterministic cyclic-coordinate-descent IK for arbitrarily long,
/// parent-connected skeletal chains. Several chains can share joints:
/// solve them in authored order, always from the latest composed pose.
#[derive(Clone, Debug)]
pub struct MultiChainIk {
    pub joints: Vec<u16>,
    /// End-effector goal in skeleton/model coordinates.
    pub target: Vec3,
    pub weight: f32,
    pub iterations: u8,
    pub tolerance: f32,
    pub enabled: bool,
}

/// Returns false for empty/disconnected chains. Non-contiguous bone ids
/// are fine, as long as each chain entry is the direct parent of the next.
pub fn valid_ik_chain(skeleton: &Skeleton, chain: &[u16]) -> bool {
    chain.len() >= 2
        && chain.len() <= skeleton.num_joints()
        && chain
            .iter()
            .all(|&id| (id as usize) < skeleton.num_joints())
        && chain
            .windows(2)
            .all(|pair| skeleton.parents[pair[1] as usize] == pair[0] as i32)
}

/// CCD rotates each ancestor around its world-space pivot toward the
/// current goal. It never writes translations/rest transforms and uses
/// a bounded iteration count even with unreachable targets.
pub fn solve_multi_chain_ccd(
    local: &mut [LocalTransform],
    skeleton: &Skeleton,
    chain: &[u16],
    target: Vec3,
    weight: f32,
    iterations: u8,
    tolerance: f32,
) -> bool {
    if !valid_ik_chain(skeleton, chain)
        || local.len() < skeleton.num_joints()
        || !target.is_finite()
        || !weight.is_finite()
        || weight <= 0.0
    {
        return false;
    }
    let indices: Vec<usize> = chain.iter().map(|&j| j as usize).collect();
    let original: Vec<Quat> = indices
        .iter()
        .take(indices.len() - 1)
        .map(|&j| local[j].r)
        .collect();
    let tip = *indices.last().expect("checked non-empty chain");
    let tol_sq = if tolerance.is_finite() {
        tolerance.clamp(1e-4, 1.0).powi(2)
    } else {
        1e-4
    };
    for _ in 0..iterations.clamp(1, 32) {
        let models = skeleton.model_pose(local);
        if (models[tip].w_axis.truncate() - target).length_squared() <= tol_sq {
            break;
        }
        // The effector itself has no positional leverage: rotate ancestors
        // from the closest joint back to the root.
        for &joint in indices.iter().rev().skip(1) {
            let models = skeleton.model_pose(local);
            let pivot = models[joint].w_axis.truncate();
            let effector = models[tip].w_axis.truncate() - pivot;
            let goal = target - pivot;
            if effector.length_squared() <= 1e-10 || goal.length_squared() <= 1e-10 {
                continue;
            }
            let delta = Quat::from_rotation_arc(effector.normalize(), goal.normalize());
            if !delta.is_finite() {
                continue;
            }
            let parent = skeleton.parents[joint];
            let parent_rotation = if parent < 0 {
                Quat::IDENTITY
            } else {
                models[parent as usize].to_scale_rotation_translation().1
            };
            let local_delta = parent_rotation.inverse() * delta * parent_rotation;
            local[joint].r = (local_delta * local[joint].r).normalize();
        }
    }
    // A partial-strength chain blends from the original joint rotations.
    let amount = weight.clamp(0.0, 1.0);
    if amount < 1.0 {
        for (&joint, &start) in indices.iter().take(original.len()).zip(&original) {
            local[joint].r = start.slerp(local[joint].r, amount);
        }
    }
    true
}

pub fn apply_multi_chain_ik(
    local: &mut [LocalTransform],
    skeleton: &Skeleton,
    chains: &[MultiChainIk],
) {
    for chain in chains.iter().filter(|c| c.enabled) {
        solve_multi_chain_ccd(
            local,
            skeleton,
            &chain.joints,
            chain.target,
            chain.weight,
            chain.iterations,
            chain.tolerance,
        );
    }
}

/// A grounded three-joint leg with a raycast target obtained in World.
/// Runtime state stores targets in skeleton space, rather than rewriting
/// authored clip keys. Normal is used to align the foot on sloping terrain.
#[derive(Clone, Debug)]
pub struct FootPlacementChain {
    pub joints: [u16; 3],
    pub offset: f32,
    pub max_step: f32,
    pub slope_limit_deg: f32,
    pub weight: f32,
    pub smoothing: f32,
    pub align_to_ground: f32,
    pub pelvis_weight: f32,
    pub enabled: bool,
}

/// World-resolved frame target in skeleton/model space.
#[derive(Clone, Copy, Debug)]
pub struct FootPlacementTarget {
    pub point: Vec3,
    pub normal: Vec3,
    pub weight: f32,
}

pub fn apply_foot_placement(
    local: &mut [LocalTransform],
    skeleton: &Skeleton,
    feet: &[FootPlacementChain],
    targets: &[Option<FootPlacementTarget>],
) {
    if feet.is_empty() || feet.len() != targets.len() {
        return;
    }
    // A shared pelvis correction is evaluated once for both legs so
    // ordering does not double-apply hip displacement.
    let models = skeleton.model_pose(local);
    let mut pelvis_delta = 0.0f32;
    let mut pelvis_factor = 0.0f32;
    for (foot, target) in feet.iter().zip(targets).filter(|(f, _)| f.enabled) {
        let (Some(target), Some(end)) = (target, models.get(foot.joints[2] as usize)) else {
            continue;
        };
        let delta = target.point.y - end.w_axis.y;
        pelvis_delta = pelvis_delta.min(delta);
        pelvis_factor = pelvis_factor.max(foot.pelvis_weight.clamp(0.0, 1.0));
    }
    if pelvis_factor > 0.0 {
        // Root of the first chain defines the pelvis reference; if rigs
        // have a shared true root, prefer it (bone 0).
        if let Some(root) = local.first_mut() {
            root.t.y += pelvis_delta.clamp(-0.3, 0.0) * pelvis_factor;
        }
    }
    for (foot, target) in feet.iter().zip(targets) {
        let Some(target) = target else { continue };
        if !foot.enabled {
            continue;
        }
        let amount = foot.weight.clamp(0.0, 1.0) * target.weight.clamp(0.0, 1.0);
        if amount <= 1e-4 {
            continue;
        }
        let indices = &foot.joints;
        let [a, b, c] = indices.map(|j| j as usize);
        if c >= skeleton.num_joints()
            || b >= skeleton.num_joints()
            || a >= skeleton.num_joints()
            || skeleton.parents[b] != a as i32
            || skeleton.parents[c] != b as i32
        {
            continue;
        }
        two_bone_ik(local, skeleton, indices, target.point, None, amount);
        let normal = target.normal.normalize_or_zero();
        let align = amount * foot.align_to_ground.clamp(0.0, 1.0);
        if normal.length_squared() > 0.5 && align > 1e-4 {
            let models = skeleton.model_pose(local);
            let current_up = models[c].to_scale_rotation_translation().1 * Vec3::Y;
            let correction = Quat::from_rotation_arc(current_up, normal);
            let parent_rot = models[b].to_scale_rotation_translation().1;
            let new_rot = parent_rot.inverse() * correction * parent_rot * local[c].r;
            local[c].r = local[c].r.slerp(new_rot, align).normalize();
        }
    }
}

pub fn apply_joint_angle_limits(
    local: &mut [LocalTransform],
    rest: &[LocalTransform],
    limits: &[JointAngleLimit],
) {
    for limit in limits.iter().filter(|l| l.enabled) {
        let j = limit.joint as usize;
        let (Some(pose), Some(bind)) = (local.get_mut(j), rest.get(j)) else {
            continue;
        };
        if !limit.min_deg.is_finite() || !limit.max_deg.is_finite() {
            continue;
        }
        let relative = bind.r.inverse() * pose.r;
        if !relative.is_finite() {
            continue;
        }
        let (x, y, z) = relative.to_euler(glam::EulerRot::XYZ);
        let deg = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
        let lower = limit.min_deg.min(limit.max_deg);
        let upper = limit.min_deg.max(limit.max_deg);
        let fixed_deg = deg.clamp(lower, upper);
        let fixed = Vec3::new(
            fixed_deg.x.to_radians(),
            fixed_deg.y.to_radians(),
            fixed_deg.z.to_radians(),
        );
        pose.r =
            (bind.r * Quat::from_euler(glam::EulerRot::XYZ, fixed.x, fixed.y, fixed.z)).normalize();
    }
}

pub fn apply_authored_ik(
    local: &mut [LocalTransform],
    skeleton: &Skeleton,
    chains: &[AuthoredIkChain],
) {
    for ik in chains.iter().filter(|ik| ik.enabled && ik.weight > 0.0) {
        let [root, middle, tip] = ik.joints.map(|i| i as usize);
        if root >= skeleton.num_joints()
            || middle >= skeleton.num_joints()
            || tip >= skeleton.num_joints()
            || skeleton.parents[middle] != root as i32
            || skeleton.parents[tip] != middle as i32
            || !ik.target.is_finite()
            || ik.pole.is_some_and(|p| !p.is_finite())
        {
            continue;
        }
        two_bone_ik(
            local,
            skeleton,
            &ik.joints,
            ik.target,
            ik.pole,
            ik.weight.clamp(0.0, 1.0),
        );
    }
}

/// Рантайм-состояние поз-модификатора (см. модульную доку).
#[derive(Clone, Debug, Default)]
pub struct PoseState {
    /// Цель в пространстве скелета — конвертирует мир (resolve_target).
    /// У FeetLock — запиненная точка, у aim/look/ik — цель доворота.
    pub target_local: Option<Vec3>,
    /// Полюс сустава в пространстве скелета (ik); None — текущий изгиб.
    pub pole_local: Option<Vec3>,
    /// Сглаженный вес (0..1).
    pub weight: f32,
    /// FeetLock: фаза контакта на этом кадре (ставит update по событию).
    pub contact: bool,
    /// FeetLock: запиненная точка стопы в мире (захват в начале контакта).
    pub pin_world: Option<Vec3>,
    /// FeetLock: кэш позиции концевого джойнта в пространстве скелета
    /// (evaluate, поза ПОСЛЕ пост-пасса) — берётся для захвата пина.
    pub end_skel: Option<Vec3>,
}

/// Пост-пасс-модификатор позы. Живёт на скин-ассете (авторские цепочки из
/// sidecar `.anim.yaml`) и клонируется в аниматор инстанса.
#[derive(Clone, Debug)]
pub enum PoseModifier {
    /// Доворот цепочки тела/оружия к цели (аналог PoseBlenderAim).
    Aim(AimModifier),
    /// Доворот головы/шеи к цели (аналог PoseBlenderLook).
    Look(AimModifier),
    /// Two-bone IK цепочки из трёх джойнтов (аналог LimbIk, 32b).
    TwoBoneIk(TwoBoneIkModifier),
    /// Приклейка стопы на фазе контакта (аналог FeetLock, 32b).
    FeetLock(FeetLockModifier),
}

impl PoseModifier {
    /// Фейд веса + коррекция цепочки; `state` — сглаживание этого
    /// модификатора.
    pub fn apply(
        &self,
        state: &mut PoseState,
        local: &mut [LocalTransform],
        skeleton: &Skeleton,
        dt: f32,
    ) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => m.apply(state, local, skeleton, dt),
            PoseModifier::TwoBoneIk(m) => m.apply(state, local, skeleton, dt),
            PoseModifier::FeetLock(m) => m.apply(state, local, skeleton, dt),
        }
    }

    /// Статическая точка цели (в координатах сущности); None — отвод.
    pub fn set_target_world(&mut self, target: Option<Vec3>) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => m.target_world = target,
            PoseModifier::TwoBoneIk(m) => m.target_world = target,
            PoseModifier::FeetLock(_) => {} // пин ставит мир, цели нет
        }
    }

    /// Цель-сущность: мир каждый кадр подставляет её позицию (цель движется
    /// вслед за сущностью). None — сброс.
    pub fn set_target_entity(&mut self, entity: Option<u64>) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => m.target_entity = entity,
            PoseModifier::TwoBoneIk(m) => m.target_entity = entity,
            PoseModifier::FeetLock(_) => {}
        }
    }

    /// Конверсия целей в пространство скелета: aim/look/ik — цель (и полюс
    /// у ik), feetlock — захват/освежение пина. Вызывается миром каждый
    /// кадр из update; `floor_below` — высота пола под точкой (рейкаст мира).
    pub fn resolve_target(
        &self,
        state: &mut PoseState,
        world_inv: &glam::Mat4,
        entity_pos: impl Fn(u64) -> Option<Vec3>,
        floor_below: impl Fn(Vec3) -> Option<f32>,
    ) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => {
                let target = match (m.target_entity, m.target_world) {
                    (Some(e), _) => entity_pos(e).map(|p| world_inv.transform_point3(p)),
                    (None, t) => t.map(|p| world_inv.transform_point3(p)),
                };
                state.target_local = target;
            }
            PoseModifier::TwoBoneIk(m) => {
                state.target_local = match (m.target_entity, m.target_world) {
                    (Some(e), _) => entity_pos(e).map(|p| world_inv.transform_point3(p)),
                    (None, t) => t.map(|p| world_inv.transform_point3(p)),
                };
                state.pole_local = m.pole_world.map(|p| world_inv.transform_point3(p));
            }
            PoseModifier::FeetLock(m) => m.resolve(state, world_inv, floor_below),
        }
    }

    /// Цепочка модификатора (панель/дебаг).
    pub fn chain(&self) -> &[u16] {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => &m.chain,
            PoseModifier::TwoBoneIk(m) => &m.chain,
            PoseModifier::FeetLock(m) => &m.chain,
        }
    }
}

/// Доворот цепочки джойнтов к цели (конфиг; сглаживание — в [`PoseState`]).
#[derive(Clone, Debug)]
pub struct AimModifier {
    /// Цепочка (индексы джойнтов, база → конец).
    pub chain: Vec<u16>,
    /// Локальная ось «куда смотрит» последний джойнт цепочки.
    pub forward: Vec3,
    /// Статическая цель в координатах сущности (мира).
    pub target_world: Option<Vec3>,
    /// Цель-сущность (позиция подставляется миром каждый кадр).
    pub target_entity: Option<u64>,
    /// Скорость входа веса (1/сек).
    pub fade_in_speed: f32,
    /// Скорость отвода веса (1/сек).
    pub fade_out_speed: f32,
    /// Лимит угловой скорости коррекции (рад/сек).
    pub max_radians_per_sec: f32,
}

impl AimModifier {
    pub fn new(chain: Vec<u16>, forward: Vec3) -> Self {
        AimModifier {
            chain,
            forward,
            target_world: None,
            target_entity: None,
            fade_in_speed: 4.0,
            fade_out_speed: 6.0,
            max_radians_per_sec: 10.0,
        }
    }

    /// Пост-пасс: фейд веса + доворот цепочки. `dt` — шаг кадра (0 у
    /// детерминированных фотопоз — коррекция не применяется).
    pub(crate) fn apply(
        &self,
        state: &mut PoseState,
        local: &mut [LocalTransform],
        skeleton: &Skeleton,
        dt: f32,
    ) {
        let weight = fade_weight(state, state.target_local.is_some(), self, dt);
        let Some(target) = state.target_local else {
            return;
        };
        if weight <= 1e-3 || self.chain.is_empty() || dt <= 0.0 {
            return;
        }
        let n = self.chain.len();
        if !chain_valid(&self.chain, skeleton) {
            return;
        }

        // Мировые повороты текущей позы.
        let models = skeleton.model_pose(local);
        let mut world: Vec<Quat> = models.iter().map(Quat::from_mat4).collect();

        let base = self.chain[0] as usize;
        let last = *self.chain.last().unwrap() as usize;
        let pivot = models[base].w_axis.truncate();
        let dir_cur = (world[last] * self.forward).normalize_or_zero();
        let dir_dst = (target - pivot).normalize_or_zero();
        if dir_cur.length_squared() < 0.5 || dir_dst.length_squared() < 0.5 {
            return;
        }
        if dir_cur.dot(dir_dst) > 1.0 - 1e-6 {
            return; // уже смотрит на цель
        }
        let mut q = Quat::from_rotation_arc(dir_cur, dir_dst);
        // Лимит угловой скорости: угол коррекции этого кадра ≤ max·dt.
        let max_angle = self.max_radians_per_sec * dt;
        let angle = 2.0 * q.w.clamp(-1.0, 1.0).acos();
        if angle > max_angle && angle > 1e-6 {
            q = Quat::IDENTITY.slerp(q, max_angle / angle);
        }
        // Вес модификатора — доля дуги.
        let q_eff = Quat::IDENTITY.slerp(q, weight);
        // Равные доли по цепочке: доля от q_eff на каждый джойнт.
        let q_share = Quat::IDENTITY.slerp(q_eff, 1.0 / n as f32);

        for &j in &self.chain {
            let j = j as usize;
            let p = skeleton.parents[j];
            let pw = if p >= 0 {
                world[p as usize]
            } else {
                Quat::IDENTITY
            };
            // Мировой дельта-поворот в локальное пространство джойнта.
            local[j].r = (pw.inverse() * q_share * pw) * local[j].r;
            // Обновляем мировой поворот — потомки и следующие звенья цепочки
            // должны видеть уже довернутый кадр.
            world[j] = pw * local[j].r;
        }
    }
}

/// Two-bone IK (32b, аналог LimbIk): тянет концевой джойнт цепочки
/// [верх, сустав, конец] к цели. Конфиг: цель — скрипты/сущность, полюс —
/// sidecar (точка, к которой выгибается сустав; сущностные координаты).
#[derive(Clone, Debug)]
pub struct TwoBoneIkModifier {
    /// Ровно три индекса: бедро/плечо, колено/локоть, стопа/кисть.
    pub chain: Vec<u16>,
    /// Полюс сустава в координатах сущности; None — текущий изгиб.
    pub pole_world: Option<Vec3>,
    /// Статическая цель в координатах сущности.
    pub target_world: Option<Vec3>,
    /// Цель-сущность (позиция подставляется миром каждый кадр).
    pub target_entity: Option<u64>,
    /// Скорость входа веса (1/сек).
    pub fade_in_speed: f32,
    /// Скорость отвода веса (1/сек).
    pub fade_out_speed: f32,
}

impl TwoBoneIkModifier {
    pub fn new(chain: Vec<u16>) -> Self {
        TwoBoneIkModifier {
            chain,
            pole_world: None,
            target_world: None,
            target_entity: None,
            fade_in_speed: 4.0,
            fade_out_speed: 6.0,
        }
    }

    pub(crate) fn apply(
        &self,
        state: &mut PoseState,
        local: &mut [LocalTransform],
        skeleton: &Skeleton,
        dt: f32,
    ) {
        let weight = fade_weight(state, state.target_local.is_some(), self, dt);
        let Some(target) = state.target_local else {
            return;
        };
        if weight <= 1e-3 || dt <= 0.0 {
            return;
        }
        two_bone_ik(
            local,
            skeleton,
            &self.chain,
            target,
            state.pole_local,
            weight,
        );
    }
}

/// FeetLock (32b, аналог FeetLock): окна опоры — события клипа. На фазе
/// контакта ([t..t_end] события `contact_event`) стопа пинится к миру и
/// дожимается two-bone IK; вне окна — плавный отвод.
#[derive(Clone, Debug)]
pub struct FeetLockModifier {
    /// Ровно три индекса: бедро, колено, стопа.
    pub chain: Vec<u16>,
    /// Имя события-контакта: окно [t..t_end] = фаза опоры.
    pub contact_event: String,
    /// Высота стопы (концевого джойнта) над полом в пине.
    pub floor_offset: f32,
    /// Скорость входа веса (1/сек).
    pub fade_in_speed: f32,
    /// Скорость отвода веса (1/сек).
    pub fade_out_speed: f32,
}

impl FeetLockModifier {
    pub fn new(chain: Vec<u16>, contact_event: String) -> Self {
        FeetLockModifier {
            chain,
            contact_event,
            floor_offset: 0.0,
            fade_in_speed: 12.0,
            fade_out_speed: 8.0,
        }
    }

    /// Захват/освежение пина (мир зовёт каждый кадр). Пин — мировая точка:
    /// X/Z стопы на момент контакта, Y — пол под ней + смещение. Пока
    /// контакт длится, цель каждый кадр — тот же мировой пин (стопа клеится
    /// к полу, даже когда тело уехало).
    pub(crate) fn resolve(
        &self,
        state: &mut PoseState,
        world_inv: &glam::Mat4,
        floor_below: impl Fn(Vec3) -> Option<f32>,
    ) {
        if !state.contact {
            state.pin_world = None;
            state.target_local = None;
            return;
        }
        if state.pin_world.is_none() {
            let Some(end) = state.end_skel else { return };
            let foot = world_inv.inverse().transform_point3(end);
            let floor = floor_below(foot).unwrap_or(foot.y);
            state.pin_world = Some(Vec3::new(foot.x, floor + self.floor_offset, foot.z));
        }
        state.target_local = state.pin_world.map(|p| world_inv.transform_point3(p));
    }

    pub(crate) fn apply(
        &self,
        state: &mut PoseState,
        local: &mut [LocalTransform],
        skeleton: &Skeleton,
        dt: f32,
    ) {
        let weight = fade_weight(state, state.target_local.is_some(), self, dt);
        let Some(target) = state.target_local else {
            return;
        };
        if weight <= 1e-3 || dt <= 0.0 {
            return;
        }
        // Полюс не задаём: изгиб колена не меняется — дожим в текущей
        // плоскости ноги.
        two_bone_ik(local, skeleton, &self.chain, target, None, weight);
    }
}

/// Фейд веса к наличию цели (общий для всех модификаторов; `speeds` —
/// поля fade_in_speed/fade_out_speed).
fn fade_weight<S: FadeSpeeds>(state: &mut PoseState, has_target: bool, s: &S, dt: f32) -> f32 {
    let speed = if has_target {
        s.fade_in_speed()
    } else {
        s.fade_out_speed()
    };
    let wanted = if has_target { 1.0 } else { 0.0 };
    let w = state.weight;
    state.weight = if wanted > w {
        (w + speed * dt).min(wanted)
    } else {
        (w - speed * dt).max(wanted)
    };
    state.weight
}

trait FadeSpeeds {
    fn fade_in_speed(&self) -> f32;
    fn fade_out_speed(&self) -> f32;
}

impl FadeSpeeds for AimModifier {
    fn fade_in_speed(&self) -> f32 {
        self.fade_in_speed
    }
    fn fade_out_speed(&self) -> f32 {
        self.fade_out_speed
    }
}

impl FadeSpeeds for TwoBoneIkModifier {
    fn fade_in_speed(&self) -> f32 {
        self.fade_in_speed
    }
    fn fade_out_speed(&self) -> f32 {
        self.fade_out_speed
    }
}

impl FadeSpeeds for FeetLockModifier {
    fn fade_in_speed(&self) -> f32 {
        self.fade_in_speed
    }
    fn fade_out_speed(&self) -> f32 {
        self.fade_out_speed
    }
}

/// Все индексы цепочки внутри скелета.
fn chain_valid(chain: &[u16], skeleton: &Skeleton) -> bool {
    chain.iter().all(|&j| (j as usize) < skeleton.num_joints())
}

/// Аналитический two-bone IK (Дж. Лоуренс): цепочка из ТРЁХ джойнтов
/// [верх, сустав, конец]; дистанция до цели клампится в достижимую,
/// сустав ставится по теореме косинусов в плоскости «верх→цель + полюс»
/// (None — текущий изгиб). `weight` — доля коррекции (фейд).
pub(crate) fn two_bone_ik(
    local: &mut [LocalTransform],
    skeleton: &Skeleton,
    chain: &[u16],
    target: Vec3,
    pole: Option<Vec3>,
    weight: f32,
) {
    let [hip, knee, end] = match chain {
        [h, k, e] => [*h as usize, *k as usize, *e as usize],
        _ => return,
    };
    if end >= skeleton.num_joints() || knee >= end || hip >= knee {
        return;
    }
    let models = skeleton.model_pose(local);
    let mut world: Vec<Quat> = models.iter().map(Quat::from_mat4).collect();

    let hp = models[hip].w_axis.truncate();
    let kn = models[knee].w_axis.truncate();
    let en = models[end].w_axis.truncate();
    let l1 = (kn - hp).length();
    let l2 = (en - kn).length();
    if l1 < 1e-5 || l2 < 1e-5 {
        return;
    }
    let to_target = target - hp;
    let mut d = to_target.length();
    if d < 1e-5 {
        return;
    }
    let dir = to_target / d;
    // Кламп достижимой дистанции: |l1−l2| ≤ d ≤ l1+l2.
    d = d.clamp((l1 - l2).abs() + 1e-4, l1 + l2 - 1e-4);
    let ankle = hp + dir * d;

    // Сустав: вдоль «верх→цель» на l1·cos(a), перпендикулярно на l1·sin(a).
    let cos_hip = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
    let sin_hip = (1.0 - cos_hip * cos_hip).sqrt();
    let pole_vec = pole.unwrap_or(kn) - hp;
    let mut perp = pole_vec - dir * pole_vec.dot(dir);
    perp = if perp.length_squared() > 1e-8 {
        perp.normalize()
    } else {
        orthogonal(dir) // полюс вдоль кости — любой перпендикуляр
    };
    let knee_dst = hp + dir * (l1 * cos_hip) + perp * (l1 * sin_hip);

    // Коррекция с весом: доля обоих дельта-поворотов от тождественного.
    let q1 = Quat::IDENTITY.slerp(
        Quat::from_rotation_arc((kn - hp) / l1, (knee_dst - hp).normalize()),
        weight,
    );
    inject_world_delta(local, &mut world, skeleton, hip, q1);
    // Бедро довернулось — колено точно в knee_dst (длина костей сохранена).
    // Голень: текущее направление (уже с q1) → на цель.
    let shin_cur = (q1 * ((en - kn) / l2)).normalize();
    let shin_dst = (ankle - knee_dst).normalize();
    let q2 = Quat::IDENTITY.slerp(Quat::from_rotation_arc(shin_cur, shin_dst), weight);
    inject_world_delta(local, &mut world, skeleton, knee, q2);
}

/// Доворот цепочки джойнтов к цели (порт логики `AimModifier::apply`
/// для NLA-стрипов «Прицел»: состояния нет, dt-лимита нет — скорость
/// коррекции задаётся весом стрипа/огибающей). `chain` — база→конец,
/// `forward` — локальная ось «взгляда» концевого джойнта, `weight` —
/// доля дуги (slerp). Полный поворот делится равными долями по звеньям.
pub(crate) fn aim_chain(
    local: &mut [LocalTransform],
    skeleton: &Skeleton,
    chain: &[u16],
    forward: Vec3,
    target: Vec3,
    weight: f32,
) {
    if chain.is_empty() || weight <= 1e-3 {
        return;
    }
    if !chain_valid(chain, skeleton) {
        return;
    }
    let models = skeleton.model_pose(local);
    let mut world: Vec<Quat> = models.iter().map(Quat::from_mat4).collect();

    let base = chain[0] as usize;
    let last = *chain.last().unwrap() as usize;
    let pivot = models[base].w_axis.truncate();
    let dir_cur = (world[last] * forward).normalize_or_zero();
    let dir_dst = (target - pivot).normalize_or_zero();
    if dir_cur.length_squared() < 0.5 || dir_dst.length_squared() < 0.5 {
        return;
    }
    if dir_cur.dot(dir_dst) > 1.0 - 1e-6 {
        return; // уже смотрит на цель
    }
    let q = Quat::from_rotation_arc(dir_cur, dir_dst);
    // Вес стрипа — доля дуги; равные доли по цепочке.
    let q_eff = Quat::IDENTITY.slerp(q, weight);
    let q_share = Quat::IDENTITY.slerp(q_eff, 1.0 / chain.len() as f32);

    for &j in chain {
        let j = j as usize;
        let p = skeleton.parents[j];
        let pw = if p >= 0 {
            world[p as usize]
        } else {
            Quat::IDENTITY
        };
        // Мировой дельта-поворот в локальное пространство джойнта.
        local[j].r = (pw.inverse() * q_share * pw) * local[j].r;
        // Потомки и следующие звенья видят уже довернутый кадр.
        world[j] = pw * local[j].r;
    }
}

/// Инъекция мирового дельта-поворота `dq` в джойнт `j` (конъюгация поворотом
/// родителя) с обновлением его мирового поворота — потомки наследуют.
fn inject_world_delta(
    local: &mut [LocalTransform],
    world: &mut [Quat],
    skeleton: &Skeleton,
    j: usize,
    dq: Quat,
) {
    let p = skeleton.parents[j];
    let pw = if p >= 0 {
        world[p as usize]
    } else {
        Quat::IDENTITY
    };
    local[j].r = (pw.inverse() * dq * pw) * local[j].r;
    world[j] = pw * local[j].r;
}

/// Любой перпендикуляр к `v` (вырожденные случаи битых данных — ZERO).
fn orthogonal(v: Vec3) -> Vec3 {
    let axis = if v.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    v.cross(axis).normalize_or_zero()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    /// Цепочка из трёх джойнтов: бедро в нуле, кости по 1 вниз (-Y).
    fn leg_skeleton() -> Skeleton {
        let t = |v: [f32; 3]| LocalTransform {
            s: Vec3::ONE,
            r: Quat::IDENTITY,
            t: Vec3::from(v),
        };
        Skeleton {
            name: "leg".into(),
            parents: vec![-1, 0, 1],
            names: vec!["hip".into(), "knee".into(), "foot".into()],
            rest_local: vec![t([0.0; 3]), t([0.0, -1.0, 0.0]), t([0.0, -1.0, 0.0])],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        }
    }

    fn straight_leg() -> Vec<LocalTransform> {
        leg_skeleton().rest_local.clone()
    }

    fn end_pos(skeleton: &Skeleton, local: &[LocalTransform]) -> Vec3 {
        let models = skeleton.model_pose(local);
        models[2].w_axis.truncate()
    }

    /// Цель достижима: конец точно на цели, колено выгнуто к полюсу (+X).
    #[test]
    fn two_bone_reaches_target_bends_to_pole() {
        let skel = leg_skeleton();
        let mut local = straight_leg();
        // Плечо 2, цель на √2 — кламп не срабатывает.
        two_bone_ik(
            &mut local,
            &skel,
            &[0, 1, 2],
            Vec3::new(0.0, -1.0, 1.0),
            Some(Vec3::new(10.0, -1.0, 0.0)),
            1.0,
        );
        let end = end_pos(&skel, &local);
        assert!(
            end.distance(Vec3::new(0.0, -1.0, 1.0)) < 1e-2,
            "конец {end:?}"
        );
        let knee = skel.model_pose(&local)[1].w_axis.truncate();
        assert!(knee.x > 0.3, "колено {knee:?} не выгнулось к полюсу +X");
    }

    /// Цель недостижима: нога вытягивается по направлению на цель.
    #[test]
    fn two_bone_unreachable_clamps_extended() {
        let skel = leg_skeleton();
        let mut local = straight_leg();
        two_bone_ik(
            &mut local,
            &skel,
            &[0, 1, 2],
            Vec3::new(0.0, -10.0, 0.0),
            None,
            1.0,
        );
        let end = end_pos(&skel, &local);
        assert!(
            end.distance(Vec3::new(0.0, -2.0, 0.0)) < 1e-2,
            "конец {end:?}"
        );
        // Клапм d = l1+l2−ε даёт лёгкий изгиб: колено в пределах ~ε по
        // перпендикуляру.
        let knee = skel.model_pose(&local)[1].w_axis.truncate();
        assert!(
            knee.distance(Vec3::new(0.0, -1.0, 0.0)) < 2e-2,
            "колено {knee:?}"
        );
    }

    /// Вес 0 — поза не тронута (начало фейда; сами фейды — в тесте ниже).
    #[test]
    fn two_bone_zero_weight_keeps_pose() {
        let skel = leg_skeleton();
        let mut local = straight_leg();
        let before = end_pos(&skel, &local);
        two_bone_ik(
            &mut local,
            &skel,
            &[0, 1, 2],
            Vec3::new(2.0, 0.0, 0.0),
            None,
            0.0,
        );
        assert!(end_pos(&skel, &local).distance(before) < 1e-5);
    }

    /// FeetLock: resolve на контакте пинит стопу к полу+offset и держит
    /// пин, вне контакта — сбрасывает (мир ниже = Y 0, offset 0.1).
    #[test]
    fn feet_lock_pins_during_contact_only() {
        let mut m2 = FeetLockModifier::new(vec![0, 1, 2], "шаг".into());
        m2.floor_offset = 0.1;
        let id = Mat4::IDENTITY;
        let floor = |_p: Vec3| Some(0.0f32);

        // Контакт: захват пина (end_skel — кэш evaluate).
        let mut st = PoseState {
            contact: true,
            end_skel: Some(Vec3::new(0.3, -1.8, -0.2)),
            ..Default::default()
        };
        m2.resolve(&mut st, &id, floor);
        let pin = st.pin_world.unwrap();
        assert!((pin.y - 0.1).abs() < 1e-5, "пин {pin:?}");
        assert!((pin.x - 0.3).abs() < 1e-5 && (pin.z + 0.2).abs() < 1e-5);
        // Пин держится, цель = пин в скелете (identity — совпадают).
        st.end_skel = None;
        m2.resolve(&mut st, &id, floor);
        assert_eq!(st.pin_world, Some(pin));
        assert_eq!(st.target_local, Some(pin));

        // Контакт кончился — сброс.
        st.contact = false;
        m2.resolve(&mut st, &id, floor);
        assert_eq!(st.pin_world, None);
        assert_eq!(st.target_local, None);
    }

    /// Свинг делится поровну: цепочка из n звеньев, взгляд последнего
    /// джойнта вдоль +X, цель под 45° (+X+Y) — каждый джойнт довернут
    /// ровно на 1/n полной дуги, конец смотрит точно на цель.
    #[test]
    fn swing_splits_evenly_across_chain() {
        let n = 3;
        let skeleton = Skeleton {
            name: "line".into(),
            parents: (0..n).map(|i| i as i32 - 1).collect(),
            names: (0..n).map(|i| format!("j{i}")).collect(),
            rest_local: vec![LocalTransform::default(); n],
            inverse_binds: vec![Mat4::IDENTITY; n],
        };
        let mut local = vec![
            LocalTransform {
                s: Vec3::ONE,
                r: Quat::IDENTITY,
                t: Vec3::ZERO
            };
            n
        ];
        let mut m = AimModifier::new(vec![0, 1, 2], Vec3::X);
        m.fade_in_speed = 1e9; // мгновенный вход — чистая математика
        let mut state = PoseState {
            target_local: Some(Vec3::new(3.0, 3.0, 0.0)),
            ..Default::default()
        };
        m.apply(&mut state, &mut local, &skeleton, 1.0);
        assert!((state.weight - 1.0).abs() < 1e-4);

        let world = skeleton.model_pose(&local);
        let end = world[n - 1].transform_point3(Vec3::X);
        // Конец цепочки лежит на направлении к цели (45°).
        let dir = end.normalize();
        assert!((dir.x - dir.y).abs() < 1e-3, "конец {end:?} не на 45°");
        // Локальные доли равны: каждый джойнт цепочки повернут на треть
        // дуги (15°); мировые углы накапливаются (15/30/45°).
        for j in 0..n {
            let share = 2.0 * local[j].r.w.clamp(-1.0, 1.0).acos();
            assert!(
                (share - std::f32::consts::PI / 12.0).abs() < 1e-3,
                "j{j} доля {share}"
            );
            let axis_x = world[j].transform_point3(Vec3::X);
            let ang = axis_x.y.atan2(axis_x.x);
            assert!(
                (ang - (j + 1) as f32 * std::f32::consts::PI / 12.0).abs() < 1e-3,
                "j{j} мировой угол {ang}"
            );
        }
    }

    /// Вес фейдится к 1 при цели и обратно к 0 после её сброса (скорости
    /// по 1/сек).
    #[test]
    fn weight_fades_in_and_out() {
        let skeleton = Skeleton {
            name: "line".into(),
            parents: vec![-1],
            names: vec!["j0".into()],
            rest_local: vec![LocalTransform::default()],
            inverse_binds: vec![Mat4::IDENTITY],
        };
        let mut local = vec![LocalTransform {
            s: Vec3::ONE,
            r: Quat::IDENTITY,
            t: Vec3::ZERO,
        }];
        let mut m = AimModifier::new(vec![0], Vec3::X);
        m.fade_in_speed = 1.0;
        m.fade_out_speed = 1.0;
        let mut state = PoseState::default();

        state.target_local = Some(Vec3::Y);
        m.apply(&mut state, &mut local, &skeleton, 0.5);
        assert!((state.weight - 0.5).abs() < 1e-5);
        m.apply(&mut state, &mut local, &skeleton, 0.5);
        assert!((state.weight - 1.0).abs() < 1e-5);

        state.target_local = None;
        m.apply(&mut state, &mut local, &skeleton, 0.25);
        assert!((state.weight - 0.75).abs() < 1e-5);
    }

    /// Лимит угловой скорости: коррекция кадра не длиннее max·dt.
    #[test]
    fn angular_speed_is_capped() {
        let skeleton = Skeleton {
            name: "line".into(),
            parents: vec![-1],
            names: vec!["j0".into()],
            rest_local: vec![LocalTransform::default()],
            inverse_binds: vec![Mat4::IDENTITY],
        };
        let mut local = vec![LocalTransform {
            s: Vec3::ONE,
            r: Quat::IDENTITY,
            t: Vec3::ZERO,
        }];
        let m = AimModifier::new(vec![0], Vec3::X); // max 10 рад/сек
        let mut state = PoseState {
            target_local: Some(Vec3::Y),
            weight: 1.0,
            ..Default::default()
        };
        // Цель +Y, взгляд +X — свинг 90° = 1.5708 рад; лимит кадра 10·0.01
        // = 0.1 рад — доворот обрезан им.
        m.apply(&mut state, &mut local, &skeleton, 0.01);
        let world = skeleton.model_pose(&local);
        let axis_x = world[0].transform_point3(Vec3::X);
        let ang = axis_x.y.atan2(axis_x.x);
        assert!((ang - 0.1).abs() < 1e-3, "угол {ang} вместо лимита 0.1");
    }
    #[test]
    fn authored_joint_limit_clamps_relative_to_rest_pose() {
        let skel = leg_skeleton();
        let mut pose = skel.rest_local.clone();
        let joint = 1usize;
        pose[joint].r = pose[joint].r * Quat::from_rotation_z(1.1);
        apply_joint_angle_limits(
            &mut pose,
            &skel.rest_local,
            &[JointAngleLimit {
                joint: joint as u16,
                min_deg: Vec3::splat(-20.0),
                max_deg: Vec3::splat(20.0),
                enabled: true,
            }],
        );
        let relative = skel.rest_local[joint].r.inverse() * pose[joint].r;
        let (_, _, z) = relative.to_euler(glam::EulerRot::XYZ);
        assert!(z.to_degrees().abs() <= 20.01);
    }

    #[test]
    fn authored_ik_reaches_model_space_target_and_ignores_invalid_chains() {
        let skel = leg_skeleton();
        let mut pose = skel.rest_local.clone();
        let target = Vec3::new(0.7, 1.4, 0.0);
        let before = end_pos(&skel, &pose).distance(target);
        apply_authored_ik(
            &mut pose,
            &skel,
            &[AuthoredIkChain {
                joints: [0, 1, 2],
                target,
                pole: Some(Vec3::new(0.0, 1.0, 1.0)),
                weight: 1.0,
                enabled: true,
            }],
        );
        assert!(end_pos(&skel, &pose).distance(target) < before);
        let saved = pose.clone();
        apply_authored_ik(
            &mut pose,
            &skel,
            &[AuthoredIkChain {
                joints: [1, 0, 2],
                target,
                pole: None,
                weight: 1.0,
                enabled: true,
            }],
        );
        assert_eq!(pose, saved, "non-parent IK chain must not change the pose");
    }

    #[test]
    fn multi_chain_ccd_reaches_four_joint_target_without_changing_bone_lengths() {
        let skel = Skeleton {
            name: "multi".into(),
            parents: vec![-1, 0, 1, 2],
            names: vec![
                "root".into(),
                "shoulder".into(),
                "elbow".into(),
                "hand".into(),
            ],
            rest_local: vec![
                LocalTransform::default(),
                LocalTransform {
                    t: Vec3::Y,
                    ..Default::default()
                },
                LocalTransform {
                    t: Vec3::Y,
                    ..Default::default()
                },
                LocalTransform {
                    t: Vec3::Y,
                    ..Default::default()
                },
            ],
            inverse_binds: vec![Mat4::IDENTITY; 4],
        };
        let mut pose = skel.rest_local.clone();
        let target = Vec3::new(1.0, 2.2, 0.3);
        let before = skel.model_pose(&pose)[3].w_axis.truncate().distance(target);
        assert!(solve_multi_chain_ccd(
            &mut pose,
            &skel,
            &[0, 1, 2, 3],
            target,
            1.0,
            32,
            0.005
        ));
        let after = skel.model_pose(&pose)[3].w_axis.truncate().distance(target);
        assert!(
            after < before * 0.3,
            "CCD did not converge: {before} -> {after}"
        );
        for j in 1..4 {
            assert_eq!(pose[j].t, skel.rest_local[j].t, "no bone stretching");
        }
        let untouched = pose.clone();
        assert!(!solve_multi_chain_ccd(
            &mut pose,
            &skel,
            &[0, 2, 3],
            target,
            1.0,
            8,
            0.01,
        ));
        assert_eq!(pose, untouched, "disconnected chain must be ignored");
    }

    #[test]
    fn multi_chain_weight_zero_and_partial_strength() {
        let skel = leg_skeleton();
        let rest = skel.rest_local.clone();
        let target = Vec3::new(1.0, -0.5, 0.0);
        let mut full = rest.clone();
        let mut half = rest.clone();
        apply_multi_chain_ik(
            &mut full,
            &skel,
            &[MultiChainIk {
                joints: vec![0, 1, 2],
                target,
                weight: 1.0,
                iterations: 16,
                tolerance: 0.01,
                enabled: true,
            }],
        );
        apply_multi_chain_ik(
            &mut half,
            &skel,
            &[MultiChainIk {
                joints: vec![0, 1, 2],
                target,
                weight: 0.5,
                iterations: 16,
                tolerance: 0.01,
                enabled: true,
            }],
        );
        let base_distance = skel.model_pose(&rest)[2].w_axis.truncate().distance(target);
        let half_distance = skel.model_pose(&half)[2].w_axis.truncate().distance(target);
        let full_distance = skel.model_pose(&full)[2].w_axis.truncate().distance(target);
        assert!(full_distance < half_distance && half_distance < base_distance);
        let mut zero = rest.clone();
        assert!(!solve_multi_chain_ccd(
            &mut zero,
            &skel,
            &[0, 1, 2],
            target,
            0.0,
            16,
            0.01,
        ));
        assert_eq!(zero, rest);
    }

    #[test]
    fn foot_placement_follows_ground_and_respects_disabled_chain() {
        let skel = leg_skeleton();
        let original = skel.rest_local.clone();
        let foot = FootPlacementChain {
            joints: [0, 1, 2],
            offset: 0.0,
            max_step: 0.4,
            slope_limit_deg: 50.0,
            weight: 1.0,
            smoothing: 12.0,
            align_to_ground: 0.5,
            pelvis_weight: 0.0,
            enabled: true,
        };
        let target = FootPlacementTarget {
            point: Vec3::new(0.35, -1.7, 0.0),
            normal: Vec3::new(0.0, 0.95, 0.31).normalize(),
            weight: 1.0,
        };
        let mut pose = original.clone();
        let before = skel.model_pose(&pose)[2]
            .w_axis
            .truncate()
            .distance(target.point);
        apply_foot_placement(&mut pose, &skel, &[foot.clone()], &[Some(target)]);
        let after = skel.model_pose(&pose)[2]
            .w_axis
            .truncate()
            .distance(target.point);
        assert!(after < before, "foot did not approach detected ground");
        let mut inactive = original.clone();
        apply_foot_placement(
            &mut inactive,
            &skel,
            &[FootPlacementChain {
                enabled: false,
                ..foot
            }],
            &[Some(target)],
        );
        assert_eq!(inactive, original);
    }
}
