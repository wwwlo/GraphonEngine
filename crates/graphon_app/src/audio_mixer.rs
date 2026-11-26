//! Окно «Микшер»: шины/группы источников звука (аудио-микшер).
//!
//! Шины — плоский список имён с множителем громкости (и mute), живёт в
//! project.gproj ([`crate::project::AudioMixerSettings`]) — write-through,
//! как окно «Проект». OpenAL шин не знает: множитель применяется к
//! `AL_GAIN` каждого источника в `World::audio_frame` / дрене one-shot'ов.
//! Глобального «Мастера» в списке нет — это `master_gain` (громкость
//! слушателя); его слайдер вверху окна правит тот же источник, что и
//! инспектор (уходит в .ges со сценой).

use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_AUDIO_MIXER};
use crate::project::AudioBus;
use crate::world::World;

const AUDIO_MIXER_SPEC: DockSpec = DockSpec {
    panel_id: "audio_mixer_dock",
    side: DockSide::Right,
    panel_default: 300.0,
    panel_min: 220.0,
    win_width: 340.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_audio_mixer", "Прикрепить «Микшер» (правый док)")),
};

/// Док-часть пары: «Микшер» прикреплён правым доком.
pub(crate) fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &AUDIO_MIXER_SPEC,
        ui,
        session.audio_mixer_open,
        session.audio_mixer_docked,
        |ui| panel_body(ui, world),
    )
}

/// Плавающая часть пары: окно с крестиком и пином.
pub(crate) fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_AUDIO_MIXER);
    let out = floating_window_ui(
        &AUDIO_MIXER_SPEC,
        ui,
        session.audio_mixer_open,
        session.audio_mixer_docked,
        WIN_AUDIO_MIXER,
        saved,
        |ui| panel_body(ui, world),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_AUDIO_MIXER, rect);
    }
    session.audio_mixer_open = out.open;
    if out.pin_dock_clicked {
        session.audio_mixer_docked = true;
    }
}

/// Валидация нового имени шины: непустое (пусто — «Мастер», им шины не
/// бывает) и не занято другой шиной (одноимённые слились бы в множитель).
fn rename_ok(buses: &[AudioBus], idx: usize, new_name: &str) -> bool {
    !new_name.trim().is_empty()
        && !buses
            .iter()
            .enumerate()
            .any(|(j, b)| j != idx && b.name == new_name)
}

/// Переименование шины: правит имя и ссылки эмиттеров ТЕКУЩЕЙ сцены
/// (сцена помечается тронутой). Ноды .geb и другие сцены старое имя
/// сохранят — там фолбэк множителя 1.0 (комбо «шина» показывает имя
/// как есть; переназначение — вручную).
fn apply_rename(world: &mut World, idx: usize, new_name: String) {
    let old = std::mem::replace(&mut world.project.audio.buses[idx].name, new_name.clone());
    for e in world.emitters.iter_mut().filter(|e| e.bus == old) {
        e.bus = new_name.clone();
    }
    world.touch();
}

/// Число живых источников мира на шине (сценные эмиттеры + лупы поведений).
fn source_count(world: &World, bus: &str) -> usize {
    world.emitters.iter().filter(|e| e.bus == bus).count()
        + world.bg_sounds.iter().filter(|s| s.bus == bus).count()
}

/// Write-through на диск: тот же путь, откуда грузился проект
/// (как `project_window::save`).
fn save(world: &World) {
    if let Err(e) = world.project.save(&world.project_path) {
        log::warn!("проект: запись не удалась: {e}");
    }
}

