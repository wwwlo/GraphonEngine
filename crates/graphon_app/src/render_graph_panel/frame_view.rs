use super::{
    category_color, fit_text, frame_capture::CaptureHistory, frame_gpu::FrameGpu, pass_toggles,
    ssr_ray_distance_control,
};
use crate::world::World;
use egui::{Color32, FontId, Pos2, Rect, Sense, Vec2};
use graphon_render::render_graph::{topology, ExecutionQueue, FrameReport, StageVisit};

/// Persistent identity is independent of CPU recording order and of the scene's HDR ordering.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VisitKey {
    segment: usize,
    stage: usize,
    name: &'static str,
    occurrence: usize,
}

#[derive(Clone, Default)]
pub(super) struct FrameView {
    current_only: bool,
    show_skipped: bool,
    selected: Option<VisitKey>,
}

enum Row<'r> {
    Header(String),
    External(&'static str),
    Visit {
        key: VisitKey,
        visit: &'r StageVisit,
    },
}

fn visible_rows(report: &FrameReport, skips: bool) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    if !report.execution.pre_scene.is_empty() {
        rows.push(Row::Header("До стадий сцены".into()));
        rows.extend(
            report
                .execution
                .pre_scene
                .iter()
                .copied()
                .map(Row::External),
        );
    }
    let mut occurrences = std::collections::HashMap::new();
    for segment in &report.execution.segments {
        let queue = match segment.queue {
            ExecutionQueue::Graphics => "Graphics",
            ExecutionQueue::Compute => "Compute",
        };
        rows.push(Row::Header(format!(
            "Сегмент {} · {queue} · {}",
            segment.index + 1,
            segment.label
        )));
        occurrences.clear();
        for visit in &segment.visits {
            let count = occurrences.entry((visit.stage, visit.name)).or_insert(0);
            let key = VisitKey {
                segment: segment.index,
                stage: visit.stage,
                name: visit.name,
                occurrence: *count,
            };
            *count += 1;
            // A skipped stage may still emit a repair/copy before the early exit.
            if skips || visit.skipped.is_none() || !visit.sub_passes.is_empty() {
                rows.push(Row::Visit { key, visit });
            }
        }
    }
    if report.execution.separate_timer_resolve {
        rows.push(Row::Header("После стадий сцены".into()));
        rows.push(Row::External("GPU timestamps: resolve / copy"));
    }
    rows
}

/// Nodes are connected only within one recorded segment. Equal heights indicate order,
/// not durations; independent Graphics and Compute segments have no invented cross-edge.
fn paint_node(
    ui: &mut egui::Ui,
    name: &str,
    detail: &str,
    active: bool,
    before: bool,
    after: bool,
    color: Color32,
) -> egui::Response {
    const H: f32 = 34.0;
    let (slot, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), H), Sense::click());
    let painter = ui.painter_at(slot);
    let dot = Pos2::new(slot.left() + 9., slot.center().y);
    let edge = egui::Stroke::new(1.5, color);
    if before {
        painter.line_segment([Pos2::new(dot.x, slot.top()), dot], edge);
    }
    if after {
        painter.line_segment([dot, Pos2::new(dot.x, slot.bottom())], edge);
    }
    painter.circle_filled(dot, 3.5, color);
    let rect = Rect::from_min_max(slot.min + Vec2::new(21., 1.), slot.max - Vec2::new(1., 1.));
    painter.line_segment([dot, Pos2::new(rect.left(), dot.y)], edge);
    let bg = if active {
        ui.visuals().selection.bg_fill
    } else if response.hovered() {
        ui.visuals().widgets.hovered.bg_fill
    } else {
        ui.visuals().faint_bg_color
    };
    painter.rect_filled(rect, 3., bg);
    painter.rect_stroke(
        rect,
        3.,
        egui::Stroke::new(1., color.gamma_multiply(if active { 1. } else { 0.5 })),
        egui::StrokeKind::Inside,
    );
    for (dy, text, size, tint) in [
        (1.0, name, 13., ui.visuals().text_color()),
        (17., detail, 10.5, ui.visuals().weak_text_color()),
    ] {
        let font = FontId::proportional(size);
        painter.text(
            rect.left_top() + Vec2::new(6., dy),
            egui::Align2::LEFT_TOP,
            fit_text(&painter, text, font.clone(), rect.width() - 12.),
            font,
            tint,
        );
    }
    response.on_hover_text(format!("{name}\n{detail}"))
}

