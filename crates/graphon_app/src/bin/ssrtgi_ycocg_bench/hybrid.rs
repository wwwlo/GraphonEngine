//! Offline SSRTGI integration acceptance. Runs normal renderer stages; readbacks
//! and fallback toggles are explicit diagnostics, never enabled by editor use.
use super::{Renderer, dump_texture};
use graphon_runtime_config::{Key, Overrides, Value};
use std::{collections::BTreeMap, fmt::Write, fs, path::Path};
use wgpu::{Device, Queue};

pub fn flag(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}

pub struct HybridCase {
    status: bool,
    capture: bool,
    every_frame: bool,
    prefill: u32,
    hot: BTreeMap<u32, bool>,
    prefs: Overrides,
    rows: String,
    start: std::time::Instant,
}

impl HybridCase {
    pub fn new(r: &mut Renderer, prefs: &Overrides) -> Self {
        let capture = flag("GRAPHON_HYBRID_BENCH_CAPTURE");
        let every_frame = flag("GRAPHON_HYBRID_BENCH_HISTORY");
        let prefill = std::env::var("GRAPHON_HYBRID_BENCH_PREFILL")
            .ok()
            .map_or(0, |n| n.parse().expect("prefill frame count"));
        assert!(prefill <= 4096);
        let mut hot = BTreeMap::new();
        for entry in std::env::var("GRAPHON_HYBRID_BENCH_SWITCH")
            .unwrap_or_default()
            .split(',')
            .filter(|v| !v.is_empty())
        {
            let (f, v) = entry.split_once(':').expect("sample:0|1");
            assert!(matches!(v, "0" | "1"));
            assert!(hot.insert(f.parse().unwrap(), v == "1").is_none());
        }
        if !hot.is_empty() {
            assert!(
                Key::SsrtgiHybrid.external().is_none(),
                "unset GRAPHON_SSRTGI_HYBRID for a hot action"
            );
        }
        let status =
            flag("GRAPHON_HYBRID_BENCH_STATUS") || capture || every_frame || !hot.is_empty();
        r.set_ssrtgi_fresh_capture(capture);
        Self { status, capture, every_frame, prefill, hot, prefs:prefs.clone(), start:std::time::Instant::now(),
            rows: "phase,index,route,source_generation,terrain,borrowed_arena,source_history_reset,clip_phase,clip_generation,clip_pages,clip_pending,wall_ms,reason\n".into() }
    }

    pub fn prefill(&self) -> u32 {
        self.prefill
    }

    /// Two async publications (terrain bake and native pipeline compiler)
    /// must not shift the GI random index between processes. Pause only the
    /// warm-up of a quality fixture, without submitting extra hidden frames.
    pub fn settle(&self, r: &Renderer, last_warm: bool) {
        use graphon_render::stage::SsrtgiHybridPhase as Phase;
        let Ok(want) = std::env::var("GRAPHON_HYBRID_BENCH_WARM_PHASE") else {
            return;
        };
        let phase = r.ssrtgi_hybrid_status().phase;
        let at_goal = match want.as_str() {
            "exact" => phase == Phase::Exact,
            "clip" => phase == Phase::Clipmap,
            _ => panic!("unsupported warm phase {want}"),
        };
        if !at_goal {
            assert_ne!(
                phase,
                Phase::LegacyUnavailable,
                "{:?}",
                r.ssrtgi_hybrid_status()
            );
            assert!(
                !last_warm,
                "did not reach fixed-frame warm phase {want}: {:?}",
                r.ssrtgi_hybrid_status()
            );
            std::thread::sleep(std::time::Duration::from_millis(450));
        }
    }

    pub fn before(&mut self, i: u32) {
        if let Some(&v) = self.hot.get(&i) {
            self.prefs.set(Key::SsrtgiHybrid, Value::Bool(v)).unwrap();
            graphon_runtime_config::editor_runtime()
                .unwrap()
                .apply_live(Key::SsrtgiHybrid, &self.prefs);
            assert_eq!(Key::SsrtgiHybrid.enabled(), v);
        }
    }

    pub fn status(&mut self, r: &Renderer, phase: &str, frame: u32) {
        if !self.status {
            return;
        }
        let s = r.ssrtgi_hybrid_status();
        let c = r.sdf_clipmap_status();
        writeln!(
            self.rows,
            "{phase},{frame},{:?},{},{},{},{},{:?},{},{},{},{:.3},\"{}\"",
            s.phase,
            s.source_generation,
            s.terrain,
            s.borrowed_arena,
            s.history_reset,
            c.phase,
            c.source_generation,
            c.frame.resident,
            c.frame.pending,
            self.start.elapsed().as_secs_f64() * 1000.,
            s.reason.as_deref().unwrap_or("").replace('"', "\"\"")
        )
        .unwrap();
    }

    /// Data are named by sample index, not by absolute GPU frame index.
    /// Source frame is first row of frames.csv + sample, including prefill/warm.
    pub fn capture(&self, d: &Device, q: &Queue, r: &Renderer, out: &Path, i: u32, selected: bool) {
        if !(self.capture && selected || self.every_frame) {
            return;
        }
        if self.capture {
            let (t, fmt, _) = r
                .readback_source("SSRTGI fresh")
                .expect("explicit fresh pre-history capture missing");
            assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
            dump_texture(d, q, &t, &out.join(format!("sample-{i:04}-fresh")));
        }
        let (t, fmt, _) = r.readback_source("gi irradiance").expect("no resolved GI");
        assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
        dump_texture(d, q, &t, &out.join(format!("sample-{i:04}-resolved")));
    }

    pub fn save(self, out: &Path) -> String {
        if self.status {
            fs::write(out.join("hybrid-status.csv"), self.rows).unwrap();
        }
        format!(
            "hybrid: enabled={} capture={} every_sample={} prefill={} hot={:?}\n",
            Key::SsrtgiHybrid.enabled(),
            self.capture,
            self.every_frame,
            self.prefill,
            self.hot
        )
    }
}
