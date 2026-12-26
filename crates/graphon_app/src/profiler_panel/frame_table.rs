//! Read-only ring history. A row is borrowed by index; GPU results are joined to
//! their source frame, never taken from the report that delivered them later.
use super::{FrameSample, PanelState, ProfilerHistory};
use egui::{Align2, FontId, Pos2, Sense, Ui};
use egui_table::{CellInfo, Column, HeaderCellInfo, HeaderRow, Table, TableDelegate};

const ROW_HEIGHT: f32 = 21.;
const HEAD_HEIGHT: f32 = 24.;
type Source = (u64, u64);

#[derive(Clone, Copy)]
enum Metric {
    Frame,
    PresentInterval,
    MainInterval,
    Gpu,
    Ui,
    Update,
    Extract,
    Encode,
    Acquire,
    Submit,
    Present,
    Wait,
    Readback,
    Stream,
}

use Metric::*;
const COLUMNS: &[(Metric, &str, f32, &str)] = &[
    (
        Frame,
        "Кадр",
        83.,
        "Номер кадра рендерера. Нажмите строку для выбора.",
    ),
    (
        PresentInterval,
        "Δ Present",
        83.,
        "Интервал между Present приложения, не длительность показа DWM.",
    ),
    (
        MainInterval,
        "Δ цикла",
        72.,
        "Интервал главного цикла (UI).",
    ),
    (
        Gpu,
        "GPU Σ",
        72.,
        "Сумма валидных замеров GPU для этого кадра, не время кадра. Прочерк: замеров нет.",
    ),
    (Metric::Ui, "UI", 68., "Сборка интерфейса на CPU."),
    (Update, "Update", 75., "Обновление мира на CPU."),
    (Extract, "Extract", 75., "Подготовка снимка мира на CPU."),
    (
        Encode,
        "Encode",
        75.,
        "Кодирование команд рендерером на CPU.",
    ),
    (
        Acquire,
        "Acquire",
        75.,
        "Получение изображения swapchain на CPU.",
    ),
    (
        Submit,
        "Submit",
        75.,
        "Постановка команд в очередь GPU, время CPU.",
    ),
    (
        Present,
        "Present",
        75.,
        "Время вызова Present на CPU, не интервал между кадрами.",
    ),
    (
        Wait,
        "Ожидание",
        83.,
        "Пауза или ожидание кадра в конвейере.",
    ),
    (
        Readback,
        "Readback",
        83.,
        "Синхронное ожидание GPU readback на CPU.",
    ),
    (
        Stream,
        "Поток",
        85.,
        "Идентификатор потока измерений; номер кадра может повториться после перезапуска.",
    ),
];

impl Metric {
    fn value(self, sample: &FrameSample) -> String {
        let ms = match self {
            Frame => return format!("#{}", sample.frame_index),
            Stream => return sample.profiler_stream_id.to_string(),
            PresentInterval => sample.render_present_interval_ms.filter(|ms| *ms > 0.),
            MainInterval => Some(sample.dt_ms),
            Gpu => sample
                .gpu_source
                .as_ref()
                .and_then(|gpu| gpu.measured_sum()),
            Metric::Ui => Some(sample.ui_ms),
            Update => Some(sample.update_ms),
            Extract => Some(sample.extract_ms),
            Encode => Some(sample.encode_ms),
            Acquire => Some(sample.acquire_ms),
            Submit => Some(sample.submit_ms),
            Present => Some(sample.present_ms),
            Wait => Some(sample.present_wait_ms),
            Readback => Some(sample.readback_wait_ms),
        };
        ms.filter(|ms| ms.is_finite() && *ms >= 0.)
            .map_or_else(|| "—".into(), |ms| format!("{ms:.3}"))
    }
}

struct FrameRows<'a> {
    history: &'a ProfilerHistory,
    selected: Option<Source>,
    clicked: Option<Source>,
}

