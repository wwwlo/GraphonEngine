//! Панель «Профайлер»: история кадров (CPU/GPU-тайминги) и графики на painter.
//!
//! Данные живут на UI-стороне ([`PanelState::history`]) и наполняются из уже
//! приезжающего `ReportSlot` (рендер-поток пишет `FrameReport`, см.
//! graphon_render::render_graph) + dt главного цикла + локальный замер
//! длительности `EditorUi::build`. Новый канал данных не плодим.
//!
//! Горячий путь — без аллокаций: сэмпл — фиксированный массив под стадии
//! ([`MAX_STAGES`]), история — кольцевой буфер с выделенной ёмкостью.

mod frame_table;
pub(crate) mod ui_layout;
mod webray_csv;
use graphon_render::profiler_audit::ResolvedProfilerAudit;
use graphon_render::profiler_export::{ResolvedProfilerGpu, WebRayContext};
use graphon_render::render_graph::FrameReport;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
static CLOTH_GPU_DETAIL: AtomicBool = AtomicBool::new(false);
pub fn cloth_gpu_detail_enabled() -> bool {
    CLOTH_GPU_DETAIL.load(Ordering::Relaxed)
}
pub fn set_cloth_gpu_detail(enabled: bool) {
    CLOTH_GPU_DETAIL.store(enabled, Ordering::Relaxed);
}

/// Потолок числа стадий конвейера в одном сэмпле (в `default_stages` 44;
/// запас — без аллокаций на горячем пути).
pub const MAX_STAGES: usize = 64;

/// Варианты длины истории (тулбар панели).
pub const HISTORY_WINDOWS: [usize; 3] = [300, 600, 1200];

/// Один кадр истории профайлера.
#[derive(Clone, Copy, Debug)]
pub struct FrameSample {
    pub profiler_stream_id: u64,
    pub webray_context: Option<WebRayContext>,
    gpu_source: Option<webray_csv::MeasuredGpu>,
    audit_source: Option<(ResolvedProfilerAudit, u64)>,
    // Delivery-only loss markers: never assign the orphan's values to this row.
    unmatched_gpu_source: Option<(u64, u64)>,
    unmatched_audit_source: Option<(u64, u64)>,
    upload_bytes: [u64; 2],
    pub cloth: graphon_render::render_graph::ClothProfile,
    pub queue_observation: Option<graphon_render::render_graph::GpuQueueObservation>,
    pub planar: Option<graphon_render::render_graph::PlanarFrameStats>,
    pub simulation_dt_ms: f32,
    pub render_present_interval_ms: Option<f32>,
    /// Номер кадра рендер-потока (из отчёта).
    pub frame_index: u64,
    /// Полный интервал кадра главного цикла (UI), мс.
    pub dt_ms: f32,
    /// Обновление мира на главном потоке, мс.
    pub update_ms: f32,
    /// Extract-снапшот мира на главном потоке, мс.
    pub extract_ms: f32,
    /// Длительность `EditorUi::build` этого кадра, мс.
    pub ui_ms: f32,
    layout: Option<ui_layout::LayoutStats>,
    inspector_build_id: Option<u64>,
    inspector: Option<crate::inspector_cpu::Timings>,
    components: Option<crate::component_cpu::Snapshot>,
    /// Кодирование кадра рендер-потоком (`Renderer::render`), мс.
    pub encode_ms: f32,
    /// Acquire свопчейна, мс.
    pub acquire_ms: f32,
    pub acquire_profile: Option<graphon_gfx::AcquireProfile>,
    /// CPU-подготовка до стадий внутри encode (CSM + uniforms/write_buffer),
    /// мс. Гэп «encode − Σ стадий − prep» — накладные render() (encoder,
    /// служебные сбросы) и остатки write_buffer.
    pub prep_ms: f32,
    /// Пофазовые тайминги prepare и encode из того же отчёта рендерера.
    pub prep_parts: graphon_render::stage::PrepBreakdown,
    pub encode_parts: graphon_render::stage::EncodeBreakdown,
    /// Пауза конвейера между кадрами (ожидание пейсера/кадра), мс.
    pub present_wait_ms: f32,
    /// Poll/collect и запуск previews после present, мс.
    pub post_present_ms: f32,
    /// Синхронные preview/readback-пути рендер-потока, мс.
    pub readback_wait_ms: f32,
    /// Present свопчейна, мс.
    pub present_ms: f32,
    /// Постановка command buffer сцены в GPU-очередь, мс.
    pub submit_ms: f32,
    /// Суммарная занятость GPU (сумма своих пассов по стадиям), мс.
    /// Этап 3 (таймстампы): 0.0, пока тайминги не приехали.
    pub gpu_ms: f32,
    /// CPU-мс стадий кадра (параллельно топологии конвейера).
    pub stage_ms: [f32; MAX_STAGES],
    /// GPU-мс стадий кадра (таймстампы прошлого кадра, тот же порядок).
    pub stage_gpu_ms: [f32; MAX_STAGES],
    /// Число значимых элементов `stage_ms`.
    pub stage_count: usize,
}

impl FrameSample {
    /// Сэмпл из отчёта кадра + локальных замеров UI-стороны.
    pub fn from_report(report: &FrameReport, dt_ms: f32, ui_ms: f32) -> Self {
        let mut sample = FrameSample {
            profiler_stream_id: report.profiler_stream_id,
            webray_context: report.webray_context,
            gpu_source: None,
            audit_source: None,
            unmatched_gpu_source: None,
            unmatched_audit_source: None,
            upload_bytes: [report.upload_belt_bytes, report.upload_direct_bytes],
            cloth: report.cloth,
            queue_observation: report.queue_observation,
            planar: report.planar,
            simulation_dt_ms: dt_ms,
            render_present_interval_ms: report.render_present_interval_ms,
            frame_index: report.frame_index,
            dt_ms,
            update_ms: report.update_ms,
            extract_ms: report.extract_ms,
            ui_ms,
            layout: None,
            inspector_build_id: report.editor_build_id,
            inspector: None,
            components: None,
            encode_ms: report.encode_ms,
            acquire_ms: report.acquire_ms,
            acquire_profile: report.acquire_profile,
            prep_ms: report.prep_ms,
            prep_parts: report.prep_parts,
            encode_parts: report.encode_parts,
            present_wait_ms: report.present_wait_ms,
            post_present_ms: report.post_present_ms,
            readback_wait_ms: report.readback_wait_ms,
            present_ms: report.present_ms,
            submit_ms: report.submit_ms,
            gpu_ms: 0.0,
            stage_ms: [0.0; MAX_STAGES],
            stage_gpu_ms: [0.0; MAX_STAGES],
            stage_count: report.stages.len().min(MAX_STAGES),
        };
        for ((dst, gpu), stage) in sample
            .stage_ms
            .iter_mut()
            .zip(sample.stage_gpu_ms.iter_mut())
            .zip(report.stages.iter())
            .take(sample.stage_count)
        {
            *dst = stage.cpu_ms;
            *gpu = stage.gpu_ms;
            sample.gpu_ms += stage.gpu_ms;
        }
        sample
    }
}

/// Кольцевой буфер сэмплов с фиксированной ёмкостью: перезапись самого
/// старого при переполнении; смена ёмкости сохраняет новейшие сэмплы.
pub struct ProfilerHistory {
    /// Кольцо; слоты выделены под `capacity` сразу (push — без аллокаций).
    samples: Vec<FrameSample>,
    // O(1) source-frame join: never infer a slot from an offset or latest UI frame.
    source_slots: HashMap<(u64, u64), usize>,
    /// Индекс слота следующей записи (голова).
    head: usize,
    /// Число занятых слотов (≤ capacity).
    len: usize,
    /// Ёмкость кольца.
    capacity: usize,
}

impl ProfilerHistory {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        ProfilerHistory {
            samples: Vec::with_capacity(capacity),
            source_slots: HashMap::with_capacity(capacity),
            head: 0,
            len: 0,
            capacity,
        }
    }

    /// Ёмкость кольца.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Смена ёмкости: сохраняются новейшие `capacity` сэмплов.
    pub fn set_capacity(&mut self, capacity: usize) {
        let capacity = capacity.max(1);
        if capacity == self.capacity {
            return;
        }
        let mut kept: Vec<FrameSample> = self.iter().rev().take(capacity).cloned().collect();
        kept.reverse(); // iter() — от старого к новому; rev выше дал «новейшие первыми»
        self.source_slots.clear();
        self.source_slots.extend(
            kept.iter()
                .enumerate()
                .map(|(i, s)| ((s.profiler_stream_id, s.frame_index), i)),
        );
        self.samples = kept;
        self.samples.reserve(capacity - self.samples.len());
        self.head = self.samples.len() % capacity;
        self.len = self.samples.len();
        self.capacity = capacity;
    }

    /// Запись сэмпла: перезапись самого старого при полном кольце.
    pub fn push(&mut self, sample: FrameSample) {
        let key = (sample.profiler_stream_id, sample.frame_index);
        if self.samples.len() == self.capacity {
            let replaced = &self.samples[self.head];
            self.source_slots
                .remove(&(replaced.profiler_stream_id, replaced.frame_index));
        }
        self.source_slots.insert(key, self.head);
        if self.samples.len() < self.capacity {
            self.samples.push(sample);
            self.head = (self.head + 1) % self.capacity;
            self.len += 1;
        } else {
            self.samples[self.head] = sample;
            self.head = (self.head + 1) % self.capacity;
        }
    }

    pub fn attach_resolved_gpu(&mut self, packet: &ResolvedProfilerGpu, delivery_frame: u64) {
        let Some(&slot) = self
            .source_slots
            .get(&(packet.stream_id, packet.frame_index))
        else {
            return;
        };
        let row = &mut self.samples[slot];
        // ReportSlot can repeat a readback. A later observation is not another sample.
        if row.gpu_source.is_none() {
            row.gpu_source = Some(webray_csv::MeasuredGpu::from_pairs(
                packet.frame_index,
                delivery_frame,
                packet.passes.iter().map(|(key, ms)| (key, *ms)),
            ));
        }
    }

    pub fn attach_resolved_audit(&mut self, packet: &ResolvedProfilerAudit, delivery_frame: u64) {
        let Some(&slot) = self
            .source_slots
            .get(&(packet.stream_id, packet.frame_index))
        else {
            return;
        };
        self.samples[slot]
            .audit_source
            .get_or_insert((*packet, delivery_frame));
    }

    fn attach_report_readbacks(&mut self, report: &FrameReport) {
        let delivery = (report.profiler_stream_id, report.frame_index);
        if let Some(packet) = &report.resolved_profiler_gpu {
            let origin = (packet.stream_id, packet.frame_index);
            if self.source_slots.contains_key(&origin) {
                self.attach_resolved_gpu(packet, report.frame_index);
            } else if let Some(&slot) = self.source_slots.get(&delivery) {
                self.samples[slot].unmatched_gpu_source = Some(origin);
            }
        }
        if let Some(packet) = &report.resolved_profiler_audit {
            let origin = (packet.stream_id, packet.frame_index);
            if self.source_slots.contains_key(&origin) {
                self.attach_resolved_audit(packet, report.frame_index);
            } else if let Some(&slot) = self.source_slots.get(&delivery) {
                self.samples[slot].unmatched_audit_source = Some(origin);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Итерация от самого старого к новейшему (двунаправленная).
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &FrameSample> + Clone {
        let cap = self.samples.len().max(1);
        let (old, new) = if self.len < self.samples.len() {
            (0, self.len)
        } else {
            (self.head, self.head + self.len)
        };
        (old..new).map(move |i| &self.samples[i % cap])
    }

    /// Offset zero is the newest row; independent of ring wrap and resizing.
    fn newest_at(&self, offset: usize) -> Option<&FrameSample> {
        if offset >= self.len {
            return None;
        }
        let n = self.samples.len();
        self.samples.get((self.head + n - 1 - offset) % n)
    }

    /// Новейший сэмпл.
    pub fn latest(&self) -> Option<&FrameSample> {
        self.iter().next_back()
    }

    /// Новейшие `n` сэмплов (меньше, если история короче).
    pub fn recent(&self, n: usize) -> Vec<&FrameSample> {
        self.iter().rev().take(n).collect()
    }
}

/// Сводная статистика dt за окно истории.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DtStats {
    pub avg: f32,
    pub min: f32,
    pub max: f32,
    pub p95: f32,
}

/// avg/min/max/p95 последовательности значений (None — пусто).
pub fn stats_of(values: &[f32]) -> Option<DtStats> {
    if values.is_empty() {
        return None;
    }
    let avg = values.iter().sum::<f32>() / values.len() as f32;
    let min = values.iter().copied().fold(f32::INFINITY, f32::min);
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    // Nearest-rank: индекс 0.95·(n−1), округление — к ближнему.
    let p95 = sorted_percentile(&sorted, 0.95);
    Some(DtStats { avg, min, max, p95 })
}

/// Статистика dt по последним `n` сэмплам истории.
pub fn recent_dt_stats(history: &ProfilerHistory, n: usize) -> Option<DtStats> {
    let recent = history.recent(n);
    let values: Vec<f32> = recent.iter().map(|s| s.dt_ms).collect();
    stats_of(&values)
}

/// Состояние панели «Профайлер» (между кадрами).
pub struct PanelState {
    /// Захват истории: false — сэмплы не пишутся (пауза).
    pub capture: bool,
    /// Длина истории (одна из [`HISTORY_WINDOWS`]).
    pub window: usize,
    /// Ряды структуры кадра.
    pub show_ui: bool,
    pub show_encode: bool,
    pub show_present_wait: bool,
    /// GPU-тайминги (этап 3): писать таймстампы и показывать ряды.
    pub gpu_timing: bool,
    pub cloth_gpu_detail: bool,
    /// Подсветка линии бюджета кадра (пунктир на графиках).
    pub budget_line: bool,
    /// Бюджет кадра, мс (16.7 = 60 FPS по умолчанию).
    pub budget_ms: f32,
    /// Показывать мини-график во вьюпорте (оверлей «Стата»).
    pub overlay: bool,
    /// Запрос экспорта истории (кнопка тулбара): исполняет `panel_ui`
    /// (там есть доступ к сессии для тоста); смоук-без-session прогон
    /// просто не потребляет флаг.
    pub export_request: bool,
    /// Выбранная в графике стадий стадия (выпадашка с пассами, этап 3).
    pub selected_stage: Option<usize>,
    /// Просматриваемый кадр (frame_index): клик по столбику/точке графиков;
    /// None — следовать за последним кадром. Храним frame_index, а не смещение
    /// в кольце: кольцо перезаписывается, выбор должен пережить это.
    pub selected_frame: Option<u64>,
    selected_stream: Option<u64>,
    /// Alternative to the charts; shares capture, export and selected source frame.
    show_frame_table: bool,
    reveal_frame_table_selection: bool,
    /// GPU-таймстампы доступны на устройстве (TIMESTAMP_QUERY): включает
    /// галку «GPU». Пишет сторона gfx при создании устройства (этап 3.1).
    pub gpu_supported: bool,
    /// История кадров.
    pub history: ProfilerHistory,
    /// Последний отчёт кадра (клон): подписи пассов и per-pass GPU-мс
    /// для детализации выбранной стадии. Один клон на кадр — как у
    /// панели «Конвейер» (render_graph_panel).
    pub last_report: Option<FrameReport>,
    pub(crate) layout_history: ui_layout::LayoutHistory,
    pub(crate) inspector_sources: crate::inspector_cpu::Sources,
    pub(crate) component_sources: crate::component_cpu::Sources,
    inspector_percentiles: Option<crate::inspector_cpu::Percentiles>,
}

impl Default for PanelState {
    fn default() -> Self {
        PanelState {
            capture: true,
            window: HISTORY_WINDOWS[1],
            show_ui: true,
            show_encode: true,
            show_present_wait: true,
            gpu_timing: false,
            cloth_gpu_detail: false,
            budget_line: true,
            budget_ms: 16.7,
            overlay: false,
            export_request: false,
            selected_stage: None,
            selected_frame: None,
            selected_stream: None,
            show_frame_table: false,
            reveal_frame_table_selection: false,
            gpu_supported: false,
            history: ProfilerHistory::new(HISTORY_WINDOWS[1]),
            last_report: None,
            layout_history: Default::default(),
            inspector_sources: Default::default(),
            component_sources: Default::default(),
            inspector_percentiles: None,
        }
    }
}

impl PanelState {
    /// Пуш сэмпла в историю (вызывается из `EditorUi::build` раз в кадр).
    pub fn push_frame(&mut self, report: &FrameReport, dt_ms: f32, ui_ms: f32) {
        self.push_frame_with_timestep(report, dt_ms, dt_ms, ui_ms);
    }

    pub fn push_frame_with_timestep(
        &mut self,
        report: &FrameReport,
        frame_dt_ms: f32,
        simulation_dt_ms: f32,
        ui_ms: f32,
    ) {
        self.push_observed_frame(report.clone(), frame_dt_ms, simulation_dt_ms, ui_ms, None);
    }

    pub(crate) fn push_observed_frame(
        &mut self,
        report: FrameReport,
        frame_dt_ms: f32,
        simulation_dt_ms: f32,
        ui_ms: f32,
        layout: Option<ui_layout::LayoutStats>,
    ) {
        self.last_report = Some(report);
        let report = self.last_report.as_ref().unwrap();
        if !self.capture {
            return;
        }
        // Дедуп по frame_index: на GPU-bound темпе UI может увидеть один и
        // тот же отчёт дважды (следующий ещё не опубликован) — второй пуш
        // рисовал бы фантомный двойник кадра в истории.
        if self.history.latest().is_some_and(|s| {
            (s.profiler_stream_id, s.frame_index) == (report.profiler_stream_id, report.frame_index)
        }) {
            self.history.attach_report_readbacks(report);
            return;
        }
        if self.history.capacity() != self.window {
            self.history.set_capacity(self.window);
        }
        let mut sample = FrameSample::from_report(report, frame_dt_ms, ui_ms);
        sample.simulation_dt_ms = simulation_dt_ms;
        sample.layout = layout;
        sample.inspector = report.editor_build_id.and_then(|id| self.inspector_sources.get(id));
        sample.components = report.editor_build_id.and_then(|id| self.component_sources.get(id));
        self.history.push(sample);
        self.history.attach_report_readbacks(report);
    }

    /// Сэмпл просматриваемого кадра: выбранный кликом (если ещё в истории),
    /// иначе последний. Второй элемент — точно ли кадр выбран (false — выбор
    /// протух после переполнения кольца или не задан).
    pub fn viewed_sample(&self) -> Option<(&FrameSample, bool)> {
        let latest = self.history.latest()?;
        Some(
            self.selected_sample()
                .map_or((latest, false), |s| (s, true)),
        )
    }

    fn selected_sample(&self) -> Option<&FrameSample> {
        let frame = self.selected_frame?;
        if let Some(stream) = self.selected_stream {
            self.history
                .source_slots
                .get(&(stream, frame))
                .and_then(|&slot| self.history.samples.get(slot))
        } else {
            // Compatibility for callers setting selected_frame directly.
            self.history.iter().rev().find(|s| s.frame_index == frame)
        }
    }

    fn clear_frame_selection(&mut self) {
        self.selected_frame = None;
        self.selected_stream = None;
    }

    fn toggle_source(&mut self, stream: u64, frame: u64) {
        if self.selected_frame == Some(frame) && self.selected_stream.is_none_or(|s| s == stream) {
            self.clear_frame_selection();
        } else {
            self.selected_frame = Some(frame);
            self.selected_stream = Some(stream);
        }
    }

    /// Public frame-only API chooses the newest matching stream.
    pub fn toggle_frame(&mut self, frame_index: u64) {
        let stream = self
            .history
            .iter()
            .rev()
            .find(|s| s.frame_index == frame_index)
            .map(|s| s.profiler_stream_id);
        if let Some(source) = stream {
            self.toggle_source(source, frame_index);
        } else {
            self.clear_frame_selection();
        }
    }

    pub fn prune_stale_selection(&mut self) {
        if self.selected_frame.is_some() && self.selected_sample().is_none() {
            self.clear_frame_selection();
        }
    }
}

// --- Показ (этап 2) --------------------------------------------------------

use crate::editor::EditorSession;
use crate::theme as t;

/// Цвета рядов структуры кадра (снизу вверх стека).
const COLOR_WAIT: egui::Color32 = t::STATUS_WARN;
const COLOR_ENCODE: egui::Color32 = t::ACCENT;
const COLOR_SUBMIT: egui::Color32 = t::GHOST;
const COLOR_UI: egui::Color32 = t::NODE_COLOR;
const COLOR_GPU: egui::Color32 = t::PIN_VEC4;

/// Тело панели «Профайлер»: тулбар + статистика + три графика на painter.
/// Док/float-диспетчеры — `editor::windows::{profiler_docked_ui,
/// profiler_float_ui}`; вызывается из соответствующих секций build().
pub fn panel_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    panel_body(ui, &mut session.profiler_panel);
    // Экспорт истории — после тела (флаг ставит кнопка тулбара).
    if session.profiler_panel.export_request {
        session.profiler_panel.export_request = false;
        match export_csv(&session.profiler_panel.history) {
            Ok(path) => session.add_toast(
                crate::toast::Kind::Success,
                format!("История экспортирована: {}", path.display()),
            ),
            Err(e) => session.add_toast(crate::toast::Kind::Error, format!("Экспорт: {e}")),
        }
    }
}

