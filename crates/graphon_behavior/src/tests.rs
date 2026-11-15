//! Тесты ядра: YAML v2 (round-trip, каноника, trap-строки), ошибки
//! компиляции (структура, параметры, переменные), интерпретатор на
//! фейковом хосте (поток, Delay, математика, лимит шагов, трейс).

use crate::combat_nodes::WeaponState;
use crate::compile::{BgError, BgPlan};
use crate::cx::{eval_out, ExecCx};
use crate::host::{BgEvent, BgFrame, BgHost, BgInput};
use crate::model::*;
use crate::nodes::compile_core;
use crate::registry::{BgNodeCategory, BgNodeDef, BgNodeRegistry};
use crate::runtime::{tick, BgRayHit, BgRuntime, BG_STEP_LIMIT};
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

// ─── Хелперы ─────────────────────────────────────────────────────────────

/// Узел с параметрами (позиция для различимости).
fn n(id: u64, kind: &str, x: f32, y: f32, params: &[(&str, BgParamValue)]) -> BgNode {
    BgNode {
        id,
        pos: [x, y],
        kind: kind.to_string(),
        params: params
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    }
}

fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> BgEdge {
    BgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

/// Фейковый ввод: действия «огонь» (зажато/грань) и ось «газ».
struct FakeInput {
    down: bool,
    pressed: bool,
}

impl BgInput for FakeInput {
    fn action_down(&self, name: &str) -> bool {
        name == "огонь" && self.down
    }
    fn action_pressed(&self, name: &str) -> bool {
        name == "огонь" && self.pressed
    }
    fn axis(&self, name: &str) -> f32 {
        if name == "газ" {
            0.5
        } else {
            0.0
        }
    }
}

/// Фейковый хост: журналы вызовов доменных групп + консервированные
/// ответы (луч, путь нава, теги, переменные сущностей). Мира нет.
struct FakeHost {
    posted: Vec<BgEvent>,
    translated: Option<(u64, glam::Vec3)>,
    /// Позиции сущностей (нет в карте — ноль).
    positions: std::collections::HashMap<u64, glam::Vec3>,
    /// Теги сущностей (has_tag/find_by_tag читают, add/remove пишут).
    tags: std::collections::HashMap<u64, Vec<String>>,
    /// Переменные сущностей (боевой слой на переменных).
    vars: std::collections::HashMap<u64, std::collections::BTreeMap<String, f32>>,
    /// Ответ cast_ray.
    ray: Option<BgRayHit>,
    /// Ответ nav_path.
    nav: Option<Vec<glam::Vec3>>,
    /// Планы behavior_plan («Вызвать граф»).
    plans: std::collections::HashMap<String, std::sync::Arc<crate::compile::BgPlan>>,
    /// Число заспавненных fx (трейсер/вспышка) и декалей.
    fx: usize,
    decals: usize,
    /// Журнал вызовов: «шаг», «тег+», «звук:буфер», «аним:клип» и т.п.
    journal: Vec<String>,
}

impl Default for FakeHost {
    fn default() -> Self {
        FakeHost {
            posted: Vec::new(),
            translated: None,
            positions: std::collections::HashMap::new(),
            tags: std::collections::HashMap::new(),
            vars: std::collections::HashMap::new(),
            ray: None,
            nav: None,
            plans: std::collections::HashMap::new(),
            fx: 0,
            decals: 0,
            journal: Vec::new(),
        }
    }
}

impl FakeHost {
    fn journal_has(&self, prefix: &str) -> bool {
        self.journal.iter().any(|s| s.starts_with(prefix))
    }
}

impl BgHost for FakeHost {
    fn post_event(&mut self, ev: BgEvent) {
        self.posted.push(ev);
    }
    // Мир-операции: фейк фиксирует вызовы translate — тест trait-пути
    // декомпозиции; остальные — no-op.
    fn entity_position(&self, id: u64) -> Option<glam::Vec3> {
        Some(self.positions.get(&id).copied().unwrap_or(glam::Vec3::ZERO))
    }
    fn translate(&mut self, id: u64, delta: glam::Vec3) {
        self.translated = Some((id, delta));
    }
    fn rotate_deg(&mut self, _id: u64, _delta_deg: glam::Vec3) {}
    fn set_enabled(&mut self, _id: u64, _on: bool) {}
    fn set_position(&mut self, _id: u64, _pos: glam::Vec3) {}
    fn camera_look_at(&mut self, _eye: glam::Vec3, _at: glam::Vec3) {}
    fn move_character(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        _radius: f32,
        _half_height: f32,
        _dt: f32,
    ) -> Option<bool> {
        self.journal.push(format!("шаг:{delta:?}"));
        // Фейк честно двигает позицию (MoveTo шагает до цели).
        *self.positions.entry(id).or_insert(glam::Vec3::ZERO) += delta;
        Some(true)
    }
    fn spawn_script_object(
        &mut self,
        _mesh: &str,
        _pos: glam::Vec3,
        _collider: bool,
        _script: Option<&str>,
        _params: &std::collections::BTreeMap<String, BgValue>,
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

    fn camera_yaw(&self) -> f32 {
        1.25
    }

    fn gravity_y(&self) -> f32 {
        -18.0
    }

    fn machine_param_f32(&self, _id: u64, name: &str) -> Option<f32> {
        (name == "скорость").then_some(3.5)
    }

    fn camera_ray(&self) -> Option<(glam::Vec3, glam::Vec3)> {
        Some((glam::vec3(0.0, 1.6, 0.0), glam::Vec3::NEG_Z))
    }

    fn has_tag(&self, id: u64, tag: &str, _include_children: bool) -> bool {
        self.tags
            .get(&id)
            .is_some_and(|list| list.iter().any(|t| t == tag))
    }

    fn find_by_tag(&self, tag: &str, _include_children: bool) -> Vec<u64> {
        let mut found: Vec<u64> = self
            .tags
            .iter()
            .filter(|(_, list)| list.iter().any(|t| t == tag))
            .map(|(id, _)| *id)
            .collect();
        found.sort_unstable();
        found
    }

    fn add_tag(&mut self, id: u64, tag: &str) {
        self.tags.entry(id).or_default().push(tag.to_string());
        self.journal.push(format!("тег+:{tag}@{id}"));
    }

    fn remove_tag(&mut self, id: u64, tag: &str) {
        if let Some(list) = self.tags.get_mut(&id) {
            list.retain(|t| t != tag);
        }
        self.journal.push(format!("тег-:{tag}@{id}"));
    }

    fn entity_var_f32(&self, id: u64, name: &str) -> Option<f32> {
        self.vars.get(&id)?.get(name).copied()
    }

    fn set_entity_var_f32(&mut self, id: u64, name: &str, value: f32) -> bool {
        self.vars
            .entry(id)
            .or_default()
            .insert(name.to_string(), value);
        true
    }

    fn cast_ray(
        &mut self,
        _origin: glam::Vec3,
        _dir: glam::Vec3,
        _max_dist: f32,
        _exclude: u64,
    ) -> Option<BgRayHit> {
        self.ray
    }

    fn nav_path(&mut self, _from: glam::Vec3, _to: glam::Vec3) -> Option<Vec<glam::Vec3>> {
        self.nav.clone()
    }

    fn play_anim(&mut self, id: u64, clip: &str, layer: usize, fade: f32) {
        self.journal
            .push(format!("аним:{clip}@{id}:{layer}:{fade}"));
    }

    fn stop_anim(&mut self, id: u64, clip: &str, _fade: f32) {
        self.journal.push(format!("аним-стоп:{clip}@{id}"));
    }

    fn play_machine_anim(&mut self, id: u64, entry: &str) {
        self.journal.push(format!("машина:{entry}@{id}"));
    }

    fn stop_machine_anim(&mut self, id: u64, entry: &str) {
        self.journal.push(format!("машина-стоп:{entry}@{id}"));
    }

    fn set_machine(&mut self, id: u64, path: &str) {
        self.journal.push(format!("машина-назначить:{path}@{id}"));
    }

    fn set_machine_fade(&mut self, scale: f32) {
        self.journal.push(format!("фейд-темп:{scale}"));
    }

    fn set_machine_param_f32(&mut self, id: u64, name: &str, value: f32) {
        self.journal
            .push(format!("маш-параметр:{name}={value}@{id}"));
    }

    fn set_machine_param_bool(&mut self, id: u64, name: &str, value: bool) {
        self.journal
            .push(format!("маш-параметр:{name}={value}@{id}"));
    }

    fn play_nla(&mut self, id: u64, nla: &str, speed: f32) {
        self.journal.push(format!("nla:{nla}@{id}x{speed}"));
    }

    fn stop_nla(&mut self, id: u64) {
        self.journal.push(format!("nla-стоп@{id}"));
    }

    fn play_section(&mut self, id: u64, section: usize, _layer: usize, _fade: f32) {
        self.journal.push(format!("секция:{section}@{id}"));
    }

    fn jump_section(&mut self, id: u64, section: usize, _layer: usize) {
        self.journal.push(format!("секция-прыжок:{section}@{id}"));
    }

    fn play_blend_space(&mut self, id: u64, space: usize, _layer: usize, _fade: f32) {
        self.journal.push(format!("спейс:{space}@{id}"));
    }

    fn stop_blend_space(&mut self, id: u64, space: usize, _fade: f32) {
        self.journal.push(format!("спейс-стоп:{space}@{id}"));
    }

    fn set_anim_param(&mut self, _id: u64, axis: usize, value: f32) {
        self.journal.push(format!("ось:{axis}={value}"));
    }

    fn set_layer_weight(&mut self, _id: u64, layer: usize, weight: f32) {
        self.journal.push(format!("вес:{layer}={weight}"));
    }

    fn set_root_motion(&mut self, _id: u64, on: bool) {
        self.journal.push(format!("рут-моушен:{on}"));
    }

    fn set_aim_target(&mut self, id: u64, target: Option<u64>) {
        self.journal.push(format!("цель-прицел@{id}->{target:?}"));
    }

    fn set_look_target(&mut self, id: u64, target: Option<u64>) {
        self.journal.push(format!("цель-взгляд@{id}->{target:?}"));
    }

    fn set_ik_target(&mut self, id: u64, target: Option<u64>) {
        self.journal.push(format!("цель-ik@{id}->{target:?}"));
    }

    fn set_nla_ik_target(&mut self, id: u64, strip: &str, target: Option<u64>) {
        self.journal
            .push(format!("цель-ik-nla:{strip}@{id}->{target:?}"));
    }

    fn play_sound(
        &mut self,
        _id: u64,
        buffer: &str,
        _bus: &str,
        _gain: f32,
        _pitch: f32,
        _trim: (f32, f32),
    ) {
        self.journal.push(format!("звук:{buffer}"));
    }

    fn play_sound_loop(
        &mut self,
        _id: u64,
        key: &str,
        buffer: &str,
        _bus: &str,
        _gain: f32,
        _pitch: f32,
        _trim: (f32, f32),
    ) {
        self.journal.push(format!("луп:{key}:{buffer}"));
    }

    fn stop_sound_loops(&mut self, _id: u64) {
        self.journal.push("стоп-звук".to_string());
    }

    fn set_sound_volume(&mut self, _id: u64, gain: f32) {
        self.journal.push(format!("громкость:{gain}"));
    }

    fn set_ragdoll_active(&mut self, id: u64, on: bool) -> usize {
        self.journal.push(format!("ragdoll:{on}@{id}"));
        1 // кукла есть
    }

    fn spawn_fx(&mut self, name: &str, _mesh: &str, _trs: glam::Mat4, _lifetime: f32) {
        self.fx += 1;
        self.journal.push(format!("fx:{name}"));
    }

    fn spawn_hit_decal(&mut self, _point: glam::Vec3, _normal: glam::Vec3) {
        self.decals += 1;
    }

    fn behavior_plan(&mut self, path: &str) -> Option<std::sync::Arc<crate::compile::BgPlan>> {
        self.plans.get(path).cloned()
    }
}

/// Тик с фейковым хостом/вводом (без событий).
fn tick_fake(
    host: &mut FakeHost,
    play_time: f32,
    input: &FakeInput,
    plan: &crate::compile::BgPlan,
    rt: &mut BgRuntime,
) {
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time,
        input,
        events: &[],
        trace: false,
    };
    tick(host, 7, plan, rt, &frame);
}

// ─── YAML v2 ─────────────────────────────────────────────────────────────

#[test]
fn geb_v2_round_trip_is_canonical() {
    let mut g = BehaviorGraph::new("тест");
    g.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(100.0),
    }];
    g.nodes = vec![
        n(3, "on-start", 0.0, 0.0, &[]),
        n(
            1,
            "delay",
            10.0,
            0.0,
            &[("seconds", BgParamValue::F32(0.01))],
        ),
    ];
    g.edges = vec![e(1, 0, 3, 0)];
    let text = g.to_geb_string().unwrap();
    // Каноника: узлы по возрастанию id — delay (1) раньше on-start (3).
    assert!(text.find("kind: delay").unwrap() < text.find("kind: on-start").unwrap());
    // Round-trip без потерь и byte-stable (запись канонизирует — сравнение
    // с канонизированной копией).
    let g2 = BehaviorGraph::from_geb_str(&text).unwrap();
    let mut expected = g.clone();
    expected.canonicalize();
    assert_eq!(g2.version, 2);
    assert_eq!(g2, expected);
    assert_eq!(g2.to_geb_string().unwrap(), text);
}