impl FrameView {
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        history: &CaptureHistory,
        world: &mut World,
        prefs: &mut graphon_runtime_config::Overrides,
        timing_enabled: &mut bool,
    ) {
        let capability = graphon_gfx::timestamp_query_state();
        let supported = capability == graphon_gfx::TimestampQueryState::Supported;
        let hint = match capability {
            graphon_gfx::TimestampQueryState::Supported => {
                "Записывать метки GPU. Общая настройка с окном «Профайлер»."
            }
            graphon_gfx::TimestampQueryState::Unsupported => {
                "Устройство не поддерживает TIMESTAMP_QUERY."
            }
            graphon_gfx::TimestampQueryState::Unknown => "Возможности устройства ещё не получены.",
        };
        let response = ui.add_enabled(
            supported,
            egui::Checkbox::new(timing_enabled, "Измерять GPU"),
        );
        if response.changed() {
            graphon_render::gpu_timer::set_gpu_timing(*timing_enabled);
        }
        response.on_hover_text(hint).on_disabled_hover_text(hint);
        let recording = *timing_enabled && supported;
        let Some((report, gpu)) = history.view(!self.current_only && recording) else {
            ui.weak("Ожидание отчёта рендера.");
            return;
        };
        let gpu = gpu.filter(|_| recording);
        let latest = history
            .current()
            .map_or(report.frame_index, |r| r.frame_index);
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Кадр #{}",report.frame_index));
            if let Some(gpu) = gpu.as_deref() {
                ui.label(format!("GPU #{}",gpu.source_frame())).on_hover_text(format!("Последний опубликованный кадр: #{latest}. CPU и GPU относятся к одному исходному кадру."));
            } else {
                let status = if !supported {hint} else if !recording {"GPU-тайминги выключены."} else {"GPU: нет замера этого кадра"};
                ui.weak(status).on_hover_text("GPU — означает отсутствие данных, а не нулевое время.");
            }
            ui.checkbox(&mut self.current_only,"Последний кадр").on_hover_text("Без ожидания GPU: смотреть последний отчёт CPU. По умолчанию выбран свежий кадр с совпавшими GPU-метками, если он доступен.");
            ui.checkbox(&mut self.show_skipped,"Пропуски");
        });
        ui.weak("Порядок записи внутри сегмента, не шкала времени GPU.");
        let rows = visible_rows(&report, self.show_skipped);
        if rows.is_empty() {
            ui.weak("Нет записанных сегментов для этого кадра.");
            return;
        }
        let height = (ui.available_height() * 0.58).clamp(72., 600.);
        egui::ScrollArea::vertical()
            .id_salt("rg_recorded_commands")
            .max_height(height)
            .auto_shrink([false, false])
            .show_rows(ui, 34., rows.len(), |ui, range| {
                for i in range {
                    match &rows[i] {
                        Row::Header(text) => {
                            ui.allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 34.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.strong(text);
                                },
                            );
                        }
                        Row::External(label) => {
                            let _ = paint_node(
                                ui,
                                label,
                                "Внешняя команда · без отдельного замера",
                                false,
                                i > 0 && matches!(rows[i - 1], Row::External(_)),
                                matches!(rows.get(i + 1), Some(Row::External(_))),
                                crate::theme::GHOST,
                            );
                        }
                        Row::Visit { key, visit } => {
                            let node = topology().passes.iter().find(|p| p.name == visit.name);
                            let name = node.map_or(visit.name, |p| p.title);
                            let color =
                                node.map_or(crate::theme::GHOST, |p| category_color(p.category));
                            let gpu_caption = gpu.as_deref().map_or_else(
                                || "GPU —".into(),
                                |g| g.summary(visit.stage, visit.sub_passes.clone()),
                            );
                            let detail = match visit.skipped {
                                Some(reason) => format!(
                                    "{reason} · подпроходов {} · {gpu_caption}",
                                    visit.sub_passes.len()
                                ),
                                None => format!(
                                    "CPU {:.3} мс · {gpu_caption} · подпроходов {}",
                                    visit.cpu_ms,
                                    visit.sub_passes.len()
                                ),
                            };
                            if paint_node(
                                ui,
                                name,
                                &detail,
                                self.selected == Some(*key),
                                i > 0 && matches!(rows[i - 1], Row::Visit { .. }),
                                matches!(rows.get(i + 1), Some(Row::Visit { .. })),
                                color,
                            )
                            .clicked()
                            {
                                self.selected = Some(*key);
                            }
                        }
                    }
                }
            });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt((
                "rg_visit_details",
                self.selected.map(|k| (k.segment, k.stage, k.occurrence)),
            ))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(visit) = rows.iter().find_map(|r| match r {
                    Row::Visit { key, visit } if Some(*key) == self.selected => Some(*visit),
                    _ => None,
                }) {
                    visit_details(ui, &report, gpu.as_deref(), visit, world, prefs);
                } else if self.selected.is_some() {
                    ui.weak("Выбранного визита нет среди показанных в этом кадре.");
                } else {
                    ui.weak("Выберите стадию: подпроходы, измерения и настройки.");
                }
            });
    }
}

fn visit_details(
    ui: &mut egui::Ui,
    report: &FrameReport,
    gpu: Option<&FrameGpu>,
    visit: &StageVisit,
    world: &mut World,
    prefs: &mut graphon_runtime_config::Overrides,
) {
    ui.strong(visit.name);
    ui.label(format!(
        "CPU {:.3} мс · {}",
        visit.cpu_ms,
        gpu.map_or_else(
            || "GPU —".into(),
            |g| g.summary(visit.stage, visit.sub_passes.clone())
        )
    ));
    if let Some(reason) = visit.skipped {
        ui.weak(format!("Пропущено: {reason}"));
    }
    if visit.sub_passes.is_empty() && visit.skipped.is_none() {
        ui.weak("Визит без меток подпроходов.");
    }
    if let Some(stage) = report.stage(visit.stage) {
        for sub in visit.sub_passes.clone() {
            if let Some(label) = stage.sub_passes.get(sub) {
                let ms = gpu
                    .and_then(|g| g.pass_ms(visit.stage, sub))
                    .map_or_else(|| "—".into(), |ms| format!("{ms:.3} мс"));
                ui.label(format!("{label} · GPU {ms}"));
            }
        }
    }
    pass_toggles(ui, world, visit.name);
    if visit.name == "ssr" {
        ssr_ray_distance_control(ui, prefs);
    }
}
