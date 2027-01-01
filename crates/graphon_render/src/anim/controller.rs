//! AnimationController: игрок, easing, fade, sync-группы, ActiveClip/ActiveSpace (этап R5: механический вынос из anim.rs без изменения логики).
use super::*;

/// Кривая фейда (weight = from + (to − from) · curve(progress)).
/// Дефолт новых фейдов контроллера — [`BlendCurve::Smoothstep`].
#[derive(Clone, Debug, PartialEq)]
pub enum BlendCurve {
    Linear,
    /// 3p² − 2p³ — мягкий вход/выход, дефолт кроссфейдов.
    Smoothstep,
    /// Произвольная кусочно-линейная кривая по ключам (t, value), t
    /// нормирована 0..1. Анимационная машина (.geam) гоняет веса входа/
    /// выхода клипов по таким кривым. Ключи ДОЛЖНЫ быть отсортированы по
    /// t — сортировку делает [`BlendCurve::from_keys`]. Пустой список —
    /// линейно, один ключ — константа.
    Keys(Vec<(f32, f32)>),
}

impl BlendCurve {
    /// Ключи из возможно неотсортированного списка (ассет хранит как угодно).
    pub fn from_keys(mut keys: Vec<(f32, f32)>) -> Self {
        keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        BlendCurve::Keys(keys)
    }

    pub fn apply(&self, p: f32) -> f32 {
        match self {
            BlendCurve::Linear => p,
            BlendCurve::Smoothstep => p * p * (3.0 - 2.0 * p),
            BlendCurve::Keys(keys) => eval_keys_curve(keys, p),
        }
    }
}

/// Кусочно-линейная выборка по ОТСОРТИРОВАННЫМ ключам; за краями — кламп
/// на значение крайнего ключа. 0/1 ключ — константа; пусто — линейно.
fn eval_keys_curve(keys: &[(f32, f32)], p: f32) -> f32 {
    match keys.len() {
        0 => p,
        1 => keys[0].1,
        _ => {
            let p = p.clamp(keys[0].0, keys[keys.len() - 1].0);
            // Первый индекс с t > p: сегмент бленда — [i−1, i].
            let i = keys.partition_point(|k| k.0 <= p);
            let (t0, v0) = keys[i - 1];
            let (t1, v1) = keys[i.min(keys.len() - 1)];
            if (t1 - t0).abs() < 1e-9 {
                v1
            } else {
                v0 + (v1 - v0) * ((p - t0) / (t1 - t0))
            }
        }
    }
}

/// Режим перехода нового контента на слое (51e).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FadeMode {
    /// Классика: вес нового клипа едет по Fade с кривой Ease (дефолт,
    /// прежнее поведение — сцены/фототесты не ломаются).
    #[default]
    Smoothstep,
    /// Инерциализация (51e, UE5): старый контент слоя снимается
    /// мгновенно, новый входит сразу; на окне fade_in слой держит
    /// аналитическое смещение (поза + скорость суставов на старте) с
    /// экспоненциальным затуханием к целевой позе. Переходы action-
    /// контента «без лерпа» — первый кадр stitched, а не взвешен.
    Inertialize,
}

/// Скорость сустава на старте инерциализации (51e).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct JointVel {
    /// Линейная скорость транляции (локал/сек).
    pub t: Vec3,
    /// Угловая скорость (рад/с, ось·величина).
    pub r: Vec3,
    /// Скорость масштаба (1/сек).
    pub s: Vec3,
}

/// Скорость затухания инерциализации (51e): offset дублеет экспонентой
/// exp(−RATE·t/dur) — у конца окна e⁻⁶ ≈ 0.25 % (хвост незаметен).
pub(crate) const INERTIAL_RATE: f32 = 6.0;

/// Окно инерциализации слоя (51e): `elapsed` копит `update`, смещение
/// прикладывает `evaluate`; по `elapsed ≥ dur` состояние гасится.
#[derive(Clone, Debug)]
pub(crate) struct InertialState {
    pub(crate) elapsed: f32,
    pub(crate) dur: f32,
    /// Поза слоя на момент переключения (с кэша evaluate).
    pub(crate) from: Vec<LocalTransform>,
    /// Скорости суставов на момент переключения.
    pub(crate) vel: Vec<JointVel>,
    /// Покрытие СТАРОГО контента (кэш): на окне слой пишет и его джойнты
    /// (смещение тухнет к целевой позе), иначе зоны старых каналов рвутся.
    pub(crate) cover: Option<Vec<bool>>,
}

/// Кэш позы слоя между evaluate (51e): предыдущая поза, скорость и
/// покрытие — снимок для Inertialize-переходов. Заполняется только
/// слоям этого режима.
#[derive(Clone, Debug, Default)]
pub(crate) struct PoseCache {
    pub(crate) prev: Option<Vec<LocalTransform>>,
    pub(crate) vel: Vec<JointVel>,
    pub(crate) cover: Option<Vec<bool>>,
}

