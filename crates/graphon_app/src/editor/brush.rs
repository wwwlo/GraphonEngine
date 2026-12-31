//! Режим «Кисть» (П5b): покраска вершин в редакторе.
//!
//! ЛКМ в режиме кисти красит вершины CPU-меша в экранном радиусе курсора:
//! луч из камеры через пиксель → ближайшее пересечение [`World::probe`],
//! вершины меша в мировом радиусе меняют цвет, мазок при движении курсора
//! интерполируется по мировому отрезку. Undo — одна команда
//! [`Command::PaintStroke`] на жест. GPU обновляет сама библиотека: рост
//! поколения меша ([`MeshLibrary::paint_levels`]) пересобирает вершинные
//! буферы у рендер-потока. С П5d кисть красит ВСЕ уровни LOD в радиусе
//! точки удара (позиции уровней не совпадают — по дистанции); опция
//! «Только LOD0» оставляет покраску на базовом уровне.

use egui::Context;
use glam::{vec3, Mat4, Vec3};
use graphon_render::mesh::{CpuMesh, MeshId, VERTEX_COLOR_WHITE};
use std::collections::{BTreeMap, BTreeSet};

use super::*;

/// Инструмент вьюпорта (П5b): старые жесты выбора (P — выход), кисть
/// vertex paint (P — вход, ЛКМ красит) или кисть расселения травы
/// (Э1+Э7, G — вход, ЛКМ сажает/вырывает точки цели: легаси-поле
/// травы или слой scatter-хоста — окно «Расселение»).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Brush,
    Scatter,
}

impl Tool {
    /// Стабильный ключ для `UiPrefs` (не зависит от названий вариантов в YAML).
    pub fn key(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Brush => "brush",
            Self::Scatter => "scatter",
        }
    }

    /// Неизвестный или отсутствующий ключ из старых настроек — обычное выделение.
    pub fn from_key(key: &str) -> Self {
        match key {
            "brush" => Self::Brush,
            "scatter" => Self::Scatter,
            _ => Self::Select,
        }
    }
}

/// Режим кисти (П5b): как вершинный цвет сводится со старым.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrushMode {
    /// Смешать к цвету кисти (w — вес спада).
    Paint,
    /// Смешать к белому фону: краска стирается, геометрия не трогается.
    Erase,
    /// rgb проградуированно умножается на цвет кисти, альфа не трогается.
    Multiply,
}

/// Адрес вершины в ассете с уровнями LOD (П5d): уровень 0 — само `cpu`
/// ассета, 1.. — `lods[k-1]`. Ключ undo-карт и понимания «строкой»
/// вершины: у уровней свои диапазоны вершин.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StrokeVertex {
    pub level: u32,
    pub vertex: u32,
}

/// Настройки кисти (П5b). Session-only: в настройки редактора не пишется.
#[derive(Clone, Copy, Debug)]
pub struct BrushSettings {
    /// Цвет краски: линейный RGBA 0..1.
    pub color: [f32; 4],
    /// Радиус кисти в пикселях экрана: миру растёт с дистанцией попадания
    /// (как значки 40e — константа на экране).
    pub radius_px: f32,
    /// Жёсткость (0..1): доля радиуса с весом 1 — при 1 краска ровно по
    /// всему радиусу с обрывом у края; при 0 — гладкий спад от центра.
    pub hardness: f32,
    /// Давление нажатия (0..1): доля смены цвета за самый сильный жест.
    pub intensity: f32,
    /// Режим сведения (см. [`BrushMode`]).
    pub mode: BrushMode,
    /// Только базовый уровень (П5d): ложь — красим все уровни LOD в
    /// радиусе удара (позиции уровней не совпадают), истина — тонкая
    /// работа прямо по LOD0 крупного меша.
    pub only_lod0: bool,
}

impl Default for BrushSettings {
    fn default() -> Self {
        Self {
            color: [1.0, 0.35, 0.15, 1.0],
            radius_px: 60.0,
            hardness: 0.35,
            intensity: 1.0,
            mode: BrushMode::Paint,
            only_lod0: false,
        }
    }
}

/// Активный мазок (П5b): от ЛКМ-пресса до отпускания. Меш и инстанс не
/// переезжают — мазок продолжает рисовать только по своим.
pub struct BrushDrag {
    /// Меш мазка.
    pub mesh: MeshId,
    /// Индекс инстанса мазка (в `World::instances`).
    pub object_index: usize,
    /// Жест: undo сливает мазки одного жеста в одну команду.
    pub gesture: u64,
    /// Снепшот «было»: у каждой вершины за жест — цвет первого захода.
    /// Ключ — вершина С УРОВНЕМ (П5d): уровни меша не делят диапазоны.
    pub before: BTreeMap<StrokeVertex, [f32; 4]>,
    /// Последнее мировое попадание: отрезки между ними разбиваются на
    /// декали с шагом полрадиуса — мазок не рвётся при быстрой мыши.
    pub last_hit: Option<Vec3>,
}

