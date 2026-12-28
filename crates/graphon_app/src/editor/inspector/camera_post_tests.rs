//! Exercise the actual dock and floating window, including scrolling the
//! control into its clip before clicking. No widget state is set by the test.
use crate::details::{docked_ui, float_ui};
use crate::editor::WIN_DETAILS;
use crate::world::EntitySlot;
use crate::{
    editor::{test_session, EditorSession},
    scene::SceneData,
    world::World,
};
use egui::{Event, Pos2, Rect};

struct Panel {
    ctx: egui::Context,
    session: EditorSession,
    world: World,
    scale: f32,
    time: f64,
}

impl Panel {
    fn new(docked: bool, scale: f32) -> Self {
        let scene = SceneData::empty();
        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes("post-order-test.ges".into(), &scene, &world);
        session.add_camera(&mut world, (0., 0.));
        session.select_entity_slot(&world, EntitySlot::Camera(0));
        session.details.open = true;
        session.details.docked = docked;
        session
            .float_rects
            .insert(WIN_DETAILS.into(), [8., 8., 400., 440.]);
        Self {
            ctx: Default::default(),
            session,
            world,
            scale,
            time: 0.,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Rect)> {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1600., 960.) / self.scale);
        self.time += 0.1;
        let mut input = egui::RawInput {
            time: Some(self.time),
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.scale);
        let mut out = self.ctx.run_ui(input, |ui| {
            if self.session.details.docked {
                docked_ui(ui, &mut self.world, &mut self.session);
            } else {
                float_ui(ui, &mut self.world, &mut self.session);
            }
        });
        // Layout/headless guard: the font atlas updates have no GPU consumer here.
        out.textures_delta.clear();
        out.shapes
            .into_iter()
            .filter_map(|s| {
                let egui::epaint::Shape::Text(t) = s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                s.clip_rect
                    .intersect(screen)
                    .expand(1.)
                    .contains_rect(rect)
                    .then(|| (t.galley.job.text.clone(), rect))
            })
            .collect()
    }

    fn settled(&mut self) -> Vec<(String, Rect)> {
        for _ in 0..5 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }

    fn reveal(&mut self, label: &str, arrow: Option<&str>) -> Pos2 {
        let mut labels = self.settled();
        for direction in [-1., 1.] {
            for _ in 0..45 {
                if let Some((_, r)) = labels.iter().find(|(t, _)| t == label) {
                    if let Some(arrow) = arrow {
                        if let Some((_, a)) = labels
                            .iter()
                            .find(|(t, a)| t == arrow && (a.center().y - r.center().y).abs() < 5.)
                        {
                            return a.center();
                        }
                    } else {
                        return r.center();
                    }
                }
                // Inside the scroll body in both the left dock and the saved window.
                let at = egui::pos2(135., 210.);
                self.frame(vec![Event::PointerMoved(at)]);
                self.frame(vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., direction * 95.),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                }]);
                labels = self.settled();
            }
        }
        panic!(
            "inaccessible {label:?} {arrow:?}, dock={} scale={}: {labels:?}",
            self.session.details.docked, self.scale
        );
    }

    fn click(&mut self, label: &str, arrow: Option<&str>) {
        let mut at = self.reveal(label, arrow);
        self.frame(vec![Event::PointerMoved(at)]);
        at = self.reveal(label, arrow);
        self.frame(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }
}

#[test]
fn camera_post_empty_inspector_reaches_add_control_at_both_scales() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut panel = Panel::new(dock, scale);
            panel.reveal("Добавить пост-материал…", None);
            panel.reveal("Пост-материалы камеры", None);
            assert!(
                panel.world.view_camera.is_none(),
                "selecting a camera is not looking through it"
            );
        }
    }
}

use crate::scene::{CameraPostEntry, GesRef};
use graphon_render::shader_graph::{PostStage, SgKind, SgParamValue};

fn entry(uid: u64, gain: f32) -> CameraPostEntry {
    CameraPostEntry {
        graph: GesRef {
            uid,
            path: format!("qa/{uid}.gsg"),
        },
        params: [("gain".into(), SgParamValue::Scalar(gain))]
            .into_iter()
            .collect(),
    }
}

