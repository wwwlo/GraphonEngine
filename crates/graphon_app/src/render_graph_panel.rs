//! Панель «Конвейер»: запись выполнения кадра и отдельный DAG возможных ресурсов.
//! Вкладка кадра использует визиты кодировщиков и GPU readback только того же
//! исходного кадра; расположение узлов не является временной шкалой устройства.
//!
//! Визуальный язык — композиторы на нодах (Natron/Nuke) + FrameGraph-диаграммы
//! Frostbite: **оранжевые пассы → цветные ресурсы**, стрелки read/write,
//! бэкдропы-кластеры по категориям, feedback-петли предыдущего кадра дугами
//! (TouchDesigner). Живой слой — [`graphon_render::render_graph::FrameReport`]:
//! что исполнилось, причины пропусков, CPU-мс, список GPU-пассов стадии.
//!
//! Раскладка считается один раз по статической топологии (кэш в
//! [`PanelState`]) — кадр не «дышит»; перерисовка только по кнопке или
//! смене показа внутренних буферов.

mod frame_capture;
mod frame_gpu;
mod frame_view;

use egui::{Color32, FontId, Pos2, Rect, Sense, Vec2};

use graphon_render::render_graph::{
    format_color, topology, EdgeKind, FrameReport, PassCategory, Topology,
};

use crate::editor::EditorSession;
use crate::world::World;

// --- Геометрия нод (координаты графа) ------------------------------------

const PASS_SIZE: Vec2 = Vec2::new(158.0, 34.0);
const RES_SIZE: Vec2 = Vec2::new(128.0, 20.0);
const GAP_X: f32 = 168.0;
const GAP_Y: f32 = 12.0;
const BACKDROP_PAD: f32 = 12.0;

/// Ссылка на ноду графа (индексы параллельны топологии).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NodeRef {
    Pass(usize),
    Res(usize),
}

/// Результат раскладки: позиции нод и бэкдропы категорий.
#[derive(Clone)]
pub struct Layout {
    /// Левый верхний угол ноды пасса (индекс = стадия конвейера).
    pub pass_pos: Vec<Pos2>,
    /// Левый верхний угол ресурса; `None` — скрытый внутренний буфер.
    pub res_pos: Vec<Option<Pos2>>,
    /// Полупрозрачные подложки категорий (Natron-style бэкдропы).
    pub backdrops: Vec<(PassCategory, Rect)>,
    /// Габарит всего графа.
    pub content: Rect,
}

/// Среднее позиций соседей (по `row`), без соседей — собственная строка.
fn avg_row(neighbors: &[usize], row: &[usize], own: usize) -> f32 {
    if neighbors.is_empty() {
        return row[own] as f32;
    }
    neighbors.iter().map(|&n| row[n] as f32).sum::<f32>() / neighbors.len() as f32
}

