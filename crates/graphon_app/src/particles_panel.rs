//! Панель «Частицы» (этап 17e): плавающее окно со списком партикл-систем,
//! параметрами выбранной и мини-редактором кривых MinMaxCurve.
//!
//! Шаблон — окно «Звук» (editor.rs): снимок «до» перед правками кадра,
//! `push_particles` со слиянием цепочек после выхода из mut-заёма. Список
//! + выбор — по образцу окна «Анимация» (anim_object). Данные, которые
//! нужны виджетам из мира (имена текстур), собираются ДО mut-заёма.

use glam::{vec3, Mat4};

use crate::content_browser::{AssetKind, DragAsset};
use crate::curve::CurveAsset;
use crate::editor::inspector::{asset_pick_ui_labeled, PickChange};
use crate::editor::EditorSession;
use crate::particles::{
    EmitterShape, GradientParam, MinMaxColor, ScalarParam, MAX_PARTICLES_PER_SYSTEM,
};
use crate::scene::GesRef;
use crate::world::World;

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
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    let rect = crate::editor::docked_window_ui(
        &PARTICLES_SPEC,
        ui,
        session.particles_open,
        session.particles_docked,
        |ui| body_ui(ui, world, session),
    );
    session.particles_rect = rect;
    rect
}

/// Плавающее окно (этап 29) — из плавающей секции, после Areas.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(crate::editor::WIN_PARTICLES);
    let out = crate::editor::floating_window_ui(
        &PARTICLES_SPEC,
        ui,
        session.particles_open,
        session.particles_docked,
        crate::editor::WIN_PARTICLES,
        saved,
        |ui| body_ui(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(crate::editor::WIN_PARTICLES, rect);
        if !session.particles_docked {
            session.particles_rect = Some(rect);
        }
    }
    session.particles_open = out.open;
    if out.pin_dock_clicked {
        session.particles_docked = true;
    }
}

/// Поверхность окна «Частицы» (док или плавающее) в координатах экрана
/// прошлого кадра — цель DnD кривых из браузера. Релиз над ней дроп браузера
/// НЕ съедает: пикер поля кривой (рисуется ниже по кадру) забирает груз.
pub fn panel_surface(session: &EditorSession) -> Option<egui::Rect> {
    if !session.particles_open {
        return None;
    }
    session.particles_rect
}

