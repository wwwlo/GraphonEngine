use super::particles_section_guard::{assert_fully_visible, run_details, TextBox};
use crate::world::{time_of_day::TimeMode, World};

fn click_label(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut crate::editor::EditorSession,
    dock: bool,
    label: &str,
) {
    let texts = run_details(ctx, world, session, dock, vec![]);
    let (_, rect, _) = texts
        .iter()
        .find(|(t, r, c): &&TextBox| t == label && c.contains_rect(*r))
        .unwrap_or_else(|| panic!("Missing visible {label:?}: {texts:?}"));
    let pos = rect.center();
    for pressed in [true, false] {
        run_details(
            ctx,
            world,
            session,
            dock,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

#[test]
fn weather_inspector_preview_and_layout() {
    for dock in [true, false] {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = dock;
        session.select_world();
        if !dock {
            session.capture_float_rect(
                crate::editor::WIN_DETAILS,
                egui::Rect::from_min_size(egui::pos2(20., 20.), egui::vec2(300., 1240.)),
            );
        }
        for _ in 0..4 {
            run_details(&ctx, &mut world, &mut session, dock, vec![]);
        }
        click_label(&ctx, &mut world, &mut session, dock, "Погода");
        for _ in 0..20 {
            run_details(&ctx, &mut world, &mut session, dock, vec![]);
        }
        let texts = run_details(&ctx, &mut world, &mut session, dock, vec![]);
        for label in [
            "Погода при запуске",
            "Предпросмотр погоды",
            "Дождь",
            "Сброс погоды",
        ] {
            assert_fully_visible(&texts, label, dock);
        }
        click_label(&ctx, &mut world, &mut session, dock, "Дождь");
        assert!(world.weather_preview && world.weather.is_default());
        click_label(&ctx, &mut world, &mut session, dock, "Сброс погоды");
        assert!(!world.weather_runtime.active());
    }
}

#[test]
fn time_of_day_inspector_modes_preview_undo_and_layout() {
    for dock in [true, false] {
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = dock;
            session.select_world();
            if !dock {
                session.capture_float_rect(
                    crate::editor::WIN_DETAILS,
                    egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(300.0, 1240.0)),
                );
            }
            let authored = world.time_of_day.clone();
            for _ in 0..4 {
                run_details(&ctx, &mut world, &mut session, dock, vec![]);
            }
            let texts = run_details(&ctx, &mut world, &mut session, dock, vec![]);
            assert_fully_visible(&texts, "Время суток и астрономия", dock);
            assert_eq!(world.time_of_day, authored, "idle UI mutated settings");
            click_label(
                &ctx,
                &mut world,
                &mut session,
                dock,
                "Время суток и астрономия",
            );
            for _ in 0..20 {
                run_details(&ctx, &mut world, &mut session, dock, vec![]);
            }
            click_label(&ctx, &mut world, &mut session, dock, "Ручной");
            click_label(&ctx, &mut world, &mut session, dock, "Астрономия");
            assert_eq!(world.time_of_day.mode, TimeMode::Astronomy);
            let texts = run_details(&ctx, &mut world, &mut session, dock, vec![]);
            for label in [
                "Широта",
                "Долгота",
                "Север",
                "Местное время",
                "Предпросмотр",
                "Положение Солнца",
            ] {
                assert_fully_visible(&texts, label, dock);
            }
            let automatic = world.time_of_day.clone();
            let scene_version = world.scene_version;
            click_label(&ctx, &mut world, &mut session, dock, "Предпросмотр ▶");
            assert!(world.time_of_day_preview_playing());
            assert_eq!(world.time_of_day, automatic);
            assert_eq!(world.scene_version, scene_version, "preview dirtied scene");
            click_label(&ctx, &mut world, &mut session, dock, "Предпросмотр ■");
            assert!(!world.time_of_day_preview_playing());
            session.undo(&mut world);
            assert_eq!(world.time_of_day, authored);
            session.redo(&mut world);
            assert_eq!(world.time_of_day, automatic);
        }
    }
}