/// Источник фазы члена стека (51f): свой тик или фаза sync-группы.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PhaseSource {
    /// Авто (дефолт): у члена есть sync-группа — фаза читается из часов
    /// группы (время = групповая фаза × окно/длительность); группы нет —
    /// своя таймлиния (прежнее поведение членов без группы).
    #[default]
    Auto,
    /// Всегда своя таймлиния, даже при sync-группе на клипе/спейсе —
    /// изоляция члена от групповых часов.
    Own,
}

/// Часы sync-групп (51f): имя группы → нормированная фаза 0..1 и темп.
/// Глобальны на мир — все аниматоры стучат в одни часы («шаг в шаг»,
/// как в UE sync markers); продвигает их мир до тиков аниматоров
/// (World::update → sync_groups_tick). Член группы своего времени
/// не тикает: время = групповая фаза × своё окно/длительность, поэтому
/// вход на бегущие часы — мгновенный снап «шаг в шаг».
#[derive(Clone, Debug, Default)]
pub struct SyncGroups {
    /// Фазы групп 0..1 (ходят по кругу; sync-контент — лупы).
    pub(crate) phases: std::collections::BTreeMap<String, f32>,
    /// Темп группы с последнего шага (циклов/сек): члены достраивают
    /// «виртуальное прошлое» для root motion (prev = now − rate·dt).
    /// Часы не идут — 0: дельты прошлого нулевые.
    pub(crate) rates: std::collections::BTreeMap<String, f32>,
}

impl SyncGroups {
    /// Фаза группы, если часы заведены (был шаг `advance`/`set_phase`);
    /// None — часы не идут, член пока тикает своим временем (фолбэк).
    pub fn phase_of(&self, name: &str) -> Option<f32> {
        self.phases.get(name).map(|p| p.rem_euclid(1.0))
    }

    /// Темп часов группы (циклов/сек) с последнего шага. Нет группы — 0.
    pub fn rate(&self, name: &str) -> f32 {
        self.rates.get(name).copied().unwrap_or(0.0)
    }

    /// Шаг часов группы на `dt`: цикл — максимальная длительность членов
    /// (мир считает по скинам, см. World::sync_groups_tick); фаза wrap
    /// 0..1, темп 1/цикл.
    pub fn advance(&mut self, name: &str, dt: f32, cycle: f32) {
        if cycle <= 0.0 || !cycle.is_finite() {
            return;
        }
        let phase = self.phases.entry(name.to_string()).or_insert(0.0);
        *phase = (*phase + dt / cycle).rem_euclid(1.0);
        self.rates.insert(name.to_string(), 1.0 / cycle);
    }

    /// Ручная фаза группы (фототесты/детерминизм): wrap в 0..1. Темп не
    /// заведён — root motion членов даст нулевые дельты прошлого.
    pub fn set_phase(&mut self, name: &str, phase: f32) {
        self.phases
            .insert(name.to_string(), phase.rem_euclid(1.0).max(0.0));
    }

    /// Имена заведённых часов (панель/дебаг).
    pub fn group_names(&self) -> Vec<String> {
        self.phases.keys().cloned().collect()
    }
}

/// Один играющий клип стека.
#[derive(Clone, Debug)]
pub struct ActiveClip {
    pub clip: usize,
    /// Время внутри клипа (сек, уже с учётом speed; у лупа — wrap).
    /// Секция (51a) держит время в её окне [start..end].
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
    /// Текущий вес (неаддитивные клипы нормируются на Σ весов).
    pub weight: f32,
    /// Entrance duration survives completion of the transient fade.
    pub fade_in: f32,
    /// Окно секции (51a): [start..end] в клип-локальных секундах.
    /// None — играет целый клип (границы [0..duration]).
    pub window: Option<(f32, f32)>,
    pub(crate) fade: Option<Fade>,
    pub(crate) ease: BlendCurve,
    /// Разрешённый хвост цепочки секций (51a): авто-переход по концу окна
    /// не-лупа. None — конец окна держит последний кадр.
    pub(crate) next: Option<Box<SectionRef>>,
    /// Кадр переключения на следующее звено цепочки — root motion за кадр
    /// не начисляется (старое время — чужой таймлайн).
    pub(crate) chained: bool,
    /// Первый кадр окна (после play/jump/цепочки): события на границе
    /// старта окна срабатывают сразу.
    pub(crate) fresh: bool,
    /// Источник фазы (51f): [`PhaseSource`].
    pub phase_source: PhaseSource,
    /// Читал ли член групповые часы на прошлом шаге (51f): вход на часы —
    /// кадр с этим флагом молчит по событиям (снеп «шаг в шаг» не зажигает
    /// хвост событий между 0 и точкой входа).
    pub(crate) synced: bool,
}

impl ActiveClip {
    pub fn fading_out(&self) -> bool {
        self.fade.is_some_and(|fade| fade.to <= 0.)
    }
}

