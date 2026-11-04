//! Визуальные скрипты (этап 23b) — модель узлов поведения, формат `.geb`.
//!
//! Граф — событийный, с ДВУМЯ сортами линий: exec-рёбра (порядок действий,
//! как в Blueprint) и data-рёбра (значения). Активация — событие
//! ([`BgNodeKind::OnStart`]/[`BgNodeKind::OnUpdate`]/[`BgNodeKind::OnKey`]/
//! [`BgNodeKind::OnCollision`]); от его exec-выхода интерпретатор идёт по
//! exec-рёбрам, исполняя ноды-действия; data-входы вычисляются в
//! топопорядке (data-подграф ацикличен — проверяет [`BehaviorGraph::compile`],
//! циклы потока легальны — их ограничивает лимит шагов). Data-ноды чистые,
//! кроме read-нод ([`BgNodeKind::GetPosition`], [`BgNodeKind::GetCameraYaw`],
//! [`BgNodeKind::GetGravityY`]) — те читают мир в момент вычисления;
//! мутирует мир по-прежнему только ноды-действия.
//!
//! Графы — единственная система поведения (этап 34 перенёс сюда бывшие
//! встроенные behaviors: rotate/pingpong/fps_controller/follow_camera —
//! шаблоны в assets/behaviors/*.geb). Те же сущности, тот же play-слой,
//! тот же ввод. Состояние исполнения (переменные, отложенные Delay) —
//! [`BgRuntime`], не сериализуется.
//!
//! Файл `.geb` — YAML (serde_yaml_ng, канонический писатель как у `.ges`/
//! `.gsg`): узел несёт `kind` (внутренний тег enum) + собственные параметры,
//! рёбра — ссылки (узел, порт). Порты нумеруются с 0.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;

use crate::world::World;

/// Версия формата .geb (несовместимые правки модели — инкремент).
pub const BG_VERSION: u32 = 1;

/// Лимит exec-шагов на тик одной сущности: защита от цикла потока без
/// выхода (легален структурно). Превышение — warn раз и стоп ветки.
/// Значение с запасом для легальных петель (реальные циклы рвёт Delay);
/// шаг — рекурсия walk→exec_node, глубина ограничена тем же числом.
pub const BG_STEP_LIMIT: u32 = 1_000;

/// Журнал отладчика (кольцо на инстанс): столько последних событий
/// исполнения помнит BgTrace. Полный тик — до BG_STEP_LIMIT шагов, поэтому
/// журнал — «хвост» для UI, а не полная история.
pub const BG_TRACE_EVENTS: usize = 256;

// ─── Типы и значения портов ──────────────────────────────────────────────

/// Тип значения на порту. Exec — линия потока исполнения, остальные —
/// типизированные данные. Строгая типизация (сплатов, как в шейдер-графах,
/// нет — у скриптов семантика другая).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BgType {
    Exec,
    F32,
    Bool,
    Vec3,
    Entity,
}

impl fmt::Display for BgType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BgType::Exec => "exec",
            BgType::F32 => "f32",
            BgType::Bool => "bool",
            BgType::Vec3 => "vec3",
            BgType::Entity => "entity",
        })
    }
}

/// Значение data-порта (вход по умолчанию / переменная / вычисление).
/// Сериализация untagged — переменные графа пишут `value` голым числом
/// (f32), bool-литералом или тройкой; Entity в файлах не живёт (стартовое
/// значение ссылки на сущность бессмысленно), при чтении число станет F32.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BgValue {
    F32(f32),
    Bool(bool),
    Vec3([f32; 3]),
    Entity(u64),
}

impl Default for BgValue {
    fn default() -> Self {
        BgValue::F32(0.0)
    }
}

impl BgValue {
    /// Тип значения (для проверки рёбер и дефолтов).
    pub const fn ty(self) -> BgType {
        match self {
            BgValue::F32(_) => BgType::F32,
            BgValue::Bool(_) => BgType::Bool,
            BgValue::Vec3(_) => BgType::Vec3,
            BgValue::Entity(_) => BgType::Entity,
        }
    }
}

/// Порт: имя (для редактора), тип и значение входа без подключения
/// (у exec-портов и выходов — None).
#[derive(Clone, Copy, Debug)]
pub struct BgPort {
    pub name: &'static str,
    pub ty: BgType,
    pub default: Option<BgValue>,
}

const EXEC_IN: BgPort = BgPort {
    name: "пуск",
    ty: BgType::Exec,
    default: None,
};
const EXEC_NEXT: BgPort = BgPort {
    name: "далее",
    ty: BgType::Exec,
    default: None,
};

const fn data_in(name: &'static str, default: BgValue) -> BgPort {
    BgPort {
        name,
        ty: default.ty(),
        default: Some(default),
    }
}

const fn data_out(name: &'static str, ty: BgType) -> BgPort {
    BgPort {
        name,
        ty,
        default: None,
    }
}

fn default_move_radius() -> f32 {
    0.4
}
fn default_move_half_height() -> f32 {
    0.5
}
fn default_move_arrive() -> f32 {
    0.3
}

/// FX выстрела ноды [`BgNodeKind::Weapon`] (трейсер/вспышка): имена
/// спавнящихся объектов, меш, толщина сегмента, время жизни, смещение
/// «дула» от точки взгляда. Дефолты — прежние литералы exec-ветки;
/// в .geb переопределяются полями ноды (старые графы без блока fx
/// десериализуются с этими же значениями).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WeaponFx {
    pub tracer_name: String,
    pub flash_name: String,
    pub tracer_mesh: String,
    /// Радиус сегмента-трейсера (мир).
    pub tracer_thickness: f32,
    /// Секунды игрового времени до деспавна.
    pub tracer_lifetime: f32,
    pub flash_lifetime: f32,
    /// Смещение «дула» вправо от направления взгляда (мир).
    pub muzzle_right: f32,
    /// Смещение «дула» вниз от точки взгляда (мир).
    pub muzzle_down: f32,
}

impl Default for WeaponFx {
    fn default() -> Self {
        Self {
            tracer_name: "Трейсер".into(),
            flash_name: "Вспышка".into(),
            tracer_mesh: "procedural:cube".into(),
            tracer_thickness: 0.012,
            tracer_lifetime: 0.05,
            flash_lifetime: 0.03,
            muzzle_right: 0.12,
            muzzle_down: 0.08,
        }
    }
}

impl WeaponFx {
    /// Дефолтные FX не пишутся в .geb (skip_serializing_if): канонические
    /// тексты шаблонов без блока fx читаются и переписываются без изменений.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Операция сравнения ([`BgNodeKind::Compare`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CompareOp {
    Less,
    Greater,
    Equal,
}

// ─── Модель узлов ────────────────────────────────────────────────────────

