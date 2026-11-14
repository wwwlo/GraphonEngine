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
    /// Последний урон по своей сущности в этом кадре (боевая система на
    /// переменных): (источник, величина); data-выходы ноды OnDamageTaken.
    /// Сбрасывается в начале tick, как last_impulse.
    pub(crate) last_damage: Option<(u64, f32)>,
    /// Последнее пользовательское событие кадра для своей сущности (связь
    /// .geb): data-выходы ноды «При событии» читают слоты. Сброс в начале
    /// tick, как last_damage.
    pub(crate) last_custom: Option<BgCustomData>,
    /// Рантайм и план последнего «Вызвать граф»: data-выходы ноды (порт
    /// 2..5) читают переменные подграфа ПОСЛЕ исполнения — вызов как
    /// функция: входы → переменные, выходы ← переменные. Box: иначе
    /// BgRuntime рекурсивен по размеру. Сброс в начале tick.
    pub(crate) last_run: Option<(std::sync::Arc<BgPlan>, Box<BgRuntime>)>,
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
    rt.last_damage = None;
    rt.last_custom = None;
    rt.last_run = None;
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
    // Первый урон по своей сущности за кадр — для OnDamageTaken.
    for ev in ctx.events {
        let crate::world::GameEvent::Damage { target, killer, amount } = *ev else {
            continue;
        };
        if target == self_id {
            rt.last_damage = Some((killer, amount));
            break;
        }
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
            BgNodeKind::OnDamageTaken if rt.last_damage.is_some() => {
                activations.push((n.id, 0))
            }
            // Пользовательское событие (связь .geb): имя (пусто — любое) +
            // адресат (0 — всем). Данные кадра — в rt.last_custom: с одним
            // слотом на рантайм, как last_ray (две ноды «При событии» в
            // графе делят слот — активация своя, данные последней).
            BgNodeKind::OnEvent { event } => {
                for ev in ctx.events {
                    let crate::world::GameEvent::Custom {
                        name,
                        sender,
                        target,
                        f32,
                        flag,
                        vec3,
                        entity,
                    } = ev
                    else {
                        continue;
                    };
                    if !event.is_empty() && event != name {
                        continue;
                    }
                    if *target != 0 && *target != self_id {
                        continue;
                    }
                    rt.last_custom = Some(BgCustomData {
                        sender: *sender,
                        f32: *f32,
                        flag: *flag,
                        vec3: *vec3,
                        entity: *entity,
                    });
                    activations.push((n.id, 0));
                    break;
                }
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
            // Машина (.geam), Этап B: запись доиграла — пустой entry =
            // любая запись.
            BgNodeKind::OnMachineEvent { entry }
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::MachineFinished { entity, entry: finished }
                        if *entity == self_id && (entry.is_empty() || finished == entry)
                    )
                }) =>
            {
                activations.push((n.id, 0))
            }
            // Этап E: событие клипа записи — фильтры по записи и событию
            // (пусто — любые).
            BgNodeKind::OnMachineAnimEvent { entry, event }
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::MachineAnimEvent {
                            entity,
                            entry: rec,
                            event: name,
                        } if *entity == self_id
                            && (entry.is_empty() || rec == entry)
                            && (event.is_empty() || name == event)
                    )
                }) =>
            {
                activations.push((n.id, 0))
            }
            // Этап E: маркер записи — фильтры по записи и маркеру (пусто —
            // любые).
            BgNodeKind::OnMachineMarker { entry, marker }
                if ctx.events.iter().any(|ev| {
                    matches!(
                        ev,
                        crate::world::GameEvent::MachineMarker {
                            entity,
                            entry: rec,
                            marker: name,
                        } if *entity == self_id
                            && (entry.is_empty() || rec == entry)
                            && (marker.is_empty() || name == marker)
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
/// Рукава сгруппированы по доменам в [`exec_nodes`] (этап R12:
/// механический вынос без изменения логики).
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
    let mut cx = exec_nodes::ExecCx {
        world,
        self_id,
        plan,
        rt,
        ctx,
        other,
    };
    match &node.kind {
        // События и data-ноды exec-целями не бывают (типизация портов).
        BgNodeKind::OnStart
        | BgNodeKind::OnUpdate
        | BgNodeKind::OnKey { .. }
        | BgNodeKind::OnCollision
        | BgNodeKind::OnDeath
        | BgNodeKind::OnDamageTaken
        | BgNodeKind::OnEvent { .. }
        | BgNodeKind::OnAnimEvent { .. }
        | BgNodeKind::OnMachineEvent { .. }
        | BgNodeKind::OnMachineAnimEvent { .. }
        | BgNodeKind::OnMachineMarker { .. }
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
        | BgNodeKind::GetHealth { .. }
        | BgNodeKind::GetMachineParam { .. }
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
        BgNodeKind::Branch | BgNodeKind::Sequence | BgNodeKind::Delay { .. } => {
            exec_nodes::exec_flow(&mut cx, node)
        }
        BgNodeKind::Translate
        | BgNodeKind::Rotate
        | BgNodeKind::SetEnabled
        | BgNodeKind::SetPosition
        | BgNodeKind::CameraLookAt
        | BgNodeKind::MoveCharacter => exec_nodes::exec_transform(&mut cx, node),
        BgNodeKind::SpawnObject { .. } | BgNodeKind::SpawnLight => {
            exec_nodes::exec_spawn(&mut cx, node)
        }
        BgNodeKind::Chase { .. } => exec_nodes::exec_chase(&mut cx, node),
        BgNodeKind::MoveTo { .. } => exec_nodes::exec_move_to(&mut cx, node),
        BgNodeKind::Ragdoll { .. } => exec_nodes::exec_ragdoll(&mut cx, node),
        BgNodeKind::Destroy
        | BgNodeKind::SetVar { .. }
        | BgNodeKind::SetVarVec3 { .. }
        | BgNodeKind::Log { .. } => exec_nodes::exec_vars(&mut cx, node),
        BgNodeKind::AddTag { .. } | BgNodeKind::RemoveTag { .. } => {
            exec_nodes::exec_tag(&mut cx, node)
        }
        BgNodeKind::PlayAnim { .. }
        | BgNodeKind::StopAnim { .. }
        | BgNodeKind::PlayMachineAnim { .. }
        | BgNodeKind::StopMachineAnim { .. }
        | BgNodeKind::SetMachine { .. }
        | BgNodeKind::SetMachineFade { .. }
        | BgNodeKind::SetMachineParamF32 { .. }
        | BgNodeKind::SetMachineParamBool { .. }
        | BgNodeKind::PlayNla { .. }
        | BgNodeKind::StopNla
        | BgNodeKind::PlaySection
        | BgNodeKind::JumpSection
        | BgNodeKind::PlayBlendSpace
        | BgNodeKind::StopBlendSpace
        | BgNodeKind::SetAnimParam
        | BgNodeKind::SetLayerWeight
        | BgNodeKind::SetRootMotion => exec_nodes::exec_anim(&mut cx, node),
        BgNodeKind::SetAimTarget
        | BgNodeKind::SetLookTarget
        | BgNodeKind::SetIkTarget
        | BgNodeKind::SetNlaIkTarget { .. } => exec_nodes::exec_targets(&mut cx, node),
        BgNodeKind::PlaySound { .. }
        | BgNodeKind::PlaySoundLoop { .. }
        | BgNodeKind::StopSound
        | BgNodeKind::SetVolume => exec_nodes::exec_audio(&mut cx, node),
        BgNodeKind::SendEvent { .. } => exec_nodes::exec_events(&mut cx, node),
        BgNodeKind::RunGraph { .. } => exec_nodes::exec_run_graph(&mut cx, node),
        BgNodeKind::Damage { .. }
        | BgNodeKind::Heal { .. }
        | BgNodeKind::SetHealth { .. }
        | BgNodeKind::Raycast => exec_nodes::exec_combat(&mut cx, node),
        BgNodeKind::Weapon { .. } => exec_nodes::exec_weapon(&mut cx, node),
        BgNodeKind::Reload => exec_nodes::exec_reload(&mut cx, node),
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
        BgNodeKind::GetHealth { var } => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            // Своя сущность — из собственного рантайма (warn, если
            // переменной нет); чужая — через мир (тихий None → 0).
            let v = if who == 0 {
                rt.get_var(plan, var)
            } else {
                world.bg_var_f32(who, var).unwrap_or(0.0)
            };
            BgValue::F32(v)
        }
        BgNodeKind::OnDamageTaken => {
            let (killer, amount) = rt.last_damage.unwrap_or((0, 0.0));
            match port {
                1 => BgValue::Entity(killer),
                _ => BgValue::F32(amount),
            }
        }
        BgNodeKind::OnEvent { .. } => {
            let d = rt.last_custom.unwrap_or_default();
            match port {
                1 => BgValue::Entity(d.sender),
                2 => BgValue::F32(d.f32),
                3 => BgValue::Bool(d.flag),
                4 => BgValue::Vec3(d.vec3),
                _ => BgValue::Entity(d.entity),
            }
        }
        // Вызов подграфа — функция: выходы читают переменные вызванного
        // графа после исполнения (имена — те же, что для входов).
        BgNodeKind::RunGraph {
            f32_var,
            bool_var,
            vec3_var,
            entity_var,
            ..
        } => {
            let run = rt.last_run.as_ref();
            let read = |name: &str, default: BgValue| {
                let Some((plan, callee_rt)) = run else {
                    return default;
                };
                let Some(i) = BgRuntime::var_index(plan, name) else {
                    return default;
                };
                callee_rt.vars.get(i).copied().unwrap_or(default)
            };
            match port {
                2 => {
                    if f32_var.is_empty() {
                        BgValue::F32(0.0)
                    } else {
                        read(f32_var, BgValue::F32(0.0))
                    }
                }
                3 => {
                    if bool_var.is_empty() {
                        BgValue::Bool(false)
                    } else {
                        read(bool_var, BgValue::Bool(false))
                    }
                }
                4 => {
                    if vec3_var.is_empty() {
                        BgValue::Vec3([0.0; 3])
                    } else {
                        read(vec3_var, BgValue::Vec3([0.0; 3]))
                    }
                }
                _ => {
                    if entity_var.is_empty() {
                        BgValue::Entity(0)
                    } else {
                        read(entity_var, BgValue::Entity(0))
                    }
                }
            }
        }
        BgNodeKind::GetMachineParam { param } => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            BgValue::F32(
                world.bg_machine_param_f32(if who == 0 { self_id } else { who }, param)
                    .unwrap_or(0.0),
            )
        }
        BgNodeKind::HasTag {
            tag,
            include_children,
        } => {
            let who = eval_in_entity(plan, rt, ctx, world, self_id, other, node, 0);
            BgValue::Bool(world.has_tag(
                if who == 0 { self_id } else { who },
                tag,
                *include_children,
            ))
        }
        BgNodeKind::FindByTag {
            tag,
            include_children,
        } => BgValue::Entity(
            world
                .find_by_tag(tag, *include_children)
                .first()
                .copied()
                .unwrap_or(0),
        ),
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