/// Вес кисти в точке (П5b): plateau весом 1 до доли `hardness` радиуса,
/// дальше гладкий спад до нуля на самом радиусе.
pub(crate) fn brush_weight(dist: f32, radius: f32, hardness: f32) -> f32 {
    if radius <= 1e-4 || dist < 0.0 || dist >= radius {
        return 0.0;
    }
    let inner = ((hardness.clamp(0.0, 1.0) * radius).min(radius - 1e-5)) / radius;
    let t = dist / radius;
    if t <= inner {
        return 1.0;
    }
    let x = ((t - inner) / (1.0 - inner)).clamp(0.0, 1.0);
    1.0 - x * x * (3.0 - 2.0 * x)
}

/// Сведение одной вершины (П5b): по режиму кисти, w — вес спада
/// (интенсивность уже включена). Стирание ведёт к белому фону
/// ([`VERTEX_COLOR_WHITE`] — фон source, как у .gem).
pub(crate) fn blend_color(
    mode: BrushMode,
    before: &[f32; 4],
    color: &[f32; 4],
    w: f32,
) -> [f32; 4] {
    let w = w.clamp(0.0, 1.0);
    match mode {
        BrushMode::Paint | BrushMode::Erase => {
            let target = match mode {
                BrushMode::Erase => VERTEX_COLOR_WHITE,
                _ => *color,
            };
            [
                before[0] + (target[0] - before[0]) * w,
                before[1] + (target[1] - before[1]) * w,
                before[2] + (target[2] - before[2]) * w,
                before[3] + (target[3] - before[3]) * w,
            ]
        }
        BrushMode::Multiply => [
            before[0] * (1.0 - w + w * color[0]),
            before[1] * (1.0 - w + w * color[1]),
            before[2] * (1.0 - w + w * color[2]),
            before[3],
        ],
    }
}

/// Радиус кисти в мировых единицах на дистанции попадания (П5b):
/// пиксельный радиус константен на экране — миру растёт с дистанцией,
/// как значки и фрустумы (40e): r = 2·d·tan(fov/2)·px/height.
pub(crate) fn brush_world_radius(radius_px: f32, dist: f32, fov_deg: f32, height_px: f32) -> f32 {
    (fov_deg * 0.5).to_radians().tan() * dist.max(0.0) * 2.0 * radius_px / height_px.max(1.0)
}

/// Декаль кисти (П5b): вершины МЕША-УРОВНЯ в мировом радиусе точки —
/// вершины, чей цвет реально изменился. Квадрат (уровень, индекс, было,
/// стало): «было» — для undo, «стало» — на примене. Позиции уровней не
/// совпадают (П5d) — попадание считается по геометрии своего уровня.
fn dab_vertices(
    level: u32,
    mesh: &CpuMesh,
    model: &Mat4,
    center: Vec3,
    radius_world: f32,
    brush: &BrushSettings,
    out: &mut Vec<(u32, u32, [f32; 4], [f32; 4])>,
) {
    let mut seen = BTreeSet::new();
    for &i in &mesh.indices {
        if !seen.insert(i as usize) {
            continue;
        }
        let v = &mesh.vertices[i as usize];
        let world = model.transform_point3(vec3(v[0], v[1], v[2]));
        let dist = world.distance(center);
        let w = brush_weight(dist, radius_world, brush.hardness);
        if w <= 0.0 {
            continue;
        }
        let w = (w * brush.intensity.clamp(0.0, 1.0)).min(1.0);
        let mut base = [0.0f32; 4];
        base.copy_from_slice(&v[12..16]);
        let after = blend_color(brush.mode, &base, &brush.color, w);
        if after != base {
            out.push((level, i, base, after));
        }
    }
}

/// Применение одной декали (П5b): покраска уровней меша на месте (П5d —
/// все уровни в радиусе удара, «Только LOD0» ограничивает базовым),
/// снепшот «было» — по первому заходу вершины-уровня за жест. GPU — один
/// рост поколения НА ВСЕ уровни (один перезалив буферов на декаль).
fn paint_dab(
    world: &mut World,
    drag: &mut BrushDrag,
    brush: BrushSettings,
    center: Vec3,
    radius_world: f32,
) {
    let model = world.instances[drag.object_index].instance.transform;
    let patches: Vec<(u32, u32, [f32; 4], [f32; 4])> = {
        let asset = world.meshes.asset(drag.mesh);
        let mut out = Vec::new();
        dab_vertices(
            0,
            &asset.cpu,
            &model,
            center,
            radius_world,
            &brush,
            &mut out,
        );
        if !brush.only_lod0 {
            for (k, lod) in asset.lods.iter().enumerate() {
                dab_vertices(
                    (k + 1) as u32,
                    &lod.cpu,
                    &model,
                    center,
                    radius_world,
                    &brush,
                    &mut out,
                );
            }
        }
        out
    };
    if patches.is_empty() {
        return;
    }
    for &(level, i, before, _) in &patches {
        // «Было» фиксировано первым заходом вершины за жест: повторные
        // декали по той же вершине снепшот не заменяют.
        drag.before
            .entry(StrokeVertex { level, vertex: i })
            .or_insert(before);
    }
    // Краска по уровням: группировка (уровень → [(вершина, цвет)]) в один
    // paint_levels — поколение растёт один раз на декаль.
    let mut by_level: BTreeMap<usize, Vec<(u32, [f32; 4])>> = BTreeMap::new();
    for (level, i, _, after) in patches {
        by_level.entry(level as usize).or_default().push((i, after));
    }
    let refs: BTreeMap<usize, &[(u32, [f32; 4])]> =
        by_level.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    if std::sync::Arc::make_mut(&mut world.meshes).paint_levels(drag.mesh, &refs) {
        world.touch();
    }
}

