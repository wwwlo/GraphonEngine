//! Software ray query arena appended to the legacy proxy scene.
//! Offsets are relative vec4 slots, integer fields are bit-packed u32.
use std::collections::HashMap;

use glam::Vec3;

use crate::{
    mesh::{CpuMesh, MeshId},
    snapshot::RenderSnapshot,
    snapshot::MAX_INSTANCES,
    tri_bvh::{TriBvh, NODE_AXIS_LEAF},
};

const MAGIC: u32 = 0x47525432;
const INSTANCE_SLOTS: usize = 10;
const VERTEX_SLOTS: u32 = 4;
const END: u32 = u32::MAX;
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

// Preorder layout: a rejected node jumps to its escape link; an accepted
// internal node enters its first child. No per-ray stack or silent overflow.
fn link_escape(arena: &mut [Slot], root: u32, next: u32) {
    arena[root as usize][3] = bits(next);
}

fn emit_blas(arena: &mut Vec<Slot>, tree: &TriBvh, index: usize, tri_base: u32) -> u32 {
    let n = &tree.nodes[index];
    let leaf = n.axis == NODE_AXIS_LEAF;
    let root = node(
        arena,
        n.min.into(),
        n.max.into(),
        if leaf { tri_base + n.a as u32 } else { 0 },
        if leaf { n.b as u32 } else { 0 },
    );
    if !leaf {
        let left = emit_blas(arena, tree, n.a as usize, tri_base);
        let right = emit_blas(arena, tree, n.b as usize, tri_base);
        // Right subtree inherits the parent's escape at traversal time.
        // Set the entire rightmost chain when patching the parent below.
        link_chain(arena, left, right);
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

fn valid_tree(tree: &TriBvh, triangles: usize) -> bool {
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
        if depth > 64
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
                order_seen[j] = true;
                triangle_seen[t] = true;
            }
        } else {
            if n.axis > 2 || n.a < 0 || n.b < 0 {
                return false;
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
    if cpu.indices.is_empty()
        || cpu.indices.len() % 3 != 0
        || cpu
            .indices
            .iter()
            .any(|&i| i as usize >= cpu.vertices.len())
        || cpu
            .vertices
            .iter()
            .any(|v| v.iter().any(|x| !x.is_finite()))
    {
        return None;
    }
    let built;
    let tree = match baked.filter(|t| valid_tree(t, cpu.indices.len() / 3)) {
        Some(t) => t,
        None => {
            built = TriBvh::build(cpu);
            &built
        }
    };
    let root_bounds = tree.nodes.first()?;
    let vertex_base = arena.len() as u32;
    for v in &cpu.vertices {
        arena.push([v[0], v[1], v[2], v[6]]);
        arena.push([v[3], v[4], v[5], v[7]]);
        arena.push([v[8], v[9], v[10], v[11]]);
        arena.push([v[12], v[13], v[14], v[15]]);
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
    let root = emit_blas(arena, tree, 0, tri_base);
    Some((root, root_bounds.min.into(), root_bounds.max.into()))
}

fn emit_tlas(arena: &mut Vec<Slot>, leaves: &mut [Leaf]) -> u32 {
    let min = leaves
        .iter()
        .fold(Vec3::splat(f32::INFINITY), |v, l| v.min(l.min));
    let max = leaves
        .iter()
        .fold(Vec3::splat(f32::NEG_INFINITY), |v, l| v.max(l.max));
    if leaves.len() == 1 {
        return node(arena, min, max, leaves[0].instance, 1);
    }
    let root = node(arena, min, max, 0, 0);
    let extent = max - min;
    let axis = if extent.x >= extent.y && extent.x >= extent.z {
        0
    } else if extent.y >= extent.z {
        1
    } else {
        2
    };
    let mid = leaves.len() / 2;
    leaves.select_nth_unstable_by(mid, |a, b| {
        (a.min[axis] + a.max[axis])
            .total_cmp(&(b.min[axis] + b.max[axis]))
            .then(a.instance.cmp(&b.instance))
    });
    let (left, right) = leaves.split_at_mut(mid);
    let l = emit_tlas(arena, left);
    let r = emit_tlas(arena, right);
    link_chain(arena, l, r);
    root
}

/// Persistent geometry arena and transform-only TLAS cache.
/// BLAS offsets are stable while the set of (mesh, LOD, generation) is stable.
#[derive(Default)]
pub(crate) struct RaySceneCache {
    keys: Vec<(MeshId, usize, u64)>,
    geometry: Vec<Slot>,
    blases: HashMap<(MeshId, usize), (u32, Vec3, Vec3)>,
    topology: Vec<(u64, MeshId, usize, u32, bool)>,
    tlas: Vec<Slot>,
    baseline_cost: f32,
    refits: u32,
    pub(crate) tail: Vec<Slot>,
    pub(crate) header: Slot,
    geometry_generation: u64,
    uploaded_geometry: Option<(u64, u64, u64)>,
}

fn chosen_lod(asset: &crate::mesh::MeshAsset, inst: &crate::snapshot::InstanceSnapshot) -> usize {
    inst.lod_override
        .map_or(0, usize::from)
        .min(asset.lod_count() - 1)
}

fn world_bounds(model: glam::Mat4, lo: Vec3, hi: Vec3) -> Option<(Vec3, Vec3)> {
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
            )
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
    /// Returns false if the arena cannot be represented within the adapter limits.
    /// No incomplete triangle scene is published in that case.
    pub(crate) fn prepare(
        &mut self,
        snapshot: &RenderSnapshot,
        enabled: bool,
        max_bytes: u64,
        proxy_bytes: u64,
    ) -> bool {
        self.header = [0.0; 4];
        self.tail.clear();
        if !enabled {
            self.uploaded_geometry = None;
            self.geometry.clear();
            self.keys.clear();
            self.blases.clear();
            self.topology.clear();
            self.tlas.clear();
            return false;
        }
        let mut keys = Vec::new();
        for inst in snapshot
            .instances
            .iter()
            .take(MAX_INSTANCES)
            .filter(|i| i.material.base_pass)
        {
            if let Some(asset) = snapshot.meshes.try_asset(inst.mesh) {
                keys.push((inst.mesh, chosen_lod(asset, inst), asset.generation));
            }
        }
        keys.sort_unstable_by_key(|k| (k.0 .0, k.1, k.2));
        keys.dedup();
        if keys != self.keys || self.geometry.is_empty() {
            let mut geometry = vec![[0.0; 4]];
            let mut blases = HashMap::new();
            for &(mesh, lod, _) in &keys {
                let asset = snapshot.meshes.asset(mesh);
                let cpu = asset.lod_cpu(lod).expect("validated LOD");
                if cpu.indices.is_empty() {
                    continue;
                }
                // Conservative preflight prevents allocating an unbounded arena.
                let estimate = cpu.vertices.len() as u64 * VERTEX_SLOTS as u64
                    + (cpu.indices.len() as u64 / 3) * 7;
                if proxy_bytes + (geometry.len() as u64 + estimate) * 16 > max_bytes {
                    log::warn!("Triangle BLAS storage limit exceeded; GI uses proxies");
                    return false;
                }
                let Some(desc) = pack_blas(
                    &mut geometry,
                    cpu,
                    if lod == 0 { asset.bvh.as_ref() } else { None },
                ) else {
                    log::warn!("Invalid triangle mesh {:?}; GI uses proxies", mesh);
                    return false;
                };
                blases.insert((mesh, lod), desc);
            }
            self.keys = keys;
            self.geometry = geometry;
            self.blases = blases;
            self.geometry_generation = self.geometry_generation.wrapping_add(1);
            self.topology.clear();
            self.tlas.clear();
            self.uploaded_geometry = None;
        }
        let mut leaves = Vec::new();
        let mut topology = Vec::new();
        let instance_base = self.geometry.len() as u32;
        for inst in snapshot
            .instances
            .iter()
            .take(MAX_INSTANCES)
            .filter(|i| i.material.base_pass)
        {
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let lod = chosen_lod(asset, inst);
            let Some(&(root, lo, hi)) = self.blases.get(&(inst.mesh, lod)) else {
                continue;
            };
            let Some(cpu) = asset.lod_cpu(lod) else {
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
            let range = if inst.sectioned {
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
            let Some((min, max)) = world_bounds(inst.model, lo, hi) else {
                continue;
            };
            let instance = instance_base + self.tail.len() as u32;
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
            topology.push((inst.object_id, inst.mesh, lod, inst.section, inst.sectioned));
        }
        let tlas_start = instance_base + self.tail.len() as u32;
        if proxy_bytes + (tlas_start as u64 + leaves.len() as u64 * 6) * 16 > max_bytes {
            log::warn!("Triangle TLAS storage limit exceeded; GI uses proxies");
            self.tail.clear();
            return false;
        }
        if leaves.is_empty() {
            self.tlas.clear();
            self.topology.clear();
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
            if escape != END {
                v[3] = bits(tlas_start + escape);
            }
            self.tail.extend([v, n[1], n[2]]);
        }
        let root = if leaves.is_empty() { END } else { tlas_start };
        self.header = words(
            MAGIC,
            root,
            instance_base + self.tail.len() as u32,
            leaves.len() as u32,
        );
        true
    }

    pub(crate) fn geometry(&self) -> &[Slot] {
        &self.geometry[1..]
    }

    /// The old buffer may have been reallocated, or the preceding proxy layout
    /// may have shifted. In either case re-upload the static region.
    pub(crate) fn geometry_upload_needed(&mut self, offset: u64, capacity: u64) -> bool {
        let key = (self.geometry_generation, offset, capacity);
        let needed = self.uploaded_geometry != Some(key);
        self.uploaded_geometry = Some(key);
        needed
    }

    pub(crate) fn invalidate_upload(&mut self) {
        self.uploaded_geometry = None;
    }
}

/// Runtime selection. Hardware ray queries are deliberately not advertised
/// until a separate backend can be implemented and validated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayTracingBackend {
    Proxy,
    SoftwareTriangles,
}

impl RayTracingBackend {
    pub fn requested() -> Self {
        if std::env::var_os("GRAPHON_TRIANGLE_GI").is_some_and(|v| v == "1") {
            Self::SoftwareTriangles
        } else {
            Self::Proxy
        }
    }
}

/// Standalone query scene with an empty legacy proxy prefix. Useful for
/// compute consumers and GPU parity fixtures using the same arena builder.
pub fn pack_query_scene(snapshot: &RenderSnapshot, max_bytes: u64) -> Option<Vec<[f32; 4]>> {
    let mut scene = RaySceneCache::default();
    if !scene.prepare(snapshot, true, max_bytes, 16) {
        return None;
    }
    let mut packed = vec![[0.0, 0.0, 0.0, 1.0], scene.header];
    packed.extend_from_slice(scene.geometry());
    packed.extend_from_slice(&scene.tail);
    Some(packed)
}

/// Separate content key includes non-primary material sections and LODs.
pub(crate) fn scene_key(snapshot: &RenderSnapshot, proxy_key: u64, enabled: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    proxy_key.hash(&mut h);
    enabled.hash(&mut h);
    if enabled {
        for inst in snapshot.instances.iter().take(MAX_INSTANCES) {
            inst.mesh.hash(&mut h);
            inst.object_id.hash(&mut h);
            inst.section.hash(&mut h);
            inst.sectioned.hash(&mut h);
            inst.lod_override.hash(&mut h);
            snapshot
                .meshes
                .try_asset(inst.mesh)
                .map(|a| a.generation)
                .hash(&mut h);
            inst.material.base_pass.hash(&mut h);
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