/// Тело над обнажённым стейтом панели: смоук (src/bin/profiler_smoke.rs)
/// гоняет его без полной EditorSession.
pub fn panel_body(ui: &mut egui::Ui, panel: &mut PanelState) {
    // The frame table owns both scroll axes. Keep the existing, independently
    // scrollable charts outside that widget, including on narrow floating hosts.
    if panel.show_frame_table {
        profiler_controls_ui(ui, panel);
        if panel.show_frame_table {
            frame_table::show(ui, panel);
        }
    } else {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                profiler_controls_ui(ui, panel);
                if !panel.show_frame_table {
                    profiler_charts_ui(ui, panel);
                }
            });
    }
}

fn profiler_controls_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    // GPU-тайминги: доступность — от устройства (рендер-поток пишет статик
    // при создании); Unknown (смоук без Gfx) — флаги не трогаем. Сам флаг
    // записи таймстампов — на рендер-поток (атомик, читается каждый кадр).
    match graphon_gfx::timestamp_query_state() {
        graphon_gfx::TimestampQueryState::Supported => panel.gpu_supported = true,
        graphon_gfx::TimestampQueryState::Unsupported => {
            panel.gpu_supported = false;
            panel.gpu_timing = false;
        }
        graphon_gfx::TimestampQueryState::Unknown => {}
    }
    graphon_render::gpu_timer::set_gpu_timing(panel.gpu_timing);
    CLOTH_GPU_DETAIL.store(
        panel.gpu_timing && panel.cloth_gpu_detail,
        Ordering::Relaxed,
    );
    // Выбор кадра: кольцо могло перезаписать выбранный — снимаем протухший.
    panel.prune_stale_selection();
    // ── Тулбар: захват, длина истории, ряды, GPU, бюджет ──
    ui.horizontal_wrapped(|ui| {
        // Keep the mode switch on the existing toolbar row at the default float width.
        ui.spacing_mut().item_spacing.x = 3.0;
        let cap = panel.capture;
        if ui
            .button(if cap {
                "⏸ Пауза"
            } else {
                "▶ Захват"
            })
            .on_hover_text("Пауза/возобновление захвата истории кадров")
            .clicked()
        {
            panel.capture = !cap;
        }
        if ui
            .button("Экспорт")
            .on_hover_text("Сохранить захваченную историю в artifacts/profiler_history.csv")
            .clicked()
        {
            panel.export_request = true;
        }
        ui.label("История:");
        for w in HISTORY_WINDOWS {
            if ui
                .selectable_label(panel.window == w, w.to_string())
                .clicked()
            {
                panel.window = w;
                panel.history.set_capacity(w);
                panel.prune_stale_selection();
            }
        }
        let switch = if panel.show_frame_table {
            "Графики"
        } else {
            "Таблица кадров"
        };
        if ui
            .small_button(switch)
            .on_hover_text("Переключить представление захваченной истории")
            .clicked()
        {
            panel.show_frame_table = !panel.show_frame_table;
            panel.reveal_frame_table_selection = panel.show_frame_table;
            ui.ctx().request_repaint();
        }
    });
    ui.horizontal_wrapped(|ui| {
        if !panel.show_frame_table {
            ui.checkbox(&mut panel.show_ui, "UI");
            ui.checkbox(&mut panel.show_encode, "Encode");
            ui.checkbox(&mut panel.show_present_wait, "Ожидание");
        }
        let gpu_supported = panel.gpu_supported;
        ui.add_enabled(
            gpu_supported,
            egui::Checkbox::new(&mut panel.gpu_timing, "GPU"),
        )
        .on_hover_text(if gpu_supported {
            "Таймстампы GPU по пассам (записываются только при включённой галке)"
        } else {
            "GPU не поддерживает TIMESTAMP_QUERY"
        });
        if panel.show_frame_table {
            return;
        }
        ui.checkbox(&mut panel.budget_line, "Бюджет");
        if panel.budget_line {
            let mut budget = panel.budget_ms;
            if ui
                .add(
                    egui::DragValue::new(&mut budget)
                        .range(4.0..=100.0)
                        .speed(0.1)
                        .suffix(" мс"),
                )
                .changed()
            {
                panel.budget_ms = budget;
            }
        }
    });
}

fn profiler_charts_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    // Легенда рядов.
    ui.horizontal_wrapped(|ui| {
        let legend = |ui: &mut egui::Ui, on: bool, color: egui::Color32, text: &str| {
            if on {
                ui.colored_label(color, "■");
                ui.label(text);
            }
        };
        let (show_ui_row, show_encode, show_wait) =
            (panel.show_ui, panel.show_encode, panel.show_present_wait);
        legend(ui, show_wait, COLOR_WAIT, "ожидание");
        legend(ui, show_encode, COLOR_ENCODE, "encode");
        legend(ui, true, COLOR_WAIT, "readback");
        legend(ui, true, COLOR_SUBMIT, "submit/present");
        legend(ui, show_ui_row, COLOR_UI, "UI");
        if panel.gpu_timing {
            legend(ui, true, COLOR_GPU, "GPU");
        }
    });
    // Сводка dt по видимому окну истории.
    if let Some(stats) = recent_dt_stats(&panel.history, panel.window) {
        ui.label(format!(
            "dt: avg {:.2} · min {:.2} · p95 {:.2} · max {:.2} мс  (~{:.0} fps)",
            stats.avg,
            stats.min,
            stats.p95,
            stats.max,
            1000.0 / stats.avg.max(0.01),
        ));
    } else {
        ui.weak("история пуста — захват идёт, кадры накапливаются");
    }
    ui.add_space(4.0);

    structure_chart(ui, panel);
    ui.add_space(8.0);
    frame_time_chart(ui, panel);
    present_pacing_ui(ui, panel);
    ui.add_space(8.0);
    if let Some((sample, _)) = panel.viewed_sample() {
        acquire_ui(ui, sample);
    }
    let selected_layout = panel
        .viewed_sample()
        .and_then(|(s, selected)| selected.then_some(s.layout).flatten());
    panel.layout_history.panel(ui, selected_layout);
    ui.add_enabled(panel.gpu_timing, egui::Checkbox::new(&mut panel.cloth_gpu_detail, "Cloth GPU detail"))
        .on_hover_text("Sample phase timings of one substep on the slowest cloth object from the previous frame; requires in-pass timestamp support.");
    cloth_profile_ui(ui, panel);
    stage_bars_ui(ui, panel);
    // Keep the frame timing summary and stage details above additional diagnostics.
    inspector_cpu_ui(ui, panel);
}

