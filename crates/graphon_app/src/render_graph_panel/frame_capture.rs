use super::frame_gpu::FrameGpu;
use graphon_render::render_graph::FrameReport;
use std::{collections::VecDeque, sync::Arc};

/// The only multi-frame storage belongs to the open diagnostic window.
/// A readback is never projected over a different CPU graph, even if labels match.
const RETAINED_REPORTS: usize = 12;

#[derive(Default, Clone)]
pub(super) struct CaptureHistory {
    recent: VecDeque<Arc<FrameReport>>,
    matched: Option<(Arc<FrameReport>, Arc<FrameGpu>)>,
    scene: Option<u64>,
}

impl CaptureHistory {
    pub fn reset(&mut self, scene: u64) {
        if self.scene != Some(scene) {
            *self = Self {
                scene: Some(scene),
                ..Default::default()
            };
        }
    }

    pub fn observe(&mut self, report: &FrameReport, record_gpu: bool) {
        // The shared renderer slot may still hold the previous scene immediately after a switch.
        if self
            .scene
            .is_some_and(|scene| scene != report.execution.scene_serial)
        {
            return;
        }
        let key = (report.profiler_stream_id, report.frame_index);
        if let Some(last) = self.recent.back() {
            if last.profiler_stream_id != key.0 || last.frame_index > key.1 {
                self.recent.clear();
                self.matched = None;
            }
        }
        let keep = if record_gpu { RETAINED_REPORTS } else { 1 };
        if !record_gpu {
            self.matched = None;
        }
        while self.recent.len() > keep {
            self.recent.pop_front();
        }
        if !self.recent.back().is_some_and(|r| r.frame_index == key.1) {
            if self.recent.len() == keep {
                self.recent.pop_front();
            }
            self.recent.push_back(Arc::new(report.clone()));
        }
        if !record_gpu {
            return;
        }
        if let Some(packet) = &report.resolved_profiler_gpu {
            if packet.stream_id == key.0
                && self
                    .matched
                    .as_ref()
                    .is_none_or(|(r, _)| r.frame_index < packet.frame_index)
            {
                if let Some(source) = self
                    .recent
                    .iter()
                    .rev()
                    .find(|r| r.frame_index == packet.frame_index)
                {
                    if let Some(gpu) =
                        FrameGpu::from_packet(source, packet).filter(FrameGpu::has_measurements)
                    {
                        self.matched = Some((Arc::clone(source), Arc::new(gpu)));
                    }
                }
            }
        }
        if self
            .matched
            .as_ref()
            .is_some_and(|(r, _)| key.1.saturating_sub(r.frame_index) >= RETAINED_REPORTS as u64)
        {
            self.matched = None;
        }
    }

    pub fn current(&self) -> Option<&Arc<FrameReport>> {
        self.recent.back()
    }

    pub fn view(&self, prefer_gpu: bool) -> Option<(Arc<FrameReport>, Option<Arc<FrameGpu>>)> {
        let latest = self.current()?;
        if let Some((source, gpu)) = &self.matched {
            if prefer_gpu || latest.frame_index == source.frame_index {
                return Some((Arc::clone(source), Some(Arc::clone(gpu))));
            }
        }
        Some((Arc::clone(latest), None))
    }
}