/// Слои — длиннейший путь по рёбрам SameFrame, порядок в слое — barycenter
/// предшественников/преемников (3 двусторонних прохода). Раскладка
/// детерминирована: тесты фиксируют слои ключевых стадий и стабильность.
pub fn compute_layout(topo: &Topology, show_internal: bool) -> Layout {
    let n = topo.passes.len();
    let deps = topo.same_frame_deps();

    let mut layer = vec![0usize; n];
    for _ in 0..n {
        let mut changed = false;
        for (from, to) in &deps {
            if layer[*to] < layer[*from] + 1 {
                layer[*to] = layer[*from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let max_layer = layer.iter().copied().max().unwrap_or(0);

    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (from, to) in &deps {
        preds[*to].push(*from);
        succs[*from].push(*to);
    }

    let mut columns: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for p in 0..n {
        columns[layer[p]].push(p);
    }
    let mut row = vec![0usize; n];
    for col in &columns {
        for (i, &p) in col.iter().enumerate() {
            row[p] = i;
        }
    }
    for _ in 0..3 {
        for l in 0..=max_layer {
            columns[l].sort_by(|a, b| {
                avg_row(&preds[*a], &row, *a).total_cmp(&avg_row(&preds[*b], &row, *b))
            });
            for (i, &p) in columns[l].iter().enumerate() {
                row[p] = i;
            }
        }
        for l in (0..=max_layer).rev() {
            columns[l].sort_by(|a, b| {
                avg_row(&succs[*a], &row, *a).total_cmp(&avg_row(&succs[*b], &row, *b))
            });
            for (i, &p) in columns[l].iter().enumerate() {
                row[p] = i;
            }
        }
    }

    let col_w = PASS_SIZE.x + GAP_X;
    let row_h = PASS_SIZE.y + GAP_Y;
    let tallest = columns
        .iter()
        .map(|c| c.len() as f32 * row_h - GAP_Y)
        .fold(0.0f32, f32::max);
    let mut pass_pos = vec![Pos2::ZERO; n];
    for (l, col) in columns.iter().enumerate() {
        let col_h = col.len() as f32 * row_h - GAP_Y;
        let y0 = (tallest - col_h) * 0.5;
        for (i, &p) in col.iter().enumerate() {
            pass_pos[p] = Pos2::new(l as f32 * col_w, y0 + i as f32 * row_h);
        }
    }

    // Ресурсы — в колонке справа от последнего писателя; вертикаль — среднее
    // позиций связанных пассов; столкновения расталкиваются.
    let mut res_pos: Vec<Option<Pos2>> = vec![None; topo.resources.len()];
    let mut per_column: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
    for (ri, _res) in topo.resources.iter().enumerate() {
        if topo.resources[ri].internal && !show_internal {
            continue;
        }
        let links: Vec<usize> = topo
            .writes
            .iter()
            .filter(|(_, r)| *r == ri)
            .map(|(p, _)| *p)
            .chain(
                topo.reads
                    .iter()
                    .filter(|(_, r, _)| *r == ri)
                    .map(|(p, _, _)| *p),
            )
            .collect();
        if links.is_empty() {
            continue;
        }
        let writer_layer = links
            .iter()
            .copied()
            .filter(|p| topo.writes.iter().any(|(wp, wr)| *wp == *p && *wr == ri))
            .map(|p| layer[p])
            .max()
            .unwrap_or(0);
        // Полоса ресурса: правее пассов своего слоя, до колонки следующего
        // слоя (pitch = пасс + пилюля + поля — пилюля не задевает ноды).
        let x = writer_layer as f32 * col_w + PASS_SIZE.x + 16.0;
        let y: f32 = links
            .iter()
            .map(|&p| pass_pos[p].y + PASS_SIZE.y * 0.5)
            .sum::<f32>()
            / links.len() as f32
            - RES_SIZE.y * 0.5;
        res_pos[ri] = Some(Pos2::new(x, y.max(0.0)));
        per_column.entry(x.to_bits()).or_default().push(ri);
    }
    // Расталкивание ресурсов в одной колонке.
    for (_, mut column) in per_column {
        // Без unwrap: пропущенные позиции (не бывает — колонка собирается
        // из уже расставленных ресурсов) уходят в «нижнюю» часть сортировки.
        column.sort_by(|a, b| {
            let ya = res_pos[*a].map_or(f32::NEG_INFINITY, |p| p.y);
            let yb = res_pos[*b].map_or(f32::NEG_INFINITY, |p| p.y);
            ya.total_cmp(&yb)
        });
        let Some(first) = res_pos[column[0]] else {
            continue;
        };
        let x = first.x;
        let mut prev = -f32::INFINITY;
        for &ri in &column {
            let Some(p) = res_pos[ri] else {
                continue;
            };
            let y = p.y.max(prev + RES_SIZE.y + 6.0);
            res_pos[ri] = Some(Pos2::new(x, y));
            prev = y;
        }
    }

    // Бэкдропы по категориям пассов.
    let mut backdrops: Vec<(PassCategory, Rect)> = Vec::new();
    for category in [
        PassCategory::Geometry,
        PassCategory::Occlusion,
        PassCategory::Shadows,
        PassCategory::Lighting,
        PassCategory::Indirect,
        PassCategory::Reflection,
        PassCategory::Transparent,
        PassCategory::Atmosphere,
        PassCategory::Post,
        PassCategory::Debug,
        PassCategory::Editor,
        PassCategory::Output,
    ] {
        let rects = topo
            .passes
            .iter()
            .enumerate()
            .filter(|(_, p)| p.category == category)
            .map(|(i, _)| Rect::from_min_size(pass_pos[i], PASS_SIZE))
            .collect::<Vec<_>>();
        if rects.is_empty() {
            continue;
        }
        let mut bbox = rects[0];
        for r in &rects {
            bbox = bbox.union(*r);
        }
        backdrops.push((category, bbox.expand(BACKDROP_PAD)));
    }

    let mut content = Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0));
    for p in &pass_pos {
        content = content.union(Rect::from_min_size(*p, PASS_SIZE));
    }
    for p in res_pos.iter().flatten() {
        content = content.union(Rect::from_min_size(*p, RES_SIZE));
    }
    for (_, r) in &backdrops {
        content = content.union(*r);
    }

    Layout {
        pass_pos,
        res_pos,
        backdrops,
        content,
    }
}

/// Вьюпорт канваса: смещение и зум (screen = viewport.min + offset + graph·scale).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub offset: Vec2,
    pub scale: f32,
}

impl Default for View {
    fn default() -> Self {
        View {
            offset: Vec2::new(24.0, 24.0),
            scale: 0.9,
        }
    }
}

impl View {
    pub fn graph_to_screen(&self, p: Pos2, viewport: Rect) -> Pos2 {
        viewport.min + self.offset + p.to_vec2() * self.scale
    }

    pub fn screen_to_graph(&self, p: Pos2, viewport: Rect) -> Pos2 {
        let v = (p - viewport.min - self.offset) / self.scale;
        Pos2::new(v.x, v.y)
    }

    /// Зум колесом к точке курсора (доли экрана за тик).
    pub fn zoom_at(&mut self, pointer: Pos2, viewport: Rect, scroll: f32) {
        let factor = (scroll * 0.0015).exp();
        let new_scale = (self.scale * factor).clamp(0.25, 2.5);
        let before = self.screen_to_graph(pointer, viewport);
        self.scale = new_scale;
        let after = self.screen_to_graph(pointer, viewport);
        self.offset += (after - before) * self.scale;
    }

    /// Вписать граф в область (кнопка «сброс вида» и первый показ).
    /// Конвейер шире окна даже при минимальном зуме, поэтому масштаб
    /// ограничен снизу читаемым: по X привязка к левому краю (дальше —
    /// панорама), по Y — центрирование.
    pub fn fit(&mut self, content: Rect, viewport: Rect) {
        if content.width() <= 0.0 || content.height() <= 0.0 {
            return;
        }
        let fit_scale = ((viewport.width() - 16.0) / content.width())
            .min((viewport.height() - 16.0) / content.height());
        self.scale = fit_scale.clamp(0.5, 0.9);
        // X: если граф влезает — центр, иначе левый край с отступом.
        let drawn_w = content.width() * self.scale;
        let x = if drawn_w <= viewport.width() - 16.0 {
            (viewport.width() - drawn_w) * 0.5
        } else {
            8.0
        };
        let y = (viewport.height() - content.height() * self.scale) * 0.5;
        self.offset = Vec2::new(x, y) - content.min.to_vec2() * self.scale;
    }
}

/// Состояние панели «Конвейер» (в `EditorSession`).
#[derive(Default, Clone)]
pub struct PanelState {
    resource_view: bool,
    was_open: bool,
    history: frame_capture::CaptureHistory,
    actual: frame_view::FrameView,
    /// Кэш раскладки; `None` — пересобрать при следующем кадре.
    pub layout: Option<Layout>,
    // Stored in graph space; pan/zoom, profiler updates and selection do not reroute.
    routed_edges: Option<(egui_snarl::ui::WireStyle, Vec<RenderWire>)>,
    pub view: View,
    pub selected: Option<NodeRef>,
    pub hover: Option<NodeRef>,
    /// Показ внутренних буферов (ping-pong, цепочки фильтров).
    pub show_internal: bool,
    /// Вписывание в область уже сделано (первый кадр панели).
    pub fitted: bool,
    pub preview: crate::rt_preview::LivePreviewTexture,
}

impl PanelState {
    pub fn open_resource(&mut self, resource: usize) {
        self.resource_view = true;
        self.selected = Some(NodeRef::Res(resource));
    }

    pub fn ensure_layout(&mut self) {
        if self.layout.is_none() {
            self.layout = Some(compute_layout(topology(), self.show_internal));
            self.routed_edges = None;
        }
    }

    /// Пересобрать раскладку (кнопка / смена показа внутренних).
    pub fn rebuild_layout(&mut self) {
        self.layout = Some(compute_layout(topology(), self.show_internal));
        self.routed_edges = None;
    }
}

// --- Цвета ---------------------------------------------------------------

fn category_color(c: PassCategory) -> Color32 {
    match c {
        PassCategory::Geometry => Color32::from_rgb(0x64, 0xa0, 0xd8),
        PassCategory::Occlusion => Color32::from_rgb(0x60, 0xb0, 0xa0),
        PassCategory::Shadows => Color32::from_rgb(0xc8, 0xa0, 0x40),
        PassCategory::Lighting => Color32::from_rgb(0xe0, 0xb0, 0x50),
        PassCategory::Indirect => Color32::from_rgb(0xb0, 0x70, 0xd0),
        PassCategory::Reflection => Color32::from_rgb(0x50, 0xc0, 0xd8),
        PassCategory::Transparent => Color32::from_rgb(0x80, 0xc0, 0x80),
        PassCategory::Atmosphere => Color32::from_rgb(0x90, 0x98, 0xb8),
        PassCategory::Post => Color32::from_rgb(0xd8, 0x78, 0x60),
        PassCategory::Debug => Color32::from_rgb(0x80, 0x88, 0x90),
        PassCategory::Editor => Color32::from_rgb(0x70, 0x88, 0x70),
        PassCategory::Output => Color32::from_rgb(0xd0, 0x58, 0x58),
    }
}

fn pass_fill(ran: bool) -> Color32 {
    if ran {
        Color32::from_rgb(0x2e, 0x30, 0x36)
    } else {
        Color32::from_rgb(0x22, 0x23, 0x26)
    }
}

// --- Показ ---------------------------------------------------------------

/// Плавающее окно «Конвейер» (этап RG-b/c). Вызывается из блока плавающих
/// окон `run_ui` — как `shader_graph_panel::show`.
pub fn show(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
    frame_report: Option<&FrameReport>,
    rt_preview: &crate::rt_preview::RtPreview,
) {
    if !session.render_graph_open {
        if std::mem::take(&mut session.render_graph_panel.was_open) {
            rt_preview.select(None, world.scene_serial);
            session.render_graph_panel.history = Default::default();
        }
        return;
    }
    session.render_graph_panel.was_open = true;
    let history = &mut session.render_graph_panel.history;
    history.reset(world.scene_serial);
    if let Some(report) = frame_report {
        history.observe(report, session.profiler_panel.gpu_timing);
    }

    let mut open = session.render_graph_open;
    const RG_TITLE: &str = "Конвейер (Ctrl+R)";
    let saved = session.float_rect_of(RG_TITLE).and_then(|[x, y, w, h]| {
        (w > 1.0 && h > 1.0).then_some((egui::pos2(x, y), egui::vec2(w, h)))
    });
    let mut win = egui::Window::new(RG_TITLE)
        .id(egui::Id::new("render_graph_window"))
        .open(&mut open);
    if let Some((pos, size)) = saved {
        win = win.default_pos(pos).default_size(size);
    } else {
        win = win.default_size([1060.0, 680.0]);
    }
    let resp = win.show(ctx, |ui| {
        panel_ui(ui, world, session, rt_preview);
    });
    if let Some(rect) = resp.map(|r| r.response.rect) {
        session.capture_float_rect(RG_TITLE, rect);
    }
    session.render_graph_open = open;
    if !open {
        session.render_graph_panel.was_open = false;
        rt_preview.select(None, world.scene_serial);
        session.render_graph_panel.history = Default::default();
    }
}

/// Тело окна: тулбар + канвас + карточка деталей. Отдельная функция —
/// чтобы тесты могли гонять модель без окна.
fn panel_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    rt_preview: &crate::rt_preview::RtPreview,
) {
    let wire_style = session.wire_routing.snarl_style();
    let (typed, arrows) = (session.wire_typed, session.wire_arrows);
    let panel = &mut session.render_graph_panel;
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut panel.resource_view, false, "Исполнение кадра");
        ui.selectable_value(&mut panel.resource_view, true, "Схема ресурсов");
    });
    if !panel.resource_view {
        rt_preview.select(None, world.scene_serial);
        panel.actual.ui(ui, &panel.history, world, &mut session.runtime_settings.overrides, &mut session.profiler_panel.gpu_timing);
        return;
    }
    let topo = topology();
    panel.ensure_layout();
    ui.weak("Возможные связи ресурсов, не трасса исполнения.");
    // ── Тулбар ──
    ui.horizontal_wrapped(|ui| {
        if ui.button("Сброс вида").clicked() {
            if let Some(layout) = &panel.layout {
                let viewport = ui.available_rect_before_wrap();
                // Первая раскладка после сброса впишется в новую область.
                panel.view.fit(layout.content, viewport);
            }
        }
        if ui
            .checkbox(&mut panel.show_internal, "внутренние буферы")
            .changed()
        {
            panel.rebuild_layout();
        }
        ui.separator();
        if let Some(report) = panel.history.current() {
            ui.label(format!(
                "кадр {} · {:.1} мс CPU",
                report.frame_index,
                report.stages.iter().map(|s| s.cpu_ms).sum::<f32>()
            ))
            .on_hover_ui(|ui| {
                ui.label("На схеме показаны возможные связи ресурсов, а не порядок запуска.");
                let sequence = report
                    .post_effect_order
                    .effects()
                    .iter()
                    .map(|effect| effect.key())
                    .collect::<Vec<_>>()
                    .join(" → ");
                ui.label(format!(
                    "Порядок HDR этого кадра: {sequence}. Отключённые эффекты пропускаются."
                ));
            });
        } else {
            ui.weak("отчёт ещё не приходил")
                .on_hover_text("Схема ресурсов. Порядок HDR задаётся в разделе «Пост-обработка».");
        }
        ui.separator();
        // Легенда форматов (сокеты-цвета, как в нодовых композиторах).
        for fmt in ["RGBA16F", "RGBA8", "D32F", "RG16F", "R8", "sRGB8"] {
            let c = format_color(fmt);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(
                rect,
                2.0,
                Color32::from_rgb(
                    (c[0] * 255.0) as u8,
                    (c[1] * 255.0) as u8,
                    (c[2] * 255.0) as u8,
                ),
            );
            ui.label(fmt);
        }
    });
    ui.separator();

    // ── Канвас ──
    let canvas_height = (ui.available_height() * 0.74).max(220.0);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), canvas_height),
        Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);

    // Раскладка строится выше по функции (ensure_layout) — если всё же
    // нет (пустой граф, катастрофа прошлого кадра), короткий выход вместо
    // паники: окно как поле да в горизонт.
    let Some(layout) = panel.layout.clone() else {
        ui.colored_label(crate::theme::GHOST, "Нет раскладки");
        return;
    };
    let report = panel.history.current().cloned();
    if !panel.fitted {
        panel.view.fit(layout.content, rect);
        panel.fitted = true;
    }

    // Пан/зум.
    if resp.dragged() {
        panel.view.offset += resp.drag_delta();
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            if let Some(pointer) = ui.input(|i| i.pointer.latest_pos()) {
                panel.view.zoom_at(pointer, rect, scroll);
            }
        }
    }

    // Хит-тест и выбор.
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let hovered = pointer
        .filter(|_| resp.hovered())
        .and_then(|p| hit_test(&layout, topo, p, rect, &panel.view));
    if resp.clicked() {
        panel.selected = hovered;
    }
    panel.hover = hovered;

    // Подсветка цепочки вокруг наведённой/выбранной ноды.
    let focus = panel.selected.or(panel.hover);
    let highlight = focus.map(|f| connected_set(topo, f)).unwrap_or_default();

    // Фон канваса.
    painter.rect_filled(rect, 0.0, Color32::from_rgb(0x17, 0x18, 0x1b));

    // ── Бэкдропы категорий ──
    for (category, bbox) in &layout.backdrops {
        let min = panel.view.graph_to_screen(bbox.min, rect);
        let max = panel.view.graph_to_screen(bbox.max, rect);
        let mut fill = category_color(*category);
        fill = Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 14);
        painter.rect_filled(Rect::from_min_max(min, max), 8.0, fill);
        painter.text(
            min + Vec2::new(6.0, 10.0),
            egui::Align2::LEFT_TOP,
            category.name_ru(),
            FontId::proportional(10.0),
            Color32::from_rgb(0x8a, 0x8f, 0x98),
        );
    }

    // ── Рёбра (через ресурсы) ──
    let dim = |on: bool, c: Color32| {
        if highlight.is_empty() || on {
            c
        } else {
            Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 40)
        }
    };
    if panel
        .routed_edges
        .as_ref()
        .is_none_or(|(style, _)| *style != wire_style)
    {
        panel.routed_edges = Some((wire_style, build_render_routes(topo, &layout, wire_style)));
    }
    if let Some((_, edges)) = &panel.routed_edges {
        for edge in edges {
            let on = highlight.contains(&NodeRef::Pass(edge.pass))
                || highlight.contains(&NodeRef::Res(edge.resource));
            let (width, color) =
                render_wire_appearance(topo.resources[edge.resource].format, typed, edge.feedback);
            let pts: Vec<_> = edge
                .points
                .iter()
                .map(|&p| panel.view.graph_to_screen(p, rect))
                .collect();
            paint_render_wire(
                &painter,
                pts,
                egui::Stroke::new(width, dim(on, color)),
                edge.feedback,
                arrows,
                panel.view.scale,
            );
        }
    }

    for (i, pass) in topo.passes.iter().enumerate() {
        let min = panel.view.graph_to_screen(layout.pass_pos[i], rect);
        let r = Rect::from_min_size(min, PASS_SIZE * panel.view.scale);
        let stage = report.as_deref().and_then(|rep| stage_by_name(rep, pass.name));
        let ran = stage.map(|s| s.ran).unwrap_or(true);
        let on = highlight.contains(&NodeRef::Pass(i));
        let selected = panel.selected == Some(NodeRef::Pass(i));
        let accent = category_color(pass.category);
        let fill = if ran {
            pass_fill(true)
        } else {
            pass_fill(false)
        };
        painter.rect_filled(
            r,
            5.0,
            if highlight.is_empty() || on {
                fill
            } else {
                fill.gamma_multiply(0.45)
            },
        );
        // Левая полоска категории.
        let bar = Rect::from_min_size(r.min, Vec2::new(3.5, r.height()));
        painter.rect_filled(bar, 2.0, accent);
        let stroke = if selected {
            egui::Stroke::new(2.0, crate::theme::HIGHLIGHT)
        } else if on {
            egui::Stroke::new(1.5, crate::theme::ICON_GROUP)
        } else {
            egui::Stroke::new(1.0, crate::theme::SNARL_NODE_STROKE)
        };
        painter.rect_stroke(r, 5.0, stroke, egui::StrokeKind::Inside);

        let text_scale = panel.view.scale.clamp(0.8, 1.0);
        let title_font = FontId::proportional(11.5 * text_scale);
        let small_font = FontId::proportional(9.5 * text_scale);
        painter.text(
            r.min + Vec2::new(8.0, r.height() * 0.38),
            egui::Align2::LEFT_CENTER,
            fit_text(&painter, pass.title, title_font.clone(), r.width() - 14.0),
            title_font,
            if ran {
                Color32::from_rgb(0xd8, 0xda, 0xe0)
            } else {
                crate::theme::GHOST
            },
        );
        let subtitle = match stage {
            Some(s) if s.ran => format!("CPU {:.2} мс · пассов {}", s.cpu_ms, s.sub_passes.len()),
            Some(s) => s.skip.unwrap_or("пропущено").to_string(),
            None => "—".to_string(),
        };
        if panel.view.scale >= 0.55 {
            painter.text(
                r.min + Vec2::new(8.0, r.height() * 0.78),
                egui::Align2::LEFT_CENTER,
                fit_text(&painter, &subtitle, small_font.clone(), r.width() - 14.0),
                small_font,
                if ran {
                    Color32::from_rgb(0x8a, 0x8f, 0x98)
                } else {
                    Color32::from_rgb(0xb0, 0x6a, 0x40)
                },
            );
        }
        // Тултип — полное имя стадии + причина/список пассов
        // (невидимая interact-область поверх ноды: on_hover_text).
        let tip = match stage {
            Some(s) if s.ran => format!(
                "{} · {}
{}",
                pass.title,
                pass.name,
                s.sub_passes.join(
                    "
"
                )
            ),
            Some(s) => format!(
                "{} · {}
пропущено: {}",
                pass.title,
                pass.name,
                s.skip.unwrap_or("причина не отмечена")
            ),
            None => format!("{} · {}", pass.title, pass.name),
        };
        ui.interact(r, egui::Id::new(("rg_pass_hit", i)), Sense::hover())
            .on_hover_text(tip);
    }
    let text_scale = panel.view.scale.clamp(0.8, 1.0);
    for (i, res) in topo.resources.iter().enumerate() {
        let Some(gp) = layout.res_pos[i] else {
            continue;
        };
        let min = panel.view.graph_to_screen(gp, rect);
        let r = Rect::from_min_size(min, RES_SIZE * panel.view.scale);
        let on = highlight.contains(&NodeRef::Res(i));
        let selected = panel.selected == Some(NodeRef::Res(i));
        let c = format_color(res.format);
        let fill = Color32::from_rgba_unmultiplied(
            (c[0] * 255.0) as u8,
            (c[1] * 255.0) as u8,
            (c[2] * 255.0) as u8,
            42,
        );
        painter.rect_filled(
            r,
            r.height() * 0.5,
            if highlight.is_empty() || on {
                fill
            } else {
                fill.gamma_multiply(0.4)
            },
        );
        let stroke = if selected {
            egui::Stroke::new(2.0, Color32::from_rgb(0xf0, 0xc0, 0x40))
        } else {
            egui::Stroke::new(
                1.0,
                Color32::from_rgb(
                    (c[0] * 255.0) as u8,
                    (c[1] * 255.0) as u8,
                    (c[2] * 255.0) as u8,
                ),
            )
        };
        painter.rect_stroke(r, r.height() * 0.5, stroke, egui::StrokeKind::Inside);
        painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            fit_text(
                &painter,
                res.title,
                FontId::proportional(9.5 * text_scale),
                r.width() - 8.0,
            ),
            FontId::proportional(9.5 * text_scale),
            Color32::from_rgb(0xc8, 0xcc, 0xd4),
        );
        let tip = format!(
            "{}
{} · {}",
            res.title, res.format, res.size_hint
        );
        ui.interact(r, egui::Id::new(("rg_res_hit", i)), Sense::hover())
            .on_hover_text(tip);
    }

    let label = match panel.selected {
        Some(NodeRef::Res(i)) => readback_label(topo.resources[i].id),
        _ => None,
    };
    rt_preview.select(label, world.scene_serial);

    // ── Карточка деталей ──
    ui.separator();
    egui::ScrollArea::vertical()
        .max_height(ui.available_height().min(170.0))
        .show(ui, |ui| {
            match panel.selected {
                Some(NodeRef::Pass(i)) => pass_details(
                    ui,
                    world,
                    topo,
                    i,
                    report.as_deref(),
                    &mut session.runtime_settings.overrides,
                ),
                Some(NodeRef::Res(i)) => {
                    let ctx = ui.ctx().clone();
                    res_details(ui, world, topo, i, panel, rt_preview, &ctx);
                }
                None => {
                    ui.weak("Клик по ноде — детали. Колесо — зум, драг фона — панорама. Пунктирные дуги — чтение предыдущего кадра (TAA/тени/PT).");
                }
            }
        });
}

