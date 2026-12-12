//! Мир-ноды поверх методов [`crate::host::BgHost`]: трансформы, спавн,
//! удаление. Деф в ЯДРЕ, мир — только trait-методы, никакого downcast —
//! полный trait-путь исполнения. Остальные доменные группы — в своих
//! модулях (world_read_nodes/audio_nodes/anim_nodes/combat_nodes/
//! nav_nodes), все поверх того же trait-пути.

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::host::{BgCharacterMove, BgCharacterSettings};
use crate::model::{
    data_in, data_out, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType, BgPort,
    BgType, BgValue, EXEC_IN, EXEC_NEXT, NEXT_OUT,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef, BgWorldFields};

// ─── Таблицы портов (паритет ports.rs graphon_app) ───────────────────────

const EXEC_IN_PORT: BgPort = EXEC_IN;
const EXEC_NEXT_PORT: BgPort = EXEC_NEXT;

const TRANSLATE_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("дельта", BgValue::Vec3([0.0; 3]))];
const ROTATE_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("градусы", BgValue::Vec3([0.0; 3]))];
const SET_ENABLED_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("включить", BgValue::Bool(true)),
    data_in("цель", BgValue::Entity(0)),
];
const SET_POS_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("куда", BgValue::Vec3([0.0; 3])),
    data_in("цель", BgValue::Entity(0)),
];
const LOOK_AT_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("откуда", BgValue::Vec3([0.0; 3])),
    data_in("на что", BgValue::Vec3([0.0; 3])),
];
const SET_CAMERA_FOV_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("fov", BgValue::F32(50.0)),
    data_in("цель", BgValue::Entity(0)),
];
const MOVE_CHAR_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("сдвиг", BgValue::Vec3([0.0; 3])),
    data_in("радиус", BgValue::F32(0.4)),
    data_in("полувысота", BgValue::F32(0.5)),
    data_in("макс. уклон, °", BgValue::F32(50.0)),
    data_in("высота шага", BgValue::F32(0.0)),
    data_in("прилипать к полу", BgValue::Bool(false)),
    data_in("дистанция прилипания", BgValue::F32(0.3)),
    data_in("сила толкания, Н", BgValue::F32(0.0)),
];
const MOVE_CHAR_OUT: &[BgPort] = &[
    EXEC_NEXT_PORT,
    data_out("на земле", BgType::Bool),
    data_out("приземлился", BgType::Bool),
    data_out("потолок", BgType::Bool),
    data_out("ступень", BgType::Bool),
    data_out("нормаль опоры", BgType::Vec3),
    data_out("фактический сдвиг", BgType::Vec3),
];
const SPAWN_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("позиция", BgValue::Vec3([0.0; 3]))];
const SPAWN_LIGHT_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("позиция", BgValue::Vec3([0.0; 3])),
    data_in("цвет", BgValue::Vec3([1.0, 0.72, 0.4])),
    data_in("интенсивность", BgValue::F32(8.0)),
    data_in("радиус", BgValue::F32(10.0)),
];
const DESTROY_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("цель", BgValue::Entity(0))];

// Спавн света: exec-продолжение + id заспавненного (порт 1 — local
// ноды; 0 — спавна не было).
const SPAWN_LIGHT_OUT: &[BgPort] = &[EXEC_NEXT_PORT, data_out("свет", BgType::Entity)];

/// Сдвиг сущности в мире (дельта к текущей позиции).
pub struct Translate;

impl BgNodeDef for Translate {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::self_write(BgWorldFields::POSE)
    }
    fn kind_id(&self) -> &'static str {
        "translate"
    }
    fn title(&self) -> &'static str {
        "Сдвиг"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        TRANSLATE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let d = cx.eval_in_vec3(1);
        if cx.rt.resumable {
            if cx.rt.stage_portable_pose(cx.host, cx.self_id, d, true) {
                cx.next();
            }
            return;
        }
        cx.host.translate(cx.self_id, glam::vec3(d[0], d[1], d[2]));
        cx.next();
    }
}

/// Поворот сущности (дельта к Эйлеру YXZ, ГРАДУСЫ).
pub struct Rotate;

impl BgNodeDef for Rotate {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::self_write(BgWorldFields::POSE)
    }
    fn kind_id(&self) -> &'static str {
        "rotate"
    }
    fn title(&self) -> &'static str {
        "Поворот"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        ROTATE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let d = cx.eval_in_vec3(1);
        cx.host.rotate_deg(cx.self_id, glam::vec3(d[0], d[1], d[2]));
        cx.next();
    }
}

/// Включить/выключить сущность (глаз «Иерархии»; скрытая не тикается).
pub struct SetEnabled;

impl BgNodeDef for SetEnabled {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }
    fn kind_id(&self) -> &'static str {
        "set-enabled"
    }
    fn title(&self) -> &'static str {
        "Включить/выключить"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_ENABLED_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_bool(1);
        let target = cx.eval_in_entity(2);
        cx.host.set_enabled(own_or(cx.self_id, target), value);
        cx.next();
    }
}

