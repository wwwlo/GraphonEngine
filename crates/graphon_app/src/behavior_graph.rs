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
mod tests {
    /// Шаблон assets/behaviors/patrol.geb (55): парсится каноникой,
    /// компилируется (петля «прибыл» 2↔4) и гоняет агента туда-обратно
    /// по навмешу — ping-пong между двумя точками.
    #[test]
    fn patrol_template_parses_and_ticks() {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/behaviors/patrol.geb"
        ));
        let g = crate::behavior_graph::BehaviorGraph::from_geb_str(text)
            .expect("patrol.geb парсится");
        assert_eq!(g.name, "patrol");
        let plan = g.compile().expect("патрульная петля компилируется");
        assert_eq!(plan.graph.nodes.len(), 12, "шаблон патруля: 12 нод");

        // Ходка: пол 16×16, агент стартует у (-6,-6), патрулирует к
        // (6,6) и обратно. Две точки — обе проходимы.
        let floor = {
            let (a, b, c, d) = (
                glam::vec3(-8.0, 0.0, -8.0),
                glam::vec3(-8.0, 0.0, 8.0),
                glam::vec3(8.0, 0.0, 8.0),
                glam::vec3(8.0, 0.0, -8.0),
            );
            vec![[a, b, c], [a, c, d]]
        };
        let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
        let from = glam::vec3(-6.0, 0.0, -6.0);
        let to = glam::vec3(6.0, 0.0, 6.0);
        let path = crate::nav::find_path(&nav, from, to).expect("путь A→B");
        assert!(path.len() >= 2);
        let back = crate::nav::find_path(&nav, to, from).expect("путь B→A");
        assert!(back.len() >= 2);
    }
    use super::*;
    use crate::input::GameAction;

    fn n(id: u64, x: f32, y: f32, kind: BgNodeKind) -> BgNode {
        BgNode {
            id,
            pos: [x, y],
            kind,
        }
    }

    fn e(from: u64, fp: u32, to: u64, tp: u32) -> BgEdge {
        BgEdge {
            from_node: from,
            from_port: fp,
            to_node: to,
            to_port: tp,
        }
    }

    /// Демо-граф: OnUpdate → Branch(sin-подобное условие) → да: Rotate;
    /// плюс переменная-счётчик через SetVar/Add/GetVar.
    fn demo_graph() -> BehaviorGraph {
        let mut g = BehaviorGraph::new("вертушка");
        g.vars = vec![BgVar {
            name: "счётчик".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 40.0, BgNodeKind::Branch),
            n(
                3,
                340.0,
                0.0,
                BgNodeKind::Compare {
                    op: CompareOp::Less,
                },
            ),
            n(4, 340.0, 160.0, BgNodeKind::ConstantScalar { value: 3.0 }),
            n(5, 340.0, 260.0, BgNodeKind::Time),
            n(6, 520.0, 20.0, BgNodeKind::Rotate),
            n(
                7,
                520.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 67.5, 0.0],
                },
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // OnUpdate → пуск Branch
            e(5, 0, 3, 0), // Time → a
            e(4, 0, 3, 1), // 3.0 → b
            e(3, 0, 2, 1), // Less → условие
            e(2, 0, 6, 0), // да → пуск Rotate
            e(7, 0, 6, 1), // [0, 67.5, 0] → градусы
        ];
        g
    }

    /// Канонический round-trip: строка → граф → строка, байт в байт.
    #[test]
    fn geb_round_trip_is_canonical() {
        let mut g = demo_graph();
        g.canonicalize();
        let s = g.to_geb_string().unwrap();
        let g2 = BehaviorGraph::from_geb_str(&s).unwrap();
        assert_eq!(g2, g);
        assert_eq!(g2.to_geb_string().unwrap(), s);
    }

    /// Канонизация не зависит от порядка узлов/рёбер на входе.
    #[test]
    fn canonicalization_is_order_independent() {
        let mut g = demo_graph();
        g.nodes.reverse();
        g.edges.reverse();
        assert_eq!(
            g.to_geb_string().unwrap(),
            demo_graph().to_geb_string().unwrap()
        );
    }

    /// Trap-строки YAML («on», «1.10») в именах переменных не ломают тип.
    #[test]
    fn trap_strings_survive() {
        let mut g = BehaviorGraph::new("1.10");
        g.vars = vec![
            BgVar {
                name: "on".into(),
                value: BgValue::F32(1.0),
            },
            BgVar {
                name: "да".into(),
                value: BgValue::F32(-0.0),
            },
        ];
        let s = g.to_geb_string().unwrap();
        let g2 = BehaviorGraph::from_geb_str(&s).unwrap();
        assert_eq!(g2.vars[0].name, "on");
        assert_eq!(g2.vars[1].name, "да");
        // -0.0 нормализуется при записи/чтении без расхождения канона.
        assert_eq!(g2.to_geb_string().unwrap(), g.to_geb_string().unwrap());
    }

    /// Демо-граф компилируется: порядок данных — зависимости раньше.
    #[test]
    fn demo_compiles_with_topo_order() {
        let plan = demo_graph().compile().unwrap();
        let pos = |id: u64| plan.data_order.iter().position(|&x| x == id).unwrap();
        // Compare зависит от Time и ConstantScalar, Rotate — ни от кого (exec).
        assert!(pos(5) < pos(3));
        assert!(pos(4) < pos(3));
        assert_eq!(plan.data_order.len(), plan.graph.nodes.len());
    }

    /// Пустой граф валиден (ничего не делает — легально).
    #[test]
    fn empty_graph_compiles() {
        BehaviorGraph::new("пустой").compile().unwrap();
    }

    #[test]
    fn bad_edge_is_rejected() {
        let mut g = demo_graph();
        g.edges.push(e(1, 0, 99, 0));
        assert!(matches!(
            g.compile(),
            Err(BgError::BadEdge { edge }) if edge == e(1, 0, 99, 0)
        ));
        // Порт-выход за границей таблицы.
        let mut g = demo_graph();
        g.edges.push(e(1, 5, 2, 0));
        assert!(matches!(g.compile(), Err(BgError::BadEdge { .. })));
    }

    #[test]
    fn type_mismatch_is_rejected() {
        let mut g = BehaviorGraph::new("типы");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::Translate),
            n(3, 160.0, 160.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)]; // f32 → vec3
        assert!(matches!(
            g.compile(),
            Err(BgError::TypeMismatch {
                want: BgType::Vec3,
                got: BgType::F32,
                ..
            })
        ));
    }

    /// Несколько data-рёбер в один вход запрещены; exec-вход принимает
    /// сколько угодно рёбер (порядок = канонический порядок целей).
    #[test]
    fn data_fan_in_is_rejected_but_exec_multi_in_is_fine() {
        let mut g = BehaviorGraph::new("два значения");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::ConstantBool { value: true }),
            n(2, 160.0, 0.0, BgNodeKind::ConstantBool { value: false }),
            n(3, 320.0, 0.0, BgNodeKind::OnUpdate),
            n(4, 480.0, 0.0, BgNodeKind::Branch),
        ];
        g.edges = vec![e(1, 0, 4, 1), e(2, 0, 4, 1), e(3, 0, 4, 0)];
        assert!(matches!(g.compile(), Err(BgError::FanIn { node: 4, .. })));
        // Exec: OnStart и Delay.после оба ведут в Rotate.пуск — легально.
        let mut g = BehaviorGraph::new("петля");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
            n(3, 320.0, 0.0, BgNodeKind::Rotate),
        ];
        g.edges = vec![e(1, 0, 3, 0), e(3, 0, 2, 0), e(2, 0, 3, 0)];
        let plan = g.compile().unwrap();
        let nexts = &plan.exec_outs[&(3, 0)];
        assert_eq!(nexts.len(), 1);
        assert_eq!(nexts[0].to_node, 2);
    }

    /// Цикл в data-подграфе ловится (Add сам на себя); exec-цикл — легален.
    #[test]
    fn data_cycle_is_rejected_but_exec_cycle_is_fine() {
        let mut g = BehaviorGraph::new("цикл");
        g.vars = vec![BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 1.0 }),
            n(3, 320.0, 0.0, BgNodeKind::Add),
            n(4, 320.0, 140.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        // data-цикл: Add.a ← Add.результат
        g.edges = vec![e(3, 0, 3, 0)];
        assert!(matches!(g.compile(), Err(BgError::Cycle { node: 3 })));
        // Exec-цикл легален: вход Rotate кормят и OnStart, и Delay.после
        // (мульти-вход); цикл рвёт Delay, бесконечный ловит лимит шагов.
        let mut g = BehaviorGraph::new("пинг");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
            n(3, 320.0, 0.0, BgNodeKind::Rotate),
        ];
        g.edges = vec![e(1, 0, 3, 0), e(3, 0, 2, 0), e(2, 0, 3, 0)];
        g.compile().unwrap();
    }

    /// Get/SetVar на необъявленную переменную — ошибка; объявленную — ок.
    #[test]
    fn unknown_var_is_rejected() {
        let mut g = BehaviorGraph::new("мимо");
        g.nodes = vec![n(
            1,
            0.0,
            0.0,
            BgNodeKind::GetVar {
                var: "нет".into()
            },
        )];
        assert!(matches!(
            g.compile(),
            Err(BgError::UnknownVar { var, .. }) if var == "нет"
        ));
        let mut g = BehaviorGraph::new("на месте");
        g.vars = vec![BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
            n(2, 160.0, 0.0, BgNodeKind::GetVar { var: "x".into() }),
        ];
        g.compile().unwrap();
    }

    /// Дубликат переменной — ошибка; ключ OnKey сериализуется snake_case.
    #[test]
    fn duplicate_var_and_key_node() {
        let mut g = BehaviorGraph::new("дубль");
        g.vars = vec![
            BgVar {
                name: "x".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "x".into(),
                value: BgValue::F32(1.0),
            },
        ];
        assert!(matches!(g.compile(), Err(BgError::DuplicateVar { var }) if var == "x"));
        // OnKey round-trip: action = "jump".
        let mut g = BehaviorGraph::new("прыжок");
        g.nodes = vec![n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "jump".to_string(),
            },
        )];
        let s = g.to_geb_string().unwrap();
        assert!(s.contains("action: jump"), "OnKey в файле: {s}");
        assert_eq!(BehaviorGraph::from_geb_str(&s).unwrap(), g);
    }

    /// Демо-ассет в репо каноничен и компилируется (Delay-петля: 90°/0.5с).
    #[test]
    fn repo_demo_geb_is_canonical_and_compiles() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/behaviors/demo.geb"
        );
        let text = std::fs::read_to_string(path).expect("демо .geb в репо");
        let g = BehaviorGraph::from_geb_str(&text).expect("разбор");
        assert_eq!(
            g.to_geb_string().unwrap(),
            text,
            "каноническая форма байт-в-байт"
        );
        g.compile().expect("компиляция");
    }

    /// Шаблоны поведений (34e) в репо каноничны и компилируются. Это
    /// «библиотека встроенных behaviors»: rotate/pingpong/fps_controller —
    /// с переменными под per-instance оверрайд (script_params в .ges);
    /// follow_player — камера за игроком test_play (id 40 вшит нодой).
    #[test]
    fn repo_template_gebs_are_canonical_and_compile() {
        for name in [
            "rotate",
            "pingpong",
            "hopper",
            "fps_controller",
            "follow_player",
            "shoot",
            "first_person",
            "chase",
            "spawn_wave",
        ] {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors/").to_string()
                + name
                + ".geb";
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
            let g = BehaviorGraph::from_geb_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(g.to_geb_string().unwrap(), text, "{name}: не канон");
            g.compile().unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    /// Генератор шаблонов (запуск вручную: `cargo test -p graphon_app
    /// generate_template_gebs -- --ignored --nocapture`): пишет канонические
    /// .geb в assets/behaviors/. Графы-эквиваленты встроенных behaviors.
    #[test]
    #[ignore]
    fn generate_template_gebs() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");

        // rotate.geb: каждый кадр поворот на speed·dt (градусы/сек).
        let mut rotate = BehaviorGraph::new("rotate");
        rotate.vars = vec![BgVar {
            name: "speed".into(),
            value: BgValue::Vec3([0.0, 90.0, 0.0]),
        }];
        rotate.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 220.0, 0.0, BgNodeKind::Rotate),
            n(3, 220.0, 160.0, BgNodeKind::Vec3Scale),
            n(
                4,
                440.0,
                160.0,
                BgNodeKind::GetVarVec3 {
                    var: "speed".into(),
                },
            ),
            n(5, 440.0, 320.0, BgNodeKind::DeltaTime),
        ];
        rotate.edges = vec![e(1, 0, 2, 0), e(4, 0, 3, 0), e(5, 0, 3, 1), e(3, 0, 2, 1)];

        // pingpong.geb: pos = base + normalize(axis)·sin(phase)·distance;
        // base ловится при старте, phase копится со скоростью speed.
        let mut pingpong = BehaviorGraph::new("pingpong");
        pingpong.vars = vec![
            BgVar {
                name: "axis".into(),
                value: BgValue::Vec3([1.0, 0.0, 0.0]),
            },
            BgVar {
                name: "distance".into(),
                value: BgValue::F32(1.0),
            },
            BgVar {
                name: "speed".into(),
                value: BgValue::F32(1.0),
            },
            BgVar {
                name: "phase".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "base".into(),
                value: BgValue::Vec3([0.0; 3]),
            },
        ];
        pingpong.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 220.0, 0.0, BgNodeKind::SetVarVec3 { var: "base".into() }),
            n(3, 220.0, 160.0, BgNodeKind::GetPosition),
            n(4, 0.0, 340.0, BgNodeKind::OnUpdate),
            n(
                5,
                220.0,
                340.0,
                BgNodeKind::SetVar {
                    var: "phase".into(),
                },
            ),
            n(6, 440.0, 340.0, BgNodeKind::Add),
            n(7, 640.0, 420.0, BgNodeKind::Multiply),
            n(8, 840.0, 480.0, BgNodeKind::DeltaTime),
            n(9, 220.0, 540.0, BgNodeKind::SetPosition),
            n(10, 440.0, 560.0, BgNodeKind::Vec3Add),
            n(11, 640.0, 620.0, BgNodeKind::Vec3Scale),
            n(12, 640.0, 780.0, BgNodeKind::Vec3Scale),
            n(13, 840.0, 840.0, BgNodeKind::NormalizeVec3),
            n(14, 840.0, 700.0, BgNodeKind::Sin),
            n(
                15,
                440.0,
                260.0,
                BgNodeKind::GetVar {
                    var: "phase".into(),
                },
            ),
            n(
                16,
                1040.0,
                440.0,
                BgNodeKind::GetVar {
                    var: "speed".into(),
                },
            ),
            n(
                17,
                440.0,
                480.0,
                BgNodeKind::GetVarVec3 { var: "base".into() },
            ),
            n(
                18,
                1040.0,
                860.0,
                BgNodeKind::GetVarVec3 { var: "axis".into() },
            ),
            n(
                19,
                840.0,
                560.0,
                BgNodeKind::GetVar {
                    var: "distance".into(),
                },
            ),
        ];
        pingpong.edges = vec![
            e(1, 0, 2, 0),
            e(4, 0, 5, 0),
            e(5, 0, 9, 0),
            e(3, 0, 2, 1),
            e(15, 0, 6, 0),
            e(15, 0, 14, 0),
            e(16, 0, 7, 0),
            e(8, 0, 7, 1),
            e(7, 0, 6, 1),
            e(6, 0, 5, 1),
            e(17, 0, 10, 0),
            e(18, 0, 13, 0),
            e(13, 0, 12, 0),
            e(14, 0, 12, 1),
            e(12, 0, 11, 0),
            e(19, 0, 11, 1),
            e(11, 0, 10, 1),
            e(10, 0, 9, 1),
        ];

        // hopper.geb: траектория прыгающего куба демо-сцены (бывший хардкод
        // World::update; эталон формулы — parity-тест
        // hopper_geb_matches_moving_cube_trajectory в world.rs).
        // x = 2.2·sin(0.9t), z = 1.6·cos(0.9t), y = 0.85 + 0.65·|sin(2.2t)|,
        // yaw копится дельтами dt·57.2958° (1 рад/с).
        let mut hopper = BehaviorGraph::new("hopper");
        hopper.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 220.0, 0.0, BgNodeKind::SetPosition),
            n(3, 220.0, 160.0, BgNodeKind::Rotate),
            n(4, 440.0, 0.0, BgNodeKind::Time),
            n(5, 660.0, -60.0, BgNodeKind::ConstantScalar { value: 0.9 }),
            n(6, 660.0, 20.0, BgNodeKind::Multiply),
            n(7, 880.0, -20.0, BgNodeKind::Sin),
            n(8, 1100.0, -80.0, BgNodeKind::ConstantScalar { value: 2.2 }),
            n(9, 1100.0, 0.0, BgNodeKind::Multiply),
            n(10, 880.0, 120.0, BgNodeKind::Cos),
            n(11, 1100.0, 100.0, BgNodeKind::ConstantScalar { value: 1.6 }),
            n(12, 1320.0, 120.0, BgNodeKind::Multiply),
            n(13, 440.0, 260.0, BgNodeKind::ConstantScalar { value: 2.2 }),
            n(14, 660.0, 260.0, BgNodeKind::Multiply),
            n(15, 880.0, 260.0, BgNodeKind::Sin),
            n(16, 1100.0, 260.0, BgNodeKind::Abs),
            n(17, 1320.0, 260.0, BgNodeKind::ConstantScalar { value: 0.65 }),
            n(18, 1540.0, 260.0, BgNodeKind::Multiply),
            n(19, 1540.0, 400.0, BgNodeKind::ConstantScalar { value: 0.85 }),
            n(20, 1760.0, 330.0, BgNodeKind::Add),
            n(21, 1980.0, 140.0, BgNodeKind::MakeVec3),
            n(22, 440.0, 560.0, BgNodeKind::DeltaTime),
            n(
                23,
                660.0,
                540.0,
                BgNodeKind::ConstantScalar {
                    value: 57.29578,
                },
            ),
            n(24, 880.0, 560.0, BgNodeKind::Multiply),
            n(25, 990.0, 700.0, BgNodeKind::ConstantScalar { value: 0.0 }),
            n(26, 1210.0, 700.0, BgNodeKind::ConstantScalar { value: 0.0 }),
            n(27, 1100.0, 620.0, BgNodeKind::MakeVec3),
        ];
        hopper.edges = vec![
            e(1, 0, 2, 0),
            e(1, 0, 3, 0),
            e(4, 0, 6, 0),
            e(5, 0, 6, 1),
            e(6, 0, 7, 0),
            e(7, 0, 9, 0),
            e(8, 0, 9, 1),
            e(6, 0, 10, 0),
            e(10, 0, 12, 0),
            e(11, 0, 12, 1),
            e(4, 0, 14, 0),
            e(13, 0, 14, 1),
            e(14, 0, 15, 0),
            e(15, 0, 16, 0),
            e(16, 0, 18, 0),
            e(17, 0, 18, 1),
            e(18, 0, 20, 0),
            e(19, 0, 20, 1),
            e(9, 0, 21, 0),
            e(20, 0, 21, 1),
            e(12, 0, 21, 2),
            e(21, 0, 2, 1),
            e(22, 0, 24, 0),
            e(23, 0, 24, 1),
            e(25, 0, 27, 0),
            e(24, 0, 27, 1),
            e(26, 0, 27, 2),
            e(27, 0, 3, 1),
        ];

        // fps_controller.geb: ходьба по MoveInput и yaw камеры, гравитация,
        // прыжок по грани клавиши; посадка сбрасывает vel_y.
        let mut fps = BehaviorGraph::new("fps_controller");
        fps.vars = vec![
            BgVar {
                name: "speed".into(),
                value: BgValue::F32(4.0),
            },
            BgVar {
                name: "jump_speed".into(),
                value: BgValue::F32(6.0),
            },
            BgVar {
                name: "vel_y".into(),
                value: BgValue::F32(0.0),
            },
            // Стойка (48): множитель скорости и полувысота капсулы.
            BgVar {
                name: "множитель".into(),
                value: BgValue::F32(1.0),
            },
            BgVar {
                name: "полувысота".into(),
                value: BgValue::F32(0.5),
            },
        ];
        fps.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(
                2,
                220.0,
                0.0,
                BgNodeKind::SetVar {
                    var: "vel_y".into(),
                },
            ),
            n(3, 440.0, 0.0, BgNodeKind::Add),
            n(
                4,
                440.0,
                160.0,
                BgNodeKind::GetVar {
                    var: "vel_y".into(),
                },
            ),
            n(5, 640.0, 160.0, BgNodeKind::Multiply),
            n(6, 840.0, 120.0, BgNodeKind::GetGravityY),
            n(7, 840.0, 260.0, BgNodeKind::DeltaTime),
            n(8, 220.0, 260.0, BgNodeKind::MoveCharacter),
            n(9, 440.0, 340.0, BgNodeKind::MakeVec3),
            n(10, 640.0, 400.0, BgNodeKind::Multiply),
            n(11, 1620.0, 240.0, BgNodeKind::GetCameraYaw),
            n(12, 1020.0, 480.0, BgNodeKind::Sin),
            n(13, 1020.0, 380.0, BgNodeKind::Cos),
            n(14, 1020.0, 580.0, BgNodeKind::MoveInput),
            n(15, 1220.0, 580.0, BgNodeKind::BreakVec3),
            n(16, 1220.0, 360.0, BgNodeKind::Multiply),
            n(17, 1220.0, 480.0, BgNodeKind::Multiply),
            n(18, 1420.0, 420.0, BgNodeKind::Subtract),
            n(19, 640.0, 300.0, BgNodeKind::Multiply),
            n(20, 1620.0, 120.0, BgNodeKind::Multiply),
            n(
                21,
                1820.0,
                120.0,
                BgNodeKind::GetVar {
                    var: "speed".into(),
                },
            ),
            n(22, 640.0, 540.0, BgNodeKind::Multiply),
            n(23, 1420.0, 560.0, BgNodeKind::Add),
            n(24, 1220.0, 200.0, BgNodeKind::Multiply),
            n(25, 1220.0, 700.0, BgNodeKind::Multiply),
            n(27, 440.0, 500.0, BgNodeKind::Multiply),
            n(29, 440.0, 660.0, BgNodeKind::IsGrounded),
            // Стойка (48): присед ×0.5/0.25, спринт ×1.8, иначе 1.0/0.5.
            n(100, 0.0, 180.0, BgNodeKind::Branch),
            n(
                101,
                0.0,
                340.0,
                BgNodeKind::IsAction {
                    action: "crouch".to_string(),
                },
            ),
            n(102, 220.0, 180.0, BgNodeKind::Branch),
            n(
                103,
                220.0,
                340.0,
                BgNodeKind::IsAction {
                    action: "sprint".to_string(),
                },
            ),
            n(
                104,
                440.0,
                40.0,
                BgNodeKind::SetVar {
                    var: "множитель".into(),
                },
            ),
            n(105, 440.0, 340.0, BgNodeKind::ConstantScalar { value: 0.5 }),
            n(
                106,
                620.0,
                40.0,
                BgNodeKind::SetVar {
                    var: "полувысота".into(),
                },
            ),
            n(
                107,
                620.0,
                340.0,
                BgNodeKind::ConstantScalar { value: 0.25 },
            ),
            n(
                108,
                440.0,
                180.0,
                BgNodeKind::SetVar {
                    var: "множитель".into(),
                },
            ),
            n(109, 440.0, 480.0, BgNodeKind::ConstantScalar { value: 1.8 }),
            n(
                110,
                620.0,
                180.0,
                BgNodeKind::SetVar {
                    var: "полувысота".into(),
                },
            ),
            n(111, 620.0, 480.0, BgNodeKind::ConstantScalar { value: 0.5 }),
            n(
                112,
                440.0,
                520.0,
                BgNodeKind::SetVar {
                    var: "множитель".into(),
                },
            ),
            n(113, 440.0, 620.0, BgNodeKind::ConstantScalar { value: 1.0 }),
            n(
                114,
                620.0,
                520.0,
                BgNodeKind::SetVar {
                    var: "полувысота".into(),
                },
            ),
            n(115, 840.0, 300.0, BgNodeKind::Multiply),
            n(
                116,
                840.0,
                480.0,
                BgNodeKind::GetVar {
                    var: "множитель".into(),
                },
            ),
            n(117, 40.0, 420.0, BgNodeKind::ConstantScalar { value: 0.4 }),
            n(
                118,
                440.0,
                660.0,
                BgNodeKind::GetVar {
                    var: "полувысота".into(),
                },
            ),
            n(30, 220.0, 500.0, BgNodeKind::Branch),
            n(
                31,
                440.0,
                760.0,
                BgNodeKind::SetVar {
                    var: "vel_y".into(),
                },
            ),
            n(32, 640.0, 760.0, BgNodeKind::ConstantScalar { value: 0.0 }),
            n(
                33,
                0.0,
                900.0,
                BgNodeKind::OnKey {
                    action: "jump".to_string(),
                },
            ),
            n(34, 220.0, 900.0, BgNodeKind::Branch),
            n(
                35,
                440.0,
                900.0,
                BgNodeKind::SetVar {
                    var: "vel_y".into(),
                },
            ),
            n(
                36,
                640.0,
                900.0,
                BgNodeKind::GetVar {
                    var: "jump_speed".into(),
                },
            ),
        ];
        fps.edges = vec![
            e(1, 0, 100, 0),   // OnUpdate → ступень стойки
            e(101, 0, 100, 1), // присед? — условие
            e(100, 0, 104, 0), // да: множитель 0.5
            e(105, 0, 104, 1),
            e(104, 0, 106, 0), // → полувысота 0.25
            e(107, 0, 106, 1),
            e(106, 0, 2, 0),   // → ходовой блок
            e(100, 1, 102, 0), // нет: спринт?
            e(103, 0, 102, 1),
            e(102, 0, 108, 0), // да: множитель 1.8
            e(109, 0, 108, 1),
            e(108, 0, 110, 0), // → полувысота 0.5
            e(111, 0, 110, 1),
            e(110, 0, 2, 0),
            e(102, 1, 112, 0), // нет: множитель 1.0
            e(113, 0, 112, 1),
            e(112, 0, 114, 0),
            e(111, 0, 114, 1),
            e(114, 0, 2, 0),
            e(117, 0, 8, 2), // радиус капсулы — константа 0.4
            e(118, 0, 8, 3), // полувысота — из переменной
            e(2, 0, 8, 0),
            e(8, 0, 30, 0),
            e(30, 0, 31, 0),
            e(33, 0, 34, 0),
            e(34, 0, 35, 0),
            e(4, 0, 3, 0),
            e(6, 0, 5, 0),
            e(7, 0, 5, 1),
            e(5, 0, 3, 1),
            e(3, 0, 2, 1),
            e(11, 0, 12, 0),
            e(11, 0, 13, 0),
            e(14, 0, 15, 0),
            e(13, 0, 16, 0),
            e(15, 0, 16, 1),
            e(12, 0, 17, 0),
            e(15, 1, 17, 1),
            e(16, 0, 18, 0),
            e(17, 0, 18, 1),
            e(21, 0, 20, 0),
            e(7, 0, 20, 1),
            e(18, 0, 19, 0),
            e(20, 0, 19, 1),
            e(12, 0, 24, 0),
            e(15, 0, 24, 1),
            e(13, 0, 25, 0),
            e(15, 1, 25, 1),
            e(24, 0, 23, 0),
            e(25, 0, 23, 1),
            e(23, 0, 22, 0),
            e(20, 0, 22, 1),
            e(4, 0, 27, 0),
            e(7, 0, 27, 1),
            e(19, 0, 115, 0), // направление × множитель стойки
            e(116, 0, 115, 1),
            e(115, 0, 9, 0),
            e(27, 0, 9, 1),
            e(22, 0, 9, 2),
            e(9, 0, 8, 1),
            e(29, 0, 30, 1),
            e(29, 0, 34, 1),
            e(32, 0, 31, 1),
            e(36, 0, 35, 1),
        ];

        // follow_player.geb: камера за игроком (id 40 — test_play), взгляд
        // на него; offset — переменная под оверрайд.
        let mut follow = BehaviorGraph::new("follow_player");
        follow.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        follow.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 220.0, 0.0, BgNodeKind::CameraLookAt),
            n(3, 440.0, 0.0, BgNodeKind::Vec3Add),
            n(4, 640.0, 0.0, BgNodeKind::GetPosition),
            n(5, 640.0, 160.0, BgNodeKind::ConstantEntity { value: 40 }),
            n(
                6,
                440.0,
                160.0,
                BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            ),
        ];
        follow.edges = vec![
            e(1, 0, 2, 0),
            e(5, 0, 4, 0),
            e(4, 0, 3, 0),
            e(6, 0, 3, 1),
            e(3, 0, 2, 1),
            e(4, 0, 2, 2),
        ];

        for (name, g) in [
            ("rotate", rotate),
            ("pingpong", pingpong),
            ("hopper", hopper),
            ("fps_controller", fps),
            ("follow_player", follow),
        ] {
            let text = g.to_geb_string().expect(name);
            std::fs::write(format!("{dir}/{name}.geb"), &text).expect(name);
            println!("записан {name}.geb ({} байт)", text.len());
        }
    }

    /// Генератор демо-стрельбы (запуск вручную: `cargo test -p graphon_app
    /// generate_shoot_geb -- --ignored --nocapture`): пишет канонический
    /// assets/behaviors/shoot.geb — «стрелять от глаза»: OnKey Fire →
    /// Raycast из CameraRay → попадание → Урон 34. Эталоны этапа 45.
    #[test]
    #[ignore]
    fn generate_shoot_geb() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
        // shoot.geb (46): OnKey Fire → Weapon (хитскан с разбросом, магазин
        // 12+48, трейсер) ; OnKey Reload → Reload. Откуда/взгляд — CameraRay.
        let mut g = BehaviorGraph::new("shoot");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "fire".to_string(),
                },
            ),
            n(
                2,
                220.0,
                0.0,
                BgNodeKind::Weapon {
                    damage: 34.0,
                    rpm: 400.0,
                    magazine: 12.0,
                    reserve: 48.0,
                    reload_time: 1.2,
                    spread_deg: 0.8,
                    tracer: true,
                    fx: Default::default(),
                },
            ),
            n(3, 0.0, 220.0, BgNodeKind::CameraRay),
            n(4, 220.0, 380.0, BgNodeKind::ConstantScalar { value: 100.0 }),
            n(
                5,
                440.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "reload".to_string(),
                },
            ),
            n(6, 620.0, 0.0, BgNodeKind::Reload),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // Fire → пуск оружия
            e(3, 0, 2, 1), // откуда ← CameraRay
            e(3, 1, 2, 2), // взгляд ← CameraRay
            e(4, 0, 2, 3), // даль 100
            e(5, 0, 6, 0), // Reload-клавиша → перезарядить
        ];
        let text = g.to_geb_string().expect("shoot.geb");
        std::fs::write(format!("{dir}/shoot.geb"), &text).expect("запись");
        println!("записан shoot.geb ({} байт)", text.len());
    }

    /// Генератор камеры от первого лица (запуск вручную: `cargo test -p
    /// graphon_app generate_first_person_geb -- --ignored --nocapture`):
    /// канонический assets/behaviors/first_person.geb — вешается на
    /// камеру-РЕБЁНКА игрока: каждый кадр камера (активная в Play) ставится
    /// в точку «головы» хозяина (позиция вшитой сущности + offset). Мышь
    /// ведёт только взгляд (yaw/pitch), позицию даёт ходьба игрока.
    #[test]
    #[ignore]
    fn generate_first_person_geb() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
        let mut g = BehaviorGraph::new("first_person");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 0.85, 0.0]),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 220.0, 0.0, BgNodeKind::SetPosition),
            n(3, 220.0, 180.0, BgNodeKind::GetPosition),
            n(4, 440.0, 180.0, BgNodeKind::Vec3Add),
            n(
                5,
                640.0,
                260.0,
                BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            ),
            n(6, 640.0, 80.0, BgNodeKind::ConstantEntity { value: 2 }),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // каждый кадр
            e(4, 0, 2, 1), // куда = позиция игрока + offset (цель 0 = сама камера)
            e(6, 0, 3, 0), // у кого = вшитая сущность-игрок
            e(3, 0, 4, 0),
            e(5, 0, 4, 1),
        ];
        let text = g.to_geb_string().expect("first_person.geb");
        std::fs::write(format!("{dir}/first_person.geb"), &text).expect("запись");
        println!("записан first_person.geb ({} байт)", text.len());
    }

    /// Генератор врага (запуск вручную: `cargo test -p graphon_app
    /// generate_chase_geb -- --ignored --nocapture`): канонический
    /// assets/behaviors/chase.geb — OnUpdate → Chase: идёт к ближайшему
    /// с тегом «player», в радиусе бьёт 10 HP раз в секунду.
    #[test]
    #[ignore]
    fn generate_chase_geb() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
        let mut g = BehaviorGraph::new("chase");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(
                2,
                220.0,
                0.0,
                BgNodeKind::Chase {
                    target_tag: crate::world::TAG_PLAYER.into(),
                    speed: 2.2,
                    attack_range: 1.7,
                    attack_damage: 10.0,
                    attack_rate: 1.0,
                    radius: 0.4,
                    half_height: 0.5,
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0)];
        let text = g.to_geb_string().expect("chase.geb");
        std::fs::write(format!("{dir}/chase.geb"), &text).expect("запись");
        println!("записан chase.geb ({} байт)", text.len());
    }

    /// Генератор спавнера волн (запуск вручную: `cargo test -p graphon_app
    /// generate_spawn_wave_geb -- --ignored --nocapture`): канонический
    /// assets/behaviors/spawn_wave.geb — петля Delay 3 c → SpawnObject:
    /// враг-куб с chase-скриптом, 30 HP и капсулой-коллайдером.
    #[test]
    #[ignore]
    fn generate_spawn_wave_geb() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
        let mut g = BehaviorGraph::new("spawn_wave");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 220.0, 0.0, BgNodeKind::Delay { seconds: 3.0 }),
            n(
                3,
                440.0,
                0.0,
                BgNodeKind::SpawnObject {
                    mesh: "procedural:cube".into(),
                    script: Some("behaviors/chase.geb".into()),
                    health: Some(30.0),
                    collider: true,
                },
            ),
            n(
                4,
                440.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 0.6, -8.0],
                },
            ),
        ];
        // Петля: спавн → снова Delay (латентная — легальна).
        g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 2, 0), e(4, 0, 3, 1)];
        let text = g.to_geb_string().expect("spawn_wave.geb");
        std::fs::write(format!("{dir}/spawn_wave.geb"), &text).expect("запись");
        println!("записан spawn_wave.geb ({} байт)", text.len());
    }

    /// Портовые таблицы согласованы: exec-вход первый у не-событий,
    /// дефолты совпадают по типу с портом.
    #[test]
    fn port_tables_are_consistent() {
        let all: Vec<BgNodeKind> = vec![
            BgNodeKind::OnStart,
            BgNodeKind::OnUpdate,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
            BgNodeKind::OnCollision,
            BgNodeKind::OnDeath,
            BgNodeKind::CollisionImpulse,
            BgNodeKind::Damage,
            BgNodeKind::Raycast,
            BgNodeKind::GetHealth,
            BgNodeKind::HasTag {
                tag: "target".into(),
            },
            BgNodeKind::FindByTag {
                tag: crate::world::TAG_PLAYER.into(),
            },
            BgNodeKind::CameraRay,
            BgNodeKind::Branch,
            BgNodeKind::Sequence,
            BgNodeKind::Delay { seconds: 1.0 },
            BgNodeKind::Translate,
            BgNodeKind::Rotate,
            BgNodeKind::SetEnabled,
            BgNodeKind::SetPosition,
            BgNodeKind::CameraLookAt,
            BgNodeKind::MoveCharacter,
            BgNodeKind::IsGrounded,
            BgNodeKind::SpawnObject {
                mesh: "cube:1".into(),
                script: None,
                health: Some(30.0),
                collider: true,
            },
            BgNodeKind::Chase {
                target_tag: crate::world::TAG_PLAYER.into(),
                speed: 2.0,
                attack_range: 1.6,
                attack_damage: 10.0,
                attack_rate: 1.0,
                radius: 0.4,
                half_height: 0.5,
            },
            BgNodeKind::Destroy,
            BgNodeKind::SetVar { var: "x".into() },
            BgNodeKind::SetVarVec3 { var: "x".into() },
            BgNodeKind::Log { text: "т".into() },
            BgNodeKind::ConstantScalar { value: 0.0 },
            BgNodeKind::ConstantBool { value: true },
            BgNodeKind::ConstantVec3 { value: [0.0; 3] },
            BgNodeKind::ConstantEntity { value: 0 },
            BgNodeKind::GetVar { var: "x".into() },
            BgNodeKind::GetVarVec3 { var: "x".into() },
            BgNodeKind::GetPosition,
            BgNodeKind::GetCameraYaw,
            BgNodeKind::GetGravityY,
            BgNodeKind::LookInput,
            BgNodeKind::SelfEntity,
            BgNodeKind::OtherEntity,
            BgNodeKind::DeltaTime,
            BgNodeKind::Time,
            BgNodeKind::MoveInput,
            BgNodeKind::IsAction {
                action: "sprint".to_string(),
            },
            BgNodeKind::Add,
            BgNodeKind::Subtract,
            BgNodeKind::Multiply,
            BgNodeKind::Divide,
            BgNodeKind::Lerp,
            BgNodeKind::Compare {
                op: CompareOp::Less,
            },
            BgNodeKind::Not,
            BgNodeKind::And,
            BgNodeKind::MakeVec3,
            BgNodeKind::BreakVec3,
            BgNodeKind::Vec3Add,
            BgNodeKind::Vec3Sub,
            BgNodeKind::Vec3Scale,
            BgNodeKind::NormalizeVec3,
            BgNodeKind::Sin,
            BgNodeKind::Cos,
            BgNodeKind::Clamp,
            BgNodeKind::Abs,
        ];
        for k in all {
            assert!(!k.title().is_empty());
            let has_exec_in = k.inputs().iter().any(|p| p.ty == BgType::Exec);
            let has_exec_out = k.outputs().iter().any(|p| p.ty == BgType::Exec);
            assert_eq!(k.is_event(), !has_exec_in && has_exec_out, "{}", k.title());
            for p in k.inputs() {
                if let Some(d) = p.default {
                    assert_eq!(d.ty(), p.ty, "{}: дефолт входа «{}»", k.title(), p.name);
                }
            }
        }
    }

    // ── Интерпретатор (23b-b) ──

    use crate::input::InputState;
    use crate::world::{GameEvent, MeshInstance, World};

    /// Мир с одной подопытной сущностью в начале координат.
    fn world_with_object() -> (World, u64) {
        let mut world = World::new();
        let id = 4242u64;
        world.instances.push(crate::world::WorldObject {
            id,
            name: "подопытный".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: glam::Mat4::IDENTITY,
            physics: None,
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: glam::Mat4::IDENTITY,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        (world, id)
    }

    /// Скин-вешалка на подопытного (51b): трёхклипный скин (Run с тегом
    /// «бег», Idle, Bounce) на сущности `id`; возвращает мир.
    fn attach_mini_animator(mut world: World, id: u64) -> World {
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let mk = |name: &str| graphon_render::anim::Clip {
            name: name.into(),
            duration: 1.0,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["a".into(), "b".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![mk("Run"), mk("Idle"), mk("Bounce")]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: vec![vec!["бег".into()], Vec::new(), Vec::new()],
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        let obj_idx = world
            .instances
            .iter()
            .position(|o| o.id == id)
            .expect("сущность в мире");
        world.instances[obj_idx].instance.mesh = mesh;
        world.animators.push(crate::world::Animator {
            instance: obj_idx,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
        });
        world
    }

    /// Тик с дефолтным вводом и пустой шиной событий.
    fn run(
        world: &mut World,
        id: u64,
        plan: &BgPlan,
        rt: &mut BgRuntime,
        input: &InputState,
        events: &[GameEvent],
        dt: f32,
        t: f32,
    ) {
        let ctx = BgCtx {
            dt,
            play_time: t,
            input,
            events,
            trace: false,
        };
        tick(world, id, plan, rt, &ctx);
    }

    /// Звуковые ноды (37b): round-trip через .geb бит-в-бит, граф
    /// компилируется, кебаб-имена устойчивы.
    #[test]
    fn sound_nodes_round_trip_and_compile() {
        let mut g = BehaviorGraph::new("озвучка");
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnStart,
            },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::PlaySound {
                    buffer: "assets/sounds/step.wav".into(),
                    bus: "SFX".into(),
                    trim_start: 0.0,
                    trim_end: 0.0,
                },
            },
            BgNode {
                id: 3,
                pos: [160.0, 160.0],
                kind: BgNodeKind::PlaySoundLoop {
                    buffer: "procedural:hum".into(),
                    bus: String::new(),
                    trim_start: 0.0,
                    trim_end: 0.0,
                },
            },
            BgNode {
                id: 4,
                pos: [320.0, 160.0],
                kind: BgNodeKind::SetVolume,
            },
            BgNode {
                id: 5,
                pos: [480.0, 160.0],
                kind: BgNodeKind::StopSound,
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 1,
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
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 5,
                to_port: 0,
            },
        ];
        assert!(g.compile().is_ok(), "граф звука компилируется");
        let text = g.to_geb_string().unwrap();
        assert!(
            text.contains("kind: play-sound"),
            "кебаб-имя one-shot: {text}"
        );
        assert!(text.contains("kind: play-sound-loop"), "кебаб-имя лупа");
        let back = BehaviorGraph::from_geb_str(&text).unwrap();
        assert_eq!(back, g, "ноды звука бит-в-бит");
    }

    /// Трим-регион (waveform-трим): пишется в .geb кебаб-полями, ходит
    /// туда-обратно бит-в-бит.
    #[test]
    fn sound_trim_round_trip() {
        let mut g = BehaviorGraph::new("трим");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::PlaySound {
                    buffer: "assets/sounds/step.wav".into(),
                    bus: "музыка".into(),
                    trim_start: 0.25,
                    trim_end: 1.5,
                },
            ),
            n(
                2,
                0.0,
                160.0,
                BgNodeKind::PlaySoundLoop {
                    buffer: "procedural:hum".into(),
                    bus: String::new(),
                    trim_start: 0.0,
                    trim_end: 0.0,
                },
            ),
        ];
        let text = g.to_geb_string().unwrap();
        assert!(text.contains("trim_start: 0.25"), "поле тримa: {text}");
        assert!(text.contains("bus: музыка"), "шина пишется: {text}");
        let back = BehaviorGraph::from_geb_str(&text).unwrap();
        assert_eq!(back, g, "трим бит-в-бит");
    }

    /// Старые .geb без трим-полей (37b) грузятся с дефолтом «целиком»;
    /// без поля bus — с дефолтом «мастер».
    #[test]
    fn sound_trim_defaults_for_old_geb() {
        let old = "version: 1\nname: озвучка\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: play-sound\n    buffer: assets/sounds/step.wav\nedges: []\nvars: []\n";
        let g = BehaviorGraph::from_geb_str(old).expect("старый .geb парсится");
        let node = g.nodes.iter().find(|n| n.id == 1).unwrap();
        match &node.kind {
            BgNodeKind::PlaySound {
                buffer,
                bus,
                trim_start,
                trim_end,
            } => {
                assert_eq!(buffer, "assets/sounds/step.wav");
                assert!(bus.is_empty(), "старый .geb — мастер-дефолт");
                assert_eq!(*trim_start, 0.0);
                assert_eq!(*trim_end, 0.0);
            }
            other => panic!("ожидался PlaySound, получен {other:?}"),
        }
    }

    /// OnUpdate → Translate: действие тикает каждый кадр, дельта из константы.
    #[test]
    fn translate_runs_every_update() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("едет");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::Translate),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::ConstantVec3 {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        for i in 1..=3 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
        }
        let pos = world.bg_self_pos(id).unwrap();
        assert!((pos.x - 3.0).abs() < 1e-4, "сдвиг за 3 кадра, было {pos:?}");
    }

    /// Branch берёт ровно одну ветку по условию.
    #[test]
    fn branch_takes_one_pin() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("развилка");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 40.0, BgNodeKind::Branch),
            n(3, 160.0, 200.0, BgNodeKind::ConstantBool { value: true }),
            n(4, 360.0, 0.0, BgNodeKind::Translate),
            n(
                6,
                360.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 4, 0), e(6, 0, 4, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        let pos = world.bg_self_pos(id).unwrap();
        assert!((pos.x - 1.0).abs() < 1e-4);
        // Одноразовость OnStart: второй тик ничего не меняет.
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert!((world.bg_self_pos(id).unwrap().x - 1.0).abs() < 1e-4);
    }

    /// OnAnimEvent активируется событием шины; PlayAnim на сущности без
    /// аниматора — безопасный no-op, exec доходит дальше.
    #[test]
    fn anim_event_activates_and_playanim_noop() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("анимация");
        g.vars = vec![BgVar {
            name: "флаг".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnAnimEvent { clip: u32::MAX }),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::PlayAnim {
                    clip: String::new(),
                },
            ),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::SetVar {
                    var: "флаг".into()
                },
            ),
            n(4, 320.0, 120.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();

        // Чужая сущность в событии — активации нет.
        let events = [GameEvent::Anim {
            entity: 999,
            layer: 0,
            clip: 0,
        }];
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &events,
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(rt.vars[0], BgValue::F32(0.0), "чужое событие не активирует");

        // Своё событие: PlayAnim без аниматора — no-op, но exec дошёл.
        let events = [GameEvent::Anim {
            entity: id,
            layer: 1,
            clip: 2,
        }];
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &events,
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert_eq!(
            rt.vars[0],
            BgValue::F32(1.0),
            "своё событие активирует, SetVar сработал"
        );
    }

    /// Секции-монтаж (51a): ноды компилируются, .geb-имена кебаб-кейса
    /// устойчивы; PlaySection/JumpSection на сущности без аниматора —
    /// безопасный no-op с продолжением exec.
    #[test]
    fn section_nodes_compile_and_noop() {
        let mut g = BehaviorGraph::new("монтаж");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::PlaySection),
            n(3, 320.0, 0.0, BgNodeKind::JumpSection),
            n(
                4,
                480.0,
                0.0,
                BgNodeKind::Log {
                    text: "exec дошёл".into(),
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 4, 0)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let (mut world, id) = world_with_object();
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        // Кебаб-имена сохранения устойчивы (round-trip .geb).
        let mut g2 = BehaviorGraph::new("монтаж");
        g2.nodes = vec![
            n(2, 0.0, 0.0, BgNodeKind::PlaySection),
            n(3, 0.0, 0.0, BgNodeKind::JumpSection),
        ];
        let s = g2.to_geb_string().unwrap();
        assert!(
            s.contains("play-section") && s.contains("jump-section"),
            "{s}"
        );
        assert_eq!(BehaviorGraph::from_geb_str(&s).unwrap(), g2);
    }

    /// Строковые клипы (51b): имя/тег резолвятся в индекс по скин-ассету,
    /// числовая строка — legacy-индекс (графы 30c), старый .geb без поля
    /// читается пустой строкой. Нет скина — no-op без паники.
    #[test]
    fn playanim_strings_resolve_and_legacy_compat() {
        // Старый .geb: нода без поля клипа — пустая строка, компилируется.
        let legacy = "version: 1\nnodes:\n  - { id: 1, pos: [0, 0], kind: play-anim }\nedges: []\nvars: []\n";
        let g = BehaviorGraph::from_geb_str(legacy).unwrap();
        assert_eq!(
            g.nodes[0].kind,
            BgNodeKind::PlayAnim {
                clip: String::new()
            }
        );
        assert!(g.compile().is_ok(), "старый граф компилируется");

        // Мини-Манекин: тег «бег» и имя «Idle» резолвятся, пустая строка и
        // неизвестность — no-op.
        let (world0, id) = world_with_object();
        let mut world = attach_mini_animator(world0, id);
        let mut g = BehaviorGraph::new("играть");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::PlayAnim {
                    clip: "бег".into()
                },
            ),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::PlayAnim {
                    clip: "Idle".into(),
                },
            ),
            n(4, 480.0, 0.0, BgNodeKind::PlayAnim { clip: "  ".into() }),
            n(5, 640.0, 0.0, BgNodeKind::PlayAnim { clip: "2".into() }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 4, 0), e(4, 0, 5, 0)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &InputState::default(),
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        let idx = world
            .instances
            .iter()
            .position(|o| o.id == id)
            .expect("в мире");
        let animator = world.animators.iter().find(|a| a.instance == idx).unwrap();
        let playing: Vec<usize> = animator
            .controller
            .layers()
            .first()
            .unwrap()
            .controller
            .active_clips()
            .iter()
            .map(|a| a.clip)
            .collect();
        assert!(
            playing.contains(&0) && playing.contains(&1) && playing.contains(&2),
            "тег «бег», имя «Idle» и числовая строка «2» резолвятся: {playing:?}"
        );
    }

    /// Фильтр клипа: событие чужого клипа не активирует узкую ноду.
    #[test]
    fn anim_event_clip_filter() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("фильтр");
        g.vars = vec![BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnAnimEvent { clip: 3 }),
            n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
            n(3, 160.0, 120.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        let events = [GameEvent::Anim {
            entity: id,
            layer: 0,
            clip: 4,
        }];
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &events,
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(rt.vars[0], BgValue::F32(0.0), "клип 4 ≠ 3 — нет активации");
        let events = [GameEvent::Anim {
            entity: id,
            layer: 0,
            clip: 3,
        }];
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &events,
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert_eq!(rt.vars[0], BgValue::F32(1.0), "фильтр пропустил свой клип");
    }

    /// Трансформ подопытного (он в хвосте instances — демо-сцена впереди).
    fn obj_transform(world: &World, id: u64) -> glam::Mat4 {
        world
            .instances
            .iter()
            .find(|o| o.id == id)
            .unwrap()
            .instance
            .transform
    }

    /// SetPosition телепортирует сущность; CameraLookAt ставит позу
    /// игровой камеры (34b).
    #[test]
    fn set_position_and_camera_look_at() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("телепорт");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::SetPosition),
            n(
                3,
                160.0,
                160.0,
                BgNodeKind::ConstantVec3 {
                    value: [1.0, 2.0, 3.0],
                },
            ),
            n(4, 360.0, 0.0, BgNodeKind::CameraLookAt),
            n(
                5,
                360.0,
                160.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 3.0, -5.0],
                },
            ),
            n(
                6,
                360.0,
                300.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 0.0, 0.0],
                },
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1),
            e(2, 0, 4, 0),
            e(5, 0, 4, 1), // откуда
            e(6, 0, 4, 2), // на что
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(world.bg_self_pos(id).unwrap(), glam::vec3(1.0, 2.0, 3.0));
        // Камера из (0,3,-5) смотрит в начало координат.
        assert_eq!(world.play_cam.pos, glam::vec3(0.0, 3.0, -5.0));
        let dir = (glam::Vec3::ZERO - glam::vec3(0.0, 3.0, -5.0)).normalize_or_zero();
        assert!(
            (world.play_cam.yaw - dir.z.atan2(dir.x)).abs() < 1e-5,
            "yaw"
        );
        assert!(
            (world.play_cam.pitch - dir.y.clamp(-1.0, 1.0).asin()).abs() < 1e-5,
            "pitch"
        );
        // Одноразовость OnStart: второй тик ничего не меняет.
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert_eq!(world.bg_self_pos(id).unwrap(), glam::vec3(1.0, 2.0, 3.0));
    }

    /// Мир с полом-статикой (верх y=0) и персонажем без тела на высоте 3;
    /// play запущен (физика заведена полом).
    fn world_with_floor_and_character() -> (World, u64) {
        let mut world = World::new();
        let floor_m = crate::world::trs(
            glam::vec3(0.0, -0.5, 0.0),
            glam::Vec3::ZERO,
            glam::vec3(40.0, 1.0, 40.0),
        );
        world.instances.push(crate::world::WorldObject {
            id: 100,
            name: "Пол".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: floor_m,
            physics: Some(graphon_physics::BodyParams::default()),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: floor_m,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        let char_m =
            crate::world::trs(glam::vec3(0.0, 3.0, 0.0), glam::Vec3::ZERO, glam::Vec3::ONE);
        world.instances.push(crate::world::WorldObject {
            id: 4242,
            name: "персонаж".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: char_m,
            physics: None,
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: char_m,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        world.start_play();
        (world, 4242)
    }

    /// Контроллер нодами (34c): падение → посадка (vel_y копится из
    /// GetGravityY, IsGrounded сбрасывает), ходьба, прыжок по OnKey.
    #[test]
    fn move_character_walks_and_jumps() {
        let (mut world, id) = world_with_floor_and_character();
        let mut g = BehaviorGraph::new("контроллер");
        g.vars = vec![BgVar {
            name: "vel_y".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::SetVar {
                    var: "vel_y".into(),
                },
            ),
            n(3, 360.0, 0.0, BgNodeKind::Add),
            n(
                4,
                360.0,
                160.0,
                BgNodeKind::GetVar {
                    var: "vel_y".into(),
                },
            ),
            n(5, 560.0, 160.0, BgNodeKind::Multiply),
            n(6, 560.0, 300.0, BgNodeKind::GetGravityY),
            n(7, 560.0, 420.0, BgNodeKind::DeltaTime),
            n(8, 160.0, 200.0, BgNodeKind::MoveCharacter),
            n(9, 400.0, 220.0, BgNodeKind::MakeVec3),
            n(10, 620.0, 220.0, BgNodeKind::Multiply),
            n(11, 620.0, 340.0, BgNodeKind::ConstantScalar { value: 2.0 }),
            n(12, 620.0, 80.0, BgNodeKind::Multiply),
            n(13, 620.0, -40.0, BgNodeKind::ConstantScalar { value: 0.0 }),
            n(15, 400.0, 400.0, BgNodeKind::IsGrounded),
            n(16, 160.0, 540.0, BgNodeKind::Branch),
            n(
                17,
                400.0,
                540.0,
                BgNodeKind::SetVar {
                    var: "vel_y".into(),
                },
            ),
            n(18, 620.0, 540.0, BgNodeKind::ConstantScalar { value: 0.0 }),
            n(
                19,
                0.0,
                700.0,
                BgNodeKind::OnKey {
                    action: "jump".to_string(),
                },
            ),
            n(20, 400.0, 700.0, BgNodeKind::Branch),
            n(
                21,
                620.0,
                700.0,
                BgNodeKind::SetVar {
                    var: "vel_y".into(),
                },
            ),
            n(22, 820.0, 700.0, BgNodeKind::ConstantScalar { value: 4.5 }),
        ];
        g.edges = vec![
            // Exec: кадр → vel_y += g·dt → MoveCharacter → Branch: на
            // земле — сброс vel_y. Отдельно: OnKey(Jump) → Branch по
            // IsGrounded — прыжок.
            e(1, 0, 2, 0),
            e(2, 0, 8, 0),
            e(8, 0, 16, 0),
            e(16, 0, 17, 0),
            e(19, 0, 20, 0),
            e(20, 0, 21, 0),
            // Data: vel_y += g·dt
            e(4, 0, 3, 0),
            e(6, 0, 5, 0),
            e(7, 0, 5, 1),
            e(5, 0, 3, 1),
            e(3, 0, 2, 1),
            // Data: сдвиг = (dt·2; vel_y·dt; 0)
            e(7, 0, 10, 0),
            e(11, 0, 10, 1),
            e(10, 0, 9, 0),
            e(4, 0, 12, 0),
            e(7, 0, 12, 1),
            e(12, 0, 9, 1),
            e(13, 0, 9, 2),
            e(9, 0, 8, 1),
            // Data: g и условия ветвей
            e(15, 0, 16, 1),
            e(18, 0, 17, 1),
            e(15, 0, 20, 1),
            e(22, 0, 21, 1),
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        // 2 с: падение с высоты 3 и посадка на пол (верх y=0, капсула 0.9).
        for i in 1..=120 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
        }
        let y0 = world.bg_self_pos(id).unwrap().y;
        assert!(y0 < 1.5 && y0 > 0.7, "стоит на полу: {y0}");
        assert!(rt.last_grounded, "IsGrounded после посадки");
        // Ходьба 0.5 с вдоль X (2 юнита/с в графе).
        let x0 = world.bg_self_pos(id).unwrap().x;
        for i in 121..=150 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
        }
        let x1 = world.bg_self_pos(id).unwrap().x;
        assert!((x1 - x0 - 1.0).abs() < 0.3, "ходьба 2 юн/с: dx={}", x1 - x0);
        // Прыжок по грани клавиши.
        let mut jump = InputState::default();
        jump.set_action("jump", true);
        run(&mut world, id, &plan, &mut rt, &jump, &[], 1.0 / 60.0, 2.55);
        let mut y_peak = world.bg_self_pos(id).unwrap().y;
        for i in 154..=210 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
            y_peak = y_peak.max(world.bg_self_pos(id).unwrap().y);
        }
        assert!(y_peak > y0 + 0.4, "прыжок поднял: пик {y_peak} против {y0}");
    }

    /// Delay откладывает продолжение на игровое время.
    #[test]
    fn delay_defers_continuation() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("таймер");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
            n(3, 340.0, 0.0, BgNodeKind::Rotate),
            n(
                4,
                340.0,
                160.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 90.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        let before = obj_transform(&world, id);
        run(&mut world, id, &plan, &mut rt, &input, &[], 0.25, 0.25);
        assert_eq!(obj_transform(&world, id), before, "до срока — не двигается");
        run(&mut world, id, &plan, &mut rt, &input, &[], 0.35, 0.6);
        assert_eq!(
            obj_transform(&world, id),
            before,
            "0.6 < 0.25+0.5 — ещё нет"
        );
        run(&mut world, id, &plan, &mut rt, &input, &[], 0.2, 0.8);
        let after = obj_transform(&world, id);
        assert_ne!(after, before, "после срока — повернулся");
        run(&mut world, id, &plan, &mut rt, &input, &[], 0.1, 0.9);
        assert_eq!(obj_transform(&world, id), after, "одноразово");
    }

    /// Переменные: SetVar/Add/GetVar копят счётчик.
    #[test]
    fn variables_accumulate() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("счётчик");
        g.vars = vec![BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
            n(3, 340.0, 0.0, BgNodeKind::Add),
            n(4, 340.0, 140.0, BgNodeKind::GetVar { var: "x".into() }),
            n(5, 340.0, 260.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(4, 0, 3, 0), e(5, 0, 3, 1), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        for i in 1..=3 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
        }
        assert_eq!(rt.vars[0], BgValue::F32(3.0));
    }

    /// Vec3-переменная: round-trip файла и накопление через SetVarVec3.
    #[test]
    fn vec3_var_round_trip_and_accumulate() {
        let mut g = BehaviorGraph::new("маятник");
        g.vars = vec![BgVar {
            name: "поз".into(),
            value: BgValue::Vec3([0.0; 3]),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::SetVarVec3 {
                    var: "поз".into()
                },
            ),
            n(3, 340.0, 0.0, BgNodeKind::Vec3Add),
            n(
                4,
                340.0,
                160.0,
                BgNodeKind::GetVarVec3 {
                    var: "поз".into()
                },
            ),
            n(
                5,
                340.0,
                300.0,
                BgNodeKind::ConstantVec3 {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // пуск
            e(4, 0, 3, 0), // старое значение → a
            e(5, 0, 3, 1), // +[1,0,0] → b
            e(3, 0, 2, 1), // сумма → значение
        ];
        // Vec3-переменная пишется списком и читается обратно.
        let mut g = g;
        g.canonicalize();
        let s = g.to_geb_string().unwrap();
        assert!(s.contains("- 0.0"), "vec3 value в файле списком: {s}");
        assert_eq!(BehaviorGraph::from_geb_str(&s).unwrap(), g);
        // Старый формат (голое число) читается как f32-переменная.
        let legacy =
            "version: 1\nname: старый\nvars:\n- name: x\n  value: 2.5\nnodes: []\nedges: []\n";
        let g2 = BehaviorGraph::from_geb_str(legacy).unwrap();
        assert_eq!(g2.vars[0].value, BgValue::F32(2.5));

        let (mut world, id) = world_with_object();
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        for i in 1..=3 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
        }
        assert_eq!(rt.vars[0], BgValue::Vec3([3.0, 0.0, 0.0]));
    }

    /// f32-нода к vec3-переменной — ошибка компиляции с типами.
    #[test]
    fn var_type_mismatch_is_rejected() {
        let mut g = BehaviorGraph::new("не тот тип");
        g.vars = vec![BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![n(1, 0.0, 0.0, BgNodeKind::GetVarVec3 { var: "x".into() })];
        assert!(matches!(
            g.compile(),
            Err(BgError::VarTypeMismatch {
                want: BgType::Vec3,
                got: BgType::F32,
                ..
            })
        ));
    }

    /// Read-ноды (34a): позиция сущности, yaw камеры, гравитация — из мира.
    #[test]
    fn read_nodes_see_world() {
        let (mut world, id) = world_with_object();
        world.physics_gravity = glam::vec3(0.0, -9.81, 0.0);
        world.play_cam.yaw = 1.25;
        world.bg_translate(id, glam::vec3(1.0, 2.0, 3.0));
        let mut g = BehaviorGraph::new("щупальца");
        g.vars = vec![
            BgVar {
                name: "поз".into(),
                value: BgValue::Vec3([0.0; 3]),
            },
            BgVar {
                name: "yaw".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "grav".into(),
                value: BgValue::F32(0.0),
            },
        ];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::SetVarVec3 {
                    var: "поз".into()
                },
            ),
            n(3, 160.0, 160.0, BgNodeKind::GetPosition),
            n(4, 360.0, 0.0, BgNodeKind::SetVar { var: "yaw".into() }),
            n(5, 360.0, 160.0, BgNodeKind::GetCameraYaw),
            n(6, 560.0, 0.0, BgNodeKind::SetVar { var: "grav".into() }),
            n(7, 560.0, 160.0, BgNodeKind::GetGravityY),
        ];
        g.edges = vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1),
            e(2, 0, 4, 0),
            e(5, 0, 4, 1),
            e(4, 0, 6, 0),
            e(7, 0, 6, 1),
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(
            rt.vars[0],
            BgValue::Vec3([1.0, 2.0, 3.0]),
            "позиция из мира"
        );
        assert_eq!(rt.vars[1], BgValue::F32(1.25), "yaw камеры");
        assert_eq!(rt.vars[2], BgValue::F32(-9.81), "гравитация Y");
    }

    /// LookInput (dx/dy) и math-ноды: Sin, Clamp, MakeVec3/Vec3Scale/BreakVec3.
    #[test]
    fn look_input_and_math_nodes() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("математика");
        g.vars = vec![
            BgVar {
                name: "mx".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "my".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "sin".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "clamp".into(),
                value: BgValue::F32(0.0),
            },
            BgVar {
                name: "масштаб".into(),
                value: BgValue::Vec3([0.0; 3]),
            },
            BgVar {
                name: "bx".into(),
                value: BgValue::F32(0.0),
            },
        ];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "mx".into() }),
            n(3, 160.0, 160.0, BgNodeKind::LookInput),
            n(4, 360.0, 0.0, BgNodeKind::SetVar { var: "my".into() }),
            n(5, 560.0, 0.0, BgNodeKind::SetVar { var: "sin".into() }),
            n(6, 560.0, 160.0, BgNodeKind::Sin),
            n(
                7,
                560.0,
                300.0,
                BgNodeKind::ConstantScalar {
                    value: std::f32::consts::FRAC_PI_2,
                },
            ),
            n(
                8,
                760.0,
                0.0,
                BgNodeKind::SetVar {
                    var: "clamp".into(),
                },
            ),
            n(9, 760.0, 160.0, BgNodeKind::Clamp),
            n(10, 760.0, 300.0, BgNodeKind::ConstantScalar { value: 5.0 }),
            n(11, 760.0, 400.0, BgNodeKind::ConstantScalar { value: 0.0 }),
            n(12, 760.0, 500.0, BgNodeKind::ConstantScalar { value: 3.0 }),
            n(
                13,
                980.0,
                0.0,
                BgNodeKind::SetVarVec3 {
                    var: "масштаб".into(),
                },
            ),
            n(14, 980.0, 160.0, BgNodeKind::MakeVec3),
            n(15, 980.0, 340.0, BgNodeKind::Vec3Scale),
            n(16, 980.0, 480.0, BgNodeKind::ConstantScalar { value: 2.0 }),
            n(17, 1200.0, 0.0, BgNodeKind::SetVar { var: "bx".into() }),
            n(18, 1200.0, 160.0, BgNodeKind::BreakVec3),
            n(20, 1200.0, 500.0, BgNodeKind::ConstantScalar { value: 7.0 }),
            n(21, 1200.0, 600.0, BgNodeKind::ConstantScalar { value: 8.0 }),
            n(22, 1200.0, 700.0, BgNodeKind::ConstantScalar { value: 9.0 }),
        ];
        g.edges = vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1), // LookInput.dx → mx
            e(2, 0, 4, 0),
            e(3, 1, 4, 1), // LookInput.dy → my
            e(4, 0, 5, 0),
            e(7, 0, 6, 0), // π/2 → Sin
            e(6, 0, 5, 1), // 1.0 → sin
            e(5, 0, 8, 0),
            e(10, 0, 9, 0), // 5 → Clamp
            e(11, 0, 9, 1), // мин 0
            e(12, 0, 9, 2), // макс 3
            e(9, 0, 8, 1),  // 3.0 → clamp
            e(8, 0, 13, 0),
            e(20, 0, 14, 0), // x=7
            e(21, 0, 14, 1), // y=8
            e(22, 0, 14, 2), // z=9
            e(14, 0, 15, 0), // [7,8,9] → ×
            e(16, 0, 15, 1), // множитель 2
            e(15, 0, 13, 1), // [14,16,18] → масштаб
            e(13, 0, 17, 0),
            e(14, 0, 18, 0), // [7,8,9] → Break
            e(18, 0, 17, 1), // x=7 → bx
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let mut input = InputState::default();
        input.look = (4.0, -2.0);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(rt.vars[0], BgValue::F32(4.0), "LookInput.dx");
        assert_eq!(rt.vars[1], BgValue::F32(-2.0), "LookInput.dy");
        assert!((1.0 - f32_of(rt.vars[2])).abs() < 1e-5, "Sin(π/2)");
        assert_eq!(rt.vars[3], BgValue::F32(3.0), "Clamp(5; 0; 3)");
        assert_eq!(rt.vars[4], BgValue::Vec3([14.0, 16.0, 18.0]), "Make×Scale");
        assert_eq!(rt.vars[5], BgValue::F32(7.0), "BreakVec3.x");
    }

    /// f32-значение переменной (хелпер ассертов).
    fn f32_of(v: BgValue) -> f32 {
        match v {
            BgValue::F32(x) => x,
            _ => panic!("ожидали f32, было {v:?}"),
        }
    }

    /// from_graph_with (34d): оверрайд стартовых значений по имени;
    /// неизвестное имя или чужой тип (warn) оставляют стартовое.
    #[test]
    fn from_graph_with_overrides_vars() {
        let mut g = BehaviorGraph::new("маятник");
        g.vars = vec![
            BgVar {
                name: "distance".into(),
                value: BgValue::F32(1.0),
            },
            BgVar {
                name: "axis".into(),
                value: BgValue::Vec3([0.0, 1.0, 0.0]),
            },
        ];
        let mut params = BTreeMap::new();
        params.insert("distance".to_string(), BgValue::F32(3.5));
        params.insert("axis".to_string(), BgValue::Vec3([1.0, 0.0, 0.0]));
        params.insert("нет".to_string(), BgValue::F32(9.0));
        let rt = BgRuntime::from_graph_with(&g, &params);
        assert_eq!(rt.vars[0], BgValue::F32(3.5), "f32-оверрайд");
        assert_eq!(rt.vars[1], BgValue::Vec3([1.0, 0.0, 0.0]), "vec3-оверрайд");
        // Чужой тип: axis объявлен vec3, приходит f32 — стартовое живо.
        let mut wrong = BTreeMap::new();
        wrong.insert("axis".to_string(), BgValue::F32(1.0));
        let rt = BgRuntime::from_graph_with(&g, &wrong);
        assert_eq!(
            rt.vars[1],
            BgValue::Vec3([0.0, 1.0, 0.0]),
            "чужой тип отклонён"
        );
    }

    /// OnCollision: активация по событию шины, OtherEntity — второй участник.
    #[test]
    fn collision_destroys_other() {
        let (mut world, id) = world_with_object();
        world.instances.push(crate::world::WorldObject {
            id: 777,
            name: "жертва".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: glam::Mat4::IDENTITY,
            physics: None,
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: glam::Mat4::IDENTITY,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        let mut g = BehaviorGraph::new("кара");
        g.vars = vec![BgVar {
            name: "удар".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(2, 0.0, 0.0, BgNodeKind::OnCollision),
            n(3, 340.0, 0.0, BgNodeKind::Destroy),
            n(4, 340.0, 160.0, BgNodeKind::OtherEntity),
            n(
                5,
                340.0,
                320.0,
                BgNodeKind::SetVar {
                    var: "удар".into()
                },
            ),
            n(6, 340.0, 480.0, BgNodeKind::CollisionImpulse),
        ];
        // OnCollision → Destroy(цель=OtherEntity) и SetVar(удар=CollisionImpulse).
        g.edges = vec![e(2, 0, 3, 0), e(4, 0, 3, 1), e(2, 0, 5, 0), e(6, 0, 5, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        let events = [GameEvent::CollisionStart {
            a: id,
            b: 777,
            impulse: 42.5,
        }];
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &events,
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert!(world.instances.iter().any(|o| o.id == id), "своё живо");
        assert!(
            !world.instances.iter().any(|o| o.id == 777),
            "другое удалено"
        );
        assert_eq!(
            rt.vars[0],
            BgValue::F32(42.5),
            "CollisionImpulse — импульс удара в переменную"
        );
        // Кадр без событий: OnCollision молчит (тут уже нечего удалять,
        // проверяем отсутствие паники на пустой активации), импульс сброшен.
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        // SetVar без активации не исполняется — переменная держит старое
        // значение; сбрасывается сам импульс ноды.
        assert_eq!(rt.last_impulse, 0.0, "импульс сброшен без события");
    }

    /// OnKey: грань нажатия — одно исполнение на нажатие, удержание молчит.
    #[test]
    fn on_key_fires_on_press_edge() {
        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("прыжок");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "jump".to_string(),
                },
            ),
            n(2, 160.0, 0.0, BgNodeKind::Translate),
            n(
                3,
                340.0,
                0.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 1.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let mut input = InputState::default();
        input.set_action("jump", true);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert!((world.bg_self_pos(id).unwrap().y - 1.0).abs() < 1e-4);
        // Удержание: грань погашена end_frame'ом, второй кадр не двигает.
        input.end_frame();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert!((world.bg_self_pos(id).unwrap().y - 1.0).abs() < 1e-4);
        // Отпустили и нажали снова — новая грань.
        input.set_action("jump", false);
        input.set_action("jump", true);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            3.0 / 60.0,
        );
        assert!((world.bg_self_pos(id).unwrap().y - 2.0).abs() < 1e-4);
    }

    /// Семейство «Действие»: IsAction (зажато), ActionPressed (грань кадра)
    /// и AxisInput (ось по имени) читают снимок ввода напрямую.
    #[test]
    fn action_nodes_read_input_state() {
        let (world, _id) = world_with_object();
        let mut g = BehaviorGraph::new("ввод");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::IsAction {
                    action: "jump".to_string(),
                },
            ),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::ActionPressed {
                    action: "jump".to_string(),
                },
            ),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::AxisInput {
                    axis: "move_forward".to_string(),
                },
            ),
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let mut input = InputState::default();
        input.set_action("jump", true);
        input.set_axis("move_forward", -1.0);
        let ctx = BgCtx {
            dt: 1.0 / 60.0,
            play_time: 0.0,
            input: &input,
            events: &[],
            trace: false,
        };
        assert_eq!(
            eval_out(&plan, &mut rt, &ctx, &world, 0, 0, 1, 0),
            Some(BgValue::Bool(true))
        );
        assert_eq!(
            eval_out(&plan, &mut rt, &ctx, &world, 0, 0, 2, 0),
            Some(BgValue::Bool(true)),
            "грань первого нажатия"
        );
        assert_eq!(
            eval_out(&plan, &mut rt, &ctx, &world, 0, 0, 3, 0),
            Some(BgValue::F32(-1.0))
        );
        // end_frame: зажатое живёт, грань погашена.
        let mut next = input.clone();
        next.end_frame();
        let ctx = BgCtx {
            dt: 1.0 / 60.0,
            play_time: 1.0 / 60.0,
            input: &next,
            events: &[],
            trace: false,
        };
        assert_eq!(
            eval_out(&plan, &mut rt, &ctx, &world, 0, 0, 1, 0),
            Some(BgValue::Bool(true)),
            "зажатое живёт после end_frame"
        );
        assert_eq!(
            eval_out(&plan, &mut rt, &ctx, &world, 0, 0, 2, 0),
            Some(BgValue::Bool(false)),
            "грань — ровно один кадр"
        );
    }

    /// Обратная совместимость: поле action со старым enum-сериализатором
    /// (`action: jump`) читается без миграции — строковое поле даёт тот же
    /// текст, запись возвращает его же.
    #[test]
    fn legacy_action_field_reads_without_migration() {
        let yaml = "\
version: 1
name: прыжок
vars: []
nodes:
  - id: 1
    pos: [0.0, 0.0]
    kind: on-key
    action: jump
  - id: 2
    pos: [160.0, 0.0]
    kind: is-action
    action: fire
edges: []
";
        let g = BehaviorGraph::from_geb_str(yaml).expect("старый .geb читается");
        assert_eq!(
            g.nodes[0].kind,
            BgNodeKind::OnKey {
                action: "jump".to_string()
            }
        );
        assert_eq!(
            g.nodes[1].kind,
            BgNodeKind::IsAction {
                action: "fire".to_string()
            }
        );
        let s = g.to_geb_string().unwrap();
        assert!(s.contains("action: jump"), "запись без миграции: {s}");
    }

    /// Цикл потока без Delay (Rotate сам в себя) рвётся лимитом шагов.
    #[test]
    fn runaway_loop_hits_step_limit() {        let (mut world, id) = world_with_object();
        let mut g = BehaviorGraph::new("бесконечность");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Rotate),
            n(
                3,
                340.0,
                0.0,
                BgNodeKind::ConstantVec3 {
                    value: [360.0, 0.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 2, 0)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(rt.steps, BG_STEP_LIMIT + 1, "обрыв на лимите");
    }

    // ── Боевой слой (этап 45): урон, теги, хитскан ──

    /// Round-trip боевых нод через .geb: кебаб-имена и типы портов.
    #[test]
    fn combat_nodes_round_trip_and_compile() {
        let mut g = BehaviorGraph::new("стрельба");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnDeath),
            n(2, 160.0, 0.0, BgNodeKind::Damage),
            n(3, 160.0, 160.0, BgNodeKind::Raycast),
            n(4, 320.0, 0.0, BgNodeKind::GetHealth),
            n(
                5,
                320.0,
                160.0,
                BgNodeKind::HasTag {
                    tag: "target".into(),
                },
            ),
            n(
                6,
                480.0,
                160.0,
                BgNodeKind::FindByTag {
                    tag: "player".into(),
                },
            ),
            n(7, 640.0, 160.0, BgNodeKind::CameraRay),
        ];
        assert!(g.compile().is_ok());
        let text = g.to_geb_string().unwrap();
        for kind in [
            "kind: on-death",
            "kind: raycast",
            "kind: get-health",
            "kind: has-tag",
            "kind: find-by-tag",
            "kind: camera-ray",
        ] {
            assert!(text.contains(kind), "{kind} в файле: {text}");
        }
        assert_eq!(BehaviorGraph::from_geb_str(&text).unwrap(), g);
    }

    /// Урон: ранение копит HP, добивание ставит в очередь деспавна и пишет
    /// Death в шину; повторный урон мёртвой — ложь; теги ищутся.
    #[test]
    fn apply_damage_wounds_kills_and_counts() {
        let (mut world, _) = world_with_object();
        world.playing = true;
        world.play_hp.insert(1001, (100.0, 100.0));
        world.instances.push(victim(1001, vec!["target".into()]));
        assert_eq!(world.find_by_tag("target"), vec![1001]);
        assert!(world.has_tag(1001, "target"));
        assert!(!world.has_tag(1001, "player"));

        assert!(!world.apply_damage(1001, 40.0, 0), "ранение не убивает");
        assert_eq!(world.entity_health(1001), Some((60.0, 100.0)));
        assert!(world.instances.iter().any(|o| o.id == 1001), "жив");
        assert!(
            world.drain_game_events().is_empty(),
            "событие только на смерть"
        );

        assert!(world.apply_damage(1001, 60.0, 0), "добивание — истина");
        assert_eq!(world.entity_health(1001), Some((0.0, 100.0)));
        // Деспавн отложен до конца тика скриптов — сущность ещё в мире.
        assert!(world.instances.iter().any(|o| o.id == 1001));
        let events = world.drain_game_events();
        assert_eq!(
            events,
            vec![GameEvent::Death {
                entity: 1001,
                killer: 0
            }]
        );
        // Хвост тика чистит очередь деспавна.
        world.play_bg_tick(1.0 / 60.0);
        assert!(!world.instances.iter().any(|o| o.id == 1001), "деспавнут");
        assert!(
            !world.apply_damage(1001, 1.0, 0),
            "мёртвая не умирает снова"
        );
    }

    /// Смерть игрока (тег «player»): сущность остаётся с нулём HP, счётчик
    /// убийств растёт только от рук тегированного игрока.
    #[test]
    fn player_death_stays_and_kills_counted() {
        let (mut world, id) = world_with_object();
        world.playing = true;
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == id) {
            o.tags = vec!["player".into()];
        }
        world.play_hp.insert(id, (50.0, 50.0));
        world.play_hp.insert(2002, (10.0, 10.0));
        world.instances.push(victim(2002, vec!["enemy".into()]));

        assert!(world.apply_damage(id, 50.0, 0), "игрок умер");
        assert!(
            world.instances.iter().any(|o| o.id == id),
            "игрок НЕ деспавнится"
        );
        assert_eq!(world.entity_health(id), Some((0.0, 50.0)));
        assert_eq!(world.player_health(), Some((0.0, 50.0)));
        assert_eq!(world.play_kills, 0, "свои смерти — не убийства");

        assert!(world.apply_damage(2002, 10.0, id), "враг убит игроком");
        assert_eq!(world.play_kills, 1, "киллер с тегом «player»");
    }

    /// Нода Damage: урон по цели из data-входа; GetHealth читает пул.
    #[test]
    fn damage_node_hurts_target() {
        let (mut world, id) = world_with_object();
        world.playing = true;
        world.play_hp.insert(id, (80.0, 80.0));
        let mut g = BehaviorGraph::new("выстрел");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Damage),
            n(3, 320.0, 0.0, BgNodeKind::ConstantScalar { value: 25.0 }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert_eq!(world.entity_health(id), Some((55.0, 80.0)));
    }

    /// Хитскан (45): Raycast по статическому полу находит тело, Damage по
    /// его цели наносит урон, нормаль/точка сходятся с геометрией.
    #[test]
    fn raycast_node_hits_physics_floor() {
        use graphon_physics::{BodyKind, BodyParams, ColliderKind};
        let floor_trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
        let (mut world, id) = world_with_object();
        world.instances.push(crate::world::WorldObject {
            id: 500,
            name: "пол".into(),
            parent: None,
            tags: vec!["ground".into()],
            health: Some(50.0),
            layer: 0,
            local: floor_trs,
            physics: Some(BodyParams {
                kind: BodyKind::Static,
                collider: ColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: floor_trs,
                prev_transform: floor_trs,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        world.start_play();
        assert_eq!(world.find_by_tag("ground"), vec![500]);

        // Граф: OnStart → Raycast(вниз из (0,5,0)) → Damage по цели луча.
        let mut g = BehaviorGraph::new("хитскан");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Raycast),
            n(3, 160.0, 200.0, BgNodeKind::Damage),
            n(4, 0.0, 200.0, BgNodeKind::ConstantScalar { value: 20.0 }),
            n(
                5,
                0.0,
                340.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 5.0, 0.0],
                },
            ),
            n(
                6,
                160.0,
                340.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, -1.0, 0.0],
                },
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // пуск луча
            e(2, 0, 3, 0), // далее → Damage
            e(4, 0, 3, 1), // сила 20
            e(2, 1, 3, 2), // цель луча → цель урона
            e(5, 0, 2, 1), // откуда
            e(6, 0, 2, 2), // взгляд
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        // Пол: верх y=0.5, луч из y=5 → дистанция 4.5.
        let (_, dist, point, normal) = rt.last_ray.expect("луч попал в пол");
        assert!((dist - 4.5).abs() < 1e-3, "дистанция {dist}");
        assert!(
            (point.y - 0.5).abs() < 1e-3,
            "точка на поверхности {point:?}"
        );
        assert!(normal.y > 0.99, "нормаль вверх {normal:?}");
        // Урон 20 по полу (hp 50): пол ранен, не убит.
        assert_eq!(world.entity_health(500), Some((30.0, 50.0)));
        assert!(world.instances.iter().any(|o| o.id == 500), "пол жив");
    }

    /// CameraRay: «откуда» — поза play_cam, «взгляд» — её же направление.
    #[test]
    fn camera_ray_follows_play_cam() {
        let (mut world, id) = world_with_object();
        world.playing = true;
        world.play_cam = crate::world::PlayCamera {
            pos: glam::vec3(1.0, 2.0, 3.0),
            yaw: 0.7,
            pitch: -0.2,
        };
        // SetVarVec3 читает порт 0 CameraRay («откуда»).
        let mut g = BehaviorGraph::new("глаз");
        g.vars = vec![BgVar {
            name: "куда".into(),
            value: BgValue::Vec3([0.0; 3]),
        }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::CameraRay),
            n(
                3,
                340.0,
                0.0,
                BgNodeKind::SetVarVec3 {
                    var: "куда".into()
                },
            ),
        ];
        g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        let from = match rt.vars[0] {
            BgValue::Vec3(v) => v,
            other => panic!("переменная не vec3: {other:?}"),
        };
        assert!(
            (from[0] - 1.0).abs() < 1e-5 && (from[1] - 2.0).abs() < 1e-5,
            "откуда {from:?}"
        );
        // Взгляд (порт 1): сравнение с camera_dir той же позы.
        let expect = crate::world::camera_dir(0.7, -0.2).to_array();
        let ctx = BgCtx {
            dt: 1.0 / 60.0,
            play_time: 0.0,
            input: &input,
            events: &[],
            trace: false,
        };
        match eval_out(&plan, &mut rt, &ctx, &world, id, 0, 2, 1) {
            Some(BgValue::Vec3(d)) => {
                for i in 0..3 {
                    assert!(
                        (d[i] - expect[i]).abs() < 1e-4,
                        "взгляд {d:?} vs {expect:?}"
                    );
                }
            }
            other => panic!("взгляд камеры не вычислен: {other:?}"),
        }
    }

    /// OnDeath: активируется событием смерти своей сущности — цель успевает
    /// отработать ветку до деспавна (хвост тика).
    #[test]
    fn on_death_fires_for_dying_entity() {
        let (mut world, _) = world_with_object();
        world.instances.push(victim(3003, vec!["enemy".into()]));
        world.playing = true;
        let mut g = BehaviorGraph::new("предсмерть");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnDeath),
            n(2, 160.0, 0.0, BgNodeKind::Translate),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 1.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        // Смерть от рук 4242: событие видно тику жертвы.
        let events = [GameEvent::Death {
            entity: 3003,
            killer: 4242,
        }];
        run(
            &mut world,
            3003,
            &plan,
            &mut rt,
            &input,
            &events,
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert!(
            (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
            "OnDeath сработал до деспавна"
        );
        // Чужая смерть не активирует.
        run(
            &mut world,
            3003,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert!((world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4);
    }

    /// Пол с телом (хелпер): start_play заводит физический мир только при
    /// непустом наборе тел — без пола спавн/chase остаются без симуляции.
    fn physics_floor(id: u64) -> crate::world::WorldObject {
        let trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
        crate::world::WorldObject {
            id,
            name: "пол".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: trs,
            physics: Some(graphon_physics::BodyParams {
                kind: graphon_physics::BodyKind::Static,
                collider: graphon_physics::ColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: trs,
                prev_transform: trs,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        }
    }

    /// Жертва с тегами (хелпер боевых тестов).
    fn victim(id: u64, tags: Vec<String>) -> crate::world::WorldObject {
        crate::world::WorldObject {
            id,
            name: "жертва".into(),
            parent: None,
            tags,
            health: None,
            layer: 0,
            local: glam::Mat4::IDENTITY,
            physics: None,
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: glam::Mat4::IDENTITY,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        }
    }

    // ── Оружие (этап 46): боезапас, кулдаун, перезарядка, FX ──

    /// Round-trip нод оружия: параметры сериализуются, кебаб-имена.
    #[test]
    fn weapon_nodes_round_trip_and_compile() {
        let mut g = BehaviorGraph::new("винтовка");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "fire".to_string(),
                },
            ),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::Weapon {
                    damage: 34.0,
                    rpm: 400.0,
                    magazine: 12.0,
                    reserve: 48.0,
                    reload_time: 1.2,
                    spread_deg: 1.0,
                    tracer: true,
                    fx: Default::default(),
                },
            ),
            n(
                3,
                400.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "reload".to_string(),
                },
            ),
            n(4, 560.0, 0.0, BgNodeKind::Reload),
        ];
        assert!(g.compile().is_ok());
        let text = g.to_geb_string().unwrap();
        for (kind, param) in [
            ("kind: weapon", "magazine: 12.0"),
            ("kind: reload", "tracer: true"),
        ] {
            assert!(text.contains(kind), "{kind}: {text}");
            assert!(text.contains(param), "{param}: {text}");
        }
        assert_eq!(BehaviorGraph::from_geb_str(&text).unwrap(), g);
    }

    /// Обратная совместимость .geb: граф, записанный до появления блока fx
    /// (поля Weapon без fx), читается с дефолтами — прежними литералами
    /// exec-ветки (имена «Трейсер»/«Вспышка», толщина 0.012 и т.д.).
    #[test]
    fn weapon_fx_old_geb_without_fx_block_loads_former_literals() {
        let kind: BgNodeKind = serde_yaml_ng::from_str(
            "kind: weapon\n\
             damage: 34.0\n\
             rpm: 400.0\n\
             magazine: 12.0\n\
             reserve: 48.0\n\
             reload_time: 1.2\n\
             spread_deg: 0.8\n\
             tracer: true\n",
        )
        .unwrap();
        let BgNodeKind::Weapon { fx, .. } = kind else {
            panic!("kind weapon")
        };
        assert_eq!(fx, WeaponFx::default());
        assert_eq!(fx.tracer_name, "Трейсер");
        assert_eq!(fx.flash_name, "Вспышка");
        assert_eq!(fx.tracer_mesh, "procedural:cube");
        assert_eq!(fx.tracer_thickness, 0.012);
        assert_eq!(fx.tracer_lifetime, 0.05);
        assert_eq!(fx.flash_lifetime, 0.03);
        assert_eq!(fx.muzzle_right, 0.12);
        assert_eq!(fx.muzzle_down, 0.08);
    }

    /// Кастомные поля fx ноды Weapon доезжают до спавна: выстрел спавнит
    /// объекты с заданными именами (а не дефолтными «Трейсер»/«Вспышка»).
    #[test]
    fn weapon_fx_custom_names_reach_spawned_objects() {
        let (mut world, id) = world_with_object();
        world.instances.push(physics_floor(500));
        world.start_play();

        let mut g = BehaviorGraph::new("кастом-fx");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "fire".to_string(),
                },
            ),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::Weapon {
                    damage: 30.0,
                    rpm: 60.0,
                    magazine: 3.0,
                    reserve: 9.0,
                    reload_time: 1.0,
                    spread_deg: 0.0,
                    tracer: true,
                    fx: WeaponFx {
                        tracer_name: "тест-трейсер".into(),
                        flash_name: "тест-вспышка".into(),
                        ..Default::default()
                    },
                },
            ),
            n(
                3,
                0.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 5.0, 0.0],
                },
            ),
            n(
                4,
                160.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, -1.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let mut input = InputState::default();
        input.set_action("fire", true);
        run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
        assert!(rt.weapon_fired, "выстрел прошёл");
        assert!(
            world.instances.iter().any(|o| o.name == "тест-трейсер"),
            "трейсер заспавнен с кастомным именем"
        );
        assert!(
            world.instances.iter().any(|o| o.name == "тест-вспышка"),
            "вспышка заспавнена с кастомным именем"
        );
    }

    /// Выстрел по полу: урон наносится, магазин пустеет, HUD-дисплей
    /// обновляется у тега «player»; кулдаун rpm глушит второй выстрел
    /// в том же кадре времени.
    #[test]
    fn weapon_shoots_consumes_ammo_and_respects_rpm() {
        use graphon_physics::{BodyKind, BodyParams, ColliderKind};
        let floor_trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
        let (mut world, id) = world_with_object();
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == id) {
            o.tags = vec!["player".into()];
        }
        world.instances.push(crate::world::WorldObject {
            id: 500,
            name: "пол".into(),
            parent: None,
            tags: Vec::new(),
            health: Some(100.0),
            layer: 0,
            local: floor_trs,
            physics: Some(BodyParams {
                kind: BodyKind::Static,
                collider: ColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: floor_trs,
                prev_transform: floor_trs,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        world.start_play();

        let mut g = BehaviorGraph::new("пистолет");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "fire".to_string(),
                },
            ),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::Weapon {
                    damage: 30.0,
                    rpm: 60.0, // 1 выстрел/сек — кулдаун больше тестовой паузы
                    magazine: 3.0,
                    reserve: 9.0,
                    reload_time: 1.0,
                    spread_deg: 0.0,
                    tracer: true,
                    fx: Default::default(),
                },
            ),
            n(
                3,
                0.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 5.0, 0.0],
                },
            ),
            n(
                4,
                160.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, -1.0, 0.0],
                },
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1), // откуда
            e(4, 0, 2, 2), // взгляд вниз
        ];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);

        // Выстрел 1 (t=0): попадание в пол, магазин 3→2, урон 30.
        let mut input = InputState::default();
        input.set_action("fire", true);
        run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
        assert!(rt.weapon_fired, "первый выстрел прошёл");
        assert_eq!(world.entity_health(500), Some((70.0, 100.0)));
        assert_eq!(
            world.play_ammo_display,
            Some((2.0, 9.0)),
            "HUD: магазин/запас"
        );
        assert!(!world.play_fx.is_empty(), "трейсер и вспышка заспавнены");

        // Выстрел 2 сразу (t+1/60): кулдаун rpm=60 (1 c) не вышел — мимо.
        input.set_action("fire", false);
        input.end_frame();
        input.set_action("fire", true);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert!(!rt.weapon_fired, "кулдаун держит");
        assert_eq!(world.entity_health(500), Some((70.0, 100.0)));

        // Через секунду — выстрел проходит (t=1.1).
        input.set_action("fire", false);
        input.end_frame();
        input.set_action("fire", true);
        run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 1.1);
        assert!(rt.weapon_fired, "после кулдауна стреляет");
        assert_eq!(world.entity_health(500), Some((40.0, 100.0)));
        assert_eq!(world.play_ammo_display, Some((1.0, 9.0)));
    }

    /// Пустой магазин: выстрел не проходит, перезарядка стартует сама
    /// (или по R), лениво завершается следующим exec — боезапас перекидывается.
    #[test]
    fn weapon_reloads_from_reserve() {
        let (mut world, id) = world_with_object();
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == id) {
            o.tags = vec!["player".into()];
        }
        world.start_play();
        let mut g = BehaviorGraph::new("магазин");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "fire".to_string(),
                },
            ),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::Weapon {
                    damage: 1.0,
                    rpm: 6000.0,
                    magazine: 1.0,
                    reserve: 5.0,
                    reload_time: 0.5,
                    spread_deg: 0.0,
                    tracer: false,
                    fx: Default::default(),
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let mut input = InputState::default();

        // Выстрел 1: единственный патрон уходит.
        input.set_action("fire", true);
        run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
        assert!(rt.weapon_fired);
        assert_eq!(world.play_ammo_display, Some((0.0, 5.0)));

        // Выстрел 2: магазин пуст — сама перезарядка (0.5 c), выстрела нет.
        input.set_action("fire", false);
        input.end_frame();
        input.set_action("fire", true);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert!(!rt.weapon_fired, "перезарядка идёт — не стреляет");
        let reloading = rt.weapons[&2].reload_until;
        assert!(reloading > 1.0 / 60.0, "таймер перезарядки заведён");

        // Выстрел 3 ПОСЛЕ перезарядки: ленивое завершение докинуло патрон
        // из запаса (5→4), выстрел проходит.
        input.set_action("fire", false);
        input.end_frame();
        input.set_action("fire", true);
        run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 1.0);
        assert!(rt.weapon_fired, "после перезарядки стреляет");
        assert_eq!(
            world.play_ammo_display,
            Some((0.0, 4.0)),
            "5-1 выстрел-1 в стволе"
        );
    }

    /// Нода Reload (R): начинается перезарядка неполного магазина; полный
    /// или без запаса — нет.
    #[test]
    fn reload_node_starts_manual_reload() {
        let (mut world, id) = world_with_object();
        world.start_play();
        let mut g = BehaviorGraph::new("перезарядка");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnKey {
                    action: "reload".to_string(),
                },
            ),
            n(2, 160.0, 0.0, BgNodeKind::Reload),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::Weapon {
                    damage: 1.0,
                    rpm: 6000.0,
                    magazine: 10.0,
                    reserve: 4.0,
                    reload_time: 1.0,
                    spread_deg: 0.0,
                    tracer: false,
                    fx: Default::default(),
                },
            ),
            n(
                4,
                0.0,
                200.0,
                BgNodeKind::OnKey {
                    action: "fire".to_string(),
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(4, 0, 3, 0)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let mut input = InputState::default();

        // Один выстрел: магазин 9/10 — неполный.
        input.set_action("fire", true);
        run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
        assert_eq!(rt.weapons[&3].in_mag, 9.0);

        // R: перезарядка стартует (неполный магазин + есть запас).
        input.end_frame();
        input.set_action("reload", true);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        assert!(
            rt.weapons[&3].reload_until > 1.0 / 60.0,
            "R начал перезарядку"
        );
        // Докидывается минимум из (пустое место, запас): 1 патрон, 4→3.
        rt.weapons.get_mut(&3).unwrap().reload_until = 0.0; // время вышло
        input.set_action("fire", false);
        input.end_frame();
        input.set_action("fire", true);
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        let st = rt.weapons[&3];
        // Ленивое завершение докинуло 1 (9→10) и exec тут же выстрелил
        // (10→9): наблюдаемое — запас 4→3.
        assert_eq!(st.in_mag, 9.0, "докинуто и тут же выстрелено");
        assert_eq!(st.reserve, 3.0, "из запаса взят 1");
    }

    /// FX (46): spawn_fx_object вне Play — no-op; в Play — деспавн по
    /// истечении lifetime.
    #[test]
    fn fx_objects_expire_by_lifetime() {
        let (mut world, _) = world_with_object();
        let trs = glam::Mat4::IDENTITY;
        assert!(
            world
                .spawn_fx_object("мимо", "procedural:cube", trs, 0.1)
                .is_none(),
            "вне Play"
        );
        world.start_play();
        let id = world
            .spawn_fx_object("вспышка", "procedural:cube", trs, 0.1)
            .unwrap();
        assert!(world.instances.iter().any(|o| o.id == id));
        let fx = world.instances.iter().find(|o| o.id == id).unwrap();
        assert!(fx.instance.material.emissive_intensity > 0.0, "FX светится");
        assert!(!fx.instance.cast_shadows, "FX без теней");
        // Тики за горизонт lifetime (0.1 c) — объект исчез.
        for _ in 0..20 {
            world.update(1.0 / 60.0);
        }
        assert!(!world.instances.iter().any(|o| o.id == id), "FX истёк");
    }

    /// Viewmodel (46): объект с тегом «viewmodel» в Play каждый кадр
    /// прижат к камере (базис × оффсет), вне Play — тронут не был.
    #[test]
    fn viewmodel_follows_play_camera() {
        let (mut world, _) = world_with_object();
        let vid = 4243u64;
        world.instances.push(victim(vid, vec!["viewmodel".into()]));
        let offset = glam::Mat4::from_translation(glam::vec3(0.25, -0.2, -0.5));
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == vid) {
            o.local = offset;
        }
        world.start_play();
        world.play_cam.pos = glam::vec3(10.0, 2.0, -3.0);
        world.play_cam.yaw = 1.0;
        world.play_cam.pitch = -0.15;
        world.update(1.0 / 60.0);
        let expected = crate::world::camera_basis(
            world.play_cam.pos,
            world.play_cam.yaw,
            world.play_cam.pitch,
        ) * offset;
        let m = world
            .instances
            .iter()
            .find(|o| o.id == vid)
            .unwrap()
            .instance
            .transform;
        for c in 0..4 {
            for r in 0..4 {
                assert!(
                    (m.col(c)[r] - expected.col(c)[r]).abs() < 1e-4,
                    "viewmatrix [{c}][{r}]: {} vs {}",
                    m.col(c)[r],
                    expected.col(c)[r]
                );
            }
        }
        // Обычный объект не двигался.
        let plain = world
            .instances
            .iter()
            .find(|o| o.id == 4242)
            .unwrap()
            .instance
            .transform;
        assert_eq!(plain, glam::Mat4::IDENTITY, "без тега — без принуждения");
    }

    // ── Враги и AI (этап 47): Chase, спавн актёров, смерть игрока ──

    /// Round-trip Chase и расширенного SpawnObject; старый файл SpawnObject
    /// без новых полей читается дефолтами.
    #[test]
    fn chase_and_spawn_round_trip() {
        let mut g = BehaviorGraph::new("волна");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::Chase {
                    target_tag: "player".into(),
                    speed: 2.2,
                    attack_range: 1.7,
                    attack_damage: 10.0,
                    attack_rate: 1.0,
                    radius: 0.4,
                    half_height: 0.5,
                },
            ),
            n(
                3,
                160.0,
                220.0,
                BgNodeKind::SpawnObject {
                    mesh: "procedural:cube".into(),
                    script: Some("behaviors/chase.geb".into()),
                    health: Some(30.0),
                    collider: true,
                },
            ),
        ];
        assert!(g.compile().is_ok());
        let text = g.to_geb_string().unwrap();
        assert!(text.contains("kind: chase"), "кебаб chase: {text}");
        assert!(
            text.contains("target_tag: player"),
            "тег-параметр (поле snake_case)"
        );
        assert_eq!(BehaviorGraph::from_geb_str(&text).unwrap(), g);
        // Старый файл (этап 23b) без script/health/collider — дефолты.
        let legacy = "version: 1\nname: старый\nnodes:\n- id: 1\n  pos: [0.0, 0.0]\n  kind: spawn-object\n  mesh: procedural:cube\n";
        let back = BehaviorGraph::from_geb_str(legacy).expect("старый читается");
        match &back.nodes[0].kind {
            BgNodeKind::SpawnObject {
                mesh,
                script,
                health,
                collider,
            } => {
                assert_eq!(mesh, "procedural:cube");
                assert!(script.is_none() && health.is_none() && !collider);
            }
            other => panic!("не SpawnObject: {other:?}"),
        }
    }

    /// Chase: враг идёт к ближайшему «player» и бьёт в радиусе с кулдауном.
    #[test]
    fn chase_moves_then_attacks_with_cooldown() {
        let (mut world, _) = world_with_object();
        // Физика обязательна: chase идёт через bg_move_character.
        world.instances.push(physics_floor(600));
        world.start_play();
        // Игрок на (0,1.2,3), HP 100.
        world.instances.push(victim(700, vec!["player".into()]));
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == 700) {
            o.instance.transform = glam::Mat4::from_translation(glam::vec3(0.0, 1.2, 3.0));
            o.local = o.instance.transform;
        }
        world.play_hp.insert(700, (100.0, 100.0));
        // Враг в 2 м по X.
        let enemy = 701u64;
        world.instances.push(victim(enemy, vec!["enemy".into()]));
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == enemy) {
            o.instance.transform = glam::Mat4::from_translation(glam::vec3(2.0, 1.2, 3.0));
            o.local = o.instance.transform;
        }
        world.play_hp.insert(enemy, (30.0, 30.0));

        let mut g = BehaviorGraph::new("зомби");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::Chase {
                    target_tag: "player".into(),
                    speed: 2.0,
                    attack_range: 1.7,
                    attack_damage: 10.0,
                    attack_rate: 1.0,
                    radius: 0.4,
                    half_height: 0.5,
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();

        // Кадр 1: дистанция 2.0 > 1.7 — шаг к игроку (2.0*dt = 0.033).
        run(
            &mut world,
            enemy,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );
        let pos = world.bg_self_pos(enemy).unwrap();
        assert!(pos.x < 1.99, "враг сблизился: {pos:?}");
        assert_eq!(
            world.entity_health(700),
            Some((100.0, 100.0)),
            "дальше радиуса — без удара"
        );

        // Телепорт вплотную: удар 10 HP, повторный в тот же миг — кулдаун.
        world.bg_set_position(enemy, glam::vec3(0.5, 1.2, 3.0));
        run(
            &mut world,
            enemy,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            2.0 / 60.0,
        );
        assert_eq!(world.entity_health(700), Some((90.0, 100.0)), "первый удар");
        run(
            &mut world,
            enemy,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            3.0 / 60.0,
        );
        assert_eq!(
            world.entity_health(700),
            Some((90.0, 100.0)),
            "кулдаун держит"
        );
        // Секунда спустя — снова бьёт.
        run(
            &mut world,
            enemy,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.2,
        );
        assert_eq!(
            world.entity_health(700),
            Some((80.0, 100.0)),
            "кулдаун вышел"
        );
    }

    /// Спавн актёра: скрипт компилируется немедленно (тикается), HP в
    /// боевом пуле, капсула-коллайдер ловит хитскан.
    #[test]
    fn spawn_object_attaches_script_health_collider() {
        use graphon_physics::BodyKind;
        let (mut world, id) = world_with_object();
        world.instances.push(physics_floor(600));
        world.start_play();
        let mut g = BehaviorGraph::new("вызов");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(
                2,
                160.0,
                0.0,
                BgNodeKind::SpawnObject {
                    mesh: "procedural:cube".into(),
                    // Абсолютный путь от манифеста крейта: cwd у процесса
                    // один, параллельные cwd-тесты уводят относительные пути.
                    script: Some(
                        concat!(
                            env!("CARGO_MANIFEST_DIR"),
                            "/../../assets/behaviors/chase.geb"
                        )
                        .into(),
                    ),
                    health: Some(25.0),
                    collider: true,
                },
            ),
            // Спавн над полом: капсула актёра не пересекается с его телом.
            n(
                3,
                0.0,
                200.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 1.5, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            1.0 / 60.0,
        );

        let spawned = world
            .instances
            .iter()
            .find(|o| o.name == "Скрипт: procedural:cube")
            .map(|o| o.id)
            .expect("актёр заспавнен");
        assert_eq!(
            world.entity_health(spawned),
            Some((25.0, 25.0)),
            "HP в боевом пуле"
        );
        assert!(
            world.has_behavior(spawned),
            "chase-скрипт скомпилирован и тикается"
        );
        // Коллайдер: луч в капсулу попадает, тело кинематическое, форма капсула.
        let pos = world.bg_self_pos(spawned).unwrap();
        assert!((pos.y - 1.5).abs() < 1e-4, "спавн по пину позиции: {pos:?}");
        let hit = world.cast_ray(pos + glam::vec3(3.0, 0.0, 0.0), glam::Vec3::NEG_X, 10.0);
        let (hit_id, _, _) = hit.expect("капсула ловит луч");
        assert_eq!(hit_id, spawned);
        assert_eq!(
            world.body_kind(hit_id),
            Some(BodyKind::Kinematic),
            "тело актёра кинематическое"
        );
        assert!(world.collider_is_capsule(hit_id), "коллайдер — капсула");
    }

    /// Смерть игрока: player_dead, HUD-флаги; урон игроку от врага через
    /// apply_damage не деспавнит сущность.
    #[test]
    fn player_death_flag() {
        let (mut world, id) = world_with_object();
        if let Some(o) = world.instances.iter_mut().find(|o| o.id == id) {
            o.tags = vec!["player".into()];
        }
        world.playing = true;
        world.play_hp.insert(id, (5.0, 100.0));
        assert!(!world.player_dead());
        assert!(world.apply_damage(id, 5.0, 0), "игрок умер");
        assert!(world.player_dead());
        assert!(
            world.instances.iter().any(|o| o.id == id),
            "сущность жива (экран смерти)"
        );
        assert_eq!(world.player_health(), Some((0.0, 100.0)));
    }

    // ── Полиш (этап 48): mesh-коллайдер, стойка, декали попаданий ──

    /// Mesh-коллайдер (48): start_play строит TriMesh из CPU-меша ноды —
    /// луч в наклонную грань попадает точно, add_body для Mesh без данных
    /// не паникует.
    #[test]
    fn mesh_collider_hits_exact_geometry() {
        use graphon_physics::{BodyKind, BodyParams, ColliderKind};
        let (mut world, _) = world_with_object();
        let id = 800u64;
        world.instances.push(crate::world::WorldObject {
            id,
            name: "меш-уровень".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0)),
            physics: Some(BodyParams {
                kind: BodyKind::Static,
                collider: ColliderKind::Mesh,
                mass: 1.0,
                ..Default::default()
            }),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0)),
                prev_transform: glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0)),
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        world.start_play();
        // Куб scale 2: грань на x=1. Луч параллельно земле (y=0 — внутри
        // куба по Y, грани X ловят).
        let hit = world.cast_ray(glam::vec3(5.0, 0.0, 0.0), glam::Vec3::NEG_X, 20.0);
        let (hit_id, t, normal) = hit.expect("меш ловит луч");
        assert_eq!(hit_id, id);
        assert!((t - 4.0).abs() < 1e-3, "грань x=1 с масштабом 2: t={t}");
        assert!(normal.x > 0.99, "нормаль наружу +X: {normal:?}");
        // Мимо меша — промах (тело одно).
        assert!(
            world
                .cast_ray(glam::vec3(5.0, 5.0, 0.0), glam::Vec3::NEG_X, 20.0)
                .is_none(),
            "выше куба — промах"
        );
    }

    /// Стойка (48): пины радиуса/полувысоты MoveCharacter доходят до
    /// контроллера (присед меняет капсулу на лету).
    #[test]
    fn move_character_pins_change_capsule() {
        use graphon_physics::{BodyKind, BodyParams, ColliderKind};
        let (mut world, id) = world_with_object();
        // Узкий лаз: пол-блок сверху с зазором 0.9 — стоящая капсула
        // (полувысота 0.5) не пролезает, присевшая (0.25) — да.
        let ceil_trs = glam::Mat4::from_translation(glam::vec3(0.0, 1.4, 0.0))
            * glam::Mat4::from_scale(glam::vec3(4.0, 1.0, 4.0));
        world.instances.push(crate::world::WorldObject {
            id: 900,
            name: "потолок".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: ceil_trs,
            physics: Some(BodyParams {
                kind: BodyKind::Static,
                collider: ColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: ceil_trs,
                prev_transform: ceil_trs,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        world.start_play();
        let mut g = BehaviorGraph::new("присед");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::MoveCharacter),
            n(
                3,
                0.0,
                160.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.03, 0.0, 0.0],
                },
            ),
            n(4, 160.0, 160.0, BgNodeKind::ConstantScalar { value: 0.2 }),
            n(5, 320.0, 160.0, BgNodeKind::ConstantScalar { value: 0.15 }),
        ];
        // Сдвиг по X под потолок с зазором: полувысота 0.15 → капсула
        // проходит; дефолт 0.5 — остановился бы потолком.
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2), e(5, 0, 2, 3)];
        let plan = g.compile().unwrap();
        let mut rt = BgRuntime::from_graph(&g);
        let input = InputState::default();
        for i in 1..=30 {
            run(
                &mut world,
                id,
                &plan,
                &mut rt,
                &input,
                &[],
                1.0 / 60.0,
                i as f32 / 60.0,
            );
        }
        let pos = world.bg_self_pos(id).unwrap();
        assert!(
            pos.x > 0.5,
            "присевшая капсула (0.2/0.15) прошла под потолком: x={pos:?}"
        );
    }

    /// Декали попаданий (48): выстрел по полу оставляет декаль в точке
    /// хита, ось Y — по нормали; лимит 64 не даёт копиться бесконечно.
    #[test]
    fn weapon_leaves_hit_decal() {
        use graphon_physics::{BodyKind, BodyParams, ColliderKind};
        let floor_trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
        let (mut world, _id) = world_with_object();
        world.instances.push(physics_floor(600));
        world.instances.push(crate::world::WorldObject {
            id: 601,
            name: "стена".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: floor_trs,
            physics: Some(BodyParams {
                kind: BodyKind::Static,
                collider: ColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            behavior_graph: None,
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: floor_trs,
                prev_transform: floor_trs,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
        });
        world.start_play();
        let before = world.decals.len();
        // Прямой вызов API (нода Weapon зовёт его на каждом хите).
        world.spawn_hit_decal(glam::vec3(1.0, 0.5, 0.0), glam::Vec3::Y);
        assert_eq!(world.decals.len(), before + 1);
        let d = world.decals.last().unwrap();
        // Ось Y базиса декали — нормаль попадания (столбец 1; масштаб
        // 0.12 сидит в длине — сравниваем направление).
        let axis = d.snapshot.model.y_axis.truncate().normalize_or_zero();
        assert!(axis.y > 0.99, "декаль смотрит по нормали: {axis:?}");
        // Лимит: расстрелять 300 раз — не больше капа рендера (50a, 256).
        for i in 0..300 {
            world.spawn_hit_decal(glam::vec3(i as f32 * 0.1, 0.5, 0.0), glam::Vec3::Y);
        }
        assert_eq!(
            world.decals.len(),
            graphon_render::snapshot::MAX_DECALS,
            "старые декали вытесняются"
        );
    }

    /// Анимация огней двумя вариантами: (1) .geb прямо на огне, (2) пустышка
    /// спавнит свет нодой SpawnLight и анимирует его по выходу «свет».
    /// Оба тикают в Play: огонь ходит по кругу вокруг точки старта.
    #[test]
    fn light_animation_orbit_and_spawner() {
        // Ассеты резолвятся от CWD (воркспейс у редактора) — тест живёт в
        // каталоге пакета, читаем по манифест-пути. Заодно меты создаются.
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/behaviors");
        let load = |name: &str| -> (u64, BehaviorGraph) {
            let file = base.join(name);
            crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::BehaviorGraph)
                .expect("meta .geb");
            let text = std::fs::read_to_string(&file).unwrap();
            let g = BehaviorGraph::from_geb_str(&text).unwrap();
            g.compile().expect("граф компилируется");
            let uid = crate::asset_ids::read_meta(&file).unwrap().uid;
            (uid, g)
        };

        // Вариант 1: скрипт на самом огне — орбита r=1.6 вокруг стартовой
        // позиции (свет в (0,0,0)).
        let mut world = World::new();
        world.lights.clear();
        let (uid, graph) = load("light_orbit.geb");
        world.behavior_graphs.insert(uid, graph);
        world.lights.push(crate::world::PointLight {
            behavior_graph: Some(uid),
            ..Default::default()
        });
        world.start_play();
        let p0 = world.lights[0].position();
        world.update(1.0 / 60.0);
        let p1 = world.lights[0].position();
        assert!(
            (p1 - p0).length() > 0.5,
            "огонь с .geb сдвинулся: {p0:?} → {p1:?}"
        );
        world.update(0.5);
        let p2 = world.lights[0].position();
        assert!(
            ((p2 - p0).length() - 1.6).abs() < 0.1,
            "орбита радиуса 1.6 вокруг старта: {p2:?}"
        );
        world.stop_play();

        // Вариант 2: пустышка с .geb спавнит свет и анимирует его.
        let mut world = World::new();
        world.lights.clear();
        world.groups.clear();
        let (uid, graph) = load("light_spawner.geb");
        world.behavior_graphs.insert(uid, graph);
        world.groups.push(crate::world::GroupNode {
            behavior_graph: Some(uid),
            ..Default::default()
        });
        world.start_play();
        assert_eq!(world.lights.len(), 0, "до первого тика спавна нет");
        let center = world.groups[0].transform.w_axis.truncate();
        world.update(1.0 / 60.0);
        assert_eq!(world.lights.len(), 1, "SpawnLight заспавнил свет");
        let spawned = world.lights[0].position();
        world.update(0.5);
        let moved = world.lights[0].position();
        assert!(
            (moved - spawned).length() > 0.3,
            "заспавненный огонь анимируется: {spawned:?} → {moved:?}"
        );
        assert!(
            ((moved - center).length() - 2.0).abs() < 0.1,
            "орбита радиуса 2.0 вокруг пустышки: {moved:?}"
        );
    }

    // ── Отладчик: трассировка исполнения ──

    /// Граф отладчика: OnUpdate → Branch(Time < 3) → да: Delay(0.5) → Rotate.
    fn trace_graph() -> BehaviorGraph {
        let mut g = BehaviorGraph::new("трассировка");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 40.0, BgNodeKind::Branch),
            n(
                3,
                340.0,
                0.0,
                BgNodeKind::Compare {
                    op: CompareOp::Less,
                },
            ),
            n(4, 340.0, 160.0, BgNodeKind::ConstantScalar { value: 3.0 }),
            n(5, 340.0, 260.0, BgNodeKind::Time),
            n(6, 520.0, 20.0, BgNodeKind::Delay { seconds: 0.5 }),
            n(7, 700.0, 20.0, BgNodeKind::Rotate),
            n(8, 520.0, 200.0, BgNodeKind::ConstantVec3 {
                value: [0.0, 67.5, 0.0],
            }),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // OnUpdate → пуск Branch
            e(5, 0, 3, 0), // Time → a
            e(4, 0, 3, 1), // 3.0 → b
            e(3, 0, 2, 1), // Less → условие
            e(2, 0, 6, 0), // да → Delay
            e(6, 0, 7, 0), // продолжение Delay → Rotate
            e(8, 0, 7, 1), // [0, 67.5, 0] → градусы
        ];
        g
    }

    /// Трассировка пишет fired/пин-значения/журнал под флагом и молчит
    /// без него; Delay даёт DelaySchedule сейчас и DelayResume позже.
    #[test]
    fn trace_records_only_under_flag() {
        let (mut world, id) = world_with_object();
        let plan = trace_graph().compile().unwrap();
        let mut rt = BgRuntime::from_graph(&plan.graph);
        let input = InputState::default();
        let ctx = |t: f32, trace: bool| BgCtx {
            dt: 1.0 / 60.0,
            play_time: t,
            input: &input,
            events: &[],
            trace,
        };

        tick(&mut world, id, &plan, &mut rt, &ctx(0.0, true));
        // Активация OnUpdate, exec Branch и Delay (exec_node пишет и для
        // latent-ноды), Rotate ждёт созревания.
        assert_eq!(rt.trace.tick, 1);
        let kinds: Vec<_> = rt.trace.events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                BgTraceEventKind::Activated,
                BgTraceEventKind::Exec,
                BgTraceEventKind::Exec,
                BgTraceEventKind::DelaySchedule(0.5),
            ],
            "журнал первого тика: OnUpdate → Branch → Delay(Schedule)"
        );
        assert_eq!(rt.trace.fired[&2].count, 1, "Branch исполнился раз");
        assert_eq!(rt.trace.fired[&6].count, 1, "Delay исполнился раз");
        assert!(!rt.trace.fired.contains_key(&7), "Rotate ещё не тикал");
        // Значения: выход константы, условие Branch, вход градусов Rotate.
        assert_eq!(rt.trace.pin_values[&(4, false, 0)], BgValue::F32(3.0));
        assert_eq!(rt.trace.pin_values[&(2, true, 1)], BgValue::Bool(true));
        assert_eq!(rt.trace.fired[&2].tick, 1);
        // Rotate ещё не исполнялся — значение входа не записано.
        assert!(!rt.trace.pin_values.contains_key(&(7, true, 1)));

        // Тик без флага (на свежем рантайме — он всё равно исполнил бы граф
        // и спланировал ещё один Delay): трассировка молчит полностью.
        let mut rt2 = BgRuntime::from_graph(&plan.graph);
        tick(&mut world, id, &plan, &mut rt2, &ctx(0.1, false));
        assert!(
            rt2.trace.events.is_empty()
                && rt2.trace.fired.is_empty()
                && rt2.trace.pin_values.is_empty(),
            "без флага трассировка не пишется"
        );
        assert_eq!(rt2.pending.len(), 1, "исполнение под выключенным флагом шло");

        // Второй тик основного рантайма (0.6 с): созревший Delay идёт ДО
        // свежей активации OnUpdate — журнал: resume → Rotate, затем новый
        // виток OnUpdate → Branch → Delay.
        tick(&mut world, id, &plan, &mut rt, &ctx(0.6, true));
        assert_eq!(rt.trace.tick, 2);
        assert_eq!(rt.trace.fired[&7].count, 1, "Rotate дотикал по Delay");
        assert_eq!(rt.trace.fired[&7].at, 0.6);
        let kinds: Vec<_> = rt.trace.events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                BgTraceEventKind::Activated,
                BgTraceEventKind::Exec,
                BgTraceEventKind::Exec,
                BgTraceEventKind::DelaySchedule(0.5),
                BgTraceEventKind::DelayResume,
                BgTraceEventKind::Exec,
                BgTraceEventKind::Activated,
                BgTraceEventKind::Exec,
                BgTraceEventKind::Exec,
                BgTraceEventKind::DelaySchedule(0.5),
            ],
            "тик 0.6с: resume → Rotate, затем свежий OnUpdate → Branch → Delay"
        );
        assert_eq!(
            rt.trace.pin_values[&(7, true, 1)],
            BgValue::Vec3([0.0, 67.5, 0.0]),
            "значение на входе градусов записалось"
        );
    }

    /// Короткие строки значений для подписей у пинов оверлея.
    #[test]
    fn format_bg_value_short() {
        assert_eq!(format_bg_value(&BgValue::F32(3.14159)), "3.14");
        assert_eq!(format_bg_value(&BgValue::Bool(true)), "✓");
        assert_eq!(format_bg_value(&BgValue::Bool(false)), "✗");
        assert_eq!(
            format_bg_value(&BgValue::Vec3([1.0, 2.25, -3.0])),
            "(1.0, 2.2, -3.0)"
        );
        assert_eq!(format_bg_value(&BgValue::Entity(42)), "#42");
    }
}
