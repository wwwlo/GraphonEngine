//! Исполнитель: BgRuntime, tick/walk/exec_node/eval_*, load_asset (этап R8: механический вынос из behavior_graph.rs без изменения логики).
use super::*;

/// Состояние исполнения графа на сущности: переменные, отложенные Delay,
/// флаг «OnStart уже активирован». Заводится в start_play, не сериализуется.
#[derive(Clone, Debug, Default)]
pub struct BgRuntime {
    /// Живые значения переменных (порядок — как в графе; тип каждой —
    /// тип её стартового значения).
    pub vars: Vec<BgValue>,
    /// Отложенные продолжения Delay: (игровое время продолжения, узел).
    pub pending: Vec<(f32, u64)>,
    /// OnStart отработал.
    pub started: bool,
    /// grounded последнего MoveCharacter сущности (IsGrounded читает;
    /// один контроллер на сущность — паритет, 34c).
    pub(crate) last_grounded: bool,
    /// Импульс удара последнего OnCollision текущего кадра (нода
    /// CollisionImpulse; вне OnCollision — 0).
    pub(crate) last_impulse: f32,
    /// Результат последнего Raycast сущности (этап 45): (цель, дистанция,
    /// точка, нормаль); None — ещё не пускали/мимо в этом тике читается
    /// как нули (цель 0).
    pub(crate) last_ray: Option<(u64, f32, glam::Vec3, glam::Vec3)>,
    /// id последнего SpawnLight ноды (выход «свет» читает); 0 — спавна
    /// не было.
    pub(crate) last_spawned: u64,
    /// Состояние нод Weapon (этап 46): id ноды → боезапас/кулдаун/
    /// перезарядка. Заводится лениво от параметров ноды при первом exec.
    pub(crate) weapons: HashMap<u64, WeaponState>,
    /// Произошёл ли выстрел последнего exec ноды Weapon (data-выход
    /// «выстрел» читает).
    pub(crate) weapon_fired: bool,
    /// Состояние нод MoveTo (55): id ноды → путь/индекс/цель.
    pub(crate) paths: HashMap<u64, MoveToPathState>,
    /// Кулдауны атаки нод Chase (47): id ноды → время, до которого атака
    /// занята (attack_rate от последнего удара).
    pub(crate) chase_cooldowns: HashMap<u64, f32>,
    /// Шаги текущего тика (лимит [`BG_STEP_LIMIT`]).
    pub(crate) steps: u32,
    /// Раз предупреждённые сообщения (лимит шагов, нет переменной).
    warned: std::collections::HashSet<&'static str>,
    /// Трассировка отладчика графов: пишется при BgCtx::trace.
    pub trace: BgTrace,
}

impl BgRuntime {
    /// Начальное состояние под граф: переменные — стартовые значения.
    pub fn from_graph(g: &BehaviorGraph) -> Self {
        BgRuntime {
            vars: g.vars.iter().map(|v| v.value).collect(),
            ..Default::default()
        }
    }

    /// То же с per-instance оверрайдом стартовых значений (script_params
    /// в .ges, 34d). Неизвестное имя или чужой тип — warn, переменная
    /// остаётся со стартовым значением.
    pub fn from_graph_with(g: &BehaviorGraph, params: &BTreeMap<String, BgValue>) -> Self {
        let mut rt = Self::from_graph(g);
        for (name, value) in params {
            match g.vars.iter().position(|v| &v.name == name) {
                None => log::warn!(
                    "скрипт «{}»: параметр «{name}» — такой переменной нет",
                    g.name
                ),
                Some(i) => {
                    if rt.vars[i].ty() == value.ty() {
                        rt.vars[i] = *value;
                    } else {
                        log::warn!(
                            "скрипт «{}»: параметр «{name}»: {:?} вместо {}",
                            g.name,
                            value,
                            rt.vars[i].ty()
                        );
                    }
                }
            }
        }
        rt
    }

    /// Индекс переменной по имени (порядок vars = порядок графа).
    pub(crate) fn var_index(plan: &BgPlan, name: &str) -> Option<usize> {
        plan.graph.vars.iter().position(|v| v.name == name)
    }

    /// Чтение f32-переменной. Нет или не тот тип — 0 + warn раз.
    pub(crate) fn get_var(&mut self, plan: &BgPlan, name: &str) -> f32 {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return 0.0;
            }
        };
        match self.vars.get(i) {
            Some(BgValue::F32(v)) => *v,
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали f32, а она {}", other.ty()),
                );
                0.0
            }
            None => 0.0,
        }
    }

    /// Чтение Vec3-переменной. Нет или не тот тип — ноль + warn раз.
    pub(crate) fn get_var_vec3(&mut self, plan: &BgPlan, name: &str) -> [f32; 3] {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return [0.0; 3];
            }
        };
        match self.vars.get(i) {
            Some(BgValue::Vec3(v)) => *v,
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали vec3, а она {}", other.ty()),
                );
                [0.0; 3]
            }
            None => [0.0; 3],
        }
    }

    /// Запись переменной (тип значения должен совпадать с объявленным).
    pub(crate) fn set_var(&mut self, plan: &BgPlan, name: &str, value: BgValue) {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-write", format!("переменная «{name}» не объявлена"));
                return;
            }
        };
        match self.vars.get_mut(i) {
            Some(slot) if slot.ty() == value.ty() => *slot = value,
            Some(_) => self.warn_once(
                "var-write",
                format!("переменная «{name}»: тип значения не совпал"),
            ),
            None => {}
        }
    }

    /// Предупредить один раз на тик-сессию (лог не заливается).
    pub(crate) fn warn_once(&mut self, key: &'static str, msg: impl fmt::Display) {
        if self.warned.insert(key) {
            log::warn!("скрипт: {msg}");
        }
    }
}

