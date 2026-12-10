//! Dense local-space RGBA16Float collision fields. GPU baking is performed once,
//! not during each simulation step. Based on tinyNeDO (Apache-2.0).
use crate::{collision::ContactMaterial, gpu::simulation_buffers::SimulationBuffers};
use bytemuck::{Pod, Zeroable};
use glam::{Quat, Vec3};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};
#[path = "sdf_bvh.rs"]
mod bvh;
#[path = "sdf_sparse.rs"]
mod sparse;

pub const MESH_TO_SDF: &str = include_str!("../shaders/mesh_to_sdf.wgsl");
pub const MESH_TO_SDF_BVH: &str = include_str!("../shaders/mesh_to_sdf_bvh.wgsl");
pub const VOXEL_SDF: &str = include_str!("../shaders/voxel_sdf.wgsl");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SdfResolution {
    R32,
    R64,
    R128,
    R256,
}
impl SdfResolution {
    pub fn size(self) -> u32 {
        match self {
            Self::R32 => 32,
            Self::R64 => 64,
            Self::R128 => 128,
            Self::R256 => 256,
        }
    }
    pub fn bytes(self) -> u64 {
        u64::from(self.size()).pow(3) * 8
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMeshPolicy {
    Reject,
    UnsignedShell,
}
#[derive(Clone, Copy, Debug)]
pub struct SdfBounds {
    pub min: Vec3,
    pub max: Vec3,
}
#[derive(Clone, Debug)]
pub struct SdfMesh {
    pub triangles: Vec<[f32; 4]>,
    pub bounds: SdfBounds,
    pub signed: bool,
    pub resolution: SdfResolution,
    pub key: [u8; 32],
}
impl SdfMesh {
    pub fn prepare(
        vertices: &[[f32; 3]],
        faces: &[[u32; 3]],
        resolution: SdfResolution,
        padding: f32,
        policy: OpenMeshPolicy,
    ) -> Result<Self, String> {
        if vertices.is_empty() || faces.is_empty() || !padding.is_finite() || padding <= 0.0 {
            return Err("invalid SDF mesh/padding".into());
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut weld = BTreeMap::new();
        let mut ids = Vec::with_capacity(vertices.len());
        for v in vertices {
            let p = Vec3::from_array(*v);
            if !p.is_finite() {
                return Err("nonfinite SDF vertex".into());
            }
            min = min.min(p);
            max = max.max(p);
            let bits = v.map(|x| if x == 0.0 { 0 } else { x.to_bits() });
            let next = weld.len();
            ids.push(*weld.entry(bits).or_insert(next));
        }
        let mut edge_counts: BTreeMap<(usize, usize), (u32, i32)> = BTreeMap::new();
        let mut triangles = Vec::new();
        for face in faces {
            let [a, b, c] = face.map(|i| i as usize);
            if [a, b, c].iter().any(|&i| i >= vertices.len()) {
                return Err("SDF index out of bounds".into());
            }
            let [p, q, r] = [a, b, c].map(|i| Vec3::from_array(vertices[i]));
            if (q - p).cross(r - p).length_squared() <= 1e-20 {
                return Err("degenerate SDF triangle".into());
            }
            for (u, v) in [(ids[a], ids[b]), (ids[b], ids[c]), (ids[c], ids[a])] {
                let edge = edge_counts.entry((u.min(v), u.max(v))).or_default();
                edge.0 = edge.0.checked_add(1).ok_or("edge count overflow")?;
                edge.1 = edge
                    .1
                    .checked_add(if u < v { 1 } else { -1 })
                    .ok_or("edge orientation overflow")?;
            }
            triangles.extend([p, q, r].map(|p| p.extend(0.0).to_array()));
        }
        if triangles.len() > u32::MAX as usize {
            return Err("SDF triangle stream too large".into());
        }
        let signed = edge_counts.values().all(|&(n, d)| n == 2 && d == 0);
        if !signed && policy == OpenMeshPolicy::Reject {
            return Err("SDF mesh is not closed and consistently oriented".into());
        }
        let pad =
            Vec3::splat(padding.max((max - min).max_element() / resolution.size() as f32 * 2.0));
        let bounds = SdfBounds {
            min: min - pad,
            max: max + pad,
        };
        let extent = bounds.max - bounds.min;
        if !extent.is_finite() || extent.min_element() <= 0.0 || extent.length() > 65504.0 {
            return Err("SDF bounds exceed representable range".into());
        }
        let mut h = Sha256::new();
        h.update(b"graphon-dense-sdf-v1");
        h.update(resolution.size().to_le_bytes());
        h.update([u8::from(signed)]);
        for p in [bounds.min, bounds.max] {
            for f in p.to_array() {
                h.update(f.to_le_bytes());
            }
        }
        for p in &triangles {
            for f in p {
                h.update(f.to_le_bytes());
            }
        }
        Ok(Self {
            triangles,
            bounds,
            signed,
            resolution,
            key: h.finalize().into(),
        })
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BakeParams {
    min: [f32; 4],
    voxel: [f32; 4],
    resolution: u32,
    triangles: u32,
    signed: u32,
    pad: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SampleParams {
    min: [f32; 4],
    inv_size: [f32; 4],
    contact: [f32; 4],
    origin: [f32; 4],
    rotation: [f32; 4],
    linear: [f32; 4],
    angular: [f32; 4],
    counts: [u32; 4],
}

pub struct GpuSdf {
    pub texture: wgpu::Texture,
    pub bounds: SdfBounds,
    pub resolution: SdfResolution,
    pub signed: bool,
    pub key: [u8; 32],
    page_table: Option<wgpu::Buffer>,
    page_indices: Option<Vec<u32>>,
    atlas_bricks: u32,
    physical_resolution: u32,
}
impl GpuSdf {
    pub fn resident_bytes(&self) -> u64 {
        u64::from(self.physical_resolution).pow(3) * 8
            + self.page_indices.as_ref().map_or(0, |p| p.len() as u64 * 4)
    }
}
fn texture(device: &wgpu::Device, res: SdfResolution) -> Result<wgpu::Texture, String> {
    texture_size(device, res.size())
}
fn texture_size(device: &wgpu::Device, n: u32) -> Result<wgpu::Texture, String> {
    if n > device.limits().max_texture_dimension_3d {
        return Err("3D texture exceeds device limit".into());
    }
    Ok(device.create_texture(&wgpu::TextureDescriptor {
        label: Some("dense mesh SDF"),
        size: wgpu::Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: n,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    }))
}
fn pipeline(device: &wgpu::Device, source: &str, entry: &str) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(entry),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}
pub struct SdfBaker {
    pipeline: wgpu::ComputePipeline,
}
impl SdfBaker {
    pub async fn new(device: &wgpu::Device) -> Result<Self, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = pipeline(device, MESH_TO_SDF, "bake_mesh_sdf");
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        Ok(Self { pipeline })
    }
    pub fn bake(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &SdfMesh,
    ) -> Result<GpuSdf, String> {
        use wgpu::util::DeviceExt;
        let n = mesh.resolution.size();
        let hierarchy = bvh::build(mesh)?;
        let layout_plan = sparse::plan(mesh, &hierarchy, device.limits().max_texture_dimension_3d);
        let physical_resolution = layout_plan.as_ref().map_or(n, |p| p.atlas_resolution);
        let atlas_bricks = layout_plan.as_ref().map_or(0, |p| p.atlas_bricks);
        let bytes = hierarchy.triangles.len() as u64 * 16;
        let node_bytes =
            (hierarchy.nodes.len() as u64) * std::mem::size_of::<bvh::BvhNode>() as u64;
        if bytes > device.limits().max_buffer_size
            || bytes > u64::from(device.limits().max_storage_buffer_binding_size)
            || node_bytes > u64::from(device.limits().max_storage_buffer_binding_size)
            || node_bytes > device.limits().max_buffer_size
            || n.div_ceil(4) > device.limits().max_compute_workgroups_per_dimension
        {
            return Err("SDF bake exceeds GPU limits".into());
        }
        let tex = texture_size(device, physical_resolution)?;
        let view = tex.create_view(&Default::default());
        let params = BakeParams {
            min: mesh.bounds.min.extend(0.0).to_array(),
            voxel: ((mesh.bounds.max - mesh.bounds.min) / n as f32)
                .extend(0.0)
                .to_array(),
            resolution: n,
            triangles: (mesh.triangles.len() / 3) as u32,
            signed: u32::from(mesh.signed),
            pad: atlas_bricks,
        };
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("SDF bake params"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let tris = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("SDF bake triangles"),
            contents: bytemuck::cast_slice(&hierarchy.triangles),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let nodes = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("SDF bake BVH nodes"),
            contents: bytemuck::cast_slice(&hierarchy.nodes),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let page_list = layout_plan
            .as_ref()
            .map_or_else(|| vec![0u32], |p| p.page_to_virtual.clone());
        let pages = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("SDF bake sparse brick reverse map"),
            contents: bytemuck::cast_slice(&page_list),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let layout = self.pipeline.get_bind_group_layout(0);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SDF bake"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: tris.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: nodes.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: pages.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            let groups = physical_resolution.div_ceil(4);
            pass.dispatch_workgroups(groups, groups, groups);
        }
        queue.submit([encoder.finish()]);
        let (page_table, page_indices) = if let Some(plan) = layout_plan {
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("SDF sparse page map"),
                contents: bytemuck::cast_slice(&plan.virtual_to_page),
                usage: wgpu::BufferUsages::STORAGE,
            });
            (Some(buf), Some(plan.virtual_to_page))
        } else {
            (None, None)
        };
        Ok(GpuSdf {
            texture: tex,
            bounds: mesh.bounds,
            resolution: mesh.resolution,
            signed: mesh.signed,
            key: mesh.key,
            page_table,
            page_indices,
            atlas_bricks,
            physical_resolution,
        })
    }
}
#[derive(Default)]
pub struct SdfCache {
    fields: HashMap<[u8; 32], Arc<GpuSdf>>,
}
impl SdfCache {
    pub fn get_or_bake(
        &mut self,
        baker: &SdfBaker,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &SdfMesh,
    ) -> Result<Arc<GpuSdf>, String> {
        if let Some(v) = self.fields.get(&mesh.key) {
            return Ok(v.clone());
        }
        let v = Arc::new(baker.bake(device, queue, mesh)?);
        self.fields.insert(mesh.key, v.clone());
        Ok(v)
    }
    pub fn clear(&mut self) {
        self.fields.clear();
    }
    pub fn bytes(&self) -> u64 {
        self.fields.values().map(|v| v.resident_bytes()).sum()
    }
}
#[derive(Clone, Copy, Debug)]
pub struct SdfTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: f32,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
}
impl Default for SdfTransform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: 1.0,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
        }
    }
}
pub struct SdfContactPipelines {
    gradient: wgpu::ComputePipeline,
    project: wgpu::ComputePipeline,
    sampler: wgpu::Sampler,
    empty_pages: wgpu::Buffer,
}
pub struct BoundSdfContact {
    uniform: wgpu::Buffer,
    gradient: wgpu::BindGroup,
    project: wgpu::BindGroup,
    vertices: u32,
    bounds: SdfBounds,
    atlas_bricks: u32,
    resolution: u32,
}
impl SdfContactPipelines {
    pub async fn new(device: &wgpu::Device) -> Result<Self, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let gradient = pipeline(device, VOXEL_SDF, "voxel_sdf_grad");
        let project = pipeline(device, VOXEL_SDF, "voxel_sdf_project");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        let empty_pages = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dense SDF empty page map"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        Ok(Self {
            gradient,
            project,
            sampler,
            empty_pages,
        })
    }
    pub fn bind(
        &self,
        device: &wgpu::Device,
        field: &GpuSdf,
        buffers: &SimulationBuffers,
    ) -> BoundSdfContact {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF contact parameters"),
            size: 128,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = field.texture.create_view(&Default::default());
        let make = |pipe: &wgpu::ComputePipeline, gradient: bool| {
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: buffers.get("candidate").as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: field
                        .page_table
                        .as_ref()
                        .unwrap_or(&self.empty_pages)
                        .as_entire_binding(),
                },
            ];
            if gradient {
                entries.push(wgpu::BindGroupEntry {
                    binding: 3,
                    resource: buffers.get("pos_curr").as_entire_binding(),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: 6,
                    resource: buffers.get("grad_u32").as_entire_binding(),
                });
            } else {
                entries.push(wgpu::BindGroupEntry {
                    binding: 5,
                    resource: buffers.get("vel_curr").as_entire_binding(),
                });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SDF contact"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries,
            })
        };
        let gradient = make(&self.gradient, true);
        let project = make(&self.project, false);
        BoundSdfContact {
            uniform,
            gradient,
            project,
            vertices: buffers.counts().0,
            bounds: field.bounds,
            atlas_bricks: field.atlas_bricks,
            resolution: field.resolution.size(),
        }
    }
    pub fn encode_gradient(&self, pass: &mut wgpu::ComputePass<'_>, bound: &BoundSdfContact) {
        pass.set_pipeline(&self.gradient);
        pass.set_bind_group(0, &bound.gradient, &[]);
        pass.dispatch_workgroups(bound.vertices.div_ceil(64), 1, 1);
    }
    pub fn encode_projection(&self, pass: &mut wgpu::ComputePass<'_>, bound: &BoundSdfContact) {
        pass.set_pipeline(&self.project);
        pass.set_bind_group(0, &bound.project, &[]);
        pass.dispatch_workgroups(bound.vertices.div_ceil(64), 1, 1);
    }
}
impl BoundSdfContact {
    pub fn update(
        &self,
        queue: &wgpu::Queue,
        transform: SdfTransform,
        material: ContactMaterial,
        dt: f32,
    ) -> Result<(), String> {
        material.validate()?;
        if !dt.is_finite()
            || dt <= 0.0
            || !transform.scale.is_finite()
            || transform.scale <= 0.0
            || !transform.translation.is_finite()
            || !transform.rotation.is_finite()
            || transform.rotation.length_squared() < 1e-12
            || !transform.linear_velocity.is_finite()
            || !transform.angular_velocity.is_finite()
        {
            return Err("invalid SDF transform or timestep".into());
        }
        let p = SampleParams {
            min: self.bounds.min.extend(1.0).to_array(),
            inv_size: (Vec3::ONE / (self.bounds.max - self.bounds.min))
                .extend(dt)
                .to_array(),
            contact: [
                material.thickness,
                material.stiffness,
                material.friction,
                transform.scale,
            ],
            origin: transform.translation.extend(0.0).to_array(),
            rotation: transform.rotation.normalize().to_array(),
            linear: transform.linear_velocity.extend(0.0).to_array(),
            angular: transform.angular_velocity.extend(0.0).to_array(),
            counts: [self.vertices, self.atlas_bricks, self.resolution, 0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&p));
        Ok(())
    }
}
/// Scheduler hook for one or more already baked local-space fields.
pub struct SdfContactHooks<'a> {
    pub pipelines: &'a SdfContactPipelines,
    pub colliders: &'a [BoundSdfContact],
}
impl crate::solver::gpu_schedule::SolverHooks for SdfContactHooks<'_> {
    fn encode(
        &mut self,
        point: crate::solver::schedule::HookPoint,
        _tick: crate::solver::schedule::FixedTick,
        _context: crate::solver::schedule::SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {
        use crate::solver::schedule::HookPoint::*;
        for c in self.colliders {
            match point {
                AfterElastic => self.pipelines.encode_gradient(pass, c),
                AfterPredict | AfterApply => self.pipelines.encode_projection(pass, c),
                _ => {}
            }
        }
    }
}