fn cloth_profile_ui(ui: &mut egui::Ui, panel: &PanelState) {
    let Some((sample, _)) = panel.viewed_sample() else {
        return;
    };
    let p = sample.cloth;
    if p.objects == 0 {
        return;
    }
    egui::CollapsingHeader::new("Cloth simulation / Tiny-NeDO")
        .default_open(true)
        .show(ui, |ui| {
            ui.label(format!("Frame {} / cloth #{}: {} / {} objects, {} sim / {} render vertices",
                sample.frame_index, p.sequence, p.completed_objects, p.objects, p.sim_vertices, p.render_vertices));
            if p.failed { ui.colored_label(COLOR_WAIT, "Cloth update failed; counters are partial"); }
            ui.label(format!("Realtime step budget: max {} per object | discarded simulation time: {:.2} ms", p.fixed_step_budget, p.dropped_simulation_ms));
            ui.label(format!("Broadphase reuse / refresh: {} / {} objects | deferred: {} | GPU backpressure: {}", p.broadphase_reuse_objects, p.broadphase_refresh_objects, p.simulation_deferred_objects, p.gpu_backpressure_frames));
            ui.label(format!("Async damage/contact requests: {} / {} | waiting: {} / {} objects", p.damage_readback_requests, p.contact_readback_requests, p.damage_pending_objects, p.contact_pending_objects));
            ui.label(format!("Damage header requests/completed/pending: {}/{}/{} | structural events: {}", p.damage_probe_requests, p.damage_probes, p.damage_probe_pending_objects, p.damage_structural_events));
            ui.label(format!("Debt total {:.2} ms | largest debt object {}", p.total_backlog_ms, p.backlog_object));
            ui.label(format!("Max sampled substep motion: {:.5} m", p.max_sampled_motion));
            ui.label(format!("Fixed ticks: {} | substeps: {} | max backlog: {:.2} ms",
                p.fixed_steps, p.substeps, p.backlog_ms));
            ui.label(format!("Main frame dt: {:.2} ms | simulation dt: {:.2} ms | render present interval: {}",
                sample.dt_ms, sample.simulation_dt_ms, sample.render_present_interval_ms.map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.2} ms"))));
            ui.label(format!("Solver workload: {} direct + {} indirect dispatches | {} direct workgroups | {} iterations | {} submissions | {} hook calls",
                p.direct_dispatches, p.indirect_dispatches, p.direct_workgroups, p.iterations, p.solver_submissions, p.hook_calls));
            ui.label(format!("Peer geometry expansion: {} batched / {} legacy dispatches", p.peer_batch_dispatches, p.peer_legacy_dispatches));
            ui.label(format!("Peer BVH refits/reused substeps/query dispatches: {}/{}/{}", p.peer_refits, p.peer_reused_substeps, p.peer_query_dispatches));
            if p.gpu_peer_pairs > 0 {
                for (name, ms) in graphon_render::render_graph::CLOTH_GPU_PEER_KERNELS.iter().zip(p.gpu_peer_ms) {
                    if let Some(ms) = ms { ui.label(format!("{name}: {:.3} us", ms * 1000.0)); }
                }
            }
            ui.label(format!("Spread-deferred objects: {} | render-only fast path: {}", p.spread_deferred_objects, p.quiet_objects));
            ui.weak("Solver dispatches exclude hook-internal/reconstruction/readback commands; submissions include shared frame batches. Fused NedoEncode includes Restrict and NedoUpdate includes Prolong.");
            ui.label(format!("Batch final flush: {:.3} ms | inclusive encode/submit/map: {:.3}/{:.3}/{:.3} ms, {} maps",
                p.batch_finalize_ms, p.batch_encode_ms, p.batch_submit_ms, p.batch_map_ms, p.batch_maps));
            if let Some(q) = sample.queue_observation {
                ui.label(format!("GPU queue before/after acquire: {}/{} | oldest {:.2} ms | completed frame {} | poll {:.3} ms | callback latency {}",
                    q.pending_before, q.pending_after, q.oldest_pending_ms, q.completed_frame, q.poll_ms,
                    q.completion_latency_ms.map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.2} ms"))));
                ui.weak("Queue completion is observed by CPU polling; latency includes queue wait and callback delay, not GPU execution alone.");
            }
            ui.label(format!("Rebuilds: {} | topology changes: {} | contact grows: {}",
                p.rebuilds, p.topology_changes, p.contact_growths));
            ui.label(format!("VT/EE capacity: {} / {} | contact probes: {} | overflow bits: 0x{:x} | damage reads: {}",
                p.vt_capacity, p.ee_capacity, p.contact_probes, p.contact_overflow_bits, p.damage_readbacks));
            if p.contact_probes > 0 {
                ui.label(format!("Sampled VT/EE pairs: {} / {} ({} probes)", p.sampled_vt_pairs, p.sampled_ee_pairs, p.contact_probes));
            }
            ui.label(format!("Slowest completed entity: {} ({:.2} ms)", p.worst_object, p.worst_object_ms));
            ui.weak("CPU wall time, includes existing GPU waits; solver detail is nested. Shared broadphase is separate.");
            let rows = [
                ("Cloth total", p.total_ms),
                ("Shared deformable broadphase", p.broadphase_ms),
                ("Instance / bindings / setup", p.setup_ms),
                ("Solver wall", p.solver_ms),
                ("Final batch flush", p.batch_finalize_ms),
                ("  Collider uploads", p.collider_ms),
                ("  Substep encode", p.encode_ms),
                ("  Substep submit", p.submit_ms),
                ("  Substep hooks", p.hooks_ms),
                ("Contact diagnostic readback", p.contact_readback_ms),
                ("Render reconstruction / submit", p.reconstruction_ms),
                ("Damage readback", p.damage_readback_ms),
                ("Topology / contact growth", p.topology_ms),
                ("Publish render stream", p.publish_ms),
            ];
            egui::Grid::new("cloth_profile_phases").num_columns(2).striped(true).show(ui, |ui| {
                for (name, ms) in rows {
                    ui.label(name);
                    ui.label(format!("{ms:.3} ms"));
                    ui.end_row();
                }
            });
            let window = panel.history.recent(panel.window);
            let active: Vec<f32> = window.iter().filter(|s| s.cloth.objects > 0 && !s.cloth.failed)
                .map(|s| s.cloth.total_ms).collect();
            if let Some(stats) = stats_of(&active) {
                ui.label(format!("Cloth CPU history ({} frames): avg {:.2}, P95 {:.2}, max {:.2} ms",
                    active.len(), stats.avg, stats.p95, stats.max));
            }
            if p.gpu_sequence != 0 {
                ui.label(format!("GPU readback from cloth #{}: {}/{} timestamp pairs",
                    p.gpu_sequence, p.gpu_pairs, p.gpu_expected_pairs));
                for (label, ms) in [("Solver substeps", p.gpu_solver_ms), ("Render reconstruction", p.gpu_reconstruction_ms)] {
                    ui.label(format!("GPU {label}: {}", ms.map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.3} ms"))));
                }
                if p.gpu_pairs < p.gpu_expected_pairs { ui.colored_label(COLOR_WAIT, "Partial GPU sample (timestamp capacity reached)"); }
            } else {
                ui.weak("GPU timestamps: N/A (enable GPU timing; asynchronous samples may arrive later).");
            }
            if p.gpu_detail_pairs > 0 {
                ui.label(format!("GPU phase sample: entity {}, first substep, {}/{} timestamp pairs", p.gpu_detail_object, p.gpu_detail_pairs, p.gpu_detail_expected));
                for (name, value) in graphon_render::render_graph::CLOTH_GPU_PHASES.into_iter().zip(p.gpu_detail_ms) {
                    ui.label(format!("{name}: {}", value.map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.3} ms"))));
                }
                if p.gpu_detail_pairs < p.gpu_detail_expected {
                    ui.colored_label(COLOR_WAIT, "Partial phase sample (64-pair limit / query capacity)");
                }
            } else if panel.cloth_gpu_detail && !p.gpu_detail_supported {
                ui.weak("Detailed cloth GPU phases unavailable: TIMESTAMP_QUERY_INSIDE_PASSES is not supported.");
            } else if panel.cloth_gpu_detail {
                ui.weak("Detailed GPU sample not ready / no fixed substep.");
            }
            ui.collapsing("Neural Multigrid / Spatial Hash kernels", |ui| {
                ui.weak("GPU: first invocation of each kernel in the sampled substep (not full-frame sum). Counts: all cloth objects in the current CPU frame.");
                if p.gpu_kernel_pairs > 0 {
                    ui.label(format!("GPU source #{} / entity {}: {}/{} kernels", p.gpu_sequence, p.gpu_detail_object, p.gpu_kernel_pairs, p.gpu_kernel_expected));
                    if p.gpu_kernel_pairs < p.gpu_kernel_expected {
                        ui.colored_label(COLOR_WAIT, "Partial kernel sample");
                    }
                }
                egui::Grid::new("cloth_kernel_grid").num_columns(4).striped(true).show(ui, |ui| {
                    for label in ["Kernel", "GPU ms / call", "Dispatches", "Workgroups"] { ui.strong(label); }
                    ui.end_row();
                    for (i, name) in graphon_render::render_graph::CLOTH_GPU_KERNELS.iter().enumerate() {
                        ui.label(*name);
                        ui.label(p.gpu_kernel_ms[i].map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.4}")));
                        ui.label(p.kernel_dispatches[i].to_string());
                        ui.label(p.kernel_workgroups[i].to_string());
                        ui.end_row();
                    }
                });
            });
        });
}

/// Сумма включённых рядов сэмпла (для масштаба структуры кадра).
fn row_sum(s: &FrameSample, panel: &PanelState) -> f32 {
    let mut sum = s.submit_ms + s.readback_wait_ms + s.present_ms;
    if panel.show_ui {
        sum += s.ui_ms;
    }
    if panel.show_encode {
        sum += s.encode_ms;
    }
    if panel.show_present_wait {
        sum += s.present_wait_ms;
    }
    if panel.gpu_timing {
        sum += s.gpu_ms;
    }
    sum
}

/// Пунктирная горизонтальная линия на графике (бюджет кадра).
fn dashed_hline(painter: &egui::Painter, rect: egui::Rect, max_ms: f32, at_ms: f32) {
    let y = rect.bottom() - rect.height() * (at_ms / max_ms).clamp(0.0, 1.0);
    let mut x = rect.left();
    while x < rect.right() {
        let x2 = (x + 4.0).min(rect.right());
        painter.line_segment(
            [egui::pos2(x, y), egui::pos2(x2, y)],
            egui::Stroke::new(1.0, t::STATUS_ERROR),
        );
        x += 8.0;
    }
}

/// График 1 — структура кадра: столбики последних кадров, каждый
/// сегментирован по источникам (снизу: ожидание → encode → submit → UI
/// [→ GPU]). Масштаб по максимуму, пунктир бюджета, ховер с разбивкой.
/// Клик по столбику выбирает кадр для просмотра (секция стадий ниже),
/// повторный клик по выбранному снимает выбор; выбранный столбик
/// обведён рамкой.
fn structure_chart(ui: &mut egui::Ui, panel: &mut PanelState) {
    ui.label("Структура кадра");
    let height = 90.0;
    let (response, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width().max(120.0), height),
        egui::Sense::click(),
    );
    let rect = response.rect;
    // Owned-копии: замыкание ховера живёт дольше тогла выбора ниже.
    let samples: Vec<FrameSample> = panel
        .history
        .recent(panel.window.min(240))
        .iter()
        .map(|s| **s)
        .collect();
    let n = samples.len();
    if n == 0 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "нет данных",
            egui::FontId::proportional(11.0),
            t::GHOST,
        );
        return;
    }
    let mut max_ms = panel.budget_ms.max(1.0);
    for s in &samples {
        max_ms = max_ms.max(row_sum(s, panel));
    }
    let slot = (rect.width() / n as f32).min(8.0);
    let bar_w = (slot * 0.8).max(1.0);
    let selected_frame = panel.selected_frame;
    for (i, s) in samples.iter().enumerate() {
        let x = rect.right() - (n - i) as f32 * slot + (slot - bar_w) * 0.5;
        let mut y = rect.bottom();
        let rows: [(bool, f32, egui::Color32); 7] = [
            (panel.show_present_wait, s.present_wait_ms, COLOR_WAIT),
            (panel.show_encode, s.encode_ms, COLOR_ENCODE),
            (true, s.readback_wait_ms, COLOR_WAIT),
            (true, s.submit_ms, COLOR_SUBMIT),
            (true, s.present_ms, COLOR_SUBMIT),
            (panel.show_ui, s.ui_ms, COLOR_UI),
            (panel.gpu_timing, s.gpu_ms, COLOR_GPU),
        ];
        for (on, ms, color) in rows {
            if !on || ms <= 0.0 {
                continue;
            }
            let h = rect.height() * (ms / max_ms).clamp(0.0, 1.0);
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(x, y - h), egui::pos2(x + bar_w, y)),
                0.0,
                color,
            );
            y -= h;
        }
        if selected_frame == Some(s.frame_index)
            && panel
                .selected_stream
                .is_none_or(|id| id == s.profiler_stream_id)
        {
            painter.rect_stroke(
                egui::Rect::from_min_max(
                    egui::pos2(x - 1.0, rect.top()),
                    egui::pos2(x + bar_w + 1.0, rect.bottom()),
                ),
                0.0,
                egui::Stroke::new(1.0, t::HIGHLIGHT),
                egui::StrokeKind::Inside,
            );
        }
    }
    if panel.budget_line {
        dashed_hline(&painter, rect, max_ms, panel.budget_ms);
    }
    // Клик: кадр под курсором — тогл выбора.
    let clicked_frame = response
        .interact_pointer_pos()
        .filter(|p| rect.contains(*p))
        .and_then(|pos| {
            let from_right = ((rect.right() - pos.x) / slot) as usize;
            samples
                .iter()
                .rev()
                .nth(from_right)
                .map(|s| (s.profiler_stream_id, s.frame_index))
        });
    if let Some((stream, frame)) = clicked_frame {
        panel.toggle_source(stream, frame);
    }
    // Ховер: кадр под курсором и его разбивка.
    let (hover_ui, hover_encode, hover_wait, hover_gpu) = (
        panel.show_ui,
        panel.show_encode,
        panel.show_present_wait,
        panel.gpu_timing,
    );
    let hovered = move |ui: &mut egui::Ui| {
        let pos = ui.ctx().input(|i| i.pointer.latest_pos());
        let Some(pos) = pos.filter(|p| rect.contains(*p)) else {
            return;
        };
        let from_right = ((rect.right() - pos.x) / slot) as usize;
        let Some(s) = samples.iter().rev().nth(from_right) else {
            return;
        };
        ui.label(format!("кадр {}", s.frame_index));
        ui.label(format!("update: {:.2} мс", s.update_ms));
        ui.label(format!("extract: {:.2} мс", s.extract_ms));
        if hover_wait {
            ui.label(format!("ожидание: {:.2} мс", s.present_wait_ms));
        }
        if hover_encode {
            ui.label(format!("encode: {:.2} мс", s.encode_ms));
        }
        ui.label(format!("submit: {:.2} мс", s.submit_ms));
        ui.label(format!("readback: {:.2} мс", s.readback_wait_ms));
        ui.label(format!("present: {:.2} мс", s.present_ms));
        if hover_ui {
            ui.label(format!("UI: {:.2} мс", s.ui_ms));
        }
        if hover_gpu {
            ui.label(format!("GPU: {:.2} мс", s.gpu_ms));
        }
        let mut sum = s.submit_ms + s.readback_wait_ms + s.present_ms;
        if hover_wait {
            sum += s.present_wait_ms;
        }
        if hover_encode {
            sum += s.encode_ms;
        }
        if hover_ui {
            sum += s.ui_ms;
        }
        if hover_gpu {
            sum += s.gpu_ms;
        }
        ui.label(format!("Σ: {:.2} мс", sum));
    };
    response.on_hover_ui(hovered);
}

/// График 2 — история времени кадра: линия dt за историю + min/avg/p95/max.
/// Клик выбирает ближайший кадр для просмотра (маркер на линии), повторный
/// клик по выбранному снимает выбор.
fn frame_time_chart(ui: &mut egui::Ui, panel: &mut PanelState) {
    ui.label("Время кадра (dt)");
    let (response, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width().max(120.0), 64.0),
        egui::Sense::click(),
    );
    let rect = response.rect;
    let samples = panel.history.recent(panel.window.min(1200));
    let n = samples.len();
    if n < 2 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "нет данных",
            egui::FontId::proportional(11.0),
            t::GHOST,
        );
        return;
    }
    let mut max_ms = panel.budget_ms.max(0.1);
    for s in &samples {
        max_ms = max_ms.max(s.dt_ms);
    }
    let points: Vec<egui::Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let x = rect.left() + rect.width() * i as f32 / (n - 1) as f32;
            let y = rect.bottom() - rect.height() * (s.dt_ms / max_ms).clamp(0.0, 1.0);
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(
        points.clone(),
        egui::Stroke::new(1.2, t::ACCENT),
    ));
    // Маркер выбранного кадра.
    if let Some(f) = panel.selected_frame {
        if let Some(i) = samples.iter().position(|s| {
            s.frame_index == f
                && panel
                    .selected_stream
                    .is_none_or(|id| id == s.profiler_stream_id)
        }) {
            painter.circle(
                points[i],
                3.5,
                t::HIGHLIGHT,
                egui::Stroke::new(1.0, t::TEXT_STRONG),
            );
        }
    }
    if panel.budget_line {
        dashed_hline(&painter, rect, max_ms, panel.budget_ms);
    }
    if let Some(stats) = stats_of(&samples.iter().map(|s| s.dt_ms).collect::<Vec<_>>()) {
        painter.text(
            rect.left_top() + egui::vec2(4.0, 2.0),
            egui::Align2::LEFT_TOP,
            format!(
                "min {:.1} · avg {:.1} · p95 {:.1} · max {:.1}",
                stats.min, stats.avg, stats.p95, stats.max
            ),
            egui::FontId::proportional(10.0),
            t::GHOST,
        );
    }
    // Клик: ближайший по x кадр — тогл выбора.
    let clicked_frame = response
        .interact_pointer_pos()
        .filter(|p| rect.contains(*p))
        .map(|pos| {
            let t = (pos.x - rect.left()) / rect.width().max(1.0) * (n - 1) as f32;
            let s = samples[t.round().clamp(0.0, (n - 1) as f32) as usize];
            (s.profiler_stream_id, s.frame_index)
        });
    if let Some((stream, frame)) = clicked_frame {
        panel.toggle_source(stream, frame);
    }
}

