//! Слои: LayerMode, AnimLayer, MAX_ANIM_LAYERS, LayeredAnimator (этап R5: механический вынос из anim.rs без изменения логики).
use super::*;
use std::sync::Arc;

/// Кап слоёв на аниматор (0 = база, полнотелая локомоция; 1+ = верх
/// тела/оверлеи). Больше четырёх редактор не даёт создать.
pub const MAX_ANIM_LAYERS: usize = 4;

/// Как слой сочетается с результатом нижних.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerMode {
    /// Перезапись: по своим джойнтам слой заменяет позу нижних
    /// (`lerp` по весу слоя). Режим базы.
    Overwrite,
    /// Аддитив: прибавка смещения от rest-позы (позиция/масштаб — линейно,
    /// поворот — дельта-кватернион поверх текущего).
    Additive,
}

/// Источник движения корня (Этап D): что решило root motion в кадре —
/// клип или бленд-спейс базового слоя. Имя — для маппинга в запись
/// анимационной машины (гейт `root_motion` записи).
#[derive(Clone, Debug, PartialEq)]
pub enum RootMotionSource {
    Clip(String),
    Space(String),
}

/// Слой аниматора: очередь клипов + вес и режим слияния.
#[derive(Clone, Debug)]
pub struct AnimLayer {
    pub controller: AnimationController,
    pub weight: f32,
    pub mode: LayerMode,
    /// nStartBone (51c): слой перезаписывает только эту кость и её
    /// поддерево, а не всё покрытие каналов (Cry-семантика «layer
    /// overwrites joint X and children»). None — как раньше.
    pub start_bone: Option<String>,
    /// Режим перехода нового контента (51e): дефолт Smoothstep —
    /// прежний весовой фейд; Inertialize — аналитическое смещение от
    /// позы+скорости старого контента с экспоненциальным затуханием.
    pub fade_mode: FadeMode,
    /// Активная инерциализация (51e; частное: elapsed копит update,
    /// смещение прикладывает evaluate, по истечении окна — сброс).
    pub(crate) inertial: Option<InertialState>,
}

/// Отложенный старт: ждать, пока активный клип слоя пройдёт нормированную
/// фазу (упрощённый CryEngine CA_START_AT_KEYTIME — переходы локомоции
/// «шаг в шаг»).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingStart {
    pub(crate) layer: usize,
    pub(crate) clip: usize,
    pub(crate) phase: f32,
    pub(crate) fade: f32,
}

/// Аниматор инстанса: слои снизу вверх. Слой 0 — база (создаётся всегда,
/// не удаляется). Один слой с весом 1 в режиме Overwrite = прежний плоский
/// стек бит-в-бит.
#[derive(Debug)]
pub struct LayeredAnimator {
    pub(crate) layers: Vec<AnimLayer>,
    pub(crate) rest: Vec<LocalTransform>,
    pub(crate) pending: Vec<PendingStart>,
    /// События последнего шага `update` (шина мира).
    pub(crate) frame_events: Vec<AnimEventFired>,
    /// Сэмпла кривых последнего шага (51g): шина мира (треки значений
    /// играющих клипов, вес × сэмпл).
    pub(crate) frame_curves: Vec<AnimCurveFired>,
    /// Поз-модификаторы (этапы 32a–32b): aim/look/IK/feetlock — пост-пасс
    /// в evaluate.
    pub modifiers: Vec<crate::pose_mod::PoseModifier>,
    /// Editable, per-character two-bone chains (skeleton-local targets).
    /// Applied after imported modifiers and before joint-angle limits.
    pub rig_ik: Vec<crate::pose_mod::AuthoredIkChain>,
    /// Ordered chains can share parent joints: each runs on the pose
    /// resulting from the previous chain.
    pub rig_multi_ik: Vec<crate::pose_mod::MultiChainIk>,
    /// Authorable grounded feet, resolved against scene physics per frame.
    pub foot_placement: Vec<crate::pose_mod::FootPlacementChain>,
    pub foot_targets: Vec<Option<crate::pose_mod::FootPlacementTarget>>,
    /// Author-controlled rotation envelopes around rest-local orientations.
    pub rig_limits: Vec<crate::pose_mod::JointAngleLimit>,
    /// Editor-only preview of one edited joint. Never serialized as a
    /// scene animation key; cleared when Play starts.
    pub pose_preview: Option<(u16, LocalTransform)>,
    /// Состояния модификаторов, параллельно `modifiers` (сглаживание —
    /// [`crate::pose_mod::PoseState`]). Mutex делает отдельные аниматоры
    /// доступными scoped pose-workers из `extract(&self)`.
    pub(crate) mod_states: std::sync::Mutex<Vec<crate::pose_mod::PoseState>>,
    /// Шаг кадра из последнего `update` (модификаторам нужен dt в evaluate).
    pub(crate) last_dt: f32,
    /// Root motion (32c): двигает ли анимация сущность (тумблер инстанса;
    /// клип со флагом `root_motion` на базе). Выключение — персонаж марширует
    /// на месте.
    pub root_motion: bool,
    /// Дельта корня последнего `update` в локале клипа (метры). Мир
    /// поворачивает её на yaw сущности и прибавляет к трансформу.
    pub root_delta: Vec3,
    /// Дельта yaw корня последнего `update` (рад, 33c): мир прибавляет её
    /// к ориентации сущности (клипы с зашитыми разворотами).
    pub root_yaw_delta: f32,
    /// Параметры бленд-спейсов в единицах осей (32d): ось 0/1. Ставится
    /// скриптами/панелью; ось 0 спейсов с auto_speed перекрывается.
    pub anim_params: [f32; 2],
    /// Авто-параметр: планарная скорость сущности (м/с) — мир подставляет
    /// каждый кадр из фактического перемещения.
    pub auto_speed: f32,
    /// Слитые морф-веса последнего [`LayeredAnimator::evaluate`] (51d):
    /// Mutex: evaluate остаётся `&self` и безопасен для pose-workers.
    /// Мир кладёт их в `Vec<f32>` инстанса.
    pub(crate) morph_frame: std::sync::Mutex<Vec<f32>>,
    /// Кэш поз слоёв между evaluate (51e): по инерциализационным слоям —
    /// предыдущая поза (снимок «откуда» переключения). Растёт лениво.
    pub(crate) pose_cache: std::sync::Mutex<Vec<PoseCache>>,
    skeleton_lod: SkeletonLod,
    /// Per-instance pose cache; only pose sampling is throttled, not playback.
    lod_cache: std::sync::Mutex<AnimationLodCache>,
}

/// Visual update frequency for distant skinned characters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnimationLod {
    #[default]
    Full,
    Half,
    Quarter,
}

