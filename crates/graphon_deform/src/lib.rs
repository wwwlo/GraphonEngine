//! Standalone deformable simulation foundation. No app or rigid-body dependencies.
pub mod asset;
pub mod cage;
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
pub use cage::{CageVertex, RenderCageMesh, SimulationCage};
pub use gpu::cage::{CagePublishHook, CageRenderSink, GpuSimulationCage, PublishedRenderCage};
pub use gpu::primitive_collision::{GpuPrimitiveCollisions, PrimitiveCollisionHook};
pub use config::{DeformableBackend, DeformableSolverConfig};
pub use gpu::DeformableGpuState;
pub use material::DeformableMaterial;
pub use world::{DeformableHandle, DeformableInstance, DeformableWorld};
