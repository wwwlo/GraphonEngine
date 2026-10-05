//! Панель «Частицы» (этап 17e): плавающее окно со списком партикл-систем,
//! параметрами выбранной и мини-редактором кривых MinMaxCurve.
//!
//! Шаблон — окно «Звук» (editor.rs): снимок «до» перед правками кадра,
//! `push_particles` со слиянием цепочек после выхода из mut-заёма. Список
//! + выбор — по образцу окна «Анимация» (anim_object). Данные, которые
//! нужны виджетам из мира (имена текстур), собираются ДО mut-заёма.

use glam::{Mat4, vec3};

use crate::editor::EditorSession;
use crate::particles::{
    ColorGradient, CurveKey, EmitterShape, GradientKey, MinMaxColor, MinMaxCurve,
    MAX_PARTICLES_PER_SYSTEM,
};
use crate::world::World;

/// Максимальное число ключей одной кривой (редактор ограничивает).
const MAX_KEYS: usize = 8;

const PARTICLES_SPEC: crate::editor::windows::DockSpec = crate::editor::windows::DockSpec {
    panel_id: "particles_dock",
    side: crate::editor::windows::DockSide::Right,
    panel_default: 300.0,
    panel_min: 200.0,
    win_width: 300.0,
    win_size: None,
    win_pos: Some([860.0, 380.0]),
    collapsible: false,
    pin: Some(("pin_particles", "Прикрепить «Частицы» (правый док)")),
};

/// Кадр панели из док-блока (этап 29): правый док, вызывается ДО любых
/// Areas. None — панель не прикреплена (или закрыта) и здесь не рисуется.
pub fn docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    crate::editor::docked_window_ui(&PARTICLES_SPEC, ui, session.particles_open, session.particles_docked, |ui| {
        body_ui(ui, world, session)
    })
}

/// Плавающее окно (этап 29) — из плавающей секции, после Areas.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(crate::editor::WIN_PARTICLES);
    let out = crate::editor::floating_window_ui(&PARTICLES_SPEC, ui, session.particles_open, session.particles_docked, crate::editor::WIN_PARTICLES, saved, |ui| {
        body_ui(ui, world, session)
    });
    if let Some(rect) = out.shown {
        session.capture_float_rect(crate::editor::WIN_PARTICLES, rect);
    }
    session.particles_open = out.open;
    if out.pin_dock_clicked {
        session.particles_docked = true;
    }
}

