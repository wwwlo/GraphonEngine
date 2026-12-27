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
