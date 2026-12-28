//! Software ray query arena appended to the legacy proxy scene.
//! Offsets are relative vec4 slots, integer fields are bit-packed u32.
use graphon_runtime_config::Key as RuntimeKey;
use std::collections::HashMap;

use glam::Vec3;

use crate::{
    anim::SkinPaletteView,
    mesh::{CpuMesh, MeshId},
    snapshot::RenderSnapshot,
    tri_bvh::{TriBvh, NODE_AXIS_LEAF},
};

mod displacement;
mod gpu_build;
mod gpu_refit;
mod gpu_tess;
pub mod hardware;
mod material_graph;
pub(crate) mod wavefront;
pub(crate) mod webray_profile;
mod wide;
pub use gpu_build::{GpuBlasBuilder, GpuBuildJob};
pub use gpu_refit::{GpuBlasRefit, GpuSkinJobs};
pub use wide::{wide_bvh_width, WideBuilder, WidePlan, WideTree};

const MAGIC: u32 = 0x47525434;
const INSTANCE_SLOTS: usize = 10;
const VERTEX_SLOTS: u32 = 4;
const END: u32 = u32::MAX;
const MAX_BAKED_DEPTH: usize = 30;
type Slot = [f32; 4];

fn bits(value: u32) -> f32 {
    f32::from_bits(value)
}
fn words(a: u32, b: u32, c: u32, d: u32) -> Slot {
    [bits(a), bits(b), bits(c), bits(d)]
}
fn bound(v: Vec3, word: u32) -> Slot {
    [v.x, v.y, v.z, bits(word)]
}

#[derive(Clone, Copy)]
struct Leaf {
    min: Vec3,
    max: Vec3,
    instance: u32,
}

fn node(arena: &mut Vec<Slot>, min: Vec3, max: Vec3, start: u32, count: u32) -> u32 {
    let offset = arena.len() as u32;
    arena.extend([bound(min, END), bound(max, start), words(count, 0, 0, 0)]);
    offset
}

// Preorder layout: the left child follows its parent and its escape link
// points to the right child. GPU traversal chooses near-first order.
fn link_escape(arena: &mut [Slot], root: u32, next: u32) {
    arena[root as usize][3] = bits(next);
}

fn emit_blas(arena: &mut Vec<Slot>, tree: &TriBvh, index: usize, tri_base: u32, depth: u32) -> u32 {
    let n = &tree.nodes[index];
    let leaf = n.axis == NODE_AXIS_LEAF;
    let root = node(
        arena,
        n.min.into(),
        n.max.into(),
        if leaf { tri_base + n.a as u32 } else { 0 },
        if leaf { n.b as u32 } else { 0 },
    );
    arena[root as usize + 2][3] = bits(depth);
    if !leaf {
        let left = emit_blas(arena, tree, n.a as usize, tri_base, depth + 1);
        let right = emit_blas(arena, tree, n.b as usize, tri_base, depth + 1);
        // Right subtree inherits the parent's escape at traversal time.
        // Set the entire rightmost chain when patching the parent below.
        link_chain(arena, left, right);
        let l = arena[left as usize + 2];
        let r = arena[right as usize + 2];
        arena[root as usize + 2][1] = bits(l[1].to_bits().min(r[1].to_bits()));
        arena[root as usize + 2][2] = bits(l[2].to_bits().max(r[2].to_bits()));
    } else {
        let ids = &tree.tri_order[n.a as usize..(n.a + n.b) as usize];
        arena[root as usize + 2][1] = bits(*ids.iter().min().expect("nonempty leaf"));
        arena[root as usize + 2][2] = bits(*ids.iter().max().expect("nonempty leaf"));
    }
    root
}

fn link_chain(arena: &mut [Slot], mut root: u32, next: u32) {
    loop {
        link_escape(arena, root, next);
        if arena[root as usize + 2][0].to_bits() != 0 {
            break;
        }
        let left = root + 3;
        root = arena[left as usize][3].to_bits();
    }
}

fn valid_tree(tree: &TriBvh, cpu: &CpuMesh) -> bool {
    let triangles = cpu.indices.len() / 3;
    if tree.nodes.is_empty() || tree.tri_order.len() != triangles {
        return false;
    }
    let mut seen = vec![false; tree.nodes.len()];
    let mut stack = vec![(0usize, 0usize)];
    let mut order_seen = vec![false; triangles];
    let mut triangle_seen = vec![false; triangles];
    while let Some((id, depth)) = stack.pop() {
        let Some(n) = tree.nodes.get(id) else {
            return false;
        };
        if depth > MAX_BAKED_DEPTH
            || seen[id]
            || !(0..3).all(|a| n.min[a].is_finite() && n.max[a].is_finite() && n.min[a] <= n.max[a])
        {
            return false;
        }
        seen[id] = true;
        if n.axis == NODE_AXIS_LEAF {
            if n.a < 0 || n.b <= 0 {
                return false;
            }
            let start = n.a as usize;
            let Some(end) = start.checked_add(n.b as usize) else {
                return false;
            };
            if end > triangles {
                return false;
            }
            for j in start..end {
                let t = tree.tri_order[j] as usize;
                if t >= triangles || order_seen[j] || triangle_seen[t] {
                    return false;
                }
                for &index in &cpu.indices[t * 3..t * 3 + 3] {
                    let vertex = cpu.vertices[index as usize];
                    if (0..3).any(|axis| vertex[axis] < n.min[axis] || vertex[axis] > n.max[axis]) {
                        return false;
                    }
                }
                order_seen[j] = true;
                triangle_seen[t] = true;
            }
        } else {
            if n.axis > 2 || n.a < 0 || n.b < 0 {
                return false;
            }
            for child in [n.a, n.b] {
                let Some(child) = tree.nodes.get(child as usize) else {
                    return false;
                };
                if (0..3).any(|axis| child.min[axis] < n.min[axis] || child.max[axis] > n.max[axis])
                {
                    return false;
                }
            }
            stack.push((n.a as usize, depth + 1));
            stack.push((n.b as usize, depth + 1));
        }
    }
    seen.into_iter().all(|v| v) && order_seen.into_iter().all(|v| v)
}

fn pack_blas(
    arena: &mut Vec<Slot>,
    cpu: &CpuMesh,
    baked: Option<&TriBvh>,
) -> Option<(u32, Vec3, Vec3)> {
    if !valid_cpu(cpu) {
        return None;
    }
    let built;
    let tree = match baked.filter(|t| valid_tree(t, cpu)) {
        Some(t) => t,
        None => {
            built = TriBvh::build(cpu);
            &built
        }
    };
    let root_bounds = tree.nodes.first()?;
    let vertex_base = arena.len() as u32;
    for v in &cpu.vertices {
        arena.extend(vertex_slots(v));
    }
    let tri_base = arena.len() as u32;
    for &tri in &tree.tri_order {
        let i = tri as usize * 3;
        arena.push(words(
            vertex_base + cpu.indices[i] * VERTEX_SLOTS,
            vertex_base + cpu.indices[i + 1] * VERTEX_SLOTS,
            vertex_base + cpu.indices[i + 2] * VERTEX_SLOTS,
            tri,
        ));
    }
    let root = emit_blas(arena, tree, 0, tri_base, 0);
    Some((root, root_bounds.min.into(), root_bounds.max.into()))
}

/// Shared static BLAS arena for offline probe baking. Primitive IDs remain
/// indices into the original material table even after GPU Morton sorting.
pub fn pack_bake_blas(
    cpu: &CpuMesh,
    tree: &TriBvh,
    max_bytes: u64,
) -> Option<(Vec<[f32; 4]>, GpuBuildJob)> {
    let estimated =
        cpu.vertices.len() as u64 * VERTEX_SLOTS as u64 + cpu.indices.len() as u64 / 3 * 7;
    if estimated > max_bytes / 16 {
        return None;
    }
    let mut arena = Vec::new();
    let (root, _, _) = pack_blas(&mut arena, cpu, Some(tree))?;
    if arena.len() as u64 * 16 > max_bytes {
        return None;
    }
    let job = GpuBuildJob {
        scene: [
            0,
            root,
            (cpu.vertices.len() * VERTEX_SLOTS as usize) as u32,
            (cpu.indices.len() / 3) as u32,
        ],
        nodes: ((arena.len() - root as usize) / 3) as u32,
        instance_base: 0,
        quality_slot: END,
        force_rebuild: true,
    };
    Some((arena, job))
}

/// Raw source geometry in original primitive order. Reserve node capacity,
/// but never construct CPU topology for the GPU-owned hierarchy.
fn pack_gpu_blas(arena: &mut Vec<Slot>, cpu: &CpuMesh) -> Option<(u32, Vec3, Vec3)> {
    if !valid_cpu(cpu) {
        return None;
    }
    let count = cpu.indices.len() / 3;
    let leaves = count.div_ceil(4);
    let nodes = leaves.checked_mul(2)?.checked_sub(1)?;
    let vertex_base = u32::try_from(arena.len()).ok()?;
    for vertex in &cpu.vertices {
        arena.extend(vertex_slots(vertex));
    }
    for (id, tri) in cpu.indices.chunks_exact(3).enumerate() {
        arena.push(words(
            vertex_base + tri[0] * VERTEX_SLOTS,
            vertex_base + tri[1] * VERTEX_SLOTS,
            vertex_base + tri[2] * VERTEX_SLOTS,
            id as u32,
        ));
    }
    // Persistent GPU quality baseline and refit counter; not a traversal node.
    arena.push([0.0; 4]);
    let root = u32::try_from(arena.len()).ok()?;
    arena.resize(arena.len().checked_add(nodes.checked_mul(3)?)?, [0.0; 4]);
    let (lo, hi) = mesh_bounds(cpu);
    Some((root, lo, hi))
}

fn emit_tlas(arena: &mut Vec<Slot>, leaves: &mut [Leaf]) -> u32 {
    emit_tlas_rec(arena, leaves, 0)
}

fn emit_tlas_rec(arena: &mut Vec<Slot>, leaves: &mut [Leaf], depth: u32) -> u32 {
    let min = leaves
        .iter()
        .fold(Vec3::splat(f32::INFINITY), |v, l| v.min(l.min));
    let max = leaves
        .iter()
        .fold(Vec3::splat(f32::NEG_INFINITY), |v, l| v.max(l.max));
    if leaves.len() == 1 {
        let root = node(arena, min, max, leaves[0].instance, 1);
        arena[root as usize + 2][3] = bits(depth);
        return root;
    }
    let root = node(arena, min, max, 0, 0);
    arena[root as usize + 2][3] = bits(depth);
    let (_, mid) = crate::sah::partition(
        leaves,
        |leaf| (leaf.min, leaf.max),
        |leaf| leaf.min * 0.5 + leaf.max * 0.5,
        depth,
        1,
        true,
    );
    let (left, right) = leaves.split_at_mut(mid);
    let l = emit_tlas_rec(arena, left, depth + 1);
    let r = emit_tlas_rec(arena, right, depth + 1);
    link_chain(arena, l, r);
    root
}

