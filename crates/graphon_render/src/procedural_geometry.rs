//! Compact procedural plant descriptors and offline meshlet construction.
//!
//! A plant is a parametric GPU record, not a CPU array of generated vertices.
//! Meshlet indices reference the *existing* mesh vertex data and are built
//! only when source geometry changes, never during frame preparation.
use std::collections::HashMap;

use crate::mesh::{CpuMesh, MeshSurface};

/// Stable 80-byte GPU storage ABI (five WGSL vec4 words).
/// All positions and lengths are in the asset's local coordinate space.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProceduralPlant {
    /// Local root.xyz and plant height.
    pub root_height: [f32; 4],
    /// Normalized quaternion xyzw.
    pub rotation: [f32; 4],
    /// Width, curvature, bend stiffness, leaf variation.
    pub shape: [f32; 4],
    /// Wind strength, gust amplitude, frequency and phase.
    pub wind: [f32; 4],
    /// Species kind, material ID, deterministic seed and mesh variant ID.
    pub identity: [u32; 4],
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProceduralKind {
    Blade = 0,
    Clump = 1,
    Leaf = 2,
    Billboard = 3,
    MeshVariant = 4,
}

impl ProceduralPlant {
    /// The five vec4 words match a WGSL storage-array element, with no
    /// implicit host-side padding or per-frame mesh expansion.
    pub const GPU_BYTES: usize = 80;

    pub fn is_valid(&self) -> bool {
        self.root_height.iter().all(|v| v.is_finite())
            && self.rotation.iter().all(|v| v.is_finite())
            && self.shape.iter().all(|v| v.is_finite())
            && self.wind.iter().all(|v| v.is_finite())
            && self.root_height[3] > 0.0
            && self.shape[0] > 0.0
            && self.shape[2] >= 0.0
            && self.identity[0] <= ProceduralKind::MeshVariant as u32
            && self.rotation.iter().map(|x| x * x).sum::<f32>() > 1e-10
    }
}

/// 64-byte GPU meshlet descriptor. Offsets index shared local-vertex-ID and
/// packed local-triangle-index streams, NOT a second vertex attribute buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeshletDescriptor {
    /// local_vertex_offset/count, triangle_offset/count.
    pub ranges: [u32; 4],
    /// Local bounding sphere xyz/radius, conservatively rounded out.
    pub sphere: [f32; 4],
    /// Unit normal-cone axis.xyz and minimum axis-to-triangle dot.
    /// w=-1 disables cone rejection (two-sided, degenerate, divergent normals).
    pub cone: [f32; 4],
    /// LOD, material group, flags and reserved.
    pub metadata: [u32; 4],
}

pub const MAX_MESHLET_VERTICES: usize = 64;
pub const MAX_MESHLET_TRIANGLES: usize = 124;

/// A stream can be uploaded once with the corresponding MeshAsset generation.
/// It contains references to canonical vertices rather than copied vertices.
#[derive(Clone, Debug, Default)]
pub struct MeshletStream {
    pub meshlets: Vec<MeshletDescriptor>,
    pub local_vertex_ids: Vec<u32>,
    /// Three 8-bit local vertex indices per u32 (high byte unused).
    pub packed_triangles: Vec<u32>,
}

impl MeshletStream {
    pub fn gpu_bytes(&self) -> u64 {
        (self.meshlets.len() * std::mem::size_of::<MeshletDescriptor>()
            + (self.local_vertex_ids.len() + self.packed_triangles.len()) * 4) as u64
    }