impl EditorSession {
    /// Нажатие ЛКМ в режиме кисти (П5b): старт жеста и первая декаль.
    /// Всегда съедает ЛКМ — выбор в этом жесте не растёт. Мимо геометрии —
    /// жест пустой: отпускание молча завершится.
    pub fn brush_press(&mut self, world: &mut World, click: (f32, f32), size: (u32, u32)) {
        self.brush_gesture += 1;
        let (fov, near, far) = world.view_params();
        let probe = world.probe(click, size, fov, near, far);
        if !probe.hit {
            return;
        }
        let object_index = probe.object_index;
        let (origin, _) = world.screen_ray(click, size, fov, near, far);
        let dist = origin.distance(probe.world);
        let radius_world = brush_world_radius(self.brush.radius_px, dist, fov, size.1 as f32);
        let mesh = world.instances[object_index].instance.mesh;
        let gesture = self.brush_gesture;
        let mut drag = BrushDrag {
            mesh,
            object_index,
            gesture,
            before: BTreeMap::new(),
            last_hit: Some(probe.world),
        };
        paint_dab(world, &mut drag, self.brush, probe.world, radius_world);
        self.brush_drag = Some(drag);
    }

    /// Движение курсора при активном мазке (П5b): декали по мировому
    /// отрезку от прошлого попадания до нового (шаг полрадиуса). Промах
    /// или чужой объект — мазок приостановлен до возврата в свой меш.
    pub fn brush_move(&mut self, world: &mut World, click: (f32, f32), size: (u32, u32)) {
        let Some(drag) = self.brush_drag.as_mut() else {
            return;
        };
        let (fov, near, far) = world.view_params();
        let probe = world.probe(click, size, fov, near, far);
        let mesh_of = world.instances[drag.object_index].instance.mesh;
        if !probe.hit || probe.object_index != drag.object_index || mesh_of != drag.mesh {
            drag.last_hit = None;
            return;
        }
        let (origin, _) = world.screen_ray(click, size, fov, near, far);
        let dist = origin.distance(probe.world);
        let radius_world = brush_world_radius(self.brush.radius_px, dist, fov, size.1 as f32);
        let brush = self.brush;
        match drag.last_hit {
            None => paint_dab(world, drag, brush, probe.world, radius_world),
            Some(last) => {
                // Отрезок прошлой точки к новой — декали с шагом полрадиуса.
                let seg = probe.world - last;
                let step = (radius_world * 0.5).max(1e-3);
                let n = ((seg.length() / step) as usize).max(1);
                for k in 1..=n {
                    paint_dab(
                        world,
                        drag,
                        brush,
                        last + seg * (k as f32 / n as f32),
                        radius_world,
                    );
                }
            }
        }
        drag.last_hit = Some(probe.world);
    }

    /// Отпускание ЛКМ кисти (П5b): завершение жеста — одна undo-команда
    /// со смиренными картами (см. push_paint_stroke). true — была покраска.
    pub fn brush_release(&mut self, world: &World) -> bool {
        let Some(drag) = self.brush_drag.take() else {
            return false;
        };
        if drag.before.is_empty() {
            return false;
        }
        // «Стало» снимается с текущего CPU-меша: краска уже применена.
        // Ключи — вершины с уровнем (П5d): цвет читается из своего уровня.
        let after: BTreeMap<StrokeVertex, [f32; 4]> = {
            let asset = world.meshes.asset(drag.mesh);
            drag.before
                .keys()
                .map(|&sv| {
                    let verts: &[[f32; 16]] = if sv.level == 0 {
                        &asset.cpu.vertices
                    } else {
                        &asset.lods[sv.level as usize - 1].cpu.vertices
                    };
                    let mut color = [0.0f32; 4];
                    color.copy_from_slice(&verts[sv.vertex as usize][12..16]);
                    (sv, color)
                })
                .collect()
        };
        self.push_paint_stroke(drag.mesh, drag.gesture, drag.before, after);
        // Гибридное состояние на диске (П5c): sidecar — за состоянием
        // библиотеки, конверсия/update .meta ложится на вотчер.
        if let Err(e) = world.sync_paint_sidecar(drag.mesh) {
            log::warn!("{e} — покраска останется session-only");
        }
        true
    }

    /// Обрыв мазка без undo-команды (П5b): потеря курсора/окна при
    /// активном жесте — краска остаётся на CPU, история не пишется.
    pub fn abort_brush_stroke(&mut self) {
        self.brush_drag = None;
    }
}

