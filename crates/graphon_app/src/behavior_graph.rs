//! Behavior-графы (`.geb`) — app-слой: доменные ноды, мост форматов,
//! реестр. Ядро (модель v2, компиляция, интерпретатор, яровые ноды) —
//! крейт `graphon_behavior`; мир адресуется trait [`BgHost`] вместо
//! прямых `&mut World` в ядре.
//!
//! Граф — событийный, с ДВУМЯ сортами линий: exec-рёбра (порядок действий,
//! как в Blueprint) и data-рёбра (значения). Активация — событие ноды
//! (`on-start`/`on-update`/`on-key`/…); от её exec-выхода интерпретатор
//! идёт по exec-рёбрам, исполняя ноды-действия; data-входы вычисляются
//! лениво в топопорядке (data-подграф ацикличен — проверяет компиляция;
//! циклы потока легальны — их ограничивает лимит шагов).
//!
//! Формат v2: узел = `{id, pos, kind, params}` — карта параметров по
//! схеме вида из реестра. v1 (flattened-поля serde-enum [`BgNodeKind`])
//! читается мостом [`load_geb_str`] и переписывается в v2 при первом
//! сохранении.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

// ─── Реэкспорт ядра (фасад: потребители app не переезжают) ───────────────

pub use graphon_behavior::cx::{
    eval_in, eval_in_bool, eval_in_entity, eval_in_f32, eval_in_vec3, eval_out,
};
pub use graphon_behavior::nav_nodes::run_graph_signature;
pub use graphon_behavior::runtime::tick;
pub use graphon_behavior::save::{apply_runtime_save, save_runtime, BgLocalSave, BgRuntimeSave};
pub use graphon_behavior::{
    core_registry, data_in, data_out, exec_port, format_bg_value, BehaviorGraph, BgBreakpoint,
    BgCharacterMove, BgCharacterSettings, BgCommand, BgDebugSnapshot, BgDebugger,
    BgDetailedNavPath, BgDetailedNavPathResult, BgEdge, BgError, BgEvent, BgFiredInfo, BgFrame,
    BgHalt, BgHost, BgInput, BgInstanceSnapshot, BgLocalHost, BgNavPathResult, BgNode,
    BgNodeAccess, BgNodeCategory, BgNodeDef, BgNodeRegistry, BgOffMeshTraversal, BgParamDefault,
    BgParamOptions, BgParamSpec, BgParamType, BgParamValue, BgPerfStats, BgPhysicsMassProperties,
    BgPhysicsRayHit, BgPhysicsRayQuery, BgPhysicsSurface, BgPlan, BgPort, BgRayHit, BgResume,
    BgResumeMode, BgRuntime, BgSchedule, BgSigPort, BgSignatureResolver, BgSnapshotHost,
    BgSplineSample, BgStackFrame, BgSuspend, BgTrace, BgTraceEvent, BgTraceEventKind, BgType,
    BgValue, BgVar, BgWatchEntry, BgWorldSnapshot, EvalCx, ExecCx, GraphSignature, NoSignatures,
    BG_PHYSICS_BATCH_RAYS, BG_STEP_LIMIT, BG_TRACE_EVENTS, BG_VERSION, EV_ANIM, EV_COLLISION_START,
    EV_COLLISION_STOP, EV_DAMAGE, EV_DEATH, EV_MACHINE_ANIM_EVENT, EV_MACHINE_FINISHED,
    EV_MACHINE_MARKER, EXEC_IN, EXEC_NEXT,
};

// ─── Реестр нод ──────────────────────────────────────────────────────────