    pub fn total_triangles(&self) -> u64 {
        self.meshlets.iter().map(|m| m.ranges[3] as u64).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshletBuildError {
    NonTriangleIndexCount,
    InvalidSurface,
    InvalidVertexIndex,
    NonFiniteVertex,
    IndexSpaceExhausted,
}

struct Pending {
    ids: Vec<u32>,
    lookup: HashMap<u32, u8>,
    triangles: Vec<[u8; 3]>,
}

impl Pending {
    fn new() -> Self {
        Self {
            ids: Vec::with_capacity(MAX_MESHLET_VERTICES),
            lookup: HashMap::with_capacity(MAX_MESHLET_VERTICES),
            triangles: Vec::with_capacity(MAX_MESHLET_TRIANGLES),
        }
    }

    fn additional_vertices(&self, tri: &[u32; 3]) -> usize {
        tri.iter()
            .enumerate()
            .filter(|(i, v)| !self.lookup.contains_key(*v) && !tri[..*i].contains(*v))
            .count()
    }

    fn push(&mut self, tri: &[u32; 3]) {
        let mut local = [0u8; 3];
        for (i, &id) in tri.iter().enumerate() {
            local[i] = if let Some(&v) = self.lookup.get(&id) {
                v
            } else {
                let v = self.ids.len() as u8;
                self.ids.push(id);
                self.lookup.insert(id, v);
                v
            };
        }
        self.triangles.push(local);
    }

    fn flush(
        &mut self,
        mesh: &CpuMesh,
        lod: u32,
        material: u32,
        two_sided: bool,
        wind_padding: f32,
        out: &mut MeshletStream,
    ) -> Result<(), MeshletBuildError> {
        if self.triangles.is_empty() {
            return Ok(());
        }
        let offset_v = u32::try_from(out.local_vertex_ids.len())
            .map_err(|_| MeshletBuildError::IndexSpaceExhausted)?;
        let offset_t = u32::try_from(out.packed_triangles.len())
            .map_err(|_| MeshletBuildError::IndexSpaceExhausted)?;
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for &id in &self.ids {
            let pos = &mesh.vertices[id as usize][..3];
            for axis in 0..3 {
                min[axis] = min[axis].min(pos[axis]);
                max[axis] = max[axis].max(pos[axis]);
            }
        }
        let center = [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ];
        let mut radius_sq = 0.0f32;
        for &id in &self.ids {
            let p = &mesh.vertices[id as usize];
            let dsq = (0..3).map(|i| (p[i] - center[i]).powi(2)).sum::<f32>();
            radius_sq = radius_sq.max(dsq);
        }
        // Wind/deformation padding is an explicit authoring bound. It must
        // cover maximum bending, not only the current frame displacement.
        let radius = (radius_sq.sqrt() + wind_padding).max(0.0) * (1.0 + 1e-5) + 1e-5;
        let mut normal_sum = [0.0f32; 3];
        let mut normals = Vec::with_capacity(self.triangles.len());
        let mut cone_valid = !two_sided;
        for tri in &self.triangles {
            let a = mesh.vertices[self.ids[tri[0] as usize] as usize];
            let b = mesh.vertices[self.ids[tri[1] as usize] as usize];
            let c = mesh.vertices[self.ids[tri[2] as usize] as usize];
            let e0 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let e1 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                e0[1] * e1[2] - e0[2] * e1[1],
                e0[2] * e1[0] - e0[0] * e1[2],
                e0[0] * e1[1] - e0[1] * e1[0],
            ];
            let length = cross.iter().map(|x| x * x).sum::<f32>().sqrt();
            if !length.is_finite() || length < 1e-10 {
                cone_valid = false;
                continue;
            }
            normal_sum.iter_mut().zip(cross).for_each(|(n, x)| *n += x);
            normals.push(cross.map(|x| x / length));
        }
        let normal_len = normal_sum.iter().map(|x| x * x).sum::<f32>().sqrt();
        let mut cone = [0.0, 0.0, 1.0, -1.0];
        if cone_valid && normal_len > 1e-8 && normal_len.is_finite() {
            let axis = normal_sum.map(|x| x / normal_len);
            let min_dot = normals
                .iter()
                .map(|n| (0..3).map(|i| n[i] * axis[i]).sum::<f32>())
                .fold(1.0f32, f32::min);
            // Backface cones are valid only within a single hemisphere.
            if min_dot > 0.0 {
                cone = [axis[0], axis[1], axis[2], (min_dot - 1e-5).max(0.0)];
            }
        }
        out.meshlets.push(MeshletDescriptor {
            ranges: [
                offset_v,
                self.ids.len() as u32,
                offset_t,
                self.triangles.len() as u32,
            ],
            sphere: [center[0], center[1], center[2], radius],
            cone,
            // Flags: bit 0 two-sided, bit 1 deformed. Cone rejection
            // is unsafe whenever normals can change after import.
            metadata: [
                lod,
                material,
                u32::from(two_sided) | (u32::from(wind_padding > 0.0) << 1),
                0,
            ],
        });
        out.local_vertex_ids.extend_from_slice(&self.ids);
        out.packed_triangles.extend(
            self.triangles
                .iter()
                .map(|t| u32::from(t[0]) | (u32::from(t[1]) << 8) | (u32::from(t[2]) << 16)),
        );
        self.ids.clear();
        self.lookup.clear();
        self.triangles.clear();
        Ok(())
    }
}

/// Meshlet construction occurs on source-mesh import/change, never in the
/// render-frame loop. Every triangle belongs to exactly one meshlet and
/// material/LOD grouping is preserved. No CPU copies of vertex attributes.
pub fn build_meshlets(
    mesh: &CpuMesh,
    surfaces: &[MeshSurface],
    lod: u32,
    two_sided: bool,
    max_wind_displacement: f32,
) -> Result<MeshletStream, MeshletBuildError> {
    if mesh.indices.len() % 3 != 0 {
        return Err(MeshletBuildError::NonTriangleIndexCount);
    }
    if !max_wind_displacement.is_finite() || max_wind_displacement < 0.0 {
        return Err(MeshletBuildError::NonFiniteVertex);
    }
    let mut stream = MeshletStream::default();
    let mut pending = Pending::new();
    let groups: Vec<(usize, usize)> = if surfaces.is_empty() {
        vec![(0, mesh.indices.len())]
    } else {
        surfaces
            .iter()
            .map(|s| (s.first_index as usize, s.index_count as usize))
            .collect()
    };
    for (material, (start, count)) in groups.into_iter().enumerate() {
        let end = start
            .checked_add(count)
            .ok_or(MeshletBuildError::InvalidSurface)?;
        if start % 3 != 0 || count % 3 != 0 || end > mesh.indices.len() {
            return Err(MeshletBuildError::InvalidSurface);
        }
        for tri in mesh.indices[start..end].chunks_exact(3) {
            let tri = [tri[0], tri[1], tri[2]];
            for &id in &tri {
                let Some(v) = mesh.vertices.get(id as usize) else {
                    return Err(MeshletBuildError::InvalidVertexIndex);
                };
                if !v[..3].iter().all(|x| x.is_finite()) {
                    return Err(MeshletBuildError::NonFiniteVertex);
                }
            }
            if pending.triangles.len() == MAX_MESHLET_TRIANGLES
                || pending.ids.len() + pending.additional_vertices(&tri) > MAX_MESHLET_VERTICES
            {
                pending.flush(
                    mesh,
                    lod,
                    material as u32,
                    two_sided,
                    max_wind_displacement,
                    &mut stream,
                )?;
            }
            pending.push(&tri);
        }
        pending.flush(
            mesh,
            lod,
            material as u32,
            two_sided,
            max_wind_displacement,
            &mut stream,
        )?;
    }
    Ok(stream)
}

/// Native mesh shaders are **never** declared active from an adapter feature
/// bit alone. A fully validated per-pass mesh pipeline must be bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshShaderCapability {
    pub adapter_supports: bool,
    pub device_enabled: bool,
    pub active: bool,
    pub fallback_reason: &'static str,
}

