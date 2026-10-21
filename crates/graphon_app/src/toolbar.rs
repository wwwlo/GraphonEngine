//! Верхняя панель-тулбар (этап 28): меню «Создать» (аналог Unigine) и
//! кнопка входа/выхода из игрового режима.
//!
//! Панель постоянная — без флага видимости и без записи в настройки:
//! F1 (`session.visible`) прячет её вместе со всем UI редактора.

use crate::editor::EditorSession;
use crate::world::World;

const HINT: &str = "идёт игра: WASD+мышь (ПКМ), Esc — выход";

/// Пункты подменю «Примитив»: (подпись, ключ меша; расшифровка в
/// `scene::resolve_mesh`).
const PRIMITIVES: [(&str, &str); 6] = [
    ("Куб", "cube"),
    ("Сфера", "sphere"),
    ("Плоскость", "plane"),
    ("Цилиндр", "cylinder"),
    ("Конус", "cone"),
    ("Тор", "torus"),
];

/// Процедурные звуки подменю «Звук»: (подпись, ключ буфера; регистрация
/// в graphon_audio::tone).
const SOUNDS: [(&str, &str); 3] = [
    ("Пинг", "procedural:ping"),
    ("Гул", "procedural:hum"),
    ("Шум", "procedural:noise"),
];

/// Список префабов для подменю: .gesp в assets/prefabs (rel-пути,
/// отсортированы). Папки нет — пустой список.
fn list_prefabs() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("assets/prefabs") else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "gesp") {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                out.push(format!("assets/prefabs/{name}"));
            }
        }
    }
    out.sort();
    out
}

/// Содержимое меню «＋ Создать»: спавн в точку прицела `at` (центр
/// вьюпорта, физ. px; луч в землю внутри spawn-методов), `viewport` —
/// размер вьюпорта в физ. px для луча. Каждый пункт — одна spawn-команда
/// с undo; `ui.close()` закрывает всё меню после действия.
fn create_menu_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    at: (f32, f32),
    viewport: (u32, u32),
) {
    ui.menu_button("Примитив", |ui| {
        for (label, key) in PRIMITIVES {
            if ui.button(label).clicked() {
                session.add_object(world, at, key);
                ui.close();
            }
        }
    });
    if ui.button("Пустышка").clicked() {
        session.add_group(world, at);
        ui.close();
    }
    if ui.button("Камера").clicked() {
        session.add_camera(world, at);
        ui.close();
    }
    // Свет (36c): два типа — точечный и прожектор (конус вниз).
    ui.menu_button("Свет", |ui| {
        if ui.button("Точечный").clicked() {
            session.add_light(world, at);
            ui.close();
        }
        if ui
            .button("Прожектор")
            .on_hover_text("Конус света, ось по умолчанию вниз")
            .clicked()
        {
            session.add_spot_light(world, at);
            ui.close();
        }
    });
    if ui.button("Декаль").clicked() {
        session.add_decal(world, at);
        ui.close();
    }
    if ui.button("Частицы").clicked() {
        session.spawn_particles_at(world, at, viewport);
        ui.close();
    }
    ui.menu_button("Звук", |ui| {
        for (label, key) in SOUNDS {
            if ui.button(label).clicked() {
                session.spawn_emitter_at(world, at, viewport, key, label);
                ui.close();
            }
        }
    });
    ui.menu_button("Префаб", |ui| {
        let prefabs = list_prefabs();
        if prefabs.is_empty() {
            ui.add_enabled(false, egui::Button::new("(нет .gesp в assets/prefabs)"));
        }
        for rel in prefabs {
            let stem = std::path::Path::new(&rel)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(rel.as_str())
                .to_string();
            if ui.button(stem).clicked() {
                session.spawn_prefab_at(world, at, viewport, &rel);
                ui.close();
            }
        }
    });
    ui.separator();
    // Тот же импорт, что в Content Browser и футере «Иерархии»:
    // glTF/GLB/.blend копируются в assets/ и попадают в библиотеки мира.
    if ui.button("Меш из файла…").clicked() {
        crate::content_browser::import_dialog(world, session);
        ui.close();
    }
}

