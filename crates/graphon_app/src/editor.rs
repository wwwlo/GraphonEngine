//! Редакторский UI (этап 2): egui-панель поверх кадра.
//!
//! Тред-модель под render-driven цикл: [`egui::Context`] и
//! [`egui_winit::State`] живут на главном потоке (туда приходят winit-события
//! и там же строится панель из состояния мира), готовые треугольники
//! (tessellation) улетают в рендер-поток через `Job::Frame` как owned-данные
//! ([`UiFrame`]) и рисуются `egui_wgpu::Renderer` поверх сцены тем же
//! порядком submission'ов — одним submit'ом на свой encoder.
//!
//! Гейтинг ввода: события сначала проходят через панель — клик по окну UI
//! съедается и не доходит до захвата камеры. Клавиатура гейтится только при
//! реальном фокусе ввода (`egui_wants_keyboard_input` — понадобится с
//! текстовыми полями инспектора в этапе 3); сами Key-события в egui пока не
//! пропускаются вовсе (`raw.events.retain`): иначе Tab двигал бы фокус по
//! кнопкам панели, а Space/Enter нажимали бы сфокусированную кнопку.

use egui::{Context, ViewportId};
use egui_winit::State;
use glam::Vec3;
use winit::event::WindowEvent;
use winit::window::Window;

use crate::world::{FAR, FOV_DEG, NEAR, World, trs};

/// Готовые к отрисовке примитивы UI одного кадра: owned-данные (Send),
/// ничего не ссылается на Context/State главного потока.
pub struct UiFrame {
    /// Высокий DPI: физические пиксели на логический point.
    pub pixels_per_point: f32,
    /// Дельты текстур атласа шрифтов/иконок (обычно пуст после первого кадра).
    pub textures_delta: egui::TexturesDelta,
    /// Затесселированные примитивы с клип-прямоугольниками.
    pub primitives: Vec<egui::ClippedPrimitive>,
}

impl UiFrame {
    /// Суммарный размер данных UI (диагностика; примитивы обычно < 1 МБ).
    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }
}

/// Панель редактора: egui-контекст + мост ввода winit.
pub struct EditorUi {
    ctx: Context,
    state: State,
    /// Панель показана (F1 или крестик окна скрывают; Context жив всегда).
    pub visible: bool,
    /// Выделенный объект (индекс в World::instances) — выбор кликом по
    /// вьюпорту или строкой аутлайнера; пишет его и в snapshot.selected.
    pub selected: Option<usize>,
    /// Активный драг гизмо переноса (None — жеста нет).
    gizmo_drag: Option<GizmoDrag>,
    /// FPS главного цикла (экспоненциальное среднее — для панели).
    fps_ema: f32,
}

impl EditorUi {
    pub fn new(window: &Window) -> Self {
        let ctx = Context::default();
        let state = State::new(
            ctx.clone(),
            ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        Self { ctx, state, visible: true, selected: None, gizmo_drag: None, fps_ema: 0.0 }
    }

    /// Пропуск события через egui. Возвращает true, если событие съедено
    /// панелью (клик по окну UI, ввод в текстовое поле) — игре его отдавать
    /// нельзя. Клавиатура гейтится ТОЛЬКО при реальном фокусе ввода:
    /// egui-winit всегда съедает Tab («фокус первого элемента»), а Tab у
    /// игры — цикл debug-режимов.
    pub fn on_window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        let resp = self.state.on_window_event(window, event);
        match event {
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime { .. } => {
                self.ctx.egui_wants_keyboard_input()
            }
            _ => resp.consumed,
        }
    }

