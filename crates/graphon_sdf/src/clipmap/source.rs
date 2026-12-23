use crate::terrain::TerrainField;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Immutable per-XZ-cell information derived on the terrain worker. GPU geometry is borrowed:
/// headers still point at the actual shared two-sided triangle pool and the union micro BVH.
/// Never retain another voxel field, nor build a second topology just for the clipmap.
#[derive(Clone)]
pub struct ClipmapSource {
    pub key: [u8; 32],
    pub(super) cells: Arc<BTreeMap<[i32; 2], [u8; 32]>>,
    pub(super) lookup: Arc<Vec<[i32; 4]>>,
    pub(super) bounds: Arc<super::sparse::TerrainBounds>,
    pub(super) width: f32,
    pub(super) band: f32,
    pub(super) words: u64,
    pub(super) error: f32,
}
fn hash(x: i32, z: i32) -> u32 {
    let v = (x as u32).wrapping_mul(0x9e3779b1) ^ (z as u32).wrapping_mul(0x85ebca77);
    let v = (v ^ (v >> 16)).wrapping_mul(0x7feb352d);
    v ^ (v >> 15)
}
impl ClipmapSource {
    pub fn prepare(f: &TerrainField) -> Result<Self, String> {
        f.validate()?;
        let mut tiles = BTreeMap::<[i32; 2], Vec<&crate::terrain::TerrainTile>>::new();
        for t in &f.tiles {
            tiles.entry(t.cell).or_default().push(t);
        }
        let mut bounds = super::sparse::TerrainBounds::default();
        for t in &f.tiles {
            bounds.include(t.cell, t.min, t.max);
        }
        let mut cells = BTreeMap::new();
        let mut entries = Vec::with_capacity(tiles.len());
        let mut width = 0.;
        let mut band = 0.;
        for (c, mut group) in tiles {
            group.sort_unstable_by_key(|t| t.owner);
            let base = group[0].start as usize;
            let h = &f.words[base..base + 6];
            width = h[0][3] * h[1][0];
            band = h[1][2].min(width).min(2.);
            let mut s = Sha256::new();
            s.update(width.to_le_bytes());
            s.update(band.to_le_bytes());
            for t in &group {
                s.update(t.owner.to_le_bytes());
                s.update(f.clip_owner_revision(t.owner).to_le_bytes());
            }
            // Relative addresses and rank are deliberately NOT identity; inserting geometry
            // outside this cell can relocate the entire arena without changing its distance.
            let rel = |v: f32| ((base as i64) + (v as i64)) as usize;
            let vs = rel(h[2][0]);
            let refs = rel(h[4][0]);
            for i in 0..h[4][1] as usize {
                let tri = f.words[refs + i / 4][i % 4] as usize;
                for v in &f.words[vs + tri * 3..vs + tri * 3 + 3] {
                    s.update(bytemuck::cast_slice::<f32, u8>(&v[..3]));
                }
            }
            cells.insert(c, s.finalize().into());
            entries.push([c[0], c[1], base as i32, 1]);
        }
        let mut n = (entries.len() * 2).next_power_of_two().max(8);
        let lookup = loop {
            if n > 1 << 20 {
                return Err("clipmap source index exceeds bounded lookup budget".into());
            }
            let mut a = vec![[0i32; 4]; n];
            let mut collision = false;
            for e in &entries {
                let first = hash(e[0], e[1]) as usize;
                if let Some(i) = (0..16)
                    .map(|p| (first + p) & (n - 1))
                    .find(|&i| a[i][3] == 0)
                {
                    a[i] = *e;
                } else {
                    collision = true;
                    break;
                }
            }
            if !collision {
                break a;
            }
            n *= 2;
        };
        let extent = f
            .tiles
            .iter()
            .flat_map(|t| t.min.into_iter().chain(t.max))
            .fold(0.0f32, |a, x| a.max(x.abs()));
        let error = band / 1024. + (1. + extent) * 8e-6;
        Ok(Self {
            error,
            key: f.key,
            cells: Arc::new(cells),
            lookup: Arc::new(lookup),
            bounds: Arc::new(bounds),
            width,
            band,
            words: f.words.len() as u64,
        })
    }
    pub(super) fn changed_bounds(&self, old: &Self) -> Vec<([f32; 3], [f32; 3])> {
        let mut bounds = Vec::new();
        let mut changed = |s: &Self, c: [i32; 2]| {
            let x = c[0] as f32 * s.width;
            let z = c[1] as f32 * s.width;
            bounds.push(([x, 0., z], [x + s.width, 0., z + s.width]));
        };
        for (&c, h) in self.cells.iter() {
            if old.width != self.width || old.cells.get(&c) != Some(h) {
                changed(self, c);
            }
        }
        for (&c, _) in old.cells.iter() {
            if old.width != self.width || !self.cells.contains_key(&c) {
                changed(old, c);
            }
        }
        bounds
    }
}
