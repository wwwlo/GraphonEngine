//! Домен навигации поверх [`graphon_behavior::host::BgHost`]: MoveTo по
//! навмешу (путь строит хост, шаг — капсульный контроллер, состояние пути
//! — в `BgRuntime::local` ноды). Ядро знает только форму (BgHost).

use glam::Vec3;
use graphon_behavior::cx::{EvalCx, ExecCx};
use graphon_behavior::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamSpec, BgParamType, BgPort, BgType,
    BgValue,
};
use graphon_behavior::registry::{BgNodeCategory, BgNodeDef};

// ─── Таблицы портов (паритет прежних таблиц ядра) ────────────────────────

const MOVETO_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("куда", BgValue::Vec3([0.0; 3])),
    data_in("скорость", BgValue::F32(1.0)),
];
const MOVETO_OUT: &[BgPort] = &[
    exec_port("прибыл"),
    exec_port("не удалось"),
    data_out("идёт", BgType::Bool),
];
use std::any::Any;
use std::sync::Arc;

// ─── MoveTo ──────────────────────────────────────────────────────────────

/// Состояние ноды MoveTo: построенный путь и текущая точка.
/// Ключ — id ноды (как у weapons/chase_cooldowns).
#[derive(Clone, Debug)]
pub struct MoveToPathState {
    /// Цель последнего построения пути (реплан при сдвиге >0.2 м).
    pub target: Vec3,
    /// Точки пути (funnel): [поднятый старт … поднятая цель].
    pub waypoints: Vec<Vec3>,
    /// Индекс текущей точки.
    pub idx: usize,
}

/// DTO [`MoveToPathState`] для сейвов (Э2): Vec3 → массивы. Путь не
/// перестраивается после загрузки (точки сохранены; реплан случится при
/// сдвиге цели, как обычно).
#[derive(serde::Serialize, serde::Deserialize)]
struct MoveToPathSave {
    target: [f32; 3],
    waypoints: Vec<[f32; 3]>,
    idx: usize,
}

/// Идти к точке по навмешу. Первый пуск (или сдвиг цели >0.2 м) строит
/// путь; каждая активация — шаг капсульным контроллером к текущей точке.
/// Дошёл — exec «прибыл» (порт 0), пути нет — «не удалось» (порт 1); в
/// пути — None (латентный шаг).
pub struct MoveTo;

/// Кеш параметров (числа — раз на компиляцию; шаблон для горячих дефов).
/// Строки не кешируются — заимствуются из node без аллокаций.
#[derive(Clone, Copy)]
struct MoveToBaked {
    radius: f32,
    half_height: f32,
    arrive: f32,
}

impl MoveToBaked {
    fn of(node: &BgNode) -> Self {
        Self {
            radius: node.param_f32("radius", 0.4),
            half_height: node.param_f32("half_height", 0.5),
            arrive: node.param_f32("arrive", 0.3),
        }
    }
}

impl BgNodeDef for MoveTo {
    fn kind_id(&self) -> &'static str {
        "move-to"
    }
    fn title(&self) -> &'static str {
        "Идти к точке"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Navigation
    }
    fn is_latent(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        MOVETO_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        MOVETO_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::with_default("radius", BgParamType::F32, BgParamDefault::F32(0.4))
                .with_label("R:")
                .with_range(0.05, 2.0)
                .with_speed(0.02),
            BgParamSpec::with_default("half_height", BgParamType::F32, BgParamDefault::F32(0.5))
                .with_label("H:")
                .with_range(0.05, 2.0)
                .with_speed(0.02),
            BgParamSpec::with_default("arrive", BgParamType::F32, BgParamDefault::F32(0.3))
                .with_label("±:")
                .with_range(0.05, 3.0)
                .with_speed(0.02),
        ];
        P
    }
    fn bake(&self, node: &BgNode) -> Result<Option<Arc<dyn Any + Send + Sync>>, String> {
        Ok(Some(Arc::new(MoveToBaked::of(node))))
    }
    // Сейв-хуки (Э2): построенный путь и текущая точка переживают загрузку.
    fn save_local(
        &self,
        _node: &BgNode,
        local: &dyn Any,
        _reg: &graphon_behavior::BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        let st = local.downcast_ref::<MoveToPathState>()?;
        serde_yaml_ng::to_value(MoveToPathSave {
            target: st.target.to_array(),
            waypoints: st.waypoints.iter().map(|w| w.to_array()).collect(),
            idx: st.idx,
        })
        .ok()
    }
    fn load_local(
        &self,
        _node: &BgNode,
        value: serde_yaml_ng::Value,
        _reg: &graphon_behavior::BgNodeRegistry,
        _host: &mut dyn graphon_behavior::BgHost,
    ) -> Option<Box<dyn Any + Send>> {
        let s: MoveToPathSave = serde_yaml_ng::from_value(value).ok()?;
        Some(Box::new(MoveToPathState {
            target: Vec3::from_array(s.target),
            waypoints: s.waypoints.into_iter().map(Vec3::from_array).collect(),
            idx: s.idx,
        }))
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let b = cx
            .baked::<MoveToBaked>()
            .copied()
            .unwrap_or_else(|| MoveToBaked::of(node));
        let (radius, half_height, arrive) = (b.radius, b.half_height, b.arrive);
        let t = cx.eval_in_vec3(1);
        let target = glam::vec3(t[0], t[1], t[2]);
        let speed = cx.eval_in_f32(2).max(0.0);
        let pos = cx
            .host
            .entity_position(cx.self_id)
            .unwrap_or(glam::Vec3::ZERO);
        let stale = match cx.rt.local_ref::<MoveToPathState>(node.id) {
            None => true,
            Some(st) => (st.target - target).length_squared() > 0.04,
        };
        if stale {
            match cx.host.nav_path(pos, target) {
                Some(wps) if !wps.is_empty() => {
                    cx.rt.local_set::<MoveToPathState>(
                        node.id,
                        MoveToPathState {
                            target,
                            waypoints: wps,
                            idx: 0,
                        },
                    );
                }
                _ => {
                    cx.rt.local_remove(node.id);
                    cx.walk_to(1);
                    return;
                }
            }
        }
        let mut arrived = false;
        if let Some(st) = cx.rt.local_mut::<MoveToPathState>(node.id) {
            let wp = st.waypoints[st.idx];
            let dx = wp.x - pos.x;
            let dz = wp.z - pos.z;
            let d = (dx * dx + dz * dz).sqrt();
            if d <= arrive.max(0.05) {
                if st.idx + 1 == st.waypoints.len() {
                    arrived = true;
                } else {
                    st.idx += 1;
                }
            } else if d > 1e-6 {
                // Горизонтальный шаг; вертикаль — за контроллером
                // (гравитация/склоны/ступеньки в move_character хоста).
                let step = glam::vec3(dx / d, 0.0, dz / d) * (speed * cx.frame.dt);
                cx.host.move_character(
                    cx.self_id,
                    step,
                    radius.max(1e-3),
                    half_height.max(1e-3),
                    cx.frame.dt,
                );
            }
        }
        if arrived {
            cx.rt.local_remove(node.id);
            cx.walk_to(0);
            return;
        }
        // В пути — латентный шаг, продолжения нет.
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порт 2 «идёт» — путь в работе.
        Some(match port {
            2 => BgValue::Bool(cx.rt.local_ref::<MoveToPathState>(node.id).is_some()),
            _ => BgValue::Bool(false),
        })
    }
}

/// Дефы навигации (домен app).
pub fn nav_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![Arc::new(MoveTo)]
}