/// Тело панели — общее для дока и плавающего окна (этап 29).
fn body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    {
        let (_, alive) = world.particle_stats();
        ui.label(format!(
            "Систем {} из 16 · живых частиц {alive}",
            world.particles.len()
        ));

        // ─── Список систем ───────────────────────────────────────
        ui.separator();
        ui.horizontal(|ui| {
            let can_add = world.particles.len() < 16;
            let add = ui.add_enabled(can_add, egui::Button::new("+ Система"));
            let add = if can_add {
                add
            } else {
                add.on_hover_text("Достигнут лимит: 16 систем")
            };
            if add.clicked() {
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
                Some(host) => {
                    let host_name = world
                        .entity_name_of(host)
                        .unwrap_or_else(|| "удалённая сущность".into());
                    format!("{i} · {} ← {host_name}", p.name)
                }
                None => format!("{i} · {}", p.name),
            };
            if ui
                .selectable_label(session.particles_sel == Some(i), label)
                .clicked()
            {
                session.particles_sel = Some(i);
            }
        }

        let Some(idx) = session.particles_sel else {
            return;
        };
        if idx >= world.particles.len() {
            return;
        }
        // Имена загруженных текстур (для ComboBox) — до mut-заёма.
        let texture_names: Vec<String> = (0..world.textures.len())
            .map(|i| world.textures.name_of(i as u32).to_string())
            .filter(|n| !n.starts_with("procedural:") && n != "white")
            .collect();
        let data_texture_names: Vec<String> = (0..world.textures_data.len())
            .map(|i| world.textures_data.name_of(i as u32).to_string())
            .filter(|n| !n.starts_with("procedural:") && n != "white")
            .collect();

        // ─── Параметры выбранной ─────────────────────────────────
        let before = world.particles[idx].clone();
        // Библиотека .gecv для превью пикеров (дискретный заём — поле мира
        // независимо от params выбранной системы).
        let curves = &world.curves;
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
                                egui::Slider::new(&mut p.capacity, 1..=MAX_PARTICLES_PER_SYSTEM)
                                    .logarithmic(true),
                            )
                            .changed();
                    });
                    dirty |= drag_f32(ui, "Частиц/с", &mut p.spawn_rate, 1.0);
                    dirty |= drag_u32(ui, "Выброс, шт", &mut p.burst, 1);
                    dirty |= drag_f32(ui, "Длительность, с", &mut p.duration, 0.25);
                    dirty |= ui.checkbox(&mut p.looping, "Цикл").changed();
                    let space_before = p.space;
                    egui::ComboBox::from_id_salt("particles_space")
                        .selected_text(match p.space {
                            crate::particles::SimSpace::World => "Мир",
                            crate::particles::SimSpace::Local => "Локально",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut p.space,
                                crate::particles::SimSpace::World,
                                "Мир (следы)",
                            );
                            ui.selectable_value(
                                &mut p.space,
                                crate::particles::SimSpace::Local,
                                "Локально (едет с хозяином)",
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
                            0 => "Точка",
                            1 => "Сфера",
                            2 => "Бокс",
                            _ => "Конус",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut kind, 0, "Точка");
                            ui.selectable_value(&mut kind, 1, "Сфера");
                            ui.selectable_value(&mut kind, 2, "Бокс");
                            ui.selectable_value(&mut kind, 3, "Конус");
                        });
                    p.shape = match kind {
                        0 => EmitterShape::Point,
                        1 => {
                            dirty |= drag_f32(ui, "Радиус", &mut radius, 0.05);
                            EmitterShape::Sphere {
                                radius: radius.max(0.001),
                            }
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
                    dirty |= curve_field(ui, session, curves, "Скорость", "spd", &mut p.speed);
                    dirty |= drag_f32(ui, "Разброс", &mut p.spread, 0.02);
                    p.spread = p.spread.clamp(0.0, 1.0);
                    dirty |= curve_field(
                        ui,
                        session,
                        curves,
                        "Время жизни, с",
                        "life",
                        &mut p.lifetime,
                    );
                    dirty |= drag_vec3(ui, "Гравитация", &mut p.gravity, 0.1);
                    dirty |= drag_f32(ui, "Демпфирование", &mut p.drag, 0.05);
                    p.drag = p.drag.max(0.0);
                });

            egui::CollapsingHeader::new("Размер и вращение").show(ui, |ui| {
                dirty |= curve_field(ui, session, curves, "Размер", "size", &mut p.size);
                dirty |= curve_field(
                    ui,
                    session,
                    curves,
                    "Размер × время",
                    "sizeol",
                    &mut p.size_over_lifetime,
                );
                dirty |= curve_field(ui, session, curves, "Угол, рад", "rot", &mut p.rotation);
                dirty |= curve_field(
                    ui,
                    session,
                    curves,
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
                        session,
                        curves,
                        "По времени жизни",
                        "colol",
                        &mut p.color_over_lifetime,
                    );
                });

            egui::CollapsingHeader::new("Рендер")
                .default_open(true)
                .show(ui, |ui| {
                    let blend_before = p.blend;
                    egui::ComboBox::from_id_salt("particles_blend")
                        .selected_text(match p.blend {
                            crate::particles::ParticleBlend::Additive => "Аддитивный",
                            crate::particles::ParticleBlend::Alpha => "Альфа",
                            crate::particles::ParticleBlend::Distortion => "Искажение",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut p.blend,
                                crate::particles::ParticleBlend::Additive,
                                "Аддитивный (искры/огонь)",
                            );
                            ui.selectable_value(
                                &mut p.blend,
                                crate::particles::ParticleBlend::Alpha,
                                "Альфа (дым, с сортировкой)",
                            );
                            ui.selectable_value(
                                &mut p.blend,
                                crate::particles::ParticleBlend::Distortion,
                                "Искажение (горячий воздух)",
                            );
                        });
                    dirty |= p.blend != blend_before;
                    dirty |= drag_f32(ui, "Мягкость краёв", &mut p.soft, 0.02);
                    p.soft = p.soft.max(0.0);
                    // Текстура: белый/процедурная точка + загруженные PNG.
                    // Внутренние ключи («procedural:soft») в подписях не
                    // светим — только человекочитаемые имена.
                    let tex_label = |key: &str| -> String {
                        match key {
                            "" => "Белый слой".into(),
                            "procedural:soft" => "Мягкая точка (процедурная)".into(),
                            other => other.into(),
                        }
                    };
                    let mut chosen = p.texture.clone().unwrap_or_else(|| String::new());
                    egui::ComboBox::from_id_salt("particles_tex")
                        .selected_text(tex_label(&chosen))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut chosen, String::new(), "Белый слой");
                            ui.selectable_value(
                                &mut chosen,
                                "procedural:soft".to_string(),
                                "Мягкая точка (процедурная)",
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

                    ui.horizontal(|ui| {
                        ui.label("Атлас");
                        dirty |= ui
                            .add(egui::DragValue::new(&mut p.flipbook_tiles[0]).prefix("X "))
                            .changed();
                        dirty |= ui
                            .add(egui::DragValue::new(&mut p.flipbook_tiles[1]).prefix("Y "))
                            .changed();
                    });

                    let data_label = |key: &str| {
                        if key.is_empty() {
                            "Нет / белая".to_string()
                        } else {
                            crate::sg_blackboard::clip_middle(
                                key.rsplit('/').next().unwrap_or(key),
                                28,
                            )
                        }
                    };
                    let mut normal = p.normal_texture.clone().unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label("Нормаль");
                        egui::ComboBox::from_id_salt("particles_normal_tex")
                            .selected_text(data_label(&normal))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut normal, String::new(), "Нет");
                                for name in &data_texture_names {
                                    ui.selectable_value(&mut normal, name.clone(), name);
                                }
                            });
                    });
                    let normal = (!normal.is_empty()).then_some(normal);
                    if normal != p.normal_texture {
                        p.normal_texture = normal;
                        dirty = true;
                    }
                    if p.normal_texture.is_some() {
                        dirty |= drag_f32(ui, "Сила нормали", &mut p.normal_strength, 0.02);
                    }

                    if p.blend == crate::particles::ParticleBlend::Distortion {
                        let mut distortion = p.distortion_texture.clone().unwrap_or_default();
                        ui.horizontal(|ui| {
                            ui.label("Маска искажения");
                            egui::ComboBox::from_id_salt("particles_distortion_tex")
                                .selected_text(data_label(&distortion))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut distortion,
                                        String::new(),
                                        "Белая маска",
                                    );
                                    for name in &data_texture_names {
                                        ui.selectable_value(&mut distortion, name.clone(), name);
                                    }
                                });
                            dirty |=
                                drag_f32(ui, "Сила искажения", &mut p.distortion_strength, 0.002);
                        });
                        let distortion = (!distortion.is_empty()).then_some(distortion);
                        if distortion != p.distortion_texture {
                            p.distortion_texture = distortion;
                            dirty = true;
                        }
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
        // Ленивый резолв ссылок .gecv (свежие выборы/DnD несут uid 0; сцены
        // нового формата не грузят кривые при открытии).
        resolve_curve_refs(world, session, idx);
        // Отпускание кривой НАД панелью, но мимо полей = отмена: гасим груз сами
        // (иначе «висит» до следующего драга — урок shader_graph_panel). Релиз
        // вне панели — браузерный drop_payload (следующий кадр) сам разберётся.
        if let Some(drag) = egui::DragAndDrop::payload::<DragAsset>(ui.ctx()) {
            if drag.kind == AssetKind::Curve && ui.input(|i| i.pointer.any_released()) {
                let over = session
                    .particles_rect
                    .zip(ui.input(|i| i.pointer.latest_pos()))
                    .is_some_and(|(r, pos)| r.contains(pos));
                if over {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                }
            }
        }
    }
}