#[test]
fn geb_v2_trap_strings_survive_round_trip() {
    // YAML-ловушки: строка «on» (булев в YAML 1.1) и «1.10» (число)
    // обязаны остаться строками параметров.
    let mut g = BehaviorGraph::new("ловушки");
    g.nodes = vec![n(
        1,
        "log",
        0.0,
        0.0,
        &[
            ("text", BgParamValue::Str("on".into())),
            // log ждёт только text — лишний параметр отсечётся компиляцией,
            // но round-trip файла не должен его терять/перетипировать.
        ],
    )];
    g.nodes[0]
        .params
        .insert("note".into(), BgParamValue::Str("1.10".into()));
    let text = g.to_geb_string().unwrap();
    let g2 = BehaviorGraph::from_geb_str(&text).unwrap();
    assert_eq!(
        g2.nodes[0].params.get("text"),
        Some(&BgParamValue::Str("on".into()))
    );
    assert_eq!(
        g2.nodes[0].params.get("note"),
        Some(&BgParamValue::Str("1.10".into()))
    );
}

#[test]
fn from_geb_rejects_v1() {
    let err = BehaviorGraph::from_geb_str("version: 1\nname: старый\n").unwrap_err();
    assert!(err.contains("версии 1"), "{err}");
}

// ─── Компиляция: структура ───────────────────────────────────────────────