/// Ресурсы с миниатюрой: id топологии → метка реестра readback
/// (RenderTargets.readback, ключи = label таргетов).
fn readback_label(id: &str) -> Option<&'static str> {
    match id {
        "light_buffer" => Some("light buffer"),
        "gbuffer0" => Some("gbuffer0"),
        "gbuffer1" => Some("gbuffer1"),
        "gbuffer2" => Some("gbuffer2"),
        "depth" => Some("depth"),
        "depth_transparent" => Some("depth transparent"),
        "depth_merged" => Some("depth merged"),
        "ssao" => Some("ssao"),
        "velocity" => Some("velocity"),
        "mask" => Some("material mask"),
        "reflect" => Some("reflect"),
        "scene_color" => Some("scene color"),
        "gi" => Some("gi irradiance"),
        "gi_applied" => Some("gi applied"),
        "fogged" => Some("fogged"),
        "taa_out" => Some("taa_out"),
        "pt_display" => Some("pt display"),
        "pt_pol" => Some("pt display polish b"),
        "intermediate" => Some("intermediate"),
        "sharpened" => Some("sharpened"),
        "flares" => Some("lens flares"),
        "upscaled" => Some("upscaled"),
        _ => None,
    }
}

/// Хит-тест ноды по точке экрана.
fn hit_test(
    layout: &Layout,
    topo: &Topology,
    screen: Pos2,
    viewport: Rect,
    view: &View,
) -> Option<NodeRef> {
    for (i, gp) in layout.pass_pos.iter().enumerate() {
        let r = Rect::from_min_size(view.graph_to_screen(*gp, viewport), PASS_SIZE * view.scale);
        if r.contains(screen) {
            return Some(NodeRef::Pass(i));
        }
    }
    for (i, gp) in layout.res_pos.iter().enumerate() {
        let Some(gp) = gp else { continue };
        let r = Rect::from_min_size(view.graph_to_screen(*gp, viewport), RES_SIZE * view.scale);
        if r.contains(screen) && !topo.resources[i].internal {
            return Some(NodeRef::Res(i));
        }
    }
    None
}