// ─── Поля кривых и градиентов (пикеры .gecv) ─────────────────────────────

/// Исход строки выбора ассета: обновление внутри (Changed), просьба
/// открепить (Clear) или тишина.
enum AssetRowOutcome {
    Unchanged,
    Changed,
    Clear,
}

/// Скалярное поле частицы: константа/пара — inline-числа, ключевые кривые —
/// только ссылкой на .gecv (редактор ключей живёт в окне «Кривая»: клик по
/// превью или кнопка «✎»). DnD файла .gecv из браузера на превью назначает
/// полю ассет (груз жив на кадре релиза — egui гасит его лишь в конце
/// кадра, а браузерный drop_payload отработает на следующем кадре).
fn curve_field(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    curves: &std::collections::HashMap<u64, CurveAsset>,
    label: &str,
    id: &str,
    p: &mut ScalarParam,
) -> bool {
    let mut dirty = false;
    ui.label(label);
    // Режим поля. Legacy-варианты (inline-ключи старого формата) сюда не
    // доходят: пост-пасс загрузки сцены (World::migrate_particle_curves)
    // конвертировал их в Asset; оцениваются они inline, пока живы.
    let mut mode = match p {
        ScalarParam::Const(_) => 0u8,
        ScalarParam::Between(_, _) => 1,
        _ => 2,
    };
    let mode_before = mode;
    egui::ComboBox::from_id_salt((id, "mode"))
        .selected_text(match mode {
            0 => "Константа",
            1 => "Между min-макс",
            _ => "Ассет .gecv",
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut mode, 0, "Константа");
            ui.selectable_value(&mut mode, 1, "Между min-макс");
            ui.selectable_value(&mut mode, 2, "Ассет .gecv");
        });
    if mode != mode_before {
        *p = match (mode, &*p) {
            (0, ScalarParam::Between(a, b)) => ScalarParam::constant((*a + *b) * 0.5),
            (0, ScalarParam::Asset { .. }) => ScalarParam::constant(1.0),
            (1, ScalarParam::Const(v)) => ScalarParam::between(*v, *v),
            (1, _) => ScalarParam::between(1.0, 1.5),
            _ => ScalarParam::Asset {
                asset: GesRef {
                    uid: 0,
                    path: String::new(),
                },
            },
        };
        dirty = true;
    }
    match p {
        ScalarParam::Const(v) => {
            // Значения через локальные копии: замыкание не может держать
            // заём в поле и одновременно перезаписывать весь enum.
            let mut val = *v;
            let mut to_pair = false;
            ui.horizontal(|ui| {
                dirty |= drag_f32(ui, "", &mut val, 0.05);
                to_pair = ui
                    .small_button("±")
                    .on_hover_text("В пару min-макс")
                    .clicked();
            });
            if *v != val {
                *v = val;
                dirty = true;
            }
            if to_pair {
                *p = ScalarParam::between(val, val);
                dirty = true;
            }
        }
        ScalarParam::Between(a, b) => {
            let (mut lo, mut hi) = (*a, *b);
            let mut to_const = false;
            ui.horizontal(|ui| {
                dirty |= drag_f32(ui, "мин", &mut lo, 0.05);
                dirty |= drag_f32(ui, "макс", &mut hi, 0.05);
                to_const = ui
                    .small_button("±")
                    .on_hover_text("В константу (среднее)")
                    .clicked();
            });
            if (*a, *b) != (lo, hi) {
                *a = lo;
                *b = hi;
                dirty = true;
            }
            if to_const {
                *p = ScalarParam::constant((lo + hi) * 0.5);
                dirty = true;
            }
        }
        ScalarParam::Asset { asset } => match asset_row(ui, session, curves, id, asset, true) {
            AssetRowOutcome::Changed => dirty = true,
            AssetRowOutcome::Clear => {
                *p = ScalarParam::constant(1.0);
                dirty = true;
            }
            AssetRowOutcome::Unchanged => {}
        },
        _ => {
            ui.label("inline-ключи мигрируют в .gecv при загрузке сцены");
        }
    }
    dirty
}