#[test]
fn compile_resolves_defs_and_tables() {
    let mut g = BehaviorGraph::new("структура");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(3, "add", 20.0, 0.0, &[]),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "constant-scalar",
            40.0,
            0.0,
            &[("value", BgParamValue::F32(2.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 3, 0), e(5, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    assert_eq!(plan.node_defs.get(&3).unwrap().kind_id(), "add");
    // data-порядок: зависимости раньше потребителей.
    assert_eq!(plan.data_order, vec![1, 4, 5, 3, 2]);
    // exec-выход on-start ведёт в set-var.
    assert_eq!(plan.exec_outs.get(&(1, 0)).unwrap(), &vec![e(1, 0, 2, 0)]);
}

#[test]
fn compile_rejects_unknown_kind() {
    let mut g = BehaviorGraph::new("чужой вид");
    g.nodes = vec![n(1, "no-such-node", 0.0, 0.0, &[])];
    let err = compile_core(&g).unwrap_err();
    assert!(matches!(err, BgError::UnknownKind { node: 1, .. }));
}

#[test]
fn compile_rejects_bad_edge_and_type_mismatch() {
    let mut g = BehaviorGraph::new("рёбра");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "constant-bool",
            10.0,
            0.0,
            &[("value", BgParamValue::Bool(true))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
    ];
    // В узел-призрак.
    g.edges = vec![e(1, 0, 99, 0)];
    assert!(matches!(compile_core(&g), Err(BgError::BadEdge { .. })));
    // Порт вне таблицы.
    g.edges = vec![e(1, 5, 2, 0)];
    assert!(matches!(compile_core(&g), Err(BgError::BadEdge { .. })));
    // bool → f32-вход set-var.
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1)];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::TypeMismatch { .. })
    ));
}

#[test]
fn compile_rejects_data_fan_in() {
    let mut g = BehaviorGraph::new("fan-in");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(2.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 1)];
    assert!(matches!(compile_core(&g), Err(BgError::FanIn { .. })));
}

#[test]
fn compile_rejects_data_cycle() {
    let mut g = BehaviorGraph::new("цикл");
    g.nodes = vec![n(1, "add", 0.0, 0.0, &[]), n(2, "add", 10.0, 0.0, &[])];
    // 1 ← 2 ← 1: каждый зависит от другого.
    g.edges = vec![e(2, 0, 1, 0), e(1, 0, 2, 0)];
    assert!(matches!(compile_core(&g), Err(BgError::Cycle { .. })));
}

// ─── Компиляция: параметры ───────────────────────────────────────────────

#[test]
fn compile_param_rules() {
    // Обязательный без значения.
    let mut g = BehaviorGraph::new("нет seconds");
    g.nodes = vec![n(1, "delay", 0.0, 0.0, &[])];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::MissingParam {
            param: "seconds",
            ..
        })
    ));
    // Чужой тип (строка вместо f32).
    g.nodes = vec![n(
        1,
        "delay",
        0.0,
        0.0,
        &[("seconds", BgParamValue::Str("много".into()))],
    )];
    assert!(matches!(compile_core(&g), Err(BgError::ParamType { .. })));
    // Неизвестный параметр.
    g.nodes = vec![n(
        1,
        "delay",
        0.0,
        0.0,
        &[
            ("seconds", BgParamValue::F32(1.0)),
            ("шутка", BgParamValue::Bool(true)),
        ],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::UnknownParam { param, .. }) if param == "шутка"
    ));
    // Int приводится к f32-спеке.
    g.nodes = vec![n(
        1,
        "delay",
        0.0,
        0.0,
        &[("seconds", BgParamValue::Int(1))],
    )];
    assert!(compile_core(&g).is_ok());
    // enum-опция: значение вне списка.
    g.nodes = vec![n(
        1,
        "compare",
        0.0,
        0.0,
        &[("op", BgParamValue::Str("less".into()))],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::ParamValue { param: "op", .. })
    ));
    g.nodes = vec![n(
        1,
        "compare",
        0.0,
        0.0,
        &[("op", BgParamValue::Str("Equal".into()))],
    )];
    assert!(compile_core(&g).is_ok());
}

// ─── Компиляция: переменные ──────────────────────────────────────────────

#[test]
fn compile_var_rules() {
    // GetVar на необъявленную.
    let mut g = BehaviorGraph::new("чужая переменная");
    g.nodes = vec![n(
        1,
        "get-var",
        0.0,
        0.0,
        &[("var", BgParamValue::Str("hp".into()))],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::UnknownVar { var, .. }) if var == "hp"
    ));
    // GetVar (f32) на vec3-переменную.
    g.vars = vec![BgVar {
        name: "pos".into(),
        value: BgValue::Vec3([0.0; 3]),
    }];
    g.nodes[0]
        .params
        .insert("var".into(), BgParamValue::Str("pos".into()));
    assert!(matches!(
        compile_core(&g),
        Err(BgError::VarTypeMismatch {
            want: BgType::F32,
            got: BgType::Vec3,
            ..
        })
    ));
    // Дубликат имени.
    g.vars = vec![
        BgVar {
            name: "hp".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "hp".into(),
            value: BgValue::F32(2.0),
        },
    ];
    g.nodes = vec![n(
        1,
        "get-var",
        0.0,
        0.0,
        &[("var", BgParamValue::Str("hp".into()))],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::DuplicateVar { var, .. }) if var == "hp"
    ));
}

