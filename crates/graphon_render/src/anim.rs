//! Скелетная анимация (этап 13): скелет, клипы glTF, сэмплер и контроллер
//! с fadeIn/fadeOut/crossFadeTo.
//!
//! Чистая CPU-логика без GPU — тестируется без wgpu (конвенция проекта).
//! Модель — «плоский стек кроссфейдов» (как легаси-Animation Unity и
//! three.js AnimationMixer): список активных клипов с весами, вход/выход —
//! анимация веса по кривой, смешивание — нормированная сумма поз.
//!
//! Стык с рендером — палитра joint-матриц `skin = model · inverse_bind`
//! (этап 13c): её считает [`AnimationController::evaluate`], мир кладёт в
//! снапшот, вершина суммирует `Σ wᵢ · palette[jointᵢ]`.

use glam::{Mat4, Quat, Vec3, Vec4};

/// Кап джойнтов на скелет (палитра одного инстанса — glTF-персонажи
/// укладываются с запасом; кепка защищает от развёртки буфера).
pub const MAX_JOINTS: usize = 256;

/// Локальный трансформ джойнта (TRS). Кватернионы живут только здесь и в
/// скиннинге — формат сцены и редактор остаются на Y-трансформах.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalTransform {
    pub t: Vec3,
    pub r: Quat,
    pub s: Vec3,
}

impl Default for LocalTransform {
    fn default() -> Self {
        LocalTransform { t: Vec3::ZERO, r: Quat::IDENTITY, s: Vec3::ONE }
    }
}

/// Скелет: джойнты в топологическом порядке (родитель строго раньше
/// ребёнка — DFS glTF-иерархии скина). Индекс джойнта = позиция в векторах.
#[derive(Clone, Debug)]
pub struct Skeleton {
    pub name: String,
    /// Родитель джойнта (−1 у корня).
    pub parents: Vec<i32>,
    /// Имена нод glTF (панели, отладка).
    pub names: Vec<String>,
    /// TRS нод в бинд-позе: неанимированные джойнты остаются в ней.
    pub rest_local: Vec<LocalTransform>,
    /// Обратные бинд-матрицы glTF (в мировых координатах бинд-позы).
    pub inverse_binds: Vec<Mat4>,
}

impl Skeleton {
    pub fn num_joints(&self) -> usize {
        self.parents.len()
    }

    /// Локальные TRS → мировые матрицы джойнтов (родитель × ребёнок).
    pub fn model_pose(&self, local: &[LocalTransform]) -> Vec<Mat4> {
        let mut models = Vec::with_capacity(self.num_joints());
        for (i, l) in local.iter().enumerate().take(self.num_joints()) {
            let local_mat = Mat4::from_scale_rotation_translation(l.s, l.r, l.t);
            let model = match self.parents[i] {
                p if p >= 0 => models[p as usize] * local_mat,
                _ => local_mat,
            };
            models.push(model);
        }
        models
    }

    /// Палитра скиннинга: `skin = model · inverse_bind` (бинд-поза даёт
    /// единичную палитру — меш без анимации выглядит как авторский).
    pub fn skin_matrices(&self, local: &[LocalTransform]) -> Vec<Mat4> {
        self.model_pose(local)
            .iter()
            .zip(&self.inverse_binds)
            .map(|(m, ib)| m * ib)
            .collect()
    }

    /// Индекс джойнта по имени ноды glTF.
    pub fn joint_index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }
}

/// Что канала анимации двигает.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelTarget {
    Translation,
    Rotation,
    Scale,
}

/// Интерполяция glTF (MVP: CUBICSPLINE грузится как Linear с warn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Step,
    Linear,
}

/// Значения канала: Vec3 для трансформы/масштаба, Quat для ротации.
#[derive(Clone, Debug)]
pub enum ChannelValues {
    Vec3(Vec<Vec3>),
    Quat(Vec<Quat>),
}

/// Один канал клипа: трек ключевых кадров одного свойства одного джойнта.
#[derive(Clone, Debug)]
pub struct Channel {
    pub joint: u16,
    pub target: ChannelTarget,
    pub interp: Interpolation,
    /// Времена ключей по возрастанию (сек).
    pub times: Vec<f32>,
    pub values: ChannelValues,
}

/// Клип анимации: имя, длительность, каналы.
#[derive(Clone, Debug)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    pub channels: Vec<Channel>,
}

