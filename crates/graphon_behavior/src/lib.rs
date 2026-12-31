//! Behavior-графы GraphonEngine — ядро, отвязанное от мира и редактора.
//!
//! Ядро знает модель графа ([`model`]), компиляцию в план ([`compile`]),
//! реестр видов узлов ([`registry`]) и интерпретатор ([`runtime`]) —
//! реестр полный: события/поток/данные/математика плюс все доменные
//! группы (мир-операции, чтения/теги, звук, анимация, бой, навигация,
//! связь графов) поверх [`host::BgHost`] — trait вместо прямых
//! `&mut World`; graphon_app реализует его для `World`.
//!
//! Формат ассета — `.geb` версии 2: узел = `{id, pos, kind, params}`
//! (карта параметров по схеме вида) — v1 (serde-поля варианта enum)
//! читается конвертером на стороне graphon_app.
//!
//! Слои пакетов: `model` ← `host`/`registry` ← `compile` ← `runtime`/`cx`.
//! Циклов нет; мир и egui сюда не заходят.

pub mod anim_nodes;
pub mod arrange;
pub mod async_task;
pub mod audio_nodes;
pub mod compile;
pub mod cx;
pub mod host;
pub mod host_nodes;
pub mod model;
pub mod nav_nodes;
pub mod nodes;
pub mod physics_nodes;
pub mod portable_action;
pub mod registry;
pub mod runtime;
pub mod save;
pub mod simulation_nodes;
pub mod spline_nodes;
pub mod testutil;
pub mod time_nodes;
mod variable_nodes;
pub mod vehicle;
pub mod vehicle_api_nodes;
pub mod vehicle_camera;
pub mod vehicle_config;
pub mod vehicle_debug;
pub mod vehicle_nodes;
pub mod vehicle_possession;
pub mod world_read_nodes;

#[cfg(test)]
mod tests;

pub use compile::{BgError, BgPlan};
pub use cx::{EvalCx, ExecCx};
pub use host::{
    BgCharacterMove, BgCharacterSettings, BgCommand, BgDetailedNavPath, BgDetailedNavPathResult,
    BgEvent, BgFrame, BgHost, BgInput, BgLocalHost, BgNavPathResult, BgOffMeshTraversal,
    BgPhysicsBodyState, BgPhysicsMassProperties, BgPhysicsRayHit, BgPhysicsRayQuery,
    BgPhysicsSurface, BgSlotClaim, BgSnapshotHost, BgSplineSample, BgVehicleWheelVisual,
    BgWorldSnapshot, BG_PHYSICS_BATCH_RAYS, EV_ANIM, EV_COLLISION_START, EV_COLLISION_STOP,
    EV_DAMAGE, EV_DEATH, EV_MACHINE_ANIM_EVENT, EV_MACHINE_FINISHED, EV_MACHINE_MARKER,
    EV_UI_ANIM_EVENT, EV_UI_CHANGE, EV_UI_CLICK, EV_UI_HOVER,
};
pub use model::{
    data_in, data_out, effective_tick_interval, exec_port, normalize_tick_interval, BehaviorGraph,
    BgComponentField, BgEdge, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgParamValue, BgPort, BgSigPort, BgType, BgValue, BgVar, GraphSignature, BG_MAX_TICK_INTERVAL,
    BG_VERSION, EXEC_IN, EXEC_NEXT,
};
pub use nodes::core_registry;
pub use registry::{
    BgNodeAccess, BgNodeCategory, BgNodeDef, BgNodeRegistry, BgSchedule, BgSignatureResolver,
    NoSignatures,
};
pub use runtime::{
    format_bg_value, BgBreakpoint, BgDebugSnapshot, BgDebugger, BgFiredInfo, BgHalt,
    BgInstanceSnapshot, BgPerfStats, BgRayHit, BgResume, BgResumeMode, BgRuntime, BgStackFrame,
    BgSuspend, BgTrace, BgTraceEvent, BgTraceEventKind, BgWatchEntry, BG_STEP_LIMIT,
    BG_TRACE_EVENTS,
};
pub use save::{
    apply_runtime_save, save_runtime, BgLocalSave, BgRuntimeSave, BgSuspensionCheckpoint,
    BgSuspensionError, SuspendedBgValue,
};
pub use vehicle::{
    Aerodynamics, Brakes, ChassisMass, DifferentialMode, DriveLayout, Drivetrain, GearSelector,
    HandbrakeAxle, Steering, Suspension, TireModel, TransmissionGear, VehicleAssist,
    VehicleController, VehicleInput, VehicleState, VehicleStepResult, VehicleWheelDynamics,
    WheelConfig, WheelState, WHEEL_COUNT,
};