/// Тик одного скрипта одной сущности. Порядок: OnStart (один раз) →
/// возобновлённые Delay → OnUpdate → OnKey → OnCollision; активации — по
/// возрастанию id нод (детерминизм от раскладки файла не зависит).
pub fn tick(world: &mut World, self_id: u64, plan: &BgPlan, rt: &mut BgRuntime, ctx: &BgCtx) {
    rt.steps = 0;
    if ctx.trace {
        rt.trace.tick += 1;
    }
    // Второй участник коллизии: первое событие шины с участием сущности.
    let mut other = 0u64;
    rt.last_impulse = 0.0;
    for ev in ctx.events {
        // Анимационные события (31c) — не про OnCollision, пропускаются.
        let crate::world::GameEvent::CollisionStart { a, b, impulse } = *ev else {
            continue;
        };
        let o = if a == self_id {
            b
        } else if b == self_id {
            a
        } else {
            continue;
        };
        other = o;
        rt.last_impulse = impulse;
        break;
    }
    // Активации кадра.
    let mut activations: Vec<(u64, u32)> = Vec::new();
    if !rt.started {
        rt.started = true;
        activations.extend(
            plan.graph
                .nodes
                .iter()
                .filter(|n| matches!(n.kind, BgNodeKind::OnStart))
                .map(|n| (n.id, 0)),
        );
    }
    for n in &plan.graph.nodes {
        match &n.kind {
            BgNodeKind::OnUpdate => activations.push((n.id, 0)),
            BgNodeKind::OnKey { action } if ctx.input.pressed(action) => {
                activations.push((n.id, 0))
            }
            BgNodeKind::OnCollision if other != 0 => activations.push((n.id, 0)),
            BgNodeKind::OnDeath
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::Death { entity, .. } if *entity == self_id
                    )
                }) =>
            {
                activations.push((n.id, 0))
            }
            BgNodeKind::OnAnimEvent { clip }
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::Anim { entity, clip: fired, .. }
                        if *entity == self_id && (*clip == u32::MAX || fired == clip)
                    )
                }) =>
            {
                activations.push((n.id, 0))
            }
            _ => {}
        }
    }
    activations.sort_unstable();
    // Возобновление Delay — до свежих активаций (порядок кадра стабильный).
    let due: Vec<u64> = rt
        .pending
        .iter()
        .filter(|(t, _)| *t <= ctx.play_time)
        .map(|(_, n)| *n)
        .collect();
    rt.pending.retain(|(t, _)| *t > ctx.play_time);
    for node in due {
        if ctx.trace {
            rt.trace
                .push(ctx.play_time, node, BgTraceEventKind::DelayResume);
        }
        walk(world, self_id, plan, rt, ctx, other, node, 0);
    }
    for (node, port) in activations {
        if ctx.trace {
            rt.trace
                .push(ctx.play_time, node, BgTraceEventKind::Activated);
        }
        walk(world, self_id, plan, rt, ctx, other, node, port);
    }
}

/// Исполнение exec-выхода (узел, порт): продолжения по рёбрам.
pub(crate) fn walk(
    world: &mut World,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    other: u64,
    from_node: u64,
    from_port: u32,
) {
    let Some(edges) = plan.exec_outs.get(&(from_node, from_port)) else {
        return;
    };
    for edge in edges {
        exec_node(world, self_id, plan, rt, ctx, other, edge.to_node);
    }
}