    /// Кадр UI: панель → FullOutput → треугольники. Вызывается каждый кадр
    /// главного цикла ДО extract — кнопки мутируют мир, изменения уходят в
    /// рендер уже этим кадром. `camera_grabbed` — курсор захвачен камерой:
    /// гизмо тогда скрывается (egui-указатель заморожен, драг невозможен, а
    /// ловушка драга съедала бы центр-клики выбора).
    pub fn build(
        &mut self,
        window: &Window,
        world: &mut World,
        dt: f32,
        camera_grabbed: bool,
    ) -> UiFrame {
        // FPS: экспоненциальное среднее, при первом кадре — сразу значение.
        let fps = if dt > 1e-5 { 1.0 / dt } else { 0.0 };
        self.fps_ema = if self.fps_ema <= 0.0 {
            fps
        } else {
            self.fps_ema + (fps - self.fps_ema) * 0.05
        };

        let mut raw = self.state.take_egui_input(window);
        // Панель без текстового ввода: клавиатура egui не нужна вовсе.
        // (Этап 3, инспектор: ослабить условие — пропускать Key-события,
        // когда живёт TextEdit.)
        raw.events.retain(|e| !matches!(e, egui::Event::Key { .. }));

        // Состояние драга гизмо вынесено в локальную переменную: замыкание
        // run_ui не может заимствовать self целиком (self.ctx занят).
        let mut gizmo_drag = self.gizmo_drag.take();
        let gizmo_idx = self.selected.filter(|i| *i < world.instances.len()).filter(|i| {
            // Анимированный (прыгун) не двигаем: update() перезаписывает
            // transform каждый кадр — драг был бы бесполезен.
            world.hopper_index != Some(*i)
        });

        let full = self.ctx.run_ui(raw, |ctx| {
            if !self.visible {
                return;
            }
            // Гизмо переноса — egui-слой под окнами (создаётся раньше панелей,
            // панели при перекрытии всегда забирают клики себе).
            if let Some(idx) = gizmo_idx.filter(|_| !camera_grabbed) {
                gizmo_ui(ctx, world, idx, &mut gizmo_drag);
            }
            egui::Window::new("GraphonEngine")
                .open(&mut self.visible)
                .collapsible(false)
                .default_width(280.0)
                .show(ctx, |ui| {
                    ui.label(format!("Сцена: «{}»", world.scene_name));
                    ui.label(format!(
                        "{:.0} fps · t {:.1} с · правка сцены {}",
                        self.fps_ema, world.time_s, world.scene_version
                    ));
                    ui.separator();

                    // Навигация debug-режимами — те же переходы, что Tab/B.
                    let (_, i, n) = world.debug_view.position();
                    ui.horizontal(|ui| {
                        if ui.button("◀").clicked() {
                            world.debug_view = world.debug_view.prev_in_category();
                        }
                        if ui.button("▶").clicked() {
                            world.debug_view = world.debug_view.next_in_category();
                        }
                        if ui.button("Группа ▶").clicked() {
                            world.debug_view = world.debug_view.next_category_first();
                        }
                        ui.label(format!(
                            "[{}/{}] {} · mode {}",
                            i + 1,
                            n,
                            world.debug_view.as_str(),
                            world.debug_view.mode()
                        ));
                    });
                    ui.separator();

                    ui.checkbox(&mut world.shadows_enabled, "Тени (N)");
                    ui.checkbox(&mut world.paused, "Пауза анимаций (Space)");
                    ui.checkbox(&mut world.pt_temporal_enabled, "Temporal PT (Y)");
                    ui.checkbox(&mut world.glass_enabled, "Стекло");
                    ui.checkbox(&mut world.ssr_enabled, "SSR");
                    if ui
                        .button(format!("Непрямое: {} (G)", world.gi_mode.name_ru()))
                        .clicked()
                    {
                        world.gi_mode = world.gi_mode.next();
                    }
                    ui.separator();

                    ui.label(format!(
                        "Объектов {} · огней {} · декалей {}",
                        world.instances.len(),
                        world.lights.len(),
                        world.decals.len()
                    ));
                    let p = world.camera_position();
                    ui.label(format!(
                        "Камера ({:.2}, {:.2}, {:.2}){}",
                        p.x,
                        p.y,
                        p.z,
                        if world.free_cam { " · свободная" } else { " · орбита" }
                    ));

                    ui.separator();
                    ui.small("ЛКМ — камера/выбор, WASD — полёт, F1 — панель");
                    ui.small("Tab/Shift+Tab — режим, B — группа, H — таблица");
                    ui.small("P — фото, T — серия, Esc — выход");
                });

            // Аутлайнер (этап 3): список объектов, клик — выделение.
            egui::Window::new("Объекты")
                .collapsible(false)
                .default_width(230.0)
                .default_pos([300.0, 24.0])
                .show(ctx, |ui| {
                    let row_h = ui.text_style_height(&egui::TextStyle::Body);
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show_rows(ui, row_h, world.instances.len(), |ui, range| {
                            for i in range {
                                let label = format!("[{}] {}", i, world.instances[i].name);
                                if ui
                                    .selectable_label(self.selected == Some(i), label)
                                    .clicked()
                                {
                                    self.selected = Some(i);
                                }
                            }
                        });
                });

            // Инспектор (этап 3): TRS + материал выделенного; правки
            // мутируют инстанс и двигают scene_version (сброс PT/GI).
            if let Some(idx) = self.selected {
                if idx >= world.instances.len() {
                    self.selected = None;
                } else {
                    egui::Window::new(format!("Инспектор [{}] ", idx))
                        .collapsible(false)
                        .default_width(260.0)
                        .show(ctx, |ui| inspect_object(ui, world, idx));
                }
            }
        });

        self.gizmo_drag = gizmo_drag;
        self.state.handle_platform_output(window, full.platform_output);
        let primitives = self.ctx.tessellate(full.shapes, full.pixels_per_point);
        UiFrame {
            pixels_per_point: full.pixels_per_point,
            textures_delta: full.textures_delta,
            primitives,
        }
    }
}