/// Градиент по времени жизни: None — «не трогает цвет», иначе ссылка на
/// .gecv-градиент (пикер как у скалярных полей).
fn gradient_field(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    curves: &std::collections::HashMap<u64, CurveAsset>,
    label: &str,
    id: &str,
    g: &mut Option<GradientParam>,
) -> bool {
    let mut dirty = false;
    ui.label(label);
    let mut mode: u8 = if matches!(g, Some(GradientParam::Asset { .. })) {
        1
    } else {
        0
    };
    let mode_before = mode;
    egui::ComboBox::from_id_salt((id, "mode"))
        .selected_text(if mode == 0 {
            "Нет (белый)"
        } else {
            "Ассет .gecv"
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut mode, 0, "Нет (белый)");
            ui.selectable_value(&mut mode, 1, "Ассет .gecv");
        });
    if mode != mode_before {
        *g = if mode == 1 {
            Some(GradientParam::Asset {
                asset: GesRef {
                    uid: 0,
                    path: String::new(),
                },
            })
        } else {
            None
        };
        dirty = true;
    }
    if let Some(GradientParam::Asset { asset }) = g {
        match asset_row(ui, session, curves, id, asset, false) {
            AssetRowOutcome::Changed => dirty = true,
            AssetRowOutcome::Clear => {
                *g = None;
                dirty = true;
            }
            AssetRowOutcome::Unchanged => {}
        }
    }
    dirty
}

