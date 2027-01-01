//! Окно настроек редактора. Основные настройки и отдельный каталог
//! параметров запуска используют ту же рабочую копию сессии.

use super::*;

#[derive(Default)]
pub(crate) struct BlenderSettings {
    pub(crate) path: String,
    external: Option<std::path::PathBuf>,
    error: Option<String>,
    browse: bool,
    changed: bool,
}

impl BlenderSettings {
    pub(crate) fn load(&mut self, path: &str) {
        path.clone_into(&mut self.path);
        self.external = crate::blend::environment_path().filter(|p| p.is_file());
        self.error = crate::blend::editor_path(path).err();
    }

    // Диалог и проверка файла выполняются вне отрисовки egui.
    pub(crate) fn process_input(&mut self) {
        if std::mem::take(&mut self.browse) {
            if let Some(file) = rfd::FileDialog::new()
                .set_title("Выберите blender.exe")
                .add_filter("Исполняемый файл Blender", &["exe"])
                .pick_file()
            {
                self.path = file.to_string_lossy().into_owned();
                self.changed = true;
            }
        }
        if std::mem::take(&mut self.changed) {
            crate::blend::set_editor_path(&self.path);
            self.error = crate::blend::editor_path(&self.path).err();
        }
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Исполняемый файл (blender.exe)");
            self.browse |= ui.button("Обзор…").clicked();
        });
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.path)
                .id_salt("blender_path")
                .desired_width(f32::INFINITY)
                .hint_text("Автопоиск"),
        );
        self.changed |= field.changed();
        if !self.path.is_empty() {
            field.on_hover_text(&self.path);
        }
        if let Some(path) = &self.external {
            ui.small("Приоритет у GRAPHON_BLENDER_PATH")
                .on_hover_text(path.display().to_string());
        } else if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        } else {
            ui.small("Для импорта .blend. Пустое поле включает автопоиск.");
        }
    }
}

/// Окно «Настройки»: плавающее (диалог, не рабочая панель — док-пары и
/// DockSpec ему не нужны). Флаг закрытия пишется через локальную копию
/// (паттерн floating_window_ui: `.open(&mut session.x)` конфликтовал бы
/// с заимствованием session замыканием). Вызов — из плавающей секции
/// build (окно egui — Area, в док-блоке ему нельзя).
pub(crate) fn settings_window_ui(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
) {
    if !session.settings_open {
        return;
    }
    let mut open = session.settings_open;
    egui::Window::new(WIN_SETTINGS)
        .id(egui::Id::new("editor_settings_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        // Высота с запасом под все секции: чекбоксы новых панелей
        // (Конвейер/Профайлер) иначе уезжают за валик скролла при
        // первом открытии (страж settings_window_visible_headless).
        // Запас под путь Blender, цвет навмеша и нижнюю секцию «Панели».
        .default_size([340.0, 840.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut session.runtime_settings.advanced, false, "Основные");
                ui.selectable_value(
                    &mut session.runtime_settings.advanced,
                    true,
                    "Дополнительно",
                );
            });
            ui.separator();
            if session.runtime_settings.advanced {
                super::runtime_settings_ui::show(ui, world, session);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("basic_settings")
                    .auto_shrink([false, false])
                    .show(ui, |ui| settings_body_ui(ui, world, session));
            }
        });
    session.settings_open = open;
}