/// Играющий бленд-спейс (32d): все сэмплы синхронны по нормированной фазе
/// (0..1 — доля длительности спейса), веса сэмплов решаются параметрами
/// каждый кадр. В стек бленда входит как один «клип» с весом `weight`.
#[derive(Clone, Debug)]
pub struct ActiveSpace {
    pub space: usize,
    /// Нормированная фаза 0..1 (у лупа — wrap).
    pub phase: f32,
    pub speed: f32,
    pub looping: bool,
    /// Вес спейса в стеке (фейд; нормируется вместе с клипами).
    pub weight: f32,
    fade_in: f32,
    /// Веса сэмплов последнего solve (сумма = 1; панель/дебаг).
    pub sample_weights: Vec<f32>,
    pub(crate) fade: Option<Fade>,
    pub(crate) ease: BlendCurve,
    /// Источник фазы (51f): [`PhaseSource`] — у спейса с sync-группой
    /// нормированная фаза читается из часов группы (сэмплы и так играют
    /// на «общей фазе» — групповая — их бейзлайн).
    pub phase_source: PhaseSource,
    /// Читал ли спейс часы группы на прошлом шаге (51f; как у ActiveClip).
    pub(crate) synced: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Fade {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) elapsed: f32,
    pub(crate) dur: f32,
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
    pub(crate) active: Vec<ActiveClip>,
    /// Играющие бленд-спейсы (32d) — параллельно стеку клипов.
    pub(crate) active_spaces: Vec<ActiveSpace>,
    /// Параметры спейсов в ЕДИНИЦАХ ОСЕЙ (м/с, градусы…); ось 0/1.
    pub(crate) params: [f32; 2],
    /// Авто-параметр: планарная скорость сущности (м/с) — мир подставляет
    /// каждый кадр; перекрывает параметр 0 у спейсов с auto_speed.
    pub(crate) auto_speed: f32,
    pub(crate) rest: Vec<LocalTransform>,
    /// Кривая новых фейдов (по умолчанию Smoothstep; кривые «Анимационной
    /// машины» (.geam) задаются явно в `play_full`/`stop_curved`).
    pub(crate) ease: BlendCurve,
    /// События последнего шага `update` (забираются `take_frame_events`).
    pub(crate) frame_events: Vec<(usize, AnimEvent)>,
    /// Сэмпла кривых последнего шага (51g): (клип, имя, значение × вес),
    /// забираются `take_frame_curves`.
    pub(crate) frame_curves: Vec<(usize, String, f32)>,
}

impl AnimationController {
    pub(super) fn restart_playback(&mut self) {
        self.frame_events.clear();
        self.frame_curves.clear();
        self.active.retain(|a| !a.fading_out());
        for a in &mut self.active {
            a.time = a.window.map_or(0.0, |w| w.0);
            a.synced = false;
            a.chained = false;
            a.fresh = a.window.is_some();
            a.weight = 0.;
            Self::start_fade(a, 0., 1., a.fade_in, a.ease.clone());
        }
        self.active_spaces
            .retain(|s| !s.fade.is_some_and(|fade| fade.to <= 0.));
        for space in &mut self.active_spaces {
            space.phase = 0.;
            space.synced = false;
            space.sample_weights.clear();
            space.weight = 0.;
            Self::start_fade_space(space, 0., 1., space.fade_in, space.ease.clone());
        }
    }

    /// Rest-поза скелета — база: без клипов объект стоит в бинд-позе.
    pub fn new(rest: Vec<LocalTransform>) -> Self {
        AnimationController {
            active: Vec::new(),
            active_spaces: Vec::new(),
            params: [0.0; 2],
            auto_speed: 0.0,
            rest,
            ease: BlendCurve::Smoothstep,
            frame_events: Vec::new(),
            frame_curves: Vec::new(),
        }
    }

    /// Кривая фейдов для последующих fadeIn/fadeOut/cross_fade
    /// (клипы «Анимационной машины» несут свои кривые в записи .geam).
    pub fn set_ease(&mut self, ease: BlendCurve) {
        self.ease = ease;
    }

    /// Играет клип, входя с весом 0→1 за `fade_in` секунд (fade_in = 0 —
    /// мгновенно). Клип, уже находящийся в стеке (в т.ч. выгорающий),
    /// вместо дублирования плавно возвращается к полному весу.
    pub fn play(&mut self, clip: usize, fade_in: f32) {
        self.play_full(clip, fade_in, self.ease.clone(), true);
    }