/// Тело панели — общее для дока и плавающего окна (этап 29).
fn body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    {
            let (_, alive) = world.particle_stats();
            ui.label(format!(
                "Систем {} (кап 16) · живых частиц {alive}",
                world.particles.len()
            ));

            // ─── Список систем ───────────────────────────────────────
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(world.particles.len() < 16, egui::Button::new("+ Система"))
                    .clicked()
                {
                    let (w, h) = session.browser.win_px;
                    session.spawn_particles_at(
                        world,
                        (w * 0.5, h * 0.5),
                        (w.max(1.0) as u32, h.max(1.0) as u32),
                    );
                }
                if let Some(idx) = session.particles_sel {
                    if ui.button("🗑 Удалить").clicked() {
                        session.delete_particles(world, idx);
                    }
                }
            });
            // Выбор мог отвалиться после удаления/загрузки сцены.
            session.particles_sel = session
                .particles_sel
                .filter(|i| *i < world.particles.len())
                .or_else(|| (!world.particles.is_empty()).then_some(0));
            for (i, p) in world.particles.iter().enumerate() {
                let label = match p.parent {
                    Some(host) => format!("{i} · {} ← id {host}", p.name),
                    None => format!("{i} · {}", p.name),
                };
                if ui
                    .selectable_label(session.particles_sel == Some(i), label)
                    .clicked()
                {
                    session.particles_sel = Some(i);
                }
            }

            let Some(idx) = session.particles_sel else { return };
            if idx >= world.particles.len() {
                return;
            }
            // Имена загруженных текстур (для ComboBox) — до mut-заёма.
            let texture_names: Vec<String> = (0..world.textures.len())
                .map(|i| world.textures.name_of(i as u32).to_string())
                .filter(|n| !n.starts_with("procedural:") && n != "white")
                .collect();

            // ─── Параметры выбранной ─────────────────────────────────
            let before = world.particles[idx].clone();
            let mut dirty = false;
            {
                let p = &mut world.particles[idx].params;

                ui.separator();
                egui::CollapsingHeader::new("Эмиссия")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Ёмкость");
                            dirty |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut p.capacity,
                                        1..=MAX_PARTICLES_PER_SYSTEM,
                                    )
                                    .logarithmic(true),
                                )
                                .changed();
                        });
                        dirty |= drag_f32(ui, "Частиц/с", &mut p.spawn_rate, 1.0);
                        dirty |= drag_u32(ui, "Выброс (burst)", &mut p.burst, 1);
                        dirty |= drag_f32(ui, "Длительность, с", &mut p.duration, 0.25);
                        dirty |= ui.checkbox(&mut p.looping, "Цикл").changed();
                        let space_before = p.space;
                        egui::ComboBox::from_id_salt("particles_space")
                            .selected_text(match p.space {
                                crate::particles::SimSpace::World => "мир",
                                crate::particles::SimSpace::Local => "локально",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut p.space,
                                    crate::particles::SimSpace::World,
                                    "мир (следы)",
                                );
                                ui.selectable_value(
                                    &mut p.space,
                                    crate::particles::SimSpace::Local,
                                    "локально (едет с хозяином)",
                                );
                            });
                        dirty |= p.space != space_before;
                    });

                egui::CollapsingHeader::new("Форма")
                    .default_open(true)
                    .show(ui, |ui| {
                        let (mut radius, mut extents, mut angle) = match p.shape {
                            EmitterShape::Point => (0.15, [0.25; 3], 12.0),
                            EmitterShape::Sphere { radius } => (radius, [0.25; 3], 12.0),
                            EmitterShape::Box { extents } => (0.15, extents, 12.0),
                            EmitterShape::Cone { radius, angle } => (radius, [0.25; 3], angle),
                        };
                        let mut kind = match p.shape {
                            EmitterShape::Point => 0,
                            EmitterShape::Sphere { .. } => 1,
                            EmitterShape::Box { .. } => 2,
                            EmitterShape::Cone { .. } => 3,
                        };
                        egui::ComboBox::from_id_salt("particles_shape")
                            .selected_text(match kind {
                                0 => "точка",
                                1 => "сфера",
                                2 => "бокс",
                                _ => "конус",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut kind, 0, "точка");
                                ui.selectable_value(&mut kind, 1, "сфера");
                                ui.selectable_value(&mut kind, 2, "бокс");
                                ui.selectable_value(&mut kind, 3, "конус");
                            });
                        p.shape = match kind {
                            0 => EmitterShape::Point,
                            1 => {
                                dirty |= drag_f32(ui, "Радиус", &mut radius, 0.05);
                                EmitterShape::Sphere { radius: radius.max(0.001) }
                            }
                            2 => {
                                dirty |= drag_vec3(ui, "Размеры", &mut extents, 0.05);
                                EmitterShape::Box { extents }
                            }
                            _ => {
                                dirty |= drag_f32(ui, "Радиус", &mut radius, 0.05);
                                dirty |= drag_f32(ui, "Угол°", &mut angle, 1.0);
                                EmitterShape::Cone {
                                    radius: radius.max(0.001),
                                    angle: angle.clamp(1.0, 170.0),
                                }
                            }
                        };
                    });

                egui::CollapsingHeader::new("Движение")
                    .default_open(true)
                    .show(ui, |ui| {
                        dirty |= curve_field(ui, "Скорость", "spd", &mut p.speed);
                        dirty |= drag_f32(ui, "Разброс", &mut p.spread, 0.02);
                        p.spread = p.spread.clamp(0.0, 1.0);
                        dirty |= curve_field(ui, "Время жизни, с", "life", &mut p.lifetime);
                        dirty |= drag_vec3(ui, "Гравитация", &mut p.gravity, 0.1);
                        dirty |= drag_f32(ui, "Демпфирование", &mut p.drag, 0.05);
                        p.drag = p.drag.max(0.0);
                    });

                egui::CollapsingHeader::new("Размер и вращение")
                    .show(ui, |ui| {
                        dirty |= curve_field(ui, "Размер", "size", &mut p.size);
                        dirty |= curve_field(
                            ui,
                            "Размер × время",
                            "sizeol",
                            &mut p.size_over_lifetime,
                        );
                        dirty |= curve_field(ui, "Угол (рад)", "rot", &mut p.rotation);
                        dirty |= curve_field(
                            ui,
                            "Вращение, рад/с",
                            "angvel",
                            &mut p.angular_velocity,
                        );
                        dirty |= drag_f32(ui, "Растяжка", &mut p.stretch, 0.05);
                        p.stretch = p.stretch.clamp(0.0, 4.0);
                    });

                egui::CollapsingHeader::new("Цвет")
                    .default_open(true)
                    .show(ui, |ui| {
                        dirty |= color_field(ui, "Стартовый", &mut p.start_color);
                        dirty |= gradient_field(
                            ui,
                            "По времени жизни",
                            &mut p.color_over_lifetime,
                        );
                    });

                egui::CollapsingHeader::new("Рендер")
                    .show(ui, |ui| {
                        let blend_before = p.blend;
                        egui::ComboBox::from_id_salt("particles_blend")
                            .selected_text(match p.blend {
                                crate::particles::ParticleBlend::Additive => "аддитивный",
                                crate::particles::ParticleBlend::Alpha => "альфа",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut p.blend,
                                    crate::particles::ParticleBlend::Additive,
                                    "аддитивный (искры/огонь)",
                                );
                                ui.selectable_value(
                                    &mut p.blend,
                                    crate::particles::ParticleBlend::Alpha,
                                    "альфа (дым, с сортировкой)",
                                );
                            });
                        dirty |= p.blend != blend_before;
                        dirty |= drag_f32(ui, "Мягкость (fade)", &mut p.soft, 0.02);
                        p.soft = p.soft.max(0.0);
                        // Текстура: белый/процедурная точка + загруженные PNG.
                        let mut chosen =
                            p.texture.clone().unwrap_or_else(|| String::new());
                        egui::ComboBox::from_id_salt("particles_tex")
                            .selected_text(if chosen.is_empty() {
                                "белый слой".to_string()
                            } else {
                                chosen.clone()
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut chosen, String::new(), "белый слой");
                                ui.selectable_value(
                                    &mut chosen,
                                    "procedural:soft".to_string(),
                                    "procedural:soft",
                                );
                                for name in &texture_names {
                                    ui.selectable_value(&mut chosen, name.clone(), name);
                                }
                            });
                        let new_tex = (!chosen.is_empty()).then_some(chosen);
                        if new_tex != p.texture {
                            p.texture = new_tex;
                            dirty = true;
                        }
                    });
            }
            if dirty {
                world.particles[idx].params.clamp();
                world.touch();
                session.push_particles(idx, before, world.particles[idx].clone());
            }

            // ─── Позиция (39: локальная — с родителем это offset) ──
            ui.separator();
            let before = world.particles[idx].clone();
            ui.label(if world.particles[idx].parent.is_some() {
                "Offset от родителя"
            } else {
                "Позиция (мир)"
            });
            let wp = world.particles[idx].local.w_axis.truncate();
            let mut pos_arr = [wp.x, wp.y, wp.z];
            if drag_vec3(ui, "XYZ", &mut pos_arr, 0.05) {
                world.particles[idx].local =
                    Mat4::from_translation(vec3(pos_arr[0], pos_arr[1], pos_arr[2]));
                world.recompute_hierarchy();
                world.touch();
                session.push_particles(idx, before, world.particles[idx].clone());
            }
    }
}

