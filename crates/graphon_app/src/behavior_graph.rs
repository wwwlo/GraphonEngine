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

/// Имя переменной здоровья по умолчанию (боевой слой на переменных
/// графа): Damage/Heal/SetHealth/GetHealth/Weapon/Chase пишут и читают
/// её у цели; своя «hp» объявляется переменной F32 в .geb.
fn default_hp_var() -> String {
    "hp".into()
}

/// Строка не пишется в .geb, если это дефолтное имя переменной здоровья.
fn is_default_hp_var(s: &String) -> bool {
    s == "hp"
}

/// Payload пользовательского события (`GameEvent::Custom`): то, что
/// «Отправить событие» положила в шину и «При событии» отдаёт на
/// data-выходах. Имя не хранится — нода фильтрует по нему при активации.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BgCustomData {
    pub sender: u64,
    pub f32: f32,
    pub flag: bool,
    pub vec3: [f32; 3],
    pub entity: u64,
}

/// Дефолт множителя фейдов машин (нода «Машина: темп фейдов»): штатный
/// темп — как без ноды (поле мира инициализируется тем же значением).
fn default_machine_fade_scale() -> f32 {
    1.0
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

/// false не пишется в .geb (skip_serializing_if для флагов нод): старые
/// тексты без нового поля читаются и переписываются без изменений.
fn is_false(b: &bool) -> bool {
    !*b
}

/// Дефолт флага-включения ноды (Ragdoll и дальше): true не пишется
/// через skip — см. [`is_false`]; отдельный хелпер нужен serde(default).
fn default_true() -> bool {
    true
}

/// true не пишется в .geb (дефолт флага-включения — см. [`default_true`]).
fn is_true(b: &bool) -> bool {
    *b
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
    /// Сущность умерла (этап 45): переменная здоровья (обычно «hp») дошла
    /// до нуля — урон нодой [`BgNodeKind::Damage`]/оружием/Chase через общий
    /// хелпер. Событие видно в кадр смерти; деспавн — только явный:
    /// цепочка OnDeath → Destroy («Удалить») в графе.
    OnDeath,
    /// Сущность получила урон (боевая система на переменных): каждое
    /// попадание по переменной «hp» (не только смерть). Дата-выходы:
    /// источник урона и величина. Броня/реакции — ветка от этой ноды.
    OnDamageTaken,
    /// Пользовательское событие (связь .geb): ловит события ноды
    /// «Отправить событие» по имени (пусто — любое) и адресу (кому 0 —
    /// всем). Дата-выходы: отправитель и четыре слота payload. Механики
    /// общаются без новых нод на Rust: «зона вошёл», «квест выдан»…
    OnEvent {
        #[serde(default)]
        event: String,
    },
    /// Сработало анимационное событие шины (этап 31c). Параметр — индекс
    /// клипа (u32::MAX — любой); фильтр по слою — Branch на выходах позже.
    OnAnimEvent {
        clip: u32,
    },
    /// Запись анимационной машины доиграла до конца (Этап B): не-луп дошёл
    /// до последнего кадра — событие
    /// [`crate::world::GameEvent::MachineFinished`]. Параметр — имя записи
    /// (пусто — любая) — цепочки ударов без гадания по времени: «удар1
    /// доиграл» → играть «удар2».
    OnMachineEvent {
        #[serde(default)]
        entry: String,
    },
    /// Событие клипа записи машины (Этап E): клип-событие (AnimEvent) пришло
    /// с клипа-источника записи — [`crate::world::GameEvent::MachineAnimEvent`].
    /// Фильтры по имени записи и имени события (пусто — любые) — реакции на
    /// маркеры клипа (sidecar .anim.yaml) без гадания по индексу клипа.
    OnMachineAnimEvent {
        #[serde(default)]
        entry: String,
        #[serde(default)]
        event: String,
    },
    /// Маркер записи машины (Этап E): время записи пересекло маркер .geam
    /// (footstep/hit-frame; у лупа — каждый круг) —
    /// [`crate::world::GameEvent::MachineMarker`]. Фильтры по имени записи
    /// и маркера (пусто — любые).
    OnMachineMarker {
        #[serde(default)]
        entry: String,
        #[serde(default)]
        marker: String,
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
    /// сущности). Расширение 47: можно сразу назначить .geb-скрипт
    /// (компилируется в Play немедленно) и кинематическую капсулу-коллайдер
    /// (пули хитскана по ней попадают). Боевая система на переменных:
    /// стартовые значения переменных спавненного графа (например «hp») —
    /// картой params (контракт как у script_params .ges).
    SpawnObject {
        mesh: String,
        #[serde(default)]
        script: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        params: std::collections::BTreeMap<String, BgValue>,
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
    /// «Машина: играть» (.geam, анимационная машина): запись «запись» —
    /// строка в теле ноды (имя записи ассета, назначенного аниматору
    /// цели через поле сцены animation_machine). Цель входит в стек
    /// базового слоя по СВОЕЙ кривой fade_in; остальные активные клипы
    /// гаснут каждый по СВОЕЙ кривой fade_out. Не назначена машина /
    /// нет записи — warn, no-op.
    PlayMachineAnim {
        #[serde(default)]
        entry: String,
    },
    /// «Машина: остановить»: запись гаснет весом →0 по своей кривой
    /// fade_out; остальные активные не трогаются.
    StopMachineAnim {
        #[serde(default)]
        entry: String,
    },
    /// «Машина: назначить» (.geam): привязка ассета к аниматору цели по
    /// rel-пути (загружается в мир при исполнении; битый/отсутствующий —
    /// warn, no-op). Путь в теле ноды — как у PlayNla; снятие — назначение
    /// пустого пути. Сцена хранит привязку в поле animation_machine.
    SetMachine {
        #[serde(default)]
        path: String,
    },
    /// Глобальный темп кроссфейдов машин (Этап C): slow-mo/хит-стоп на тех
    /// же кривых — множитель длительностей fade_in/fade_out .geam
    /// (1.0 — штатно, 0 — мгновенный срез; форма кривых не меняется).
    /// Множитель в теле ноды; действует до следующей установки.
    SetMachineFade {
        #[serde(default = "default_machine_fade_scale")]
        scale: f32,
    },
    /// «Машина: параметр (число)» (.geam, Этап D): пишет float-параметр
    /// графа состояний цели (порт «значение»; «цель» 0 = себя). Имя
    /// параметра — в теле ноды. Параметр виден условиям переходов в том
    /// же кадре (машина тикает до behavior-графов).
    SetMachineParamF32 {
        #[serde(default)]
        param: String,
    },
    /// Булев вариант «Машина: параметр (флаг)»: пишет bool-параметр.
    SetMachineParamBool {
        #[serde(default)]
        param: String,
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
    /// Рантайм-цель ИК-стрипа NLA (.genla, этап 53): имя стрипа — в теле
    /// ноды (как путь у PlayNla), стрип в .genla должен иметь цель
    /// «скрипт» (`target: runtime`). «вкл»=true и «на кого»≠0 — стрип
    /// получает цель-сущность; иначе оверрайд снимается (стрип молча
    /// пропускается, пока цель не задана).
    SetNlaIkTarget {
        #[serde(default)]
        strip: String,
    },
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
    /// Нанести урон цели (этап 45, перенос на переменные графа): вычитание
    /// из f32-переменной здоровья цели (имя — в теле ноды, обычно «hp»);
    /// переход через 0 — события шины Damage (нода «При уроне») и Death
    /// (OnDeath цели). Деспавн — отдельной нодой Destroy.
    Damage {
        #[serde(default = "default_hp_var", skip_serializing_if = "is_default_hp_var")]
        var: String,
    },
    /// Вылечить цель (пара «Урон»): прибавка к переменной здоровья.
    Heal {
        #[serde(default = "default_hp_var", skip_serializing_if = "is_default_hp_var")]
        var: String,
    },
    /// Задать здоровье цели: прямая запись переменной (не вычитание).
    /// Значение ≤ 0 — цель умирает (Death в шину), > 0 — воскрешение
    /// без событий (если граф ещё не уничтожил сущность).
    SetHealth {
        #[serde(default = "default_hp_var", skip_serializing_if = "is_default_hp_var")]
        var: String,
    },
    /// Отправить пользовательское событие (связь .geb): имя + четыре
    /// типизированных слота + адресат («кому» 0 — всем). Событие живёт
    /// шину кадра; «При событии» ловит по имени и адресу. Публикующий
    /// тикает раньше читающего — порядок записей PlayBg важен.
    SendEvent {
        #[serde(default)]
        event: String,
    },
    /// Вызвать другой .geb как подпрограмму (связь графов): немедленное
    /// исполнение в контексте ТЕКУЩЕЙ сущности и текущего кадра; значения
    /// data-входов записываются в переменные вызываемого графа, data-выходы
    /// (порт 2..5) читают те же переменные ПОСЛЕ исполнения — вызов как
    /// функция: входы → переменные, выходы ← переменные (имена — в теле
    /// ноды, пусто — слот не передаётся). Мутации мира из подграфа общие;
    /// кросс-сущностный ответ — через «Отправить событие». Отложенные ноды
    /// (Delay/MoveTo/Weapon) в подграфе не завершатся: подграфы — для
    /// чистой логики. Выход «не удалось» — граф не загрузился/не компилируется.
    RunGraph {
        path: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        f32_var: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        bool_var: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        vec3_var: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        entity_var: String,
    },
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
        /// Переменная здоровья цели, которую бьёт попадание (как у Damage).
        #[serde(default = "default_hp_var", skip_serializing_if = "is_default_hp_var")]
        var: String,
    },
    /// Перезарядить (этап 46): старт перезарядки первой ноды Weapon
    /// графа (завершается лениво — следующим exec оружия).
    Reload,
    /// Преследовать и атаковать (этап 47): движение к ближайшей сущности
    /// с тегом (капсулой, как MoveCharacter), в радиусе — урон с кулдауном.
    /// Лицом к движению разворачивает сам bg_move_character.
    Chase {
        target_tag: String,
        /// Иерархический запрос (семантика префиксов): «ai.enemy» матчит
        /// и «ai.enemy.ranged». Старые .geb без поля — точный режим.
        #[serde(default, skip_serializing_if = "is_false")]
        include_children: bool,
        speed: f32,
        attack_range: f32,
        attack_damage: f32,
        attack_rate: f32,
        radius: f32,
        half_height: f32,
        /// Переменная здоровья цели, которую бьёт атака (как у Damage).
        #[serde(default = "default_hp_var", skip_serializing_if = "is_default_hp_var")]
        var: String,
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
    /// Включить/выключить ragdoll-куклу цели (В2-15): активация переводит
    /// тела костей в dynamic — кукла ведётся физикой, анимация молчит;
    /// деактивация возвращает тела в kinematic, позы костей снова берутся
    /// из аниматора. Флаг в теле ноды; «цель» 0 = себя. Кукла строится
    /// в start_play только для нод сцены с флагом ragdoll (иначе «не
    /// удалось»). Типичная цепочка: «При смерти» → Ragdoll (вкл).
    Ragdoll {
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        active: bool,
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
    /// Текущее здоровье сущности (этап 45, перенос на переменные): чтение
    /// f32-переменной (имя — в теле ноды, обычно «hp») своей или чужой
    /// сущности («у кого» 0 = себя). Нет графа/переменной — 0.
    GetHealth {
        #[serde(default = "default_hp_var", skip_serializing_if = "is_default_hp_var")]
        var: String,
    },
    /// Параметр графа состояний машины (.geam, Этап D) как число: «у кого»
    /// 0 = себя; bool-параметры отдают 1.0/0.0. Нет машины/параметра — 0.
    GetMachineParam {
        #[serde(default)]
        param: String,
    },
    /// Несёт ли сущность тег (этап 45). Тег — параметр ноды (строки в
    /// портах не возят). include_children — матч по префиксу иерархии
    /// («ai.enemy» захватывает «ai.enemy.ranged»); старые .geb без поля
    /// читаются как точный режим.
    HasTag {
        tag: String,
        #[serde(default, skip_serializing_if = "is_false")]
        include_children: bool,
    },
    /// Первая сущность с тегом (этап 45); 0 — таких нет.
    FindByTag {
        tag: String,
        #[serde(default, skip_serializing_if = "is_false")]
        include_children: bool,
    },
    /// Дать тег сущности (динамические теги): цель с входа «цель»
    /// (0 — себя), тег — параметр ноды. Не дублирует: повторный дать
    /// тот же тег — неизменность. Тег сразу виден find_by_tag.
    AddTag {
        tag: String,
    },
    /// Снять тег с сущности (пара «AddTag»): тега не было — no-op.
    RemoveTag {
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
            BgNodeKind::OnDamageTaken => "При уроне",
            BgNodeKind::OnEvent { .. } => "При событии",
            BgNodeKind::OnAnimEvent { .. } => "Событие анимации",
            BgNodeKind::OnMachineEvent { .. } => "Машина: запись доиграла",
            BgNodeKind::OnMachineAnimEvent { .. } => "Машина: событие клипа",
            BgNodeKind::OnMachineMarker { .. } => "Машина: маркер",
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
            BgNodeKind::PlayMachineAnim { .. } => "Машина: играть",
            BgNodeKind::StopMachineAnim { .. } => "Машина: остановить",
            BgNodeKind::SetMachine { .. } => "Машина: назначить",
            BgNodeKind::SetMachineFade { .. } => "Машина: темп фейдов",
            BgNodeKind::SetMachineParamF32 { .. } => "Машина: параметр (число)",
            BgNodeKind::SetMachineParamBool { .. } => "Машина: параметр (флаг)",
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
            BgNodeKind::SetNlaIkTarget { .. } => "Цель IK NLA",
            BgNodeKind::PlaySound { .. } => "Звук: один раз",
            BgNodeKind::Damage { .. } => "Урон",
            BgNodeKind::Heal { .. } => "Лечение",
            BgNodeKind::SetHealth { .. } => "Задать здоровье",
            BgNodeKind::SendEvent { .. } => "Отправить событие",
            BgNodeKind::RunGraph { .. } => "Вызвать граф",
            BgNodeKind::Raycast => "Пустить луч",
            BgNodeKind::Weapon { .. } => "Оружие",
            BgNodeKind::Reload => "Перезарядить",
            BgNodeKind::Chase { .. } => "Преследовать и атаковать",
            BgNodeKind::MoveTo { .. } => "Идти к точке",
            BgNodeKind::Ragdoll { .. } => "Ragdoll",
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
            BgNodeKind::GetHealth { .. } => "Здоровье",
            BgNodeKind::GetMachineParam { .. } => "Машина: параметр (значение)",
            BgNodeKind::HasTag { .. } => "Есть тег",
            BgNodeKind::FindByTag { .. } => "Найти по тегу",
            BgNodeKind::AddTag { .. } => "Дать тег",
            BgNodeKind::RemoveTag { .. } => "Снять тег",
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
}

impl BgNodeKind {

    /// Событие ли нода (источник активации, exec-входа не имеет).
    pub fn is_event(&self) -> bool {
        matches!(
            self,
            BgNodeKind::OnStart
                | BgNodeKind::OnUpdate
                | BgNodeKind::OnKey { .. }
                | BgNodeKind::OnCollision
                | BgNodeKind::OnDeath
                | BgNodeKind::OnDamageTaken
                | BgNodeKind::OnEvent { .. }
                | BgNodeKind::OnAnimEvent { .. }
                | BgNodeKind::OnMachineEvent { .. }
                | BgNodeKind::OnMachineAnimEvent { .. }
                | BgNodeKind::OnMachineMarker { .. }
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


// === этап R8: механический вынос без изменения логики ===
mod ports;
mod exec;
mod exec_nodes;
#[cfg(test)]
mod tests;

pub use exec::{load_asset, tick, BgRuntime};
pub use ports::*;
pub(crate) use exec::*;
