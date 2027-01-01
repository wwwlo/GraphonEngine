//! Measured GPU work for one exact CPU frame. A query pair that never wrote a
//! timestamp is not a measured zero, and partial sums aren't GPU wall time.

use graphon_render::{profiler_export::ResolvedProfilerGpu, render_graph::FrameReport};
use std::{collections::HashMap, ops::Range};

#[derive(Clone, Debug)]
pub(super) struct FrameGpu {
    source_frame: u64,
    stages: Vec<Vec<Option<f32>>>,
}

impl FrameGpu {
    pub(super) fn from_packet(report: &FrameReport, packet: &ResolvedProfilerGpu) -> Option<Self> {
        if (report.profiler_stream_id, report.frame_index) != (packet.stream_id, packet.frame_index)
        {
            return None;
        }
        // Identity, not query-pair order: parallel encoders may reserve pairs
        // in a different order. Ignore unnamed/unassociated preparation work.
        let mut by_key = HashMap::with_capacity(packet.passes.len());
        for (key, ms) in packet
            .passes
            .iter()
            .filter(|(k, _)| k.stage < report.stages.len() && !k.label.is_empty())
        {
            by_key
                .entry((key.stage, key.label.as_str(), key.occurrence))
                .and_modify(|value| *value = None) // ambiguous key, don't guess
                .or_insert(ms.filter(|v| v.is_finite() && *v >= 0.0));
        }
        let stages = report
            .stages
            .iter()
            .enumerate()
            .map(|(index, stage)| {
                let mut occurrences = HashMap::<&str, u32>::new();
                stage
                    .sub_passes
                    .iter()
                    .enumerate()
                    .map(|(sub, label)| {
                        // Count every occurrence, even a pass without a query (as in FrameReport::pair_keys).
                        let occurrence = occurrences.entry(label.as_str()).or_default();
                        let key = (index, label.as_str(), *occurrence);
                        *occurrence += 1;
                        stage.sub_pass_pairs.get(sub).copied().flatten()?;
                        by_key.get(&key).copied().flatten()
                    })
                    .collect()
            })
            .collect();
        Some(Self {
            source_frame: packet.frame_index,
            stages,
        })
    }

    pub(super) fn has_measurements(&self) -> bool {
        self.stages.iter().flatten().any(Option::is_some)
    }

    pub(super) fn source_frame(&self) -> u64 {
        self.source_frame
    }

    pub(super) fn pass_ms(&self, stage: usize, sub: usize) -> Option<f32> {
        self.stages.get(stage)?.get(sub).copied().flatten()
    }

