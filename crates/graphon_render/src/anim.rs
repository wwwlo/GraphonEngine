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
mod tests;