/// Множество нод, связанное с `focus` рёбрами SameFrame (предки + потомки) —
/// подсветка цепочки, как Viewer-нода в Nuke показывает весь путь.
fn connected_set(topo: &Topology, focus: NodeRef) -> std::collections::HashSet<NodeRef> {
    let deps = topo.same_frame_deps();
    let mut out = std::collections::HashSet::new();
    out.insert(focus);
    // Пассы: предки — те, кто пишет ресурсы, которые фокус читает; потомки — наоборот.
    if let NodeRef::Pass(fp) = focus {
        // расширение в ширину по «пасс → пасс».
        let mut queue = vec![fp];
        while let Some(p) = queue.pop() {
            for (from, to) in &deps {
                if *to == p && !out.contains(&NodeRef::Pass(*from)) {
                    out.insert(NodeRef::Pass(*from));
                    queue.push(*from);
                }
                if *from == p && !out.contains(&NodeRef::Pass(*to)) {
                    out.insert(NodeRef::Pass(*to));
                    queue.push(*to);
                }
            }
        }
        // Ресурсы на границе: записанные/читаемые любым узлом множества.
        for (wp, r) in &topo.writes {
            if out.contains(&NodeRef::Pass(*wp)) {
                out.insert(NodeRef::Res(*r));
            }
        }
        for (rp, r, _) in &topo.reads {
            if out.contains(&NodeRef::Pass(*rp)) {
                out.insert(NodeRef::Res(*r));
            }
        }
    } else if let NodeRef::Res(fr) = focus {
        for (wp, r) in &topo.writes {
            if *r == fr {
                out.insert(NodeRef::Pass(*wp));
            }
        }
        for (rp, r, _) in &topo.reads {
            if *r == fr {
                out.insert(NodeRef::Pass(*rp));
            }
        }
    }
    out
}

/// Обрезка текста по ширине (пиксели): замер гальки, порезка по символам с «…».
fn fit_text(painter: &egui::Painter, text: &str, font: FontId, max_w: f32) -> String {
    let galley = painter.layout_no_wrap(text.to_string(), font, Color32::WHITE);
    if galley.size().x <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let keep = ((chars.len() as f32) * (max_w / galley.size().x)).max(1.0) as usize;
    let cut = chars[..keep.min(chars.len())].iter().collect::<String>();
    format!("{}…", cut.trim_end())
}

/// Connector anchor in graph coordinates; zoom is applied to both axes.
#[cfg(test)]
fn wire_anchor(view: &View, viewport: Rect, pos: Pos2, size: Vec2, output: bool) -> Pos2 {
    view.graph_to_screen(
        pos + Vec2::new(if output { size.x } else { 0.0 }, size.y * 0.5),
        viewport,
    )
}

/// The default retains the original Render Graph cubic. Other modes use the
/// same geometry as Shader and Behavior graphs, with graph-space rounding.
fn render_wire_points(
    style: egui_snarl::ui::WireStyle,
    scale: f32,
    from: Pos2,
    to: Pos2,
) -> Vec<Pos2> {
    use egui_snarl::ui::{routed_wire_points, WireStyle};
    match style {
        WireStyle::Bezier3 | WireStyle::Bezier5 => {
            let dx = (to.x - from.x).abs().max(40.0) * 0.5;
            let c0 = from + Vec2::new(dx, 0.0);
            let c1 = to - Vec2::new(dx, 0.0);
            (0..=16)
                .map(|s| cubic(from, c0, c1, to, s as f32 / 16.0))
                .collect()
        }
        WireStyle::AxisAligned { corner_radius } => routed_wire_points(
            WireStyle::AxisAligned {
                corner_radius: corner_radius * scale,
            },
            24.0 * scale,
            from,
            to,
        ),
        WireStyle::Subway { corner_radius } => routed_wire_points(
            WireStyle::Subway {
                corner_radius: corner_radius * scale,
            },
            24.0 * scale,
            from,
            to,
        ),
        WireStyle::Line => vec![from, to],
        WireStyle::Organic | WireStyle::Bus { .. } => {
            routed_wire_points(style, 24. * scale, from, to)
        }
    }
}

#[derive(Clone)]
struct RenderWire {
    pass: usize,
    resource: usize,
    feedback: bool,
    points: Vec<Pos2>,
}