impl TableDelegate for FrameRows<'_> {
    fn default_row_height(&self) -> f32 {
        ROW_HEIGHT
    }

    fn header_cell_ui(&mut self, ui: &mut Ui, cell: &HeaderCellInfo) {
        let col = cell.col_range.start;
        let (_, label, _, help) = COLUMNS[col];
        let rect = ui.max_rect();
        if !rect.intersect(ui.clip_rect()).is_positive() {
            return;
        }
        ui.painter().text(
            Pos2::new(rect.left() + 4., rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.),
            ui.visuals().strong_text_color(),
        );
        ui.interact(rect, cell.table_id.with(("metric", col)), Sense::hover())
            .on_hover_text(help);
    }

    fn cell_ui(&mut self, ui: &mut Ui, cell: &CellInfo) {
        let rect = ui.max_rect();
        if !rect.intersect(ui.clip_rect()).is_positive() {
            return;
        }
        let Some(sample) = self.history.newest_at(cell.row_nr as usize) else {
            return;
        };
        let source = (sample.profiler_stream_id, sample.frame_index);
        if self.selected == Some(source) {
            ui.painter()
                .rect_filled(rect, 0., ui.visuals().selection.bg_fill);
        } else if cell.row_nr % 2 == 1 {
            ui.painter()
                .rect_filled(rect, 0., ui.visuals().faint_bg_color);
        }
        let value = COLUMNS[cell.col_nr].0.value(sample);
        #[cfg(test)]
        tests::count_formatted();
        ui.painter().text(
            Pos2::new(rect.left() + 4., rect.center().y),
            Align2::LEFT_CENTER,
            &value,
            FontId::monospace(12.),
            ui.visuals().text_color(),
        );
        // A live ring may advance between press and release. Bind the click to
        // the source seen on press, not to the replacement at this row index.
        let id = cell.table_id.with(("frame-cell", cell.row_nr, cell.col_nr));
        let resp = ui.interact(rect, id, Sense::click());
        let pressed_id = cell.table_id.with("pressed-frame");
        if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            ui.data_mut(|d| d.insert_temp(pressed_id, (id, source)));
        }
        if resp.clicked() {
            self.clicked = Some(if ui.input(|i| i.pointer.primary_released()) {
                ui.data(|d| d.get_temp::<(egui::Id, Source)>(pressed_id))
                    .filter(|(widget, _)| *widget == id)
                    .map_or(source, |(_, seen)| seen)
            } else {
                source
            });
        }
        resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                self.selected == Some(source),
                &value,
            )
        });
    }
}

pub(super) fn show(ui: &mut Ui, panel: &mut PanelState) {
    if panel.history.is_empty() {
        ui.weak(if panel.capture {
            "История пуста: ожидание первого кадра."
        } else {
            "История пуста. Нажмите «Захват»."
        });
        return;
    }
    let selected = panel
        .viewed_sample()
        .and_then(|(s, fixed)| fixed.then_some((s.profiler_stream_id, s.frame_index)));
    ui.horizontal_wrapped(|ui| {
        ui.weak("Время в мс · новые кадры сверху");
        if let Some((_, frame)) = selected {
            if ui.small_button(format!("Снять выбор #{frame}")).clicked() {
                panel.clear_frame_selection();
            }
        }
    });
    let pinned_width = COLUMNS[0].2.min((ui.available_width() * 0.40).max(1.));
    if ui.available_height() < HEAD_HEIGHT || ui.available_width() < 2. {
        return;
    }
    let columns = COLUMNS
        .iter()
        .enumerate()
        .map(|(i, &(_, _, width, _))| {
            let w = if i == 0 { pinned_width } else { width };
            Column::new(w).range(w..=w).resizable(false)
        })
        .collect::<Vec<_>>();
    let table = Table::new()
        .id_salt("profiler_history_frames")
        .columns(columns)
        .num_rows(panel.history.len().min(panel.window) as u64)
        .num_sticky_cols(1)
        .headers([HeaderRow::new(HEAD_HEIGHT)]);
    let mut table = table;
    if std::mem::take(&mut panel.reveal_frame_table_selection) {
        if let Some(slot) = selected.and_then(|key| panel.history.source_slots.get(&key).copied()) {
            let n = panel.history.samples.len(); // non-empty above
            let newest = (panel.history.head + n - 1) % n;
            let row = (newest + n - slot) % n;
            if row < panel.history.len().min(panel.window) {
                ui.style_mut().scroll_animation = egui::style::ScrollAnimation::none();
                table = table.scroll_to_row(row as u64, Some(egui::Align::Center));
            }
        }
    }
    let id = table.get_id(ui);
    // All widths are defined above. Avoid the crate's initial sizing-only
    // discard and its visit to non-visible columns.
    ui.data_mut(|d| {
        d.get_persisted_mut_or_default::<egui_table::TableState>(id);
    });
    let mut rows = FrameRows {
        history: &panel.history,
        selected,
        clicked: None,
    };
    table.show(ui, &mut rows);
    if let Some((stream, frame)) = rows.clicked {
        if panel.history.source_slots.contains_key(&(stream, frame)) {
            panel.toggle_source(stream, frame);
        }
    }
}

#[cfg(test)]
mod tests;
