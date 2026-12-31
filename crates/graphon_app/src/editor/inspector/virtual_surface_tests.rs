//! Layout guard on a real mesh + session: scroll to and select surface 255.
use super::surfaces_section;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect};
use graphon_render::mesh::{cube, MeshSurface};

#[test]
fn narrow_surfaces_selects_real_mesh_tail_in_dock_and_window() {
    let scene = crate::scene::SceneData::from_ges_str(
        r"
scene: { version: 1, name: 'surface-list' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: Parts
    mesh:
      source: { path: procedural:cube }
",
        &crate::asset_ids::AssetRegistry::empty(),
    )
    .unwrap();
    let mut world = crate::world::World::from_scene(&scene);
    let mesh = world.instances[0].instance.mesh;
    let mut geometry = cube();
    geometry.indices = geometry.indices[..3].repeat(256);
    let parts: Vec<_> = (0..256)
        .map(|i| MeshSurface {
            name: format!("part {i}"),
            first_index: i * 3,
            index_count: 3,
        })
        .collect();
    assert!(std::sync::Arc::make_mut(&mut world.meshes).replace_full(
        mesh,
        geometry,
        None,
        None,
        None,
        parts,
        vec![],
        vec![]
    ));
    for floating in [false, true] {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let rows = session.details.surface_rows.resolve(
            world.scene_serial,
            world.instances[0].id,
            mesh,
            &world.meshes,
        );
        assert_eq!(rows.len(), 256);
        let mut target = None;
        for frame in 0..10 {
            let events = if matches!(frame, 7 | 8) {
                let pos = target.expect("tail surface button is outside the clip rect");
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: frame == 7,
                        modifiers: Modifiers::NONE,
                    },
                ]
            } else {
                vec![]
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(460., 620.))),
                    time: Some(frame as f64 / 60.),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut body = |ui: &mut egui::Ui| {
                        egui::ScrollArea::vertical()
                            .max_height(280.)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                surfaces_section(ui, &mut world, &mut session, 0, &rows);
                                let r = ui.label("after surfaces");
                                if frame == 2 || frame == 4 {
                                    ui.scroll_to_rect_animation(
                                        r.rect,
                                        Some(egui::Align::BOTTOM),
                                        egui::style::ScrollAnimation::none(),
                                    );
                                }
                            });
                    };
                    if floating {
                        egui::Window::new("Details")
                            .fixed_size(egui::vec2(195., 295.))
                            .fixed_pos(egui::pos2(5., 5.))
                            .show(ui.ctx(), body);
                    } else {
                        egui::Panel::left("Details")
                            .exact_size(195.)
                            .show(ui, &mut body);
                    }
                },
            );
            for c in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &c.shape {
                    if t.galley.job.text.trim() == "part 255" {
                        let p = Rect::from_min_size(t.pos, t.galley.size()).center();
                        if c.clip_rect.contains(p) {
                            target = Some(p);
                        }
                    }
                }
            }
            out.textures_delta.clear();
        }
        assert_eq!(session.selected_surface, Some(255));
        assert!(
            session.surface_flash.is_some(),
            "selection did not resolve actual surface geometry"
        );
    }
}