/// Кнопка «Играть/Стоп» по центру верхней полосы экрана. Возвращает
/// прямоугольник панели (пойнты egui) — для гейта мыши ui_rects (30b).
/// Пока открыто выпавшее меню, rect растянут до низа экрана: меню живёт
/// в отдельной Area под панелью, и без этого ПКМ/колесо над ним ушли бы
/// в камеру (гейт frame.rs: всё вне ui_rects — камере).
pub fn toolbar_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    let mut menu_open = false;
    let resp = egui::Panel::top("play_toolbar")
        .resizable(false)
        .exact_size(30.0)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // Меню «Создать» — слева, как в Unigine. В игровом режиме
                // спавн не работает (мир откатывается по Esc) — дизейбл.
                let playing = world.playing;
                if playing {
                    ui.add_enabled(false, egui::Button::new("＋ Создать"))
                        .on_disabled_hover_text("недоступно в игровом режиме");
                } else {
                    let (vw, vh) = session.browser.win_px;
                    let at = (vw.max(2.0) * 0.5, vh.max(2.0) * 0.5);
                    let viewport = (vw.max(1.0) as u32, vh.max(1.0) as u32);
                    let menu = ui.menu_button("＋ Создать", |ui| {
                        create_menu_ui(ui, world, session, at, viewport);
                    });
                    menu_open = menu.inner.is_some();
                }
                ui.separator();

                // Дропдаун debug-режимов (этап 34a): группы — категории
                // конвейера, выбор мутирует world.debug_view — Tab/B и
                // окно навигации синхронизируются сами (один World).
                let avail_before = ui.available_width();
                let before = world.debug_view;
                egui::ComboBox::from_id_salt("debug_view")
                    .selected_text(format!(
                        "[{}] {}",
                        world.debug_view.category().name_ru(),
                        world.debug_view.as_str()
                    ))
                    .width(170.0)
                    .show_ui(ui, |ui| {
                        ui.set_min_width(320.0);
                        for cat in graphon_render::DebugCategory::ALL {
                            ui.weak(cat.name_ru());
                            for v in cat.members() {
                                ui.selectable_value(
                                    &mut world.debug_view,
                                    *v,
                                    format!("{} — {}", v.as_str(), v.label()),
                                );
                            }
                        }
                    });
                if world.debug_view != before {
                    let v = world.debug_view;
                    let (cat, i, n) = v.position();
                    log::info!(
                        "debug view: [{} {}/{}] {} (mode {}) — {}",
                        cat.name_ru(),
                        i + 1,
                        n,
                        v.as_str(),
                        v.mode(),
                        v.label()
                    );
                }

                let playing = world.playing;
                let label = if playing {
                    "⏹ Стоп"
                } else {
                    "▶ Играть"
                };

                // Центрирование по горизонтали — вручную: в egui 0.36
                // main_align горизонтальных раскладок игнорируется, Placer
                // жёстко ставит LEFT (layout.rs, next_frame_ignore_wrap).
                // Ширина ряда — по галеям текста (strong не меняет ширину);
                // занятое дропдауном вычитаем, чтобы кнопка осталась в центре.
                let button_font = ui.style().text_styles[&egui::TextStyle::Button].clone();
                let button_w = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), button_font, egui::Color32::WHITE)
                    .size()
                    .x
                    + 2.0 * ui.spacing().button_padding.x;
                let row_w = if playing {
                    let body_font = ui.style().text_styles[&egui::TextStyle::Body].clone();
                    let hint_w = ui
                        .painter()
                        .layout_no_wrap(HINT.to_owned(), body_font, egui::Color32::WHITE)
                        .size()
                        .x;
                    button_w + ui.spacing().item_spacing.x + hint_w
                } else {
                    button_w
                };
                let used = avail_before - ui.available_width();
                let offset = ((avail_before - used - row_w) / 2.0).max(0.0);
                ui.add_space(offset);

                let mut button = egui::Button::new(egui::RichText::new(label).strong());
                if playing {
                    button = button.fill(crate::theme::STOP_FILL);
                }
                if ui
                    .add(button)
                    .on_hover_text("F5 — переключить · Esc — выход в редактор")
                    .clicked()
                {
                    session.toggle_play(world);
                }
                if playing {
                    ui.colored_label(crate::theme::ACCENT, HINT);
                }
            });
        });
    let mut rect = resp.response.rect;
    if menu_open {
        let screen = resp.response.ctx.viewport_rect();
        rect = egui::Rect::from_min_size(
            rect.left_top(),
            egui::vec2(rect.width(), (screen.bottom() - rect.top()).max(0.0)),
        );
    }
    Some(rect)
}