/// Вид ноды. Портовые таблицы — [`BgNodeKind::inputs`]/[`BgNodeKind::outputs`].
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BgNodeKind {
    // ── События: exec-выход, data-входов нет ──
    /// Активация один раз при входе в Play (до первого update).
    OnStart,
    /// Активация каждый кадр Play.
    OnUpdate,
    /// Нажатие действия (грань «не зажато → зажато»; авто-повтор не тикает).
    OnKey {
        action: crate::input::GameAction,
    },
    /// Начало столкновения физики с участием сущности (EventBus, этап 23);
    /// второй участник — [`BgNodeKind::OtherEntity`].
    OnCollision,
    /// Сущность умерла (этап 45): HP дошёл до нуля в [`World::apply_damage`]
    /// — урон нодой [`BgNodeKind::Damage`]. Событие видно в кадр смерти
    /// (прочие цели уже деспавнутся, у «player» HP просто ноль).
    OnDeath,
    /// Сработало анимационное событие шины (этап 31c). Параметр — индекс
    /// клипа (u32::MAX — любой); фильтр по слою — Branch на выходах позже.
    OnAnimEvent {
        clip: u32,
    },

    // ── Поток ──
    /// Развилка: cond → выход «да»/«нет».
    Branch,
    /// Последовательность: оба выхода по очереди.
    Sequence,
    /// Задержка (latent): продолжение через `seconds` игрового времени.
    Delay {
        seconds: f32,
    },

    // ── Действия (exec-вход «пуск», exec-выход «далее») ──
    /// Сдвиг сущности в мире (дельта к текущей позиции).
    Translate,
    /// Поворот сущности (дельта к Эйлеру YXZ, ГРАДУСЫ).
    Rotate,
    /// Включить/выключить сущность (глаз «Иерархии»; скрытая не тикается).
    SetEnabled,
    /// Телепорт сущности в точку (34b; масштаб — 1, поворот сохраняется).
    SetPosition,
    /// Поставить игровую камеру «смотреть из точки на цель» (34b; та же
    /// математика, что у FollowCamera).
    CameraLookAt,
    /// Сдвиг персонажа физикой (34c; 48 — радиус/полувысота стали пинами
    /// с дефолтами 0.4/0.5: присед графа меняет капсулу на лету).
    /// Скользит по геометрии; grounded читает IsGrounded. Сдвиг
    /// применяется только своей сущности.
    MoveCharacter,
    /// Стоит ли персонаж на земле (результат последнего MoveCharacter;
    /// вне него — ложь).
    IsGrounded,
    /// Заспавнить объект (процедурный меш; позиция без входа — позиция
    /// сущности). Расширение 47: можно сразу дать здоровье (боевой пул),
    /// назначить .geb-скрипт (компилируется в Play немедленно) и
    /// кинематическую капсулу-коллайдер (пули хитскана по ней попадают).
    SpawnObject {
        mesh: String,
        #[serde(default)]
        script: Option<String>,
        #[serde(default)]
        health: Option<f32>,
        #[serde(default)]
        collider: bool,
    },
    /// Заспавнить точечный свет (анимация огней скриптом): позиция без
    /// входа — позиция сущности. Выход «свет» — id спавна (порт 1, как у
    /// Raycast «цель»): его читает «цель» SetPosition и прочих.
    SpawnLight,
    /// Удалить сущность (цель без входа — своя).
    Destroy,
    /// Переменную графа ← значение.
    SetVar {
        var: String,
    },
    /// Vec3-переменную графа ← значение (тип переменной — Vec3, 34a).
    SetVarVec3 {
        var: String,
    },
    /// Сообщение в лог (раз в кадр на ноду — дебаг-вывод).
    Log {
        text: String,
    },
    /// Играть клип на базовом слое аниматора цели (этап 51b): «клип» —
    /// строка в теле ноды, трактуется как ТЕГ или ИМЯ клипа (не найдено —
    /// warn, no-op); числовая строка — старый индексный путь (30c).
    PlayAnim {
        /// Имя/тег клипа; пусто — no-op (старые графы без поля).
        #[serde(default)]
        clip: String,
    },
    /// Погасить клип аниматора цели (во всех слоях, 51b): «клип» — строка
    /// тела, как у PlayAnim; пусто — no-op.
    StopAnim {
        #[serde(default)]
        clip: String,
    },
    /// Играть NLA-композицию (.genla) на аниматоре цели: «путь» — строка
    /// в теле ноды, rel-путь ассета (загружается в мир при исполнении;
    /// битый/отсутствующий — warn, no-op). Монтаж оценивается поверх позы
    /// контроллера; пусто — no-op.
    PlayNla {
        #[serde(default)]
        nla: String,
    },
    /// Снять NLA-композицию с аниматора цели (клипы контроллера — как есть).
    StopNla,
    /// Играть секцию монтажа на слое аниматора цели (этап 51a; секция —
    /// индекс реестра окна «Анимация», слой 0 — база). Конец окна не-лупа —
    /// авто-переход на секцию `next` реестра.
    PlaySection,
    /// Жёстский прыжок в секцию монтажа аниматора цели (51a, аналог
    /// Montage_JumpToSection UE): играющий клип переключается на месте.
    JumpSection,
    /// Играть бленд-спейс на слое аниматора цели (32d; индекс в списке
    /// скин-ассета, слой 0 — база).
    PlayBlendSpace,
    /// Погасить бленд-спейс аниматора цели (во всех слоях).
    StopBlendSpace,
    /// Параметр бленд-спейсов цели в единицах осей (32d): ось 0/1.
    SetAnimParam,
    /// Вес слоя аниматора цели (0..1; перезапись/аддитив — режим слоя).
    SetLayerWeight,
    /// Root motion цели (32c): двигает ли анимация сущность (клипы со
    /// флагом `root_motion` из sidecar).
    SetRootMotion,
    /// Цель прицела аниматора своей сущности (aim-цепочка доворачивается
    /// за сущностью; сброс — плавный отвод, этап 32a).
    SetAimTarget,
    /// Цель взгляда аниматора своей сущности (look-цепочка, этап 32a).
    SetLookTarget,
    /// Цель two-bone IK своей сущности (цепочки из sidecar `ik:`, 32b).
    SetIkTarget,
    /// Одноразовый звук в точке сущности (37b): буфер — параметр ноды
    /// (ключ библиотеки), громкость/питч — пины. Трим — регион
    /// воспроизведения в секундах (`trim_end == 0.0` — до конца файла;
    /// 0.0/0.0 — целиком), играется срезанный буфер.
    PlaySound {
        buffer: String,
        /// Шина микшера (имя из project.gproj; пусто — мастер).
        #[serde(default)]
        bus: String,
        #[serde(default)]
        trim_start: f32,
        #[serde(default)]
        trim_end: f32,
    },
    /// Нанести урон цели (этап 45): [`World::apply_damage`] — HP из
    /// рантайм-пула; смерть цели даёт событие OnDeath и деспавн.
    Damage,
    /// Пустить луч по физическому миру Play (этап 45, как IsGrounded —
    /// результат последнего пуска читают data-выходы: цель/дистанция/
    /// точка/нормаль; мимо — цель 0, дистанция 0).
    Raycast,
    /// Оружие (этап 46): выстрел хитсканом с боеприпасом, кулдауном по
    /// rpm, разбросом и опциональным трейсером. Состояние (магазин,
    /// запас, кулдаун, перезарядка) — в [`BgRuntime`] на ноду. Одно
    /// оружие на сущность; патроны HUD — у тега «player». Какие объекты
    /// спавнит выстрел — поля [`WeaponFx`] (дефолт = прежние литералы).
    Weapon {
        damage: f32,
        rpm: f32,
        magazine: f32,
        reserve: f32,
        reload_time: f32,
        spread_deg: f32,
        tracer: bool,
        #[serde(default, skip_serializing_if = "WeaponFx::is_default")]
        fx: WeaponFx,
    },
    /// Перезарядить (этап 46): старт перезарядки первой ноды Weapon
    /// графа (завершается лениво — следующим exec оружия).
    Reload,
    /// Преследовать и атаковать (этап 47): движение к ближайшей сущности
    /// с тегом (капсулой, как MoveCharacter), в радиусе — урон с кулдауном.
    /// Лицом к движению разворачивает сам bg_move_character.
    Chase {
        target_tag: String,
        speed: f32,
        attack_range: f32,
        attack_damage: f32,
        attack_rate: f32,
        radius: f32,
        half_height: f32,
    },
    /// Идти к точке по навмешу сцены (55): путь A* + funnel по .genav,
    /// движение капсульным контроллером (как MoveCharacter — склоны,
    /// ступеньки, коллизии). Активируется каждый кадр (OnUpdate): первый
    /// пуск строит путь, дальше — шаг к текущей точке. Цель с входа
    /// сменилась (>0.2 м) — путь перестраивается. Выходы: «прибыл»
    /// (exec, порт 0 — дошёл до последней точки), «не удалось»
    /// (exec, порт 1 — нет навмеша/пути), «идёт» (Bool, порт 2 — путь
    /// в работе). Состояние — в BgRuntime.paths на ноду.
    MoveTo {
        #[serde(default = "default_move_radius")]
        radius: f32,
        #[serde(default = "default_move_half_height")]
        half_height: f32,
        #[serde(default = "default_move_arrive")]
        arrive: f32,
    },
    /// Луп-звук сущности (37b): источник «bg:<сущность>:<нода>» звучит,
    /// пока нода не погашена StopSound/выходом из Play; позиция следует
    /// за сущностью. Трим — зацикленный регион (см. PlaySound).
    PlaySoundLoop {
        buffer: String,
        /// Шина микшера (имя из project.gproj; пусто — мастер).
        #[serde(default)]
        bus: String,
        #[serde(default)]
        trim_start: f32,
        #[serde(default)]
        trim_end: f32,
    },
    /// Погасить все луп-звуки своей сущности (37b).
    StopSound,
    /// Громкость всех луп-звуков своей сущности (37b).
    SetVolume,

    // ── Данные ──
    ConstantScalar {
        value: f32,
    },
    ConstantBool {
        value: bool,
    },
    ConstantVec3 {
        value: [f32; 3],
    },
    /// Константа-сущность: id вшит в ноду (34e — цели follow-камер).
    /// Параметр ноды, а не BgValue: число в файле читалось бы как f32.
    ConstantEntity {
        value: u64,
    },
    /// Чтение переменной графа (необъявленная — ошибка компиляции).
    GetVar {
        var: String,
    },
    /// Чтение Vec3-переменной графа (тип переменной — Vec3, 34a).
    GetVarVec3 {
        var: String,
    },
    /// Позиция сущности в мире (вход 0 — своя; read-нода, 34a).
    GetPosition,
    /// Yaw игровой камеры Play, радианы (read-нода, 34a).
    GetCameraYaw,
    /// Вертикальная компонента гравитации сцены, м/с² (read-нода, 34a).
    GetGravityY,
    /// Дельта мыши за кадр, px: выходы dx/dy (34a).
    LookInput,
    /// Своя сущность.
    SelfEntity,
    /// Второй участник столкновения (вне OnCollision — своя).
    OtherEntity,
    /// Нормальный импульс удара активации OnCollision текущего кадра
    /// (Ф1-В2-1; вне OnCollision — 0). Практично для урона/звуков: урон ∝
    /// импульсу, фильтр — Branch на порог.
    CollisionImpulse,
    /// Дельта времени кадра (сек).
    DeltaTime,
    /// Игровое время Play (сек от старта).
    Time,
    /// Оси WASD (forward, strafe, up — по −1..1).
    MoveInput,
    /// Действие зажато (этап 48): Bool для Branch — спринт/присед.
    /// Имя — строка из карты ввода (.geim).
    IsAction {
        action: crate::input::GameAction,
    },
    /// Действие нажато в ЭТОМ кадре (грань; data-аналог события OnKey —
    /// можно втащить в выражения, а не только в ветку).
    ActionPressed {
        action: crate::input::GameAction,
    },
    /// Ось карты ввода по имени (−1..1): общий случай MoveInput — любые
    /// оси, заведённые в .geim (газ/руль/стрелялка по колесу).
    AxisInput {
        axis: String,
    },
    /// Текущее здоровье сущности (этап 45; без боевой системы — 0).
    GetHealth,
    /// Несёт ли сущность тег (этап 45). Тег — параметр ноды (строки в
    /// портах не возят).
    HasTag {
        tag: String,
    },
    /// Первая сущность с тегом (этап 45); 0 — таких нет.
    FindByTag {
        tag: String,
    },
    /// Луч из игровой камеры Play (этап 45): откуда + взгляд — пара для
    /// ноды Raycast («стрелять от глаза»).
    CameraRay,

    // ── Математика f32 ──
    Add,
    Subtract,
    Multiply,
    Divide,
    Lerp,
    Compare {
        op: CompareOp,
    },
    Not,
    And,

    // ── Математика vec3 и функции (34a) ──
    /// Вектор из трёх чисел.
    MakeVec3,
    /// Разбор вектора на компоненты (выходы x/y/z).
    BreakVec3,
    /// Поэлементное сложение векторов.
    Vec3Add,
    /// Поэлементная разность векторов.
    Vec3Sub,
    /// Вектор × число.
    Vec3Scale,
    /// Нормализация (нулевой вектор остаётся нулевым).
    NormalizeVec3,
    /// Синус (аргумент в радианах).
    Sin,
    /// Косинус (аргумент в радианах).
    Cos,
    /// Зажим в диапазон [мин, макс].
    Clamp,
    /// Модуль числа.
    Abs,
}

