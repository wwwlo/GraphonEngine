//! Deformable simulation foundation with an explicit graphon_physics collision bridge.
pub mod animation;
pub mod asset;
pub mod asset_formats;
pub mod cage;
pub mod cloth;
pub mod collision;
pub mod config;
pub mod coupling;
pub mod damage;
pub mod debug;
pub mod gpu;
pub mod gsdf_sparse;
pub mod material;
pub mod mesh;
pub mod preprocess;
pub mod render_mesh;
pub mod rods;
pub mod sdf;
pub mod soft_body;
pub mod solver;
pub mod topology;
pub mod world;

pub use asset::{DeformableAsset, DeformableKind};
pub use cage::{CageVertex, RenderCageMesh, SimulationCage};
pub use collision::{
    ColliderProxy, CollisionFilter, CollisionSample, CollisionScene, CollisionShape,
    ContactMaterial, GpuCollider, GpuTriangle, PackedCollisionScene,
};
pub use config::{DeformableBackend, DeformableSolverConfig};
pub use damage::{
    DamageEvent, DamageEventBatch, DamageEventKind, DamageReadback, DamageRuntimeSnapshot,
    DynamicClothTopology, DynamicTopologyCapacity, PreparedDamage, TearingComponent, TearingMode,
    TopologyUpdate,
};
pub use gpu::cage::{CagePublishHook, CageRenderSink, GpuSimulationCage, PublishedRenderCage};
pub use gpu::primitive_collision::{GpuPrimitiveCollisions, PrimitiveCollisionHook};
pub use gpu::DeformableGpuState;
pub use material::{DeformableMaterial, LameCoefficients, NeoHookeanMaterial};
pub use render_mesh::{CageBinding, PreparedRenderMesh, RenderMeshAsset, SimulationCageComponent};
pub use rods::{
    HairSimulationComponent, PreparedRod, RodChain, RodChainRange, RodComponent, RodRootPose,
};
pub use world::{DeformableHandle, DeformableInstance, DeformableWorld};
