use super::*;
use crate::world::weather::Profile;

const CHOICES: [(Profile, &str); 5] = [
    (Profile::Authored, "Авторское небо"),
    (Profile::Clear, "Ясно"),
    (Profile::Cloudy, "Облачно"),
    (Profile::Overcast, "Пасмурно"),
    (Profile::Rain, "Дождь"),
];
fn label(profile: Profile) -> &'static str {
    CHOICES.iter().find(|p| p.0 == profile).unwrap().1
}
pub(super) fn weather_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let editable =
        session.can_switch_active_scene(world) && !crate::editor::save_prompt::pending(session);
    ui.add_enabled_ui(editable, |ui| {
        let before = world.weather;
        let mut settings = before;
        ui.label("Погода при запуске");
        egui::ComboBox::from_id_salt("initial_weather")
            .selected_text(settings.manual.map_or("Выкл.", label))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut settings.manual, None, "Выкл.");
                for (p, name) in CHOICES {
                    ui.selectable_value(&mut settings.manual, Some(p), name);
                }
            });
        if settings != before {
            world.set_weather_settings(settings);
            session.push_weather(before, settings);
        }
    });
    ui.separator();
    ui.label(if world.playing {
        "Управление в игре"
    } else {
        "Предпросмотр погоды"
    });
    let key = ui.id().with("transition_seconds");
    let mut seconds = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(30.);
    ui.horizontal_wrapped(|ui| {
        ui.label("Переход");
        if ui
            .add(
                egui::DragValue::new(&mut seconds)
                    .range(0.0..=3600.)
                    .suffix(" с"),
            )
            .changed()
        {
            ui.data_mut(|d| d.insert_temp(key, seconds));
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (p, name) in CHOICES {
            if ui.button(name).clicked() {
                world.transition_weather(p, seconds);
            }
        }
    });
    let w = world.weather_runtime;
    ui.label(format!(
        "{} · осталось {:.1} с",
        label(w.target()),
        w.remaining()
    ));
    ui.label(format!(
        "Дождь {:.0}% · ветер {:.1} м/с",
        w.sample().rain * 100.,
        w.sample().wind[0]
    ));
    ui.horizontal_wrapped(|ui| {
        if !world.playing
            && ui
                .button(if world.weather_preview {
                    "Пауза"
                } else {
                    "Продолжить"
                })
                .clicked()
        {
            world.weather_preview = !world.weather_preview;
        }
        if ui.button("Сброс погоды").clicked() {
            world.weather_preview = false;
            world.weather_runtime = world.weather.runtime();
        }
    });
}