#[derive(Clone, Debug)]
struct BlasAllocation {
    start: usize,
    len: usize,
    root: u32,
    min: Vec3,
    max: Vec3,
    generation: u64,
    vertices: usize,
    triangles: usize,
    section_bounds: HashMap<(u32, u32), (Vec3, Vec3)>,
    baseline_cost: f32,
    refits: u32,
}

impl BlasAllocation {
    fn end(&self) -> usize {
        self.start + self.len
    }
}

fn section_bounds(
    asset: &crate::mesh::MeshAsset,
    lod: usize,
    cpu: &CpuMesh,
) -> HashMap<(u32, u32), (Vec3, Vec3)> {
    let count = if lod == 0 {
        asset.surfaces.len()
    } else {
        asset.lods[lod - 1].surfaces.len()
    };
    let mut bounds = HashMap::new();
    for section in 0..count {
        let Some((first, count)) = asset.lod_surface_range(lod, section) else {
            continue;
        };
        let Some(indices) = cpu
            .indices
            .get(first as usize..first as usize + count as usize)
        else {
            continue;
        };
        if indices.is_empty() {
            continue;
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for &idx in indices {
            let v = &cpu.vertices[idx as usize];
            let p = Vec3::new(v[0], v[1], v[2]);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        bounds.insert((first, count), (lo, hi));
    }
    bounds
}

fn section_bounds_ranges(
    cpu: &CpuMesh,
    ranges: &[(u32, u32)],
) -> HashMap<(u32, u32), (Vec3, Vec3)> {
    let mut bounds = HashMap::new();
    for &(first, count) in ranges {
        let Some(indices) = cpu
            .indices
            .get(first as usize..first as usize + count as usize)
        else {
            continue;
        };
        if indices.is_empty() {
            continue;
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for &idx in indices {
            let v = &cpu.vertices[idx as usize];
            let p = Vec3::new(v[0], v[1], v[2]);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        bounds.insert((first, count), (lo, hi));
    }
    bounds
}

fn xyz(slot: Slot) -> Vec3 {
    Vec3::new(slot[0], slot[1], slot[2])
}

fn vertex_slots(v: &[f32; 16]) -> [Slot; 4] {
    [
        [v[0], v[1], v[2], v[6]],
        [v[3], v[4], v[5], v[7]],
        [v[8], v[9], v[10], v[11]],
        [v[12], v[13], v[14], v[15]],
    ]
}

fn valid_cpu(cpu: &CpuMesh) -> bool {
    !cpu.indices.is_empty()
        && cpu.indices.len() % 3 == 0
        && cpu
            .indices
            .iter()
            .all(|&i| (i as usize) < cpu.vertices.len())
        && cpu.vertices.iter().all(|v| v.iter().all(|x| x.is_finite()))
}

// Translate absolute slot pointers when a BLAS moves in the geometry arena.
// Primitive IDs and END escape sentinels must not be changed.
fn relocate_blas(
    slots: &mut [Slot],
    old: usize,
    new: usize,
    root: usize,
    vertices: usize,
    triangles: usize,
    gpu_owned: bool,
) {
    let move_ptr = |word: f32| bits(word.to_bits() - old as u32 + new as u32);
    let tri_start = vertices * VERTEX_SLOTS as usize;
    for tri in &mut slots[tri_start..tri_start + triangles] {
        for index in &mut tri[..3] {
            *index = move_ptr(*index);
        }
    }
    if gpu_owned {
        // CPU mirror has no valid topology to relocate. The full dirty range
        // forces a new GPU build at the relocated address.
        slots[root - old - 1..].fill([0.0; 4]);
        return;
    }
    for n in slots[root - old..].chunks_exact_mut(3) {
        if n[0][3].to_bits() != END {
            n[0][3] = move_ptr(n[0][3]);
        }
        if n[2][0].to_bits() != 0 {
            n[1][3] = move_ptr(n[1][3]);
        }
    }
}

// Refit a changed mesh only if vertex/triangle counts and all index triples
// match the previous BLAS. The original primitive order stays intact.
fn refit_vertices(slots: &mut [Slot], alloc: &BlasAllocation, cpu: &CpuMesh) -> Option<()> {
    if !valid_cpu(cpu)
        || cpu.vertices.len() != alloc.vertices
        || cpu.indices.len() / 3 != alloc.triangles
    {
        return None;
    }
    let tri_start = alloc.vertices * VERTEX_SLOTS as usize;
    for tri in &slots[tri_start..tri_start + alloc.triangles] {
        let i = tri[3].to_bits() as usize * 3;
        for axis in 0..3 {
            if tri[axis].to_bits() as usize
                != alloc.start + cpu.indices[i + axis] as usize * VERTEX_SLOTS as usize
            {
                return None;
            }
        }
    }
    for (dst, vertex) in slots[..tri_start].chunks_exact_mut(4).zip(&cpu.vertices) {
        dst.copy_from_slice(&vertex_slots(vertex));
    }
    Some(())
}

fn refit_blas(
    slots: &mut [Slot],
    alloc: &BlasAllocation,
    cpu: &CpuMesh,
) -> Option<(Vec3, Vec3, f32)> {
    refit_vertices(slots, alloc, cpu)?;
    let local_root = alloc.root as usize - alloc.start;
    for index in (local_root..slots.len()).step_by(3).rev() {
        let count = slots[index + 2][0].to_bits() as usize;
        let (min, max) = if count == 0 {
            let left = index + 3;
            let right = slots[left][3].to_bits() as usize - alloc.start;
            (
                xyz(slots[left]).min(xyz(slots[right])),
                xyz(slots[left + 1]).max(xyz(slots[right + 1])),
            )
        } else {
            let first = slots[index + 1][3].to_bits() as usize - alloc.start;
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            for tri in first..first + count {
                for axis in 0..3 {
                    let p = xyz(slots[slots[tri][axis].to_bits() as usize - alloc.start]);
                    min = min.min(p);
                    max = max.max(p);
                }
            }
            (min, max)
        };
        slots[index] = bound(min, slots[index][3].to_bits());
        slots[index + 1] = bound(max, slots[index + 1][3].to_bits());
    }
    Some((
        xyz(slots[local_root]),
        xyz(slots[local_root + 1]),
        tlas_cost(&slots[local_root..]),
    ))
}

// Section identity is included only for material-specific displacement.
type BlasKey = (MeshId, usize, Option<(u64, Option<u32>)>);

// Zero addresses the first actual palette; it is not an unskinned sentinel.
// An empty snapshot with a default base has no authored pose.
fn active_skin<'a>(
    asset: &'a crate::mesh::MeshAsset,
    inst: &crate::snapshot::InstanceSnapshot,
    snapshot: &RenderSnapshot,
) -> Option<&'a crate::mesh::SkinAsset> {
    asset.skin.as_ref().filter(|_| {
        inst.skin_base != crate::anim::SKIN_UNBOUND
            && (inst.skin_base != 0 || !snapshot.skin_palette.is_empty())
    })
}

fn skin_view<'a>(
    skin: &crate::mesh::SkinAsset,
    inst: &crate::snapshot::InstanceSnapshot,
    snapshot: &'a RenderSnapshot,
) -> Option<SkinPaletteView<'a>> {
    SkinPaletteView::new(
        &snapshot.skin_palette,
        inst.skin_base,
        skin.skeleton.num_joints(),
    )
}

fn blas_key(
    asset: &crate::mesh::MeshAsset,
    inst: &crate::snapshot::InstanceSnapshot,
    snapshot: &RenderSnapshot,
) -> BlasKey {
    let animated = active_skin(asset, inst, snapshot).is_some()
        || (asset.morphs.is_some() && inst.morph_weights.iter().any(|&w| w != 0.0));
    // The source skin/morph attributes are indexed by LOD0 vertices.
    (
        inst.mesh,
        if animated || asset.morphs.is_some() {
            0
        } else {
            chosen_lod(asset, inst)
        },
        animated.then_some((inst.object_id, None)),
    )
}

fn pose_generation(
    asset: &crate::mesh::MeshAsset,
    inst: &crate::snapshot::InstanceSnapshot,
    snapshot: &RenderSnapshot,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    asset.generation.hash(&mut h);
    for w in &inst.morph_weights {
        w.to_bits().hash(&mut h);
    }
    if let Some(skin) = &asset.skin {
        // A map-only change can move vertices even if all retained matrices match.
        if let Some(palette) = skin_view(skin, inst, snapshot) {
            // The same bytes must not alias as a dense matrix or a remap header.
            palette.metadata().is_empty().hash(&mut h);
            for mat in palette.block() {
                for value in mat.to_cols_array() {
                    value.to_bits().hash(&mut h);
                }
            }
        }
    }
    h.finish()
}

fn morph_source(
    asset: &crate::mesh::MeshAsset,
    inst: &crate::snapshot::InstanceSnapshot,
) -> CpuMesh {
    if let Some(morphs) = &asset.morphs {
        morphs.apply(&asset.cpu, &inst.morph_weights)
    } else {
        asset.cpu.clone()
    }
}

/// A positive weighted skinning blend lies in the union of each joint's
/// transformed source bounds (scaled by the actual weight sum).
pub(crate) fn skin_bounds(
    cpu: &CpuMesh,
    skin: &crate::mesh::SkinAsset,
    palette: SkinPaletteView<'_>,
    bounds: (Vec3, Vec3),
) -> Option<(Vec3, Vec3)> {
    if skin.joints.len() != cpu.vertices.len() || skin.weights.len() != cpu.vertices.len() {
        return None;
    }
    // The view was validated against this skeleton once; don't read its
    // remap again for every vertex lane just to check the logical joint range.
    let joint_count = skin.skeleton.num_joints();
    let mut min_sum = f32::INFINITY;
    let mut max_sum = 0.0f32;
    for (joints, weights) in skin.joints.iter().zip(&skin.weights) {
        if joints
            .iter()
            .zip(weights)
            .any(|(&j, &w)| !w.is_finite() || w < 0.0 || (w != 0.0 && j as usize >= joint_count))
        {
            return None;
        }
        let sum: f32 = weights.iter().sum();
        if !sum.is_finite() {
            return None;
        }
        min_sum = min_sum.min(sum);
        max_sum = max_sum.max(sum);
    }
    let (lo, hi) = bounds;
    let mut out_lo = Vec3::splat(f32::INFINITY);
    let mut out_hi = Vec3::splat(f32::NEG_INFINITY);
    for &matrix in palette.active_matrices() {
        let (a, b) = world_bounds(matrix, lo, hi)?;
        out_lo = out_lo.min(a);
        out_hi = out_hi.max(b);
    }
    let lo = (out_lo * min_sum).min(out_lo * max_sum);
    let hi = (out_hi * min_sum).max(out_hi * max_sum);
    let pad = lo.abs().max(hi.abs()) * 1e-5 + Vec3::splat(1e-5);
    (lo.is_finite() && hi.is_finite()).then_some((lo - pad, hi + pad))
}

