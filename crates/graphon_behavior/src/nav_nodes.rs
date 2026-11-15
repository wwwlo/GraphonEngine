//! Навигация и связь графов поверх [`crate::host::BgHost`] (декомпозиция
//! доменных видов). MoveTo: путь строит хост (навмеш), шаг — капсульный
//! контроллер, состояние пути — в `BgRuntime::local` ноды. RunGraph:
//! немедленное исполнение подграфа в контексте текущей сущности и кадра —
//! вызов как функция (входы → переменные подграфа, выходы ← переменные).

use crate::compile::BgPlan;
use crate::cx::{EvalCx, ExecCx};
use crate::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgType, BgValue,
};
use crate::registry::{BgNodeCategory, BgNodeDef};
use crate::runtime::{tick, BgRuntime};
use glam::Vec3;
use std::any::Any;
use std::sync::Arc;

// ─── Таблицы портов (паритет ports.rs graphon_app) ───────────────────────

const MOVETO_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("куда", BgValue::Vec3([0.0; 3])),
    data_in("скорость", BgValue::F32(1.0)),
];
// Навигация: exec «прибыл»/«не удалось» + Bool «идёт» (путь в работе).
const MOVETO_OUT: &[BgPort] = &[
    exec_port("прибыл"),
    exec_port("не удалось"),
    data_out("идёт", BgType::Bool),
];
// Вызов подграфа: те же четыре слота (имена целевых переменных — в теле
// ноды); адресата нет — исполняется на текущей сущности.
const RUN_GRAPH_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("число", BgValue::F32(0.0)),
    data_in("флаг", BgValue::Bool(false)),
    data_in("вектор", BgValue::Vec3([0.0; 3])),
    data_in("сущность", BgValue::Entity(0)),
];
// Вызов подграфа: «далее» / «не удалось» (порты 0/1) + четыре data-выхода
// (порты 2..5) — значения переменных подграфа после исполнения.
const RUN_GRAPH_OUT: &[BgPort] = &[
    exec_port("далее"),
    exec_port("не удалось"),
    data_out("число", BgType::F32),
    data_out("флаг", BgType::Bool),
    data_out("вектор", BgType::Vec3),
    data_out("сущность", BgType::Entity),
];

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

// ─── RunGraph ────────────────────────────────────────────────────────────

/// Вызов подграфа (связь .geb): немедленное исполнение указанного .geb в
/// контексте ТЕКУЩЕЙ сущности и текущего кадра. Значения data-слотов
/// пишутся в переменные вызываемого графа (имена в теле ноды). Рантайм
/// вызова выбрасывается — отложенные ноды (Delay/MoveTo/Weapon) в
/// подграфе не завершатся (warn раз на сессию тика). Выход «далее» (0) —
/// успех, «не удалось» (1) — граф не загрузился/не компилируется.
pub struct RunGraph;