impl AnimationLod {
    fn interval(self) -> u64 {
        match self {
            Self::Full => 1,
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }
}

/// Pinned levels bypass camera hysteresis and branch blending.
#[derive(Clone, Copy)]
pub enum AnimationLodSelection {
    Fixed(AnimationLod),
    Distance { metres: f32, near: f32, mid: f32 },
}

impl From<AnimationLod> for AnimationLodSelection {
    fn from(lod: AnimationLod) -> Self {
        Self::Fixed(lod)
    }
}

impl AnimationLodSelection {
    // At 95% the cut branches already follow the parent. Keep this pose through
    // the hysteresis band so switching the palette layout cannot move them.
    fn resolve(
        self,
        previous: impl FnOnce() -> AnimationLod,
    ) -> (AnimationLod, Option<(AnimationLod, f32)>) {
        use AnimationLod::*;
        let (metres, near, mid) = match self {
            Self::Fixed(lod) => return (lod, None),
            Self::Distance { metres, near, mid } => (metres, near, mid),
        };
        if metres >= mid {
            return (Quarter, None);
        }
        let (level, next, threshold, width) = if metres >= near {
            (Half, Quarter, mid, (mid * 0.15).min(mid - near))
        } else {
            (
                Full,
                if near == mid { Quarter } else { Half },
                near,
                near * 0.15,
            )
        };
        if metres <= threshold - width {
            return (level, None);
        }
        let t = (metres - (threshold - width)) / (width * (2. / 3.));
        if t >= 1. {
            let last = previous();
            if last == next || last == Quarter {
                return (next, None);
            }
            return (level, Some((next, 1.)));
        }
        (level, Some((next, t * t * (3. - 2. * t))))
    }
}

/// First visual level at which this branch follows its parent rigidly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BranchLod {
    Lod1,
    Lod2,
}

pub type SkeletonLod = std::collections::BTreeMap<String, BranchLod>;

impl Skeleton {
    /// Parents precede children. A cut applies to the whole subtree, including
    /// children with a later explicit cutoff. Roots always remain active.
    pub fn collapsed_joints(&self, rules: &SkeletonLod, lod: AnimationLod) -> Vec<bool> {
        let mut collapsed = vec![false; self.num_joints()];
        for (i, &parent) in self.parents.iter().enumerate() {
            if parent < 0 || parent as usize >= i {
                continue;
            }
            let rule = self.names.get(i).and_then(|name| rules.get(name));
            collapsed[i] = collapsed[parent as usize]
                || matches!(
                    (lod, rule),
                    (AnimationLod::Half, Some(BranchLod::Lod1)) | (AnimationLod::Quarter, Some(_))
                );
        }
        collapsed
    }
}

/// Keep the mask paired with its pose across the worker/main-thread boundary.
#[derive(Clone, Debug, Default)]
pub struct VisualPose {
    pub local: Vec<LocalTransform>,
    collapsed: Option<Arc<[bool]>>,
    compact: Option<Arc<super::skin_palette::CompactSkinLayout>>,
}

impl VisualPose {
    pub fn has_compact_palette(&self) -> bool {
        self.compact.is_some()
    }

    /// Append the physical GPU block; never materialize an expanded matrix
    /// array on the compact path. JOINTS remain original mesh joint IDs.
    pub fn append_gpu_skin_matrices(&self, skeleton: &Skeleton, out: &mut Vec<Mat4>) -> u32 {
        if let Some(base) = self
            .compact
            .as_ref()
            .and_then(|layout| layout.append(skeleton, &self.local, out))
        {
            return base;
        }
        self.append_dense_gpu_skin_matrices(skeleton, out)
    }

    pub fn append_dense_gpu_skin_matrices(&self, skeleton: &Skeleton, out: &mut Vec<Mat4>) -> u32 {
        skeleton.append_dense_skin_block(
            &self.local,
            self.collapsed.as_deref().unwrap_or_default(),
            out,
        )
    }

    pub fn append_skin_matrices(&self, skeleton: &Skeleton, out: &mut Vec<Mat4>) {
        skeleton.append_masked_skin(
            &self.local,
            self.collapsed.as_deref().unwrap_or_default(),
            out,
        );
    }
}

#[derive(Clone, Debug)]
struct BranchBlendMask {
    source: std::sync::Weak<Skeleton>,
    level: AnimationLod,
    cut: Arc<[bool]>,
}

#[derive(Clone, Debug, Default)]
struct AnimationLodCache {
    frame: u64,
    lod: AnimationLod,
    // Only used in a distance transition. Never blend into the cached pose.
    blend_mask: Option<BranchBlendMask>,
    pose: VisualPose,
    skeleton_ptr: usize,
    // Keep an Arc allocation identity alive across hot reload (no pointer ABA).
    source: std::sync::Weak<Skeleton>,
}

// Duplicate/undo must get independent caches; sharing them would couple poses
// of two different characters.
impl Clone for LayeredAnimator {
    fn clone(&self) -> Self {
        Self {
            layers: self.layers.clone(),
            rest: self.rest.clone(),
            pending: self.pending.clone(),
            frame_events: self.frame_events.clone(),
            frame_curves: self.frame_curves.clone(),
            modifiers: self.modifiers.clone(),
            rig_ik: self.rig_ik.clone(),
            rig_multi_ik: self.rig_multi_ik.clone(),
            foot_placement: self.foot_placement.clone(),
            foot_targets: self.foot_targets.clone(),
            rig_limits: self.rig_limits.clone(),
            skeleton_lod: self.skeleton_lod.clone(),
            pose_preview: self.pose_preview,
            mod_states: std::sync::Mutex::new(self.mod_states.lock().unwrap().clone()),
            last_dt: self.last_dt,
            root_motion: self.root_motion,
            root_delta: self.root_delta,
            root_yaw_delta: self.root_yaw_delta,
            anim_params: self.anim_params,
            auto_speed: self.auto_speed,
            morph_frame: std::sync::Mutex::new(self.morph_frame.lock().unwrap().clone()),
            pose_cache: std::sync::Mutex::new(self.pose_cache.lock().unwrap().clone()),
            // A duplicate must evaluate its own first pose; never copy a
            // cached visual frame from another character.
            lod_cache: std::sync::Mutex::new(AnimationLodCache::default()),
        }
    }
}

impl LayeredAnimator {
    pub fn new(rest: Vec<LocalTransform>) -> Self {
        let base = AnimLayer {
            controller: AnimationController::new(rest.clone()),
            weight: 1.0,
            mode: LayerMode::Overwrite,
            start_bone: None,
            fade_mode: FadeMode::Smoothstep,
            inertial: None,
        };
        LayeredAnimator {
            layers: vec![base],
            rest,
            pending: Vec::new(),
            frame_events: Vec::new(),
            frame_curves: Vec::new(),
            modifiers: Vec::new(),
            rig_ik: Vec::new(),
            rig_multi_ik: Vec::new(),
            foot_placement: Vec::new(),
            foot_targets: Vec::new(),
            rig_limits: Vec::new(),
            skeleton_lod: SkeletonLod::default(),
            pose_preview: None,
            mod_states: std::sync::Mutex::new(Vec::new()),
            last_dt: 0.0,
            root_motion: true,
            root_delta: Vec3::ZERO,
            root_yaw_delta: 0.0,
            anim_params: [0.0; 2],
            auto_speed: 0.0,
            morph_frame: std::sync::Mutex::new(Vec::new()),
            pose_cache: std::sync::Mutex::new(Vec::new()),
            lod_cache: std::sync::Mutex::new(AnimationLodCache::default()),
        }
    }

