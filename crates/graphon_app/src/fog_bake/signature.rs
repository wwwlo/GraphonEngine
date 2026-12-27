//! Versioned byte encoding with explicit lengths/endian. Hashing on the worker,
//! never in the render loop. The editor marker intentionally skips vertex data.
use super::*;
pub(super) struct Digest(u64);
impl Digest {
    pub fn new() -> Self {
        Self(0xcbf29ce484222325)
    }
    pub fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.bytes(&if v == 0. { 0u32 } else { v.to_bits() }.to_le_bytes());
    }
    pub fn tags(&mut self, tags: &[String]) {
        let mut words: Vec<&str> = tags.iter().map(String::as_str).collect();
        words.sort_unstable();
        words.dedup();
        self.u64(words.len() as u64);
        for w in words {
            self.u64(w.len() as u64);
            self.bytes(w.as_bytes());
        }
    }
    pub fn matrix(&mut self, m: Mat4) {
        for v in m.to_cols_array() {
            self.f32(v)
        }
    }
    pub fn finish(self) -> u64 {
        self.0.max(1)
    }
}
pub(super) fn header(m: Mat4, dims: [u32; 3], f: FogBakeFormat, rules: &[FogBakeRule]) -> Digest {
    let mut h = Digest::new();
    h.bytes(b"graphon-fog-bake");
    h.u64(ALGORITHM_VERSION as u64);
    h.matrix(m);
    for d in dims {
        h.u64(d as u64)
    }
    h.u64(match f {
        FogBakeFormat::R8Unorm => 1,
        FogBakeFormat::R16Float => 2,
    });
    h.u64(rules.len() as u64);
    for r in rules {
        h.tags(&r.tags);
        h.u64(r.include_children as u64);
        h.u64(match r.mode {
            FogRuleMode::AboveSurface => 1,
            FogRuleMode::BelowSurface => 2,
            FogRuleMode::AroundSurface => 3,
            FogRuleMode::InsideMesh => 4,
        });
        h.u64(match r.operation {
            FogRuleOp::Add => 1,
            FogRuleOp::Max => 2,
            FogRuleOp::Subtract => 3,
            FogRuleOp::Replace => 4,
            FogRuleOp::Exclude => 5,
        });
        h.bytes(&r.priority.to_le_bytes());
        for x in [r.offset, r.distance, r.falloff, r.density] {
            h.f32(x)
        }
    }
    h
}
pub(super) fn fingerprint_checked(i: &BakeInput, cancel: &AtomicBool) -> Result<u64, String> {
    let mut h = header(i.local_to_world, i.resolution, i.format, &i.rules);
    let mut src: Vec<_> = i.sources.iter().collect();
    src.sort_by_key(|s| s.id);
    h.u64(src.len() as u64);
    for s in src {
        h.u64(s.id);
        h.tags(&s.tags);
        h.u64(s.triangles.len() as u64);
        for chunk in s.triangles.chunks(1024) {
            check_cancel(cancel)?;
            for tri in chunk {
                for p in tri {
                    for &x in p {
                        h.f32(x);
                    }
                }
            }
        }
    }
    Ok(h.finish())
}
pub fn fingerprint(i: &BakeInput) -> u64 {
    fingerprint_checked(i, &AtomicBool::new(false)).expect("noncancelable fingerprint")
}