/// Телепорт сущности в точку (масштаб — 1, поворот сохраняется).
pub struct SetPosition;

impl BgNodeDef for SetPosition {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::deferred_write(BgWorldFields::POSE)
    }
    fn kind_id(&self) -> &'static str {
        "set-position"
    }
    fn title(&self) -> &'static str {
        "Позиция ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_POS_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let pos = cx.eval_in_vec3(1);
        if cx.rt.resumable {
            if cx.rt.stage_portable_pose(cx.host, cx.self_id, pos, false) {
                cx.next();
            }
            return;
        }
        let target = cx.eval_in_entity(2);
        cx.host.set_position(
            own_or(cx.self_id, target),
            glam::vec3(pos[0], pos[1], pos[2]),
        );
        cx.next();
    }
}

/// Поставить игровую камеру «смотреть из точки на цель» (та же
/// математика, что у FollowCamera).
pub struct CameraLookAt;

impl BgNodeDef for CameraLookAt {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::deferred_write(BgWorldFields::POSE)
    }
    fn kind_id(&self) -> &'static str {
        "camera-look-at"
    }
    fn title(&self) -> &'static str {
        "Камера: смотреть на"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        LOOK_AT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let eye = cx.eval_in_vec3(1);
        let at = cx.eval_in_vec3(2);
        cx.host.camera_look_at(
            glam::vec3(eye[0], eye[1], eye[2]),
            glam::vec3(at[0], at[1], at[2]),
        );
        cx.next();
    }
}

/// Установить вертикальный FOV камеры-сущности (цель 0 — сама нода).
pub struct SetCameraFov;

impl BgNodeDef for SetCameraFov {
    fn kind_id(&self) -> &'static str {
        "set-camera-fov"
    }
    fn title(&self) -> &'static str {
        "Камера: FOV ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_CAMERA_FOV_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let fov = cx.eval_in_f32(1);
        let target = own_or(cx.self_id, cx.eval_in_entity(2));
        cx.host.set_camera_fov(target, fov);
        cx.next();
    }
}

/// Сдвиг персонажа физикой: скользит по геометрии; grounded читает
/// IsGrounded (результат последнего MoveCharacter). Радиус/полувысота —
/// пины с дефолтами 0.4/0.5: присед графа меняет капсулу на лету.
pub struct MoveCharacter;

impl BgNodeDef for MoveCharacter {
    fn kind_id(&self) -> &'static str {
        "move-character"
    }
    fn title(&self) -> &'static str {
        "Сдвиг персонажа"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        MOVE_CHAR_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        MOVE_CHAR_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let desired = cx.eval_in_vec3(1);
        let radius = cx.eval_in_f32(2);
        let half_height = cx.eval_in_f32(3);
        let defaults = BgCharacterSettings::default();
        let finite_or = |v: f32, default: f32| if v.is_finite() { v } else { default };
        let settings = BgCharacterSettings {
            max_slope_angle: finite_or(cx.eval_in_f32(4), 50.0)
                .clamp(0.0, 89.9)
                .to_radians(),
            max_step_height: finite_or(cx.eval_in_f32(5), defaults.max_step_height).max(0.0),
            stick_to_floor: cx.eval_in_bool(6),
            stick_distance: finite_or(cx.eval_in_f32(7), defaults.stick_distance).max(0.0),
            push_force: finite_or(cx.eval_in_f32(8), defaults.push_force).max(0.0),
        };
        // grounded помнит хост (character_grounded) — IsGrounded читает
        // оттуда; остальные результаты живут в payload этой ноды.
        if let Some(result) = cx.host.move_character_ex(
            cx.self_id,
            glam::vec3(desired[0], desired[1], desired[2]),
            finite_or(radius, 0.4).max(1e-3),
            finite_or(half_height, 0.5).max(1e-3),
            cx.frame.dt,
            settings,
        ) {
            cx.set_payload(result);
        }
        cx.next();
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let result = cx.payload::<BgCharacterMove>().copied();
        match port {
            1 => Some(BgValue::Bool(result.map_or_else(
                || cx.host.character_grounded(cx.self_id).unwrap_or(false),
                |r| r.grounded,
            ))),
            2 => Some(BgValue::Bool(result.is_some_and(|r| r.landed))),
            3 => Some(BgValue::Bool(result.is_some_and(|r| r.hit_ceiling))),
            4 => Some(BgValue::Bool(result.is_some_and(|r| r.stepped))),
            5 => Some(BgValue::Vec3(
                result
                    .map_or(glam::Vec3::ZERO, |r| r.ground_normal)
                    .to_array(),
            )),
            6 => Some(BgValue::Vec3(
                result.map_or(glam::Vec3::ZERO, |r| r.delta).to_array(),
            )),
            _ => None,
        }
    }
}

/// Заспавнить объект (процедурный меш; позиция без входа — позиция
/// сущности). Можно сразу назначить .geb-скрипт (стартовые значения
/// переменных — открытая карта params.<имя>, контракт как script_params
/// .ges) и кинематическую капсулу-коллайдер (пули хитскана попадают).
pub struct SpawnObject;