// Sum per-target intervals, including zero for sparse vertices. Repeated
// entries for a vertex are conservatively covered by summing signed extrema
// (not assuming imported targets contain unique indices).
pub(crate) fn morph_bounds(
    cpu: &CpuMesh,
    morphs: Option<&crate::mesh::MorphTargets>,
    weights: &[f32],
) -> Option<(Vec3, Vec3)> {
    let (mut lo, mut hi) = mesh_bounds(cpu);
    if let Some(morphs) = morphs {
        for (deltas, &weight) in morphs.deltas.iter().zip(weights) {
            if !weight.is_finite() {
                return None;
            }
            if weight == 0.0 {
                continue;
            }
            let mut per_vertex = HashMap::<u32, Vec3>::new();
            for &(index, delta) in deltas {
                if index as usize >= cpu.vertices.len() {
                    continue;
                }
                let delta = Vec3::from_array(delta);
                if !delta.is_finite() {
                    return None;
                }
                *per_vertex.entry(index).or_default() += delta;
            }
            let (a, b) = per_vertex
                .values()
                .fold((Vec3::ZERO, Vec3::ZERO), |(a, b), d| {
                    (a.min(*d * weight), b.max(*d * weight))
                });
            lo += a;
            hi += b;
        }
    }
    let pad = lo.abs().max(hi.abs()) * 1e-5 + Vec3::splat(1e-5);
    (lo.is_finite() && hi.is_finite()).then_some((lo - pad, hi + pad))
}

fn gpu_skin_source(
    asset: &crate::mesh::MeshAsset,
    inst: &crate::snapshot::InstanceSnapshot,
    snapshot: &RenderSnapshot,
) -> Option<(CpuMesh, Option<(Vec3, Vec3)>)> {
    let cpu = asset.cpu.clone();
    if !valid_cpu(&cpu) {
        return None;
    }
    let bounds = morph_bounds(&cpu, asset.morphs.as_deref(), &inst.morph_weights)?;
    let Some(skin) = active_skin(asset, inst, snapshot) else {
        return Some((cpu, Some(bounds)));
    };
    let palette = skin_view(skin, inst, snapshot)?;
    let bounds = skin_bounds(&cpu, skin, palette, bounds)?;
    Some((cpu, Some(bounds)))
}

/// Resolve the same local skeletal pose as vs_mesh_skinned. Morph deltas
/// are applied before skinning. The source asset is never mutated.
fn posed_mesh(
    asset: &crate::mesh::MeshAsset,
    inst: &crate::snapshot::InstanceSnapshot,
    snapshot: &RenderSnapshot,
) -> Option<CpuMesh> {
    let mut cpu = morph_source(asset, inst);
    if let Some(skin) = active_skin(asset, inst, snapshot) {
        if skin.joints.len() != cpu.vertices.len() || skin.weights.len() != cpu.vertices.len() {
            return None;
        }
        let palette = skin_view(skin, inst, snapshot)?;
        for ((vertex, joints), weights) in
            cpu.vertices.iter_mut().zip(&skin.joints).zip(&skin.weights)
        {
            let mut matrix = glam::Mat4::ZERO;
            for (&joint, &weight) in joints.iter().zip(weights) {
                // JOINTS in a zero-weight lane are unspecified by some importers.
                if weight != 0.0 {
                    matrix += *palette.matrix(joint as usize)? * weight;
                }
            }
            let p = (matrix * glam::Vec4::new(vertex[0], vertex[1], vertex[2], 1.0)).truncate();
            let n = matrix.transform_vector3(Vec3::new(vertex[3], vertex[4], vertex[5]));
            let t = matrix.transform_vector3(Vec3::new(vertex[8], vertex[9], vertex[10]));
            vertex[0..3].copy_from_slice(&p.to_array());
            vertex[3..6].copy_from_slice(&n.to_array());
            vertex[8..11].copy_from_slice(&t.to_array());
        }
    }
    valid_cpu(&cpu).then_some(cpu)
}

fn mesh_bounds(cpu: &CpuMesh) -> (Vec3, Vec3) {
    cpu.vertices.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(lo, hi), v| {
            let p = Vec3::new(v[0], v[1], v[2]);
            (lo.min(p), hi.max(p))
        },
    )
}

fn deformable_topology_cpu(
    asset: &crate::mesh::MeshAsset,
    topology: &crate::deformable_gpu::GpuDeformableTopology,
) -> Option<CpuMesh> {
    if topology.vertex_lineage.is_empty()
        || topology
            .vertex_lineage
            .iter()
            .any(|&source| source as usize >= asset.cpu.vertices.len())
        || topology
            .indices
            .iter()
            .any(|&index| index as usize >= topology.vertex_lineage.len())
    {
        return None;
    }
    let vertices = if let Some(sources) = &topology.vertex_sources {
        if sources.len() != topology.vertex_lineage.len() {
            return None;
        }
        let mut vertices = Vec::with_capacity(sources.len());
        for source in sources.iter() {
            if source
                .vertices
                .iter()
                .any(|&v| v as usize >= asset.cpu.vertices.len())
            {
                return None;
            }
            let mut vertex = [0.0f32; 16];
            for (index, weight) in source.vertices.iter().zip(source.weights.iter()) {
                for (attribute, value) in vertex.iter_mut().enumerate() {
                    *value += asset.cpu.vertices[*index as usize][attribute] * weight;
                }
            }
            vertices.push(vertex);
        }
        vertices
    } else {
        topology
            .vertex_lineage
            .iter()
            .map(|&source| asset.cpu.vertices[source as usize])
            .collect()
    };
    Some(CpuMesh {
        vertices,
        indices: topology.indices.to_vec(),
    })
}

/// Persistent geometry arena and transform-only TLAS cache.
/// BLAS allocations survive unrelated mesh/instance changes; only affected ranges are dirty.
#[derive(Default)]
pub(crate) struct RaySceneCache {
    keys: Vec<(BlasKey, u64)>,
    geometry: Vec<Slot>,
    blases: HashMap<BlasKey, BlasAllocation>,
    pub(crate) gpu_refit: bool,
    pub(crate) shared_vertex_count: u32,
    pub(crate) shared_history_instances: u32,
    shared_history: displacement::SharedVertexHistory,
    pub(crate) gpu_build: bool,
    refit_pipeline: Option<GpuBlasRefit>,
    build_pipeline: Option<GpuBlasBuilder>,
    wide_pipeline: Option<WideBuilder>,
    pub(crate) wide_bytes: u64,
    pub(crate) wide_width: u32,
    tess_pipeline: Option<gpu_tess::GpuTessTransfer>,
    tess_specs: HashMap<MeshId, gpu_tess::TessRaySpec>,
    // Isolated MeshIds with final per-frame GPU vertices.
    deformable_meshes: std::collections::HashSet<MeshId>,
    deformable_topologies: HashMap<MeshId, crate::deformable_gpu::GpuDeformableTopology>,
    deformable_generations: HashMap<MeshId, u64>,
    material_programs:
        HashMap<(material_graph::Variant, u64, u64, u64), Option<material_graph::MaterialGraph>>,
    material_unsupported_outputs: u32,
    material_compiled_variants: u32,
    displacement: displacement::VertexDisplacement,
    dirty_geometry: Vec<std::ops::Range<usize>>,
    topology: Vec<(u64, MeshId, usize, u32, bool)>,
    tlas: Vec<Slot>,
    tlas_force_rebuild: bool,
    section_bounds: HashMap<(u32, u32), (Vec3, Vec3)>,
    baseline_cost: f32,
    refits: u32,
    pub(crate) tail: Vec<Slot>,
    pub(crate) header: Slot,
    uploaded_geometry: Option<(u64, u64)>,
}

fn chosen_lod(asset: &crate::mesh::MeshAsset, inst: &crate::snapshot::InstanceSnapshot) -> usize {
    inst.lod_override.map_or(0, |pin| {
        usize::from(crate::simulation_mesh_lod::explicit_mesh_lod(asset, pin))
    })
}

pub(crate) fn world_bounds(model: glam::Mat4, lo: Vec3, hi: Vec3) -> Option<(Vec3, Vec3)> {
    let center = model.transform_point3((lo + hi) * 0.5);
    let extent = (hi - lo) * 0.5;
    let radius = model.x_axis.truncate().abs() * extent.x
        + model.y_axis.truncate().abs() * extent.y
        + model.z_axis.truncate().abs() * extent.z;
    let min = center - radius;
    let max = center + radius;
    (min.is_finite() && max.is_finite()).then_some((min, max))
}

fn node_area(min: Vec3, max: Vec3) -> f32 {
    let e = (max - min).max(Vec3::ZERO);
    2.0 * (e.x * e.y + e.y * e.z + e.z * e.x)
}

fn tlas_cost(nodes: &[Slot]) -> f32 {
    nodes
        .chunks_exact(3)
        .map(|n| {
            node_area(
                Vec3::new(n[0][0], n[0][1], n[0][2]),
                Vec3::new(n[1][0], n[1][1], n[1][2]),
            ) * n[2][0].to_bits().max(1) as f32
        })
        .sum()
}

fn refit_tlas(nodes: &mut [Slot], leaves: &[Leaf], instance_base: u32) {
    for index in (0..nodes.len()).step_by(3).rev() {
        let (lo, hi) = if nodes[index + 2][0].to_bits() != 0 {
            let instance = nodes[index + 1][3].to_bits();
            let leaf = leaves[((instance - instance_base) as usize) / INSTANCE_SLOTS];
            (leaf.min, leaf.max)
        } else {
            let left = index + 3;
            let right = nodes[left][3].to_bits() as usize;
            let xyz = |s: Slot| Vec3::new(s[0], s[1], s[2]);
            (
                xyz(nodes[left]).min(xyz(nodes[right])),
                xyz(nodes[left + 1]).max(xyz(nodes[right + 1])),
            )
        };
        nodes[index] = bound(lo, nodes[index][3].to_bits());
        nodes[index + 1] = bound(hi, nodes[index + 1][3].to_bits());
    }
}

impl RaySceneCache {
    pub(crate) fn set_gpu_build(&mut self, enabled: bool) {
        if self.gpu_build != enabled {
            self.gpu_build = enabled;
            self.keys.clear();
            self.blases.clear();
            self.geometry.clear();
            self.dirty_geometry.clear();
            self.topology.clear();
            self.tlas.clear();
            self.uploaded_geometry = None;
        }
    }

    pub(crate) fn stats(&self) -> crate::stage::RaySceneStats {
        if self.header[0].to_bits() != MAGIC {
            return Default::default();
        }
        crate::stage::RaySceneStats {
            blas_count: self.blases.len() as u32,
            blas_nodes: self
                .blases
                .values()
                .map(|b| ((b.end() - b.root as usize) / 3) as u64)
                .sum(),
            triangles: self.blases.values().map(|b| b.triangles as u64).sum(),
            tlas_nodes: (self.tlas.len() / 3) as u32,
            instances: self.header[3].to_bits(),
            arena_bytes: (self.geometry().len() + self.tail.len() + 1) as u64 * 16,
            material_unsupported_outputs: self.material_unsupported_outputs,
            material_compiled_variants: self.material_compiled_variants,
            displaced_instances: self.displacement.active.len() as u32,
            shared_vertex_instances: self.shared_vertex_count,
            wide_bytes: self.wide_bytes,
            wide_width: self.wide_width.max(2),
            shared_history_instances: self.shared_history_instances,
            unsupported_vertex_instances: self.displacement.unsupported_instances,
        }
    }