impl Clip {
    /// Сэмплирует клип в `out` (заполненный rest-позой): каналы
    /// перезаписывают свои свойства, неанимированные джойнты остаются в rest.
    /// Время клампится на [0, duration].
    pub fn sample(&self, time: f32, out: &mut [LocalTransform]) {
        let t = time.clamp(0.0, self.duration);
        for ch in &self.channels {
            let joint = ch.joint as usize;
            if joint >= out.len() || ch.times.is_empty() {
                continue;
            }
            match (&ch.values, ch.target) {
                (ChannelValues::Vec3(v), ChannelTarget::Translation) => {
                    out[joint].t = sample_vec3(v, &ch.times, t, ch.interp);
                }
                (ChannelValues::Vec3(v), ChannelTarget::Scale) => {
                    out[joint].s = sample_vec3(v, &ch.times, t, ch.interp);
                }
                (ChannelValues::Quat(q), ChannelTarget::Rotation) => {
                    out[joint].r = sample_quat(q, &ch.times, t, ch.interp);
                }
                _ => {} // тип значения не совпал с целью — битый файл, пропуск
            }
        }
    }
}

/// Значение vec3-канала в момент t (кламп за краями ключей).
fn sample_vec3(values: &[Vec3], times: &[f32], t: f32, interp: Interpolation) -> Vec3 {
    match interp {
        // Step: значение «прыгает» в момент ключа и держится до следующего.
        Interpolation::Step => values[step_index(times, t)],
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            values[i].lerp(values[i + 1], alpha)
        }
    }
}

/// Значение quat-канала в момент t (slerp — кратчайшая дуга).
fn sample_quat(values: &[Quat], times: &[f32], t: f32, interp: Interpolation) -> Quat {
    match interp {
        Interpolation::Step => values[step_index(times, t)],
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            values[i].slerp(values[i + 1], alpha)
        }
    }
}

/// Индекс ключа для Step: последний ключ с временем <= t (первый за краем).
fn step_index(times: &[f32], t: f32) -> usize {
    let mut i = 0;
    while i + 1 < times.len() && times[i + 1] <= t {
        i += 1;
    }
    i
}

/// Сегмент ключей под t: (индекс ключа, доля внутри сегмента 0..1).
/// За краями — кламп на первый/последний ключ.
fn key_segment(times: &[f32], t: f32) -> (usize, f32) {
    if t <= times[0] {
        return (0, 0.0);
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return (last - 1, 1.0);
    }
    // Линейный поиск: каналов и ключей в клипе — десятки, сортировка
    // не требуется (glTF хранит времена по возрастанию).
    let mut i = 0;
    while i + 2 < times.len() && times[i + 1] <= t {
        i += 1;
    }
    let span = times[i + 1] - times[i];
    let alpha = if span > 1e-9 { (t - times[i]) / span } else { 0.0 };
    (i, alpha.clamp(0.0, 1.0))
}

/// Кривая фейда (weight = from + (to − from) · ease(progress)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ease {
    Linear,
    /// 3p² − 2p³ — мягкий вход/выход, дефолт кроссфейдов.
    Smoothstep,
}

impl Ease {
    fn apply(self, p: f32) -> f32 {
        match self {
            Ease::Linear => p,
            Ease::Smoothstep => p * p * (3.0 - 2.0 * p),
        }
    }
}

/// Один играющий клип стека.
#[derive(Clone, Copy, Debug)]
pub struct ActiveClip {
    pub clip: usize,
    /// Время внутри клипа (сек, уже с учётом speed; у лупа — wrap).
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
    /// Текущий вес (неаддитивные клипы нормируются на Σ весов).
    pub weight: f32,
    fade: Option<Fade>,
    ease: Ease,
}

#[derive(Clone, Copy, Debug)]
struct Fade {
    from: f32,
    to: f32,
    elapsed: f32,
    dur: f32,
}

/// Контроллер анимации одного объекта: плоский стек играющих клипов.
/// API — как у three.js AnimationMixer и легаси-Animation Unity:
/// `play` с fadeIn, `stop` с fadeOut, `cross_fade` между клипами,
/// `fade_to` для частичных слоёв.
///
/// Контроллер ссылается на клипы по индексу; сами клипы (`&[Clip]`)
/// передаются в `update`/`evaluate` — они принадлежат ассету меша.
#[derive(Clone, Debug)]
pub struct AnimationController {
    active: Vec<ActiveClip>,
    rest: Vec<LocalTransform>,
    /// Кривая новых фейдов.
    ease: Ease,
}

