//! Домен навигации поверх [`graphon_behavior::host::BgHost`]: MoveTo по
//! навмешу (путь строит хост, шаг — капсульный контроллер, состояние пути
//! — в `BgRuntime::local` ноды). Ядро знает только форму (BgHost).

use glam::Vec3;
use graphon_behavior::cx::{EvalCx, ExecCx};
use graphon_behavior::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgType, BgValue,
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
    /// Полный путь (цель достижима); false — частичный до ближайшей точки.
    pub complete: bool,
    /// Позиция последней проверки прогресса (watchdog stuck).
    pub last_pos: Option<Vec3>,
    /// Секунды без прогресса к текущей точке.
    pub stuck: f32,
    /// Неудачные попытки после застревания (сброс при прогрессе).
    pub tries: u8,
    /// Watchdog просит перестроить путь (не сбрасывая `tries`).
    pub needs_replan: bool,
    /// Игровое время последнего построения пути (min replan interval при
    /// непрерывно движущейся цели). Не сохраняется.
    pub last_plan: f32,
    /// Off-mesh переходы по индексам waypoints.
    pub traversals: Vec<graphon_behavior::BgOffMeshTraversal>,
    /// Активный баллистический переход; обычный шаг до его завершения стоит.
    pub jump: Option<NavJumpState>,
}

#[derive(Clone, Debug)]
pub struct NavJumpState {
    pub start: Vec3,
    pub end: Vec3,
    pub velocity: Vec3,
    pub elapsed: f32,
    pub duration: f32,
    pub timeout: f32,
}

impl NavJumpState {
    pub(crate) fn new(jump: graphon_behavior::BgOffMeshTraversal, speed: f32) -> Self {
        let delta = jump.end - jump.start;
        let horizontal = Vec3::new(delta.x, 0.0, delta.z).length();
        let duration = (horizontal / speed.max(0.1)).max(0.35);
        let gravity = 9.81;
        let mut velocity = delta / duration;
        velocity.y = (delta.y + 0.5 * gravity * duration * duration) / duration;
        Self {
            start: jump.start,
            end: jump.end,
            velocity,
            elapsed: 0.0,
            duration,
            timeout: duration + 1.0,
        }
    }
}

impl MoveToPathState {
    /// Новый путь с чистым watchdog-состоянием.
    pub(crate) fn new(target: Vec3, waypoints: Vec<Vec3>, complete: bool) -> Self {
        // points[0] — позиция в момент запроса. Пока ответ ждал очередь,
        // агент уже мог уйти: возврат к ней даёт видимый рывок назад.
        let idx = usize::from(waypoints.len() > 1);
        Self {
            target,
            waypoints,
            idx,
            complete,
            last_pos: None,
            stuck: 0.0,
            tries: 0,
            needs_replan: false,
            last_plan: 0.0,
            traversals: Vec::new(),
            jump: None,
        }
    }

    pub(crate) fn with_traversals(
        target: Vec3,
        waypoints: Vec<Vec3>,
        complete: bool,
        traversals: Vec<graphon_behavior::BgOffMeshTraversal>,
    ) -> Self {
        let mut state = Self::new(target, waypoints, complete);
        state.traversals = traversals;
        // Off-mesh переход от первой точки нельзя пропустить: он является
        // следующим действием пути, а не устаревшей стартовой позицией.
        if state.traversals.iter().any(|jump| jump.waypoint == 0) {
            state.idx = 0;
        }
        state
    }
}