    fn allocate(&self, len: usize, limit: u64, excluded: BlasKey) -> Option<usize> {
        let mut spans: Vec<_> = self
            .blases
            .iter()
            .filter(|(k, _)| **k != excluded)
            .map(|(_, b)| (b.start, b.end()))
            .collect();
        spans.sort_unstable();
        let mut next = 1;
        for (start, end) in spans {
            if next + len <= start && (next + len) as u64 <= limit {
                return Some(next);
            }
            next = next.max(end);
        }
        ((next + len) as u64 <= limit).then_some(next)
    }

    fn compact_geometry(&mut self) {
        let mut order: Vec<_> = self.blases.iter().map(|(key, b)| (*key, b.start)).collect();
        order.sort_unstable_by_key(|(_, start)| *start);
        let mut next = 1;
        for (key, _) in order {
            let b = self.blases.get_mut(&key).expect("known BLAS");
            if b.start != next {
                let root = b.root as usize;
                self.geometry.copy_within(b.start..b.end(), next);
                relocate_blas(
                    &mut self.geometry[next..next + b.len],
                    b.start,
                    next,
                    root,
                    b.vertices,
                    b.triangles,
                    self.gpu_build,
                );
                b.root = (root - b.start + next) as u32;
                b.start = next;
                self.dirty_geometry.push(next..next + b.len);
            }
            next += b.len;
        }
        self.geometry.truncate(next);
    }

    pub(crate) fn configure_displacement(
        &mut self,
        device: &wgpu::Device,
        snapshot: &RenderSnapshot,
        lods: &[(u8, bool)],
        instance_records: &[f32],
        epoch: u64,
        enabled: bool,
    ) {
        self.displacement
            .configure(device, snapshot, lods, instance_records, epoch, enabled);
        let final_meshes = &self.deformable_meshes;
        self.displacement
            .active
            .retain(|index, _| !final_meshes.contains(&snapshot.instances[*index].mesh));
    }

    pub(crate) fn configure_deformable_meshes(
        &mut self,
        resources: &crate::resources::FrameResources,
    ) {
        self.deformable_meshes.clear();
        self.deformable_topologies.clear();
        self.deformable_generations.clear();
        for mesh in resources.deformable_gpu.active_meshes() {
            self.deformable_meshes.insert(mesh);
            if let Some(topology) = resources.deformable_gpu.topology(mesh) {
                self.deformable_topologies.insert(mesh, topology.clone());
            }
            if let Some(generation) = resources.deformable_gpu.topology_generation(mesh) {
                self.deformable_generations.insert(mesh, generation);
            }
        }
    }