#[test]
fn camera_post_stage_controls_and_reset_do_not_edit_the_global_material() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut p = Panel::new(dock, scale);
            for (uid, name, stage) in [
                (11, "HDR A", PostStage::HdrStack),
                (12, "Temporal", PostStage::BeforeTaa),
                (13, "HDR B", PostStage::HdrStack),
            ] {
                let mut graph = graphon_render::ShaderGraph::code_shell(SgKind::Post);
                graph.name = name.into();
                graph.post_stage = stage;
                if uid == 13 {
                    graph
                        .params
                        .push(serde_yaml_ng::from_str("{name: gain, default: 0.5}").unwrap());
                }
                p.world.shader_graphs.insert(uid, graph);
                p.world
                    .shader_graph_paths
                    .insert(uid, format!("qa/{uid}.gsg"));
            }
            let stack = vec![entry(11, 1.), entry(12, 2.), entry(13, 3.), entry(9001, 4.)];
            p.world.cameras[0].post_stack = stack.clone();
            p.world.post_graph_uids = vec![13];
            p.world.post_sg_params.insert(13, entry(13, 9.).params);
            let version = p.world.scene_version;
            p.click("Temporal", Some("↓"));
            assert_eq!(p.world.cameras[0].post_stack, stack);
            p.click("HDR A", Some("↓"));
            assert_eq!(
                p.world.cameras[0].post_stack,
                [
                    stack[2].clone(),
                    stack[1].clone(),
                    stack[0].clone(),
                    stack[3].clone()
                ]
            );
            p.click("   параметры (1)", None);
            p.click("сброс", None);
            assert!(p.world.cameras[0].post_stack[0].params.is_empty());
            assert_eq!(p.world.post_sg_params[&13], entry(13, 9.).params);
            p.reveal("Недоступны", None);
            p.click("qa/9001.gsg", Some("×"));
            assert_eq!(p.world.cameras[0].post_stack.len(), 3);
            p.session.undo(&mut p.world);
            assert_eq!(p.world.cameras[0].post_stack[3], stack[3]);
            p.click("Очистить стек камеры", None);
            assert!(p.world.cameras[0].post_stack.is_empty());
            assert_eq!(p.world.post_graph_uids, [13]);
            assert_eq!(
                p.world.scene_version, version,
                "camera post UI must not invalidate geometry"
            );
        }
    }
}

#[test]
fn camera_post_history_targets_owning_scene_and_stable_id_after_duplicate_switch_and_delete() {
    let mut p = Panel::new(true, 1.);
    let original = p.world.cameras[0].id;
    let a = entry(101, 1.);
    let b = entry(102, 2.);
    p.session
        .edit_camera_post(&mut p.world, original, vec![a.clone()], None);
    p.session.duplicate_selected(&mut p.world);
    let dupe = p.world.cameras[1].id;
    assert_ne!(original, dupe);
    assert_eq!(p.world.cameras[1].post_stack, [a.clone()]);
    // Move the original camera into an additive owner to simulate an inactive scene.
    p.session.active_scene_mut().entity_ids.remove(&original);
    let owner = p
        .session
        .push_scene("other.ges".into(), SceneData::empty(), vec![original]);
    p.session.active_scene_mut().dirty = false;
    p.session
        .edit_camera_post(&mut p.world, original, vec![b.clone()], None);
    assert!(p.session.scenes[p.session.scene_index(owner).unwrap()].dirty);
    assert!(!p.session.is_dirty());
    assert_eq!(p.world.cameras[1].post_stack, [a.clone()]);
    // Undo must resolve by camera ID after a slot moved and another camera is inspected.
    p.world.cameras.swap(0, 1);
    p.session
        .select_entity_slot(&p.world, EntitySlot::Camera(0));
    p.session.undo(&mut p.world);
    assert_eq!(p.world.cameras[1].post_stack, [a.clone()]);
    assert_eq!(p.world.cameras[0].post_stack, [a.clone()]);
    p.world.playing = true;
    p.session.redo(&mut p.world);
    p.session
        .edit_camera_post(&mut p.world, original, vec![], None);
    assert_eq!(p.world.cameras[1].post_stack, [a.clone()]);
    p.world.playing = false;
    p.session.sequence_editor.preview = true;
    p.session.redo(&mut p.world);
    assert_eq!(p.world.cameras[1].post_stack, [a.clone()]);
    p.session.sequence_editor.preview = false;
    // Unloading a camera must not redirect an edit to the surviving slot or consume redo.
    let removed = p.world.cameras.remove(1);
    p.session.redo(&mut p.world);
    assert_eq!(p.world.cameras[0].post_stack, [a.clone()]);
    p.world.cameras.push(removed);
    p.session.redo(&mut p.world);
    assert_eq!(p.world.cameras[1].post_stack, [b.clone()]);
    assert!(!p.session.is_dirty());
    p.session
        .select_entity_slot(&p.world, EntitySlot::Camera(1));
    p.session.delete_selected(&mut p.world);
    assert!(!p.world.cameras.iter().any(|c| c.id == original));
    p.session.undo(&mut p.world);
    assert_eq!(p.world.cameras[1].post_stack, [b]);
    assert_eq!(p.world.cameras[0].post_stack, [a]);
}

