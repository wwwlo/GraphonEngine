//! Exact progressive ranking: each live texel owns one key, with no stale queue entries.
use super::{Parameters, Rng};

#[cfg(test)]
#[path = "rank_tests.rs"]
mod tests;

const REMOVED: u64 = u64::MAX;

/// Preserve the previous heap's lexicographic (score, index) order. Its version
/// only identified stale copies of the *same* index and never broke inter-texel ties.
fn packed_key(score: i32, index: usize) -> u64 {
    (((score as u32 ^ (1 << 31)) as u64) << 32) | index as u64
}

struct MinTree {
    nodes: Box<[u64]>,
}

impl MinTree {
    fn new(count: usize, score: impl Fn(usize) -> i32) -> Self {
        // Parameters::validate allows only power-of-two dimensions up to 512.
        debug_assert!(count.is_power_of_two() && count <= u32::MAX as usize);
        let mut nodes = vec![REMOVED; count * 2].into_boxed_slice();
        for (index, leaf) in nodes[count..].iter_mut().enumerate() {
            *leaf = packed_key(score(index), index);
        }
        for i in (1..count).rev() {
            nodes[i] = nodes[i * 2].min(nodes[i * 2 + 1]);
        }
        Self { nodes }
    }

    fn set(&mut self, index: usize, mut key: u64) {
        let mut pos = self.nodes.len() / 2 + index;
        let old = self.nodes[pos];
        if old == key {
            return;
        }
        debug_assert!(old < key);
        self.nodes[pos] = key;
        // A nonwinning key can only increase: all higher minima already remain valid.
        while pos > 1 && self.nodes[pos / 2] == old {
            key = key.min(self.nodes[pos ^ 1]);
            pos /= 2;
            self.nodes[pos] = key;
        }
    }

    fn pop_min(&mut self) -> Option<usize> {
        let key = self.nodes[1];
        if key == REMOVED {
            return None;
        }
        let index = key as u32 as usize;
        self.set(index, REMOVED);
        Some(index)
    }
}

fn energy_score(energy: f32, jitter: f32) -> i32 {
    ((energy * 256.0 + jitter) * 1024.0).clamp(-2.0e9, 2.0e9) as i32
}

fn gaussian_kernel(p: &Parameters) -> (i32, Vec<f32>) {
    let s = &p.spectrum;
    let sigma = (1.0
        + s.low_frequency_suppression.clamp(0.0, 1.5) * 1.3
        + (0.32 - s.peak_frequency).clamp(-0.2, 0.3) * 2.0)
        .clamp(0.8, 3.2);
    let radius = (sigma * 2.5).ceil() as i32;
    let ang = s.anisotropy_direction.to_radians();
    let (sin, cos) = ang.sin_cos();
    let anisotropy = (p.directional_strength() * (1.0 - s.isotropy * 0.5)).clamp(0.0, 0.95);
    let mut weights = Vec::new();
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let xr = dx as f32 * cos + dy as f32 * sin;
            let yr = dy as f32 * cos - dx as f32 * sin;
            let d2 = xr * xr / (1.0 + anisotropy) + yr * yr / (1.0 - anisotropy);
            weights.push((-0.5 * d2 / (sigma * sigma)).exp());
        }
    }
    (radius, weights)
}

fn initial_jitter(count: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|_| ((rng.next() >> 40) as f32) / ((1u32 << 24) as f32))
        .collect()
}

const OUTSIDE: usize = usize::MAX;

fn axis_neighbours(side: usize, radius: i32, tileable: bool) -> Vec<usize> {
    let side = side as i32;
    (0..side)
        .flat_map(|origin| {
            (-radius..=radius).map(move |d| {
                let x = origin + d;
                if tileable {
                    x.rem_euclid(side) as usize
                } else if (0..side).contains(&x) {
                    x as usize
                } else {
                    OUTSIDE
                }
            })
        })
        .collect()
}

pub(super) fn progressive_rank(
    p: &Parameters,
    seed: u64,
    progress: &impl Fn(f32),
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<u16>, String> {
    let side = p.size as usize;
    let count = side * side;
    let (radius, weights) = gaussian_kernel(p);
    let width = (2 * radius + 1) as usize;
    let neighbours = axis_neighbours(side, radius, p.tileable);
    let axis = |pos: usize| &neighbours[pos * width..(pos + 1) * width];
    let jitter = initial_jitter(count, seed);
    let mut tree = MinTree::new(count, |i| energy_score(0.0, jitter[i]));
    let mut energy = vec![0.0f32; count];
    let mut ranks = vec![0u16; count];
    for step in 0..count {
        if step % 128 == 0 {
            progress(step as f32 / count as f32);
            if cancelled() {
                return Err("Generation cancelled".into());
            }
        }
        let selected = tree.pop_min().ok_or("Density queue exhausted")?;
        ranks[selected] = ((step as u64 * 65535) / (count as u64 - 1)) as u16;
        // All Gaussian contributions are nonnegative. A negative density marks
        // a ranked texel without a separate per-texel membership allocation.
        energy[selected] = -1.0;
        let columns = axis(selected % side);
        for (&y, row_weights) in axis(selected / side)
            .iter()
            .zip(weights.chunks_exact(width))
        {
            if y == OUTSIDE {
                continue;
            }
            let row = y * side;
            // Keep dy/dx tap order, including repeated addresses on small tiles:
            // merging duplicate taps would change f32 rounding and seeded outputs.
            for (&x, &weight) in columns.iter().zip(row_weights) {
                if x == OUTSIDE {
                    continue;
                }
                let index = row + x;
                if energy[index] < 0.0 {
                    continue;
                }
                energy[index] += weight;
                tree.set(
                    index,
                    packed_key(energy_score(energy[index], jitter[index]), index),
                );
            }
        }
    }
    Ok(ranks)
}
