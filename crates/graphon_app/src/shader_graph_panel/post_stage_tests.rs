//! Real graph window and Save button. All files are unique temporary assets.
use super::{docked_ui, show, EditorSession, ShaderGraph, World};
use crate::content_browser::PreviewStore;
use egui::{Event, Pos2, Rect};
use graphon_render::shader_graph::PostStage;

const LEGACY: &str = "version: 3\nkind: post\nname: Stage QA\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: post-output\n";

struct Window {
    ctx: egui::Context,
    session: EditorSession,
    world: World,
    previews: PreviewStore,
    scale: f32,
    time: f64,
}

impl Window {
    fn new(rel: &str, docked: bool, scale: f32) -> Self {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.);
        let mut session = crate::editor::test_session();
        session.shader_editor_open = true;
        session.shader_editor_docked = docked;
        session.shader_editing = Some(rel.to_string());
        session.shader_panel.ensure_loaded(rel);
        session.shader_panel.details_open = true;
        session.shader_panel.blackboard_open = false;
        session.shader_panel.palette_open = false;
        session.shader_panel.previews_on = false;
        session.shader_panel.mat_preview_on = false;
        Self {
            ctx,
            session,
            world: World::new(),
            previews: Default::default(),
            scale,
            time: 0.,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Rect)> {
        self.time += 0.1;
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(2880., 1800.) / self.scale);
        let mut raw = egui::RawInput {
            time: Some(self.time),
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.scale);
        let mut out = self.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                if self.session.shader_editor_docked {
                    docked_ui(ui, &mut self.world, &mut self.session, &self.previews);
                } else {
                    show(ui, &mut self.world, &mut self.session, &self.previews);
                }
            });
        });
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

    fn click(&mut self, text: &str) {
        for _ in 0..3 {
            self.frame(vec![]);
        }
        let labels = self.frame(vec![]);
        let pos = labels
            .iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| {
                panic!(
                    "not fully visible: {text}, dock={}, scale={}: {labels:?}",
                    self.session.shader_editor_docked, self.scale
                )
            })
            .1
            .center();
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }
}

#[test]
fn post_stage_details_select_save_reload_docked_floating_1x_2x() {
    for docked in [true, false] {
        for scale in [1., 2.] {
            let tmp = std::env::temp_dir().join(format!(
                "graphon-post-stage-{}",
                crate::scene::new_scene_id()
            ));
            std::fs::create_dir(&tmp).unwrap();
            let file = tmp.join("post.gsg");
            let rel = file.to_str().unwrap().replace('\\', "/");
            std::fs::write(&file, LEGACY).unwrap();
            let mut window = Window::new(&rel, docked, scale);
            let mut current = PostStage::HdrStack;
            let mut uid = None;
            let original = ShaderGraph::from_gsg_str(LEGACY).unwrap();
            assert_eq!(window.session.shader_panel.model().post_stage, current);
            for next in [
                PostStage::BeforeTaa,
                PostStage::BeforeFinalAa,
                PostStage::HdrStack,
            ] {
                window.click(crate::post_stage_ui::label(current));
                window.click(crate::post_stage_ui::label(next));
                assert_eq!(window.session.shader_panel.model().post_stage, next);
                assert!(window.session.shader_panel.dirty);
                window.click("Сохранить (Ctrl+S)");
                assert!(!window.session.shader_panel.dirty);
                let text = std::fs::read_to_string(&file).unwrap();
                assert_eq!(text.contains("post_stage:"), next != PostStage::HdrStack);
                let saved = ShaderGraph::from_gsg_str(&text).unwrap();
                assert_eq!(saved.post_stage, next);
                assert_eq!(
                    saved.structure_key() == original.structure_key(),
                    next == PostStage::HdrStack
                );
                let id = window.world.shader_uid_of(&rel).unwrap();
                assert_eq!(*uid.get_or_insert(id), id, "Save preserves asset UID");
                assert_eq!(window.world.shader_graphs[&id].post_stage, next);
                window.session.shader_panel.reload();
                assert_eq!(window.session.shader_panel.model().post_stage, next);
                current = next;
            }
            // An external change with no draft reloads the selector as well.
            std::thread::sleep(std::time::Duration::from_millis(32));
            std::fs::write(&file, format!("{LEGACY}post_stage: before-final-aa\n")).unwrap();
            window.frame(vec![]);
            assert_eq!(
                window.session.shader_panel.model().post_stage,
                PostStage::BeforeFinalAa
            );
            std::fs::remove_dir_all(tmp).unwrap();
        }
    }
}