/// Статистика интервалов между Present приложения (не тайминги показа DWM).
#[derive(Debug, PartialEq)]
struct PresentPacingStats {
    samples: usize,
    p50: f32,
    p95: f32,
    p99: f32,
    delta: Option<PresentDeltaStats>,
}

#[derive(Debug, PartialEq)]
struct PresentDeltaStats {
    pairs: usize,
    latest: Option<f32>,
    p50: f32,
    p95: f32,
    max: f32,
}

fn present_pacing_stats(history: &ProfilerHistory, n: usize) -> Option<PresentPacingStats> {
    let mut intervals = [0.0; HISTORY_WINDOWS[2]];
    let mut differences = [0.0; HISTORY_WINDOWS[2]];
    let (mut samples, mut pairs) = (0, 0);
    let mut latest = None;
    let mut newer: Option<(&FrameSample, f32)> = None;
    for (offset, sample) in history
        .iter()
        .rev()
        .take(n.min(intervals.len()))
        .enumerate()
    {
        let Some(ms) = sample
            .render_present_interval_ms
            .filter(|ms| ms.is_finite() && *ms > 0.0)
        else {
            newer = None;
            continue;
        };
        intervals[samples] = ms;
        samples += 1;
        if let Some((next, next_ms)) = newer {
            if next.profiler_stream_id == sample.profiler_stream_id
                && sample.frame_index.checked_add(1) == Some(next.frame_index)
            {
                let delta = (next_ms - ms).abs();
                differences[pairs] = delta;
                pairs += 1;
                if offset == 1 {
                    latest = Some(delta);
                }
            }
        }
        newer = Some((sample, ms));
    }
    if samples == 0 {
        return None;
    }
    let intervals = &mut intervals[..samples];
    intervals.sort_unstable_by(f32::total_cmp);
    let delta = (pairs != 0).then(|| {
        let differences = &mut differences[..pairs];
        differences.sort_unstable_by(f32::total_cmp);
        PresentDeltaStats {
            pairs,
            latest,
            p50: sorted_percentile(differences, 0.50),
            p95: sorted_percentile(differences, 0.95),
            max: differences[pairs - 1],
        }
    });
    Some(PresentPacingStats {
        samples,
        p50: sorted_percentile(intervals, 0.50),
        p95: sorted_percentile(intervals, 0.95),
        p99: sorted_percentile(intervals, 0.99),
        delta,
    })
}

fn sorted_percentile(sorted: &[f32], quantile: f32) -> f32 {
    sorted[(quantile * (sorted.len() - 1) as f32).round() as usize]
}

fn present_pacing_ui(ui: &mut egui::Ui, panel: &PanelState) {
    let Some(stats) = present_pacing_stats(&panel.history, panel.window) else {
        ui.weak("Present: нет данных");
        return;
    };
    ui.label(egui::RichText::new(format!(
        "Present p50 {:.2} · p95 {:.2} · p99 {:.2} мс",
        stats.p50, stats.p95, stats.p99,
    )).small()).on_hover_text(format!(
        "Интервал между вызовами Present приложения, не между показами на мониторе. Валидных интервалов в окне истории: {}.",
        stats.samples,
    ));
    let Some(delta) = stats.delta else {
        ui.weak("Δ соседних: нет последовательных кадров");
        return;
    };
    let latest = delta
        .latest
        .map_or_else(|| "—".to_owned(), |ms| format!("{ms:.2}"));
    ui.label(egui::RichText::new(format!(
        "Δ соседних: {latest} · p50 {:.2} · p95 {:.2} · max {:.2} мс",
        delta.p50, delta.p95, delta.max,
    )).small()).on_hover_text(format!(
        "Первое число: последний |Δ|. Разница интервалов двух последовательных кадров. Пары через пропуски и смену потока исключены. Пар: {}.",
        delta.pairs,
    ));
}

fn acquire_ui(ui: &mut egui::Ui, sample: &FrameSample) {
    let Some(profile) = sample.acquire_profile else {
        return;
    };
    let title = if profile.previous_submission_wait_ms.is_some() {
        "Vulkan Acquire"
    } else {
        "Acquire"
    };
    ui.label(format!(
        "{title} {:.3} мс · {:?} · кадр {}",
        sample.acquire_ms, profile.present_mode, sample.frame_index
    ))
    .on_hover_ui(|ui| {
        ui.label(format!(
            "Попыток {} · вызовы wgpu {:.3} мс · вне вызовов, включая восстановление, {:.3} мс",
            profile.attempts,
            profile.call_ms,
            profile.recovery_ms(sample.acquire_ms)
        ));
        ui.weak("Время CPU за все попытки. Сброс fence измеряется только в общем времени вызова.");
    });
    if let Some(wait) = profile.previous_submission_wait_ms {
        ui.label(format!("Ожидание предыдущего submission {wait:.4} мс"));
    }
    if let Some(image) = profile.acquire_next_image_ms {
        ui.label(format!("vkAcquireNextImageKHR {image:.4} мс"));
    }
    if let Some(fence) = profile.win32_fence_wait_ms {
        ui.label(format!("Win32 fence {fence:.4} мс"));
    }
    ui.add_space(4.0);
}

/// График 3 — стадии просматриваемого кадра (по умолчанию — последнего;
/// клик по графикам выше выбирает конкретный): горизонтальные бары по
/// убыванию (топ-8 + сумма прочих). При включённых GPU-таймингах рядом —
/// второй бар GPU. Клик выбирает стадию: выпадашка с пассами и GPU-мс
/// (пассы доступны только для последнего кадра — отчёт живёт один кадр).
fn stage_bars_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    let Some((sample, frame_selected)) = panel.viewed_sample().map(|(s, b)| (*s, b)) else {
        ui.label("Стадии (CPU, последний кадр)");
        ui.weak("нет данных");
        return;
    };
    ui.horizontal(|ui| {
        ui.label(if panel.gpu_timing {
            if frame_selected {
                format!("Стадии (CPU/GPU, кадр {})", sample.frame_index)
            } else {
                "Стадии (CPU/GPU, последний кадр)".to_string()
            }
        } else if frame_selected {
            format!("Стадии (CPU, кадр {})", sample.frame_index)
        } else {
            "Стадии (CPU, последний кадр)".to_string()
        });
        if frame_selected
            && ui
                .small_button("Последний кадр")
                .on_hover_text("Снова показывать последний кадр")
                .clicked()
        {
            panel.clear_frame_selection();
        }
    });
    // Разбивка просматриваемого кадра (источники столбиков графика 1).
    let mut breakdown = format!(
        "dt {:.2} · UI {:.2} · encode {:.2} · ожидание {:.2} · submit {:.2}",
        sample.dt_ms, sample.ui_ms, sample.encode_ms, sample.present_wait_ms, sample.submit_ms
    );
    if panel.gpu_timing {
        breakdown.push_str(&format!(" · GPU {:.2}", sample.gpu_ms));
    }
    ui.weak(breakdown);
    let topo = graphon_render::render_graph::topology();
    let gpu_on = panel.gpu_timing;
    let mut rows: Vec<(usize, f32, f32)> = (0..sample.stage_count.min(topo.passes.len()))
        .map(|i| (i, sample.stage_ms[i], sample.stage_gpu_ms[i]))
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    let shown_n = rows.len().min(8);
    let shown = &rows[..shown_n];
    let rest_sum: f32 = rows[shown_n..].iter().map(|r| r.1).sum();
    let total: f32 = rows.iter().map(|r| r.1).sum();
    let total_gpu: f32 = rows.iter().map(|r| r.2).sum();
    let max_ms = shown
        .iter()
        .map(|r| if gpu_on { r.1.max(r.2) } else { r.1 })
        .fold(0.0f32, f32::max)
        .max(0.01);
    let name_w = 96.0;
    let value_w = 44.0;
    let bar_area = (ui.available_width() - name_w - value_w).max(24.0);
    let row_h = if gpu_on { 26.0 } else { 14.0 };
    for &(idx, cpu_ms, gpu_ms) in shown {
        let (resp, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), row_h),
            egui::Sense::click(),
        );
        let rect = resp.rect;
        let selected = panel.selected_stage == Some(idx);
        let cpu_color = if selected { t::HIGHLIGHT } else { t::ACCENT };
        let cpu_h = if gpu_on { 9.0 } else { rect.height() - 4.0 };
        let cpu_bw = bar_area * (cpu_ms / max_ms).clamp(0.0, 1.0);
        painter.rect_filled(
            egui::Rect::from_min_size(
                rect.min + egui::vec2(name_w, 2.0),
                egui::vec2(cpu_bw.max(1.0), cpu_h),
            ),
            1.0,
            cpu_color,
        );
        if gpu_on {
            let gpu_bw = bar_area * (gpu_ms / max_ms).clamp(0.0, 1.0);
            painter.rect_filled(
                egui::Rect::from_min_size(
                    rect.min + egui::vec2(name_w, 14.0),
                    egui::vec2(gpu_bw.max(1.0), 9.0),
                ),
                1.0,
                t::PIN_VEC4,
            );
        }
        painter.text(
            egui::pos2(rect.left(), rect.center().y),
            egui::Align2::LEFT_CENTER,
            topo.passes[idx].name,
            egui::FontId::monospace(10.0),
            if selected {
                t::HIGHLIGHT
            } else {
                t::TEXT_STRONG
            },
        );
        painter.text(
            rect.right_top(),
            egui::Align2::RIGHT_TOP,
            format!("{cpu_ms:.2}"),
            egui::FontId::proportional(10.0),
            t::GHOST,
        );
        if gpu_on {
            painter.text(
                rect.right_top() + egui::vec2(0.0, 12.0),
                egui::Align2::RIGHT_TOP,
                format!("{gpu_ms:.2}"),
                egui::FontId::proportional(10.0),
                t::PIN_VEC4,
            );
        }
        if resp.clicked() {
            panel.selected_stage = Some(idx);
        }
    }
    let mut summary = format!("Σ CPU: {total:.2} мс");
    if gpu_on {
        summary.push_str(&format!("  · Σ GPU: {total_gpu:.2} мс"));
    }
    if rest_sum > 0.0 {
        summary.push_str(&format!(
            "  · прочие {} стадий: {rest_sum:.2} мс",
            rows.len() - shown_n
        ));
    }
    ui.label(summary);
    // Детализация выбранной стадии: пассы с GPU-мс (прошлый кадр).
    let Some(sel) = panel.selected_stage else {
        return;
    };
    let Some(stage) = topo.passes.get(sel).map(|p| p.name) else {
        return;
    };
    // Пассы — из отчёта последнего кадра: для выбранного старого кадра
    // детализация недоступна (отчёт с подписями живёт один кадр).
    let is_last = panel.last_report.as_ref().is_some_and(|r| {
        (r.profiler_stream_id, r.frame_index) == (sample.profiler_stream_id, sample.frame_index)
    });
    let detail = if is_last {
        panel.last_report.as_ref().and_then(|r| {
            r.stage(sel).map(|s| {
                (
                    s.sub_passes.clone(),
                    s.pass_gpu_ms.clone(),
                    s.skip,
                    s.cpu_ms,
                    s.gpu_ms,
                )
            })
        })
    } else {
        None
    };
    let Some((passes, pass_gpu, skip, cpu, gpu)) = detail else {
        if is_last {
            ui.weak(format!("выбрано: {stage}"));
        } else {
            ui.weak(format!(
                "выбрано: {stage} — пассы доступны только для последнего кадра"
            ));
        }
        return;
    };
    ui.group(|ui| {
        ui.label(egui::RichText::new(format!("{stage} — пассы")).strong());
        if let Some(reason) = skip {
            ui.weak(format!("стадия пропущена: {reason}"));
        }
        ui.weak(format!(
            "CPU {cpu:.2} мс{gpu_suffix}",
            gpu_suffix = if gpu_on {
                format!(" · GPU {gpu:.2} мс")
            } else {
                String::new()
            }
        ));
        egui::ScrollArea::vertical()
            .max_height(90.0)
            .show(ui, |ui| {
                for (i, name) in passes.iter().enumerate() {
                    let gpu_txt = pass_gpu
                        .get(i)
                        .map(|ms| format!(" — GPU {ms:.2} мс"))
                        .unwrap_or_default();
                    ui.weak(format!("{name}{gpu_txt}"));
                }
            });
    });
}

const FRAME_DETAIL_COLUMNS: [&str; 41] = [
    "encode_setup_ms",
    "encode_csm_ms",
    "encode_prepare_uniforms_ms",
    "upload_finish_ms",
    "stages_wall_ms",
    "range_setup_ms",
    "encoder_create_ms",
    "stage_loop_ms",
    "timer_finish_ms",
    "encoder_finish_ms",
    "report_merge_ms",
    "gpu_assign_ms",
    "encode_tail_ms",
    "frame_uniforms_ms",
    "scene_assets_ms",
    "scene_dynamic_ms",
    "scene_asset_mesh_sync_ms",
    "scene_asset_texture_sync_ms",
    "scene_asset_association_sync_ms",
    "scene_asset_mesh_updates",
    "scene_asset_texture_updates",
    "scene_asset_material_updates",
    "scene_asset_shader_updates",
    "scene_asset_pipeline_resolves",
    "scene_asset_records",
    "scene_asset_dirty_records",
    "scene_asset_descriptor_updates",
    "scene_asset_gpu_upload_bytes",
    "scene_asset_cache_hits",
    "scene_asset_cache_misses",
    "cull_data_ms",
    "gi_key_ms",
    "gi_build_ms",
    "gi_upload_ms",
    "instance_records_ms",
    "instance_pack_ms",
    "custom_params_ms",
    "custom_params_upload_bytes",
    "custom_params_upload_ranges",
    "custom_params_dirty_records",
    "graph_bucket_ms",
];

// Appended after the existing WebRay block to preserve older column positions.
const ENCODER_DETAIL_COLUMNS: [&str; 7] = [
    "encode_ranges",
    "encode_parallel",
    "scene_encoder_count",
    "encoder_finish_max_ms",
    "encoder_spawn_ms",
    "encoder_join_ms",
    "encoder_timer_tail_finish_ms",
];

/// CSV истории (чистая часть для тестов): заголовок + строка на сэмпл,
/// разделитель «;» (русский Excel), точка в десятичных дробях. После
/// агрегатов — CPU-мс стадий (`st_<имя>`) и затем GPU-мс (`st_<имя>_gpu`;
/// нули, если при захвате была выключена галка «GPU»), порядок — топология
/// конвейера: индекс стадии = индекс пасса; у сэмплов короче топологии — 0.
const RT_DETAIL_COLUMNS: [&str; 13] = [
    "rt_blas_count",
    "rt_blas_nodes",
    "rt_triangles",
    "rt_tlas_nodes",
    "rt_instances",
    "rt_arena_bytes",
    "rt_geometry_upload_bytes",
    "rt_refit_jobs",
    "rt_build_jobs",
    "rt_deform_gpu_ms",
    "rt_blas_build_gpu_ms",
    "rt_blas_refit_gpu_ms",
    "rt_tlas_build_gpu_ms",
];

