//! Контекст кадра и хост-интерфейс: то, что граф видит о мире, без знания
//! о конкретном мире (развязка ядра от graphon_app). Мировая шина событий
//! конвертируется в [`BgEvent`] на тике; ввод — реализацией [`BgInput`].

use crate::model::BgValue;
use crate::runtime::BgDebugger;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Имена событий шины мира (graphon_app маппит GameEvent ↔ BgEvent).
pub const EV_COLLISION_START: &str = "collision-start";
/// Конец контакта пары.
pub const EV_COLLISION_STOP: &str = "collision-stop";
/// Урон по цели (sender — источник, target — цель, data: amount).
pub const EV_DAMAGE: &str = "damage";
/// Смерть (target — умерший, sender — нанёсший, 0 — среда).
pub const EV_DEATH: &str = "death";
/// Событие клипа анимации (sender — сущность, data: layer, clip).
pub const EV_ANIM: &str = "anim";
/// Запись машины доиграла (sender — сущность, data: entry).
pub const EV_MACHINE_FINISHED: &str = "machine-finished";
/// Событие клипа записи машины (data: entry, event).
pub const EV_MACHINE_ANIM_EVENT: &str = "machine-anim-event";
/// Маркер записи машины (data: entry, marker).
pub const EV_MACHINE_MARKER: &str = "machine-marker";
/// Клик по элементу игрового UI (Этап 1, docs/ui.md): sender 0 (система),
/// target 0 (всем), data: path — имя элемента, value — подпись кнопки.
pub const EV_UI_CLICK: &str = "ui-click";
/// Наведение указателя на интерактивный элемент UI (data: path).
pub const EV_UI_HOVER: &str = "ui-hover";
/// Событие по временной оси UI-анимации (Этап 4.6): data.path — имя
/// события из `events:` анимации, data.value — имя анимации.
pub const EV_UI_ANIM_EVENT: &str = "ui-anim-event";
/// Значение виджета UI изменилось (CheckBox/Slider): data.path — элемент,
/// data.value — "true"/"false" или число строкой.
pub const EV_UI_CHANGE: &str = "ui-change";

/// Событие кадра в терминах ядра — обобщённое: имя + отправитель +
/// адресат + карта значений. Домен — в имени и ключах карты (конвенция
/// в константах выше и ключах data); ядро знает только форму. Ноды
/// «При событии» ловят ЛЮБОЕ имя по фильтру — доменные источники
/// (on-damage-taken и пр.) — сахар над тем же сканом.
#[derive(Clone, Debug, PartialEq)]
pub struct BgEvent {
    /// Имя события (EV_* или пользовательское).
    pub name: String,
    /// Отправитель (сущность; 0 — система).
    pub sender: u64,
    /// Адресат (0 — всем; «по себе» — target == своя сущность).
    pub target: u64,
    /// Значения события (ключи — конвенция шины).
    pub data: BTreeMap<String, BgValue>,
}

impl BgEvent {
    /// Конструктор-сахар: имя + sender/target + пары (ключ, значение).
    pub fn new(
        name: &str,
        sender: u64,
        target: u64,
        pairs: impl IntoIterator<Item = (&'static str, BgValue)>,
    ) -> Self {
        BgEvent {
            name: name.to_string(),
            sender,
            target,
            data: pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        }
    }

    /// Первое событие кадра с именем `name`, адресованное self (target
    /// 0 или self_id). База источников активации и read-нод.
    pub fn first<'a>(events: &'a [BgEvent], name: &str, self_id: u64) -> Option<&'a BgEvent> {
        events
            .iter()
            .find(|ev| ev.name == name && (ev.target == 0 || ev.target == self_id))
    }

    pub fn f32_of(&self, key: &str) -> f32 {
        match self.data.get(key) {
            Some(BgValue::F32(v)) => *v,
            _ => 0.0,
        }
    }

    pub fn entity_of(&self, key: &str) -> u64 {
        match self.data.get(key) {
            Some(BgValue::Entity(v)) => *v,
            _ => 0,
        }
    }

    pub fn vec3_of(&self, key: &str) -> [f32; 3] {
        match self.data.get(key) {
            Some(BgValue::Vec3(v)) => *v,
            _ => [0.0; 3],
        }
    }

    pub fn flag_of(&self, key: &str) -> bool {
        matches!(self.data.get(key), Some(BgValue::Bool(true)))
    }

    pub fn str_of(&self, key: &str) -> &str {
        match self.data.get(key) {
            Some(BgValue::Str(v)) => v,
            _ => "",
        }
    }
}

/// Снимок ввода кадра в терминах ядра: map-независимый доступ по именам
/// действий/осей. Реализуется состоянием ввода graphon_app (грани нажатий
/// собираются там же).
pub trait BgInput {
    /// Действие зажато.
    fn action_down(&self, _name: &str) -> bool {
        false
    }
    /// Грань «не зажато → зажато» в этом кадре (авто-повтор не тикает).
    fn action_pressed(&self, _name: &str) -> bool {
        false
    }
    /// Ось карты ввода (−1..1).
    fn axis(&self, _name: &str) -> f32 {
        0.0
    }
    /// Дельта мыши за кадр (dx, dy), px.
    fn look(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// Игровые оси движения: [forward, strafe, up] (−1..1).
    fn move_axes(&self) -> [f32; 3] {
        [0.0; 3]
    }
}

/// Настройки капсульного движения в терминах behavior-ядра.
#[derive(Clone, Copy, Debug)]
pub struct BgCharacterSettings {
    /// Максимальный проходимый уклон, радианы.
    pub max_slope_angle: f32,
    pub max_step_height: f32,
    pub stick_to_floor: bool,
    pub stick_distance: f32,
    /// Horizontal force in newtons applied to dynamic bodies on contact; zero disables pushing.
    pub push_force: f32,
}

impl Default for BgCharacterSettings {
    fn default() -> Self {
        Self {
            max_slope_angle: 50.0f32.to_radians(),
            max_step_height: 0.0,
            stick_to_floor: false,
            stick_distance: 0.3,
            push_force: 0.0,
        }
    }
}

/// Результат одного капсульного движения.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgCharacterMove {
    pub delta: glam::Vec3,
    pub grounded: bool,
    pub landed: bool,
    pub hit_ceiling: bool,
    pub stepped: bool,
    pub ground_normal: glam::Vec3,
}

/// Результат хитскана хоста: цель, дистанция, точка, нормаль. Точка —
/// origin + dir·dist (считает деф, хост возвращает дистанцию по лучу).
#[derive(Clone, Copy, Debug)]
pub struct BgRayHit {
    pub target: u64,
    pub dist: f32,
    pub point: glam::Vec3,
    pub normal: glam::Vec3,
}

/// Число лучей в горячем batch-запросе подвески.
pub const BG_PHYSICS_BATCH_RAYS: usize = 4;

/// Физическая поверхность, возвращаемая расширенным ray hit.
/// `material == 0` означает inline/default material без asset UID.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BgPhysicsSurface {
    pub material: u64,
    pub friction: f32,
    pub restitution: f32,
    /// None means legacy collider friction for that axis.
    pub vehicle_grip_longitudinal: Option<f32>,
    pub vehicle_grip_lateral: Option<f32>,
}

/// Wheel mesh pose submitted once per fixed physics tick by the vehicle graph.
/// The mesh must be a non-physics direct child of the specified chassis.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgVehicleWheelVisual {
    pub entity: u64,
    pub mount: glam::Vec3,
    pub suspension_length: f32,
    pub steer_angle: f32,
    /// Wrapped physics phase, used for initialization only.
    pub rotation_angle: f32,
    /// Exact signed spin advancement per fixed tick: avoids 2π wrap artifacts.
    pub spin_delta: f32,
}

/// Один луч публичного physics batch API.
#[derive(Clone, Copy, Debug)]
pub struct BgPhysicsRayQuery {
    pub origin: glam::Vec3,
    pub dir: glam::Vec3,
    pub max_dist: f32,
    pub mask: u16,
    pub exclude: u64,
}

impl Default for BgPhysicsRayQuery {
    fn default() -> Self {
        Self {
            origin: glam::Vec3::ZERO,
            dir: glam::Vec3::NEG_Y,
            max_dist: 0.0,
            mask: u16::MAX,
            exclude: 0,
        }
    }
}

/// Расширенный physics hit: геометрия контакта + свойства поверхности.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgPhysicsRayHit {
    pub target: u64,
    pub dist: f32,
    pub point: glam::Vec3,
    pub normal: glam::Vec3,
    pub surface: BgPhysicsSurface,
}

/// Массовые свойства тела, достаточные для vehicle/constraint solver.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BgPhysicsMassProperties {
    pub mass: f32,
    /// Диагональ локального тензора инерции (кг·м²).
    pub local_inertia: glam::Vec3,
    /// Обратная диагональ; 0 означает заблокированную/бесконечную ось.
    pub local_inverse_inertia: glam::Vec3,
}

/// Состояние физического тела в мировых координатах для Behavior.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgPhysicsBodyState {
    pub position: glam::Vec3,
    pub linear_velocity: glam::Vec3,
    pub angular_velocity: glam::Vec3,
    /// Масса в кг; static/kinematic = 0.
    pub mass: f32,
    /// Ортонормированный базис физического тела в мировом пространстве.
    /// forward направлен вдоль локальной -Z, right вдоль +X, up вдоль +Y.
    pub forward: glam::Vec3,
    pub right: glam::Vec3,
    pub up: glam::Vec3,
}

/// Заявка на слот вокруг цели (нода «Занять слот»): кто занял, индекс в
/// кольце и до какого игрового времени (сек) заявка жива.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BgSlotClaim {
    pub claimant: u64,
    pub index: u32,
    pub expires: f32,
}

