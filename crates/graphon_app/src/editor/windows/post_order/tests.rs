//! Exercise the actual dock and floating window, including scrolling the
//! control into its clip before clicking. No widget state is set by the test.
use super::super::{main_docked_ui, main_float_ui, WIN_MAIN};
use crate::{
    editor::{test_session, EditorSession},
    scene::SceneData,
    world::World,
};
use egui::{Event, Pos2, Rect};
use graphon_render::snapshot::{PostEffect, PostEffectOrder};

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
        let world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes("post-order-test.ges".into(), &scene, &world);
        session.main_open = true;
        session.main_docked = docked;
        session
            .float_rects
            .insert(WIN_MAIN.into(), [8., 8., 400., 440.]);
        Self {
            ctx: Default::default(),
            session,
            world,
            scale,
            time: 0.,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Rect)> {
        self.frame_with_margin(events, 0.)
    }

    fn frame_with_margin(&mut self, events: Vec<Event>, edge_margin: f32) -> Vec<(String, Rect)> {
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
            if self.session.main_docked {
                main_docked_ui(ui, &mut self.world, &mut self.session);
            } else {
                main_float_ui(ui, &mut self.world, &mut self.session);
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
                    .shrink2(egui::vec2(0., edge_margin))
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
            self.session.main_docked, self.scale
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
fn post_order_controls_are_visible_and_reorder_in_dock_float_at_both_scales() {
    for docked in [true, false] {
        for scale in [1., 2.] {
            let mut panel = Panel::new(docked, scale);
            let version = panel.world.scene_version;
            panel.click("Порядок HDR-эффектов", None);
            panel.click("Цепочка Post Graph", Some("↑"));
            assert!(!panel.session.is_dirty(), "disabled first Up");
            panel.click("Цепочка Post Graph", Some("↓"));
            assert_eq!(
                panel.world.post.order.effects()[0],
                PostEffect::DepthOfField
            );
            assert!(panel.session.is_dirty());
            panel.click("Цепочка Post Graph", Some("↑"));
            assert_eq!(panel.world.post.order, PostEffectOrder::default());
            for label in [
                "Bloom: выборка HDR",
                "Экспозиция: замер HDR",
                "Lens Flares: выборка HDR",
            ] {
                panel.reveal(label, None);
            }
            panel.click("Lens Flares: выборка HDR", Some("↑"));
            assert_eq!(panel.world.post.order.effects()[3], PostEffect::LensFlares);
            panel.click("Исходный порядок", None);
            assert_eq!(panel.world.post.order, PostEffectOrder::default());
            assert_eq!(
                panel.world.scene_version, version,
                "post-only edit should not reset upstream lighting"
            );
            panel.reveal("Автоэкспозиция", None); // original sibling controls stay accessible
        }
    }
}

#[test]
fn global_post_materials_group_by_authored_stage_and_move_only_same_stage_slots() {
    use graphon_render::shader_graph::{PostStage, SgKind, SgParamValue};
    for docked in [true, false] {
        for scale in [1., 2.] {
            let mut panel = Panel::new(docked, scale);
            for (id, name, stage) in [
                (11, "First HDR", PostStage::HdrStack),
                (12, "Early", PostStage::BeforeTaa),
                (13, "Second HDR", PostStage::HdrStack),
                (14, "Display", PostStage::BeforeFinalAa),
            ] {
                let mut g = graphon_render::ShaderGraph::code_shell(SgKind::Post);
                g.name = name.into();
                g.post_stage = stage;
                panel.world.shader_graphs.insert(id, g);
                panel
                    .world
                    .shader_graph_paths
                    .insert(id, format!("qa/{id}.gsg"));
                panel.world.post_graph_uids.push(id);
            }
            let legacy = crate::world::ShaderCodeAsset {
                kind: SgKind::Post,
                rel: "qa/raw.wgsl".into(),
                source: String::new(),
                identity_hash: 1,
            };
            panel.world.shader_codes.insert(15, legacy);
            panel.world.post_graph_uids.push(15);
            panel.world.post_sg_params.insert(
                13,
                [("gain".into(), SgParamValue::Scalar(0.7))]
                    .into_iter()
                    .collect(),
            );
            panel.session.active_scene_mut().source.post_graphs = [
                "assets/qa/11.gsg",
                "assets/qa/missing.gsg",
                "assets/qa/12.gsg",
                "assets/qa/13.gsg",
                "assets/qa/14.gsg",
                "assets/qa/raw.wgsl",
            ]
            .map(String::from)
            .to_vec();
            panel.click("Глобальные пост-материалы", None);
            panel.click("Early", Some("↓"));
            assert!(
                !panel.session.is_dirty(),
                "only pre-TAA material cannot be moved"
            );
            panel.click("First HDR", Some("↓"));
            assert_eq!(panel.world.post_graph_uids, [13, 12, 11, 14, 15]);
            panel.click("raw.wgsl", Some("↑"));
            assert_eq!(panel.world.post_graph_uids, [13, 12, 15, 14, 11]);
            assert_eq!(
                panel.world.post_sg_params[&13]["gain"],
                SgParamValue::Scalar(0.7)
            );
            panel.reveal("Недоступен: assets/qa/missing.gsg", None);
            let mut saved = SceneData::empty();
            panel
                .session
                .active_scene_mut()
                .write_post_settings(&panel.world, &mut saved);
            assert_eq!(
                saved.post_graphs,
                [
                    "assets/qa/13.gsg",
                    "assets/qa/missing.gsg",
                    "assets/qa/12.gsg",
                    "assets/qa/raw.wgsl",
                    "assets/qa/14.gsg",
                    "assets/qa/11.gsg"
                ]
            );
            panel.session.undo(&mut panel.world);
            assert_eq!(panel.world.post_graph_uids, [11, 12, 13, 14, 15]);
        }
    }
}

#[test]
fn advanced_post_controls_click_in_dock_float_at_both_scales() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut panel = Panel::new(dock, scale);
            // A scene may be authored for a future renderer. Inspecting its controls is not an edit.
            panel.world.post.motion_blur.max_pixels = 999.;
            panel.click("Эффекты камеры и цвет", None);
            panel.click("Motion Blur", None);
            assert_eq!(panel.world.post.motion_blur.max_pixels, 999.);
            assert!(!panel.session.is_dirty());
            panel.click("Размытие движения", None);
            assert!(panel.world.post.motion_blur.enabled);
            panel.click("Motion Blur", None);
            panel.click("Bokeh DoF", None);
            panel.click("Физическая диафрагма", None);
            assert!(panel.world.post.bokeh_dof.enabled);
            panel.reveal("Сенсор, мм", None);
            panel.click("Bokeh DoF", None);
            panel.click("Local Exposure", None);
            panel.reveal("Предел, EV", None);
            panel.click("Local Exposure", None);
            panel.click("3D Color LUT", None);
            panel.click("Применять 3D LUT", None);
            panel.reveal("Выбрать .cube…", None);
            assert!(panel.world.post.lut3d.enabled && panel.session.is_dirty());
        }
    }
}