const CLOTH_DETAIL_COLUMNS: [&str; 170] = [
    "cloth_broadphase_ms",
    "cloth_total_ms",
    "cloth_setup_ms",
    "cloth_solver_ms",
    "cloth_collider_ms",
    "cloth_encode_ms",
    "cloth_submit_ms",
    "cloth_hooks_ms",
    "cloth_contact_readback_ms",
    "cloth_reconstruction_ms",
    "cloth_damage_readback_ms",
    "cloth_topology_ms",
    "cloth_publish_ms",
    "cloth_worst_object_ms",
    "cloth_backlog_ms",
    "cloth_sequence",
    "cloth_objects",
    "cloth_completed_objects",
    "cloth_failed",
    "cloth_sim_vertices",
    "cloth_render_vertices",
    "cloth_fixed_steps",
    "cloth_substeps",
    "cloth_rebuilds",
    "cloth_topology_changes",
    "cloth_contact_growths",
    "cloth_contact_probes",
    "cloth_contact_overflow_bits",
    "cloth_damage_readbacks",
    "cloth_vt_capacity",
    "cloth_ee_capacity",
    "cloth_worst_object",
    "cloth_gpu_sequence",
    "cloth_gpu_pairs",
    "cloth_gpu_expected_pairs",
    "cloth_gpu_solver_ms",
    "cloth_gpu_reconstruction_ms",
    "cloth_sampled_vt_pairs",
    "cloth_sampled_ee_pairs",
    "cloth_gpu_detail_supported",
    "cloth_gpu_detail_object",
    "cloth_gpu_detail_pairs",
    "cloth_gpu_detail_expected",
    "cloth_gpu_detail_predict_finish_ms",
    "cloth_gpu_detail_broadphase_ms",
    "cloth_gpu_detail_elastic_ms",
    "cloth_gpu_detail_contact_ms",
    "cloth_gpu_detail_neural_ms",
    "cloth_gpu_detail_dat_ms",
    "cloth_gpu_detail_damage_ms",
    "cloth_gpu_detail_hooks_ms",
    "frame_dt_ms",
    "simulation_dt_ms",
    "render_present_interval_ms",
    "cloth_direct_dispatches",
    "cloth_indirect_dispatches",
    "cloth_direct_workgroups",
    "cloth_iterations",
    "cloth_hook_calls",
    "cloth_solver_submissions",
    "cloth_gpu_kernel_pairs",
    "cloth_gpu_kernel_expected",
    "cloth_kernel_NedoReduce_gpu_ms",
    "cloth_kernel_NedoReduce_dispatches",
    "cloth_kernel_NedoReduce_workgroups",
    "cloth_kernel_NedoEncode_gpu_ms",
    "cloth_kernel_NedoEncode_dispatches",
    "cloth_kernel_NedoEncode_workgroups",
    "cloth_kernel_NedoRestrict_gpu_ms",
    "cloth_kernel_NedoRestrict_dispatches",
    "cloth_kernel_NedoRestrict_workgroups",
    "cloth_kernel_NedoCoarse1_gpu_ms",
    "cloth_kernel_NedoCoarse1_dispatches",
    "cloth_kernel_NedoCoarse1_workgroups",
    "cloth_kernel_SuperClear_gpu_ms",
    "cloth_kernel_SuperClear_dispatches",
    "cloth_kernel_SuperClear_workgroups",
    "cloth_kernel_SuperRestrict_gpu_ms",
    "cloth_kernel_SuperRestrict_dispatches",
    "cloth_kernel_SuperRestrict_workgroups",
    "cloth_kernel_SuperHop1_gpu_ms",
    "cloth_kernel_SuperHop1_dispatches",
    "cloth_kernel_SuperHop1_workgroups",
    "cloth_kernel_SuperHop2_gpu_ms",
    "cloth_kernel_SuperHop2_dispatches",
    "cloth_kernel_SuperHop2_workgroups",
    "cloth_kernel_SuperProlong_gpu_ms",
    "cloth_kernel_SuperProlong_dispatches",
    "cloth_kernel_SuperProlong_workgroups",
    "cloth_kernel_NedoCoarse2_gpu_ms",
    "cloth_kernel_NedoCoarse2_dispatches",
    "cloth_kernel_NedoCoarse2_workgroups",
    "cloth_kernel_NedoProlong_gpu_ms",
    "cloth_kernel_NedoProlong_dispatches",
    "cloth_kernel_NedoProlong_workgroups",
    "cloth_kernel_NedoUpdate_gpu_ms",
    "cloth_kernel_NedoUpdate_dispatches",
    "cloth_kernel_NedoUpdate_workgroups",
    "cloth_kernel_NedoFinish_gpu_ms",
    "cloth_kernel_NedoFinish_dispatches",
    "cloth_kernel_NedoFinish_workgroups",
    "cloth_kernel_HashClear_gpu_ms",
    "cloth_kernel_HashClear_dispatches",
    "cloth_kernel_HashClear_workgroups",
    "cloth_kernel_HashInsert_gpu_ms",
    "cloth_kernel_HashInsert_dispatches",
    "cloth_kernel_HashInsert_workgroups",
    "cloth_kernel_HashQuery_gpu_ms",
    "cloth_kernel_HashQuery_dispatches",
    "cloth_kernel_HashQuery_workgroups",
    "cloth_kernel_HashClearEE_gpu_ms",
    "cloth_kernel_HashClearEE_dispatches",
    "cloth_kernel_HashClearEE_workgroups",
    "cloth_kernel_HashInsertEE_gpu_ms",
    "cloth_kernel_HashInsertEE_dispatches",
    "cloth_kernel_HashInsertEE_workgroups",
    "cloth_kernel_HashQueryEE_gpu_ms",
    "cloth_kernel_HashQueryEE_dispatches",
    "cloth_kernel_HashQueryEE_workgroups",
    "cloth_kernel_BuildIndirect_gpu_ms",
    "cloth_kernel_BuildIndirect_dispatches",
    "cloth_kernel_BuildIndirect_workgroups",
    "cloth_fixed_step_budget",
    "cloth_dropped_simulation_ms",
    "cloth_broadphase_reuse_objects",
    "cloth_broadphase_refresh_objects",
    "cloth_damage_readback_requests",
    "cloth_contact_readback_requests",
    "cloth_damage_pending_objects",
    "cloth_contact_pending_objects",
    "cloth_simulation_deferred_objects",
    "cloth_gpu_backpressure_frames",
    "cloth_max_sampled_motion",
    "cloth_damage_probe_requests",
    "cloth_damage_probes",
    "cloth_damage_probe_pending_objects",
    "cloth_damage_structural_events",
    "cloth_total_backlog_ms",
    "cloth_backlog_object",
    "cloth_batch_finalize_ms",
    "cloth_batch_encode_ms",
    "cloth_batch_submit_ms",
    "cloth_batch_map_ms",
    "cloth_batch_maps",
    "gpu_queue_pending_before_acquire",
    "gpu_queue_pending_after_acquire",
    "gpu_queue_oldest_pending_ms",
    "gpu_queue_completed_frame",
    "gpu_queue_completion_latency_ms",
    "gpu_queue_poll_ms",
    "gpu_queue_saturated",
    "acquire_attempts",
    "acquire_call_ms",
    "acquire_recovery_ms",
    "swapchain_present_mode",
    "cloth_peer_batch_dispatches",
    "cloth_peer_legacy_dispatches",
    "cloth_peer_refits",
    "cloth_peer_reused_substeps",
    "cloth_peer_query_dispatches",
    "cloth_gpu_peer_pairs",
    "cloth_gpu_peer_expected",
    "cloth_peer_PeerExpand_gpu_ms",
    "cloth_peer_PeerRefitVT_gpu_ms",
    "cloth_peer_PeerRefitEE_gpu_ms",
    "cloth_peer_PeerQueryCombined_gpu_ms",
    "cloth_peer_PeerQueryVT_gpu_ms",
    "cloth_peer_PeerQueryEE_gpu_ms",
    "cloth_spread_deferred_objects",
    "cloth_quiet_objects",
];

const VULKAN_ACQUIRE_COLUMNS: [&str; 3] = [
    "acquire_previous_submission_wait_ms",
    "acquire_next_image_ms",
    "acquire_win32_fence_wait_ms",
];

fn inspector_cpu_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    egui::CollapsingHeader::new("Инспектор объекта · CPU")
        .id_salt("object_inspector_cpu")
        .default_open(false)
        .show(ui, |ui| {
            ui.small("CPU всех проходов egui. Итого включает секции; время секций не пересекается.");
            let sample = panel.viewed_sample().and_then(|(s, _)| s.inspector);
            if ui.button("Снимок p95/p99").on_hover_text(
                "Текущее окно истории. В процентили входят только кадры, где секция измерялась."
            ).clicked() {
                panel.inspector_percentiles = panel.history.latest().map(|last| {
                    let stream = last.profiler_stream_id;
                    crate::inspector_cpu::Percentiles::calculate(
                        (stream, last.frame_index),
                        panel.history.iter().filter(move |s| s.profiler_stream_id == stream).filter_map(|s| s.inspector),
                    )
                });
            }
            crate::inspector_cpu::show(ui, sample, panel.inspector_percentiles.as_ref());
        });
}

const PLANAR_COLUMNS: [&str; 12] = [
    "planar_scheduled", "planar_resident", "planar_reused_clean", "planar_dirty_deferred",
    "planar_invalid_no_published", "planar_capture_budget", "planar_capture_bytes",
    "planar_publication_bytes", "planar_atlas_bytes", "planar_buffer_bytes",
    "planar_dummy_bytes", "planar_total_bytes",
];

fn append_planar_csv(out: &mut String, stats: Option<graphon_render::render_graph::PlanarFrameStats>) {
    use std::fmt::Write as _;
    if let Some(s) = stats {
        for value in [s.scheduled as u64, s.resident as u64, s.reused_clean as u64,
            s.dirty_deferred as u64, s.invalid_no_published as u64, s.budget as u64,
            s.capture_bytes, s.publication_bytes, s.atlas_bytes, s.buffer_bytes,
            s.dummy_bytes, s.total_bytes()] {
            let _ = write!(out, ";{value}");
        }
    } else {
        for _ in PLANAR_COLUMNS { out.push(';'); }
    }
}