impl BgNodeKind {
    /// Отображаемое имя (палитра редактора).
    pub fn title(&self) -> &'static str {
        match self {
            BgNodeKind::OnStart => "При старте",
            BgNodeKind::OnUpdate => "Каждый кадр",
            BgNodeKind::OnKey { .. } => "При нажатии действия",
            BgNodeKind::OnCollision => "При столкновении",
            BgNodeKind::OnDeath => "При смерти",
            BgNodeKind::OnAnimEvent { .. } => "Событие анимации",
            BgNodeKind::Branch => "Развилка",
            BgNodeKind::Sequence => "Последовательность",
            BgNodeKind::Delay { .. } => "Задержка",
            BgNodeKind::Translate => "Сдвиг",
            BgNodeKind::Rotate => "Поворот",
            BgNodeKind::SetEnabled => "Включить/выключить",
            BgNodeKind::SetPosition => "Позиция ←",
            BgNodeKind::CameraLookAt => "Камера: смотреть на",
            BgNodeKind::MoveCharacter => "Сдвиг персонажа",
            BgNodeKind::IsAction { .. } => "Действие зажато",
            BgNodeKind::ActionPressed { .. } => "Действие нажато",
            BgNodeKind::AxisInput { .. } => "Ось ввода",
            BgNodeKind::IsGrounded => "На земле",
            BgNodeKind::SpawnObject { .. } => "Заспавнить объект",
            BgNodeKind::SpawnLight => "Заспавнить свет",
            BgNodeKind::Destroy => "Удалить",
            BgNodeKind::SetVar { .. } => "Переменной ←",
            BgNodeKind::SetVarVec3 { .. } => "Вектор-переменной ←",
            BgNodeKind::Log { .. } => "В лог",
            BgNodeKind::PlayAnim { .. } => "Играть клип",
            BgNodeKind::StopAnim { .. } => "Остановить клип",
            BgNodeKind::PlayNla { .. } => "Играть NLA",
            BgNodeKind::StopNla => "Остановить NLA",
            BgNodeKind::PlaySection => "Играть секцию",
            BgNodeKind::JumpSection => "Прыжок в секцию",
            BgNodeKind::PlayBlendSpace => "Играть спейс",
            BgNodeKind::StopBlendSpace => "Остановить спейс",
            BgNodeKind::SetAnimParam => "Параметр спейса",
            BgNodeKind::SetLayerWeight => "Вес слоя",
            BgNodeKind::SetRootMotion => "Root motion",
            BgNodeKind::SetAimTarget => "Цель прицела",
            BgNodeKind::SetLookTarget => "Цель взгляда",
            BgNodeKind::SetIkTarget => "Цель IK",
            BgNodeKind::PlaySound { .. } => "Звук: один раз",
            BgNodeKind::Damage => "Урон",
            BgNodeKind::Raycast => "Пустить луч",
            BgNodeKind::Weapon { .. } => "Оружие",
            BgNodeKind::Reload => "Перезарядить",
            BgNodeKind::Chase { .. } => "Преследовать и атаковать",
            BgNodeKind::MoveTo { .. } => "Идти к точке",
            BgNodeKind::PlaySoundLoop { .. } => "Звук: луп",
            BgNodeKind::StopSound => "Звук: стоп",
            BgNodeKind::SetVolume => "Звук: громкость",
            BgNodeKind::ConstantScalar { .. } => "Число",
            BgNodeKind::ConstantBool { .. } => "Истина/ложь",
            BgNodeKind::ConstantVec3 { .. } => "Вектор",
            BgNodeKind::ConstantEntity { .. } => "Сущность (id)",
            BgNodeKind::GetVar { .. } => "Переменная",
            BgNodeKind::GetVarVec3 { .. } => "Вектор-переменная",
            BgNodeKind::GetPosition => "Позиция",
            BgNodeKind::GetCameraYaw => "Yaw камеры",
            BgNodeKind::GetGravityY => "Гравитация Y",
            BgNodeKind::LookInput => "Мышь",
            BgNodeKind::SelfEntity => "Своя сущность",
            BgNodeKind::OtherEntity => "Другая сущность",
            BgNodeKind::CollisionImpulse => "Импульс удара",
            BgNodeKind::DeltaTime => "Дельта кадра",
            BgNodeKind::Time => "Время игры",
            BgNodeKind::MoveInput => "Оси WASD",
            BgNodeKind::GetHealth => "Здоровье",
            BgNodeKind::HasTag { .. } => "Есть тег",
            BgNodeKind::FindByTag { .. } => "Найти по тегу",
            BgNodeKind::CameraRay => "Луч камеры",
            BgNodeKind::Add => "Сложение",
            BgNodeKind::Subtract => "Вычитание",
            BgNodeKind::Multiply => "Умножение",
            BgNodeKind::Divide => "Деление",
            BgNodeKind::Lerp => "Интерполяция",
            BgNodeKind::Compare { .. } => "Сравнение",
            BgNodeKind::Not => "Отрицание",
            BgNodeKind::And => "И",
            BgNodeKind::MakeVec3 => "Вектор из x,y,z",
            BgNodeKind::BreakVec3 => "Компоненты вектора",
            BgNodeKind::Vec3Add => "Сложение векторов",
            BgNodeKind::Vec3Sub => "Разность векторов",
            BgNodeKind::Vec3Scale => "Вектор × число",
            BgNodeKind::NormalizeVec3 => "Нормализовать",
            BgNodeKind::Sin => "Синус",
            BgNodeKind::Cos => "Косинус",
            BgNodeKind::Clamp => "Зажим",
            BgNodeKind::Abs => "Модуль",
        }
    }

    /// Входные порты: у событий пусто, у прочих первый — exec «пуск».
    pub fn inputs(&self) -> &'static [BgPort] {
        const NONE: &[BgPort] = &[];
        const ZERO: BgPort = data_in("a", BgValue::F32(0.0));
        const BRANCH: &[BgPort] = &[EXEC_IN, data_in("условие", BgValue::Bool(false))];
        const SEQ_DELAY: &[BgPort] = &[EXEC_IN];
        const TRANSLATE: &[BgPort] = &[EXEC_IN, data_in("дельта", BgValue::Vec3([0.0; 3]))];
        const ROTATE: &[BgPort] = &[EXEC_IN, data_in("градусы", BgValue::Vec3([0.0; 3]))];
        const SET_ENABLED: &[BgPort] = &[
            EXEC_IN,
            data_in("включить", BgValue::Bool(true)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const SET_POS: &[BgPort] = &[
            EXEC_IN,
            data_in("куда", BgValue::Vec3([0.0; 3])),
            data_in("цель", BgValue::Entity(0)),
        ];
        const LOOK_AT: &[BgPort] = &[
            EXEC_IN,
            data_in("откуда", BgValue::Vec3([0.0; 3])),
            data_in("на что", BgValue::Vec3([0.0; 3])),
        ];
        const MOVE_CHAR: &[BgPort] = &[
            EXEC_IN,
            data_in("сдвиг", BgValue::Vec3([0.0; 3])),
            data_in("радиус", BgValue::F32(0.4)),
            data_in("полувысота", BgValue::F32(0.5)),
        ];
        const SPAWN: &[BgPort] = &[EXEC_IN, data_in("позиция", BgValue::Vec3([0.0; 3]))];
        const SPAWN_LIGHT: &[BgPort] = &[
            EXEC_IN,
            data_in("позиция", BgValue::Vec3([0.0; 3])),
            data_in("цвет", BgValue::Vec3([1.0, 0.72, 0.4])),
            data_in("интенсивность", BgValue::F32(8.0)),
            data_in("радиус", BgValue::F32(10.0)),
        ];
        const DESTROY: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const SET_VAR: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::F32(0.0))];
        const PLAY_ANIM: &[BgPort] = &[
            EXEC_IN,
            data_in("слой", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_SECTION: &[BgPort] = &[
            EXEC_IN,
            data_in("секция", BgValue::F32(0.0)),
            data_in("слой", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const JUMP_SECTION: &[BgPort] = &[
            EXEC_IN,
            data_in("секция", BgValue::F32(0.0)),
            data_in("слой", BgValue::F32(0.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_SOUND: &[BgPort] = &[
            EXEC_IN,
            data_in("громкость", BgValue::F32(1.0)),
            data_in("питч", BgValue::F32(1.0)),
        ];
        const DAMAGE: &[BgPort] = &[
            EXEC_IN,
            data_in("сила", BgValue::F32(1.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const RAYCAST: &[BgPort] = &[
            EXEC_IN,
            data_in("откуда", BgValue::Vec3([0.0; 3])),
            data_in("взгляд", BgValue::Vec3([0.0, 0.0, -1.0])),
            data_in("даль", BgValue::F32(100.0)),
        ];
        const WEAPON: &[BgPort] = &[
            EXEC_IN,
            data_in("откуда", BgValue::Vec3([0.0; 3])),
            data_in("взгляд", BgValue::Vec3([0.0, 0.0, -1.0])),
            data_in("даль", BgValue::F32(100.0)),
        ];
        const RELOAD: &[BgPort] = &[EXEC_IN];
        const CHASE: &[BgPort] = &[EXEC_IN];
        const MOVETO: &[BgPort] = &[
            EXEC_IN,
            data_in("куда", BgValue::Vec3([0.0; 3])),
            data_in("скорость", BgValue::F32(1.0)),
        ];
        const STOP_SOUND: &[BgPort] = &[EXEC_IN];
        const SET_VOLUME: &[BgPort] = &[EXEC_IN, data_in("громкость", BgValue::F32(1.0))];
        const STOP_ANIM: &[BgPort] = &[
            EXEC_IN,
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_NLA: &[BgPort] = &[
            EXEC_IN,
            data_in("скорость", BgValue::F32(1.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const STOP_NLA: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const PLAY_SPACE: &[BgPort] = &[
            EXEC_IN,
            data_in("спейс", BgValue::F32(0.0)),
            data_in("слой", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const STOP_SPACE: &[BgPort] = &[
            EXEC_IN,
            data_in("спейс", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const SET_PARAM: &[BgPort] = &[
            EXEC_IN,
            data_in("ось", BgValue::F32(0.0)),
            data_in("значение", BgValue::F32(0.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const LAYER_WEIGHT: &[BgPort] = &[
            EXEC_IN,
            data_in("слой", BgValue::F32(0.0)),
            data_in("вес", BgValue::F32(1.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const ROOT_MOTION: &[BgPort] = &[
            EXEC_IN,
            data_in("вкл", BgValue::Bool(true)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const TARGET_PORTS: &[BgPort] = &[
            EXEC_IN,
            data_in("вкл", BgValue::Bool(true)),
            data_in("на кого", BgValue::Entity(0)),
        ];
        const AB_F32: &[BgPort] = &[ZERO, data_in("b", BgValue::F32(0.0))];
        const LERP: &[BgPort] = &[
            data_in("a", BgValue::F32(0.0)),
            data_in("b", BgValue::F32(0.0)),
            data_in("t", BgValue::F32(0.0)),
        ];
        const NOT: &[BgPort] = &[data_in("a", BgValue::Bool(false))];
        const AND: &[BgPort] = &[
            data_in("a", BgValue::Bool(false)),
            data_in("b", BgValue::Bool(false)),
        ];
        const WHO: &[BgPort] = &[data_in("у кого", BgValue::Entity(0))];
        const SET_VEC3_VAR: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::Vec3([0.0; 3]))];
        const XYZ: &[BgPort] = &[
            ZERO,
            data_in("y", BgValue::F32(0.0)),
            data_in("z", BgValue::F32(0.0)),
        ];
        const VEC3_IN: &[BgPort] = &[data_in("вектор", BgValue::Vec3([0.0; 3]))];
        const AB_VEC3: &[BgPort] = &[
            data_in("a", BgValue::Vec3([0.0; 3])),
            data_in("b", BgValue::Vec3([0.0; 3])),
        ];
        const SCALE: &[BgPort] = &[
            data_in("вектор", BgValue::Vec3([0.0; 3])),
            data_in("множитель", BgValue::F32(1.0)),
        ];
        const A_F32: &[BgPort] = &[ZERO];
        const CLAMP: &[BgPort] = &[
            ZERO,
            data_in("мин", BgValue::F32(0.0)),
            data_in("макс", BgValue::F32(1.0)),
        ];
        match self {
            BgNodeKind::OnStart
            | BgNodeKind::OnUpdate
            | BgNodeKind::OnKey { .. }
            | BgNodeKind::OnCollision
            | BgNodeKind::OnDeath
            | BgNodeKind::OnAnimEvent { .. } => NONE,
            BgNodeKind::Branch => BRANCH,
            BgNodeKind::Sequence | BgNodeKind::Delay { .. } | BgNodeKind::Log { .. } => SEQ_DELAY,
            BgNodeKind::Translate => TRANSLATE,
            BgNodeKind::Rotate => ROTATE,
            BgNodeKind::SetEnabled => SET_ENABLED,
            BgNodeKind::SetPosition => SET_POS,
            BgNodeKind::CameraLookAt => LOOK_AT,
            BgNodeKind::MoveCharacter => MOVE_CHAR,
            BgNodeKind::SpawnObject { .. } => SPAWN,
            BgNodeKind::SpawnLight => SPAWN_LIGHT,
            BgNodeKind::Destroy => DESTROY,
            BgNodeKind::SetVar { .. } => SET_VAR,
            BgNodeKind::SetVarVec3 { .. } => SET_VEC3_VAR,
            BgNodeKind::PlayAnim { .. } => PLAY_ANIM,
            BgNodeKind::StopAnim { .. } => STOP_ANIM,
            BgNodeKind::PlayNla { .. } => PLAY_NLA,
            BgNodeKind::StopNla => STOP_NLA,
            BgNodeKind::PlaySection => PLAY_SECTION,
            BgNodeKind::JumpSection => JUMP_SECTION,
            BgNodeKind::PlayBlendSpace => PLAY_SPACE,
            BgNodeKind::StopBlendSpace => STOP_SPACE,
            BgNodeKind::SetAnimParam => SET_PARAM,
            BgNodeKind::SetLayerWeight => LAYER_WEIGHT,
            BgNodeKind::SetRootMotion => ROOT_MOTION,
            BgNodeKind::SetAimTarget | BgNodeKind::SetLookTarget | BgNodeKind::SetIkTarget => {
                TARGET_PORTS
            }
            BgNodeKind::PlaySound { .. } | BgNodeKind::PlaySoundLoop { .. } => PLAY_SOUND,
            BgNodeKind::Damage => DAMAGE,
            BgNodeKind::Raycast => RAYCAST,
            BgNodeKind::Weapon { .. } => WEAPON,
            BgNodeKind::Reload => RELOAD,
            BgNodeKind::Chase { .. } => CHASE,
            BgNodeKind::MoveTo { .. } => MOVETO,
            BgNodeKind::StopSound => STOP_SOUND,
            BgNodeKind::SetVolume => SET_VOLUME,
            BgNodeKind::ConstantScalar { .. }
            | BgNodeKind::ConstantBool { .. }
            | BgNodeKind::ConstantVec3 { .. }
            | BgNodeKind::ConstantEntity { .. }
            | BgNodeKind::GetVar { .. }
            | BgNodeKind::GetVarVec3 { .. }
            | BgNodeKind::GetCameraYaw
            | BgNodeKind::GetGravityY
            | BgNodeKind::LookInput
            | BgNodeKind::IsGrounded
            | BgNodeKind::IsAction { .. }
            | BgNodeKind::ActionPressed { .. }
            | BgNodeKind::AxisInput { .. } => NONE,
            BgNodeKind::GetPosition | BgNodeKind::GetHealth | BgNodeKind::HasTag { .. } => WHO,
            BgNodeKind::SelfEntity
            | BgNodeKind::OtherEntity
            | BgNodeKind::CollisionImpulse
            | BgNodeKind::DeltaTime
            | BgNodeKind::Time
            | BgNodeKind::MoveInput
            | BgNodeKind::FindByTag { .. }
            | BgNodeKind::CameraRay => NONE,
            BgNodeKind::Add
            | BgNodeKind::Subtract
            | BgNodeKind::Multiply
            | BgNodeKind::Divide
            | BgNodeKind::Compare { .. } => AB_F32,
            BgNodeKind::Lerp => LERP,
            BgNodeKind::Not => NOT,
            BgNodeKind::And => AND,
            BgNodeKind::MakeVec3 => XYZ,
            BgNodeKind::BreakVec3 | BgNodeKind::NormalizeVec3 => VEC3_IN,
            BgNodeKind::Vec3Add | BgNodeKind::Vec3Sub => AB_VEC3,
            BgNodeKind::Vec3Scale => SCALE,
            BgNodeKind::Sin | BgNodeKind::Cos | BgNodeKind::Abs => A_F32,
            BgNodeKind::Clamp => CLAMP,
        }
    }

    /// Выходные порты (exec у событий/потока/действий, data у остальных).
    pub fn outputs(&self) -> &'static [BgPort] {
        const NEXT: &[BgPort] = &[EXEC_NEXT];
        const BRANCH: &[BgPort] = &[
            BgPort {
                name: "да",
                ty: BgType::Exec,
                default: None,
            },
            BgPort {
                name: "нет",
                ty: BgType::Exec,
                default: None,
            },
        ];
        const SEQ: &[BgPort] = &[
            BgPort {
                name: "1",
                ty: BgType::Exec,
                default: None,
            },
            BgPort {
                name: "2",
                ty: BgType::Exec,
                default: None,
            },
        ];
        const DELAY: &[BgPort] = &[BgPort {
            name: "после",
            ty: BgType::Exec,
            default: None,
        }];
        const F32_VAL: &[BgPort] = &[data_out("значение", BgType::F32)];
        const BOOL_VAL: &[BgPort] = &[data_out("значение", BgType::Bool)];
        const VEC3_VAL: &[BgPort] = &[data_out("значение", BgType::Vec3)];
        const ENTITY_VAL: &[BgPort] = &[data_out("значение", BgType::Entity)];
        const F32_RES: &[BgPort] = &[data_out("результат", BgType::F32)];
        const BOOL_RES: &[BgPort] = &[data_out("результат", BgType::Bool)];
        const LOOK: &[BgPort] = &[data_out("dx", BgType::F32), data_out("dy", BgType::F32)];
        const XYZ_OUT: &[BgPort] = &[
            data_out("x", BgType::F32),
            data_out("y", BgType::F32),
            data_out("z", BgType::F32),
        ];
        // Луч: exec-продолжение + результат пуска (порт 1..4 — см. BgRuntime
        // last_ray; мимо — цель 0, дистанция 0, точка/нормаль нулевые).
        const RAY_OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("цель", BgType::Entity),
            data_out("дистанция", BgType::F32),
            data_out("точка", BgType::Vec3),
            data_out("нормаль", BgType::Vec3),
        ];
        // Спавн света: exec-продолжение + id заспавненного (порт 1 —
        // last_spawned; 0 — спавна не было).
        const SPAWN_LIGHT_OUT: &[BgPort] = &[EXEC_NEXT, data_out("свет", BgType::Entity)];
        // Навигация (55): exec «прибыл»/«не удалось» + Bool «идёт»
        // (порт 2 читает rt.paths; неудача сбрасывает состояние).
        const MOVETO_OUT: &[BgPort] = &[
            BgPort {
                name: "прибыл",
                ty: BgType::Exec,
                default: None,
            },
            BgPort {
                name: "не удалось",
                ty: BgType::Exec,
                default: None,
            },
            data_out("идёт", BgType::Bool),
        ];
        const CAM_RAY: &[BgPort] = &[
            data_out("откуда", BgType::Vec3),
            data_out("взгляд", BgType::Vec3),
        ];
        // Оружие: exec + выстрел/цель/дистанция/точка/нормаль/магазин/запас.
        const WEAPON_OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("выстрел", BgType::Bool),
            data_out("цель", BgType::Entity),
            data_out("дистанция", BgType::F32),
            data_out("точка", BgType::Vec3),
            data_out("нормаль", BgType::Vec3),
            data_out("магазин", BgType::F32),
            data_out("запас", BgType::F32),
        ];
        match self {
            BgNodeKind::OnStart
            | BgNodeKind::OnUpdate
            | BgNodeKind::OnKey { .. }
            | BgNodeKind::OnCollision
            | BgNodeKind::OnDeath
            | BgNodeKind::OnAnimEvent { .. } => NEXT,
            BgNodeKind::Branch => BRANCH,
            BgNodeKind::Sequence => SEQ,
            BgNodeKind::Delay { .. } => DELAY,
            BgNodeKind::Translate
            | BgNodeKind::Rotate
            | BgNodeKind::SetEnabled
            | BgNodeKind::SetPosition
            | BgNodeKind::CameraLookAt
            | BgNodeKind::MoveCharacter
            | BgNodeKind::SpawnObject { .. }
            | BgNodeKind::Destroy
            | BgNodeKind::SetVar { .. }
            | BgNodeKind::SetVarVec3 { .. }
            | BgNodeKind::Log { .. }
            | BgNodeKind::PlayAnim { .. }
            | BgNodeKind::StopAnim { .. }
            | BgNodeKind::PlayNla { .. }
            | BgNodeKind::StopNla
            | BgNodeKind::PlaySection
            | BgNodeKind::JumpSection
            | BgNodeKind::PlayBlendSpace
            | BgNodeKind::StopBlendSpace
            | BgNodeKind::SetAnimParam
            | BgNodeKind::SetLayerWeight
            | BgNodeKind::SetRootMotion
            | BgNodeKind::SetAimTarget
            | BgNodeKind::SetLookTarget
            | BgNodeKind::SetIkTarget
            | BgNodeKind::PlaySound { .. }
            | BgNodeKind::PlaySoundLoop { .. }
            | BgNodeKind::Damage
            | BgNodeKind::Chase { .. }
            | BgNodeKind::StopSound
            | BgNodeKind::SetVolume => NEXT,
            BgNodeKind::MoveTo { .. } => MOVETO_OUT,
            BgNodeKind::Raycast => RAY_OUT,
            BgNodeKind::SpawnLight => SPAWN_LIGHT_OUT,
            BgNodeKind::Weapon { .. } => WEAPON_OUT,
            BgNodeKind::Reload => NEXT,
            BgNodeKind::ConstantScalar { .. }
            | BgNodeKind::GetVar { .. }
            | BgNodeKind::DeltaTime
            | BgNodeKind::Time
            | BgNodeKind::CollisionImpulse => F32_VAL,
            BgNodeKind::ConstantBool { .. } => BOOL_VAL,
            BgNodeKind::ConstantVec3 { .. } | BgNodeKind::MoveInput => VEC3_VAL,
            BgNodeKind::GetVarVec3 { .. } => VEC3_VAL,
            BgNodeKind::GetPosition => VEC3_VAL,
            BgNodeKind::GetCameraYaw | BgNodeKind::GetGravityY => F32_VAL,
            BgNodeKind::IsGrounded
            | BgNodeKind::HasTag { .. }
            | BgNodeKind::IsAction { .. }
            | BgNodeKind::ActionPressed { .. } => BOOL_VAL,
            BgNodeKind::AxisInput { .. } => F32_VAL,
            BgNodeKind::LookInput => LOOK,
            BgNodeKind::SelfEntity
            | BgNodeKind::OtherEntity
            | BgNodeKind::ConstantEntity { .. }
            | BgNodeKind::FindByTag { .. } => ENTITY_VAL,
            BgNodeKind::CameraRay => CAM_RAY,
            BgNodeKind::GetHealth => F32_VAL,
            BgNodeKind::Add
            | BgNodeKind::Subtract
            | BgNodeKind::Multiply
            | BgNodeKind::Divide
            | BgNodeKind::Lerp => F32_RES,
            BgNodeKind::Compare { .. } | BgNodeKind::Not | BgNodeKind::And => BOOL_RES,
            BgNodeKind::MakeVec3
            | BgNodeKind::Vec3Add
            | BgNodeKind::Vec3Sub
            | BgNodeKind::Vec3Scale
            | BgNodeKind::NormalizeVec3 => VEC3_VAL,
            BgNodeKind::BreakVec3 => XYZ_OUT,
            BgNodeKind::Sin | BgNodeKind::Cos | BgNodeKind::Clamp | BgNodeKind::Abs => F32_RES,
        }
    }

    /// Событие ли нода (источник активации, exec-входа не имеет).
    pub fn is_event(&self) -> bool {
        matches!(
            self,
            BgNodeKind::OnStart
                | BgNodeKind::OnUpdate
                | BgNodeKind::OnKey { .. }
                | BgNodeKind::OnCollision
                | BgNodeKind::OnDeath
                | BgNodeKind::OnAnimEvent { .. }
        )
    }
}

/// Узел графа: стабильный id (рёбра и undo), позиция для редактора и вид.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BgNode {
    pub id: u64,
    /// Позиция на канвасе редактора (в единицах графа).
    pub pos: [f32; 2],
    #[serde(flatten)]
    pub kind: BgNodeKind,
}

/// Ребро: выход (узел, порт) → вход (узел, порт). Data-вход — не более
/// одного ребра; exec-вход — сколько угодно (порядок — канонический).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BgEdge {
    pub from_node: u64,
    pub from_port: u32,
    pub to_node: u64,
    pub to_port: u32,
}

/// Переменная графа: имя + стартовое значение (тип переменной — тип
/// стартового значения: F32/Bool/Vec3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgVar {
    pub name: String,
    #[serde(default)]
    pub value: BgValue,
}

/// Граф поведения как ассет `.geb`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BehaviorGraph {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vars: Vec<BgVar>,
    #[serde(default)]
    pub nodes: Vec<BgNode>,
    #[serde(default)]
    pub edges: Vec<BgEdge>,
}

impl BehaviorGraph {
    /// Пустой граф (событийный: без нод ничего не делает — это валидно).
    pub fn new(name: &str) -> Self {
        BehaviorGraph {
            version: BG_VERSION,
            name: name.to_string(),
            vars: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    /// Каноническая запись .geb (узлы по id, рёбра по назначению) —
    /// byte-stable диффы в git, как у .ges/.gsg.
    pub fn to_geb_string(&self) -> Result<String, serde_yaml_ng::Error> {
        let mut g = self.clone();
        g.canonicalize();
        serde_yaml_ng::to_string(&g)
    }

    pub fn from_geb_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Канонизация: узлы по возрастанию id, рёбра по (to_node, to_port).
    pub fn canonicalize(&mut self) {
        self.nodes.sort_by_key(|n| n.id);
        self.edges
            .sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
    }

    /// Стабильный свободный id узла.
    pub fn free_node_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    fn node(&self, id: u64) -> Option<&BgNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Компиляция: проверка структуры (рёбра в никуда, типы, несколько
    /// data-рёбер в один вход, циклы data-подграфа, необъявленные
    /// переменные) и подготовка таблиц исполнения. Успех → [`BgPlan`].
    /// Exec-вход, в отличие от data, принимает НЕСКОЛЬКО рёбер (паттерн
    /// «вход в цикл снаружи и изнутри»); порядок их исполнения —
    /// канонический порядок рёбер.
    pub fn compile(&self) -> Result<BgPlan, BgError> {
        // Рёбра: цель должна существовать, типы — совпадать, data-вход — один.
        let mut incoming_data: HashMap<(u64, u32), BgEdge> = HashMap::new();
        let mut exec_outs: HashMap<(u64, u32), Vec<BgEdge>> = HashMap::new();
        for e in &self.edges {
            let Some(from) = self.node(e.from_node) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some(to) = self.node(e.to_node) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some(out) = from.kind.outputs().get(e.from_port as usize) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some(inp) = to.kind.inputs().get(e.to_port as usize) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            if out.ty != inp.ty {
                return Err(BgError::TypeMismatch {
                    node: e.to_node,
                    port: inp.name,
                    want: inp.ty,
                    got: out.ty,
                });
            }
            if out.ty == BgType::Exec {
                exec_outs
                    .entry((e.from_node, e.from_port))
                    .or_default()
                    .push(*e);
            } else if incoming_data.contains_key(&(e.to_node, e.to_port)) {
                return Err(BgError::FanIn {
                    node: e.to_node,
                    port: inp.name,
                });
            } else {
                incoming_data.insert((e.to_node, e.to_port), *e);
            }
        }
        // Переменные: каждое имя объявлено ровно раз; доступ — по типу.
        let mut vars: HashMap<&str, BgType> = HashMap::new();
        for v in &self.vars {
            if vars.insert(v.name.as_str(), v.value.ty()).is_some() {
                return Err(BgError::DuplicateVar {
                    var: v.name.clone(),
                });
            }
        }
        for n in &self.nodes {
            let (var, want) = match &n.kind {
                BgNodeKind::GetVar { var } | BgNodeKind::SetVar { var } => (var, BgType::F32),
                BgNodeKind::GetVarVec3 { var } | BgNodeKind::SetVarVec3 { var } => {
                    (var, BgType::Vec3)
                }
                _ => continue,
            };
            match vars.get(var.as_str()) {
                None => {
                    return Err(BgError::UnknownVar {
                        node: n.id,
                        var: var.clone(),
                    });
                }
                Some(&got) if got != want => {
                    return Err(BgError::VarTypeMismatch {
                        node: n.id,
                        var: var.clone(),
                        want,
                        got,
                    });
                }
                Some(_) => {}
            }
        }
        // Топопорядок data-подграфа ( Kahn по data-рёбрам ): зависимости
        // раньше потребителей. Exec-рёбра в порядок не входят.
        let data_deps_of = |id: u64| -> Vec<u64> {
            self.edges
                .iter()
                .filter(|e| {
                    e.to_node == id
                        && self
                            .node(e.from_node)
                            .map(|f| f.kind.outputs().get(e.from_port as usize))
                            .flatten()
                            .map(|p| p.ty)
                            .unwrap_or(BgType::Exec)
                            != BgType::Exec
                })
                .map(|e| e.from_node)
                .collect()
        };
        let mut order: Vec<u64> = Vec::with_capacity(self.nodes.len());
        let mut emitted: std::collections::HashSet<u64> = std::collections::HashSet::new();
        // Итеративный Kahn: повторяем, пока находятся узлы с готовыми зависимостями.
        let mut remaining: Vec<u64> = self.nodes.iter().map(|n| n.id).collect();
        while !remaining.is_empty() {
            let mut progress = false;
            remaining.retain(|&id| {
                if data_deps_of(id).iter().all(|d| emitted.contains(d)) {
                    order.push(id);
                    emitted.insert(id);
                    progress = true;
                    false
                } else {
                    true
                }
            });
            if !progress {
                let node = *remaining.first().expect("непустой остаток");
                return Err(BgError::Cycle { node });
            }
        }
        Ok(BgPlan {
            graph: self.clone(),
            incoming_data,
            // Порядок исполнения нескольких рёбер одного exec-выхода —
            // канонический (по цели).
            exec_outs: exec_outs
                .into_iter()
                .map(|(k, mut v)| {
                    v.sort_by_key(|e| (e.to_node, e.to_port));
                    (k, v)
                })
                .collect(),
            data_order: order,
        })
    }
}

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum BgError {
    /// Ребро ссылается на несуществующий узел или порт.
    BadEdge { edge: BgEdge },
    /// Тип источника не совпадает с типом входа.
    TypeMismatch {
        node: u64,
        port: &'static str,
        want: BgType,
        got: BgType,
    },
    /// Несколько data-рёбер в один вход (значение неоднозначно).
    FanIn { node: u64, port: &'static str },
    /// Цикл в data-подграфе — вычисление не сходится.
    Cycle { node: u64 },
    /// Get/SetVar на необъявленную переменную.
    UnknownVar { node: u64, var: String },
    /// Переменная объявлена дважды.
    DuplicateVar { var: String },
    /// Доступ к переменной не того типа (f32-нода к vec3-переменной).
    VarTypeMismatch {
        node: u64,
        var: String,
        want: BgType,
        got: BgType,
    },
}

impl fmt::Display for BgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BgError::BadEdge { edge } => write!(
                f,
                "ребро {:#x}.{} → {:#x}.{} ведёт в никуда",
                edge.from_node, edge.from_port, edge.to_node, edge.to_port
            ),
            BgError::TypeMismatch {
                node,
                port,
                want,
                got,
            } => {
                write!(
                    f,
                    "узел {node}, вход «{port}»: ожидается {want}, приходит {got}"
                )
            }
            BgError::FanIn { node, port } => {
                write!(
                    f,
                    "узел {node}: во вход «{port}» ведут несколько data-рёбер"
                )
            }
            BgError::Cycle { node } => write!(f, "цикл в data-подграфе через узел {node}"),
            BgError::UnknownVar { node, var } => {
                write!(f, "узел {node}: переменная «{var}» не объявлена в графе")
            }
            BgError::DuplicateVar { var } => write!(f, "переменная «{var}» объявлена дважды"),
            BgError::VarTypeMismatch {
                node,
                var,
                want,
                got,
            } => write!(
                f,
                "узел {node}: переменная «{var}» хранит {got}, а нода работает с {want}"
            ),
        }
    }
}

impl std::error::Error for BgError {}

// ─── План исполнения ─────────────────────────────────────────────────────

/// Скомпилированный граф: таблицы для интерпретатора. Пересобирается при
/// загрузке ассета и после правки в редакторе; сам граф неизменен.
#[derive(Clone, Debug)]
pub struct BgPlan {
    pub graph: BehaviorGraph,
    /// data-вход: (узел, порт) → ребро-источник (exec-рёбра тут не живут).
    pub incoming_data: HashMap<(u64, u32), BgEdge>,
    /// exec-выход: (узел, порт) → рёбра-продолжения в порядке исполнения.
    pub exec_outs: HashMap<(u64, u32), Vec<BgEdge>>,
    /// Узлы в порядке вычисления data-подграфа (зависимости раньше).
    pub data_order: Vec<u64>,
}

// ─── Интерпретатор ───────────────────────────────────────────────────────
//
// Исполнение — тик из world.rs (play_bg_tick): активации событий кадра,
// возобновление созревших Delay, exec-проход от активации. Мир МУТИРУЕТ
// только ноды-действия через API world.rs (bg_*); data-подграф чистый,
// КРОМЕ read-нод (GetPosition/GetCameraYaw/GetGravityY) — они получают
// &World в момент вычисления (34a).

/// Контекст тика: то, что скрипт видит о кадре. Собирает world.rs.
pub struct BgCtx<'a> {
    /// Дельта кадра (сек).
    pub dt: f32,
    /// Игровое время Play (сек от старта; пауза не тикает).
    pub play_time: f32,
    /// Снимок ввода кадра (нажатия-грани — для OnKey).
    pub input: &'a crate::input::InputState,
    /// События шины кадра (OnCollision).
    pub events: &'a [crate::world::GameEvent],
    /// Трассировка отладчика графов: писать ли события/значения в
    /// BgRuntime::trace (world прокидывает world.bg_trace).
    pub trace: bool,
}

/// Состояние ноды Weapon (этап 46): боезапас и таймеры. Заводится лениво
/// от параметров ноды — граф может менять резерв только через перезарядку.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WeaponState {
    pub(crate) in_mag: f32,
    pub(crate) reserve: f32,
    /// Игровое время последнего выстрела.
    pub(crate) last_shot: f32,
    /// Оружие перезаряжается до этого времени (включительно — ещё занято).
    pub(crate) reload_until: f32,
}

/// Событие трассировки отладчика: одна запись журнала исполнения.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BgTraceEventKind {
    /// Событие кадра активировало ноду (OnStart/OnUpdate/OnKey/…).
    Activated,
    /// Нода исполнена по exec-ребру.
    Exec,
    /// Delay отложил продолжение (секунды до созревания).
    DelaySchedule(f32),
    /// Delay созрел, продолжение пошло дальше.
    DelayResume,
}

/// Запись журнала исполнения (кольцо [`BG_TRACE_EVENTS`] на инстанс).
#[derive(Clone, Copy, Debug)]
pub struct BgTraceEvent {
    /// Игровое время события (сек от старта Play).
    pub at: f32,
    /// id ноды (как в файле графа).
    pub node: u64,
    /// Вид события.
    pub kind: BgTraceEventKind,
}

/// «Нода исполнялась»: время последнего exec, тик и суммарный счётчик.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgFiredInfo {
    /// Игровое время последнего исполнения.
    pub at: f32,
    /// Номер тика инстанса последнего исполнения.
    pub tick: u64,
    /// Сколько раз исполнялась за сессию Play.
    pub count: u64,
}

/// Трассировка отладчика графов: живёт в [`BgRuntime`] на сущность, пишется
/// только при включённом [`BgCtx::trace`] (world прокидывает world.bg_trace).
/// Не сериализуется; при выключенном флаге — стоимость одна проверка bool.
#[derive(Clone, Debug, Default)]
pub struct BgTrace {
    /// Счётчик тиков инстанса (инкремент на тик под трассировкой).
    pub tick: u64,
    /// id ноды → когда исполнялась в последний раз и сколько раз всего.
    pub fired: HashMap<u64, BgFiredInfo>,
    /// Последние вычисленные значения пинов: (нода, is_input, порт).
    /// Входы — значение на момент чтения («watch»), выходы — на момент
    /// вычисления; один подграф может перезаписаться за тик несколько раз.
    pub pin_values: HashMap<(u64, bool, u8), BgValue>,
    /// Журнал исполнения (кольцо).
    pub events: VecDeque<BgTraceEvent>,
}

impl BgTrace {
    /// Запись в кольцо журнала (обрезка сверху капа).
    fn push(&mut self, at: f32, node: u64, kind: BgTraceEventKind) {
        if self.events.len() >= BG_TRACE_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(BgTraceEvent { at, node, kind });
    }

    /// Нода исполнена: свежесть, счётчик, журнал.
    fn exec(&mut self, at: f32, node: u64) {
        let e = self.fired.entry(node).or_default();
        e.at = at;
        e.tick = self.tick;
        e.count += 1;
        self.push(at, node, BgTraceEventKind::Exec);
    }
}

/// Короткая строка значения для оверлея отладчика (подпись у пина).
pub fn format_bg_value(v: &BgValue) -> String {
    match v {
        BgValue::F32(x) => format!("{x:.2}"),
        BgValue::Bool(b) => if *b { "✓" } else { "✗" }.to_string(),
        BgValue::Vec3(a) => format!("({:.1}, {:.1}, {:.1})", a[0], a[1], a[2]),
        BgValue::Entity(id) => format!("#{id}"),
    }
}

/// Снимок трассировки одного инстанса для оверлея отладчика: панель
/// клонирует его на кадр из world (viewer не держит ссылку на World).
#[derive(Clone, Debug, Default)]
pub struct BgInstanceSnapshot {
    /// Сущность-носитель скрипта.
    pub entity: u64,
    /// Имя сущности (объект/камера/свет/пустышка).
    pub name: String,
    /// Счётчик тиков инстанса.
    pub tick: u64,
    /// id ноды → когда исполнялась в последний раз и сколько раз всего.
    pub fired: HashMap<u64, BgFiredInfo>,
    /// Последние вычисленные значения пинов: (нода, is_input, порт).
    pub pin_values: HashMap<(u64, bool, u8), BgValue>,
    /// Журнал исполнения (копия кольца).
    pub events: Vec<BgTraceEvent>,
}

/// Снимок трассировки всех инстансов одного графа (оверлей отладчика).
#[derive(Clone, Debug, Default)]
pub struct BgDebugSnapshot {
    /// Игровое время Play (свежесть подсветки; на паузе заморожено).
    pub play_time: f32,
    /// Инстансы графа в мире (пусто — граф не назначен/не в Play).
    pub instances: Vec<BgInstanceSnapshot>,
}

/// Состояние ноды MoveTo (55): построенный путь и текущая точка.
/// Ключ — id ноды (как у weapons/chase_cooldowns).
#[derive(Clone, Debug)]
pub(crate) struct MoveToPathState {
    /// Цель последнего построения пути (реплан при сдвиге >0.2 м).
    pub target: glam::Vec3,
    /// Точки пути (funnel): [поднятый старт … поднятая цель].
    pub waypoints: Vec<glam::Vec3>,
    /// Индекс текущей точки.
    pub idx: usize,
}

/// Состояние исполнения графа на сущности: переменные, отложенные Delay,
/// флаг «OnStart уже активирован». Заводится в start_play, не сериализуется.
#[derive(Clone, Debug, Default)]
pub struct BgRuntime {
    /// Живые значения переменных (порядок — как в графе; тип каждой —
    /// тип её стартового значения).
    pub vars: Vec<BgValue>,
    /// Отложенные продолжения Delay: (игровое время продолжения, узел).
    pub pending: Vec<(f32, u64)>,
    /// OnStart отработал.
    pub started: bool,
    /// grounded последнего MoveCharacter сущности (IsGrounded читает;
    /// один контроллер на сущность — паритет, 34c).
    pub(crate) last_grounded: bool,
    /// Импульс удара последнего OnCollision текущего кадра (нода
    /// CollisionImpulse; вне OnCollision — 0).
    pub(crate) last_impulse: f32,
    /// Результат последнего Raycast сущности (этап 45): (цель, дистанция,
    /// точка, нормаль); None — ещё не пускали/мимо в этом тике читается
    /// как нули (цель 0).
    pub(crate) last_ray: Option<(u64, f32, glam::Vec3, glam::Vec3)>,
    /// id последнего SpawnLight ноды (выход «свет» читает); 0 — спавна
    /// не было.
    pub(crate) last_spawned: u64,
    /// Состояние нод Weapon (этап 46): id ноды → боезапас/кулдаун/
    /// перезарядка. Заводится лениво от параметров ноды при первом exec.
    pub(crate) weapons: HashMap<u64, WeaponState>,
    /// Произошёл ли выстрел последнего exec ноды Weapon (data-выход
    /// «выстрел» читает).
    pub(crate) weapon_fired: bool,
    /// Состояние нод MoveTo (55): id ноды → путь/индекс/цель.
    pub(crate) paths: HashMap<u64, MoveToPathState>,
    /// Кулдауны атаки нод Chase (47): id ноды → время, до которого атака
    /// занята (attack_rate от последнего удара).
    pub(crate) chase_cooldowns: HashMap<u64, f32>,
    /// Шаги текущего тика (лимит [`BG_STEP_LIMIT`]).
    pub(crate) steps: u32,
    /// Раз предупреждённые сообщения (лимит шагов, нет переменной).
    warned: std::collections::HashSet<&'static str>,
    /// Трассировка отладчика графов: пишется при BgCtx::trace.
    pub trace: BgTrace,
}

impl BgRuntime {
    /// Начальное состояние под граф: переменные — стартовые значения.
    pub fn from_graph(g: &BehaviorGraph) -> Self {
        BgRuntime {
            vars: g.vars.iter().map(|v| v.value).collect(),
            ..Default::default()
        }
    }

    /// То же с per-instance оверрайдом стартовых значений (script_params
    /// в .ges, 34d). Неизвестное имя или чужой тип — warn, переменная
    /// остаётся со стартовым значением.
    pub fn from_graph_with(g: &BehaviorGraph, params: &BTreeMap<String, BgValue>) -> Self {
        let mut rt = Self::from_graph(g);
        for (name, value) in params {
            match g.vars.iter().position(|v| &v.name == name) {
                None => log::warn!(
                    "скрипт «{}»: параметр «{name}» — такой переменной нет",
                    g.name
                ),
                Some(i) => {
                    if rt.vars[i].ty() == value.ty() {
                        rt.vars[i] = *value;
                    } else {
                        log::warn!(
                            "скрипт «{}»: параметр «{name}»: {:?} вместо {}",
                            g.name,
                            value,
                            rt.vars[i].ty()
                        );
                    }
                }
            }
        }
        rt
    }

    /// Индекс переменной по имени (порядок vars = порядок графа).
    fn var_index(plan: &BgPlan, name: &str) -> Option<usize> {
        plan.graph.vars.iter().position(|v| v.name == name)
    }

    /// Чтение f32-переменной. Нет или не тот тип — 0 + warn раз.
    fn get_var(&mut self, plan: &BgPlan, name: &str) -> f32 {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return 0.0;
            }
        };
        match self.vars.get(i) {
            Some(BgValue::F32(v)) => *v,
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали f32, а она {}", other.ty()),
                );
                0.0
            }
            None => 0.0,
        }
    }

    /// Чтение Vec3-переменной. Нет или не тот тип — ноль + warn раз.
    fn get_var_vec3(&mut self, plan: &BgPlan, name: &str) -> [f32; 3] {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return [0.0; 3];
            }
        };
        match self.vars.get(i) {
            Some(BgValue::Vec3(v)) => *v,
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали vec3, а она {}", other.ty()),
                );
                [0.0; 3]
            }
            None => [0.0; 3],
        }
    }

    /// Запись переменной (тип значения должен совпадать с объявленным).
    fn set_var(&mut self, plan: &BgPlan, name: &str, value: BgValue) {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-write", format!("переменная «{name}» не объявлена"));
                return;
            }
        };
        match self.vars.get_mut(i) {
            Some(slot) if slot.ty() == value.ty() => *slot = value,
            Some(_) => self.warn_once(
                "var-write",
                format!("переменная «{name}»: тип значения не совпал"),
            ),
            None => {}
        }
    }

    /// Предупредить один раз на тик-сессию (лог не заливается).
    fn warn_once(&mut self, key: &'static str, msg: impl fmt::Display) {
        if self.warned.insert(key) {
            log::warn!("скрипт: {msg}");
        }
    }
}

/// Тик одного скрипта одной сущности. Порядок: OnStart (один раз) →
/// возобновлённые Delay → OnUpdate → OnKey → OnCollision; активации — по
/// возрастанию id нод (детерминизм от раскладки файла не зависит).
pub fn tick(world: &mut World, self_id: u64, plan: &BgPlan, rt: &mut BgRuntime, ctx: &BgCtx) {
    rt.steps = 0;
    if ctx.trace {
        rt.trace.tick += 1;
    }
    // Второй участник коллизии: первое событие шины с участием сущности.
    let mut other = 0u64;
    rt.last_impulse = 0.0;
    for ev in ctx.events {
        // Анимационные события (31c) — не про OnCollision, пропускаются.
        let crate::world::GameEvent::CollisionStart { a, b, impulse } = *ev else {
            continue;
        };
        let o = if a == self_id {
            b
        } else if b == self_id {
            a
        } else {
            continue;
        };
        other = o;
        rt.last_impulse = impulse;
        break;
    }
    // Активации кадра.
    let mut activations: Vec<(u64, u32)> = Vec::new();
    if !rt.started {
        rt.started = true;
        activations.extend(
            plan.graph
                .nodes
                .iter()
                .filter(|n| matches!(n.kind, BgNodeKind::OnStart))
                .map(|n| (n.id, 0)),
        );
    }
    for n in &plan.graph.nodes {
        match &n.kind {
            BgNodeKind::OnUpdate => activations.push((n.id, 0)),
            BgNodeKind::OnKey { action } if ctx.input.pressed(action) => {
                activations.push((n.id, 0))
            }
            BgNodeKind::OnCollision if other != 0 => activations.push((n.id, 0)),
            BgNodeKind::OnDeath
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::Death { entity, .. } if *entity == self_id
                    )
                }) =>
            {
                activations.push((n.id, 0))
            }
            BgNodeKind::OnAnimEvent { clip }
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::Anim { entity, clip: fired, .. }
                        if *entity == self_id && (*clip == u32::MAX || fired == clip)
                    )
                }) =>
            {
                activations.push((n.id, 0))
            }
            _ => {}
        }
    }
    activations.sort_unstable();
    // Возобновление Delay — до свежих активаций (порядок кадра стабильный).
    let due: Vec<u64> = rt
        .pending
        .iter()
        .filter(|(t, _)| *t <= ctx.play_time)
        .map(|(_, n)| *n)
        .collect();
    rt.pending.retain(|(t, _)| *t > ctx.play_time);
    for node in due {
        if ctx.trace {
            rt.trace
                .push(ctx.play_time, node, BgTraceEventKind::DelayResume);
        }
        walk(world, self_id, plan, rt, ctx, other, node, 0);
    }
    for (node, port) in activations {
        if ctx.trace {
            rt.trace
                .push(ctx.play_time, node, BgTraceEventKind::Activated);
        }
        walk(world, self_id, plan, rt, ctx, other, node, port);
    }
}

