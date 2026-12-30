//! Capture-only index stream for ordinary PBR. The main GPU bins are culled for
//! the viewport and cannot describe what lies outside it. Membership is shared
//! with the persistent scene cache; the stream is uploaded only on structural changes.
use super::bucket_membership::{BucketMembership, BucketPurpose};
use crate::{
    mesh::MeshId,
    resources::{FrameResources, INSTANCE_RECORD_SIZE},
};
use std::{ops::Range, sync::Arc};
use wgpu::{BindGroup, Buffer, BufferDescriptor, BufferUsages, Device};

pub(crate) struct Batches {
    pub(super) ids: Buffer,
    sources: Vec<(u32, usize, bool, Arc<Vec<u32>>)>,
    backing: [Buffer; 3],
    pub group: BindGroup,
    pub(super) draws: Vec<(MeshId, usize, bool, Range<u32>)>,
}

impl Batches {
    /// Probes use this camera-independent LOD0 stream for every eligible stock mesh.
    /// Planar already has correct section/LOD/tessellation draws for sided meshes;
    /// supplement only the canonical stock bins missing from its graph lists.
    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        resources: &FrameResources,
        snapshot: &crate::snapshot::RenderSnapshot,
        mirror_slot: Option<usize>,
    ) {
        let only_canonical = mirror_slot.is_some();
        let cull = mirror_slot.and_then(|slot| resources.planar_cull.as_ref()?.slot(slot));
        for (draw_index, (mesh, variant, _, indices)) in self
            .draws
            .iter()
            .filter(|(_, _, also_grouped, _)| !only_canonical || !also_grouped)
            .enumerate()
        {
            let cull_mode =
                crate::resources::stock_pbr_cull(*variant).expect("stock capture bucket");
            let reverse = !crate::resources::stock_pbr_mirrored(*variant);
            let gpu = resources.mesh(*mesh);
            let flat = &resources.planar_lit_pipeline;
            let (vertex, index, range) = if let Some(tess) = resources
                .tess_state(*mesh)
                .filter(|_| only_canonical && gpu.skin_buffer.is_none())
            {
                // Capture the actual active tessellation stage, not the source triangle count.
                let (vb, ib) = if tess.stage2_active {
                    (
                        tess.vertex_buffer2
                            .as_ref()
                            .expect("active stage2 vertices"),
                        tess.index_buffer2.as_ref().expect("active stage2 indices"),
                    )
                } else {
                    (&tess.vertex_buffer, &tess.index_buffer)
                };
                let count = (tess.tris * 3 * tess.effective_n2).min(u32::MAX as u64) as u32;
                pass.set_pipeline(flat.select(cull_mode, reverse));
                (vb, ib, Some((0, count)))
            } else {
                if let Some(skin) = &gpu.skin_buffer {
                    pass.set_pipeline(
                        resources
                            .planar_lit_skinned_pipeline
                            .select(cull_mode, reverse),
                    );
                    pass.set_vertex_buffer(1, skin.slice(..));
                } else {
                    pass.set_pipeline(flat.select(cull_mode, reverse));
                }
                // A topology-changing deformable replaces BOTH buffers. Its index range
                // can be larger or smaller than the original asset's baked LOD0 range.
                let range = resources
                    .deformable_gpu
                    .draw_range(*mesh, None)
                    .or_else(|| snapshot.meshes.asset(*mesh).lod_absolute_range(0));
                (&gpu.vertex_buffer, &gpu.index_buffer, range)
            };
            let Some((first, count)) = range else {
                continue;
            };
            if let Some((gpu, slot)) = cull {
                pass.set_bind_group(2, &gpu.stock, &[slot.offset(draw_index)]);
            } else {
                pass.set_bind_group(2, &self.group, &[0]);
            }
            pass.set_vertex_buffer(0, vertex.slice(..));
            pass.set_index_buffer(index.slice(..), wgpu::IndexFormat::Uint32);
            if let Some((_, slot)) = cull {
                slot.draw(pass, draw_index);
            } else {
                pass.draw_indexed(first..first + count, 0, indices.clone());
            }
        }
    }
}

pub(super) fn prepare(
    r: &mut FrameResources,
    d: &Device,
    uploads: &mut super::FrameUploads,
    membership: &BucketMembership,
    enabled: bool,
) {
    if !enabled {
        r.probe_base = None;
        return;
    }
    let candidates = || {
        membership
            .groups()
            .filter(|(k, _)| k.purpose == BucketPurpose::CaptureBase)
    };
    let backing = [
        r.instances_buffer.clone(),
        r.skin_palette_buffer.clone(),
        r.prev_skin_palette_buffer.clone(),
    ];
    let same = r.probe_base.as_ref().is_some_and(|b| {
        b.backing == backing
            && candidates()
                .map(|(k, ids)| (k.mesh, k.variant, k.probe_base, Arc::as_ptr(ids)))
                .eq(b.sources.iter().map(|(mesh, variant, also_grouped, ids)| {
                    (*mesh, *variant, *also_grouped, Arc::as_ptr(ids))
                }))
    });
    if same {
        return;
    }
    let sources: Vec<_> = candidates()
        .map(|(k, ids)| (k.mesh, k.variant, k.probe_base, ids.clone()))
        .collect();
    if sources.is_empty() {
        r.probe_base = None;
        return;
    }
    let mut packed = Vec::new();
    let mut draws = Vec::with_capacity(sources.len());
    for (mesh, variant, also_grouped, members) in &sources {
        let start = packed.len() as u32;
        packed.extend_from_slice(members);
        draws.push((
            MeshId(*mesh),
            *variant,
            *also_grouped,
            start..packed.len() as u32,
        ));
    }
    let size = r.instances_buffer.size() / INSTANCE_RECORD_SIZE * 4;
    let ids = r
        .probe_base
        .as_ref()
        .filter(|b| b.ids.size() == size)
        .map(|b| b.ids.clone())
        .unwrap_or_else(|| {
            d.create_buffer(&BufferDescriptor {
                label: Some("reflection capture PBR indices"),
                size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
    uploads.write_buffer(&ids, 0, super::cluster_bytes(&packed));
    let group = FrameResources::build_geometry_group(
        d,
        &r.bgl_geometry,
        &backing[0],
        &ids,
        &backing[1],
        &backing[2],
    );
    r.probe_base = Some(Batches {
        ids,
        sources,
        backing,
        group,
        draws,
    });
}
