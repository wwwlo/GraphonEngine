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
    ids: Buffer,
    sources: Vec<(u32, usize, Arc<Vec<u32>>)>,
    backing: [Buffer; 3],
    pub group: BindGroup,
    pub draws: Vec<(MeshId, usize, Range<u32>)>,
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
                .map(|(k, ids)| (k.mesh, k.variant, Arc::as_ptr(ids)))
                .eq(b
                    .sources
                    .iter()
                    .map(|(mesh, variant, ids)| (*mesh, *variant, Arc::as_ptr(ids))))
    });
    if same {
        return;
    }
    let sources: Vec<_> = candidates()
        .map(|(k, ids)| (k.mesh, k.variant, ids.clone()))
        .collect();
    if sources.is_empty() {
        r.probe_base = None;
        return;
    }
    let mut packed = Vec::new();
    let mut draws = Vec::with_capacity(sources.len());
    for (mesh, variant, members) in &sources {
        let start = packed.len() as u32;
        packed.extend_from_slice(members);
        draws.push((MeshId(*mesh), *variant, start..packed.len() as u32));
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
