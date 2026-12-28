use super::geometry::{clipped_y, nearest2, vertices, Column};
use super::*;
use glam::{IVec2, Vec2, Vec3Swizzles};

type Bounds = (f32, f32);
#[derive(Default)]
struct OwnerRefs {
    ids: Vec<u32>,
    vertical: Option<Bounds>,
}
#[derive(Default)]
struct Bin {
    halo: Vec<u32>,
    core: BTreeMap<u32, OwnerRefs>,
}

fn ordered<'a, 'b>(inputs: &'b [TerrainInput<'a>]) -> Vec<&'b TerrainInput<'a>> {
    let mut list: Vec<_> = inputs.iter().collect();
    list.sort_unstable_by(|a, b| {
        a.identity
            .cmp(b.identity)
            .then_with(|| {
                a.transform
                    .to_cols_array()
                    .map(f32::to_bits)
                    .cmp(&b.transform.to_cols_array().map(f32::to_bits))
            })
            .then(a.owner.cmp(&b.owner))
    });
    list
}
fn gather(inputs: &[&TerrainInput<'_>], cfg: TerrainConfig) -> Result<(Words, [u8; 32]), String> {
    let mut hash = Sha256::new();
    hash.update(b"graphon-terrain-sdf-v1");
    hash.update(cfg.voxel_size.to_le_bytes());
    hash.update(cfg.cells.to_le_bytes());
    hash.update(cfg.band_voxels.to_le_bytes());
    let mut triangles = Words::new();
    let mut owners = BTreeSet::new();
    for (rank, input) in inputs.iter().enumerate() {
        if !owners.insert(input.owner)
            || input.identity.is_empty()
            || input.indices.is_empty()
            || input.indices.len() % 3 != 0
            || !input.transform.is_finite()
            || input.transform.x_axis.w != 0.
            || input.transform.y_axis.w != 0.
            || input.transform.z_axis.w != 0.
            || input.transform.w_axis.w != 1.
        {
            return Err("invalid/duplicate terrain source".into());
        }
        if input.indices.len() > cfg.word_limit().saturating_sub(triangles.len()) {
            return Err("terrain geometry exceeds budget".into());
        }
        hash.update(input.owner.to_le_bytes());
        hash.update((input.identity.len() as u64).to_le_bytes());
        hash.update(input.identity.as_bytes());
        hash.update(input.revision.to_le_bytes());
        hash.update(bytemuck::bytes_of(&input.transform.to_cols_array()));
        hash.update((input.positions.len() as u64).to_le_bytes());
        hash.update(bytemuck::cast_slice::<_, u8>(input.positions));
        hash.update((input.indices.len() as u64).to_le_bytes());
        hash.update(bytemuck::cast_slice::<_, u8>(input.indices));
        let start = triangles.len();
        for face in input.indices.chunks_exact(3) {
            let mut tri = [Vec3::ZERO; 3];
            for (p, &id) in tri.iter_mut().zip(face) {
                *p = input.transform.transform_point3(
                    (*input
                        .positions
                        .get(id as usize)
                        .ok_or("terrain index outside vertices")?)
                    .into(),
                );
                if !p.is_finite() || p.abs().max_element() / cfg.voxel_size > 1_048_576. {
                    return Err("terrain outside supported lattice".into());
                }
            }
            if (tri[1] - tri[0]).cross(tri[2] - tri[0]).length_squared() <= 1e-24 {
                continue;
            }
            for (i, p) in tri.into_iter().enumerate() {
                triangles.push(p.extend(if i == 0 { rank as f32 } else { 0. }).to_array());
            }
        }
        if triangles.len() == start {
            return Err("terrain owner has no triangles".into());
        }
    }
    Ok((triangles, hash.finalize().into()))
}
fn bins(tris: &[[f32; 4]], cfg: TerrainConfig) -> Result<BTreeMap<[i32; 2], Bin>, String> {
    let mut bins = BTreeMap::<[i32; 2], Bin>::new();
    let mut count = 0usize;
    for id in 0..tris.len() / 3 {
        let tri = vertices(tris, id);
        let rank = tris[3 * id][3] as u32;
        let lo = tri[0].min(tri[1]).min(tri[2]).xz();
        let hi = tri[0].max(tri[1]).max(tri[2]).xz();
        let pad = (1. + lo.abs().max(hi.abs()).max_element()) * 4. * f32::EPSILON;
        let start = ((lo - cfg.band() - pad) / cfg.width()).floor().as_ivec2();
        let end = ((hi + cfg.band() + pad) / cfg.width()).floor().as_ivec2();
        let span = (end - start + 1).as_uvec2();
        let volume = (span.x as usize)
            .checked_mul(span.y as usize)
            .ok_or("terrain tile span overflow")?;
        count = count
            .checked_add(volume)
            .ok_or("terrain bin count overflow")?;
        if count > cfg.word_limit().saturating_mul(4) || volume > 262144 {
            return Err("terrain bin/reference budget exceeded".into());
        }
        for z in start.y..=end.y {
            for x in start.x..=end.x {
                let cell = [x, z];
                let p = IVec2::from(cell).as_vec2() * cfg.width();
                let mx = p + cfg.width();
                if clipped_y(tri, p - cfg.band() - pad, mx + cfg.band() + pad).is_none() {
                    continue;
                }
                let bin = bins.entry(cell).or_default();
                bin.halo.push(id as u32);
                if let Some((a, b)) = clipped_y(tri, p - pad, mx + pad) {
                    let owner = bin.core.entry(rank).or_default();
                    owner.ids.push(id as u32);
                    owner.vertical =
                        Some(owner.vertical.map_or((a, b), |(i, j)| (a.min(i), b.max(j))));
                }
            }
        }
    }
    bins.retain(|_, b| !b.core.is_empty());
    if bins.len() > cfg.word_limit() / HEADER_WORDS {
        return Err("terrain tile budget exceeded".into());
    }
    Ok(bins)
}
pub(super) fn push_refs(words: &mut Words, ids: impl IntoIterator<Item = u32>) -> usize {
    let start = words.len();
    let mut i = 0;
    for id in ids {
        if i % 4 == 0 {
            words.push([0.; 4]);
        }
        words[start + i / 4][i % 4] = id as f32;
        i += 1;
    }
    start
}
/// Global BVH supplies metric samples, independent of which neighbor is evaluating
/// them. Column classification uses projected geometry once per XZ lattice vertex.
fn push_samples(
    words: &mut Words,
    tree: &crate::bvh::SdfBvh,
    bin: &Bin,
    origin: [i32; 3],
    ny: u32,
    cfg: TerrainConfig,
) -> usize {
    let start = words.len();
    let n = cfg.cells + 1;
    let mut cols = Vec::with_capacity((n * n) as usize);
    for z in 0..n {
        for x in 0..n {
            let q = Vec2::new((origin[0] + x as i32) as f32, (origin[2] + z as i32) as f32)
                * cfg.voxel_size;
            let mut col = Column::default();
            for &id in &bin.halo {
                let id = id as usize;
                col.add(q, vertices(words, id), words[3 * id][3] as u32);
            }
            cols.push(col);
        }
    }
    let mut i = 0;
    let mut bits = [0u32; 4];
    for y in 0..ny {
        for z in 0..n {
            for x in 0..n {
                let p = Vec3::new(
                    (origin[0] + x as i32) as f32,
                    (origin[1] + y as i32) as f32,
                    (origin[2] + z as i32) as f32,
                ) * cfg.voxel_size;
                let col = cols[(x + n * z) as usize];
                let mut d = nearest2(tree, p, cfg.band() * cfg.band()).sqrt();
                if col.heightfield() && p.y < col.height.unwrap() {
                    d = -d;
                }
                bits[(i / 2) % 4] |= u32::from(half::f16::from_f32(d).to_bits()) << (16 * (i % 2));
                i += 1;
                if i % 8 == 0 {
                    words.push(bits.map(f32::from_bits));
                    bits = [0; 4];
                }
            }
        }
    }
    if i % 8 != 0 {
        words.push(bits.map(f32::from_bits));
    }
    start
}
pub(super) fn bake(
    inputs: &[TerrainInput<'_>],
    cfg: TerrainConfig,
) -> Result<TerrainField, String> {
    cfg.validate()?;
    if inputs.is_empty() {
        return Err("empty terrain generation".into());
    }
    let list = ordered(inputs);
    let (mut words, key) = gather(&list, cfg)?;
    let bins = bins(&words, cfg)?;
    let tree = crate::bvh::build_triangles(&words)?;
    let mut tiles = Vec::new();
    let mut cells = BTreeMap::new();
    for (cell, bin) in bins {
        let (lo, hi) = bin
            .core
            .values()
            .filter_map(|v| v.vertical)
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), (x, y)| {
                (a.min(x), b.max(y))
            });
        let y0 = (lo / cfg.voxel_size).floor() as i32 - cfg.band_voxels as i32;
        let y1 = (hi / cfg.voxel_size).ceil() as i32 + cfg.band_voxels as i32;
        let ny = (y1 - y0 + 1) as u32;
        let n = cfg.cells + 1;
        let ncore: usize = bin.core.values().map(|o| o.ids.len()).sum();
        let space = (ny as usize * n as usize * n as usize).div_ceil(8)
            + bin.halo.len().div_ceil(4)
            + ncore.div_ceil(4)
            + bin
                .core
                .values()
                .map(|o| o.ids.len().div_ceil(4) + HEADER_WORDS)
                .sum::<usize>();
        if words.len() + space > cfg.word_limit() {
            return Err("terrain packed field exceeds memory budget".into());
        }
        let origin = [cell[0] * cfg.cells as i32, y0, cell[1] * cfg.cells as i32];
        let anchor = glam::IVec3::from(origin).as_vec3() * cfg.voxel_size;
        let refs = push_refs(&mut words, bin.halo.iter().copied());
        let core_ids: Vec<_> = bin
            .core
            .values()
            .flat_map(|o| o.ids.iter().copied())
            .collect();
        let core = super::micro::pack(&mut words, &core_ids, cfg.word_limit())?;
        let samples = push_samples(&mut words, &tree, &bin, origin, ny, cfg);
        cells.insert(cell, tiles.len());
        let owner_count = bin.core.len();
        for (rank, owner) in bin.core {
            let own = if owner_count == 1 {
                core
            } else {
                super::micro::pack(&mut words, &owner.ids, cfg.word_limit())?
            };
            let head = words.len();
            let rel = |i: usize| (i as i64 - head as i64) as f32;
            let (ymin, ymax) = owner.vertical.unwrap();
            let pad =
                (1. + anchor.abs().max_element().max(ymin.abs()).max(ymax.abs()) + cfg.width())
                    * 4.
                    * f32::EPSILON;
            words.extend([
                anchor.extend(cfg.voxel_size).to_array(),
                [
                    cfg.cells as f32,
                    ny as f32,
                    cfg.band(),
                    bin.halo.len() as f32,
                ],
                [rel(0), rel(refs), rel(samples), owner.ids.len() as f32],
                [rel(own.refs), rank as f32, ymin - pad, ymax + pad],
                [rel(core.refs), ncore as f32, owner_count as f32, ABI],
                [
                    rel(own.nodes),
                    own.count as f32,
                    rel(core.nodes),
                    core.count as f32,
                ],
            ]);
            tiles.push(TerrainTile {
                owner: list[rank as usize].owner,
                cell,
                start: head as u32,
                min: [anchor.x - pad, ymin - pad, anchor.z - pad],
                max: [
                    anchor.x + cfg.width() + pad,
                    ymax + pad,
                    anchor.z + cfg.width() + pad,
                ],
            });
        }
    }
    let owners = list.iter().map(|o| o.owner).collect();
    let mut field = TerrainField {
        words,
        tiles,
        key,
        cfg,
        cells,
        owners,
        signature: [0; 32],
        clip_revisions: list.iter().map(|s| (s.owner, s.revision)).collect(),
    };
    field.signature = field.signature();
    field.validate()?;
    Ok(field)
}
