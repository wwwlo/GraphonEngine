//! Pack sparse morph inputs for GPU vertex evaluation. No deformed vertex
//! arrays are generated on the CPU. Identical section instances share a block.
use crate::{mesh::MeshId, snapshot::RenderSnapshot};
use std::collections::HashMap;

type PoseKey = (u64, MeshId, u64);
pub(crate) type MorphHistory = HashMap<PoseKey, Vec<f32>>;
pub(crate) struct RasterMorphFrame {
    pub(crate) data: Vec<f32>,
    pub(crate) blocks: Vec<(u32, f32)>,
}
pub(crate) fn prepare(
    snapshot: &RenderSnapshot,
    count: usize,
    history_valid: bool,
    history: &mut MorphHistory,
    max_matrices: u64,
) -> RasterMorphFrame {
    // This is the physical matrix-slot count (including compact remap headers),
    // not the sum of logical joint counts. Morph blocks follow this exact prefix.
    let skin_slots = snapshot.skin_palette.len().max(1);
    let mut frame = RasterMorphFrame {
        data: Vec::new(),
        blocks: vec![(0, 0.0); count],
    };
    let mut current = HashMap::new();
    let mut cache = HashMap::new();
    for (i, inst) in snapshot.instances.iter().take(count).enumerate() {
        let asset = snapshot.meshes.asset(inst.mesh);
        let Some(morph) = &asset.morphs else {
            continue;
        };
        let key = (inst.object_id, inst.mesh, asset.generation);
        if let Some(&block) = cache.get(&key) {
            frame.blocks[i] = block;
            continue;
        }
        let weights = inst.morph_weights.as_slice();
        let old = if history_valid {
            history.get(&key).map(Vec::as_slice).unwrap_or(weights)
        } else {
            weights
        };
        if weights.iter().chain(old).any(|w| !w.is_finite()) {
            continue;
        }
        current.insert(key, weights.to_vec());
        let active = morph.names.iter().enumerate().any(|(i, _)| {
            weights.get(i).copied().unwrap_or(0.0) != 0.0
                || old.get(i).copied().unwrap_or(0.0) != 0.0
        });
        if !active {
            continue;
        }
        let vertices = asset.cpu.vertices.len();
        let mut rows = vec![Vec::<[f32; 4]>::new(); vertices];
        for (channel, targets) in [&morph.deltas, &morph.normal_deltas, &morph.tangent_deltas]
            .into_iter()
            .enumerate()
        {
            for (target, deltas) in targets.iter().enumerate() {
                let w = weights.get(target).copied().unwrap_or(0.0);
                let prev = old.get(target).copied().unwrap_or(0.0);
                if w == 0.0 && prev == 0.0 {
                    continue;
                }
                for &(index, delta) in deltas {
                    if delta.iter().any(|d| !d.is_finite()) {
                        continue;
                    }
                    if let Some(row) = rows.get_mut(index as usize) {
                        row.extend([
                            [delta[0], delta[1], delta[2], w],
                            [prev, channel as f32, 0.0, 0.0],
                        ]);
                    }
                }
            }
        }
        let words = 1 + vertices + rows.iter().map(Vec::len).sum::<usize>();
        let matrices = words.div_ceil(4);
        let base = skin_slots + frame.data.len() / 16;
        if base as u64 + matrices as u64 > max_matrices
            || base >= 1 << 27
            || words > u32::MAX as usize
        {
            log::warn!("Raster morph block exceeds palette capacity");
            continue;
        }
        let start = frame.data.len();
        frame.data.resize(start + matrices * 16, 0.0);
        frame.data[start] = f32::from_bits(vertices as u32);
        let mut entry = 1 + vertices;
        for (vertex, row) in rows.iter().enumerate() {
            let row_offset = start + (1 + vertex) * 4;
            frame.data[row_offset] = f32::from_bits(entry as u32);
            frame.data[row_offset + 1] = f32::from_bits((row.len() / 2) as u32);
            for item in row {
                let offset = start + entry * 4;
                frame.data[offset..offset + 4].copy_from_slice(item);
                entry += 1;
            }
        }
        let inflate = crate::raytracing::morph_bounds(&asset.cpu, Some(morph), weights)
            .map(|(lo, hi)| {
                let low = (glam::Vec3::from(asset.aabb_min) - lo).max(glam::Vec3::ZERO);
                let high = (hi - glam::Vec3::from(asset.aabb_max)).max(glam::Vec3::ZERO);
                low.max(high).length()
            })
            .unwrap_or(f32::INFINITY);
        let block = (base as u32, inflate);
        cache.insert(key, block);
        frame.blocks[i] = block;
    }
    *history = current;
    frame
}