fn build_render_routes(
    topo: &Topology,
    layout: &Layout,
    style: egui_snarl::ui::WireStyle,
) -> Vec<RenderWire> {
    use egui_snarl::ui::{bus_wire_paths_with_obstacles, organic_wire_points, BusLink, WireStyle};
    let blockers: Vec<_> = layout
        .pass_pos
        .iter()
        .map(|&p| Rect::from_min_size(p, PASS_SIZE))
        .chain(
            layout
                .res_pos
                .iter()
                .flatten()
                .map(|&p| Rect::from_min_size(p, RES_SIZE)),
        )
        .collect();
    let mut edges = Vec::new();
    let mut links = Vec::new();
    for &(pass, resource) in &topo.writes {
        // Each pass output is a distinct logical resource, even when output pins coincide.
        if let Some(&Some(r)) = layout.res_pos.get(resource) {
            let a = Rect::from_min_size(layout.pass_pos[pass], PASS_SIZE);
            let b = Rect::from_min_size(r, RES_SIZE);
            edges.push((pass, resource, false, a, b));
            links.push(BusLink {
                source: (resource as u64) * 2 + 1,
                from: a.right_center(),
                to: b.left_center(),
            });
        }
    }
    for &(pass, resource, kind) in &topo.reads {
        if let Some(&Some(r)) = layout.res_pos.get(resource) {
            let a = Rect::from_min_size(r, RES_SIZE);
            let b = Rect::from_min_size(layout.pass_pos[pass], PASS_SIZE);
            let feedback = matches!(kind, EdgeKind::PrevFrame);
            edges.push((pass, resource, feedback, a, b));
            links.push(BusLink {
                source: (resource as u64) * 2,
                from: a.right_center(),
                to: b.left_center(),
            });
        }
    }
    let mut bus = if let WireStyle::Bus { corner_radius } = style {
        bus_wire_paths_with_obstacles(&links, 24., corner_radius, &blockers, 5.).into_iter()
    } else {
        Vec::new().into_iter()
    };
    edges
        .into_iter()
        .zip(links)
        .map(|((pass, resource, feedback, a, b), link)| {
            let (from, to) = (link.from, link.to);
            let mut points = match style {
                WireStyle::Organic => {
                    let others: Vec<_> = blockers
                        .iter()
                        .copied()
                        .filter(|r| *r != a && *r != b)
                        .collect();
                    organic_wire_points(24., from, to, &others, 5.)
                }
                WireStyle::Bus { .. } => bus.next().unwrap_or_default(),
                _ if feedback => {
                    let mid = from.lerp(to, 0.5) + Vec2::new(0., 46.);
                    let mut p = render_wire_points(style, 1., from, mid);
                    p.extend(render_wire_points(style, 1., mid, to).into_iter().skip(1));
                    p
                }
                _ => render_wire_points(style, 1., from, to),
            };
            // Degenerate/overlapping layouts may have no legal corridor.
            if points.is_empty() {
                points = render_wire_points(WireStyle::Bezier5, 1., from, to);
            }
            RenderWire {
                pass,
                resource,
                feedback,
                points,
            }
        })
        .collect()
}

fn render_wire_appearance(format: &str, typed: bool, feedback: bool) -> (f32, Color32) {
    if !typed {
        return (
            1.4,
            if feedback {
                Color32::from_rgb(0xb0, 0x78, 0x38)
            } else {
                Color32::from_gray(156)
            },
        );
    }
    let c = format_color(format);
    let color = Color32::from_rgb(
        (c[0] * 255.) as u8,
        (c[1] * 255.) as u8,
        (c[2] * 255.) as u8,
    );
    // Format tokens are defined by Render Graph's existing socket legend.
    use crate::theme::typed_wire::WireDataClass;
    let components = match format {
        "RGBA16F" | "RGBA8" | "sRGB8" => WireDataClass::Vec4,
        "RG16F" => WireDataClass::Vec2,
        _ => WireDataClass::Float,
    };
    let width = 1.5 * components.width_scale();
    (width, color)
}

fn paint_render_wire(
    painter: &egui::Painter,
    points: Vec<Pos2>,
    stroke: egui::Stroke,
    feedback: bool,
    arrows: bool,
    scale: f32,
) {
    if arrows {
        if let Some([a, tip, b]) =
            egui_snarl::ui::wire_arrowhead(&points, (8. * scale).clamp(4., 12.))
        {
            painter.line_segment([a, tip], stroke);
            painter.line_segment([tip, b], stroke);
        }
    }
    if feedback {
        painter.extend(egui::Shape::dashed_line(&points, stroke, 6., 4.));
    } else {
        painter.add(egui::Shape::line(points, stroke));
    }
}

fn cubic(p0: Pos2, c0: Pos2, c1: Pos2, p1: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    Pos2::new(
        u * u * u * p0.x + 3.0 * u * u * t * c0.x + 3.0 * u * t * t * c1.x + t * t * t * p1.x,
        u * u * u * p0.y + 3.0 * u * u * t * c0.y + 3.0 * u * t * t * c1.y + t * t * t * p1.y,
    )
}

// --- Карточки деталей ------------------------------------------------------

fn stage_by_name<'a>(report: &'a FrameReport, name: &str) -> Option<&'a graphon_render::render_graph::StageReport> {
    let idx = report.execution.segments.iter().flat_map(|s| &s.visits).find(|v| v.name == name)?.stage;
    report.stage(idx)
}

fn pass_details(
    ui: &mut egui::Ui,
    world: &mut World,
    topo: &Topology,
    pass: usize,
    report: Option<&FrameReport>,
    runtime_prefs: &mut graphon_runtime_config::Overrides,
) {
    let node = &topo.passes[pass];
    ui.horizontal(|ui| {
        let c = category_color(node.category);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
        ui.painter().rect_filled(rect, 2.0, c);
        ui.strong(node.title);
        ui.weak(format!(
            "стадия `{}` · {}",
            node.name,
            node.category.name_ru()
        ));
    });
    match report.and_then(|r| stage_by_name(r,node.name)) {
        Some(stage) if stage.ran => {
            ui.label(format!(
                "кадр: {:.3} мс CPU, GPU-пассов {}",
                stage.cpu_ms,
                stage.sub_passes.len()
            ));
            for label in &stage.sub_passes {
                ui.label(format!("· {label}"));
            }
        }
        Some(stage) => {
            ui.colored_label(
                Color32::from_rgb(0xd0, 0xa0, 0x40),
                format!("пропущено: {}", stage.skip.unwrap_or("причина не отмечена")),
            );
        }
        None => {
            ui.weak("отчёт этого кадра ещё не приходил");
        }
    }
    pass_toggles(ui, world, node.name);
    if node.name == "ssr" {
        ssr_ray_distance_control(ui, runtime_prefs);
    }
}

/// Compact view of the same hot setting as Settings → Advanced, not scene state.
fn ssr_ray_distance_control(ui: &mut egui::Ui, prefs: &mut graphon_runtime_config::Overrides) {
    use graphon_runtime_config::{Key, Kind, Source, Value};

    let key = Key::SsrRayDistance;
    let spec = key.spec();
    let effective = key.current();
    let (Value::Float(mut metres), Kind::Float { min, max }) = (effective.value, spec.kind) else {
        return;
    };
    ui.label(spec.label).on_hover_text(spec.explanation);
    let response = ui.add_enabled(
        effective.source != Source::Environment,
        egui::DragValue::new(&mut metres)
            .range(min..=max)
            .speed(0.25)
            .suffix(" м"),
    );
    if response
        .on_disabled_hover_text("Значение задано GRAPHON_SSR_RAY_DISTANCE при запуске.")
        .on_hover_text(spec.explanation)
        .changed()
        && prefs.set(key, Value::Float(metres)).is_ok()
    {
        if let Some(config) = graphon_runtime_config::editor_runtime() {
            config.apply_live(key, prefs);
        }
    }
}