pub fn csv_of(history: &ProfilerHistory) -> String {
    let topo = graphon_render::render_graph::topology();
    let mut out = String::from(
        "frame;dt_ms;update_ms;extract_ms;ui_ms;encode_ms;prep_ms;readback_wait_ms;present_ms;present_wait_ms;submit_ms;gpu_ms;acquire_ms;post_present_ms",
    );
    for name in FRAME_DETAIL_COLUMNS {
        out.push(';');
        out.push_str(name);
    }
    for pass in &topo.passes {
        out.push_str(";st_");
        out.push_str(pass.name);
    }
    for pass in &topo.passes {
        out.push_str(";st_");
        out.push_str(pass.name);
        out.push_str("_gpu");
    }
    for name in RT_DETAIL_COLUMNS.into_iter().chain(CLOTH_DETAIL_COLUMNS) {
        out.push(';');
        out.push_str(name);
    }
    webray_csv::header(&mut out);
    for column in ENCODER_DETAIL_COLUMNS {
        out.push(';');
        out.push_str(column);
    }
    for i in 0..graphon_render::stage::EncodeBreakdown::default()
        .encoder_range_finish_ms
        .len()
    {
        out.push_str(&format!(";encoder_range_{i}_finish_ms"));
    }
    for &column in VULKAN_ACQUIRE_COLUMNS.iter().chain(ui_layout::COLUMNS).chain(&PLANAR_COLUMNS).chain(crate::inspector_cpu::COLUMNS).chain(crate::component_cpu::COLUMNS) {
        out.push(';');
        out.push_str(column);
    }
    out.push('\n');
    for s in history.iter() {
        out.push_str(&format!(
            "{};{:.3};{:.3};{:.3};{:.3};{:.3};{:.3};{:.3};{:.3};{:.3};{:.3};{};{:.3};{:.3}",
            s.frame_index,
            s.dt_ms,
            s.update_ms,
            s.extract_ms,
            s.ui_ms,
            s.encode_ms,
            s.prep_ms,
            s.readback_wait_ms,
            s.present_ms,
            s.present_wait_ms,
            s.submit_ms,
            webray_csv::legacy_ms(s.gpu_source.as_ref().and_then(|g| g.measured_sum())),
            s.acquire_ms,
            s.post_present_ms
        ));
        let encode = s.encode_parts;
        let prep = s.prep_parts;
        for ms in [
            encode.setup_ms,
            encode.csm_ms,
            encode.prepare_uniforms_ms,
            encode.upload_finish_ms,
            encode.stages_wall_ms,
            encode.range_setup_ms,
            encode.encoder_create_ms,
            encode.stage_loop_ms,
            encode.timer_finish_ms,
            encode.encoder_finish_ms,
            encode.report_merge_ms,
            encode.gpu_assign_ms,
            encode.tail_ms,
            prep.frame_uniforms_ms,
            prep.scene_assets_ms,
            prep.scene_dynamic_ms,
            prep.scene_asset_mesh_sync_ms,
            prep.scene_asset_texture_sync_ms,
            prep.scene_asset_association_sync_ms,
            prep.scene_asset_mesh_updates as f32,
            prep.scene_asset_texture_updates as f32,
            prep.scene_asset_material_updates as f32,
            prep.scene_asset_shader_updates as f32,
            prep.scene_asset_pipeline_resolves as f32,
            prep.scene_asset_records as f32,
            prep.scene_asset_dirty_records as f32,
            prep.scene_asset_descriptor_updates as f32,
            prep.scene_asset_gpu_upload_bytes as f32,
            prep.scene_asset_cache_hits as f32,
            prep.scene_asset_cache_misses as f32,
            prep.cull_data_ms,
            prep.gi_key_ms,
            prep.gi_build_ms,
            prep.gi_upload_ms,
            prep.instance_records_ms,
            prep.instance_pack_ms,
            prep.custom_params_ms,
            prep.custom_params_upload_bytes as f32,
            prep.custom_params_upload_ranges as f32,
            prep.custom_params_dirty_records as f32,
            prep.graph_bucket_ms,
        ] {
            out.push_str(&format!(";{ms:.3}"));
        }
        for i in 0..topo.passes.len() {
            let ms = s.stage_ms.get(i).copied().unwrap_or(0.0);
            out.push_str(&format!(";{ms:.3}"));
        }
        for i in 0..topo.passes.len() {
            out.push(';');
            let ms = s
                .gpu_source
                .as_ref()
                .and_then(|g| g.stage_ms.get(i).copied().flatten());
            out.push_str(&webray_csv::legacy_ms(ms));
        }
        let rt = prep.ray_scene;
        out.push_str(&format!(
            ";{};{};{};{};{};{};{};{};{}",
            rt.blas_count,
            rt.blas_nodes,
            rt.triangles,
            rt.tlas_nodes,
            rt.instances,
            rt.arena_bytes,
            prep.rt_geometry_upload_bytes,
            prep.rt_refit_jobs,
            prep.rt_build_jobs
        ));
        for i in 0..4 {
            out.push(';');
            out.push_str(&webray_csv::legacy_ms(
                s.gpu_source.as_ref().and_then(|g| g.rt_prep[i]),
            ));
        }
        let p = s.cloth;
        for ms in [
            p.broadphase_ms,
            p.total_ms,
            p.setup_ms,
            p.solver_ms,
            p.collider_ms,
            p.encode_ms,
            p.submit_ms,
            p.hooks_ms,
            p.contact_readback_ms,
            p.reconstruction_ms,
            p.damage_readback_ms,
            p.topology_ms,
            p.publish_ms,
            p.worst_object_ms,
            p.backlog_ms,
        ] {
            out.push_str(&format!(";{ms:.3}"));
        }
        out.push_str(&format!(
            ";{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}",
            p.sequence,
            p.objects,
            p.completed_objects,
            u8::from(p.failed),
            p.sim_vertices,
            p.render_vertices,
            p.fixed_steps,
            p.substeps,
            p.rebuilds,
            p.topology_changes,
            p.contact_growths,
            p.contact_probes,
            p.contact_overflow_bits,
            p.damage_readbacks,
            p.vt_capacity,
            p.ee_capacity,
            p.worst_object,
            p.gpu_sequence,
            p.gpu_pairs,
            p.gpu_expected_pairs
        ));
        for value in [p.gpu_solver_ms, p.gpu_reconstruction_ms] {
            out.push(';');
            if let Some(ms) = value {
                out.push_str(&format!("{ms:.3}"));
            }
        }
        out.push_str(&format!(
            ";{};{};{};{};{};{}",
            p.sampled_vt_pairs,
            p.sampled_ee_pairs,
            u8::from(p.gpu_detail_supported),
            p.gpu_detail_object,
            p.gpu_detail_pairs,
            p.gpu_detail_expected
        ));
        for value in p.gpu_detail_ms {
            out.push(';');
            if let Some(ms) = value {
                out.push_str(&format!("{ms:.3}"));
            }
        }
        out.push_str(&format!(";{:.3};{:.3};", s.dt_ms, s.simulation_dt_ms));
        if let Some(ms) = s.render_present_interval_ms {
            out.push_str(&format!("{ms:.3}"));
        }
        out.push_str(&format!(
            ";{};{};{};{};{};{};{};{}",
            p.direct_dispatches,
            p.indirect_dispatches,
            p.direct_workgroups,
            p.iterations,
            p.hook_calls,
            p.solver_submissions,
            p.gpu_kernel_pairs,
            p.gpu_kernel_expected
        ));
        for i in 0..p.gpu_kernel_ms.len() {
            out.push(';');
            if let Some(ms) = p.gpu_kernel_ms[i] {
                out.push_str(&format!("{ms:.6}"));
            }
            out.push_str(&format!(
                ";{};{}",
                p.kernel_dispatches[i], p.kernel_workgroups[i]
            ));
        }
        out.push_str(&format!(
            ";{};{:.3}",
            p.fixed_step_budget, p.dropped_simulation_ms
        ));
        out.push_str(&format!(
            ";{};{};{};{};{};{};{};{}",
            p.broadphase_reuse_objects,
            p.broadphase_refresh_objects,
            p.damage_readback_requests,
            p.contact_readback_requests,
            p.damage_pending_objects,
            p.contact_pending_objects,
            p.simulation_deferred_objects,
            p.gpu_backpressure_frames
        ));
        out.push_str(&format!(";{:.6}", p.max_sampled_motion));
        out.push_str(&format!(
            ";{};{};{};{};{:.3};{}",
            p.damage_probe_requests,
            p.damage_probes,
            p.damage_probe_pending_objects,
            p.damage_structural_events,
            p.total_backlog_ms,
            p.backlog_object
        ));
        out.push_str(&format!(
            ";{:.3};{:.3};{:.3};{:.3};{}",
            p.batch_finalize_ms, p.batch_encode_ms, p.batch_submit_ms, p.batch_map_ms, p.batch_maps
        ));
        if let Some(q) = s.queue_observation {
            out.push_str(&format!(
                ";{};{};{:.3};{};",
                q.pending_before, q.pending_after, q.oldest_pending_ms, q.completed_frame
            ));
            if let Some(ms) = q.completion_latency_ms {
                out.push_str(&format!("{ms:.3}"));
            }
            out.push_str(&format!(";{:.3};{}", q.poll_ms, u32::from(q.saturated)));
        } else {
            out.push_str(";;;;;;;");
        }
        if let Some(profile) = s.acquire_profile {
            out.push_str(&format!(
                ";{};{:.3};{:.3};{:?}",
                profile.attempts,
                profile.call_ms,
                profile.recovery_ms(s.acquire_ms),
                profile.present_mode
            ));
        } else {
            out.push_str(";;;;");
        }
        out.push_str(&format!(
            ";{};{}",
            p.peer_batch_dispatches, p.peer_legacy_dispatches
        ));
        out.push_str(&format!(
            ";{};{};{}",
            p.peer_refits, p.peer_reused_substeps, p.peer_query_dispatches
        ));
        out.push_str(&format!(";{};{}", p.gpu_peer_pairs, p.gpu_peer_expected));
        for ms in p.gpu_peer_ms {
            out.push(';');
            if let Some(ms) = ms {
                out.push_str(&format!("{ms:.6}"));
            }
        }
        out.push_str(&format!(
            ";{};{}",
            p.spread_deferred_objects, p.quiet_objects
        ));
        webray_csv::row(&mut out, s);
        out.push_str(&format!(
            ";{};{};{};{:.3};{:.3};{:.3};{:.3}",
            encode.encode_ranges,
            u8::from(encode.encode_parallel),
            encode.scene_encoder_count,
            encode.encoder_finish_max_ms,
            encode.encoder_spawn_ms,
            encode.encoder_join_ms,
            encode.encoder_timer_tail_finish_ms,
        ));
        for ms in encode.encoder_range_finish_ms {
            out.push_str(&format!(";{ms:.3}"));
        }
        let acquire = s.acquire_profile.unwrap_or_default();
        for ms in [
            acquire.previous_submission_wait_ms,
            acquire.acquire_next_image_ms,
            acquire.win32_fence_wait_ms,
        ] {
            out.push(';');
            if let Some(ms) = ms {
                out.push_str(&format!("{ms:.6}"));
            }
        }
        ui_layout::csv(&mut out, s.layout);
        append_planar_csv(&mut out, s.planar);
        crate::inspector_cpu::csv(&mut out, s.inspector_build_id, s.inspector);
        crate::component_cpu::csv(&mut out, s.components);
        out.push('\n');
    }
    out
}