/// Исполнение exec-выхода (узел, порт): продолжения по рёбрам.
fn walk(
    world: &mut World,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    other: u64,
    from_node: u64,
    from_port: u32,
) {
    let Some(edges) = plan.exec_outs.get(&(from_node, from_port)) else {
        return;
    };
    for edge in edges {
        exec_node(world, self_id, plan, rt, ctx, other, edge.to_node);
    }
}

/// Исполнение ноды-цели: действие + переход по «далее» (порт 0).
fn exec_node(
    world: &mut World,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    other: u64,
    node_id: u64,
) {
    rt.steps += 1;
    if rt.steps > BG_STEP_LIMIT {
        rt.warn_once(
            "steps",
            "лимит шагов скрипта — ветка оборвана (цикл без Delay?)",
        );
        return;
    }
    let Some(node) = plan.graph.nodes.iter().find(|n| n.id == node_id) else {
        return;
    };
    if ctx.trace {
        rt.trace.exec(ctx.play_time, node_id);
    }
    // Продолжение действия (exec-выход «далее», порт 0). Макрос, не замыкание:
    // замыкание мутабельно захватывает rt на всё время match.
    macro_rules! next {
        () => {
            walk(world, self_id, plan, rt, ctx, other, node_id, 0)
        };
    }
    match &node.kind {
        // События и data-ноды exec-целями не бывают (типизация портов).
        BgNodeKind::OnStart
        | BgNodeKind::OnUpdate
        | BgNodeKind::OnKey { .. }
        | BgNodeKind::OnCollision
        | BgNodeKind::OnDeath
        | BgNodeKind::OnAnimEvent { .. }
        | BgNodeKind::ConstantScalar { .. }
        | BgNodeKind::ConstantBool { .. }
        | BgNodeKind::ConstantVec3 { .. }
        | BgNodeKind::ConstantEntity { .. }
        | BgNodeKind::GetVar { .. }
        | BgNodeKind::GetVarVec3 { .. }
        | BgNodeKind::GetPosition
        | BgNodeKind::GetCameraYaw
        | BgNodeKind::GetGravityY
        | BgNodeKind::LookInput
        | BgNodeKind::IsGrounded
        | BgNodeKind::IsAction { .. }
        | BgNodeKind::ActionPressed { .. }
        | BgNodeKind::AxisInput { .. }
        | BgNodeKind::SelfEntity
        | BgNodeKind::OtherEntity
        | BgNodeKind::CollisionImpulse
        | BgNodeKind::DeltaTime
        | BgNodeKind::Time
        | BgNodeKind::MoveInput
        | BgNodeKind::GetHealth
        | BgNodeKind::HasTag { .. }
        | BgNodeKind::FindByTag { .. }
        | BgNodeKind::CameraRay
        | BgNodeKind::Add
        | BgNodeKind::Subtract
        | BgNodeKind::Multiply
        | BgNodeKind::Divide
        | BgNodeKind::Lerp
        | BgNodeKind::Compare { .. }
        | BgNodeKind::Not
        | BgNodeKind::And
        | BgNodeKind::MakeVec3
        | BgNodeKind::BreakVec3
        | BgNodeKind::Vec3Add
        | BgNodeKind::Vec3Sub
        | BgNodeKind::Vec3Scale
        | BgNodeKind::NormalizeVec3
        | BgNodeKind::Sin
        | BgNodeKind::Cos
        | BgNodeKind::Clamp
        | BgNodeKind::Abs => {}
        BgNodeKind::Branch => {
            let cond = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            walk(
                world,
                self_id,
                plan,
                rt,
                ctx,
                other,
                node_id,
                if cond { 0 } else { 1 },
            );
        }
        BgNodeKind::Sequence => {
            walk(world, self_id, plan, rt, ctx, other, node_id, 0);
            walk(world, self_id, plan, rt, ctx, other, node_id, 1);
        }
        // Latent: продолжение (порт 0) созреет через seconds игрового времени.
        BgNodeKind::Delay { seconds } => {
            let wait = seconds.max(0.0);
            rt.pending.push((ctx.play_time + wait, node_id));
            if ctx.trace {
                rt.trace
                    .push(ctx.play_time, node_id, BgTraceEventKind::DelaySchedule(wait));
            }
        }
        BgNodeKind::Translate => {
            let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_translate(self_id, glam::vec3(d[0], d[1], d[2]));
            next!();
        }
        BgNodeKind::Rotate => {
            let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_rotate(self_id, glam::vec3(d[0], d[1], d[2]));
            next!();
        }
        BgNodeKind::SetEnabled => {
            let value = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_enabled(if target == 0 { self_id } else { target }, value);
            next!();
        }
        BgNodeKind::SetPosition => {
            let pos = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_position(
                if target == 0 { self_id } else { target },
                glam::vec3(pos[0], pos[1], pos[2]),
            );
            next!();
        }
        BgNodeKind::CameraLookAt => {
            let eye = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_camera_look_at(
                glam::vec3(eye[0], eye[1], eye[2]),
                glam::vec3(at[0], at[1], at[2]),
            );
            next!();
        }
        BgNodeKind::MoveCharacter => {
            let desired = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let radius = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let half_height = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let grounded = world.bg_move_character(
                self_id,
                glam::vec3(desired[0], desired[1], desired[2]),
                radius.max(1e-3),
                half_height.max(1e-3),
                ctx.dt,
            );
            rt.last_grounded = grounded.unwrap_or(false);
            next!();
        }
        BgNodeKind::SpawnObject {
            mesh,
            script,
            health,
            collider,
        } => {
            // Позиция без входа — позиция сущности.
            let pos = if plan.incoming_data.contains_key(&(node_id, 1)) {
                let p = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
                glam::vec3(p[0], p[1], p[2])
            } else {
                world.bg_self_pos(self_id).unwrap_or(glam::Vec3::ZERO)
            };
            // Коллайдер (47): кинематическая капсула по масштабу ноды —
            // хитскан пуль в спавненного попадает, chase двигает её синком.
            let physics = if *collider {
                Some(graphon_physics::BodyParams {
                    kind: graphon_physics::BodyKind::Kinematic,
                    collider: graphon_physics::ColliderKind::Capsule,
                    mass: 1.0,
                    ..Default::default()
                })
            } else {
                None
            };
            let spawned = world.spawn_gameplay_object(
                &format!("Скрипт: {mesh}"),
                mesh,
                crate::world::trs(pos, glam::Vec3::ZERO, glam::Vec3::ONE),
                physics,
            );
            if spawned != 0 {
                if let Some(hp) = health {
                    world.set_actor_health(spawned, *hp);
                }
                if let Some(path) = script {
                    if let Err(e) = world.attach_behavior(spawned, path) {
                        rt.warn_once("spawn-script", format!("спавн скрипта: {e}"));
                    }
                }
            }
            next!();
        }
        // Спавн света (анимация огней скриптом): позиция без входа —
        // позиция сущности (как у SpawnObject); id — в last_spawned,
        // выход «свет» читает его весь тик.
        BgNodeKind::SpawnLight => {
            let pos = if plan.incoming_data.contains_key(&(node_id, 1)) {
                let p = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
                glam::vec3(p[0], p[1], p[2])
            } else {
                world.bg_self_pos(self_id).unwrap_or(glam::Vec3::ZERO)
            };
            let color = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
            let intensity = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let radius = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 4);
            rt.last_spawned = world.spawn_gameplay_light(
                pos,
                glam::vec3(color[0], color[1], color[2]),
                intensity,
                radius,
            );
            next!();
        }
        // Преследование (47): ближайший с тегом; дальше радиуса — идём
        // (капсула, фейсинг в bg_move_character), в радиусе — удар с
        // кулдауном attack_rate.
        BgNodeKind::Chase {
            target_tag,
            speed,
            attack_range,
            attack_damage,
            attack_rate,
            radius,
            half_height,
        } => {
            // Снимок ближайшей цели ДО &mut-действий (borrow).
            let target = world.bg_self_pos(self_id).and_then(|from| {
                let mut best: Option<(u64, f32)> = None;
                for id in world.find_by_tag(target_tag) {
                    if let Some(p) = world.bg_self_pos(id) {
                        let d = (p - from).length();
                        if best.map_or(true, |(_, bd)| d < bd) {
                            best = Some((id, d));
                        }
                    }
                }
                best
            });
            if let (Some(from), Some((target_id, dist))) = (world.bg_self_pos(self_id), target) {
                if dist > *attack_range {
                    let to = world
                        .bg_self_pos(target_id)
                        .map_or(glam::Vec3::ZERO, |p| p - from)
                        .normalize_or_zero()
                        * (*speed * ctx.dt);
                    world.bg_move_character(self_id, to, *radius, *half_height, ctx.dt);
                } else {
                    let cd = rt
                        .chase_cooldowns
                        .get(&node_id)
                        .copied()
                        .unwrap_or(f32::NEG_INFINITY);
                    if ctx.play_time >= cd {
                        world.apply_damage(target_id, *attack_damage, self_id);
                        rt.chase_cooldowns
                            .insert(node_id, ctx.play_time + (*attack_rate).max(0.01));
                    }
                }
            }
            next!();
        }
        // Навигация (55): идти к точке по навмешу. Первый пуск (или
        // сдвиг цели >0.2 м) строит путь; каждая активация — шаг
        // капсульным контроллером к текущей точке. Дошёл — exec
        // «прибыл» (порт 0), пути нет — «не удалось» (порт 1).
        BgNodeKind::MoveTo {
            radius,
            half_height,
            arrive,
        } => {
            let t = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = glam::vec3(t[0], t[1], t[2]);
            let speed = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0);
            let pos = world.bg_self_pos(self_id).unwrap_or(glam::Vec3::ZERO);
            let stale = match rt.paths.get(&node_id) {
                None => true,
                Some(st) => (st.target - target).length_squared() > 0.04,
            };
            if stale {
                match world.nav_find_path(pos, target) {
                    Some(wps) if !wps.is_empty() => {
                        rt.paths.insert(
                            node_id,
                            MoveToPathState {
                                target,
                                waypoints: wps,
                                idx: 0,
                            },
                        );
                    }
                    _ => {
                        rt.paths.remove(&node_id);
                        walk(world, self_id, plan, rt, ctx, other, node_id, 1);
                        return;
                    }
                }
            }
            let mut arrived = false;
            if let Some(st) = rt.paths.get_mut(&node_id) {
                let wp = st.waypoints[st.idx];
                let dx = wp.x - pos.x;
                let dz = wp.z - pos.z;
                let d = (dx * dx + dz * dz).sqrt();
                if d <= (*arrive).max(0.05) {
                    if st.idx + 1 == st.waypoints.len() {
                        arrived = true;
                    } else {
                        st.idx += 1;
                    }
                } else if d > 1e-6 {
                    // Горизонтальный шаг; вертикаль — за контроллером
                    // (гравитация/склоны/ступеньки в bg_move_character).
                    let step = glam::vec3(dx / d, 0.0, dz / d) * (speed * ctx.dt);
                    world.bg_move_character(self_id, step, *radius, *half_height, ctx.dt);
                }
            }
            if arrived {
                rt.paths.remove(&node_id);
                walk(world, self_id, plan, rt, ctx, other, node_id, 0);
            }
        }
        BgNodeKind::Destroy => {
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.remove_gameplay_object(if target == 0 { self_id } else { target });
            // Продолжение легально: действия по уничтоженной цели — мимо.
            next!();
        }
        BgNodeKind::SetVar { var } => {
            let value = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            rt.set_var(plan, var, BgValue::F32(value));
            next!();
        }
        BgNodeKind::SetVarVec3 { var } => {
            let value = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            rt.set_var(plan, var, BgValue::Vec3(value));
            next!();
        }
        BgNodeKind::Log { text } => {
            log::info!("[скрипт] {text}");
            next!();
        }
        BgNodeKind::PlayAnim { clip } => {
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_play_anim_str(
                if target == 0 { self_id } else { target },
                clip,
                layer,
                fade,
            );
            next!();
        }
        BgNodeKind::StopAnim { clip } => {
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_stop_anim_str(if target == 0 { self_id } else { target }, clip, fade);
            next!();
        }
        BgNodeKind::PlayNla { nla } => {
            let speed = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            let id = if target == 0 { self_id } else { target };
            world.bg_play_nla(id, nla);
            if speed > 0.0 {
                if let Some(idx) = world.instances.iter().position(|o| o.id == id) {
                    if let Some(pb) = world
                        .animators
                        .iter_mut()
                        .find(|a| a.instance == idx)
                        .and_then(|a| a.nla.as_mut())
                    {
                        pb.speed = speed;
                    }
                }
            }
            next!();
        }
        BgNodeKind::StopNla => {
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_stop_nla(if target == 0 { self_id } else { target });
            next!();
        }
        BgNodeKind::PlaySection => {
            let section =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 4);
            world.bg_play_section(
                if target == 0 { self_id } else { target },
                section,
                layer,
                fade,
            );
            next!();
        }
        BgNodeKind::JumpSection => {
            let section =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0) as usize;
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_jump_section(if target == 0 { self_id } else { target }, section, layer);
            next!();
        }
        BgNodeKind::PlayBlendSpace => {
            let space =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 4);
            world.bg_play_blend_space(
                if target == 0 { self_id } else { target },
                space,
                layer,
                fade,
            );
            next!();
        }
        BgNodeKind::StopBlendSpace => {
            let space =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_stop_blend_space(if target == 0 { self_id } else { target }, space, fade);
            next!();
        }
        BgNodeKind::SetAnimParam => {
            let axis =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let value = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_set_anim_param(if target == 0 { self_id } else { target }, axis, value);
            next!();
        }
        BgNodeKind::SetLayerWeight => {
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let weight = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_set_anim_layer_weight(
                if target == 0 { self_id } else { target },
                layer,
                weight,
            );
            next!();
        }
        BgNodeKind::SetRootMotion => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_root_motion(if target == 0 { self_id } else { target }, on);
            next!();
        }
        // Цель — у своей сущности; 0 или «вкл»=false — сброс (плавный отвод).
        BgNodeKind::SetAimTarget => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_aim_target_entity(self_id, if on && at != 0 { Some(at) } else { None });
            next!();
        }
        BgNodeKind::SetLookTarget => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_look_target_entity(self_id, if on && at != 0 { Some(at) } else { None });
            next!();
        }
        BgNodeKind::SetIkTarget => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_ik_target_entity(self_id, if on && at != 0 { Some(at) } else { None });
            next!();
        }
        BgNodeKind::PlaySound {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            let gain = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let pitch = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_play_sound(self_id, buffer, bus, gain, pitch, (*trim_start, *trim_end));
            next!();
        }
        // Урон (45): цель без входа — своя сущность; смерть цели в этом же
        // тике даёт событие Death шины (OnDeath других сущностей — их тик).
        BgNodeKind::Damage => {
            let amount = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.apply_damage(if target == 0 { self_id } else { target }, amount, self_id);
            next!();
        }
        // Пустить луч (45): результат пишется в last_ray — data-выходы
        // (цель/дистанция/точка/нормаль) читают его до следующего пуска.
        BgNodeKind::Raycast => {
            let o = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
            let max = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let origin = glam::vec3(o[0], o[1], o[2]);
            let dir = glam::Vec3::from_array(d).normalize_or_zero();
            rt.last_ray = world
                .cast_ray_layered(origin, dir, max.max(0.0), self_id)
                .map(|(id, t, n)| (id, t, origin + dir * t, n));
            next!();
        }
        // Оружие (46): кулдаун → перезарядка (сам стартует на пустом
        // магазине; завершение ленивое — следующим exec) → выстрел с
        // разбросом. Без выстрела «выстрел»=false, цель 0; магазин/запас
        // честные всегда; у тега «player» они уходят в HUD.
        BgNodeKind::Weapon {
            damage,
            rpm,
            magazine,
            reserve,
            reload_time,
            spread_deg,
            tracer,
            fx,
        } => {
            let mut fired = false;
            let mut hit = None;
            let is_player = world.has_tag(self_id, crate::world::TAG_PLAYER);
            // Правки st — в узком скоупе: eval'ы выстрела требуют &mut rt
            // целиком (заём st.weapons конфликтует).
            {
                let st = rt.weapons.entry(node_id).or_insert(WeaponState {
                    in_mag: (*magazine).max(0.0),
                    reserve: (*reserve).max(0.0),
                    last_shot: f32::NEG_INFINITY,
                    reload_until: f32::NEG_INFINITY,
                });
                let busy = ctx.play_time < st.reload_until;
                let cooldown = 60.0 / (*rpm).max(1e-3);
                if !busy && ctx.play_time - st.last_shot >= cooldown {
                    // Ленивое завершение перезарядки: докидываем магазин из запаса.
                    if st.reload_until > f32::NEG_INFINITY
                        && ctx.play_time >= st.reload_until
                        && st.in_mag < *magazine
                        && st.reserve > 0.0
                    {
                        let need = (*magazine - st.in_mag).min(st.reserve);
                        st.in_mag += need;
                        st.reserve -= need;
                        st.reload_until = f32::NEG_INFINITY;
                    }
                    if st.in_mag <= 0.0 {
                        if st.reserve > 0.0 {
                            // Пустой магазин и есть чем — перезарядка сама.
                            st.reload_until = ctx.play_time + (*reload_time).max(0.0);
                        }
                    } else {
                        st.in_mag -= 1.0;
                        st.last_shot = ctx.play_time;
                        fired = true;
                    }
                }
                if fired {
                    let o = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
                    let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
                    let max = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
                    let origin = glam::vec3(o[0], o[1], o[2]);
                    let mut dir = glam::Vec3::from_array(d);
                    if dir.length_squared() < 1e-8 {
                        dir = glam::Vec3::NEG_Z;
                    }
                    let dir = crate::world::spread_dir(
                        dir.normalize_or_zero(),
                        *spread_deg,
                        ctx.play_time,
                    );
                    hit = world
                        .cast_ray_layered(origin, dir, max.max(0.0), self_id)
                        .map(|(id, t, n)| (id, t, origin + dir * t, n));
                    if *tracer {
                        // Трейсер от «дула» (чуть правее-ниже глаза) к точке
                        // попадания; мимо — на максимальную дистанцию.
                        let right = glam::Vec3::Y.cross(dir).normalize_or_zero() * fx.muzzle_right;
                        let muzzle = origin + right - glam::Vec3::Y * fx.muzzle_down;
                        let end = hit
                            .as_ref()
                            .map_or(origin + dir * max.max(0.0), |(_, _, p, _)| *p);
                        let m = crate::world::segment_trs(muzzle, end, fx.tracer_thickness);
                        world.spawn_fx_object(&fx.tracer_name, &fx.tracer_mesh, m, fx.tracer_lifetime);
                        let flash = glam::Mat4::from_scale_rotation_translation(
                            glam::Vec3::splat(0.06),
                            glam::Quat::IDENTITY,
                            muzzle,
                        );
                        world.spawn_fx_object(&fx.flash_name, &fx.tracer_mesh, flash, fx.flash_lifetime);
                    }
                    if let Some((target, _, point, normal)) = hit {
                        world.spawn_hit_decal(point, normal);
                        world.apply_damage(target, *damage, self_id);
                    }
                }
            }
            if is_player {
                if let Some(st) = rt.weapons.get(&node_id) {
                    world.play_ammo_display = Some((st.in_mag, st.reserve));
                }
            }
            // Результат выстрела — в слот луча: data-выходы цели/точки
            // читают его; «выстрел» — собственный порт.
            rt.last_ray = hit;
            rt.weapon_fired = fired;
            next!();
        }
        // Перезарядить (46): старт перезарядки первой ноды Weapon графа.
        BgNodeKind::Reload => {
            let weapon = plan
                .graph
                .nodes
                .iter()
                .find(|n| matches!(n.kind, BgNodeKind::Weapon { .. }));
            if let Some(w) = weapon {
                let (magazine, reload_time) = match &w.kind {
                    BgNodeKind::Weapon {
                        magazine,
                        reload_time,
                        ..
                    } => (*magazine, *reload_time),
                    _ => unreachable!("фильтр выше"),
                };
                let st = rt.weapons.entry(w.id).or_insert(WeaponState {
                    in_mag: magazine.max(0.0),
                    reserve: 0.0,
                    last_shot: f32::NEG_INFINITY,
                    reload_until: f32::NEG_INFINITY,
                });
                // Повторный exec во время перезарядки её не продлевает.
                if ctx.play_time >= st.reload_until && st.in_mag < magazine && st.reserve > 0.0 {
                    st.reload_until = ctx.play_time + reload_time.max(0.0);
                }
            }
            next!();
        }
        BgNodeKind::PlaySoundLoop {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            let gain = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let pitch = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            // Ключ источника стабилен: (сущность, нода) — повторный exec
            // обновляет громкость/питч, не плодя источников.
            let key = format!("bg:{self_id}:{node_id}");
            world.bg_play_sound_loop(
                self_id,
                &key,
                buffer,
                bus,
                gain,
                pitch,
                (*trim_start, *trim_end),
            );
            next!();
        }
        BgNodeKind::StopSound => {
            world.bg_stop_sound_loops(self_id);
            next!();
        }
        BgNodeKind::SetVolume => {
            let gain = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_set_sound_volume(self_id, gain);
            next!();
        }
    }
}