fn settings_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Окно")
        .id_salt("settings_window_section")
        .default_open(true)
        .show(ui, |ui| {
            if ui
                .button("Восстановить раскладку панелей")
                .on_hover_text(
                    "Вернуть начальное расположение вкладок, сохранив открытые и плавающие окна",
                )
                .clicked()
            {
                session.workspace_dock.reset();
            }
            // Режим окна: рабочая копия — session.window_prefs, применение
            // к живому окну — рельс в App::frame (расхождение с
            // App.window_mode). Работает и headless (окна нет — правится
            // только копия, применится при пересоздании окна).
            let mut mode = session.window_prefs.mode;
            ui.horizontal(|ui| {
                ui.label("Режим окна:");
                egui::ComboBox::from_id_salt("window_mode_combo")
                    .selected_text(mode.label())
                    .show_ui(ui, |ui| {
                        for m in crate::window_mode::WindowMode::ALL {
                            ui.selectable_value(&mut mode, m, m.label());
                        }
                    });
            });
            if mode != session.window_prefs.mode {
                session.window_prefs.mode = mode;
            }
            if mode == crate::window_mode::WindowMode::Exclusive {
                ui.small("видеорежим монитора:");
                if let Some(window) = session.window.as_ref() {
                    let modes = crate::window_mode::monitor_video_modes(window);
                    if modes.is_empty() {
                        ui.small("видеорежимы монитора недоступны");
                    } else {
                        let mut sel = session.window_prefs.video_mode;
                        let text = sel
                            .map(|v| {
                                format!(
                                    "{}×{} @ {:.0} Гц",
                                    v.width,
                                    v.height,
                                    v.refresh_mhz as f32 / 1000.0
                                )
                            })
                            .unwrap_or_else(|| "Нативное (макс. частота)".to_string());
                        egui::ComboBox::from_id_salt("exclusive_video_mode")
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut sel, None, "Нативное (макс. частота)");
                                for v in modes {
                                    ui.selectable_value(
                                        &mut sel,
                                        Some(v),
                                        format!(
                                            "{}×{} @ {:.0} Гц",
                                            v.width,
                                            v.height,
                                            v.refresh_mhz as f32 / 1000.0
                                        ),
                                    );
                                }
                            });
                        if sel != session.window_prefs.video_mode {
                            session.window_prefs.video_mode = sel;
                        }
                    }
                } else {
                    // Headless (тесты) — без живого окна списка монитора нет:
                    // точный ввод, применится при пересоздании окна.
                    let mut sel = session.window_prefs.video_mode.unwrap_or(
                        crate::window_mode::VideoModeSel {
                            width: 1920,
                            height: 1080,
                            refresh_mhz: 60_000,
                        },
                    );
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut sel.width).range(640..=8192));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut sel.height).range(480..=8192));
                        ui.label("@");
                        ui.add(
                            egui::DragValue::new(&mut sel.refresh_mhz)
                                .range(1..=1_000_000)
                                .suffix(" мГц"),
                        );
                    });
                    session.window_prefs.video_mode = Some(sel);
                }
            }
            ui.checkbox(&mut session.window_prefs.native_frame, "Нативная рамка ОС")
                .on_hover_text(
                    "Рамку и кнопки окна рисует ОС вместо кэпшена редактора — \
                 аварийный откат при проблемах с рамлесс-окном",
                );
            ui.small("рамка применится после перезапуска редактора");
            ui.horizontal_wrapped(|ui| {
                use crate::editor_settings::WireRoutingStyle;
                ui.label("Связи графов:");
                for style in WireRoutingStyle::ALL {
                    ui.selectable_value(&mut session.wire_routing, style, style.label())
                        .on_hover_text(match style {
                            WireRoutingStyle::Spline => "Плавная кривая между портами",
                            WireRoutingStyle::Manhattan => "Горизонтальные и вертикальные участки",
                            WireRoutingStyle::Subway => "Повороты под 45°",
                            WireRoutingStyle::Organic => "Плавно огибать другие ноды",
                            WireRoutingStyle::Bus => "Группировать провода в общие каналы",
                        });
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut session.wire_typed, "Цвет и толщина по типу");
                ui.checkbox(&mut session.wire_arrows, "Стрелки направления");
            });
        });
    egui::CollapsingHeader::new("Blender 3D")
        .id_salt("settings_blender_section")
        .default_open(true)
        .show(ui, |ui| session.blender.show(ui));
    egui::CollapsingHeader::new("Аудио")
        .id_salt("settings_audio_section")
        .default_open(false)
        .show(ui, |ui| audio_output_ui(ui, session));
    egui::CollapsingHeader::new("Behavior Runtime")
        .id_salt("settings_behavior_runtime_section")
        .default_open(false)
        .show(ui, |ui| {
            let mt_external = graphon_runtime_config::Key::BehaviorMt.external().is_some();
            let threads_external = graphon_runtime_config::Key::BehaviorThreads.external().is_some();
            ui.add_enabled(!mt_external, egui::Checkbox::new(
                &mut world.behavior_multithreading,
                "Многопоточное исполнение",
            ))
            .on_hover_text(
                "Параллельно исполняются только планы с доказанным LOCAL/Read-Only доступом; остальные автоматически остаются serial",
            );
            if mt_external {
                ui.small("Управляется переменной GRAPHON_BEHAVIOR_MT.");
            }
            ui.small("Deterministic barriers: включены");

            let mut worker_target = world.behavior_worker_threads;
            ui.add_enabled_ui(!world.playing && !threads_external, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Worker threads:");
                    egui::ComboBox::from_id_salt("behavior_worker_threads")
                        .selected_text(if worker_target == 0 {
                            format!("Auto ({})", world.behavior_worker_count())
                        } else {
                            worker_target.to_string()
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut worker_target, 0, "Auto");
                            for count in [1usize, 2, 4, 8, 12, 16, 24, 32] {
                                ui.selectable_value(
                                    &mut worker_target,
                                    count,
                                    count.to_string(),
                                );
                            }
                        });
                });
            });
            if worker_target != world.behavior_worker_threads {
                let _ = world.set_behavior_worker_threads(worker_target);
            }
            if threads_external {
                ui.small("Управляется переменной GRAPHON_BEHAVIOR_THREADS.");
            } else if world.playing {
                ui.small("Число потоков меняется вне Play.");
            }

            ui.add_enabled_ui(!world.playing, |ui| {
                ui.checkbox(
                    &mut world.behavior_async_navigation,
                    "Async Navigation (A*)",
                );
            });
            ui.add(
                egui::Slider::new(&mut world.nav_path_budget, 1..=64)
                    .text("Nav requests / frame"),
            );

            ui.separator();
            ui.small(format!(
                "Workers: {} · parallel jobs: {} · batches: {} · serial jobs: {}",
                world.behavior_worker_count(),
                world.behavior_parallel_jobs,
                world.behavior_parallel_batches,
                world.behavior_serial_jobs
            ));
            ui.small(format!(
                "Behavior wall: parallel {:.3} ms · serial {:.3} ms",
                world.behavior_parallel_wall_ms,
                world.behavior_serial_wall_ms
            ));
            ui.small(format!(
                "Nav: queued {} · in-flight {} · dispatched this frame {}",
                world.nav_queue.len(),
                world.nav_inflight.len(),
                world.nav_paths_processed
            ));
        });
    egui::CollapsingHeader::new("Вьюпорт")
        .id_salt("settings_viewport_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut session.show_grid, "Сетка земли")
                .on_hover_text("В Play не рисуется; шаг — он же шаг снапа по Ctrl");
            let mut step = session.grid_step;
            if ui
                .add(
                    egui::DragValue::new(&mut step)
                        .speed(0.05)
                        .range(0.05..=100.0)
                        .prefix("Шаг сетки: "),
                )
                .changed()
            {
                session.grid_step = step;
            }
            ui.add_enabled(
                graphon_runtime_config::Key::Icons.external().is_none(),
                egui::Checkbox::new(&mut session.show_icons, "Значки сущностей"),
            );
            if graphon_runtime_config::Key::Icons.external().is_some() {
                ui.small("Управляется переменной GRAPHON_ICONS.");
            }
            ui.checkbox(&mut session.show_icon_labels, "Подписи имён у значков");
            ui.checkbox(&mut session.show_camera_frustums, "Фрустумы камер");
            ui.checkbox(&mut session.gizmo_local, "Локальные оси гизмо");
            ui.horizontal(|ui| {
                ui.label("Цвет навмеша:");
                ui.color_edit_button_srgba_unmultiplied(&mut session.navmesh_color)
                    .on_hover_text(
                        "Базовый цвет и прозрачность; насыщенный цвет даёт островам разные оттенки",
                    );
            });
        });
    egui::CollapsingHeader::new("Камера редактора")
        .id_salt("settings_editor_cam_section")
        .default_open(true)
        .show(ui, |ui| {
            // Рабочая копия в сессии: на диск сливает sync_settings при выходе.
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::DragValue::new(&mut session.editor_cam.speed)
                    .speed(0.1).range(0.05..=1000.0).prefix("Скорость: ").suffix(" м/с"))
                    .on_hover_text("Свободный полёт при удержании ПКМ");
                ui.menu_button("Параметры полёта…", |ui| {
                    let cam = &mut session.editor_cam;
                    ui.checkbox(&mut cam.fly_easing, "Плавный полёт");
                    if cam.fly_easing {
                        ui.add(egui::DragValue::new(&mut cam.acceleration_time)
                            .range(0.005..=2.0).speed(0.01).prefix("Разгон: ").suffix(" с"));
                        ui.add(egui::DragValue::new(&mut cam.braking_time)
                            .range(0.005..=2.0).speed(0.01).prefix("Торможение: ").suffix(" с"));
                    }
                    ui.add(egui::DragValue::new(&mut cam.boost)
                        .range(1.0..=32.0).speed(0.1).prefix("Множитель Shift: "));
                    for (i,speed) in cam.speed_presets.iter_mut().enumerate() {
                        ui.add(egui::DragValue::new(speed).range(0.05..=1000.0)
                            .speed(0.1).prefix(format!("Пресет {}: ",i+1)).suffix(" м/с"));
                    }
                });
            });
            ui.add(egui::Slider::new(&mut session.editor_cam.mouse_sens, 0.0005..=0.01)
                .text("Чувствительность мыши"))
                .on_hover_text("Взгляд свободной камеры: радиан на пиксель мыши");
        });
    egui::CollapsingHeader::new("Горячие клавиши")
        .id_salt("settings_hotkeys_section")
        .default_open(false)
        .show(ui, |ui| {
            // Ребиндимая карта (editor_hotkeys): поиск, группы, чипы
            // аккордов с захватом. Секция длинная (~50 действий) — по
            // умолчанию свёрнута, чтобы окно не разрасталось.
            crate::editor_hotkeys::settings_section_ui(ui, session);
        });
    egui::CollapsingHeader::new("Панели")
        .id_salt("settings_panels_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut session.main_open, WIN_MAIN);
            ui.checkbox(&mut session.history_open, WIN_HISTORY);
            ui.checkbox(&mut session.console_open, "Консоль (Ctrl+`)");
            ui.checkbox(&mut session.anim_open, WIN_ANIM);
            ui.checkbox(&mut session.browser.open, "Ассеты (Ctrl+B)");
            ui.checkbox(&mut session.details.open, "Параметры (Ctrl+I)");
            ui.checkbox(&mut session.outliner.open, "Иерархия (Ctrl+H)");
            let mut sg_open = session.shader_editor_open;
            if ui.checkbox(&mut sg_open, "Шейдер-граф (Ctrl+G)").changed() {
                // Снятие галочки при несохранённых правках — в страж
                // закрытия (окно остаётся открытым до решения модалки).
                if sg_open {
                    session.shader_editor_open = true;
                } else {
                    session.request_shader_panel_close();
                }
            }
            ui.checkbox(&mut session.behavior_editor_open, WIN_BEHAVIOR);
            ui.checkbox(&mut session.render_graph_open, "Конвейер (Ctrl+R)");
            ui.checkbox(&mut session.profiler_open, WIN_PROFILER);
            ui.checkbox(&mut session.audio_mixer_open, WIN_AUDIO_MIXER);
            ui.checkbox(&mut session.curve_editor_open, WIN_CURVE);
        });
}

