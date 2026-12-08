//! Контексты дефов: [`ExecCx`] (рукав исполнения) и [`EvalCx`] (вычисление
//! data-выхода). Несут хост, план, рантайм и кадр.

use crate::compile::BgPlan;
use crate::host::{BgFrame, BgHost};
use crate::model::BgValue;
use crate::runtime::BgRuntime;
use std::any::Any;

/// Цель действия/чтения: 0 = своя сущность (общая конвенция data-входа
/// «цель»/«у кого» у дефов поверх хоста).
pub fn own_or(self_id: u64, target: u64) -> u64 {
    if target == 0 {
        self_id
    } else {
        target
    }
}

/// Контекст исполнения exec-ноды.
pub struct ExecCx<'a> {
    /// Хост (мир). Мутируют только ноды-действия.
    pub host: &'a mut dyn BgHost,
    /// Сущность-носитель скрипта.
    pub self_id: u64,
    /// План (граф + таблицы + дефы).
    pub plan: &'a BgPlan,
    /// Рантайм инстанса.
    pub rt: &'a mut BgRuntime,
    /// Кадр (дельта, время, ввод, события).
    pub frame: &'a BgFrame<'a>,
    /// id исполняемой ноды (продолжения и eval идут от неё).
    pub node: u64,
    /// Подавленная точка остановки («Перешагнуть»): нода, чей breakpoint
    /// не должен сработать на этом обычном проходе. Действует один тик —
    /// значение приходит из `BgRuntime::skip_node`, очищаемого ядром.
    pub skip_bp: Option<u64>,
}

impl<'a> ExecCx<'a> {
    /// Start one owned task per node and resume through one of two exec ports.
    pub fn start_async(
        &mut self,
        work: crate::async_task::BgAsyncWork,
        timeout: f32,
        success: u32,
        failure: u32,
    ) {
        use crate::async_task::{BgAsyncError, BgAsyncResult, BgPendingTask};
        let node = self.node;
        if self
            .rt
            .async_pending
            .as_ref()
            .is_some_and(|tasks| tasks.contains_key(&node))
        {
            return;
        }
        let submitted = if self.plan.schedule != crate::registry::BgSchedule::Frame {
            Err(BgAsyncError::Unavailable)
        } else {
            self.host.submit_async(work)
        };
        match submitted {
            Ok(handle) => {
                self.rt
                    .async_pending
                    .get_or_insert_with(Default::default)
                    .insert(
                        node,
                        BgPendingTask::new(handle, self.frame.play_time, timeout, success, failure),
                    );
            }
            Err(error) => {
                self.rt.payload_set::<BgAsyncResult>(node, Err(error));
                self.walk_from(node, failure);
            }
        }
    }

    /// Продолжение действия (exec-выход «далее», порт 0).
    pub fn next(&mut self) {
        self.walk_to(0);
    }

    /// Продолжение по exec-выходу `port` текущей ноды.
    pub fn walk_to(&mut self, port: u32) {
        crate::runtime::walk(self, self.node, port);
    }

    /// Продолжение от ЗАДАННОЙ ноды (многоходовые рукава — Sequence идёт
    /// по порту 1 после вложенного walk, когда cx.node уже перезаписан).
    pub fn walk_from(&mut self, node_id: u64, port: u32) {
        crate::runtime::walk(self, node_id, port);
    }

    /// Значение data-входа (рекурсия по источнику, иначе дефолт порта).
    pub fn eval_in(&mut self, port: u32) -> BgValue {
        eval_in(
            self.plan,
            self.rt,
            self.frame,
            &*self.host,
            self.self_id,
            self.node,
            port,
        )
    }

    /// data-вход как f32 (чужой тип — 0).
    pub fn eval_in_f32(&mut self, port: u32) -> f32 {
        match self.eval_in(port) {
            BgValue::F32(v) => v,
            _ => 0.0,
        }
    }