impl MeshShaderCapability {
    pub fn detect(
        backend: wgpu::Backend,
        adapter_features: wgpu::Features,
        device_features: wgpu::Features,
        pipeline_verified: bool,
    ) -> Self {
        let backend_supported = matches!(backend, wgpu::Backend::Vulkan | wgpu::Backend::Dx12);
        let adapter_supports = backend_supported
            && adapter_features.contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
        let device_enabled =
            adapter_supports && device_features.contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
        let active = device_enabled && pipeline_verified;
        let fallback_reason = if active {
            ""
        } else if !backend_supported {
            "backend_not_supported"
        } else if !adapter_supports {
            "adapter_mesh_shader_feature_missing"
        } else if !device_enabled {
            "experimental_feature_not_enabled_on_device"
        } else {
            "native_pipeline_not_validated"
        };
        Self {
            adapter_supports,
            device_enabled,
            active,
            fallback_reason,
        }
    }
}

/// Optional compute culler for GPU-generated meshlet/Object candidate pairs.
/// The caller keeps its existing indirect draw path as the fallback and may
/// consume `visible` only after a successful encode. A capacity error skips
/// culling rather than silently dropping visible geometry.
pub struct MeshletGpuCuller {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    uniforms: wgpu::Buffer,
    counters: wgpu::Buffer,
}

