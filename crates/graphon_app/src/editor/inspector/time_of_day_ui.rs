//! Scene-owned clock and automatic sunlight controls. The live preview is transient.
use super::*;
use crate::world::time_of_day::{
    clock::CivilDateTime, LightKey, SunKey, TimeMode, TimeOfDaySettings,
};

fn labelled_drag<T: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    speed: f64,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        ui.add(
            egui::DragValue::new(value)
                .range(range)
                .clamp_existing_to_range(false)
                .speed(speed),
        );
    });
}

fn date_controls(ui: &mut egui::Ui, date: &mut CivilDateTime, offset: i16) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Дата");
        ui.add(egui::DragValue::new(&mut date.year).range(1..=9999));
        ui.add(
            egui::DragValue::new(&mut date.month)
                .range(1..=12)
                .prefix("М "),
        );
        ui.add(
            egui::DragValue::new(&mut date.day)
                .range(1..=31)
                .prefix("Д "),
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Время");
        ui.add(
            egui::DragValue::new(&mut date.hour)
                .range(0..=23)
                .suffix(" ч"),
        );
        ui.add(
            egui::DragValue::new(&mut date.minute)
                .range(0..=59)
                .suffix(" м"),
        );
        ui.add(
            egui::DragValue::new(&mut date.second)
                .range(0..=59)
                .suffix(" с"),
        );
    });
    // Month/year changes preserve the requested day where it exists.
    while date.day > 28 && date.to_utc_micros(offset).is_none() {
        date.day -= 1;
    }
}

fn mode_label(mode: TimeMode) -> &'static str {
    match mode {
        TimeMode::Manual => "Ручной",
        TimeMode::Curve => "Кривая",
        TimeMode::Astronomy => "Астрономия",
    }
}

fn clock_controls(ui: &mut egui::Ui, settings: &mut TimeOfDaySettings) {
    let clock = &mut settings.clock;
    ui.label("Начальное местное время");
    labelled_drag(
        ui,
        "UTC, мин",
        &mut clock.utc_offset_minutes,
        -1439..=1439,
        15.0,
    );
    let offset = clock.utc_offset_minutes;
    date_controls(ui, &mut clock.initial_local, offset);
    labelled_drag(
        ui,
        "Скорость, игровых с/с",
        &mut clock.speed,
        0.0..=1_000_000_000.0,
        1.0,
    );
    ui.checkbox(&mut clock.run_on_play, "Запускать часы в Play");
    ui.small("0 — пауза. 60 — сутки за 24 минуты.");
}

fn preview_controls(ui: &mut egui::Ui, world: &mut World) {
    let offset = world.time_of_day.clock.utc_offset_minutes;
    let mut local = CivilDateTime::from_utc_micros(world.time_state.utc_micros, offset);
    ui.label(format!(
        "Местное время: {:04}-{:02}-{:02}",
        local.year, local.month, local.day
    ));
    let mut hour = local.hour as f64 + local.minute as f64 / 60.0 + local.second as f64 / 3600.0;
    if ui
        .add(
            egui::Slider::new(&mut hour, 0.0..=23.9997)
                .text("Предпросмотр, ч")
                .fixed_decimals(2),
        )
        .changed()
    {
        let seconds = (hour * 3600.0).round().clamp(0.0, 86399.0) as u32;
        local.hour = (seconds / 3600) as u8;
        local.minute = (seconds / 60 % 60) as u8;
        local.second = (seconds % 60) as u8;
        world.preview_time_of_day_local(local);
    }
    ui.horizontal_wrapped(|ui| {
        let running = world.time_of_day_preview_playing();
        if ui
            .button(if running {
                "Предпросмотр ■"
            } else {
                "Предпросмотр ▶"
            })
            .on_hover_text("Изменяет только вид редактора, без событий и сохранения в сцену")
            .clicked()
        {
            world.set_time_of_day_preview_playing(!running);
        }
        if ui
            .button("Сброс")
            .on_hover_text("Вернуться к начальному времени сцены")
            .clicked()
        {
            world.reset_time_of_day_preview();
        }
    });
}