// ─── Интерпретатор ───────────────────────────────────────────────────────

/// Граф «on-start → сложение констант → set-var».
fn graph_add_to_var() -> BehaviorGraph {
    let mut g = BehaviorGraph::new("сложение");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(3, "add", 20.0, 0.0, &[]),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "constant-scalar",
            40.0,
            0.0,
            &[("value", BgParamValue::F32(2.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 3, 0), e(5, 0, 3, 1)];
    g
}

#[test]
fn tick_executes_on_start_and_math() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 3.0);
}

#[test]
fn delay_resumes_when_due() {
    let mut g = BehaviorGraph::new("задержка");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "delay",
            10.0,
            0.0,
            &[("seconds", BgParamValue::F32(0.01))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(5.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    // Не созрела — переменная ещё нулевая.
    assert_eq!(rt.get_var(&plan, "x"), 0.0);
    assert!(!rt.pending.is_empty());
    tick_fake(&mut host, 0.016, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 5.0);
    assert!(rt.pending.is_empty());
}

#[test]
fn branch_walks_taken_side() {
    let mut g = BehaviorGraph::new("развилка");
    g.vars = vec![
        BgVar {
            name: "да".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "нет".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(2, "branch", 10.0, 0.0, &[]),
        n(
            3,
            "constant-bool",
            20.0,
            0.0,
            &[("value", BgParamValue::Bool(true))],
        ),
        n(
            4,
            "set-var",
            30.0,
            0.0,
            &[("var", BgParamValue::Str("да".into()))],
        ),
        n(
            5,
            "set-var",
            40.0,
            0.0,
            &[("var", BgParamValue::Str("нет".into()))],
        ),
        n(
            6,
            "constant-scalar",
            50.0,
            0.0,
            &[("value", BgParamValue::F32(7.0))],
        ),
        n(
            7,
            "constant-scalar",
            60.0,
            0.0,
            &[("value", BgParamValue::F32(9.0))],
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1),
        e(2, 0, 4, 0),
        e(2, 1, 5, 0),
        e(6, 0, 4, 1),
        e(7, 0, 5, 1),
    ];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "да"), 7.0);
    assert_eq!(rt.get_var(&plan, "нет"), 0.0);
}

#[test]
fn step_limit_breaks_infinite_exec_loop() {
    let mut g = BehaviorGraph::new("моргальная петля");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(2, "branch", 10.0, 0.0, &[]),
        n(
            3,
            "constant-bool",
            20.0,
            0.0,
            &[("value", BgParamValue::Bool(true))],
        ),
    ];
    // «да» ветка ведёт обратно в branch — цикл без Delay.
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 2, 0)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert!(rt.steps >= BG_STEP_LIMIT);
}

#[test]
fn trace_writes_journal_and_pins() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.5,
        input: &input,
        events: &[],
        trace: true,
    };
    tick(&mut host, 7, &plan, &mut rt, &frame);
    // Журнал: активация on-start + exec-шаги; значения пинов записаны.
    let kinds: Vec<_> = rt.trace.events.iter().map(|e| e.kind).collect();
    assert!(kinds
        .iter()
        .any(|k| matches!(k, crate::runtime::BgTraceEventKind::Activated)));
    assert!(kinds
        .iter()
        .any(|k| matches!(k, crate::runtime::BgTraceEventKind::Exec)));
    assert!(
        rt.trace.pin_values.contains_key(&(3, false, 0)), // выход «результат» ноды add
        "пин-значения не записаны"
    );
}

#[test]
fn send_event_posts_custom_event() {
    let mut g = BehaviorGraph::new("событие");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "send-event",
            10.0,
            0.0,
            &[("event", BgParamValue::Str("зона".into()))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(host.posted.len(), 1);
    match &host.posted[0] {
        BgEvent::Custom {
            name, sender, data, ..
        } => {
            assert_eq!(name, "зона");
            assert_eq!(*sender, 7);
            assert_eq!(data.f32, 0.0);
        }
        other => panic!("не Custom: {other:?}"),
    }
}

/// Две ноды «При событии» с разными фильтрами не перекрываются: payload —
/// per-node (общий слот давал бы обеим данные последней сработавшей).
#[test]
fn two_on_events_keep_own_payloads() {
    let mut g = BehaviorGraph::new("два-события");
    g.nodes = vec![
        n(
            1,
            "on-event",
            0.0,
            0.0,
            &[("event", BgParamValue::Str("а".into()))],
        ),
        n(
            2,
            "on-event",
            20.0,
            0.0,
            &[("event", BgParamValue::Str("б".into()))],
        ),
    ];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let events = [
        BgEvent::Custom {
            name: "а".into(),
            sender: 11,
            target: 0,
            data: BgCustomData {
                sender: 11,
                f32: 1.0,
                ..Default::default()
            },
        },
        BgEvent::Custom {
            name: "б".into(),
            sender: 22,
            target: 0,
            data: BgCustomData {
                sender: 22,
                f32: 2.0,
                ..Default::default()
            },
        },
    ];
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.0,
        input: &input,
        events: &events,
        trace: false,
    };
    tick(&mut host, 7, &plan, &mut rt, &frame);
    // Каждая нода читает СВОЙ payload: общий слот отдавал бы обеим 22/2.0.
    assert_eq!(
        out_of(&plan, &mut rt, &host, 1, 1),
        BgValue::Entity(11),
        "«а» — свой отправитель"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 2), BgValue::F32(1.0));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 1),
        BgValue::Entity(22),
        "«б» — свой отправитель"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(2.0));
}

#[test]
fn on_key_activates_by_input_edge() {
    let mut g = BehaviorGraph::new("клавиша");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(
            1,
            "on-key",
            0.0,
            0.0,
            &[("action", BgParamValue::Str("огонь".into()))],
        ),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(42.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 0.0);
    let input = FakeInput {
        down: true,
        pressed: true,
    };
    tick_fake(&mut host, 0.016, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 42.0);
}

// ─── Реестр ──────────────────────────────────────────────────────────────

#[test]
fn registry_exposes_categories() {
    let r = crate::nodes::core_registry();
    let math = r.by_category(BgNodeCategory::Math);
    assert_eq!(math.len(), 18);
    assert!(math.iter().any(|d| d.kind_id() == "add"));
    // Все яровые виды доступны по kind_id.
    assert!(r.get("on-start").is_some());
    assert!(r.get("get-var-vec3").is_some());
}