/// Найти/обновить слот агента в кольце `slots` вокруг цели. `claims` —
/// заявки для одной цели (мутируются): истёкшие снимаются, тот же агент
/// получает свой слот и продлевает TTL, новый — минимальный свободный
/// индекс. None — слотов нет (0) или кольцо занято целиком. Общая логика
/// для World и тестового хоста.
pub fn claim_slot_in(
    claims: &mut Vec<BgSlotClaim>,
    slots: u32,
    radius: f32,
    ttl: f32,
    now: f32,
    claimant: u64,
    target_pos: glam::Vec3,
) -> Option<glam::Vec3> {
    if slots == 0 {
        return None;
    }
    claims.retain(|c| c.expires > now);
    // ttl=0 — «на этот тик»: нулевой срок снимался бы тем же кадром при
    // заявке следующего агента (время внутри кадра не меняется).
    let ttl = ttl.max(1e-3);
    let index = if let Some(pos) = claims.iter().position(|c| c.claimant == claimant) {
        let mut idx = claims[pos].index;
        // Кольцо могло уменьшиться: старый индекс вне диапазона наложил бы
        // агента на чужой слот (угол кратен TAU).
        if idx >= slots {
            idx = (0..slots).find(|i| !claims.iter().any(|c| c.index == *i))?;
        }
        claims[pos].index = idx;
        claims[pos].expires = now + ttl;
        idx
    } else {
        let idx = (0..slots).find(|i| !claims.iter().any(|c| c.index == *i))?;
        claims.push(BgSlotClaim {
            claimant,
            index: idx,
            expires: now + ttl,
        });
        idx
    };
    let angle = std::f32::consts::TAU * index as f32 / slots as f32;
    Some(target_pos + glam::Vec3::new(angle.cos(), 0.0, angle.sin()) * radius.max(0.0))
}

/// Контекст кадра: то, что скрипт видит о кадре. Собирается хостом на
/// тик и живёт всё исполнение (события шины — снимок кадра).
pub struct BgFrame<'a> {
    /// Дельта кадра (сек).
    pub dt: f32,
    /// Игровое время Play (сек от старта; пауза не тикает).
    pub play_time: f32,
    /// UID корневого графа PlayBg. При RunGraph остаётся одинаковым, поэтому
    /// очередь путей и пробуждение LOD адресуют владельца, а не подграф.
    pub root_plan_uid: u64,
    /// Снимок ввода кадра (нажатия-грани — для OnKey/ActionPressed).
    pub input: &'a dyn BgInput,
    /// События шины кадра.
    pub events: &'a [BgEvent],
    /// Трассировка отладчика графов: писать ли события/значения в
    /// [`crate::runtime::BgTrace`].
    pub trace: bool,
    /// Определения отладчика для этого инстанса (точки остановки/watch).
    /// None — отладка выключена (обычный прогон); Some — ядро проверяет
    /// точки остановки перед шагами активации/Delay и перед вызовом
    /// подграфа (run-graph). Мир прокидывает ссылку на сессионные
    /// определения (живут в EditorSession.behavior_debug).
    pub debug: Option<&'a BgDebugger>,
}

/// Хост исполнения: адресуемый дефами узлов мир (мутируют только
/// ноды-действия; data-подграф чистый, кроме read-нод — они берут `&dyn
/// BgHost` в момент вычисления). Реализуется `World` в graphon_app;
/// тесты — фейком. Все доменные виды (анимация/бой/звук/теги/навигация/
/// чтения) идут в ядро поверх этих методов — downcast'а нет.
/// Ответ хоста на запрос пути: готовый результат или отложенная обработка
/// в бюджете кадра. `Ready(None)` — навмеша/пути нет (разрешён legacy-fallback).
#[derive(Clone, Debug)]
pub enum BgNavPathResult {
    Ready(Option<(Vec<glam::Vec3>, bool)>),
    Pending,
}

/// Off-mesh переход в detailed-пути: индекс начальной точки и мировые концы.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BgOffMeshTraversal {
    pub waypoint: usize,
    pub start: glam::Vec3,
    pub end: glam::Vec3,
    pub cost: f32,
}

/// Путь с переходами для исполнения капсульным контроллером.
#[derive(Clone, Debug)]
pub struct BgDetailedNavPath {
    /// Цель, для которой этот ответ был поставлен в очередь. Она может
    /// отставать от текущей позиции движущейся цели к моменту чтения.
    pub requested_to: glam::Vec3,
    pub points: Vec<glam::Vec3>,
    pub complete: bool,
    pub traversals: Vec<BgOffMeshTraversal>,
}

#[derive(Clone, Debug)]
pub enum BgDetailedNavPathResult {
    Ready(Option<BgDetailedNavPath>),
    Pending,
}

/// Универсальный world-space сэмпл scene spline для Behavior API.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BgSplineSample {
    pub position: glam::Vec3,
    pub tangent: glam::Vec3,
    pub right: glam::Vec3,
    pub up: glam::Vec3,
    pub distance: f32,
    pub normalized: f32,
    pub scale: f32,
    pub roll: f32,
}

pub trait BgHost {
    /// Civil world time. Portable hosts without a world return None.
    fn local_calendar(&self) -> Option<crate::time_nodes::CalendarReading> {
        None
    }
    fn set_local_hours(&mut self, _hours: f32) -> bool {
        false
    }
    fn set_calendar_speed(&mut self, _speed: f32) -> bool {
        false
    }

    /// Minimum interval between broad perception scans. Default is unrestricted.
    fn perception_scan_interval(&self, _entity: u64) -> f32 {
        0.0
    }
    /// Live sensor admission; disabled sensors must not publish cached visibility.
    fn perception_enabled(&self, _entity: u64) -> bool {
        true
    }
    /// Schedule owned work; workers must never borrow the world.
    fn submit_async(
        &mut self,
        _work: crate::async_task::BgAsyncWork,
    ) -> Result<crate::async_task::BgAsyncHandle, crate::async_task::BgAsyncError> {
        Err(crate::async_task::BgAsyncError::Unavailable)
    }

    /// Публиковать событие в шину кадра (нода «Отправить событие», урон,
    /// смерть). Реализация решает, видно ли событие в текущий кадр.
    fn post_event(&mut self, ev: BgEvent);

    // A-Life is opt-in. Non-A-Life hosts and old graphs retain their behavior.
    // Persistent identifiers travel as decimal strings, never f32.
    fn alife_agent_id(&self, _entity: u64) -> String {
        String::new()
    }
    fn alife_need(&self, _entity: u64, _name: &str) -> Option<f32> {
        None
    }
    fn alife_intent(&self, _entity: u64) -> (String, String) {
        (String::new(), String::new())
    }
    fn alife_goal(&self, _entity: u64) -> String {
        String::new()
    }
    fn alife_execution_state(&self, _entity: u64) -> (String, String, String, String) {
        Default::default()
    }
    /// Shared simulation tick and its fixed duration in microseconds.
    /// Hosts without a simulation clock cannot execute portable waits.
    fn alife_simulation_clock(&self, _entity: u64) -> Option<(u64, u64)> {
        None
    }
    /// Only plans from the validated, checkpointed portable dependency bundle.
    fn alife_portable_subgraph(
        &self,
        _entity: u64,
        _path: &str,
    ) -> Option<std::sync::Arc<crate::BgPlan>> {
        None
    }
    fn alife_set_action_progress(
        &mut self,
        _entity: u64,
        _generation: &str,
        _cursor: &str,
    ) -> bool {
        false
    }
    fn alife_advance_action(&mut self, _entity: u64, _generation: &str) -> bool {
        false
    }
    /// Canonical position, not a physical handle or collider query.
    fn alife_portable_position(&self, _entity: u64) -> Option<[f32; 3]> {
        None
    }
    /// Commit staged direct transforms with the terminal action. Other hosts
    /// must explicitly opt in; a missing adapter cannot fake success.
    fn alife_portable_advance_action(
        &mut self,
        entity: u64,
        generation: &str,
        pose: Option<&crate::runtime::BgPoseChange>,
    ) -> bool {
        pose.is_none() && self.alife_advance_action(entity, generation)
    }
    fn alife_request_goal(&mut self, _entity: u64, _goal: &str) -> bool {
        false
    }
    fn alife_claim_job(&mut self, _entity: u64, _terrain: &str, _job: &str, _ttl: u64) -> bool {
        false
    }
    fn alife_resolve_target(&self, _entity: u64, _target: &str) -> u64 {
        0
    }
    fn alife_last_known_position(&self, _entity: u64, _target: &str) -> Option<[f32; 3]> {
        None
    }
    fn alife_complete_action(&mut self, _entity: u64, _generation: &str) -> bool {
        false
    }
    fn alife_fail_action(&mut self, _entity: u64, _generation: &str, _reason: &str) -> bool {
        false
    }
    fn alife_emit_event(&mut self, _entity: u64, _event: &str) -> bool {
        false
    }
    fn alife_observe_entity(
        &mut self,
        _observer: u64,
        _target: u64,
        _source: &str,
        _confidence: f32,
    ) -> bool {
        false
    }
    fn alife_share_knowledge(
        &mut self,
        _sender: u64,
        _recipient: u64,
        _target: &str,
        _confidence: f32,
    ) -> bool {
        false
    }
    /// Persistent squad ID, leader AgentId and order destination RegionId.
    fn alife_squad_data(&self, _entity: u64) -> (String, String, String) {
        (String::new(), String::new(), String::new())
    }
    fn alife_faction_id(&self, _entity: u64) -> String {
        String::new()
    }
    fn alife_wallet_balance(&self, _entity: u64) -> String {
        String::new()
    }
    fn alife_trade_items(
        &mut self,
        _seller: u64,
        _buyer: u64,
        _item_instance: &str,
        _quantity: u32,
        _price: &str,
    ) -> bool {
        false
    }
    fn alife_complete_quest_task(&mut self, _entity: u64, _task: &str) -> bool {
        false
    }

    // ─── Мир-операции для яровых дефов (трансформы, спавн, удаление) ──

    /// Позиция сущности в мире (None — не найдена).
    fn entity_position(&self, id: u64) -> Option<glam::Vec3>;
    /// Мировой трансформ сущности (None — не найдена или хост не отдаёт
    /// трансформы). Вперёд смотрит по −Z: `forward = -transform.z_axis`.
    /// Дефолт — None: старые хосты работают без восприятия.
    fn entity_transform(&self, _id: u64) -> Option<glam::Mat4> {
        None
    }
    /// Родитель сущности; None — корень или сущность не найдена.
    fn entity_parent(&self, _id: u64) -> Option<u64> {
        None
    }
    /// Годится ли сущность в цель (существует и включена). Дефолт true:
    /// старые хосты продолжают работать без фильтра.
    fn entity_targetable(&self, _id: u64) -> bool {
        true
    }