    /// Заменяет набор модификаторов (загрузка скин-ассета) и заводит им
    /// чистые состояния сглаживания.
    pub fn set_modifiers(&mut self, mods: Vec<crate::pose_mod::PoseModifier>) {
        self.mod_states =
            std::sync::Mutex::new(vec![crate::pose_mod::PoseState::default(); mods.len()]);
        self.modifiers = mods;
    }

    /// Конверсия целей модификаторов в пространство скелета: резолв
    /// целей-сущностей, захват/освежение пинов FeetLock. Мир зовёт каждый
    /// кадр из update; `floor_below` — высота пола под точкой мира
    /// (CPU-рейкаст по TriBvh инстансов, 32b).
    pub fn resolve_targets(
        &self,
        world_inv: &Mat4,
        entity_pos: impl Fn(u64) -> Option<Vec3>,
        floor_below: impl Fn(Vec3) -> Option<f32>,
    ) {
        let mut states = self.mod_states.lock().unwrap();
        for (m, s) in self.modifiers.iter().zip(states.iter_mut()) {
            m.resolve_target(s, world_inv, &entity_pos, &floor_below);
        }
    }

    /// События последнего шага `update` (шина кадра; следующий update
    /// перезаписывает).
    pub fn take_events(&mut self) -> Vec<AnimEventFired> {
        std::mem::take(&mut self.frame_events)
    }

    /// Сэмпла кривых последнего шага (51g): шина кадра (треки значений
    /// играющих клипов — вес хитбокса и т.п.; следующий update
    /// перезаписывает).
    pub fn take_curves(&mut self) -> Vec<AnimCurveFired> {
        std::mem::take(&mut self.frame_curves)
    }

    /// Слитые морф-веса последнего [`LayeredAnimator::evaluate`] (51d):
    /// нормированы в [0..1], длина соответствует морф-каналам играющих
    /// клипов. Меш репадит до числа морфов нулями.
    pub fn morph_frame(&self) -> Vec<f32> {
        self.morph_frame.lock().unwrap().clone()
    }

