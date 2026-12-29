//! Void-and-cluster rank-mask generation: initial minority pattern,
//! iterative relocation, highest-density removal, then lowest-density insertion.
//! Incremental Gaussian density updates use versioned, bounded priority queues.
use super::{Parameters, Rng};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Cell {
    score: i64,
    index: usize,
    version: u32,
}
struct Field {
    n: usize,
    tileable: bool,
    occupied: Vec<bool>,
    energy: Vec<f64>,
    jitter: Vec<f64>,
    versions: Vec<u32>,
    kernel: Vec<(i32, i32, f64)>,
    min: BinaryHeap<Reverse<Cell>>,
    max: BinaryHeap<Cell>,
}
impl Field {
    fn new(params: &Parameters, mask: &[bool], seed: u64) -> Self {
        let n = params.size as usize;
        let s = &params.spectrum;
        let sigma = (0.8
            + 1.5 * s.low_frequency_suppression.clamp(0.0, 1.0)
            + (0.32 - s.peak_frequency).clamp(-0.2, 0.3) * 2.0)
            .clamp(0.7, 3.3) as f64;
        let radius = (sigma * 2.7).ceil() as i32;
        let (sn, cs) = (s.anisotropy_direction as f64).to_radians().sin_cos();
        let anisotropy = (s.anisotropy_strength * (1.0 - 0.5 * s.isotropy)).clamp(0.0, 0.9) as f64;
        let mut kernel = Vec::new();
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let xx = dx as f64 * cs + dy as f64 * sn;
                let yy = dy as f64 * cs - dx as f64 * sn;
                let squared = xx * xx / (1.0 + anisotropy) + yy * yy / (1.0 - anisotropy);
                kernel.push((dx, dy, (-0.5 * squared / (sigma * sigma)).exp()));
            }
        }
        let count = n * n;
        let mut rng = Rng::new(seed ^ 0x7d52_24b3_9825_901a);
        let jitter: Vec<_> = (0..count)
            .map(|_| (rng.next() >> 40) as f64 / (1 << 24) as f64)
            .collect();
        let mut field = Self {
            n,
            tileable: params.tileable,
            occupied: mask.to_vec(),
            energy: vec![0.0; count],
            jitter,
            versions: vec![0; count],
            kernel,
            min: BinaryHeap::new(),
            max: BinaryHeap::new(),
        };
        for (index, &is_taken) in mask.iter().enumerate() {
            if is_taken {
                field.accumulate(index, 1.0, false);
            }
        }
        field.rebuild();
        field
    }
    fn score(&self, index: usize) -> i64 {
        ((self.energy[index] * 1024.0 + self.jitter[index]) * 1024.0) as i64
    }
    fn cell(&self, index: usize) -> Cell {
        Cell {
            score: self.score(index),
            index,
            version: self.versions[index],
        }
    }
    fn rebuild(&mut self) {
        self.min.clear();
        self.max.clear();
        for index in 0..self.energy.len() {
            let item = self.cell(index);
            if self.occupied[index] {
                self.max.push(item);
            } else {
                self.min.push(Reverse(item));
            }
        }
    }
    fn accumulate(&mut self, index: usize, weight: f64, update_heaps: bool) {
        let x = (index % self.n) as i32;
        let y = (index / self.n) as i32;
        for &(dx, dy, value) in &self.kernel {
            let (mut px, mut py) = (x + dx, y + dy);
            if self.tileable {
                px = px.rem_euclid(self.n as i32);
                py = py.rem_euclid(self.n as i32);
            } else if px < 0 || py < 0 || px >= self.n as i32 || py >= self.n as i32 {
                continue;
            }
            let target = py as usize * self.n + px as usize;
            self.energy[target] = (self.energy[target] + weight * value).max(0.0);
            if update_heaps {
                self.versions[target] = self.versions[target].wrapping_add(1);
                let item = self.cell(target);
                if self.occupied[target] {
                    self.max.push(item);
                } else {
                    self.min.push(Reverse(item));
                }
            }
        }
        if update_heaps && self.min.len() + self.max.len() > self.energy.len() * 12 {
            self.rebuild();
        }
    }
    fn change(&mut self, index: usize, taken: bool) {
        assert_ne!(self.occupied[index], taken);
        self.occupied[index] = taken;
        self.accumulate(index, if taken { 1.0 } else { -1.0 }, true);
    }
    fn most_dense(&mut self) -> Result<usize, String> {
        while let Some(cell) = self.max.pop() {
            if self.occupied[cell.index] && self.versions[cell.index] == cell.version {
                return Ok(cell.index);
            }
        }
        Err("Void-and-cluster: occupied priority queue exhausted".into())
    }
    fn largest_void(&mut self) -> Result<usize, String> {
        while let Some(Reverse(cell)) = self.min.pop() {
            if !self.occupied[cell.index] && self.versions[cell.index] == cell.version {
                return Ok(cell.index);
            }
        }
        Err("Void-and-cluster: void priority queue exhausted".into())
    }
}

