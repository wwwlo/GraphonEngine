//! Per-build UI-thread measurements. A repaint schedules a *future* frame;
//! only another invocation of the layout closure is an actual repeated pass.
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const TIMED_PASSES: usize = 4;
const REASONS: usize = 3;

#[derive(Clone, Copy, Debug, Default)]
struct DiscardSite {
    reason: &'static str,
    file: &'static str,
    line: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LayoutStats {
    frame: u64,
    builds_observed: u64,
    repeated_builds: u64,
    passes: usize,
    pass_ms: [f32; TIMED_PASSES],
    tail_ms: f32,
    run_ms: f32,
    requests: usize,
    refused: usize,
    first_sites: [Option<DiscardSite>; REASONS],
    repaint_delay: Option<Duration>,
    pub(crate) tessellation_ms: f32,
    pub(crate) geometry_work: (usize, usize),
}

/// Count every UI build, not just builds for which the renderer happened to
/// publish a distinct report. The regular profiler ring is render-frame keyed.
#[derive(Default)]
pub(crate) struct LayoutHistory {
    latest: Option<LayoutStats>,
    last_repeat: Option<LayoutStats>,
}
impl LayoutHistory {
    pub(crate) fn observe(&mut self, mut stats: LayoutStats) -> LayoutStats {
        stats.builds_observed = self.latest.map_or(1, |s| s.builds_observed + 1);
        stats.repeated_builds =
            self.latest.map_or(0, |s| s.repeated_builds) + u64::from(stats.passes > 1);
        if stats.passes > 1 {
            self.last_repeat = Some(stats);
        }
        self.latest = Some(stats);
        stats
    }

