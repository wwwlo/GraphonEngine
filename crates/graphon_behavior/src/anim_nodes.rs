//! Анимация поверх [`crate::host::BgHost`] (декомпозиция доменных видов):
//! клипы, машины .geam, NLA, секции, бленд-спейсы, слои, root motion и
//! цели наведения. Строки клипов/записей («тег или имя») резолвит хост;
//! цель без входа (0) — своя сущность.

use crate::cx::{own_or, ExecCx};
use crate::model::{
    data_in, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType, BgPort,
    BgValue, NEXT_OUT,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};

const ANIM_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("слой", BgValue::F32(0.0)),
    data_in("фейд", BgValue::F32(0.3)),
    data_in("цель", BgValue::Entity(0)),
];
const STOP_ANIM_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("фейд", BgValue::F32(0.3)),
    data_in("цель", BgValue::Entity(0)),
];
const MACHINE_ANIM_IN: &[BgPort] = &[exec_port("пуск"), data_in("цель", BgValue::Entity(0))];
const SET_MACHINE_IN: &[BgPort] = &[exec_port("пуск"), data_in("цель", BgValue::Entity(0))];
const SET_MACHINE_FADE_IN: &[BgPort] = &[exec_port("пуск")];
const SET_MACHINE_PARAM_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("значение", BgValue::F32(0.0)),
    data_in("цель", BgValue::Entity(0)),
];
const SET_MACHINE_PARAM_BOOL_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("значение", BgValue::Bool(false)),
    data_in("цель", BgValue::Entity(0)),
];
const PLAY_NLA_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("скорость", BgValue::F32(1.0)),
    data_in("цель", BgValue::Entity(0)),
];
const STOP_NLA_IN: &[BgPort] = &[exec_port("пуск"), data_in("цель", BgValue::Entity(0))];
const PLAY_SECTION_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("секция", BgValue::F32(0.0)),
    data_in("слой", BgValue::F32(0.0)),
    data_in("фейд", BgValue::F32(0.3)),
    data_in("цель", BgValue::Entity(0)),
];
const JUMP_SECTION_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("секция", BgValue::F32(0.0)),
    data_in("слой", BgValue::F32(0.0)),
    data_in("цель", BgValue::Entity(0)),
];
const PLAY_SPACE_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("спейс", BgValue::F32(0.0)),
    data_in("слой", BgValue::F32(0.0)),
    data_in("фейд", BgValue::F32(0.3)),
    data_in("цель", BgValue::Entity(0)),
];
const STOP_SPACE_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("спейс", BgValue::F32(0.0)),
    data_in("фейд", BgValue::F32(0.3)),
    data_in("цель", BgValue::Entity(0)),
];
const SET_PARAM_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("ось", BgValue::F32(0.0)),
    data_in("значение", BgValue::F32(0.0)),
    data_in("цель", BgValue::Entity(0)),
];
const LAYER_WEIGHT_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("слой", BgValue::F32(0.0)),
    data_in("вес", BgValue::F32(1.0)),
    data_in("цель", BgValue::Entity(0)),
];
const ROOT_MOTION_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("вкл", BgValue::Bool(true)),
    data_in("цель", BgValue::Entity(0)),
];
const TARGETS_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("вкл", BgValue::Bool(true)),
    data_in("на кого", BgValue::Entity(0)),
];

/// Цели наведения: вкл=false или «на кого»=0 — сброс (плавный отвод).
fn aim_target_of(cx: &mut ExecCx) -> Option<u64> {
    let on = cx.eval_in_bool(1);
    let at = cx.eval_in_entity(2);
    if on && at != 0 {
        Some(at)
    } else {
        None
    }
}

/// Играть клип (строка «имя|тег|старый индекс», резолв — хост).
pub struct PlayAnim;

impl BgNodeDef for PlayAnim {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "play-anim"
    }
    fn title(&self) -> &'static str {
        "Играть клип"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        ANIM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("clip", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("клип")
                    .with_hint("тег или имя клипа"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let layer = cx.eval_in_f32(1).max(0.0) as usize;
        let fade = cx.eval_in_f32(2);
        let target = cx.eval_in_entity(3);
        cx.host.play_anim(
            own_or(cx.self_id, target),
            node.param_str_or("clip", ""),
            layer,
            fade,
        );
        cx.next();
    }
}

