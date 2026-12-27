use super::particles_section_guard::{assert_fully_visible, run_details, TextBox};
use crate::scene::SceneData;
use crate::world::{SkyMode, World};
use graphon_render::snapshot::SkySource;

fn label_center(texts: &[TextBox], label: &str) -> egui::Pos2 {
    texts
        .iter()
        .find(|(text, rect, clip)| text == label && clip.contains(rect.center()))
        .unwrap_or_else(|| {
            panic!(
                "Missing visible {label:?}: {:?}",
                texts.iter().map(|t| &t.0).collect::<Vec<_>>()
            )
        })
        .1
        .center()
}

/// Exercise the actual World inspector's picker using pointer press/release, not a direct setter.
#[test]
fn sky_selection_inspector_switches_source_and_shows_broken_assets() {
    for dock in [true, false] {
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut scene = SceneData::demo();
            scene.sky_env_rel = Some("__sky_selection_missing.hdr".into());
            scene.sky_graph_rel = Some("__sky_selection_missing.gsg".into());
            let mut world = World::from_scene(&scene);
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = dock;
            session.select_world();

            for (current, next, expected) in [
                ("процедурное", "HDRI", SkyMode::Hdri),
                ("HDRI", "шейдер-граф", SkyMode::Graph),
                ("шейдер-граф", "процедурное", SkyMode::Procedural),
            ] {
                {
                    let mut frame =
                        |events| run_details(&ctx, &mut world, &mut session, dock, events);
                    for label in [current, next] {
                        frame(vec![]);
                        let pos = label_center(&frame(vec![]), label);
                        for pressed in [true, false] {
                            frame(vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ]);
                        }
                    }
                }
                assert_eq!(world.sky_mode(), expected);
                assert!(matches!(
                    (expected, world.sky_source()),
                    (SkyMode::Procedural, SkySource::Procedural)
                        | (SkyMode::Graph, SkySource::Graph(None))
                        | (SkyMode::Hdri, SkySource::Hdri(None))
                ));
                let texts = run_details(&ctx, &mut world, &mut session, dock, vec![]);
                assert_fully_visible(&texts, "Яркость", dock);
                if expected != SkyMode::Procedural {
                    assert_fully_visible(&texts, "Источник неба недоступен", dock);
                } else {
                    assert!(!texts
                        .iter()
                        .any(|(s, _, _)| s == "Источник неба недоступен"));
                }
            }
        }
    }
}

