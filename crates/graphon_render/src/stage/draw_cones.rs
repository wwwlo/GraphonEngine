use std::collections::HashMap;

use glam::DVec3;

use crate::mesh::{CpuMesh, MeshAsset};

/// Conservative cone about a cardinal axis, plus a lower bound on dot(n, p)
/// for every geometrical front plane. No authored vertex normals are involved.
/// Generation changes (including library replacement) invalidate the range.
type Proof = [u32; 2];
const NO_PROOF: Proof = [0; 2];
const TAG: u32 = 0xc0ad_0000;
const Q: f64 = 4095.0;
/// Early-only shader metadata. No cone tag or flag borrows bits from source,
/// the native 24-bit count, or the upper byte reserved for the selected LOD.
pub(super) fn source_count_lod(source: u32, count: u32, lod: u8) -> [u32; 2] {
    debug_assert!(count <= 0x00ff_ffff);
    [source, count | (u32::from(lod) << 24)]
}

const MAX_RANGE_TRIANGLES: usize = 4096;
const FRAME_TRIANGLES: usize = 8192;
const MAX_RANGES_PER_MESH: usize = 256;

#[derive(Default)]
struct MeshProofs {
    generation: u64,
    ranges: HashMap<(u8, u32, u32), Proof>,
}

#[derive(Default)]
pub(super) struct RangeConeCache {
    scene: Option<u64>,
    meshes: Vec<MeshProofs>,
    remaining: usize,
}

/// Reflected, left-handed and oblique/projective cameras fail open. Standard
/// RH perspective (including off-center/jitter) and orthographic are supported.
pub(super) fn supports_view(camera: &crate::snapshot::CameraSnapshot) -> bool {
    let v = camera.inv_view;
    let p = camera.proj;
    let perspective =
        p.z_axis.w == -1.0 && p.w_axis.w == 0.0 && p.w_axis.x == 0.0 && p.w_axis.y == 0.0;
    let ortho = p.z_axis.w == 0.0 && p.w_axis.w == 1.0 && p.z_axis.x == 0.0 && p.z_axis.y == 0.0;
    v.is_finite()
        && p.is_finite()
        && v.determinant() > 0.0
        && p.x_axis.w == 0.0
        && p.y_axis.w == 0.0
        && p.x_axis.x * p.y_axis.y - p.x_axis.y * p.y_axis.x > 0.0
        && (perspective || ortho)
}

impl RangeConeCache {
    pub(super) fn begin_frame(&mut self, scene_serial: u64, mesh_count: usize) {
        if self.scene != Some(scene_serial) {
            self.meshes.clear();
            self.scene = Some(scene_serial);
        }
        self.meshes.truncate(mesh_count);
        self.remaining = FRAME_TRIANGLES;
    }

    pub(super) fn get(
        &mut self,
        id: u32,
        asset: &MeshAsset,
        lod: u8,
        first: u32,
        count: u32,
    ) -> Proof {
        let triangles = count as usize / 3;
        if asset.skin.is_some()
            || asset.morphs.is_some()
            || triangles == 0
            || triangles > MAX_RANGE_TRIANGLES
            || count % 3 != 0
        {
            return NO_PROOF;
        }
        let id = id as usize;
        if self.meshes.len() <= id {
            self.meshes.resize_with(id + 1, MeshProofs::default);
        }
        let entry = &mut self.meshes[id];
        if entry.generation != asset.generation {
            entry.generation = asset.generation;
            entry.ranges.clear();
        }
        let key = (lod, first, count);
        if let Some(proof) = entry.ranges.get(&key) {
            return *proof;
        }
        if triangles > self.remaining || entry.ranges.len() >= MAX_RANGES_PER_MESH {
            return NO_PROOF;
        }
        self.remaining -= triangles;
        let level = usize::from(lod);
        let proof = asset
            .lod_absolute_range(level)
            .and_then(|(base, _)| first.checked_sub(base))
            .and_then(|local| build(asset.lod_cpu(level)?, local, count))
            .unwrap_or(NO_PROOF);
        entry.ranges.insert(key, proof);
        proof
    }
}