/// Значение data-ВЫХОДА ноды (рекурсия по data-подграфу — ацикличен,
/// проверяет compile; глубина ≤ числа нод). `world` — для read-нод;
/// чистые ноды его не трогают.
fn eval_out(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> Option<BgValue> {
    let n = plan.graph.nodes.iter().find(|n| n.id == node)?;
    let f32_in =
        |p: u32, rt: &mut BgRuntime| eval_in_f32(plan, rt, ctx, world, self_id, other, node, p);
    let vec3_in =
        |p: u32, rt: &mut BgRuntime| eval_in_vec3(plan, rt, ctx, world, self_id, other, node, p);
    let value = match &n.kind {
        BgNodeKind::ConstantScalar { value } => BgValue::F32(*value),
        BgNodeKind::ConstantBool { value } => BgValue::Bool(*value),
        BgNodeKind::ConstantVec3 { value } => BgValue::Vec3(*value),
        BgNodeKind::ConstantEntity { value } => BgValue::Entity(*value),
        BgNodeKind::GetVar { var } => BgValue::F32(rt.get_var(plan, var)),
        BgNodeKind::GetVarVec3 { var } => BgValue::Vec3(rt.get_var_vec3(plan, var)),
        BgNodeKind::SelfEntity => BgValue::Entity(self_id),
        BgNodeKind::OtherEntity => BgValue::Entity(if other != 0 { other } else { self_id }),
        BgNodeKind::CollisionImpulse => BgValue::F32(rt.last_impulse),
        BgNodeKind::DeltaTime => BgValue::F32(ctx.dt),
        BgNodeKind::Time => BgValue::F32(ctx.play_time),
        BgNodeKind::MoveInput => BgValue::Vec3([
            ctx.input.move_forward,
            ctx.input.move_strafe,
            ctx.input.move_up,
        ]),
        // Read-ноды (34a): мир читается в момент вычисления, только тут.
        BgNodeKind::GetPosition => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            let id = if who == 0 { self_id } else { who };
            match world.bg_self_pos(id) {
                Some(p) => BgValue::Vec3(p.to_array()),
                None => {
                    rt.warn_once("pos-read", format!("позиция: сущность {id} не найдена"));
                    BgValue::Vec3([0.0; 3])
                }
            }
        }
        BgNodeKind::IsGrounded => BgValue::Bool(rt.last_grounded),
        // Навигация (55): порт 2 «идёт» — путь в работе.
        BgNodeKind::MoveTo { .. } => BgValue::Bool(rt.paths.contains_key(&node)),
        BgNodeKind::IsAction { action } => BgValue::Bool(ctx.input.action(action)),
        BgNodeKind::ActionPressed { action } => BgValue::Bool(ctx.input.pressed(action)),
        BgNodeKind::AxisInput { axis } => BgValue::F32(ctx.input.axis(axis)),
        // Боевой слой (45): результат последнего Raycast — порт 1 цель,
        // 2 дистанция, 3 точка, 4 нормаль; мимо — нули.
        BgNodeKind::Raycast => match (rt.last_ray, port) {
            (Some((id, ..)), 1) => BgValue::Entity(id),
            (Some((_, t, _, _)), 2) => BgValue::F32(t),
            (Some((_, _, p, _)), 3) => BgValue::Vec3(p.to_array()),
            (Some((_, _, _, n)), 4) => BgValue::Vec3(n.to_array()),
            _ => match port {
                1 => BgValue::Entity(0),
                3 | 4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::F32(0.0),
            },
        },
        // Спавн света: порт 1 — id заспавненного (last_spawned; 0 — спавна
        // не было).
        BgNodeKind::SpawnLight => match port {
            1 => BgValue::Entity(rt.last_spawned),
            _ => BgValue::Entity(0),
        },
        // Оружие (46): порт 1 «выстрел», 2..5 — результат луча выстрела
        // (last_ray), 6/7 — боезапас ноды.
        BgNodeKind::Weapon {
            magazine, reserve, ..
        } => match port {
            1 => BgValue::Bool(rt.weapon_fired),
            2 => BgValue::Entity(rt.last_ray.map_or(0, |(id, _, _, _)| id)),
            3 => BgValue::F32(rt.last_ray.map_or(0.0, |(_, t, _, _)| t)),
            4 => BgValue::Vec3(rt.last_ray.map_or([0.0; 3], |(_, _, p, _)| p.to_array())),
            5 => BgValue::Vec3(rt.last_ray.map_or([0.0; 3], |(_, _, _, n)| n.to_array())),
            _ => BgValue::F32(rt.weapons.get(&node).map_or(
                if port == 6 { *magazine } else { *reserve },
                |st| {
                    if port == 6 {
                        st.in_mag
                    } else {
                        st.reserve
                    }
                },
            )),
        },
        BgNodeKind::GetHealth => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            BgValue::F32(
                world
                    .entity_health(if who == 0 { self_id } else { who })
                    .map_or(0.0, |(cur, _)| cur),
            )
        }
        BgNodeKind::HasTag { tag } => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            BgValue::Bool(world.has_tag(if who == 0 { self_id } else { who }, tag))
        }
        BgNodeKind::FindByTag { tag } => {
            BgValue::Entity(world.find_by_tag(tag).first().copied().unwrap_or(0))
        }
        BgNodeKind::CameraRay => {
            let dir = crate::world::camera_dir(world.play_cam.yaw, world.play_cam.pitch);
            BgValue::Vec3(match port {
                0 => world.play_cam.pos.to_array(),
                _ => dir.to_array(),
            })
        }
        BgNodeKind::GetCameraYaw => BgValue::F32(world.play_cam.yaw),
        BgNodeKind::GetGravityY => BgValue::F32(world.physics_gravity.y),
        BgNodeKind::LookInput => {
            let (dx, dy) = ctx.input.look;
            BgValue::F32(if port == 0 { dx } else { dy })
        }
        BgNodeKind::Add => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(a + b)
        }
        BgNodeKind::Subtract => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(a - b)
        }
        BgNodeKind::Multiply => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(a * b)
        }
        BgNodeKind::Divide => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(if b == 0.0 { 0.0 } else { a / b })
        }
        BgNodeKind::Lerp => {
            let (a, b, t) = (f32_in(0, rt), f32_in(1, rt), f32_in(2, rt));
            BgValue::F32(a + (b - a) * t)
        }
        BgNodeKind::Compare { op } => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::Bool(match op {
                CompareOp::Less => a < b,
                CompareOp::Greater => a > b,
                CompareOp::Equal => a == b,
            })
        }
        BgNodeKind::Not => {
            BgValue::Bool(!eval_in_bool(plan, rt, ctx, world, self_id, other, node, 0))
        }
        BgNodeKind::And => BgValue::Bool(
            eval_in_bool(plan, rt, ctx, world, self_id, other, node, 0)
                && eval_in_bool(plan, rt, ctx, world, self_id, other, node, 1),
        ),
        BgNodeKind::MakeVec3 => BgValue::Vec3([f32_in(0, rt), f32_in(1, rt), f32_in(2, rt)]),
        BgNodeKind::BreakVec3 => {
            let [x, y, z] = vec3_in(0, rt);
            BgValue::F32(match port {
                0 => x,
                1 => y,
                _ => z,
            })
        }
        BgNodeKind::Vec3Add => {
            let (a, b) = (vec3_in(0, rt), vec3_in(1, rt));
            BgValue::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]])
        }
        BgNodeKind::Vec3Sub => {
            let (a, b) = (vec3_in(0, rt), vec3_in(1, rt));
            BgValue::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]])
        }
        BgNodeKind::Vec3Scale => {
            let (a, s) = (vec3_in(0, rt), f32_in(1, rt));
            BgValue::Vec3([a[0] * s, a[1] * s, a[2] * s])
        }
        BgNodeKind::NormalizeVec3 => {
            let v = glam::Vec3::from_array(vec3_in(0, rt));
            BgValue::Vec3(v.normalize_or_zero().to_array())
        }
        BgNodeKind::Sin => BgValue::F32(f32_in(0, rt).sin()),
        BgNodeKind::Cos => BgValue::F32(f32_in(0, rt).cos()),
        BgNodeKind::Abs => BgValue::F32(f32_in(0, rt).abs()),
        BgNodeKind::Clamp => {
            let (a, min, max) = (f32_in(0, rt), f32_in(1, rt), f32_in(2, rt));
            BgValue::F32(a.clamp(min, max))
        }
        // События/поток/действия — не data-источники (типизация это уже
        // отсекла на рёбрах; сюда попадает только битый файл мимо compile).
        _ => return None,
    };
    if ctx.trace {
        rt.trace.pin_values.insert((node, false, port as u8), value);
    }
    Some(value)
}