#[test]
fn registry_duplicate_kind_id_replaces_def() {
    struct Fake;
    impl BgNodeDef for Fake {
        fn kind_id(&self) -> &'static str {
            "add"
        }
        fn title(&self) -> &'static str {
            "Чужое сложение"
        }
        fn category(&self) -> BgNodeCategory {
            BgNodeCategory::Math
        }
        fn inputs(&self) -> &'static [BgPort] {
            &[]
        }
        fn outputs(&self) -> &'static [BgPort] {
            &[]
        }
    }
    let mut r = crate::nodes::core_registry();
    r.register(std::sync::Arc::new(Fake));
    assert_eq!(r.get("add").unwrap().title(), "Чужое сложение");
}

// ─── ExecCx/bake: кеш компиляции ─────────────────────────────────────────

#[test]
fn def_bake_result_reaches_exec_context() {
    struct BakingNode;
    struct Baked(u32);
    impl BgNodeDef for BakingNode {
        fn kind_id(&self) -> &'static str {
            "test-baking"
        }
        fn title(&self) -> &'static str {
            "Тест-bake"
        }
        fn category(&self) -> BgNodeCategory {
            BgNodeCategory::Data
        }
        fn inputs(&self) -> &'static [BgPort] {
            &[]
        }
        fn outputs(&self) -> &'static [BgPort] {
            const O: &[BgPort] = &[data_out("значение", BgType::F32)];
            O
        }
        fn bake(
            &self,
            _node: &BgNode,
        ) -> Result<Option<std::sync::Arc<dyn Any + Send + Sync>>, String> {
            Ok(Some(std::sync::Arc::new(Baked(41))))
        }
        fn eval_out(
            &self,
            _node: &BgNode,
            _port: u32,
            cx: &mut crate::cx::EvalCx,
        ) -> Option<BgValue> {
            Some(BgValue::F32(
                cx.baked::<Baked>().map(|b| b.0 as f32).unwrap_or(0.0),
            ))
        }
    }
    let mut r = crate::nodes::core_registry();
    r.register(std::sync::Arc::new(BakingNode));
    let mut g = BehaviorGraph::new("bake");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(3, "test-baking", 20.0, 0.0, &[]),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&r).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 41.0);
}

// Проверка контекста исполнения ExecCx напрямую (walk_to/eval_in) через
// минимальный граф с развилкой:
#[test]
fn exec_context_walks_to_chosen_port() {
    // Branch в exec решает порт по cond — покрывается branch_walks_taken_side;
    // здесь проверяем, что walk по exec-рёбрам к data-нодам безопасен
    // (data-нода exec-целью быть не может по типам — рёбра не скомпилируются).
    let mut g = BehaviorGraph::new("типизация exec");
    g.nodes = vec![n(1, "on-start", 0.0, 0.0, &[]), n(2, "add", 10.0, 0.0, &[])];
    g.edges = vec![e(1, 0, 2, 0)];
    // exec → data-вход: типы не совпадают, компиляция отвергает.
    assert!(matches!(
        compile_core(&g),
        Err(BgError::TypeMismatch { .. })
    ));
}

#[test]
fn world_ops_def_goes_through_host_trait() {
    let mut g = BehaviorGraph::new("trait-путь");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(2, "translate", 10.0, 0.0, &[]),
        n(
            3,
            "constant-vec3",
            20.0,
            0.0,
            &[("value", BgParamValue::Vec3([1.0, 0.0, 2.0]))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(
        host.translated,
        Some((7, glam::vec3(1.0, 0.0, 2.0))),
        "деф ядра дошёл до хоста без downcast"
    );
}

// ─── Доменные дефы поверх BgHost (декомпозиция мир-зависимых групп) ──────

/// План из нод/рёбер (яровой реестр).
fn plan_of(nodes: Vec<BgNode>, edges: Vec<BgEdge>) -> crate::compile::BgPlan {
    let mut g = BehaviorGraph::new("домен");
    g.nodes = nodes;
    g.edges = edges;
    compile_core(&g).unwrap()
}

/// eval data-выхода ноды на фейковом хосте (порт, t=0).
fn out_of(
    plan: &crate::compile::BgPlan,
    rt: &mut BgRuntime,
    host: &FakeHost,
    node: u64,
    port: u32,
) -> BgValue {
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.0,
        input: &input,
        events: &[],
        trace: false,
    };
    eval_out(plan, rt, &frame, host, 7, 0, node, port).unwrap()
}

#[test]
fn combat_damage_posts_damage_and_death_with_default_hp_var() {
    // «var» НЕ в параметрах: каноника v2 опускает дефолт — деф обязан
    // подставить «hp» сам (мост-ловушка skip-if-default).
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "damage", 10.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(30.0))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 40.0)]));
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 10.0, "урон 30 вычтен из «hp»");
    assert_eq!(
        host.posted,
        vec![BgEvent::Damage {
            target: 7,
            killer: 7,
            amount: 30.0
        }],
        "Damage при каждом попадании"
    );
    tick_fake(&mut host, 1.0 / 60.0, &input, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 0.0, "10 − 30 → 0");
    assert!(
        matches!(
            &host.posted[2],
            BgEvent::Death {
                entity: 7,
                killer: 7
            }
        ),
        "переход через 0 — Death после второго Damage"
    );
}

#[test]
fn combat_heal_and_set_health() {
    // Лечение: прибавка без событий шины.
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "heal", 10.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(10.0))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 40.0)]));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 50.0, "лечение прибавило");
    assert!(host.posted.is_empty(), "лечение без событий шины");

    // Задать здоровье 0 — смерть (killer 0 — среда).
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "set-health", 10.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(0.0))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 40.0)]));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 0.0);
    assert!(
        matches!(
            &host.posted[0],
            BgEvent::Death {
                entity: 7,
                killer: 0
            }
        ),
        "прямой переход через 0 — Death от среды"
    );
}

#[test]
fn raycast_outputs_read_local_hit() {
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "raycast", 10.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.ray = Some(BgRayHit {
        target: 500,
        dist: 12.5,
        point: glam::vec3(0.0, 0.0, -12.5),
        normal: glam::vec3(0.0, 0.0, 1.0),
    });
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(500));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(12.5));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 3),
        BgValue::Vec3([0.0, 0.0, -12.5])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 4),
        BgValue::Vec3([0.0, 0.0, 1.0])
    );
    // Мимо: скрэтч сброшен следующим тиком без попадания.
    host.ray = None;
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
}