impl BgNodeDef for RunGraph {
    fn kind_id(&self) -> &'static str {
        "run-graph"
    }
    fn title(&self) -> &'static str {
        "Вызвать граф"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        RUN_GRAPH_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        RUN_GRAPH_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::required_with_options(
                "path",
                BgParamType::Str,
                BgParamOptions::SRC_GRAPH_PATH,
            )
            .with_label("путь")
            .with_hint("behaviors/x.geb"),
            BgParamSpec::with_default("f32_var", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("← число в")
                .with_hint("—"),
            BgParamSpec::with_default("bool_var", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("флаг в")
                .with_hint("—"),
            BgParamSpec::with_default("vec3_var", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("← вектор в")
                .with_hint("—"),
            BgParamSpec::with_default("entity_var", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("сущность в")
                .with_hint("—"),
            BgParamSpec::with_options(
                "restart",
                BgParamType::Str,
                BgParamDefault::Str("fresh"),
                BgParamOptions::Enum(&["fresh", "persistent"]),
            )
            .with_label("перезапуск")
            .with_hint(
                "fresh: свежий рантайм на вызов; persistent: подграф живёт и тикается кадрами",
            ),
        ];
        P
    }
    fn tick_persistent(
        &self,
        node: &BgNode,
        host: &mut dyn crate::host::BgHost,
        self_id: u64,
        rt: &mut BgRuntime,
        frame: &crate::host::BgFrame,
    ) {
        // Только режим persistent; до первого вызова подрантайма нет.
        if node.param_str_or("restart", "fresh") != "persistent" {
            return;
        }
        if let Some(sub) = rt.local_mut::<PersistentSub>(node.id) {
            tick(host, self_id, &sub.plan, &mut sub.rt, frame);
        }
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let path = node.param_str_or("path", "");
        let persistent = node.param_str_or("restart", "fresh") == "persistent";
        let fail = |cx: &mut ExecCx| {
            cx.rt.warn_once(
                "run-graph",
                format!("«Вызвать граф»: {path} не загрузился/не компилируется"),
            );
            cx.walk_to(1);
        };
        // План — из кеша хоста (загрузка + компиляция раз на граф).
        let Some(plan) = cx.host.behavior_plan(path) else {
            fail(cx);
            return;
        };
        let mut params = std::collections::BTreeMap::new();
        if !node.param_str_or("f32_var", "").is_empty() {
            params.insert(
                node.param_str_or("f32_var", "").to_string(),
                BgValue::F32(cx.eval_in_f32(1)),
            );
        }
        if !node.param_str_or("bool_var", "").is_empty() {
            params.insert(
                node.param_str_or("bool_var", "").to_string(),
                BgValue::Bool(cx.eval_in_bool(2)),
            );
        }
        if !node.param_str_or("vec3_var", "").is_empty() {
            params.insert(
                node.param_str_or("vec3_var", "").to_string(),
                BgValue::Vec3(cx.eval_in_vec3(3)),
            );
        }
        if !node.param_str_or("entity_var", "").is_empty() {
            params.insert(
                node.param_str_or("entity_var", "").to_string(),
                BgValue::Entity(cx.eval_in_entity(4)),
            );
        }
        if persistent {
            // Персистентный: подрантайм живёт в local ноды между кадрами
            // (тик в прологе кадра — tick_persistent). Входы — аргументы
            // СОЗДАНИЯ (пишутся раз, дальше подграф владеет своим
            // состоянием); отложенные ноды подграфа доигрывают через
            // кадры.
            let depth = cx.rt.depth + 1;
            let sub = cx
                .rt
                .local_entry::<PersistentSub>(node.id, || PersistentSub {
                    plan: Arc::clone(&plan),
                    rt: {
                        let mut r = BgRuntime::from_graph_with(&plan.graph, &params);
                        r.depth = depth;
                        r
                    },
                });
            sub.rt.depth = depth;
            let sub_plan = Arc::clone(&sub.plan);
            tick(cx.host, cx.self_id, &sub_plan, &mut sub.rt, cx.frame);
        } else {
            let mut rt = {
                if plan.node_defs.values().any(|d| d.is_latent()) {
                    cx.rt.warn_once(
                        "run-graph-latent",
                        format!("«Вызвать граф» {path}: отложенные ноды в подграфе не завершатся"),
                    );
                }
                BgRuntime::from_graph_with(&plan.graph, &params)
            };
            tick(cx.host, cx.self_id, &plan, &mut rt, cx.frame);
            // Рантайм вызова — в payload ноды кадра (выходы ← переменные
            // подграфа); дальше он выбрасывается — отложенные ноды
            // подграфа не завершатся.
            cx.set_payload((plan, Box::new(rt)));
        }
        cx.next();
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Выходы читают переменные вызванного графа после исполнения
        // (имена — те же, что для входов).
        let name = match port {
            2 => node.param_str_or("f32_var", ""),
            3 => node.param_str_or("bool_var", ""),
            4 => node.param_str_or("vec3_var", ""),
            _ => node.param_str_or("entity_var", ""),
        };
        if name.is_empty() {
            return Some(match port {
                2 => BgValue::F32(0.0),
                3 => BgValue::Bool(false),
                4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::Entity(0),
            });
        }
        let default = match port {
            2 => BgValue::F32(0.0),
            3 => BgValue::Bool(false),
            4 => BgValue::Vec3([0.0; 3]),
            _ => BgValue::Entity(0),
        };
        // Персистентный режим — переменные живого подрантайма; fresh —
        // payload кадра (свежий рантайм этого вызова).
        if let Some(sub) = cx.rt.local_ref::<PersistentSub>(node.id) {
            return match BgRuntime::var_index(&sub.plan, name) {
                Some(i) => Some(sub.rt.vars.get(i).cloned().unwrap_or(default)),
                None => Some(default),
            };
        }
        let Some((plan, callee_rt)) = cx.payload::<(Arc<BgPlan>, Box<BgRuntime>)>() else {
            return Some(default);
        };
        match BgRuntime::var_index(plan, name) {
            Some(i) => Some(callee_rt.vars.get(i).cloned().unwrap_or(default)),
            None => Some(default),
        }
    }
}

/// Персистентный подрантайм ноды RunGraph («перезапуск: persistent»):
/// живёт в `rt.local` между кадрами, тикается в прологе кадра.
struct PersistentSub {
    plan: Arc<BgPlan>,
    rt: BgRuntime,
}

/// Дефы навигации и связи графов.
pub fn nav_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![Arc::new(MoveTo), Arc::new(RunGraph)]
}
