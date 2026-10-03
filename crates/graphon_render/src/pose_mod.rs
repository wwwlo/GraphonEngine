//! Поз-модификаторы (этап 32a): процедурный пост-пасс поверх бленда слоёв.
//!
//! Аналог PoseModifier CryAnimation (PoseBlenderAim/Look, LimbIk, FeetLock):
//! применяется в [`crate::anim::LayeredAnimator::evaluate`] ПОСЛЕ слияния
//! слоёв и ДО палитры скиннинга. Отличие от CryEngine — осознанное: aim/look
//! не авторские позы-ассеты, а процедурный доворот цепочки джойнтов к цели
//! (как IKAim в ozz) с фейдами и лимитом угловой скорости — аналог
//! `IAnimationPoseBlenderDir` (SetFadeInSpeed / SetPolarCoordinatesMaxRadiansPerSecond).
//!
//! Математика доворота цепочки: полный свинг Q (кратчайшая дуга от текущего
//! направления «взгляда» последнего джойнта к цели) делится поровну между
//! n джойнтами цепочки — `slerp(I, Q, 1/n)` даёт точную долю дуги (кватер-
//! нионная степень на той же геодезической). Инъекция мирового дельта-поворота
//! в джойнт: `local = P⁻¹ · dq · P · local` (P — мировой поворот родителя).
//! Цепочка обрабатывается от базы к концу с обновлением мировых поворотов —
//! потомки (в том числе вне цепочки) наследуют доворот.
//!
//! Разделение конфиг/состояние: [`PoseModifier`] — только конфигурация
//! (цепочка, ось, фейды), лежит в скин-ассете и уезжает в рендер-поток
//! вместе с [`crate::mesh::MeshLibrary`] — поэтому `Sync`, без interior
//! mutability. Сглаживание ([`AimState`]: цель в пространстве скелета,
//! вес) живёт в аниматоре инстанса (`RefCell` рядом с конфигами) — мир на
//! главном потоке, а `evaluate` остаётся `&self` (extract — чистый снапшот,
//! конвенция этапа 13/R4).

use glam::{Quat, Vec3};

use crate::anim::{LocalTransform, Skeleton};

/// Рантайм-состояние aim/look-модификатора (см. модульную доку).
#[derive(Clone, Debug, Default)]
pub struct AimState {
    /// Цель в пространстве скелета — конвертирует мир (resolve_target).
    pub target_local: Option<Vec3>,
    /// Сглаженный вес (0..1).
    pub weight: f32,
}

/// Пост-пасс-модификатор позы. Живёт на скин-ассете (авторские цепочки из
/// sidecar `.anim.yaml`) и клонируется в аниматор инстанса.
#[derive(Clone, Debug)]
pub enum PoseModifier {
    /// Доворот цепочки тела/оружия к цели (аналог PoseBlenderAim).
    Aim(AimModifier),
    /// Доворот головы/шеи к цели (аналог PoseBlenderLook).
    Look(AimModifier),
}

impl PoseModifier {
    /// Фейд веса + доворот цепочки; `state` — сглаживание этого модификатора.
    pub fn apply(
        &self,
        state: &mut AimState,
        local: &mut [LocalTransform],
        skeleton: &Skeleton,
        dt: f32,
    ) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => {
                m.apply(state, local, skeleton, dt)
            }
        }
    }

    /// Статическая точка цели (в координатах сущности); None — отвод.
    pub fn set_target_world(&mut self, target: Option<Vec3>) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => m.target_world = target,
        }
    }

    /// Цель-сущность: мир каждый кадр подставляет её позицию (цель движется
    /// вслед за сущностью). None — сброс.
    pub fn set_target_entity(&mut self, entity: Option<u64>) {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => m.target_entity = entity,
        }
    }

    /// Конверсия цели в пространство скелета + резолв цели-сущности.
    /// Вызывается миром каждый кадр из update.
    pub fn resolve_target(
        &self,
        state: &mut AimState,
        world_inv: &glam::Mat4,
        entity_pos: impl Fn(u64) -> Option<Vec3>,
    ) {
        let m = match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => m,
        };
        let target = match (m.target_entity, m.target_world) {
            (Some(e), _) => entity_pos(e).map(|p| world_inv.transform_point3(p)),
            (None, t) => t.map(|p| world_inv.transform_point3(p)),
        };
        state.target_local = target;
    }

    /// Цепочка модификатора (панель/дебаг).
    pub fn chain(&self) -> &[u16] {
        match self {
            PoseModifier::Aim(m) | PoseModifier::Look(m) => &m.chain,
        }
    }
}