/// Тело окна — общее для дока и плавающего окна.
pub(crate) fn panel_body(ui: &mut egui::Ui, world: &mut World) {
    // Мастер: громкость слушателя (SceneAudioSettings, уходит в .ges).
    ui.label("Мастер");
    if ui
        .add(egui::Slider::new(&mut world.audio.master_gain, 0.0..=4.0))
        .changed()
    {
        world.touch();
    }
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);

    let mut save_needed = false;
    let mut remove: Option<usize> = None;
    for i in 0..world.project.audio.buses.len() {
        let old_name = world.project.audio.buses[i].name.clone();
        let mut name_buf = old_name.clone();
        let mut renamed_to: Option<String> = None;
        ui.horizontal(|ui| {
            if ui
                .add_sized([130.0, 18.0], egui::TextEdit::singleline(&mut name_buf))
                .changed()
            {
                renamed_to = Some(name_buf);
            }
            if ui
                .checkbox(&mut world.project.audio.buses[i].muted, "M")
                .on_hover_text("Mute: глушит все источники шины (слайдер не трогает)")
                .changed()
            {
                save_needed = true;
            }
            if ui
                .small_button("✕")
                .on_hover_text(
                    "Удалить шину. Источники на ней сохранят имя — множитель даст 1.0 (фолбэк)",
                )
                .clicked()
            {
                remove = Some(i);
            }
        });
        if let Some(new_name) = renamed_to {
            if rename_ok(&world.project.audio.buses, i, &new_name) {
                apply_rename(world, i, new_name);
                save_needed = true;
            } else {
                log::warn!("микшер: имя «{new_name}» пусто или занято — переименование отклонено");
            }
        }
        // Слайдер и счётчик — после rename: строка уже под новым именем.
        let gain_resp = ui.add(egui::Slider::new(
            &mut world.project.audio.buses[i].gain,
            0.0..=2.0,
        ));
        if gain_resp.changed() {
            save_needed = true;
        }
        let count = source_count(world, &world.project.audio.buses[i].name);
        ui.small(format!("источников: {count}"));
        ui.add_space(6.0);
    }
    if let Some(i) = remove {
        world.project.audio.buses.remove(i);
        save_needed = true;
    }
    if ui.button("+ Шина").clicked() {
        // Первый свободный «Шина N» (после удалений индексы дырявые).
        let mut n = world.project.audio.buses.len() + 1;
        while world
            .project
            .audio
            .buses
            .iter()
            .any(|b| b.name == format!("Шина {n}"))
        {
            n += 1;
        }
        world
            .project
            .audio
            .buses
            .push(AudioBus::new(format!("Шина {n}")));
        save_needed = true;
    }
    if save_needed {
        save(world);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Страж (egui-layout-guard), оба варианта пары. Опорные подписи:
    /// «Мастер», «источников», «+ Шина» и имя тестовой шины; плавающее окно
    /// прогреваем кадром (первый прогон — sizing-пасс, шейпов нет).
    #[test]
    fn mixer_visible_headless_both_variants() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            world.project.audio.buses.push(AudioBus::new("SFX"));
            let mut session = crate::editor::test_session();
            session.audio_mixer_open = true;
            session.audio_mixer_docked = docked;
            let f = run(&ctx, &mut world, &mut session, docked);
            let f = run(&ctx, &mut world, &mut session, docked);
            let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
            for needle in ["Мастер", "источников", "+ Шина", "SFX"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
        }
    }

    /// Переименование шины: эмиттеры текущей сцены переписываются, занятое
    /// или пустое имя отклоняется (список не меняется).
    #[test]
    fn bus_rename_rewrites_emitters_and_validates() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.project.audio.buses = vec![AudioBus::new("а"), AudioBus::new("б")];
        world.emitters[0].bus = "а".into();

        assert!(rename_ok(&world.project.audio.buses, 0, "в"));
        assert!(!rename_ok(&world.project.audio.buses, 0, "б"), "имя занято");
        assert!(!rename_ok(&world.project.audio.buses, 0, "  "), "пустое");
        assert!(!rename_ok(&world.project.audio.buses, 0, ""), "мастер");

        apply_rename(&mut world, 0, "в".into());
        assert_eq!(world.project.audio.buses[0].name, "в");
        assert_eq!(
            world.emitters[0].bus, "в",
            "эмиттер переключился на новое имя"
        );
        assert_eq!(source_count(&world, "в"), 1);
        assert_eq!(source_count(&world, "а"), 0);
        // Второй эмиттер демо-сцены («Гул запада») — без шины, не тронут.
        assert!(world.emitters[1..].iter().all(|e| e.bus.is_empty()));
    }

    /// env-гейт GRAPHON_PANEL: открытость и прикрепление микшера под гейтом,
    /// без env — применяются (паттерн console/profiler).
    #[test]
    fn mixer_prefs_env_gated() {
        let mut s = crate::editor::test_session();
        s.audio_mixer_open = true;
        s.audio_mixer_docked = true;
        let ui = s.ui_snapshot();
        assert!(
            ui.audio_mixer_open && ui.audio_mixer_docked,
            "снапшот несёт флаги"
        );

        let mut c = crate::editor::test_session();
        let vp = c.viewport_snapshot();
        c.apply_ui_settings(&ui, &vp, true, false);
        assert!(
            !c.audio_mixer_open && !c.audio_mixer_docked,
            "GRAPHON_PANEL сильнее настроек"
        );

        let mut b = crate::editor::test_session();
        b.apply_ui_settings(&ui, &vp, false, false);
        assert!(
            b.audio_mixer_open && b.audio_mixer_docked,
            "без env применяются"
        );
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
}