#[test]
fn advanced_post_one_undo_per_drag_never_merges_keyboard_or_separate_gestures() {
    let mut panel = Panel::new(true, 1.);
    let original = panel.world.advanced_post_state();
    for (angle, gesture) in [
        (25., Some(1)),
        (40., Some(1)),
        (55., Some(2)),
        (60., None),
        (65., None),
    ] {
        let mut next = panel.world.advanced_post_state();
        next.motion_blur.shutter_angle = angle;
        panel
            .session
            .edit_advanced_post(&mut panel.world, next, gesture);
    }
    assert_eq!(panel.session.undo.len(), 4);
    for angle in [60., 55., 40., original.motion_blur.shutter_angle] {
        panel.session.undo(&mut panel.world);
        assert_eq!(panel.world.post.motion_blur.shutter_angle, angle);
    }
    for angle in [40., 55., 60., 65.] {
        panel.session.redo(&mut panel.world);
        assert_eq!(panel.world.post.motion_blur.shutter_angle, angle);
    }
}

#[test]
fn lens_post_controls_visible_clickable_and_undoable_in_dock_float_at_both_scales() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut panel = Panel::new(dock, scale);
            panel.click("Эффекты камеры и цвет", None);
            panel.click("Lens Dirt", None);
            for (play, preview) in [(true, false), (false, true)] {
                panel.world.playing = play;
                panel.session.sequence_editor.preview = preview;
                panel.click("Грязь на линзе", None);
                assert!(!panel.world.post.lens_dirt.enabled && !panel.session.is_dirty());
            }
            panel.world.playing = false;
            panel.session.sequence_editor.preview = false;
            panel.click("Грязь на линзе", None);
            panel.reveal("Выбрать маску…", None);
            assert!(panel.world.post.lens_dirt.enabled);
            panel.click("Lens Dirt", None);
            panel.click("Lens Distortion", None);
            panel.click("Искажение объектива", None);
            panel.reveal("Автокадрирование", None);
            assert!(panel.world.post.lens_distortion.enabled);
            panel.click("Lens Distortion", None);
            panel.click("Anamorphic Streaks", None);
            panel.click("Анаморфные лучи", None);
            panel.reveal("Угол, °", None);
            assert!(panel.world.post.anamorphic_streaks.enabled);
            panel.click("Anamorphic Streaks", None);
            panel.click("Sharpen / Deblur", None);
            panel.click("Deblur", None);
            panel.reveal("Порог шума", None);
            assert_eq!(
                panel.world.post.sharpen_deblur.mode,
                graphon_render::SharpenDeblurMode::Deblur
            );
            panel.session.undo(&mut panel.world);
            assert_eq!(
                panel.world.post.sharpen_deblur.mode,
                graphon_render::SharpenDeblurMode::Legacy
            );
            panel.session.redo(&mut panel.world);
            assert_eq!(
                panel.world.post.sharpen_deblur.mode,
                graphon_render::SharpenDeblurMode::Deblur
            );
        }
    }
}