/// serde-дефолт `complete` для старых сейвов (путь тогда был полным).
fn def_true() -> bool {
    true
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct NavTraversalSave {
    waypoint: usize,
    start: [f32; 3],
    end: [f32; 3],
    cost: f32,
}

impl NavTraversalSave {
    fn of(jump: &graphon_behavior::BgOffMeshTraversal) -> Self {
        Self {
            waypoint: jump.waypoint,
            start: jump.start.to_array(),
            end: jump.end.to_array(),
            cost: jump.cost,
        }
    }
    fn into_jump(self) -> graphon_behavior::BgOffMeshTraversal {
        graphon_behavior::BgOffMeshTraversal {
            waypoint: self.waypoint,
            start: Vec3::from_array(self.start),
            end: Vec3::from_array(self.end),
            cost: self.cost,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct NavJumpSave {
    start: [f32; 3],
    end: [f32; 3],
    velocity: [f32; 3],
    elapsed: f32,
    duration: f32,
    timeout: f32,
}

impl NavJumpSave {
    fn of(jump: &NavJumpState) -> Self {
        Self {
            start: jump.start.to_array(),
            end: jump.end.to_array(),
            velocity: jump.velocity.to_array(),
            elapsed: jump.elapsed,
            duration: jump.duration,
            timeout: jump.timeout,
        }
    }
    fn into_state(self) -> NavJumpState {
        NavJumpState {
            start: Vec3::from_array(self.start),
            end: Vec3::from_array(self.end),
            velocity: Vec3::from_array(self.velocity),
            elapsed: self.elapsed,
            duration: self.duration,
            timeout: self.timeout,
        }
    }
}

/// DTO [`MoveToPathState`] для сейвов (Э2): Vec3 → массивы. Путь не
/// перестраивается после загрузки (точки сохранены; реплан случится при
/// сдвиге цели, как обычно). Общий с Chase.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct MoveToPathSave {
    pub(crate) target: [f32; 3],
    pub(crate) waypoints: Vec<[f32; 3]>,
    pub(crate) idx: usize,
    /// Старый сейв без поля — путь считался полным.
    #[serde(default = "def_true")]
    pub(crate) complete: bool,
    #[serde(default)]
    traversals: Vec<NavTraversalSave>,
    #[serde(default)]
    jump: Option<NavJumpSave>,
}

impl MoveToPathSave {
    pub(crate) fn of(st: &MoveToPathState) -> Self {
        Self {
            target: st.target.to_array(),
            waypoints: st.waypoints.iter().map(|w| w.to_array()).collect(),
            idx: st.idx,
            complete: st.complete,
            traversals: st.traversals.iter().map(NavTraversalSave::of).collect(),
            jump: st.jump.as_ref().map(NavJumpSave::of),
        }
    }
    /// Состояние из сейва; None — путь битый (пустой/idx вне диапазона):
    /// загрузчик сейвов терпимый, Play не должен падать на индексации.
    pub(crate) fn into_state(self) -> Option<MoveToPathState> {
        if self.waypoints.is_empty()
            || self.idx >= self.waypoints.len()
            || self
                .traversals
                .iter()
                .any(|jump| jump.waypoint >= self.waypoints.len())
        {
            return None;
        }
        Some(MoveToPathState {
            target: Vec3::from_array(self.target),
            waypoints: self.waypoints.into_iter().map(Vec3::from_array).collect(),
            idx: self.idx,
            complete: self.complete,
            last_pos: None,
            stuck: 0.0,
            tries: 0,
            needs_replan: false,
            last_plan: 0.0,
            traversals: self
                .traversals
                .into_iter()
                .map(NavTraversalSave::into_jump)
                .collect(),
            jump: self.jump.map(NavJumpSave::into_state),
        })
    }
}

/// Результат одного тика пути: шаг (None — смена точки/прибытие) и
/// признак прибытия в последнюю точку.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PathStep {
    pub step: Option<Vec3>,
    pub arrived: bool,
    pub jump: Option<graphon_behavior::BgOffMeshTraversal>,
}

/// Радиус локального расталкивания агентов (м).
const AVOID_RADIUS: f32 = 1.2;
/// Вертикальный разброс соседей для расталкивания (м): агенты на разных
/// этажах не толкают друг друга.
const AVOID_DY: f32 = 2.0;
/// Порог «шаг не сдвинул» для watchdog (м).
pub(crate) const STUCK_EPS: f32 = 0.01;
/// Секунды без прогресса до реплана/неудачи.
pub(crate) const STUCK_SEC: f32 = 1.0;
/// Неудачных попыток до честного «не удалось».
pub(crate) const STUCK_TRIES: u8 = 3;
/// Пауза после честного «не удалось»/конца частичного пути: повторный пуск
/// графа в том же кадре не должен строить A* каждый тик.
pub(crate) const MOVE_TO_RETRY: f32 = 0.5;
/// Минимальный интервал между репланами по сдвигу цели (сглаживает
/// непрерывно движущуюся цель). Watchdog-реплан его не ждёт.
pub(crate) const MOVE_TO_REPLAN: f32 = 0.1;

/// Пауза после «не удалось»: привязана к точке, на которую выдана —
/// новая цель отменяет чужой кулдаун.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MoveToRetry {
    pub target: Vec3,
    pub retry_at: f32,
}

/// Потолок одного сегмента хода капсулы в радиусах: контроллер мира
/// дробит вызов на ограниченное число подшагов, поэтому большой LOD-dt
/// режем сами, сохраняя суммарную дистанцию и скорость.
const MOVE_SEG_RADII: f32 = 8.0;

/// Ход капсулы безопасными сегментами (см. [`MOVE_SEG_RADII`]): сумма
/// сегментов равна `step`, сумма dt — `dt`.
pub(crate) fn move_character_segmented(
    host: &mut dyn graphon_behavior::BgHost,
    id: u64,
    step: Vec3,
    radius: f32,
    half_height: f32,
    dt: f32,
) {
    let radius = radius.max(1e-3);
    let half_height = half_height.max(1e-3);
    let seg_max = (radius * MOVE_SEG_RADII).max(0.05);
    let n = ((step.length() / seg_max).ceil() as usize).max(1);
    let seg = step / n as f32;
    let seg_dt = dt / n as f32;
    for _ in 0..n {
        host.move_character(id, seg, radius, half_height, seg_dt);
    }
}

/// Шаг с расталкиванием от соседей с тегом `avoid_tag` (пусто — выкл):
/// falloff до [`AVOID_RADIUS`], только соседи не за спиной; итоговый шаг
/// не быстрее `speed * dt` (расталкивание не ускоряет агента).
pub(crate) fn separate_step(
    host: &mut dyn graphon_behavior::BgHost,
    self_id: u64,
    pos: Vec3,
    step: Vec3,
    avoid_tag: &str,
    speed: f32,
    dt: f32,
) -> Vec3 {
    if avoid_tag.is_empty() || step.length_squared() < 1e-12 || speed <= 0.0 || dt <= 0.0 {
        return step;
    }
    let dir = step.normalize();
    let mut push = Vec3::ZERO;
    for id in host.nearby_entities(pos, AVOID_RADIUS, avoid_tag, false) {
        if id == self_id {
            continue;
        }
        let Some(p) = host.entity_position(id) else {
            continue;
        };
        if (p.y - pos.y).abs() > AVOID_DY {
            continue;
        }
        let away = Vec3::new(pos.x - p.x, 0.0, pos.z - p.z);
        let dist = away.length();
        if dist >= AVOID_RADIUS {
            continue;
        }
        // Совпавшие позиции: перпендикуляр к шагу, знак — по id
        // (детерминированно; push не остаётся нулевым, а «за спиной» не
        // отменяет расталкивание).
        let (away, coincident) = if dist <= 1e-4 {
            let perp = Vec3::new(-dir.z, 0.0, dir.x);
            let sign = if self_id < id { 1.0 } else { -1.0 };
            (perp * sign, true)
        } else {
            (away / dist, false)
        };
        // Сосед за спиной (угол > ~107° от шага) не толкает.
        if !coincident && dir.dot(-away) < -0.3 {
            continue;
        }
        // Лобовое сближение: добавляем боковой манёвр вправо, чтобы
        // встречные агенты не гасили шаг друг другом до watchdog.
        if !coincident && dir.dot(-away) > 0.7 && dist < AVOID_RADIUS * 0.8 {
            let right = Vec3::new(dir.z, 0.0, -dir.x);
            push += right * ((1.0 - dist / AVOID_RADIUS) * speed * dt * 0.75);
        }
        push += away * ((1.0 - dist / AVOID_RADIUS) * speed * dt);
    }
    let max = speed * dt;
    let mut out = step + push;
    if out.length_squared() > max * max {
        out = out.normalize() * max;
    }
    out
}

/// Расталкивание + проверка фактического шага лучом. Динамический блокер
/// сначала обходится боковым манёвром; если оба направления заняты — стоп.
pub(crate) fn separate_step_ex(
    host: &mut dyn graphon_behavior::BgHost,
    self_id: u64,
    pos: Vec3,
    step: Vec3,
    avoid_tag: &str,
    radius: f32,
    half_height: f32,
    speed: f32,
    dt: f32,
) -> Vec3 {
    if avoid_tag.is_empty() {
        return step;
    }
    let step = separate_step(host, self_id, pos, step, avoid_tag, speed, dt);
    if step.length_squared() < 1e-12 {
        return step;
    }
    let dir = step.normalize();
    let eye = pos + Vec3::Y * half_height.max(0.1);
    let max_dist = step.length() + radius.max(0.05);
    let blocked = host
        .cast_ray(eye, dir, max_dist, self_id)
        .is_some_and(|hit| hit.dist < max_dist && host.has_tag(hit.target, avoid_tag, false));
    if !blocked {
        return step;
    }
    let right = Vec3::new(dir.z, 0.0, -dir.x);
    for candidate_dir in [right, -right] {
        if host
            .cast_ray(eye, candidate_dir, max_dist, self_id)
            .is_none_or(|hit| hit.dist >= max_dist)
        {
            return candidate_dir * step.length();
        }
    }
    Vec3::ZERO
}

impl MoveToPathState {
    /// Один тик пути: все уже достигнутые точки пропускаются в этом же
    /// тике (без траты тика на смену idx), шаг — сразу к первой
    /// недостигнутой; на последней — прибытие (step=None).
    pub(crate) fn step(&mut self, pos: Vec3, arrive: f32, speed: f32, dt: f32) -> PathStep {
        // Битый сейв/пустое состояние: считаем прибытием, а не паникуем.
        if self.waypoints.is_empty() || self.idx >= self.waypoints.len() {
            return PathStep {
                step: None,
                arrived: true,
                jump: None,
            };
        }
        let arrive = arrive.max(0.05);
        loop {
            let wp = self.waypoints[self.idx];
            let dx = wp.x - pos.x;
            let dz = wp.z - pos.z;
            let d = (dx * dx + dz * dz).sqrt();
            if d <= arrive {
                if let Some(jump) = self
                    .traversals
                    .iter()
                    .find(|jump| jump.waypoint == self.idx)
                    .copied()
                {
                    return PathStep {
                        step: None,
                        arrived: false,
                        jump: Some(jump),
                    };
                }
                if self.idx + 1 == self.waypoints.len() {
                    return PathStep {
                        step: None,
                        arrived: true,
                        jump: None,
                    };
                }
                // Точка уже достигнута — следующая проверяется в этом же
                // тике: смена waypoint не стоит кадра.
                self.idx += 1;
                continue;
            }
            if d > 1e-6 {
                // Горизонтальный шаг; вертикаль — за контроллером
                // (гравитация/склоны/ступеньки в move_character хоста).
                // Не больше остатка до точки: при LOD-dt шаг не проскакивает
                // waypoint и не начинает орбиту вокруг него.
                let dist = (speed * dt).max(0.0).min(d);
                let step = glam::vec3(dx / d, 0.0, dz / d) * dist;
                return PathStep {
                    step: Some(step),
                    arrived: false,
                    jump: None,
                };
            }
            return PathStep {
                step: None,
                arrived: false,
                jump: None,
            };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JumpOutcome {
    Ongoing,
    Completed,
    Failed,
}

/// Баллистический ход off-mesh перехода. Завершение — близко к цели и
/// grounded либо наступила расчётная точка приземления; столкновение/падение
/// за пределы таймаута даёт честный реплан вместо телепорта.
pub(crate) fn advance_offmesh_jump(
    host: &mut dyn graphon_behavior::BgHost,
    id: u64,
    state: &mut MoveToPathState,
    arrive: f32,
    radius: f32,
    half_height: f32,
    dt: f32,
) -> JumpOutcome {
    // LOD передаёт накопленный dt. Интегрируем короткими подшагами, иначе
    // одна большая гравитационная поправка уводит капсулу под уровень.
    let mut remaining = dt.max(0.0);
    while remaining > 0.0 {
        let sub_dt = remaining.min(1.0 / 60.0);
        let Some(jump) = state.jump.as_mut() else {
            return JumpOutcome::Completed;
        };
        jump.velocity.y -= 9.81 * sub_dt;
        let delta = jump.velocity * sub_dt;
        move_character_segmented(host, id, delta, radius, half_height, sub_dt);
        jump.elapsed += sub_dt;
        let pos = host.entity_position(id).unwrap_or(jump.start);
        let end = jump.end;
        let close_xz =
            (pos.x - end.x).powi(2) + (pos.z - end.z).powi(2) <= arrive.max(0.05).powi(2);
        let close_y = (pos.y - end.y).abs() <= arrive.max(0.5);
        let grounded = host.character_grounded(id).unwrap_or(false);
        if close_xz && close_y && (grounded || jump.elapsed + 1e-4 >= jump.duration) {
            state.idx += 1;
            state.jump = None;
            state.last_pos = Some(pos);
            state.stuck = 0.0;
            return JumpOutcome::Completed;
        }
        if jump.elapsed >= jump.timeout || pos.y < jump.start.y - 5.0 {
            state.jump = None;
            state.needs_replan = true;
            state.tries = state.tries.saturating_add(1);
            state.last_pos = Some(pos);
            state.stuck = 0.0;
            return JumpOutcome::Failed;
        }
        remaining -= sub_dt;
    }
    JumpOutcome::Ongoing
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
            BgParamSpec::with_options(
                "avoid_tag",
                BgParamType::Str,
                BgParamDefault::Str(""),
                BgParamOptions::SRC_TAGS,
            )
            .with_label("обходить")
            .with_hint("тег соседей для расталкивания; пусто — выкл"),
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
        serde_yaml_ng::to_value(MoveToPathSave::of(st)).ok()
    }
    fn load_local(
        &self,
        _node: &BgNode,
        value: serde_yaml_ng::Value,
        _reg: &graphon_behavior::BgNodeRegistry,
        _host: &mut dyn graphon_behavior::BgHost,
    ) -> Option<Box<dyn Any + Send>> {
        let s: MoveToPathSave = serde_yaml_ng::from_value(value).ok()?;
        Some(Box::new(s.into_state()?))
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
        let avoid_tag = node.param_str_or("avoid_tag", "");
        let dt = cx.frame.dt;
        let now = cx.frame.play_time;
        // Пауза после «не удалось»: граф, пускающий ноду каждый тик, не
        // должен строить A* на недостижимую точку каждый кадр. Пауза
        // привязана к цели: новая точка её отменяет.
        if let Some(r) = cx.rt.local_ref::<MoveToRetry>(node.id).copied() {
            if (r.target - target).length_squared() <= 0.04 && now < r.retry_at {
                return;
            }
            cx.rt.local_remove(node.id);
        }
        let pos = cx
            .host
            .entity_position(cx.self_id)
            .unwrap_or(glam::Vec3::ZERO);
        if cx.host.nav_capsule_supported(radius, half_height) == Some(false) {
            log::warn!("move-to: капсула R={radius:.3}/H={half_height:.3} больше допуска навмеша");
            cx.rt.local_set(
                node.id,
                MoveToRetry {
                    target,
                    retry_at: now + MOVE_TO_RETRY,
                },
            );
            cx.walk_to(1);
            return;
        }
        let stale = match cx.rt.local_ref::<MoveToPathState>(node.id) {
            None => true,
            Some(st) => {
                st.needs_replan
                    || ((st.target - target).length_squared() > 0.04
                        && now - st.last_plan >= MOVE_TO_REPLAN)
            }
        };
        let mut target_pending = false;
        if stale {
            match cx.host.nav_path_request_detailed(
                cx.self_id,
                cx.frame.root_plan_uid,
                node.id as u32,
                pos,
                target,
            ) {
                crate::behavior_graph::BgDetailedNavPathResult::Pending => {
                    // Бюджет путей: прежняя ломаная продолжает шагать, но её
                    // старый конец не означает прибытие к уже сдвинутой цели.
                    target_pending = cx
                        .rt
                        .local_ref::<MoveToPathState>(node.id)
                        .is_some_and(|st| (st.target - target).length_squared() > 0.04);
                }
                crate::behavior_graph::BgDetailedNavPathResult::Ready(Some(path))
                    if !path.points.is_empty() =>
                {
                    let path_target = path.requested_to;
                    // Даже Ready мог прийти к прошлой позиции цели. Такой
                    // конец не является прибытием к актуальной цели.
                    target_pending |= (path_target - target).length_squared() > 0.04;
                    // Реплан watchdog'а не сбрасывает счётчик неудач: иначе
                    // застрявший агент перестраивал бы путь вечно.
                    let tries = cx
                        .rt
                        .local_ref::<MoveToPathState>(node.id)
                        .map_or(0, |s| s.tries);
                    let mut st = MoveToPathState::with_traversals(
                        path_target,
                        path.points,
                        path.complete,
                        path.traversals,
                    );
                    st.tries = tries;
                    st.last_pos = Some(pos);
                    st.last_plan = now;
                    cx.rt.local_set(node.id, st);
                }
                crate::behavior_graph::BgDetailedNavPathResult::Ready(_) => {
                    cx.rt.local_set(
                        node.id,
                        MoveToRetry {
                            target,
                            retry_at: now + MOVE_TO_RETRY,
                        },
                    );
                    cx.walk_to(1);
                    return;
                }
            }
        }
        let mut arrived = false;
        let mut complete = true;
        let mut give_up = false;
        if let Some(st) = cx.rt.local_mut::<MoveToPathState>(node.id) {
            complete = st.complete;
            if st.jump.is_some() {
                if advance_offmesh_jump(cx.host, cx.self_id, st, arrive, radius, half_height, dt)
                    == JumpOutcome::Failed
                {
                    give_up = true;
                }
            } else {
                let ps = st.step(pos, arrive, speed, dt);
                arrived = ps.arrived;
                if let Some(jump) = ps.jump {
                    st.jump = Some(NavJumpState::new(jump, speed));
                }
                // Фактическая позиция после хода: watchdog должен видеть
                // прогресс этого тика, а не отставать на кадр (важно при
                // накопленном dt LOD-тика >= 0.5).
                let mut post = pos;
                if let Some(step) = ps.step {
                    let step = separate_step_ex(
                        cx.host,
                        cx.self_id,
                        pos,
                        step,
                        avoid_tag,
                        radius,
                        half_height,
                        speed,
                        dt,
                    );
                    move_character_segmented(cx.host, cx.self_id, step, radius, half_height, dt);
                    post = cx.host.entity_position(cx.self_id).unwrap_or(pos);
                }
                // Watchdog: нет сдвига по XZ — копим stuck, реплан/неудача.
                if !arrived && st.jump.is_none() {
                    let moved = st.last_pos.is_none_or(|p| {
                        (post.x - p.x).powi(2) + (post.z - p.z).powi(2) > STUCK_EPS * STUCK_EPS
                    });
                    if moved {
                        st.last_pos = Some(post);
                        st.stuck = 0.0;
                        st.tries = 0;
                    } else {
                        st.stuck += dt;
                        if st.stuck >= STUCK_SEC {
                            st.stuck = 0.0;
                            st.tries += 1;
                            if st.tries >= STUCK_TRIES {
                                give_up = true;
                            } else {
                                st.needs_replan = true;
                            }
                        }
                    }
                }
            }
        }
        // Проверка актуальна на каждом тике, а не только при приёме Ready:
        // иначе следующий тик засчитает старый конец как прибытие.
        target_pending |= cx
            .rt
            .local_ref::<MoveToPathState>(node.id)
            .is_some_and(|st| (st.target - target).length_squared() > 0.04);
        if arrived && !target_pending {
            if complete {
                cx.rt.local_remove(node.id);
            } else {
                // Частичный путь — честное «не удалось» с паузой ретрая.
                cx.rt.local_set(
                    node.id,
                    MoveToRetry {
                        target,
                        retry_at: now + MOVE_TO_RETRY,
                    },
                );
            }
            cx.walk_to(if complete { 0 } else { 1 });
            return;
        }
        if give_up {
            cx.rt.local_set(
                node.id,
                MoveToRetry {
                    target,
                    retry_at: now + MOVE_TO_RETRY,
                },
            );
            cx.walk_to(1);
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

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_behavior::testutil::FakeHost;

    fn two_agents(neighbor: Vec3) -> FakeHost {
        let mut host = FakeHost::default();
        host.positions.insert(7, Vec3::ZERO);
        host.positions.insert(9, neighbor);
        host.tags.insert(9, vec!["enemy".into()]);
        host
    }

    #[test]
    fn separation_pushes_from_side_neighbor() {
        let mut host = two_agents(glam::vec3(0.5, 0.0, 0.0));
        let step = glam::vec3(0.0, 0.0, -0.03);
        let out = separate_step(&mut host, 7, Vec3::ZERO, step, "enemy", 2.0, 1.0 / 60.0);
        assert!(out.x < -1e-4, "отталкивание от соседа справа: {out:?}");
        assert!(out.length() <= 2.0 / 60.0 + 1e-5, "не быстрее speed*dt");
    }

    #[test]
    fn separation_skips_behind_neighbor_and_empty_tag() {
        // Сосед за спиной (шаг −Z, сосед +Z) не толкает.
        let mut host = two_agents(glam::vec3(0.0, 0.0, 0.5));
        let step = glam::vec3(0.0, 0.0, -0.03);
        assert_eq!(
            separate_step(&mut host, 7, Vec3::ZERO, step, "enemy", 2.0, 1.0 / 60.0),
            step,
            "сосед сзади не толкает"
        );
        // Пустой тег — расталкивание выключено.
        let mut host = two_agents(glam::vec3(0.5, 0.0, 0.0));
        assert_eq!(
            separate_step(&mut host, 7, Vec3::ZERO, step, "", 2.0, 1.0 / 60.0),
            step,
            "пустой тег — выкл"
        );
    }

    #[test]
    fn separation_ignores_neighbor_on_other_floor() {
        // Сосед над головой (|dy| > AVOID_DY) не толкает.
        let mut host = two_agents(glam::vec3(0.5, 5.0, 0.0));
        let step = glam::vec3(0.0, 0.0, -0.03);
        assert_eq!(
            separate_step(&mut host, 7, Vec3::ZERO, step, "enemy", 2.0, 1.0 / 60.0),
            step,
            "другой этаж не толкает"
        );
    }

    #[test]
    fn separation_coincident_positions_push_deterministically() {
        // Обе сущности в одной точке: направление задаёт id, без NaN.
        let mut host = two_agents(Vec3::ZERO);
        let step = glam::vec3(0.0, 0.0, -0.03);
        let a = separate_step(&mut host, 7, Vec3::ZERO, step, "enemy", 2.0, 1.0 / 60.0);
        let b = separate_step(&mut host, 7, Vec3::ZERO, step, "enemy", 2.0, 1.0 / 60.0);
        assert!(a.length() > 1e-4, "совпадение позиций даёт толчок: {a:?}");
        assert!(a.is_finite(), "без NaN");
        assert_eq!(a, b, "направление детерминировано");
    }

    #[test]
    fn segmented_move_splits_large_step_and_keeps_distance() {
        // LOD-dt 10 c при 2 м/с = 20 м: один вызов капсулы не должен
        // получать весь ход — режем на сегменты <= 8*radius, сумма та же.
        let mut host = FakeHost::default();
        host.positions.insert(7, Vec3::ZERO);
        let step = glam::vec3(0.0, 0.0, 20.0);
        move_character_segmented(&mut host, 7, step, 0.4, 0.5, 10.0);
        let moved = host.positions[&7];
        assert!(
            (moved.z - step.z).abs() < 1e-4 && moved.x.abs() < 1e-6,
            "суммарный ход сохранён: {moved:?}"
        );
        let calls = host
            .journal
            .iter()
            .filter(|j| j.starts_with("шаг:"))
            .count();
        assert_eq!(calls, 7, "20 м при потолке 3.2 м — 7 сегментов");
    }

    #[test]
    fn wall_aware_step_sidesteps_or_stops() {
        let hit = graphon_behavior::BgRayHit {
            target: 500,
            dist: 0.1,
            point: glam::vec3(0.0, 0.5, -0.1),
            normal: Vec3::Z,
        };
        let mut host = FakeHost::default();
        host.positions.insert(7, Vec3::ZERO);
        host.tags.insert(500, vec!["enemy".into()]);
        host.ray_queue = std::collections::VecDeque::from([Some(hit), None]);
        let out = separate_step_ex(
            &mut host,
            7,
            Vec3::ZERO,
            glam::vec3(0.0, 0.0, -0.03),
            "enemy",
            0.4,
            0.5,
            2.0,
            1.0 / 60.0,
        );
        assert!(out.x < -1e-4, "свободный боковой манёвр: {out:?}");

        let mut blocked = FakeHost::default();
        blocked.positions.insert(7, Vec3::ZERO);
        blocked.tags.insert(500, vec!["enemy".into()]);
        blocked.ray = Some(hit);
        let out = separate_step_ex(
            &mut blocked,
            7,
            Vec3::ZERO,
            glam::vec3(0.0, 0.0, -0.03),
            "enemy",
            0.4,
            0.5,
            2.0,
            1.0 / 60.0,
        );
        assert_eq!(out, Vec3::ZERO, "оба направления заняты — честный стоп");
    }

    #[test]
    fn delayed_path_does_not_return_to_request_start() {
        let mut state = MoveToPathState::new(
            glam::vec3(2.0, 0.0, 0.0),
            vec![
                glam::vec3(-0.5, 0.0, 0.0),
                glam::vec3(1.0, 0.0, 0.0),
                glam::vec3(2.0, 0.0, 0.0),
            ],
            true,
        );
        let step = state.step(Vec3::ZERO, 0.3, 2.0, 1.0 / 60.0);
        assert_eq!(state.idx, 1, "старт запроса пропущен");
        assert!(
            step.step.is_some_and(|step| step.x > 0.0),
            "первый шаг идёт к следующей точке, а не назад: {step:?}"
        );
    }

    #[test]
    fn ray_sidestep_requires_matching_avoid_tag() {
        let hit = graphon_behavior::BgRayHit {
            target: 500,
            dist: 0.1,
            point: glam::vec3(0.0, 0.5, -0.1),
            normal: Vec3::Z,
        };
        let step = glam::vec3(0.0, 0.0, -0.03);
        let mut host = FakeHost::default();
        host.ray = Some(hit);
        assert_eq!(
            separate_step_ex(
                &mut host,
                7,
                Vec3::ZERO,
                step,
                "",
                0.4,
                0.5,
                2.0,
                1.0 / 60.0
            ),
            step,
            "пустой avoid_tag полностью выключает боковой манёвр"
        );
        host.tags.insert(500, vec!["other".into()]);
        assert_eq!(
            separate_step_ex(
                &mut host,
                7,
                Vec3::ZERO,
                step,
                "enemy",
                0.4,
                0.5,
                2.0,
                1.0 / 60.0,
            ),
            step,
            "чужая сущность не считается blocker'ом"
        );
    }

    #[test]
    fn offmesh_jump_moves_capsule_and_survives_save() {
        let jump = graphon_behavior::BgOffMeshTraversal {
            waypoint: 0,
            start: Vec3::ZERO,
            end: glam::vec3(3.0, 0.0, 0.0),
            cost: 1.0,
        };
        let mut state = MoveToPathState::with_traversals(
            glam::vec3(6.0, 0.0, 0.0),
            vec![Vec3::ZERO, jump.end, glam::vec3(6.0, 0.0, 0.0)],
            true,
            vec![jump],
        );
        let mut host = FakeHost::default();
        host.positions.insert(7, Vec3::ZERO);
        let ps = state.step(Vec3::ZERO, 0.3, 2.0, 1.0 / 60.0);
        assert_eq!(ps.jump, Some(jump));
        state.jump = Some(NavJumpState::new(jump, 2.0));

        for _ in 0..10 {
            assert_eq!(
                advance_offmesh_jump(&mut host, 7, &mut state, 0.3, 0.4, 0.5, 1.0 / 60.0),
                JumpOutcome::Ongoing
            );
        }
        let save = MoveToPathSave::of(&state);
        let mut restored = save.into_state().expect("сейв посреди прыжка валиден");
        assert_eq!(restored.traversals.len(), 1);
        assert!(restored.jump.is_some());
        let mut completed = false;
        for _ in 0..180 {
            if advance_offmesh_jump(&mut host, 7, &mut restored, 0.3, 0.4, 0.5, 1.0 / 60.0)
                == JumpOutcome::Completed
            {
                completed = true;
                break;
            }
        }
        assert!(completed, "прыжок завершился после загрузки");
        assert_eq!(restored.idx, 1);
        assert!(restored.jump.is_none());
        let pos = host.positions[&7];
        assert!((pos.x - 3.0).abs() < 0.1, "капсула достигла конца: {pos:?}");
    }

    #[test]
    fn offmesh_jump_accumulated_lod_dt_uses_stable_substeps() {
        let jump = graphon_behavior::BgOffMeshTraversal {
            waypoint: 0,
            start: Vec3::ZERO,
            end: glam::vec3(3.0, 0.0, 0.0),
            cost: 1.0,
        };
        let mut state = MoveToPathState::with_traversals(
            jump.end,
            vec![Vec3::ZERO, jump.end],
            true,
            vec![jump],
        );
        state.jump = Some(NavJumpState::new(jump, 2.0));
        let mut host = FakeHost::default();
        host.positions.insert(7, Vec3::ZERO);
        let outcome = advance_offmesh_jump(&mut host, 7, &mut state, 0.3, 0.4, 0.5, 2.0);
        assert_eq!(
            outcome,
            JumpOutcome::Completed,
            "накопленный LOD-dt не проваливает капсулу: pos={:?}, jump={:?}",
            host.positions[&7],
            state.jump
        );
        assert!((host.positions[&7].x - 3.0).abs() < 0.1);
        assert!(host.positions[&7].y > -1.0);
    }
}
