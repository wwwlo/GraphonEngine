//! Experimental hardware triangle geometry query backend.
//! Standalone geometry queries and the optional material-aware live backend.
mod live;
use crate::mesh::CpuMesh;
pub use live::NativeRtStats;
pub(crate) use live::{available, trace_layouts, LiveHardwareScene};
use wgpu::util::DeviceExt;

pub const FEATURE: wgpu::Features = wgpu::Features::EXPERIMENTAL_RAY_QUERY;

#[derive(Clone, Copy, Debug)]
pub struct HardwareInstance {
    pub mesh: usize,
    pub model: glam::Mat4,
    /// 24-bit table index, not a truncated world object ID.
    pub custom_index: u32,
    pub mask: u8,
}

struct Geometry {
    blas: wgpu::Blas,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    size: wgpu::BlasTriangleGeometrySizeDescriptor,
    vertex_stride: u64,
}

impl Geometry {
    fn new(device: &wgpu::Device, cpu: &CpuMesh) -> Option<Self> {
        if !super::valid_cpu(cpu)
            || cpu.vertices.len() > u32::MAX as usize
            || cpu.indices.len() > u32::MAX as usize
        {
            return None;
        }
        if cpu.indices.len() / 3 > device.limits().max_blas_primitive_count as usize {
            return None;
        }
        let vertex_bytes = cpu.vertices.len() as u64 * 12;
        let index_bytes = cpu.indices.len() as u64 * 4;
        if vertex_bytes > device.limits().max_buffer_size
            || index_bytes > device.limits().max_buffer_size
        {
            return None;
        }
        let positions: Vec<u8> = cpu
            .vertices
            .iter()
            .flat_map(|v| v[..3].iter().flat_map(|x| x.to_ne_bytes()))
            .collect();
        let indices: Vec<u8> = cpu.indices.iter().flat_map(|i| i.to_ne_bytes()).collect();
        let buffer = |label, contents| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage: wgpu::BufferUsages::BLAS_INPUT,
            })
        };
        let size = wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: cpu.vertices.len() as u32,
            index_format: Some(wgpu::IndexFormat::Uint32),
            index_count: Some(cpu.indices.len() as u32),
            flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
        };
        let blas = device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: Some("Graphon hardware BLAS"),
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            wgpu::BlasGeometrySizeDescriptors::Triangles {
                descriptors: vec![size.clone()],
            },
        );
        Some(Self {
            blas,
            vertices: buffer("hardware positions", &positions),
            indices: buffer("hardware indices", &indices),
            size,
            vertex_stride: 12,
        })
    }
    fn build_entry(&self) -> wgpu::BlasBuildEntry<'_> {
        wgpu::BlasBuildEntry {
            blas: &self.blas,
            geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                size: &self.size,
                vertex_buffer: &self.vertices,
                first_vertex: 0,
                vertex_stride: self.vertex_stride,
                index_buffer: Some(&self.indices),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        }
    }
}

pub struct HardwareRayScene {
    geometries: Vec<Geometry>,
    tlas: wgpu::Tlas,
}

impl HardwareRayScene {
    /// Device must have been created with the experimental feature enabled.
    /// No feature requests or validation panics on unsupported devices.
    pub fn new(
        device: &wgpu::Device,
        meshes: &[&CpuMesh],
        instances: &[HardwareInstance],
    ) -> Option<Self> {
        if !device.features().contains(FEATURE)
            || meshes.is_empty()
            || instances.is_empty()
            || instances.len() > crate::snapshot::MAX_INSTANCES
            || instances.len() > device.limits().max_tlas_instance_count as usize
        {
            return None;
        }
        let geometries = meshes
            .iter()
            .map(|m| Geometry::new(device, m))
            .collect::<Option<Vec<_>>>()?;
        let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("Graphon hardware TLAS"),
            max_instances: instances.len() as u32,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                | wgpu::AccelerationStructureFlags::ALLOW_UPDATE,
            update_mode: wgpu::AccelerationStructureUpdateMode::PreferUpdate,
        });
        let mut scene = Self { geometries, tlas };
        scene.set_instances(instances)?;
        Some(scene)
    }
    pub fn set_instances(&mut self, instances: &[HardwareInstance]) -> Option<()> {
        if instances.len() > self.tlas.get().len() {
            return None;
        }
        let values = instances
            .iter()
            .map(|inst| {
                if !inst.model.is_finite()
                    || inst.model.determinant().abs() <= 1e-20
                    || inst.custom_index > 0xffffff
                {
                    return None;
                }
                let m = inst.model.transpose().to_cols_array();
                let transform = m[..12].try_into().ok()?;
                Some(wgpu::TlasInstance::new(
                    &self.geometries.get(inst.mesh)?.blas,
                    transform,
                    inst.custom_index,
                    inst.mask,
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        let size = self.tlas.get().len();
        for (i, dst) in self.tlas.get_mut_slice(0..size)?.iter_mut().enumerate() {
            *dst = values.get(i).cloned();
        }
        Some(())
    }
    pub fn encode_build(&self, encoder: &mut wgpu::CommandEncoder) {
        let entries = self
            .geometries
            .iter()
            .map(Geometry::build_entry)
            .collect::<Vec<_>>();
        encoder.build_acceleration_structures(&entries, [&self.tlas]);
    }
    /// Refit or rebuild only TLAS after moving existing geometry.
    pub fn encode_tlas(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.build_acceleration_structures(
            std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(),
            [&self.tlas],
        );
    }
    pub fn tlas(&self) -> &wgpu::Tlas {
        &self.tlas
    }
}
