//! Типы анимации: джойнты, скелеты, каналы, клипы, события, секции (этап R5: механический вынос из anim.rs без изменения логики).
use super::*;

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
    /// единичную палитру: меш без анимации выглядит как авторский).
    pub fn skin_matrices(&self, local: &[LocalTransform]) -> Vec<Mat4> {
        let mut out = Vec::with_capacity(local.len().min(self.num_joints()));
        self.skin_matrices_append(local, &mut out);
        out
    }

    /// Дописывает палитру без промежуточного `model_pose` Vec. До умножения
    /// на inverse binds в свежем хвосте лежат model-матрицы, поэтому родители
    /// остаются доступны детям в исходном топологическом порядке.
    pub fn skin_matrices_append(&self, local: &[LocalTransform], out: &mut Vec<Mat4>) {
        self.append_masked_skin(local, &[], out);
    }

    /// GPU blocks must always own the entire logical range when dense. A
    /// short/corrupt pose or inverse-bind table cannot borrow another actor's tail.
    pub fn append_dense_skin_block(
        &self,
        local: &[LocalTransform],
        collapsed: &[bool],
        out: &mut Vec<Mat4>,
    ) -> u32 {
        let start = out.len();
        self.append_masked_skin(local, collapsed, out);
        out.resize(start + self.num_joints(), Mat4::IDENTITY);
        start as u32
    }

    pub(super) fn append_masked_skin(
        &self,
        local: &[LocalTransform],
        collapsed: &[bool],
        out: &mut Vec<Mat4>,
    ) {
        let start = out.len();
        let models = local.len().min(self.num_joints());
        out.reserve(models);
        for (i, l) in local.iter().enumerate().take(models) {
            if collapsed.get(i) == Some(&true) {
                out.push(Mat4::IDENTITY);
                continue;
            }
            let local_mat = Mat4::from_scale_rotation_translation(l.s, l.r, l.t);
            let model = match self.parents[i] {
                p if p >= 0 && (p as usize) < i => out[start + p as usize] * local_mat,
                _ => local_mat,
            };
            out.push(model);
        }
        let skins = models.min(self.inverse_binds.len());
        for (i, ib) in self.inverse_binds.iter().take(skins).enumerate() {
            // Copy the parent's final skin matrix, not its model transform.
            // This preserves the bind-space offsets and original JOINTS indices.
            out[start + i] = if collapsed.get(i) == Some(&true)
                && self.parents[i] >= 0
                && (self.parents[i] as usize) < i
            {
                out[start + self.parents[i] as usize]
            } else {
                out[start + i] * ib
            };
        }
        out.truncate(start + skins);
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