/// Прицел кисти (П5b): окружность по проекции мирового радиуса в точке
/// попадания луча; мимо — маленький крест. Сквозной слой, интеракции нет.
/// Вызывается только в режиме кисти вне Play; size_px — физический размер
/// окна. Над панелями/UI — отдача без рисунка.
pub(crate) fn cursor_ui(
    ctx: &Context,
    world: &World,
    session: &EditorSession,
    size_px: (u32, u32),
) {
    let Some(pos_pts) = ctx.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    if session.ui_rects.iter().any(|r| r.contains(pos_pts)) {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let click = (pos_pts.x * ppp, pos_pts.y * ppp);
    let (fov, near, far) = world.view_params();
    let probe = world.probe(click, size_px, fov, near, far);
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    // Корневой слой, отрисовка до ленты/док-панелей — под ними и под
    // окнами (см. gizmo_overlay_ui); отдельная Area легла бы НАД корневым.
    let mut p = ctx.layer_painter(egui::LayerId::background());
    p.set_clip_rect(screen);
    let p = &p;
    if !probe.hit {
        let c = egui::pos2(pos_pts.x, pos_pts.y);
        let stroke = egui::Stroke::new(1.5, crate::theme::GHOST);
        p.line_segment([c - egui::vec2(6.0, 0.0), c + egui::vec2(6.0, 0.0)], stroke);
        p.line_segment([c - egui::vec2(0.0, 6.0), c + egui::vec2(0.0, 6.0)], stroke);
        return;
    }
    let (origin, _) = world.screen_ray(click, size_px, fov, near, far);
    let dist = origin.distance(probe.world);
    let radius = brush_world_radius(session.brush.radius_px, dist, fov, size_px.1 as f32);
    let (_, view, proj) = world.camera(
        size_px.0.max(1) as f32 / size_px.1.max(1) as f32,
        fov,
        near,
        far,
    );
    let view_proj = proj * view;
    let dir = (probe.world - origin).normalize_or_zero();
    // Плоскость круга — перпендикулярно лучу (billboard-кольцо).
    let right = dir.cross(Vec3::Y).normalize_or_zero();
    let up = right.cross(dir).normalize_or_zero();
    const SEGMENTS: usize = 32;
    let mut points = Vec::with_capacity(SEGMENTS + 1);
    for k in 0..=SEGMENTS {
        let a = (k as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        let p_world = probe.world + (right * a.cos() + up * a.sin()) * radius;
        let clip4 = view_proj * p_world.extend(1.0);
        let px = (
            (clip4.x / clip4.w + 1.0) * 0.5 * size_px.0.max(1) as f32,
            (1.0 - clip4.y / clip4.w) * 0.5 * size_px.1.max(1) as f32,
        );
        points.push(egui::pos2(px.0 / ppp, px.1 / ppp));
    }
    p.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.5, crate::theme::ACCENT),
    ));
}

/// Цвет-пресет канала vertex paint: единица в канале R/G/B/A, нули в
/// остальных. Формат покраски не меняется (тот же blend_color): чистая
/// единица канала даёт доминирующую поверхность в `vertex_surface_weights`.
pub(crate) fn surface_preset_color(channel: usize) -> [f32; 4] {
    let mut color = [0.0f32; 4];
    color[channel.min(3)] = 1.0;
    color
}

/// Видимый цвет квадрата-пресета (sRGB-палитра, не линейный цвет кисти).
fn preset_swatch(channel: usize) -> egui::Color32 {
    match channel {
        0 => egui::Color32::from_rgb(220, 70, 70),
        1 => egui::Color32::from_rgb(80, 200, 95),
        2 => egui::Color32::from_rgb(85, 120, 235),
        _ => egui::Color32::from_rgb(175, 175, 175),
    }
}