fn sun_curve_controls(ui: &mut egui::Ui, keys: &mut Vec<SunKey>) {
    egui::CollapsingHeader::new("Кривая движения Солнца")
        .default_open(false)
        .show(ui, |ui| {
            let mut remove = None;
            let can_remove = keys.len() > 2;
            for (i, key) in keys.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("Ключ {}", i + 1));
                        if ui
                            .add_enabled(can_remove, egui::Button::new("Удалить").small())
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
                    labelled_drag(ui, "Часы", &mut key.hour, 0.0..=23.9997, 0.1);
                    labelled_drag(ui, "Азимут°", &mut key.azimuth_deg, 0.0..=359.999, 0.5);
                    labelled_drag(ui, "Высота°", &mut key.elevation_deg, -90.0..=90.0, 0.5);
                });
                ui.separator();
            }
            if let Some(i) = remove {
                keys.remove(i);
            }
            if keys.len() < 64 && ui.button("Добавить ключ").clicked() {
                let hour = (0..96)
                    .map(|h| h as f32 * 0.25)
                    .find(|h| keys.iter().all(|k| (k.hour - h).abs() > 0.01));
                if let Some(hour) = hour {
                    keys.push(SunKey {
                        hour,
                        azimuth_deg: 180.0,
                        elevation_deg: 0.0,
                    });
                }
            }
            ui.small("Циклическая интерполяция, азимут — по короткой дуге.");
        });
}

fn light_curve_controls(ui: &mut egui::Ui, title: &str, keys: &mut Vec<LightKey>) {
    egui::CollapsingHeader::new(title)
        .default_open(false)
        .show(ui, |ui| {
            let mut remove = None;
            let can_remove = keys.len() > 2;
            for (i, key) in keys.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("Ключ {}", i + 1));
                        if ui
                            .add_enabled(can_remove, egui::Button::new("Удалить").small())
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
                    labelled_drag(ui, "Высота°", &mut key.elevation_deg, -90.0..=90.0, 0.5);
                    ui.horizontal(|ui| {
                        ui.label("Оттенок");
                        ui.color_edit_button_rgb(&mut key.tint);
                    });
                    labelled_drag(ui, "Прямой свет ×", &mut key.intensity, 0.0..=8.0, 0.02);
                    labelled_drag(ui, "Размер диска ×", &mut key.size, 0.0..=8.0, 0.02);
                    labelled_drag(ui, "Фоновый свет ×", &mut key.ambient, 0.0..=8.0, 0.02);
                });
                ui.separator();
            }
            if let Some(i) = remove {
                keys.remove(i);
            }
            if keys.len() < 64 && ui.button("Добавить ключ").clicked() {
                if let Some(elevation_deg) = (-90..=90)
                    .map(|h| h as f32)
                    .find(|h| keys.iter().all(|k| (k.elevation_deg - h).abs() > 0.01))
                {
                    keys.push(LightKey {
                        elevation_deg,
                        tint: [1.0; 3],
                        intensity: 1.0,
                        size: 1.0,
                        ambient: 1.0,
                    });
                }
            }
        });
}

fn night_controls(ui: &mut egui::Ui, settings: &mut TimeOfDaySettings) {
    egui::CollapsingHeader::new("Ночное небо")
        .default_open(false)
        .show(ui, |ui| {
            let night = &mut settings.night;
            ui.checkbox(&mut night.moon_enabled, "Луна");
            if night.moon_enabled {
                labelled_drag(
                    ui,
                    "Яркость Луны",
                    &mut night.moon_brightness,
                    0.0..=64.0,
                    0.02,
                );
                labelled_drag(
                    ui,
                    "Лунный фоновый свет",
                    &mut night.moon_ambient,
                    0.0..=4.0,
                    0.01,
                );
                if settings.mode == TimeMode::Curve {
                    let mut manual = night.curve_moon_angles.is_some();
                    if ui.checkbox(&mut manual, "Ручное положение Луны").changed()
                    {
                        night.curve_moon_angles = manual.then_some([0.0, 35.0]);
                    }
                    if let Some(angles) = night.curve_moon_angles.as_mut() {
                        labelled_drag(ui, "Азимут Луны°", &mut angles[0], 0.0..=359.999, 0.5);
                        labelled_drag(ui, "Высота Луны°", &mut angles[1], -90.0..=90.0, 0.5);
                    }
                }
            }
            ui.checkbox(&mut night.stars_enabled, "Звёзды");
            if night.stars_enabled {
                labelled_drag(
                    ui,
                    "Яркость звёзд",
                    &mut night.stars_brightness,
                    0.0..=64.0,
                    0.02,
                );
            }
            ui.checkbox(
                &mut night.overlay_authored_sky,
                "Дополнить HDRI / Sky Graph",
            );
        });
}