/// Погасить клип (фейд к базовой позе).
pub struct StopAnim;

impl BgNodeDef for StopAnim {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "stop-anim"
    }
    fn title(&self) -> &'static str {
        "Остановить клип"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        STOP_ANIM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("clip", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("клип")
                    .with_hint("тег или имя клипа"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let fade = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        cx.host.stop_anim(
            own_or(cx.self_id, target),
            node.param_str_or("clip", ""),
            fade,
        );
        cx.next();
    }
}

/// Машина: переход по кривым записи (.geam, назначена аниматору цели).
/// Фейды не портами — кривыми fade_in/fade_out записей.
pub struct PlayMachineAnim;

impl BgNodeDef for PlayMachineAnim {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "play-machine-anim"
    }
    fn title(&self) -> &'static str {
        "Машина: играть"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        MACHINE_ANIM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("entry", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("запись")
                    .with_hint("имя записи .geam"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target = cx.eval_in_entity(1);
        cx.host
            .play_machine_anim(own_or(cx.self_id, target), node.param_str_or("entry", ""));
        cx.next();
    }
}

/// Машина: погасить запись (фейд к базовой позе).
pub struct StopMachineAnim;

impl BgNodeDef for StopMachineAnim {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "stop-machine-anim"
    }
    fn title(&self) -> &'static str {
        "Машина: остановить"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        MACHINE_ANIM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("entry", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("запись")
                    .with_hint("имя записи .geam"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target = cx.eval_in_entity(1);
        cx.host
            .stop_machine_anim(own_or(cx.self_id, target), node.param_str_or("entry", ""));
        cx.next();
    }
}

/// Машина: назначить/снять привязку .geam по rel-пути (пустой путь —
/// снять). Битый/отсутствующий файл — warn хоста, exec продолжается.
pub struct SetMachine;

impl BgNodeDef for SetMachine {
    fn kind_id(&self) -> &'static str {
        "set-machine"
    }
    fn title(&self) -> &'static str {
        "Машина: назначить"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_MACHINE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_options(
            "path",
            BgParamType::Str,
            BgParamDefault::Str(""),
            BgParamOptions::SRC_MACHINE_PATH,
        )
        .with_label("машина")
        .with_hint("путь .geam (пусто — снять)")];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target = cx.eval_in_entity(1);
        cx.host
            .set_machine(own_or(cx.self_id, target), node.param_str_or("path", ""));
        cx.next();
    }
}

/// Глобальный темп кроссфейдов машин (slow-mo/хит-стоп) — те же кривые,
/// длительности × множитель.
pub struct SetMachineFade;

impl BgNodeDef for SetMachineFade {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-machine-fade"
    }
    fn title(&self) -> &'static str {
        "Машина: темп фейдов"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_MACHINE_FADE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("scale", BgParamType::F32, BgParamDefault::F32(1.0))
                    .with_label("темп")
                    .with_range(0.0, 10.0)
                    .with_speed(0.01),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        cx.host
            .set_machine_fade(node.param_f32("scale", 1.0).max(0.0));
        cx.next();
    }
}

/// Числовой параметр графа состояний — виден условиям переходов в том же
/// кадре (машина тикает до behavior-графов).
pub struct SetMachineParamF32;

impl BgNodeDef for SetMachineParamF32 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-machine-param-f32"
    }
    fn title(&self) -> &'static str {
        "Машина: параметр (число)"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_MACHINE_PARAM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("param", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("параметр")
                    .with_hint("имя параметра .geam"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        cx.host.set_machine_param_f32(
            own_or(cx.self_id, target),
            node.param_str_or("param", ""),
            value,
        );
        cx.next();
    }
}

/// Bool-параметр графа состояний.
pub struct SetMachineParamBool;

