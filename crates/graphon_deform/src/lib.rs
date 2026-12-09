//! Standalone deformable simulation foundation. No app or rigid-body dependencies.
pub mod asset;
pub mod cloth;
pub mod collision;
pub mod config;
pub mod coupling;
pub mod debug;
pub mod gpu;
pub mod material;
pub mod mesh;
pub mod preprocess;
pub mod rods;
pub mod soft_body;
pub mod solver;
pub mod topology;
pub mod world;

pub use asset::{DeformableAsset, DeformableKind};
pub use config::{DeformableBackend, DeformableSolverConfig};
pub use gpu::DeformableGpuState;
pub use material::{DeformableMaterial, LameCoefficients, NeoHookeanMaterial};
pub use rods::{
    HairSimulationComponent, PreparedRod, RodChain, RodChainRange, RodComponent, RodRootPose,
};
pub use world::{DeformableHandle, DeformableInstance, DeformableWorld};
