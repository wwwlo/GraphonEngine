//! Offline Ambient Cube lifecycle telemetry. GPU readbacks are opt-in and
//! intentionally excluded from clean timing fixtures.
use super::{Renderer, dump_texture, hybrid::flag, read_prefix};
use std::{collections::BTreeMap, fmt::Write, fs, path::Path};
use wgpu::{Device, Queue};

pub struct Capture {
    enabled: bool,
    snapshots: bool,
    arena: bool,
    switch: BTreeMap<u32, bool>,
    rows: String,
}

impl Capture {
    pub fn new() -> Self {
        let snapshots = flag("GRAPHON_AMBIENT_BENCH_CAPTURE");
        let mut switch = BTreeMap::new();
        for rule in std::env::var("GRAPHON_AMBIENT_BENCH_SWITCH")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
        {
            let (idx, val) = rule.split_once(':').expect("sample:0|1");
            assert!(matches!(val, "0" | "1"));
            assert!(switch.insert(idx.parse().unwrap(), val == "1").is_none());
        }
        Self {
            enabled: snapshots || !switch.is_empty() || flag("GRAPHON_AMBIENT_BENCH_STATUS"),
            snapshots,
            arena: flag("GRAPHON_AMBIENT_BENCH_ARENA"),
            switch,
            rows: "period,index,route,source_generation,hybrid_ambient,update_planned\n".into(),
        }
    }

    pub fn configure(&self, scene: &mut graphon_render::snapshot::RenderSnapshot, index: u32) {
        if let Some((_, enabled)) = self.switch.range(..=index).next_back() {
            scene.ssrtgi.ambient_cube = *enabled;
        }
    }

    pub fn status(&mut self, r: &Renderer, period: &str, index: u32) {
        if self.enabled {
            let s = r.ssrtgi_hybrid_status();
            writeln!(
                self.rows,
                "{period},{index},{:?},{},{},{}",
                s.phase, s.source_generation, s.ambient_cube, s.ambient_update_planned
            )
            .unwrap();
        }
    }

    pub fn raw(&self, d: &Device, q: &Queue, r: &Renderer, prefix: &str, out: &Path) {
        if !self.snapshots {
            return;
        }
        let s = r.ssrtgi_hybrid_status();
        let groups = if s.ambient_update_planned {
            let b = r
                .ambient_cube_hybrid_indirect()
                .expect("published update arguments");
            let data = read_prefix(d, q, b, 12);
            let a = |i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
            assert!(a(0) <= 32 && a(4) == 1 && a(8) == 1);
            a(0)
        } else {
            0
        };
        fs::write(
            out.join(format!("{prefix}-ac-dispatch.txt")),
            format!(
                "hybrid={} planned={} groups={}\n",
                s.ambient_cube, s.ambient_update_planned, groups
            ),
        )
        .unwrap();
        if self.arena && s.ambient_cube {
            let (_, arena) = r
                .ambient_cube_diagnostic_buffers()
                .expect("published Hybrid Ambient arena");
            fs::write(
                out.join(format!("{prefix}-ac-exact-arena.bin")),
                read_prefix(d, q, arena, arena.size()),
            )
            .unwrap();
        }
        let (normal, _, _) = r
            .readback_source("gbuffer1")
            .expect("normal classification buffer");
        dump_texture(d, q, &normal, &out.join(format!("{prefix}-gbuffer1")));
    }

    pub fn save(self, out: &Path) {
        if self.enabled {
            fs::write(out.join("ambient-status.csv"), self.rows).unwrap();
        }
    }
}