/// Плавающее окно «Кисть» (П5b): настройки краски. Показывается в режиме
/// кисти; крестик — выход в инструмент выбора. `world` нужен только для
/// подписей пресетов R/G/B/A (каналы → project.vertex_surfaces).
pub(crate) fn panel_ui(ctx: &Context, world: &crate::world::World, session: &mut EditorSession) {
    if session.tool != Tool::Brush {
        return;
    }
    let mut open = true;
    egui::Window::new("Кисть")
        .id(egui::Id::new(super::WIN_BRUSH))
        .open(&mut open)
        .default_size([280.0, 240.0])
        .show(ctx, |ui| {
            let brush = &mut session.brush;
            ui.horizontal(|ui| {
                ui.label("Режим");
                ui.radio_value(&mut brush.mode, BrushMode::Paint, "Красить");
                ui.radio_value(&mut brush.mode, BrushMode::Erase, "Стереть");
                ui.radio_value(&mut brush.mode, BrushMode::Multiply, "Умножить");
            });
            ui.horizontal(|ui| {
                ui.label("Цвет");
                crate::editor::color_rgba(ui, &mut brush.color);
            });
            // Пресеты каналов vertex paint: подпись — поверхность проекта,
            // назначенная каналу в «Проект» → «Поверхности».
            ui.horizontal_wrapped(|ui| {
                ui.label("Пресеты");
                for channel in 0..4 {
                    let key = ["R", "G", "B", "A"][channel];
                    let name = world.project.vertex_surfaces[channel].as_str();
                    let text = if name.is_empty() {
                        key.to_string()
                    } else {
                        format!("{key} · {}", crate::sg_blackboard::clip_middle(name, 10))
                    };
                    let color = if channel == 2 {
                        egui::Color32::WHITE
                    } else {
                        egui::Color32::BLACK
                    };
                    let resp = ui
                        .add(
                            egui::Button::new(egui::RichText::new(text).small().color(color))
                                .fill(preset_swatch(channel)),
                        )
                        .on_hover_text(if name.is_empty() {
                            format!("{key}: канал без поверхности (задайте в «Проект»)")
                        } else {
                            format!("{key}: {name}")
                        });
                    if resp.clicked() {
                        brush.mode = BrushMode::Paint;
                        brush.color = surface_preset_color(channel);
                    }
                }
            });
            if world.project.vertex_surfaces.iter().all(String::is_empty) {
                ui.small("каналы не заданы — «Проект» → «Поверхности»");
            }
            ui.weak("пресеты также меняют RGB/альфу материала");
            ui.add(
                egui::Slider::new(&mut brush.radius_px, 4.0..=512.0)
                    .text("Радиус, px")
                    .integer(),
            );
            ui.add(egui::Slider::new(&mut brush.hardness, 0.0..=1.0).text("Жёсткость"));
            ui.add(egui::Slider::new(&mut brush.intensity, 0.0..=1.0).text("Интенсивность"));
            // П5d: тонкая работа прямо по базовому уровню крупного меша —
            // верхние уровни в радиусе удара не красятся.
            ui.add(egui::Checkbox::new(
                &mut brush.only_lod0,
                "Только уровень 0",
            ));
            ui.separator();
            ui.label(
                egui::RichText::new("ЛКМ — красить, P — кисть/выбор")
                    .weak()
                    .small(),
            );
        });
    if !open {
        // Крестик — выход из режима кисти (инструмент закрывает своё окно).
        session.tool = Tool::Select;
    }
}

#[cfg(test)]
mod tests {
    use crate::editor::{test_session, Command};
    use glam::vec3;

    use super::*;

    const FOV: f32 = 50.0;
    const SIZE: (u32, u32) = (1280, 720);
    const CENTER: (f32, f32) = (640.0, 360.0);

    /// Вес кисти: plateau до ядра, гладкий спад, ноль за радиусом.
    #[test]
    fn weight_shapes_by_hardness() {
        // Жёсткая: внутри ядра (98% радиуса) — ровно 1, дальше — спад.
        assert_eq!(brush_weight(0.0, 100.0, 0.98), 1.0);
        assert_eq!(brush_weight(97.0, 100.0, 0.98), 1.0);
        let edge = brush_weight(99.0, 100.0, 0.98);
        assert!(
            edge > 0.0 && edge < 1.0,
            "между ядром и краем — гладкий спад: {edge}"
        );
        assert_eq!(brush_weight(100.0, 100.0, 0.98), 0.0);
        // Мягкая: у центра спад уже пошёл (плавная граница).
        let soft_mid = brush_weight(50.0, 100.0, 0.0);
        let soft_near = brush_weight(2.0, 100.0, 0.0);
        assert!(soft_near > soft_mid, "спад начинается от центра");
        assert_eq!(
            soft_mid,
            1.0 - 0.5 * 0.5 * (3.0 - 1.0),
            "formула smoothstep"
        );
        // Мягкая на границе — ноль; отрицательные дистанции безопасны.
        assert_eq!(brush_weight(100.0, 100.0, 0.0), 0.0);
        assert_eq!(brush_weight(150.0, 100.0, 0.5), 0.0);
        assert_eq!(brush_weight(-1.0, 100.0, 0.5), 0.0);
    }

    /// Радиус кисти в мире: ровно по 2·d·tan(fov/2)·px/height.
    #[test]
    fn world_radius_scales_with_distance() {
        let r_near = brush_world_radius(60.0, 2.0, FOV, 720.0);
        let r_far = brush_world_radius(60.0, 8.0, FOV, 720.0);
        assert!((r_far - r_near * 4.0).abs() < 1e-4, "линейный рост с d");
        assert_eq!(brush_world_radius(60.0, 0.0, FOV, 720.0), 0.0);
        assert_eq!(brush_world_radius(0.0, 3.0, FOV, 720.0), 0.0);
    }