impl BgNodeDef for SpawnObject {
    fn kind_id(&self) -> &'static str {
        "spawn-object"
    }
    fn title(&self) -> &'static str {
        "Заспавнить объект"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SPAWN_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::required_with_options(
                "mesh",
                BgParamType::Str,
                BgParamOptions::SRC_MESH_PATH,
            )
            .with_label("меш")
            .with_hint("procedural:cube"),
            BgParamSpec::with_default("script", BgParamType::Str, BgParamDefault::Str("")),
            BgParamSpec::with_default("collider", BgParamType::Bool, BgParamDefault::Bool(false)),
        ];
        P
    }
    fn param_map_prefixes(&self) -> &'static [&'static str] {
        &["params."]
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        use crate::model::BgParamValue;
        let mesh = node.param_str("mesh").to_string();
        let script = match node.param("script") {
            Some(BgParamValue::Str(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let collider = node.param_bool("collider", false);
        // Открытая карта params.<имя> → стартовые значения переменных
        // графа спавна (формат script_params).
        let mut params = std::collections::BTreeMap::new();
        for (k, v) in &node.params {
            if let Some(name) = k.strip_prefix("params.") {
                let value = match v {
                    BgParamValue::F32(x) => BgValue::F32(*x),
                    BgParamValue::Int(i) => BgValue::F32(*i as f32),
                    BgParamValue::Bool(b) => BgValue::Bool(*b),
                    BgParamValue::Vec3(a) => BgValue::Vec3(*a),
                    BgParamValue::Str(s) => BgValue::F32(s.parse().unwrap_or(0.0)),
                };
                params.insert(name.to_string(), value);
            }
        }
        let pos = if cx.plan.incoming_data.contains_key(&(node.id, 1)) {
            let p = cx.eval_in_vec3(1);
            glam::vec3(p[0], p[1], p[2])
        } else {
            cx.host
                .entity_position(cx.self_id)
                .unwrap_or(glam::Vec3::ZERO)
        };
        cx.host
            .spawn_script_object(&mesh, pos, collider, script.as_deref(), &params);
        cx.next();
    }
}

/// Заспавнить точечный свет (анимация огней скриптом): позиция без входа
/// — позиция сущности. Выход «свет» — id спавна (порт 1): его читает
/// «цель» SetPosition и прочих.
pub struct SpawnLight;

impl BgNodeDef for SpawnLight {
    fn kind_id(&self) -> &'static str {
        "spawn-light"
    }
    fn title(&self) -> &'static str {
        "Заспавнить свет"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SPAWN_LIGHT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        SPAWN_LIGHT_OUT
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let pos = if cx.plan.incoming_data.contains_key(&(node.id, 1)) {
            let p = cx.eval_in_vec3(1);
            glam::vec3(p[0], p[1], p[2])
        } else {
            cx.host
                .entity_position(cx.self_id)
                .unwrap_or(glam::Vec3::ZERO)
        };
        let color = cx.eval_in_vec3(2);
        let intensity = cx.eval_in_f32(3);
        let radius = cx.eval_in_f32(4);
        let spawned = cx.host.spawn_light(
            pos,
            glam::vec3(color[0], color[1], color[2]),
            intensity,
            radius,
        );
        cx.rt.local_set(node.id, spawned);
        cx.next();
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порт 1 — id заспавненного света (local ноды; 0 — спавна не
        // было); читается весь тик.
        Some(match port {
            1 => BgValue::Entity(cx.rt.local_ref::<u64>(node.id).copied().unwrap_or(0)),
            _ => BgValue::Entity(0),
        })
    }
}

/// Удалить сущность (цель без входа — своя). Отложенно до конца тика:
/// свой OnDeath и хвосты веток доживают кадр. Продолжение легально:
/// действия по уничтоженной цели — мимо.
pub struct Destroy;

impl BgNodeDef for Destroy {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "destroy"
    }
    fn title(&self) -> &'static str {
        "Удалить"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        DESTROY_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let target = cx.eval_in_entity(1);
        cx.host.destroy_entity(own_or(cx.self_id, target));
        cx.next();
    }
}

// f32-переменной сущности ← значение (хост-хранилище, не переменные
// графа: живут в мире и видны всем графам сущности).
const SET_ENTITY_VAR_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("значение", BgValue::F32(0.0)),
    data_in("цель", BgValue::Entity(0)),
];

/// f32-переменной сущности ← значение («цель» 0 — своя).
pub struct SetEntityVar;

impl BgNodeDef for SetEntityVar {
    fn kind_id(&self) -> &'static str {
        "set-entity-var"
    }
    fn title(&self) -> &'static str {
        "Перем. сущности ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_ENTITY_VAR_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("var", BgParamType::Str)];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        cx.host
            .set_entity_var_f32(own_or(cx.self_id, target), node.param_str("var"), value);
        cx.next();
    }
}