    /// Scene-level spline API. Entity must be a GroupNode with spline
    /// component. Defaults keep third-party/test hosts source-compatible.
    /// Non-zero content/transform fingerprint enables per-tick read caching
    /// in spline data nodes. Zero means "revision unavailable: do not cache".
    fn spline_revision(&self, _id: u64) -> u64 {
        0
    }
    fn spline_length(&self, _id: u64) -> Option<f32> {
        None
    }
    fn spline_sample_distance(&self, _id: u64, _distance: f32) -> Option<BgSplineSample> {
        None
    }
    fn spline_sample_normalized(&self, _id: u64, _normalized: f32) -> Option<BgSplineSample> {
        None
    }
    fn spline_closest(&self, _id: u64, _point: glam::Vec3) -> Option<(BgSplineSample, f32)> {
        None
    }

    /// Текущий объект взаимодействия по лучу камеры; 0 — нет цели.
    fn focused_interactable(&self) -> u64 {
        0
    }

    fn interaction_prompt(&self) -> String {
        String::new()
    }

    fn set_interactable_enabled(&mut self, _entity: u64, _enabled: bool) -> bool {
        false
    }

    /// Typed project-authored component property. Implementations must not
    /// inspect GUI state: this is persistent gameplay data on the entity.
    fn gameplay_property_get(
        &self,
        _entity: u64,
        _component: &str,
        _property: &str,
    ) -> Option<BgValue> {
        None
    }

    /// Write only existing properties of a matching scalar type; return a
    /// diagnostic on missing entities, properties or invalid values.
    fn gameplay_property_set(
        &mut self,
        _entity: u64,
        _component: &str,
        _property: &str,
        _value: BgValue,
    ) -> Result<(), String> {
        Err("игровые компоненты недоступны".into())
    }

    /// Generic inventory actions backed by project-authored component data.
    /// A host without inventory support takes the graph's error port.
    /// Operate on the item described by a project-authored Pickup component.
    /// The component is a data source; these commands never mark it picked.
    fn inventory_add_component(&mut self, _owner: u64, _source: u64) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_remove_component(&mut self, _owner: u64, _source: u64) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_has_component(&self, _owner: u64, _source: u64) -> Result<bool, String> {
        Err("inventory unavailable".into())
    }

    fn inventory_select_component(&mut self, _owner: u64, _source: u64) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_use_component(
        &mut self,
        _owner: u64,
        _source: u64,
        _consume: bool,
    ) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_transfer_component(
        &mut self,
        _owner: u64,
        _destination: u64,
        _source: u64,
    ) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_pickup_component(&mut self, _owner: u64, _pickup: u64) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_combine_component(&mut self, _owner: u64, _recipe: u64) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    fn inventory_unlock_component(
        &mut self,
        _owner: u64,
        _lock: u64,
        _consume: bool,
    ) -> Result<(), String> {
        Err("inventory unavailable".into())
    }

    /// Активная игровая камера (0 — свободный вид/нет сущности).
    fn active_camera(&self) -> u64 {
        0
    }

    fn activate_camera(&mut self, _camera: u64) -> bool {
        false
    }

    /// Позиция и yaw/pitch/roll в радианах, 0 — текущий вид.
    fn camera_pose(&self, _camera: u64) -> Option<(glam::Vec3, f32, f32, f32)> {
        None
    }

    fn set_player_control(&mut self, _enabled: bool) -> bool {
        false
    }

    fn set_camera_control(&mut self, _enabled: bool) -> bool {
        false
    }

    fn player_control_enabled(&self) -> bool {
        true
    }

    fn camera_control_enabled(&self) -> bool {
        true
    }

    /// Управление назначенной сцене постановочной последовательностью.
    fn sequence_start(&mut self, _rel: &str) -> bool {
        false
    }
    fn sequence_stop(&mut self) -> bool {
        false
    }
    fn sequence_pause(&mut self) -> bool {
        false
    }
    fn sequence_resume(&mut self) -> bool {
        false
    }
    fn sequence_seek_time(&mut self, _time: f32) -> bool {
        false
    }
    fn sequence_is_playing(&self) -> bool {
        false
    }
    /// Runtime-only deformable inputs. Defaults fail closed on non-World hosts.
    fn deformable_vertex_count(&self, _id: u64) -> Option<u32> {
        None
    }
    fn deformable_set_wind(
        &mut self,
        _id: u64,
        _index: u32,
        _velocity: [f32; 3],
        _turbulence: f32,
    ) -> bool {
        false
    }
    fn deformable_set_attachment(
        &mut self,
        _id: u64,
        _vertex: u32,
        _target: u64,
        _offset: [f32; 3],
    ) -> bool {
        false
    }
    fn deformable_reset_animation(&mut self, _id: u64) -> bool {
        false
    }
    /// Скомпозированный мировой transform сущности. Дефолт использует
    /// существующий `entity_transform`, поэтому старые BgHost-реализации,
    /// уже отдающие world transform, автоматически получают новый API.
    fn entity_world_transform(&self, id: u64) -> Option<glam::Mat4> {
        self.entity_transform(id)
    }

    /// Локальный transform относительно родителя.
    fn entity_local_transform(&self, _id: u64) -> Option<glam::Mat4> {
        None
    }

    /// Запись локального transform. Используется, в частности, визуальными
    /// колёсами: физический solver остаётся в FixedPre, визуализация — Frame.
    fn set_entity_local_transform(&mut self, _id: u64, _local: glam::Mat4) -> bool {
        false
    }

    /// Resolve a visual wheel among direct child meshes by its conventional
    /// LF/RF/LR/RR tag. Explicit Entity ports still override this discovery.
    fn vehicle_wheel_mesh(&self, _chassis: u64, _index: usize) -> u64 {
        0
    }

    /// Main-thread fixed-step wheel mesh pose submission. Hosts without wheel
    /// visualization support can keep the default; physics remains unaffected.
    fn vehicle_wheel_visuals(
        &mut self,
        _chassis: u64,
        _poses: [BgVehicleWheelVisual; BG_PHYSICS_BATCH_RAYS],
    ) -> u8 {
        0
    }

    fn local_to_world_point(&self, id: u64, point: glam::Vec3) -> Option<glam::Vec3> {
        let transform = self.entity_world_transform(id)?;
        point.is_finite().then(|| transform.transform_point3(point))
    }

    fn world_to_local_point(&self, id: u64, point: glam::Vec3) -> Option<glam::Vec3> {
        let transform = self.entity_world_transform(id)?;
        if !point.is_finite() || transform.determinant().abs() <= 1e-8 {
            return None;
        }
        Some(transform.inverse().transform_point3(point))
    }

    fn local_to_world_direction(&self, id: u64, dir: glam::Vec3) -> Option<glam::Vec3> {
        let transform = self.entity_world_transform(id)?;
        if !dir.is_finite() {
            return None;
        }
        // Direction is orientation-only: non-uniform entity scale must not
        // change its length or skew wheel/suspension axes.
        let x = transform.x_axis.truncate().normalize_or_zero();
        let y = transform.y_axis.truncate().normalize_or_zero();
        let z = transform.z_axis.truncate().normalize_or_zero();
        if x == glam::Vec3::ZERO || y == glam::Vec3::ZERO || z == glam::Vec3::ZERO {
            return None;
        }
        Some(x * dir.x + y * dir.y + z * dir.z)
    }

    fn world_to_local_direction(&self, id: u64, dir: glam::Vec3) -> Option<glam::Vec3> {
        let transform = self.entity_world_transform(id)?;
        if !dir.is_finite() {
            return None;
        }
        let x = transform.x_axis.truncate().normalize_or_zero();
        let y = transform.y_axis.truncate().normalize_or_zero();
        let z = transform.z_axis.truncate().normalize_or_zero();
        if x == glam::Vec3::ZERO || y == glam::Vec3::ZERO || z == glam::Vec3::ZERO {
            return None;
        }
        Some(glam::Vec3::new(dir.dot(x), dir.dot(y), dir.dot(z)))
    }

    /// Сдвиг сущности (дельта к позиции).
    fn translate(&mut self, id: u64, delta: glam::Vec3);
    /// Поворот сущности (дельта к Эйлеру YXZ, градусы).
    fn rotate_deg(&mut self, id: u64, delta_deg: glam::Vec3);
    /// Включить/выключить сущность.
    fn set_enabled(&mut self, id: u64, on: bool);
    /// Телепорт сущности в точку (масштаб 1, поворот сохраняется).
    fn set_position(&mut self, id: u64, pos: glam::Vec3);
    /// Мгновенный перенос с синхронизацией физики; false — отказ хоста.
    fn spawn_prefab(&mut self, _path: &str, _position: glam::Vec3) -> u64 {
        0
    }