/// Portable little-endian dense RGBA16Float asset, with no row padding.
/// All four channels contain IEEE binary16 bit patterns.
#[derive(Clone, Debug)]
pub struct SdfAsset {
    pub bounds: SdfBounds,
    pub resolution: SdfResolution,
    pub signed: bool,
    pub key: [u8; 32],
    pub texels: Vec<u8>,
}
impl SdfAsset {
    pub fn validate(&self) -> Result<(), String> {
        if self.texels.len() as u64 != self.resolution.bytes()
            || !self.bounds.min.is_finite()
            || !self.bounds.max.is_finite()
            || (self.bounds.max - self.bounds.min).min_element() <= 0.0
        {
            return Err("invalid SDF asset".into());
        }
        if self
            .texels
            .chunks_exact(2)
            .any(|p| !half::f16::from_bits(u16::from_le_bytes([p[0], p[1]])).is_finite())
        {
            return Err("nonfinite SDF texel".into());
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(104 + self.texels.len());
        bytes.extend(b"GSDF0001");
        bytes.extend(self.resolution.size().to_le_bytes());
        bytes.extend(u32::from(self.signed).to_le_bytes());
        for v in [self.bounds.min, self.bounds.max] {
            for f in v.to_array() {
                bytes.extend(f.to_le_bytes());
            }
        }
        bytes.extend(self.key);
        bytes.extend(Sha256::digest(&self.texels));
        bytes.extend(&self.texels);
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        const HEADER: usize = 104;
        if bytes.len() < HEADER || &bytes[..8] != b"GSDF0001" {
            return Err("invalid SDF asset header".into());
        }
        let word =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let resolution = match word(8) {
            32 => SdfResolution::R32,
            64 => SdfResolution::R64,
            128 => SdfResolution::R128,
            256 => SdfResolution::R256,
            _ => return Err("invalid SDF resolution".into()),
        };
        if word(12) > 1 || bytes.len() as u64 != HEADER as u64 + resolution.bytes() {
            return Err("invalid SDF payload size/flags".into());
        }
        let v = |offset| {
            Vec3::from_array(std::array::from_fn(|i| {
                f32::from_bits(word(offset + 4 * i))
            }))
        };
        let payload = &bytes[HEADER..];
        if Sha256::digest(payload)[..] != bytes[72..104] {
            return Err("SDF payload checksum mismatch".into());
        }
        let asset = Self {
            bounds: SdfBounds {
                min: v(16),
                max: v(28),
            },
            resolution,
            signed: word(12) == 1,
            key: bytes[40..72].try_into().unwrap(),
            texels: payload.to_vec(),
        };
        asset.validate()?;
        Ok(asset)
    }
    pub fn save(&self, path: impl AsRef<std::path::Path>) -> Result<(), String> {
        std::fs::write(path, self.encode()?).map_err(|e| e.to_string())
    }
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        Self::decode(&std::fs::read(path).map_err(|e| e.to_string())?)
    }
    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<GpuSdf, String> {
        self.validate()?;
        let n = self.resolution.size();
        let tex = texture(device, self.resolution)?;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n * 8),
                rows_per_image: Some(n),
            },
            wgpu::Extent3d {
                width: n,
                height: n,
                depth_or_array_layers: n,
            },
        );
        Ok(GpuSdf {
            texture: tex,
            bounds: self.bounds,
            resolution: self.resolution,
            signed: self.signed,
            key: self.key,
            page_table: None,
            page_indices: None,
            atlas_bricks: 0,
            physical_resolution: n,
        })
    }
}
impl GpuSdf {
    /// Explicit blocking editor/baking operation, never called during a solver step.
    pub fn read_asset(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<SdfAsset, String> {
        let n = self.resolution.size();
        let physical = self.physical_resolution;
        let row_pitch = (physical * 8).div_ceil(256) * 256;
        let bytes = u64::from(row_pitch) * u64::from(physical).pow(2);
        if bytes > device.limits().max_buffer_size {
            return Err("SDF readback exceeds device limit".into());
        }
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF bake readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: Some(physical),
                },
            },
            wgpu::Extent3d {
                width: physical,
                height: physical,
                depth_or_array_layers: physical,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
        let texels = if let Some(page_map) = &self.page_indices {
            let mut dense = vec![0u8; self.resolution.bytes() as usize];
            // Missing bricks are guaranteed exterior; encode positive far field.
            for pixel in dense.chunks_exact_mut(8) {
                pixel[6] = 0xff;
                pixel[7] = 0x7b;
            }
            let bricks = n / sparse::BRICK;
            let a = self.atlas_bricks;
            for z in 0..n {
                for y in 0..n {
                    for x in 0..n {
                        let page_id = ((x / 8) + bricks * ((y / 8) + bricks * (z / 8))) as usize;
                        let page = page_map[page_id];
                        if page == sparse::EMPTY {
                            continue;
                        }
                        let px = (page % a) * sparse::PITCH + 1 + x % 8;
                        let py = ((page / a) % a) * sparse::PITCH + 1 + y % 8;
                        let pz = (page / (a * a)) * sparse::PITCH + 1 + z % 8;
                        let src = (pz as usize * physical as usize + py as usize)
                            * row_pitch as usize
                            + px as usize * 8;
                        let dst = (((z * n + y) * n + x) as usize) * 8;
                        dense[dst..dst + 8].copy_from_slice(&mapped[src..src + 8]);
                    }
                }
            }
            dense
        } else {
            mapped.to_vec()
        };
        drop(mapped);
        staging.unmap();
        let asset = SdfAsset {
            bounds: self.bounds,
            resolution: self.resolution,
            signed: self.signed,
            key: self.key,
            texels,
        };
        asset.validate()?;
        Ok(asset)
    }
}