impl MeshletGpuCuller {
    pub fn new(device: &wgpu::Device) -> Option<Self> {
        if device.limits().max_storage_buffers_per_shader_stage < 5 {
            return None;
        }
        let storage = |binding: u32, read_only: bool, size: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let entries = [
            storage(0, true, 8),
            storage(1, true, 64),
            storage(2, true, crate::resources::INSTANCE_RECORD_SIZE),
            storage(3, false, 8),
            storage(4, false, 8),
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(128),
                },
                count: None,
            },
        ];
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("meshlet culling layout"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("meshlet culling pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let source =
            crate::resources::resolve_imports(include_str!("../../../shaders/meshlet_cull.wgsl"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("meshlet culling shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("meshlet GPU culling"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_meshlet_cull"),
            compilation_options: Default::default(),
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("meshlet culling view"),
            size: 128,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let counters = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("meshlet visible and overflow counters"),
            size: 8,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Some(Self {
            layout,
            pipeline,
            uniforms,
            counters,
        })
    }

    pub fn counters(&self) -> &wgpu::Buffer {
        &self.counters
    }

    /// Requires GPU storage buffers: candidates (8 B/row), descriptors (64
    /// B/row), canonical objects (336 B/row), output (8 B/row). Camera planes
    /// are world-space; unnormalized planes are handled conservatively.
    ///
    /// Dispatch is bounded to one hardware dimension. If it cannot fit, no
    /// compute pass is encoded; the caller must retain conventional drawing.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        candidates: &wgpu::Buffer,
        meshlets: &wgpu::Buffer,
        objects: &wgpu::Buffer,
        visible: &wgpu::Buffer,
        candidate_count: u32,
        visible_capacity: u32,
        frustum_planes: [[f32; 4]; 6],
        camera_position: [f32; 3],
    ) -> bool {
        if candidate_count == 0 {
            return false;
        }
        if visible_capacity < candidate_count
            || candidate_count.div_ceil(64) > device.limits().max_compute_workgroups_per_dimension
            || u64::from(candidate_count) * 8 > candidates.size()
            || u64::from(visible_capacity) * 8 > visible.size()
            || !frustum_planes.iter().flatten().all(|v| v.is_finite())
            || !camera_position.iter().all(|v| v.is_finite())
        {
            return false;
        }
        let mut words = [0u32; 32];
        for (i, &v) in frustum_planes.iter().flatten().enumerate() {
            words[i] = v.to_bits();
        }
        for (i, &v) in camera_position.iter().enumerate() {
            words[24 + i] = v.to_bits();
        }
        words[28] = candidate_count;
        words[29] = visible_capacity;
        // SAFETY: u32 is a four-byte POD with no padding, and the 32-word
        // backing array remains alive for the duration of queue.write_buffer.
        let encoded = unsafe {
            std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(&words))
        };
        queue.write_buffer(&self.uniforms, 0, encoded);
        let buffers = [
            candidates,
            meshlets,
            objects,
            visible,
            &self.counters,
            &self.uniforms,
        ];
        let entries: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("meshlet culling input and compacted output"),
            layout: &self.layout,
            entries: &entries,
        });
        encoder.clear_buffer(&self.counters, 0, None);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("meshlet frustum and cone culling"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(candidate_count.div_ceil(64), 1, 1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn triangle_mesh() -> CpuMesh {
        CpuMesh {
            vertices: vec![
                [0.0; 16],
                {
                    let mut v = [0.0; 16];
                    v[0] = 1.0;
                    v
                },
                {
                    let mut v = [0.0; 16];
                    v[1] = 1.0;
                    v
                },
            ],
            indices: vec![0, 1, 2],
        }
    }

    #[test]
    fn abi_and_meshlet_triangle_parity() {
        assert_eq!(
            std::mem::size_of::<ProceduralPlant>(),
            ProceduralPlant::GPU_BYTES
        );
        assert_eq!(std::mem::size_of::<MeshletDescriptor>(), 64);
        let mesh = triangle_mesh();
        let out = build_meshlets(&mesh, &[], 2, false, 0.5).unwrap();
        assert_eq!(out.total_triangles(), 1);
        assert_eq!(out.meshlets[0].metadata, [2, 0, 2, 0]);
        assert_eq!(out.meshlets[0].ranges, [0, 3, 0, 1]);
        assert_eq!(out.packed_triangles, vec![0x0002_0100]);
        assert!(out.meshlets[0].sphere[3] > 0.5);
    }

    #[test]
    fn respects_vertex_and_triangle_caps_without_dropping_triangles() {
        let mut mesh = triangle_mesh();
        mesh.indices = (0..350).flat_map(|_| [0, 1, 2]).collect();
        let out = build_meshlets(&mesh, &[], 0, true, 0.0).unwrap();
        assert_eq!(out.total_triangles(), 350);
        assert_eq!(out.meshlets.len(), 3);
        assert!(out
            .meshlets
            .iter()
            .all(|m| m.ranges[1] <= 64 && m.ranges[3] <= 124 && m.cone[3] < 0.0));
    }

    #[test]
    fn fails_closed_on_invalid_source_but_not_on_cones() {
        let mut mesh = triangle_mesh();
        mesh.indices[2] = 9;
        assert_eq!(
            build_meshlets(&mesh, &[], 0, false, 0.0).unwrap_err(),
            MeshletBuildError::InvalidVertexIndex
        );
        mesh.indices[2] = 2;
        let out = build_meshlets(&mesh, &[], 0, true, 0.0).unwrap();
        assert_eq!(out.meshlets[0].cone[3], -1.0);
    }

    #[test]
    fn native_support_is_not_native_activation() {
        let available = wgpu::Features::EXPERIMENTAL_MESH_SHADER;
        let found =
            MeshShaderCapability::detect(wgpu::Backend::Vulkan, available, available, false);
        assert!(found.adapter_supports);
        assert!(found.device_enabled);
        assert!(!found.active);
        assert_eq!(found.fallback_reason, "native_pipeline_not_validated");
        let unavailable = MeshShaderCapability::detect(
            wgpu::Backend::Dx12,
            wgpu::Features::empty(),
            wgpu::Features::empty(),
            false,
        );
        assert_eq!(
            unavailable.fallback_reason,
            "adapter_mesh_shader_feature_missing"
        );
    }

    #[test]
    fn wgsl_meshlet_cull_parses_and_validates() {
        for (name, source) in [
            (
                "meshlet cull",
                include_str!("../../../shaders/meshlet_cull.wgsl"),
            ),
            (
                "procedural vertex pull",
                include_str!("../../../shaders/procedural_vertex_pull.wgsl"),
            ),
        ] {
            let source = crate::resources::resolve_imports(source);
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{name} WGSL parse: {}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} WGSL validation: {e}"));
        }
    }
}