// ─── Гизмо переноса (этап 4) ────────────────────────────────────────────

/// Ручка гизмо: мировые оси (глобальный режим — предсказуемо для
/// yaw-повёрнутых объектов) + квад XZ-плоскости для переноски по земле.
#[derive(Clone, Copy, PartialEq, Debug)]
enum GizmoHandle {
    AxisX,
    AxisY,
    AxisZ,
    PlaneXz,
}

impl GizmoHandle {
    /// Ось переноса (у PlaneXz — нормаль плоскости, драг идёт своей математикой).
    fn axis(self) -> Vec3 {
        match self {
            GizmoHandle::AxisX => Vec3::X,
            GizmoHandle::AxisY => Vec3::Y,
            GizmoHandle::AxisZ => Vec3::Z,
            GizmoHandle::PlaneXz => Vec3::Y,
        }
    }

    fn stroke(self, hovered: bool) -> egui::Stroke {
        let (r, g, b) = match self {
            GizmoHandle::AxisX => (215, 60, 50),
            GizmoHandle::AxisY => (70, 200, 90),
            GizmoHandle::AxisZ => (70, 120, 235),
            GizmoHandle::PlaneXz => (235, 200, 70),
        };
        let brighten = |c: u8| c.saturating_add(if hovered { 40 } else { 0 });
        egui::Stroke::new(
            if hovered { 3.5 } else { 2.5 },
            egui::Color32::from_rgb(brighten(r), brighten(g), brighten(b)),
        )
    }
}

/// Длина стрелок и полуразмер квада — в мировых единицах.
const GIZMO_AXIS_LEN: f32 = 1.4;
const GIZMO_PLANE_HALF: f32 = 0.42;
/// Порог попадания в ось (физические пиксели).
const GIZMO_HIT_PX: f32 = 10.0;
/// Шаг снапа при зажатом Ctrl, мировых единиц.
const GIZMO_SNAP: f32 = 0.25;