impl AnimationController {
    /// Rest-поза скелета — база: без клипов объект стоит в бинд-позе.
    pub fn new(rest: Vec<LocalTransform>) -> Self {
        AnimationController { active: Vec::new(), rest, ease: Ease::Smoothstep }
    }

    /// Кривая фейдов для последующих fadeIn/fadeOut/cross_fade.
    pub fn set_ease(&mut self, ease: Ease) {
        self.ease = ease;
    }

    /// Играет клип, входя с весом 0→1 за `fade_in` секунд (fade_in = 0 —
    /// мгновенно). Клип, уже находящийся в стеке (в т.ч. выгорающий),
    /// вместо дублирования плавно возвращается к полному весу.
    pub fn play(&mut self, clip: usize, fade_in: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            Self::start_fade(a, a.weight, 1.0, fade_in, self.ease);
            return;
        }
        let mut entry = ActiveClip {
            clip,
            time: 0.0,
            speed: 1.0,
            looping: true,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            fade: None,
            ease: self.ease,
        };
        if fade_in > 0.0 {
            entry.fade = Some(Fade { from: 0.0, to: 1.0, elapsed: 0.0, dur: fade_in });
        }
        self.active.push(entry);
    }

    /// Гасит клип весом →0 за `fade_out` секунд; догоревший удаляется в
    /// `update` (при fade_out = 0 — сразу). Клип не в стеке — no-op.
    pub fn stop(&mut self, clip: usize, fade_out: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            Self::start_fade(a, a.weight, 0.0, fade_out, self.ease);
        }
        if fade_out <= 0.0 {
            self.active.retain(|a| a.weight > 1e-4);
        }
    }

    /// Кроссфейд: `from` гасится, `to` входит — нормированная сумма весов
    /// сохраняется, рывка позы нет.
    pub fn cross_fade(&mut self, from: usize, to: usize, dur: f32) {
        self.stop(from, dur);
        self.play(to, dur);
    }

    /// Плавный перевод веса клипа к произвольному значению (частичный
    /// слой: «верх на 30 %»). Клип не в стеке — no-op.
    pub fn fade_to(&mut self, clip: usize, target: f32, dur: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            Self::start_fade(a, a.weight, target.clamp(0.0, 1.0), dur, self.ease);
        }
    }

    pub fn set_speed(&mut self, clip: usize, speed: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            a.speed = speed;
        }
    }

    pub fn set_looping(&mut self, clip: usize, looping: bool) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            a.looping = looping;
        }
    }

    /// Принудительное время клипа (фототесты: детерминированная поза).
    pub fn set_time(&mut self, clip: usize, time: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            a.time = time;
        }
    }

    /// Гасит весь стек (смена объекта, сброс).
    pub fn stop_all(&mut self, fade_out: f32) {
        let clips: Vec<usize> = self.active.iter().map(|a| a.clip).collect();
        for clip in clips {
            self.stop(clip, fade_out);
        }
    }

    /// Играющие клипы (панель «Анимация»).
    pub fn active_clips(&self) -> &[ActiveClip] {
        &self.active
    }

    /// Шаг стека: время клипов (луп — wrap по длительности, не-луп — кламп
    /// на конце), продвижение фейдов, уборка догоревших.
    pub fn update(&mut self, clips: &[Clip], dt: f32) {
        for a in &mut self.active {
            a.time += a.speed * dt;
            let duration = clips.get(a.clip).map(|c| c.duration).unwrap_or(0.0);
            if duration > 0.0 {
                if a.looping {
                    a.time = a.time.rem_euclid(duration);
                } else {
                    a.time = a.time.min(duration);
                }
            } else {
                a.time = 0.0;
            }
            if let Some(f) = &mut a.fade {
                f.elapsed += dt;
                let p = (f.elapsed / f.dur).min(1.0);
                a.weight = f.from + (f.to - f.from) * a.ease.apply(p);
            }
        }
        self.active.retain(|a| {
            if let Some(f) = &a.fade {
                !(f.elapsed >= f.dur && f.to <= 0.0)
            } else {
                a.weight > 1e-4 // нулевой вес без фейда — мусор в стеке
            }
        });
    }

    fn start_fade(a: &mut ActiveClip, from: f32, to: f32, dur: f32, ease: Ease) {
        a.ease = ease;
        if dur <= 0.0 {
            a.weight = to;
            a.fade = None;
        } else {
            a.fade = Some(Fade { from, to, elapsed: 0.0, dur });
        }
    }

    /// Полный расчёт кадра: сэмпл активных клипов → N-way бленд → палитра
    /// скиннинга. Без клипов с весом — бинд-поза (при rest-инверсах даёт
    /// единичную палитру: меш выглядит как авторский).
    pub fn evaluate(&self, clips: &[Clip], skeleton: &Skeleton, out_skin: &mut Vec<Mat4>) {
        let n = skeleton.num_joints();
        let mut local = self.rest.clone();
        local.resize(n, LocalTransform::default());

        let weighted: Vec<&ActiveClip> = self.active.iter().filter(|a| a.weight > 1e-4).collect();
        if !weighted.is_empty() {
            let mut scratch = vec![LocalTransform::default(); n];
            let mut blend_t = vec![Vec3::ZERO; n];
            let mut blend_s = vec![Vec3::ZERO; n];
            let mut blend_r = vec![Vec4::ZERO; n];
            // Эталон знака кватерниона: без него клип с противоположным
            // знаком (тот же поворот, −q) телепортировал бы бленд через ноль.
            let mut ref_r = vec![Quat::IDENTITY; n];
            let total: f32 = weighted.iter().map(|a| a.weight).sum();

            for (k, a) in weighted.iter().enumerate() {
                // Сэмпл каждого клипа независимо от REST: клип перезаписывает
                // только свои каналы, остальное — rest, бленд усреднит.
                scratch.clear();
                scratch.extend_from_slice(&self.rest);
                scratch.resize(n, LocalTransform::default());
                if let Some(clip) = clips.get(a.clip) {
                    clip.sample(a.time, &mut scratch[..]);
                }
                let w = a.weight / total;
                for j in 0..n {
                    blend_t[j] += scratch[j].t * w;
                    blend_s[j] += scratch[j].s * w;
                    let mut q = scratch[j].r;
                    if k == 0 {
                        ref_r[j] = q;
                    } else if q.dot(ref_r[j]) < 0.0 {
                        q = -q;
                    }
                    blend_r[j] += Vec4::from(q) * w;
                }
            }
            for j in 0..n {
                local[j] = LocalTransform {
                    t: blend_t[j],
                    r: Quat::from_vec4(blend_r[j]).normalize(),
                    s: blend_s[j],
                };
            }
        }
        *out_skin = skeleton.skin_matrices(&local);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec3;
    use std::f32::consts::FRAC_PI_2;

    const TOL: f32 = 1e-4;

    /// Скелет из двух джойнтов (корень → кончик) с единичными бинд-инверсами:
    /// бинд-поза даёт единичную палитру, поворот кончика виден напрямую.
    fn two_joint_skeleton() -> Skeleton {
        Skeleton {
            name: "stick".into(),
            parents: vec![-1, 0],
            names: vec!["Root".into(), "Tip".into()],
            rest_local: vec![LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        }
    }

    /// Клип «поворот кончика вокруг Z от 0 до 90°» за 1 сек.
    fn tip_wave_clip() -> Clip {
        Clip {
            name: "wave".into(),
            duration: 1.0,
            channels: vec![Channel {
                joint: 1,
                target: ChannelTarget::Rotation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::from_rotation_z(FRAC_PI_2)]),
            }],
        }
    }

    fn quat_angle_z(q: Quat) -> f32 {
        q.to_euler(glam::EulerRot::ZYX).0
    }

    /// Rest-трансформ — единичный (конвенция Default).
    #[test]
    fn local_transform_default_is_identity() {
        let l = LocalTransform::default();
        assert_eq!(l.t, Vec3::ZERO);
        assert_eq!(l.r, Quat::IDENTITY);
        assert_eq!(l.s, Vec3::ONE);
    }

    /// local→model: ребёнок наследует трансформ родителя.
    #[test]
    fn skeleton_model_pose_chains_parents() {
        let skel = Skeleton {
            name: "chain".into(),
            parents: vec![-1, 0],
            names: vec!["a".into(), "b".into()],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let local = [
            LocalTransform { t: vec3(1.0, 0.0, 0.0), ..Default::default() },
            LocalTransform { r: Quat::from_rotation_y(FRAC_PI_2), ..Default::default() },
        ];
        let models = skel.model_pose(&local);
        // Ребёнок: перенос родителя × свой поворот.
        let expected = Mat4::from_rotation_translation(
            Quat::from_rotation_y(FRAC_PI_2),
            vec3(1.0, 0.0, 0.0),
        );
        assert!(models[1].abs_diff_eq(expected, TOL));
    }

    /// Палитра = model · inverse_bind; в бинд-позе с единичными инверсами
    /// палитра единичная.
    #[test]
    fn skin_matrices_identity_in_bind_pose() {
        let skel = two_joint_skeleton();
        let local = vec![LocalTransform::default(); 2];
        let skin = skel.skin_matrices(&local);
        for m in &skin {
            assert!(m.abs_diff_eq(Mat4::IDENTITY, TOL));
        }
    }

    /// Линейная интерполяция трансформы: середина между ключами.
    #[test]
    fn clip_sample_linear_translation() {
        let clip = Clip {
            name: "rise".into(),
            duration: 1.0,
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(0.0, 2.0, 0.0)]),
            }],
        };
        let mut pose = [LocalTransform::default()];
        clip.sample(0.5, &mut pose);
        assert!(pose[0].t.abs_diff_eq(vec3(0.0, 1.0, 0.0), TOL));
        clip.sample(0.25, &mut pose);
        assert!(pose[0].t.abs_diff_eq(vec3(0.0, 0.5, 0.0), TOL));
    }

    /// Step-интерполяция держит значение ключа до следующего.
    #[test]
    fn clip_sample_step_holds_key() {
        let clip = Clip {
            name: "blink".into(),
            duration: 2.0,
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Scale,
                interp: Interpolation::Step,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![Vec3::ONE, Vec3::splat(2.0)]),
            }],
        };
        let mut pose = [LocalTransform::default()];
        clip.sample(0.99, &mut pose);
        assert!(pose[0].s.abs_diff_eq(Vec3::ONE, TOL));
        clip.sample(1.0, &mut pose);
        assert!(pose[0].s.abs_diff_eq(Vec3::splat(2.0), TOL));
    }

    /// Slerp ротации: половина пути между 0 и 90° — 45°.
    #[test]
    fn clip_sample_slerp_rotation() {
        let mut pose = [LocalTransform::default(); 2];
        let clip = tip_wave_clip();
        clip.sample(0.5, &mut pose);
        assert!((quat_angle_z(pose[1].r) - FRAC_PI_2 / 2.0).abs() < TOL);
        // Края клампятся: за концом клипа — последний ключ.
        clip.sample(5.0, &mut pose);
        assert!((quat_angle_z(pose[1].r) - FRAC_PI_2).abs() < TOL);
        // Неанимированный джойнт остаётся в rest.
        assert_eq!(pose[0].r, Quat::IDENTITY);
    }

    /// play c fadeIn: вес растёт по кривой и упирается в 1.
    #[test]
    fn controller_play_fades_weight_in() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 1.0);
        assert_eq!(ctrl.active_clips()[0].weight, 0.0);
        ctrl.update(&clips, 0.5);
        let mid = ctrl.active_clips()[0].weight;
        assert!(mid > 0.4 && mid < 0.6, "smoothstep на середине ≈ 0.5: {mid}");
        ctrl.update(&clips, 0.5);
        assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
    }

    /// play без фейда — мгновенный полный вес.
    #[test]
    fn controller_play_without_fade_is_instant() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
        ctrl.update(&clips, 0.016);
        assert_eq!(ctrl.active_clips().len(), 1);
    }

    /// Повторный play того же клипа не плодит дубли в стеке.
    #[test]
    fn controller_play_same_clip_reuses_entry() {
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.5);
        ctrl.play(0, 0.5);
        assert_eq!(ctrl.active_clips().len(), 1);
    }

    /// stop c fadeOut: вес падает, догоревший клип удаляется из стека.
    #[test]
    fn controller_stop_fades_out_and_removes() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.stop(0, 1.0);
        ctrl.update(&clips, 0.5);
        let mid = ctrl.active_clips()[0].weight;
        assert!(mid > 0.4 && mid < 0.6, "{mid}");
        ctrl.update(&clips, 0.5);
        assert!(ctrl.active_clips().is_empty(), "догоревший клип удалён");
    }

    /// cross_fade: входящий и исходящий клипы в сумме дают 1 на всём
    /// протяжении — поза не проваливается в бинд-позу.
    #[test]
    fn controller_cross_fade_keeps_weight_sum() {
        let clips = [tip_wave_clip(), Clip { name: "other".into(), ..tip_wave_clip() }];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.cross_fade(0, 1, 1.0);
        for _ in 0..10 {
            ctrl.update(&clips, 0.1);
            let sum: f32 = ctrl.active_clips().iter().map(|a| a.weight).sum();
            assert!((sum - 1.0).abs() < 1e-3, "сумма весов {sum}");
        }
        ctrl.update(&clips, 0.1);
        let clips_left: Vec<usize> = ctrl.active_clips().iter().map(|a| a.clip).collect();
        assert_eq!(clips_left, vec![1], "исходящий догорел, входящий на полном весе");
    }

    /// Три клипа одновременно: бленд нормируется на Σ весов.
    #[test]
    fn controller_n_way_blend_normalizes() {
        let clips = [
            tip_wave_clip(),
            Clip { name: "b".into(), ..tip_wave_clip() },
            Clip { name: "c".into(), ..tip_wave_clip() },
        ];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.play(1, 0.0);
        ctrl.play(2, 0.0);
        ctrl.fade_to(1, 0.5, 0.0);
        ctrl.fade_to(2, 0.25, 0.0);
        let weights: Vec<f32> = ctrl.active_clips().iter().map(|a| a.weight).collect();
        let total: f32 = weights.iter().sum();
        assert!((total - 1.75).abs() < TOL, "сырые веса 1 + 0.5 + 0.25: {weights:?}");
        // evaluate нормирует: результат не зависит от суммы, а от долей.
        let skel = two_joint_skeleton();
        let mut skin = Vec::new();
        ctrl.evaluate(&clips, &skel, &mut skin);
        assert_eq!(skin.len(), 2, "палитра на каждый джойнт");
        // Доли 1/1.75 и 0.5/1.75 — оба клипа вносят вклад (не NaN, не единица).
        assert!(skin.iter().all(|m| m.to_cols_array().iter().all(|c| c.is_finite())));
    }

    /// Луп: время обертывается по длительности, не-луп клампится в конце.
    #[test]
    fn controller_update_wraps_loop_clamps_once() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.update(&clips, 1.5);
        assert!((ctrl.active_clips()[0].time - 0.5).abs() < TOL, "луп wrap 1.5 → 0.5");

        let mut ctrl2 = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl2.play(0, 0.0);
        ctrl2.set_looping(0, false);
        ctrl2.update(&clips, 2.5);
        assert!((ctrl2.active_clips()[0].time - 1.0).abs() < TOL, "не-луп кламп");
    }

    /// evaluate без клипов — бинд-поза (единичная палитра с I-инверсами).
    #[test]
    fn controller_evaluate_idle_is_bind_pose() {
        let clips = [tip_wave_clip()];
        let skel = two_joint_skeleton();
        let ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        let mut skin = Vec::new();
        ctrl.evaluate(&clips, &skel, &mut skin);
        for m in &skin {
            assert!(m.abs_diff_eq(Mat4::IDENTITY, TOL));
        }
    }

    /// evaluate с клипом на середине: палитра кончика — поворот на 45°
    /// (инперсы единичные, поэтому skin = model).
    #[test]
    fn controller_evaluate_mid_clip_rotates_tip() {
        let clips = [tip_wave_clip()];
        let skel = two_joint_skeleton();
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.set_time(0, 0.5);
        let mut skin = Vec::new();
        ctrl.evaluate(&clips, &skel, &mut skin);
        let tip = skin[1];
        let rotated = tip.transform_point3(vec3(1.0, 0.0, 0.0));
        let expected = vec3((FRAC_PI_2 / 2.0).cos(), (FRAC_PI_2 / 2.0).sin(), 0.0);
        assert!(rotated.abs_diff_eq(expected, 1e-3), "{rotated:?} vs {expected:?}");
        // Корень не тронут.
        assert!(skin[0].abs_diff_eq(Mat4::IDENTITY, TOL));
    }

    /// Линейная кривая фейда даёт честную середину.
    #[test]
    fn controller_linear_ease_is_linear() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.set_ease(Ease::Linear);
        ctrl.play(0, 1.0);
        ctrl.update(&clips, 0.5);
        assert!((ctrl.active_clips()[0].weight - 0.5).abs() < TOL);
    }

    /// stop_all гасит всё; set_time задаёт детерминированную позу.
    #[test]
    fn controller_stop_all_and_set_time() {
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.set_time(0, 0.25);
        assert!((ctrl.active_clips()[0].time - 0.25).abs() < TOL);
        ctrl.stop_all(0.0);
        assert!(ctrl.active_clips().is_empty(), "мгновенный стоп удаляет клип");
    }
}
