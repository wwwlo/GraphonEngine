//! A frame-local Hybrid arena retains canonical static tiers across independently
//! changing instances. Explicit query snapshots are immutable and never use this path.
use crate::{
    bvh::{self, Aabb, ProxyBvhOptions},
    mesh::MeshLibrary,
    snapshot::{InstanceSnapshots, RenderSnapshot},
    stage::{
        frame_data::{pack_proxy_range, proxy_material_words, ProxyPackingMetadata},
        terrain_sdf::Prepared,
        upload_ring::FrameUploads,
    },
};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};
use wgpu::Buffer;

/// Cumulative bytes actually written to frame-local Hybrid buffers (not frame timing
/// or total VRAM). Unrelated legacy/explicit query uploads are intentionally excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HybridGeometryCacheStats {
    pub full_rebuilds: u64,
    pub partial_updates: u64,
    pub repacked_instances: u64,
    pub bvh_rebuilds: u64,
    pub static_field_bytes_uploaded: u64,
    pub geometry_bytes_uploaded: u64,
    pub bvh_bytes_uploaded: u64,
    pub material_bytes_uploaded: u64,
    pub provenance_bytes_uploaded: u64,
}

pub(super) struct Shadow {
    scene: u64,
    meshes: Weak<MeshLibrary>,
    mesh_revision: u64,
    previous: InstanceSnapshots,
    // These are prefix + suffix only. The large immutable distance/triangle field
    // stays solely with its TerrainCache; no shadow copy, compare or upload per edit.
    words: Vec<f32>,
    ids: Vec<[u32; 2]>,
    bounds: Vec<Aabb>,
    slots: Vec<Range<usize>>,
    sphere_count: usize,
    tree_start: usize,
    field_start: usize,
    field_bytes: usize,
}

#[derive(Default)]
pub(super) struct Changes {
    geometry: Vec<Range<usize>>,
    bvh: Vec<Range<usize>>,
    materials: Vec<Range<usize>>,
    ids: Vec<Range<usize>>,
    repacked: u64,
    rebuilt_bvh: bool,
}

impl Shadow {
    pub(super) fn from_full(
        s: &RenderSnapshot,
        words: Vec<f32>,
        ids: Vec<[u32; 2]>,
        meta: ProxyPackingMetadata,
        field_bytes: usize,
    ) -> Self {
        let ns = words[0] as usize;
        let tree_start = (1 + ns + 4 * words[1] as usize) * 4;
        let field_start = tree_start + 8 * words[2] as usize;
        let mut slots = vec![0..0; s.instances.len()];
        for (prim, src) in meta.owners.into_iter().enumerate() {
            let range = &mut slots[src];
            if range.is_empty() {
                *range = prim..prim + 1;
            } else {
                debug_assert_eq!(range.end, prim);
                range.end += 1;
            }
        }
        Self {
            scene: s.scene_serial,
            meshes: Arc::downgrade(&s.meshes),
            mesh_revision: s.meshes.gpu_change_sequence(),
            previous: s.instances.clone(),
            words,
            ids,
            bounds: meta.bounds,
            slots,
            sphere_count: ns,
            tree_start,
            field_start,
            field_bytes,
        }
    }

    pub(super) fn record_full(&self, stats: &mut HybridGeometryCacheStats) {
        stats.full_rebuilds += 1;
        stats.repacked_instances += self.slots.iter().filter(|v| !v.is_empty()).count() as u64;
        stats.bvh_rebuilds += 1;
        stats.geometry_bytes_uploaded += self.tree_start as u64 * 4;
        stats.bvh_bytes_uploaded += (self.field_start - self.tree_start) as u64 * 4;
        stats.material_bytes_uploaded += (self.words.len() - self.field_start) as u64 * 4;
        stats.static_field_bytes_uploaded += self.field_bytes as u64;
        stats.provenance_bytes_uploaded += self.ids.len() as u64 * 8;
    }

