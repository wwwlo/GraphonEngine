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
use std::sync::Arc;

// ─── Таблицы портов (паритет ports.rs graphon_app) ───────────────────────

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
    fn has_persistent_tick(&self) -> bool {
        true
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
            // Персистентный: подрантайм живёт в local ноды между кадрами.
            // Входы — аргументы СОЗДАНИЯ (пишутся раз, дальше подграф
            // владеет своим состоянием); отложенные ноды подграфа
            // доигрывают через кадры. Тик — в прологе кадра
            // (tick_persistent, раз в кадр независимо от исполнения ноды);
            // здесь тикаем только в кадр создания — пролог его ещё не
            // видел.
            let depth = cx.rt.depth + 1;
            let created = cx.rt.local_ref::<PersistentSub>(node.id).is_none();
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
            if created {
                let sub_plan = Arc::clone(&sub.plan);
                tick(cx.host, cx.self_id, &sub_plan, &mut sub.rt, cx.frame);
            }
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

/// Дефы связи графов (RunGraph; MoveTo — домен, в graphon_app).
pub fn nav_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![Arc::new(RunGraph)]
}