/// Две ноды Raycast в одном графе не перекрываются: результат каждой —
/// в local её ноды (общий слот давал бы второй ноде затирать первую).
#[test]
fn two_raycasts_keep_own_results() {
    let hit_a = BgRayHit {
        target: 500,
        dist: 12.5,
        point: glam::vec3(0.0, 0.0, -12.5),
        normal: glam::vec3(0.0, 0.0, 1.0),
    };
    let hit_b = BgRayHit {
        target: 700,
        dist: 3.0,
        point: glam::vec3(1.0, 0.0, -3.0),
        normal: glam::vec3(0.0, 1.0, 0.0),
    };
    let plan = plan_of(
        vec![
            // Луч A — однократно на старте; луч B — каждый тик.
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "raycast", 10.0, 0.0, &[]),
            n(3, "on-update", 20.0, 0.0, &[]),
            n(4, "raycast", 30.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 4, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.ray = Some(hit_a);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    // Тик 2: перезапущен только on-update-луч — с другим ответом.
    host.ray = Some(hit_b);
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 1),
        BgValue::Entity(500),
        "луч A сохранил свой результат"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(12.5));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 1),
        BgValue::Entity(700),
        "луч B получил свой"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 4, 2), BgValue::F32(3.0));
}

/// Пустой ввод.
const IDLE: FakeInput = FakeInput {
    down: false,
    pressed: false,
};

#[test]
fn weapon_full_cycle_fire_cooldown_autoreload() {
    let plan = plan_of(
        vec![
            n(
                1,
                "on-key",
                0.0,
                0.0,
                &[("action", BgParamValue::Str("огонь".into()))],
            ),
            n(
                2,
                "weapon",
                10.0,
                0.0,
                &[
                    ("damage", BgParamValue::F32(10.0)),
                    ("rpm", BgParamValue::F32(60.0)),
                    ("magazine", BgParamValue::F32(3.0)),
                    ("reserve", BgParamValue::F32(9.0)),
                    ("reload_time", BgParamValue::F32(1.0)),
                    ("spread_deg", BgParamValue::F32(0.0)),
                    ("tracer", BgParamValue::Bool(true)),
                    // fx.* и var опущены — дефолты дефа («hp», «Трейсер»…)
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.ray = Some(BgRayHit {
        target: 500,
        dist: 10.0,
        point: glam::vec3(0.0, 0.0, -10.0),
        normal: glam::Vec3::Z,
    });
    host.vars
        .insert(500, BTreeMap::from([("hp".to_string(), 100.0)]));
    let fire = FakeInput {
        down: true,
        pressed: true,
    };

    // Выстрел 1 (t=0): магазин 3→2, урон, трейсер+вспышка, декаль.
    tick_fake(&mut host, 0.0, &fire, &plan, &mut rt);
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 9.0));
    assert_eq!(host.vars[&500]["hp"], 90.0, "урон 10 по цели луча");
    assert_eq!(host.fx, 2, "трейсер и вспышка заспавнены");
    assert_eq!(host.decals, 1, "декаль попадания");
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 6), BgValue::F32(2.0));

    // Выстрел 2 сразу (t=1/60): кулдаун rpm=60 (1 c) не вышел.
    tick_fake(&mut host, 1.0 / 60.0, &fire, &plan, &mut rt);
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "кулдаун"
    );
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 9.0));

    // Дожимаем магазин (t=2, t=3); t=4 — пустой магазин сам стартует
    // перезарядку до t=5.
    tick_fake(&mut host, 2.0, &fire, &plan, &mut rt);
    tick_fake(&mut host, 3.0, &fire, &plan, &mut rt);
    tick_fake(&mut host, 4.0, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (0.0, 9.0));
    assert!((st.reload_until - 5.0).abs() < 1e-4, "перезарядка до t=5");
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "перезарядка — не выстрел"
    );

    // t=6: ленивое завершение перезарядки + выстрел (3 в магазин,
    // запас 9→6, затем −1).
    tick_fake(&mut host, 6.0, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 6.0), "дозарядка + выстрел");
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
}

#[test]
fn reload_starts_and_weapon_busy_during() {
    let plan = plan_of(
        vec![
            n(
                1,
                "on-key",
                0.0,
                0.0,
                &[("action", BgParamValue::Str("огонь".into()))],
            ),
            n(
                2,
                "weapon",
                10.0,
                0.0,
                &[
                    ("damage", BgParamValue::F32(1.0)),
                    ("rpm", BgParamValue::F32(600.0)),
                    ("magazine", BgParamValue::F32(3.0)),
                    ("reserve", BgParamValue::F32(9.0)),
                    ("reload_time", BgParamValue::F32(1.0)),
                    ("spread_deg", BgParamValue::F32(0.0)),
                    ("tracer", BgParamValue::Bool(false)),
                ],
            ),
            // Ручная перезарядка: on-start → delay 0.5 c → reload (пишет
            // в состояние ТОЙ ЖЕ weapon-ноды — поиск по виду в плане).
            n(3, "on-start", 20.0, 0.0, &[]),
            n(
                4,
                "delay",
                30.0,
                0.0,
                &[("seconds", BgParamValue::F32(0.5))],
            ),
            n(5, "reload", 40.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 4, 0), e(4, 0, 5, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let fire = FakeInput {
        down: true,
        pressed: true,
    };
    // Выстрел: магазин 3→2 (t=0).
    tick_fake(&mut host, 0.0, &fire, &plan, &mut rt);
    // t=0.5: delay созрел — reload стартует перезарядку до t=1.5.
    tick_fake(&mut host, 0.5, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert!((st.reload_until - 1.5).abs() < 1e-4, "старт перезарядки");
    // Во время перезарядки выстрела нет (t=1 < 1.5).
    tick_fake(&mut host, 1.0, &fire, &plan, &mut rt);
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "перезарядка занята"
    );
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 9.0));
    // После дозарядки (t=2 ≥ 1.5): магазин полон, запас 8, выстрел.
    tick_fake(&mut host, 2.0, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 8.0), "дозарядка → выстрел");
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
}