    fn final_stream_generation(mesh_generation: u64, topology_generation: u64) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        "final GPU deformable topology".hash(&mut h);
        mesh_generation.hash(&mut h);
        topology_generation.hash(&mut h);
        h.finish()
    }

    pub(crate) fn deformable_meshes(&self) -> &std::collections::HashSet<MeshId> {
        &self.deformable_meshes
    }

    pub(crate) fn has_displacement(&self) -> bool {
        !self.displacement.active.is_empty()
    }

    fn instance_blas_key(
        &self,
        asset: &crate::mesh::MeshAsset,
        inst: &crate::snapshot::InstanceSnapshot,
        index: usize,
        snapshot: &RenderSnapshot,
    ) -> BlasKey {
        if self.deformable_meshes.contains(&inst.mesh) {
            return (inst.mesh, 0, None);
        }
        let mut key = blas_key(asset, inst, snapshot);
        if let Some(active) = self.displacement.active.get(&index) {
            key.1 = if key.2.is_some() || asset.morphs.is_some() {
                0
            } else {
                active.lod.min(asset.lod_count() - 1)
            };
            key.2 = Some((inst.object_id, Some(inst.section)));
        }
        key
    }

    fn sync_geometry(
        &mut self,
        snapshot: &RenderSnapshot,
        keys: &[(BlasKey, u64)],
        poses: &HashMap<BlasKey, &crate::snapshot::InstanceSnapshot>,
        limit: u64,
    ) -> bool {
        if limit == 0 {
            return false;
        }
        if self.geometry.is_empty() {
            self.geometry.push([0.0; 4]);
        }
        let old_len = self.geometry.len();
        let active: std::collections::HashSet<_> = keys.iter().map(|&(key, _)| key).collect();
        self.blases.retain(|key, _| active.contains(key));
        for &(key, generation) in keys {
            let (mesh, lod, pose) = key;
            if self
                .blases
                .get(&key)
                .is_some_and(|b| b.generation == generation)
            {
                continue;
            }
            let asset = snapshot.meshes.asset(mesh);
            let posed;
            let mut gpu_bounds = None;
            let tess = self
                .tess_specs
                .get(&mesh)
                .copied()
                .filter(|_| lod == 0 && pose.is_none());
            let dynamic_topology = self.deformable_topologies.get(&mesh);
            let cpu = if let Some(topology) = dynamic_topology {
                let Some(dynamic) = deformable_topology_cpu(asset, topology) else {
                    return false;
                };
                posed = dynamic;
                &posed
            } else if let Some(tess) = tess {
                // Only allocate topology on CPU. The real vertices are copied
                // from the raster tessellation output before any RT consumer.
                let Some((placeholder, bounds)) = tess.placeholder(&asset.cpu, limit) else {
                    return false;
                };
                posed = placeholder;
                gpu_bounds = Some(bounds);
                &posed
            } else if pose.is_some() && lod == 0 {
                let Some(inst) = poses.get(&key) else {
                    return false;
                };
                if self.gpu_refit {
                    let Some((mesh, bounds)) = gpu_skin_source(asset, inst, snapshot) else {
                        return false;
                    };
                    posed = mesh;
                    gpu_bounds = bounds;
                } else {
                    let Some(mesh) = posed_mesh(asset, inst, snapshot) else {
                        return false;
                    };
                    posed = mesh;
                }
                &posed
            } else {
                asset.lod_cpu(lod).expect("validated LOD")
            };
            let section_bounds_now = if let Some(topology) = dynamic_topology {
                section_bounds_ranges(cpu, topology.surface_ranges.as_ref())
            } else {
                section_bounds(asset, lod, cpu)
            };
            if gpu_bounds.is_some() && pose.is_some() {
                let inst = poses[&key];
                let mut slots = 1u64;
                if let Some(skin) = active_skin(asset, inst, snapshot) {
                    let Some(palette) = skin_view(skin, inst, snapshot) else {
                        return false;
                    };
                    slots +=
                        2 * cpu.vertices.len() as u64 + 4 * palette.active_matrices().len() as u64;
                }
                if let Some(morphs) = &asset.morphs {
                    slots += cpu.vertices.len() as u64
                        + [
                            &morphs.deltas,
                            &morphs.normal_deltas,
                            &morphs.tangent_deltas,
                        ]
                        .into_iter()
                        .flat_map(|channel| channel.iter().zip(&inst.morph_weights))
                        .filter(|(_, w)| **w != 0.0)
                        .map(|(d, _)| 2 * d.len() as u64)
                        .sum::<u64>();
                }
                if slots > limit {
                    return false;
                }
            }
            if cpu.indices.is_empty() {
                self.blases.remove(&key);
                continue;
            }
            // Refit an existing allocation when topology is unchanged. Quality
            // degradation and periodic renewal trigger the normal builder.
            // Refitting only moves vertices. A fractured mesh may have new
            // connectivity even if its vertex/index counts happen to match;
            // a topology generation change must rebuild the BLAS nodes.
            if let Some(old) = self
                .blases
                .get_mut(&key)
                .filter(|_| dynamic_topology.is_none())
            {
                if self.gpu_build || old.refits < 64 {
                    if self.gpu_build
                        && refit_vertices(&mut self.geometry[old.start..old.end()], old, cpu)
                            .is_some()
                    {
                        let (min, max) = gpu_bounds.unwrap_or_else(|| mesh_bounds(cpu));
                        old.min = min;
                        old.max = max;
                        old.generation = generation;
                        self.dirty_geometry
                            .push(old.start..old.start + old.vertices * VERTEX_SLOTS as usize);
                        continue;
                    }
                    if !self.gpu_build
                        && self.gpu_refit
                        && pose.is_some()
                        && refit_vertices(&mut self.geometry[old.start..old.end()], old, cpu)
                            .is_some()
                    {
                        let (min, max) = gpu_bounds.unwrap_or_else(|| mesh_bounds(cpu));
                        // GPU refits the internal nodes before their first consumer. CPU
                        // keeps conservative root and section bounds for TLAS construction.
                        if node_area(min, max) <= node_area(old.min, old.max) * 1.5 {
                            old.min = min;
                            old.max = max;
                            old.section_bounds = if gpu_bounds.is_some() {
                                HashMap::new()
                            } else {
                                section_bounds_now.clone()
                            };
                            old.generation = generation;
                            old.refits += 1;
                            self.dirty_geometry
                                .push(old.start..old.start + old.vertices * VERTEX_SLOTS as usize);
                            continue;
                        }
                    }
                    if !self.gpu_build && gpu_bounds.is_none() {
                        if let Some((min, max, cost)) =
                            refit_blas(&mut self.geometry[old.start..old.end()], old, cpu)
                        {
                            if cost <= old.baseline_cost * 1.5 {
                                old.min = min;
                                old.max = max;
                                old.section_bounds = if gpu_bounds.is_some() {
                                    HashMap::new()
                                } else {
                                    section_bounds_now.clone()
                                };
                                old.generation = generation;
                                old.refits += 1;
                                self.dirty_geometry.push(old.start..old.end());
                                continue;
                            }
                        }
                    }
                }
            }
            // Scratch is local to this BLAS, not the complete scene.
            let estimate = cpu.vertices.len() as u64 * VERTEX_SLOTS as u64
                + (cpu.indices.len() as u64 / 3) * 7;
            if estimate > limit {
                return false;
            }
            let mut packed = Vec::new();
            let packed_bounds = if self.gpu_build {
                if !gpu_build::scratch_fits(cpu.indices.len() / 3, limit * 16) {
                    return false;
                }
                pack_gpu_blas(&mut packed, cpu)
            } else {
                pack_blas(
                    &mut packed,
                    cpu,
                    if lod == 0 && pose.is_none() && tess.is_none() && dynamic_topology.is_none() {
                        asset.bvh.as_ref()
                    } else {
                        None
                    },
                )
            };
            let Some((root, min, max)) = packed_bounds else {
                return false;
            };
            let (min, max) = gpu_bounds.unwrap_or((min, max));
            let len = packed.len();
            let vertices = cpu.vertices.len();
            let triangles = cpu.indices.len() / 3;
            // Keep the previous slot when possible. A growing mesh can move
            // into a hole or append, without relocating unrelated BLAS.
            let mut start = self
                .blases
                .get(&key)
                .filter(|b| len <= b.len && (b.start + len) as u64 <= limit)
                .map(|b| b.start)
                .or_else(|| self.allocate(len, limit, key));
            if start.is_none() {
                self.blases.remove(&key);
                self.compact_geometry();
                start = self.allocate(len, limit, key);
            }
            let Some(start) = start else {
                return false;
            };
            let baseline_cost = if self.gpu_build {
                0.0
            } else {
                tlas_cost(&packed[root as usize..])
            };
            relocate_blas(
                &mut packed,
                0,
                start,
                root as usize,
                vertices,
                triangles,
                self.gpu_build,
            );
            if self.geometry.len() < start + len {
                self.geometry.resize(start + len, [0.0; 4]);
            }
            self.geometry[start..start + len].copy_from_slice(&packed);
            self.blases.insert(
                key,
                BlasAllocation {
                    start,
                    len,
                    root: root + start as u32,
                    min,
                    max,
                    generation,
                    vertices,
                    triangles,
                    section_bounds: if self.gpu_build || gpu_bounds.is_some() {
                        HashMap::new()
                    } else {
                        section_bounds_now.clone()
                    },
                    baseline_cost,
                    refits: 0,
                },
            );
            self.dirty_geometry.push(start..start + len);
        }
        let end = self
            .blases
            .values()
            .map(BlasAllocation::end)
            .max()
            .unwrap_or(1);
        self.geometry.truncate(end);
        // Reclaim fragmented arenas only if necessary to fit the limit.
        if self.geometry.len() as u64 > limit {
            self.compact_geometry();
        }
        if old_len != self.geometry.len() {
            self.topology.clear();
            self.tlas.clear();
        }
        self.geometry.len() as u64 <= limit
    }

    fn append_material_graphs(
        &mut self,
        snapshot: &RenderSnapshot,
        instances: &[(usize, material_graph::Variant)],
        base: u32,
        limit: u64,
        leaves: usize,
    ) {
        use std::hash::{Hash, Hasher};
        let mut programs = HashMap::new();
        self.material_unsupported_outputs = 0;
        self.material_compiled_variants = 0;
        let mut active = std::collections::HashSet::new();
        // Programs are shared across instances with the same resolved parameter/static variant.
        let frames: HashMap<_, _> = snapshot
            .surface_graphs
            .iter()
            .map(|g| (material_graph::graph_variant(g), g))
            .collect();
        for &(instance, variant) in instances {
            let pointer = *programs.entry(variant).or_insert_with(|| {
                let Some(frame) = frames.get(&variant) else {
                    return 0;
                };
                let mut h = std::collections::hash_map::DefaultHasher::new();
                for value in frame.params_page {
                    value.to_bits().hash(&mut h);
                }
                let key = (variant, frame.identity_hash, snapshot.custom_params.layout.layout_hash(), h.finish());
                active.insert(key);
                let graph = self.material_programs.entry(key).or_insert_with(|| {
                    let graph = material_graph::MaterialGraph::compile(frame, snapshot);
                    match &graph {
                        Some(g) if g.unsupported_outputs != 0 => log::warn!(
                            "RT Shader Graph {}: unsupported SurfaceOutput port mask {:#x}; using PBR fallback",
                            frame.uid, g.unsupported_outputs
                        ),
                        None => log::warn!(
                            "RT Shader Graph {}: unsupported material domain or program; using PBR fallback",
                            frame.uid
                        ),
                        _ => {}
                    }
                    graph
                });
                let Some(graph) = graph.as_ref() else {
                    self.material_unsupported_outputs += 1;
                    return 0;
                };
                self.material_unsupported_outputs += graph.unsupported_outputs.count_ones();
                self.material_compiled_variants += 1;
                if base as u64
                    + self.tail.len() as u64
                    + graph.slots() as u64
                    + leaves as u64 * if self.gpu_build { 9 } else { 6 }
                    > limit
                {
                    log::warn!("Ray-hit material graph exceeds arena budget; using PBR factors");
                    return 0;
                }
                graph.append(&mut self.tail, base)
            });
            self.tail[instance + 9][2] = bits(pointer);
        }
        self.material_programs.retain(|key, _| active.contains(key));
    }

    /// Returns false if the arena cannot be represented within the adapter limits.
    /// No incomplete triangle scene is published in that case.
    pub(crate) fn prepare(
        &mut self,
        snapshot: &RenderSnapshot,
        enabled: bool,
        max_bytes: u64,
        proxy_bytes: u64,
        bounds_only: bool,
    ) -> bool {
        let previous_header = self.header;
        self.wide_bytes = 0;
        self.wide_width = 2;
        self.header = [0.0; 4];
        self.shared_vertex_count = 0;
        self.shared_history_instances = 0;
        self.tlas_force_rebuild = true;
        self.tail.clear();
        if !enabled {
            self.uploaded_geometry = None;
            self.material_programs.clear();
            self.geometry.clear();
            self.dirty_geometry.clear();
            self.keys.clear();
            self.blases.clear();
            self.topology.clear();
            self.tlas.clear();
            return false;
        }
        let mut keys = Vec::new();
        let mut poses = HashMap::new();
        for (index, inst) in snapshot
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.material.base_pass)
        {
            if let Some(asset) = snapshot.meshes.try_asset(inst.mesh) {
                if bounds_only {
                    let dynamic = asset.skin.is_some()
                        || asset.morphs.is_some()
                        || self.displacement.active.contains_key(&index)
                        || self.tess_specs.contains_key(&inst.mesh)
                        || self.deformable_meshes.contains(&inst.mesh);
                    if !dynamic {
                        continue;
                    }
                }
                let key = self.instance_blas_key(asset, inst, index, snapshot);
                let generation = if self.deformable_meshes.contains(&inst.mesh) {
                    Self::final_stream_generation(
                        asset.generation,
                        self.deformable_generations
                            .get(&inst.mesh)
                            .copied()
                            .unwrap_or(0),
                    )
                } else if key.2.is_some() {
                    poses.insert(key, inst);
                    let generation = pose_generation(asset, inst, snapshot);
                    if let Some(active) = self.displacement.active.get(&index) {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        generation.hash(&mut h);
                        active.generation.hash(&mut h);
                        material_graph::variant(&inst.material).hash(&mut h);
                        h.finish()
                    } else {
                        generation
                    }
                } else if let Some(tess) = self.tess_specs.get(&inst.mesh).filter(|_| key.1 == 0) {
                    tess.generation(asset.generation)
                } else {
                    asset.generation
                };
                keys.push((key, generation));
            }
        }
        keys.sort_unstable_by_key(|k| (k.0 .0 .0, k.0 .1, k.0 .2, k.1));
        keys.dedup();
        if keys != self.keys || self.geometry.is_empty() {
            if !self.sync_geometry(
                snapshot,
                &keys,
                &poses,
                max_bytes.saturating_sub(proxy_bytes) / 16,
            ) {
                log::warn!("Invalid or oversized Triangle BLAS arena; GI uses proxies");
                self.keys.clear();
                self.blases.clear();
                self.geometry.clear();
                self.dirty_geometry.clear();
                self.topology.clear();
                self.tlas.clear();
                self.uploaded_geometry = None;
                return false;
            }
            self.keys = keys;
        }
        if bounds_only {
            // Occlusion needs the deformed BLAS root AABBs, not ray traversal.
            // Keep only dynamic BLAS allocations and omit instance/material
            // tails and TLAS construction entirely.
            self.tail.clear();
            self.tlas.clear();
            self.topology.clear();
            self.material_programs.clear();
            self.header = words(MAGIC, END, self.geometry.len() as u32, 0);
            return true;
        }
        let mut leaves = Vec::new();
        let mut topology = Vec::new();
        let mut graph_instances = Vec::new();
        let mut transforms = Vec::new();
        let instance_base = self.geometry.len() as u32;
        for (index, inst) in snapshot
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.material.base_pass)
        {
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let key = self.instance_blas_key(asset, inst, index, snapshot);
            let lod = key.1;
            let Some(blas) = self.blases.get(&key) else {
                continue;
            };
            let (root, lo, hi) = (blas.root, blas.min, blas.max);
            let dynamic_topology = self.deformable_topologies.get(&inst.mesh);
            let dynamic_cpu =
                dynamic_topology.and_then(|topology| deformable_topology_cpu(asset, topology));
            if dynamic_topology.is_some() && dynamic_cpu.is_none() {
                continue;
            }
            let Some(cpu) = dynamic_cpu.as_ref().or_else(|| asset.lod_cpu(lod)) else {
                continue;
            };
            let determinant = inst.model.determinant();
            if !determinant.is_finite() || determinant == 0.0 {
                continue;
            }
            let inverse = inst.model.inverse();
            if !inverse.is_finite() {
                continue;
            }
            let range = if let Some(topology) = dynamic_topology {
                if inst.sectioned {
                    topology.surface_ranges.get(inst.section as usize).copied()
                } else {
                    Some((0, cpu.indices.len() as u32))
                }
            } else if inst.sectioned {
                asset.lod_surface_range(lod, inst.section as usize)
            } else {
                Some((0, cpu.indices.len() as u32))
            };
            let Some((first, count)) = range else {
                continue;
            };
            if count == 0
                || first % 3 != 0
                || count % 3 != 0
                || first as u64 + count as u64 > cpu.indices.len() as u64
            {
                continue;
            }
            let multiplier = self
                .tess_specs
                .get(&inst.mesh)
                .filter(|_| lod == 0 && key.2.is_none())
                .map_or(1, |tess| tess.factor * tess.factor);
            let Some(first) = first.checked_mul(multiplier) else {
                continue;
            };
            let Some(count) = count.checked_mul(multiplier) else {
                continue;
            };
            if u64::from(first) + u64::from(count) > blas.triangles as u64 * 3 {
                continue;
            }
            let (lo, hi) = if inst.sectioned {
                blas.section_bounds
                    .get(&(first, count))
                    .copied()
                    .unwrap_or((lo, hi))
            } else {
                (lo, hi)
            };
            let (min, max) = if self.gpu_build {
                // GPU computes section/instance bounds after deformation.
                (Vec3::ZERO, Vec3::ZERO)
            } else {
                let Some(bounds) = world_bounds(inst.model, lo, hi) else {
                    continue;
                };
                bounds
            };
            let instance = instance_base + self.tail.len() as u32;
            if inst.material.shader != 0 {
                graph_instances.push((self.tail.len(), material_graph::variant(&inst.material)));
            }
            self.tail.extend(inverse.to_cols_array_2d());
            self.tail.push(words(
                root,
                first / 3,
                (first + count) / 3,
                inst.object_id as u32,
            ));
            let m = &inst.material;
            self.tail
                .push([m.albedo.x, m.albedo.y, m.albedo.z, m.metalness]);
            self.tail
                .push([m.emissive_intensity, m.transmission, 0.0, 0.0]);
            self.tail.push([m.roughness, m.ior, m.alpha_cutoff, 0.0]);
            self.tail.push(words(
                m.texture,
                m.texture_normal,
                m.texture_mr,
                m.texture_emissive,
            ));
            let flags = u32::from(inst.cast_shadows)
                | (u32::from(m.checker) << 1)
                | (u32::from(m.alpha_hashed) << 2);
            self.tail
                .push(words((inst.object_id >> 32) as u32, flags, 0, 0));
            leaves.push(Leaf { min, max, instance });
            if self.gpu_build {
                // Three affine rows used by the GPU to transform the actual posed BLAS bounds.
                transforms.extend_from_slice(&inst.model.transpose().to_cols_array_2d()[..3]);
            }
            topology.push((inst.object_id, inst.mesh, lod, inst.section, inst.sectioned));
        }
        self.append_material_graphs(
            snapshot,
            &graph_instances,
            instance_base,
            max_bytes.saturating_sub(proxy_bytes) / 16,
            leaves.len(),
        );
        if self.gpu_build && !leaves.is_empty() {
            self.tail.push([0.0; 4]); // Persistent TLAS quality baseline.
        }
        let tlas_start = instance_base + self.tail.len() as u32;
        let leaf_slots = if self.gpu_build { 9 } else { 6 };
        if proxy_bytes + (tlas_start as u64 + leaves.len() as u64 * leaf_slots) * 16 > max_bytes
            || (self.gpu_build
                && !leaves.is_empty()
                && !gpu_build::scratch_fits(leaves.len(), max_bytes))
        {
            log::warn!("Triangle TLAS storage limit exceeded; GI uses proxies");
            self.tail.clear();
            return false;
        }
        if leaves.is_empty() {
            self.tlas.clear();
            self.topology.clear();
        } else if self.gpu_build {
            self.tlas_force_rebuild = previous_header[0].to_bits() != MAGIC
                || previous_header[1].to_bits() != tlas_start
                || previous_header[3].to_bits() != leaves.len() as u32
                || topology != self.topology
                || self.tlas.is_empty();
            self.tlas.resize((2 * leaves.len() - 1) * 3, [0.0; 4]);
            self.topology = topology;
        } else {
            let mut rebuild = topology != self.topology || self.tlas.is_empty();
            if !rebuild {
                refit_tlas(&mut self.tlas, &leaves, instance_base);
                self.refits += 1;
                rebuild = self.refits >= 256 || tlas_cost(&self.tlas) > self.baseline_cost * 1.5;
            }
            if rebuild {
                self.tlas.clear();
                emit_tlas(&mut self.tlas, &mut leaves);
                self.baseline_cost = tlas_cost(&self.tlas);
                self.refits = 0;
            }
            self.topology = topology;
        }
        // TLAS cache uses local offsets; convert only escape pointers to arena offsets.
        for n in self.tlas.chunks_exact(3) {
            let escape = n[0][3].to_bits();
            let mut v = n[0];
            if !self.gpu_build && escape != END {
                v[3] = bits(tlas_start + escape);
            }
            self.tail.extend([v, n[1], n[2]]);
        }
        self.tail.extend(transforms);
        let root = if leaves.is_empty() { END } else { tlas_start };
        self.header = words(
            MAGIC,
            root,
            instance_base + self.tail.len() as u32,
            leaves.len() as u32,
        );
        true
    }

    fn refit_jobs(
        &self,
        base: u32,
        ranges: &[std::ops::Range<usize>],
        dynamic_only: bool,
    ) -> Vec<[u32; 4]> {
        self.blases
            .iter()
            .filter(|(key, b)| {
                (!dynamic_only || key.2.is_some())
                    && ranges
                        .iter()
                        .any(|r| r.start < b.end() - 1 && r.end > b.start - 1)
            })
            .map(|(_, b)| [base, b.root, ((b.end() - b.root as usize) / 3) as u32, 0])
            .collect()
    }

    pub(crate) fn build_jobs(
        &self,
        base: u32,
        ranges: &[std::ops::Range<usize>],
        dynamic_only: bool,
    ) -> Vec<GpuBuildJob> {
        self.blases
            .iter()
            .filter(|(key, b)| {
                (!dynamic_only
                    || key.2.is_some()
                    || (key.1 == 0 && (self.tess_specs.contains_key(&key.0)
                        || self.deformable_meshes.contains(&key.0))))
                    // A deformable/tessellated mesh updates its final vertices every
                    // frame, but does not change BLAS topology every frame.
                    // The transfer path schedules a refit on each frame; only
                    // dirty arena ranges (new allocations or topology edits)
                    // require a GPU build. Rebuilding unconditionally here
                    // stalls the cloth scene on every Play frame.
                    && ranges.iter().any(|r| {
                        r.start < b.end() - 1
                            && r.end
                                > if self.gpu_build {
                                    b.start - 1
                                } else {
                                    b.start + b.vertices * VERTEX_SLOTS as usize - 1
                                }
                    })
            })
            .map(|(_, b)| GpuBuildJob {
                scene: [
                    base,
                    b.root,
                    (b.start + b.vertices * VERTEX_SLOTS as usize) as u32,
                    b.triangles as u32,
                ],
                nodes: ((b.end() - b.root as usize) / 3) as u32,
                instance_base: 0,
                quality_slot: if self.gpu_build { b.root - 1 } else { END },
                force_rebuild: !self.gpu_build
                    || ranges.iter().any(|r| {
                        r.start < b.end() - 1
                            && r.end > b.start + b.vertices * VERTEX_SLOTS as usize - 1
                    }),
            })
            .collect()
    }

    /// Capture the exact effective tessellation factor chosen by rasterization.
    pub(crate) fn configure_tessellation(
        &mut self,
        resources: &crate::resources::FrameResources,
        enabled: bool,
    ) {
        self.tess_specs.clear();
        if enabled {
            for (&mesh, state) in &resources.tess_states {
                if self.deformable_meshes.contains(&mesh) {
                    continue;
                }
                let factor = state.factor
                    * if state.stage2_active {
                        state.factor2
                    } else {
                        1
                    };
                self.tess_specs.insert(
                    mesh,
                    gpu_tess::TessRaySpec {
                        factor,
                        inflate: state.settings.total_amplitude(),
                    },
                );
            }
        }
    }

    /// Minimal cache key for the bounds-only arena. World transforms are
    /// intentionally excluded: the bounds kernel applies the current Object.model
    /// every frame without rebuilding local BLAS data.
    pub(crate) fn occlusion_bounds_scene_key(
        &self,
        snapshot: &RenderSnapshot,
        proxy_key: u64,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        proxy_key.hash(&mut h);
        RuntimeKey::GpuBvh.enabled().hash(&mut h);
        snapshot.custom_params.layout.layout_hash().hash(&mut h);
        for (index, inst) in snapshot
            .instances
            .iter()
            .enumerate()
            .filter(|(_, inst)| inst.material.base_pass)
        {
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let dynamic = asset.skin.is_some()
                || asset.morphs.is_some()
                || self.displacement.active.contains_key(&index)
                || self.tess_specs.contains_key(&inst.mesh)
                || self.deformable_meshes.contains(&inst.mesh);
            if !dynamic {
                continue;
            }
            inst.mesh.hash(&mut h);
            inst.object_id.hash(&mut h);
            inst.lod_override.hash(&mut h);
            asset.generation.hash(&mut h);
            // A fracture may change triangle connectivity or attribute
            // lineage without changing vertex/index counts or the base
            // mesh generation. Never reuse a warm bounds-only BLAS for it.
            if self.deformable_meshes.contains(&inst.mesh) {
                self.deformable_generations.get(&inst.mesh).hash(&mut h);
                self.deformable_topologies
                    .get(&inst.mesh)
                    .map(|t| {
                        (
                            t.indices.len(),
                            t.vertex_lineage.len(),
                            t.surface_ranges.len(),
                        )
                    })
                    .hash(&mut h);
            }
            let key = self.instance_blas_key(asset, inst, index, snapshot);
            key.hash(&mut h);
            if key.2.is_some() {
                pose_generation(asset, inst, snapshot).hash(&mut h);
            }
            if let Some(active) = self.displacement.active.get(&index) {
                active.generation.hash(&mut h);
            }
        }
        h.finish()
    }

    pub(crate) fn tess_scene_key(
        &self,
        base_key: u64,
        resources: &crate::resources::FrameResources,
        frame_index: u64,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        base_key.hash(&mut h);
        let mut specs: Vec<_> = self.tess_specs.iter().collect();
        specs.sort_unstable_by_key(|(mesh, _)| mesh.0);
        for (mesh, spec) in specs {
            mesh.hash(&mut h);
            spec.factor.hash(&mut h);
            spec.inflate.to_bits().hash(&mut h);
        }
        let mut displaced: Vec<_> = self.displacement.active.iter().collect();
        displaced.sort_unstable_by_key(|(index, _)| **index);
        for (index, active) in displaced {
            index.hash(&mut h);
            active.lod.hash(&mut h);
            active.generation.hash(&mut h);
        }
        self.displacement.unsupported_instances.hash(&mut h);
        shared_deformation_enabled().hash(&mut h);
        let mut deformed: Vec<_> = self.deformable_meshes.iter().copied().collect();
        deformed.sort_unstable_by_key(|mesh| mesh.0);
        deformed.hash(&mut h);
        if !deformed.is_empty()
            || (!self.tess_specs.is_empty() && !resources.tess_jobs().is_empty())
        {
            frame_index.hash(&mut h);
        }
        h.finish()
    }

    /// Copy jobs include all active tessellated BLASes, including cached
    /// allocations whose raster output changed without a topology change.
    pub(crate) fn tess_transfer_jobs(&self, base: u32) -> Vec<(MeshId, [u32; 4], [u32; 4])> {
        self.blases
            .iter()
            .filter(|(key, _)| {
                key.1 == 0
                    && key.2.is_none()
                    && (self.tess_specs.contains_key(&key.0)
                        || self.deformable_meshes.contains(&key.0))
            })
            .map(|(key, blas)| {
                (
                    key.0,
                    [base, blas.start as u32, blas.vertices as u32, 0],
                    [
                        base,
                        blas.root,
                        ((blas.end() - blas.root as usize) / 3) as u32,
                        0,
                    ],
                )
            })
            .collect()
    }

    pub(crate) fn encode_tess_transfer(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        resources: &crate::resources::FrameResources,
        jobs: &[(MeshId, [u32; 4], [u32; 4])],
    ) {
        if jobs.is_empty() {
            return;
        }
        self.tess_pipeline
            .get_or_insert_with(|| gpu_tess::GpuTessTransfer::new(device))
            .encode(device, encoder, resources, jobs);
    }

    /// GPU TLAS consumes instance records and affine rows after the reserved tree.
    pub(crate) fn tlas_build_job(&self, base: u32) -> Option<GpuBuildJob> {
        let count = self.header[3].to_bits();
        let root = self.header[1].to_bits();
        if !self.gpu_build || self.header[0].to_bits() != MAGIC || count == 0 || root == END {
            return None;
        }
        Some(GpuBuildJob {
            scene: [base, root, u32::MAX, count],
            nodes: (self.tlas.len() / 3) as u32,
            instance_base: self.geometry.len() as u32,
            quality_slot: root - 1,
            force_rebuild: self.tlas_force_rebuild,
        })
    }

    pub(crate) fn encode_gpu_refits(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        jobs: &[[u32; 4]],
        skin: &GpuSkinJobs,
        displacement: &[(usize, [u32; 4])],
        resources: &crate::resources::FrameResources,
        snapshot: &RenderSnapshot,
        build: &[GpuBuildJob],
        occlusion_bounds: &[[u32; 4]],
        timer: Option<crate::gpu_timer::GpuTimerFrame<'_>>,
        keys: &mut crate::render_graph::PassPairKeys,
    ) {
        use crate::gpu_timer::{
            measure_prep, RT_BLAS_BUILD, RT_BLAS_REFIT, RT_DEFORM, RT_TLAS_BUILD,
        };
        let pipeline = self
            .refit_pipeline
            .get_or_insert_with(|| GpuBlasRefit::new(device));
        if !skin.is_empty() {
            measure_prep(timer, keys, encoder, RT_DEFORM, |encoder| {
                pipeline.encode_skin(device, encoder, arena, skin);
            });
        }
        if !displacement.is_empty() {
            measure_prep(timer, keys, encoder, RT_DEFORM, |encoder| {
                self.encode_displacement(device, encoder, resources, snapshot, displacement);
            });
        }
        if !jobs.is_empty() {
            measure_prep(timer, keys, encoder, RT_BLAS_REFIT, |encoder| {
                self.refit_pipeline
                    .as_ref()
                    .expect("RT refit pipeline")
                    .encode(device, encoder, arena, jobs);
            });
        }
        if !build.is_empty() {
            let builder = self
                .build_pipeline
                .get_or_insert_with(|| GpuBlasBuilder::new(device));
            let (tlas, blas): (Vec<_>, Vec<_>) = build
                .iter()
                .copied()
                .partition(|job| job.scene[2] == u32::MAX);
            if !blas.is_empty() {
                measure_prep(timer, keys, encoder, RT_BLAS_BUILD, |encoder| {
                    builder.encode(device, encoder, arena, &blas);
                });
            }
            if !tlas.is_empty() {
                measure_prep(timer, keys, encoder, RT_TLAS_BUILD, |encoder| {
                    builder.encode(device, encoder, arena, &tlas);
                });
            }
        }
        if !occlusion_bounds.is_empty() {
            measure_prep(timer, keys, encoder, RT_DEFORM, |encoder| {
                self.refit_pipeline
                    .as_ref()
                    .expect("RT refit pipeline")
                    .encode_occlusion_bounds(
                        device,
                        encoder,
                        arena,
                        resources.instances_buffer(),
                        occlusion_bounds,
                    );
            });
        }
    }

    pub(crate) fn skin_jobs(
        &self,
        snapshot: &RenderSnapshot,
        base: u32,
        ranges: &[std::ops::Range<usize>],
    ) -> GpuSkinJobs {
        let mut jobs = GpuSkinJobs::default();
        let mut seen = std::collections::HashSet::new();
        for (index, inst) in snapshot
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.material.base_pass)
        {
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let key = self.instance_blas_key(asset, inst, index, snapshot);
            if key.2.is_none() || key.1 != 0 {
                continue;
            }
            let Some(b) = self.blases.get(&key) else {
                continue;
            };
            if !ranges
                .iter()
                .any(|r| r.start < b.end() - 1 && r.end > b.start - 1)
                || !seen.insert(key)
            {
                continue;
            }
            let skin = if let Some(skin) = active_skin(asset, inst, snapshot) {
                let Some(palette) = skin_view(skin, inst, snapshot) else {
                    continue;
                };
                Some((skin, palette))
            } else {
                None
            };
            let morph = asset
                .morphs
                .as_deref()
                .map(|m| (m, inst.morph_weights.as_slice()));
            jobs.append(base, b.start as u32, b.vertices, skin, morph);
        }
        jobs
    }

    /// Dynamic instances whose exact current deformation is present in the
    /// RT arena. Jobs are consumed after skin/morph/displacement/tessellation
    /// and BLAS refit/build, so root bounds describe this frame.
    pub(crate) fn occlusion_bounds_jobs(
        &self,
        snapshot: &RenderSnapshot,
        base: u32,
    ) -> Vec<[u32; 4]> {
        snapshot
            .instances
            .iter()
            .enumerate()
            .filter(|(_, inst)| inst.material.base_pass)
            .filter_map(|(index, inst)| {
                let asset = snapshot.meshes.try_asset(inst.mesh)?;
                let dynamic = asset.skin.is_some()
                    || asset.morphs.is_some()
                    || self.displacement.active.contains_key(&index)
                    || self.tess_specs.contains_key(&inst.mesh)
                    || self.deformable_meshes.contains(&inst.mesh);
                if !dynamic {
                    return None;
                }
                let key = self.instance_blas_key(asset, inst, index, snapshot);
                let blas = self.blases.get(&key)?;
                Some([base, blas.root, index as u32, 0])
            })
            .collect()
    }

    /// CPU-side confidence bit only; the bounds themselves remain GPU-owned.
    /// Used to allow Two-Phase classification for deformation that the base
    /// mesh sphere cannot conservatively describe.
    pub(crate) fn occlusion_gpu_bounds_mask(&self, snapshot: &RenderSnapshot) -> Vec<bool> {
        snapshot
            .instances
            .iter()
            .enumerate()
            .map(|(index, inst)| {
                if !inst.material.base_pass {
                    return false;
                }
                let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                    return false;
                };
                let dynamic = asset.skin.is_some()
                    || asset.morphs.is_some()
                    || self.displacement.active.contains_key(&index)
                    || self.tess_specs.contains_key(&inst.mesh)
                    || self.deformable_meshes.contains(&inst.mesh);
                dynamic
                    && self
                        .blases
                        .contains_key(&self.instance_blas_key(asset, inst, index, snapshot))
            })
            .collect()
    }

    /// Exact generated VertexOutput coverage. This is intentionally narrower
    /// than occlusion_gpu_bounds_mask: skin/morph bounds do not prove an
    /// arbitrary raw/free vertex program conservative.
    pub(crate) fn occlusion_gpu_vertex_mask(&self, snapshot: &RenderSnapshot) -> Vec<bool> {
        let generated_vertex_graphs: std::collections::HashSet<_> = snapshot
            .surface_graphs
            .iter()
            .filter(|entry| entry.code.is_none() && entry.graph.has_vertex_deformation())
            .map(|entry| {
                (
                    entry.uid,
                    crate::shader_graph::ShaderGraph::static_hash_of(&entry.statics),
                )
            })
            .collect();
        snapshot
            .instances
            .iter()
            .enumerate()
            .map(|(index, inst)| {
                if self.deformable_meshes.contains(&inst.mesh) {
                    return self.blases.contains_key(&(inst.mesh, 0, None));
                }
                if !generated_vertex_graphs
                    .contains(&(inst.material.shader, inst.material.sg_statics_key))
                    || !self.displacement.active.contains_key(&index)
                {
                    return false;
                }
                let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                    return false;
                };
                self.blases
                    .contains_key(&self.instance_blas_key(asset, inst, index, snapshot))
            })
            .collect()
    }

    /// Re-emit only Object.bounds from persistent BLAS roots. Used on a
    /// warm RT cache because the per-frame instance upload overwrites the
    /// previous GPU-written sphere even when deformation vertices are unchanged.
    pub(crate) fn encode_occlusion_bounds_only(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        instances: &wgpu::Buffer,
        jobs: &[[u32; 4]],
    ) {
        if jobs.is_empty() {
            return;
        }
        self.refit_pipeline
            .get_or_insert_with(|| GpuBlasRefit::new(device))
            .encode_occlusion_bounds(device, encoder, arena, instances, jobs);
    }

    /// Base slot used by BLAS pointers in the uploaded shared arena.
    pub(crate) fn uploaded_arena_base(&self) -> Option<u32> {
        self.uploaded_geometry
            .and_then(|(offset, _)| u32::try_from(offset / 16).ok())
            .and_then(|slot| slot.checked_sub(1))
    }

    pub(crate) fn dirty_refit_jobs(
        &self,
        base: u32,
        ranges: &[std::ops::Range<usize>],
    ) -> Vec<[u32; 4]> {
        self.refit_jobs(base, ranges, !self.gpu_build)
    }

    pub(crate) fn wide_plan(&self, available_slots: u64) -> Option<WidePlan> {
        let width = wide_bvh_width();
        if width == 2 {
            return None;
        }
        let mut trees: Vec<_> = self
            .blases
            .values()
            .map(|b| WideTree {
                root: b.root,
                nodes: ((b.end() - b.root as usize) / 3) as u32,
            })
            .collect();
        trees.push(WideTree {
            root: self.header[1].to_bits(),
            nodes: (self.tlas.len() / 3) as u32,
        });
        WidePlan::new(width, self.header[2].to_bits(), &trees, available_slots)
    }

    pub(crate) fn encode_wide(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        base: u32,
        plan: &WidePlan,
    ) {
        self.wide_pipeline
            .get_or_insert_with(|| WideBuilder::new(device))
            .encode(device, encoder, arena, base, plan);
    }

    pub(crate) fn geometry(&self) -> &[Slot] {
        &self.geometry[1..]
    }

    /// Return merged dirty ranges relative to geometry() (which omits header).
    /// A relocated prefix or a new GPU buffer requires the full live arena.
    pub(crate) fn geometry_upload_ranges(
        &mut self,
        offset: u64,
        capacity: u64,
    ) -> Vec<std::ops::Range<usize>> {
        let key = (offset, capacity);
        let full = self.uploaded_geometry != Some(key);
        self.uploaded_geometry = Some(key);
        let mut dirty = std::mem::take(&mut self.dirty_geometry);
        let end = self.geometry.len();
        if full {
            self.tlas_force_rebuild = true;
            return if end > 1 {
                vec![0..end - 1]
            } else {
                Vec::new()
            };
        }
        dirty.sort_unstable_by_key(|r| r.start);
        let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
        for r in dirty {
            let start = r.start.max(1);
            let stop = r.end.min(end);
            if start >= stop {
                continue;
            }
            let r = start - 1..stop - 1;
            if let Some(last) = merged.last_mut() {
                if r.start <= last.end {
                    last.end = last.end.max(r.end);
                    continue;
                }
            }
            merged.push(r);
        }
        merged
    }

    /// Upload instance/material data and affine rows without overwriting a
    /// reusable GPU-owned TLAS (including its quality baseline).
    pub(crate) fn tail_upload_ranges(&self) -> Vec<std::ops::Range<usize>> {
        if !self.gpu_build || self.tlas_force_rebuild || self.header[3].to_bits() == 0 {
            return if self.tail.is_empty() {
                Vec::new()
            } else {
                vec![0..self.tail.len()]
            };
        }
        let root = self.header[1].to_bits() as usize - self.geometry.len();
        vec![0..root - 1, root + self.tlas.len()..self.tail.len()]
    }

    pub(crate) fn invalidate_upload(&mut self) {
        self.uploaded_geometry = None;
        self.reset_shared_history();
    }
}

