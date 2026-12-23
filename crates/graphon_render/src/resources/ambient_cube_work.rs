//! Conservative CPU sleep bound; the GPU decides every individual dirty slot.
const SIDE: i32 = 8;
const LEVELS: u32 = 3;
const BUDGET: u32 = 32;
const PASSES: u32 = 4;
const TOTAL: u32 = LEVELS * (SIDE as u32).pow(3);

fn frames_for(probes: u32) -> u32 {
    if probes == 0 {
        return 0;
    }
    // While at least 32 different jobs remain, each dispatch eliminates >=32
    // passes. With <32 jobs left all are visited, and finish in <=4 dispatches.
    (probes * PASSES).div_ceil(BUDGET) + PASSES - 1
}
fn newly_exposed(old: [i32; 3], new: [i32; 3]) -> u32 {
    (0..LEVELS)
        .map(|lod| {
            let scale = 1 << lod;
            let retained: u32 = (0..3)
                .map(|j| {
                    let d = old[j].div_euclid(scale).abs_diff(new[j].div_euclid(scale));
                    (SIDE as u32).saturating_sub(d)
                })
                .product();
            (SIDE as u32).pow(3) - retained
        })
        .sum()
}

#[derive(Default)]
pub(super) struct Window {
    center: Option<[i32; 3]>,
    left: u32,
    pub phase: u32,
}
impl Window {
    pub fn plan(&mut self, camera: [i32; 3], reset: bool, encoded: bool) -> bool {
        if encoded {
            self.left = self.left.saturating_sub(1);
            self.phase = (self.phase + 1) % (TOTAL / BUDGET);
        }
        let old = self.center.replace(camera);
        if reset || old.is_none() {
            self.left = frames_for(TOTAL);
            self.phase = 0;
        } else if let Some(old) = old {
            self.left = (self.left + frames_for(newly_exposed(old, camera))).min(frames_for(TOTAL));
        }
        self.left != 0
    }

    pub fn abort(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_epochs_sleep_and_only_integer_scroll_reawakens() {
        let mut p = Window::default();
        for i in 0..195 {
            assert!(p.plan([0; 3], false, i > 0));
        }
        assert!(!p.plan([0; 3], false, true));
        assert_eq!(newly_exposed([0; 3], [1, 0, 0]), 64);
        assert!(p.plan([1, 0, 0], false, false));
        for _ in 1..11 {
            assert!(p.plan([1, 0, 0], false, true));
        }
        assert!(!p.plan([1, 0, 0], false, true));
        assert_eq!(newly_exposed([0; 3], [-1, 0, 0]), 192);
        assert_eq!(newly_exposed([0; 3], [400; 3]), TOTAL);
        p.abort();
        assert!(p.plan([1, 0, 0], false, false));
        for _ in 0..1000 {
            assert!(
                p.plan([1, 0, 0], false, false),
                "unsubmitted frame cannot settle"
            );
        }
    }
    #[test]
    fn motion_preserves_bound_with_arbitrary_occupancy() {
        let mut window = Window::default();
        let mut state = [([i32::MIN; 3], 0u32); TOTAL as usize];
        let mut epoch = 0;
        for frame in 0..800u32 {
            let cam = if frame < 196 {
                [0; 3]
            } else if frame < 286 {
                [1, 0, 0]
            } else if frame < 320 {
                [-(frame as i32), 0, 17]
            } else {
                [-19, 7, 3]
            };
            let reset = frame == 430;
            if reset {
                epoch += 1;
                for s in &mut state {
                    s.1 = 0;
                }
            }
            let awake = window.plan(cam, reset, frame != 0);
            let mut work = 0;
            for k in 0..TOTAL {
                let seq = (window.phase * BUDGET + k) % TOTAL;
                let l = seq % 3;
                let q = ((seq / 3) * 313) & 511;
                let xyz = [q & 7, (q >> 3) & 7, q >> 6];
                let coords = std::array::from_fn(|axis| {
                    let low = cam[axis].div_euclid(1 << l) - 4;
                    low + (xyz[axis] as i32 - low).rem_euclid(8)
                });
                let s = &mut state[(l * 512 + q) as usize];
                if s.0 != coords {
                    s.0 = coords;
                    s.1 = 0;
                }
                if s.1 < 4 {
                    assert!(awake, "frame {frame}, wrongly sleeping, epoch {epoch}");
                    s.1 = if (q + epoch) % 7 == 0 { 4 } else { s.1 + 1 };
                    work += 1;
                    if work == BUDGET {
                        break;
                    }
                }
            }
        }
        assert!(!window.plan([-19, 7, 3], false, true));
    }
}
