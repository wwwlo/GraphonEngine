//! Source-frame GPU measurements. Totals are measured pass sums, not GPU wall time.
use super::MAX_STAGES;
use graphon_render::profiler_audit::AuditCounters;
use graphon_render::render_graph::PassKey;

#[derive(Clone, Copy, Debug)]
pub(super) struct Split {
    // raygen[4], traversal (or geometry)[16], shading[16], reduction,
    // accumulation, and the optional proxy hit resolution[16].
    slots: [Option<f32>; 54],
    seen: u64,
    proxy_breakdown: bool,
}
impl Default for Split {
    fn default() -> Self {
        Self {
            slots: [None; 54],
            seen: 0,
            proxy_breakdown: false,
        }
    }
}

fn sum_all(iter: impl IntoIterator<Item = Option<f32>>) -> Option<f32> {
    iter.into_iter().sum::<Option<f32>>()
}

impl Split {
    fn index(label: &str) -> Option<usize> {
        let mut words = label.split_ascii_whitespace();
        if words.next()? != "WebRay" {
            return None;
        }
        fn index(s: Option<&str>) -> Option<usize> {
            s?.parse().ok().filter(|v| *v < 4)
        }
        let i = match (words.next()?, words.next()) {
            ("raygen", Some("path")) => index(words.next())?,
            (
                kind @ ("traversal" | "shading" | "proxy_geometry" | "proxy_hit_resolve"),
                Some("path"),
            ) => {
                let path = index(words.next())?;
                if words.next()? != "bounce" {
                    return None;
                }
                let start = match kind {
                    "shading" => 20,
                    "proxy_hit_resolve" => 38,
                    _ => 4,
                };
                start + index(words.next())? * 4 + path
            }
            ("sample", Some("reduction")) => 36,
            ("accumulation", None) => 37,
            _ => return None,
        };
        words.next().is_none().then_some(i)
    }
    fn insert(&mut self, label: &str, ms: Option<f32>) {
        if let Some(i) = Self::index(label) {
            self.proxy_breakdown |= label.starts_with("WebRay proxy_");
            let bit = 1u64 << i;
            // Expected exactly once in the staged renderer. An ambiguous duplicate
            // invalidates this slot and any aggregate requiring it.
            self.slots[i] = if self.seen & bit == 0 { ms } else { None };
            self.seen |= bit;
        }
    }
    fn measured(&self) -> usize {
        self.slots.iter().flatten().count()
    }
    fn traversal_range(&self, start: usize, end: usize) -> Option<f32> {
        let geometry = sum_all(self.slots[start..end].iter().copied())?;
        if self.proxy_breakdown {
            Some(geometry + sum_all(self.slots[start + 34..end + 34].iter().copied())?)
        } else {
            Some(geometry)
        }
    }

    fn proxy_phase(&self, hit_resolve: bool) -> Option<f32> {
        if !self.proxy_breakdown {
            return None;
        }
        let start = if hit_resolve { 38 } else { 4 };
        sum_all(self.slots[start..start + 16].iter().copied())
    }