/// Runtime selection. Hardware ray queries are deliberately not advertised
/// until a separate backend can be implemented and validated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RayTracingBackend {
    #[default]
    Proxy,
    SoftwareTriangles,
}

impl RayTracingBackend {
    pub const ALL: [Self; 2] = [Self::Proxy, Self::SoftwareTriangles];
    pub fn label(self) -> &'static str {
        match self {
            Self::Proxy => "Proxy BVH",
            Self::SoftwareTriangles => "Software triangles",
        }
    }
    /// Legacy automation override; normal editor runs use the persisted choice.
    pub fn resolved(self) -> Self {
        match RuntimeKey::TriangleGi.external() {
            Some(graphon_runtime_config::Value::Bool(true)) => Self::SoftwareTriangles,
            Some(graphon_runtime_config::Value::Bool(false)) => Self::Proxy,
            _ => self,
        }
    }
    pub fn uses_triangles(self) -> bool {
        self.resolved() == Self::SoftwareTriangles
    }
}

/// Standalone query scene with an empty legacy proxy prefix. Useful for
/// compute consumers and GPU parity fixtures using the same arena builder.
pub fn pack_query_scene(snapshot: &RenderSnapshot, max_bytes: u64) -> Option<Vec<[f32; 4]>> {
    pack_query_scene_with_refit_jobs(snapshot, max_bytes).map(|(packed, _)| packed)
}

