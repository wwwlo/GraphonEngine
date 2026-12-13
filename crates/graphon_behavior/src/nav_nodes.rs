//! Навигация и связь графов поверх [`crate::host::BgHost`] (декомпозиция
//! доменных видов). MoveTo: путь строит хост (навмеш), шаг — капсульный
//! контроллер, состояние пути — в `BgRuntime::local` ноды. RunGraph:
//! немедленное исполнение подграфа в контексте текущей сущности и кадра —
//! вызов как функция (входы → переменные подграфа, выходы ← переменные).

use crate::compile::BgPlan;
use crate::cx::{EvalCx, ExecCx};
use crate::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgSigPort, BgType, BgValue, GraphSignature,
};
use crate::registry::{BgNodeCategory, BgNodeDef, BgNodeRegistry, BgSignatureResolver};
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

/// Порты ноды «Вызвать граф» по сырой сигнатуре вызываемого графа: exec
/// первыми (вход «пуск»; выходы «далее»/«не удалось»), затем data-порты
/// сигнатуры — индексы совпадают с legacy-раскладкой. Пустая сигнатура →
/// None (нода живёт со статическими четырьмя слотами). Общая для ядра
/// (компиляция/рантайм) и редактора (пины).
pub fn run_graph_signature(sig: GraphSignature) -> Option<GraphSignature> {
    if !sig.has_signature() {
        return None;
    }
    let mut inputs = vec![BgSigPort {
        name: "пуск".to_string(),
        ty: BgType::Exec,
    }];
    inputs.extend(sig.inputs);
    let mut outputs = vec![
        BgSigPort {
            name: "далее".to_string(),
            ty: BgType::Exec,
        },
        BgSigPort {
            name: "не удалось".to_string(),
            ty: BgType::Exec,
        },
    ];
    outputs.extend(sig.outputs);
    Some(GraphSignature { inputs, outputs })
}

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
    fn resolve_signature(
        &self,
        node: &BgNode,
        res: &mut dyn BgSignatureResolver,
    ) -> Option<GraphSignature> {
        run_graph_signature(res.graph_signature(node.param_str_or("path", ""))?)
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
        match cx.plan.dyn_ports.get(&node.id) {
            Some(sig) => {
                // Сигнатурный вызов: имя порта = имя переменной подграфа;
                // неподключённый вход НЕ пишется — переменная хранит
                // стартовое значение (паритет с пустыми legacy-именами).
                for (i, p) in sig.inputs.iter().enumerate().skip(1) {
                    if cx.plan.incoming_data.contains_key(&(node.id, i as u32)) {
                        params.insert(p.name.clone(), cx.eval_in(i as u32));
                    }
                }
            }
            None => {
                // Legacy: четыре слота, имена целевых переменных — в
                // параметрах ноды.
                for (spec, port) in [
                    ("f32_var", 1u32),
                    ("bool_var", 2),
                    ("vec3_var", 3),
                    ("entity_var", 4),
                ] {
                    let var = node.param_str_or(spec, "");
                    if var.is_empty() {
                        continue;
                    }
                    let value = match port {
                        1 => BgValue::F32(cx.eval_in_f32(port)),
                        2 => BgValue::Bool(cx.eval_in_bool(port)),
                        3 => BgValue::Vec3(cx.eval_in_vec3(port)),
                        _ => BgValue::Entity(cx.eval_in_entity(port)),
                    };
                    params.insert(var.to_string(), value);
                }
            }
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
        if cx.rt.resumable {
            if let Some(value) = cx
                .rt
                .continuation
                .call_outputs
                .get(&node.id)
                .and_then(|ports| ports.get(&port))
            {
                return Some(value.clone());
            }
        }
        // Выходы читают переменные вызванного графа после исполнения.
        // Сигнатурный вызов: имя порта — из резолвнутой сигнатуры (exec
        // порты 0/1 в списке первыми, data — дальше); legacy — четыре
        // слота-параметра.
        let (name, default) = match cx.plan.dyn_ports.get(&node.id) {
            Some(sig) => {
                let p = sig.outputs.get(port as usize)?;
                (p.name.clone(), BgValue::default_of_ty(p.ty))
            }
            None => {
                let name = match port {
                    2 => node.param_str_or("f32_var", ""),
                    3 => node.param_str_or("bool_var", ""),
                    4 => node.param_str_or("vec3_var", ""),
                    _ => node.param_str_or("entity_var", ""),
                };
                let default = match port {
                    2 => BgValue::F32(0.0),
                    3 => BgValue::Bool(false),
                    4 => BgValue::Vec3([0.0; 3]),
                    _ => BgValue::Entity(0),
                };
                (name.to_string(), default)
            }
        };
        if name.is_empty() {
            return Some(default);
        }
        // Персистентный режим — переменные живого подрантайма; fresh —
        // payload кадра (свежий рантайм этого вызова).
        if let Some(sub) = cx.rt.local_ref::<PersistentSub>(node.id) {
            return match BgRuntime::var_index(&sub.plan, &name) {
                Some(i) => Some(sub.rt.vars.get(i).cloned().unwrap_or(default)),
                None => Some(default),
            };
        }
        let Some((plan, callee_rt)) = cx.payload::<(Arc<BgPlan>, Box<BgRuntime>)>() else {
            return Some(default);
        };
        match BgRuntime::var_index(plan, &name) {
            Some(i) => Some(callee_rt.vars.get(i).cloned().unwrap_or(default)),
            None => Some(default),
        }
    }

    // Сейв-хуки (Э2 сейв-системы): вложенный рантайм персистентного
    // подграфа сериализуется рекурсивно; план восстанавливается по `path`
    // параметра ноды (тот же резолв, что у exec).
    fn save_local(
        &self,
        _node: &BgNode,
        local: &dyn std::any::Any,
        reg: &BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        let sub = local.downcast_ref::<PersistentSub>()?;
        let save = PersistentSubSave {
            rt: crate::save::save_runtime(&sub.rt, &sub.plan.graph, reg, "run-graph"),
        };
        serde_yaml_ng::to_value(save).ok()
    }
    fn load_local(
        &self,
        node: &BgNode,
        value: serde_yaml_ng::Value,
        reg: &BgNodeRegistry,
        host: &mut dyn crate::host::BgHost,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        self.load_local_at_depth(node, value, reg, host, 0)
    }
    fn load_local_at_depth(
        &self,
        node: &BgNode,
        value: serde_yaml_ng::Value,
        reg: &BgNodeRegistry,
        host: &mut dyn crate::host::BgHost,
        owner_depth: u8,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        let depth = owner_depth.checked_add(1)?;
        if depth > crate::runtime::MAX_GRAPH_DEPTH {
            return None;
        }
        let save: PersistentSubSave = serde_yaml_ng::from_value(value).ok()?;
        let path = node.param_str_or("path", "");
        let plan = host.behavior_plan(path)?;
        let mut rt = BgRuntime::from_graph(&plan.graph);
        rt.depth = depth;
        crate::save::apply_runtime_save(&mut rt, &plan.graph, reg, host, &save.rt, "run-graph");
        Some(Box::new(PersistentSub { plan, rt }))
    }
}