    pub(super) fn summary(&self, stage: usize, range: Range<usize>) -> String {
        let Some(passes) = self.stages.get(stage).and_then(|passes| passes.get(range)) else {
            return "GPU —".to_owned();
        };
        let (measured, sum) = passes
            .iter()
            .flatten()
            .fold((0, 0.0_f64), |(n, sum), &ms| (n + 1, sum + f64::from(ms)));
        if measured == 0 {
            "GPU —".to_owned()
        } else if measured == passes.len() {
            format!("GPU {sum:.3} мс")
        } else {
            format!("GPU {sum:.3} мс ({measured}/{})", passes.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::render_graph::PassKey;

    fn source() -> FrameReport {
        let mut report = FrameReport::new(107, 1.0, 2);
        report.profiler_stream_id = 4;
        let stage = &mut report.stages[0];
        stage.sub_passes = ["copy", "ray", "ray", "ray", "no query"]
            .map(str::to_owned)
            .into();
        stage.sub_pass_pairs = vec![None, Some(2), None, Some(0), Some(1)];
        stage.pass_gpu_ms = vec![0.0, 91.0, 92.0, 93.0, 94.0]; // unrelated legacy readback
        let other = &mut report.stages[1];
        other.sub_passes = vec!["ray".into()];
        other.sub_pass_pairs = vec![Some(3)];
        report
    }

    fn key(stage: usize, label: &str, occurrence: u32) -> PassKey {
        PassKey {
            stage,
            label: label.to_owned(),
            occurrence,
        }
    }

    fn packet() -> ResolvedProfilerGpu {
        ResolvedProfilerGpu {
            stream_id: 4,
            frame_index: 107,
            passes: vec![
                (key(0, "ray", 2), Some(1.25)),
                (key(usize::MAX, "RT build", 0), Some(100.0)),
                (key(0, "no query", 0), None),
                (key(0, "ray", 0), Some(0.0)),
                (key(1, "ray", 0), Some(0.5)),
            ]
            .into(),
        }
    }

    #[test]
    fn frame_gpu_rejects_another_frame_or_renderer_even_with_identical_pass_names() {
        let report = source();
        let mut packet = packet();
        packet.frame_index -= 1;
        assert!(FrameGpu::from_packet(&report, &packet).is_none());
        packet.frame_index = report.frame_index;
        packet.stream_id += 1;
        assert!(FrameGpu::from_packet(&report, &packet).is_none());
    }

    #[test]
    fn frame_gpu_matches_logical_occurrence_not_pair_order_and_preserves_measured_zero() {
        let measured = FrameGpu::from_packet(&source(), &packet()).unwrap();
        assert_eq!(measured.source_frame(), 107);
        assert_eq!(measured.pass_ms(0, 0), None);
        assert_eq!(measured.pass_ms(0, 1), Some(0.0));
        assert_eq!(measured.pass_ms(0, 2), None);
        assert_eq!(measured.pass_ms(0, 3), Some(1.25));
        assert_eq!(measured.pass_ms(0, 4), None);
        assert_eq!(measured.pass_ms(1, 0), Some(0.5));
        assert_eq!(measured.pass_ms(212, 0), None);
    }

    #[test]
    fn frame_gpu_reports_selected_visit_coverage_not_whole_frame_or_queue_wall_time() {
        let measured = FrameGpu::from_packet(&source(), &packet()).unwrap();
        assert_eq!(measured.summary(0, 0..5), "GPU 1.250 мс (2/5)");
        assert_eq!(measured.summary(0, 1..2), "GPU 0.000 мс");
        assert_eq!(measured.summary(0, 2..3), "GPU —");
        assert_eq!(measured.summary(0, 3..5), "GPU 1.250 мс (1/2)");
        assert_eq!(measured.summary(1, 0..1), "GPU 0.500 мс");
        assert_eq!(measured.summary(1, 0..2), "GPU —");
    }

    #[test]
    fn frame_gpu_rejects_invalid_or_ambiguous_values_and_uninstrumented_subpasses() {
        let mut packet = packet();
        packet.passes = vec![
            (key(0, "copy", 0), Some(4.0)),
            (key(0, "ray", 0), Some(f32::NAN)),
            (key(0, "ray", 2), Some(1.0)),
            (key(0, "ray", 2), Some(2.0)),
            (key(0, "no query", 0), Some(-1.0)),
        ]
        .into();
        let measured = FrameGpu::from_packet(&source(), &packet).unwrap();
        assert_eq!(measured.summary(0, 0..5), "GPU —");
        assert_eq!(measured.pass_ms(1, 0), None);
    }
    #[test]
    fn frame_gpu_counts_only_valid_stage_measurements_including_zero() {
        let report = source();
        let mut packet = packet();
        for entries in [
            vec![],
            vec![(key(0, "ray", 0), None)],
            vec![(key(usize::MAX, "BLAS", 0), Some(5.0))],
        ] {
            packet.passes = entries.into();
            assert!(!FrameGpu::from_packet(&report, &packet)
                .unwrap()
                .has_measurements());
        }
        packet.passes = vec![(key(0, "ray", 0), Some(0.0))].into();
        assert!(FrameGpu::from_packet(&report, &packet)
            .unwrap()
            .has_measurements());
    }
}