    /// Narrow lossless playback checkpoint for a standalone visual clip.
    /// Reject pending transitions and gameplay/rig side effects rather than
    /// pretending a phase-only snapshot can restore them.
    pub fn simple_lod_clip<'a>(&'a self, clips: &[Clip]) -> Option<&'a ActiveClip> {
        if self.layers.len() != 1
            || !self.pending.is_empty()
            || self.pose_preview.is_some()
            || !self.modifiers.is_empty()
            || !self.rig_ik.is_empty()
            || !self.rig_multi_ik.is_empty()
            || !self.foot_placement.is_empty()
            || !self.rig_limits.is_empty()
        {
            return None;
        }
        let layer = &self.layers[0];
        if layer.mode != LayerMode::Overwrite
            || layer.weight != 1.0
            || layer.start_bone.is_some()
            || layer.fade_mode != FadeMode::Smoothstep
            || layer.inertial.is_some()
            || !layer.controller.active_spaces().is_empty()
        {
            return None;
        }
        let [active] = layer.controller.active_clips() else {
            return None;
        };
        let clip = clips.get(active.clip)?;
        if active.fade.is_some()
            || active.next.is_some()
            || active.window.is_some()
            || active.weight != 1.0
            || !active.time.is_finite()
            || !active.speed.is_finite()
            || !clip.duration.is_finite()
            || clip.duration <= 0.0
            || active.time < 0.0
            || active.time > clip.duration
            || clip.root_motion
            || clip.sync_group.is_some()
            || !clip.events.is_empty()
            || !clip.curves.is_empty()
            || clip
                .channels
                .iter()
                .any(|c| c.target == ChannelTarget::MorphWeights)
        {
            return None;
        }
        Some(active)
    }

    pub fn layers(&self) -> &[AnimLayer] {
        &self.layers
    }

    pub fn layer(&self, i: usize) -> Option<&AnimLayer> {
        self.layers.get(i)
    }

    pub fn layer_mut(&mut self, i: usize) -> Option<&mut AnimLayer> {
        self.layers.get_mut(i)
    }

    /// Новый слой сверху; `Some(индекс)` или None при капе
    /// [`MAX_ANIM_LAYERS`].
    pub fn add_layer(&mut self, mode: LayerMode, weight: f32) -> Option<usize> {
        if self.layers.len() >= MAX_ANIM_LAYERS {
            return None;
        }
        let controller = AnimationController::new(self.rest.clone());
        self.layers.push(AnimLayer {
            controller,
            weight: weight.clamp(0.0, 1.0),
            mode,
            start_bone: None,
            fade_mode: FadeMode::Smoothstep,
            inertial: None,
        });
        Some(self.layers.len() - 1)
    }

    /// Удаляет слой; слой 0 (база) удалить нельзя — no-op.
    pub fn remove_layer(&mut self, i: usize) {
        if i > 0 && i < self.layers.len() {
            self.pending.retain(|p| p.layer != i);
            self.layers.remove(i);
        }
    }

    /// Этап D (машина .geam на слой): досоздаёт слои, пока индекс `n` не
    /// станет доступен. false — упёрлись в кап `MAX_ANIM_LAYERS`.
    pub fn ensure_layer(&mut self, n: usize) -> bool {
        while self.layers.len() <= n {
            if self.add_layer(LayerMode::Overwrite, 1.0).is_none() {
                return false;
            }
        }
        true
    }

    /// Играет клип на слое (индексы вне диапазона игнорируются).
    ///
    /// Слой с fade_mode Inertialize (51e) и fade_in > 0 «без лерпа»:
    /// снимок старой позы+скорости, старый контент — мгновенно, новый —
    /// сразу; смещение затухает экспоненциально на окне fade_in. Бита
    /// кэша (нет прошлого evaluate) — деградация к обычному фейду.
    pub fn play_on(&mut self, layer: usize, clip: usize, fade_in: f32) {
        // Снимок до заимствования layer_mut (51e): кэш держит прошлый
        // evaluate слоя.
        let n = self.rest.len();
        let snapshot = self.layer_snapshot(layer, n);
        let Some(l) = self.layers.get_mut(layer) else {
            return;
        };
        if l.fade_mode != FadeMode::Inertialize || fade_in <= 1e-3 {
            l.controller.play(clip, fade_in);
            return;
        }
        // Инерциализация (51e): старый контент снимается мгновенно,
        // новый входит сразу, поза слоя склеивается смещением (поза +
        // скорость старта, экспоненциальный кламп) на окне fade_in.
        // Бита кэша — деградация к обычному весовому фейду.
        if let Some((mut from, mut vel, cover)) = snapshot {
            from.resize(n, LocalTransform::default());
            vel.resize(n, JointVel::default());
            l.inertial = Some(InertialState {
                elapsed: 0.0,
                dur: fade_in.clamp(1e-3, 10.0),
                from,
                vel,
                cover,
            });
        }
        l.controller.stop_all(0.0);
        l.controller.play(clip, 0.0);
    }

    /// Снимок инерциализации (51e): кэш позы слоя (последний evaluate) —
    /// поза, скорость и покрытие старого контента. Нет кэша или размера —
    /// None (переход весовым фейдом, прежнее поведение).
    pub(crate) fn layer_snapshot(
        &self,
        layer: usize,
        n: usize,
    ) -> Option<(Vec<LocalTransform>, Vec<JointVel>, Option<Vec<bool>>)> {
        let caches = self.pose_cache.lock().unwrap();
        let c = caches.get(layer)?;
        let prev = c.prev.as_ref()?;
        (prev.len() == n && c.vel.len() == n)
            .then(move || (prev.clone(), c.vel.clone(), c.cover.clone()))
    }

    /// Кэш инерциализации (51e): скорость слоя по паре (прошлый evaluate,
    /// текущий) на шаге `dt`; кэш растёт лениво по слоям. Покрытие
    /// сохраняется вместе с позой (старые зоны каналов — для union на
    /// инерциализационном окне). Возвращает свежую скорость.
    pub(crate) fn feed_layer_cache(
        &self,
        layer: usize,
        pose: &[LocalTransform],
        cover: Option<Vec<bool>>,
        n: usize,
        dt: f32,
    ) -> Vec<JointVel> {
        let mut caches = self.pose_cache.lock().unwrap();
        if caches.len() <= layer {
            let missing = layer + 1 - caches.len();
            caches.extend((0..missing).map(|_| PoseCache::default()));
        }
        let c = &mut caches[layer];
        let vel = match (c.prev.as_ref(), dt > 1e-6) {
            (Some(prev), true) if prev.len() == n => joint_velocity(prev, pose, dt),
            _ => vec![JointVel::default(); n],
        };
        c.vel = vel.clone();
        c.prev = Some(pose.to_vec());
        c.cover = cover;
        vel
    }

    /// Играет секцию монтажа на слое (51a): `sections` — реестр секций
    /// скин-ассета, `section` — индекс старта цепочки (резолв с защитой
    /// от циклов). Инерциализационный слой (51e) — как `play_on`:
    /// мгновенный свич со смещением от старой позы слоя.
    pub fn play_section_on(
        &mut self,
        layer: usize,
        sections: &[ClipSection],
        section: usize,
        fade_in: f32,
    ) {
        let n = self.rest.len();
        let snapshot = self.layer_snapshot(layer, n);
        if let (Some(l), Some(entry)) = (
            self.layers.get_mut(layer),
            resolve_section_chain(sections, section),
        ) {
            if l.fade_mode != FadeMode::Inertialize || fade_in <= 1e-3 {
                l.controller.play_window(entry, fade_in);
                return;
            }
            // Инерциализация монтажа (51e): как play_on — мгновенный
            // свич со склейкой от позы слоя.
            if let Some((mut from, mut vel, cover)) = snapshot {
                from.resize(n, LocalTransform::default());
                vel.resize(n, JointVel::default());
                l.inertial = Some(InertialState {
                    elapsed: 0.0,
                    dur: fade_in.clamp(1e-3, 10.0),
                    from,
                    vel,
                    cover,
                });
            }
            l.controller.stop_all(0.0);
            l.controller.play_window(entry, 0.0);
        }
    }

    /// Жёсткий прыжок в секцию монтажа на слое (51a, аналог
    /// Montage_JumpToSection): играющий клип переключается на месте.
    pub fn jump_section_on(&mut self, layer: usize, sections: &[ClipSection], section: usize) {
        if let (Some(l), Some(entry)) = (
            self.layers.get_mut(layer),
            resolve_section_chain(sections, section),
        ) {
            l.controller.jump_window(entry);
        }
    }

    /// Переветвляет цепочку играющей секции (51a, окно комбо).
    pub fn set_next_section_on(
        &mut self,
        layer: usize,
        clip: usize,
        sections: &[ClipSection],
        next: Option<usize>,
    ) {
        if let Some(l) = self.layers.get_mut(layer) {
            let next = next.and_then(|i| resolve_section_chain(sections, i));
            l.controller.set_next_window(clip, next);
        }
    }

    /// Гасит клип на слое.
    pub fn stop_on(&mut self, layer: usize, clip: usize, fade_out: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.controller.stop(clip, fade_out);
        }
    }

    /// Гасит всю очередь слоя.
    pub fn stop_layer(&mut self, layer: usize, fade_out: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.controller.stop_all(fade_out);
        }
    }

    /// Гасит все слои (сброс, GRAPHON_ANIM=0).
    pub fn stop_all(&mut self, fade_out: f32) {
        for l in &mut self.layers {
            l.controller.stop_all(fade_out);
        }
        self.pending.clear();
    }

    /// Гасит клип везде, где он играет (поиск по всем слоям).
    pub fn stop_clip_everywhere(&mut self, clip: usize, fade_out: f32) {
        for l in &mut self.layers {
            l.controller.stop(clip, fade_out);
        }
        self.pending.retain(|p| p.clip != clip);
    }

    /// Играет бленд-спейс на слое (32d; индексы вне диапазона игнорируются).
    pub fn play_space(&mut self, layer: usize, space: usize, fade_in: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.controller.play_space(space, fade_in);
        }
    }

    /// Гасит бленд-спейс на слое (32d).
    pub fn stop_space(&mut self, layer: usize, space: usize, fade_out: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.controller.stop_space(space, fade_out);
        }
    }

    /// Гасит бленд-спейс во всех слоях, где он играет (32d).
    pub fn stop_space_everywhere(&mut self, space: usize, fade_out: f32) {
        for l in &mut self.layers {
            l.controller.stop_space(space, fade_out);
        }
    }

    /// Параметр бленд-спейсов в единицах осей (32d): ось 0/1.
    pub fn set_anim_param(&mut self, idx: usize, value: f32) {
        if idx < 2 {
            self.anim_params[idx] = value;
        }
    }

    pub fn set_layer_weight(&mut self, layer: usize, weight: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.weight = weight.clamp(0.0, 1.0);
        }
    }

    pub fn set_layer_mode(&mut self, layer: usize, mode: LayerMode) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.mode = mode;
        }
    }

    /// Режим перехода нового контента на слое (51e). Возврат в Smoothstep
    /// гасит активную инерциализацию (окна после смены режима не живут).
    pub fn set_layer_fade_mode(&mut self, layer: usize, mode: FadeMode) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.fade_mode = mode;
            if mode == FadeMode::Smoothstep {
                l.inertial = None;
            }
        }
    }

    /// Отложенный старт клипа на слое: как только верхний активный клип
    /// слоя проходит нормированную фазу `phase` (0..1), клип входит с
    /// фейдом. Активных клипов нет — старт немедленный.
    pub fn start_at_phase(&mut self, layer: usize, clip: usize, phase: f32, fade: f32) {
        if layer >= self.layers.len() {
            return;
        }
        self.pending.push(PendingStart {
            layer,
            clip,
            phase: phase.clamp(0.0, 1.0),
            fade,
        });
    }

    /// Restart the selected clips without carrying editor time or pose history into Play.
    pub fn restart_playback(&mut self) {
        self.last_dt = 0.;
        self.auto_speed = 0.;
        self.root_delta = Vec3::ZERO;
        self.root_yaw_delta = 0.;
        self.pose_preview = None;
        self.pending.clear();
        self.frame_events.clear();
        self.frame_curves.clear();
        self.morph_frame.get_mut().unwrap().clear();
        self.pose_cache.get_mut().unwrap().clear();
        *self.lod_cache.get_mut().unwrap() = AnimationLodCache::default();
        self.mod_states.get_mut().unwrap().fill(Default::default());
        self.foot_targets = vec![None; self.foot_placement.len()];
        for layer in &mut self.layers {
            layer.inertial = None;
            layer.controller.restart_playback();
        }
    }

    /// Детерминированная поза (фототесты): время всех активных клипов всех
    /// слоёв = t, фаза всех активных спейсов = t / длительность спейса
    /// (33a; длительность считается по `clips` + `spaces`).
    pub fn seek(&mut self, t: f32, clips: &[Clip], spaces: &[BlendSpace]) {
        for l in &mut self.layers {
            let indices: Vec<usize> = l.controller.active_clips().iter().map(|c| c.clip).collect();
            for idx in indices {
                l.controller.set_time(idx, t);
            }
            let space_indices: Vec<usize> = l
                .controller
                .active_spaces()
                .iter()
                .map(|s| s.space)
                .collect();
            for idx in space_indices {
                l.controller.set_space_time(idx, t, spaces, clips);
            }
        }
        self.pending.clear();
    }

    /// Шаг всех слоёв + сработка отложенных стартов. `spaces` — бленд-
    /// спейсы скин-ассета (32d); параметры и авто-скорость кладутся в
    /// контроллеры перед шагом. `sync` — часы sync-групп (51f), общие
    /// на мир (члены групп читают фазу, свой тик снят).
    pub fn update(&mut self, clips: &[Clip], spaces: &[BlendSpace], dt: f32, sync: &SyncGroups) {
        self.last_dt = dt;
        // Опорные клипы отложенных стартов: верхний активный клип слоя,
        // время до шага (нормированное) — для детекта пересечения фазы.
        let refs: Vec<(usize, Option<(usize, f32, f32)>)> = self
            .pending
            .iter()
            .map(|p| {
                let r = self.layers.get(p.layer).and_then(|l| {
                    l.controller
                        .active_clips()
                        .last()
                        .and_then(|a| clips.get(a.clip).map(|c| (a.clip, a.time, c.duration)))
                });
                (p.layer, r)
            })
            .collect();

        for l in &mut self.layers {
            l.controller.set_params(self.anim_params);
            l.controller.set_auto_speed(self.auto_speed);
            l.controller.update(clips, spaces, dt, sync);
            // Инерциализация (51e): окно живёт dur — истёкшее состояние
            // гасится, слой рисует новую очередь как есть.
            let expired = if let Some(st) = l.inertial.as_mut() {
                st.elapsed += dt;
                st.elapsed >= st.dur
            } else {
                false
            };
            if expired {
                l.inertial = None;
            }
        }
        // Root motion (32c): дельта корня движущего клипа базы за этот шаг
        // (до отложенных стартов — новый клип ещё с нулевым весом).
        self.root_delta = self.root_motion_delta(clips, spaces, dt, sync);
        // Поворотная часть (33c): зашитые в клип развороты корня.
        self.root_yaw_delta = self.root_motion_yaw_delta(clips, spaces, dt, sync);
        // События слоёв → шина аниматора (с индексом слоя).
        self.frame_events = self
            .layers
            .iter_mut()
            .enumerate()
            .flat_map(|(li, l)| {
                l.controller
                    .take_frame_events()
                    .into_iter()
                    .map(move |(clip, event)| {
                        let time = event.t;
                        AnimEventFired {
                            layer: li,
                            clip,
                            time,
                            event,
                        }
                    })
            })
            .collect();
        // Кривые параметров слоёв → шина аниматора (51g): (слой, клип,
        // имя, значение × вес).
        self.frame_curves = self
            .layers
            .iter_mut()
            .enumerate()
            .flat_map(|(li, l)| {
                l.controller
                    .take_frame_curves()
                    .into_iter()
                    .map(move |(clip, name, value)| AnimCurveFired {
                        layer: li,
                        clip,
                        name,
                        value,
                    })
            })
            .collect();

        let mut fire: Vec<PendingStart> = Vec::new();
        self.pending.retain(|p| {
            let Some((ref_clip, pre_t, dur)) = refs
                .iter()
                .find(|(l, _)| *l == p.layer)
                .and_then(|(_, r)| *r)
            else {
                fire.push(*p); // опоры нет — старт немедленно
                return false;
            };
            if dur <= 0.0 {
                fire.push(*p);
                return false;
            }
            let Some(l) = self.layers.get(p.layer) else {
                return false; // слой удалён — старт отменён
            };
            let post_t = l
                .controller
                .active_clips()
                .iter()
                .find(|a| a.clip == ref_clip)
                .map(|a| a.time);
            let Some(post_t) = post_t else {
                fire.push(*p); // опорный клип закончился — старт
                return false;
            };
            let (pre_n, post_n) = (pre_t / dur, post_t / dur);
            let crossed = if post_n < pre_n {
                // wrap лупа: фаза между pre и 1 или между 0 и post
                p.phase > pre_n || p.phase <= post_n
            } else {
                pre_n < p.phase && post_n >= p.phase
            };
            if crossed {
                fire.push(*p);
                return false;
            }
            true
        });
        for p in fire {
            self.play_on(p.layer, p.clip, p.fade);
        }
        // FeetLock (32b): фаза контакта — окно события `contact_event` на
        // верхнем клипе базового слоя; выход из окна гасит пин (отрыв).
        if self
            .modifiers
            .iter()
            .any(|m| matches!(m, crate::pose_mod::PoseModifier::FeetLock(_)))
        {
            let mut states = self.mod_states.lock().unwrap();
            for (m, s) in self.modifiers.iter().zip(states.iter_mut()) {
                if let crate::pose_mod::PoseModifier::FeetLock(fm) = m {
                    s.contact = self.feet_contact(fm, clips);
                    if !s.contact {
                        s.pin_world = None;
                    }
                }
            }
        }
    }

    /// FeetLock: верхний активный клип базового слоя внутри окна события
    /// контакта (сек; wrap лупа — окно, переходящее через конец клипа).
    pub(crate) fn feet_contact(
        &self,
        m: &crate::pose_mod::FeetLockModifier,
        clips: &[Clip],
    ) -> bool {
        let Some(l) = self.layers.first() else {
            return false;
        };
        let Some(a) = l.controller.active_clips().last() else {
            return false;
        };
        let Some(c) = clips.get(a.clip) else {
            return false;
        };
        c.events
            .iter()
            .any(|e| e.name == m.contact_event && in_contact_window(e.t, e.t_end, a.time))
    }

    /// Root motion (32c): движущий клип — верхний активный клип базового
    /// слоя со флагом `root_motion`, если тумблер инстанса включён.
    pub(crate) fn root_motion_clip<'a>(&self, clips: &'a [Clip]) -> Option<&'a Clip> {
        if !self.root_motion {
            return None;
        }
        let l = self.layers.first()?;
        let a = l.controller.active_clips().last()?;
        let c = clips.get(a.clip)?;
        c.root_motion.then_some(c)
    }

    /// Root motion (33b): движущий спейс — верхний активный спейс базового
    /// слоя при включённом тумблере. Спейс вытесняет клип (сменяемое
    /// решение): проверять ДО [`LayeredAnimator::root_motion_clip`].
    pub(crate) fn root_motion_space(&self, spaces: &[BlendSpace]) -> Option<&ActiveSpace> {
        if !self.root_motion {
            return None;
        }
        let l = self.layers.first()?;
        let s = l.controller.active_spaces().last()?;
        (s.weight > 1e-4 && spaces.get(s.space).is_some()).then_some(s)
    }

    /// Источник движения корня в этом кадре (Этап D): имя движущего клипа
    /// или спейса базового слоя — по ТЕМ ЖЕ гейтам, что решают дельты
    /// (`root_motion_space` вытесняет `root_motion_clip`). Виден извне
    /// крейта: гейт root-motion-флага записи машины (.geam) мапит имя в
    /// запись и глушит применение дельты.
    pub fn root_motion_source_name(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
    ) -> Option<RootMotionSource> {
        if let Some(s) = self.root_motion_space(spaces) {
            let name = spaces.get(s.space)?.name.clone();
            return Some(RootMotionSource::Space(name));
        }
        let c = self.root_motion_clip(clips)?;
        Some(RootMotionSource::Clip(c.name.clone()))
    }

    /// Дельта транляции корня (джойнт 0) движущего клипа за шаг `dt`,
    /// в локале клипа. Wrap лупа — суммой двух сегментов (хвост прошлого
    /// прохода + начало нового). Нет движущего клипа — ноль.
    /// Спейс (33b): взвешенная сумма дельт его сэмплов на общей фазе.
    /// Sync-группа (51f): член группы шёл по «виртуальному темпу» часов
    /// (rate·dt циклов кадра, не speed·dt) — prev достраивается от него.
    pub(crate) fn root_motion_delta(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        dt: f32,
        sync: &SyncGroups,
    ) -> Vec3 {
        if dt <= 0.0 {
            return Vec3::ZERO;
        }
        if let Some(s) = self.root_motion_space(spaces) {
            let bs = spaces.get(s.space).unwrap();
            let dur = bs.duration(clips);
            // Фазовый шаг кадра: у члена группы — темп часов, иначе свой.
            let adv = match (s.phase_source, bs.sync_group.as_deref()) {
                (PhaseSource::Auto, Some(g)) => sync.rate(g) * dt,
                _ => s.speed * dt / dur.max(1e-6),
            };
            let prev_phase = s.phase - adv;
            let mut sum = Vec3::ZERO;
            for (i, w) in s.sample_weights.iter().enumerate() {
                if *w <= 1e-4 {
                    continue;
                }
                let Some(sample) = bs.samples.get(i) else {
                    continue;
                };
                let Some(c) = clips.get(sample.clip) else {
                    continue;
                };
                // Время сэмпла до/после шага (фаза общая, длительность своя).
                let now = s.phase * c.duration;
                let prev = prev_phase * c.duration;
                let mut d = root_translation_at(c, now) - root_translation_at(c, prev.max(0.0));
                if prev < 0.0 && c.duration > 0.0 {
                    d += root_translation_at(c, c.duration)
                        - root_translation_at(c, c.duration + prev);
                }
                sum += *w * d;
            }
            return sum;
        }
        let Some(c) = self.root_motion_clip(clips) else {
            return Vec3::ZERO;
        };
        let l = self.layers.first().unwrap();
        let a = l.controller.active_clips().last().unwrap();
        // Кадр авто-цепочки (51a): время скачком ушло на новое окно,
        // старое время — чужой таймлайн; дельта не начисляется.
        if a.chained {
            return Vec3::ZERO;
        }
        let root = |t: f32| root_translation_at(c, t);
        let t_now = a.time;
        // Шаг таймлайна клипа за кадр: у члена группы (51f) — групповой
        // темп часов × его окно; иначе свой speed·dt.
        let t_prev = match (a.phase_source, c.sync_group.as_deref()) {
            (PhaseSource::Auto, Some(g)) => {
                let len = match a.window {
                    Some((w0, w1)) => (w1 - w0).max(0.0),
                    None => c.duration,
                };
                t_now - len * sync.rate(g) * dt
            }
            _ => t_now - a.speed * dt,
        };
        // Окно секции (51a): wrap внутри окна — те же два сегмента,
        // но с границами окна вместо [0..dur].
        if let Some((w0, w1)) = a.window {
            let len = (w1 - w0).max(0.0);
            let mut delta = root(t_now) - root(t_prev.max(w0));
            if t_prev < w0 && len > 0.0 {
                delta += root(w1) - root(t_prev + len);
            }
            return delta;
        }
        let mut delta = root(t_now) - root(t_prev.max(0.0));
        if t_prev < 0.0 && c.duration > 0.0 {
            // Wrap: [dur+t_prev..dur] прошлого прохода не учтён —
            // прибавляем pos(dur) − pos(dur+t_prev) (pos(0) уже в delta).
            delta += root(c.duration) - root(c.duration + t_prev);
        }
        delta
    }

    /// Дельта yaw корня за шаг (33c): для клипа — разность yaw канала
    /// ротации джойнта 0 (сегменты как у транляции, углы нормированы в
    /// (−π, π]); для спейса — угловое среднее по сэмплам (сменяемое
    /// решение: корректно для близких клипов). Нет канала — ноль.
    pub(crate) fn root_motion_yaw_delta(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        dt: f32,
        sync: &SyncGroups,
    ) -> f32 {
        if dt <= 0.0 {
            return 0.0;
        }
        // Сегмент [from..to] одного клипа.
        let seg = |c: &Clip, from: f32, to: f32| -> f32 {
            wrap_pi(yaw_of(root_rotation_at(c, to)) - yaw_of(root_rotation_at(c, from)))
        };
        // Полная дельта одного клипа с wrap-обработкой.
        let clip_dyaw = |c: &Clip, now: f32, prev: f32| -> f32 {
            let mut d = seg(c, prev.max(0.0), now);
            if prev < 0.0 && c.duration > 0.0 {
                d += seg(c, c.duration + prev, c.duration);
            }
            d
        };
        if let Some(s) = self.root_motion_space(spaces) {
            let bs = spaces.get(s.space).unwrap();
            let dur = bs.duration(clips);
            // Фазовый шаг кадра: у члена группы (51f) — темп часов, иначе
            // свой.
            let adv = match (s.phase_source, bs.sync_group.as_deref()) {
                (PhaseSource::Auto, Some(g)) => sync.rate(g) * dt,
                _ => s.speed * dt / dur.max(1e-6),
            };
            let prev_phase = s.phase - adv;
            let mut sum = 0.0f32;
            for (i, w) in s.sample_weights.iter().enumerate() {
                if *w <= 1e-4 {
                    continue;
                }
                let Some(sample) = bs.samples.get(i) else {
                    continue;
                };
                let Some(c) = clips.get(sample.clip) else {
                    continue;
                };
                let now = s.phase * c.duration;
                let prev = prev_phase * c.duration;
                sum += *w * clip_dyaw(c, now, prev);
            }
            return sum;
        }
        let Some(c) = self.root_motion_clip(clips) else {
            return 0.0;
        };
        let l = self.layers.first().unwrap();
        let a = l.controller.active_clips().last().unwrap();
        // Кадр авто-цепочки (51a): дельта не начисляется.
        if a.chained {
            return 0.0;
        }
        let t_now = a.time;
        // Шаг таймлайна клипа за кадр: у члена группы (51f) — групповой
        // темп часов × его окно; иначе свой speed·dt.
        let t_prev = match (a.phase_source, c.sync_group.as_deref()) {
            (PhaseSource::Auto, Some(g)) => {
                let len = match a.window {
                    Some((w0, w1)) => (w1 - w0).max(0.0),
                    None => c.duration,
                };
                t_now - len * sync.rate(g) * dt
            }
            _ => t_now - a.speed * dt,
        };
        // Окно секции (51a): сегменты по границам окна.
        if let Some((w0, w1)) = a.window {
            let len = (w1 - w0).max(0.0);
            let mut d = seg(c, t_prev.max(w0), t_now);
            if t_prev < w0 && len > 0.0 {
                d += seg(c, t_prev + len, w1);
            }
            return d;
        }
        clip_dyaw(c, t_now, t_prev)
    }

    /// Полный расчёт кадра: слои снизу вверх — очередь слоя даёт локальную
    /// позу (нормированный бленд своих клипов), слияние по покрытию слоя
    /// (объединение джойнтов его играющих клипов), затем поз-модификаторы
    /// (aim/look — этап 32a) и палитра.
    pub fn evaluate(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        out_skin: &mut Vec<Mat4>,
    ) {
        let merged = self.local_pose(clips, spaces, skeleton);
        out_skin.clear();
        skeleton.skin_matrices_append(&merged, out_skin);
    }

    /// Локальная поза после слияния слоёв и поз-модификаторов, без палитры:
    /// то, что видит сцена. Нужна редактору анимации (этап 53): «ключ в
    /// позе» снимает её в момент playhead. Побочки как у `evaluate`
    /// (морф-кадр, кэши слоёв 51e, стоп-кэш FeetLock).
    pub fn local_pose(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
    ) -> Vec<LocalTransform> {
        self.masked_local_pose(clips, spaces, skeleton, &[])
    }

    fn masked_local_pose(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        collapsed: &[bool],
    ) -> Vec<LocalTransform> {
        let mut merged = self.merged_local_pose(clips, spaces, skeleton, collapsed);
        if let Some((joint, transform)) = self.pose_preview {
            if let Some(slot) = merged.get_mut(joint as usize) {
                *slot = transform;
            }
        }
        self.apply_modifiers(&mut merged, skeleton);
        merged
    }

    pub fn skeleton_lod(&self) -> &SkeletonLod {
        &self.skeleton_lod
    }

    pub fn set_skeleton_lod(&mut self, rules: SkeletonLod) {
        self.skeleton_lod = rules;
        *self.lod_cache.get_mut().unwrap() = AnimationLodCache::default();
    }

    pub fn local_pose_lod(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        lod: AnimationLod,
        entity_id: u64,
    ) -> Vec<LocalTransform> {
        self.visual_pose_lod(clips, spaces, skeleton, lod, entity_id)
            .local
    }

    /// Timing, events and root motion continue through update(). Refresh on
    /// every level change, even on a frame that would normally be skipped.
    pub fn visual_pose_lod(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        lod: AnimationLod,
        entity_id: u64,
    ) -> VisualPose {
        self.visual_pose_for_source(clips, spaces, skeleton, None, lod, entity_id)
    }

    /// The renderer uses immutable shared skeleton assets. A Weak pins the
    /// allocation identity without retaining the retired skeleton itself.
    pub fn visual_pose_lod_shared(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Arc<Skeleton>,
        selection: impl Into<AnimationLodSelection>,
        entity_id: u64,
    ) -> VisualPose {
        let (lod, blend) = selection.into().resolve(|| {
            let cache = self.lod_cache.lock().unwrap();
            if cache.pose.local.is_empty() || cache.source.as_ptr() != Arc::as_ptr(skeleton) {
                AnimationLod::Full
            } else {
                cache.lod
            }
        });
        let mut pose =
            self.visual_pose_for_source(clips, spaces, skeleton, Some(skeleton), lod, entity_id);
        if let Some((next, weight)) = blend.filter(|_| !self.skeleton_lod.is_empty()) {
            let mut cache = self.lod_cache.lock().unwrap();
            let mask = match &cache.blend_mask {
                Some(mask)
                    if mask.level == next && mask.source.as_ptr() == Arc::as_ptr(skeleton) =>
                {
                    mask.cut.clone()
                }
                _ => {
                    let mask: Arc<[bool]> =
                        skeleton.collapsed_joints(&self.skeleton_lod, next).into();
                    cache.blend_mask = Some(BranchBlendMask {
                        source: Arc::downgrade(skeleton),
                        level: next,
                        cut: mask.clone(),
                    });
                    mask
                }
            };
            drop(cache);
            for ((local, rest), cut) in pose
                .local
                .iter_mut()
                .zip(&skeleton.rest_local)
                .zip(mask.iter())
            {
                if *cut {
                    *local = lerp_local(*local, *rest, weight);
                }
            }
        }
        pose
    }

    fn visual_pose_for_source(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        source: Option<&Arc<Skeleton>>,
        lod: AnimationLod,
        entity_id: u64,
    ) -> VisualPose {
        let interval = lod.interval();
        if interval == 1 {
            // A near character must never reuse an old distant pose later.
            self.lod_cache.lock().unwrap().pose.local.clear();
            return VisualPose {
                local: self.local_pose(clips, spaces, skeleton),
                collapsed: None,
                compact: None,
            };
        }
        let mut cache = self.lod_cache.lock().unwrap();
        cache.frame = cache.frame.wrapping_add(1);
        let ptr = skeleton as *const Skeleton as usize;
        if cache.lod != lod
            || cache.skeleton_ptr != ptr
            || cache.pose.local.len() != skeleton.num_joints()
        {
            cache.lod = lod;
            cache.skeleton_ptr = ptr;
            cache.source = source.map(Arc::downgrade).unwrap_or_default();
            cache.pose.collapsed = (!self.skeleton_lod.is_empty())
                .then(|| Arc::from(skeleton.collapsed_joints(&self.skeleton_lod, lod)));
            cache.pose.compact = cache.pose.collapsed.as_deref().and_then(|mask| {
                super::skin_palette::CompactSkinLayout::new(skeleton, mask).map(Arc::new)
            });
        } else if cache.frame.wrapping_add(entity_id) % interval != 0 {
            return cache.pose.clone();
        }
        let local = self.masked_local_pose(
            clips,
            spaces,
            skeleton,
            cache.pose.collapsed.as_deref().unwrap_or_default(),
        );
        cache.pose.local.clone_from(&local);
        VisualPose {
            local,
            collapsed: cache.pose.collapsed.clone(),
            compact: cache.pose.compact.clone(),
        }
    }

    /// Слияние слоёв (очередь слоя → покрытие → вес/режим), морф-кадр
    /// (51d) и прибивка корня при root motion (32c/33b). Общая часть
    /// `evaluate` и `local_pose`.
    fn merged_local_pose(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        collapsed: &[bool],
    ) -> Vec<LocalTransform> {
        let n = skeleton.num_joints();
        let mut merged = self.rest.clone();
        merged.resize(n, LocalTransform::default());
        // Additive layers use the same animator rest pose as before.
        // Морф-кадр (51d) пересчитывается с нуля на каждый evaluate.
        self.morph_frame.lock().unwrap().clear();

        for (li, layer) in self.layers.iter().enumerate() {
            if layer.weight <= 1e-4 {
                continue;
            }
            let pose = layer
                .controller
                .evaluate_masked(clips, spaces, n, collapsed);
            let mut pose = pose;
            let mut coverage = layer_coverage(
                layer.controller.active_clips(),
                layer.controller.active_spaces(),
                spaces,
                clips,
                n,
            );
            // nStartBone (51c): покрытие слоя срезается поддеревом кости.
            if let Some(bone) = &layer.start_bone {
                if let Some(bj) = skeleton.names.iter().position(|s| s == bone) {
                    restrict_coverage_to_subtree(&mut coverage, &skeleton.parents, bj);
                }
            }
            // Инерциализация (51e): кэш слоя ведёт скорость к будущим
            // переключениям; активное окно — смещение от старой позы
            // (поза+скорость на старте, экспоненциальный кламп) к целевой.
            if layer.fade_mode == FadeMode::Inertialize {
                // Кэш для следующего свича (51e); свежую скорость в офсет
                // не берём — кик это скорость старого контента на свиче.
                self.feed_layer_cache(li, &pose, Some(coverage.clone()), n, self.last_dt);
            }
            if let Some(st) = &layer.inertial {
                let lam = INERTIAL_RATE / st.dur.max(1e-3);
                let e = (-lam * st.elapsed).exp();
                for j in 0..n {
                    let v = st.vel.get(j).copied().unwrap_or_default();
                    let f = st.from.get(j).copied().unwrap_or_default();
                    pose[j] = inertial_local_pose(f, v, pose[j], st.elapsed, e, lam);
                }
            }
            let w = layer.weight;
            // Инерциализация (51e): на окне слой пишет также зоны старого
            // контента (union покрытий) — смещение тухнет там к целевой
            // позе, иначе снятые каналы рвутся.
            let mut merge_cov = coverage;
            if let Some(st) = &layer.inertial {
                if let Some(old) = &st.cover {
                    for (m, o) in merge_cov.iter_mut().zip(old) {
                        *m |= *o;
                    }
                }
            }
            for j in 0..n {
                if !merge_cov[j] || collapsed.get(j) == Some(&true) {
                    continue;
                }
                match layer.mode {
                    LayerMode::Overwrite => {
                        merged[j] = lerp_local(merged[j], pose[j], w);
                    }
                    LayerMode::Additive => {
                        merged[j] = add_local(
                            merged[j],
                            self.rest.get(j).copied().unwrap_or_default(),
                            pose[j],
                            w,
                        );
                    }
                }
            }
            // Морф-веса слоя (51d): линейное слияние по слоям, как поза
            // (Overwrite — lerp к весам слоя, Additive — прибавка).
            let layer_morphs = layer.controller.morph_weights_frame(clips, spaces);
            if !layer_morphs.is_empty() {
                let mut mw = self.morph_frame.lock().unwrap();
                if mw.len() < layer_morphs.len() {
                    mw.resize(layer_morphs.len(), 0.0);
                }
                for (o, x) in mw.iter_mut().zip(&layer_morphs) {
                    match layer.mode {
                        LayerMode::Overwrite => *o += (x - *o) * w,
                        LayerMode::Additive => *o += x * w,
                    }
                }
            }
        }
        // Нормирование (51d): морф-веса пишутся в диапазоне [0, 1].
        {
            let mut mw = self.morph_frame.lock().unwrap();
            for x in mw.iter_mut() {
                *x = x.clamp(0.0, 1.0);
            }
        }
        // Root motion (32c/33b): движущий клип или спейс на базе — корень
        // прибит по горизонтали к бинд-позе, иначе перемещение посчитается
        // дважды (в позе и в трансформе сущности); вертикаль остаётся (боб).
        if n > 0
            && (self.root_motion_clip(clips).is_some() || self.root_motion_space(spaces).is_some())
        {
            let root_rest = self.rest.first().copied().unwrap_or_default();
            merged[0].t.x = root_rest.t.x;
            merged[0].t.z = root_rest.t.z;
        }
        merged
    }

    /// Пост-пасс поз-модификаторов (32a) поверх слитой позы; общая часть
    /// `evaluate` и `local_pose`.
    pub(crate) fn apply_modifiers(&self, merged: &mut [LocalTransform], skeleton: &Skeleton) {
        if !self.modifiers.is_empty() {
            let dt = self.last_dt;
            let mut states = self.mod_states.lock().unwrap();
            for (m, s) in self.modifiers.iter().zip(states.iter_mut()) {
                m.apply(s, merged, skeleton, dt);
            }
            // FeetLock caches the effector position after imported modifiers.
            if self
                .modifiers
                .iter()
                .any(|m| matches!(m, crate::pose_mod::PoseModifier::FeetLock(_)))
            {
                let models = skeleton.model_pose(merged);
                for (m, s) in self.modifiers.iter().zip(states.iter_mut()) {
                    if let crate::pose_mod::PoseModifier::FeetLock(fm) = m {
                        s.end_skel = fm
                            .chain
                            .last()
                            .and_then(|&j| models.get(j as usize))
                            .map(|mm| mm.w_axis.truncate());
                    }
                }
            }
        }
        crate::pose_mod::apply_authored_ik(merged, skeleton, &self.rig_ik);
        crate::pose_mod::apply_multi_chain_ik(merged, skeleton, &self.rig_multi_ik);
        crate::pose_mod::apply_foot_placement(
            merged,
            skeleton,
            &self.foot_placement,
            &self.foot_targets,
        );
        crate::pose_mod::apply_joint_angle_limits(merged, &skeleton.rest_local, &self.rig_limits);
    }
}
