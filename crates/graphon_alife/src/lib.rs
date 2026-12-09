//! CPU-only primitives for persistent world simulation.
//! No dependency on World, Behavior, physics, renderer or editor.
#![forbid(unsafe_code)]

mod clock;
mod config;
mod error;
mod id;

pub use clock::WorldClock;
pub use config::{SimulationConfig, SimulationSettings};
pub use error::AlifeError;
pub use id::*;
