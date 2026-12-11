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

mod navigation;
mod residency;
mod lod;
mod bridge;
mod living_world;
pub use navigation::*;
pub use residency::*;
pub use lod::*;
pub use bridge::*;
pub use living_world::*;

mod terrain;
mod needs;
mod utility;
mod goap;
mod knowledge;
mod behavior;
mod cognition;
pub use terrain::*;
pub use needs::*;
pub use utility::*;
pub use goap::*;
pub use knowledge::*;
pub use behavior::*;
pub use cognition::*;

mod squads;
mod factions;
mod combat;
mod territories;
mod trade;
mod economy;
mod population;
mod events;
mod strategic;
pub use squads::*;
pub use factions::*;
pub use combat::*;
pub use territories::*;
pub use trade::*;
pub use economy::*;
pub use population::*;
pub use events::*;
pub use strategic::*;

mod quests;
mod authoring;
mod debugger;
mod persistence;
pub use quests::*;
pub use authoring::*;
pub use debugger::*;
pub use persistence::*;

mod performance;
pub use performance::*;

#[cfg(test)]
mod conformance;