fn season_controls(ui: &mut egui::Ui, settings: &mut TimeOfDaySettings) {
    use crate::world::time_of_day::season::Hemisphere;
    egui::CollapsingHeader::new("Сезоны")
        .default_open(false)
        .show(ui, |ui| {
            let label = |h| match h {
                Hemisphere::Auto => "По широте",
                Hemisphere::North => "Северное",
                Hemisphere::South => "Южное",
                Hemisphere::Off => "Отключено",
            };
            ui.label("Полушарие");
            egui::ComboBox::from_id_salt("tod_hemisphere")
                .selected_text(label(settings.seasons.hemisphere))
                .show_ui(ui, |ui| {
                    for choice in [
                        Hemisphere::Auto,
                        Hemisphere::North,
                        Hemisphere::South,
                        Hemisphere::Off,
                    ] {
                        ui.selectable_value(
                            &mut settings.seasons.hemisphere,
                            choice,
                            label(choice),
                        );
                    }
                });
            if settings.seasons.hemisphere != Hemisphere::Off {
                for (season, profile) in ["Весна", "Лето", "Осень", "Зима"]
                    .into_iter()
                    .zip(&mut settings.seasons.profiles)
                {
                    ui.push_id(season, |ui| {
                        ui.label(season);
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Оттенок");
                            ui.color_edit_button_rgb(&mut profile.tint);
                        });
                        labelled_drag(ui, "Фоновый свет ×", &mut profile.ambient, 0.0..=32.0, 0.02);
                    });
                }
            }
            ui.small("По широте: на экваторе сезоны отключены. Профили смешиваются плавно.");
        });
}

fn settings_controls(ui: &mut egui::Ui, settings: &mut TimeOfDaySettings) {
    ui.label("Режим освещения");
    egui::ComboBox::from_id_salt("tod_mode")
        .selected_text(mode_label(settings.mode))
        .show_ui(ui, |ui| {
            for mode in [TimeMode::Manual, TimeMode::Curve, TimeMode::Astronomy] {
                ui.selectable_value(&mut settings.mode, mode, mode_label(mode));
            }
        });
    if settings.mode == TimeMode::Manual {
        ui.small("Направление и яркость задаются в разделе «Освещение».");
        egui::CollapsingHeader::new("Часы и календарь")
            .default_open(false)
            .show(ui, |ui| clock_controls(ui, settings));
        return;
    }
    clock_controls(ui, settings);
    ui.separator();
    labelled_drag(
        ui,
        "Широта°",
        &mut settings.observer.latitude_deg,
        -90.0..=90.0,
        0.1,
    );
    labelled_drag(
        ui,
        "Долгота°",
        &mut settings.observer.longitude_deg,
        -180.0..=180.0,
        0.1,
    );
    labelled_drag(
        ui,
        "Север°",
        &mut settings.observer.north_yaw_deg,
        -180.0..=180.0,
        0.5,
    );
    if settings.mode == TimeMode::Astronomy
        && !(2000..=2100).contains(&settings.clock.initial_local.year)
    {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "За пределами 2000–2100 точность не гарантируется.",
        );
    }
    labelled_drag(
        ui,
        "Порог горизонта°",
        &mut settings.horizon_deg,
        -90.0..=90.0,
        0.1,
    );
    if settings.mode == TimeMode::Curve {
        sun_curve_controls(ui, &mut settings.curve);
    }
    light_curve_controls(ui, "Утренний свет", &mut settings.morning);
    light_curve_controls(ui, "Вечерний свет", &mut settings.evening);
    night_controls(ui, settings);
    season_controls(ui, settings);
}