    /// Играет клип с ЯВНОЙ кривой входа и флагом лупа — запись
    /// «Анимационной машины» (.geam): вес 0→1 за `fade_in` секунд по
    /// `curve`, looping задаётся сразу (не-луп по концу держит последний
    /// кадр). Клип в стеке — возвращается к полному весу по той же кривой.
    pub fn play_full(&mut self, clip: usize, fade_in: f32, curve: BlendCurve, looping: bool) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            a.looping = looping;
            a.fade_in = fade_in;
            Self::start_fade(a, a.weight, 1.0, fade_in, curve);
            return;
        }
        let mut entry = ActiveClip {
            clip,
            time: 0.0,
            speed: 1.0,
            looping,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            window: None,
            fade_in,
            fade: None,
            ease: curve.clone(),
            next: None,
            chained: false,
            fresh: false,
            phase_source: PhaseSource::Auto,
            synced: false,
        };
        if fade_in > 0.0 {
            entry.fade = Some(Fade {
                from: 0.0,
                to: 1.0,
                elapsed: 0.0,
                dur: fade_in,
            });
        }
        self.active.push(entry);
    }

    /// Играет СЕКЦИЮ клипа (51a): окно [start..end] клип-локального
    /// времени, не-луп (конец окна — авто-переход на `chain.next` или
    /// держит последний кадр). Уже играющий тот же клип (в т.ч. чужая
    /// секция) переприцеливается: окно и время меняются, вес плавно
    /// возвращается к полному. Клип с двумя секциями одновременно не
    /// блендится — секции одного клипа суть один таймлайн (как у
    /// Montage UE).
    pub fn play_window(&mut self, entry: SectionRef, fade_in: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == entry.clip) {
            a.fade_in = fade_in;
            a.window = Some(entry.window);
            a.time = entry.window.0;
            a.next = entry.next;
            a.fresh = true;
            a.chained = false;
            Self::start_fade(a, a.weight, 1.0, fade_in, self.ease.clone());
            return;
        }
        let mut active = ActiveClip {
            clip: entry.clip,
            time: entry.window.0,
            speed: 1.0,
            looping: false,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            window: Some(entry.window),
            fade_in,
            fade: None,
            ease: self.ease.clone(),
            next: entry.next,
            chained: false,
            fresh: true,
            phase_source: PhaseSource::Auto,
            synced: false,
        };
        if fade_in > 0.0 {
            active.fade = Some(Fade {
                from: 0.0,
                to: 1.0,
                elapsed: 0.0,
                dur: fade_in,
            });
        }
        self.active.push(active);
    }

    /// Жёсткий прыжок в секцию (51a, аналог Montage_JumpToSection UE):
    /// играющий клип переключается на месте (вес/фейды не трогаются),
    /// время — на старт окна. Не играющий — мгновенный старт.
    pub fn jump_window(&mut self, entry: SectionRef) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == entry.clip) {
            a.window = Some(entry.window);
            a.time = entry.window.0;
            a.next = entry.next;
            a.looping = false;
            a.fresh = true;
            a.chained = false;
            return;
        }
        self.play_window(entry, 0.0);
    }

    /// Переветвление цепочки в рантайме (51a, окно комбо): у играющей
    /// секции клипа `clip` заменяется следующее звено (None — конец
    /// держит последний кадр). Клип не в стеке — no-op.
    pub fn set_next_window(&mut self, clip: usize, next: Option<SectionRef>) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            a.next = next.map(Box::new);
        }
    }

    /// Гасит клип весом →0 за `fade_out` секунд; догоревший удаляется в
    /// `update` (при fade_out = 0 — сразу). Клип не в стеке — no-op.
    pub fn stop(&mut self, clip: usize, fade_out: f32) {
        self.stop_curved(clip, fade_out, self.ease.clone());
    }

    /// Гасит клип весом →0 за `fade_out` секунд по ЯВНОЙ кривой — выход
    /// записи «Анимационной машины» (.geam): остальные активные клипы
    /// машина гасит каждый по СВОЕЙ кривой fade_out. Догоревший удаляется
    /// в `update` (при fade_out = 0 — сразу). Клип не в стеке — no-op.
    pub fn stop_curved(&mut self, clip: usize, fade_out: f32, curve: BlendCurve) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            Self::start_fade(a, a.weight, 0.0, fade_out, curve);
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
            Self::start_fade(a, a.weight, target.clamp(0.0, 1.0), dur, self.ease.clone());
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
    /// Секция (51a): время клампится в окно.
    pub fn set_time(&mut self, clip: usize, time: f32) {
        if let Some(a) = self.active.iter_mut().find(|a| a.clip == clip) {
            a.time = match a.window {
                Some((w0, w1)) => time.clamp(w0, w1),
                None => time,
            };
        }
    }

    /// Гасит весь стек (смена объекта, сброс).
    pub fn stop_all(&mut self, fade_out: f32) {
        let clips: Vec<usize> = self.active.iter().map(|a| a.clip).collect();
        for clip in clips {
            self.stop(clip, fade_out);
        }
        let spaces: Vec<usize> = self.active_spaces.iter().map(|s| s.space).collect();
        for space in spaces {
            self.stop_space(space, fade_out);
        }
    }

    /// Играет бленд-спейс (32d), входя с весом 0→1 за `fade_in` (0 —
    /// мгновенно). Уже играющий — плавно возвращается к полному весу.
    pub fn play_space(&mut self, space: usize, fade_in: f32) {
        self.play_space_full(space, fade_in, self.ease.clone());
    }

    /// Играет бленд-спейс с ЯВНОЙ кривой входа — запись «Анимационной
    /// машины» (.geam, Этап D): вес 0→1 за `fade_in` по `curve`. Спейс
    /// всегда loop (решение Этапа D: auto-next по спейсам не делаем).
    pub fn play_space_full(&mut self, space: usize, fade_in: f32, curve: BlendCurve) {
        if let Some(s) = self.active_spaces.iter_mut().find(|s| s.space == space) {
            s.fade_in = fade_in;
            Self::start_fade_space(s, s.weight, 1.0, fade_in, curve);
            return;
        }
        let mut entry = ActiveSpace {
            space,
            phase: 0.0,
            speed: 1.0,
            looping: true,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            fade_in,
            sample_weights: Vec::new(),
            fade: None,
            ease: curve.clone(),
            phase_source: PhaseSource::Auto,
            synced: false,
        };
        if fade_in > 0.0 {
            entry.fade = Some(Fade {
                from: 0.0,
                to: 1.0,
                elapsed: 0.0,
                dur: fade_in,
            });
        }
        self.active_spaces.push(entry);
    }

    /// Гасит бленд-спейс весом →0 (0 — сразу). Не играющий — no-op.
    pub fn stop_space(&mut self, space: usize, fade_out: f32) {
        self.stop_space_curved(space, fade_out, self.ease.clone());
    }

    /// Гасит бленд-спейс по ЯВНОЙ кривой — выход записи машины (.geam):
    /// вес →0 за `fade_out` по `curve` (вес = from + (to−from)·ease(p)).
    pub fn stop_space_curved(&mut self, space: usize, fade_out: f32, curve: BlendCurve) {
        if let Some(s) = self.active_spaces.iter_mut().find(|s| s.space == space) {
            Self::start_fade_space(s, s.weight, 0.0, fade_out, curve);
        }
        if fade_out <= 0.0 {
            self.active_spaces.retain(|s| s.weight > 1e-4);
        }
    }

    /// Параметры спейсов в единицах осей (ось 0/1).
    pub fn set_params(&mut self, params: [f32; 2]) {
        self.params = params;
    }

    /// Авто-параметр: планарная скорость сущности (м/с); мир зовёт каждый
    /// кадр. Перекрывает параметр 0 у спейсов с auto_speed.
    pub fn set_auto_speed(&mut self, speed: f32) {
        self.auto_speed = speed.max(0.0);
    }

    /// Играющие спейсы (панель «Анимация»).
    pub fn active_spaces(&self) -> &[ActiveSpace] {
        &self.active_spaces
    }

    /// Принудительная фаза спейса (фототесты): `t` — секунды от начала
    /// (фаза = t / длительность спейса, кламп 0..1).
    pub fn set_space_time(&mut self, space: usize, t: f32, spaces: &[BlendSpace], clips: &[Clip]) {
        if let Some(s) = self.active_spaces.iter_mut().find(|s| s.space == space) {
            let dur = spaces.get(space).map(|b| b.duration(clips)).unwrap_or(0.0);
            s.phase = if dur > 0.0 {
                (t / dur).clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
    }

    pub(crate) fn start_fade_space(
        s: &mut ActiveSpace,
        from: f32,
        to: f32,
        dur: f32,
        ease: BlendCurve,
    ) {
        s.ease = ease;
        if dur <= 0.0 {
            s.weight = to;
            s.fade = None;
        } else {
            s.fade = Some(Fade {
                from,
                to,
                elapsed: 0.0,
                dur,
            });
        }
    }

    /// Играющие клипы (панель «Анимация»).
    pub fn active_clips(&self) -> &[ActiveClip] {
        &self.active
    }

    /// События последнего шага `update` (клип, событие) — шина одного
    /// вызова: следующий `update` перезаписывает.
    pub fn take_frame_events(&mut self) -> Vec<(usize, AnimEvent)> {
        std::mem::take(&mut self.frame_events)
    }

    /// Сэмпла кривых последнего шага (51g): (клип, имя, значение) —
    /// значение уже умножено на вес клипа; забираются как события.
    pub fn take_frame_curves(&mut self) -> Vec<(usize, String, f32)> {
        std::mem::take(&mut self.frame_curves)
    }

    /// Шаг стека: время клипов (луп — wrap по длительности, не-луп — кламп
    /// на конце), продвижение фейдов, уборка догоревших, детект событий.
    /// Спейсы (32d): фаза, solve весов параметрами, события сэмплов
    /// с весом > 0.5. `sync` — часы sync-групп (51f): члены групп читают
    /// групповую фазу (свой тик снят).
    pub fn update(&mut self, clips: &[Clip], spaces: &[BlendSpace], dt: f32, sync: &SyncGroups) {
        let mut fired: Vec<(usize, AnimEvent)> = Vec::new();
        // Кривые параметров (51g): сэмпл трека значения × вес клипа.
        let mut curves_fired: Vec<(usize, String, f32)> = Vec::new();
        for a in &mut self.active {
            let prev = a.time;
            let duration = clips.get(a.clip).map(|c| c.duration).unwrap_or(0.0);
            // Границы игры (51a): окно секции или целый клип.
            let (w0, w1) = match a.window {
                Some((s, e)) if duration > 0.0 => (s.min(duration), e.min(duration)),
                _ => (0.0, duration),
            };
            // Sync-группа (51f): часы идут по миру, время члена читает
            // групповую фазу × окно игры — свой тик (speed·dt) снят.
            // Не-луп член клампится на конце окна (как свой тик); секции
            // группируют лупы, но семантика держит и для них.
            let bind = match (
                a.phase_source,
                clips.get(a.clip).and_then(|c| c.sync_group.as_deref()),
            ) {
                (PhaseSource::Auto, Some(g)) => sync.phase_of(g),
                _ => None,
            };
            let sync_jump = match bind {
                Some(p) => {
                    let len = (w1 - w0).max(0.0);
                    if duration > 0.0 && len > 0.0 {
                        a.time = if a.looping {
                            w0 + len * p
                        } else {
                            (w0 + len * p).min(w1)
                        };
                    } else {
                        a.time = 0.0;
                    }
                    !a.synced
                }
                None => {
                    a.time += a.speed * dt;
                    if duration > 0.0 {
                        if a.looping {
                            let len = w1 - w0;
                            a.time = if len > 0.0 {
                                (a.time - w0).rem_euclid(len) + w0
                            } else {
                                w0
                            };
                        } else {
                            a.time = a.time.min(w1);
                        }
                    } else {
                        a.time = 0.0;
                    }
                    false
                }
            };
            a.synced = bind.is_some();
            if let Some(f) = &mut a.fade {
                f.elapsed += dt;
                let p = (f.elapsed / f.dur).min(1.0);
                a.weight = f.from + (f.to - f.from) * a.ease.apply(p);
            }
            if a.weight > 1e-4 && !sync_jump {
                // Первый кадр чтения часов (51f): вход на середину фазы —
                // время скачком на чужой таймлайн, хвост событий между 0 и
                // точкой входа молчит (пересечения снова ловятся дальше).
                if let Some(clip) = clips.get(a.clip) {
                    for ev in &clip.events {
                        // Секции (51a): события вне окна молчат; на первом
                        // кадре окна события ровно на старте срабатывают.
                        if ev.t < w0 || ev.t > w1 {
                            continue;
                        }
                        if a.fresh && prev <= w0 {
                            if ev.t >= w0 && ev.t <= a.time {
                                fired.push((a.clip, ev.clone()));
                            }
                        } else if event_fired(prev, a.time, ev.t, a.looping) {
                            fired.push((a.clip, ev.clone()));
                        }
                    }
                }
            }
            // Кривые параметров (51g): вес хитбокса и т.п. — сэмпл трека
            // в текущем времени (луп/секции уже нормализовали), × вес
            // клипа. Бинд-кадр sync-группы (sig. `sync_jump`) молчит только
            // по событиям — значение кривой обязано быть актуальным сразу.
            if a.weight > 1e-4 {
                if let Some(clip) = clips.get(a.clip) {
                    for curve in &clip.curves {
                        let v = sample_f32(&curve.values, &curve.times, a.time) * a.weight;
                        curves_fired.push((a.clip, curve.name.clone(), v));
                    }
                }
            }
            a.fresh = false;
        }
        // Авто-цепочка секций (51a): не-луп дошёл до конца окна — переключаемся
        // на следующее звено цепочки на месте (вес/фейды не трогаются; кадр
        // сэмплирован в конце старого окна, root motion за кадр гасится).
        for a in &mut self.active {
            if a.chained {
                a.chained = false;
            }
            let duration = clips.get(a.clip).map(|c| c.duration).unwrap_or(0.0);
            let Some((_, w1)) = a.window else { continue };
            if duration <= 0.0 || a.looping || a.time < w1 - 1e-4 {
                continue;
            }
            let Some(next) = a.next.take() else { continue };
            a.clip = next.clip;
            a.window = Some(next.window);
            a.time = next.window.0;
            a.next = next.next;
            a.chained = true;
            a.fresh = true;
        }
        self.active.retain(|a| {
            if let Some(f) = &a.fade {
                !(f.elapsed >= f.dur && f.to <= 0.0)
            } else {
                a.weight > 1e-4 // нулевой вес без фейда — мусор в стеке
            }
        });
        // Спейсы (32d): фаза (wrap/кламп по длительности спейса), фейд,
        // веса сэмплов из параметров, события сэмплов тяжелее 0.5.
        // Sync-группа (51f): фаза члена — групповая (сэмплы и так играют
        // на «общей фазе» — групповая фаза их бейзлайн); свой темп
        // (speed·dt/dur) снят.
        for i in 0..self.active_spaces.len() {
            let s = &mut self.active_spaces[i];
            let prev_phase = s.phase;
            let dur = spaces
                .get(s.space)
                .map(|b| b.duration(clips))
                .unwrap_or(0.0);
            let bind = match (
                s.phase_source,
                spaces.get(s.space).and_then(|b| b.sync_group.as_deref()),
            ) {
                (PhaseSource::Auto, Some(g)) => sync.phase_of(g),
                _ => None,
            };
            let sync_jump = match bind {
                Some(p) => {
                    s.phase = p;
                    !s.synced
                }
                None => {
                    if dur > 0.0 {
                        s.phase += s.speed * dt / dur;
                        if s.looping {
                            s.phase = s.phase.rem_euclid(1.0);
                        } else {
                            s.phase = s.phase.min(1.0);
                        }
                    } else {
                        s.phase = 0.0;
                    }
                    false
                }
            };
            s.synced = bind.is_some();
            if let Some(f) = &mut s.fade {
                f.elapsed += dt;
                let p = (f.elapsed / f.dur).min(1.0);
                s.weight = f.from + (f.to - f.from) * s.ease.apply(p);
            }
            let (params, weight) = (self.params, s.weight);
            let Some(bs) = spaces.get(s.space) else {
                continue;
            };
            let p = [
                if bs.auto_speed {
                    self.auto_speed
                } else {
                    params[0]
                },
                params[1],
            ];
            bs.solve_into(p, &mut s.sample_weights);
            if weight <= 1e-4 || sync_jump {
                continue;
            }
            // События constituent-клипов (MVP): только сэмплы с весом > 0.5
            // — звук шага не должен играть у полусмешанного клипа. Первый
            // кадр чтения часов (51f) молчит: снеп на чужую фазу.
            for (j, w) in s.sample_weights.iter().enumerate() {
                if *w <= 0.5 {
                    continue;
                }
                let Some(sample) = bs.samples.get(j) else {
                    continue;
                };
                let Some(clip) = clips.get(sample.clip) else {
                    continue;
                };
                let (prev_t, now_t) = (prev_phase * clip.duration, s.phase * clip.duration);
                for ev in &clip.events {
                    if event_fired(prev_t, now_t, ev.t, s.looping) {
                        fired.push((sample.clip, ev.clone()));
                    }
                }
            }
        }
        self.frame_events = fired;
        // Кривые параметров (51g) — шина кадра, забирается после тика.
        self.frame_curves = curves_fired;
        self.active_spaces.retain(|s| {
            if let Some(f) = &s.fade {
                !(f.elapsed >= f.dur && f.to <= 0.0)
            } else {
                s.weight > 1e-4
            }
        });
    }

    pub(crate) fn start_fade(a: &mut ActiveClip, from: f32, to: f32, dur: f32, ease: BlendCurve) {
        a.ease = ease;
        if dur <= 0.0 {
            a.weight = to;
            a.fade = None;
        } else {
            a.fade = Some(Fade {
                from,
                to,
                elapsed: 0.0,
                dur,
            });
        }
    }

    /// Полный расчёт кадра: сэмпл активных клипов и спейсов → N-way бленд →
    /// палитра скиннинга. Без клипов с весом — бинд-поза (при rest-инверсах
    /// даёт единичную палитру: меш выглядит как авторский).
    pub fn evaluate(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
        out_skin: &mut Vec<Mat4>,
    ) {
        let local = self.evaluate_local(clips, spaces, skeleton.num_joints());
        out_skin.clear();
        skeleton.skin_matrices_append(&local, out_skin);
    }

    /// Локальная поза стека (без палитры): rest + нормированная сумма
    /// активных клипов и спейсов, длина = `num_joints`. Её сливает
    /// [`LayeredAnimator`].
    pub fn evaluate_local(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        num_joints: usize,
    ) -> Vec<LocalTransform> {
        self.evaluate_masked(clips, spaces, num_joints, &[])
    }

    pub(super) fn evaluate_masked(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        n: usize,
        collapsed: &[bool],
    ) -> Vec<LocalTransform> {
        let mut local = self.rest.clone();
        local.resize(n, LocalTransform::default());

        // Sum the weights without allocating a sampled pose for every source.
        // An absent clip still contributes rest, matching the legacy blender.
        let clip_weight: f32 = self
            .active
            .iter()
            .filter(|a| a.weight > 1e-4)
            .map(|a| a.weight)
            .sum();
        let space_weight: f32 = self
            .active_spaces
            .iter()
            .filter(|s| {
                s.weight > 1e-4
                    && spaces.get(s.space).is_some_and(|bs| {
                        s.sample_weights.iter().enumerate().any(|(i, weight)| {
                            *weight > 1e-4
                                && bs
                                    .samples
                                    .get(i)
                                    .is_some_and(|sample| clips.get(sample.clip).is_some())
                        })
                    })
            })
            .map(|s| s.weight)
            .sum();
        let total = clip_weight + space_weight;
        if total <= 1e-6 {
            return local;
        }

        let mut scratch = local.clone();
        let mut blend_t = vec![Vec3::ZERO; n];
        let mut blend_s = vec![Vec3::ZERO; n];
        let mut blend_r = vec![Vec4::ZERO; n];
        let mut ref_r = vec![Quat::IDENTITY; n];
        let mut sources = 0usize;
        let mut accumulate = |pose: &[LocalTransform], weight: f32| {
            let w = weight / total;
            for j in 0..n {
                if collapsed.get(j) == Some(&true) {
                    continue;
                }
                blend_t[j] += pose[j].t * w;
                blend_s[j] += pose[j].s * w;
                let mut q = pose[j].r;
                if sources == 0 {
                    ref_r[j] = q;
                } else if q.dot(ref_r[j]) < 0.0 {
                    q = -q;
                }
                blend_r[j] += Vec4::from(q) * w;
            }
            sources += 1;
        };
        for active in &self.active {
            if active.weight <= 1e-4 {
                continue;
            }
            scratch.copy_from_slice(&local);
            if let Some(clip) = clips.get(active.clip) {
                clip.sample_masked(active.time, &mut scratch, collapsed);
            }
            accumulate(&scratch, active.weight);
        }
        for active in &self.active_spaces {
            if active.weight <= 1e-4 {
                continue;
            }
            if let Some(pose) = self.space_pose(active, clips, spaces, n, collapsed) {
                accumulate(&pose, active.weight);
            }
        }
        for j in 0..n {
            if collapsed.get(j) == Some(&true) {
                continue;
            }
            local[j] = LocalTransform {
                t: blend_t[j],
                r: Quat::from_vec4(blend_r[j]).normalize(),
                s: blend_s[j],
            };
        }
        local
    }

    /// Морф-веса стека (51d): нормированный по весам активных клипов и
    /// сэмплов спейсов бленд их каналов `MorphWeights`. Длина — максимум
    /// по каналам; нет морфов — пусто.
    pub fn morph_weights_frame(&self, clips: &[Clip], spaces: &[BlendSpace]) -> Vec<f32> {
        let mut out = Vec::new();
        let mut scratch = Vec::new();
        let mut total = 0.0f32;
        // A clip may have multiple morph channels. Sum them into scratch
        // first, then weight the whole clip exactly once.
        let mut accumulate = |clip: &Clip, time: f32, weight: f32| {
            clip_morphs_at_into(clip, time, &mut scratch);
            if scratch.is_empty() {
                return;
            }
            total += weight;
            out.resize(out.len().max(scratch.len()), 0.0);
            for (dst, src) in out.iter_mut().zip(&scratch) {
                *dst += src * weight;
            }
        };
        for active in &self.active {
            if active.weight <= 1e-4 {
                continue;
            }
            if let Some(clip) = clips.get(active.clip) {
                accumulate(clip, active.time, active.weight);
            }
        }
        for active in &self.active_spaces {
            if active.weight <= 1e-4 {
                continue;
            }
            let Some(space) = spaces.get(active.space) else {
                continue;
            };
            for (i, sample_weight) in active.sample_weights.iter().enumerate() {
                if *sample_weight <= 1e-4 {
                    continue;
                }
                let Some(sample) = space.samples.get(i) else {
                    continue;
                };
                let Some(clip) = clips.get(sample.clip) else {
                    continue;
                };
                accumulate(
                    clip,
                    active.phase * clip.duration,
                    active.weight * *sample_weight,
                );
            }
        }
        if total <= 1e-6 {
            return Vec::new();
        }
        for weight in &mut out {
            *weight /= total;
        }
        out
    }

    /// Поза спейса (32d): нормированный бленд сэмплов, каждый на своей
    /// длительности в общей фазе. Нет сэмплов/клипов — None (в бленд не
    /// входит).
    pub(crate) fn space_pose(
        &self,
        s: &ActiveSpace,
        clips: &[Clip],
        spaces: &[BlendSpace],
        n: usize,
        collapsed: &[bool],
    ) -> Option<Vec<LocalTransform>> {
        let bs = spaces.get(s.space)?;
        if s.sample_weights.is_empty() {
            return None;
        }
        let mut pose = self.rest.clone();
        pose.resize(n, LocalTransform::default());
        let mut scratch = vec![LocalTransform::default(); n];
        let mut blend_t = vec![Vec3::ZERO; n];
        let mut blend_s = vec![Vec3::ZERO; n];
        let mut blend_r = vec![Vec4::ZERO; n];
        let mut ref_r = vec![Quat::IDENTITY; n];
        let mut k = 0usize;
        for (i, w) in s.sample_weights.iter().enumerate() {
            if *w <= 1e-4 {
                continue;
            }
            let Some(sample) = bs.samples.get(i) else {
                continue;
            };
            let Some(clip) = clips.get(sample.clip) else {
                continue;
            };
            for (j, slot) in scratch.iter_mut().enumerate() {
                *slot = self.rest.get(j).copied().unwrap_or_default();
            }
            clip.sample_masked(s.phase * clip.duration, &mut scratch, collapsed);
            let w = *w;
            for j in 0..n {
                if collapsed.get(j) == Some(&true) {
                    continue;
                }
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
            k += 1;
        }
        if k == 0 {
            return None;
        }
        for j in 0..n {
            if collapsed.get(j) == Some(&true) {
                continue;
            }
            pose[j] = LocalTransform {
                t: blend_t[j],
                r: Quat::from_vec4(blend_r[j]).normalize(),
                s: blend_s[j],
            };
        }
        Some(pose)
    }
}

// ── Слои (этап 31a) ─────────────────────────────────────────────────────
//
// Аналог CryAnimation: у инстанса N слоёв, каждый — независимая очередь
// кроссфейдов (`AnimationController`); верхний слой перезаписывает каналы
// нижних только по своим джойнтам (семантика allowMultilayerAnim из
// CryCharAnimationParams: «higher layers overwrite the channels on lower
// layers»). Джойнты слоя = объединение каналов его играющих клипов.