#[test]
fn chase_moves_then_attacks_with_cooldown() {
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "chase",
                10.0,
                0.0,
                &[
                    ("target_tag", BgParamValue::Str("enemy".into())),
                    ("speed", BgParamValue::F32(2.0)),
                    ("attack_range", BgParamValue::F32(1.0)),
                    ("attack_damage", BgParamValue::F32(5.0)),
                    ("attack_rate", BgParamValue::F32(1.0)),
                    ("radius", BgParamValue::F32(0.4)),
                    ("half_height", BgParamValue::F32(0.5)),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.positions.insert(9, glam::vec3(5.0, 0.0, 0.0));
    host.tags.insert(9, vec!["enemy".to_string()]);
    host.vars
        .insert(9, BTreeMap::from([("hp".to_string(), 10.0)]));

    // Далеко: шаг к цели (капсула), урона нет.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("шаг:"), "движение к цели");
    assert!(host.posted.is_empty(), "вне радиуса урона нет");

    // В радиусе: удар + кулдаун.
    host.positions.insert(9, glam::vec3(0.5, 0.0, 0.0));
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 5.0, "удар 5 по «hp» цели");
    assert!(matches!(&host.posted[0], BgEvent::Damage { target: 9, .. }));

    // Кулдаун: следующий кадр — без второго удара.
    tick_fake(&mut host, 2.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 5.0, "кулдаун attack_rate");

    // Кулдаун вышел: второй удар → смерть цели.
    tick_fake(&mut host, 1.1, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 0.0);
    assert!(matches!(
        &host.posted.last(),
        Some(BgEvent::Death { entity: 9, .. })
    ));
}

#[test]
fn tag_nodes_write_and_read_through_host() {
    // Дать тег себе (цель без входа — своя сущность).
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "add-tag",
                10.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("тег+:boss@7"));
    assert!(host.tags[&7].contains(&"boss".to_string()));

    // Есть тег / найти по тегу (свой тег с 7 снят — мешал бы «первый»).
    host.tags.remove(&7);
    host.tags.insert(9, vec!["boss".to_string()]);
    let plan = plan_of(
        vec![
            n(
                1,
                "has-tag",
                0.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
            n(
                2,
                "find-by-tag",
                10.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
            n(
                3,
                "constant-entity",
                20.0,
                0.0,
                &[("value", BgParamValue::Int(9))],
            ),
        ],
        vec![e(3, 0, 1, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Bool(true));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 0), BgValue::Entity(9));

    // Снять тег.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "remove-tag",
                10.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("тег-:boss@7"));
}

#[test]
fn audio_nodes_journal_through_host() {
    // Звук: разовый и луп (ключ стабилен — сущность+нода), стоп, громкость.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                4,
                "play-sound",
                10.0,
                0.0,
                &[("buffer", BgParamValue::Str("выстрел".into()))],
            ),
            n(
                5,
                "play-sound-loop",
                20.0,
                0.0,
                &[("buffer", BgParamValue::Str("гул".into()))],
            ),
            n(6, "stop-sound", 30.0, 0.0, &[]),
            n(7, "set-volume", 40.0, 0.0, &[]),
            n(
                8,
                "constant-scalar",
                50.0,
                0.0,
                &[("value", BgParamValue::F32(0.5))],
            ),
        ],
        vec![
            e(1, 0, 4, 0),
            e(4, 0, 5, 0),
            e(5, 0, 6, 0),
            e(6, 0, 7, 0),
            e(8, 0, 7, 1),
        ],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("звук:выстрел"));
    assert!(host.journal_has("луп:bg:7:5:гул"), "ключ лупа стабилен");
    assert!(host.journal_has("стоп-звук"));
    assert!(host.journal_has("громкость:0.5"));
}

#[test]
fn world_reads_through_host() {
    let plan = plan_of(
        vec![
            n(1, "get-camera-yaw", 0.0, 0.0, &[]),
            n(2, "get-gravity-y", 10.0, 0.0, &[]),
            n(
                3,
                "get-machine-param",
                20.0,
                0.0,
                &[("param", BgParamValue::Str("скорость".into()))],
            ),
            n(4, "camera-ray", 30.0, 0.0, &[]),
            n(5, "get-position", 40.0, 0.0, &[]),
        ],
        vec![],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::vec3(1.0, 2.0, 3.0));
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::F32(1.25));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 0), BgValue::F32(-18.0));
    assert_eq!(out_of(&plan, &mut rt, &host, 3, 0), BgValue::F32(3.5));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 0),
        BgValue::Vec3([0.0, 1.6, 0.0])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 1),
        BgValue::Vec3([0.0, 0.0, -1.0])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 5, 0),
        BgValue::Vec3([1.0, 2.0, 3.0]),
        "своя позиция (вход без подключения)"
    );
}

#[test]
fn anim_nodes_journal_through_host() {
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "play-anim",
                10.0,
                0.0,
                &[("clip", BgParamValue::Str("ходьба".into()))],
            ),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(1.0))],
            ),
            n(
                4,
                "set-machine-param-f32",
                30.0,
                0.0,
                &[("param", BgParamValue::Str("скорость".into()))],
            ),
            n(5, "set-aim-target", 40.0, 0.0, &[]),
            n(
                6,
                "constant-entity",
                50.0,
                0.0,
                &[("value", BgParamValue::Int(5))],
            ),
        ],
        vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1), // слой 1
            e(2, 0, 4, 0),
            e(3, 0, 4, 1), // значение
            e(4, 0, 5, 0),
            e(6, 0, 5, 2), // на кого 5
        ],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("аним:ходьба@7:1:"), "клип на слой 1");
    assert!(host.journal_has("маш-параметр:скорость=1@7"));
    assert!(host.journal_has("цель-прицел@7->Some(5)"), "цель прицела");

    // Сброс цели: «вкл» = ложь.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "set-look-target", 10.0, 0.0, &[]),
            n(
                3,
                "constant-bool",
                20.0,
                0.0,
                &[("value", BgParamValue::Bool(false))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(
        host.journal_has("цель-взгляд@7->None"),
        "сброс — плавный отвод"
    );
}

#[test]
fn ragdoll_reports_success() {
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "ragdoll", 10.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(
        host.journal_has("ragdoll:true@7"),
        "кукла включена (фейк даёт 1 тело)"
    );
}

#[test]
fn move_to_walks_path_and_reports() {
    // Путь есть: шагает до последней точки → «прибыл» (set-var done=1).
    let mut g = BehaviorGraph::new("домен");
    g.vars = vec![
        BgVar {
            name: "done".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "fail".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "move-to",
            10.0,
            0.0,
            &[
                ("radius", BgParamValue::F32(0.4)),
                ("half_height", BgParamValue::F32(0.5)),
                ("arrive", BgParamValue::F32(0.3)),
            ],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("done".into()))],
        ),
        n(
            4,
            "constant-scalar",
            25.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "set-var",
            30.0,
            0.0,
            &[("var", BgParamValue::Str("fail".into()))],
        ),
        n(
            6,
            "constant-scalar",
            35.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(2, 0, 3, 0), // «прибыл»
        e(4, 0, 3, 1), // значение 1
        e(2, 1, 5, 0), // «не удалось»
        e(6, 0, 5, 1), // значение 1
    ];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.nav = Some(vec![glam::Vec3::ZERO, glam::vec3(2.0, 0.0, 0.0)]);
    // Скорость — дефолт входа 1.0: шаг ~0.0167 м за тик, 2 м за ~130
    // тиков. Тикаем до ПЕРВОГО прибытия и останавливаемся: следующее
    // on-update перепланировало бы путь (состояние снова живо).
    let mut arrived_at = None;
    for i in 0..300 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
        if rt.vars[0] == BgValue::F32(1.0) {
            arrived_at = Some(i);
            break;
        }
    }
    let i = arrived_at.expect("«прибыл» дошёл до set-var");
    assert!(i < 290, "дошёл за разумное число тиков (тик {i})");
    assert_eq!(rt.vars[1], BgValue::F32(0.0), "«не удалось» не брался");
    assert!(!rt.local.contains_key(&2), "состояние пути снято");
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::Bool(false),
        "«идёт» — ложь сразу после прибытия"
    );

    // Пути нет: «не удалось» сразу.
    let mut g2 = BehaviorGraph::new("домен");
    g2.vars = vec![BgVar {
        name: "fail".into(),
        value: BgValue::F32(0.0),
    }];
    g2.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "move-to", 10.0, 0.0, &[]),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("fail".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    g2.edges = vec![e(1, 0, 2, 0), e(2, 1, 3, 0), e(4, 0, 3, 1)];
    let plan2 = compile_core(&g2).unwrap();
    let mut rt2 = BgRuntime::from_graph(&plan2.graph);
    let mut host2 = FakeHost::default();
    tick_fake(&mut host2, 0.0, &IDLE, &plan2, &mut rt2);
    assert_eq!(rt2.vars[0], BgValue::F32(1.0), "«не удалось» дошёл");
}

