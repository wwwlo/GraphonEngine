//! Действия постановочных актёров.
use std::sync::Arc;

use graphon_behavior::{
    data_in, exec_port, BgNode, BgNodeCategory, BgNodeDef, BgPort, BgValue, ExecCx, EXEC_IN,
    EXEC_NEXT,
};

pub(super) fn actor_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![Arc::new(TeleportEntity)]
}

struct TeleportEntity;

impl BgNodeDef for TeleportEntity {
    fn kind_id(&self) -> &'static str {
        "teleport-entity"
    }

    fn title(&self) -> &'static str {
        "Телепортировать объект"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[
            EXEC_IN,
            data_in("позиция", BgValue::Vec3([0.0; 3])),
            data_in("объект", BgValue::Entity(0)),
            data_in("сбросить скорость", BgValue::Bool(true)),
        ];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];
        OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let pos = glam::Vec3::from_array(cx.eval_in_vec3(1));
        let entity = cx.eval_in_entity(2);
        let target = if entity == 0 { cx.self_id } else { entity };
        let clear_velocity = cx.eval_in_bool(3);
        if cx.host.teleport(target, pos, clear_velocity) {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }
}