    fn teleport(&mut self, _id: u64, _position: glam::Vec3, _clear_velocity: bool) -> bool {
        false
    }
    /// Поставить игровую камеру «смотреть из точки на цель».
    fn camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3);
    /// Vehicle camera always applies its collision-resolved eye exactly;
    /// the editor's manual fly/orbit override must not move this eye.
    fn vehicle_camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3) {
        self.camera_look_at(eye, at);
    }

    /// Interpolated chassis transform for the camera's render-frame orbit.
    fn vehicle_camera_chassis_transform(&self, _chassis: u64) -> Option<glam::Mat4> {
        None
    }

    /// Вертикальный FOV камеры-сущности в градусах.
    fn camera_fov(&self, _id: u64) -> Option<f32> {
        None
    }
    /// Изменить вертикальный FOV камеры-сущности.
    fn set_camera_fov(&mut self, _id: u64, _fov: f32) -> bool {
        false
    }
    /// Сдвиг персонажа капсульным контроллером; Some(grounded) — физика
    /// активна, None — нет контроллера.
    fn move_character(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> Option<bool>;

    /// Расширенный ход персонажа. Дефолт сохраняет старые хосты и графы.
    fn move_character_ex(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        _settings: BgCharacterSettings,
    ) -> Option<BgCharacterMove> {
        self.move_character(id, delta, radius, half_height, dt)
            .map(|grounded| BgCharacterMove {
                delta,
                grounded,
                ..Default::default()
            })
    }

    /// Можно ли увеличить капсулу до стоячей высоты с сохранением ступней.
    fn character_can_stand(
        &self,
        _id: u64,
        _radius: f32,
        _current_half_height: f32,
        _standing_half_height: f32,
    ) -> Option<bool> {
        None
    }

    /// Стоит ли персонаж на земле — результат последнего move_character
    /// сущности (None — не персонаж/не ходил). IsGrounded читает; состояние
    /// хранит хост (у контроллера мира), ядро — нет.
    fn character_grounded(&self, _id: u64) -> Option<bool> {
        None
    }
    /// Заспавнить объект с опциональным .geb-скриптом (стартовые значения
    /// переменных — карта params) и кинематической капсулой-коллайдером.
    /// Возвращает id спавна (0 — не спавнилось).
    fn spawn_script_object(
        &mut self,
        mesh: &str,
        pos: glam::Vec3,
        collider: bool,
        script: Option<&str>,
        params: &BTreeMap<String, BgValue>,
    ) -> u64;
    /// Заспавнить точечный свет; возвращает id.
    fn spawn_light(
        &mut self,
        pos: glam::Vec3,
        color: glam::Vec3,
        intensity: f32,
        radius: f32,
    ) -> u64;
    /// Удалить сущность (отложенно до конца тика — хвосты веток доживают
    /// кадр).
    fn destroy_entity(&mut self, id: u64);

    // ─── Мир-данные (read-ноды: Data-категория) ──────────────────────────

    /// Рыскан игровой камеры (радианы) — нода GetCameraYaw.
    fn camera_yaw(&self) -> f32 {
        0.0
    }

    /// Вертикаль гравитации мира Play (м/с²) — нода GetGravityY.
    fn gravity_y(&self) -> f32 {
        0.0
    }

    /// Числовой параметр машины анимации сущности (bool — 1/0); None —
    /// нет машины/параметра. Нода GetMachineParam.
    fn machine_param_f32(&self, id: u64, name: &str) -> Option<f32> {
        let _ = (id, name);
        None
    }

    /// Луч из игровой камеры: (позиция, направление взгляда) — пара для
    /// Raycast. Нода CameraRay.
    fn camera_ray(&self) -> Option<(glam::Vec3, glam::Vec3)> {
        None
    }

    /// Есть ли тег у сущности (иерархический префикс решает хост).
    /// Нода HasTag.
    fn has_tag(&self, id: u64, tag: &str, include_children: bool) -> bool {
        let _ = (id, tag, include_children);
        false
    }

    /// Сущности с тегом (без кеша — разовые запросы; дочерние по
    /// include_children). Нода FindByTag и преследование.
    fn find_by_tag(&self, tag: &str, include_children: bool) -> Vec<u64> {
        let _ = (tag, include_children);
        Vec::new()
    }

    /// То же с кешем хоста (тики каждый кадр — rescan на агента дорог).
    /// Дефолт — разовый запрос без кеша.
    fn find_by_tag_cached(&mut self, tag: &str, include_children: bool) -> Vec<u64> {
        self.find_by_tag(tag, include_children)
    }

    /// Соседи в радиусе для локального избегания. Дефолт — совместимый
    /// полный проход по тегу; мир подменяет пространственной сеткой.
    fn nearby_entities(
        &mut self,
        pos: glam::Vec3,
        radius: f32,
        tag: &str,
        include_children: bool,
    ) -> Vec<u64> {
        let r2 = radius * radius;
        self.find_by_tag_cached(tag, include_children)
            .into_iter()
            .filter(|&id| {
                self.entity_position(id)
                    .is_some_and(|p| (p - pos).length_squared() <= r2)
            })
            .collect()
    }

    // ─── Теги (динамические, мутации) ────────────────────────────────────

    /// Добавить тег сущности (сразу виден find_by_tag).
    fn add_tag(&mut self, id: u64, tag: &str) {
        let _ = (id, tag);
    }

    /// Снять тег сущности.
    fn remove_tag(&mut self, id: u64, tag: &str) {
        let _ = (id, tag);
    }

    // ─── Переменные сущностей (боевой слой на переменных графа) ─────────

    /// f32-переменная графа ЧУЖОЙ сущности по имени («hp» и прочие).
    /// None — нет графа/переменной или тип не тот (сущность вне боевой
    /// системы). Своя сущность читается из рантайма напрямую.
    fn entity_var_f32(&self, id: u64, name: &str) -> Option<f32> {
        let _ = (id, name);
        None
    }

    /// Записать f32-переменную чужой сущности. false — записи не было
    /// (вне боевой системы).
    fn set_entity_var_f32(&mut self, id: u64, name: &str, value: f32) -> bool {
        let _ = (id, name, value);
        false
    }

    /// Переменная сущности любого типа (None — нет графа/переменной).
    /// Дефолт — f32-сужение: хост, реализовавший только старую пару,
    /// продолжает работать.
    fn entity_var(&self, id: u64, name: &str) -> Option<BgValue> {
        self.entity_var_f32(id, name).map(BgValue::F32)
    }

    /// Запись переменной сущности любого типа (true — записано). Дефолт
    /// проводит только f32-значения (остальные — нет у хоста).
    fn set_entity_var(&mut self, id: u64, name: &str, value: BgValue) -> bool {
        match value {
            BgValue::F32(v) => self.set_entity_var_f32(id, name, v),
            _ => {
                let _ = (id, name);
                false
            }
        }
    }

    // ─── Групповой blackboard отрядов ────────────────────────────────────

    /// Групповая переменная мира по (тег группы, ключ) — общая для всех
    /// сущностей отряда. None — не задана или у хоста нет хранилища.
    /// Домен app: ноды «Отряд: перем.».
    fn group_var(&self, _tag: &str, _key: &str) -> Option<BgValue> {
        None
    }

    /// Записать групповую переменную (true — записано). Тип значения
    /// хранится как есть; дефолт — хранилища нет.
    fn set_group_var(&mut self, _tag: &str, _key: &str, _value: BgValue) -> bool {
        false
    }

    /// Занять слот в кольце вокруг цели (нода «Занять слот»): до `slots`
    /// точек радиуса `radius`, заявка живёт `ttl` секунд и продлевается
    /// повторным вызовом тем же агентом. None — слот не достался.
    /// Дефолт — слотов нет.
    fn claim_slot(
        &mut self,
        _target: u64,
        _slots: u32,
        _radius: f32,
        _ttl: f32,
        _claimant: u64,
    ) -> Option<glam::Vec3> {
        None
    }

    // ─── Луч и навигация ─────────────────────────────────────────────────

    /// Хитскан по физическому миру Play (маска слоя shooter решает хост).
    /// Ноды Raycast/Weapon; вызывается из exec-контекста (&mut).
    fn cast_ray(
        &mut self,
        origin: glam::Vec3,
        dir: glam::Vec3,
        max_dist: f32,
        exclude: u64,
    ) -> Option<BgRayHit> {
        let _ = (origin, dir, max_dist, exclude);
        None
    }

    // ─── Игровой UI (Этап 1, docs/ui.md; домен app, ноды ui-*) ───────────

    /// Установить свойство элемента UI — путь "элемент.компонент.поле".
    /// `entity` — сущность-носитель скрипта: у хоста с канвас-компонентом
    /// (Этап 3) адресует канвас сущности, иначе глобальный UI сцены.
    /// Дефолт: UI у хоста нет.
    fn ui_set_property(
        &mut self,
        _entity: u64,
        _path: &str,
        _value: BgValue,
    ) -> Result<(), String> {
        Err("игровой UI недоступен".to_string())
    }

    /// Queue a keyed collection mutation for the UI synchronization phase.
    /// The payload is a YAML scalar/object encoded as a string so the
    /// gameplay core remains independent of graphon_ui and its data model.
    fn ui_collection_command(
        &mut self,
        _entity: u64,
        _property: &str,
        _action: &str,
        _item_key: u64,
        _index: usize,
        _field: &str,
        _payload: &str,
    ) -> Result<(), String> {
        Err("UI observable collections unavailable".into())
    }

    /// Прочитать свойство элемента UI (маршрутизация — как в ui_set_property).
    fn ui_get_property(&self, _entity: u64, _path: &str) -> Option<BgValue> {
        None
    }

    /// Заменить пункты выпадающего списка (меню LOAD: нода «Перечислить
    /// сейвы» → «UI: пункты списка»). Маршрутизация — как в ui_set_property.
    /// Дефолт: UI у хоста нет.
    fn ui_set_dropdown_options(
        &mut self,
        _entity: u64,
        _path: &str,
        _options: Vec<String>,
    ) -> Result<(), String> {
        Err("игровой UI недоступен".to_string())
    }

    /// Запустить UI-анимацию документа (Этап 4.3): у сущности с канвасом —
    /// из её документа (префикс `#<id>/`), иначе из глобального UI.
    /// Дефолт: UI у хоста нет.
    fn ui_play_anim(&mut self, _entity: u64, _name: &str) -> Result<(), String> {
        Err("игровой UI недоступен".to_string())
    }

    /// Остановить UI-анимацию (значения остаются на текущем сэмпле).
    fn ui_stop_anim(&mut self, _entity: u64, _name: &str) {
        let _ = (_entity, _name);
    }

    /// Сменить курсор игры (нода ui-set-cursor): rel-путь PNG/.gtex от
    /// корня assets + хот-спот в пикселях картинки. Пустой path — системный
    /// курсор. Применяется хостом отложенно (создание CustomCursor требует
    /// ActiveEventLoop). Дефолт: UI у хоста нет.
    fn ui_set_cursor(
        &mut self,
        _path: &str,
        _hotspot_x: u16,
        _hotspot_y: u16,
    ) -> Result<(), String> {
        Err("кастомный курсор недоступен".to_string())
    }

    /// Захватить/освободить курсор (нода ui-cursor-captured): false —
    /// отпустить grab и показать курсор (кликабельное меню в Play), true —
    /// захватить обратно. Дефолт: недоступно.
    fn ui_set_cursor_captured(&mut self, _captured: bool) -> Result<(), String> {
        Err("захват курсора недоступен".to_string())
    }

    /// Путь по навмешу (точки полилинии); None — пути нет. Нода MoveTo.
    /// (Имя nav_path — чтобы не спорить с свойственным `World::nav_find_path`
    /// о приоритете method-вызова.)
    fn nav_path(&mut self, from: glam::Vec3, to: glam::Vec3) -> Option<Vec<glam::Vec3>> {
        let _ = (from, to);
        None
    }

    /// Частичный путь: `(точки, complete)`. Полный путь — `complete=true`;
    /// недостижимая/вне-сеточная цель — ломаная до ближайшей достижимой
    /// точки. None — старт вне сетки. Дефолт — полный `nav_path` как
    /// complete: старые хосты работают без частичных путей.
    fn nav_path_partial(
        &mut self,
        from: glam::Vec3,
        to: glam::Vec3,
    ) -> Option<(Vec<glam::Vec3>, bool)> {
        self.nav_path(from, to).map(|p| (p, true))
    }

    /// Запрос пути с возможной отложенной обработкой. `Pending` означает,
    /// что прежний путь надо продолжить использовать, а не считать запрос
    /// неудачей и не переходить к прямому движению.
    fn nav_path_request(
        &mut self,
        requester: u64,
        graph: u64,
        node: u32,
        from: glam::Vec3,
        to: glam::Vec3,
    ) -> BgNavPathResult {
        let _ = (requester, graph, node);
        BgNavPathResult::Ready(self.nav_path_partial(from, to))
    }

    /// Совместима ли капсула с радиусом/ростом запечённого навмеша.
    /// None — хост не имеет такой информации (старые/тестовые хосты).
    fn nav_capsule_supported(&self, radius: f32, half_height: f32) -> Option<bool> {
        let _ = (radius, half_height);
        None
    }

    /// Detailed-вариант запроса: старые хосты получают пустой список
    /// off-mesh переходов, поэтому их поведение не меняется.
    fn nav_path_request_detailed(
        &mut self,
        requester: u64,
        graph: u64,
        node: u32,
        from: glam::Vec3,
        to: glam::Vec3,
    ) -> BgDetailedNavPathResult {
        match self.nav_path_request(requester, graph, node, from, to) {
            BgNavPathResult::Ready(Some((points, complete))) => {
                BgDetailedNavPathResult::Ready(Some(BgDetailedNavPath {
                    requested_to: to,
                    points,
                    complete,
                    traversals: Vec::new(),
                }))
            }
            BgNavPathResult::Ready(None) => BgDetailedNavPathResult::Ready(None),
            BgNavPathResult::Pending => BgDetailedNavPathResult::Pending,
        }
    }

    // ─── Анимация ────────────────────────────────────────────────────────

    /// Играть клип (строка «имя|тег|индекс», резолв — хост).
    fn play_anim(&mut self, id: u64, clip: &str, layer: usize, fade: f32) {
        let _ = (id, clip, layer, fade);
    }

    /// Погасить клип (фейд к базовой позе).
    fn stop_anim(&mut self, id: u64, clip: &str, fade: f32) {
        let _ = (id, clip, fade);
    }

    /// Переход машины анимации по записи (.geam цели).
    fn play_machine_anim(&mut self, id: u64, entry: &str) {
        let _ = (id, entry);
    }

    /// Погасить запись машины (фейд к базовой позе).
    fn stop_machine_anim(&mut self, id: u64, entry: &str) {
        let _ = (id, entry);
    }

    /// Назначить/снять машину .geam (пустой путь — снять).
    fn set_machine(&mut self, id: u64, path: &str) {
        let _ = (id, path);
    }

    /// Глобальный темп кроссфейдов машин (slow-mo/хит-стоп).
    fn set_machine_fade(&mut self, scale: f32) {
        let _ = scale;
    }

    /// Числовой параметр графа состояний (виден условиям в том же кадре).
    fn set_machine_param_f32(&mut self, id: u64, name: &str, value: f32) {
        let _ = (id, name, value);
    }

    /// Bool-параметр графа состояний.
    fn set_machine_param_bool(&mut self, id: u64, name: &str, value: bool) {
        let _ = (id, name, value);
    }

    /// Играть NLA-композицию (.genla); speed > 0 — темп поверх дефолта.
    fn play_nla(&mut self, id: u64, nla: &str, speed: f32) {
        let _ = (id, nla, speed);
    }

    /// Снять NLA-композицию с аниматора цели.
    fn stop_nla(&mut self, id: u64) {
        let _ = id;
    }

    /// Играть секцию клипа (локальный диапазон) на слое.
    fn play_section(&mut self, id: u64, section: usize, layer: usize, fade: f32) {
        let _ = (id, section, layer, fade);
    }

    /// Прыжок в секцию без фейда.
    fn jump_section(&mut self, id: u64, section: usize, layer: usize) {
        let _ = (id, section, layer);
    }

    /// Играть бленд-спейс на слое.
    fn play_blend_space(&mut self, id: u64, space: usize, layer: usize, fade: f32) {
        let _ = (id, space, layer, fade);
    }

    /// Погасить бленд-спейс (во всех слоях).
    fn stop_blend_space(&mut self, id: u64, space: usize, fade: f32) {
        let _ = (id, space, fade);
    }

    /// Параметр бленд-спейсов (ось axis) в единицах осей.
    fn set_anim_param(&mut self, id: u64, axis: usize, value: f32) {
        let _ = (id, axis, value);
    }

    /// Вес слоя анимации.
    fn set_layer_weight(&mut self, id: u64, layer: usize, weight: f32) {
        let _ = (id, layer, weight);
    }

    /// Рут-моушен клипов (перемещение из анимации в контроллер).
    fn set_root_motion(&mut self, id: u64, on: bool) {
        let _ = (id, on);
    }

    /// Цель наведения прицела (None — сброс, плавный отвод). Ставится
    /// своей сущности.
    fn set_aim_target(&mut self, id: u64, target: Option<u64>) {
        let _ = (id, target);
    }

    /// Цель взгляда (голова/глаза следят).
    fn set_look_target(&mut self, id: u64, target: Option<u64>) {
        let _ = (id, target);
    }

    /// Цель IK-ригга.
    fn set_ik_target(&mut self, id: u64, target: Option<u64>) {
        let _ = (id, target);
    }

    /// IK одной конечности, определяемой именем конечной кости.
    fn set_actor_ik_target(&mut self, _actor: u64, _tip: &str, _target: Option<u64>) -> bool {
        false
    }

    /// Цель IK-полосы NLA (strip).
    fn set_nla_ik_target(&mut self, id: u64, strip: &str, target: Option<u64>) {
        let _ = (id, strip, target);
    }

    // ─── Звук ────────────────────────────────────────────────────────────

    /// Разовый звук сущности (позиционный).
    fn play_sound(
        &mut self,
        id: u64,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        let _ = (id, buffer, bus, gain, pitch, trim);
    }

    /// Луп-звук сущности: upsert по ключу (стабильный (сущность, нода)) —
    /// повторный exec обновляет громкость/питч, не плодя источников.
    fn play_sound_loop(
        &mut self,
        id: u64,
        key: &str,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        let _ = (id, key, buffer, bus, gain, pitch, trim);
    }

    /// Погасить все луп-звуки сущности.
    fn stop_sound_loops(&mut self, id: u64) {
        let _ = id;
    }

    /// Громкость всех луп-звуков сущности.
    fn set_sound_volume(&mut self, id: u64, gain: f32) {
        let _ = (id, gain);
    }

    /// Вибрация геймпада (rumble, хвост волны 4.14): сильный/слабый моторы
    /// 0..1 на `seconds` секунд. Хост дренит запрос к устройству после
    /// update (у графов нет выхода на gilrs). Дефолт — no-op.
    fn pad_rumble(&mut self, strong: f32, weak: f32, seconds: f32) {
        let _ = (strong, weak, seconds);
    }

    // ─── Физика/эффекты ──────────────────────────────────────────────────

    /// One immutable fixed-step report per chassis, scoped to the current
    /// Play session. Hosts without debug UI can ignore it.
    fn vehicle_report(&mut self, _report: crate::vehicle_debug::VehicleTelemetry) {}

    /// Apply optional gameplay resource limits to the effective controller.
    /// Hosts without resource simulation retain the original vehicle behavior.
    fn vehicle_resource_limits(
        &mut self,
        _chassis: u64,
        _controller: &mut crate::vehicle::VehicleController,
    ) {
    }

    /// Consume resources using the actual engine output of a successful fixed step.
    fn vehicle_resource_tick(
        &mut self,
        _chassis: u64,
        _step: &crate::vehicle::VehicleStepResult,
        _dt: f32,
        _engine_on: bool,
    ) {
    }

    /// Per-wheel grip multipliers (LF, RF, LR, RR). Default preserves authored grip.
    fn vehicle_wheel_grip_scales(&self, _chassis: u64) -> [f32; crate::vehicle::WHEEL_COUNT] {
        [1.0; crate::vehicle::WHEEL_COUNT]
    }

    /// Passive towed vehicles may have a host-owned parking brake.
    fn vehicle_auxiliary_handbrake(&self, _chassis: u64) -> bool {
        false
    }

    /// Sleeping unoccupied vehicles still lose fuel through a damaged tank.
    fn vehicle_resource_idle_tick(&mut self, _chassis: u64, _dt: f32) {}

    /// Drain UI commands at the next physical step.
    fn vehicle_take_drivetrain_commands(
        &mut self,
        _chassis: u64,
    ) -> Vec<crate::vehicle::DrivetrainCommand> {
        Vec::new()
    }

    /// Resolve a project-relative .gevc asset. Hosts may reject invalid paths.
    /// The caller caches and parses the result only once per Behavior instance.
    fn vehicle_config_source(&self, _relative: &str) -> Option<String> {
        None
    }

    /// Set true dynamic-body mass, retaining its COM and inertia configuration.
    /// False means unsupported or non-dynamic; no silent physics fallback.
    fn physics_set_body_mass(&mut self, _id: u64, _mass_kg: f32) -> bool {
        false
    }

    /// Физическое состояние в Play (не трансформ сцены).
    fn vehicle_body_sleeping(&self, _id: u64) -> bool {
        false
    }

    fn vehicle_wake_body(&mut self, _id: u64) {}

    fn vehicle_try_park(&mut self, _id: u64, _supports: [u64; BG_PHYSICS_BATCH_RAYS]) -> bool {
        false
    }

    fn physics_body_state(&self, _id: u64) -> Option<BgPhysicsBodyState> {
        None
    }

    /// Скорость мировой точки, в т.ч. вращательная составляющая.
    fn physics_velocity_at_point(&self, id: u64, point: glam::Vec3) -> Option<glam::Vec3> {
        let s = self.physics_body_state(id)?;
        Some(s.linear_velocity + s.angular_velocity.cross(point - s.position))
    }

    /// Сила в Н на следующий physics step; накопитель тратится за шаг.
    fn physics_apply_force(&mut self, _id: u64, _force: glam::Vec3) -> bool {
        false
    }

    /// Момент в Н·м на следующий physics step.
    fn physics_apply_torque(&mut self, _id: u64, _torque: glam::Vec3) -> bool {
        false
    }

    /// Мгновенный импульс в Н·с.
    fn physics_apply_impulse(&mut self, _id: u64, _impulse: glam::Vec3) -> bool {
        false
    }

    /// Сила в мировой точке = F + (point-center) × F.
    fn physics_apply_force_at_point(
        &mut self,
        _id: u64,
        _force: glam::Vec3,
        _point: glam::Vec3,
    ) -> bool {
        false
    }

    /// Луч по произвольной маске слоёв с исключением собственного тела.
    fn physics_raycast(
        &mut self,
        _origin: glam::Vec3,
        _dir: glam::Vec3,
        _max_dist: f32,
        _mask: u16,
        _exclude: u64,
    ) -> Option<BgRayHit> {
        None
    }

    /// Continuous camera-sphere sweep along a displacement. Returns
    /// Some(Some(toi)) on obstruction (toi is a 0..1 fraction), Some(None)
    /// on a clear path, or None when unsupported by this host.
    fn physics_camera_sphere_cast(
        &mut self,
        _origin: glam::Vec3,
        _radius: f32,
        _displacement: glam::Vec3,
        _exclude: u64,
    ) -> Option<Option<f32>> {
        None
    }

    /// Exact capsule occupancy query used by vehicle exit candidates.
    /// The caller supplies both occupant and chassis to ignore. None means
    /// unsupported; exit must fail closed rather than teleport into geometry.
    fn physics_exit_capsule_clear(
        &self,
        _center: glam::Vec3,
        _radius: f32,
        _half_height: f32,
        _occupant: u64,
        _chassis: u64,
    ) -> Option<bool> {
        None
    }

    /// Свойства поверхности физического тела.
    fn physics_surface(&self, _id: u64) -> Option<BgPhysicsSurface> {
        None
    }

    /// Configure true physical centre of mass and inertia tensor scaling
    /// on the live dynamic rigidbody. Unsupported hosts return false.
    /// No chassis force/torque is injected; this changes mass properties.
    fn physics_set_mass_distribution(
        &mut self,
        _id: u64,
        _local_com: glam::Vec3,
        _inertia_scale: glam::Vec3,
    ) -> bool {
        false
    }

    /// Масса + локальная диагональ тензора инерции.
    fn physics_mass_properties(&self, id: u64) -> Option<BgPhysicsMassProperties> {
        self.physics_body_state(id)
            .map(|state| BgPhysicsMassProperties {
                mass: state.mass,
                ..Default::default()
            })
    }

    /// Расширенная версия одиночного raycast с surface metadata.
    fn physics_raycast_ex(&mut self, query: BgPhysicsRayQuery) -> Option<BgPhysicsRayHit> {
        let hit = self.physics_raycast(
            query.origin,
            query.dir,
            query.max_dist,
            query.mask,
            query.exclude,
        )?;
        Some(BgPhysicsRayHit {
            target: hit.target,
            dist: hit.dist,
            point: hit.point,
            normal: hit.normal,
            surface: self.physics_surface(hit.target).unwrap_or_default(),
        })
    }

    /// Batch из четырёх лучей. Дефолт сохраняет совместимость сторонних
    /// хостов; World переопределяет этот метод fused broad-phase запросом.
    fn physics_raycast_batch(
        &mut self,
        queries: [BgPhysicsRayQuery; BG_PHYSICS_BATCH_RAYS],
    ) -> [Option<BgPhysicsRayHit>; BG_PHYSICS_BATCH_RAYS] {
        std::array::from_fn(|i| self.physics_raycast_ex(queries[i]))
    }

    /// Отладочные примитивы Behavior. Хост сам выбирает способ визуализации.
    fn debug_draw_ray(
        &mut self,
        _origin: glam::Vec3,
        _dir: glam::Vec3,
        _length: f32,
        _color: glam::Vec3,
        _duration: f32,
    ) {
    }

    fn debug_draw_force(
        &mut self,
        _point: glam::Vec3,
        _force: glam::Vec3,
        _scale: f32,
        _color: glam::Vec3,
        _duration: f32,
    ) {
    }

    fn debug_draw_contact(
        &mut self,
        _point: glam::Vec3,
        _normal: glam::Vec3,
        _size: f32,
        _color: glam::Vec3,
        _duration: f32,
    ) {
    }

    /// Включить/выключить физ-куклу сущности (ragdoll). Возвращает число
    /// активированных/деактивированных тел (0 — куклы нет).
    fn set_ragdoll_active(&mut self, id: u64, on: bool) -> usize {
        let _ = (id, on);
        0
    }

    /// Спавнить визуальный эффект (эмиссивный, без теней) с временем жизни.
    fn spawn_fx(&mut self, name: &str, mesh: &str, trs: glam::Mat4, lifetime: f32) {
        let _ = (name, mesh, trs, lifetime);
    }

    /// Декаль попадания на поверхность.
    fn spawn_hit_decal(&mut self, point: glam::Vec3, normal: glam::Vec3) {
        let _ = (point, normal);
    }

    /// Загрузить и скомпилировать .geb по rel-пути (кеш планов хоста) —
    /// «Вызвать граф». None — не загрузился/не компилируется.
    fn behavior_plan(&mut self, path: &str) -> Option<std::sync::Arc<crate::compile::BgPlan>> {
        let _ = path;
        None
    }

    // ─── Сейвы (Э2 сейв-системы) ─────────────────────────────────────────

    /// Запрос ноды «Сохранить игру»: хост пишет слот в конце тика (мир
    /// менять в середине исполнения графа нельзя). Default — no-op.
    fn save_game_request(&mut self, _slot: &str) {}

    /// Запрос ноды «Загрузить игру»: хост применяет слот в конце тика.
    /// Default — no-op.
    fn load_game_request(&mut self, _slot: &str) {}

    /// Список слотов сейвов (слот, дата «ГГГГ-ММ-ДД ЧЧ:ММ»), свежайший
    /// первым — нода «Перечислить сейвы» для меню LOAD. Default — пусто.
    fn save_slots(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    // ─── Сцены (Б6 build-pipeline) ────────────────────────────────────────

    /// Запрос ноды «Загрузить сцену»: хост меняет сцену в конце тика
    /// (замена контента + заново старт Play). `fade_s` >0 — затемнение,
    /// своп на чёрной точке и проявление (11-20). Default — no-op.
    fn load_scene_request(&mut self, _scene: &str, _fade_s: f32) {}

    /// Запрос ноды «Выйти из приложения»: плеер закрывается штатным
    /// путём, редактор — останавливает Play. Default — no-op.
    fn quit_app_request(&mut self) {}
}

/// Host для явно LOCAL-планов на worker thread. Он не содержит ссылок на
/// игровой World. Любой неожиданный вызов обязательной host-операции
/// фиксируется как нарушение статического access-контракта.
#[derive(Default)]
pub struct BgLocalHost {
    self_id: u64,
    violation: std::cell::Cell<Option<&'static str>>,
    commands: Vec<BgCommand>,
}

impl BgLocalHost {
    pub fn new(self_id: u64) -> Self {
        Self::with_commands(self_id, Vec::new())
    }

    /// Borrow an owner-provided command allocation for this worker transaction.
    pub fn with_commands(self_id: u64, mut commands: Vec<BgCommand>) -> Self {
        commands.clear();
        Self {
            self_id,
            commands,
            ..Default::default()
        }
    }

    fn forbid(&self, op: &'static str) {
        if self.violation.get().is_none() {
            self.violation.set(Some(op));
        }
    }

    pub fn violation(&self) -> Option<&'static str> {
        self.violation.get()
    }

    pub fn into_commands(self) -> Vec<BgCommand> {
        self.commands
    }
}