/// Тогглы пассов на уже существующих флагах `World` (без новых настроек
/// и без undo — тот же код, что чекбоксы главного окна).
fn pass_toggles(ui: &mut egui::Ui, world: &mut World, name: &str) {
    let flag = |ui: &mut egui::Ui, value: &mut bool, label: &str| {
        ui.checkbox(value, label);
    };
    match name {
        "shadow_csm" | "shadow_taa" => flag(ui, &mut world.shadows_enabled, "Тени"),
        "ssr" => {
            flag(ui, &mut world.ssr_enabled, "SSR");
            // Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»):
            // до трёх кадров; выключение включает однокадровый 3×3-денойз.
            ui.checkbox(&mut world.ssr_temporal_enabled, "Накопление")
                .on_hover_text(
                    "Включено: temporal-денойз, максимум 3 кадра. Выключено: однокадровый 3×3-денойз с variance-adaptive силой и firefly clamp.",
                );
            // Своя строка (layout-guard №13): выше порога и screen-space,
            // и BVH-трассировка полностью отключены, остаются env/probes.
            ui.add(
                egui::Slider::new(&mut world.ssr_roughness_threshold, 0.0..=1.0)
                    .text("Порог roughness")
                    .fixed_decimals(2),
            )
            .on_hover_text(
                "Выше порога SSR и BVH-трассировка отключены. Остаются префильтрованное окружение и reflection-пробы. 1.0 — трассировать все материалы.",
            );
        }
        "ssr_accumulate" => {
            ui.checkbox(&mut world.ssr_temporal_enabled, "Накопление")
                .on_hover_text(
                    "Включено: temporal-денойз, максимум 3 кадра. Выключено: однокадровый 3×3-денойз с variance-adaptive силой и firefly clamp.",
                );
        }
        "env_spec" => flag(ui, &mut world.env_spec_enabled, "IBL неба"),
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): захват граней
        // (rolling, одна проба за кадр) + GGX-конволюция; общий флаг.
        "probe_capture" | "probe_prefilter" => {
            flag(ui, &mut world.reflection_probes_enabled, "Пробы")
        }
        "planar_reflection" => {
            flag(ui, &mut world.planar_reflections_enabled, "Planar");
            // Э4 плана снятия ограничений: тени солнца внутри отражения —
            // свой мини-CSM зеркальной камеры (второй теневой проход,
            // default off; гейт кадра — snapshot.planar.shadows).
            flag(ui, &mut world.planar_shadows_enabled, "Тени");
            // Э3 плана снятия ограничений: плоскость normal·p = отступ.
            // При нормали вверх отступ — прежняя высота Y. Норма не
            // обязана быть 1 — кадр нормирует её сам (frame_data::
            // mirror_camera, фолбэк к (0,1,0)); поля нормали по одному
            // драгу (DragValue короткие — в ряду терпят, ловушка 13).
            ui.label("Отступ:");
            ui.add(egui::DragValue::new(&mut world.planar_plane_y).speed(0.1));
            ui.label("Нормаль:");
            for c in [
                &mut world.planar_plane_normal.x,
                &mut world.planar_plane_normal.y,
                &mut world.planar_plane_normal.z,
            ] {
                ui.add(egui::DragValue::new(c).speed(0.05).range(-1.0..=1.0));
            }
            // Э2 плана снятия ограничений: доля внутреннего кадра под
            // таргет зеркала (кламп 0.25–1.0 дублируется на потреблении —
            // renderer_service).
            ui.label("Доля:");
            ui.add(
                egui::DragValue::new(&mut world.planar_reflection_scale)
                    .speed(0.05)
                    .range(0.25..=1.0),
            );
        }
        "volumetric_fog" | "fog_scatter" | "fog_apply" => {
            ui.label(format!(
                "Global Fog: {} · Local Fog: {}",
                if world.fog_enabled {
                    "вкл"
                } else {
                    "выкл"
                },
                if world.local_fog_enabled {
                    "вкл"
                } else {
                    "выкл"
                }
            ));
            ui.weak("Изменить: главное окно → Туман");
        }
        // Z-prepass: depth-only проход перед тенями/gbuffer. Обычно
        // гейт — snapshot.z_prepass_enabled; mesh-blend и активный particle
        // ShadowCaster с DepthFade форсируют его независимо от тоггла.
        "depth_prepass" => flag(ui, &mut world.z_prepass_enabled, "Z-prepass"),
        // Mesh blend (depth fade у opaque): мастер-выключатель — выкл
        // зануляет fade_distance материалов в extract (бит-в-бит как раньше).
        "fade_depth_copy" => flag(ui, &mut world.mesh_blend_enabled, "Mesh blend"),
        // GlassDepth writes independent TransparentDepth. CompositeDepth is
        // a separate min-depth resolve; both retain the opaque GBuffer depth.
        "glass_depth" => flag(ui, &mut world.glass_depth_enabled, "TransparentDepth"),
        "composite_depth" | "composite_depth_late" => {
            ui.weak("CompositeDepth = min(OpaqueDepth, TransparentDepth)");
        }
        // The HDR pyramid is a required producer of the transparent pass:
        // exposing an independent toggle would leave its consumers sampling
        // stale frame data. Both stages share the same world-level switch.
        "forward_scene_color_pyramid" => {
            flag(ui, &mut world.glass_enabled, "Стекло");
            ui.weak("HDR-снимок сцены и mip-цепочки перед прозрачностью");
        }
        "forward_transparent" => flag(ui, &mut world.glass_enabled, "Прозрачность"),
        "forward_refraction" => flag(ui, &mut world.glass_enabled, "Преломление"),
        "forward_transparency_resolve" => {
            flag(ui, &mut world.glass_enabled, "Resolve прозрачности");
        }
        "forward_opaque_base" => {
            ui.weak("Непрозрачный Forward — до SSR/GI (по материалам)");
        }
        "forward_opaque_resolve" => {
            ui.weak("Поздние экранные ноды Forward — после SSR/GI");
        }
        "taa" => flag(ui, &mut world.taa_enabled, "TAA"),
        "cas_sharpen" => flag(ui, &mut world.cas_enabled, "CAS"),
        "dlaa_edge" | "dlaa_fuse" => {
            ui.horizontal(|ui| {
                flag(ui, &mut world.dlaa_enabled, "DLAA");
                ui.label("Сила:");
                if ui
                    .add(egui::Slider::new(&mut world.post.dlaa_strength, 0.0..=1.0))
                    .changed()
                {
                    world.touch();
                }
            });
        }
        "smaa_edge" | "smaa_weights" | "smaa_blend" => {
            ui.horizontal(|ui| {
                flag(ui, &mut world.smaa_enabled, "SMAA");
                ui.label("Порог:");
                if ui
                    .add(egui::Slider::new(
                        &mut world.post.smaa_threshold,
                        0.0..=0.25,
                    ))
                    .changed()
                {
                    world.touch();
                }
                ui.label("Сила:");
                if ui
                    .add(egui::Slider::new(&mut world.post.smaa_strength, 0.0..=2.0))
                    .changed()
                {
                    world.touch();
                }
            });
        }
        "particles" => flag(ui, &mut world.particles_enabled, "Частицы"),
        "gi_trace" | "gi_apply" | "indirect_apply" | "path_trace" => {
            ui.horizontal(|ui| {
                if ui.button("Цикл GI").clicked() {
                    world.gi_mode = world.gi_mode.next();
                }
                ui.label(format!("GI: {}", world.gi_mode.name_ru()));
            });
        }
        "bloom_down" | "bloom_up" => {
            ui.horizontal(|ui| {
                ui.label("Bloom:");
                if ui
                    .add(egui::Slider::new(
                        &mut world.post.bloom_intensity,
                        0.0..=2.0,
                    ))
                    .changed()
                {
                    world.touch();
                }
            });
        }
        "dof" => {
            ui.horizontal(|ui| {
                ui.label("DoF · макс. CoC:");
                if ui
                    .add(egui::Slider::new(&mut world.post.dof_max_coc, 0.0..=40.0))
                    .changed()
                {
                    world.touch();
                }
            });
        }
        "lens_flares" => {
            ui.horizontal(|ui| {
                ui.label("Flares:");
                if ui
                    .add(egui::Slider::new(
                        &mut world.post.flare_intensity,
                        0.0..=2.0,
                    ))
                    .changed()
                {
                    world.touch();
                }
            });
        }
        "exposure" => {
            ui.horizontal(|ui| {
                ui.label("Автоэкспозиция:");
                if ui
                    .add(egui::Slider::new(&mut world.post.auto_exposure, 0.0..=1.0))
                    .changed()
                {
                    world.touch();
                }
            });
        }
        "surface_flash" | "editor_grid" | "editor_outline" => {
            ui.weak("редакторский оверлей — управляется выделением/Play");
        }
        _ => {}
    }
}

fn res_details(
    ui: &mut egui::Ui,
    world: &mut World,
    topo: &Topology,
    res: usize,
    panel: &mut PanelState,
    rt_preview: &crate::rt_preview::RtPreview,
    ctx: &egui::Context,
) {
    let node = &topo.resources[res];
    ui.strong(node.title);
    ui.label(format!(
        "формат {} · размер {}",
        node.format, node.size_hint
    ));
    // Миниатюра (Nuke-style): свежий кадр из стора — в egui-текстуру.
    if let Some(label) = readback_label(node.id) {
        if let Some(tex) = panel.preview.texture(ctx, rt_preview, label) {
            ui.add(egui::Image::new(tex).max_width(280.0).max_height(150.0).maintain_aspect_ratio(true));
            if let Some(frame) = panel.preview.source_frame() {
                ui.weak(format!("Снимок кадра #{frame} · до 2 обновлений/с"));
            }
        } else {
            ui.weak(rt_preview.status_text(label));
        }
    }
    let writers = topo
        .writes
        .iter()
        .filter(|(_, r)| *r == res)
        .map(|(p, _)| topo.passes[*p].title)
        .collect::<Vec<_>>();
    let readers = topo
        .reads
        .iter()
        .filter(|(_, r, _)| *r == res)
        .map(|(p, _, _)| topo.passes[*p].title)
        .collect::<Vec<_>>();
    ui.label(format!("пишут: {}", writers.join(", ")));
    ui.label(format!("читают: {}", readers.join(", ")));
    ui.horizontal(|ui| {
        ui.label("показать (DebugView):");
        for (label, view) in resource_debug_views(node.id) {
            if ui.button(label).clicked() {
                world.debug_view = view;
            }
        }
    });
}