    /// Сведение вершинного цвета: покраска/умножение/стирание weighed.
    #[test]
    fn blend_modes() {
        let white = [1.0, 1.0, 1.0, 1.0];
        let red = [1.0, 0.25, 0.1, 1.0];
        // Полной силой красим — цвет кисти (с допуском float).
        let full = blend_color(BrushMode::Paint, &white, &red, 1.0);
        assert!(
            full.iter()
                .zip(red.iter())
                .all(|(a, b)| (a - b).abs() < 1e-5),
            "полный вес — цвет кисти: {full:?}"
        );
        // Вполовину — halfway (вес действует на все каналы).
        let half = blend_color(BrushMode::Paint, &white, &red, 0.5);
        assert!(
            (half[1] - 0.625).abs() < 1e-5 && (full[1] - red[1]).abs() < 1e-5,
            "половинный спад: {half:?}"
        );
        // Умножение: белый × красный = красный, альфа не тронута.
        let mul = blend_color(BrushMode::Multiply, &white, &red, 1.0);
        assert_eq!(mul, red, "белый фон прям под умножением");
        let mul_half = blend_color(BrushMode::Multiply, &[0.8, 0.8, 0.8, 0.7], &red, 0.5);
        assert!((mul_half[3] - 0.7).abs() < 1e-5, "альфа нетронута");
        // Стирание: к чистому белому фону.
        let erase = blend_color(BrushMode::Erase, &red, &red, 1.0);
        assert_eq!(erase, [1.0, 1.0, 1.0, 1.0]);
    }

    /// Слияние мазков одного жеста: одна команда, преждение цвета
    /// сохраняются, «стало» перезаписывается последним.
    #[test]
    fn push_paint_stroke_merges_gesture() {
        let mut session = test_session();
        let mesh = graphon_render::mesh::MeshId::CUBE;
        let v = |level: u32, vertex: u32| StrokeVertex { level, vertex };
        session.push_paint_stroke(
            mesh,
            1,
            BTreeMap::from([(v(0, 0), white())]),
            BTreeMap::from([(v(0, 0), red())]),
        );
        session.push_paint_stroke(
            mesh,
            1,
            BTreeMap::from([(v(0, 3), white())]),
            BTreeMap::from([(v(0, 0), red())]),
        );
        assert_eq!(session.undo.len(), 1, "мазки одного жеста — одна команда");
        assert!(session.redo.is_empty());
        // Другой жест — отдельная команда.
        session.push_paint_stroke(
            mesh,
            2,
            BTreeMap::from([(v(0, 3), white())]),
            BTreeMap::from([(v(0, 3), red())]),
        );
        assert_eq!(session.undo.len(), 2);
        if let Command::PaintStroke {
            before,
            after,
            gesture,
            ..
        } = &session.undo[0]
        {
            assert_eq!(*gesture, 1);
            assert!(
                before.contains_key(&v(0, 0)) && before.contains_key(&v(0, 3)),
                "ключи — вершины уровня 0"
            );
            assert!(after.contains_key(&v(0, 0)), "мерж сохраняет «стало»");
        } else {
            panic!("вершина истории — PaintStroke");
        }
        // Уровни не сливаются: ключ (уровень, вершина) различает уровни (П5d).
        session.push_paint_stroke(
            mesh,
            3,
            BTreeMap::from([(v(1, 0), white())]),
            BTreeMap::from([(v(1, 0), red())]),
        );
        if let Command::PaintStroke { before, .. } = session.undo.last().unwrap() {
            assert!(
                before.contains_key(&v(1, 0)) && !before.contains_key(&v(0, 0)),
                "ключ с уровнем различает вершины уровней"
            );
        } else {
            panic!("вершина истории — PaintStroke");
        }
    }

    fn white() -> [f32; 4] {
        [1.0, 1.0, 1.0, 1.0]
    }

    fn red() -> [f32; 4] {
        [1.0, 0.25, 0.1, 1.0]
    }