/// Строка выбора .gecv-ассета: превью-стрип (клик — редактор кривой, цель
/// DnD из браузера) + ComboBox файлов проекта + «✎» (редактор) + «⏏»
/// (открепить). `expect_curve` — ждём кривую (скалярные поля) или градиент:
/// не тот вид ассета подсвечивается в стрипе, рантайм даёт нейтраль.
fn asset_row(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    curves: &std::collections::HashMap<u64, CurveAsset>,
    id_salt: &str,
    asset: &mut GesRef,
    expect_curve: bool,
) -> AssetRowOutcome {
    let mut outcome = AssetRowOutcome::Unchanged;
    let rel_owned = (!asset.path.is_empty()).then(|| asset.path.clone());
    let resolved = if rel_owned.is_some() {
        curves.get(&asset.uid)
    } else {
        None
    };
    ui.horizontal(|ui| {
        // Превью (одновременно кнопка редактора и DnD-цель).
        let (resp, painter) = ui.allocate_painter(egui::vec2(120.0, 34.0), egui::Sense::click());
        paint_asset_strip(
            &painter,
            resp.rect,
            rel_owned.as_deref(),
            resolved,
            expect_curve,
        );
        let resp = resp.on_hover_text(match rel_owned.as_deref() {
            Some(r) => format!(
                "{r}
клик — открыть в редакторе кривой · бросьте .gecv из браузера, чтобы заменить"
            ),
            None => "Выберите .gecv в списке или бросьте файл из браузера".to_string(),
        });
        if let Some(drag) = egui::DragAndDrop::payload::<DragAsset>(ui.ctx()) {
            if drag.kind == AssetKind::Curve {
                let over = ui
                    .input(|i| i.pointer.latest_pos())
                    .is_some_and(|pos| resp.rect.contains(pos));
                if over {
                    ui.painter().rect_stroke(
                        resp.rect,
                        2.0,
                        egui::Stroke::new(2.0, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if ui.input(|i| i.pointer.any_released()) {
                        *asset = GesRef {
                            uid: 0,
                            path: drag.rel.clone(),
                        };
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        outcome = AssetRowOutcome::Changed;
                    }
                }
            }
        }
        if resp.clicked() {
            if let Some(r) = &rel_owned {
                session.curve_editing = Some(r.clone());
                session.curve_editor_open = true;
            }
        }
        // Пикер из файлов проекта (обход диска — только пока список открыт).
        // Подпись — имя файла с эллипсисом: полный путь в узкой панели
        // резался посимвольно (ловушка egui-layout-guard 2a).
        let label = rel_owned
            .as_deref()
            .map(|r| crate::sg_blackboard::clip_middle(r.rsplit('/').next().unwrap_or(r), 20));
        match asset_pick_ui_labeled(
            ui,
            egui::Id::new((id_salt, "pick")),
            &[AssetKind::Curve],
            rel_owned.as_deref(),
            label.as_deref(),
        ) {
            PickChange::Assign(new_rel) => {
                *asset = GesRef {
                    uid: 0,
                    path: new_rel,
                };
                outcome = AssetRowOutcome::Changed;
            }
            PickChange::Clear => {
                *asset = GesRef {
                    uid: 0,
                    path: String::new(),
                };
                outcome = AssetRowOutcome::Changed;
            }
            PickChange::None => {}
        }
        if ui
            .small_button("✎")
            .on_hover_text("Открыть ассет в редакторе кривой")
            .clicked()
            && rel_owned.is_some()
        {
            session.curve_editing = rel_owned.clone();
            session.curve_editor_open = true;
        }
        if ui
            .small_button("⏏")
            .on_hover_text("Убрать ассет (нейтральное значение)")
            .clicked()
        {
            outcome = AssetRowOutcome::Clear;
        }
    });
    outcome
}

/// Превью-стрип ассета в строке пикера: полилиния кривой (по bake_lut —
/// той же форме, что видит рантайм) или цветная полоса градиента; серый
/// фон с подсказкой, когда ассет не выбран/не загружен, бейдж при виде,
/// не том что ждёт поле.
fn paint_asset_strip(
    p: &egui::Painter,
    rect: egui::Rect,
    rel: Option<&str>,
    resolved: Option<&CurveAsset>,
    expect_curve: bool,
) {
    use egui::Align2;
    p.rect_filled(rect, 2.0, egui::Color32::from_gray(22));
    let text = |p: &egui::Painter, s: &str, col: egui::Color32| {
        let _ = p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            s,
            egui::FontId::proportional(10.5),
            col,
        );
    };
    match (resolved, expect_curve) {
        (Some(CurveAsset::Curve { curve }), true) => {
            let lut = curve.bake_lut();
            let (mut mn, mut mx) = (f32::MAX, f32::MIN);
            for v in &lut {
                mn = mn.min(*v);
                mx = mx.max(*v);
            }
            let span = (mx - mn).max(1e-4);
            let pts: Vec<egui::Pos2> = lut
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let f = (*v - mn) / span;
                    egui::pos2(
                        rect.left() + i as f32 / (lut.len() - 1) as f32 * rect.width(),
                        rect.bottom() - f * rect.height(),
                    )
                })
                .collect();
            p.add(egui::Shape::line(
                pts,
                egui::Stroke::new(1.4, crate::theme::ACCENT),
            ));
        }
        (Some(CurveAsset::Gradient { gradient }), false) => {
            const N: usize = 24;
            for i in 0..N {
                let t = i as f32 / (N - 1) as f32;
                let c = gradient.eval(t);
                let col = egui::Color32::from_rgba_unmultiplied(
                    (srgb(c[0]) * 255.0) as u8,
                    (srgb(c[1]) * 255.0) as u8,
                    (srgb(c[2]) * 255.0) as u8,
                    (c[3].clamp(0.0, 1.0) * 255.0) as u8,
                );
                let x0 = rect.left() + rect.width() * i as f32 / N as f32;
                p.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, rect.top()),
                        egui::pos2(x0 + rect.width() / N as f32 + 1.0, rect.bottom()),
                    ),
                    0.0,
                    col,
                );
            }
        }
        (Some(_), _) => text(p, "⚠ другой вид ассета", egui::Color32::YELLOW),
        (None, _) => match rel {
            Some(_) => text(p, "⚠ нет в библиотеке", egui::Color32::YELLOW),
            None => text(
                p,
                "выберите или бросьте .gecv",
                egui::Color32::from_gray(110),
            ),
        },
    }
    p.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(80)),
        egui::StrokeKind::Inside,
    );
}

