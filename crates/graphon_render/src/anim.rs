//! Скелетная анимация (этап 13, слои — этап 31): скелет, клипы glTF,
//! сэмплер, контроллер с fadeIn/fadeOut/crossFadeTo и слои аниматора.
//!
//! Чистая CPU-логика без GPU — тестируется без wgpu (конвенция проекта).
//! Модель — «плоский стек кроссфейдов» на слой (как легаси-Animation Unity
//! и three.js AnimationMixer): список активных клипов с весами, вход/выход —
//! анимация веса по кривой, смешивание — нормированная сумма поз. Слои
//! ([`LayeredAnimator`], аналог CryAnimation) сливаются снизу вверх:
//! верхний слой перезаписывает каналы нижних по своим джойнтам либо
//! прибавляется аддитивно.
//!
//! Стык с рендером — палитра joint-матриц `skin = model · inverse_bind`
//! (этап 13c): её считает [`AnimationController::evaluate`], мир кладёт в
//! снапшот, вершина суммирует `Σ wᵢ · palette[jointᵢ]`.
//!
//! Бленд-спейсы (этап 32d): [`crate::blend_space::BlendSpace`] играют
//! параллельно клипам стека — [`ActiveSpace`] с общей нормированной фазой
//! (все сэмплы синхронны, как в UE); поза спейса = нормированный бленд
//! сэмплов по параметрам, в стек входит как один «клип».
//!
//! Секции-монтажи (этап 51a): [`ClipSection`] — именованный отрезок клипа
//! (аналог секций AnimMontage UE). Секция играет в окне [start..end]
//! клип-локального времени; конец окна — авто-переход на следующую секцию
//! цепочки (resolveSectionChain, циклы срезаются). Скрипты ветвят цепочку
//! в рантайме (`set_next`) — окно комбо.
//!
//! Тег-реестр клипов (этап 51b): клип адресуется строкой — именем или
//! тегом ([`crate::mesh::SkinAsset::clip_tags`], блок TAGS .gesk, раздел
//! `tags:` sidecar). World::play_by_tag и behavior-ноды play-anim/
//! stop-anim резолвят строку в индекс; числовая строка = legacy-индекс
//! (графы 30c), пустая — no-op.
//!
//! nStartBone (этап 51c): слой перезаписывает кость и её поддерево
//! ([`AnimLayer::start_bone`], маска потомков по parents[]), а не всё
//! покрытие каналов — Cry-семантика «layer overwrites joint X and
//! children». Имя не найдено — слой не режется (прежняя семантика).
//!
//! Морф-таргеты (этап 51d): канал `MorphWeights` в клипе — ключ это
//! список весов всех морфов меша (flat-поток glTF чанкится по числу
//! морфов). [`LayeredAnimator`] сливает морф-веса по слоям в
//! morph_frame (Overwrite — lerp, Additive — прибавка, кламп [0..1]);
//! мир на тике пишет слитый кадр в `MeshInstance::morph_weights`, порт
//! — в снапшот инстанса. GPU-выборка до draw — будущий этап.
//!
//! Инерциализация (этап 51e): второй [`FadeMode`] слоя — переходы
//! action-контента «без лерпа» (UE5). При входе нового клипа/секции
//! ([`LayeredAnimator::play_on`]/[`play_section_on`]) старый контент
//! снимается мгновенно, слой держит аналитическое смещение от позы
//! и скорости суставов старта (обыкновенное решение с экспоненциальным
//! затуханием, x'(0) = v) на окне fade_in; кэш позы между evaluate
//! даёт снимок «откуда». Дефолт — Smoothstep: сцены не меняются.
//!
//! Sync-группы (этап 51f): фазовая синхронизация «шаг в шаг» (UE sync
//! markers / Cry ANIMSYNC). Клип/спейс несёт имя группы в sidecar
//! (`sync_groups` в `.anim.yaml`, `sync_group` в `.bspace.yaml`, блок
//! SYNG .gesk); часы группы идут по миру ([`SyncGroups`], продвигает
//! мир до тиков аниматоров) и член читает групповую фазу × своё окно/
//! длительность — своё время с члена снимается ([`PhaseSource`]).
//! Спейсы кладут групповую фазу в свою нормированную фазу (сэмплы
//! и так играют на ней — групповая фаза их бейзлайн). Вход члена на
//! бегущие часы даёт мгновенный снап «шаг в шаг»; первый кадр чтения
//! часы события молчат (иначе точка входа зажигает хвост событий).

use glam::{Mat4, Quat, Vec3, Vec4};

use crate::blend_space::BlendSpace;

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
        LocalTransform {
            t: Vec3::ZERO,
            r: Quat::IDENTITY,
            s: Vec3::ONE,
        }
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

/// Реестр ассетов скелетов (52b): канонический `.gskel` → один `Arc` на
/// процесс — меши одного скелета шарят Skeleton. Значения Weak: скелет
/// выгруженной сцены не держится вечно. Реестр глобальный, потому что
/// точки загрузки меша (сцена, спавн из браузера, LOD, hot-reload) не
/// протаскивают MeshLibrary; ключ — канонический путь файла.
pub fn intern_skeleton(path: &std::path::Path, skel: Skeleton) -> std::sync::Arc<Skeleton> {
    use std::collections::HashMap;
    use std::sync::{Arc, Weak};
    static REGISTRY: std::sync::Mutex<Option<HashMap<std::path::PathBuf, Weak<Skeleton>>>> =
        std::sync::Mutex::new(None);
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut guard = REGISTRY.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(arc) = map.get(&key).and_then(Weak::upgrade) {
        return arc;
    }
    let arc = Arc::new(skel);
    map.insert(key, Arc::downgrade(&arc));
    arc
}

/// Что канала анимации двигает.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelTarget {
    Translation,
    Rotation,
    Scale,
    /// Морф-веса (51d): канал двигает весь список морфов меша сразу
    /// (один канал glTF `MorphTargetWeights` на ноду меша). `joint` канала
    /// не играет роли.
    MorphWeights,
}

/// Интерполяция glTF (MVP: CUBICSPLINE грузится как Linear с warn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Step,
    Linear,
}

/// Значения канала: Vec3 для трансформы/масштаба, Quat для ротации,
/// Weights для морф-весов (51d, ключ — список морфов меша).
#[derive(Clone, Debug)]
pub enum ChannelValues {
    Vec3(Vec<Vec3>),
    Quat(Vec<Quat>),
    Weights(Vec<Vec<f32>>),
}

impl Default for ChannelValues {
    fn default() -> Self {
        ChannelValues::Weights(Vec::new())
    }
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

/// Клип анимации: имя, длительность, каналы, события.
#[derive(Clone, Debug)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    pub channels: Vec<Channel>,
    /// События (этап 31b): маркеры внутри клипа (шаги, выстрелы, звуки),
    /// приходят из sidecar `.anim.yaml` через блок EVNT в .gesk.
    pub events: Vec<AnimEvent>,
    /// Root motion (этап 32c): клип двигает сущность — дельта транляции
    /// корня (джойнт 0) уходит в трансформ, в позе корень прибит по
    /// горизонтали. Авторский флаг из sidecar (список `root_motion`),
    /// в .gesk — блоком RMOT.
    pub root_motion: bool,
    /// Sync-группа (этап 51f): имя фазовых часов мира ([`SyncGroups`]).
    /// Члены одной группы ходят «шаг в шаг»: время клипа = групповая фаза
    /// × своё окно (свой тик снят, [`PhaseSource`]). Из sidecar
    /// (`sync_groups`) — блок SYNG в .gesk.
    pub sync_group: Option<String>,
    /// Кривые параметров (этап 51g): треки значений (вес хитбокса и
    /// т.п.) — джойнт-независимый буфер, сэмплятся в шину кадра
    /// ([`AnimCurveFired`]). Из sidecar (`curves:`) — блок CURV в .gesk.
    pub curves: Vec<AnimCurve>,
}

/// Событие клипа (аналог .animevents CryEngine): окно [t, t_end] в секундах
/// от начала клипа + свободный параметр (путь звука, имя эффекта…).
/// Срабатывание — по пересечению начала окна границей кадра.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimEvent {
    pub name: String,
    pub t: f32,
    pub t_end: f32,
    pub custom: String,
}

/// Срабатывавшее событие кадра (шина `World::anim_events`, живёт кадр).
#[derive(Clone, Debug)]
pub struct AnimEventFired {
    pub layer: usize,
    pub clip: usize,
    /// Момент срабатывания внутри клипа (сек).
    pub time: f32,
    pub event: AnimEvent,
}

/// Кривая параметра клипа (51g): трек значений (вес хитбокса, доп-вес
/// рывка и т.п.) — джойнт-независимый буфер, не TRS-канал (тот двигает
/// позу джойнта). Сэмплинг «root_translation_at-стиль»: линейная
/// интерполяция по ключам, вне списка — кламп на край. Имя — ключ шины
/// `World::anim_curves` (боевой слой читает «хитбокс» и т.п.). Из sidecar
/// (`curves:`) — блок CURV в .gesk.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimCurve {
    /// Имя параметра («хитбокс» — вес активного хитбокса удара).
    pub name: String,
    /// Времена ключей по возрастанию (сек, клип-локальные).
    pub times: Vec<f32>,
    /// Значения ключей (длина = times).
    pub values: Vec<f32>,
}

/// Сэмпла кривой кадра (51g): шина `World::anim_curves`, живёт кадр.
/// Значение уже умножено на вес клипа — при бленде нескольких клипов с
/// одноимённой кривой параметры суммируются по шине.
#[derive(Clone, Debug)]
pub struct AnimCurveFired {
    pub layer: usize,
    pub clip: usize,
    pub name: String,
    pub value: f32,
}

/// Секция монтажа (этап 51a): именованный отрезок клипа [start..end] в
/// клип-локальных секундах — аналог секций AnimMontage UE (клип нарезается
/// по времени, ассет не дублируется). `next` — индекс следующей секции
/// цепочки (None — конец окна держит последний кадр). Авторский источник —
/// sidecar `.anim.yaml` (блок `sections:`), в .gesk — блок SECT.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipSection {
    pub name: String,
    pub clip: usize,
    pub start: f32,
    pub end: f32,
    pub next: Option<usize>,
}

/// Играющая секция (51a): разрешённые данные одного звена цепочки —
/// контроллер не знает индексов секций, только окно игры.
#[derive(Clone, Debug)]
pub struct SectionRef {
    pub clip: usize,
    /// Окно в клип-локальных секундах [start..end].
    pub window: (f32, f32),
    /// Следующее звено (None — конец окна держит последний кадр).
    pub next: Option<Box<SectionRef>>,
}

/// Разворачивает цепочку секций от `start` (51a): индексы проходятся по
/// `next`, циклы и битые ссылки срезают хвост. None — битый старт.
pub fn resolve_section_chain(sections: &[ClipSection], start: usize) -> Option<SectionRef> {
    let mut order: Vec<usize> = Vec::new();
    let mut cur = Some(start);
    while let Some(i) = cur {
        let Some(s) = sections.get(i) else { break }; // битая ссылка — хвост срезается
        if order.contains(&i) {
            break; // цикл — цепь до повторения
        }
        order.push(i);
        cur = s.next;
    }
    let mut chain: Option<Box<SectionRef>> = None;
    for i in order.into_iter().rev() {
        let s = &sections[i];
        chain = Some(Box::new(SectionRef {
            clip: s.clip,
            window: (s.start, s.end),
            next: chain,
        }));
    }
    chain.map(|boxed| *boxed)
}

impl Clip {
    /// Редукция ключей (32e, опция записи .gesk): равномерная
    /// переразметка всех каналов на `hz` Гц — собственный сэмплер клипа,
    /// t = 0 и t = duration сохраняются точно (концевые позы не уплывают).
    /// hz ≤ 0 или нулевая длительность — копия без изменений.
    pub fn resampled(&self, hz: f32) -> Clip {
        if hz <= 0.0 || self.duration <= 0.0 {
            return self.clone();
        }
        let n = ((self.duration * hz).round() as usize).max(1);
        let times: Vec<f32> = (0..=n)
            .map(|k| k as f32 * self.duration / n as f32)
            .collect();
        let channels = self
            .channels
            .iter()
            .map(|ch| Channel {
                joint: ch.joint,
                target: ch.target,
                interp: ch.interp,
                times: times.clone(),
                values: match &ch.values {
                    ChannelValues::Vec3(v) => ChannelValues::Vec3(
                        times
                            .iter()
                            .map(|&t| sample_vec3(v, &ch.times, t, ch.interp))
                            .collect(),
                    ),
                    ChannelValues::Quat(q) => ChannelValues::Quat(
                        times
                            .iter()
                            .map(|&t| sample_quat(q, &ch.times, t, ch.interp))
                            .collect(),
                    ),
                    ChannelValues::Weights(w) => ChannelValues::Weights(
                        times
                            .iter()
                            .map(|&t| sample_weights(w, &ch.times, t, ch.interp))
                            .collect(),
                    ),
                },
            })
            .collect();
        Clip {
            name: self.name.clone(),
            duration: self.duration,
            channels,
            events: self.events.clone(),
            root_motion: self.root_motion,
            sync_group: self.sync_group.clone(),
            curves: self.curves.clone(),
        }
    }

