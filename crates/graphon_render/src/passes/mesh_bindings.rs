use crate::mesh::GpuMesh;
use crate::resources::TessGpuState;

/// Whole-buffer bindings within one mesh-draw loop. Nothing survives a pass
/// boundary or an untracked draw (particles and other paths bind their own).
#[derive(Default)]
pub(super) struct MeshBindings<'a> {
    vertices: Option<&'a wgpu::Buffer>,
    skin: Option<&'a wgpu::Buffer>,
    indices: Option<&'a wgpu::Buffer>,
}

impl<'a> MeshBindings<'a> {
    pub(super) fn bind(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        gpu: &'a GpuMesh,
        tess: Option<&'a TessGpuState>,
    ) {
        let (vertices, indices) = match tess.filter(|_| gpu.skin_buffer.is_none()) {
            Some(st) if st.stage2_active => (
                st.vertex_buffer2.as_ref().expect("stage2 active vertices"),
                st.index_buffer2.as_ref().expect("stage2 active indices"),
            ),
            Some(st) => (&st.vertex_buffer, &st.index_buffer),
            None => (&gpu.vertex_buffer, &gpu.index_buffer),
        };
        if !self.vertices.is_some_and(|old| std::ptr::eq(old, vertices)) {
            pass.set_vertex_buffer(0, vertices.slice(..));
            self.vertices = Some(vertices);
        }
        if let Some(skin) = &gpu.skin_buffer {
            if !self.skin.is_some_and(|old| std::ptr::eq(old, skin)) {
                pass.set_vertex_buffer(1, skin.slice(..));
                self.skin = Some(skin);
            }
        }
        if !self.indices.is_some_and(|old| std::ptr::eq(old, indices)) {
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            self.indices = Some(indices);
        }
    }
}