/// Общий реестр видов узлов: яровые — graphon_behavior (мир адресуется
/// trait BgHost) + домен app (бой/навигация). Один экземпляр на процесс — мир
/// (компиляция/тик) и панель (палитра/диагностика) делят Arc.
pub fn bg_registry() -> Arc<BgNodeRegistry> {
    static REGISTRY: OnceLock<Arc<BgNodeRegistry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| {
            // Ядро (generic + host-прокси) + домен app (бой/навигация/UI).
            let mut r = graphon_behavior::core_registry();
            for def in combat_defs() {
                r.register(def);
            }
            for def in nav_defs() {
                r.register(def);
            }
            for def in perception_defs() {
                r.register(def);
            }
            for def in group_defs() {
                r.register(def);
            }
            for def in ui_defs() {
                r.register(def);
            }
            for def in sequence_nodes::sequence_defs() {
                r.register(def);
            }
            for def in interaction_nodes::interaction_defs() {
                r.register(def);
            }
            for def in gameplay_nodes::gameplay_defs() {
                r.register(def);
            }
            for def in inventory_nodes::inventory_defs() {
                r.register(def);
            }
            for def in camera_nodes::camera_defs() {
                r.register(def);
            }
            for def in actor_nodes::actor_defs() {
                r.register(def);
            }
            for def in deformable_nodes::deformable_defs() {
                r.register(def);
            }
            for def in alife_nodes::alife_defs() {
                r.register(def);
            }
            Arc::new(r)
        })
        .clone()
}

mod actor_nodes;
mod alife_nodes;
mod camera_nodes;
mod combat;
mod deformable_nodes;
mod exec;
mod gameplay_nodes;
mod group;
mod interaction_nodes;
mod inventory_nodes;
mod migrate;
mod nav;
mod perception;
mod sequence_nodes;
mod ui;

#[cfg(test)]
mod combat_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vehicle_stage24_tests;

pub(crate) use combat::ChaseState;
pub use combat::{combat_defs, deal_damage, segment_trs, spread_dir, WeaponState};
pub use exec::load_asset;
pub use group::group_defs;
pub(crate) use nav::MoveToRetry;
#[cfg(test)]
pub(crate) use nav::NavJumpState;
pub use nav::{nav_defs, MoveToPathState};
pub use perception::perception_defs;
pub use ui::ui_defs;

#[cfg(test)]
pub use v1_fixtures::*;

// ─── Чтение .geb (v2 + авто-миграция v1) ─────────────────────────────────

/// Чтение текста `.geb`: v2 — парсер ядра; v1 — generic-мигратор
/// ([`migrate`]: поля варианта → карта параметров по спекам реестра). На
/// диск файл перепишется в v2 при первом сохранении (канонический писатель).
pub fn load_geb_str(text: &str) -> Result<BehaviorGraph, String> {
    let probe: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(text).map_err(|e| format!("разбор .geb: {e}"))?;
    let version = probe.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    match version {
        2 => BehaviorGraph::from_geb_str(text),
        1 => migrate::from_value(probe),
        v => Err(format!(
            "формат .geb версии {v} не поддерживается (жду 1 или 2)"
        )),
    }
}

// ─── Фикстуры тестов: enum-мост v1 (продакшен — kind-строка реестра) ────
// Enum ВЫЖИЛ только как DSL тестов-конструкторов (n(id, x, y,
// BgNodeKind::X) → node_from_kind) и roundtrip-проверок kind_of.
// Компиляция/тик/панель/миграция v1 видов не знают. Новые тесты
// предпочитаю строить узлы строкой kind + params — enum отмирает.
#[cfg(test)]
mod v1_fixtures {
    use super::*;
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    // ─── Мост enum ↔ v2 ──────────────────────────────────────────────────────

    /// Вид узла → YAML-значение (kind + поля) — общий корень моста.
    fn kind_to_value(kind: &BgNodeKind) -> serde_yaml_ng::Value {
        serde_yaml_ng::to_value(kind).expect("вид узла сериализуем в YAML")
    }