    /// data-вход как bool (чужой тип — ложь).
    pub fn eval_in_bool(&mut self, port: u32) -> bool {
        match self.eval_in(port) {
            BgValue::Bool(v) => v,
            _ => false,
        }
    }

    /// data-вход как [f32;3] (чужой тип — ноль).
    pub fn eval_in_vec3(&mut self, port: u32) -> [f32; 3] {
        match self.eval_in(port) {
            BgValue::Vec3(v) => v,
            _ => [0.0; 3],
        }
    }

    /// data-вход как entity (чужой тип — 0).
    pub fn eval_in_entity(&mut self, port: u32) -> u64 {
        match self.eval_in(port) {
            BgValue::Entity(v) => v,
            _ => 0,
        }
    }

    /// data-вход как строку (чужой тип — пустая).
    pub fn eval_in_str(&mut self, port: u32) -> String {
        match self.eval_in(port) {
            BgValue::Str(v) => v,
            _ => String::new(),
        }
    }

    /// Кеш компиляции текущей ноды ([`BgNodeDef::bake`]).
    pub fn baked<T: 'static>(&self) -> Option<&T> {
        self.plan.baked.get(&self.node)?.downcast_ref::<T>()
    }

    /// Payload ЭТОЙ ноды кадра: записать (результат действия — выстрел,
    /// вызов подграфа). Очищается в начале следующего тика.
    pub fn set_payload<T: Any + Send>(&mut self, value: T) {
        self.rt.payload_set(self.node, value);
    }

    /// Payload этой ноды кадра: чтение (None — в этом тике не писала).
    pub fn payload<T: Any + Send>(&self) -> Option<&T> {
        self.rt.payload_ref(self.node)
    }
}

/// Контекст вычисления data-выхода (read-ноды берут мир через `host` —
/// `&dyn BgHost`, мутаций нет).
pub struct EvalCx<'a> {
    /// Хост (только чтение).
    pub host: &'a dyn BgHost,
    /// Сущность-носитель скрипта.
    pub self_id: u64,
    /// План (граф + таблицы + дефы).
    pub plan: &'a BgPlan,
    /// Рантайм инстанса (scratch-слоты, переменные).
    pub rt: &'a mut BgRuntime,
    /// Кадр (дельта, время, ввод, события).
    pub frame: &'a BgFrame<'a>,
    /// id ноды, чей выход вычисляется (входы идут от неё же).
    pub node: u64,
}

impl<'a> EvalCx<'a> {
    /// Значение data-входа (рекурсия по источнику, иначе дефолт порта).
    pub fn eval_in(&mut self, port: u32) -> BgValue {
        eval_in(
            self.plan,
            self.rt,
            self.frame,
            self.host,
            self.self_id,
            self.node,
            port,
        )
    }

    /// data-вход как f32 (чужой тип — 0).
    pub fn eval_in_f32(&mut self, port: u32) -> f32 {
        match self.eval_in(port) {
            BgValue::F32(v) => v,
            _ => 0.0,
        }
    }

    /// data-вход как bool (чужой тип — ложь).
    pub fn eval_in_bool(&mut self, port: u32) -> bool {
        match self.eval_in(port) {
            BgValue::Bool(v) => v,
            _ => false,
        }
    }

    /// data-вход как [f32;3] (чужой тип — ноль).
    pub fn eval_in_vec3(&mut self, port: u32) -> [f32; 3] {
        match self.eval_in(port) {
            BgValue::Vec3(v) => v,
            _ => [0.0; 3],
        }
    }

    /// data-вход как entity (чужой тип — 0).
    pub fn eval_in_entity(&mut self, port: u32) -> u64 {
        match self.eval_in(port) {
            BgValue::Entity(v) => v,
            _ => 0,
        }
    }

    /// data-вход как строку (чужой тип — пустая).
    pub fn eval_in_str(&mut self, port: u32) -> String {
        match self.eval_in(port) {
            BgValue::Str(v) => v,
            _ => String::new(),
        }
    }