/// Standalone CPU-valid arena and GPU refit jobs for compute tests/consumers.
pub fn pack_query_scene_with_refit_jobs(
    snapshot: &RenderSnapshot,
    max_bytes: u64,
) -> Option<(Vec<Slot>, Vec<[u32; 4]>)> {
    let mut scene = RaySceneCache::default();
    if !scene.prepare(snapshot, true, max_bytes, 16, false) {
        return None;
    }
    let mut packed = vec![[0.0, 0.0, 0.0, 1.0], scene.header];
    packed.extend_from_slice(scene.geometry());
    packed.extend_from_slice(&scene.tail);
    let jobs = scene.refit_jobs(1, &[0..scene.geometry().len()], false);
    Some((packed, jobs))
}

/// Scene with source vertices and pending GPU skin/refit jobs.
pub fn pack_query_scene_gpu(
    snapshot: &RenderSnapshot,
    max_bytes: u64,
) -> Option<(Vec<Slot>, Vec<[u32; 4]>, GpuSkinJobs, Vec<GpuBuildJob>)> {
    let mut scene = RaySceneCache {
        gpu_refit: true,
        gpu_build: true,
        ..Default::default()
    };
    if !scene.prepare(snapshot, true, max_bytes, 16, false) {
        return None;
    }
    let mut packed = vec![[0.0, 0.0, 0.0, 1.0], scene.header];
    packed.extend_from_slice(scene.geometry());
    packed.extend_from_slice(&scene.tail);
    let ranges = [0..scene.geometry().len()];
    let jobs = Vec::new(); // No CPU-built nodes exist to refit before the first build.
    let skin = scene.skin_jobs(snapshot, 1, &ranges);
    let mut build = scene.build_jobs(1, &ranges, false);
    build.extend(scene.tlas_build_job(1));
    Some((packed, jobs, skin, build))
}

