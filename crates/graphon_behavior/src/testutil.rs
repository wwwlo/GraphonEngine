//! Тест-утилиты ядра: фейковый хост ([`FakeHost`]) с журналами вызовов и
//! консервированными ответами + конструкторы графов для тестов. ПУБЛИЧНО
//! только ради доменных тестов graphon_app — продакшен-кодом не использовать.

use crate::cx::eval_out;
use crate::host::{BgCharacterMove, BgCharacterSettings, BgEvent, BgFrame, BgHost, BgInput};
use crate::model::*;
use crate::runtime::{tick, BgRayHit, BgRuntime};

// ─── Хелперы ─────────────────────────────────────────────────────────────

/// Узел с параметрами (позиция для различимости).
pub fn n(id: u64, kind: &str, x: f32, y: f32, params: &[(&str, BgParamValue)]) -> BgNode {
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

pub fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> BgEdge {
    BgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

/// Фейковый ввод: действия «огонь» (зажато/грань) и ось «газ».
pub struct FakeInput {
    pub down: bool,
    pub pressed: bool,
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

pub const IDLE: FakeInput = FakeInput {
    down: false,
    pressed: false,
};
pub fn tick_fake(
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
        debug: None,
    };
    tick(host, 7, plan, rt, &frame);
}
pub fn plan_of(nodes: Vec<BgNode>, edges: Vec<BgEdge>) -> crate::compile::BgPlan {
    let mut g = BehaviorGraph::new("домен");
    g.nodes = nodes;
    g.edges = edges;
    compile_core(&g).unwrap()
}

/// eval data-выхода ноды на фейковом хосте (порт, t=0).
pub fn out_of(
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
        debug: None,
    };
    eval_out(plan, rt, &frame, host, 7, node, port).unwrap()
}

/// Фейковый хост: журналы вызовов доменных групп + консервированные
/// ответы (луч, путь нава, теги, переменные сущностей). Мира нет.
pub struct FakeHost {
    pub posted: Vec<BgEvent>,
    pub translated: Option<(u64, glam::Vec3)>,
    /// Позиции сущностей (нет в карте — ноль).
    pub positions: std::collections::HashMap<u64, glam::Vec3>,
    /// Родители сущностей (нет в карте — корень).
    pub parents: std::collections::HashMap<u64, u64>,
    /// Теги сущностей (has_tag/find_by_tag читают, add/remove пишут).
    pub tags: std::collections::HashMap<u64, Vec<String>>,
    /// Переменные сущностей (боевой слой на переменных).
    pub vars: std::collections::HashMap<u64, std::collections::BTreeMap<String, f32>>,
    /// Ответ cast_ray.
    pub ray: Option<BgRayHit>,
    /// Последние настройки MoveCharacter.
    pub last_character_settings: Option<BgCharacterSettings>,
    /// Консервированный результат MoveCharacter.
    pub character_move: Option<BgCharacterMove>,
    /// Ответ CanStand (None — проверить fail-open на ноде без реализации).
    pub can_stand: Option<bool>,
    /// Ответ nav_path.
    pub nav: Option<Vec<glam::Vec3>>,
    /// Планы behavior_plan («Вызвать граф»).
    pub plans: std::collections::HashMap<String, std::sync::Arc<crate::compile::BgPlan>>,
    /// Число заспавненных fx (трейсер/вспышка) и декалей.
    pub fx: usize,
    pub decals: usize,
    /// Запросы «Загрузить сцену» (load-scene, Б6).
    pub scene_requests: Vec<String>,
    /// Слоты сейвов (слот, дата) — ответ save_slots («Перечислить сейвы»).
    pub saves: Vec<(String, String)>,
    /// Запросы «Сохранить игру» / «Загрузить игру» (сейв-система).
    pub save_requests: Vec<String>,
    pub load_requests: Vec<String>,
    /// Запросы «Выйти из приложения» (quit-app).
    pub quit_app_requests: usize,
    /// Журнал вызовов: «шаг», «тег+», «звук:буфер», «аним:клип» и т.п.
    pub journal: Vec<String>,
}

impl Default for FakeHost {
    fn default() -> Self {
        FakeHost {
            posted: Vec::new(),
            translated: None,
            positions: std::collections::HashMap::new(),
            parents: std::collections::HashMap::new(),
            tags: std::collections::HashMap::new(),
            vars: std::collections::HashMap::new(),
            ray: None,
            last_character_settings: None,
            character_move: None,
            can_stand: None,
            nav: None,
            plans: std::collections::HashMap::new(),
            fx: 0,
            decals: 0,
            scene_requests: Vec::new(),
            saves: Vec::new(),
            save_requests: Vec::new(),
            load_requests: Vec::new(),
            quit_app_requests: 0,
            journal: Vec::new(),
        }
    }
}

impl FakeHost {
    pub fn journal_has(&self, prefix: &str) -> bool {
        self.journal.iter().any(|s| s.starts_with(prefix))
    }
}

impl BgHost for FakeHost {
    fn load_scene_request(&mut self, scene: &str, _fade_s: f32) {
        self.scene_requests.push(scene.to_string());
    }
    fn save_game_request(&mut self, slot: &str) {
        self.save_requests.push(slot.to_string());
    }
    fn load_game_request(&mut self, slot: &str) {
        self.load_requests.push(slot.to_string());
    }
    fn save_slots(&self) -> Vec<(String, String)> {
        self.saves.clone()
    }
    fn quit_app_request(&mut self) {
        self.quit_app_requests += 1;
    }
    fn post_event(&mut self, ev: BgEvent) {
        self.posted.push(ev);
    }
    // Мир-операции: фейк фиксирует вызовы translate — тест trait-пути
    // декомпозиции; остальные — no-op.
    fn entity_position(&self, id: u64) -> Option<glam::Vec3> {
        Some(self.positions.get(&id).copied().unwrap_or(glam::Vec3::ZERO))
    }
    fn entity_parent(&self, id: u64) -> Option<u64> {
        self.parents.get(&id).copied()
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
    fn move_character_ex(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: BgCharacterSettings,
    ) -> Option<BgCharacterMove> {
        self.last_character_settings = Some(settings);
        if let Some(result) = self.character_move {
            *self.positions.entry(id).or_insert(glam::Vec3::ZERO) += result.delta;
            return Some(result);
        }
        self.move_character(id, delta, radius, half_height, dt)
            .map(|grounded| BgCharacterMove {
                delta,
                grounded,
                ..Default::default()
            })
    }
    fn character_can_stand(
        &self,
        _id: u64,
        _radius: f32,
        _current_half_height: f32,
        _standing_half_height: f32,
    ) -> Option<bool> {
        self.can_stand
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

pub fn compile_core(g: &BehaviorGraph) -> Result<crate::compile::BgPlan, crate::compile::BgError> {
    g.compile(&crate::core_registry())
}
