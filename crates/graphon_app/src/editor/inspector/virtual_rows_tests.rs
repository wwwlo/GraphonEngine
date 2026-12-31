use super::*;
use egui::{Context, Event, Id, Modifiers, PointerButton, Pos2, RawInput, Rect, ScrollArea};

#[test]
fn narrow_docked_and_floating_real_scroll_reaches_editable_tail_and_footer() {
    for floating in [false, true] {
        let ctx = Context::default();
        let mut selected = vec![false; 512];
        let mut target = None;
        let mut visits = 0;
        let mut visible = Vec::new();
        for frame in 0..8 {
            let events = if matches!(frame, 5 | 6) {
                let pos = target.expect("tail row must be visible before click");
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: frame == 5,
                        modifiers: Modifiers::NONE,
                    },
                ]
            } else {
                vec![]
            };
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320., 560.))),
                    time: Some(frame as f64 / 60.),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut body = |ui: &mut egui::Ui| {
                        let scroll = ScrollArea::vertical()
                            .max_height(280.)
                            .auto_shrink([false, false]);

                        scroll.show(ui, |ui| {
                            visits = 0;
                            show(
                                ui,
                                "test",
                                Id::new("entity/surface"),
                                1,
                                selected.len(),
                                |i| if i % 4 == 0 { 3 } else { 1 },
                                Id::new,
                                |ui, i| {
                                    visits += 1;
                                    let r = ui.checkbox(&mut selected[i], format!("prop {i}"));
                                    if i == 511 && ui.clip_rect().contains(r.rect.center()) {
                                        target = Some(r.rect.center());
                                    }
                                    if i % 4 == 0 {
                                        ui.label("tiling");
                                        ui.label("offset");
                                    }
                                },
                            );
                            let footer = ui.label("following settings");
                            if frame == 1 {
                                ui.scroll_to_rect_animation(
                                    footer.rect,
                                    Some(egui::Align::BOTTOM),
                                    egui::style::ScrollAnimation::none(),
                                );
                            }
                        });
                    };
                    if floating {
                        egui::Window::new("Details")
                            .fixed_size(egui::vec2(185., 290.))
                            .fixed_pos(egui::pos2(5., 5.))
                            .show(ui.ctx(), body);
                    } else {
                        egui::Panel::left("details dock")
                            .exact_size(185.)
                            .show(ui, &mut body);
                    }
                },
            );
            visible = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t)
                        if s.clip_rect
                            .intersects(Rect::from_min_size(t.pos, t.galley.size())) =>
                    {
                        Some(t.galley.job.text.clone())
                    }
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
            if frame >= 1 {
                assert!(visits < 35, "laid out {visits}/512 rows");
            }
        }
        assert!(
            visible.iter().any(|s| s == "following settings"),
            "{visible:?}"
        );
        assert!(selected[511] && !selected[..511].contains(&true));
    }
}

#[test]
fn offscreen_focused_property_keeps_keyboard_input_without_visiting_the_gap() {
    let ctx = Context::default();
    let mut buffer = String::new();
    let mut visits = 0;
    for frame in 0..7 {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(260., 350.))),
                time: Some(frame as f64 / 60.),
                events: if frame == 5 {
                    vec![Event::Text("edited".into())]
                } else {
                    vec![]
                },
                ..Default::default()
            },
            |ui| {
                ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                    visits = 0;
                    let mut real_tail = false;
                    show(
                        ui,
                        "test edit",
                        Id::new("source"),
                        0,
                        900,
                        |_| 1,
                        Id::new,
                        |ui, i| {
                            visits += 1;
                            if i == 0 {
                                let edit = ui.text_edit_singleline(&mut buffer);
                                if frame == 1 {
                                    edit.request_focus();
                                }
                            } else {
                                let r = ui.label(format!("{i}"));
                                if i == 899 {
                                    real_tail = r.rect.intersects(ui.clip_rect());
                                }
                            }
                        },
                    );
                    let r = ui.label("after list");
                    if frame == 2 {
                        ui.scroll_to_rect_animation(
                            r.rect,
                            Some(egui::Align::BOTTOM),
                            egui::style::ScrollAnimation::none(),
                        );
                    }
                    if frame >= 5 {
                        assert!(
                            real_tail && visits < 32,
                            "tail={real_tail}, visits={visits}"
                        );
                    }
                });
            },
        );
        out.textures_delta.clear();
    }
    assert_eq!(
        buffer, "edited",
        "focused source must not disappear during a scroll jump"
    );
}

#[test]
fn short_list_preserves_legacy_widget_ids_and_never_resolves_geometry() {
    let ctx = Context::default();
    let mut ids = Vec::new();
    for frame in 0..2 {
        let mut actual = Vec::new();
        let mut out = ctx.run_ui(
            RawInput {
                time: Some(frame as f64 / 60.),
                ..Default::default()
            },
            |ui| {
                let mut draw = |ui: &mut egui::Ui, i| {
                    ui.horizontal(|ui| {
                        let mut value = i as f32;
                        actual.push(ui.add(egui::DragValue::new(&mut value)).id);
                    });
                };
                if frame == 0 {
                    for i in 0..27 {
                        draw(ui, i);
                    }
                } else {
                    show(
                        ui,
                        "test short",
                        Id::new("source"),
                        0,
                        27,
                        |_| panic!("short list estimate"),
                        |_| panic!("short list key"),
                        draw,
                    );
                }
            },
        );
        out.textures_delta.clear();
        if frame == 0 {
            ids = actual;
        } else {
            assert_eq!(ids, actual);
        }
    }
}

#[test]
fn crossing_virtualization_boundary_does_not_redirect_keyboard_edit_to_another_property() {
    let ctx = Context::default();
    let mut values = vec![String::new(); 40];
    let lengths = [27, 27, 40, 40, 27, 27];
    for frame in 0..lengths.len() {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(260., 960.))),
                time: Some(frame as f64 / 60.),
                // Two schema changes happen while an earlier text edit had keyboard focus.
                events: match frame {
                    2 => vec![Event::Text("stale".into())],
                    3 => vec![Event::Text("large".into())],
                    4 => vec![Event::Text("stale".into())],
                    5 => vec![Event::Text("small".into())],
                    _ => vec![],
                },
                ..Default::default()
            },
            |ui| {
                show(
                    ui,
                    "test transition",
                    Id::new("source"),
                    lengths[frame] as u64,
                    lengths[frame],
                    |_| 1,
                    Id::new,
                    |ui, i| {
                        let edit = ui.text_edit_singleline(&mut values[i]);
                        if i == 0 && frame == 1 {
                            edit.request_focus();
                        }
                        if i == 1 && frame == 2 || i == 2 && frame == 4 {
                            // Request it *after* widgets consumed this frame's stale events.
                            ui.ctx()
                                .data_mut(|d| d.insert_temp(Id::new("next focus"), edit.id));
                        }
                    },
                );
                if matches!(frame, 2 | 4) {
                    let id = ui
                        .ctx()
                        .data(|d| d.get_temp::<Id>(Id::new("next focus")))
                        .unwrap();
                    ui.memory_mut(|m| m.request_focus(id));
                }
            },
        );
        out.textures_delta.clear();
    }
    assert_eq!(values[0], "");
    assert_eq!(values[1], "large");
    assert_eq!(values[2], "small");
    assert!(values.iter().skip(3).all(String::is_empty));
}