/// Separate content key includes non-primary material sections and LODs.
pub(crate) fn scene_key(snapshot: &RenderSnapshot, proxy_key: u64, enabled: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    proxy_key.hash(&mut h);
    enabled.hash(&mut h);
    if enabled {
        RuntimeKey::GpuBvh.enabled().hash(&mut h);
        snapshot.custom_params.layout.layout_hash().hash(&mut h);
        for graph in &snapshot.surface_graphs {
            material_graph::graph_variant(graph).hash(&mut h);
            graph.identity_hash.hash(&mut h);
            for value in graph.params_page {
                value.to_bits().hash(&mut h);
            }
        }
        for inst in snapshot.instances.iter() {
            inst.mesh.hash(&mut h);
            inst.object_id.hash(&mut h);
            inst.section.hash(&mut h);
            inst.sectioned.hash(&mut h);
            inst.lod_override.hash(&mut h);
            if let Some(asset) = snapshot.meshes.try_asset(inst.mesh) {
                if blas_key(asset, inst, snapshot).2.is_some() {
                    pose_generation(asset, inst, snapshot).hash(&mut h);
                }
            }
            snapshot
                .meshes
                .try_asset(inst.mesh)
                .map(|a| a.generation)
                .hash(&mut h);
            inst.material.base_pass.hash(&mut h);
            inst.material.shader.hash(&mut h);
            inst.material.sg_params_key.hash(&mut h);
            inst.material.sg_statics_key.hash(&mut h);
            inst.cast_shadows.hash(&mut h);
            inst.material.checker.hash(&mut h);
            inst.material.alpha_hashed.hash(&mut h);
            inst.material.texture.hash(&mut h);
            inst.material.texture_normal.hash(&mut h);
            inst.material.texture_mr.hash(&mut h);
            inst.material.texture_emissive.hash(&mut h);
            for f in inst.model.to_cols_array().into_iter().chain([
                inst.material.albedo.x,
                inst.material.albedo.y,
                inst.material.albedo.z,
                inst.material.metalness,
                inst.material.roughness,
                inst.material.ior,
                inst.material.emissive_intensity,
                inst.material.transmission,
                inst.material.alpha_cutoff,
            ]) {
                f.to_bits().hash(&mut h);
            }
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_gpu_cloth_blas_refits_without_rebuilding_topology() {
        let mesh = MeshId(77);
        let mut scene = RaySceneCache::default();
        scene.gpu_build = true;
        scene.deformable_meshes.insert(mesh);
        let vertices = 3usize;
        let start = 1usize;
        let root = (start + vertices * VERTEX_SLOTS as usize + 1) as u32;
        let len = vertices * VERTEX_SLOTS as usize + 1 + 3;
        scene.blases.insert(
            (mesh, 0, None),
            BlasAllocation {
                start,
                len,
                root,
                min: Vec3::ZERO,
                max: Vec3::ONE,
                generation: 1,
                vertices,
                triangles: 1,
                section_bounds: HashMap::new(),
                baseline_cost: 0.0,
                refits: 0,
            },
        );

        // A warm frame streams new cloth positions and refits the existing
        // tree, but never submits a redundant GPU BLAS build.
        assert!(scene.build_jobs(0, &[], false).is_empty());
        let transfers = scene.tess_transfer_jobs(0);
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0].2[1], root);

        // A cut/topology change dirties the arena, forcing a GPU build.
        let builds = scene.build_jobs(0, &[0..len], false);
        assert_eq!(builds.len(), 1);
        assert_eq!(builds[0].scene[1], root);
        assert!(builds[0].force_rebuild);
    }

    #[test]
    fn blas_escape_links_cover_tree_without_stack() {
        let cpu = crate::mesh::cube();
        let mut arena = vec![[0.0; 4]];
        let (root, _, _) = pack_blas(&mut arena, &cpu, None).unwrap();
        let mut n = root;
        let mut count = 0;
        while n != END {
            let leaf_count = arena[n as usize + 2][0].to_bits();
            if leaf_count == 0 {
                n += 3;
            } else {
                count += leaf_count;
                n = arena[n as usize][3].to_bits();
            }
        }
        assert_eq!(count as usize, cpu.indices.len() / 3);
    }
    #[test]
    fn tlas_escape_links_cover_all_instances() {
        let mut leaves: Vec<_> = (0..17)
            .map(|i| Leaf {
                min: Vec3::splat(i as f32),
                max: Vec3::splat(i as f32 + 1.0),
                instance: i,
            })
            .collect();
        let mut arena = Vec::new();
        let mut n = emit_tlas(&mut arena, &mut leaves);
        let mut ids = Vec::new();
        while n != END {
            if arena[n as usize + 2][0].to_bits() == 0 {
                n += 3;
            } else {
                ids.push(arena[n as usize + 1][3].to_bits());
                n = arena[n as usize][3].to_bits();
            }
        }
        ids.sort_unstable();
        assert_eq!(ids, (0..17).collect::<Vec<_>>());
    }
}

/// Two-Phase needs an exact current deformation bound only when the base mesh
/// sphere can be invalidated by animation, tessellation or a generated vertex graph.
/// In that case the existing RT deformation/refit arena is prepared even when no ray
/// effect is active; unsupported/raw vertex code remains fail-open.
pub(crate) fn occlusion_gpu_bounds_needed(snapshot: &RenderSnapshot) -> bool {
    if !snapshot.occlusion.two_phase || !snapshot.occlusion.active(snapshot.instances.len()) {
        return false;
    }
    let graphs: HashMap<_, _> = snapshot
        .surface_graphs
        .iter()
        .map(|entry| {
            (
                (
                    entry.uid,
                    crate::shader_graph::ShaderGraph::static_hash_of(&entry.statics),
                ),
                entry,
            )
        })
        .collect();
    snapshot
        .instances
        .iter()
        .filter(|inst| inst.material.base_pass)
        .any(|inst| {
            let graph = graphs.get(&(inst.material.shader, inst.material.sg_statics_key));
            let graph_bound_known = inst.material.shader == 0
                || graph.is_some_and(|entry| {
                    entry.code.is_none()
                        && (matches!(
                            entry.graph.kind,
                            crate::shader_graph::SgKind::Surface
                                | crate::shader_graph::SgKind::Glass
                        ) || (entry.graph.kind == crate::shader_graph::SgKind::Free
                            && crate::shader_graph_universal::is_free_surface(&entry.graph)))
                });
            if !graph_bound_known {
                return false;
            }
            let asset_dynamic = snapshot
                .meshes
                .try_asset(inst.mesh)
                .is_some_and(|asset| asset.skin.is_some() || asset.morphs.is_some());
            let supported_vertex_graph = graph.is_some_and(|entry| {
                entry.code.is_none()
                    && entry.graph.has_vertex_deformation()
                    && matches!(
                        entry.graph.kind,
                        crate::shader_graph::SgKind::Surface | crate::shader_graph::SgKind::Glass
                    )
            });
            asset_dynamic
                || (inst.material.shader == 0 && inst.material.tess.is_some())
                || supported_vertex_graph
        })
}

/// Opt-in while the shared raster/RT path is awaiting on-device validation.
pub(crate) fn shared_deformation_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| RuntimeKey::SharedDeform.enabled())
}
