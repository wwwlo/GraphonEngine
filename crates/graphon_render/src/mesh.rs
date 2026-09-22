//! Процедурная геометрия тест-сцены (фаза 1; настоящий контент-пайплайн — позже).
//!
//! Формат вершины: position (vec3) + normal (vec3), f32, без интерливы экзотики.

use wgpu::{Buffer, BufferUsages, Device, VertexBufferLayout, VertexAttribute, VertexFormat, VertexStepMode};

/// Идентификаторы мешей — стабильные, GPU-сторона хранит их буферы.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MeshId {
    Plane,
    Cube,
    Sphere,
}

pub const MESHES: [MeshId; 3] = [MeshId::Plane, MeshId::Cube, MeshId::Sphere];

/// Число индексов каждого меша из [`MESHES`] — статическая часть
/// indirect-аргументов (см. resources::CULL_ARGS_BASE). Защищено тестом.
pub const MESH_INDEX_COUNTS: [u32; 3] = [6, 36, 4608];

/// Геометрия в CPU-памяти, готовая к загрузке.
pub struct CpuMesh {
    pub vertices: Vec<[f32; 6]>, // pos.xyz, normal.xyz
    pub indices: Vec<u32>,
}

impl CpuMesh {
    pub fn build(&self, device: &Device, label: &str) -> GpuMesh {
        use wgpu::util::DeviceExt;
        GpuMesh {
            vertex_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck_view(&self.vertices),
                usage: BufferUsages::VERTEX,
            }),
            index_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck_view(&self.indices),
                usage: BufferUsages::INDEX,
            }),
            index_count: self.indices.len() as u32,
        }
    }
}

/// &[T] → &[u8] без новых зависимостей (все поля — plain f32/u32).
fn bytemuck_view<T>(data: &[T]) -> &[u8] {
    // Безопасно: типы — repr(transparent) над POD-массивами фиксированного размера.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

pub struct GpuMesh {
    pub vertex_buffer: Buffer,
    pub index_buffer: Buffer,
    pub index_count: u32,
}

/// Vertex-буферный лейаут: pos (loc0), normal (loc1).
pub fn vertex_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: 24,
        step_mode: VertexStepMode::Vertex,
        attributes: &[
            VertexAttribute { offset: 0, shader_location: 0, format: VertexFormat::Float32x3 },
            VertexAttribute { offset: 12, shader_location: 1, format: VertexFormat::Float32x3 },
        ],
    }
}

/// Квад 1×1 в плоскости XZ с нормалью +Y (масштабируется модель-матрицей).
pub fn plane() -> CpuMesh {
    CpuMesh {
        vertices: vec![
            [-0.5, 0.0, -0.5, 0.0, 1.0, 0.0],
            [0.5, 0.0, -0.5, 0.0, 1.0, 0.0],
            [0.5, 0.0, 0.5, 0.0, 1.0, 0.0],
            [-0.5, 0.0, 0.5, 0.0, 1.0, 0.0],
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}

/// Единичный куб (ребро 1) с плоскими нормалями.
pub fn cube() -> CpuMesh {
    let positions: [[f32; 3]; 8] = [
        [-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5],
        [-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5],
    ];
    // (вершины грани, нормаль)
    let faces: [([usize; 4], [f32; 3]); 6] = [
        ([1, 0, 3, 2], [0.0, 0.0, -1.0]), // -Z
        ([4, 5, 6, 7], [0.0, 0.0, 1.0]),  // +Z
        ([0, 4, 7, 3], [-1.0, 0.0, 0.0]), // -X
        ([5, 1, 2, 6], [1.0, 0.0, 0.0]),  // +X
        ([3, 7, 6, 2], [0.0, 1.0, 0.0]),  // +Y
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]), // -Y
    ];

    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (quad, normal) in faces {
        let base = vertices.len() as u32;
        for &i in &quad {
            let p = positions[i];
            vertices.push([p[0], p[1], p[2], normal[0], normal[1], normal[2]]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    CpuMesh { vertices, indices }
}

/// UV-сфера радиуса 1 (сегменты × кольца), сглаженные нормали.
pub fn sphere(segments: u32, rings: u32) -> CpuMesh {
    let segments = segments.max(3);
    let rings = rings.max(2);
    let mut vertices = Vec::new();
    for r in 0..=rings {
        let phi = std::f32::consts::PI * r as f32 / rings as f32;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=segments {
            let theta = std::f32::consts::TAU * s as f32 / segments as f32;
            let (sin_t, cos_t) = theta.sin_cos();
            let n = [sin_p * cos_t, cos_p, sin_p * sin_t];
            vertices.push([n[0], n[1], n[2], n[0], n[1], n[2]]);
        }
    }
    let mut indices = Vec::new();
    for r in 0..rings {
        for s in 0..segments {
            let a = r * (segments + 1) + s;
            let b = a + segments + 1;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    CpuMesh { vertices, indices }
}

pub fn cpu_mesh(id: MeshId) -> CpuMesh {
    match id {
        MeshId::Plane => plane(),
        MeshId::Cube => cube(),
        MeshId::Sphere => sphere(32, 24),
    }
}

impl CpuMesh {
    pub fn index_count(&self) -> usize {
        self.indices.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meshes_are_well_formed() {
        for id in MESHES {
            let m = cpu_mesh(id);
            assert_eq!(m.indices.len() % 3, 0, "{id:?}: треугольники");
            assert!(m.index_count() >= 6);
            assert!(m
                .indices
                .iter()
                .all(|i| (*i as usize) < m.vertices.len()), "{id:?}: индексы в границах");
            assert!(m
                .vertices
                .iter()
                .all(|v| v.iter().all(|c| c.is_finite())), "{id:?}: без NaN");
        }
    }

    #[test]
    fn index_counts_match_indirect_args() {
        for (i, id) in MESHES.iter().enumerate() {
            assert_eq!(
                MESH_INDEX_COUNTS[i] as usize,
                cpu_mesh(*id).indices.len(),
                "{id:?}: расхождение с indirect-аргументами"
            );
        }
    }

    #[test]
    fn sphere_normals_are_unit() {
        let m = sphere(16, 12);
        for v in &m.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-5, "нормаль не единичная: {len}");
            // позиция совпадает с нормалью (единичная сфера)
            assert!((v[0] - v[3]).abs() < 1e-6);
        }
    }
}