fn build(mesh: &CpuMesh, first: u32, count: u32) -> Option<Proof> {
    let end = first.checked_add(count)?;
    let indices = mesh.indices.get(first as usize..end as usize)?;
    if indices.is_empty() || indices.len() % 3 != 0 {
        return None;
    }
    let mut lower = [1.0_f64; 6];
    let mut plane = f64::INFINITY;
    let mut magnitude = 1.0_f64;
    let point = |index: u32| -> Option<DVec3> {
        let v = mesh.vertices.get(index as usize)?;
        Some(DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64))
    };
    for tri in indices.chunks_exact(3) {
        let a = point(tri[0])?;
        let ab = point(tri[1])? - a;
        let ac = point(tri[2])? - a;
        let raw = ab.cross(ac);
        let len = raw.length();
        if !len.is_finite() || !(len > ab.length() * ac.length() * 1.0e-6) {
            return None;
        }
        let n = raw / len;
        for (min_cos, component) in lower.iter_mut().zip([n.x, -n.x, n.y, -n.y, n.z, -n.z]) {
            *min_cos = min_cos.min(component);
        }
        plane = plane.min(n.dot(a));
        magnitude = magnitude.max(a.abs().max_element());
    }
    let (axis, cos) = lower
        .into_iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    // Round down, including numerical error in the f64 cross/normalization.
    let quant = ((cos - 1e-8) * Q).floor();
    if quant < 1.0 {
        return None;
    }
    let h = (plane - 1e-5 * magnitude) as f32;
    if !h.is_finite() {
        return None;
    }
    Some([TAG | ((quant as u32) << 3) | axis as u32, h.to_bits()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{cube, plane, MeshId, MeshLibrary};

    #[test]
    fn draw_cone_early_metadata_keeps_all_count_source_and_lod_bits() {
        for count in [0, 1, 256, 0x0080_0000, 0x00ff_ffff] {
            for lod in [0, 1, 3, 127, 255] {
                let [source, packed] = source_count_lod(0xffff_ffff, count, lod);
                assert_eq!(source, u32::MAX);
                assert_eq!(packed & 0x00ff_ffff, count);
                assert_eq!(packed >> 24, u32::from(lod));
            }
        }
    }

    fn hidden(proof: Proof, eye: DVec3) -> bool {
        if proof[0] & 0xffff_0000 != TAG {
            return false;
        }
        let dir = [
            DVec3::X,
            -DVec3::X,
            DVec3::Y,
            -DVec3::Y,
            DVec3::Z,
            -DVec3::Z,
        ][(proof[0] & 7) as usize];
        let cos = f64::from((proof[0] >> 3) & 4095) / Q;
        let along = eye.dot(dir);
        along.max(along * cos) + (eye - dir * along).length() * (1.0 - cos * cos).sqrt()
            < f32::from_bits(proof[1]) as f64 - 1e-5 * (1.0 + eye.length())
    }

    #[test]
    fn draw_cone_planes_use_winding_not_shading_normals_and_fail_open() {
        let mut mesh = plane();
        for v in &mut mesh.vertices {
            v[3..6].copy_from_slice(&[0., -1., 0.]);
            v[1] += 12.;
        }
        let proof = build(&mesh, 0, mesh.indices.len() as u32).unwrap();
        assert!(hidden(proof, DVec3::Y * 4.0));
        assert!(!hidden(proof, DVec3::Y * 14.0));
        assert!(!hidden(proof, DVec3::Y * 12.0));
        let closed = cube();
        assert_eq!(build(&closed, 0, closed.indices.len() as u32), None);
        mesh.indices[0] = mesh.indices[1];
        assert_eq!(build(&mesh, 0, 3), None);
        assert_eq!(build(&mesh, u32::MAX, 3), None);
        assert_eq!(build(&mesh, 0, 2), None);
    }

    #[test]
    fn draw_cone_quantization_never_rejects_a_front_triangle() {
        let mut mesh = plane();
        let k = mesh.indices.len() as u32;
        // Two separate triangle planes with different inclinations and offsets.
        for (i, v) in mesh.vertices.iter_mut().enumerate() {
            v[1] = v[0] * 0.4 + (i == 0) as u8 as f32 * 0.2 + 5.5;
        }
        let proof = build(&mesh, 0, k).unwrap();
        let mut rejected = 0;
        for x in -9..=9 {
            for y in -9..=9 {
                for z in -9..=9 {
                    let eye = DVec3::new(x as f64, y as f64, z as f64);
                    if hidden(proof, eye) {
                        rejected += 1;
                        for tri in mesh.indices.chunks_exact(3) {
                            let p = |i: u32| {
                                let v = mesh.vertices[i as usize];
                                DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)
                            };
                            let a = p(tri[0]);
                            assert!((p(tri[1]) - a).cross(p(tri[2]) - a).dot(eye - a) < 0.);
                        }
                    }
                }
            }
        }
        assert!(rejected > 100 && rejected < 19usize.pow(3));
    }

    #[test]
    fn draw_cone_cached_after_budget_and_invalidated_on_generation_change() {
        let lib = MeshLibrary::procedural();
        let mut asset = lib.asset(MeshId(0)).clone();
        asset.cpu = plane();
        let mut cache = RangeConeCache::default();
        cache.begin_frame(7, 1);
        let proof = cache.get(0, &asset, 0, 0, 6);
        assert_ne!(proof, NO_PROOF);
        cache.remaining = 0;
        assert_eq!(cache.get(0, &asset, 0, 0, 6), proof);
        assert_eq!(cache.get(0, &asset, 0, 0, 3), NO_PROOF);
        asset.generation += 1;
        assert_eq!(cache.get(0, &asset, 0, 0, 6), NO_PROOF);
        cache.begin_frame(7, 1);
        assert_ne!(cache.get(0, &asset, 0, 0, 6), NO_PROOF);
        // A newly loaded scene may reuse numerical mesh and generation IDs.
        cache.begin_frame(8, 1);
        cache.remaining = 0;
        assert_eq!(cache.get(0, &asset, 0, 0, 6), NO_PROOF);
        cache.begin_frame(8, 0);
        assert!(cache.meshes.is_empty());
    }
}

#[cfg(test)]
#[path = "draw_cones_gpu_test.rs"]
mod gpu_test;