// ─── Поля кривых и градиентов ────────────────────────────────────────────

/// Универсальное поле MinMaxCurve: константа — число, «между двумя» —
/// пара чисел, кривые — редактор на Painter (перетаскиваемые ключи).
fn curve_field(ui: &mut egui::Ui, label: &str, id: &str, curve: &mut MinMaxCurve) -> bool {
    let mut dirty = false;
    ui.horizontal(|ui| {
        ui.label(label);
        match curve {
            MinMaxCurve::Constant(v) => {
                dirty |= drag_f32(ui, "", v, 0.05);
                if ui.small_button("±").on_hover_text("В пару min/max").clicked() {
                    *curve = MinMaxCurve::between(*v, *v);
                    dirty = true;
                }
            }
            MinMaxCurve::Between(a, b) => {
                dirty |= drag_f32(ui, "мин", a, 0.05);
                dirty |= drag_f32(ui, "макс", b, 0.05);
                if ui
                    .small_button("±")
                    .on_hover_text("В константу (среднее)")
                    .clicked()
                {
                    *curve = MinMaxCurve::constant((*a + *b) * 0.5);
                    dirty = true;
                }
            }
            MinMaxCurve::Curve { keys } => {
                dirty |= curve_editor(ui, id, false, keys, &mut Vec::new());
            }
            MinMaxCurve::BetweenCurves { a, b } => {
                dirty |= curve_editor(ui, id, true, a, b);
            }
        }
    });
    dirty
}