/// Исполнение ноды-цели: действие + переход по «далее» (порт 0).
pub(crate) fn exec_node(
    world: &mut World,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    other: u64,
    node_id: u64,
) {
    rt.steps += 1;
    if rt.steps > BG_STEP_LIMIT {
        rt.warn_once(
            "steps",
            "лимит шагов скрипта — ветка оборвана (цикл без Delay?)",
        );
        return;
    }
    let Some(node) = plan.graph.nodes.iter().find(|n| n.id == node_id) else {
        return;
    };
    if ctx.trace {
        rt.trace.exec(ctx.play_time, node_id);
    }
    // Продолжение действия (exec-выход «далее», порт 0). Макрос, не замыкание:
    // замыкание мутабельно захватывает rt на всё время match.
    macro_rules! next {
        () => {
            walk(world, self_id, plan, rt, ctx, other, node_id, 0)
        };
    }
    match &node.kind {
        // События и data-ноды exec-целями не бывают (типизация портов).
        BgNodeKind::OnStart
        | BgNodeKind::OnUpdate
        | BgNodeKind::OnKey { .. }
        | BgNodeKind::OnCollision
        | BgNodeKind::OnDeath
        | BgNodeKind::OnAnimEvent { .. }
        | BgNodeKind::ConstantScalar { .. }
        | BgNodeKind::ConstantBool { .. }
        | BgNodeKind::ConstantVec3 { .. }
        | BgNodeKind::ConstantEntity { .. }
        | BgNodeKind::GetVar { .. }
        | BgNodeKind::GetVarVec3 { .. }
        | BgNodeKind::GetPosition
        | BgNodeKind::GetCameraYaw
        | BgNodeKind::GetGravityY
        | BgNodeKind::LookInput
        | BgNodeKind::IsGrounded
        | BgNodeKind::IsAction { .. }
        | BgNodeKind::ActionPressed { .. }
        | BgNodeKind::AxisInput { .. }
        | BgNodeKind::SelfEntity
        | BgNodeKind::OtherEntity
        | BgNodeKind::CollisionImpulse
        | BgNodeKind::DeltaTime
        | BgNodeKind::Time
        | BgNodeKind::MoveInput
        | BgNodeKind::GetHealth
        | BgNodeKind::HasTag { .. }
        | BgNodeKind::FindByTag { .. }
        | BgNodeKind::CameraRay
        | BgNodeKind::Add
        | BgNodeKind::Subtract
        | BgNodeKind::Multiply
        | BgNodeKind::Divide
        | BgNodeKind::Lerp
        | BgNodeKind::Compare { .. }
        | BgNodeKind::Not
        | BgNodeKind::And
        | BgNodeKind::MakeVec3
        | BgNodeKind::BreakVec3
        | BgNodeKind::Vec3Add
        | BgNodeKind::Vec3Sub
        | BgNodeKind::Vec3Scale
        | BgNodeKind::NormalizeVec3
        | BgNodeKind::Sin
        | BgNodeKind::Cos
        | BgNodeKind::Clamp
        | BgNodeKind::Abs => {}
        BgNodeKind::Branch => {
            let cond = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            walk(
                world,
                self_id,
                plan,
                rt,
                ctx,
                other,
                node_id,
                if cond { 0 } else { 1 },
            );
        }
        BgNodeKind::Sequence => {
            walk(world, self_id, plan, rt, ctx, other, node_id, 0);
            walk(world, self_id, plan, rt, ctx, other, node_id, 1);
        }
        // Latent: продолжение (порт 0) созреет через seconds игрового времени.
        BgNodeKind::Delay { seconds } => {
            let wait = seconds.max(0.0);
            rt.pending.push((ctx.play_time + wait, node_id));
            if ctx.trace {
                rt.trace
                    .push(ctx.play_time, node_id, BgTraceEventKind::DelaySchedule(wait));
            }
        }
        BgNodeKind::Translate => {
            let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_translate(self_id, glam::vec3(d[0], d[1], d[2]));
            next!();
        }
        BgNodeKind::Rotate => {
            let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_rotate(self_id, glam::vec3(d[0], d[1], d[2]));
            next!();
        }
        BgNodeKind::SetEnabled => {
            let value = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_enabled(if target == 0 { self_id } else { target }, value);
            next!();
        }
        BgNodeKind::SetPosition => {
            let pos = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_position(
                if target == 0 { self_id } else { target },
                glam::vec3(pos[0], pos[1], pos[2]),
            );
            next!();
        }
        BgNodeKind::CameraLookAt => {
            let eye = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_camera_look_at(
                glam::vec3(eye[0], eye[1], eye[2]),
                glam::vec3(at[0], at[1], at[2]),
            );
            next!();
        }
        BgNodeKind::MoveCharacter => {
            let desired = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let radius = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let half_height = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let grounded = world.bg_move_character(
                self_id,
                glam::vec3(desired[0], desired[1], desired[2]),
                radius.max(1e-3),
                half_height.max(1e-3),
                ctx.dt,
            );
            rt.last_grounded = grounded.unwrap_or(false);
            next!();
        }
        BgNodeKind::SpawnObject {
            mesh,
            script,
            health,
            collider,
        } => {
            // Позиция без входа — позиция сущности.
            let pos = if plan.incoming_data.contains_key(&(node_id, 1)) {
                let p = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
                glam::vec3(p[0], p[1], p[2])
            } else {
                world.bg_self_pos(self_id).unwrap_or(glam::Vec3::ZERO)
            };
            // Коллайдер (47): кинематическая капсула по масштабу ноды —
            // хитскан пуль в спавненного попадает, chase двигает её синком.
            let physics = if *collider {
                Some(graphon_physics::BodyParams {
                    kind: graphon_physics::BodyKind::Kinematic,
                    collider: graphon_physics::ColliderKind::Capsule,
                    mass: 1.0,
                    ..Default::default()
                })
            } else {
                None
            };
            let spawned = world.spawn_gameplay_object(
                &format!("Скрипт: {mesh}"),
                mesh,
                crate::world::trs(pos, glam::Vec3::ZERO, glam::Vec3::ONE),
                physics,
            );
            if spawned != 0 {
                if let Some(hp) = health {
                    world.set_actor_health(spawned, *hp);
                }
                if let Some(path) = script {
                    if let Err(e) = world.attach_behavior(spawned, path) {
                        rt.warn_once("spawn-script", format!("спавн скрипта: {e}"));
                    }
                }
            }
            next!();
        }
        // Спавн света (анимация огней скриптом): позиция без входа —
        // позиция сущности (как у SpawnObject); id — в last_spawned,
        // выход «свет» читает его весь тик.
        BgNodeKind::SpawnLight => {
            let pos = if plan.incoming_data.contains_key(&(node_id, 1)) {
                let p = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
                glam::vec3(p[0], p[1], p[2])
            } else {
                world.bg_self_pos(self_id).unwrap_or(glam::Vec3::ZERO)
            };
            let color = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
            let intensity = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let radius = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 4);
            rt.last_spawned = world.spawn_gameplay_light(
                pos,
                glam::vec3(color[0], color[1], color[2]),
                intensity,
                radius,
            );
            next!();
        }
        // Преследование (47): ближайший с тегом; дальше радиуса — идём
        // (капсула, фейсинг в bg_move_character), в радиусе — удар с
        // кулдауном attack_rate.
        BgNodeKind::Chase {
            target_tag,
            speed,
            attack_range,
            attack_damage,
            attack_rate,
            radius,
            half_height,
        } => {
            // Снимок ближайшей цели ДО &mut-действий (borrow).
            let target = world.bg_self_pos(self_id).and_then(|from| {
                let mut best: Option<(u64, f32)> = None;
                for id in world.find_by_tag(target_tag) {
                    if let Some(p) = world.bg_self_pos(id) {
                        let d = (p - from).length();
                        if best.map_or(true, |(_, bd)| d < bd) {
                            best = Some((id, d));
                        }
                    }
                }
                best
            });
            if let (Some(from), Some((target_id, dist))) = (world.bg_self_pos(self_id), target) {
                if dist > *attack_range {
                    let to = world
                        .bg_self_pos(target_id)
                        .map_or(glam::Vec3::ZERO, |p| p - from)
                        .normalize_or_zero()
                        * (*speed * ctx.dt);
                    world.bg_move_character(self_id, to, *radius, *half_height, ctx.dt);
                } else {
                    let cd = rt
                        .chase_cooldowns
                        .get(&node_id)
                        .copied()
                        .unwrap_or(f32::NEG_INFINITY);
                    if ctx.play_time >= cd {
                        world.apply_damage(target_id, *attack_damage, self_id);
                        rt.chase_cooldowns
                            .insert(node_id, ctx.play_time + (*attack_rate).max(0.01));
                    }
                }
            }
            next!();
        }
        // Навигация (55): идти к точке по навмешу. Первый пуск (или
        // сдвиг цели >0.2 м) строит путь; каждая активация — шаг
        // капсульным контроллером к текущей точке. Дошёл — exec
        // «прибыл» (порт 0), пути нет — «не удалось» (порт 1).
        BgNodeKind::MoveTo {
            radius,
            half_height,
            arrive,
        } => {
            let t = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = glam::vec3(t[0], t[1], t[2]);
            let speed = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0);
            let pos = world.bg_self_pos(self_id).unwrap_or(glam::Vec3::ZERO);
            let stale = match rt.paths.get(&node_id) {
                None => true,
                Some(st) => (st.target - target).length_squared() > 0.04,
            };
            if stale {
                match world.nav_find_path(pos, target) {
                    Some(wps) if !wps.is_empty() => {
                        rt.paths.insert(
                            node_id,
                            MoveToPathState {
                                target,
                                waypoints: wps,
                                idx: 0,
                            },
                        );
                    }
                    _ => {
                        rt.paths.remove(&node_id);
                        walk(world, self_id, plan, rt, ctx, other, node_id, 1);
                        return;
                    }
                }
            }
            let mut arrived = false;
            if let Some(st) = rt.paths.get_mut(&node_id) {
                let wp = st.waypoints[st.idx];
                let dx = wp.x - pos.x;
                let dz = wp.z - pos.z;
                let d = (dx * dx + dz * dz).sqrt();
                if d <= (*arrive).max(0.05) {
                    if st.idx + 1 == st.waypoints.len() {
                        arrived = true;
                    } else {
                        st.idx += 1;
                    }
                } else if d > 1e-6 {
                    // Горизонтальный шаг; вертикаль — за контроллером
                    // (гравитация/склоны/ступеньки в bg_move_character).
                    let step = glam::vec3(dx / d, 0.0, dz / d) * (speed * ctx.dt);
                    world.bg_move_character(self_id, step, *radius, *half_height, ctx.dt);
                }
            }
            if arrived {
                rt.paths.remove(&node_id);
                walk(world, self_id, plan, rt, ctx, other, node_id, 0);
            }
        }
        BgNodeKind::Destroy => {
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.remove_gameplay_object(if target == 0 { self_id } else { target });
            // Продолжение легально: действия по уничтоженной цели — мимо.
            next!();
        }
        BgNodeKind::SetVar { var } => {
            let value = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            rt.set_var(plan, var, BgValue::F32(value));
            next!();
        }
        BgNodeKind::SetVarVec3 { var } => {
            let value = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            rt.set_var(plan, var, BgValue::Vec3(value));
            next!();
        }
        BgNodeKind::Log { text } => {
            log::info!("[скрипт] {text}");
            next!();
        }
        BgNodeKind::PlayAnim { clip } => {
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_play_anim_str(
                if target == 0 { self_id } else { target },
                clip,
                layer,
                fade,
            );
            next!();
        }
        BgNodeKind::StopAnim { clip } => {
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_stop_anim_str(if target == 0 { self_id } else { target }, clip, fade);
            next!();
        }
        BgNodeKind::PlayNla { nla } => {
            let speed = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            let id = if target == 0 { self_id } else { target };
            world.bg_play_nla(id, nla);
            if speed > 0.0 {
                if let Some(idx) = world.instances.iter().position(|o| o.id == id) {
                    if let Some(pb) = world
                        .animators
                        .iter_mut()
                        .find(|a| a.instance == idx)
                        .and_then(|a| a.nla.as_mut())
                    {
                        pb.speed = speed;
                    }
                }
            }
            next!();
        }
        BgNodeKind::StopNla => {
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_stop_nla(if target == 0 { self_id } else { target });
            next!();
        }
        BgNodeKind::PlaySection => {
            let section =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 4);
            world.bg_play_section(
                if target == 0 { self_id } else { target },
                section,
                layer,
                fade,
            );
            next!();
        }
        BgNodeKind::JumpSection => {
            let section =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0) as usize;
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_jump_section(if target == 0 { self_id } else { target }, section, layer);
            next!();
        }
        BgNodeKind::PlayBlendSpace => {
            let space =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 4);
            world.bg_play_blend_space(
                if target == 0 { self_id } else { target },
                space,
                layer,
                fade,
            );
            next!();
        }
        BgNodeKind::StopBlendSpace => {
            let space =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let fade = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_stop_blend_space(if target == 0 { self_id } else { target }, space, fade);
            next!();
        }
        BgNodeKind::SetAnimParam => {
            let axis =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let value = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_set_anim_param(if target == 0 { self_id } else { target }, axis, value);
            next!();
        }
        BgNodeKind::SetLayerWeight => {
            let layer =
                eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1).max(0.0) as usize;
            let weight = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 3);
            world.bg_set_anim_layer_weight(
                if target == 0 { self_id } else { target },
                layer,
                weight,
            );
            next!();
        }
        BgNodeKind::SetRootMotion => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_root_motion(if target == 0 { self_id } else { target }, on);
            next!();
        }
        // Цель — у своей сущности; 0 или «вкл»=false — сброс (плавный отвод).
        BgNodeKind::SetAimTarget => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_aim_target_entity(self_id, if on && at != 0 { Some(at) } else { None });
            next!();
        }
        BgNodeKind::SetLookTarget => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_look_target_entity(self_id, if on && at != 0 { Some(at) } else { None });
            next!();
        }
        BgNodeKind::SetIkTarget => {
            let on = eval_in_bool(plan, rt, ctx, world, self_id, other, node_id, 1);
            let at = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_set_ik_target_entity(self_id, if on && at != 0 { Some(at) } else { None });
            next!();
        }
        BgNodeKind::PlaySound {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            let gain = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let pitch = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.bg_play_sound(self_id, buffer, bus, gain, pitch, (*trim_start, *trim_end));
            next!();
        }
        // Урон (45): цель без входа — своя сущность; смерть цели в этом же
        // тике даёт событие Death шины (OnDeath других сущностей — их тик).
        BgNodeKind::Damage => {
            let amount = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let target = eval_in_entity(plan, rt, ctx, world, self_id, other, node_id, 2);
            world.apply_damage(if target == 0 { self_id } else { target }, amount, self_id);
            next!();
        }
        // Пустить луч (45): результат пишется в last_ray — data-выходы
        // (цель/дистанция/точка/нормаль) читают его до следующего пуска.
        BgNodeKind::Raycast => {
            let o = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
            let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
            let max = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
            let origin = glam::vec3(o[0], o[1], o[2]);
            let dir = glam::Vec3::from_array(d).normalize_or_zero();
            rt.last_ray = world
                .cast_ray_layered(origin, dir, max.max(0.0), self_id)
                .map(|(id, t, n)| (id, t, origin + dir * t, n));
            next!();
        }
        // Оружие (46): кулдаун → перезарядка (сам стартует на пустом
        // магазине; завершение ленивое — следующим exec) → выстрел с
        // разбросом. Без выстрела «выстрел»=false, цель 0; магазин/запас
        // честные всегда; у тега «player» они уходят в HUD.
        BgNodeKind::Weapon {
            damage,
            rpm,
            magazine,
            reserve,
            reload_time,
            spread_deg,
            tracer,
            fx,
        } => {
            let mut fired = false;
            let mut hit = None;
            let is_player = world.has_tag(self_id, crate::world::TAG_PLAYER);
            // Правки st — в узком скоупе: eval'ы выстрела требуют &mut rt
            // целиком (заём st.weapons конфликтует).
            {
                let st = rt.weapons.entry(node_id).or_insert(WeaponState {
                    in_mag: (*magazine).max(0.0),
                    reserve: (*reserve).max(0.0),
                    last_shot: f32::NEG_INFINITY,
                    reload_until: f32::NEG_INFINITY,
                });
                let busy = ctx.play_time < st.reload_until;
                let cooldown = 60.0 / (*rpm).max(1e-3);
                if !busy && ctx.play_time - st.last_shot >= cooldown {
                    // Ленивое завершение перезарядки: докидываем магазин из запаса.
                    if st.reload_until > f32::NEG_INFINITY
                        && ctx.play_time >= st.reload_until
                        && st.in_mag < *magazine
                        && st.reserve > 0.0
                    {
                        let need = (*magazine - st.in_mag).min(st.reserve);
                        st.in_mag += need;
                        st.reserve -= need;
                        st.reload_until = f32::NEG_INFINITY;
                    }
                    if st.in_mag <= 0.0 {
                        if st.reserve > 0.0 {
                            // Пустой магазин и есть чем — перезарядка сама.
                            st.reload_until = ctx.play_time + (*reload_time).max(0.0);
                        }
                    } else {
                        st.in_mag -= 1.0;
                        st.last_shot = ctx.play_time;
                        fired = true;
                    }
                }
                if fired {
                    let o = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 1);
                    let d = eval_in_vec3(plan, rt, ctx, world, self_id, other, node_id, 2);
                    let max = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 3);
                    let origin = glam::vec3(o[0], o[1], o[2]);
                    let mut dir = glam::Vec3::from_array(d);
                    if dir.length_squared() < 1e-8 {
                        dir = glam::Vec3::NEG_Z;
                    }
                    let dir = crate::world::spread_dir(
                        dir.normalize_or_zero(),
                        *spread_deg,
                        ctx.play_time,
                    );
                    hit = world
                        .cast_ray_layered(origin, dir, max.max(0.0), self_id)
                        .map(|(id, t, n)| (id, t, origin + dir * t, n));
                    if *tracer {
                        // Трейсер от «дула» (чуть правее-ниже глаза) к точке
                        // попадания; мимо — на максимальную дистанцию.
                        let right = glam::Vec3::Y.cross(dir).normalize_or_zero() * fx.muzzle_right;
                        let muzzle = origin + right - glam::Vec3::Y * fx.muzzle_down;
                        let end = hit
                            .as_ref()
                            .map_or(origin + dir * max.max(0.0), |(_, _, p, _)| *p);
                        let m = crate::world::segment_trs(muzzle, end, fx.tracer_thickness);
                        world.spawn_fx_object(&fx.tracer_name, &fx.tracer_mesh, m, fx.tracer_lifetime);
                        let flash = glam::Mat4::from_scale_rotation_translation(
                            glam::Vec3::splat(0.06),
                            glam::Quat::IDENTITY,
                            muzzle,
                        );
                        world.spawn_fx_object(&fx.flash_name, &fx.tracer_mesh, flash, fx.flash_lifetime);
                    }
                    if let Some((target, _, point, normal)) = hit {
                        world.spawn_hit_decal(point, normal);
                        world.apply_damage(target, *damage, self_id);
                    }
                }
            }
            if is_player {
                if let Some(st) = rt.weapons.get(&node_id) {
                    world.play_ammo_display = Some((st.in_mag, st.reserve));
                }
            }
            // Результат выстрела — в слот луча: data-выходы цели/точки
            // читают его; «выстрел» — собственный порт.
            rt.last_ray = hit;
            rt.weapon_fired = fired;
            next!();
        }
        // Перезарядить (46): старт перезарядки первой ноды Weapon графа.
        BgNodeKind::Reload => {
            let weapon = plan
                .graph
                .nodes
                .iter()
                .find(|n| matches!(n.kind, BgNodeKind::Weapon { .. }));
            if let Some(w) = weapon {
                let (magazine, reload_time) = match &w.kind {
                    BgNodeKind::Weapon {
                        magazine,
                        reload_time,
                        ..
                    } => (*magazine, *reload_time),
                    _ => unreachable!("фильтр выше"),
                };
                let st = rt.weapons.entry(w.id).or_insert(WeaponState {
                    in_mag: magazine.max(0.0),
                    reserve: 0.0,
                    last_shot: f32::NEG_INFINITY,
                    reload_until: f32::NEG_INFINITY,
                });
                // Повторный exec во время перезарядки её не продлевает.
                if ctx.play_time >= st.reload_until && st.in_mag < magazine && st.reserve > 0.0 {
                    st.reload_until = ctx.play_time + reload_time.max(0.0);
                }
            }
            next!();
        }
        BgNodeKind::PlaySoundLoop {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            let gain = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            let pitch = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 2);
            // Ключ источника стабилен: (сущность, нода) — повторный exec
            // обновляет громкость/питч, не плодя источников.
            let key = format!("bg:{self_id}:{node_id}");
            world.bg_play_sound_loop(
                self_id,
                &key,
                buffer,
                bus,
                gain,
                pitch,
                (*trim_start, *trim_end),
            );
            next!();
        }
        BgNodeKind::StopSound => {
            world.bg_stop_sound_loops(self_id);
            next!();
        }
        BgNodeKind::SetVolume => {
            let gain = eval_in_f32(plan, rt, ctx, world, self_id, other, node_id, 1);
            world.bg_set_sound_volume(self_id, gain);
            next!();
        }
    }
}