fn runtime_clock_controls(ui: &mut egui::Ui, world: &mut World) {
    let local = CivilDateTime::from_utc_micros(
        world.time_state.utc_micros,
        world.time_of_day.clock.utc_offset_minutes,
    );
    ui.label(format!(
        "Местное время: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.year, local.month, local.day, local.hour, local.minute, local.second
    ));
    let mut paused = world.time_state.paused;
    if ui.checkbox(&mut paused, "Пауза игровых часов").changed() {
        world.set_time_of_day_paused(paused);
    }
    let mut speed = world.time_state.speed;
    labelled_drag(
        ui,
        "Скорость в Play, с/с",
        &mut speed,
        0.0..=1_000_000_000.0,
        1.0,
    );
    if speed != world.time_state.speed {
        world.set_time_of_day_speed(speed);
    }
    ui.small("Временные настройки Play. В сцену не записываются.");
}

fn resolved_labels(ui: &mut egui::Ui, world: &World) {
    if world.time_of_day.mode == TimeMode::Manual {
        return;
    }
    let resolved = world.resolved_daylight();
    ui.label("Положение Солнца");
    if let Some((season, fraction)) = world.time_of_day.seasons.season(
        world.time_state.utc_micros,
        world.time_of_day.clock.utc_offset_minutes,
        world.time_of_day.observer.latitude_deg,
    ) {
        let label = match season {
            graphon_alife::CalendarSeason::Spring => "Весна",
            graphon_alife::CalendarSeason::Summer => "Лето",
            graphon_alife::CalendarSeason::Autumn => "Осень",
            graphon_alife::CalendarSeason::Winter => "Зима",
        };
        ui.small(format!("Сезон: {label}, {:.0}%", fraction * 100.0));
    }
    ui.monospace(format!("Азимут {:.2}°", resolved.azimuth_deg));
    ui.monospace(format!("Высота {:.2}°", resolved.elevation_deg));
    let overrides = &world.time_overrides;
    for (name, on) in [
        ("азимут", overrides.azimuth_deg.is_some()),
        ("высота", overrides.elevation_deg.is_some()),
        ("интенсивность", overrides.intensity.is_some()),
        ("цвет", overrides.color.is_some()),
        ("фон неба", overrides.ambient_sky.is_some()),
        ("фон земли", overrides.ambient_ground.is_some()),
        ("время", overrides.hours.is_some()),
    ] {
        if on {
            ui.small(format!("Секвенция: {name}"));
        }
    }
}

pub(super) fn time_of_day_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new(egui::RichText::new("Время суток и астрономия").strong())
        .id_salt("world_time_of_day")
        .default_open(world.time_of_day.mode != TimeMode::Manual)
        .show(ui, |ui| {
            let modal_open = crate::editor::save_prompt::pending(session);
            let editable = session.can_switch_active_scene(world) && !modal_open;
            if !editable {
                ui.small("Остановите Play или секвенцию, чтобы изменить настройки сцены.");
            }
            ui.add_enabled_ui(editable, |ui| {
                let mut settings = world.time_of_day.clone();
                settings_controls(ui, &mut settings);
                if settings != world.time_of_day {
                    let before = world.time_of_day.clone();
                    if world.set_time_of_day_settings(settings) {
                        let gesture = ui.input(|i| i.pointer.press_start_time()).map(f64::to_bits);
                        session.push_time_of_day(before, world.time_of_day.clone(), gesture);
                    } else {
                        session.add_toast(
                            crate::toast::Kind::Warn,
                            "Проверьте дату и уникальность ключей времени суток.",
                        );
                    }
                }
                if !world.playing && world.time_of_day.mode != TimeMode::Manual {
                    preview_controls(ui, world);
                }
            });
            if world.playing {
                ui.add_enabled_ui(!modal_open, |ui| runtime_clock_controls(ui, world));
            }
            resolved_labels(ui, world);
        });
}