/// Доворот цепочки джойнтов к цели (конфиг; сглаживание — в [`AimState`]).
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
        state: &mut AimState,
        local: &mut [LocalTransform],
        skeleton: &Skeleton,
        dt: f32,
    ) {
        // Фейд веса к наличию цели.
        let has_target = state.target_local.is_some();
        let speed = if has_target { self.fade_in_speed } else { self.fade_out_speed };
        let wanted = if has_target { 1.0 } else { 0.0 };
        let w = state.weight;
        state.weight = if wanted > w {
            (w + speed * dt).min(wanted)
        } else {
            (w - speed * dt).max(wanted)
        };
        let weight = state.weight;
        let Some(target) = state.target_local else { return };
        if weight <= 1e-3 || self.chain.is_empty() || dt <= 0.0 {
            return;
        }
        let n = self.chain.len();
        if self
            .chain
            .iter()
            .any(|&j| j as usize >= skeleton.num_joints())
        {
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
            let pw = if p >= 0 { world[p as usize] } else { Quat::IDENTITY };
            // Мировой дельта-поворот в локальное пространство джойнта.
            local[j].r = (pw.inverse() * q_share * pw) * local[j].r;
            // Обновляем мировой поворот — потомки и следующие звенья цепочки
            // должны видеть уже довернутый кадр.
            world[j] = pw * local[j].r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    /// Прямой скелет из n джойнтов без бинд-смещений.
    fn line_skeleton(n: usize) -> Skeleton {
        Skeleton {
            name: "line".into(),
            parents: (0..n).map(|i| i as i32 - 1).collect(),
            names: (0..n).map(|i| format!("j{i}")).collect(),
            rest_local: vec![LocalTransform::default(); n],
            inverse_binds: vec![Mat4::IDENTITY; n],
        }
    }

    fn rest(n: usize) -> Vec<LocalTransform> {
        let mut v = vec![LocalTransform::default(); n];
        for l in &mut v {
            l.s = Vec3::ONE;
            l.r = Quat::IDENTITY;
        }
        v
    }

    /// Свинг делится поровну: цепочка из n звеньев, взгляд последнего
    /// джойнта вдоль +X, цель под 45° (+X+Y) — каждый джойнт довернут
    /// ровно на 1/n полной дуги, конец смотрит точно на цель.
    #[test]
    fn swing_splits_evenly_across_chain() {
        let n = 3;
        let skel = line_skeleton(n);
        let mut local = rest(n);
        let mut m = AimModifier::new(vec![0, 1, 2], Vec3::X);
        m.fade_in_speed = 1e9; // мгновенный вход — чистая математика
        let mut state = AimState { target_local: Some(Vec3::new(3.0, 3.0, 0.0)), weight: 0.0 };
        m.apply(&mut state, &mut local, &skel, 1.0);
        assert!((state.weight - 1.0).abs() < 1e-4);

        let world = skel.model_pose(&local);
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
        let skel = line_skeleton(1);
        let mut local = rest(1);
        let mut m = AimModifier::new(vec![0], Vec3::X);
        m.fade_in_speed = 1.0;
        m.fade_out_speed = 1.0;
        let mut state = AimState::default();

        state.target_local = Some(Vec3::Y);
        m.apply(&mut state, &mut local, &skel, 0.5);
        assert!((state.weight - 0.5).abs() < 1e-5);
        m.apply(&mut state, &mut local, &skel, 0.5);
        assert!((state.weight - 1.0).abs() < 1e-5);

        state.target_local = None;
        m.apply(&mut state, &mut local, &skel, 0.25);
        assert!((state.weight - 0.75).abs() < 1e-5);
    }

    /// Лимит угловой скорости: коррекция кадра не длиннее max·dt.
    #[test]
    fn angular_speed_is_capped() {
        let skel = line_skeleton(1);
        let mut local = rest(1);
        let m = AimModifier::new(vec![0], Vec3::X); // max 10 рад/сек
        let mut state = AimState { target_local: Some(Vec3::Y), weight: 1.0 };
        // Цель +Y, взгляд +X — свинг 90° = 1.5708 рад; лимит кадра 10·0.01
        // = 0.1 рад — доворот обрезан им.
        m.apply(&mut state, &mut local, &skel, 0.01);
        let world = skel.model_pose(&local);
        let axis_x = world[0].transform_point3(Vec3::X);
        let ang = (axis_x.y).atan2(axis_x.x);
        assert!((ang - 0.1).abs() < 1e-3, "угол {ang} вместо лимита 0.1");
    }
}