/// Ленивый резолв ссылок .gecv выбранной системы: свежий выбор/DnD несёт
/// uid 0, а сцены нового формата не грузят ассекты при открытии — грузим
/// по пути и пишем uid обратно в поле. Провалившиеся пути помечаем в
/// сессии, чтобы не дёргать диск и не спамить warn каждый кадр.
fn resolve_curve_refs(world: &mut World, session: &mut EditorSession, idx: usize) {
    let needs: Vec<(&'static str, String)> = {
        let p = &world.particles[idx].params;
        let mut v: Vec<(&'static str, String)> = Vec::new();
        let mut scalar =
            |slot: &ScalarParam,
             name: &'static str,
             curves: &std::collections::HashMap<u64, CurveAsset>| {
                if let ScalarParam::Asset { asset } = slot {
                    if (asset.uid == 0 || curves.get(&asset.uid).is_none())
                        && !asset.path.is_empty()
                    {
                        v.push((name, asset.path.clone()));
                    }
                }
            };
        scalar(&p.speed, "speed", &world.curves);
        scalar(&p.lifetime, "lifetime", &world.curves);
        scalar(&p.size, "size", &world.curves);
        scalar(&p.size_over_lifetime, "size_over_lifetime", &world.curves);
        scalar(&p.rotation, "rotation", &world.curves);
        scalar(&p.angular_velocity, "angular_velocity", &world.curves);
        if let Some(GradientParam::Asset { asset }) = &p.color_over_lifetime {
            if (asset.uid == 0 || world.curves.get(&asset.uid).is_none()) && !asset.path.is_empty()
            {
                v.push(("color_over_lifetime", asset.path.clone()));
            }
        }
        v
    };
    for (field, path) in needs {
        if session.curve_load_failed.contains(&path) {
            continue;
        }
        match world.load_curve_asset(&path) {
            Ok(uid) => {
                if world.particles[idx].params.set_curve_uid(field, uid) {
                    world.touch();
                }
            }
            Err(e) => {
                log::warn!("кривая «{path}»: {e}");
                session.curve_load_failed.insert(path);
            }
        }
    }
}

/// Стартовый цвет: константа или «между двумя» (color-picker'ы RGBA).
fn color_field(ui: &mut egui::Ui, label: &str, color: &mut MinMaxColor) -> bool {
    let mut dirty = false;
    ui.label(label);
    match color {
        MinMaxColor::Single(c) => {
            dirty |= color_rgba(ui, c);
            if ui
                .small_button("±")
                .on_hover_text("В пару цветов")
                .clicked()
            {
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
/// pub(crate): реиспользуется окном «Кисть» (П5b) и редактором градиента .gecv.
pub(crate) fn color_rgba(ui: &mut egui::Ui, rgba: &mut [f32; 4]) -> bool {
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

// ─── Хелперы (локальные копии editor.rs — те же правила sRGB) ───────────

fn drag_f32(ui: &mut egui::Ui, label: &str, value: &mut f32, speed: f32) -> bool {
    let r = if label.is_empty() {
        ui.add(egui::DragValue::new(value).speed(speed))
    } else {
        ui.add(
            egui::DragValue::new(value)
                .speed(speed)
                .prefix(format!("{label} ")),
        )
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
        changed |= ui
            .add(egui::DragValue::new(&mut v[0]).speed(speed).prefix("x "))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut v[1]).speed(speed).prefix("y "))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut v[2]).speed(speed).prefix("z "))
            .changed();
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

    /// Гейт поверхности панели для DnD кривых: закрытая панель не цель,
    /// открытая отдаёт rect прошлого кадра (по образцу sg_canvas_surface).
    #[test]
    fn panel_surface_gated_by_open() {
        let mut session = crate::editor::test_session();
        assert!(panel_surface(&session).is_none(), "закрыта — не цель");
        let rect = egui::Rect::from_min_size(egui::pos2(900.0, 100.0), egui::vec2(300.0, 700.0));
        session.particles_open = true;
        session.particles_rect = Some(rect);
        assert_eq!(panel_surface(&session), Some(rect));
    }

    /// Страж (egui-layout-guard), оба варианта пары «Частицы» (док/плавающее).
    /// Правка полей кривых на пикеры .gecv: опорные подписи — снизу сгиба
    /// (секции «Размер и вращение»/«Цвет»/«Рендер»). Плавающее окно
    /// прогреваем кадром (первый прогон — sizing-пасс).
    #[test]
    fn particles_fields_visible_headless_both_variants() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut session = crate::editor::test_session();
            session.particles_open = true;
            session.particles_docked = docked;
            session.particles_sel = Some(0);
            world.particles[0].params.blend = crate::particles::ParticleBlend::Distortion;
            world.particles[0].params.normal_texture = Some("textures/test_normal.png".into());
            let f = run(&ctx, &mut world, &mut session, docked);
            let f = run(&ctx, &mut world, &mut session, docked);
            let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
            // Опорные подписи — снизу сгиба, включая новые поля секции
            // «Рендер» после всех пикеров текстур.
            for needle in [
                "Скорость",
                "Между min-макс",
                "Демпфирование",
                "По времени жизни",
                "Нет (белый)",
                "Костёр",
                "Атлас",
                "Сила нормали",
                "Маска искажения",
                "Сила искажения",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
        }
    }

    struct Frame {
        places: Vec<(String, egui::Rect)>,
    }

    fn run(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        docked: bool,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    docked_ui(ui, world, session);
                } else {
                    float_ui(ui, world, session);
                }
            });
        });
        full.textures_delta.clear();
        let mut places = Vec::new();
        for c in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &c.shape {
                places.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                ));
            }
        }
        Frame { places }
    }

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
        let g = crate::particles::ColorGradient::default();
        assert_eq!(g.eval(0.5), [1.0; 4]);
    }
}