impl BgNodeDef for SetMachineParamBool {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-machine-param-bool"
    }
    fn title(&self) -> &'static str {
        "Машина: параметр (флаг)"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_MACHINE_PARAM_BOOL_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("param", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("параметр")
                    .with_hint("имя параметра .geam"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_bool(1);
        let target = cx.eval_in_entity(2);
        cx.host.set_machine_param_bool(
            own_or(cx.self_id, target),
            node.param_str_or("param", ""),
            value,
        );
        cx.next();
    }
}

/// Играть NLA-композицию (.genla); вход «скорость» > 0 — темп поверх
/// дефолта.
pub struct PlayNla;

impl BgNodeDef for PlayNla {
    fn kind_id(&self) -> &'static str {
        "play-nla"
    }
    fn title(&self) -> &'static str {
        "Играть NLA"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        PLAY_NLA_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_options(
            "nla",
            BgParamType::Str,
            BgParamDefault::Str(""),
            BgParamOptions::SRC_NLA_PATH,
        )
        .with_label("nla")
        .with_hint("путь .genla")];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let speed = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        cx.host.play_nla(
            own_or(cx.self_id, target),
            node.param_str_or("nla", ""),
            speed,
        );
        cx.next();
    }
}

/// Снять NLA-композицию с аниматора цели.
pub struct StopNla;

impl BgNodeDef for StopNla {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "stop-nla"
    }
    fn title(&self) -> &'static str {
        "Остановить NLA"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        STOP_NLA_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let target = cx.eval_in_entity(1);
        cx.host.stop_nla(own_or(cx.self_id, target));
        cx.next();
    }
}

/// Играть секцию клипа (локальный диапазон) на слое.
pub struct PlaySection;

impl BgNodeDef for PlaySection {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "play-section"
    }
    fn title(&self) -> &'static str {
        "Играть секцию"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        PLAY_SECTION_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let section = cx.eval_in_f32(1).max(0.0) as usize;
        let layer = cx.eval_in_f32(2).max(0.0) as usize;
        let fade = cx.eval_in_f32(3);
        let target = cx.eval_in_entity(4);
        cx.host
            .play_section(own_or(cx.self_id, target), section, layer, fade);
        cx.next();
    }
}

/// Прыжок в секцию без фейда.
pub struct JumpSection;

impl BgNodeDef for JumpSection {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "jump-section"
    }
    fn title(&self) -> &'static str {
        "Прыжок в секцию"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        JUMP_SECTION_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let section = cx.eval_in_f32(1).max(0.0) as usize;
        let layer = cx.eval_in_f32(2).max(0.0) as usize;
        let target = cx.eval_in_entity(3);
        cx.host
            .jump_section(own_or(cx.self_id, target), section, layer);
        cx.next();
    }
}

/// Играть бленд-спейс на слое аниматора.
pub struct PlayBlendSpace;

impl BgNodeDef for PlayBlendSpace {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "play-blend-space"
    }
    fn title(&self) -> &'static str {
        "Играть спейс"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        PLAY_SPACE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let space = cx.eval_in_f32(1).max(0.0) as usize;
        let layer = cx.eval_in_f32(2).max(0.0) as usize;
        let fade = cx.eval_in_f32(3);
        let target = cx.eval_in_entity(4);
        cx.host
            .play_blend_space(own_or(cx.self_id, target), space, layer, fade);
        cx.next();
    }
}

/// Погасить бленд-спейс (во всех слоях).
pub struct StopBlendSpace;

impl BgNodeDef for StopBlendSpace {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "stop-blend-space"
    }
    fn title(&self) -> &'static str {
        "Остановить спейс"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        STOP_SPACE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let space = cx.eval_in_f32(1).max(0.0) as usize;
        let fade = cx.eval_in_f32(2);
        let target = cx.eval_in_entity(3);
        cx.host
            .stop_blend_space(own_or(cx.self_id, target), space, fade);
        cx.next();
    }
}

/// Параметр бленд-спейсов (ось axis) в единицах осей.
pub struct SetAnimParam;

impl BgNodeDef for SetAnimParam {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-anim-param"
    }
    fn title(&self) -> &'static str {
        "Параметр спейса"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_PARAM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let axis = cx.eval_in_f32(1).max(0.0) as usize;
        let value = cx.eval_in_f32(2);
        let target = cx.eval_in_entity(3);
        cx.host
            .set_anim_param(own_or(cx.self_id, target), axis, value);
        cx.next();
    }
}