/// Мини-редактор кривой: нормализованная сетка, полилиния по ключам,
/// перетаскиваемые ключи (t по X, значение по Y), двойной клик по фону —
/// новый ключ, ПКМ по ключу — удалить (крайние несъёмные). Для «между
/// двумя кривыми» — переключатель А/Б и обе полилинии.
fn curve_editor(
    ui: &mut egui::Ui,
    id: &str,
    two_curves: bool,
    keys: &mut Vec<CurveKey>,
    keys_b: &mut Vec<CurveKey>,
) -> bool {
    let mut dirty = false;
    let mut active_b = false;
    if two_curves {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut active_b, false, "А");
            ui.selectable_value(&mut active_b, true, "Б");
        });
    }
    // Диапазон значений и полилинии обеих кривых — ДО мутабельного заёма
    // активной (target), иначе borrow-конфликт с отрисовкой.
    let mut vmin = f32::MAX;
    let mut vmax = f32::MIN;
    for k in keys.iter().chain(keys_b.iter()) {
        vmin = vmin.min(k.1);
        vmax = vmax.max(k.1);
    }
    if vmax - vmin < 1e-4 {
        vmax = vmin + 1.0;
    }
    let (rect_full, resp) =
        ui.allocate_exact_size(egui::vec2(150.0, 64.0), egui::Sense::click_and_drag());
    let rect = rect_full.shrink(2.0);
    let to_px = |t: f32, v: f32| -> egui::Pos2 {
        let f = (v - vmin) / (vmax - vmin);
        egui::pos2(
            rect.left() + t.clamp(0.0, 1.0) * rect.width(),
            rect.bottom() - f * rect.height(),
        )
    };
    let poly_of = |ks: &[CurveKey]| -> Vec<egui::Pos2> {
        let mut sorted = ks.to_vec();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        sorted.iter().map(|k| to_px(k.0, k.1)).collect()
    };
    let pts_a = poly_of(keys);
    let pts_b = poly_of(keys_b);

    let target: &mut Vec<CurveKey> = if active_b { keys_b } else { keys };
    let painter = ui.painter();

    // Сетка: рамка + горизонтальная середина.
    painter.rect_stroke(
        rect.expand(2.0),
        2.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(90)),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [egui::pos2(rect.left(), rect.center().y), egui::pos2(rect.right(), rect.center().y)],
        egui::Stroke::new(0.5, egui::Color32::from_gray(60)),
    );

    // Полилинии (кусочно-линейно — та же форма, что eval).
    let col_a = crate::theme::ACCENT;
    let col_b = egui::Color32::from_rgb(0xff, 0xa0, 0x38);
    if pts_a.len() >= 2 {
        painter.add(egui::Shape::line(pts_a.clone(), egui::Stroke::new(1.5, col_a)));
    } else if let Some(p) = pts_a.first() {
        painter.circle_filled(*p, 2.5, col_a);
    }
    if two_curves && pts_b.len() >= 2 {
        painter.add(egui::Shape::line(pts_b, egui::Stroke::new(1.5, col_b)));
    }

    // Ключи активной кривой: драг (Y всегда, X — кроме крайних), ПКМ — удалить.
    let mut sorted_idx: Vec<usize> = (0..target.len()).collect();
    sorted_idx.sort_by(|&i, &j| target[i].0.total_cmp(&target[j].0));
    let mut drags: Vec<(usize, f32, f32)> = Vec::new();
    for (rank, &ki) in sorted_idx.iter().enumerate() {
        let k = target[ki];
        let center = to_px(k.0, k.1);
        let krect = egui::Rect::from_center_size(center, egui::vec2(12.0, 12.0));
        let kid = egui::Id::new((id, "pkey", active_b, rank));
        let kresp = ui.interact(krect, kid, egui::Sense::click_and_drag());
        painter.circle_filled(center, 3.0, if active_b { col_b } else { col_a });
        if kresp.dragged() {
            if let Some(pos) = kresp.interact_pointer_pos() {
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                let v = (rect.bottom() - pos.y) / rect.height();
                let v = vmin + v.clamp(0.0, 1.0) * (vmax - vmin);
                // Крайние ключи зафиксированы по t (0 и 1) — иначе
                // полилиния выворачивается.
                let t = if rank == 0 {
                    0.0
                } else if rank == sorted_idx.len() - 1 {
                    1.0
                } else {
                    t
                };
                drags.push((ki, t, v));
            }
        }
        if kresp.secondary_clicked()
            && target.len() > 2
            && rank != 0
            && rank != sorted_idx.len() - 1
        {
            drags.push((ki, f32::NAN, 0.0)); // маркер удаления
        }
    }
    for (ki, t, v) in drags {
        if t.is_nan() {
            target.remove(ki);
        } else {
            target[ki] = CurveKey(t, v);
        }
        dirty = true;
    }

    // Двойной клик по фону — добавить ключ в точку клика.
    if resp.double_clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if rect.contains(pos) && target.len() < MAX_KEYS {
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.02, 0.98);
                let v = (rect.bottom() - pos.y) / rect.height();
                let v = vmin + v.clamp(0.0, 1.0) * (vmax - vmin);
                target.push(CurveKey(t, v));
                dirty = true;
            }
        }
    }
    dirty
}