fn short_device_name(name: &str) -> String {
    if name.chars().count() > 32 {
        format!("{}…", name.chars().take(31).collect::<String>())
    } else {
        name.to_owned()
    }
}

fn audio_output_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    const DEFAULT_OUTPUT: &str = "По умолчанию (система)";
    ui.label("Устройство вывода");
    let selected = session
        .audio_output_device
        .as_deref()
        .unwrap_or(DEFAULT_OUTPUT);
    let response = egui::ComboBox::from_id_salt("audio_output_device")
        .width(240.0)
        .selected_text(short_device_name(selected))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut session.audio_output_device, None, DEFAULT_OUTPUT);
            if let Some(Ok(devices)) = &session.audio_output_devices {
                for name in devices {
                    ui.selectable_value(
                        &mut session.audio_output_device,
                        Some(name.clone()),
                        short_device_name(name),
                    )
                    .on_hover_text(name.as_str());
                }
            }
        });
    response.response.on_hover_text(
        session
            .audio_output_device
            .as_deref()
            .unwrap_or(DEFAULT_OUTPUT),
    );
    match &session.audio_output_devices {
        Some(Ok(devices)) => {
            if devices.is_empty() {
                ui.small("Устройства вывода не найдены");
            } else if session
                .audio_output_device
                .as_ref()
                .is_some_and(|name| !devices.contains(name))
            {
                ui.small("Выбранное устройство недоступно");
            }
        }
        Some(Err(error)) => {
            ui.small("Список устройств недоступен")
                .on_hover_text(error.as_str());
        }
        None => {
            ui.small("Список устройств ещё не получен");
        }
    }
    if ui.button("Обновить список").clicked() {
        session.audio_output_refresh = true;
    }
    let active = session
        .audio_output_active
        .as_deref()
        .unwrap_or("нет звука");
    ui.small(format!("Активное: {}", short_device_name(active)))
        .on_hover_text(active);
    ui.small("Выбор применится после перезапуска редактора");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кадр окна настроек headless: тексты с rect (для кликов и стража) и
    /// прямоугольники диагональных сегментов (крестик заголовка в egui 0.36
    /// — два диагональных line-сегмента, не текстовый шейп).
    struct Frame {
        places: Vec<(String, egui::Rect)>,
        diagonals: Vec<egui::Rect>,
        visible_texts: Vec<String>,
    }

    fn run(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
    ) -> Frame {
        run_sized(ctx, world, session, events, 1600.0, 900.0)
    }

    fn run_sized(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
        width: f32,
        height: f32,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, height),
        ));
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ctx| settings_window_ui(ctx, world, session));
        full.textures_delta.clear();
        let mut places = Vec::new();
        let mut diagonals = Vec::new();
        let mut visible_texts = Vec::new();
        for c in &full.shapes {
            match &c.shape {
                egui::epaint::Shape::Text(t) => {
                    let rect = egui::Rect::from_min_size(t.pos,t.galley.size());
                    if c.clip_rect.contains_rect(rect) { visible_texts.push(t.galley.job.text.clone()); }
                    places.push((t.galley.job.text.clone(),rect));
                },
                egui::epaint::Shape::LineSegment { points, .. } => {
                    let d = (points[1] - points[0]).abs();
                    // Крестик: две одинаковые диагонали ~12 px; рельсы
                    // слайдеров и сетки — горизонтальные/вертикальные.
                    if d.x > 4.0 && (d.x - d.y).abs() < 1.0 {
                        diagonals.push(egui::Rect::from_two_pos(points[0], points[1]));
                    }
                }
                _ => {}
            }
        }
        Frame { places, diagonals, visible_texts }
    }

    /// Клик ЛКМ по центру подписи из пробы кадра (хит-тест egui 0.36 идёт
    /// по виджетам прошлого кадра — перед кликом окно прогрето).
    fn click_at(places: &[(String, egui::Rect)], needle: &str) -> Vec<egui::Event> {
        let r = places
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("подпись «{needle}» не найдена: {places:?}"));
        let c = r.center();
        vec![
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
        ]
    }

    /// Страж видимости (egui-layout-guard): новое окно — первый кадр
    /// sizing-пасс (шейпов нет), со второго все секции в шейпах. Опорные
    /// подписи — снизу предполагаемого сгиба («Локальные оси гизмо»,
    /// «Каскады теней»): регресс режет хвост, верхняя секция его не поймает.
    #[test]
    fn editor_camera_flight_settings_popup_keeps_controls_visible() {
        let ctx=egui::Context::default();
        let mut session=crate::editor::test_session(); session.settings_open=true;
        session.editor_cam.fly_easing=true;
        let mut world=World::new();
        run_sized(&ctx,&mut world,&mut session,vec![],1280.,720.);
        let f=run_sized(&ctx,&mut world,&mut session,vec![],1280.,720.);
        let click=click_at(&f.places,"Параметры полёта…");
        run_sized(&ctx,&mut world,&mut session,click,1280.,720.);
        let f=run_sized(&ctx,&mut world,&mut session,vec![],1280.,720.);
        for label in ["Плавный полёт","Разгон:","Торможение:","Множитель Shift:","Пресет 1:","Пресет 3:"] {
            assert!(f.visible_texts.iter().any(|t| t.contains(label)),"missing {label}: {:?}",f.visible_texts);
        }
    }

    #[test]
    fn settings_window_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
        // «Каскады теней» уехали в секцию «Тени» узла «Мир» (инспектор) —
        // низ окна теперь секция «Панели».
        for needle in [
            "Нативная рамка ОС",
            "Blender 3D",
            "Исполняемый файл (blender.exe)",
            "Автопоиск",
            "Обзор…",
            "Режим окна",
            "Скорость",
            "Параметры полёта…",
            "Локальные оси гизмо",
            "Цвет навмеша",
            "Панели",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {texts:?}"
            );
        }
        for (width, height) in [(1280.0, 720.0), (3840.0, 2160.0)] {
            let f = run_sized(&ctx, &mut world, &mut session, vec![], width, height);
            let label = f
                .places
                .iter()
                .find(|(text, _)| text.contains("Цвет навмеша"))
                .unwrap_or_else(|| panic!("цвет навмеша отсутствует при {width}x{height}"));
            assert!(
                label.1.left() >= 0.0
                    && label.1.right() <= width
                    && label.1.top() >= 0.0
                    && label.1.bottom() <= height,
                "цвет навмеша обрезан при {width}x{height}: {:?}",
                label.1
            );
        }
    }

    #[test]
    fn wire_routing_selector_changes_only_editor_preferences() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        let graph_before = session.shader_panel.model().to_gsg_string().unwrap();
        let settings_before = session.ui_snapshot();
        run(&ctx, &mut world, &mut session, vec![]);
        let mut frame = run(&ctx, &mut world, &mut session, vec![]);
        for (label, key) in [
            ("Manhattan 90°", "manhattan"),
            ("Subway 45°", "subway"),
            ("Organic", "organic"),
            ("Bus", "bus"),
            ("Spline", "spline"),
        ] {
            let click = click_at(&frame.places, label);
            frame = run(&ctx, &mut world, &mut session, click);
            let saved = serde_yaml_ng::to_value(session.ui_snapshot()).unwrap();
            assert_eq!(saved["wire_routing"].as_str(), Some(key));
            assert_eq!(session.shader_panel.model().to_gsg_string().unwrap(), graph_before);
            assert!(!session.shader_panel.dirty);
        }
        for (label, key, other_key) in [
            ("Цвет и толщина по типу", "wire_typed", "wire_arrows"),
            ("Стрелки направления", "wire_arrows", "wire_typed"),
        ] {
            for enabled in [false, true] {
                let click = click_at(&frame.places, label);
                frame = run(&ctx, &mut world, &mut session, click);
                let saved = serde_yaml_ng::to_value(session.ui_snapshot()).unwrap();
                assert_eq!(saved[key].as_bool(), Some(enabled));
                assert_eq!(saved[other_key].as_bool(), Some(true));
                assert_eq!(session.shader_panel.model().to_gsg_string().unwrap(), graph_before);
                assert!(!session.shader_panel.dirty);
            }
        }
        assert_eq!(session.ui_snapshot(), settings_before);
    }

    #[test]
    fn blender_path_edit_and_browse_request() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let click = click_at(&f.places, "Автопоиск");
        run(&ctx, &mut world, &mut session, click);
        let path = r"D:\Мои программы\Blender 5.2\blender.exe";
        let f = run(
            &ctx,
            &mut world,
            &mut session,
            vec![egui::Event::Paste(path.into())],
        );
        assert_eq!(session.blender.path, path);
        assert!(session.blender.changed);
        let click = click_at(&f.places, "Обзор…");
        run(&ctx, &mut world, &mut session, click);
        assert!(session.blender.browse);
    }

    #[test]
    fn blender_path_visible_in_dock_and_float() {
        let mut world = World::new();
        for size in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
            for floating in [false, true] {
                let ctx = egui::Context::default();
                let mut session = crate::editor::test_session();
                session.settings_open = true;
                session.blender.path = format!(r"D:\{}\blender.exe", "папка".repeat(40));
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let mut visible = Vec::new();
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let mut full = ctx.run_ui(input, |ui| {
                        if floating {
                            settings_window_ui(ui.ctx(), &mut world, &mut session);
                        } else {
                            egui::Panel::right("basic_settings_dock")
                                .exact_size(315.0)
                                .show(ui, |ui| {
                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        settings_body_ui(ui, &mut world, &mut session)
                                    });
                                });
                        }
                    });
                    full.textures_delta.clear();
                    visible.clear();
                    for shape in full.shapes {
                        if let egui::epaint::Shape::Text(t) = shape.shape {
                            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                            if shape.clip_rect.intersect(screen).contains_rect(rect) {
                                visible.push(t.galley.job.text.clone());
                            }
                        }
                    }
                }
                for label in [
                    "Связи графов:",
                    "Spline",
                    "Manhattan 90°",
                    "Subway 45°",
                    "Organic",
                    "Bus",
                    "Цвет и толщина по типу",
                    "Стрелки направления",
                    "Исполняемый файл (blender.exe)",
                    "Обзор…",
                    "Цвет навмеша",
                    "Панели",
                ] {
                    assert!(
                        visible.iter().any(|text| text.contains(label)),
                        "{size:?} floating={floating}: {label} {visible:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn behavior_runtime_section_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_at(&f.places, "Behavior Runtime"),
        );
        for _ in 0..4 {
            run(&ctx, &mut world, &mut session, vec![]);
        }
        let f = run(&ctx, &mut world, &mut session, vec![]);
        for needle in [
            "Многопоточное исполнение",
            "Worker threads",
            "Async Navigation",
            "Nav requests",
        ] {
            assert!(
                f.places.iter().any(|(text, _)| text.contains(needle)),
                "«{needle}» отсутствует в секции Behavior Runtime"
            );
        }
    }

    #[test]
    fn audio_output_section_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        session.audio_output_devices = Some(Ok(vec!["USB headphones".into()]));
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let click = click_at(&f.places, "Аудио");
        run(&ctx, &mut world, &mut session, click);
        for _ in 0..8 {
            run(&ctx, &mut world, &mut session, vec![]);
        }
        let f = run(&ctx, &mut world, &mut session, vec![]);
        for needle in [
            "Устройство вывода",
            "Обновить список",
            "Активное:",
            "перезапуска",
        ] {
            assert!(
                f.places.iter().any(|(text, _)| text.contains(needle)),
                "{needle}"
            );
        }
        let click = click_at(&f.places, "По умолчанию (система)");
        run(&ctx, &mut world, &mut session, click);
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let click = click_at(&f.places, "USB headphones");
        run(&ctx, &mut world, &mut session, click);
        assert_eq!(
            session.audio_output_device.as_deref(),
            Some("USB headphones")
        );
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let click = click_at(&f.places, "Обновить список");
        run(&ctx, &mut world, &mut session, click);
        assert!(session.audio_output_refresh);
    }

    /// Клик по чекбоксу «Нативная рамка ОС» правит рабочую копию секции
    /// окна (мост в App.settings.window — sync_settings на выходе).
    #[test]
    fn native_frame_checkbox_updates_session_copy() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let click = click_at(&f.places, "Нативная рамка ОС");
        run(&ctx, &mut world, &mut session, click);
        assert!(
            session.window_prefs.native_frame,
            "чекбокс применился в рабочую копию window_prefs"
        );
    }

    /// Режимы окна: выбор «Полный экран (эксклюзивный)» в комбо пишет
    /// mode в рабочую копию и разворачивает редактор видеорежима (headless
    /// — точный ввод W×H@Гц, живое окно в сессии отсутствует).
    #[test]
    fn exclusive_mode_shows_video_mode_editor() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        // Комбо «Режим окна»: кнопка — выбранный текст справа от лейбла
        // (house-паттерн label + from_id_salt). Попап открывается кадр
        // ПОСЛЕ клика (стенд egui 0.36: кадр клика без опций, следующий —
        // с ними): клик → холостой кадр → проба с опциями.
        let label = f
            .places
            .iter()
            .find(|(t, _)| t.contains("Режим окна"))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("лейбл «Режим окна» не найден: {:?}", f.places));
        let btn = egui::pos2(label.right() + 20.0, label.center().y);
        let open_click = vec![
            egui::Event::PointerMoved(btn),
            egui::Event::PointerButton {
                pos: btn,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: btn,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ];
        run(&ctx, &mut world, &mut session, open_click);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let pick = click_at(&f.places, "эксклюзивный");
        run(&ctx, &mut world, &mut session, pick);
        assert_eq!(
            session.window_prefs.mode,
            crate::window_mode::WindowMode::Exclusive,
            "выбор режима пишется в рабочую копию"
        );
        // Досвет кадрами (ловушка 11 стража): редактор видеорежима виден.
        for _ in 0..4 {
            run(&ctx, &mut world, &mut session, vec![]);
        }
        let f = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            f.places
                .iter()
                .any(|(t, _)| t.contains("видеорежим монитора")),
            "после выбора Exclusive виден редактор видеорежима: {:?}",
            f.places.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        assert_eq!(
            session.window_prefs.video_mode,
            Some(crate::window_mode::VideoModeSel {
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
            }),
            "headless-дефолт видеорежима — 1920×1080@60"
        );
    }

    /// Крестик заголовка (в egui 0.36 — два диагональных сегмента выше
    /// первой секции, не текстовый шейп) гасит флаг открытости (паттерн
    /// локальной копии open).
    #[test]
    fn close_button_clears_flag() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        // Полоса заголовка — выше первой секции «Окно».
        let body_top = f
            .places
            .iter()
            .find(|(t, _)| t == "Окно")
            .map(|(_, r)| r.top())
            .unwrap_or_else(|| panic!("секция «Окно» не найдена: {:?}", f.places));
        let cross = f
            .diagonals
            .iter()
            .find(|r| r.center().y < body_top)
            .unwrap_or_else(|| panic!("крестик заголовка не найден: {:?}", f.diagonals));
        let place = [("✕".to_string(), *cross)];
        run(&ctx, &mut world, &mut session, click_at(&place, "✕"));
        assert!(!session.settings_open, "крестик гасит окно настроек");
    }

    /// Страж секции «Горячие клавиши» (egui-layout-guard): секция свёрнута
    /// по умолчанию; клик по заголовку раскрывает её, после досвета кадрами
    /// (ловушка 11 — хвост CollapsingHeader появляется не сразу) верх списка
    /// в шейпах. Опорные подписи: фильтр и голова списка (полный список ~
    /// 50 строк в плавающем окне уйдёт под валик — это норма, нижние строки
    /// добираются фильтром, см. hotkeys_filter_narrows_list).
    #[test]
    fn hotkeys_section_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            !f.places.iter().any(|(t, _)| t.contains("Поиск действия")),
            "свёрнутая секция не рисует тело: {:?}",
            f.places.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        let click = click_at(&f.places, "Горячие клавиши");
        run(&ctx, &mut world, &mut session, click);
        // Досвет кадрами после раскрытия (ловушка 11 стража).
        for _ in 0..8 {
            run(&ctx, &mut world, &mut session, vec![]);
        }
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
        for needle in ["Поиск действия", "Сохранить сцену", "Камера"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Фильтр секции «Горячие клавиши» сужает список: ввод «шаг» оставляет
    /// «Шаг кадра» и прячет «Пауза симуляции». Клик по полю фильтра из пробы
    /// кадра, ввод — синтетическими Event::Text (как у реального IME).
    #[test]
    fn hotkeys_filter_narrows_list() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_at(&f.places, "Горячие клавиши"),
        );
        for _ in 0..8 {
            run(&ctx, &mut world, &mut session, vec![]);
        }
        // Фокус поля фильтра: клик по его подсказке.
        let f = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_at(&f.places, "Поиск действия"),
        );
        let mut type_events = vec![egui::Event::Text("шаг".to_string())];
        // Кадр на ввод, затем проба.
        let f = run(
            &ctx,
            &mut world,
            &mut session,
            std::mem::take(&mut type_events),
        );
        let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
        assert!(
            texts.iter().any(|t| t.contains("Шаг кадра")),
            "«Шаг кадра» должен остаться после фильтра «шаг»: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("Пауза симуляции")),
            "«Пауза симуляции» должна отфильтроваться: {texts:?}"
        );
    }
}
