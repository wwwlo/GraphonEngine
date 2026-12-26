use super::*;

#[test]
#[ignore = "CPU layout A/B; requires a disposable test_terrain project as cwd"]
fn terrain_editor_asset_layout_bench() {
    use crate::{asset_ids::AssetRegistry, details, outliner, scene::SceneData, world::EntitySlot};
    let reg = AssetRegistry::scan_read_only(std::path::Path::new("assets"));
    let scene = SceneData::load("assets/scenes/test_terrain.ges", &reg).unwrap();
    let mut world = World::from_scene_in(&scene, &reg);
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    let mut multi = [0usize; 2];
    let mut n = 0;
    for _ in 0..64 {
        let ctx = egui::Context::default();
        crate::editor::fonts::install(&ctx);
        let mut session = crate::editor::test_session();
        session.select_entity_slot(&world, EntitySlot::Object(0));
        session.refs_dirty = false;
        session.outliner.open = true;
        session.outliner.docked = true;
        session.details.open = true;
        session.details.docked = true;
        session.browser.open = true;
        session.browser.docked = true;
        session.browser.params_open = true;
        let previews = PreviewStore::default();
        for frame in 0..6 {
            if frame == 3 {
                session
                    .browser
                    .select_single("meshes/GE_Bioreactor_T01.gem");
            }
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(2560., 1440.),
                )),
                time: Some(frame as f64 / 60.0),
                ..Default::default()
            };
            let t = std::time::Instant::now();
            let mut out = ctx.run_ui(raw, |ui| {
                browser_docked_ui(ui, &mut world, &mut session, &previews);
                details::docked_ui(ui, &mut world, &mut session);
                outliner::docked_ui(ui, &mut world, &mut session);
            });
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            out.textures_delta.clear();
            if frame == 3 || frame == 5 {
                let idx = usize::from(frame == 5);
                multi[idx] += usize::from(out.platform_output.num_completed_passes > 1);
                if idx == 0 {
                    cold.push(ms)
                } else {
                    warm.push(ms)
                }
                n = out.shapes.len();
            }
        }
    }
    for (name, mut a) in [("first-select", cold), ("steady", warm)] {
        a.sort_by(f64::total_cmp);
        let q = |p: f64| a[(a.len() as f64 * p).ceil() as usize - 1];
        println!("terrain UI 2560x1440 {name} n={} shape_count={n} multipass={multi:?} p50={:.4} p95={:.4} p99={:.4} ms",a.len(),q(0.50),q(0.95),q(0.99));
    }
}

/// Fixed metadata columns must not trigger a second layout of the whole editor.
#[test]
fn asset_metadata_and_mesh_import_are_visible_in_one_cold_pass() {
    for zoom in [1.0, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(zoom);
        let mut world = crate::world::World::new();
        let mut session = crate::editor::test_session();
        session.refs_dirty = false;
        session.browser.select_single("meshes/absent.glb");
        let previews = PreviewStore::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(540.0, 960.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |root| {
            egui::CentralPanel::default().show(root, |ui| {
                params_ui(ui, &mut world, &mut session, &previews)
            });
        });
        full.textures_delta.clear();
        let labels: Vec<_> = full
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        for required in ["Путь", "Масштаб", "Перевернуть V (UV)", "Сгладить нормали"]
        {
            assert!(
                labels.contains(&required),
                "missing {required} @ {zoom}x: {labels:?}"
            );
        }
        assert_eq!(
            full.platform_output.num_completed_passes, 1,
            "cold mesh metadata @ {zoom}x"
        );
    }
}

/// Exercise real pointer down/up on the retained mesh draft. Find the checkbox
/// from the painted row rather than hard-coding screen coordinates or IDs.
#[test]
fn mesh_import_row_accepts_pointer_in_panel_and_window_at_both_scales() {
    for zoom in [1.0, 2.0] {
        for floating in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut world = World::new();
            let mut session = crate::editor::test_session();
            session.refs_dirty = false;
            session.browser.select_single("meshes/absent.glb");
            let previews = PreviewStore::default();
            let frame = |events, session: &mut EditorSession, world: &mut World| {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1800., 1600.),
                    )),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |root| {
                    let body = |ui: &mut egui::Ui| params_ui(ui, world, session, &previews);
                    if floating {
                        egui::Window::new("Asset Browser")
                            .default_size(egui::vec2(440., 640.))
                            .show(root, body);
                    } else {
                        egui::Panel::right("asset inspector")
                            .default_size(440.)
                            .show(root, body);
                    }
                });
                out.textures_delta.clear();
                out
            };
            let _warm = frame(vec![], &mut session, &mut world);
            let warm = frame(vec![], &mut session, &mut world);
            let label = warm
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "Перевернуть V (UV)" => {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
                .expect("flip UV label");
            let point = warm
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.rect.center().x > label.max.x
                            && (r.rect.center().y - label.center().y).abs() < 5.0
                            && r.rect.width() < 24.0
                            && (r.rect.width() - r.rect.height()).abs() < 1.0 =>
                    {
                        Some(r.rect.center())
                    }
                    _ => None,
                })
                .expect("checkbox aligned with flip UV label");
            assert!(!session.browser.mesh_draft.as_ref().unwrap().1.flip_uv_v);
            for pressed in [true, false] {
                frame(
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                    &mut session,
                    &mut world,
                );
            }
            assert!(
                session.browser.mesh_draft.as_ref().unwrap().1.flip_uv_v,
                "mesh draft @ {zoom}x floating={floating}"
            );
        }
    }
}
