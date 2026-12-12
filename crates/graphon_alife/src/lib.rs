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

mod bridge;
mod living_world;
mod lod;
mod navigation;
mod residency;
pub use bridge::*;
pub use living_world::*;
pub use lod::*;
pub use navigation::*;
pub use residency::*;

mod behavior;
mod cognition;
mod goap;
mod knowledge;
mod needs;
mod terrain;
mod utility;
pub use behavior::*;
pub use cognition::*;
pub use goap::*;
pub use knowledge::*;
pub use needs::*;
pub use terrain::*;
pub use utility::*;

mod combat;
mod economy;
mod events;
mod factions;
mod population;
mod squads;
mod strategic;
mod territories;
mod trade;
pub use combat::*;
pub use economy::*;
pub use events::*;
pub use factions::*;
pub use population::*;
pub use squads::*;
pub use strategic::*;
pub use territories::*;
pub use trade::*;

mod authoring;
mod debugger;
mod persistence;
mod quests;
pub use authoring::*;
pub use debugger::*;
pub use persistence::*;
pub use quests::*;

mod performance;
pub use performance::*;

#[cfg(test)]
mod conformance;