/// Стартовый цвет: константа или «между двумя» (color-picker'ы RGBA).
fn color_field(ui: &mut egui::Ui, label: &str, color: &mut MinMaxColor) -> bool {
    let mut dirty = false;
    ui.label(label);
    match color {
        MinMaxColor::Single(c) => {
            dirty |= color_rgba(ui, c);
            if ui.small_button("±").on_hover_text("В пару цветов").clicked() {
                *color = MinMaxColor::Two(*c, *c);
                dirty = true;
            }
        }
        MinMaxColor::Two(a, b) => {
            ui.label("мин");
            dirty |= color_rgba(ui, a);
            ui.label("макс");
            dirty |= color_rgba(ui, b);
            if ui.small_button("±").on_hover_text("В один цвет").clicked() {
                *color = MinMaxColor::Single(*a);
                dirty = true;
            }
        }
    }
    dirty
}

/// RGBA color-picker (линейное хранение ↔ sRGB отображение, как у огней).
fn color_rgba(ui: &mut egui::Ui, rgba: &mut [f32; 4]) -> bool {
    let mut c = egui::Color32::from_rgba_unmultiplied(
        (srgb(rgba[0]) * 255.0) as u8,
        (srgb(rgba[1]) * 255.0) as u8,
        (srgb(rgba[2]) * 255.0) as u8,
        (rgba[3].clamp(0.0, 1.0) * 255.0) as u8,
    );
    if ui.color_edit_button_srgba(&mut c).changed() {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        *rgba = [
            lin(r as f32 / 255.0),
            lin(g as f32 / 255.0),
            lin(b as f32 / 255.0),
            a as f32 / 255.0,
        ];
        return true;
    }
    false
}