/// Активный драг: состояние на весь жест (этап 5 превратит его в команду undo
/// «откуда — куда», пока драг просто пишет финальную позицию в инстанс).
struct GizmoDrag {
    handle: GizmoHandle,
    /// Позиция объекта на старте драга — точка отсчёта всех дельт.
    origin0: Vec3,
    yaw: f32,
    scale: Vec3,
}

/// Дельта вдоль оси из луча указателя: луч пересекает плоскость драга,
/// смещение точки пересечения проецируется на ось. Нормаль плоскости —
/// компонент направления камеры, ПОПЕРЕЧНЫЙ оси: плоскость содержит ось
/// и развёрнута лицом к камере. (Плоскость «ось + камера» не годится —
/// камера лежит в ней, и луч указателя не пересекает её вовсе.)
/// None — вырожденный луч.
fn axis_delta(ro: Vec3, rd: Vec3, origin0: Vec3, axis: Vec3) -> Option<f32> {
    let view_dir = (ro - origin0).normalize_or_zero();
    let n = (view_dir - view_dir.dot(axis) * axis).normalize_or_zero();
    if n.length_squared() < 1e-6 {
        return None;
    }
    let denom = rd.dot(n);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (origin0 - ro).dot(n) / denom;
    if t <= 0.0 {
        return None; // плоскость за камерой
    }
    let p = ro + rd * t;
    Some((p - origin0).dot(axis))
}

/// Дельта (dx, dz) для квада XZ: пересечение луча с горизонтальной
/// плоскостью y = origin0.y (перенос по земле без изменения высоты).
fn plane_xz_delta(ro: Vec3, rd: Vec3, origin0: Vec3) -> Option<(f32, f32)> {
    if rd.y.abs() < 1e-5 {
        return None;
    }
    let t = (origin0.y - ro.y) / rd.y;
    if t <= 0.0 {
        return None;
    }
    let p = ro + rd * t;
    Some((p.x - origin0.x, p.z - origin0.z))
}

/// Снап дельты к сетке при зажатом Ctrl.
fn snap(v: f32, enabled: bool) -> f32 {
    if enabled {
        (v / GIZMO_SNAP).round() * GIZMO_SNAP
    } else {
        v
    }
}

/// Мир → физические пиксели окна (None — точка за камерой). Та же развёртка
/// Y, что в probe (экранный Y вниз, NDC — вверх).
fn to_screen(vp: glam::Mat4, w: f32, h: f32, p: Vec3) -> Option<egui::Pos2> {
    let c = vp * p.extend(1.0);
    if c.w <= 1e-4 {
        return None;
    }
    let ndc = c.truncate() / c.w;
    Some(egui::pos2((ndc.x + 1.0) * 0.5 * w, (1.0 - ndc.y) * 0.5 * h))
}

/// Расстояние от точки до отрезка (px) — хит-тест оси.
fn dist_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    let t = if len2 < 1e-6 { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
    (p - (a + ab * t)).length()
}

/// Точка внутри выпуклого квада (кроссы всех рёбер одного знака).
fn point_in_quad(p: egui::Pos2, quad: &[egui::Pos2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = quad[i];
        let b = quad[(i + 1) % 4];
        let cross = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if cross.abs() < 1e-9 {
            continue;
        }
        let s = cross.signum();
        if sign == 0.0 {
            sign = s;
        } else if s != sign {
            return false;
        }
    }
    true
}