/// Персистентный подрантайм ноды RunGraph («перезапуск: persistent»):
/// живёт в `rt.local` между кадрами, тикается в прологе кадра.
struct PersistentSub {
    plan: Arc<BgPlan>,
    rt: BgRuntime,
}

/// DTO для сейв-хуков: план подграфа восстанавливается по `path` параметра
/// ноды (хост), сериализуется только вложенный рантайм.
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistentSubSave {
    rt: crate::save::BgRuntimeSave,
}

/// Дефы связи графов (RunGraph; MoveTo — домен, в graphon_app).
pub fn nav_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![Arc::new(RunGraph)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{BgEvent, BgHost};
    use crate::model::{BehaviorGraph, BgParamValue, BgVar};
    use std::collections::BTreeMap;

    /// Минимальный хост: резолвит любой путь в один заранее собранный план
    /// (для load_local персистентного RunGraph).
    struct MockHost {
        plan: Arc<BgPlan>,
    }
    impl BgHost for MockHost {
        fn post_event(&mut self, _ev: BgEvent) {}
        fn entity_position(&self, _id: u64) -> Option<glam::Vec3> {
            None
        }
        fn translate(&mut self, _id: u64, _delta: glam::Vec3) {}
        fn rotate_deg(&mut self, _id: u64, _delta_deg: glam::Vec3) {}
        fn set_enabled(&mut self, _id: u64, _on: bool) {}
        fn set_position(&mut self, _id: u64, _pos: glam::Vec3) {}
        fn camera_look_at(&mut self, _eye: glam::Vec3, _at: glam::Vec3) {}
        fn move_character(
            &mut self,
            _id: u64,
            _delta: glam::Vec3,
            _radius: f32,
            _half_height: f32,
            _dt: f32,
        ) -> Option<bool> {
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
            0
        }
        fn spawn_light(
            &mut self,
            _pos: glam::Vec3,
            _color: glam::Vec3,
            _intensity: f32,
            _radius: f32,
        ) -> u64 {
            0
        }
        fn destroy_entity(&mut self, _id: u64) {}
        fn behavior_plan(&mut self, _path: &str) -> Option<Arc<BgPlan>> {
            Some(Arc::clone(&self.plan))
        }
    }

    /// Персистентный подграф переживает save/load целиком: вложенные
    /// переменные, отложенные Delay и флаг started едут через YAML;
    /// план восстанавливается хостом по `path` параметра ноды.
    #[test]
    fn persistent_subgraph_round_trips_through_save() {
        let reg = crate::core_registry();
        // Подграф: одна f32-переменная.
        let mut sub = BehaviorGraph::new("sub");
        sub.vars.push(BgVar {
            name: "hp".into(),
            value: BgValue::F32(100.0),
        });
        // Основной граф: одна нода run-graph (persistent).
        let mut main = BehaviorGraph::new("main");
        main.nodes.push(BgNode {
            id: 1,
            pos: [0.0; 2],
            kind: "run-graph".into(),
            params: BTreeMap::from([
                ("path".to_string(), BgParamValue::Str("sub.geb".into())),
                (
                    "restart".to_string(),
                    BgParamValue::Str("persistent".into()),
                ),
            ]),
        });
        sub.nodes.push(main.nodes[0].clone());
        let sub_plan = Arc::new(sub.compile(&reg).unwrap());
        let mut rt = BgRuntime::default();
        let mut sub_rt = BgRuntime::from_graph(&sub_plan.graph);
        sub_rt.local.insert(
            1,
            Box::new(PersistentSub {
                plan: Arc::clone(&sub_plan),
                rt: BgRuntime::from_graph(&sub_plan.graph),
            }),
        );
        sub_rt.vars[0] = BgValue::F32(7.0);
        sub_rt.enable_resumable();
        sub_rt.portable_slice_tick = Some(42);
        sub_rt
            .continuation
            .call_outputs
            .insert(7, BTreeMap::from([(0, BgValue::Entity(u64::MAX - 2))]));
        sub_rt.pending.push((1.5, 5));
        sub_rt.started = true;
        rt.local.insert(
            1,
            Box::new(PersistentSub {
                plan: Arc::clone(&sub_plan),
                rt: sub_rt,
            }),
        );

        let save = crate::save::save_runtime(&rt, &main, &reg, "test");
        // Полный цикл формата: DTO → YAML → DTO.
        let yaml = serde_yaml_ng::to_string(&save).unwrap();
        let save: crate::save::BgRuntimeSave = serde_yaml_ng::from_str(&yaml).unwrap();

        let mut host = MockHost {
            plan: Arc::clone(&sub_plan),
        };
        let mut rt2 = BgRuntime::default();
        crate::save::apply_runtime_save(&mut rt2, &main, &reg, &mut host, &save, "test");
        let sub2 = rt2
            .local
            .get(&1)
            .unwrap()
            .downcast_ref::<PersistentSub>()
            .expect("подрантайм восстановлен своего типа");
        assert_eq!(sub2.plan.graph.name, "sub", "план — из хоста по path");
        assert_eq!(sub2.rt.vars, vec![BgValue::F32(7.0)]);
        assert_eq!(sub2.rt.pending, vec![(1.5, 5)]);
        assert!(sub2.rt.started);
        assert!(sub2.rt.is_resumable());
        assert_eq!(sub2.rt.portable_slice_tick, Some(42));
        assert_eq!(
            sub2.rt.continuation.call_outputs[&7][&0],
            BgValue::Entity(u64::MAX - 2)
        );
        assert_eq!(sub2.rt.local_ref::<PersistentSub>(1).unwrap().rt.depth, 2);
        assert_eq!(sub2.rt.depth, 1, "глубина персистентного подграфа");
    }
}