#[test]
fn kuwahara_controls_scroll_click_and_undo_in_dock_float_at_both_scales() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut panel = Panel::new(dock, scale);
            panel.click("Эффекты камеры и цвет", None);
            panel.click("Kuwahara", None);
            for (play, preview) in [(true, false), (false, true)] {
                panel.world.playing = play;
                panel.session.sequence_editor.preview = preview;
                panel.click("Живописный фильтр", None);
                assert!(!panel.world.post.kuwahara.enabled && !panel.session.is_dirty());
            }
            panel.world.playing = false;
            panel.session.sequence_editor.preview = false;
            panel.click("Живописный фильтр", None);
            panel.reveal("Радиус, пикс.", None);
            panel.reveal("Сила фильтра", None);
            assert!(panel.world.post.kuwahara.enabled && panel.session.is_dirty());
            panel.session.undo(&mut panel.world);
            assert!(!panel.world.post.kuwahara.enabled);
            panel.session.redo(&mut panel.world);
            assert!(panel.world.post.kuwahara.enabled);
        }
    }
}

#[test]
fn sortable_hdr_pointer_commits_once_on_drop_in_dock_float_at_both_scales() {
    for dock in [true, false] {
        for scale in [1., 2.] {
            let mut p = Panel::new(dock, scale);
            p.click("Порядок HDR-эффектов", None);
            // Drag from and to the interior of the actual clip. Near a scroll
            // edge egui_dnd intentionally scrolls the target out from underneath
            // the pointer, so fixed pre-drag coordinates no longer name that row.
            let (start, target) = crate::post_stage_ui::pointer_tests::points(
                "Цепочка Post Graph",
                "Bloom: выборка HDR",
                1,
                true,
                |events| p.frame_with_margin(events, 32.),
            );
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            p.frame(vec![Event::PointerMoved(start)]);
            p.frame(vec![button(start, true)]);
            let mut observed = vec![];
            for i in 1..=12 {
                let pos = start.lerp(target, i as f32 / 12.);
                let labels = p.frame(vec![Event::PointerMoved(pos)]);
                let bloom_y = labels
                    .iter()
                    .find(|(t, _)| t == "Bloom: выборка HDR")
                    .map(|(_, r)| r.center().y);
                observed.push((pos, bloom_y));
                assert_eq!(
                    p.world.post.order,
                    PostEffectOrder::default(),
                    "preview is not an edit"
                );
            }
            p.frame(vec![button(target, false)]);
            assert_eq!(
                p.world.post.order.effects()[2],
                PostEffect::ShaderGraphs,
                "dock={dock} scale={scale}, order={:?}, pointer / Bloom center y: {observed:?}",
                p.world.post.order
            );
            assert_eq!(p.session.undo.len(), 1);
            let after = p.world.post.order;
            p.session.undo(&mut p.world);
            assert_eq!(p.world.post.order, PostEffectOrder::default());
            p.session.redo(&mut p.world);
            assert_eq!(p.world.post.order, after);
        }
    }
}

