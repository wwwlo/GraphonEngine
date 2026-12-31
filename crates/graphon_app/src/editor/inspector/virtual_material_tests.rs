//! Layout guard on the actual material property editor (not a synthetic renderer).
use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect};
use graphon_render::shader_graph::{SgParam, SgParamValue, SgTexture};

#[test]
fn narrow_material_inspector_edits_last_real_property_in_dock_and_window() {
    for window in [false, true] {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let mut session = crate::editor::test_session();
        let mut surface = crate::world::SurfaceMat {
            material: Default::default(),
            sg_params: Default::default(),
            material_asset: 0,
            material_params: Default::default(),
            transparent: false,
        };
        let params: Vec<SgParam> = (0..128)
            .map(|i| {
                let mut p: SgParam = serde_yaml_ng::from_str("{name: test, default: 1.0}").unwrap();
                p.name = format!("p{i}");
                if i == 127 {
                    p.default = SgParamValue::Bool(false);
                } else if i % 17 == 0 {
                    p.count = Some(64);
                } else if i % 5 == 0 {
                    p.default = SgParamValue::Texture(SgTexture::default());
                }
                p
            })
            .collect();
        let ctx = egui::Context::default();
        let mut click = None;
        let mut dirty = false;
        for frame in 0..10 {
            let events = if matches!(frame, 7 | 8) {
                let pos = click.expect("missing p127 checkbox in clipped narrow inspector");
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
                    time: Some(frame as f64 / 60.0),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(410., 640.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut body = |ui: &mut egui::Ui| {
                        egui::ScrollArea::vertical()
                            .max_height(280.)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                sg_params_section(
                                    ui,
                                    &mut world,
                                    &mut session,
                                    &mut surface,
                                    &mut dirty,
                                    egui::Id::new((1, 7, 0, 9)),
                                    &params,
                                );
                                let footer = ui.label("after properties");
                                if frame == 2 || frame == 4 {
                                    ui.scroll_to_rect_animation(
                                        footer.rect,
                                        Some(egui::Align::BOTTOM),
                                        egui::style::ScrollAnimation::none(),
                                    );
                                }
                            });
                    };
                    if window {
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
            for clipped in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &clipped.shape {
                    if t.galley.job.text == "p127" {
                        let label = Rect::from_min_size(t.pos, t.galley.size());
                        let center = egui::pos2(label.right() + 14., label.center().y);
                        if clipped.clip_rect.contains(center) {
                            click = Some(center);
                        }
                    }
                }
            }
            out.textures_delta.clear();
        }
        assert!(
            dirty,
            "tail edit lost in {}",
            if window { "window" } else { "dock" }
        );
        assert_eq!(surface.sg_params.len(), 1);
        assert!(matches!(
            surface.sg_params.get("p127"),
            Some(SgParamValue::Bool(true))
        ));
    }
}