    /// Сэмпла кривой параметра клипа (51g): линейная интерполяция по
    /// ключам, вне списка — кламп на край. Нет кривой с таким именем или
    /// пустой список ключей — 0.
    pub fn curve_at(&self, name: &str, t: f32) -> f32 {
        self.curves
            .iter()
            .find(|c| c.name == name)
            .map(|c| sample_f32(&c.values, &c.times, t))
            .unwrap_or(0.0)
    }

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

/// Значение vec3-канала в момент t (кламп за краями ключей). Канал с
/// одним ключом держит его значение везде (ключ «в позе» редактора, 53).
fn sample_vec3(values: &[Vec3], times: &[f32], t: f32, interp: Interpolation) -> Vec3 {
    if values.len() < 2 {
        return values.first().copied().unwrap_or(Vec3::ZERO);
    }
    match interp {
        // Step: значение «прыгает» в момент ключа и держится до следующего.
        Interpolation::Step => values[step_index(times, t)],
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            values[i].lerp(values[i + 1], alpha)
        }
    }
}

/// Значение quat-канала в момент t (slerp — кратчайшая дуга). Канал с
/// одним ключом держит его значение везде (ключ «в позе», 53).
fn sample_quat(values: &[Quat], times: &[f32], t: f32, interp: Interpolation) -> Quat {
    if values.len() < 2 {
        return values.first().copied().unwrap_or(Quat::IDENTITY);
    }
    match interp {
        Interpolation::Step => values[step_index(times, t)],
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            values[i].slerp(values[i + 1], alpha)
        }
    }
}

/// Морф-веса (51d) в момент t: компоненты (список морфов) интерполируются
/// независимо, покомпонентный lerp; короткие ключи дополняются нулями.
fn sample_weights(values: &[Vec<f32>], times: &[f32], t: f32, interp: Interpolation) -> Vec<f32> {
    let n = values.iter().map(|v| v.len()).max().unwrap_or(0);
    let at = |v: &[f32], i: usize| -> f32 { v.get(i).copied().unwrap_or(0.0) };
    if values.len() < 2 {
        return (0..n).map(|k| at(&values[0], k)).collect();
    }
    match interp {
        Interpolation::Step => {
            let i = step_index(times, t);
            (0..n).map(|k| at(&values[i], k)).collect()
        }
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            (0..n)
                .map(|k| at(&values[i], k) + (at(&values[i + 1], k) - at(&values[i], k)) * alpha)
                .collect()
        }
    }
}

/// Скалярная кривая (51g) в момент t: линейная интерполяция по ключам,
/// за краями — кламп на концевое значение. Пустые списки — 0.
fn sample_f32(values: &[f32], times: &[f32], t: f32) -> f32 {
    if times.is_empty() || values.is_empty() {
        return 0.0;
    }
    if values.len() < 2 {
        return values[0];
    }
    let at = |i: usize| -> f32 { values.get(i).copied().unwrap_or(0.0) };
    let (i, alpha) = key_segment(times, t);
    at(i) + (at(i + 1) - at(i)) * alpha
}

/// Морф-веса клипа в момент t (51d): цепочка каналов `MorphWeights` свернута
/// в один вектор (клип с несколькими морф-каналами — аддитивные
/// contributions, MVP ограничивается обычным случаем одного канала).
pub fn clip_morphs_at(clip: &Clip, t: f32) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::new();
    for ch in &clip.channels {
        if ch.target != ChannelTarget::MorphWeights {
            continue;
        }
        if ch.times.is_empty() {
            continue;
        }
        let vals = match &ch.values {
            ChannelValues::Weights(w) => w,
            _ => continue,
        };
        let v = sample_weights(vals, &ch.times, t, ch.interp);
        if v.len() > out.len() {
            out.resize(v.len(), 0.0);
        }
        for (o, w) in out.iter_mut().zip(v) {
            *o += w;
        }
    }
    out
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
    if last == 0 {
        // Единственный ключ: t > times[0] — держим концевое значение.
        return (0, 0.0);
    }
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
    let alpha = if span > 1e-9 {
        (t - times[i]) / span
    } else {
        0.0
    };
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
const INERTIAL_RATE: f32 = 6.0;

/// Окно инерциализации слоя (51e): `elapsed` копит `update`, смещение
/// прикладывает `evaluate`; по `elapsed ≥ dur` состояние гасится.
#[derive(Clone, Debug)]
struct InertialState {
    elapsed: f32,
    dur: f32,
    /// Поза слоя на момент переключения (с кэша evaluate).
    from: Vec<LocalTransform>,
    /// Скорости суставов на момент переключения.
    vel: Vec<JointVel>,
    /// Покрытие СТАРОГО контента (кэш): на окне слой пишет и его джойнты
    /// (смещение тухнет к целевой позе), иначе зоны старых каналов рвутся.
    cover: Option<Vec<bool>>,
}

/// Кэш позы слоя между evaluate (51e): предыдущая поза, скорость и
/// покрытие — снимок для Inertialize-переходов. Заполняется только
/// слоям этого режима.
#[derive(Clone, Debug, Default)]
struct PoseCache {
    prev: Option<Vec<LocalTransform>>,
    vel: Vec<JointVel>,
    cover: Option<Vec<bool>>,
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
    phases: std::collections::BTreeMap<String, f32>,
    /// Темп группы с последнего шага (циклов/сек): члены достраивают
    /// «виртуальное прошлое» для root motion (prev = now − rate·dt).
    /// Часы не идут — 0: дельты прошлого нулевые.
    rates: std::collections::BTreeMap<String, f32>,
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
    /// Окно секции (51a): [start..end] в клип-локальных секундах.
    /// None — играет целый клип (границы [0..duration]).
    pub window: Option<(f32, f32)>,
    fade: Option<Fade>,
    ease: Ease,
    /// Разрешённый хвост цепочки секций (51a): авто-переход по концу окна
    /// не-лупа. None — конец окна держит последний кадр.
    next: Option<Box<SectionRef>>,
    /// Кадр переключения на следующее звено цепочки — root motion за кадр
    /// не начисляется (старое время — чужой таймлайн).
    chained: bool,
    /// Первый кадр окна (после play/jump/цепочки): события на границе
    /// старта окна срабатывают сразу.
    fresh: bool,
    /// Источник фазы (51f): [`PhaseSource`].
    pub phase_source: PhaseSource,
    /// Читал ли член групповые часы на прошлом шаге (51f): вход на часы —
    /// кадр с этим флагом молчит по событиям (снеп «шаг в шаг» не зажигает
    /// хвост событий между 0 и точкой входа).
    synced: bool,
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
    /// Веса сэмплов последнего solve (сумма = 1; панель/дебаг).
    pub sample_weights: Vec<f32>,
    fade: Option<Fade>,
    ease: Ease,
    /// Источник фазы (51f): [`PhaseSource`] — у спейса с sync-группой
    /// нормированная фаза читается из часов группы (сэмплы и так играют
    /// на «общей фазе» — групповая — их бейзлайн).
    pub phase_source: PhaseSource,
    /// Читал ли спейс часы группы на прошлом шаге (51f; как у ActiveClip).
    synced: bool,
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
    /// Играющие бленд-спейсы (32d) — параллельно стеку клипов.
    active_spaces: Vec<ActiveSpace>,
    /// Параметры спейсов в ЕДИНИЦАХ ОСЕЙ (м/с, градусы…); ось 0/1.
    params: [f32; 2],
    /// Авто-параметр: планарная скорость сущности (м/с) — мир подставляет
    /// каждый кадр; перекрывает параметр 0 у спейсов с auto_speed.
    auto_speed: f32,
    rest: Vec<LocalTransform>,
    /// Кривая новых фейдов.
    ease: Ease,
    /// События последнего шага `update` (забираются `take_frame_events`).
    frame_events: Vec<(usize, AnimEvent)>,
    /// Сэмпла кривых последнего шага (51g): (клип, имя, значение × вес),
    /// забираются `take_frame_curves`.
    frame_curves: Vec<(usize, String, f32)>,
}