/// Гизмо переноса: рисование и интеракция в egui-слое. Хит-тест — в
/// экранных координатах (порог [`GIZMO_HIT_PX`]), драг — ray-plane
/// пересечение (луч через [`World::screen_ray`], тот же, что у пробы).
/// egui работает в points, вся гизмо-математика — в физических пикселях:
/// на границе умножаем/делим на pixels_per_point.
fn gizmo_ui(ctx: &egui::Context, world: &mut World, idx: usize, drag: &mut Option<GizmoDrag>) {
    let ppp = ctx.pixels_per_point();
    // egui 0.36: экранная область — Option в raw input (вьюпорт-модель).
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else { return; };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;

    let Some(obj) = world.instances.get(idx) else { return };
    let (origin, yaw, scale) = decompose_trs(obj.instance.transform);
    drop(obj);
    let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
    let vp = proj * view;

    // Экранная геометрия ручек (физические пиксели).
    let Some(origin_px) = to_screen(vp, w, h, origin) else { return };
    let ends = [
        (GizmoHandle::AxisX, to_screen(vp, w, h, origin + Vec3::X * GIZMO_AXIS_LEN)),
        (GizmoHandle::AxisY, to_screen(vp, w, h, origin + Vec3::Y * GIZMO_AXIS_LEN)),
        (GizmoHandle::AxisZ, to_screen(vp, w, h, origin + Vec3::Z * GIZMO_AXIS_LEN)),
    ];
    let plane_quad: Option<[egui::Pos2; 4]> = (|| {
        let s = GIZMO_PLANE_HALF;
        let corners = [
            origin + Vec3::new(-s, 0.0, -s),
            origin + Vec3::new(s, 0.0, -s),
            origin + Vec3::new(s, 0.0, s),
            origin + Vec3::new(-s, 0.0, s),
        ];
        let mut q = [egui::Pos2::ZERO; 4];
        for (i, c) in corners.iter().enumerate() {
            q[i] = to_screen(vp, w, h, *c)?;
        }
        Some(q)
    })();

    let pointer = ctx.input(|i| i.pointer.hover_pos().map(|p| p * ppp));
    let ctrl = ctx.input(|i| i.modifiers.ctrl);
    let dragging = drag.as_ref().map(|d| d.handle);

    // Хит-тест: оси приоритетнее квада; активный драг всегда подсвечен.
    let hovered = pointer.and_then(|p| {
        let mut best: Option<(f32, GizmoHandle)> = None;
        for (h, end) in ends {
            if let Some(end) = end {
                let d = dist_to_segment(p, origin_px, end);
                if d <= GIZMO_HIT_PX && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, h));
                }
            }
        }
        if best.is_none() {
            if let Some(q) = &plane_quad {
                if point_in_quad(p, q) {
                    best = Some((GIZMO_HIT_PX, GizmoHandle::PlaneXz));
                }
            }
        }
        best.map(|(_, h)| h)
    });
    let hovered = hovered.or(dragging);

    egui::Area::new(egui::Id::new("editor_gizmo"))
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let painter = ui.painter_at(screen);
            // Квад XZ — полупрозрачный, при ховере ярче.
            if let Some(q) = &plane_quad {
                let q_pts: Vec<egui::Pos2> = q.iter().map(|p| *p / ppp).collect();
                let active = hovered == Some(GizmoHandle::PlaneXz);
                let fill = if active {
                    egui::Color32::from_rgba_unmultiplied(235, 200, 70, 80)
                } else {
                    egui::Color32::from_rgba_unmultiplied(235, 200, 70, 36)
                };
                painter.add(egui::Shape::convex_polygon(q_pts, fill, GizmoHandle::PlaneXz.stroke(active)));
            }
            // Оси-стрелки.
            for (h, end) in ends {
                if let Some(end) = end {
                    let active = hovered == Some(h);
                    let stroke = h.stroke(active);
                    painter.line_segment([origin_px / ppp, end / ppp], stroke);
                    painter.circle_filled(end / ppp, if active { 5.0 } else { 4.0 }, stroke.color);
                }
            }
            painter.circle_filled(origin_px / ppp, 3.0, egui::Color32::WHITE);

            // Ловушка драга: аллоцируется при ховере ручки или во время
            // активного драга — egui держит взаимодействие за виджетом,
            // пока зажата кнопка, куда бы указатель ни уехал.
            if hovered.is_some() {
                let center = pointer.map_or(origin_px, |p| p) / ppp;
                let rect = egui::Rect::from_center_size(center, egui::vec2(32.0, 32.0));
                let resp = ui.allocate_rect(rect, egui::Sense::drag());
                if resp.drag_started() {
                    if let Some(h) = hovered {
                        *drag = Some(GizmoDrag { handle: h, origin0: origin, yaw, scale });
                    }
                }
                if resp.dragged() {
                    if let (Some(d), Some(p)) = (drag.as_mut(), pointer) {
                        let (ro, rd) =
                            world.screen_ray((p.x, p.y), (w as u32, h as u32), FOV_DEG, NEAR, FAR);
                        let new_pos = match d.handle {
                            GizmoHandle::PlaneXz => plane_xz_delta(ro, rd, d.origin0).map(|(dx, dz)| {
                                Vec3::new(
                                    d.origin0.x + snap(dx, ctrl),
                                    d.origin0.y,
                                    d.origin0.z + snap(dz, ctrl),
                                )
                            }),
                            h => axis_delta(ro, rd, d.origin0, h.axis())
                                .map(|delta| d.origin0 + h.axis() * snap(delta, ctrl)),
                        };
                        if let Some(new_pos) = new_pos {
                            let obj = &mut world.instances[idx];
                            obj.instance.transform = trs(new_pos, d.yaw, d.scale);
                            obj.instance.prev_transform = obj.instance.transform;
                            world.touch();
                        }
                    }
                }
                if resp.drag_stopped() {
                    // Этап 5: здесь ляжет команда undo (origin0 → текущая).
                    *drag = None;
                }
            }
        });
}

