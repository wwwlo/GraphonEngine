//! Worst-case reservation: every sample may miss. Never clip a GPU job.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) struct Size {
    pub width: u32,
    pub height: u32,
    pub spp: u32,
    pub rays: u32,
    pub scratch: u64,
    pub jobs: u64,
}
impl Size {
    pub(super) fn plan(
        width: u32,
        height: u32,
        spp: u32,
        max_binding: u64,
        max_groups: u32,
    ) -> Option<Self> {
        if width == 0 || height == 0 || !matches!(spp, 1 | 2 | 4 | 8) {
            return None;
        }
        let pixels = width.checked_mul(height)?;
        let rays = pixels.checked_mul(spp)?;
        if rays.div_ceil(64) > max_groups {
            return None;
        }
        let scratch = 16 * (u64::from(rays) + 2 * u64::from(pixels));
        let jobs = 16 + 4 * u64::from(rays);
        if scratch.max(jobs) > max_binding || scratch + jobs + 12 > 64 << 20 {
            return None;
        }
        Some(Self {
            width,
            height,
            spp,
            rays,
            scratch,
            jobs,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_reservation_or_inline_never_truncates_misses() {
        let s = Size::plan(640, 360, 8, 128 << 20, 65535).unwrap();
        assert_eq!(s.rays, 1_843_200);
        assert_eq!(s.jobs, 16 + 4 * u64::from(s.rays));
        assert_eq!(s.scratch, 16 * (u64::from(s.rays) + 2 * 640 * 360));
        assert_eq!(s.jobs + s.scratch + 12, 44_236_828);
        assert!(Size::plan(1280, 720, 8, 128 << 20, 65535).is_none());
        assert!(Size::plan(640, 360, 8, 1 << 20, 65535).is_none());
        assert!(Size::plan(65, 1, 1, 1024 * 1024, 1).is_none());
        assert!(Size::plan(64, 1, 1, 1024 * 1024, 1).is_some());
        assert!(Size::plan(u32::MAX, u32::MAX, 8, u64::MAX, u32::MAX).is_none());
        assert!(Size::plan(0, 320, 8, u64::MAX, u32::MAX).is_none());
    }
}