    /// Кеш компиляции текущей ноды ([`BgNodeDef::bake`]).
    pub fn baked<T: 'static>(&self) -> Option<&T> {
        self.plan.baked.get(&self.node)?.downcast_ref::<T>()
    }

    /// Payload этой data-ноды кадра: записать вычисленный read-result.
    /// Очищается вместе с остальными payload в начале следующего тика.
    pub fn set_payload<T: Any + Send>(&mut self, value: T) {
        self.rt.payload_set(self.node, value);
    }

    /// Payload этой ноды кадра: чтение (None — в этом тике не писала).
    pub fn payload<T: Any + Send>(&self) -> Option<&T> {
        self.rt.payload_ref(self.node)
    }
}

// ─── Цепочка вычисления (рекурсия по data-подграфу) ──────────────────────
//
// Свободные функции pub: доменные рукава graphon_app вызывают их напрямую
// (их контекст — вынутые из ExecCx/EvalCx поля + &World, без контекста).

/// Значение data-ВХОДА: ребро → вычисление источника, иначе дефолт порта.
pub fn eval_in(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> BgValue {
    let value = plan
        .incoming_data
        .get(&(node, port))
        .and_then(|e| eval_out(plan, rt, frame, host, self_id, e.from_node, e.from_port))
        .or_else(|| {
            plan.node_defs
                .get(&node)
                .and_then(|d| d.inputs().get(port as usize))
                .and_then(|p| p.default.clone())
        })
        .unwrap_or(BgValue::F32(0.0));
    if frame.trace {
        rt.trace
            .pin_values
            .insert((node, true, port as u8), value.clone());
    }
    value
}

/// Значение data-ВЫХОДА ноды (рекурсия по data-подграфу — ацикличен,
/// проверяет compile; глубина ≤ числа нод). `host` — для read-нод;
/// чистые ноды его не трогают.
pub fn eval_out(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> Option<BgValue> {
    let n = plan.node(node)?;
    let def = plan.node_defs.get(&node)?;
    let mut cx = EvalCx {
        host,
        self_id,
        plan,
        rt,
        frame,
        node,
    };
    let value = def.eval_out(n, port, &mut cx)?;
    if frame.trace {
        rt.trace
            .pin_values
            .insert((node, false, port as u8), value.clone());
    }
    Some(value)
}

// Типизированные обёртки свободных eval-функций — доменные рукава
// graphon_app читают входы через них (их контекст без ExecCx).

/// data-вход как f32 (чужой тип — 0).
pub fn eval_in_f32(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> f32 {
    match eval_in(plan, rt, frame, host, self_id, node, port) {
        BgValue::F32(v) => v,
        _ => 0.0,
    }
}

/// data-вход как bool (чужой тип — ложь).
pub fn eval_in_bool(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> bool {
    match eval_in(plan, rt, frame, host, self_id, node, port) {
        BgValue::Bool(v) => v,
        _ => false,
    }
}

/// data-вход как [f32;3] (чужой тип — ноль).
pub fn eval_in_vec3(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> [f32; 3] {
    match eval_in(plan, rt, frame, host, self_id, node, port) {
        BgValue::Vec3(v) => v,
        _ => [0.0; 3],
    }
}

/// data-вход как entity (чужой тип — 0).
pub fn eval_in_entity(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> u64 {
    match eval_in(plan, rt, frame, host, self_id, node, port) {
        BgValue::Entity(v) => v,
        _ => 0,
    }
}

/// data-вход как строку (чужой тип — пустая).
pub fn eval_in_str(
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    host: &dyn BgHost,
    self_id: u64,
    node: u64,
    port: u32,
) -> String {
    match eval_in(plan, rt, frame, host, self_id, node, port) {
        BgValue::Str(v) => v,
        _ => String::new(),
    }
}