impl BgHost for BgLocalHost {
    fn post_event(&mut self, _ev: BgEvent) {
        self.forbid("post_event");
    }

    fn entity_position(&self, _id: u64) -> Option<glam::Vec3> {
        self.forbid("entity_position");
        None
    }

    fn translate(&mut self, id: u64, delta: glam::Vec3) {
        if id != self.self_id {
            self.forbid("translate-non-self");
            return;
        }
        self.commands.push(BgCommand::Translate { id, delta });
    }

    fn rotate_deg(&mut self, id: u64, delta_deg: glam::Vec3) {
        if id != self.self_id {
            self.forbid("rotate-non-self");
            return;
        }
        self.commands.push(BgCommand::RotateDeg { id, delta_deg });
    }

    fn set_enabled(&mut self, id: u64, on: bool) {
        self.commands.push(BgCommand::SetEnabled { id, on });
    }

    fn set_position(&mut self, id: u64, pos: glam::Vec3) {
        self.commands.push(BgCommand::SetPosition { id, pos });
    }

    fn add_tag(&mut self, id: u64, tag: &str) {
        self.commands.push(BgCommand::AddTag {
            id,
            tag: tag.to_string(),
        });
    }

    fn remove_tag(&mut self, id: u64, tag: &str) {
        self.commands.push(BgCommand::RemoveTag {
            id,
            tag: tag.to_string(),
        });
    }

