use glam::Vec3;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SdfResolution {
    R32,
    R64,
    R128,
    R256,
}
impl SdfResolution {
    pub fn size(self) -> u32 {
        match self {
            Self::R32 => 32,
            Self::R64 => 64,
            Self::R128 => 128,
            Self::R256 => 256,
        }
    }
    pub fn bytes(self) -> u64 {
        u64::from(self.size()).pow(3) * 8
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMeshPolicy {
    Reject,
    UnsignedShell,
}
#[derive(Clone, Copy, Debug)]
pub struct SdfBounds {
    pub min: Vec3,
    pub max: Vec3,
}
#[derive(Clone, Debug)]
pub struct SdfMesh {
    pub triangles: Vec<[f32; 4]>,
    pub bounds: SdfBounds,
    pub signed: bool,
    pub resolution: SdfResolution,
    pub key: [u8; 32],
}
impl SdfMesh {
    pub fn prepare(
        vertices: &[[f32; 3]],
        faces: &[[u32; 3]],
        resolution: SdfResolution,
        padding: f32,
        policy: OpenMeshPolicy,
    ) -> Result<Self, String> {
        if vertices.is_empty() || faces.is_empty() || !padding.is_finite() || padding <= 0.0 {
            return Err("invalid SDF mesh/padding".into());
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut weld = BTreeMap::new();
        let mut ids = Vec::with_capacity(vertices.len());
        for v in vertices {
            let p = Vec3::from_array(*v);
            if !p.is_finite() {
                return Err("nonfinite SDF vertex".into());
            }
            min = min.min(p);
            max = max.max(p);
            let bits = v.map(|x| if x == 0.0 { 0 } else { x.to_bits() });
            let next = weld.len();
            ids.push(*weld.entry(bits).or_insert(next));
        }
        let mut edge_counts: BTreeMap<(usize, usize), (u32, i32)> = BTreeMap::new();
        let mut triangles = Vec::new();
        for face in faces {
            let [a, b, c] = face.map(|i| i as usize);
            if [a, b, c].iter().any(|&i| i >= vertices.len()) {
                return Err("SDF index out of bounds".into());
            }
            let [p, q, r] = [a, b, c].map(|i| Vec3::from_array(vertices[i]));
            if (q - p).cross(r - p).length_squared() <= 1e-20 {
                return Err("degenerate SDF triangle".into());
            }
            for (u, v) in [(ids[a], ids[b]), (ids[b], ids[c]), (ids[c], ids[a])] {
                let edge = edge_counts.entry((u.min(v), u.max(v))).or_default();
                edge.0 = edge.0.checked_add(1).ok_or("edge count overflow")?;
                edge.1 = edge
                    .1
                    .checked_add(if u < v { 1 } else { -1 })
                    .ok_or("edge orientation overflow")?;
            }
            triangles.extend([p, q, r].map(|p| p.extend(0.0).to_array()));
        }
        if triangles.len() > u32::MAX as usize {
            return Err("SDF triangle stream too large".into());
        }
        let signed = edge_counts.values().all(|&(n, d)| n == 2 && d == 0);
        if !signed && policy == OpenMeshPolicy::Reject {
            return Err("SDF mesh is not closed and consistently oriented".into());
        }
        let pad =
            Vec3::splat(padding.max((max - min).max_element() / resolution.size() as f32 * 2.0));
        let bounds = SdfBounds {
            min: min - pad,
            max: max + pad,
        };
        let extent = bounds.max - bounds.min;
        if !extent.is_finite() || extent.min_element() <= 0.0 || extent.length() > 65504.0 {
            return Err("SDF bounds exceed representable range".into());
        }
        let key = geometry_key(resolution, signed, bounds, &triangles);
        Ok(Self {
            triangles,
            bounds,
            signed,
            resolution,
            key,
        })
    }
}

fn geometry_key(
    resolution: SdfResolution,
    signed: bool,
    bounds: SdfBounds,
    triangles: &[[f32; 4]],
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"graphon-dense-sdf-v1");
    h.update(resolution.size().to_le_bytes());
    h.update([u8::from(signed)]);
    for p in [bounds.min, bounds.max] {
        for f in p.to_array() {
            h.update(f.to_le_bytes());
        }
    }
    for p in triangles {
        for f in p {
            h.update(f.to_le_bytes());
        }
    }
    h.finalize().into()
}
impl SdfMesh {
    /// Legacy public fields are source-compatible. Never reuse a geometry key for a
    /// modified mesh: call prepare again. Checked at bake/cache entry, not per query.
    pub(crate) fn check_key(&self) -> Result<(), String> {
        if self.key != geometry_key(self.resolution, self.signed, self.bounds, &self.triangles) {
            return Err("SDF mesh changed after prepare; prepare it again".into());
        }
        Ok(())
    }
}
