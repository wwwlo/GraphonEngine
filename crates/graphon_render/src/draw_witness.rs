//! Opt-in diagnostics of the stock deferred camera draw list. No per-frame
//! accumulation, mapping, or submission is added to the renderer.
use crate::{mesh::MeshId, resources::CullRegion, Renderer};

#[derive(Clone, Copy, Debug)]
pub enum CameraDrawArgs {
    Direct {
        index_count: u32,
        instance_count: u32,
    },
    /// Offset of a G-buffer DrawIndexedIndirect in the returned GPU buffer.
    Indirect { byte_offset: u64 },
}

impl Renderer {
    /// Enumerate the regular (early in two-phase mode) opaque PBR G-buffer
    /// commands for a single mesh. Includes emitted zero-work commands;
    /// actual visible counts require reading the indirect buffer *after* submit.
    pub fn opaque_draw_witness(
        &self,
        mesh: MeshId,
        lod_count: usize,
    ) -> (&wgpu::Buffer, Vec<CameraDrawArgs>) {
        let r = &self.resources;
        let m = mesh.0 as usize;
        let mut draws = Vec::new();
        for lod in 0..lod_count.min(crate::resources::CULL_LOD_MAX as usize) {
            if r.cull_bucket_populated(m, lod, CullRegion::Opaque) {
                draws.push(CameraDrawArgs::Indirect {
                    byte_offset: r.indirect_args_offset(m, lod, CullRegion::Opaque),
                });
            }
        }
        for g in r
            .graph_draws()
            .iter()
            .filter(|g| g.mesh == mesh.0 && g.pbr_cull().is_some())
        {
            draws.push(match r.camera_graph_indirect_offset(g, false) {
                Some(byte_offset) => CameraDrawArgs::Indirect { byte_offset },
                None => CameraDrawArgs::Direct {
                    index_count: g.index_count,
                    instance_count: g.count,
                },
            });
        }
        (r.cull_buffer(), draws)
    }
}