    fn move_character(
        &mut self,
        _id: u64,
        _delta: glam::Vec3,
        _radius: f32,
        _half_height: f32,
        _dt: f32,
    ) -> Option<bool> {
        self.forbid("move_character");
        None
    }

    fn spawn_script_object(
        &mut self,
        _mesh: &str,
        _pos: glam::Vec3,
        _collider: bool,
        _script: Option<&str>,
        _params: &BTreeMap<String, BgValue>,
    ) -> u64 {
        self.forbid("spawn_script_object");
        0
    }

    fn spawn_light(
        &mut self,
        _pos: glam::Vec3,
        _color: glam::Vec3,
        _intensity: f32,
        _radius: f32,
    ) -> u64 {
        self.forbid("spawn_light");
        0
    }

    fn camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3) {
        self.commands.push(BgCommand::CameraLookAt { eye, at });
    }

    fn destroy_entity(&mut self, id: u64) {
        self.commands.push(BgCommand::DestroyEntity { id });
    }

    fn play_anim(&mut self, id: u64, clip: &str, layer: usize, fade: f32) {
        self.commands.push(BgCommand::PlayAnim {
            id,
            clip: clip.to_owned(),
            layer,
            fade,
        });
    }

    fn stop_anim(&mut self, id: u64, clip: &str, fade: f32) {
        self.commands.push(BgCommand::StopAnim {
            id,
            clip: clip.to_owned(),
            fade,
        });
    }

    fn play_machine_anim(&mut self, id: u64, entry: &str) {
        self.commands.push(BgCommand::PlayMachineAnim {
            id,
            entry: entry.to_owned(),
        });
    }

    fn stop_machine_anim(&mut self, id: u64, entry: &str) {
        self.commands.push(BgCommand::StopMachineAnim {
            id,
            entry: entry.to_owned(),
        });
    }

    fn set_machine_fade(&mut self, scale: f32) {
        self.commands.push(BgCommand::SetMachineFade { scale });
    }

    fn set_machine_param_f32(&mut self, id: u64, name: &str, value: f32) {
        self.commands.push(BgCommand::SetMachineParamF32 {
            id,
            name: name.to_owned(),
            value,
        });
    }

    fn set_machine_param_bool(&mut self, id: u64, name: &str, value: bool) {
        self.commands.push(BgCommand::SetMachineParamBool {
            id,
            name: name.to_owned(),
            value,
        });
    }

    fn stop_nla(&mut self, id: u64) {
        self.commands.push(BgCommand::StopNla { id });
    }

    fn play_section(&mut self, id: u64, section: usize, layer: usize, fade: f32) {
        self.commands.push(BgCommand::PlaySection {
            id,
            section,
            layer,
            fade,
        });
    }

    fn jump_section(&mut self, id: u64, section: usize, layer: usize) {
        self.commands
            .push(BgCommand::JumpSection { id, section, layer });
    }

    fn play_blend_space(&mut self, id: u64, space: usize, layer: usize, fade: f32) {
        self.commands.push(BgCommand::PlayBlendSpace {
            id,
            space,
            layer,
            fade,
        });
    }

    fn stop_blend_space(&mut self, id: u64, space: usize, fade: f32) {
        self.commands
            .push(BgCommand::StopBlendSpace { id, space, fade });
    }

    fn set_anim_param(&mut self, id: u64, axis: usize, value: f32) {
        self.commands
            .push(BgCommand::SetAnimParam { id, axis, value });
    }

    fn set_layer_weight(&mut self, id: u64, layer: usize, weight: f32) {
        self.commands
            .push(BgCommand::SetLayerWeight { id, layer, weight });
    }

    fn set_root_motion(&mut self, id: u64, on: bool) {
        self.commands.push(BgCommand::SetRootMotion { id, on });
    }

    fn set_aim_target(&mut self, id: u64, target: Option<u64>) {
        self.commands.push(BgCommand::SetAimTarget { id, target });
    }

    fn set_look_target(&mut self, id: u64, target: Option<u64>) {
        self.commands.push(BgCommand::SetLookTarget { id, target });
    }

    fn set_ik_target(&mut self, id: u64, target: Option<u64>) {
        self.commands.push(BgCommand::SetIkTarget { id, target });
    }

    fn set_nla_ik_target(&mut self, id: u64, strip: &str, target: Option<u64>) {
        self.commands.push(BgCommand::SetNlaIkTarget {
            id,
            strip: strip.to_owned(),
            target,
        });
    }
}