/// Градиент по времени жизни: ключи (t + цвет), добавление/удаление.
fn gradient_field(ui: &mut egui::Ui, label: &str, g: &mut ColorGradient) -> bool {
    let mut dirty = false;
    ui.label(label);
    let n = g.keys.len();
    let mut remove: Option<usize> = None;
    for (i, key) in g.keys.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("{i} · t"));
            dirty |= drag_f32(ui, "", &mut key.t, 0.05);
            key.t = key.t.clamp(0.0, 1.0);
            dirty |= color_rgba(ui, &mut key.color);
            if n > 1 && ui.small_button("−").on_hover_text("Убрать ключ").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        g.keys.remove(i);
        dirty = true;
    }
    if n < MAX_KEYS && ui.small_button("+ ключ").clicked() {
        let t = g.keys.last().map(|k| (k.t + 0.25).min(1.0)).unwrap_or(1.0);
        g.keys.push(GradientKey { t, color: [1.0; 4] });
        g.keys.sort_by(|a, b| a.t.total_cmp(&b.t));
        dirty = true;
    }
    dirty
}

// ─── Хелперы (локальные копии editor.rs — те же правила sRGB) ───────────

fn drag_f32(ui: &mut egui::Ui, label: &str, value: &mut f32, speed: f32) -> bool {
    let r = if label.is_empty() {
        ui.add(egui::DragValue::new(value).speed(speed))
    } else {
        ui.add(egui::DragValue::new(value).speed(speed).prefix(format!("{label} ")))
    };
    r.changed()
}

fn drag_u32(ui: &mut egui::Ui, label: &str, value: &mut u32, speed: u32) -> bool {
    ui.add(
        egui::DragValue::new(value)
            .speed(speed as f64)
            .prefix(format!("{label} ")),
    )
    .changed()
}

fn drag_vec3(ui: &mut egui::Ui, label: &str, v: &mut [f32; 3], speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(&mut v[0]).speed(speed).prefix("x ")).changed();
        changed |= ui.add(egui::DragValue::new(&mut v[1]).speed(speed).prefix("y ")).changed();
        changed |= ui.add(egui::DragValue::new(&mut v[2]).speed(speed).prefix("z ")).changed();
    });
    changed
}

fn srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn lin(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// sRGB ↔ lin round-trip (панель показывает байты, мир хранит linear).
    #[test]
    fn color_convert_round_trip() {
        for i in 0..=16 {
            let lin_v = i as f32 / 16.0;
            let back = lin(srgb(lin_v));
            assert!((back - lin_v).abs() < 1.0 / 255.0, "{lin_v} → {back}");
        }
    }

    /// Пустой градиент — непрозрачный белый: нейтральный цвет не ломает
    /// эффект, пока автор не добавил ключи.
    #[test]
    fn default_gradient_is_white() {
        let g = ColorGradient::default();
        assert_eq!(g.eval(0.5), [1.0; 4]);
    }
}