    /// Полный жест кисти (П5b) в процедурном мире: покраска куба, undo —
    /// возврат к белому, Erase — к белому после покраски.
    #[test]
    fn stroke_paint_then_undo_restores() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15; // прыгающий куб уводится из центра кадра
        world.update(1.0 / 60.0);
        // Взгляд по -Z ровно на куб (инстанс 1) — как в probe-тестах.
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));
        let mut session = test_session();
        // Широкая кисть (макс 512px ≈ 3.3 мир.ед. на дистанции куба):
        // покраска гарантирует заход в вершины с шагом ±0.5 по грани.
        session.brush.radius_px = 512.0;
        session.brush.hardness = 0.5;
        session.brush.color = [1.0, 0.25, 0.1, 1.0];

        session.brush_press(&mut world, CENTER, SIZE);
        assert!(
            session.brush_drag.is_some(),
            "луч в центр попадает в куб — мазок начат"
        );
        let mesh = session.brush_drag.as_ref().unwrap().mesh;
        assert_eq!(mesh, world.instances[1].instance.mesh, "целевой меш — куб");
        let painted = world
            .meshes
            .asset(mesh)
            .cpu
            .vertices
            .iter()
            .any(|v| v[13] < 0.9);
        assert!(painted, "есть покрашенные вершины");

        session.brush_release(&world);
        assert!(session.brush_drag.is_none());
        assert_eq!(session.undo.len(), 1, "жест — одна undo-команда");
        // Undo возвращает белый у всех вершин куба.
        let cmd = session.undo.pop().unwrap();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo покраски применён");
        assert!(
            world
                .meshes
                .asset(mesh)
                .cpu
                .vertices
                .iter()
                .all(|v| v[12..16] == graphon_render::mesh::VERTEX_COLOR_WHITE),
            "undo вернул белый фон кубу"
        );
    }

    /// Меш с двумя уровнями LOD (П5d), вставленный в мир вручную.
    /// Уровень 0 — треугольник в центре кадра, уровень 1 — треугольник с
    /// другой геометрией (позиции уровней не совпадают).
    fn lod_test_world() -> crate::world::World {
        use graphon_render::mesh::{LoadedMesh, MeshLod, MeshSurface};
        let mut world = crate::world::World::new();
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        let base = graphon_render::mesh::CpuMesh {
            vertices: gen_test_quad(),
            indices: vec![0, 1, 2],
        };
        let lod1 = graphon_render::mesh::CpuMesh {
            vertices: gen_test_quad_lod1(),
            indices: vec![0, 1, 2],
        };
        let mesh_id = std::sync::Arc::make_mut(&mut world.meshes).push_full(
            "paint_lod_test".into(),
            LoadedMesh {
                cpu: base,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces: vec![MeshSurface {
                    name: "а".into(),
                    first_index: 0,
                    index_count: 3,
                }],
                lods: vec![MeshLod {
                    name: "paint_lod_test_LOD1".into(),
                    cpu: lod1,
                    surfaces: Vec::new(),
                }],
                cols: Vec::new(),
            },
        );
        // Дефолтные инстансы (земля, прыгающий куб) перекрывают луч —
        // в hit-тесте остаётся только меш с уровнями.
        world.instances.clear();
        lod_test_world_instance(&mut world, mesh_id);
        // Луч в ИНТЕРЬЕР треугольника уровня 0 (запас от边缘): точка
        // v0 + a·(v1−v0) + b·(v2−v0) при a=0.3, b=0.35 — (0.3, 1.11, 0.39).
        world.set_free_camera(vec3(0.3, 1.1125, 5.0), vec3(0.3, 1.1125, 0.39));
        world
    }

    /// Инстанс под тестовый LOD-ассет (шаблон мира: материал по умолчанию).
    fn lod_test_world_instance(world: &mut crate::world::World, mesh: MeshId) {
        use crate::world::{MeshInstance, WorldObject};
        world.instances.push(WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: crate::scene::new_scene_id(),
            name: "Кисть-LOD".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: Mat4::IDENTITY,
            instance: MeshInstance {
                lod_override: None,
                mesh,
                transform: Mat4::IDENTITY,
                prev_transform: Mat4::IDENTITY,
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                sg_params: std::collections::BTreeMap::new(),
                material_params: std::collections::BTreeMap::new(),
                material_asset: 0,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            enabled: true,

            canvas: None,
        });
    }

    /// Вершины уровня 0: треугольник вокруг точки взгляда (0, 0.85, 0).
    fn gen_test_quad() -> Vec<[f32; 16]> {
        let p = [
            (0.0, 0.85, 0.0),
            (1.0, 0.85, 0.6),
            (0.0, 1.6, 0.6),
            (-1.0, 0.85, 0.6),
        ];
        p.iter()
            .map(|(x, y, z)| {
                let mut v = [0.0f32; 16];
                v[0] = *x;
                v[1] = *y;
                v[2] = *z;
                v[12..16].copy_from_slice(&VERTEX_COLOR_WHITE);
                v
            })
            .collect()
    }

    /// Вершины уровня 1: вообще в другом месте (позади уровня 0) —
    /// попадание по ним решается только дистанцией от точки удара.
    fn gen_test_quad_lod1() -> Vec<[f32; 16]> {
        let p = [
            (0.0, 0.85, -0.8),
            (0.9, 0.85, -1.2),
            (0.0, 1.4, -1.2),
            (-0.9, 0.85, -1.2),
        ];
        p.iter()
            .map(|(x, y, z)| {
                let mut v = [0.0f32; 16];
                v[0] = *x;
                v[1] = *y;
                v[2] = *z;
                v[12..16].copy_from_slice(&VERTEX_COLOR_WHITE);
                v
            })
            .collect()
    }

    /// П5d: кисть красит ВСЕ уровни в радиусе удара — уровень 0 и уровень 1
    /// (позиции не совпадают), undo по уровням возвращает белый обоим;
    /// «Только уровень 0» ограничивает покраску базовым.
    #[test]
    fn stroke_paints_all_lods_and_toggles() {
        let v = |level: u32, vertex: u32| StrokeVertex { level, vertex };
        // ── Все уровни: both painted, undo restores both ──
        let mut world = lod_test_world();
        let mut session = test_session();
        session.brush.only_lod0 = false;
        session.brush.radius_px = 512.0;
        session.brush.hardness = 0.5;
        session.brush.color = red();

        session.brush_press(&mut world, CENTER, SIZE);
        let mesh = session.brush_drag.as_ref().unwrap().mesh;
        assert!(session.brush_drag.is_some(), "удар в центр — мазок начат");
        let asset = world.meshes.asset(mesh);
        let painted = |verts: &[[f32; 16]]| verts.iter().any(|c| c[13] < 0.9);
        let all_white = |verts: &[[f32; 16]]| verts.iter().all(|c| c[12..16] == VERTEX_COLOR_WHITE);
        assert!(painted(&asset.cpu.vertices), "LOD0 покрашен");
        assert!(
            painted(&asset.lods[0].cpu.vertices),
            "LOD1 покрашен в том же мазке"
        );
        eprintln!(
            "DEBUG: lod1 colors={:?}",
            asset.lods[0]
                .cpu
                .vertices
                .iter()
                .map(|c| c[12..16].to_vec())
                .collect::<Vec<_>>()
        );
        session.brush_release(&world);
        assert_eq!(session.undo.len(), 1);
        if let Command::PaintStroke { before, .. } = &session.undo[0] {
            assert!(
                before.keys().any(|k| *k == v(0, 0)),
                "ключ уровня 0 в истории"
            );
            assert!(
                before.keys().any(|k| k.level == 1),
                "ключ уровня 1 в истории"
            );
        } else {
            panic!("вершина истории — PaintStroke");
        }
        let cmd = session.undo.pop().unwrap();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo покраски применён");
        let asset = world.meshes.asset(mesh);
        assert!(all_white(&asset.cpu.vertices), "undo вернул белый LOD0");
        assert!(
            all_white(&asset.lods[0].cpu.vertices),
            "undo вернул белый LOD1"
        );

        // ── «Только уровень 0»: LOD1 в радиусе удара не красится ──
        let mut world = lod_test_world();
        let mut session = test_session();
        session.brush.only_lod0 = true;
        session.brush.radius_px = 512.0;
        session.brush.hardness = 0.5;
        session.brush.color = red();

        session.brush_press(&mut world, CENTER, SIZE);
        let mesh = session.brush_drag.as_ref().unwrap().mesh;
        let asset = world.meshes.asset(mesh);
        let painted = |verts: &[[f32; 16]]| verts.iter().any(|c| c[13] < 0.9);
        let all_white = |verts: &[[f32; 16]]| verts.iter().all(|c| c[12..16] == VERTEX_COLOR_WHITE);
        assert!(painted(&asset.cpu.vertices), "LOD0 покрашен");
        assert!(
            all_white(&asset.lods[0].cpu.vertices),
            "«Только LOD0»: уровень 1 белый"
        );
    }

    /// Пресеты каналов: каждый — ровно одна единица в своём канале, не
    /// белый sentinel vertex paint; формат покраски (blend_color) не менялся.
    #[test]
    fn surface_presets_are_single_channel() {
        for channel in 0..4 {
            let color = surface_preset_color(channel);
            assert_eq!(
                color.iter().position(|v| *v == 1.0),
                Some(channel),
                "доминирующий канал пресета {channel}: {color:?}"
            );
            assert_ne!(color, VERTEX_COLOR_WHITE, "пресет не белый sentinel");
            // Полный вес красит ровно в пресет — доминанта сохраняется.
            let painted = blend_color(BrushMode::Paint, &VERTEX_COLOR_WHITE, &color, 1.0);
            assert_eq!(painted, color);
        }
    }

    /// Страж окна «Кисть»: пресеты подписаны поверхностями проекта
    /// (project.vertex_surfaces) и клик по пресету ставит цвет канала.
    #[test]
    fn brush_panel_presets_follow_project_palette_headless() {
        let mut world = crate::world::World::new();
        world.project.vertex_surfaces =
            ["soil".into(), "grass".into(), "rock".into(), "sand".into()];
        let mut session = test_session();
        session.tool = Tool::Brush;
        session.brush.mode = BrushMode::Multiply;
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            ));
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| panel_ui(ctx, &world, session));
            full.textures_delta.clear();
            let mut texts = Vec::new();
            let mut places = Vec::new();
            for c in &full.shapes {
                if let egui::epaint::Shape::Text(t) = &c.shape {
                    texts.push(t.galley.job.text.clone());
                    places.push((
                        t.galley.job.text.clone(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    ));
                }
            }
            (texts, places)
        };
        // Первый прогон — sizing-пасс окна (ловушка №3).
        let _ = run(&mut session, vec![]);
        let (texts, places) = run(&mut session, vec![]);
        for needle in ["Пресеты", "R · soil", "G · grass", "B · rock", "A · sand"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из окна кисти: {texts:?}"
            );
        }
        let center = places
            .iter()
            .find(|(t, _)| t.contains("R · soil"))
            .map(|(_, r)| r.center())
            .expect("пресет R найден");
        let click = vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ];
        let _ = run(&mut session, click);
        assert_eq!(
            session.brush.color,
            surface_preset_color(0),
            "клик по пресету ставит цвет канала R"
        );
        assert_eq!(
            session.brush.mode,
            BrushMode::Paint,
            "пресет принудительно включает Paint"
        );
    }
}