    /// The caller discards the shadow and fully republishes on None. No GPU writes
    /// take place during planning, even if a structural change is discovered late.
    pub(super) fn plan(
        &mut self,
        s: &RenderSnapshot,
        terrain: Option<&Prepared>,
    ) -> Option<Changes> {
        if self.scene != s.scene_serial
            || self.previous.len() != s.instances.len()
            || !self.meshes.ptr_eq(&Arc::downgrade(&s.meshes))
            || self.mesh_revision != s.meshes.gpu_change_sequence()
        {
            return None;
        }
        let mut change = Changes::default();
        for index in 0..s.instances.len() {
            let before = &self.previous[index];
            let after = &s.instances[index];
            let included = |i: &crate::snapshot::InstanceSnapshot| {
                i.material.base_pass && (!i.sectioned || i.section == 0)
            };
            if included(before) != included(after)
                || before.mesh != after.mesh
                || before.material.forward != after.material.forward
            {
                return None;
            }
            let slots = self.slots[index].clone();
            if slots.is_empty() {
                continue;
            }
            if before.model.to_cols_array().map(f32::to_bits)
                != after.model.to_cols_array().map(f32::to_bits)
            {
                if terrain.is_some_and(|p| p.owners.contains_key(&(index as u32))) {
                    return None;
                }
                let mut meta = ProxyPackingMetadata::default();
                let (local, _, _) = pack_proxy_range(
                    s,
                    ProxyBvhOptions::runtime(),
                    None,
                    false,
                    None,
                    index..index + 1,
                    Some(&mut meta),
                    false,
                );
                if slots.len() != meta.bounds.len() {
                    return None;
                }
                let is_sphere = slots.start < self.sphere_count;
                if is_sphere != (local[0] > 0.) {
                    return None;
                }
                let offset = if is_sphere {
                    4 + 4 * slots.start
                } else {
                    4 + 4 * self.sphere_count + 16 * (slots.start - self.sphere_count)
                };
                let count = slots.len() * if is_sphere { 4 } else { 16 };
                update_words(
                    &mut self.words,
                    offset,
                    &local[4..4 + count],
                    &mut change.geometry,
                );
                for (id, new) in slots.clone().zip(meta.bounds) {
                    let old = &mut self.bounds[id];
                    if old.min.map(f32::to_bits) != new.min.map(f32::to_bits)
                        || old.max.map(f32::to_bits) != new.max.map(f32::to_bits)
                    {
                        *old = new;
                        change.rebuilt_bvh = true;
                    }
                }
                change.repacked += 1;
            }
            let material = proxy_material_words(after);
            let old_mat = proxy_material_words(before);
            if !words_equal(material.as_flattened(), old_mat.as_flattened()) {
                for id in slots.clone() {
                    let offset = self.field_start + id * 12;
                    update_words(
                        &mut self.words,
                        offset,
                        material.as_flattened(),
                        &mut change.materials,
                    );
                }
            }
            if before.object_id != after.object_id {
                let id = [after.object_id as u32, (after.object_id >> 32) as u32];
                self.ids[slots.clone()].fill(id);
                change.ids.push(slots);
            }
        }
        if change.rebuilt_bvh {
            // Canonical median/SAH ordering defines coincident-hit ties. Rebuilding
            // this small derived tier preserves that contract even for a teleport;
            // blindly refitting the old topology can select a different material.
            let tree = bvh::build_proxy_with_sphere_prefix(
                &self.bounds,
                ProxyBvhOptions::runtime(),
                self.sphere_count,
            );
            let words = tree.nodes.as_flattened();
            if words.len() != self.field_start - self.tree_start {
                return None;
            }
            update_words(&mut self.words, self.tree_start, words, &mut change.bvh);
        }
        self.previous = s.instances.clone();
        Some(change)
    }

    /// Record every copy in *this frame's* upload command buffer (also when the
    /// optional belt is off). Queue::write_buffer would run before the next
    /// submit and could change an older recorded frame prematurely.
    pub(super) fn write(
        &self,
        d: &wgpu::Device,
        uploads: &mut FrameUploads,
        arena: &Buffer,
        objects: &Buffer,
        changes: Changes,
        stats: &mut HybridGeometryCacheStats,
    ) -> Result<(), String> {
        use wgpu::util::DeviceExt;
        let mut staging_bytes = Vec::new();
        let mut operations = Vec::new();
        let mut written = [0u64; 4];
        let mut add = |tier: usize, target: &Buffer, offset: usize, bytes: &[u8]| {
            operations.push((
                target.clone(),
                offset as u64,
                staging_bytes.len() as u64,
                bytes.len() as u64,
            ));
            staging_bytes.extend_from_slice(bytes);
            written[tier] += bytes.len() as u64;
        };
        for (tier, runs, base) in [
            (0, changes.geometry, 0),
            (1, changes.bvh, 0),
            (2, changes.materials, self.field_bytes),
        ] {
            for r in merge_writes(runs) {
                add(
                    tier,
                    arena,
                    base + r.start * 4,
                    bytemuck::cast_slice(&self.words[r]),
                );
            }
        }
        for r in merge_writes(changes.ids) {
            add(3, objects, r.start * 8, bytemuck::cast_slice(&self.ids[r]));
        }
        if !operations.is_empty() {
            let from = crate::stage::sdf_clipmap::checked_gpu(d, || {
                Ok(d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Hybrid dynamic geometry patch"),
                    contents: &staging_bytes,
                    usage: wgpu::BufferUsages::COPY_SRC,
                }))
            })?;
            uploads.encode_after_upload(d, |encoder| {
                for (target, dst, src, n) in operations {
                    encoder.copy_buffer_to_buffer(&from, src, &target, dst, n);
                }
            });
        }
        stats.partial_updates += 1;
        stats.repacked_instances += changes.repacked;
        stats.bvh_rebuilds += u64::from(changes.rebuilt_bvh);
        stats.geometry_bytes_uploaded += written[0];
        stats.bvh_bytes_uploaded += written[1];
        stats.material_bytes_uploaded += written[2];
        stats.provenance_bytes_uploaded += written[3];
        Ok(())
    }
}

fn words_equal(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}

fn update_words(dst: &mut [f32], start: usize, src: &[f32], dirty: &mut Vec<Range<usize>>) {
    debug_assert!(src.len().is_multiple_of(4));
    let mut run = None;
    for (i, s) in src.chunks_exact(4).enumerate() {
        let p = start + 4 * i;
        let d = &mut dst[p..p + 4];
        if !words_equal(d, s) {
            d.copy_from_slice(s);
            run.get_or_insert(p);
        } else if let Some(first) = run.take() {
            dirty.push(first..p);
        }
    }
    if let Some(first) = run {
        dirty.push(first..start + src.len());
    }
}

/// Small discontiguous edits get exact ranges; highly fragmented changes get one
/// bounded span per tier. A span never crosses into the immutable terrain field.
fn merge_writes(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    const MAX_WRITES: usize = 96;
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        if let Some(prev) = out.last_mut().filter(|p| p.end >= r.start) {
            prev.end = prev.end.max(r.end);
        } else {
            out.push(r);
        }
    }
    if out.len() > MAX_WRITES {
        let end = out.last().unwrap().end;
        out.truncate(1);
        out[0].end = end;
    }
    out
}
