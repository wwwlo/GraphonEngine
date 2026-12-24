use super::Finished;
use crate::blue_noise::analysis::TemporalAnalysis;
use egui::{Color32, Stroke, Ui};

struct Series<'a> {
    name: &'static str,
    color: Color32,
    data: &'a TemporalAnalysis,
    cyclic: bool,
}

pub(super) fn show(ui: &mut Ui, a: &Finished, b: Option<&Finished>) {
    let mut series = Vec::with_capacity(2);
    for (name, color, result) in [
        ("A", Color32::LIGHT_BLUE, Some(a)),
        ("B", Color32::YELLOW, b),
    ] {
        let Some(result) = result else { continue };
        if let Some(data) = &result.temporal {
            series.push(Series {
                name,
                color,
                data,
                cyclic: result.texture.parameters.temporal_tileable,
            });
        } else {
            ui.small(format!("{name} is a static 2D mask."));
        }
    }
    let frames = series[0].data.correlation.len();
    ui.horizontal_wrapped(|ui| {
        for s in &series {
            let mode = if s.cyclic { "loop" } else { "open" };
            ui.colored_label(s.color, format!("{} · {frames} frames · {mode}", s.name));
        }
    });
    ui.strong("Temporal power");
    let max = series
        .iter()
        .flat_map(|s| &s.data.power)
        .copied()
        .fold(0.0, f64::max);
    plot(
        ui,
        &series,
        |m| &m.power,
        0.,
        if max > 0. { max } else { 1. },
        0.5,
    );
    ui.small(format!(
        "0 – 0.5 cycles/frame  ·  max {:.2}% of energy",
        max * 100.
    ));
    ui.strong("Autocorrelation");
    plot(
        ui,
        &series,
        |m| &m.correlation,
        -1.,
        1.,
        (frames - 1) as f64,
    );
    ui.small(format!("Lag 0 – {} frames  ·  range −1 to +1", frames - 1));
    egui::Grid::new("noise_temporal_metrics")
        .striped(true)
        .show(ui, |ui| {
            ui.strong("All pixels");
            for s in &series {
                ui.colored_label(s.color, s.name);
            }
            ui.end_row();
            let mut row = |label: &str, metric: fn(&TemporalAnalysis) -> Option<f64>| {
                ui.label(label);
                for s in &series {
                    ui.monospace(metric(s.data).map_or_else(|| "—".into(), |v| format!("{v:.5}")));
                }
                ui.end_row();
            };
            row("DC fraction", |m| Some(m.power[0]));
            row("Low band (< 0.125)", |m| Some(m.low_energy));
            row("Peak, cycles/frame", |m| m.peak);
            row("AC flatness", |m| Some(m.flatness));
            row("Lag 1 correlation", |m| Some(m.correlation[1]));
            row("RMS frame change", |m| Some(m.step_rms));
            row("Loop seam ratio", |m| m.seam_ratio);
        });
    ui.small(
        "Low band includes DC. A seam ratio near 1 means the loop step resembles interior steps.",
    );
}

fn plot(
    ui: &mut Ui,
    series: &[Series<'_>],
    values: fn(&TemporalAnalysis) -> &[f64],
    min: f64,
    max: f64,
    extent: f64,
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().min(360.), 82.),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    let grid = ui.visuals().widgets.noninteractive.bg_stroke;
    painter.rect_stroke(rect, 0., grid, egui::StrokeKind::Inside);
    let rect = rect.shrink(3.);
    let count = values(series[0].data).len();
    let x = |i: usize| rect.left() + rect.width() * i as f32 / (count - 1) as f32;
    if min < 0. {
        painter.hline(rect.x_range(), rect.center().y, grid);
    }
    for s in series {
        let data = values(s.data);
        let at = |i: usize| {
            egui::pos2(
                x(i),
                rect.bottom() - rect.height() * ((data[i] - min) / (max - min)) as f32,
            )
        };
        for i in 0..data.len() {
            if i > 0 {
                painter.line_segment([at(i - 1), at(i)], Stroke::new(1.5, s.color));
            }
            if s.name == "B" {
                painter.circle_filled(at(i), 2.25, s.color);
            }
        }
    }
    if let Some(pos) = response.hover_pos() {
        let i = (((pos.x - rect.left()) / rect.width()).clamp(0., 1.) * (count - 1) as f32).round()
            as usize;
        painter.vline(
            x(i),
            rect.y_range(),
            Stroke::new(1.0, ui.visuals().text_color()),
        );
        response.on_hover_ui(|ui| {
            let coordinate = i as f64 * extent / (count - 1) as f64;
            if min < 0. {
                ui.label(format!("Lag {i} frames"));
            } else {
                ui.label(format!("{coordinate:.6} cycles/frame"));
            }
            for s in series {
                ui.label(format!("{}  {:.6}", s.name, values(s.data)[i]));
            }
        });
    }
}
