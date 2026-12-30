//! Каркас кадра: упорядоченные стадии, CPU-подготовка uniform'ов и кодирование.
//!
//! У стадий стабильные ID; порядок HDR-эффектов задаёт сцена. CPU-часть кадра
//! (Frame-uniform, CSM, per-object буферы) собирается здесь до прогонов стадий;
//! сами стадии только кодируют GPU-команды.

use std::collections::HashMap;
use std::time::Instant;

use glam::{vec3, vec4, Mat4, Vec3};
use wgpu::{CommandBuffer, CommandEncoder, Device, Extent3d, Queue, TextureView};

use crate::bvh::{self, Aabb};
use crate::csm::{fit_cascades, point_face_vp, POINT_FACE_FACES};
use crate::debug_view::DebugView;
use crate::mesh::{MeshId, MeshLibrary};
use crate::resources::{
    self, cull_forward_args_base, cull_header_args_words, cull_trans_args_base, FrameResources,
    CLUSTER_LIST_CAP, CLUSTER_SLICES, CLUSTER_STRIDE, CLUSTER_TILES, CULL_ARGS_BASE,
};
use crate::snapshot::{InstanceSnapshot, RenderSnapshot, MAX_POINT_LIGHTS};

mod bucket_membership;
mod draw_cones;
mod encode_plan;
/// Workgroup compute-куллинга (зеркалит shaders/cull.wgsl).
// === этап R6: механический вынос без изменения логики ===
mod frame_data;
mod instance_database;
mod pbr_budget;
pub(crate) mod planar_updates;
pub(crate) mod probe_base;
pub(crate) mod planar_cull;
mod renderer_encode;
mod renderer_prepare;
mod renderer_service;
mod scene_asset_database;
mod scene_keys;
pub(crate) mod ssrtgi_hybrid;
#[cfg(test)]
mod tests;
pub use ssrtgi_hybrid::{SsrtgiHybridPhase, SsrtgiHybridStatus};
mod hybrid_scene;
pub use hybrid_scene::{HybridGeometry, HybridGeometryCacheStats, HybridSceneState};
pub(crate) mod sdf_clipmap;
mod terrain_sdf;
pub use sdf_clipmap::{SdfClipmapPhase, SdfClipmapStatus};
mod upload_ring;
pub use terrain_sdf::TerrainSdfStatus;

pub(crate) use encode_plan::*;
pub use encode_plan::{
    FrameCommands, FrameSchedule, FrameSegment, FrameSubmissions, FrameSubmitError,
    FrameSubmitErrorKind, SegmentKind,
};
pub use frame_data::*;
pub(crate) use frame_data::*;
pub(crate) use instance_database::InstanceDatabase;
pub use instance_database::InstanceId;
pub use renderer_service::{EncodeBreakdown, PrepBreakdown, RaySceneStats, Renderer};
pub(crate) use renderer_service::{
    PREVIEW_AMBIENT_GROUND, PREVIEW_SUN_INTENSITY, PREVIEW_SUN_SIZE,
};
pub(crate) use scene_keys::*;
pub(crate) use upload_ring::*;
