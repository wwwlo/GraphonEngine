//! Мир-чтения и динамические теги поверх методов [`crate::host::BgHost`]
//! (декомпозиция доменных видов: деф в ЯДРЕ, мир — только trait-методы,
//! никакого downcast). Read-ноды вычисляют выход лениво через `eval_out`;
//! теги — exec-действия.

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgType, BgValue, BOOL_VAL, ENTITY_VAL, F32_VAL, NEXT_OUT, VEC3_VAL,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef, BgWorldFields};

// ─── Таблицы портов (паритет ports.rs graphon_app) ───────────────────────

const WHO_IN: &[BgPort] = &[data_in("у кого", BgValue::Entity(0))];
const SET_TAG_IN: &[BgPort] = &[exec_port("пуск"), data_in("цель", BgValue::Entity(0))];

const CAM_RAY_OUT: &[BgPort] = &[
    data_out("откуда", BgType::Vec3),
    data_out("взгляд", BgType::Vec3),
];
const GET_PARENT_OUT: &[BgPort] = &[
    data_out("родитель", BgType::Entity),
    data_out("есть родитель", BgType::Bool),
];

/// Схема тега (обязательный, из словаря проекта) + флаг «с детьми».
const fn tag_specs() -> &'static [BgParamSpec] {
    const P: &[BgParamSpec] = &[
        BgParamSpec::required_with_options("tag", BgParamType::Str, BgParamOptions::SRC_TAGS)
            .with_label("тег"),
        BgParamSpec::with_default(
            "include_children",
            BgParamType::Bool,
            BgParamDefault::Bool(false),
        )
        .with_label("и дочерние")
        .with_hint("матч по префиксу: «ai.enemy» захватывает «ai.enemy.ranged»"),
    ];
    P
}

/// Позиция сущности в мире (вход без подключения — своя сущность).
pub struct GetPosition;

impl BgNodeDef for GetPosition {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::POSITION)
    }
    fn kind_id(&self) -> &'static str {
        "get-position"
    }
    fn title(&self) -> &'static str {
        "Позиция"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        if cx.rt.resumable {
            return cx
                .rt
                .portable_position(cx.host, cx.self_id)
                .map(BgValue::Vec3);
        }
        let who = cx.eval_in_entity(0);
        let id = own_or(cx.self_id, who);
        match cx.host.entity_position(id) {
            Some(p) => Some(BgValue::Vec3(p.to_array())),
            None => {
                cx.rt
                    .warn_once("pos-read", format!("позиция: сущность {id} не найдена"));
                Some(BgValue::Vec3([0.0; 3]))
            }
        }
    }
}

/// Родитель сущности (вход без подключения — своя сущность). У корня
/// возвращает id 0 и «есть родитель» = false.
pub struct GetParent;

impl BgNodeDef for GetParent {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::PARENT)
    }
    fn kind_id(&self) -> &'static str {
        "get-parent"
    }
    fn title(&self) -> &'static str {
        "Родитель"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        GET_PARENT_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let who = cx.eval_in_entity(0);
        let parent = cx.host.entity_parent(own_or(cx.self_id, who));
        match port {
            0 => Some(BgValue::Entity(parent.unwrap_or(0))),
            1 => Some(BgValue::Bool(parent.is_some())),
            _ => None,
        }
    }
}

/// Yaw игровой камеры (радианы).
pub struct GetCameraYaw;

impl BgNodeDef for GetCameraYaw {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::CAMERA)
    }
    fn kind_id(&self) -> &'static str {
        "get-camera-yaw"
    }
    fn title(&self) -> &'static str {
        "Yaw камеры"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.host.camera_yaw()))
    }
}

/// Вертикальный FOV камеры-сущности (вход 0 — своя сущность).
pub struct GetCameraFov;

impl BgNodeDef for GetCameraFov {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::FOV)
    }
    fn kind_id(&self) -> &'static str {
        "get-camera-fov"
    }
    fn title(&self) -> &'static str {
        "FOV камеры"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let who = own_or(cx.self_id, cx.eval_in_entity(0));
        Some(BgValue::F32(cx.host.camera_fov(who).unwrap_or(50.0)))
    }
}