/// TRS-разбор матрицы мира: (позиция, yaw в радианах, масштаб).
///
/// Движок строит повороты только вокруг Y ([`trs`]), поэтому из полного
/// кватерниона достаётся только yaw (EulerRot::YXZ) — для всех сцен, собранных
/// из файла, это точное обратное преобразование.
pub fn decompose_trs(m: glam::Mat4) -> (Vec3, f32, Vec3) {
    let (scale, rot, pos) = m.to_scale_rotation_translation();
    // glam возвращает углы В ПОРЯДКЕ ИМЕНИ варианта: YXZ → (y, x, z).
    let (yaw, _, _) = rot.to_euler(glam::EulerRot::YXZ);
    (pos, yaw, scale)
}

/// Линейный канал → sRGB (для color picker egui, который оперирует
/// гамма-кодированными байтами).
fn lin2srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB → линейный канал (обратно).
fn srgb2lin(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Три DragValue в строке (поля Vec3). Возвращает true, если что-то менялось.
fn drag_vec3(ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(&mut v.x).speed(speed)).changed();
        changed |= ui.add(egui::DragValue::new(&mut v.y).speed(speed)).changed();
        changed |= ui.add(egui::DragValue::new(&mut v.z).speed(speed)).changed();
    });
    changed
}

/// Инспектор объекта: правки собираются на локальных копиях, применяются
/// одним &mut-заёмом мира (иначе borrow-конфликт с touch()).
fn inspect_object(ui: &mut egui::Ui, world: &mut World, idx: usize) {
    let Some(obj) = world.instances.get(idx) else { return };
    // Снимок состояния (MaterialSnapshot Copy — копия дешёвая).
    let name = obj.name.clone();
    let (mut pos, yaw, mut scale) = decompose_trs(obj.instance.transform);
    let mut yaw_deg = yaw.to_degrees();
    let mut mat = obj.instance.material;
    let mut transparent = obj.instance.transparent;
    let animated = world.hopper_index == Some(idx);
    drop(obj);

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_material = false;

    // Имя (переименование прыгуна не страшно: анимация живёт по индексу).
    let mut name_edit = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
    });

    // Трансформ: позиция, yaw (в градусах — авторская единица сцены), масштаб.
    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    ui.horizontal(|ui| {
        ui.label("Поворот Y°");
        dirty_transform |= ui.add(egui::DragValue::new(&mut yaw_deg).speed(1.0)).changed();
    });
    dirty_transform |= drag_vec3(ui, "Масштаб", &mut scale, 0.05);

    // Материал: albedo через sRGB-пикер (в мире — линейный), остальное —
    // числовые поля.
    ui.separator();
    ui.label("Материал");
    let mut albedo_srgb = [
        (lin2srgb(mat.albedo.x).clamp(0.0, 1.0) * 255.0).round() as u8,
        (lin2srgb(mat.albedo.y).clamp(0.0, 1.0) * 255.0).round() as u8,
        (lin2srgb(mat.albedo.z).clamp(0.0, 1.0) * 255.0).round() as u8,
    ];
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            dirty_material = true;
            mat.albedo = Vec3::new(
                srgb2lin(albedo_srgb[0] as f32 / 255.0),
                srgb2lin(albedo_srgb[1] as f32 / 255.0),
                srgb2lin(albedo_srgb[2] as f32 / 255.0),
            );
        }
    });
    dirty_material |= drag_f32(ui, "Шероховатость", &mut mat.roughness, 0.01);
    dirty_material |= drag_f32(ui, "Металличность", &mut mat.metalness, 0.01);
    dirty_material |= drag_f32(ui, "Emissive", &mut mat.emissive_intensity, 0.1);
    dirty_material |= drag_f32(ui, "Пропускание", &mut mat.transmission, 0.01);
    dirty_material |= drag_f32(ui, "IOR", &mut mat.ior, 0.01);
    if ui.checkbox(&mut mat.checker, "Шахматка").changed() {
        dirty_material = true;
    }
    if ui.checkbox(&mut transparent, "Прозрачный (стекло)").changed() {
        dirty_material = true;
    }
    if animated {
        ui.separator();
        ui.small("⚠ объект анимируется — transform перезаписывается каждый кадр");
    }

    // Применение: один &mut-заём, transform пересобирается целиком.
    if dirty_name || dirty_transform || dirty_material {
        let obj = &mut world.instances[idx];
        if dirty_name && !name_edit.trim().is_empty() {
            obj.name = name_edit;
        }
        if dirty_transform {
            let transform = trs(pos, yaw_deg.to_radians(), scale);
            obj.instance.transform = transform;
            obj.instance.prev_transform = transform;
        }
        if dirty_material {
            obj.instance.material = mat;
            obj.instance.transparent = transparent;
        }
        world.touch();
    }
}