/// Torus-aware void/cluster rank mask. Initial 50% occupancy is relaxed by
/// moving cluster points to voids; the complementary ranking phases then
/// preserve exactly one appearance of each rank 0..N-1.
pub(super) fn rank(
    params: &Parameters,
    seed: u64,
    progress: &impl Fn(f32),
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<u16>, String> {
    let n = params.size as usize;
    let count = n * n;
    let half = count / 2;
    let mut random = Rng::new(seed);
    let mut indices: Vec<usize> = (0..count).collect();
    for i in (1..count).rev() {
        indices.swap(i, random.index(i + 1));
    }
    let mut mask = vec![false; count];
    for index in indices.into_iter().take(half) {
        mask[index] = true;
    }
    let mut field = Field::new(params, &mask, seed);
    let relaxation = (count / 8).max(64).min(8192);
    for step in 0..relaxation {
        if step % 128 == 0 {
            progress(0.1 * step as f32 / relaxation as f32);
        }
        if step % 128 == 0 && cancelled() {
            return Err("Generation cancelled".into());
        }
        let cluster = field.most_dense()?;
        let void = field.largest_void()?;
        // A selected occupied cell contributes its own unit kernel weight.
        if field.energy[cluster] - 1.0 <= field.energy[void] + 0.00001 {
            let cluster_cell = field.cell(cluster);
            let void_cell = field.cell(void);
            field.max.push(cluster_cell);
            field.min.push(Reverse(void_cell));
            break;
        }
        field.change(cluster, false);
        field.change(void, true);
    }
    // Each phase has its own density buffer and priority queues. Keep only the
    // relaxed occupancy across phases, not three complete fields at once.
    let base = std::mem::take(&mut field.occupied);
    drop(field);
    let mut ranks = vec![0u16; count];
    let mut removing = Field::new(params, &base, seed);
    for i in (0..half).rev() {
        if i % 128 == 0 {
            progress(0.1 + 0.9 * (half - i) as f32 / count as f32);
        }
        if i % 1024 == 0 && cancelled() {
            return Err("Generation cancelled".into());
        }
        let cluster = removing.most_dense()?;
        ranks[cluster] = (i as u64 * 65535 / (count as u64 - 1)) as u16;
        removing.change(cluster, false);
    }
    drop(removing);
    let mut adding = Field::new(params, &base, seed);
    for i in half..count {
        if i % 128 == 0 {
            progress(0.1 + 0.9 * i as f32 / count as f32);
        }
        if i % 1024 == 0 && cancelled() {
            return Err("Generation cancelled".into());
        }
        let void = adding.largest_void()?;
        ranks[void] = (i as u64 * 65535 / (count as u64 - 1)) as u16;
        adding.change(void, true);
    }
    Ok(ranks)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranking_is_a_permutation() {
        for n in [16, 32] {
            let params = Parameters {
                size: n,
                ..Parameters::default()
            };
            let mut ranks = rank(&params, 42, &|_| {}, &|| false).unwrap();
            ranks.sort_unstable();
            assert!(ranks.windows(2).all(|pair| pair[0] < pair[1]));
        }
    }
}