    pub(super) fn panel(&self, ui: &mut egui::Ui, selected: Option<LayoutStats>) {
        if let Some(stats) = selected.or(self.latest) {
            ui.collapsing("Раскладка egui", |ui| {
                stats.panel(ui);
                ui.label(format!(
                    "Повторная раскладка: {} из {} UI-кадров",
                    stats.repeated_builds, stats.builds_observed
                ));
                if let Some(last) = self
                    .last_repeat
                    .filter(|s| s.frame != stats.frame && s.frame <= stats.frame)
                {
                    ui.label(format!(
                        "Последний повтор: UI-кадр {} · {} прохода · {}",
                        last.frame,
                        last.passes,
                        last.sites()
                    ));
                }
            });
        }
    }
}

pub(crate) fn run_profiled(
    ctx: &egui::Context,
    raw: egui::RawInput,
    mut layout: impl FnMut(&mut egui::Ui),
) -> (egui::FullOutput, LayoutStats) {
    let viewport = raw.viewport_id;
    let mut stats = LayoutStats::default();
    let t = Instant::now();
    let full = ctx.run_ui(raw, |ui| {
        let start = Instant::now();
        layout(ui);
        let ms = start.elapsed().as_secs_f32() * 1000.0;
        if let Some(slot) = stats.pass_ms.get_mut(stats.passes) {
            *slot = ms;
        } else {
            stats.tail_ms += ms;
        }
        stats.passes += 1;
        if stats.passes == 1 {
            stats.frame = ui.cumulative_frame_nr();
        }
        // run_ui clears reasons between passes; FullOutput alone loses accepted
        // discard requests. Read borrowed data, no reason Vec clones per frame.
        ui.output(|o| {
            for cause in &o.request_discard_reasons {
                if let Some(slot) = stats.first_sites.get_mut(stats.requests) {
                    let reason = match &cause.reason {
                        std::borrow::Cow::Borrowed(s) => *s,
                        std::borrow::Cow::Owned(_) => "custom",
                    };
                    *slot = Some(DiscardSite {
                        reason,
                        file: cause.file,
                        line: cause.line,
                    });
                }
                stats.requests += 1;
            }
        });
    });
    stats.run_ms = t.elapsed().as_secs_f32() * 1000.0;
    debug_assert_eq!(stats.passes, full.platform_output.num_completed_passes);
    // Final requests that could not be honored (max_passes was reached).
    stats.refused = full.platform_output.request_discard_reasons.len();
    stats.repaint_delay = full
        .viewport_output
        .get(&viewport)
        .map(|v| v.repaint_delay)
        .filter(|d| *d < Duration::MAX);
    (full, stats)
}

pub(super) const COLUMNS: &[&str] = &[
    "ui_build_index",
    "ui_layout_passes",
    "ui_discard_requests",
    "ui_denied_discard_requests",
    "ui_discard_sites",
    "ui_next_repaint_ms",
    "ui_run_ui_ms",
    "ui_layout_pass1_ms",
    "ui_layout_pass2_ms",
    "ui_layout_pass3_ms",
    "ui_layout_pass4_ms",
    "ui_layout_remaining_ms",
    "ui_tessellation_ms",
    "ui_geometry_jobs",
    "ui_geometry_workers",
    "ui_builds_observed",
    "ui_builds_with_repeat",
];

impl LayoutStats {
    fn sites(&self) -> String {
        self.first_sites
            .iter()
            .flatten()
            .map(|s| {
                let file = s.file.rsplit(['/', '\\']).next().unwrap_or(s.file);
                format!("{}@{}:{}", s.reason, file, s.line)
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }

    fn panel(self, ui: &mut egui::Ui) {
        ui.label(format!(
            "UI-кадр {} · проходов {} · run_ui {:.3} мс",
            self.frame, self.passes, self.run_ms
        ));
        for (i, ms) in self.pass_ms.iter().take(self.passes).enumerate() {
            ui.label(format!("Проход {}: {:.3} мс", i + 1, ms));
        }
        if self.passes > TIMED_PASSES {
            ui.label(format!("Остальные проходы: {:.3} мс", self.tail_ms));
        }
        ui.label(format!(
            "Запросы повторной раскладки: {} · отклонено: {}",
            self.requests, self.refused
        ));
        if self.requests != 0 {
            ui.label(self.sites());
        }
        ui.label(match self.repaint_delay {
            Some(t) => format!(
                "Запрошен следующий кадр: через {:.1} мс",
                t.as_secs_f64() * 1000.0
            ),
            None => "Следующий кадр egui не запросил".into(),
        });
        ui.label(format!(
            "Геометрия: {:.3} мс · заданий {} · потоков {}",
            self.tessellation_ms, self.geometry_work.0, self.geometry_work.1
        ));
    }
}

pub(super) fn csv(out: &mut String, stats: Option<LayoutStats>) {
    let Some(s) = stats else {
        for _ in COLUMNS {
            out.push(';');
        }
        return;
    };
    let _ = write!(
        out,
        ";{};{};{};{};",
        s.frame, s.passes, s.requests, s.refused
    );
    // Fixed CSV schema uses ';'. Files/reason literals are diagnostic strings, not extra cells.
    out.push_str(&s.sites().replace([';', '\n', '\r', '"'], " "));
    out.push(';');
    if let Some(d) = s.repaint_delay {
        let _ = write!(out, "{:.6}", d.as_secs_f64() * 1000.);
    }
    let _ = write!(out, ";{:.6}", s.run_ms);
    for (i, ms) in s.pass_ms.iter().enumerate() {
        out.push(';');
        if i < s.passes {
            let _ = write!(out, "{ms:.6}");
        }
    }
    out.push(';');
    if s.passes > TIMED_PASSES {
        let _ = write!(out, "{:.6}", s.tail_ms);
    }
    let _ = write!(
        out,
        ";{:.6};{};{};{};{}",
        s.tessellation_ms,
        s.geometry_work.0,
        s.geometry_work.1,
        s.builds_observed,
        s.repeated_builds
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repaint_is_not_relayout_and_accepted_and_denied_discards_are_separate() {
        let ctx = egui::Context::default();
        for (request, (passes, requests, refused)) in
            [(0, (1, 0, 0)), (1, (2, 1, 0)), (2, (2, 2, 1))]
        {
            let (mut output, stats) = run_profiled(&ctx, Default::default(), |ui| {
                ui.request_repaint();
                if ui.current_pass_index() < request {
                    ui.request_discard("measure");
                }
                ui.label("Тест");
            });
            output.textures_delta.clear();
            assert_eq!(
                (stats.passes, stats.requests, stats.refused),
                (passes, requests, refused)
            );
            assert_eq!(stats.repaint_delay, Some(Duration::ZERO));
            assert!(stats.pass_ms[..passes].iter().all(|t| *t > 0.));
            if requests > 0 {
                assert!(stats.sites().contains("measure@"));
            }
            let mut row = String::new();
            csv(&mut row, Some(stats));
            assert_eq!(row.matches(';').count(), COLUMNS.len());
        }
    }
}