impl AnimationController {
    /// Rest-поза скелета — база: без клипов объект стоит в бинд-позе.
    pub fn new(rest: Vec<LocalTransform>) -> Self {
        AnimationController {
            active: Vec::new(),
            active_spaces: Vec::new(),
            params: [0.0; 2],
            auto_speed: 0.0,
            rest,
            ease: Ease::Smoothstep,
            frame_events: Vec::new(),
            frame_curves: Vec::new(),
        }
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
            window: None,
            fade: None,
            ease: self.ease,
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
            a.window = Some(entry.window);
            a.time = entry.window.0;
            a.next = entry.next;
            a.fresh = true;
            a.chained = false;
            Self::start_fade(a, a.weight, 1.0, fade_in, self.ease);
            return;
        }
        let mut active = ActiveClip {
            clip: entry.clip,
            time: entry.window.0,
            speed: 1.0,
            looping: false,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            window: Some(entry.window),
            fade: None,
            ease: self.ease,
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
        if let Some(s) = self.active_spaces.iter_mut().find(|s| s.space == space) {
            Self::start_fade_space(s, s.weight, 1.0, fade_in, self.ease);
            return;
        }
        let mut entry = ActiveSpace {
            space,
            phase: 0.0,
            speed: 1.0,
            looping: true,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            sample_weights: Vec::new(),
            fade: None,
            ease: self.ease,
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
        if let Some(s) = self.active_spaces.iter_mut().find(|s| s.space == space) {
            Self::start_fade_space(s, s.weight, 0.0, fade_out, self.ease);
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

    fn start_fade_space(s: &mut ActiveSpace, from: f32, to: f32, dur: f32, ease: Ease) {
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
            s.sample_weights = bs.solve(p);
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

    fn start_fade(a: &mut ActiveClip, from: f32, to: f32, dur: f32, ease: Ease) {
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
        *out_skin = skeleton.skin_matrices(&local);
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
        let n = num_joints;
        let mut local = self.rest.clone();
        local.resize(n, LocalTransform::default());

        // Источники бленда: (вес, поза). Клипы стека + активные спейсы
        // (каждый — нормированный бленд сэмплов на общей фазе).
        let mut sources: Vec<(f32, Vec<LocalTransform>)> = Vec::new();
        for a in &self.active {
            if a.weight <= 1e-4 {
                continue;
            }
            let mut pose = self.rest.clone();
            pose.resize(n, LocalTransform::default());
            if let Some(clip) = clips.get(a.clip) {
                clip.sample(a.time, &mut pose);
            }
            sources.push((a.weight, pose));
        }
        for s in &self.active_spaces {
            if s.weight <= 1e-4 {
                continue;
            }
            if let Some(pose) = self.space_pose(s, clips, spaces, n) {
                sources.push((s.weight, pose));
            }
        }
        if !sources.is_empty() {
            let mut blend_t = vec![Vec3::ZERO; n];
            let mut blend_s = vec![Vec3::ZERO; n];
            let mut blend_r = vec![Vec4::ZERO; n];
            // Эталон знака кватерниона: без него клип с противоположным
            // знаком (тот же поворот, −q) телепортировал бы бленд через ноль.
            let mut ref_r = vec![Quat::IDENTITY; n];
            let total: f32 = sources.iter().map(|(w, _)| *w).sum();

            for (k, (w, pose)) in sources.iter().enumerate() {
                let w = w / total;
                for j in 0..n {
                    blend_t[j] += pose[j].t * w;
                    blend_s[j] += pose[j].s * w;
                    let mut q = pose[j].r;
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
        local
    }

    /// Морф-веса стека (51d): нормированный по весам активных клипов и
    /// сэмплов спейсов бленд их каналов `MorphWeights`. Длина — максимум
    /// по каналам; нет морфов — пусто.
    pub fn morph_weights_frame(&self, clips: &[Clip], spaces: &[BlendSpace]) -> Vec<f32> {
        let mut sources: Vec<(f32, Vec<f32>)> = Vec::new();
        for a in &self.active {
            if a.weight <= 1e-4 {
                continue;
            }
            if let Some(clip) = clips.get(a.clip) {
                let w = clip_morphs_at(clip, a.time);
                if !w.is_empty() {
                    sources.push((a.weight, w));
                }
            }
        }
        for s in &self.active_spaces {
            if s.weight <= 1e-4 {
                continue;
            }
            let Some(bs) = spaces.get(s.space) else {
                continue;
            };
            for (i, sw) in s.sample_weights.iter().enumerate() {
                if *sw <= 1e-4 {
                    continue;
                }
                let Some(sample) = bs.samples.get(i) else {
                    continue;
                };
                let Some(clip) = clips.get(sample.clip) else {
                    continue;
                };
                let t = s.phase * clip.duration;
                let w = clip_morphs_at(clip, t);
                if !w.is_empty() {
                    sources.push((s.weight * *sw, w));
                }
            }
        }
        let total: f32 = sources.iter().map(|(w, _)| *w).sum();
        if total <= 1e-6 {
            return Vec::new();
        }
        let n = sources.iter().map(|(_, w)| w.len()).max().unwrap_or(0);
        let mut out = vec![0.0f32; n];
        for (w, v) in &sources {
            let w = w / total;
            for (i, x) in v.iter().enumerate() {
                out[i] += x * w;
            }
        }
        out
    }

    /// Поза спейса (32d): нормированный бленд сэмплов, каждый на своей
    /// длительности в общей фазе. Нет сэмплов/клипов — None (в бленд не
    /// входит).
    fn space_pose(
        &self,
        s: &ActiveSpace,
        clips: &[Clip],
        spaces: &[BlendSpace],
        n: usize,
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
            clip.sample(s.phase * clip.duration, &mut scratch);
            let w = *w;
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
            k += 1;
        }
        if k == 0 {
            return None;
        }
        for j in 0..n {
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
    inertial: Option<InertialState>,
}

/// Отложенный старт: ждать, пока активный клип слоя пройдёт нормированную
/// фазу (упрощённый CryEngine CA_START_AT_KEYTIME — переходы локомоции
/// «шаг в шаг»).
#[derive(Clone, Copy, Debug)]
struct PendingStart {
    layer: usize,
    clip: usize,
    phase: f32,
    fade: f32,
}

/// Аниматор инстанса: слои снизу вверх. Слой 0 — база (создаётся всегда,
/// не удаляется). Один слой с весом 1 в режиме Overwrite = прежний плоский
/// стек бит-в-бит.
#[derive(Clone, Debug)]
pub struct LayeredAnimator {
    layers: Vec<AnimLayer>,
    rest: Vec<LocalTransform>,
    pending: Vec<PendingStart>,
    /// События последнего шага `update` (шина мира).
    frame_events: Vec<AnimEventFired>,
    /// Сэмпла кривых последнего шага (51g): шина мира (треки значений
    /// играющих клипов, вес × сэмпл).
    frame_curves: Vec<AnimCurveFired>,
    /// Поз-модификаторы (этапы 32a–32b): aim/look/IK/feetlock — пост-пасс
    /// в evaluate.
    pub modifiers: Vec<crate::pose_mod::PoseModifier>,
    /// Состояния модификаторов, параллельно `modifiers` (сглаживание —
    /// [`crate::pose_mod::PoseState`]). RefCell — evaluate остаётся `&self`
    /// (extract — чистый снапшот); аниматор живёт в мире на главном потоке.
    mod_states: std::cell::RefCell<Vec<crate::pose_mod::PoseState>>,
    /// Шаг кадра из последнего `update` (модификаторам нужен dt в evaluate).
    last_dt: f32,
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
    /// Обернут в RefCell — evaluate остаётся `&self` (extract — чистый
    /// снапшот), как mod_states. Мир кладёт их в `Vec<f32>` инстанса.
    morph_frame: std::cell::RefCell<Vec<f32>>,
    /// Кэш поз слоёв между evaluate (51e): по инерциализационным слоям —
    /// предыдущая поза (снимок «откуда» переключения). Растёт лениво.
    pose_cache: std::cell::RefCell<Vec<PoseCache>>,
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
            mod_states: std::cell::RefCell::new(Vec::new()),
            last_dt: 0.0,
            root_motion: true,
            root_delta: Vec3::ZERO,
            root_yaw_delta: 0.0,
            anim_params: [0.0; 2],
            auto_speed: 0.0,
            morph_frame: std::cell::RefCell::new(Vec::new()),
            pose_cache: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Заменяет набор модификаторов (загрузка скин-ассета) и заводит им
    /// чистые состояния сглаживания.
    pub fn set_modifiers(&mut self, mods: Vec<crate::pose_mod::PoseModifier>) {
        self.mod_states =
            std::cell::RefCell::new(vec![crate::pose_mod::PoseState::default(); mods.len()]);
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
        let mut states = self.mod_states.borrow_mut();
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
        self.morph_frame.borrow().clone()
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
    fn layer_snapshot(
        &self,
        layer: usize,
        n: usize,
    ) -> Option<(Vec<LocalTransform>, Vec<JointVel>, Option<Vec<bool>>)> {
        let caches = self.pose_cache.borrow();
        let c = caches.get(layer)?;
        let prev = c.prev.as_ref()?;
        (prev.len() == n && c.vel.len() == n)
            .then(move || (prev.clone(), c.vel.clone(), c.cover.clone()))
    }

    /// Кэш инерциализации (51e): скорость слоя по паре (прошлый evaluate,
    /// текущий) на шаге `dt`; кэш растёт лениво по слоям. Покрытие
    /// сохраняется вместе с позой (старые зоны каналов — для union на
    /// инерциализационном окне). Возвращает свежую скорость.
    fn feed_layer_cache(
        &self,
        layer: usize,
        pose: &[LocalTransform],
        cover: Option<Vec<bool>>,
        n: usize,
        dt: f32,
    ) -> Vec<JointVel> {
        let mut caches = self.pose_cache.borrow_mut();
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
            let mut states = self.mod_states.borrow_mut();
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
    fn feet_contact(&self, m: &crate::pose_mod::FeetLockModifier, clips: &[Clip]) -> bool {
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
    fn root_motion_clip<'a>(&self, clips: &'a [Clip]) -> Option<&'a Clip> {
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
    fn root_motion_space(&self, spaces: &[BlendSpace]) -> Option<&ActiveSpace> {
        if !self.root_motion {
            return None;
        }
        let l = self.layers.first()?;
        let s = l.controller.active_spaces().last()?;
        (s.weight > 1e-4 && spaces.get(s.space).is_some()).then_some(s)
    }

    /// Дельта транляции корня (джойнт 0) движущего клипа за шаг `dt`,
    /// в локале клипа. Wrap лупа — суммой двух сегментов (хвост прошлого
    /// прохода + начало нового). Нет движущего клипа — ноль.
    /// Спейс (33b): взвешенная сумма дельт его сэмплов на общей фазе.
    /// Sync-группа (51f): член группы шёл по «виртуальному темпу» часов
    /// (rate·dt циклов кадра, не speed·dt) — prev достраивается от него.
    fn root_motion_delta(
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
    fn root_motion_yaw_delta(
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
        *out_skin = skeleton.skin_matrices(&merged);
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
        let mut merged = self.merged_local_pose(clips, spaces, skeleton);
        self.apply_modifiers(&mut merged, skeleton);
        merged
    }

    /// Слияние слоёв (очередь слоя → покрытие → вес/режим), морф-кадр
    /// (51d) и прибивка корня при root motion (32c/33b). Общая часть
    /// `evaluate` и `local_pose`.
    fn merged_local_pose(
        &self,
        clips: &[Clip],
        spaces: &[BlendSpace],
        skeleton: &Skeleton,
    ) -> Vec<LocalTransform> {
        let n = skeleton.num_joints();
        let mut merged = self.rest.clone();
        merged.resize(n, LocalTransform::default());
        // Аддитивные смещения считаются от rest, дополненного до n.
        let mut rest_n = self.rest.clone();
        rest_n.resize(n, LocalTransform::default());
        // Морф-кадр (51d) пересчитывается с нуля на каждый evaluate.
        self.morph_frame.borrow_mut().clear();

        for (li, layer) in self.layers.iter().enumerate() {
            if layer.weight <= 1e-4 {
                continue;
            }
            let pose = layer.controller.evaluate_local(clips, spaces, n);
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
                if !merge_cov[j] {
                    continue;
                }
                match layer.mode {
                    LayerMode::Overwrite => {
                        merged[j] = lerp_local(merged[j], pose[j], w);
                    }
                    LayerMode::Additive => {
                        merged[j] = add_local(merged[j], rest_n[j], pose[j], w);
                    }
                }
            }
            // Морф-веса слоя (51d): линейное слияние по слоям, как поза
            // (Overwrite — lerp к весам слоя, Additive — прибавка).
            let layer_morphs = layer.controller.morph_weights_frame(clips, spaces);
            if !layer_morphs.is_empty() {
                let mut mw = self.morph_frame.borrow_mut();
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
            let mut mw = self.morph_frame.borrow_mut();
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
            merged[0].t.x = rest_n[0].t.x;
            merged[0].t.z = rest_n[0].t.z;
        }
        merged
    }

    /// Пост-пасс поз-модификаторов (32a) поверх слитой позы; общая часть
    /// `evaluate` и `local_pose`.
    fn apply_modifiers(&self, merged: &mut [LocalTransform], skeleton: &Skeleton) {
        if self.modifiers.is_empty() {
            return;
        }
        let dt = self.last_dt;
        let mut states = self.mod_states.borrow_mut();
        for (m, s) in self.modifiers.iter().zip(states.iter_mut()) {
            m.apply(s, merged, skeleton, dt);
        }
        // Кэш стоп для FeetLock (32b): позиция концевых джойнтов ПОСЛЕ
        // пост-пасса — берётся resolve_target-ом для захвата пина.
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
}

/// Окно контакта FeetLock: обычный случай t ≤ time ≤ t_end; окно,
/// переходящее через конец лупа (t_end < t) — time ≥ t или time ≤ t_end.
fn in_contact_window(t: f32, t_end: f32, time: f32) -> bool {
    if t <= t_end {
        time >= t && time <= t_end
    } else {
        time >= t || time <= t_end
    }
}

/// Транляция корня (джойнт 0) клипа в момент t (кламп за края). Нет
/// канала — ноль (флаг root_motion на таком клипе бессмыслен, но безвреден).
fn root_translation_at(clip: &Clip, t: f32) -> Vec3 {
    let time = t.clamp(0.0, clip.duration);
    clip.channels
        .iter()
        .find(|ch| ch.joint == 0 && ch.target == ChannelTarget::Translation)
        .and_then(|ch| match &ch.values {
            ChannelValues::Vec3(v) if !ch.times.is_empty() => {
                Some(sample_vec3(v, &ch.times, time, ch.interp))
            }
            _ => None,
        })
        .unwrap_or(Vec3::ZERO)
}

/// Поворот корня (джойнт 0) клипа в момент t (33c); нет канала — identity.
fn root_rotation_at(clip: &Clip, t: f32) -> Quat {
    let time = t.clamp(0.0, clip.duration);
    clip.channels
        .iter()
        .find(|ch| ch.joint == 0 && ch.target == ChannelTarget::Rotation)
        .and_then(|ch| match &ch.values {
            ChannelValues::Quat(q) if !ch.times.is_empty() => {
                Some(sample_quat(q, &ch.times, time, ch.interp))
            }
            _ => None,
        })
        .unwrap_or(Quat::IDENTITY)
}

fn yaw_of(q: Quat) -> f32 {
    q.to_euler(glam::EulerRot::YXZ).0
}

/// Угол в (−π, π].
fn wrap_pi(a: f32) -> f32 {
    a.sin().atan2(a.cos())
}

/// Джойнты, которые слой реально анимирует: объединение каналов его
/// клипов с ненулевым весом. Не покрытые джойнты слоя проваливаются к
/// нижним.
fn layer_coverage(
    active: &[ActiveClip],
    active_spaces: &[ActiveSpace],
    blend_spaces: &[BlendSpace],
    clips: &[Clip],
    n: usize,
) -> Vec<bool> {
    let mut cov = vec![false; n];
    let mark = |clip: usize, cov: &mut Vec<bool>| {
        if let Some(clip) = clips.get(clip) {
            for ch in &clip.channels {
                let j = ch.joint as usize;
                if j < n {
                    cov[j] = true;
                }
            }
        }
    };
    for a in active.iter().filter(|a| a.weight > 1e-4) {
        mark(a.clip, &mut cov);
    }
    // Сэмплы спейсов (32d) покрывают джойнты своих клипов.
    for s in active_spaces.iter().filter(|s| s.weight > 1e-4) {
        let Some(bs) = blend_spaces.get(s.space) else {
            continue;
        };
        for (i, w) in s.sample_weights.iter().enumerate() {
            if *w > 1e-4 {
                if let Some(sample) = bs.samples.get(i) {
                    mark(sample.clip, &mut cov);
                }
            }
        }
    }
    cov
}

/// nStartBone (51c): срезает маску покрытия до поддерева кости `start` —
/// сама кость и все потомки по parents[]. Вне поддерева слой не пишет.
fn restrict_coverage_to_subtree(cov: &mut [bool], parents: &[i32], start: usize) {
    for (j, slot) in cov.iter_mut().enumerate() {
        let mut p = j;
        loop {
            if p == start {
                break;
            }
            match parents.get(p) {
                Some(par) if *par >= 0 && (*par as usize) != p => p = *par as usize,
                _ => {
                    *slot = false;
                    break;
                }
            }
        }
    }
}

/// Пересекло ли начало окна события (момент `t`) границу кадра
/// (prev, new]: луп — с учётом wrap; событие в t = 0 срабатывает на первом
/// кадре (аналог старта клипа).
fn event_fired(prev: f32, new: f32, t: f32, looping: bool) -> bool {
    if looping && new < prev {
        t > prev || t <= new
    } else {
        let entered = t > prev || (t == prev && prev <= 1e-6);
        entered && t <= new
    }
}

/// Ось·угол кватерниона (51e): кратчайшая дуга; ноль у вырожденных.
fn axis_angle_of(q: Quat) -> Vec3 {
    let mut w = q.w;
    let mut v = Vec3::new(q.x, q.y, q.z);
    if w < 0.0 {
        w = -w;
        v = -v;
    }
    let len = v.length();
    if len < 1e-9 {
        Vec3::ZERO
    } else {
        v * (2.0 * len.atan2(w) / len)
    }
}

/// Кватернион из вектора «ось·угол» (51e).
fn quat_from_scaled_axis(off: Vec3) -> Quat {
    let ang = off.length();
    if ang < 1e-9 {
        Quat::IDENTITY
    } else {
        Quat::from_axis_angle(off / ang, ang)
    }
}

/// Скорости суставов слоя (51e): между прошлой и текущей позой на шаге dt.
fn joint_velocity(prev: &[LocalTransform], cur: &[LocalTransform], dt: f32) -> Vec<JointVel> {
    prev.iter()
        .zip(cur)
        .map(|(p, c)| JointVel {
            t: (c.t - p.t) / dt,
            r: axis_angle_of(c.r * p.r.conjugate()) / dt,
            s: (c.s - p.s) / dt,
        })
        .collect()
}

/// Инерциализационная поза сустава (51e): слой держит смещение от позы
/// старта с экспоненциальным затуханием (обыкновенное решение x(t) =
/// target + e·(from − target) + t·e·(v + λ(from − target)), x'(0) = v):
/// в t=0 поза склеена со старой (без рывка), дальше — к целевой. Поворот
/// — в лог-пространстве: смещение δ(t) поверх целевого кватерниона.
fn inertial_local_pose(
    from: LocalTransform,
    v: JointVel,
    target: LocalTransform,
    elapsed: f32,
    e: f32,
    lam: f32,
) -> LocalTransform {
    let kick =
        |f: Vec3, vel: Vec3, tgt: Vec3| tgt + e * (f - tgt) + elapsed * e * (vel + lam * (f - tgt));
    let d0 = axis_angle_of(target.r.conjugate() * from.r);
    let off = e * d0 + elapsed * e * (v.r + lam * d0);
    LocalTransform {
        t: kick(from.t, v.t, target.t),
        r: (target.r * quat_from_scaled_axis(off)).normalize(),
        s: kick(from.s, v.s, target.s),
    }
}

/// Линейная интерполяция TRS (поворот — slerp по кратчайшей дуге).
fn lerp_local(a: LocalTransform, b: LocalTransform, t: f32) -> LocalTransform {
    LocalTransform {
        t: a.t.lerp(b.t, t),
        r: a.r.slerp(b.r, t),
        s: a.s.lerp(b.s, t),
    }
}

/// Аддитивная прибавка слоя: смещение от rest, умноженное на вес слоя
/// (поворот — дельта-кватернион `pose · rest⁻¹`, подтянутый к identity
/// при w < 1, поверх текущего результата).
fn add_local(
    base: LocalTransform,
    rest: LocalTransform,
    pose: LocalTransform,
    w: f32,
) -> LocalTransform {
    let mut out = base;
    out.t += (pose.t - rest.t) * w;
    let safe_rest_s = rest.s.max(Vec3::splat(1e-6));
    let scale_mul = Vec3::ONE.lerp(pose.s / safe_rest_s, w);
    out.s *= scale_mul;
    let delta = Quat::IDENTITY.slerp(pose.r * rest.r.conjugate(), w);
    out.r = (delta * out.r).normalize();
    out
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
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            events: Vec::new(),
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

    /// Два клипа с корнем в разных точках (для бленда поз спейса).
    fn space_clips() -> [Clip; 2] {
        let mk = |name: &str, t: Vec3| Clip {
            name: name.into(),
            duration: 1.0,
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![t, t + vec3(0.0, 1.0, 0.0)]),
            }],
        };
        [mk("low", Vec3::ZERO), mk("high", vec3(10.0, 0.0, 0.0))]
    }

    fn space_1d() -> BlendSpace {
        BlendSpace {
            name: "lift".into(),
            axes: vec![crate::blend_space::BlendAxis {
                name: "h".into(),
                min: 0.0,
                max: 1.0,
            }],
            samples: vec![
                crate::blend_space::BlendSample {
                    clip: 0,
                    values: [0.0, 0.0],
                },
                crate::blend_space::BlendSample {
                    clip: 1,
                    values: [1.0, 0.0],
                },
            ],
            auto_speed: false,
            sync_group: None,
        }
    }

    /// Спейс: веса сэмплов из параметров, все сэмплы на общей фазе; поза —
    /// нормированный бленд (p=0.5 → корень ровно посередине).
    #[test]
    fn space_blends_samples_by_params() {
        let clips = space_clips();
        let spaces = [space_1d()];
        let skel = two_joint_skeleton();
        let mut ctrl = AnimationController::new(skel.rest_local.clone());
        ctrl.play_space(0, 0.0);
        ctrl.set_params([0.5, 0.0]);
        ctrl.update(&clips, &spaces, 0.25, &SyncGroups::default());
        assert!((ctrl.active_spaces()[0].phase - 0.25).abs() < TOL);
        let mut skin = Vec::new();
        ctrl.evaluate(&clips, &spaces, &skel, &mut skin);
        // Ручной расчёт: оба сэмпла на фазе 0.25 → t = (5, 0.25, 0);
        // бленд половин = тот же корень (совпадают по фазе).
        let expected = [
            LocalTransform {
                t: vec3(5.0, 0.25, 0.0),
                ..Default::default()
            },
            two_joint_skeleton().rest_local[1],
        ];
        assert!(skin[0].abs_diff_eq(skel.skin_matrices(&expected)[0], TOL));
    }

    /// События constituent-клипов спейса: сэмпл тяжелее 0.5 стреляет,
    /// легче — нет.
    #[test]
    fn space_events_only_above_half_weight() {
        let mut clips = space_clips();
        clips[0].events = vec![AnimEvent {
            name: "низ".into(),
            t: 0.0,
            t_end: 0.0,
            custom: String::new(),
        }];
        clips[1].events = vec![AnimEvent {
            name: "верх".into(),
            t: 0.0,
            t_end: 0.0,
            custom: String::new(),
        }];
        let spaces = [space_1d()];
        let skel = two_joint_skeleton();
        let mut ctrl = AnimationController::new(skel.rest_local.clone());
        ctrl.play_space(0, 0.0);
        // p = 0.25 → веса (0.75, 0.25): «низ» да, «верх» нет.
        ctrl.set_params([0.25, 0.0]);
        ctrl.update(&clips, &spaces, 0.1, &SyncGroups::default());
        let names: Vec<String> = ctrl
            .take_frame_events()
            .into_iter()
            .map(|(_, e)| e.name)
            .collect();
        assert!(names.iter().any(|n| n == "низ"), "{names:?}");
        assert!(!names.iter().any(|n| n == "верх"), "{names:?}");
        // Свежий контроллер, p = 1.0 с первого кадра: только «верх»
        // (событие t=0 стреляет на первом кадре — окно пересекает старт).
        let mut ctrl = AnimationController::new(skel.rest_local.clone());
        ctrl.play_space(0, 0.0);
        ctrl.set_params([1.0, 0.0]);
        ctrl.update(&clips, &spaces, 0.1, &SyncGroups::default());
        let names: Vec<String> = ctrl
            .take_frame_events()
            .into_iter()
            .map(|(_, e)| e.name)
            .collect();
        assert!(
            names.iter().any(|n| n == "верх") && !names.iter().any(|n| n == "низ"),
            "{names:?}"
        );
    }

    /// Редукция ключей (32e): сетка hz, концы точны, середина — сэмплер.
    #[test]
    fn resampled_reduces_keys_and_keeps_ends() {
        let mut clip = root_strafe_clip(); // корень (0,0,0)→(2,0,2) за 2 с
        clip.channels[0].times = vec![0.0, 0.3, 1.7, 2.0];
        clip.channels[0].values = ChannelValues::Vec3(vec![
            Vec3::ZERO,
            vec3(0.3, 0.0, 0.3),
            vec3(1.7, 0.0, 1.7),
            vec3(2.0, 0.0, 2.0),
        ]);
        let r = clip.resampled(2.0); // точки каждые 0.5 с
        assert_eq!(r.channels[0].times, vec![0.0, 0.5, 1.0, 1.5, 2.0]);
        // Концы сохранены, середина — линейный сэмпл.
        let vals = match &r.channels[0].values {
            ChannelValues::Vec3(v) => v.clone(),
            _ => panic!("vec3"),
        };
        assert!(vals[0].abs_diff_eq(Vec3::ZERO, TOL));
        assert!(vals[4].abs_diff_eq(vec3(2.0, 0.0, 2.0), TOL));
        let mid = vals[2];
        assert!(mid.abs_diff_eq(vec3(1.0, 0.0, 1.0), TOL), "{mid:?}");
    }

    /// Редукция не трогает флаги/события и деградирует в копию при hz ≤ 0.
    #[test]
    fn resampled_preserves_metadata() {
        let mut clip = root_strafe_clip();
        clip.events = vec![AnimEvent {
            name: "шаг".into(),
            t: 0.5,
            t_end: 1.0,
            custom: String::new(),
        }];
        assert_eq!(clip.resampled(30.0).events, clip.events);
        assert!(clip.resampled(30.0).root_motion);
        assert_eq!(
            clip.resampled(0.0).channels[0].times,
            clip.channels[0].times
        );
    }

    /// Seek (33a): фаза спейса = t/длительность; поза после seek +
    /// update(0) детерминирована (как в фотопозах GRAPHON_ANIM_TIME).
    #[test]
    fn seek_sets_space_phase() {
        let clips = space_clips();
        let spaces = [space_1d()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_space(0, 0, 0.0);
        anim.seek(0.5, &clips, &spaces);
        anim.update(&clips, &spaces, 0.0, &SyncGroups::default()); // solve весов, как в seek_anim
        assert!((anim.layers[0].controller.active_spaces()[0].phase - 0.5).abs() < TOL);
        let mut a = Vec::new();
        let mut b = Vec::new();
        anim.evaluate(&clips, &spaces, &skel, &mut a);
        anim.evaluate(&clips, &spaces, &skel, &mut b);
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(
                x.to_cols_array().map(|v| v.to_bits()),
                y.to_cols_array().map(|v| v.to_bits())
            );
        }
    }

    /// Root motion спейса (33b): дельта = взвешенная сумма скоростей
    /// сэмплов; тумблер выключает.
    #[test]
    fn root_delta_space_weighted_sum() {
        // Сэмплы едут по X с разными скоростями: 2 и 6 м/с, длительность 1 с.
        let mk = |speed: f32| Clip {
            name: "walk".into(),
            duration: 1.0,
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(speed, 0.0, 0.0)]),
            }],
        };
        let clips = [mk(2.0), mk(6.0)];
        let spaces = [space_1d()];
        let skel = two_joint_skeleton();
        let mk_anim = || {
            let mut anim = LayeredAnimator::new(skel.rest_local.clone());
            anim.play_space(0, 0, 0.0);
            anim
        };

        // Веса (0.5, 0.5): (2+6)/2 = 4 м/с.
        let mut anim = mk_anim();
        anim.set_anim_param(0, 0.5);
        anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
        assert!(
            anim.root_delta.abs_diff_eq(vec3(1.0, 0.0, 0.0), TOL),
            "{:?}",
            anim.root_delta
        );
        // Веса (1, 0): только 2 м/с.
        let mut anim = mk_anim();
        anim.set_anim_param(0, 0.0);
        anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
        assert!(anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.0), TOL));
        // Тумблер off — марширует на месте.
        let mut anim = mk_anim();
        anim.root_motion = false;
        anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
        assert_eq!(anim.root_delta, Vec3::ZERO);
    }

    /// Пин корня в evaluate при движущем спейсе (33b).
    #[test]
    fn evaluate_pins_root_for_space() {
        let mk = |speed: f32| Clip {
            name: "walk".into(),
            duration: 1.0,
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(speed, 0.0, 0.0)]),
            }],
        };
        let clips = [mk(2.0), mk(6.0)];
        let spaces = [space_1d()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_space(0, 0, 0.0);
        anim.set_anim_param(0, 0.5);
        anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
        let mut skin = Vec::new();
        anim.evaluate(&clips, &spaces, &skel, &mut skin);
        // Корень прибит к rest (x/z = 0) — палитра бинд-позы, несмотря на
        // то что сэмплы за 0.25 с уехали бы на x ≈ 1.
        let rest = skel.rest_local.clone();
        assert!(skin[0].abs_diff_eq(skel.skin_matrices(&rest)[0], TOL));
    }