/// Вертикаль гравитации мира Play (м/с²).
pub struct GetGravityY;

impl BgNodeDef for GetGravityY {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::GRAVITY)
    }
    fn kind_id(&self) -> &'static str {
        "get-gravity-y"
    }
    fn title(&self) -> &'static str {
        "Гравитация Y"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.host.gravity_y()))
    }
}

/// Здоровье (f32-переменная графа, обычно «hp»): своя сущность — из
/// собственного рантайма (warn, если переменной нет); чужая — через хост
/// (тихий None → 0).
pub struct GetHealth;

impl BgNodeDef for GetHealth {
    fn access(&self) -> BgNodeAccess {
        // Runtime variables may be written by preceding local jobs in the
        // same pass; the live host also excludes the currently running entry.
        BgNodeAccess::MAIN_THREAD
    }
    fn kind_id(&self) -> &'static str {
        "get-health"
    }
    fn title(&self) -> &'static str {
        "Здоровье"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_default(
            "var",
            BgParamType::Str,
            BgParamDefault::Str("hp"),
        )];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let var = node.param_str_or("var", "hp");
        let who = cx.eval_in_entity(0);
        let v = if who == 0 {
            cx.rt.get_var(cx.plan, var)
        } else {
            cx.host.entity_var_f32(who, var).unwrap_or(0.0)
        };
        Some(BgValue::F32(v))
    }
}

/// f32-переменная сущности (хост-хранилище, в отличие от переменных
/// графа): имя в параметре, «у кого» 0 — своя. Пара к set-entity-var.
pub struct GetEntityVar;

impl BgNodeDef for GetEntityVar {
    fn access(&self) -> BgNodeAccess {
        // Runtime variables may be written by preceding local jobs in the
        // same pass; the live host also excludes the currently running entry.
        BgNodeAccess::MAIN_THREAD
    }
    fn kind_id(&self) -> &'static str {
        "get-entity-var"
    }
    fn title(&self) -> &'static str {
        "Перем. сущности"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("var", BgParamType::Str)];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let who = cx.eval_in_entity(0);
        Some(BgValue::F32(
            cx.host
                .entity_var_f32(own_or(cx.self_id, who), node.param_str("var"))
                .unwrap_or(0.0),
        ))
    }
}

/// Числовой параметр машины анимации (bool-параметры — 1/0); None — 0.
pub struct GetMachineParam;

impl BgNodeDef for GetMachineParam {
    fn access(&self) -> BgNodeAccess {
        // Machine runtime пока не входит в immutable behavior snapshot.
        BgNodeAccess::MAIN_THREAD
    }
    fn kind_id(&self) -> &'static str {
        "get-machine-param"
    }
    fn title(&self) -> &'static str {
        "Машина: параметр (значение)"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_default(
            "param",
            BgParamType::Str,
            BgParamDefault::Str(""),
        )];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let param = node.param_str_or("param", "");
        let who = cx.eval_in_entity(0);
        let id = own_or(cx.self_id, who);
        Some(BgValue::F32(
            cx.host.machine_param_f32(id, param).unwrap_or(0.0),
        ))
    }
}

/// Есть ли тег у сущности (вход без подключения — своя).
pub struct HasTag;

impl BgNodeDef for HasTag {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::TAGS)
    }
    fn kind_id(&self) -> &'static str {
        "has-tag"
    }
    fn title(&self) -> &'static str {
        "Есть тег"
    }
    fn title_of(&self, node: &BgNode) -> String {
        format!(
            "Есть тег «{}»{}",
            node.param_str_or("tag", ""),
            if node.param_bool("include_children", false) {
                "+"
            } else {
                ""
            }
        )
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        WHO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        tag_specs()
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let tag = node.param_str("tag");
        let include_children = node.param_bool("include_children", false);
        let who = cx.eval_in_entity(0);
        let id = own_or(cx.self_id, who);
        Some(BgValue::Bool(cx.host.has_tag(id, tag, include_children)))
    }
}