/// Вес слоя анимации.
pub struct SetLayerWeight;

impl BgNodeDef for SetLayerWeight {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-layer-weight"
    }
    fn title(&self) -> &'static str {
        "Вес слоя"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        LAYER_WEIGHT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let layer = cx.eval_in_f32(1).max(0.0) as usize;
        let weight = cx.eval_in_f32(2);
        let target = cx.eval_in_entity(3);
        cx.host
            .set_layer_weight(own_or(cx.self_id, target), layer, weight);
        cx.next();
    }
}

/// Рут-моушен клипов (перемещение из анимации в контроллер).
pub struct SetRootMotion;

impl BgNodeDef for SetRootMotion {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-root-motion"
    }
    fn title(&self) -> &'static str {
        "Root motion"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        ROOT_MOTION_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let on = cx.eval_in_bool(1);
        let target = cx.eval_in_entity(2);
        cx.host.set_root_motion(own_or(cx.self_id, target), on);
        cx.next();
    }
}

/// Цель наведения прицела (ставится своей сущности).
pub struct SetAimTarget;

impl BgNodeDef for SetAimTarget {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-aim-target"
    }
    fn title(&self) -> &'static str {
        "Цель прицела"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        TARGETS_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let at = aim_target_of(cx);
        cx.host.set_aim_target(cx.self_id, at);
        cx.next();
    }
}

/// Цель взгляда (голова/глаза следят).
pub struct SetLookTarget;

impl BgNodeDef for SetLookTarget {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-look-target"
    }
    fn title(&self) -> &'static str {
        "Цель взгляда"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        TARGETS_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let at = aim_target_of(cx);
        cx.host.set_look_target(cx.self_id, at);
        cx.next();
    }
}

/// Цель IK-ригга.
pub struct SetIkTarget;

impl BgNodeDef for SetIkTarget {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-ik-target"
    }
    fn title(&self) -> &'static str {
        "Цель IK"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        TARGETS_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let at = aim_target_of(cx);
        cx.host.set_ik_target(cx.self_id, at);
        cx.next();
    }
}

/// Цель IK-полосы NLA (strip — параметр ноды).
pub struct SetNlaIkTarget;

impl BgNodeDef for SetNlaIkTarget {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::DEFERRED_WRITE
    }

    fn kind_id(&self) -> &'static str {
        "set-nla-ik-target"
    }
    fn title(&self) -> &'static str {
        "Цель IK NLA"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }
    fn inputs(&self) -> &'static [BgPort] {
        TARGETS_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("strip", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("стрип")
                    .with_hint("имя ИК-стрипа (цель «скрипт»)"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let at = aim_target_of(cx);
        cx.host
            .set_nla_ik_target(cx.self_id, node.param_str_or("strip", ""), at);
        cx.next();
    }
}

/// Дефы анимации (клипы/машины/NLA/секции/спейсы/слои/цели).
pub fn anim_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(PlayAnim),
        std::sync::Arc::new(StopAnim),
        std::sync::Arc::new(PlayMachineAnim),
        std::sync::Arc::new(StopMachineAnim),
        std::sync::Arc::new(SetMachine),
        std::sync::Arc::new(SetMachineFade),
        std::sync::Arc::new(SetMachineParamF32),
        std::sync::Arc::new(SetMachineParamBool),
        std::sync::Arc::new(PlayNla),
        std::sync::Arc::new(StopNla),
        std::sync::Arc::new(PlaySection),
        std::sync::Arc::new(JumpSection),
        std::sync::Arc::new(PlayBlendSpace),
        std::sync::Arc::new(StopBlendSpace),
        std::sync::Arc::new(SetAnimParam),
        std::sync::Arc::new(SetLayerWeight),
        std::sync::Arc::new(SetRootMotion),
        std::sync::Arc::new(SetAimTarget),
        std::sync::Arc::new(SetLookTarget),
        std::sync::Arc::new(SetIkTarget),
        std::sync::Arc::new(SetNlaIkTarget),
    ]
}