/// Экспорт истории в artifacts/profiler_history.csv (этап 4).
pub fn export_csv(history: &ProfilerHistory) -> Result<std::path::PathBuf, String> {
    let dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(dir).map_err(|e| format!("artifacts/: {e}"))?;
    let path = dir.join("profiler_history.csv");
    std::fs::write(&path, csv_of(history)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Оверлей «Стата» (этап 4): мини-график dt и средний frame-time в углу
/// вьюпорта. Рисуется первыми шейпами корневого слоя (как гизмо/значки) —
/// панели, нарисованные позже, накрывают его. Угол: правый край за вычетом
/// правой рельсы, низ — над широким нижним доком (ui_rects прошлого кадра).
pub fn overlay_ui(ctx: &egui::Context, session: &EditorSession) {
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let panel = &session.profiler_panel;
    let samples = panel.history.recent(120);
    let Some(latest) = samples.last() else {
        return;
    };
    // Низ оверлея: над самым нижним широким док-прямоугольником прошлого
    // кадра (браузер), иначе — низ экрана. Правый край: за вычетом рельсы.
    let wide_bottom = session
        .ui_rects
        .iter()
        .filter(|r| r.width() > screen.width() * 0.35)
        .filter(|r| r.bottom() > screen.center().y)
        .map(|r| r.top())
        .fold(screen.bottom(), f32::min);
    let w = 132.0;
    let h = 46.0;
    let right = screen.right() - 48.0; // правой рельсе
    let rect = egui::Rect::from_min_max(
        egui::pos2(right - w, wide_bottom - 8.0 - h),
        egui::pos2(right, wide_bottom - 8.0),
    );
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    painter.rect_filled(
        rect,
        4.0,
        egui::Color32::from_rgba_unmultiplied(0x14, 0x15, 0x18, 200),
    );
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, t::GHOST),
        egui::StrokeKind::Inside,
    );
    // Линия dt за последние сэмплы.
    let n = samples.len();
    if n >= 2 {
        let stats = stats_of(&samples.iter().map(|s| s.dt_ms).collect::<Vec<_>>());
        let max_ms = stats
            .map(|s| s.max.max(panel.budget_ms))
            .unwrap_or(panel.budget_ms);
        let inner = rect.shrink2(egui::vec2(6.0, 14.0));
        let points: Vec<egui::Pos2> = samples
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let x = inner.left() + inner.width() * i as f32 / (n - 1) as f32;
                let y = inner.bottom() - inner.height() * (s.dt_ms / max_ms).clamp(0.0, 1.0);
                egui::pos2(x, y)
            })
            .collect();
        painter.add(egui::Shape::line(points, egui::Stroke::new(1.0, t::ACCENT)));
        // Бюджет.
        if panel.budget_line {
            let y = inner.bottom() - inner.height() * (panel.budget_ms / max_ms).clamp(0.0, 1.0);
            painter.line_segment(
                [egui::pos2(inner.left(), y), egui::pos2(inner.right(), y)],
                egui::Stroke::new(1.0, t::STATUS_ERROR),
            );
        }
    }
    let stats = recent_dt_stats(&panel.history, panel.window);
    let head = stats.map_or_else(
        || format!("{:.1} мс", latest.dt_ms),
        |s| format!("{:.1} мс · ~{:.0} fps", s.avg, 1000.0 / s.avg.max(0.01)),
    );
    painter.text(
        rect.left_top() + egui::vec2(6.0, 3.0),
        egui::Align2::LEFT_TOP,
        head,
        egui::FontId::proportional(10.0),
        t::TEXT_STRONG,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_ids_join_submitted_ui_not_report_delivery_time() {
        let mut panel = PanelState::default();
        crate::inspector_cpu::begin_frame(true);
        {
            let _guard = crate::inspector_cpu::panel();
            crate::inspector_cpu::mark_object();
        }
        let active = crate::inspector_cpu::take_frame().unwrap();
        let old_id = panel.inspector_sources.record(Some(active));
        let hidden_id = panel.inspector_sources.record(None);
        let mut report = report_with_stages(20, &[]);
        report.editor_build_id = Some(old_id);
        panel.push_frame(&report, 10.0, 0.1);
        assert_eq!(panel.history.latest().unwrap().inspector, Some(active));
        report.frame_index += 1;
        report.editor_build_id = Some(hidden_id);
        panel.push_frame(&report, 10.0, 0.1);
        assert!(panel.history.latest().unwrap().inspector.is_none());
        panel.push_frame(&report, 10.0, 0.1);
        assert_eq!(panel.history.len(), 2);
    }

    fn report_with_stages(frame: u64, stage_ms: &[f32]) -> FrameReport {
        let mut report = FrameReport::new(frame, 1.0, stage_ms.len());
        report.set_frame_timing(2.0, 3.0, 0.5);
        for (i, ms) in stage_ms.iter().enumerate() {
            report.begin_stage(i);
            report.note_pass("p");
            report.end_stage(*ms);
        }
        report
    }

    /// Сэмпл из отчёта с GPU-таймингами: stage_gpu_ms параллельно CPU,
    /// gpu_ms — сумма по стадиям.
    #[test]
    fn sample_carries_gpu_ms() {
        let mut report = report_with_stages(5, &[1.0, 2.0, 4.0]);
        for (index, stage) in report.stages.iter_mut().enumerate() {
            stage.sub_pass_pairs[0] = Some(index as u32);
        }
        // У каждой стадии один пасс — три явные query-пары.
        report.assign_gpu_ms(&[0.5, 1.5, 2.5]);
        let sample = FrameSample::from_report(&report, 16.0, 1.0);
        assert!((sample.stage_gpu_ms[0] - 0.5).abs() < 1e-6);
        assert!((sample.stage_gpu_ms[2] - 2.5).abs() < 1e-6);
        assert!((sample.gpu_ms - 4.5).abs() < 1e-6, "сумма GPU по стадиям");
    }

    /// Кольцо: перезапись самого старого при переполнении, порядок
    /// итерации «старый → новый», смена ёмкости сохраняет новейших.
    #[test]
    fn history_ring_overwrite_and_resize() {
        let mut h = ProfilerHistory::new(4);
        h.set_capacity(4);
        for i in 0..6u64 {
            h.push(FrameSample::from_report(
                &report_with_stages(i, &[1.0]),
                16.0,
                1.0,
            ));
        }
        assert_eq!(h.len(), 4);
        let frames: Vec<u64> = h.iter().map(|s| s.frame_index).collect();
        assert_eq!(frames, vec![2, 3, 4, 5], "переполнение трёт самый старый");
        assert_eq!(h.latest().unwrap().frame_index, 5);
        // Сжатие ёмкости: остаются новейшие.
        h.set_capacity(2);
        let frames: Vec<u64> = h.iter().map(|s| s.frame_index).collect();
        assert_eq!(frames, vec![4, 5]);
        // Расширение: новые сэмплы пишутся дальше.
        h.set_capacity(4);
        h.push(FrameSample::from_report(
            &report_with_stages(6, &[1.0]),
            16.0,
            1.0,
        ));
        let frames: Vec<u64> = h.iter().map(|s| s.frame_index).collect();
        assert_eq!(frames, vec![4, 5, 6]);
    }

    /// Сэмпл из отчёта: тайминги кадра + стадии обрезаются до MAX_STAGES.
    #[test]
    fn sample_from_report_fields() {
        let mut report = report_with_stages(9, &[0.5, 1.5, 2.0]);
        report.prep_ms = 3.3;
        report.prep_parts.instance_pack_ms = 2.2;
        report.encode_parts.stages_wall_ms = 4.4;
        report.set_main_timing(0.7, 0.8);
        report.set_tail_timing(0.9, 1.1, 1.3, 1.5);
        let sample = FrameSample::from_report(&report, 16.7, 2.5);
        assert_eq!(sample.frame_index, 9);
        assert!((sample.dt_ms - 16.7).abs() < 1e-6);
        assert!((sample.update_ms - 0.7).abs() < 1e-6);
        assert!((sample.extract_ms - 0.8).abs() < 1e-6);
        assert!((sample.ui_ms - 2.5).abs() < 1e-6);
        assert!((sample.encode_ms - 2.0).abs() < 1e-6);
        assert!((sample.prep_ms - 3.3).abs() < 1e-6);
        assert!((sample.prep_parts.instance_pack_ms - 2.2).abs() < 1e-6);
        assert!((sample.encode_parts.stages_wall_ms - 4.4).abs() < 1e-6);
        assert!((sample.present_wait_ms - 3.0).abs() < 1e-6);
        assert!((sample.readback_wait_ms - 0.9).abs() < 1e-6);
        assert!((sample.present_ms - 1.1).abs() < 1e-6);
        assert!((sample.acquire_ms - 1.3).abs() < 1e-6);
        assert!((sample.post_present_ms - 1.5).abs() < 1e-6);
        assert!((sample.submit_ms - 0.5).abs() < 1e-6);
        assert_eq!(sample.stage_count, 3);
        assert!((sample.stage_ms[1] - 1.5).abs() < 1e-6);
        // Пустой отчёт (первый кадр) — сэмпл без паники, нулевые поля.
        let empty = FrameSample::from_report(&FrameReport::default(), 16.0, 1.0);
        assert_eq!(empty.stage_count, 0);
        assert_eq!(empty.encode_ms, 0.0);
    }

    /// Потолок стадий: конвейер длиннее MAX_STAGES не ломает сэмпл.
    #[test]
    fn sample_caps_stage_count() {
        let many = vec![1.0f32; MAX_STAGES + 10];
        let sample = FrameSample::from_report(&report_with_stages(1, &many), 16.0, 1.0);
        assert_eq!(sample.stage_count, MAX_STAGES);
    }

    /// Перцентили: avg/min/max/p95 на эталонной последовательности.
    #[test]
    fn percentile_stats() {
        // 1..=100: avg 50.5, min 1, max 100, p95 = 95 (nearest-rank:
        // round(0.95·99) = 94, sorted[94] = 95).
        let values: Vec<f32> = (1..=100).map(|v| v as f32).collect();
        let s = stats_of(&values).unwrap();
        assert!((s.avg - 50.5).abs() < 1e-3);
        assert_eq!(s.min, 1.0);
        assert_eq!(s.max, 100.0);
        assert_eq!(s.p95, 95.0);
        assert!(stats_of(&[]).is_none());
        // Одно значение — все статистики равны ему.
        let one = stats_of(&[7.5]).unwrap();
        assert_eq!(
            one,
            DtStats {
                avg: 7.5,
                min: 7.5,
                max: 7.5,
                p95: 7.5
            }
        );
    }

    /// Статистика по окну истории: берутся только новейшие сэмплы.
    #[test]
    fn recent_window_stats() {
        let mut h = ProfilerHistory::new(8);
        h.set_capacity(8);
        for i in 0..8u64 {
            let dt = 10.0 + i as f32;
            h.push(FrameSample::from_report(
                &report_with_stages(i, &[]),
                dt,
                1.0,
            ));
        }
        let s = recent_dt_stats(&h, 4).unwrap();
        assert!(
            (s.avg - 15.5).abs() < 1e-3,
            "окно dt 14..17: avg 15.5, got {}",
            s.avg
        );
        assert_eq!(s.max, 17.0);
    }

    /// Пауза захвата: сэмплы не пишутся, история не растёт.
    #[test]
    fn capture_pause_stops_pushing() {
        let mut state = PanelState::default();
        let report = report_with_stages(1, &[1.0]);
        state.push_frame(&report, 16.0, 1.0);
        assert_eq!(state.history.len(), 1);
        state.capture = false;
        state.push_frame(&report, 16.0, 1.0);
        assert_eq!(state.history.len(), 1, "пауза — история стоит");
    }

    /// Дедуп по frame_index: повторный пуш того же отчёта (GPU-bound темп,
    /// UI увидел ячейку до публикации следующего кадра) не плодит двойник.
    #[test]
    fn push_frame_dedupes_same_frame_index() {
        let mut state = PanelState::default();
        state.capture = true;
        let report = report_with_stages(7, &[1.0]);
        state.push_frame(&report, 42.0, 1.9);
        assert_eq!(state.history.len(), 1);
        state.push_frame(&report, 2.4, 1.9);
        assert_eq!(state.history.len(), 1, "тот же frame_index — без двойника");
        state.push_frame(&report_with_stages(8, &[1.0]), 42.0, 1.9);
        assert_eq!(state.history.len(), 2, "новый индекс — пушится");
    }

    /// Выбор кадра: viewed_sample отдаёт выбранный, пока он в кольце;
    /// тогл того же кадра снимает выбор; протухший индекс падает на
    /// последний кадр, prune снимает выбор окончательно.
    #[test]
    fn frame_selection_view_toggle_prune() {
        let mut state = PanelState::default();
        for i in 0..4u64 {
            state.push_frame(&report_with_stages(i, &[1.0]), 16.0, 1.0);
        }
        // Без выбора — последний кадр, флаг «выбран» сброшен.
        let (s, sel) = state.viewed_sample().unwrap();
        assert_eq!(s.frame_index, 3);
        assert!(!sel);
        // Тогл: выбранный отдаётся с флагом; повторный тогл снимает выбор.
        state.toggle_frame(1);
        let (s, sel) = state.viewed_sample().unwrap();
        assert_eq!(s.frame_index, 1);
        assert!(sel, "выбранный кадр помечен флагом");
        state.toggle_frame(1);
        assert!(state.selected_frame.is_none());
        // Протухший frame_index (выпал из кольца): fallback + prune.
        state.selected_frame = Some(999);
        let (s, sel) = state.viewed_sample().unwrap();
        assert_eq!(s.frame_index, 3, "протухший выбор — fallback на последний");
        assert!(!sel);
        state.prune_stale_selection();
        assert!(
            state.selected_frame.is_none(),
            "prune снимает протухший выбор"
        );
    }

    /// Заполнение истории фейковыми кадрами для страж-тестов: три стадии,
    /// растущий dt — графики имеют данные.
    fn feed_history(session: &mut crate::editor::EditorSession) {
        feed_history_n(session, 8);
    }

    /// То же, `n` кадров: 60+ кадров заполняют график столбиками на всю
    /// ширину (шаг упирается в потолок 8 px) — нужно клик-тестам.
    fn feed_history_n(session: &mut crate::editor::EditorSession, n: u64) {
        for i in 0..n {
            let report = report_with_stages(i, &[0.4 + i as f32 * 0.1, 1.1, 0.2]);
            session
                .profiler_panel
                .push_frame(&report, 14.0 + i as f32, 1.5);
        }
    }

    /// Страж вида (egui-layout-guard): панель «Профайлер» прикреплённой
    /// (правый док). Опорные подписи — снизу сгиба: график стадий и сводка.
    #[test]
    fn profiler_visible_headless_docked() {
        let mut session = crate::editor::test_session();
        session.profiler_open = true;
        session.profiler_docked = true;
        feed_history(&mut session);
        let ctx = egui::Context::default();
        let texts = run_panel(&ctx, &mut session, false);
        for needle in [
            "Структура кадра",
            "Время кадра (dt)",
            "Стадии (CPU, последний кадр)",
            "dt 21.00", // разбивка просматриваемого кадра
            "gpu_cull",
            "Σ CPU",
            "История",
            "Бюджет",
            "readback",
            "submit/present",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Страж вида: плавающее окно (первый прогон — sizing-пасс, смотрим
    /// второй). Опорные подписи — видимая часть: «Σ CPU» живёт ниже валика
    /// скролла окна (полную длину контролирует док-вариант, панель высокая).
    #[test]
    fn profiler_visible_headless_floating() {
        let mut session = crate::editor::test_session();
        session.profiler_open = true;
        session.profiler_docked = false;
        feed_history(&mut session);
        let ctx = egui::Context::default();
        run_panel(&ctx, &mut session, true); // прогрев sizing-пасса
        let texts = run_panel(&ctx, &mut session, true);
        for needle in [
            "Профайлер",
            "Структура кадра",
            "Время кадра (dt)",
            "Стадии (CPU, последний кадр)",
            "dt 21.00", // разбивка просматриваемого кадра
            "gpu_cull",
            "readback",
            "submit/present",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "окно: контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Страж вида ветки «выбранный кадр»: шапка стадий с номером кадра,
    /// разбивка и кнопка возврата к последнему кадру видимы в обоих
    /// вариантах (док + плавающее окно). Опорные подписи — хвост панели.
    #[test]
    fn profiler_frame_selection_visible_headless() {
        let mut session = crate::editor::test_session();
        session.profiler_open = true;
        feed_history(&mut session);
        session.profiler_panel.selected_frame = Some(3);
        let needles = ["Стадии (CPU, кадр 3)", "dt 17.00", "Последний кадр"];
        let ctx = egui::Context::default();
        session.profiler_docked = true;
        let texts = run_panel(&ctx, &mut session, false);
        for needle in needles {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: выбор кадра «{needle}» пропал из кадра: {texts:?}"
            );
        }
        session.profiler_docked = false;
        run_panel(&ctx, &mut session, true); // прогрев sizing-пасса
        let texts = run_panel(&ctx, &mut session, true);
        for needle in needles {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "окно: выбор кадра «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    #[test]
    fn inspector_cpu_preserves_floating_summary_and_is_reachable() {
        let mut session = crate::editor::test_session();
        session.profiler_open = true;
        session.profiler_docked = false;
        feed_history(&mut session);
        // Produce an actual nonempty inspector measurement in the viewed frame.
        crate::inspector_cpu::begin_frame(true);
        {
            let _guard = crate::inspector_cpu::panel();
            crate::inspector_cpu::mark_object();
            let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Transform);
        }
        let measured = crate::inspector_cpu::take_frame().unwrap();
        let panel = &mut session.profiler_panel;
        let mut report = report_with_stages(8, &[1.0, 1.1, 0.2]);
        report.editor_build_id = Some(panel.inspector_sources.record(Some(measured)));
        panel.push_frame(&report, 22.0, 1.5);
        let ctx = egui::Context::default();
        run_panel(&ctx, &mut session, true);
        let texts = run_panel(&ctx, &mut session, true);
        for needle in ["dt 22.00", "gpu_cull", "readback", "submit/present"] {
            assert!(texts.iter().any(|t| t.contains(needle)), "missing {needle}: {texts:?}");
        }

        // Probe the same chart body in a narrow, tall host, then expand the actual
        // new header using a pointer event. Both the old summary and the new
        // timing rows must remain present, within their actual clip bounds.
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut panel = session.profiler_panel;
        let mut run = |events| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO, egui::vec2(320.0, 1400.0)
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |root| {
                egui::CentralPanel::default().show(root, |ui| panel_body(ui, &mut panel));
            });
            out.textures_delta.clear();
            out.shapes.iter().filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(txt) => {
                    let rect = txt.visual_bounding_rect();
                    s.clip_rect.contains_rect(rect).then(|| (txt.galley.job.text.clone(), rect))
                }
                _ => None,
            }).collect::<Vec<_>>()
        };
        let rows = run(Vec::new());
        let center = rows.iter().find(|(t, _)| t.contains("Инспектор объекта · CPU"))
            .expect("inspector group reachable below stage details").1.center();
        run(vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::default() },
            egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::default() },
        ]);
        let rows = run(Vec::new());
        for needle in ["dt 22.00", "Инспектор целиком", "Transform", "Снимок p95/p99"] {
            assert!(rows.iter().any(|(t, _)| t.contains(needle)), "missing or clipped {needle}: {rows:?}");
        }
    }

    #[test]
    fn present_pacing_does_not_bridge_invalid_frames_or_streams() {
        let mut history = ProfilerHistory::new(16);
        assert!(present_pacing_stats(&history, 16).is_none());
        for (frame, stream, ms) in [
            (1, 0, Some(6.0)),
            (2, 0, Some(9.0)),
            (3, 0, Some(f32::NAN)),
            (4, 0, Some(7.0)),
            (6, 0, Some(12.0)),
            (7, 1, Some(9.0)),
            (8, 1, Some(11.0)),
            (9, 1, Some(11.5)),
        ] {
            let mut report = report_with_stages(frame, &[]);
            report.profiler_stream_id = stream;
            report.render_present_interval_ms = ms;
            history.push(FrameSample::from_report(&report, 16.0, 1.0));
        }

        let stats = present_pacing_stats(&history, 16).unwrap();
        assert_eq!(
            (stats.samples, stats.p50, stats.p95, stats.p99),
            (7, 9.0, 12.0, 12.0)
        );
        assert_eq!(
            stats.delta,
            Some(PresentDeltaStats {
                pairs: 3,
                latest: Some(0.5),
                p50: 2.0,
                p95: 3.0,
                max: 3.0,
            })
        );
        let short = present_pacing_stats(&history, 2).unwrap();
        assert_eq!(short.samples, 2);
        assert_eq!(short.delta.unwrap().p95, 0.5);
        assert!(present_pacing_stats(&history, 1).unwrap().delta.is_none());

        let mut report = report_with_stages(10, &[]);
        report.profiler_stream_id = 1;
        report.render_present_interval_ms = Some(0.0);
        history.push(FrameSample::from_report(&report, 16.0, 1.0));
        let stats = present_pacing_stats(&history, 16).unwrap();
        assert_eq!(stats.samples, 7);
        assert_eq!(stats.delta.unwrap().latest, None);
    }

    #[test]
    fn profiler_frame_pacing_stats_visible_headless() {
        for size in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
            for floating in [false, true] {
                let mut session = crate::editor::test_session();
                session.profiler_open = true;
                session.profiler_docked = !floating;
                for (i, ms) in [6.0, 9.0, 7.0, 8.0].into_iter().enumerate() {
                    let mut report = report_with_stages(i as u64 + 1, &[1.0]);
                    report.render_present_interval_ms = Some(ms);
                    session.profiler_panel.push_frame(&report, 16.0, 1.0);
                }
                let ctx = egui::Context::default();
                run_panel_at_size(&ctx, &mut session, floating, vec![], size);
                let mut full = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            if floating {
                                crate::editor::profiler_float_ui(ui, &mut session);
                            } else {
                                crate::editor::profiler_docked_ui(ui, &mut session);
                            }
                        });
                    },
                );
                full.textures_delta.clear();
                let visible: Vec<_> = full
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        let egui::epaint::Shape::Text(text) = &shape.shape else {
                            return None;
                        };
                        let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                        shape
                            .clip_rect
                            .contains_rect(rect)
                            .then_some(text.galley.job.text.as_str())
                    })
                    .collect();
                for label in ["Present p50", "p99", "Δ соседних", "p95 3.00"] {
                    assert!(
                        visible.iter().any(|text| text.contains(label)),
                        "float={floating} {size:?}: invisible {label}: {visible:?}"
                    );
                }
            }
        }
    }

    fn vulkan_report() -> FrameReport {
        let mut report = report_with_stages(7, &[1.0]);
        report.acquire_ms = 4.0;
        report.acquire_profile = Some(graphon_gfx::AcquireProfile {
            attempts: 2,
            call_ms: 3.75,
            present_mode: wgpu::PresentMode::Immediate,
            previous_submission_wait_ms: Some(0.0002),
            acquire_next_image_ms: Some(1.25),
            win32_fence_wait_ms: Some(2.375),
        });
        report
    }

    #[test]
    fn vulkan_acquire_visible_for_selected_frame_without_cloth_or_gpu_timestamps() {
        for size in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
            for float in [false, true] {
                let mut session = crate::editor::test_session();
                session.profiler_open = true;
                session.profiler_docked = !float;
                let panel = &mut session.profiler_panel;
                panel.push_frame(&vulkan_report(), 16.0, 1.0);
                panel.push_frame(&report_with_stages(8, &[0.5]), 16.0, 1.0);
                panel.selected_frame = Some(7);
                let ctx = egui::Context::default();
                run_panel_at_size(&ctx, &mut session, float, vec![], size);
                let texts = run_panel_at_size(&ctx, &mut session, float, vec![], size);
                for needle in [
                    "Vulkan Acquire 4.000 мс · Immediate · кадр 7",
                    "submission 0.0002 мс",
                    "vkAcquireNextImageKHR 1.2500 мс",
                    "Win32 fence 2.3750 мс",
                    "gpu_cull",
                ] {
                    assert!(
                        texts.iter().any(|(s, _)| s.contains(needle)),
                        "float={float} {size:?} missing {needle}: {texts:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn acquire_csv_preserves_cpu_details_and_missing_steps() {
        let mut h = ProfilerHistory::new(4);
        let mut report = vulkan_report();
        h.push(FrameSample::from_report(&report, 16.0, 1.0));
        report.queue_observation = Some(Default::default());
        report.acquire_profile.as_mut().unwrap().win32_fence_wait_ms = None;
        h.push(FrameSample::from_report(&report, 16.0, 1.0));
        report.acquire_profile = Some(graphon_gfx::AcquireProfile {
            attempts: 1,
            present_mode: wgpu::PresentMode::Fifo,
            ..Default::default()
        });
        h.push(FrameSample::from_report(&report, 16.0, 1.0));
        let csv = csv_of(&h);
        let mut lines = csv.lines();
        let header: Vec<_> = lines.next().unwrap().split(';').collect();
        let rows: Vec<Vec<_>> = lines.map(|line| line.split(';').collect()).collect();
        assert!(rows.iter().all(|row| row.len() == header.len()));
        let column = |name| header.iter().position(|&n| n == name).unwrap();
        let field = |row: usize, name| rows[row][column(name)];
        assert_eq!(field(0, "gpu_queue_pending_before_acquire"), "");
        assert_eq!(field(0, "acquire_ms"), "4.000");
        assert_eq!(field(0, "acquire_attempts"), "2");
        assert_eq!(field(0, "acquire_call_ms"), "3.750");
        assert_eq!(field(0, "acquire_recovery_ms"), "0.250");
        assert_eq!(field(0, "swapchain_present_mode"), "Immediate");
        assert_eq!(field(0, "acquire_previous_submission_wait_ms"), "0.000200");
        assert_eq!(field(0, "acquire_next_image_ms"), "1.250000");
        assert_eq!(field(0, "acquire_win32_fence_wait_ms"), "2.375000");
        assert_eq!(field(1, "gpu_queue_pending_before_acquire"), "0");
        assert_eq!(field(1, "acquire_next_image_ms"), "1.250000");
        assert_eq!(field(1, "acquire_win32_fence_wait_ms"), "");
        assert_eq!(field(2, "swapchain_present_mode"), "Fifo");
        for column in VULKAN_ACQUIRE_COLUMNS {
            assert_eq!(field(2, column), "");
        }
    }

    /// Экспорт CSV: заголовок + строка на сэмпл, разделитель «;», хвост —
    /// CPU-мс стадий (st_<имя>) и GPU-мс (st_<имя>_gpu) по топологии.
    #[test]
    fn cloth_profile_preserves_gpu_source_and_missing_values() {
        let mut report = report_with_stages(7, &[1.0]);
        report.cloth.sequence = 12;
        report.cloth.objects = 2;
        report.cloth.total_ms = 25.0;
        report.cloth.gpu_sequence = 10;
        report.cloth.gpu_solver_ms = Some(3.5);
        report.render_present_interval_ms = Some(322.0);
        report.cloth.gpu_kernel_ms[0] = Some(0.001234);
        report.cloth.kernel_dispatches[0] = 24;
        report.cloth.kernel_workgroups[0] = 48;
        let mut panel = PanelState::default();
        panel.push_frame_with_timestep(&report, 320.0, 100.0, 0.0);
        let sample = panel.history.latest().unwrap();
        assert_eq!(sample.cloth.gpu_sequence, 10);
        assert_eq!(sample.dt_ms, 320.0);
        assert_eq!(sample.simulation_dt_ms, 100.0);
        let csv = csv_of(&panel.history);
        let mut lines = csv.lines();
        let columns: Vec<_> = lines.next().unwrap().split(';').collect();
        let values: Vec<_> = lines.next().unwrap().split(';').collect();
        let get = |name| values[columns.iter().position(|column| *column == name).unwrap()];
        assert_eq!(get("cloth_total_ms"), "25.000");
        assert_eq!(get("cloth_gpu_sequence"), "10");
        assert_eq!(get("cloth_gpu_solver_ms"), "3.500");
        assert_eq!(get("cloth_gpu_reconstruction_ms"), "");
        assert_eq!(get("dt_ms"), "320.000");
        assert_eq!(get("frame_dt_ms"), "320.000");
        assert_eq!(get("simulation_dt_ms"), "100.000");
        assert_eq!(get("render_present_interval_ms"), "322.000");
        assert_eq!(get("cloth_kernel_NedoReduce_gpu_ms"), "0.001234");
        assert_eq!(get("cloth_kernel_NedoReduce_dispatches"), "24");
        assert_eq!(get("cloth_kernel_NedoReduce_workgroups"), "48");
        assert_eq!(get("cloth_kernel_NedoEncode_gpu_ms"), "");
    }

    #[test]
    fn planar_csv_preserves_metrics_and_missing_samples() {
        use graphon_render::render_graph::PlanarFrameStats;
        let mut row = String::new();
        append_planar_csv(&mut row, None);
        assert_eq!(row, ";".repeat(PLANAR_COLUMNS.len()));
        row.clear();
        append_planar_csv(&mut row, Some(PlanarFrameStats {
            scheduled: 1, resident: 3, reused_clean: 1, dirty_deferred: 1,
            invalid_no_published: 0, budget: 1, capture_bytes: 20,
            publication_bytes: 30, atlas_bytes: 40, buffer_bytes: 50, dummy_bytes: 4,
        }));
        assert_eq!(row, ";1;3;1;1;0;1;20;30;40;50;4;144");
    }

    #[test]
    fn csv_export_format() {
        let mut h = ProfilerHistory::new(4);
        h.set_capacity(4);
        let mut report = report_with_stages(7, &[1.0]);
        report.encode_parts.encode_ranges = 2;
        report.encode_parts.encode_parallel = true;
        report.encode_parts.scene_encoder_count = 3;
        report.encode_parts.encoder_finish_ms = 2.125;
        report.encode_parts.encoder_finish_max_ms = 1.250;
        report.encode_parts.encoder_range_finish_ms[..2].copy_from_slice(&[1.250, 0.750]);
        report.encode_parts.encoder_timer_tail_finish_ms = 0.125;
        h.push(FrameSample::from_report(&report, 16.5, 1.25));
        h.push(FrameSample::from_report(
            &report_with_stages(8, &[2.0]),
            17.0,
            1.5,
        ));
        let csv = csv_of(&h);
        let lines: Vec<&str> = csv.lines().collect();
        let header: Vec<&str> = lines[0].split(';').collect();
        assert_eq!(
            &header[..12],
            &[
                "frame",
                "dt_ms",
                "update_ms",
                "extract_ms",
                "ui_ms",
                "encode_ms",
                "prep_ms",
                "readback_wait_ms",
                "present_ms",
                "present_wait_ms",
                "submit_ms",
                "gpu_ms",
            ]
        );
        assert_eq!(&header[12..14], &["acquire_ms", "post_present_ms"]);
        let stages_start = 14 + FRAME_DETAIL_COLUMNS.len();
        assert_eq!(&header[14..stages_start], &FRAME_DETAIL_COLUMNS);
        // Хвост заголовка: блок st_<имя>, затем блок st_<имя>_gpu.
        let topo = graphon_render::render_graph::topology();
        assert_eq!(
            header.len(),
            stages_start
                + topo.passes.len() * 2
                + RT_DETAIL_COLUMNS.len()
                + CLOTH_DETAIL_COLUMNS.len()
                + webray_csv::COLUMNS.len()
                + ENCODER_DETAIL_COLUMNS.len()
                + graphon_render::stage::EncodeBreakdown::default()
                    .encoder_range_finish_ms
                    .len()
                + VULKAN_ACQUIRE_COLUMNS.len()
                + ui_layout::COLUMNS.len() + PLANAR_COLUMNS.len() + crate::inspector_cpu::COLUMNS.len() + crate::component_cpu::COLUMNS.len(),
            "колонки CPU и GPU на каждую стадию"
        );
        for (i, pass) in topo.passes.iter().enumerate() {
            assert_eq!(header[stages_start + i], format!("st_{}", pass.name));
            assert_eq!(
                header[stages_start + topo.passes.len() + i],
                format!("st_{}_gpu", pass.name)
            );
        }
        let rt_start = stages_start + topo.passes.len() * 2;
        let cloth_start = rt_start + RT_DETAIL_COLUMNS.len();
        assert_eq!(&header[rt_start..cloth_start], &RT_DETAIL_COLUMNS);
        assert_eq!(
            &header[cloth_start..cloth_start + CLOTH_DETAIL_COLUMNS.len()],
            &CLOTH_DETAIL_COLUMNS
        );
        assert_eq!(lines.len(), 3, "заголовок + два сэмпла");
        let first: Vec<&str> = lines[1].split(';').collect();
        assert_eq!(first.len(), header.len(), "строка уже заголовка");
        assert_eq!(first[0], "7");
        assert!((first[1].parse::<f32>().unwrap() - 16.5).abs() < 1e-3);
        // Стадия 0 сэмпла 7 — 1.0 мс CPU (report_with_stages пишет по индексам).
        assert!((first[stages_start].parse::<f32>().unwrap() - 1.0).abs() < 1e-3);
        assert!(
            (first[stages_start + 1].parse::<f32>().unwrap() - 0.0).abs() < 1e-3,
            "стадии вне stage_count — 0"
        );
        let encode_start = cloth_start + CLOTH_DETAIL_COLUMNS.len() + webray_csv::COLUMNS.len();
        assert_eq!(
            &header[encode_start..encode_start + ENCODER_DETAIL_COLUMNS.len()],
            &ENCODER_DETAIL_COLUMNS
        );
        let components_start = header.len() - crate::component_cpu::COLUMNS.len();
        let inspector_start = components_start - crate::inspector_cpu::COLUMNS.len();
        let planar_start = inspector_start - PLANAR_COLUMNS.len();
        let layout_start = planar_start - ui_layout::COLUMNS.len();
        let acquire_start = layout_start - VULKAN_ACQUIRE_COLUMNS.len();
        assert_eq!(header[acquire_start - 1], "encoder_range_7_finish_ms");
        assert_eq!(
            &header[acquire_start..layout_start],
            &VULKAN_ACQUIRE_COLUMNS
        );
        assert_eq!(&header[layout_start..planar_start], ui_layout::COLUMNS);
        assert_eq!(&header[planar_start..inspector_start], &PLANAR_COLUMNS);
        assert_eq!(&header[inspector_start..components_start], crate::inspector_cpu::COLUMNS);
        assert_eq!(&header[components_start..], crate::component_cpu::COLUMNS);
        assert!(first[layout_start..].iter().all(|cell| cell.is_empty()));
        let field = |name| first[header.iter().position(|&n| n == name).unwrap()];
        assert_eq!(field("encode_ranges"), "2");
        assert_eq!(field("encode_parallel"), "1");
        assert_eq!(field("scene_encoder_count"), "3");
        assert_eq!(field("encoder_finish_ms"), "2.125");
        assert_eq!(field("encoder_finish_max_ms"), "1.250");
        assert_eq!(field("encoder_timer_tail_finish_ms"), "0.125");
        assert_eq!(field("encoder_range_0_finish_ms"), "1.250");
        assert_eq!(field("encoder_range_1_finish_ms"), "0.750");
        assert_eq!(field("encoder_range_2_finish_ms"), "0.000");
        assert!(lines[2].starts_with("8;"));
        // Пустая история — только заголовок, без паники.
        let empty = csv_of(&ProfilerHistory::new(4));
        assert_eq!(empty.lines().count(), 1);
    }

    #[test]
    fn history_table_is_reachable_from_profiler_panel() {
        let mut session = crate::editor::test_session();
        session.profiler_open = true;
        session.profiler_docked = true;
        feed_history_n(&mut session, 16);
        let ctx = egui::Context::default();
        run_panel(&ctx, &mut session, false);
        let labels = run_panel(&ctx, &mut session, false);
        assert!(
            labels.iter().any(|label| label == "Таблица кадров"),
            "frame table entry missing in the actual profiler toolbar"
        );
    }
    /// E2E выбора кадра: клик по области графика «Структура кадра» выбирает
    /// кадр под курсором, повторный клик туда же снимает выбор (тогл).
    /// Хит-тест egui идёт по виджетам прошлого кадра — прогоняем прогрев.
    #[test]
    fn frame_selection_click_on_chart() {
        let mut session = crate::editor::test_session();
        session.profiler_open = true;
        session.profiler_docked = true;
        // 60+ кадров: столбики занимают всю ширину графика, клик в любую
        // точку области даёт кадр (иначе левая пустая часть — промах).
        feed_history_n(&mut session, 60);
        let ctx = egui::Context::default();
        run_panel(&ctx, &mut session, false);
        let probe = run_panel_places(&ctx, &mut session, false, vec![]);
        let target = probe
            .iter()
            .find(|(t, _)| t.contains("Структура кадра"))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("подпись графика не найдена: {probe:?}"));
        // Подпись стоит прямо над областью графика.
        let c = egui::pos2(target.center().x, target.bottom() + 30.0);
        let click = vec![
            egui::Event::PointerMoved(c),
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ];
        run_panel_places(&ctx, &mut session, false, click.clone());
        assert!(
            session.profiler_panel.selected_frame.is_some(),
            "клик по графику выбирает кадр"
        );
        run_panel_places(&ctx, &mut session, false, click);
        assert!(
            session.profiler_panel.selected_frame.is_none(),
            "повторный клик по выбранному снимает выбор"
        );
    }

    /// Прогон панели headless: docked — через док-диспетчер, float — через
    /// float-диспетчер. Возвращает тексты шейпов кадра.
    fn run_panel(
        ctx: &egui::Context,
        session: &mut crate::editor::EditorSession,
        float: bool,
    ) -> Vec<String> {
        run_panel_places(ctx, session, float, vec![])
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    /// Прогон панели с событиями ввода; возвращает (текст, rect) текстовых
    /// шейпов — rects нужны клик-тестам для позиции курсора.
    fn run_panel_places(
        ctx: &egui::Context,
        session: &mut crate::editor::EditorSession,
        float: bool,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        run_panel_at_size(ctx, session, float, events, egui::vec2(1600.0, 1000.0))
    }

    fn run_panel_at_size(
        ctx: &egui::Context,
        session: &mut crate::editor::EditorSession,
        float: bool,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> Vec<(String, egui::Rect)> {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |root| {
            egui::CentralPanel::default().show(root, |ui| {
                if float {
                    crate::editor::profiler_float_ui(ui, session);
                } else {
                    crate::editor::profiler_docked_ui(ui, session);
                }
            });
        });
        full.textures_delta.clear();
        full.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                // Прямоугольник текста — из pos (левый верхний угол) и
                // размера галлеи; galley.rect не в экранных координатах.
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }
}