/// Ресурсы с готовым режимом DebugView — кнопки в карточке (Viewer-семантика
/// Nuke: «подключи выход к вьюеру»). Маппинг полнотой теста не покрывается —
/// список ручной, по mode() из composite.wgsl.
fn resource_debug_views(id: &str) -> Vec<(&'static str, graphon_render::DebugView)> {
    use graphon_render::DebugView as D;
    match id {
        "light_buffer" => vec![("LightBuffer", D::LightBuffer), ("Unlit", D::Unlit)],
        "ssao" => vec![("AO", D::Ssao)],
        "velocity" => vec![("Velocity", D::Velocity)],
        "mask" => vec![("Material Mask", D::MaterialMask)],
        "depth" => vec![("Depth", D::Depth)],
        "gbuffer1" => vec![("Нормали", D::Normals), ("Roughness", D::Roughness)],
        "gbuffer2" => vec![("Metal/F0", D::MetalF0), ("Specular F0", D::SpecularF0)],
        "shadow_vis" => vec![("Поле теней", D::ShadowVis)],
        "shadow_atlas" => vec![("Каскады", D::ShadowCascades)],
        "gi" => vec![
            ("GI ¼", D::Gi),
            ("Попадания", D::GiHits),
            ("Сырой", D::GiScene),
        ],
        "pt_display" | "pt_pol" => vec![("PathTrace", D::PathTrace), ("Indirect", D::Indirect)],
        "depth_pyramid" => vec![("Пирамида", D::DepthPyramid)],
        "reflect" => vec![("SSR", D::Ssr), ("SSR промахи", D::SsrMiss)],
        "planar_reflect" => vec![("Планарное", D::PlanarReflection)],
        "gi_applied" => vec![("Проба стекла", D::GlassProbe), ("Финал", D::Final)],
        "taa_out" | "fogged" | "swapchain" => vec![("Финал", D::Final)],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wire_routing_render_resource_appearance_shares_socket_legend() {
        let gray = render_wire_appearance("RGBA16F", false, false);
        assert_eq!(gray, render_wire_appearance("R8", false, false));
        assert_ne!(gray.1, render_wire_appearance("R8", false, true).1);
        let hdr = render_wire_appearance("RGBA16F", true, false);
        let rg = render_wire_appearance("RG16F", true, false);
        let depth = render_wire_appearance("D32F", true, false);
        assert!(hdr.0 > rg.0 && rg.0 > depth.0);
        let c = format_color("D32F");
        assert_eq!(
            depth.1,
            Color32::from_rgb(
                (c[0] * 255.) as u8,
                (c[1] * 255.) as u8,
                (c[2] * 255.) as u8
            )
        );
    }

    #[test]
    fn wire_routing_render_graph_endpoints_follow_zoom_and_style() {
        let viewport = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0));
        let start = Pos2::new(80.0, 40.0);
        let end = Pos2::new(350.0, 210.0);
        for scale in [0.25, 1.0, 2.5] {
            let view = View {
                offset: Vec2::new(17.0, -19.0),
                scale,
            };
            let from = wire_anchor(&view, viewport, start, PASS_SIZE, true);
            let to = wire_anchor(&view, viewport, end, RES_SIZE, false);
            assert_eq!(
                from,
                view.graph_to_screen(start + Vec2::new(PASS_SIZE.x, PASS_SIZE.y * 0.5), viewport)
            );
            assert_eq!(
                to,
                view.graph_to_screen(end + Vec2::new(0.0, RES_SIZE.y * 0.5), viewport)
            );
            let spline = render_wire_points(egui_snarl::ui::WireStyle::Bezier5, scale, from, to);
            let manhattan = render_wire_points(
                egui_snarl::ui::WireStyle::AxisAligned { corner_radius: 6.0 },
                scale,
                from,
                to,
            );
            let subway = render_wire_points(
                egui_snarl::ui::WireStyle::Subway { corner_radius: 6.0 },
                scale,
                from,
                to,
            );
            for points in [&spline, &manhattan, &subway] {
                assert_eq!(points.first(), Some(&from));
                assert_eq!(points.last(), Some(&to));
                assert!(points.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
            }
            assert_ne!(spline, manhattan);
            assert_ne!(manhattan, subway);
        }
    }

    /// Ключевые стадии в своих слоях: кулл — слой 0, вывод — самый дальний.
    #[test]
    fn layering_orders_pipeline() {
        let topo = topology();
        let layout = compute_layout(topo, false);
        let layer_of = |name: &str| {
            let i = topo.pass(name);
            (layout.pass_pos[i].x / (PASS_SIZE.x + GAP_X)).round() as i32
        };
        assert_eq!(layer_of("gpu_cull"), 0);
        assert!(layer_of("gbuffer") > layer_of("gpu_cull"));
        assert!(layer_of("taa") > layer_of("gbuffer"));
        assert!(layer_of("post_composite") > layer_of("taa"));
        let layers: Vec<i32> = (0..topo.passes.len())
            .map(|i| (layout.pass_pos[i].x / (PASS_SIZE.x + GAP_X)).round() as i32)
            .collect();
        assert_eq!(*layers.iter().max().unwrap(), layer_of("blit_to_swapchain"));
    }

    /// Раскладка детерминирована: два вызова дают идентичные позиции.
    #[test]
    fn layout_is_deterministic() {
        let a = compute_layout(topology(), false);
        let b = compute_layout(topology(), true);
        assert_eq!(
            a.pass_pos, b.pass_pos,
            "внутренние буферы не влияют на пассы"
        );
        let a2 = compute_layout(topology(), false);
        assert_eq!(a.pass_pos, a2.pass_pos);
        assert_eq!(a.res_pos, a2.res_pos);
        // С показом внутренних ресурсов их позиции появляются.
        assert!(b.res_pos[graphon_render::render_graph::topology().resource("taa_hist")].is_some());
        assert!(a.res_pos[graphon_render::render_graph::topology().resource("taa_hist")].is_none());
    }

    /// Все видимые ресурсы размещены; позиции внутри габарита.
    #[test]
    fn resources_placed_inside_content() {
        let topo = topology();
        let layout = compute_layout(topo, false);
        for (i, res) in topo.resources.iter().enumerate() {
            let pos = layout.res_pos[i];
            if res.internal {
                assert!(pos.is_none(), "внутренний {} скрыт", res.id);
            } else {
                let pos = pos.expect("видимый ресурс размещён");
                assert!(layout.content.contains(pos), "{} вне габарита", res.id);
            }
        }
    }

    /// Вьюпорт: туда-обратно точный, зум держит точку под курсором.
    #[test]
    fn view_roundtrip_and_zoom_anchor() {
        let viewport = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0));
        let mut view = View::default();
        let p = Pos2::new(123.0, 45.0);
        assert!(
            (view.graph_to_screen(view.screen_to_graph(p, viewport), viewport) - p).length() < 1e-4
        );
        let anchor = Pos2::new(400.0, 300.0);
        let before = view.screen_to_graph(anchor, viewport);
        view.zoom_at(anchor, viewport, 120.0);
        let after = view.screen_to_graph(anchor, viewport);
        assert!(after.distance(before) < 1e-3, "зум уехал от курсора");
        assert!(view.scale > 0.25 && view.scale < 2.5);
    }

    /// Выбор и наведение: нода под своей позицией, пустота — None.
    #[test]
    fn hit_test_finds_nodes() {
        let topo = topology();
        let layout = compute_layout(topo, false);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::splat(4000.0));
        let view = View {
            offset: Vec2::ZERO,
            scale: 1.0,
        };
        let i = topo.pass("gbuffer");
        let center = layout.pass_pos[i] + PASS_SIZE * 0.5;
        assert_eq!(
            hit_test(&layout, topo, center, viewport, &view),
            Some(NodeRef::Pass(i))
        );
        let empty = Pos2::new(-100.0, -100.0);
        assert_eq!(hit_test(&layout, topo, empty, viewport, &view), None);
    }

    /// Подсветка цепочки: от gbuffer достижимы и тени, и свет, и пост.
    #[test]
    fn connected_set_reaches_composite() {
        let topo = topology();
        let set = connected_set(&topo, NodeRef::Pass(topo.pass("gbuffer")));
        assert!(set.contains(&NodeRef::Pass(topo.pass("deferred_light"))));
        assert!(set.contains(&NodeRef::Pass(topo.pass("post_composite"))));
        assert!(set.contains(&NodeRef::Pass(topo.pass("blit_to_swapchain"))));
        assert!(set.contains(&NodeRef::Res(topo.resource("light_buffer"))));
        // Обратное направление тоже: предки композита включают gbuffer.
        let set2 = connected_set(&topo, NodeRef::Pass(topo.pass("blit_to_swapchain")));
        assert!(set2.contains(&NodeRef::Pass(topo.pass("gbuffer"))));
    }

    /// Строка тогглов DLAA в панели (egui-layout-guard): чекбокс и слайдер
    /// силы обязаны быть в кадре, слайдер пишет ровно в world.post
    /// (значение живёт в post-снапшоте, гейт — world.dlaa_enabled).
    #[test]
    fn dlaa_pass_toggles_row_renders_with_slider() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.post.dlaa_strength = 0.42;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "dlaa_edge");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for needle in ["DLAA", "Сила"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "строка DLAA без слайдера: {texts:?}"
            );
        }
        // Слайдер показывает значение снапшота (не отдельное поле мира).
        assert!(
            texts.iter().any(|t| t.contains("0.42")),
            "слайдер не показывает world.post.dlaa_strength: {texts:?}"
        );
    }

    /// Строка тогглов SMAA в панели (egui-layout-guard): чекбокс и слайдеры
    /// порога/силы обязаны быть в кадре, пишут ровно в world.post (значения
    /// живут в post-снапшоте, гейт — world.smaa_enabled).
    #[test]
    fn smaa_pass_toggles_row_renders_with_slider() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.post.smaa_threshold = 0.05;
        world.post.smaa_strength = 1.4;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "smaa_edge");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for needle in ["SMAA", "Порог", "Сила"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "строка SMAA без слайдеров: {texts:?}"
            );
        }
        // Слайдеры показывают значения снапшота (не отдельные поля мира).
        for value in ["0.05", "1.4"] {
            assert!(
                texts.iter().any(|t| t.contains(value)),
                "слайдер не показывает world.post ({value}): {texts:?}"
            );
        }
    }

    /// Строка тоггла env_spec в панели (egui-layout-guard): чекбокс
    /// «IBL неба» обязан быть в кадре и писать ровно в world.env_spec_enabled
    /// (гейт кадра — frame.sky.w, бейк — пасс env_spec).
    #[test]
    fn env_spec_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.env_spec_enabled = false;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "env_spec");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("IBL неба")),
            "строка env_spec без чекбокса: {texts:?}"
        );
    }

    /// Строка тоггла ssr в панели (egui-layout-guard): чекбокс «SSR» и
    /// чекбокс «Накопление» темпорального накопителя (Этап 3 плана
    /// «аналог HDRP») обязаны быть в кадре и писать ровно в
    /// world.ssr_enabled / world.ssr_temporal_enabled (CentralPanel-вариант
    /// по прецеденту env_spec: строка простая, без драгов).
    #[test]
    fn ssr_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.ssr_enabled = false;
        world.ssr_temporal_enabled = false;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "ssr");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("SSR")),
            "строка ssr без чекбокса SSR: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Накопление")),
            "строка ssr без чекбокса накопителя: {texts:?}"
        );
    }

    /// Порог SSR — слайдер на своей строке (layout-guard №13), видимый и в
    /// доке, и в плавающем окне. Заодно фиксируем пользовательский дефолт.
    #[test]
    fn ssr_roughness_slider_renders_dock_and_floating() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        assert_eq!(world.ssr_roughness_threshold, 0.5);
        let texts_of = |shapes: &[egui::epaint::ClippedShape]| -> Vec<String> {
            shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        for size in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
            let input = || {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
                raw
            };
            let mut full = ctx.run_ui(input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    pass_toggles(ui, &mut world, "ssr");
                });
            });
            full.textures_delta.clear();
            assert!(
                texts_of(&full.shapes)
                    .iter()
                    .any(|t| t.contains("Порог roughness")),
                "слайдер порога SSR пропал из dock {size:?}: {:?}",
                texts_of(&full.shapes)
            );
            // Первый прогон плавающего окна — sizing-пасс.
            let mut full = ctx.run_ui(input(), |ctx| {
                egui::Window::new("SSR").show(ctx, |ui| {
                    pass_toggles(ui, &mut world, "ssr");
                });
            });
            full.textures_delta.clear();
            full = ctx.run_ui(input(), |ctx| {
                egui::Window::new("SSR").show(ctx, |ui| {
                    pass_toggles(ui, &mut world, "ssr");
                });
            });
            full.textures_delta.clear();
            assert!(
                texts_of(&full.shapes)
                    .iter()
                    .any(|t| t.contains("Порог roughness")),
                "слайдер порога SSR пропал из floating {size:?}: {:?}",
                texts_of(&full.shapes)
            );
        }
    }

    #[test]
    fn ssr_distance_visible_in_pass_details_narrow_dock_and_floating() {
        let topo = topology();
        let pass = topo
            .passes
            .iter()
            .position(|node| node.name == "ssr")
            .unwrap();
        let mut world = World::new();
        let mut prefs = graphon_runtime_config::Overrides::default();
        for floating in [false, true] {
            let ctx = egui::Context::default();
            let mut shown = false;
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0))),
                    ..Default::default()
                };
                let mut full = ctx.run_ui(input, |ui| {
                    let content = |ui: &mut egui::Ui| {
                        pass_details(ui, &mut world, topo, pass, None, &mut prefs);
                    };
                    if floating {
                        egui::Window::new("SSR")
                            .default_size([330.0, 420.0])
                            .show(ui.ctx(), content);
                    } else {
                        egui::Panel::right("SSR")
                            .exact_size(315.0)
                            .show(ui, content);
                    }
                });
                full.textures_delta.clear();
                shown = full.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Text(t) => {
                        t.galley.job.text.contains("Дальность луча SSR")
                            && Rect::from_min_size(t.pos, t.galley.size())
                                .intersect(shape.clip_rect)
                                .is_positive()
                    }
                    _ => false,
                });
            }
            assert!(shown, "SSR distance control clipped (floating={floating})");
        }
    }

    /// Строка тоггла probe_capture/probe_prefilter в панели (egui-layout-
    /// guard): оба узла несут чекбокс «Пробы» общего флага (CentralPanel-
    /// вариант по прецеденту ssr — строка простая).
    #[test]
    fn probe_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.reflection_probes_enabled = false;
        for node in ["probe_capture", "probe_prefilter"] {
            let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    pass_toggles(ui, &mut world, node);
                });
            });
            full.textures_delta.clear();
            let texts: Vec<String> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("Пробы")),
                "строка {node} без чекбокса проб: {texts:?}"
            );
        }
    }

    /// Строка тоггла ssr_accumulate в панели (egui-layout-guard): узел
    /// накопителя несёт чекбокс «Накопление» (письмо в тот же флаг).
    #[test]
    fn ssr_accumulate_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.ssr_temporal_enabled = false;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "ssr_accumulate");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("Накопление")),
            "строка ssr_accumulate без чекбокса: {texts:?}"
        );
    }

    /// Строка тоггла planar_reflection в панели (egui-layout-guard):
    /// чекбокс «Planar», драги отступа и нормали плоскости (Э3 плана
    /// снятия ограничений) и драг доли кадра под таргет (Э2) обязаны быть
    /// в кадре — и в доке, и в плавающем окне (первый прогон окна —
    /// sizing-пасс, проверяем второй; гейт кадра — snapshot.planar).
    #[test]
    fn planar_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.planar_reflections_enabled = false;
        let texts_of = |shapes: &[egui::epaint::ClippedShape]| -> Vec<String> {
            shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let assert_row = |texts: &[String], where_at: &str| {
            for needle in ["Planar", "Тени", "Отступ", "Нормаль", "Доля"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "строка planar_reflection ({where_at}) без «{needle}»: {texts:?}"
                );
            }
        };
        // Док-вариант: CentralPanel рисует с первого прогона.
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "planar_reflection");
            });
        });
        full.textures_delta.clear();
        assert_row(&texts_of(&full.shapes), "док");
        // Плавающее окно: первый прогон — sizing-пасс (шейпов нет).
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::Window::new("Конвейер").show(ctx, |ui| {
                pass_toggles(ui, &mut world, "planar_reflection");
            });
        });
        full.textures_delta.clear();
        full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::Window::new("Конвейер").show(ctx, |ui| {
                pass_toggles(ui, &mut world, "planar_reflection");
            });
        });
        full.textures_delta.clear();
        assert_row(&texts_of(&full.shapes), "плавающее окно");
    }

    /// Строка тоггла glass_depth в панели (egui-layout-guard): чекбокс
    /// «TransparentDepth» обязан быть в кадре — независимая прозрачная
    /// глубина объединяется CompositeDepth для SSR/GTAO/DOF/outline;
    /// гейт кадра — snapshot.glass_depth_enabled.
    #[test]
    fn glass_depth_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.glass_depth_enabled = false;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "glass_depth");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("TransparentDepth")),
            "строка glass_depth без чекбокса TransparentDepth: {texts:?}"
        );
    }

    /// Строка тоггла depth_prepass в панели (egui-layout-guard): чекбокс
    /// «Z-prepass» обязан быть в кадре — ранний z-reject по overdraw
    /// gbuffer; гейт кадра — snapshot.z_prepass_enabled.
    #[test]
    fn z_prepass_pass_toggles_row_renders() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::new();
        world.z_prepass_enabled = false;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pass_toggles(ui, &mut world, "depth_prepass");
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("Z-prepass")),
            "строка depth_prepass без чекбокса: {texts:?}"
        );
    }
}

#[cfg(test)]
mod frame_view_tests;