/// Один DragValue для f32. Возвращает true при изменении.
fn drag_f32(ui: &mut egui::Ui, label: &str, v: &mut f32, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(v).speed(speed)).changed();
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::{
        UiFrame, axis_delta, decompose_trs, lin2srgb, plane_xz_delta, snap, srgb2lin, to_screen,
    };
    use crate::world::{FOV_DEG, World};
    use glam::Vec3;

    /// UiFrame пересекает границу потоков в Job::Frame — контракт Send
    /// фиксирую тестом: любой не-Send тип внутри egui-данных должен упасть
    /// здесь, а не в рендер-потоке.
    #[test]
    fn ui_frame_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<UiFrame>();
    }

    /// Пустой кадр (панель скрыта) признаётся пустым — рендер-поток
    /// пропускает отрисовку, но не текстуры.
    #[test]
    fn empty_ui_frame_detected() {
        let frame = UiFrame {
            pixels_per_point: 1.0,
            textures_delta: egui::TexturesDelta::default(),
            primitives: Vec::new(),
        };
        assert!(frame.is_empty());
    }

    /// TRS round-trip: compose → decompose восстанавливает (pos, yaw, scale)
    /// для трансформов, собранных trs() (движок строит только Y-повороты).
    #[test]
    fn trs_round_trip() {
        use crate::world::trs;
        let cases = [
            (Vec3::new(1.0, 2.0, 3.0), 0.6, Vec3::new(1.6, 1.6, 1.6)),
            (Vec3::new(-2.4, 1.0, 0.9), -0.4, Vec3::new(2.5, 2.5, 2.5)),
            (Vec3::ZERO, 0.0, Vec3::ONE),
        ];
        for (pos, yaw, scale) in cases {
            let m = trs(pos, yaw, scale);
            let (p2, y2, s2) = decompose_trs(m);
            assert!(p2.abs_diff_eq(pos, 1e-5), "pos: {p2:?} vs {pos:?}");
            assert!((y2 - yaw).abs() < 1e-4, "yaw: {y2} vs {yaw}");
            assert!(s2.abs_diff_eq(scale, 1e-5), "scale: {s2:?} vs {scale:?}");
        }
    }

    /// Линейный ↔ sRGB: круговой перевод укладывается в точность 8 бит
    /// (color picker показывает/принимает байты, в мире — линейный float).
    #[test]
    fn color_round_trip_within_8bit() {
        for i in 0..=16 {
            let lin = i as f32 / 16.0;
            let back = srgb2lin(lin2srgb(lin));
            assert!((back - lin).abs() < 1.0 / 255.0, "{lin} → {back}");
        }
    }

    /// Дельта оси: луч из (0,1,5) в точку (2,0,0) плоскости драга оси X —
    /// смещение ровно 2 по X.
    #[test]
    fn axis_delta_from_ray() {
        let ro = Vec3::new(0.0, 1.0, 5.0);
        let rd = Vec3::new(2.0, -1.0, -5.0).normalize();
        let delta = axis_delta(ro, rd, Vec3::ZERO, Vec3::X).expect("луч бьёт плоскость");
        assert!((delta - 2.0).abs() < 1e-4, "{delta}");
    }

    /// Луч, уходящий ОТ плоскости драга (пересечение позади камеры) — None.
    #[test]
    fn axis_delta_ray_away_is_none() {
        // Камера под землёй, луч вниз: плоскость драга за камерой.
        let ro = Vec3::new(0.0, -1.0, -5.0);
        let rd = Vec3::new(0.0, -1.0, 0.0);
        assert!(axis_delta(ro, rd, Vec3::ZERO, Vec3::X).is_none());
    }

    /// Квад XZ: луч (0,5,0) → (5,0,0) даёт дельту (5, 0).
    #[test]
    fn plane_xz_delta_from_ray() {
        let ro = Vec3::new(0.0, 5.0, 0.0);
        let rd = Vec3::new(1.0, -1.0, 0.0).normalize();
        let (dx, dz) = plane_xz_delta(ro, rd, Vec3::ZERO).expect("луч вниз бьёт землю");
        assert!((dx - 5.0).abs() < 1e-4, "dx {dx}");
        assert!(dz.abs() < 1e-4, "dz {dz}");
    }

    /// Снап: Ctrl — к сетке 0.25, без Ctrl — как есть.
    #[test]
    fn snap_only_with_ctrl() {
        assert!((snap(0.3, true) - 0.25).abs() < 1e-6);
        assert!((snap(0.62, true) - 0.5).abs() < 1e-6);
        assert!((snap(0.3, false) - 0.3).abs() < 1e-6);
    }

    /// Экранная проекция: точка, в которую смотрит камера, — центр экрана
    /// (согласованность развёртки с probe — иначе гизмо уедет с объекта).
    #[test]
    fn to_screen_projects_camera_target_to_center() {
        use crate::world::{FAR, NEAR};
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let (w, h) = (1280.0f32, 720.0f32);
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let px = to_screen(proj * view, w, h, world.camera_target).expect("цель перед камерой");
        assert!((px.x - w / 2.0).abs() < 0.5, "x: {}", px.x);
        assert!((px.y - h / 2.0).abs() < 0.5, "y: {}", px.y);
    }
}