/// Immutable world view copied on the owner thread before a read-only
/// behavior batch. Keys are deliberately owned: workers never borrow World.
#[derive(Clone, Debug, Default)]
pub struct BgWorldSnapshot {
    /// Stable entity order; also preserves deterministic FindByTag order.
    pub entity_order: Vec<u64>,
    pub positions: HashMap<u64, glam::Vec3>,
    pub transforms: HashMap<u64, glam::Mat4>,
    pub parents: HashMap<u64, u64>,
    pub camera_fov: HashMap<u64, f32>,
    pub entity_vars: HashMap<(u64, String), BgValue>,
    pub machine_params: HashMap<(u64, String), f32>,
    pub tags: HashMap<u64, Vec<String>>,
    pub group_vars: BTreeMap<(String, String), BgValue>,
    pub active_camera: u64,
    pub camera_yaw: f32,
    pub gravity_y: f32,
    pub camera_ray: Option<(glam::Vec3, glam::Vec3)>,
}

impl BgWorldSnapshot {
    pub fn contains_entity(&self, id: u64) -> bool {
        self.entity_order.contains(&id)
    }
}

/// Deferred world mutations produced by a worker host. The app applies
/// command buffers only at an explicit deterministic barrier.
#[derive(Clone, Debug, PartialEq)]
pub enum BgCommand {
    PostEvent(BgEvent),
    Translate {
        id: u64,
        delta: glam::Vec3,
    },
    RotateDeg {
        id: u64,
        delta_deg: glam::Vec3,
    },
    SetEnabled {
        id: u64,
        on: bool,
    },
    SetPosition {
        id: u64,
        pos: glam::Vec3,
    },
    CameraLookAt {
        eye: glam::Vec3,
        at: glam::Vec3,
    },
    SetCameraFov {
        id: u64,
        fov: f32,
    },
    SetEntityVar {
        id: u64,
        name: String,
        value: BgValue,
    },
    SetGroupVar {
        tag: String,
        key: String,
        value: BgValue,
    },
    AddTag {
        id: u64,
        tag: String,
    },
    RemoveTag {
        id: u64,
        tag: String,
    },
    DestroyEntity {
        id: u64,
    },
    PlayAnim {
        id: u64,
        clip: String,
        layer: usize,
        fade: f32,
    },
    StopAnim {
        id: u64,
        clip: String,
        fade: f32,
    },
    PlayMachineAnim {
        id: u64,
        entry: String,
    },
    StopMachineAnim {
        id: u64,
        entry: String,
    },
    SetMachineFade {
        scale: f32,
    },
    SetMachineParamF32 {
        id: u64,
        name: String,
        value: f32,
    },
    SetMachineParamBool {
        id: u64,
        name: String,
        value: bool,
    },
    StopNla {
        id: u64,
    },
    PlaySection {
        id: u64,
        section: usize,
        layer: usize,
        fade: f32,
    },
    JumpSection {
        id: u64,
        section: usize,
        layer: usize,
    },
    PlayBlendSpace {
        id: u64,
        space: usize,
        layer: usize,
        fade: f32,
    },
    StopBlendSpace {
        id: u64,
        space: usize,
        fade: f32,
    },
    SetAnimParam {
        id: u64,
        axis: usize,
        value: f32,
    },
    SetLayerWeight {
        id: u64,
        layer: usize,
        weight: f32,
    },
    SetRootMotion {
        id: u64,
        on: bool,
    },
    SetAimTarget {
        id: u64,
        target: Option<u64>,
    },
    SetLookTarget {
        id: u64,
        target: Option<u64>,
    },
    SetIkTarget {
        id: u64,
        target: Option<u64>,
    },
    SetNlaIkTarget {
        id: u64,
        strip: String,
        target: Option<u64>,
    },
}

fn snapshot_tag_matches(query: &str, tag: &str, include_children: bool) -> bool {
    if query == tag {
        return true;
    }
    include_children
        && tag
            .strip_prefix(query)
            .is_some_and(|suffix| suffix.starts_with('.'))
}

/// Read snapshot + deferred command buffer used by future write-safe worker
/// phases. Current scheduler uses it for immutable read-only plans; any
/// unsupported immediate operation records a contract violation.
pub struct BgSnapshotHost {
    snapshot: Arc<BgWorldSnapshot>,
    commands: Vec<BgCommand>,
    violation: std::cell::Cell<Option<&'static str>>,
}

impl BgSnapshotHost {
    pub fn new(snapshot: Arc<BgWorldSnapshot>) -> Self {
        Self::with_commands(snapshot, Vec::new())
    }

    /// Each worker owns its command vector; commands are replayed only at the
    /// owner barrier and the cleared vector can be returned to the next tick.
    pub fn with_commands(snapshot: Arc<BgWorldSnapshot>, mut commands: Vec<BgCommand>) -> Self {
        commands.clear();
        Self {
            snapshot,
            commands,
            violation: std::cell::Cell::new(None),
        }
    }

    fn forbid(&self, op: &'static str) {
        if self.violation.get().is_none() {
            self.violation.set(Some(op));
        }
    }

    pub fn violation(&self) -> Option<&'static str> {
        self.violation.get()
    }

    pub fn commands(&self) -> &[BgCommand] {
        &self.commands
    }

    pub fn into_commands(self) -> Vec<BgCommand> {
        self.commands
    }
}

impl BgHost for BgSnapshotHost {
    fn post_event(&mut self, ev: BgEvent) {
        self.commands.push(BgCommand::PostEvent(ev));
    }

    fn active_camera(&self) -> u64 {
        self.snapshot.active_camera
    }

    fn entity_position(&self, id: u64) -> Option<glam::Vec3> {
        self.snapshot.positions.get(&id).copied()
    }

    fn entity_transform(&self, id: u64) -> Option<glam::Mat4> {
        self.snapshot.transforms.get(&id).copied()
    }

    fn entity_parent(&self, id: u64) -> Option<u64> {
        self.snapshot.parents.get(&id).copied()
    }

    fn translate(&mut self, id: u64, delta: glam::Vec3) {
        self.commands.push(BgCommand::Translate { id, delta });
    }

    fn rotate_deg(&mut self, id: u64, delta_deg: glam::Vec3) {
        self.commands.push(BgCommand::RotateDeg { id, delta_deg });
    }