/// Значение data-ВЫХОДА ноды (рекурсия по data-подграфу — ацикличен,
/// проверяет compile; глубина ≤ числа нод). `world` — для read-нод;
/// чистые ноды его не трогают.
pub(crate) fn eval_out(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> Option<BgValue> {
    let n = plan.graph.nodes.iter().find(|n| n.id == node)?;
    let f32_in =
        |p: u32, rt: &mut BgRuntime| eval_in_f32(plan, rt, ctx, world, self_id, other, node, p);
    let vec3_in =
        |p: u32, rt: &mut BgRuntime| eval_in_vec3(plan, rt, ctx, world, self_id, other, node, p);
    let value = match &n.kind {
        BgNodeKind::ConstantScalar { value } => BgValue::F32(*value),
        BgNodeKind::ConstantBool { value } => BgValue::Bool(*value),
        BgNodeKind::ConstantVec3 { value } => BgValue::Vec3(*value),
        BgNodeKind::ConstantEntity { value } => BgValue::Entity(*value),
        BgNodeKind::GetVar { var } => BgValue::F32(rt.get_var(plan, var)),
        BgNodeKind::GetVarVec3 { var } => BgValue::Vec3(rt.get_var_vec3(plan, var)),
        BgNodeKind::SelfEntity => BgValue::Entity(self_id),
        BgNodeKind::OtherEntity => BgValue::Entity(if other != 0 { other } else { self_id }),
        BgNodeKind::CollisionImpulse => BgValue::F32(rt.last_impulse),
        BgNodeKind::DeltaTime => BgValue::F32(ctx.dt),
        BgNodeKind::Time => BgValue::F32(ctx.play_time),
        BgNodeKind::MoveInput => BgValue::Vec3([
            ctx.input.move_forward,
            ctx.input.move_strafe,
            ctx.input.move_up,
        ]),
        // Read-ноды (34a): мир читается в момент вычисления, только тут.
        BgNodeKind::GetPosition => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            let id = if who == 0 { self_id } else { who };
            match world.bg_self_pos(id) {
                Some(p) => BgValue::Vec3(p.to_array()),
                None => {
                    rt.warn_once("pos-read", format!("позиция: сущность {id} не найдена"));
                    BgValue::Vec3([0.0; 3])
                }
            }
        }
        BgNodeKind::IsGrounded => BgValue::Bool(rt.last_grounded),
        // Навигация (55): порт 2 «идёт» — путь в работе.
        BgNodeKind::MoveTo { .. } => BgValue::Bool(rt.paths.contains_key(&node)),
        BgNodeKind::IsAction { action } => BgValue::Bool(ctx.input.action(action)),
        BgNodeKind::ActionPressed { action } => BgValue::Bool(ctx.input.pressed(action)),
        BgNodeKind::AxisInput { axis } => BgValue::F32(ctx.input.axis(axis)),
        // Боевой слой (45): результат последнего Raycast — порт 1 цель,
        // 2 дистанция, 3 точка, 4 нормаль; мимо — нули.
        BgNodeKind::Raycast => match (rt.last_ray, port) {
            (Some((id, ..)), 1) => BgValue::Entity(id),
            (Some((_, t, _, _)), 2) => BgValue::F32(t),
            (Some((_, _, p, _)), 3) => BgValue::Vec3(p.to_array()),
            (Some((_, _, _, n)), 4) => BgValue::Vec3(n.to_array()),
            _ => match port {
                1 => BgValue::Entity(0),
                3 | 4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::F32(0.0),
            },
        },
        // Спавн света: порт 1 — id заспавненного (last_spawned; 0 — спавна
        // не было).
        BgNodeKind::SpawnLight => match port {
            1 => BgValue::Entity(rt.last_spawned),
            _ => BgValue::Entity(0),
        },
        // Оружие (46): порт 1 «выстрел», 2..5 — результат луча выстрела
        // (last_ray), 6/7 — боезапас ноды.
        BgNodeKind::Weapon {
            magazine, reserve, ..
        } => match port {
            1 => BgValue::Bool(rt.weapon_fired),
            2 => BgValue::Entity(rt.last_ray.map_or(0, |(id, _, _, _)| id)),
            3 => BgValue::F32(rt.last_ray.map_or(0.0, |(_, t, _, _)| t)),
            4 => BgValue::Vec3(rt.last_ray.map_or([0.0; 3], |(_, _, p, _)| p.to_array())),
            5 => BgValue::Vec3(rt.last_ray.map_or([0.0; 3], |(_, _, _, n)| n.to_array())),
            _ => BgValue::F32(rt.weapons.get(&node).map_or(
                if port == 6 { *magazine } else { *reserve },
                |st| {
                    if port == 6 {
                        st.in_mag
                    } else {
                        st.reserve
                    }
                },
            )),
        },
        BgNodeKind::GetHealth => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            BgValue::F32(
                world
                    .entity_health(if who == 0 { self_id } else { who })
                    .map_or(0.0, |(cur, _)| cur),
            )
        }
        BgNodeKind::HasTag { tag } => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            BgValue::Bool(world.has_tag(if who == 0 { self_id } else { who }, tag))
        }
        BgNodeKind::FindByTag { tag } => {
            BgValue::Entity(world.find_by_tag(tag).first().copied().unwrap_or(0))
        }
        BgNodeKind::CameraRay => {
            let dir = crate::world::camera_dir(world.play_cam.yaw, world.play_cam.pitch);
            BgValue::Vec3(match port {
                0 => world.play_cam.pos.to_array(),
                _ => dir.to_array(),
            })
        }
        BgNodeKind::GetCameraYaw => BgValue::F32(world.play_cam.yaw),
        BgNodeKind::GetGravityY => BgValue::F32(world.physics_gravity.y),
        BgNodeKind::LookInput => {
            let (dx, dy) = ctx.input.look;
            BgValue::F32(if port == 0 { dx } else { dy })
        }
        BgNodeKind::Add => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(a + b)
        }
        BgNodeKind::Subtract => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(a - b)
        }
        BgNodeKind::Multiply => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(a * b)
        }
        BgNodeKind::Divide => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::F32(if b == 0.0 { 0.0 } else { a / b })
        }
        BgNodeKind::Lerp => {
            let (a, b, t) = (f32_in(0, rt), f32_in(1, rt), f32_in(2, rt));
            BgValue::F32(a + (b - a) * t)
        }
        BgNodeKind::Compare { op } => {
            let (a, b) = (f32_in(0, rt), f32_in(1, rt));
            BgValue::Bool(match op {
                CompareOp::Less => a < b,
                CompareOp::Greater => a > b,
                CompareOp::Equal => a == b,
            })
        }
        BgNodeKind::Not => {
            BgValue::Bool(!eval_in_bool(plan, rt, ctx, world, self_id, other, node, 0))
        }
        BgNodeKind::And => BgValue::Bool(
            eval_in_bool(plan, rt, ctx, world, self_id, other, node, 0)
                && eval_in_bool(plan, rt, ctx, world, self_id, other, node, 1),
        ),
        BgNodeKind::MakeVec3 => BgValue::Vec3([f32_in(0, rt), f32_in(1, rt), f32_in(2, rt)]),
        BgNodeKind::BreakVec3 => {
            let [x, y, z] = vec3_in(0, rt);
            BgValue::F32(match port {
                0 => x,
                1 => y,
                _ => z,
            })
        }
        BgNodeKind::Vec3Add => {
            let (a, b) = (vec3_in(0, rt), vec3_in(1, rt));
            BgValue::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]])
        }
        BgNodeKind::Vec3Sub => {
            let (a, b) = (vec3_in(0, rt), vec3_in(1, rt));
            BgValue::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]])
        }
        BgNodeKind::Vec3Scale => {
            let (a, s) = (vec3_in(0, rt), f32_in(1, rt));
            BgValue::Vec3([a[0] * s, a[1] * s, a[2] * s])
        }
        BgNodeKind::NormalizeVec3 => {
            let v = glam::Vec3::from_array(vec3_in(0, rt));
            BgValue::Vec3(v.normalize_or_zero().to_array())
        }
        BgNodeKind::Sin => BgValue::F32(f32_in(0, rt).sin()),
        BgNodeKind::Cos => BgValue::F32(f32_in(0, rt).cos()),
        BgNodeKind::Abs => BgValue::F32(f32_in(0, rt).abs()),
        BgNodeKind::Clamp => {
            let (a, min, max) = (f32_in(0, rt), f32_in(1, rt), f32_in(2, rt));
            BgValue::F32(a.clamp(min, max))
        }
        // События/поток/действия — не data-источники (типизация это уже
        // отсекла на рёбрах; сюда попадает только битый файл мимо compile).
        _ => return None,
    };
    if ctx.trace {
        rt.trace.pin_values.insert((node, false, port as u8), value);
    }
    Some(value)
}