#[test]
fn sortable_hdr_rejects_outside_escape_and_modal_during_drag() {
    use crate::post_stage_ui::pointer_tests::button;
    let mut p = Panel::new(false, 1.);
    p.click("Порядок HDR-эффектов", None);
    for mode in [
        "outside", "escape", "modal", "preview", "play", "replace", "stale",
    ] {
        let (start, target) = crate::post_stage_ui::pointer_tests::points(
            "Цепочка Post Graph",
            "Bloom: выборка HDR",
            1,
            true,
            |events| p.frame(events),
        );
        p.frame(vec![Event::PointerMoved(start)]);
        p.frame(vec![button(start, true)]);
        p.frame(vec![Event::PointerMoved(start + egui::vec2(0., 2.))]);
        p.frame(vec![Event::PointerMoved(target)]);
        let mut dest = target;
        match mode {
            "outside" => {
                dest = egui::pos2(760., 400.);
                p.frame(vec![Event::PointerMoved(dest)]);
            }
            "escape" => {
                p.frame(vec![Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            "modal" => {
                p.session.pending_guard = Some(crate::editor::PendingGuard {
                    action: crate::editor::GuardAction::Quit,
                });
            }
            "preview" => {
                p.session.sequence_editor.preview = true;
            }
            "play" => {
                p.world.playing = true;
            }
            "replace" => {
                let fresh = SceneData::empty();
                p.world = World::from_scene(&fresh);
                p.session
                    .reset_scenes("post-order-test.ges".into(), &fresh, &p.world);
            }
            "stale" => {
                p.world.post.order.move_by(0, 1);
            }
            _ => unreachable!(),
        }
        p.frame(vec![]);
        p.frame(vec![button(dest, false)]);
        let mut expected = PostEffectOrder::default();
        if mode == "stale" {
            expected.move_by(0, 1);
        }
        assert_eq!(p.world.post.order, expected, "{mode}");
        p.world.post.order = PostEffectOrder::default();
        assert!(p.session.undo.is_empty(), "{mode}");
        p.session.pending_guard = None;
        p.session.sequence_editor.preview = false;
        p.world.playing = false;
    }
}

#[test]
fn sortable_global_persists_stage_order_and_separates_each_drop_in_history() {
    use crate::post_stage_ui::pointer_tests::drag;
    use graphon_render::shader_graph::{PostStage, SgKind, SgParamValue};
    let mut p = Panel::new(true, 1.);
    for (id, name, stage) in [
        (11, "HDR A", PostStage::HdrStack),
        (12, "Temporal", PostStage::BeforeTaa),
        (13, "HDR B", PostStage::HdrStack),
        (14, "HDR C", PostStage::HdrStack),
    ] {
        let mut g = graphon_render::ShaderGraph::code_shell(SgKind::Post);
        g.name = name.into();
        g.post_stage = stage;
        p.world.shader_graphs.insert(id, g);
        p.world
            .shader_graph_paths
            .insert(id, format!("qa/{id}.gsg"));
        p.world.post_graph_uids.push(id);
    }
    p.world.post_sg_params.insert(
        11,
        [("gain".into(), SgParamValue::Scalar(0.7))]
            .into_iter()
            .collect(),
    );
    p.session.active_scene_mut().source.post_graphs = [
        "assets/qa/11.gsg",
        "assets/qa/missing.gsg",
        "assets/qa/12.gsg",
        "assets/qa/13.gsg",
        "assets/qa/14.gsg",
    ]
    .map(String::from)
    .to_vec();
    p.click("Глобальные пост-материалы", None);
    let (from, to) =
        crate::post_stage_ui::pointer_tests::points("HDR A", "HDR C", 1, true, |events| {
            p.frame(events)
        });
    drag(from, to, |events| p.frame(events));
    assert_eq!(p.world.post_graph_uids, [13, 12, 14, 11]);
    assert_eq!(p.session.undo.len(), 1);
    let mut saved = SceneData::empty();
    p.session
        .active_scene_mut()
        .write_post_settings(&p.world, &mut saved);
    assert_eq!(
        saved.post_graphs,
        [
            "assets/qa/13.gsg",
            "assets/qa/missing.gsg",
            "assets/qa/12.gsg",
            "assets/qa/14.gsg",
            "assets/qa/11.gsg"
        ]
    );
    let (from, to) =
        crate::post_stage_ui::pointer_tests::points("HDR A", "HDR B", 1, false, |events| {
            p.frame(events)
        });
    drag(from, to, |events| p.frame(events));
    assert_eq!(p.world.post_graph_uids, [11, 12, 13, 14]);
    assert_eq!(p.session.undo.len(), 2);
    p.session.undo(&mut p.world);
    assert_eq!(p.world.post_graph_uids, [13, 12, 14, 11]);
    assert_eq!(
        p.world.post_sg_params[&11]["gain"],
        SgParamValue::Scalar(0.7)
    );
}
