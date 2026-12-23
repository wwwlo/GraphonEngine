//! GPU mesh distance fields shared by physics and lighting. All coordinates are local.
mod asset;
mod bake;
mod bvh;
mod cache;
mod field;
mod gi;
mod mesh;
mod sparse;
pub use asset::SdfAsset;
pub use bake::SdfBaker;
pub use cache::SdfCache;
pub use field::GpuSdf;
pub use gi::{GiGridParams, GiSdf, GI_SAMPLE, UNKNOWN_MATERIAL};
pub use mesh::{OpenMeshPolicy, SdfBounds, SdfMesh, SdfResolution};
pub const MESH_TO_SDF: &str = include_str!("../shaders/mesh_to_sdf.wgsl");
/// Legacy shader snippet retained for source compatibility; the actual baker uses MESH_TO_SDF.
pub const MESH_TO_SDF_BVH: &str = include_str!("../shaders/mesh_to_sdf_bvh.wgsl");
pub mod terrain;

pub mod clipmap;
