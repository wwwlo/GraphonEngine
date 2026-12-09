//! CPU-only primitives for persistent world simulation.
//! No dependency on World, Behavior, physics, renderer or editor.
#![forbid(unsafe_code)]

mod clock;
mod config;
mod error;
mod id;
mod model;
mod registry;
mod runtime;
mod scheduler;

pub use clock::{ClockCheckpoint, WorldClock};
pub use config::{SimulationConfig, SimulationSettings};
pub use error::AlifeError;
pub use id::*;
pub use model::*;
pub use registry::*;
pub use runtime::*;
pub use scheduler::*;