/// Первая сущность с тегом (0 — нет совпадений).
pub struct FindByTag;

impl BgNodeDef for FindByTag {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::TAGS)
    }
    fn kind_id(&self) -> &'static str {
        "find-by-tag"
    }
    fn title(&self) -> &'static str {
        "Найти по тегу"
    }
    fn title_of(&self, node: &BgNode) -> String {
        format!(
            "Найти «{}»{}",
            node.param_str_or("tag", ""),
            if node.param_bool("include_children", false) {
                "+"
            } else {
                ""
            }
        )
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        ENTITY_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        tag_specs()
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let tag = node.param_str("tag");
        let include_children = node.param_bool("include_children", false);
        let id = cx
            .host
            .find_by_tag(tag, include_children)
            .first()
            .copied()
            .unwrap_or(0);
        Some(BgValue::Entity(id))
    }
}

/// Луч из игровой камеры: откуда + взгляд — пара для «Пустить луч».
pub struct CameraRay;

impl BgNodeDef for CameraRay {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::world_read(BgWorldFields::CAMERA)
    }
    fn kind_id(&self) -> &'static str {
        "camera-ray"
    }
    fn title(&self) -> &'static str {
        "Луч камеры"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        CAM_RAY_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (origin, dir) = cx
            .host
            .camera_ray()
            .unwrap_or((glam::Vec3::ZERO, glam::Vec3::NEG_Z));
        Some(BgValue::Vec3(match port {
            0 => origin.to_array(),
            _ => dir.to_array(),
        }))
    }
}

/// Общая нода тегов: AddTag/RemoveTag — цель с входа «цель» (0 — своя),
/// тег — параметр ноды. Изменения сразу видны find_by_tag (хост бампит
/// кеш запросов).
fn exec_tag(add: bool, node: &BgNode, cx: &mut ExecCx) {
    let tag = node.param_str("tag");
    let target = cx.eval_in_entity(1);
    let who = own_or(cx.self_id, target);
    if add {
        cx.host.add_tag(who, tag);
    } else {
        cx.host.remove_tag(who, tag);
    }
    cx.next();
}

/// Дать тег сущности.
pub struct AddTag;

impl BgNodeDef for AddTag {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::deferred_write(BgWorldFields::TAGS)
    }
    fn kind_id(&self) -> &'static str {
        "add-tag"
    }
    fn title(&self) -> &'static str {
        "Дать тег"
    }
    fn title_of(&self, node: &BgNode) -> String {
        format!("Дать тег «{}»", node.param_str_or("tag", ""))
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_TAG_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "tag",
            BgParamType::Str,
            BgParamOptions::SRC_TAGS,
        )];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        exec_tag(true, node, cx);
    }
}

/// Снять тег сущности.
pub struct RemoveTag;

impl BgNodeDef for RemoveTag {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::deferred_write(BgWorldFields::TAGS)
    }
    fn kind_id(&self) -> &'static str {
        "remove-tag"
    }
    fn title(&self) -> &'static str {
        "Снять тег"
    }
    fn title_of(&self, node: &BgNode) -> String {
        format!("Снять тег «{}»", node.param_str_or("tag", ""))
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_TAG_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "tag",
            BgParamType::Str,
            BgParamOptions::SRC_TAGS,
        )];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        exec_tag(false, node, cx);
    }
}

/// Дефы мир-чтений и тегов (порядок — регистрации; палитра сортирует по
/// категориям сама).
pub fn world_read_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(GetPosition),
        std::sync::Arc::new(GetParent),
        std::sync::Arc::new(GetCameraYaw),
        std::sync::Arc::new(GetCameraFov),
        std::sync::Arc::new(GetGravityY),
        std::sync::Arc::new(GetHealth),
        std::sync::Arc::new(GetEntityVar),
        std::sync::Arc::new(GetMachineParam),
        std::sync::Arc::new(HasTag),
        std::sync::Arc::new(FindByTag),
        std::sync::Arc::new(CameraRay),
        std::sync::Arc::new(AddTag),
        std::sync::Arc::new(RemoveTag),
    ]
}