#[test]
fn camera_post_picker_loads_graph_and_raw_post_once_but_refuses_surface_before_registration() {
    let dir = std::env::temp_dir().join(format!(
        "graphon-camera-post-{}-{}",
        std::process::id(),
        crate::scene::new_scene_id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let mut world = World::from_scene_in(
        &SceneData::empty(),
        &crate::asset_ids::AssetRegistry::empty(),
    );
    let fixture_root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/shader_graphs");
    for (name, accept) in [
        ("demo_post.gsg", true),
        ("examples/example_scanlines_post.wgsl", true),
        ("examples/example_triplanar_surface.wgsl", false),
    ] {
        let file = dir.join(std::path::Path::new(name).file_name().unwrap());
        std::fs::copy(fixture_root.join(name), &file).unwrap();
        let path = file.to_str().unwrap();
        let version = world.scene_version;
        let found = super::camera_post::load_entry(&mut world, path);
        if accept {
            let item = found.unwrap();
            assert_ne!(item.graph.uid, 0);
            assert_eq!(
                world.resolve_camera_post_uid(&item.graph),
                Some(item.graph.uid)
            );
            let registered = world.scene_version;
            assert_eq!(
                super::camera_post::load_entry(&mut world, path).unwrap(),
                item
            );
            assert_eq!(
                registered, world.scene_version,
                "another camera should reuse an existing Post asset"
            );
        } else {
            assert!(found.unwrap_err().contains("класса Post"));
            assert_eq!(
                version, world.scene_version,
                "unrelated Surface shader must not be loaded"
            );
            assert!(crate::asset_ids::read_meta(&file).is_none());
        }
    }
    assert!(super::camera_post::load_entry(&mut world, "bad.png").is_err());
    assert!(world.post_graph_uids.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn local_post_resource_inspector_reaches_controls_and_toggles_optic_override() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut p = Panel::new(dock, scale);
            p.session.add_post_volume(&mut p.world, (0., 0.));
            p.session
                .select_entity_slot(&p.world, EntitySlot::PostVolume(0));
            p.click("Ресурсы и пост-материалы", None);
            p.reveal("Добавить пост-материал…", None);
            p.click("Таблица цвета LUT", None);
            assert!(p.world.post_volumes[0]
                .profile
                .resources
                .lut_asset
                .is_some());
            p.reveal("Нейтральная", None);
            p.click("Таблица цвета LUT", None);
            assert!(p.world.post_volumes[0]
                .profile
                .resources
                .lut_asset
                .is_none());
            p.click("Маска Lens Dirt", None);
            assert!(p.world.post_volumes[0]
                .profile
                .resources
                .dirt_mask
                .is_some());
        }
    }
}

#[test]
fn local_post_profile_layout_and_undo_in_dock_float_at_both_scales() {
    use crate::scene::{LocalEffect, PostVolumeShape};
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut p = Panel::new(dock, scale);
            p.session.add_post_volume(&mut p.world, (0., 0.));
            p.session
                .select_entity_slot(&p.world, EntitySlot::PostVolume(0));
            let base = p.world.post_volumes[0].clone();
            let geometry = p.world.scene_version;
            p.reveal("Локальный профиль", None);
            p.reveal("Свое состояние", None);
            p.reveal("Ресурсы и пост-материалы", None);
            assert_eq!(
                p.world.post_volumes[0], base,
                "inspection must not author defaults"
            );
            p.click("Сфера", None);
            assert_eq!(p.world.post_volumes[0].shape, PostVolumeShape::Sphere);
            p.click("Свое состояние", None);
            assert!(p.world.post_volumes[0]
                .profile
                .effects
                .contains_key(&LocalEffect::Bloom));
            p.click("Интенсивность", None);
            assert!(p.world.post_volumes[0]
                .overrides
                .contains_key("bloom_intensity"));
            p.session.undo(&mut p.world);
            assert!(!p.world.post_volumes[0]
                .overrides
                .contains_key("bloom_intensity"));
            assert!(
                p.world.post_volumes[0]
                    .profile
                    .effects
                    .contains_key(&LocalEffect::Bloom),
                "one action per undo"
            );
            p.session.redo(&mut p.world);
            assert!(p.world.post_volumes[0]
                .overrides
                .contains_key("bloom_intensity"));
            p.session.sequence_editor.preview = true;
            let authored = p.world.post_volumes[0].clone();
            p.click("Свое состояние", None);
            assert_eq!(
                p.world.post_volumes[0], authored,
                "preview must not author changes"
            );
            assert_eq!(
                p.world.scene_version, geometry,
                "profile and local transform must not reset geometry"
            );
        }
    }
}