#[test]
fn while_loops_until_condition_and_walks_end() {
    // i=0; while compare(i<5): тело i=i+1; конец: done=1.
    let mut g = BehaviorGraph::new("цикл");
    g.vars = vec![
        BgVar {
            name: "i".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "done".into(),
            value: BgValue::F32(0.0),
        },
    ];
    let plan = {
        g.nodes = vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "while", 100.0, 0.0, &[]),
            n(
                3,
                "compare",
                260.0,
                -100.0,
                &[("op", BgParamValue::Str("Less".into()))],
            ),
            n(
                4,
                "get-var",
                260.0,
                -220.0,
                &[("var", BgParamValue::Str("i".into()))],
            ),
            n(
                5,
                "constant-scalar",
                420.0,
                -220.0,
                &[("value", BgParamValue::F32(5.0))],
            ),
            n(
                6,
                "set-var",
                260.0,
                120.0,
                &[("var", BgParamValue::Str("i".into()))],
            ),
            n(7, "add", 260.0, 260.0, &[]),
            n(
                8,
                "get-var",
                100.0,
                340.0,
                &[("var", BgParamValue::Str("i".into()))],
            ),
            n(
                9,
                "constant-scalar",
                420.0,
                340.0,
                &[("value", BgParamValue::F32(1.0))],
            ),
            n(
                10,
                "set-var",
                440.0,
                120.0,
                &[("var", BgParamValue::Str("done".into()))],
            ),
            n(
                11,
                "constant-scalar",
                600.0,
                120.0,
                &[("value", BgParamValue::F32(1.0))],
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0),   // update → while
            e(3, 0, 2, 1),   // compare → «пока»
            e(4, 0, 3, 0),   // a ← var i
            e(5, 0, 3, 1),   // b ← 5
            e(2, 0, 6, 0),   // тело → set-var i
            e(7, 0, 6, 1),   // значение ← add
            e(8, 0, 7, 0),   // add.a ← var i
            e(9, 0, 7, 1),   // add.b ← 1
            e(2, 1, 10, 0),  // конец → set-var done
            e(11, 0, 10, 1), // значение ← 1
        ];
        compile_core(&g).unwrap()
    };
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "i"), 5.0, "цикл прошёл 5 кругов");
    assert_eq!(rt.get_var(&plan, "done"), 1.0, "рукав «конец» исполнен");
}

#[test]
fn persistent_run_graph_keeps_state_across_frames() {
    // Подграф: delay 0.5 → count=7 (латентная нода в подграфе).
    let mut sub_g = BehaviorGraph::new("под");
    sub_g.vars = vec![BgVar {
        name: "count".into(),
        value: BgValue::F32(0.0),
    }];
    sub_g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "delay",
            10.0,
            0.0,
            &[("seconds", BgParamValue::F32(0.5))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("count".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(7.0))],
        ),
    ];
    sub_g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let sub_plan = Arc::new(compile_core(&sub_g).unwrap());

    // Основной граф: persistent-вызов подграфа.
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "run-graph",
                10.0,
                0.0,
                &[
                    ("path", BgParamValue::Str("sub.geb".into())),
                    ("restart", BgParamValue::Str("persistent".into())),
                    ("f32_var", BgParamValue::Str("count".into())),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans.insert("sub.geb".to_string(), sub_plan);

    // Кадр 1: вызов создаёт подрантайм, delay планирует (не завершается);
    // выход «флаг» читает переменную подграфа.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(0.0),
        "delay подграфа ещё не дошёл"
    );

    // Кадр 2 (t=1.0): пролог тикает подграф — delay доигрывает, done=true;
    // состояние живёт между кадрами.
    tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(7.0),
        "отложенная нода подграфа доиграла через кадры"
    );
}

#[test]
fn run_graph_calls_subgraph_like_function() {
    // Подграф: переменная x, каждый тик пишет 99.
    let mut sub_g = BehaviorGraph::new("под");
    sub_g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    sub_g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(99.0))],
        ),
    ];
    sub_g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let sub_plan = Arc::new(compile_core(&sub_g).unwrap());

    // Основной граф: вызывает подграф с биндингом f32_var = «x».
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "run-graph",
                10.0,
                0.0,
                &[
                    ("path", BgParamValue::Str("sub.geb".into())),
                    ("f32_var", BgParamValue::Str("x".into())),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans.insert("sub.geb".to_string(), sub_plan);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(
        rt.payload_ref::<(Arc<BgPlan>, Box<BgRuntime>)>(2).is_some(),
        "подграф исполнен"
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(99.0),
        "выход ← переменная подграфа после исполнения"
    );

    // Граф не загрузился: «не удалось» (порт 1) + warn раз на сессию.
    let mut g = BehaviorGraph::new("домен");
    g.vars = vec![BgVar {
        name: "fail".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "run-graph",
            10.0,
            0.0,
            &[("path", BgParamValue::Str("нет".into()))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("fail".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 1, 3, 0), e(4, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(1.0), "«не удалось» дошёл");
    assert!(rt.payload_ref::<(Arc<BgPlan>, Box<BgRuntime>)>(2).is_none());
}