    fn set_enabled(&mut self, id: u64, on: bool) {
        self.commands.push(BgCommand::SetEnabled { id, on });
    }

    fn set_position(&mut self, id: u64, pos: glam::Vec3) {
        self.commands.push(BgCommand::SetPosition { id, pos });
    }

    fn camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3) {
        self.commands.push(BgCommand::CameraLookAt { eye, at });
    }

    fn camera_fov(&self, id: u64) -> Option<f32> {
        self.snapshot.camera_fov.get(&id).copied()
    }

    fn set_camera_fov(&mut self, id: u64, fov: f32) -> bool {
        if self.snapshot.contains_entity(id) {
            self.commands.push(BgCommand::SetCameraFov { id, fov });
            true
        } else {
            false
        }
    }

    fn move_character(
        &mut self,
        _id: u64,
        _delta: glam::Vec3,
        _radius: f32,
        _half_height: f32,
        _dt: f32,
    ) -> Option<bool> {
        // Grounded is an immediate return value; deferred execution cannot
        // reproduce it without a physics query snapshot.
        self.forbid("move_character");
        None
    }

    fn spawn_script_object(
        &mut self,
        _mesh: &str,
        _pos: glam::Vec3,
        _collider: bool,
        _script: Option<&str>,
        _params: &BTreeMap<String, BgValue>,
    ) -> u64 {
        // Spawn needs an id visible to the same graph tick. Virtual ids are
        // intentionally not invented here.
        self.forbid("spawn_script_object");
        0
    }

    fn spawn_light(
        &mut self,
        _pos: glam::Vec3,
        _color: glam::Vec3,
        _intensity: f32,
        _radius: f32,
    ) -> u64 {
        self.forbid("spawn_light");
        0
    }

    fn destroy_entity(&mut self, id: u64) {
        self.commands.push(BgCommand::DestroyEntity { id });
    }

    fn camera_yaw(&self) -> f32 {
        self.snapshot.camera_yaw
    }

    fn gravity_y(&self) -> f32 {
        self.snapshot.gravity_y
    }

    fn machine_param_f32(&self, id: u64, name: &str) -> Option<f32> {
        self.snapshot
            .machine_params
            .get(&(id, name.to_string()))
            .copied()
    }

    fn camera_ray(&self) -> Option<(glam::Vec3, glam::Vec3)> {
        self.snapshot.camera_ray
    }

    fn has_tag(&self, id: u64, tag: &str, include_children: bool) -> bool {
        self.snapshot.tags.get(&id).is_some_and(|tags| {
            tags.iter()
                .any(|value| snapshot_tag_matches(tag, value, include_children))
        })
    }

    fn find_by_tag(&self, tag: &str, include_children: bool) -> Vec<u64> {
        self.snapshot
            .entity_order
            .iter()
            .copied()
            .filter(|id| self.has_tag(*id, tag, include_children))
            .collect()
    }

    fn add_tag(&mut self, id: u64, tag: &str) {
        self.commands.push(BgCommand::AddTag {
            id,
            tag: tag.to_string(),
        });
    }

    fn remove_tag(&mut self, id: u64, tag: &str) {
        self.commands.push(BgCommand::RemoveTag {
            id,
            tag: tag.to_string(),
        });
    }

    fn entity_var_f32(&self, id: u64, name: &str) -> Option<f32> {
        match self.snapshot.entity_vars.get(&(id, name.to_string())) {
            Some(BgValue::F32(value)) => Some(*value),
            _ => None,
        }
    }

    fn entity_var(&self, id: u64, name: &str) -> Option<BgValue> {
        self.snapshot
            .entity_vars
            .get(&(id, name.to_string()))
            .cloned()
    }

    fn set_entity_var(&mut self, id: u64, name: &str, value: BgValue) -> bool {
        if self
            .snapshot
            .entity_vars
            .contains_key(&(id, name.to_string()))
        {
            self.commands.push(BgCommand::SetEntityVar {
                id,
                name: name.to_string(),
                value,
            });
            true
        } else {
            false
        }
    }

    fn set_entity_var_f32(&mut self, id: u64, name: &str, value: f32) -> bool {
        self.set_entity_var(id, name, BgValue::F32(value))
    }

    fn group_var(&self, tag: &str, key: &str) -> Option<BgValue> {
        self.snapshot
            .group_vars
            .get(&(tag.to_string(), key.to_string()))
            .cloned()
    }

    fn set_group_var(&mut self, tag: &str, key: &str, value: BgValue) -> bool {
        self.commands.push(BgCommand::SetGroupVar {
            tag: tag.to_string(),
            key: key.to_string(),
            value,
        });
        true
    }

    fn play_anim(&mut self, _id: u64, _clip: &str, _layer: usize, _fade: f32) {
        self.forbid("play_anim");
    }

    fn stop_anim(&mut self, _id: u64, _clip: &str, _fade: f32) {
        self.forbid("stop_anim");
    }

    fn play_machine_anim(&mut self, _id: u64, _entry: &str) {
        self.forbid("play_machine_anim");
    }

    fn stop_machine_anim(&mut self, _id: u64, _entry: &str) {
        self.forbid("stop_machine_anim");
    }

    fn set_machine_fade(&mut self, _scale: f32) {
        self.forbid("set_machine_fade");
    }

    fn set_machine_param_f32(&mut self, _id: u64, _name: &str, _value: f32) {
        self.forbid("set_machine_param_f32");
    }

    fn set_machine_param_bool(&mut self, _id: u64, _name: &str, _value: bool) {
        self.forbid("set_machine_param_bool");
    }

    fn stop_nla(&mut self, _id: u64) {
        self.forbid("stop_nla");
    }

    fn play_section(&mut self, _id: u64, _section: usize, _layer: usize, _fade: f32) {
        self.forbid("play_section");
    }

    fn jump_section(&mut self, _id: u64, _section: usize, _layer: usize) {
        self.forbid("jump_section");
    }

    fn play_blend_space(&mut self, _id: u64, _space: usize, _layer: usize, _fade: f32) {
        self.forbid("play_blend_space");
    }

    fn stop_blend_space(&mut self, _id: u64, _space: usize, _fade: f32) {
        self.forbid("stop_blend_space");
    }

    fn set_anim_param(&mut self, _id: u64, _axis: usize, _value: f32) {
        self.forbid("set_anim_param");
    }

    fn set_layer_weight(&mut self, _id: u64, _layer: usize, _weight: f32) {
        self.forbid("set_layer_weight");
    }

    fn set_root_motion(&mut self, _id: u64, _on: bool) {
        self.forbid("set_root_motion");
    }

    fn set_aim_target(&mut self, _id: u64, _target: Option<u64>) {
        self.forbid("set_aim_target");
    }

    fn set_look_target(&mut self, _id: u64, _target: Option<u64>) {
        self.forbid("set_look_target");
    }

    fn set_ik_target(&mut self, _id: u64, _target: Option<u64>) {
        self.forbid("set_ik_target");
    }

    fn set_nla_ik_target(&mut self, _id: u64, _strip: &str, _target: Option<u64>) {
        self.forbid("set_nla_ik_target");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn local_host_rejects_non_self_deferred_write() {
        let mut host = BgLocalHost::new(7);
        BgHost::translate(&mut host, 8, glam::Vec3::X);
        assert_eq!(host.violation(), Some("translate-non-self"));
        assert!(host.into_commands().is_empty());
    }

    #[test]
    fn recycled_worker_command_buffers_keep_capacity_and_reset_content() {
        let mut storage = Vec::with_capacity(32);
        storage.push(BgCommand::DestroyEntity { id: 99 });
        let local = BgLocalHost::with_commands(7, storage);
        assert!(local.into_commands().is_empty());

        let mut local = BgLocalHost::with_commands(7, Vec::with_capacity(32));
        BgHost::set_enabled(&mut local, 12, true);
        let storage = local.into_commands();
        assert_eq!(storage, vec![BgCommand::SetEnabled { id: 12, on: true }]);
        assert!(storage.capacity() >= 32);
        let snapshot = Arc::new(BgWorldSnapshot::default());
        let mut worker = BgSnapshotHost::with_commands(snapshot, storage);
        BgHost::set_position(&mut worker, 12, Vec3::X);
        assert_eq!(
            worker.into_commands(),
            vec![BgCommand::SetPosition {
                id: 12,
                pos: Vec3::X
            }]
        );
    }

    #[test]
    fn zero_ttl_keeps_same_tick_claims_distinct() {
        let mut claims = Vec::new();
        let a = claim_slot_in(&mut claims, 2, 1.0, 0.0, 3.0, 7, Vec3::ZERO).unwrap();
        let b = claim_slot_in(&mut claims, 2, 1.0, 0.0, 3.0, 8, Vec3::ZERO).unwrap();
        assert_ne!(a, b, "ttl=0 не схлопывает заявки одного тика");
        // Следующий кадр: старые заявки истекли, но порядок заявок снова
        // даёт разные слоты.
        let c = claim_slot_in(&mut claims, 2, 1.0, 0.0, 4.0, 7, Vec3::ZERO).unwrap();
        let d = claim_slot_in(&mut claims, 2, 1.0, 0.0, 4.0, 8, Vec3::ZERO).unwrap();
        assert_ne!(c, d);
    }

    #[test]
    fn shrinking_ring_reassigns_stale_index() {
        let mut claims = Vec::new();
        for id in 0..4 {
            claim_slot_in(&mut claims, 4, 1.0, 5.0, 0.0, 10 + id, Vec3::ZERO).unwrap();
        }
        // Слот 0 освободился, кольцо сжали до 2: агент с устаревшим
        // индексом 3 не накладывается на чужой слот, а занимает свободный 0.
        claims.retain(|c| c.claimant != 10);
        let p = claim_slot_in(&mut claims, 2, 1.0, 5.0, 0.0, 13, Vec3::ZERO).unwrap();
        assert!((p - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-4, "{p:?}");
    }

    #[test]
    fn zero_slots_returns_none() {
        let mut claims = Vec::new();
        assert_eq!(
            claim_slot_in(&mut claims, 0, 1.0, 5.0, 0.0, 7, Vec3::ZERO),
            None
        );
        assert!(claims.is_empty());
    }
}