    fn by_depth(&self, shading: bool, d: usize) -> Option<f32> {
        let start = (if shading { 20 } else { 4 }) + d * 4;
        if shading {
            sum_all(self.slots[start..start + 4].iter().copied())
        } else {
            self.traversal_range(start, start + 4)
        }
    }
    fn totals(&self) -> [Option<f32>; 7] {
        let raygen = sum_all(self.slots[0..4].iter().copied());
        let traversal = self.traversal_range(4, 20);
        let shade = sum_all(self.slots[20..36].iter().copied());
        // Secondary visits (d=1..3) form a subset, never an additional stage.
        let secondary = sum_all([
            self.traversal_range(8, 20),
            sum_all(self.slots[24..36].iter().copied()),
        ]);
        let expected = if self.proxy_breakdown { 54 } else { 38 };
        [
            raygen,
            traversal,
            shade,
            secondary,
            self.slots[36],
            self.slots[37],
            sum_all(self.slots[..expected].iter().copied()),
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MeasuredGpu {
    pub frame: u64,
    pub delivery_frame: u64,
    pub stage_ms: [Option<f32>; MAX_STAGES],
    pub measured_passes: usize,
    pub invalid_passes: usize,
    pub split: Split,
    pub fused: Option<f32>,
    pub filter: Option<f32>,
    pub resolve: Option<f32>,
    pub post: Option<f32>,
    pub publish: Option<f32>,
    pub rt_prep: [Option<f32>; 4],
    pub async_join_gap: Option<f32>,
}

fn pathtrace_stage() -> Option<usize> {
    static INDEX: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *INDEX.get_or_init(|| {
        graphon_render::render_graph::topology()
            .passes
            .iter()
            .position(|p| p.name == "path_trace")
    })
}

impl MeasuredGpu {
    pub(super) fn from_pairs<'a>(
        frame: u64,
        delivery_frame: u64,
        pairs: impl Iterator<Item = (&'a PassKey, Option<f32>)>,
    ) -> Self {
        let mut gpu = Self {
            frame,
            delivery_frame,
            stage_ms: [None; MAX_STAGES],
            measured_passes: 0,
            invalid_passes: 0,
            split: Split::default(),
            fused: None,
            filter: None,
            resolve: None,
            post: None,
            publish: None,
            rt_prep: [None; 4],
            async_join_gap: None,
        };
        for (key, value) in pairs {
            if key.label.is_empty() {
                continue;
            }
            let ms = value.filter(|v| v.is_finite() && *v >= 0.0);
            if Some(key.stage) == pathtrace_stage() && key.label.starts_with("WebRay ") {
                gpu.split.insert(&key.label, ms);
            }
            let Some(ms) = ms else {
                gpu.invalid_passes += 1;
                continue;
            };
            let Some(stage) = gpu.stage_ms.get_mut(key.stage) else {
                if key.stage == usize::MAX {
                    if key.label == "async_graphics_join_gap" {
                        gpu.async_join_gap = Some(ms);
                    }
                    if let Some(i) = [
                        "rt_deform",
                        "rt_blas_build",
                        "rt_blas_refit",
                        "rt_tlas_build",
                    ]
                    .iter()
                    .position(|v| *v == key.label)
                    {
                        gpu.rt_prep[i] = Some(gpu.rt_prep[i].unwrap_or_default() + ms);
                    }
                }
                continue;
            };
            *stage = Some(stage.unwrap_or_default() + ms);
            gpu.measured_passes += 1;
            if Some(key.stage) != pathtrace_stage() {
                continue;
            }
            match key.label.as_str() {
                "pathtrace trace" => gpu.fused = Some(ms),
                "pathtrace filter" => gpu.filter = Some(ms),
                "pathtrace resolve" | "WebRay accumulation" => gpu.resolve = Some(ms),
                "pathtrace post" => gpu.post = Some(ms),
                "transport link publish" => gpu.publish = Some(ms),
                _ => {}
            }
        }
        gpu
    }

    pub(super) fn measured_sum(&self) -> Option<f32> {
        (self.measured_passes != 0).then(|| self.stage_ms.iter().flatten().sum())
    }
}

pub(super) fn legacy_ms(value: Option<f32>) -> String {
    value.map(|v| format!("{v:.3}")).unwrap_or_default()
}

fn precise(value: Option<f32>) -> Option<String> {
    value.map(|v| format!("{v:.6}"))
}

fn escaped(value: &str) -> std::borrow::Cow<'_, str> {
    if value.contains([';', '"', '\r', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\"")).into()
    } else {
        value.into()
    }
}

fn depth(a: Option<&AuditCounters>, i: usize) -> Option<u64> {
    match a {
        Some(AuditCounters::Work { depths, .. }) => depths.get(i).copied(),
        _ => None,
    }
}

// One definition for both header and data keeps sparse modes column-aligned.
macro_rules! columns {
    (|$s:ident,$c:ident,$g:ident,$totals:ident,$p:ident,$a:ident| $($name:literal => $value:expr),+ $(,)?) => {
        pub(super) const COLUMNS: &[&str] = &[$($name),+];
        pub(super) fn row(out: &mut String, $s: &super::FrameSample) {
            use std::fmt::Write as _;
            let $c = $s.webray_context.as_ref();
            let $g = $s.gpu_source.as_ref();
            let $totals = $g.map(|g| g.split.totals()).unwrap_or_default();
            let $p = &$s.prep_parts;
            let $a = $s.audit_source.as_ref().filter(|(a, _)| a.valid).map(|(a,_)| &a.counters);
            $(out.push(';'); if let Some(value) = $value { write!(out, "{value}").unwrap(); })+
        }
    };
}

pub(super) fn header(out: &mut String) {
    for name in COLUMNS {
        out.push(';');
        out.push_str(name);
    }
}

columns! { |s,c,g,totals,p,a|
    "profiler_schema_version" => Some(2),
    "profiler_stream_id" => Some(s.profiler_stream_id),
    "gpu_timestamp_requested" => c.map(|c| u8::from(c.timestamp_requested)),
    "gpu_timestamp_supported" => c.map(|c| u8::from(c.timestamp_supported)),
    "gpu_timestamp_status" => c.map(|c| escaped(c.timestamp_status)),
    "gpu_unmatched_source_stream" => s.unmatched_gpu_source.map(|x| x.0),
    "gpu_unmatched_source_frame" => s.unmatched_gpu_source.map(|x| x.1),
    "webray_audit_unmatched_source_stream" => s.unmatched_audit_source.map(|x| x.0),
    "webray_audit_unmatched_source_frame" => s.unmatched_audit_source.map(|x| x.1),
    "gpu_timestamp_valid" => Some(u8::from(g.is_some_and(|gpu| gpu.measured_passes != 0))),
    "gpu_source_frame" => g.map(|g| g.frame),
    "gpu_received_frame" => g.map(|g| g.delivery_frame),
    "gpu_readback_lag_frames" => g.and_then(|g| g.delivery_frame.checked_sub(g.frame)),
    "gpu_pass_pairs_valid" => g.map(|g| g.measured_passes),
    "gpu_pass_pairs_invalid" => g.map(|g| g.invalid_passes),
    "webray_mode" => c.map(|c| escaped(c.mode)),
    "webray_path" => c.map(|c| escaped(c.path)),
    "webray_backend" => c.map(|c| escaped(c.backend)),
    "webray_fallback" => c.map(|c| escaped(c.fallback)),
    "webray_audit_page" => c.map(|c| escaped(c.audit)),
    "webray_profile_requested" => c.map(|c| u8::from(c.profile_requested)),
    "webray_adaptive_requested" => c.map(|c| u8::from(c.adaptive_requested)),
    "webray_adaptive_active" => c.map(|c| u8::from(c.adaptive_active)),
    "webray_reuse_requested" => c.map(|c| u8::from(c.reuse_requested)),
    "webray_reuse_active" => c.map(|c| u8::from(c.reuse_active)),
    "webray_history_valid" => c.map(|c| u8::from(c.history_valid)),
    "webray_temporal_enabled" => c.map(|c| u8::from(c.temporal_enabled)),
    "webray_accumulation_enabled" => c.map(|c| u8::from(c.accumulation_enabled)),
    "webray_denoise_enabled" => c.map(|c| u8::from(c.denoise_enabled)),
    "webray_viewport_width" => c.map(|c| c.viewport[0]),
    "webray_viewport_height" => c.map(|c| c.viewport[1]),
    "webray_trace_width" => c.map(|c| c.trace_size[0]),
    "webray_trace_height" => c.map(|c| c.trace_size[1]),
    "webray_paths_min" => c.map(|c| c.paths_min),
    "webray_paths_max" => c.map(|c| c.paths_max),
    "webray_max_closest_per_path" => c.map(|c| c.max_closest_per_path),
    "webray_native_instances" => c.map(|c| c.native_instances),
    "webray_split_pairs" => g.map(|g| g.split.measured()),
    "webray_split_expected_pairs" => c.filter(|c| c.path == "split").map(|_| if c.is_some_and(|c| c.proxy_breakdown) { 54 } else { 38 }),
    "webray_fused_trace_gpu_ms" => precise(g.and_then(|g| g.fused)),
    "webray_filter_gpu_ms" => precise(g.and_then(|g| g.filter)),
    "webray_resolve_gpu_ms" => precise(g.and_then(|g| g.resolve)),
    "webray_post_gpu_ms" => precise(g.and_then(|g| g.post)),
    "webray_transport_publish_gpu_ms" => precise(g.and_then(|g| g.publish)),
    "webray_raygen_gpu_ms" => precise(totals[0]),
    "webray_traversal_material_gpu_ms" => precise(totals[1]),
    "webray_shading_nee_gpu_ms" => precise(totals[2]),
    "webray_secondary_subset_gpu_ms" => precise(totals[3]),
    "webray_reduction_gpu_ms" => precise(totals[4]),
    "webray_split_accumulation_gpu_ms" => precise(totals[5]),
    "webray_split_sum_gpu_ms" => precise(totals[6]),
    "webray_traversal_d0_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(false,0))),
    "webray_shading_d0_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(true,0))),
    "webray_traversal_d1_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(false,1))),
    "webray_shading_d1_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(true,1))),
    "webray_traversal_d2_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(false,2))),
    "webray_shading_d2_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(true,2))),
    "webray_traversal_d3_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(false,3))),
    "webray_shading_d3_gpu_ms" => precise(g.and_then(|g| g.split.by_depth(true,3))),
    "gi_proxy_count" => Some(p.gi_proxy_count),
    "gi_proxy_bytes" => Some(p.gi_proxy_bytes),
    "gi_proxy_needed" => Some(u8::from(p.gi_proxy_needed)),
    "gi_proxy_rebuilt" => Some(u8::from(p.gi_proxy_rebuilt)),
    "native_cached_blas" => Some(p.native_rt.cached_blas),
    "native_tlas_builds" => Some(p.native_rt.tlas_builds),
    "native_vertex_transfer_bytes" => Some(p.native_rt.vertex_bytes),
    "instance_resident_bytes" => Some(p.instance_resident_bytes),
    "instance_upload_bytes" => Some(p.instance_upload_bytes),
    "renderer_upload_belt_bytes" => Some(s.upload_bytes[0]),
    "renderer_upload_direct_bytes" => Some(s.upload_bytes[1]),
    "rt_wide_sidecar_bytes" => Some(p.ray_scene.wide_bytes),
    "webray_audit_capture_status" => c.map(|c| escaped(c.audit_capture)),
    "webray_audit_valid" => s.audit_source.as_ref().map(|(a,_)| u8::from(a.valid)),
    "webray_audit_source_frame" => s.audit_source.as_ref().map(|(a, _)| a.frame_index),
    "webray_audit_received_frame" => s.audit_source.as_ref().map(|(_, f)| f),
    "webray_audit_pixels" => s.audit_source.as_ref().map(|(a, _)| a.pixels),
    "webray_audit_covered_pixels" => match a { Some(AuditCounters::Work { covered, .. }) => Some(covered), _ => None },
    "webray_audit_closest_depth_0" => depth(a,0),
    "webray_audit_closest_depth_1" => depth(a,1),
    "webray_audit_closest_depth_2" => depth(a,2),
    "webray_audit_closest_depth_3" => depth(a,3),
    "webray_audit_closest_depth_4" => depth(a,4),
    "webray_audit_tlas_or_proxy_nodes" => match a { Some(AuditCounters::Work { tlas_or_proxy_nodes, .. }) => Some(tlas_or_proxy_nodes), _ => None },
    "webray_audit_blas_nodes" => match a { Some(AuditCounters::Work { blas_nodes, .. }) => Some(blas_nodes), _ => None },
    "webray_audit_primitive_tests" => match a { Some(AuditCounters::Work { primitive_tests, .. }) => Some(primitive_tests), _ => None },
    "webray_audit_closest_hits" => match a { Some(AuditCounters::Rays { closest_hits, .. }) => Some(closest_hits), _ => None },
    "webray_audit_closest_misses" => match a { Some(AuditCounters::Rays { closest_misses, .. }) => Some(closest_misses), _ => None },
    "webray_audit_shadow_queries" => match a { Some(AuditCounters::Rays { shadow_queries, .. }) => Some(shadow_queries), _ => None },
    "webray_audit_native_candidates" => match a { Some(AuditCounters::Rays { native_reported_candidates, .. }) => Some(native_reported_candidates), _ => None },
    "gpu_async_graphics_join_gap_ms" => precise(g.and_then(|g| g.async_join_gap)),
    "webray_proxy_geometry_gpu_ms" => precise(g.and_then(|g| g.split.proxy_phase(false))),
    "webray_proxy_hit_resolve_gpu_ms" => precise(g.and_then(|g| g.split.proxy_phase(true))),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiler_panel::{csv_of, PanelState, ProfilerHistory};
    use graphon_render::{
        profiler_export::{ResolvedProfilerGpu, WebRayContext},
        render_graph::FrameReport,
    };

    fn report(stream: u64, frame: u64, mode: &'static str) -> FrameReport {
        let mut r = FrameReport::new(frame, 1.0, pathtrace_stage().unwrap() + 1);
        r.profiler_stream_id = stream;
        r.webray_context = Some(WebRayContext {
            mode,
            path: "fused",
            backend: "proxy",
            timestamp_status: "queued",
            ..Default::default()
        });
        let path = &mut r.stages[pathtrace_stage().unwrap()];
        path.cpu_ms = 1.25;
        path.gpu_ms = 999.; // stale UI preview: must NEVER appear in CSV.
        r
    }

    fn key(label: impl Into<String>) -> PassKey {
        PassKey {
            stage: pathtrace_stage().unwrap(),
            label: label.into(),
            occurrence: 0,
        }
    }

    fn read(csv: &str, row: usize, column: &str) -> String {
        let mut lines = csv.lines();
        let col = lines
            .next()
            .unwrap()
            .split(';')
            .position(|n| n == column)
            .unwrap();
        lines
            .nth(row)
            .unwrap()
            .split(';')
            .nth(col)
            .unwrap()
            .to_string()
    }

    #[test]
    fn webray_csv_source_frame_join_distinguishes_zero_from_missing_and_deduplicates() {
        let mut panel = PanelState::default();
        for f in [17, 18] {
            panel.push_frame(&report(3, f, "indirect_gi"), 16., 1.);
        }
        let mut delivery = report(3, 21, "camera_pt");
        delivery.resolved_profiler_gpu = Some(ResolvedProfilerGpu {
            stream_id: 3,
            frame_index: 17,
            passes: vec![
                (key("pathtrace trace"), Some(0.)),
                (key("pathtrace filter"), None),
            ]
            .into(),
        });
        panel.push_frame(&delivery, 17., 2.);
        panel.push_frame(&delivery, 19., 3.); // duplicate must not add another row.
        let csv = csv_of(&panel.history);
        assert_eq!(csv.lines().count(), 4);
        assert_eq!(read(&csv, 0, "gpu_source_frame"), "17");
        assert_eq!(read(&csv, 0, "gpu_received_frame"), "21");
        assert_eq!(read(&csv, 0, "gpu_readback_lag_frames"), "4");
        assert_eq!(read(&csv, 0, "gpu_timestamp_valid"), "1");
        assert_eq!(read(&csv, 0, "gpu_ms"), "0.000");
        assert_eq!(read(&csv, 0, "st_path_trace_gpu"), "0.000");
        assert_eq!(read(&csv, 0, "st_path_trace"), "1.250");
        assert_eq!(read(&csv, 0, "gpu_pass_pairs_invalid"), "1");
        assert_eq!(read(&csv, 0, "webray_fused_trace_gpu_ms"), "0.000000");
        assert_eq!(read(&csv, 0, "webray_filter_gpu_ms"), "");
        assert_eq!(read(&csv, 0, "webray_traversal_material_gpu_ms"), "");
        assert_eq!(read(&csv, 0, "webray_mode"), "indirect_gi");
        for row in [1, 2] {
            assert_eq!(read(&csv, row, "gpu_timestamp_valid"), "0");
            assert_eq!(read(&csv, row, "gpu_ms"), "");
            assert_eq!(read(&csv, row, "st_path_trace_gpu"), "");
        }
        assert_eq!(read(&csv, 2, "webray_mode"), "camera_pt");
    }

    #[test]
    fn webray_csv_eviction_resize_and_renderer_restart_do_not_relabel_readback() {
        let mut panel = PanelState::default();
        panel.window = 2;
        for f in [40, 41, 42] {
            panel.push_frame(&report(3, f, "indirect_gi"), 1., 0.);
        }
        panel.window = 3;
        let mut reset = report(4, 41, "camera_pt"); // reused frame number, distinct stream.
        reset.resolved_profiler_gpu = Some(ResolvedProfilerGpu {
            stream_id: 3,
            frame_index: 40,
            passes: vec![(key("pathtrace trace"), Some(9.))].into(),
        });
        panel.push_frame(&reset, 1., 0.);
        let packet = ResolvedProfilerGpu {
            stream_id: 3,
            frame_index: 41,
            passes: vec![(key("pathtrace trace"), Some(1.75))].into(),
        };
        panel.history.attach_resolved_gpu(&packet, 43);
        panel.history.attach_resolved_gpu(&packet, 98);
        let csv = csv_of(&panel.history);
        assert_eq!(read(&csv, 0, "profiler_stream_id"), "3");
        assert_eq!(read(&csv, 0, "gpu_received_frame"), "43");
        assert_eq!(read(&csv, 0, "gpu_ms"), "1.750");
        assert_eq!(read(&csv, 2, "profiler_stream_id"), "4");
        assert_eq!(read(&csv, 2, "gpu_unmatched_source_stream"), "3");
        assert_eq!(read(&csv, 2, "gpu_unmatched_source_frame"), "40");
        assert_eq!(read(&csv, 2, "gpu_ms"), "");
        let mut empty = ProfilerHistory::new(1);
        empty.attach_resolved_gpu(&packet, 42);
        assert!(empty.is_empty());
    }

    #[test]
    fn webray_csv_audit_pages_join_independently_and_inapplicable_cells_stay_blank() {
        use graphon_render::profiler_audit::ResolvedProfilerAudit;
        let mut panel = PanelState::default();
        for (f, page) in [(0, "work"), (1, "rays"), (2, "off")] {
            let mut r = report(8, f, "indirect_gi");
            r.webray_context.as_mut().unwrap().audit = page;
            panel.push_frame(&r, 1., 0.);
        }
        let work = ResolvedProfilerAudit {
            stream_id: 8,
            frame_index: 0,
            pixels: 16,
            valid: true,
            counters: AuditCounters::Work {
                covered: 4,
                depths: [16, 11, 4, 0, 0],
                tlas_or_proxy_nodes: 123,
                blas_nodes: 0,
                primitive_tests: 78,
            },
        };
        let rays = ResolvedProfilerAudit {
            stream_id: 8,
            frame_index: 1,
            pixels: 16,
            valid: true,
            counters: AuditCounters::Rays {
                closest_hits: 11,
                closest_misses: 20,
                shadow_queries: 5,
                native_reported_candidates: 0,
            },
        };
        let mut delivery = report(8, 3, "indirect_gi");
        delivery.resolved_profiler_audit = Some(work);
        panel.push_frame(&delivery, 1., 0.);
        // Re-observing the same CPU report with another stream packet must not
        // duplicate CPU time or require a coincident timestamp.
        delivery.resolved_profiler_audit = Some(rays);
        panel.push_frame(&delivery, 1., 0.);
        let csv = csv_of(&panel.history);
        assert_eq!(read(&csv, 0, "webray_audit_source_frame"), "0");
        assert_eq!(read(&csv, 0, "webray_audit_closest_depth_3"), "0");
        assert_eq!(read(&csv, 0, "webray_audit_tlas_or_proxy_nodes"), "123");
        assert_eq!(read(&csv, 0, "webray_audit_shadow_queries"), "");
        assert_eq!(read(&csv, 0, "gpu_ms"), "");
        assert_eq!(read(&csv, 1, "webray_audit_source_frame"), "1");
        assert_eq!(read(&csv, 1, "webray_audit_received_frame"), "3");
        assert_eq!(read(&csv, 1, "webray_audit_shadow_queries"), "5");
        assert_eq!(read(&csv, 1, "webray_audit_closest_depth_0"), "");
        assert_eq!(read(&csv, 2, "webray_audit_pixels"), "");
    }

    #[test]
    fn webray_csv_proxy_split_partitions_geometry_and_hit_processing() {
        let mut split = Split::default();
        for path in 0..4 {
            split.insert(&format!("WebRay raygen path {path}"), Some(0.25));
            for d in 0..4 {
                split.insert(
                    &format!("WebRay proxy_geometry path {path} bounce {d}"),
                    Some(2.0),
                );
                split.insert(
                    &format!("WebRay proxy_hit_resolve path {path} bounce {d}"),
                    Some(0.5),
                );
                split.insert(&format!("WebRay shading path {path} bounce {d}"), Some(1.0));
            }
        }
        split.insert("WebRay sample reduction", Some(0.5));
        split.insert("WebRay accumulation", Some(0.125));
        assert_eq!(split.measured(), 54);
        assert_eq!(split.proxy_phase(false), Some(32.0));
        assert_eq!(split.proxy_phase(true), Some(8.0));
        assert_eq!(split.totals()[1], Some(40.0));
        assert_eq!(split.totals()[6], Some(57.625));
        split.insert("WebRay proxy_hit_resolve path 0 bounce 0", Some(0.5));
        assert_eq!(split.measured(), 53);
        assert_eq!(split.proxy_phase(false), Some(32.0));
        assert_eq!(split.proxy_phase(true), None);
        assert_eq!(split.totals()[1], None);
        assert_eq!(split.totals()[6], None);
    }

    #[test]
    fn webray_csv_split_coverage_and_no_nested_double_counting() {
        let mut pairs = Vec::new();
        for path in 0..4 {
            pairs.push((key(format!("WebRay raygen path {path}")), Some(0.25)));
            for d in 0..4 {
                pairs.push((
                    key(format!("WebRay traversal path {path} bounce {d}")),
                    Some(2.),
                ));
                pairs.push((
                    key(format!("WebRay shading path {path} bounce {d}")),
                    Some(1.),
                ));
            }
        }
        pairs.push((key("WebRay sample reduction"), Some(0.5)));
        pairs.push((key("WebRay accumulation"), Some(0.125)));
        let gpu = |pairs: &[(PassKey, Option<f32>)]| {
            MeasuredGpu::from_pairs(8, 9, pairs.iter().map(|(k, m)| (k, *m)))
        };
        let complete = gpu(&pairs);
        assert_eq!(complete.split.measured(), 38);
        assert_eq!(
            complete.split.totals(),
            [
                Some(1.),
                Some(32.),
                Some(16.),
                Some(36.),
                Some(0.5),
                Some(0.125),
                Some(49.625)
            ]
        );
        assert_eq!(complete.measured_sum(), Some(49.625));
        assert_eq!(complete.split.by_depth(false, 2), Some(8.));
        let duplicate = pairs[1].clone();
        pairs.push(duplicate);
        assert_eq!(gpu(&pairs).split.measured(), 37);
        assert_eq!(gpu(&pairs).split.totals()[6], None);
        pairs.pop();
        pairs[1].1 = None; // one invalid query at d0: secondary depths are still complete.
        let incomplete = gpu(&pairs);
        assert_eq!(incomplete.split.measured(), 37);
        assert_eq!(incomplete.invalid_passes, 1);
        assert_eq!(incomplete.split.totals()[1], None);
        assert_eq!(incomplete.split.totals()[3], Some(36.));
        assert_eq!(incomplete.split.totals()[6], None);
    }
}
