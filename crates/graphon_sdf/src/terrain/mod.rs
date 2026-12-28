//! Tiled world-space distance field for explicitly designated triangle terrain.
//! Ordinary columns sign Euclidean distance using unique upward-facing height.
//! Multi-hit, underside, vertical and hole columns use exact two-sided surfaces.
//! Every tile header is relocatable: relative offsets are in vec4, not bytes.
mod cook;
mod geometry;
mod micro;
type Words = Vec<[f32; 4]>;
use glam::{Mat4, Vec3};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const TERRAIN_QUERY: &str = include_str!("../../shaders/terrain_query.wgsl");
const HEADER_WORDS: usize = 6;
const ABI: f32 = 8235.;
const MAX_WORDS: usize = 1 << 23; // numeric f32 offsets remain exact even after relocation

#[derive(Clone, Copy, Debug)]
pub struct TerrainConfig {
    pub voxel_size: f32,
    pub cells: u32,
    pub band_voxels: u32,
    pub max_bytes: usize,
}
impl Default for TerrainConfig {
    fn default() -> Self {
        Self {
            voxel_size: 4.,
            cells: 4,
            band_voxels: 2,
            max_bytes: 64 << 20,
        }
    }
}
impl TerrainConfig {
    pub fn testing() -> Self {
        Self {
            voxel_size: 1.,
            ..Self::default()
        }
    }
    fn width(self) -> f32 {
        self.voxel_size * self.cells as f32
    }
    fn band(self) -> f32 {
        self.voxel_size * self.band_voxels as f32
    }
    fn word_limit(self) -> usize {
        (self.max_bytes / 16).min(MAX_WORDS)
    }
    fn validate(self) -> Result<(), String> {
        if !(2..=16).contains(&self.cells)||!self.cells.is_power_of_two()||!(1..=8).contains(&self.band_voxels)
            ||!(0.015625..=256.).contains(&self.voxel_size)||self.word_limit()<64
            // Binary, world-anchored lattice: shared samples must be bit-identical.
            || self.voxel_size.to_bits()&0x7fffff!=0
        {
            return Err("invalid terrain SDF grid or budget".into());
        }
        Ok(())
    }
}
pub struct TerrainInput<'a> {
    /// Caller-owned source handle (must be unique in one generation).
    pub owner: u32,
    /// Full resource identity, including submesh fragment (never just file UID).
    pub identity: &'a str,
    pub revision: u64,
    pub transform: Mat4,
    pub positions: &'a [[f32; 3]],
    pub indices: &'a [u32],
}
#[derive(Clone, Debug)]
pub struct TerrainTile {
    pub owner: u32,
    pub cell: [i32; 2],
    /// Conservative surface bounds (not a filled box).
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// vec4 offset inside TerrainField::words.
    pub start: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct TerrainSample {
    /// Signed Euclidean narrow-band distance; truncated to the configured band.
    pub distance: f32,
    /// False = hole, underside, vertical or multilayer column: unsigned exact sheet.
    pub heightfield: bool,
    /// A cached radiance donor at this point must be rejected (not ray geometry).
    pub reuse_blocked: bool,
}
pub struct TerrainField {
    pub key: [u8; 32],
    pub words: Vec<[f32; 4]>,
    pub tiles: Vec<TerrainTile>,
    cfg: TerrainConfig,
    cells: BTreeMap<[i32; 2], usize>,
    owners: BTreeSet<u32>,
    signature: [u8; 32],
    clip_revisions: BTreeMap<u32, u64>,
}
impl TerrainField {
    pub(crate) fn clip_owner_revision(&self, owner: u32) -> u64 {
        self.clip_revisions[&owner]
    }
    pub fn bake(inputs: &[TerrainInput<'_>], cfg: TerrainConfig) -> Result<Self, String> {
        cook::bake(inputs, cfg)
    }
    fn signature(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.key);
        h.update(bytemuck::cast_slice::<_, u8>(&self.words));
        for t in &self.tiles {
            h.update(t.owner.to_le_bytes());
            h.update(t.start.to_le_bytes());
            h.update(bytemuck::bytes_of(&t.cell));
            h.update(bytemuck::bytes_of(&t.min));
            h.update(bytemuck::bytes_of(&t.max));
        }
        h.finalize().into()
    }
    /// Validate before resource publication, not once per receiver or frame. Any incomplete
    /// owner, truncated/replaced data, missing tile, stale header or corrupt sample rejects
    /// the complete replacement. The producer's fallback proxy set remains authoritative.
    pub fn validate(&self) -> Result<(), String> {
        if self.words.is_empty()
            || self.words.len() > self.cfg.word_limit()
            || self.tiles.is_empty()
            || self.signature() != self.signature
        {
            return Err("invalid/incomplete terrain SDF generation".into());
        }
        let mut owners = BTreeSet::new();
        for t in &self.tiles {
            let i = t.start as usize;
            if i + HEADER_WORDS > self.words.len()
                || self.words[i + 4][3] != ABI
                || self.words[i + 2][3] < 1.
                || Vec3::from(t.min).cmpgt(Vec3::from(t.max)).any()
            {
                return Err("invalid terrain SDF tile".into());
            }
            owners.insert(t.owner);
        }
        if owners != self.owners {
            return Err("incomplete terrain owner coverage".into());
        }
        Ok(())
    }
    pub fn bytes(&self) -> usize {
        self.words.len() * 16
    }
    fn relative(&self, base: usize, v: f32) -> usize {
        (base as isize + v as isize) as usize
    }
    fn sample_at(&self, start: usize, coord: [u32; 3]) -> Option<f32> {
        let h = &self.words[start..start + HEADER_WORDS];
        let n = h[1][0] as u32 + 1;
        let ny = h[1][1] as u32;
        let [x, y, z] = coord;
        if x >= n || y >= ny || z >= n {
            return None;
        }
        let idx = (x + n * (z + n * y)) as usize;
        let v = self.words[self.relative(start, h[2][2]) + idx / 8][(idx / 2) % 4].to_bits();
        Some(half::f16::from_bits((v >> (16 * (idx % 2))) as u16).to_f32())
    }
    /// Read one packed binary16 sample on the global lattice. Adjacent tiles share data
    /// values, not independently fitted/interpolated borders.
    pub fn lattice_sample(&self, tile: [i32; 2], lattice: [i32; 3]) -> Option<f32> {
        let t = self.tiles.get(*self.cells.get(&tile)?)?;
        let i = t.start as usize;
        let p = (geometry::vertex(&self.words, i) / self.cfg.voxel_size).as_ivec3();
        let delta = glam::IVec3::from(lattice) - p;
        if delta.min_element() < 0 {
            return None;
        }
        self.sample_at(i, delta.as_uvec3().to_array())
    }
    /// CPU reference query on the packed geometry; absence is unknown, never positive infinity.
    pub fn query(&self, p: Vec3) -> Option<TerrainSample> {
        if !p.is_finite() {
            return None;
        }
        let w = self.cfg.width();
        let cell = [(p.x / w).floor() as i32, (p.z / w).floor() as i32];
        let t = self.tiles.get(*self.cells.get(&cell)?)?;
        let i = t.start as usize;
        let h = &self.words[i..i + HEADER_WORDS];
        let tri = self.relative(i, h[2][0]);
        let refs = self.relative(i, h[2][1]);
        let mut d = h[1][2] * h[1][2];
        let mut col = geometry::Column::default();
        for n in 0..h[1][3] as usize {
            let id = self.words[refs + n / 4][n % 4] as usize;
            let vs = geometry::vertices(&self.words[tri..], id);
            d = d.min(geometry::distance2(p, vs));
            col.add(
                glam::Vec2::new(p.x, p.z),
                vs,
                self.words[tri + 3 * id][3] as u32,
            );
        }
        let signed = col.heightfield();
        let val = d.sqrt();
        Some(TerrainSample {
            distance: if signed && p.y < col.height.unwrap() {
                -val
            } else {
                val
            },
            heightfield: signed,
            reuse_blocked: col.top.is_some_and(|top| p.y < top),
        })
    }
}