/// Значение data-ВХОДА: ребро → вычисление источника, иначе дефолт порта.
pub(crate) fn eval_in(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> BgValue {
    let value = plan
        .incoming_data
        .get(&(node, port))
        .and_then(|e| eval_out(plan, rt, ctx, world, self_id, other, e.from_node, e.from_port))
        .or_else(|| {
            plan.graph
                .nodes
                .iter()
                .find(|n| n.id == node)
                .and_then(|n| n.kind.inputs().get(port as usize))
                .and_then(|p| p.default)
        })
        .unwrap_or(BgValue::F32(0.0));
    if ctx.trace {
        rt.trace.pin_values.insert((node, true, port as u8), value);
    }
    value
}

pub(crate) fn eval_in_f32(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> f32 {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::F32(v) => v,
        _ => 0.0,
    }
}

pub(crate) fn eval_in_bool(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> bool {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::Bool(v) => v,
        _ => false,
    }
}

pub(crate) fn eval_in_vec3(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> [f32; 3] {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::Vec3(v) => v,
        _ => [0.0; 3],
    }
}

pub(crate) fn eval_in_entity(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    ctx: &BgCtx,
    world: &World,
    self_id: u64,
    other: u64,
    node: u64,
    port: u32,
) -> u64 {
    match eval_in(plan, rt, ctx, world, self_id, other, node, port) {
        BgValue::Entity(v) => v,
        _ => 0,
    }
}

/// Чтение .geb с диска: uid из .meta (создаёт при необходимости) + граф.
/// Общая точка для загрузчика мира и from_scene (конструктор без self).
pub fn load_asset(path: &str) -> Result<(u64, BehaviorGraph), String> {
    let resolved = crate::gltf::resolve_asset_path(path);
    let uid = crate::asset_ids::ensure_uid(&resolved, crate::asset_ids::MetaKind::BehaviorGraph)
        .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
    let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
    let graph = BehaviorGraph::from_geb_str(&text).map_err(|e| format!("{path}: {e}"))?;
    Ok((uid, graph))
}