#[test]
fn cached_object_schema_resets_visible_override_and_follows_undo_at_both_scales() {
    const SHADER: u64 = 555_333;
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut p = Panel::new(dock, scale);
            p.session.add_object(&mut p.world, (0., 0.), "cube");
            let idx = p.world.instances.len() - 1;
            p.session
                .select_entity_slot(&p.world, EntitySlot::Object(idx));
            let (mut graph, name) = (graphon_render::ShaderGraph::new_surface("fixture"), "gain");
            graph
                .params
                .push(serde_yaml_ng::from_str("{name: gain, default: 0.25}").unwrap());
            p.world.shader_graphs.insert(SHADER, graph);
            p.world
                .shader_graph_paths
                .insert(SHADER, "fixtures/cache.gsg".into());
            p.session
                .assign_surface_shader(&mut p.world, idx, 0, SHADER);
            p.world.instances[idx]
                .instance
                .surface_mats
                .get_mut(&0)
                .unwrap()
                .sg_params
                .insert(name.into(), SgParamValue::Scalar(0.75));
            p.reveal(name, None);
            p.click(name, Some("сброс"));
            let has_override = |w: &World| {
                w.instances[idx].instance.surface_mats[&0]
                    .sg_params
                    .contains_key(name)
            };
            assert!(!has_override(&p.world));
            p.session.undo(&mut p.world);
            assert!(has_override(&p.world));
            p.reveal(name, Some("сброс"));
            p.session.redo(&mut p.world);
            assert!(!has_override(&p.world));
            p.world.shader_graphs.get_mut(&SHADER).unwrap().params[0].name = "reloaded".into();
            p.reveal("reloaded", None);
        }
    }
}

#[test]
fn sortable_camera_and_volume_preserve_duplicate_graph_instances_and_undo() {
    use crate::post_stage_ui::pointer_tests::drag;
    for volume in [false, true] {
        let mut p = Panel::new(!volume, if volume { 2. } else { 1. });
        let mut graph = graphon_render::ShaderGraph::code_shell(SgKind::Post);
        graph.name = "Repeated".into();
        p.world.shader_graphs.insert(11, graph.clone());
        graph.name = "Tail".into();
        p.world.shader_graphs.insert(12, graph);
        for id in [11, 12] {
            p.world
                .shader_graph_paths
                .insert(id, format!("qa/{id}.gsg"));
        }
        let stack = vec![entry(11, 0.1), entry(11, 0.9), entry(12, 0.4)];
        p.world.cameras[0].post_stack = stack.clone();
        if volume {
            p.session.add_post_volume(&mut p.world, (0., 0.));
            p.session
                .select_entity_slot(&p.world, EntitySlot::PostVolume(0));
            p.world.post_volumes[0].profile.resources.post_stack = stack.clone();
            p.click("Ресурсы и пост-материалы", None);
        }
        let before_undo = p.session.undo.len();
        // Bring the entire three-row group into the visible clip.
        p.reveal("Tail", Some("↓"));
        let (from, to) =
            crate::post_stage_ui::pointer_tests::points("Repeated", "Tail", 2, true, |events| {
                p.frame(events)
            });
        drag(from, to, |events| p.frame(events));
        let current = |w: &World| {
            if volume {
                w.post_volumes[0].profile.resources.post_stack.clone()
            } else {
                w.cameras[0].post_stack.clone()
            }
        };
        assert_eq!(
            current(&p.world),
            [stack[1].clone(), stack[2].clone(), stack[0].clone()],
            "volume={volume}"
        );
        assert_eq!(p.session.undo.len(), before_undo + 1);
        if volume {
            assert_eq!(p.world.cameras[0].post_stack, stack);
        }
        p.session.undo(&mut p.world);
        assert_eq!(current(&p.world), stack);
        p.session.redo(&mut p.world);
        assert_eq!(current(&p.world)[2], stack[0]);
    }
}
