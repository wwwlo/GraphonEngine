use super::{BRICKS, LEVELS, SLOTS};
use glam::IVec3;
pub(super) fn origin(eye: [f32; 3], l: usize) -> Option<IVec3> {
    // Beyond this range adjacent lattice samples can no longer be distinguished in f32.
    if eye.iter().any(|a| !a.is_finite() || a.abs() > 1_000_000.) {
        return None;
    }
    Some(
        (glam::Vec3::from_array(eye) / (2u32 << l) as f32)
            .floor()
            .as_ivec3()
            - IVec3::splat(8),
    )
}
pub(super) fn slot(l: usize, p: IVec3) -> usize {
    let q = p & IVec3::splat(15);
    l * 4096 + (q.x + 16 * (q.y + 16 * q.z)) as usize
}
fn inside(p: IVec3, lo: IVec3) -> bool {
    p.cmpge(lo).all() && p.cmplt(lo + IVec3::splat(16)).all()
}
fn range(lo: IVec3, hi: IVec3, mut f: impl FnMut(IVec3)) {
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                f(IVec3::new(x, y, z));
            }
        }
    }
}
/// Visit only the disjoint entering slabs, not every retained world page.
fn entering(old: Option<IVec3>, lo: IVec3, mut f: impl FnMut(IVec3)) {
    let hi = lo + IVec3::splat(16);
    let Some(o) = old else {
        return range(lo, hi, f);
    };
    let a = lo.max(o);
    let b = hi.min(o + IVec3::splat(16));
    if a.cmpge(b).any() {
        return range(lo, hi, f);
    }
    range(lo, IVec3::new(a.x, hi.y, hi.z), &mut f);
    range(IVec3::new(b.x, lo.y, lo.z), hi, &mut f);
    range(
        IVec3::new(a.x, lo.y, lo.z),
        IVec3::new(b.x, a.y, hi.z),
        &mut f,
    );
    range(
        IVec3::new(a.x, b.y, lo.z),
        IVec3::new(b.x, hi.y, hi.z),
        &mut f,
    );
    range(
        IVec3::new(a.x, a.y, lo.z),
        IVec3::new(b.x, b.y, a.z),
        &mut f,
    );
    range(
        IVec3::new(a.x, a.y, b.z),
        IVec3::new(b.x, b.y, hi.z),
        &mut f,
    );
}
#[derive(Clone, Copy, Debug, Default)]
pub struct ClipmapFrame {
    pub built: u32,
    pub sparse: super::SparseStats,
    pub pending: u32,
    pub resident: u32,
    pub built_by_level: [u32; 3],
    pub resident_by_level: [u32; 3],
    pub invalidated: u32,
    pub exposed: [u32; 3],
}
pub(super) struct Schedule {
    pub origins: [Option<IVec3>; LEVELS],
    pending: [Vec<IVec3>; LEVELS],
    queued: Vec<bool>,
    valid: Vec<bool>,
    resident: [u32; LEVELS],
    pub epochs: Vec<u32>,
    epoch: u32,
    turn: usize,
    marks: Vec<bool>,
    pub edits: Vec<usize>,
    pub clear_tags: bool,
    invalidated: u32,
}
impl Default for Schedule {
    fn default() -> Self {
        Self {
            origins: [None; 3],
            pending: Default::default(),
            queued: vec![false; SLOTS],
            valid: vec![false; SLOTS],
            resident: [0; 3],
            epochs: vec![1; SLOTS],
            epoch: 1,
            turn: 0,
            marks: vec![false; SLOTS],
            edits: Vec::new(),
            clear_tags: false,
            invalidated: 0,
        }
    }
}
impl Schedule {
    pub fn pending(&self) -> u32 {
        self.pending.iter().map(|p| p.len() as u32).sum()
    }
    /// A sparse heap slot became available for a current, previously unknown page.
    /// Its old descriptor proves nothing, so keeping that tag until publication is safe.
    pub fn retry(&mut self, i: usize) {
        let l = i / 4096;
        let s = i % 4096;
        if let Some(lo) = self.origins[l] {
            let torus = IVec3::new((s & 15) as i32, ((s >> 4) & 15) as i32, (s >> 8) as i32);
            let world = lo + ((torus - lo) & IVec3::splat(15));
            if self.valid[i] && !self.queued[i] {
                self.enqueue(l, world);
            }
        }
    }
    fn sort(&mut self, l: usize) {
        let Some(o) = self.origins[l] else { return };
        self.pending[l].sort_unstable_by_key(|p| {
            let d = (*p - o) * 2 - IVec3::splat(15);
            std::cmp::Reverse((d.length_squared(), d.abs().max_element(), p.z, p.y, p.x))
        });
    }
    fn enqueue(&mut self, l: usize, p: IVec3) {
        let i = slot(l, p);
        if self.valid[i] {
            self.valid[i] = false;
            self.resident[l] -= 1;
        }
        if !self.queued[i] {
            self.queued[i] = true;
            self.pending[l].push(p);
        }
    }
    fn set_epoch(&mut self, i: usize) {
        if self.epochs[i] == self.epoch {
            return;
        }
        self.epochs[i] = self.epoch;
        if !self.marks[i] {
            self.edits.push(i);
            self.marks[i] = true;
        }
    }
    pub fn take_edits(&mut self) -> Vec<[u32; 2]> {
        self.edits
            .drain(..)
            .map(|i| {
                self.marks[i] = false;
                [i as u32, self.epochs[i]]
            })
            .collect()
    }
    fn next_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch != 0 {
            return;
        }
        self.epoch = 1;
        self.clear_tags = true;
        for l in 0..LEVELS {
            if let Some(o) = self.origins[l] {
                range(o, o + IVec3::splat(16), |p| {
                    let i = slot(l, p);
                    if self.valid[i] {
                        self.invalidated += 1;
                    }
                    self.set_epoch(i);
                    self.enqueue(l, p);
                });
                self.sort(l);
            }
        }
    }
    pub fn scroll(&mut self, eye: [f32; 3]) -> [u32; 3] {
        let moving =
            self.origins[0].is_some() && (0..LEVELS).any(|l| origin(eye, l) != self.origins[l]);
        if moving {
            self.next_epoch();
        }
        let mut count = [0; LEVELS];
        for (l, n) in count.iter_mut().enumerate() {
            let Some(o) = origin(eye, l) else { continue };
            let old = self.origins[l];
            if old == Some(o) {
                continue;
            }
            let queued = &mut self.queued;
            self.pending[l].retain(|&p| {
                if inside(p, o) {
                    true
                } else {
                    queued[slot(l, p)] = false;
                    false
                }
            });
            self.origins[l] = Some(o);
            entering(old, o, |p| {
                if moving {
                    self.set_epoch(slot(l, p));
                }
                self.enqueue(l, p);
                *n += 1;
            });
            self.sort(l);
        }
        count
    }
    /// Changing a height column can change sign even well above/below a moved surface.
    /// Rasterize the old/new swept XZ bounds with the full distance band plus halo, at page
    /// granularity. Difference rectangles avoid an objects × pages scan on large edits.
    pub fn invalidate(&mut self, bounds: &[([f32; 3], [f32; 3])], band: f32) {
        if bounds.is_empty() {
            return;
        }
        self.next_epoch();
        for l in 0..LEVELS {
            let Some(o) = self.origins[l] else {
                continue;
            };
            let w = (2u32 << l) as f32;
            let pad = band + w / 8.0;
            let mut diff = [[0i64; 17]; 17];
            let full = bounds.iter().any(|(a, b)| {
                [a[0], a[2], b[0], b[2]].iter().any(|v| !v.is_finite())
                    || a[0] > b[0]
                    || a[2] > b[2]
            });
            if !full {
                for &(a, b) in bounds {
                    let ix = |v: f32, offset: i32| {
                        ((v / w).floor() as i64 - offset as i64).clamp(-1, 16) as i32
                    };
                    let x0 = ix(a[0] - pad, o.x).max(0) as usize;
                    let z0 = ix(a[2] - pad, o.z).max(0) as usize;
                    let x1 = (ix(b[0] + pad, o.x) + 1).min(16) as usize;
                    let z1 = (ix(b[2] + pad, o.z) + 1).min(16) as usize;
                    if x0 >= x1 || z0 >= z1 {
                        continue;
                    }
                    diff[z0][x0] += 1;
                    diff[z1][x0] -= 1;
                    diff[z0][x1] -= 1;
                    diff[z1][x1] += 1;
                }
            }
            for z in 0..16 {
                for x in 0..16 {
                    let mut v = diff[z][x];
                    if z > 0 {
                        v += diff[z - 1][x];
                    }
                    if x > 0 {
                        v += diff[z][x - 1];
                    }
                    if x > 0 && z > 0 {
                        v -= diff[z - 1][x - 1];
                    }
                    diff[z][x] = v;
                    if !full && v <= 0 {
                        continue;
                    }
                    for y in 0..BRICKS as i32 {
                        let p = o + IVec3::new(x as i32, y, z as i32);
                        let i = slot(l, p);
                        if self.valid[i] {
                            self.invalidated += 1;
                        }
                        self.set_epoch(i);
                        self.enqueue(l, p);
                    }
                }
            }
            self.sort(l);
        }
    }
    pub fn plan(&mut self, exposed: [u32; 3], limit: u32) -> (Vec<[i32; 4]>, ClipmapFrame) {
        let mut jobs = Vec::with_capacity(limit as usize);
        let mut frame = ClipmapFrame {
            exposed,
            invalidated: std::mem::take(&mut self.invalidated),
            ..Default::default()
        };
        const FAIR: [usize; 4] = [0, 1, 0, 2];
        for _ in 0..limit {
            let mut found = false;
            for _ in 0..4 {
                let l = FAIR[self.turn];
                self.turn = (self.turn + 1) % 4;
                if let Some(p) = self.pending[l].pop() {
                    let i = slot(l, p);
                    self.queued[i] = false;
                    self.valid[i] = true;
                    self.resident[l] += 1;
                    jobs.push([p.x, p.y, p.z, l as i32]);
                    frame.built_by_level[l] += 1;
                    found = true;
                    break;
                }
            }
            if !found {
                break;
            }
        }
        frame.built = jobs.len() as u32;
        frame.resident_by_level = self.resident;
        frame.resident = self.resident.iter().sum();
        frame.pending = self.pending();
        (jobs, frame)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slabs_negative_aliases_fairness_and_idle() {
        let mut s = Schedule::default();
        assert_eq!(s.scroll([0.; 3]), [4096; 3]);
        assert_eq!(s.plan([0; 3], 8).1.built_by_level, [4, 2, 2]);
        s.plan([0; 3], 12288);
        assert_eq!(s.plan([0; 3], 8).1.built, 0);
        let n = s.scroll([-0.01, 0., 0.]);
        assert_eq!(n, [256; 3]);
        let f = s.plan(n, 0).1;
        assert_eq!(f.resident_by_level, [3840; 3]);
        assert_eq!(s.scroll([1_000., 0., 0.]), [4096; 3]);
        assert_eq!(s.plan([0; 3], 0).1.resident, 0);
        assert!(origin([f32::NAN, 0., 0.], 0).is_none());
    }
    #[test]
    fn dirty_columns_keep_remote_pages() {
        let mut s = Schedule::default();
        s.scroll([0.; 3]);
        s.plan([0; 3], 12288);
        s.invalidate(&[([0.; 3], [0.; 3])], 2.);
        let f = s.plan([0; 3], 0).1;
        assert!(f.invalidated > 0 && f.invalidated < 12288);
        assert_eq!(f.pending, f.invalidated);
        assert_eq!(f.resident + f.invalidated, 12288);
        s.epoch = u32::MAX;
        s.invalidate(&[([0.; 3], [0.; 3])], 2.);
        assert!(s.clear_tags);
        assert_eq!(s.plan([0; 3], 0).1.resident, 0);
    }
}
