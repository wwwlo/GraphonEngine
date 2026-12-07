//! Independent per-scene camera dithering controls.
use super::*;
use graphon_render::snapshot::DitheringSettings;

pub(crate) fn show(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    if !session.dithering_open {
        return;
    }
    let before = world.shadows.dithering;
    let mut open = session.dithering_open;
    egui::Window::new("Dithering Reconstruction")
        .id(egui::Id::new("dithering_reconstruction_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([440.0, 650.0])
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| body(ui, &mut world.shadows.dithering));
        });
    session.dithering_open = open;
    if world.shadows.dithering != before {
        world.touch();
        session.push_dithering(before, world.shadows.dithering);
    }
}

fn body(ui: &mut egui::Ui, settings: &mut DitheringSettings) {
    ui.checkbox(
        &mut settings.complementary_alpha,
        "Complementary Blue Noise",
    )
    .on_hover_text("Стабильный синий шум; чередование фаз только при двухкадровой репроекции.");
    ui.add_enabled_ui(settings.complementary_alpha, |ui| {
        ui.checkbox(&mut settings.camera_two_frame, "Strict Two-Frame Resolve");
    });
    if !settings.strict_camera() {
        ui.small("Без реконструкции фаза синего шума фиксирована.");
    }
    ui.add_enabled_ui(settings.strict_camera(), |ui| {
        ui.checkbox(&mut settings.full_coverage, "Полная реконструкция покрытия")
            .on_hover_text("Два дополнительных прохода геометрии и À-Trous. Выключено: быстрый строгий resolve видимых поверхностей.");
        ui.add_enabled_ui(settings.full_coverage, |ui| {
            ui.checkbox(&mut settings.alternate_phases, "Чередование фаз (экспериментально)")
                .on_hover_text("Может мерцать при отклонении истории. Без этого переключателя маска статична.");
        });
        if !settings.full_coverage {
            ui.small("Быстрый режим: два raw-кадра, без повторного GBuffer и восстановления скрытых слоёв.");
        }
    });
    ui.separator();
    ui.heading("Временное сглаживание");
    ui.add_enabled_ui(settings.strict_camera(), |ui| {
        ui.checkbox(&mut settings.temporal, "Временная репроекция");
        ui.add_enabled_ui(settings.temporal, |ui| {
            ui.label("Кадры реконструкции");
            ui.add(egui::Slider::new(&mut settings.max_history, 1..=2));
        });
        ui.small(
            "Чередование фаз — только при репроекции двух кадров. Иначе маска статична. Рекурсивная история остальных эффектов отключается.",
        );
        ui.separator();
        ui.heading("Пространственное сглаживание");
        ui.add_enabled_ui(settings.full_coverage, |ui| {
            ui.checkbox(&mut settings.spatial, "À-Trous фильтрация");
            ui.add_enabled_ui(settings.spatial, |ui| {
                ui.label("Итерации À-Trous");
                ui.add(egui::Slider::new(&mut settings.atrous_iterations, 0..=5));
                ui.label("Чувствительность к дисперсии");
                ui.add(egui::Slider::new(
                    &mut settings.variance_sensitivity,
                    0.1..=8.0,
                ));
                ui.label("Резкость границ нормалей");
                ui.add(egui::Slider::new(
                    &mut settings.normal_sharpness,
                    1.0..=128.0,
                ));
                ui.checkbox(&mut settings.adaptive_tiles, "Адаптивные тайлы");
            });
            ui.small("Параметры также применяются к нерекурсивным фильтрам AO, GI, SSR и тумана.");
        });
    });
    ui.separator();
    if ui.button("Сброс Dithering").clicked() {
        *settings = DitheringSettings::default();
    }
    *settings = settings.sanitized();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dithering_window_visible_headless() {
        for size in [[1280.0, 720.0], [3840.0, 2160.0]] {
            let ctx = egui::Context::default();
            let mut world = World::new();
            let mut session = crate::editor::test_session();
            session.dithering_open = true;
            world.shadows.dithering.complementary_alpha = true;
            world.shadows.dithering.camera_two_frame = true;
            world.shadows.dithering.full_coverage = true;
            let before = world.shadows;
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0], size[1]),
                ));
                let mut full = ctx.run_ui(raw, |ctx| show(ctx, &mut world, &mut session));
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|clip| match &clip.shape {
                        egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            for label in [
                "Complementary Blue Noise",
                "Кадры реконструкции",
                "Чувствительность к дисперсии",
                "Адаптивные тайлы",
                "Сброс Dithering",
            ] {
                assert!(
                    texts.iter().any(|text| text.contains(label)),
                    "{label}: {texts:?}"
                );
            }
            assert_eq!(world.shadows, before);
        }
    }
}