    /// Поворотная часть root motion (33c): дельта yaw по каналу ротации
    /// корня; клип без ротации — ноль.
    #[test]
    fn root_yaw_delta_tracks_rotation_channel() {
        let mut turn = root_strafe_clip(); // duration 2.0
        turn.channels.push(Channel {
            joint: 0,
            target: ChannelTarget::Rotation,
            interp: Interpolation::Linear,
            times: vec![0.0, 2.0],
            // 90°, не 180°: slerp к противоположному кватерниону вырожден
            // (обе дуги равны) — ось может уйти в минус.
            values: ChannelValues::Quat(vec![
                Quat::IDENTITY,
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            ]),
        });
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_on(0, 0, 0.0);
        anim.update(&[turn], &[], 0.5, &SyncGroups::default()); // четверть из 90° за 2 с → 22.5°
        assert!(
            (anim.root_yaw_delta - std::f32::consts::FRAC_PI_8).abs() < TOL,
            "{}",
            anim.root_yaw_delta
        );
        // Клип без канала ротации — ноль.
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_on(0, 0, 0.0);
        anim.update(&[root_strafe_clip()], &[], 0.5, &SyncGroups::default());
        assert!(anim.root_yaw_delta.abs() < 1e-5);
    }

    /// Root motion спейса: угловое среднее по сэмплам (33c).
    #[test]
    fn root_yaw_delta_space_weighted_average() {
        let mk = |yaw_speed: f32| Clip {
            name: "turn".into(),
            duration: 1.0,
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Rotation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::from_rotation_y(yaw_speed)]),
            }],
        };
        // Влево +90°/с, вправо −90°/с; веса (0.75, 0.25) → +45°/с.
        let clips = [
            mk(std::f32::consts::FRAC_PI_2),
            mk(-std::f32::consts::FRAC_PI_2),
        ];
        let spaces = [space_1d()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_space(0, 0, 0.0);
        anim.set_anim_param(0, 0.25);
        anim.update(&clips, &spaces, 0.5, &SyncGroups::default());
        let want = 0.5 * std::f32::consts::FRAC_PI_4; // (0.75−0.25)·90°·0.5
        assert!(
            (anim.root_yaw_delta - want).abs() < TOL,
            "{}",
            anim.root_yaw_delta
        );
    }

    /// FeetLock (32b): контакт по окну события на верхнем клипе базы —
    /// пин захватывается resolve-ом, вне окна сбрасывается.
    #[test]
    fn feet_lock_contacts_window_and_pins() {
        let clip = Clip {
            name: "walk".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 2.0,
            channels: vec![],
            events: vec![AnimEvent {
                name: "шаг".into(),
                t: 0.5,
                t_end: 1.0,
                custom: String::new(),
            }],
        };
        let skel = Skeleton {
            name: "leg".into(),
            parents: vec![-1, 0, 1],
            names: vec!["hip".into(), "knee".into(), "foot".into()],
            rest_local: vec![LocalTransform::default(); 3],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        };
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.set_modifiers(vec![crate::pose_mod::PoseModifier::FeetLock(
            crate::pose_mod::FeetLockModifier::new(vec![0, 1, 2], "шаг".into()),
        )]);
        anim.play_on(0, 0, 0.0);
        // Кэш стопы (end_skel) пишет evaluate — как в кадре (extract).
        let mut skin = Vec::new();
        anim.evaluate(&[clip.clone()], &[], &skel, &mut skin);
        // 0.6 сек — внутри окна [0.5..1.0]: пин захвачен (пол Y = 0).
        anim.update(&[clip.clone()], &[], 0.6, &SyncGroups::default());
        anim.resolve_targets(&Mat4::IDENTITY, |_: u64| None::<Vec3>, |_: Vec3| Some(0.0));
        assert!(
            anim.mod_states.borrow()[0].pin_world.is_some(),
            "пин в контакте"
        );
        // 1.3 сек — окно кончилось: пин сброшен.
        anim.update(&[clip.clone()], &[], 0.7, &SyncGroups::default());
        anim.resolve_targets(&Mat4::IDENTITY, |_: u64| None::<Vec3>, |_: Vec3| Some(0.0));
        assert!(
            anim.mod_states.borrow()[0].pin_world.is_none(),
            "пин вне контакта"
        );
    }

    /// Окно контакта, переходящее через конец лупа (t_end < t).
    #[test]
    fn contact_window_wraps_loop() {
        assert!(in_contact_window(0.5, 1.0, 0.7));
        assert!(!in_contact_window(0.5, 1.0, 1.3));
        assert!(in_contact_window(1.8, 0.2, 1.9));
        assert!(in_contact_window(1.8, 0.2, 0.1));
        assert!(!in_contact_window(1.8, 0.2, 1.0));
    }

    /// Клип «шаг по диагонали»: корень едет из (0,0,0) в (2,0,2) за 2 сек.
    fn root_strafe_clip() -> Clip {
        Clip {
            name: "strafe".into(),
            duration: 2.0,
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 2.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::new(2.0, 0.0, 2.0)]),
            }],
        }
    }

    fn root_motion_animator() -> LayeredAnimator {
        let skel = Skeleton {
            name: "rm".into(),
            parents: vec![-1, 0],
            names: vec!["root".into(), "tip".into()],
            rest_local: vec![
                LocalTransform {
                    t: vec3(0.0, 1.0, 0.0),
                    ..Default::default()
                },
                LocalTransform::default(),
            ],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        };
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_on(0, 0, 0.0);
        anim
    }

    /// Root motion: дельта корня за шаг — по каналу джойнта 0 (скорость
    /// клипа 1 м/с по диагонали).
    #[test]
    fn root_delta_tracks_root_channel() {
        let clips = [root_strafe_clip()];
        let mut anim = root_motion_animator();
        anim.update(&clips, &[], 0.5, &SyncGroups::default()); // t = 0.5: 0.5 м
        assert!(
            anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.5), TOL),
            "{:?}",
            anim.root_delta
        );
        anim.update(&clips, &[], 0.5, &SyncGroups::default()); // t = 1.0
        assert!(anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.5), TOL));
    }

    /// Wrap лупа: шаг через конец клипа — сумма хвоста и начала.
    #[test]
    fn root_delta_wraps_loop() {
        let clips = [root_strafe_clip()];
        let mut anim = root_motion_animator();
        anim.update(&clips, &[], 0.75, &SyncGroups::default()); // t = 0.75
        anim.update(&clips, &[], 1.75, &SyncGroups::default()); // t = 0.5 (wrap): elapsed 1.75 сек × 1 м/с
        assert!(
            anim.root_delta.abs_diff_eq(vec3(1.75, 0.0, 1.75), TOL),
            "{:?}",
            anim.root_delta
        );
    }

    /// Выключенный тумблер или флаг на клипе — дельта ноль.
    #[test]
    fn root_delta_needs_toggle_and_flag() {
        let clips = [root_strafe_clip()];
        let mut anim = root_motion_animator();
        anim.root_motion = false;
        anim.update(&clips, &[], 0.5, &SyncGroups::default());
        assert_eq!(anim.root_delta, Vec3::ZERO);

        let mut anim = root_motion_animator();
        let mut off = root_strafe_clip();
        off.root_motion = false;
        anim.update(&[off], &[], 0.5, &SyncGroups::default());
        assert_eq!(anim.root_delta, Vec3::ZERO);
    }

    /// Пока движущий клип на базе — корень позы прибит по горизонтали к
    /// rest (X/Z), вертикаль анимируется (боб).
    #[test]
    fn evaluate_pins_root_horizontally() {
        let skel = Skeleton {
            name: "rm".into(),
            parents: vec![-1],
            names: vec!["root".into()],
            rest_local: vec![LocalTransform {
                t: vec3(0.0, 1.0, 0.0),
                ..Default::default()
            }],
            inverse_binds: vec![Mat4::IDENTITY],
        };
        // Корень уезжает в (5, 2, 5) — в палитре должен остаться (0, 2, 0).
        let clip = Clip {
            name: "strafe".into(),
            duration: 2.0,
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 2.0],
                values: ChannelValues::Vec3(vec![vec3(5.0, 1.0, 5.0), vec3(5.0, 2.0, 5.0)]),
            }],
        };
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_on(0, 0, 0.0);
        anim.seek(2.0, std::slice::from_ref(&clip), &[]);
        let mut skin = Vec::new();
        anim.evaluate(&[clip], &[], &skel, &mut skin);
        let expected_local = [LocalTransform {
            t: vec3(0.0, 2.0, 0.0),
            ..Default::default()
        }];
        assert!(skin[0].abs_diff_eq(skel.skin_matrices(&expected_local)[0], TOL));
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
            LocalTransform {
                t: vec3(1.0, 0.0, 0.0),
                ..Default::default()
            },
            LocalTransform {
                r: Quat::from_rotation_y(FRAC_PI_2),
                ..Default::default()
            },
        ];
        let models = skel.model_pose(&local);
        // Ребёнок: перенос родителя × свой поворот.
        let expected =
            Mat4::from_rotation_translation(Quat::from_rotation_y(FRAC_PI_2), vec3(1.0, 0.0, 0.0));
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
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            events: Vec::new(),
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
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 2.0,
            events: Vec::new(),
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
        ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
        let mid = ctrl.active_clips()[0].weight;
        assert!(
            mid > 0.4 && mid < 0.6,
            "smoothstep на середине ≈ 0.5: {mid}"
        );
        ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
        assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
    }

    /// play без фейда — мгновенный полный вес.
    #[test]
    fn controller_play_without_fade_is_instant() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
        ctrl.update(&clips, &[], 0.016, &SyncGroups::default());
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
        ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
        let mid = ctrl.active_clips()[0].weight;
        assert!(mid > 0.4 && mid < 0.6, "{mid}");
        ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
        assert!(ctrl.active_clips().is_empty(), "догоревший клип удалён");
    }

    /// cross_fade: входящий и исходящий клипы в сумме дают 1 на всём
    /// протяжении — поза не проваливается в бинд-позу.
    #[test]
    fn controller_cross_fade_keeps_weight_sum() {
        let clips = [
            tip_wave_clip(),
            Clip {
                name: "other".into(),
                ..tip_wave_clip()
            },
        ];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.cross_fade(0, 1, 1.0);
        for _ in 0..10 {
            ctrl.update(&clips, &[], 0.1, &SyncGroups::default());
            let sum: f32 = ctrl.active_clips().iter().map(|a| a.weight).sum();
            assert!((sum - 1.0).abs() < 1e-3, "сумма весов {sum}");
        }
        ctrl.update(&clips, &[], 0.1, &SyncGroups::default());
        let clips_left: Vec<usize> = ctrl.active_clips().iter().map(|a| a.clip).collect();
        assert_eq!(
            clips_left,
            vec![1],
            "исходящий догорел, входящий на полном весе"
        );
    }

    /// Три клипа одновременно: бленд нормируется на Σ весов.
    #[test]
    fn controller_n_way_blend_normalizes() {
        let clips = [
            tip_wave_clip(),
            Clip {
                name: "b".into(),
                ..tip_wave_clip()
            },
            Clip {
                name: "c".into(),
                ..tip_wave_clip()
            },
        ];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.play(1, 0.0);
        ctrl.play(2, 0.0);
        ctrl.fade_to(1, 0.5, 0.0);
        ctrl.fade_to(2, 0.25, 0.0);
        let weights: Vec<f32> = ctrl.active_clips().iter().map(|a| a.weight).collect();
        let total: f32 = weights.iter().sum();
        assert!(
            (total - 1.75).abs() < TOL,
            "сырые веса 1 + 0.5 + 0.25: {weights:?}"
        );
        // evaluate нормирует: результат не зависит от суммы, а от долей.
        let skel = two_joint_skeleton();
        let mut skin = Vec::new();
        ctrl.evaluate(&clips, &[], &skel, &mut skin);
        assert_eq!(skin.len(), 2, "палитра на каждый джойнт");
        // Доли 1/1.75 и 0.5/1.75 — оба клипа вносят вклад (не NaN, не единица).
        assert!(skin
            .iter()
            .all(|m| m.to_cols_array().iter().all(|c| c.is_finite())));
    }

    /// Луп: время обертывается по длительности, не-луп клампится в конце.
    #[test]
    fn controller_update_wraps_loop_clamps_once() {
        let clips = [tip_wave_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.update(&clips, &[], 1.5, &SyncGroups::default());
        assert!(
            (ctrl.active_clips()[0].time - 0.5).abs() < TOL,
            "луп wrap 1.5 → 0.5"
        );

        let mut ctrl2 = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl2.play(0, 0.0);
        ctrl2.set_looping(0, false);
        ctrl2.update(&clips, &[], 2.5, &SyncGroups::default());
        assert!(
            (ctrl2.active_clips()[0].time - 1.0).abs() < TOL,
            "не-луп кламп"
        );
    }

    /// evaluate без клипов — бинд-поза (единичная палитра с I-инверсами).
    #[test]
    fn controller_evaluate_idle_is_bind_pose() {
        let clips = [tip_wave_clip()];
        let skel = two_joint_skeleton();
        let ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        let mut skin = Vec::new();
        ctrl.evaluate(&clips, &[], &skel, &mut skin);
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
        ctrl.evaluate(&clips, &[], &skel, &mut skin);
        let tip = skin[1];
        let rotated = tip.transform_point3(vec3(1.0, 0.0, 0.0));
        let expected = vec3((FRAC_PI_2 / 2.0).cos(), (FRAC_PI_2 / 2.0).sin(), 0.0);
        assert!(
            rotated.abs_diff_eq(expected, 1e-3),
            "{rotated:?} vs {expected:?}"
        );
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
        ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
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
        assert!(
            ctrl.active_clips().is_empty(),
            "мгновенный стоп удаляет клип"
        );
    }

    // ── Слои (этап 31a) ─────────────────────────────────────────────────

    /// Клип «подъём корня по Y от 0 до 2» за 1 сек (канал джойнта 0).
    fn root_lift_clip() -> Clip {
        Clip {
            name: "lift".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(0.0, 2.0, 0.0)]),
            }],
        }
    }

    /// Один слой с весом 1 в Overwrite = прежний плоский стек: палитры
    /// совпадают на каждом шаге (миграция мира бит-в-бит).
    #[test]
    fn layered_single_layer_matches_flat_controller() {
        let clips = [root_lift_clip(), tip_wave_clip()];
        let skel = two_joint_skeleton();
        let mut flat = AnimationController::new(vec![LocalTransform::default(); 2]);
        let mut layered = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        flat.play(0, 0.5);
        layered.layer_mut(0).unwrap().controller.play(0, 0.5);

        let mut fs = Vec::new();
        let mut ls = Vec::new();
        for step in 0..6 {
            flat.update(&clips, &[], 0.1, &SyncGroups::default());
            layered.update(&clips, &[], 0.1, &SyncGroups::default());
            if step == 2 {
                flat.fade_to(1, 0.5, 0.4);
                layered
                    .layer_mut(0)
                    .unwrap()
                    .controller
                    .fade_to(1, 0.5, 0.4);
            }
            flat.evaluate(&clips, &[], &skel, &mut fs);
            layered.evaluate(&clips, &[], &skel, &mut ls);
            assert_eq!(fs.len(), ls.len());
            assert!(
                fs.iter().zip(&ls).all(|(a, b)| a.abs_diff_eq(*b, 1e-4)),
                "шаг {step}: палитры разошлись"
            );
        }
    }

    /// Верхний слой перезаписывает ТОЛЬКО свои джойнты: корень остаётся от
    /// базы, кончик = lerp(rest, wave, вес слоя).
    #[test]
    fn layer_overwrite_covers_only_animated_joints() {
        let clips = [root_lift_clip(), tip_wave_clip()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        anim.layer_mut(0).unwrap().controller.play(0, 0.0);
        anim.layer_mut(0).unwrap().controller.set_time(0, 0.5); // корень +1 по Y

        assert_eq!(anim.add_layer(LayerMode::Overwrite, 0.6), Some(1));
        anim.layer_mut(1).unwrap().controller.play(1, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(1, 1.0); // кончик 90°

        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        // Корень — от базы без изменений (свой канал слоя 0).
        let root = skin[0].transform_point3(Vec3::ZERO);
        assert!(root.abs_diff_eq(vec3(0.0, 1.0, 0.0), 1e-3), "{root:?}");
        // Кончик — перезапись с весом 0.6: lerp(rest, 90°, 0.6) = 54°.
        let tip = skin[1].transform_point3(vec3(1.0, 0.0, 0.0));
        let a = 0.6 * FRAC_PI_2;
        let expected = vec3(a.cos(), 1.0 + a.sin(), 0.0);
        assert!(tip.abs_diff_eq(expected, 1e-3), "{tip:?} vs {expected:?}");
    }

    /// Аддитивный слой прибавляет смещение от rest поверх базы.
    #[test]
    fn additive_layer_offsets_base() {
        let clips = [root_lift_clip()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        anim.layer_mut(0).unwrap().controller.play(0, 0.0);
        anim.layer_mut(0).unwrap().controller.set_time(0, 0.5); // +1 по Y

        anim.add_layer(LayerMode::Additive, 1.0);
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(0, 1.0); // +2 от rest

        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let root = skin[0].transform_point3(Vec3::ZERO);
        assert!(root.abs_diff_eq(vec3(0.0, 3.0, 0.0), 1e-3), "{root:?}");

        // Вес 0.5 — половина смещения: 1 + 1 = 2.
        anim.set_layer_weight(1, 0.5);
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let root = skin[0].transform_point3(Vec3::ZERO);
        assert!(root.abs_diff_eq(vec3(0.0, 2.0, 0.0), 1e-3), "{root:?}");
    }

    /// Слой с нулевым весом не влияет на позу.
    #[test]
    fn layer_weight_zero_ignores_layer() {
        let clips = [root_lift_clip()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        anim.layer_mut(0).unwrap().controller.play(0, 0.0);
        anim.layer_mut(0).unwrap().controller.set_time(0, 0.5);

        anim.add_layer(LayerMode::Overwrite, 0.0);
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(0, 1.0); // перезапись на 2

        let mut with_layer = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut with_layer);
        let mut flat_only = Vec::new();
        anim.layers()[0]
            .controller
            .evaluate(&clips, &[], &skel, &mut flat_only);
        assert!(
            with_layer
                .iter()
                .zip(&flat_only)
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-4)),
            "нулевой слой не должен менять палитру"
        );
    }

    /// Клип с каналами на обоих джойнтах: корень поднимается на +1 по Y,
    /// кончик поворачивается до 90° за 1 с.
    fn whole_body_clip() -> Clip {
        Clip {
            name: "whole".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            events: Vec::new(),
            channels: vec![
                Channel {
                    joint: 0,
                    target: ChannelTarget::Translation,
                    interp: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(0.0, 1.0, 0.0)]),
                },
                Channel {
                    joint: 1,
                    target: ChannelTarget::Rotation,
                    interp: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: ChannelValues::Quat(vec![
                        Quat::IDENTITY,
                        Quat::from_rotation_z(FRAC_PI_2),
                    ]),
                },
            ],
        }
    }

    /// nStartBone (51c): слой «кость и дети» — кончик пишется, корень
    /// НЕ трогается даже при канале корня в клипе слоя.
    #[test]
    fn start_bone_limits_layer_to_subtree() {
        let skel = two_joint_skeleton();
        let clips = [whole_body_clip()];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.layer_mut(1).unwrap().start_bone = Some("Tip".into());
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);

        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let root = skin[0].transform_point3(Vec3::ZERO);
        assert!(
            root.abs_diff_eq(Vec3::ZERO, 1e-3),
            "корень в rest: {root:?}"
        );
        let tip = skin[1].transform_point3(vec3(1.0, 0.0, 0.0));
        let expected = vec3(0.0, 1.0, 0.0); // (1,0,0), повёрнутый на 90°
        assert!(tip.abs_diff_eq(expected, 1e-3), "{tip:?} vs {expected:?}");
    }

    /// nStartBone (51c): имя кости не найдено — слой не режется (полное
    /// покрытие каналов, прежняя семантика).
    #[test]
    fn start_bone_unknown_keeps_full_coverage() {
        let skel = two_joint_skeleton();
        let clips = [whole_body_clip()];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.layer_mut(1).unwrap().start_bone = Some("нет-такой".into());
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);

        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let root = skin[0].transform_point3(Vec3::ZERO);
        assert!(root.abs_diff_eq(vec3(0.0, 1.0, 0.0), 1e-3), "{root:?}");
    }

    /// Морф-канал (51d): канал MorphWeights попадает в слитый кадр —
    /// `morph_frame` отдаёт вес [1.0] после полного проигрыша клипа.
    #[test]
    fn morph_channel_modifies_weight() {
        let skel = two_joint_skeleton();
        let mut clip = whole_body_clip();
        clip.name = "grin".into();
        clip.channels.push(Channel {
            joint: 0,
            target: ChannelTarget::MorphWeights,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Weights(vec![vec![0.0], vec![1.0]]),
        });
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);

        let mut skin = Vec::new();
        anim.evaluate(&[clip.clone()], &[], &skel, &mut skin);
        let frame = anim.morph_frame();
        assert_eq!(frame, vec![1.0], "морф-кадр после полного веса: {frame:?}");
    }

    /// Морф-бленд (51d): Overwrite-слой с weight 0.5 даёт полсуммы между
    /// базой (морф = 1.0) и слоем (морф = 0.0).
    #[test]
    fn morph_layer_half_blend() {
        let skel = two_joint_skeleton();
        let ch = |keys: Vec<Vec<f32>>| Channel {
            joint: 0,
            target: ChannelTarget::MorphWeights,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Weights(keys),
        };
        let mut base = whole_body_clip();
        base.name = "base".into();
        base.channels.push(ch(vec![vec![1.0], vec![1.0]]));
        let mut top = whole_body_clip();
        top.name = "top".into();
        top.channels.push(ch(vec![vec![0.0], vec![0.0]]));
        let clips = [base, top];

        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        // Базовый слой (0) играет base-клип полностью, нормированный
        // слой 1 с weight 0.5 — top-клип с нулями.
        anim.layer_mut(0).unwrap().controller.play(0, 0.0);
        anim.layer_mut(0).unwrap().controller.set_time(0, 1.0);
        anim.add_layer(LayerMode::Overwrite, 0.5); // слой 1 поверх базы 0
        anim.layer_mut(1).unwrap().controller.play(1, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(1, 1.0);
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let frame = anim.morph_frame();
        assert_eq!(frame, vec![0.5], "полсуммы 1.0 и 0.0: {frame:?}");
    }

    /// Морф-слой без канала (51d): клипы без морф-каналов — фрейм
    /// остаётся пустым, инстанс рисуется обычным draw.
    #[test]
    fn no_morph_channels_leave_empty_frame() {
        let skel = two_joint_skeleton();
        let clips = [whole_body_clip()];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        assert!(anim.morph_frame().is_empty(), "без каналов — пусто");
    }

    /// Инерциализация (51e): склейка на переключении — первый кадр нового
    /// клипа продолжает позу OLD слоя (без рывка); дефолт Smoothstep не
    /// меняет прежнее поведение.
    #[test]
    fn inertialize_switch_holds_old_pose() {
        let skel = two_joint_skeleton();
        let clips = [
            tip_wave_clip(),
            Clip {
                name: "hold".into(),
                ..tip_wave_clip()
            },
        ];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.set_layer_fade_mode(1, FadeMode::Inertialize);
        // Разогрев кэша (51e): слой обязан иметь позу прошлого evaluate.
        anim.play_on(1, 0, 0.0);
        anim.update(&clips, &[], 0.5, &SyncGroups::default());
        let mut before = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut before);
        // Переключение на клип B (его t=0 — identity) с окном 0.25 c.
        anim.play_on(1, 1, 0.25);
        let mut after = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut after);
        // elapsed = 0: offset полный — слой продолжает позу A (t=0.5).
        for (a, b) in before[1]
            .to_cols_array()
            .iter()
            .zip(after[1].to_cols_array())
        {
            assert!((a - b).abs() < 1e-4, "поз-рывок на склейке: {a} vs {b}");
        }
    }

    /// Инерциализация (51e): смещение монотонно тухнет к целевой позе.
    #[test]
    fn inertialize_offset_decays_toward_target() {
        let skel = two_joint_skeleton();
        // B — пустой клип: целевая поза кончика — rest (identity).
        let b = Clip {
            name: "b".into(),
            duration: 1.0,
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
        };
        let clips = [tip_wave_clip(), b];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.set_layer_fade_mode(1, FadeMode::Inertialize);
        anim.play_on(1, 0, 0.0);
        anim.update(&clips, &[], 0.5, &SyncGroups::default());
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        anim.play_on(1, 1, 0.25);
        // offset: e = 1 → полный, дальше экспонента класть вниз.
        let mut angles = Vec::new();
        for _ in 0..3 {
            let mut skin = Vec::new();
            anim.evaluate(&clips, &[], &skel, &mut skin);
            let ang = quat_angle_z(Quat::from_mat4(&skin[1]));
            angles.push(ang.abs());
            anim.update(&clips, &[], 0.1, &SyncGroups::default());
        }
        assert!(
            angles[1] < angles[0] && angles[2] < angles[1],
            "offset должен тухнуть монотонно: {angles:?}"
        );
        assert!(angles[2] < 0.12, "у конца окна почти целевая: {angles:?}");
    }

    /// Инерциализация (51e): после окна (elapsed ≥ dur) состояние гасится,
    /// слой рисует новую очередь как есть.
    #[test]
    fn inertialize_state_expires_after_window() {
        let skel = two_joint_skeleton();
        let b = Clip {
            name: "b".into(),
            duration: 1.0,
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
        };
        let clips = [tip_wave_clip(), b];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.set_layer_fade_mode(1, FadeMode::Inertialize);
        anim.play_on(1, 0, 0.0);
        anim.update(&clips, &[], 0.5, &SyncGroups::default());
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        anim.play_on(1, 1, 0.25);
        anim.update(&clips, &[], 0.3, &SyncGroups::default()); // 0.3 ≥ 0.25 — окно истекло
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        assert!(
            anim.layer(1).unwrap().inertial.is_none(),
            "окно истекло — состояние сброшено"
        );
        let ang = quat_angle_z(Quat::from_mat4(&skin[1]));
        assert!(ang.abs() < 1e-5, "без offset — rest: {ang}");
    }

    /// Инерциализация (51e): скорость сустава со старта пробрасывается в
    /// переход (вращение клипа A продолжается после мгновенного свича).
    #[test]
    fn inertialize_velocity_kicks_rotation() {
        let skel = two_joint_skeleton();
        let b = Clip {
            name: "b".into(),
            duration: 1.0,
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
        };
        let clips = [tip_wave_clip(), b];
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.set_layer_fade_mode(1, FadeMode::Inertialize);
        // Два evaluate каждого по update — кэш берёт линейную скорость
        // клипа A (π/2 рад/с на середине хода).
        anim.play_on(1, 0, 0.0);
        anim.update(&clips, &[], 0.25, &SyncGroups::default());
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        anim.update(&clips, &[], 0.25, &SyncGroups::default());
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        anim.play_on(1, 1, 0.25);
        anim.update(&clips, &[], 0.05, &SyncGroups::default()); // e ≈ 0.30
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let ang = quat_angle_z(Quat::from_mat4(&skin[1]));
        // С весом e e·δ₀ ≈ 0.24 рад; плюс велое слагаемое t·e·(ω+λδ₀) —
        // суммарный поворот уходит в ~0.52 рад. Без скорости — не доходит
        // даже до 0.3 рад.
        assert!(
            (0.35..0.75).contains(&ang),
            "скорость должна докручивать переход: {ang}"
        );
    }

    /// start_at_phase ждёт пересечения фазы опорным клипом; без опоры —
    /// немедленный старт.
    #[test]
    fn start_at_phase_waits_for_phase_crossing() {
        let clips = [
            tip_wave_clip(),
            Clip {
                name: "b".into(),
                ..tip_wave_clip()
            },
        ];
        let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        anim.layer_mut(0).unwrap().controller.play(0, 0.0); // луп, 1 с
        anim.start_at_phase(0, 1, 0.5, 0.0);

        anim.update(&clips, &[], 0.3, &SyncGroups::default());
        let active: Vec<usize> = anim
            .layer(0)
            .unwrap()
            .controller
            .active_clips()
            .iter()
            .map(|a| a.clip)
            .collect();
        assert_eq!(active, vec![0], "до фазы второй клип не входит");

        anim.update(&clips, &[], 0.3, &SyncGroups::default()); // 0.3 → 0.6: фаза 0.5 пройдена
        let active: Vec<usize> = anim
            .layer(0)
            .unwrap()
            .controller
            .active_clips()
            .iter()
            .map(|a| a.clip)
            .collect();
        assert!(active.contains(&1), "после фазы клип играет: {active:?}");

        // Без активных клипов на слое — немедленный старт.
        let mut anim2 = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        anim2.add_layer(LayerMode::Overwrite, 1.0);
        anim2.start_at_phase(1, 0, 0.5, 0.0);
        anim2.update(&clips, &[], 0.016, &SyncGroups::default());
        let active: Vec<usize> = anim2
            .layer(1)
            .unwrap()
            .controller
            .active_clips()
            .iter()
            .map(|a| a.clip)
            .collect();
        assert_eq!(active, vec![0], "пустой слой — старт сразу");
    }

    /// Кап слоёв; база неудаляема; удаление слоя снимает его отложенные
    /// старты.
    #[test]
    fn add_remove_layers_caps_and_base_protected() {
        let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        assert_eq!(anim.layers().len(), 1, "база создана");
        assert_eq!(anim.add_layer(LayerMode::Overwrite, 1.0), Some(1));
        assert_eq!(anim.add_layer(LayerMode::Additive, 0.5), Some(2));
        assert_eq!(anim.add_layer(LayerMode::Overwrite, 1.0), Some(3));
        assert_eq!(
            anim.add_layer(LayerMode::Overwrite, 1.0),
            None,
            "кап 4 слоёв"
        );

        anim.remove_layer(0);
        assert_eq!(anim.layers().len(), 4, "база неудаляема");
        anim.remove_layer(1);
        assert_eq!(anim.layers().len(), 3);

        // Отложенный старт в несуществующий слой игнорируется молча.
        anim.start_at_phase(9, 0, 0.5, 0.0);
        let clips = [tip_wave_clip()];
        anim.update(&clips, &[], 0.1, &SyncGroups::default()); // не паникует
    }

    // ── События (этап 31b) ──────────────────────────────────────────────

    /// Клип с событием в окне [0.5, 0.7] («шаг»).
    fn stepped_clip() -> Clip {
        Clip {
            name: "run".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            channels: Vec::new(),
            events: vec![AnimEvent {
                name: "шаг".into(),
                t: 0.5,
                t_end: 0.7,
                custom: "footstep.wav".into(),
            }],
        }
    }

    /// Событие срабатывает один раз при пересечении начала окна; take
    /// опустошает шину.
    #[test]
    fn event_fires_once_on_window_crossing() {
        let clips = [stepped_clip()];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.update(&clips, &[], 0.3, &SyncGroups::default()); // 0 → 0.3: не дошло
        assert!(ctrl.take_frame_events().is_empty());
        ctrl.update(&clips, &[], 0.3, &SyncGroups::default()); // 0.3 → 0.6: пересекло 0.5
        let fired = ctrl.take_frame_events();
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(fired[0].0, 0);
        assert_eq!(fired[0].1.name, "шаг");
        assert_eq!(fired[0].1.custom, "footstep.wav");
        assert!(ctrl.take_frame_events().is_empty(), "take опустошает");
        // Повторный проход того же окна — только на следующем витке лупа.
        ctrl.update(&clips, &[], 0.3, &SyncGroups::default());
        assert!(ctrl.take_frame_events().is_empty());
    }

    /// Wrap лупа ловит событие у границы (0.95 при 0.9 → 0.1).
    #[test]
    fn event_fires_on_loop_wrap() {
        let clips = [Clip {
            name: "loop".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            channels: Vec::new(),
            events: vec![AnimEvent {
                name: "конец".into(),
                t: 0.95,
                t_end: 0.95,
                custom: String::new(),
            }],
        }];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.update(&clips, &[], 0.9, &SyncGroups::default());
        assert!(ctrl.take_frame_events().is_empty());
        ctrl.update(&clips, &[], 0.2, &SyncGroups::default()); // 0.9 → 0.1 через 1.0
        let fired = ctrl.take_frame_events();
        assert_eq!(fired.len(), 1, "wrap-пересечение ловится: {fired:?}");
    }

    /// Событие в нуле срабатывает на первом кадре клипа.
    #[test]
    fn event_at_zero_fires_on_first_frame() {
        let clips = [Clip {
            name: "hit".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            channels: Vec::new(),
            events: vec![AnimEvent {
                name: "удар".into(),
                t: 0.0,
                t_end: 0.0,
                custom: String::new(),
            }],
        }];
        let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
        ctrl.play(0, 0.0);
        ctrl.update(&clips, &[], 0.016, &SyncGroups::default());
        assert_eq!(ctrl.take_frame_events().len(), 1, "стартовое событие");
        ctrl.update(&clips, &[], 0.016, &SyncGroups::default());
        assert!(ctrl.take_frame_events().is_empty(), "один раз");
    }

    /// Шина слоёного аниматора несёт индекс слоя.
    #[test]
    fn layered_events_carry_layer_index() {
        let clips = [stepped_clip()];
        let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
        anim.add_layer(LayerMode::Overwrite, 1.0);
        anim.layer_mut(1).unwrap().controller.play(0, 0.0);
        anim.update(&clips, &[], 0.6, &SyncGroups::default());
        let fired = anim.take_events();
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(fired[0].layer, 1);
        assert_eq!(fired[0].clip, 0);
        assert!((fired[0].time - 0.5).abs() < TOL);
    }

    // 51a: секции-монтажи.

    /// Клип 4 с, корень едет по X со скоростью 1 м/с (для окон и root motion).
    fn window_walk_clip() -> Clip {
        Clip {
            name: "walk".into(),
            duration: 4.0,
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 4.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0)]),
            }],
        }
    }

    /// Три секции: L1 [0..1] → L2 [2..3] → L2 [3..4] (комбо из двух ударов),
    /// одиночная L3 [1..2] с next на L1.
    fn section_animator() -> (LayeredAnimator, [Clip; 1]) {
        let skel = two_joint_skeleton();
        (
            LayeredAnimator::new(skel.rest_local.clone()),
            [window_walk_clip()],
        )
    }

    fn chain_sections() -> Vec<ClipSection> {
        vec![
            ClipSection {
                name: "L1".into(),
                clip: 0,
                start: 0.0,
                end: 1.0,
                next: Some(1),
            },
            ClipSection {
                name: "L2".into(),
                clip: 0,
                start: 2.0,
                end: 3.0,
                next: Some(2),
            },
            ClipSection {
                name: "L3".into(),
                clip: 0,
                start: 3.0,
                end: 4.0,
                next: None,
            },
        ]
    }

    /// Резолвер: цепочка разворачивается, цикл срезается, битый старт None.
    #[test]
    fn chain_resolves_and_cuts_cycles() {
        let flat = vec![ClipSection {
            name: "A".into(),
            clip: 0,
            start: 0.0,
            end: 1.0,
            next: None,
        }];
        let single = resolve_section_chain(&flat, 0).unwrap();
        assert_eq!(single.window, (0.0, 1.0));
        assert!(single.next.is_none());

        // Цикл второго клипа в первый: от 0 -> 1 -> 0 (срез).
        let cyc = vec![
            ClipSection {
                name: "A".into(),
                clip: 0,
                start: 0.0,
                end: 1.0,
                next: Some(1),
            },
            ClipSection {
                name: "B".into(),
                clip: 0,
                start: 1.0,
                end: 2.0,
                next: Some(0),
            },
        ];
        let entry = resolve_section_chain(&cyc, 0).unwrap();
        assert_eq!(entry.window, (0.0, 1.0));
        let second = entry.next.as_ref().unwrap();
        assert_eq!(second.window, (1.0, 2.0));
        assert!(second.next.is_none(), "цикл срезан");

        // Битый next срезает хвост; битый старт — None.
        let broken = vec![ClipSection {
            name: "A".into(),
            clip: 0,
            start: 0.0,
            end: 1.0,
            next: Some(5),
        }];
        let entry = resolve_section_chain(&broken, 0).unwrap();
        assert!(entry.next.is_none());
        assert!(resolve_section_chain(&broken, 7).is_none());
    }

    /// Обёртка LayeredAnimator: play_section_on принимает реестр секций.
    #[test]
    fn play_section_on_resolves_registry() {
        let sections = chain_sections();
        let (mut anim, clips) = section_animator();
        anim.play_section_on(0, &sections, 0, 0.0);
        anim.update(&clips, &[], 0.1, &SyncGroups::default());
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert_eq!(a.clip, 0);
        assert_eq!(a.looping, false, "секция не луп");
        assert_eq!(a.window, Some((0.0, 1.0)));
        assert!((a.time - 0.1).abs() < TOL);
        // Битый реестр (индекс мимо) — стек пуст.
        let (mut anim, clips) = section_animator();
        anim.play_section_on(0, &sections, 9, 0.0);
        anim.update(&clips, &[], 0.0, &SyncGroups::default());
        assert_eq!(anim.layer(0).unwrap().controller.active_clips().len(), 0);
    }

    /// Конец окна держит последний кадр (секция без next: время клампится).
    #[test]
    fn section_window_clamps_at_end() {
        let sections = chain_sections();
        let (mut anim, clips) = section_animator();
        anim.play_section_on(0, &sections, 2, 0.0); // L3 [3..4], next нет
        anim.update(&clips, &[], 0.4, &SyncGroups::default());
        anim.update(&clips, &[], 0.5, &SyncGroups::default());
        anim.update(&clips, &[], 5.0, &SyncGroups::default()); // далеко за конец окна
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert!(
            (a.time - 4.0).abs() < TOL,
            "держит конечный кадр: t={}",
            a.time
        );
    }

    /// Авто-цепочка: L1 → L2 по концу окна, время ровно на старте нового
    /// окна, кадр цепочки гасит root delta (старое время — чужой таймлайн).
    #[test]
    fn section_chain_advances_to_next_window() {
        let sections = chain_sections();
        let (mut anim, clips) = section_animator();
        anim.play_section_on(0, &sections, 0, 0.0); // L1 [0..1] → L2 [2..3] → L3
        anim.update(&clips, &[], 1.2, &SyncGroups::default()); // дошёл до 1.0 (конец L1) → цепочка на L2
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert!((a.time - 2.0).abs() < TOL, "старт окна L2: t={}", a.time);
        assert_eq!(anim.root_delta, Vec3::ZERO, "кадр цепочки без дельты");
        anim.update(&clips, &[], 0.3, &SyncGroups::default()); // дальше — нормальная дельта в новом окне
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert!((a.time - 2.3).abs() < TOL, "играем в окне L2: t={}", a.time);
        assert!(
            anim.root_delta.abs_diff_eq(vec3(0.3, 0.0, 0.0), TOL),
            "{:?}",
            anim.root_delta
        );
    }

    /// События вне окна молчат, на границе стартового кадра окна срабатывают.
    #[test]
    fn section_events_filtered_to_window() {
        let mut clip = window_walk_clip();
        clip.events = vec![
            AnimEvent {
                name: "в-L1".into(),
                t: 0.5,
                t_end: 0.5,
                custom: String::new(),
            },
            AnimEvent {
                name: "в-паузе".into(),
                t: 1.5,
                t_end: 1.5,
                custom: String::new(),
            },
        ];
        let sections = [ClipSection {
            name: "L1".into(),
            clip: 0,
            start: 0.0,
            end: 1.0,
            next: None,
        }];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_section_on(0, &sections, 0, 0.0);
        anim.update(&[clip.clone()], &[], 0.6, &SyncGroups::default()); // t: 0 → 0.6, прошёл 0.5
        let fired = anim.take_events();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].event.name, "в-L1");
        anim.update(&[clip.clone()], &[], 0.6, &SyncGroups::default()); // t: 0.6 → 1.0 — кламп; 1.5 вне окна
        assert!(anim.take_events().is_empty(), "событие за окном молчит");
        anim.update(&[clip], &[], 4.0, &SyncGroups::default());
        assert!(anim.take_events().is_empty());
    }

    /// Событие ровно на старте окна срабатывает сразу (эжект «fresh»).
    #[test]
    fn section_event_at_window_start_fires_on_first_frame() {
        let mut clip = window_walk_clip();
        clip.events = vec![AnimEvent {
            name: "импакт".into(),
            t: 2.0,
            t_end: 2.0,
            custom: String::new(),
        }];
        let sections = [ClipSection {
            name: "удар".into(),
            clip: 0,
            start: 2.0,
            end: 3.0,
            next: None,
        }];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_section_on(0, &sections, 0, 0.0);
        anim.update(&[clip], &[], 0.016, &SyncGroups::default());
        let fired = anim.take_events();
        assert_eq!(fired.len(), 1, "стартовое событие окна: {fired:?}");
        assert_eq!(fired[0].event.name, "импакт");
    }

    /// Root delta в окне: сегменты по границам окна (а не клипа) —
    /// овершут за конец окна считается от его начала.
    #[test]
    fn section_root_delta_window_bounds() {
        let sections = [ClipSection {
            name: "ход".into(),
            clip: 0,
            start: 1.0,
            end: 3.0,
            next: None,
        }];
        let clips = [window_walk_clip()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_section_on(0, &sections, 0, 0.0); // окно [1..3], время = 1.0
        anim.update(&clips, &[], 0.5, &SyncGroups::default()); // 1.0 → 1.5: ровно 0.5 м
        assert!(
            anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.0), TOL),
            "{:?}",
            anim.root_delta
        );
        anim.update(&clips, &[], 2.5, &SyncGroups::default()); // овершут: держим 3.0, двусегментная формула
        assert!(
            anim.root_delta.abs_diff_eq(vec3(2.5, 0.0, 0.0), TOL),
            "{:?}",
            anim.root_delta
        );
    }

    /// jump_window (аналог JumpToSection): играющий клип переключается на
    /// месте — вес не гасится, окно и время меняются.
    #[test]
    fn section_jump_switches_in_place() {
        let sections = chain_sections();
        let clips = [window_walk_clip()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_section_on(0, &sections, 0, 0.0); // окно [0..1]
        anim.update(&clips, &[], 0.5, &SyncGroups::default());
        anim.jump_section_on(0, &sections, 1); // окно [2..3]
        let entries = anim.layer(0).unwrap().controller.active_clips();
        assert_eq!(entries.len(), 1, "тот же клип, не второй вход");
        assert_eq!(entries[0].window, Some((2.0, 3.0)));
        assert_eq!(entries[0].time, 2.0);
        assert!((entries[0].weight - 1.0).abs() < TOL, "вес не сброшен");
        // Дальше играем до конца окна.
        anim.update(&clips, &[], 1.5, &SyncGroups::default());
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert!((a.time - 3.0).abs() < TOL);
    }

    /// set_next_window (окно комбо): след окна комбо меняется в рантайме;
    /// пустой next держит последний кадр окна.
    #[test]
    fn section_set_next_retargets_chain() {
        let sections = chain_sections();
        let clips = [window_walk_clip()];
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_section_on(0, &sections, 0, 0.0); // [0..1] → L2
        anim.set_next_section_on(0, 0, &sections, Some(2)); // окно комбо: → L3
        anim.update(&clips, &[], 1.2, &SyncGroups::default());
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert!(
            (a.time - 3.0).abs() < TOL,
            "старт L3 при цепочке: t={}",
            a.time
        );
        // Пустой next: конец окна держит последний кадр.
        let (mut anim, clips) = section_animator();
        anim.play_section_on(0, &sections, 2, 0.0); // L3 [3..4] уже без next
        anim.set_next_section_on(0, 0, &sections, None);
        anim.update(&clips, &[], 2.0, &SyncGroups::default()); // сильно за конец окна
        let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
        assert!((a.time - 4.0).abs() < TOL, "держит конечный кадр окна");
    }

    // ---- Sync-группы (51f) ----

    /// «Шаг в шаг»: два аниматора с клипами разной длительности в одной
    /// группе — фаза общая (часы мира), время члена = фаза × длительность.
    #[test]
    fn sync_group_shares_phase_across_controllers() {
        let mk = |name: &str, dur: f32| Clip {
            name: name.into(),
            duration: dur,
            root_motion: false,
            curves: Vec::new(),
            sync_group: Some("локомоция".into()),
            events: Vec::new(),
            channels: Vec::new(),
        };
        let clips = [mk("бег", 1.0), mk("шаг", 0.5)];
        let skel = two_joint_skeleton();
        let mut lead = AnimationController::new(skel.rest_local.clone());
        let mut follow = AnimationController::new(skel.rest_local.clone());
        lead.play(0, 0.0);
        follow.play(1, 0.0);
        let mut sync = SyncGroups::default();
        // Мир продвигает часы раз за кадр (цикл — самый длинный член, 1.0);
        // контроллеры только читают фазу — второй аниматор не двигает часы.
        for _ in 0..2 {
            sync.advance("локомоция", 0.25, 1.0);
            lead.update(&clips, &[], 0.25, &sync);
            follow.update(&clips, &[], 0.25, &sync);
        }
        let (a, b) = (lead.active[0].time, follow.active[0].time);
        assert!(
            (a - 0.5).abs() < TOL && (b - 0.25).abs() < TOL,
            "a={a} b={b}"
        );
        assert!(
            ((a / clips[0].duration) - (b / clips[1].duration)).abs() < TOL,
            "нормированные фазы равны: {a}/{b}"
        );
    }

    /// Вход на бегущие часы: время скачком на чужой таймлайн (фаза 0.9),
    /// кадр входа молчит по событиям; дальше события ловятся как обычно.
    #[test]
    fn sync_group_join_snaps_and_silences_events() {
        let clip = Clip {
            name: "бег".into(),
            duration: 1.0,
            root_motion: false,
            curves: Vec::new(),
            sync_group: Some("g".into()),
            events: vec![
                AnimEvent {
                    name: "шаг".into(),
                    t: 0.0,
                    t_end: 0.0,
                    custom: String::new(),
                },
                AnimEvent {
                    name: "тап".into(),
                    t: 0.05,
                    t_end: 0.05,
                    custom: String::new(),
                },
            ],
            channels: Vec::new(),
        };
        let skel = two_joint_skeleton();
        let mut ctl = AnimationController::new(skel.rest_local.clone());
        ctl.play(0, 0.0);
        let mut sync = SyncGroups::default();
        sync.advance("g", 0.9, 1.0); // часы уже бегут: фаза 0.9
        ctl.update(&[clip.clone()], &[], 0.1, &sync);
        assert!(
            (ctl.active[0].time - 0.9).abs() < TOL,
            "снеп на групповую фазу: {}",
            ctl.active[0].time
        );
        assert!(
            ctl.take_frame_events().is_empty(),
            "кадр входа молчит — снеп не зажигает хвост событий"
        );
        // Следующий кадр: фаза 0.9 → 1.0 (wrap 0.0) — «шаг» на границе
        // ловится wrap-веткой, «тап» на 0.05 молчит.
        sync.advance("g", 0.1, 1.0);
        ctl.update(&[clip], &[], 0.1, &sync);
        let evs = ctl.take_frame_events();
        assert_eq!(evs.len(), 1, "wrap ловит ровно событие на 0.0");
        assert_eq!(evs[0].1.name, "шаг");
    }

    /// PhaseSource::Own — изоляция члена: своя таймлиния даже при
    /// sync-группе на клипе (часы группы в этот кадр игнорируются).
    #[test]
    fn sync_group_own_source_ticks_own_time() {
        let clip = Clip {
            name: "бег".into(),
            duration: 1.0,
            root_motion: false,
            curves: Vec::new(),
            sync_group: Some("g".into()),
            events: Vec::new(),
            channels: Vec::new(),
        };
        let skel = two_joint_skeleton();
        let mut ctl = AnimationController::new(skel.rest_local.clone());
        ctl.play(0, 0.0);
        ctl.active[0].phase_source = PhaseSource::Own;
        let mut sync = SyncGroups::default();
        sync.set_phase("g", 0.9);
        ctl.update(&[clip], &[], 0.25, &sync);
        assert!(
            (ctl.active[0].time - 0.25).abs() < TOL,
            "свой тик, не групповая фаза: {}",
            ctl.active[0].time
        );
    }

    /// Спейс-член группы: фаза спейса — групповая (свой темп снят).
    #[test]
    fn sync_group_space_reads_group_phase() {
        let mut space = space_1d();
        space.sync_group = Some("подъём".into());
        let clips = space_clips();
        let skel = two_joint_skeleton();
        let mut ctl = AnimationController::new(skel.rest_local.clone());
        ctl.play_space(0, 0.0);
        let mut sync = SyncGroups::default();
        sync.advance("подъём", 0.3, 1.0);
        // Свой тик дал бы фазу 1.0 (wrap 0.0); групповая фаза — 0.3.
        ctl.update(&clips, &[space], 1.0, &sync);
        assert!(
            (ctl.active_spaces()[0].phase - 0.3).abs() < TOL,
            "фаза спейса = фаза часов: {}",
            ctl.active_spaces()[0].phase
        );
    }

    /// Root motion члена группы: «виртуальное прошлое» по темпу часов
    /// (prev = now − rate·dt) — дельта честная при растянутом цикле
    /// (цикл группы 4.0, клип 2.0 → член играет вдвое медленнее).
    #[test]
    fn sync_group_root_motion_keeps_virtual_tempo() {
        let mut clip = root_strafe_clip(); // 2 с, корень 1 м/с по диагонали
        clip.sync_group = Some("g".into());
        let clips = [clip];
        let mut anim = root_motion_animator();
        let mut sync = SyncGroups::default();
        for _ in 0..4 {
            sync.advance("g", 1.0, 4.0); // фазовый шаг 0.25 (четвёртый — wrap)
            anim.update(&clips, &[], 1.0, &sync);
            // 0.25 фазы × 2.0 с = 0.5 с клипа → 0.5 м (не 1 м своего темпа).
            assert!(
                anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.5), TOL),
                "{:?}",
                anim.root_delta
            );
        }
    }

    // ---- Кривые параметров (51g) ----

    /// Кривая веса хитбокса сэмплируется в шину кадра: линейная
    /// интерполяция по ключам, луп wrap держит края трека.
    #[test]
    fn clip_curve_fires_to_bus() {
        let clip = Clip {
            name: "бег".into(),
            duration: 1.0,
            root_motion: false,
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
            curves: vec![AnimCurve {
                name: "хитбокс".into(),
                times: vec![0.0, 0.5, 1.0],
                values: vec![0.0, 1.0, 0.0],
            }],
        };
        let skel = two_joint_skeleton();
        let mut ctl = AnimationController::new(skel.rest_local.clone());
        ctl.play(0, 0.0);
        // t = 0.5: ключ «пик», значение ровно 1.0.
        ctl.update(&[clip.clone()], &[], 0.5, &SyncGroups::default());
        let fired = ctl.take_frame_curves();
        assert_eq!(fired.len(), 1, "одна кривая → одна запись кадра");
        assert_eq!(fired[0].0, 0, "индекс клипа");
        assert_eq!(fired[0].1, "хитбокс");
        assert!((fired[0].2 - 1.0).abs() < TOL, "{}", fired[0].2);
        // Луп wrap: t = 1.0 → 0.0, значение возвращается к 0.
        ctl.update(&[clip], &[], 0.5, &SyncGroups::default());
        let fired = ctl.take_frame_curves();
        assert!((fired[0].2 - 0.0).abs() < TOL, "{}", fired[0].2);
        // Take опустошает.
        assert!(ctl.take_frame_curves().is_empty());
    }

    /// Значение кривой умножается на вес клипа: бленд двух клипов с
    /// одноимённой кривой — две записи шины, сумма = параметрический вес.
    #[test]
    fn clip_curve_blends_by_weight() {
        let mk = |v: f32| Clip {
            name: "удар".into(),
            duration: 1.0,
            root_motion: false,
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
            curves: vec![AnimCurve {
                name: "хитбокс".into(),
                times: vec![0.0],
                values: vec![v],
            }],
        };
        let clips = [mk(0.5), mk(1.0)];
        let skel = two_joint_skeleton();
        let mut ctl = AnimationController::new(skel.rest_local.clone());
        ctl.play(0, 0.0);
        ctl.play(1, 0.0);
        ctl.active[0].weight = 0.25;
        ctl.active[1].weight = 0.75;
        ctl.update(&clips, &[], 0.25, &SyncGroups::default());
        let fired = ctl.take_frame_curves();
        assert_eq!(fired.len(), 2, "поимённо на оба клипа стека");
        let sum: f32 = fired.iter().map(|f| f.2).sum();
        assert!((sum - (0.5 * 0.25 + 1.0 * 0.75)).abs() < TOL, "сумма {sum}");
        // Нет кривых — шина пуста.
        let bare = Clip {
            name: "покой".into(),
            duration: 1.0,
            root_motion: false,
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
            curves: Vec::new(),
        };
        let mut ctl = AnimationController::new(skel.rest_local.clone());
        ctl.play(0, 0.0);
        ctl.update(&[bare], &[], 0.25, &SyncGroups::default());
        assert!(ctl.take_frame_curves().is_empty());
    }

    /// Слои: take_curves аниматора добавляет индекс слоя к записям.
    #[test]
    fn layered_curves_carry_layer() {
        let clip = Clip {
            name: "удар".into(),
            duration: 1.0,
            root_motion: false,
            sync_group: None,
            events: Vec::new(),
            channels: Vec::new(),
            curves: vec![AnimCurve {
                name: "хитбокс".into(),
                times: vec![0.0, 1.0],
                values: vec![0.0, 1.0],
            }],
        };
        let skel = two_joint_skeleton();
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_on(0, 0, 0.0);
        anim.update(&[clip], &[], 0.5, &SyncGroups::default());
        let fired = anim.take_curves();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].layer, 0, "индекс слоя — слой 0");
        assert_eq!(fired[0].clip, 0);
        assert_eq!(fired[0].name, "хитбокс");
        assert!((fired[0].value - 0.5).abs() < TOL);
    }
}