#[test]
fn atmosphere_inspector_visibility_and_undo() {
    use graphon_render::atmosphere::{AuroraMode, CloudMode};
    for dock in [true, false] {
        let ctx = egui::Context::default();
        let mut scene = SceneData::demo();
        scene.sky_mode = SkyMode::Atmosphere;
        scene.atmosphere.clouds.mode = CloudMode::Dynamic2D;
        scene.atmosphere.aurora.mode = AuroraMode::Flat;
        let mut world = World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = dock;
        session.select_world();
        let mut texts = vec![];
        for _ in 0..4 {
            texts = run_details(&ctx, &mut world, &mut session, dock, vec![]);
        }
        let pos = label_center(&texts, "Атмосфера");
        for _ in 0..24 {
            if texts
                .iter()
                .any(|(s, r, clip)| s == "Взвесь вручную" && clip.contains_rect(*r))
            {
                break;
            }
            texts = run_details(
                &ctx,
                &mut world,
                &mut session,
                dock,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::MouseWheel {
                        phase: egui::TouchPhase::Move,
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -50.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        for label in [
            "Ветер Z, м/с",
            "Северное сияние",
            "Скорость, м/с",
            "Взвесь вручную",
        ] {
            assert_fully_visible(&texts, label, dock);
        }
        assert_eq!(
            world.atmosphere, scene.atmosphere,
            "idle inspector edited the sky"
        );
        let before = world.atmosphere;
        world.atmosphere.aurora.mode = AuroraMode::Volumetric;
        world.atmosphere.moisture = 0.8;
        session.push_atmosphere(before, world.atmosphere);
        session.undo(&mut world);
        assert_eq!(world.atmosphere, before);
        session.redo(&mut world);
        assert_eq!(world.atmosphere.aurora.mode, AuroraMode::Volumetric);
        assert_eq!(world.atmosphere.moisture, 0.8);
    }
}

#[test]
fn volumetric_cloud_inspector_visibility_undo_and_click() {
    use graphon_render::atmosphere::{CloudMode, CloudProfile};
    for dock in [true, false] {
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut scene = SceneData::demo();
            scene.sky_mode = SkyMode::Atmosphere;
            scene.atmosphere.clouds.mode = CloudMode::Volumetric;
            let mut world = World::from_scene(&scene);
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = dock;
            session.select_world();

            let mut texts = vec![];
            for _ in 0..4 {
                texts = run_details(&ctx, &mut world, &mut session, dock, vec![]);
            }
            let pos = label_center(&texts, "Атмосфера");
            for _ in 0..48 {
                if texts
                    .iter()
                    .any(|(s, r, clip)| s == "Средний" && clip.contains_rect(*r))
                {
                    break;
                }
                texts = run_details(
                    &ctx,
                    &mut world,
                    &mut session,
                    dock,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::MouseWheel {
                            phase: egui::TouchPhase::Move,
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0., -50.),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_fully_visible(&texts, "Профиль", dock);
            assert_fully_visible(&texts, "Зерно шума", dock);
            assert_fully_visible(&texts, "Средний", dock);

            let before = world.atmosphere;
            assert_eq!(before.clouds.profile, CloudProfile::High);
            let click_pos = label_center(&texts, "Средний");
            for pressed in [true, false] {
                run_details(
                    &ctx,
                    &mut world,
                    &mut session,
                    dock,
                    vec![
                        egui::Event::PointerMoved(click_pos),
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(world.atmosphere.clouds.profile, CloudProfile::Medium);
            assert_ne!(world.atmosphere, before);
            session.undo(&mut world);
            assert_eq!(world.atmosphere, before);
            session.redo(&mut world);
            assert_eq!(world.atmosphere.clouds.profile, CloudProfile::Medium);
        }
    }
}

#[test]
fn cloud_thickness_map_picker_clear_and_undo_visible() {
    use graphon_render::atmosphere::CloudMode;
    for dock in [true, false] {
        for ppp in [1.0, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let mut scene = SceneData::empty();
            scene.sky_mode = SkyMode::Atmosphere;
            scene.atmosphere.clouds.mode = CloudMode::Volumetric;
            scene.atmosphere.clouds.thickness_map_scale_m = 781.;
            scene.cloud_thickness_map = Some(crate::scene::GesRef {
                uid: 0,
                path: "absent/qa_mask.png".into(),
            });
            let mut world = World::from_scene(&scene);
            world.asset_db.by_rel.clear();
            world.asset_db.by_rel.insert("absent/qa_new.png".into(), 17);
            world
                .asset_db
                .by_rel
                .insert("absent/qa_volume.ktx2".into(), 18);
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = dock;
            session.select_world();
            {
                let mut frame = |events| run_details(&ctx, &mut world, &mut session, dock, events);
                for _ in 0..4 {
                    frame(vec![]);
                }
                let mut texts = frame(vec![]);
                let scroll = label_center(&texts, "Атмосфера");
                for _ in 0..40 {
                    if texts
                        .iter()
                        .any(|(s, r, clip)| s == "Масштаб карты, м" && clip.contains_rect(*r))
                    {
                        break;
                    }
                    texts = frame(vec![
                        egui::Event::PointerMoved(scroll),
                        egui::Event::MouseWheel {
                            phase: egui::TouchPhase::Move,
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0., -50.),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                }
                for label in ["Карта толщины", "qa_mask.png", "Масштаб карты, м"]
                {
                    assert_fully_visible(&texts, label, dock);
                }
                let slider = texts
                    .iter()
                    .find(|(s, r, clip)| {
                        s.parse::<f32>().ok() == Some(781.) && clip.contains(r.center())
                    })
                    .expect("visible scale value")
                    .1
                    .center();
                let moved = slider + egui::vec2(36., 0.);
                frame(vec![
                    egui::Event::PointerMoved(slider),
                    egui::Event::PointerButton {
                        pos: slider,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                frame(vec![egui::Event::PointerMoved(moved)]);
                frame(vec![egui::Event::PointerButton {
                    pos: moved,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
                for label in [
                    "qa_mask.png",
                    "qa_new.png",
                    "Выбрать",
                    "qa_new.png",
                    "Без карты",
                    "Выбрать",
                ] {
                    if label == "qa_new.png" && crate::texture_picker::is_open(&ctx) {
                        assert!(frame(vec![])
                            .iter()
                            .all(|(s, _, _)| !s.contains("qa_volume.ktx2")));
                    }
                    let pos = label_center(&frame(vec![]), label);
                    for pressed in [true, false] {
                        frame(vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]);
                    }
                    frame(vec![]);
                }
            }
            assert_ne!(world.atmosphere.clouds.thickness_map_scale_m, 781.);
            assert_eq!(
                world.atmosphere.clouds.scale_m,
                scene.atmosphere.clouds.scale_m
            );
            assert_eq!(world.cloud_thickness.selected, None);
            session.undo(&mut world);
            assert_eq!(
                world.cloud_thickness.selected.as_ref().unwrap().path,
                "absent/qa_new.png"
            );
            session.redo(&mut world);
            assert!(world.cloud_thickness.selected.is_none());
        }
    }
}