/// Значение data-ВХОДА: ребро → вычисление источника, иначе дефолт порта.
fn eval_in(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> BgValue {
    let value = plan
        .incoming_data
        .get(&(node, port))
        .and_then(|e| eval_out(plan, rt, ctx, world, self_id, other, e.from_node, e.from_port))
        .or_else(|| {
            plan.graph
                .nodes
                .iter()
                .find(|n| n.id == node)
                .and_then(|n| n.kind.inputs().get(port as usize))
                .and_then(|p| p.default)
        })
        .unwrap_or(BgValue::F32(0.0));
    if ctx.trace {
        rt.trace.pin_values.insert((node, true, port as u8), value);
    }
    value
}

fn eval_in_f32(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> f32 {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::F32(v) => v,
        _ => 0.0,
    }
}

fn eval_in_bool(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> bool {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::Bool(v) => v,
        _ => false,
    }
}

fn eval_in_vec3(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> [f32; 3] {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::Vec3(v) => v,
        _ => [0.0; 3],
    }
}

fn eval_in_entity(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> u64 {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::Entity(v) => v,
        _ => 0,
    }
}

/// Чтение .geb с диска: uid из .meta (создаёт при необходимости) + граф.
/// Общая точка для загрузчика мира и from_scene (конструктор без self).
pub fn load_asset(path: &str) -> Result<(u64, BehaviorGraph), String> {
    let resolved = crate::gltf::resolve_asset_path(path);
    let uid = crate::asset_ids::ensure_uid(&resolved, crate::asset_ids::MetaKind::BehaviorGraph)
        .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
    let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
    let graph = BehaviorGraph::from_geb_str(&text).map_err(|e| format!("{path}: {e}"))?;
    Ok((uid, graph))
}

// ─── Тесты ───────────────────────────────────────────────────────────────


#[cfg(test)]
mod tests;