    /// YAML-скаляр → значение параметра (число: целое → Int, с точкой → F32).
    fn yaml_to_param(v: &serde_yaml_ng::Value) -> Option<BgParamValue> {
        Some(match v {
            serde_yaml_ng::Value::Bool(b) => BgParamValue::Bool(*b),
            serde_yaml_ng::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    BgParamValue::Int(i)
                } else {
                    BgParamValue::F32(n.as_f64().unwrap_or(0.0) as f32)
                }
            }
            serde_yaml_ng::Value::String(s) => BgParamValue::Str(s.clone()),
            serde_yaml_ng::Value::Sequence(seq) => {
                let mut a = [0.0f32; 3];
                for (i, item) in seq.iter().take(3).enumerate() {
                    a[i] = item.as_f64().unwrap_or(0.0) as f32;
                }
                BgParamValue::Vec3(a)
            }
            _ => return None,
        })
    }

    /// Значение параметра → YAML-скаляр (обратный мост).
    fn param_to_yaml(pv: &BgParamValue) -> serde_yaml_ng::Value {
        match pv {
            BgParamValue::Int(i) => serde_yaml_ng::Value::Number((*i).into()),
            BgParamValue::F32(f) => serde_yaml_ng::Value::Number((*f as f64).into()),
            BgParamValue::Bool(b) => serde_yaml_ng::Value::Bool(*b),
            BgParamValue::Vec3(a) => serde_yaml_ng::Value::Sequence(
                a.iter()
                    .map(|x| serde_yaml_ng::Value::Number((*x as f64).into()))
                    .collect(),
            ),
            BgParamValue::Str(s) => serde_yaml_ng::Value::String(s.clone()),
        }
    }

    /// Вариант enum → узел v2: serde-проход (kind — тег, поля — карта
    /// параметров; вложенные структуры — точечные имена `fx.*`; Option=None —
    /// параметр опущен). Используется тестами-конструкторами и чтением v1.
    pub fn node_from_kind(kind: BgNodeKind, id: u64, pos: [f32; 2]) -> BgNode {
        let v = kind_to_value(&kind);
        let kind_id = v
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or_default()
            .to_string();
        let mut params = BTreeMap::new();
        if let serde_yaml_ng::Value::Mapping(m) = &v {
            for (k, val) in m {
                let Some(key) = k.as_str() else { continue };
                if key == "kind" {
                    continue;
                }
                match val {
                    // Вложенные структуры (SpawnObject.params, Weapon.fx) —
                    // точечные параметры `key.поле`.
                    serde_yaml_ng::Value::Mapping(inner) => {
                        for (k2, v2) in inner {
                            if let (Some(k2), Some(pv)) = (k2.as_str(), yaml_to_param(v2)) {
                                params.insert(format!("{key}.{k2}"), pv);
                            }
                        }
                    }
                    serde_yaml_ng::Value::Null => {} // Option=None — дефолт
                    _ => {
                        if let Some(pv) = yaml_to_param(val) {
                            params.insert(key.to_string(), pv);
                        }
                    }
                }
            }
        }
        BgNode {
            id,
            pos,
            kind: kind_id,
            params,
        }
    }

    /// Узел v2 → вариант enum (bake доменных нод, тела панели). Точечные
    /// параметры `fx.*` гнездятся обратно в структуры.
    pub fn kind_from_node(node: &BgNode) -> Result<BgNodeKind, String> {
        use serde_yaml_ng::Value;
        let mut m = serde_yaml_ng::Mapping::new();
        m.insert(
            Value::String("kind".into()),
            Value::String(node.kind.clone()),
        );
        for (k, pv) in &node.params {
            let val = param_to_yaml(pv);
            match k.split_once('.') {
                Some((outer, inner)) => {
                    let entry = m
                        .entry(Value::String(outer.into()))
                        .or_insert_with(|| Value::Mapping(serde_yaml_ng::Mapping::new()));
                    if let Value::Mapping(inner_map) = entry {
                        inner_map.insert(Value::String(inner.into()), val);
                    }
                }
                None => {
                    m.insert(Value::String(k.clone()), val);
                }
            }
        }
        serde_yaml_ng::from_value(Value::Mapping(m))
            .map_err(|e| format!("узел {:#x}: вид «{}»: {e}", node.id, node.kind))
    }

    /// Вариант enum для узла v2 (мост для тел панели/инспекторов: паритет
    /// v1-рендера). None — вид не восстанавливается (битые параметры).
    pub fn kind_of(node: &BgNode) -> Option<BgNodeKind> {
        kind_from_node(node).ok()
    }

    // ─── Дефолты serde-полей enum (v1-совместимость вариантов) ─────────────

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

    // ─── Состояния доменных нод (в BgRuntime::local по id ноды) ─────────────
    //
    // Живут в ЯДРЕ (combat_nodes/nav_nodes) — дефы-то там; здесь пере-экспорт
    // для рукописных тел панели и тестов.
}
