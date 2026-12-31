use super::{InspectorCategory, PanelTab};
use crate::editor::{test_session, EditorSession, WIN_DETAILS};
use crate::world::World;
use egui::{Context, Event, Pos2, Rect};

/// Only count painted text that is actually inside the widget's clip rect.
fn frame(
    ctx: &Context,
    world: &mut World,
    session: &mut EditorSession,
    events: Vec<Event>,
) -> Vec<(String, Pos2)> {
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024.0, 900.0))),
        events,
        ..Default::default()
    };
    let mut full = ctx.run_ui(raw, |root| {
        egui::CentralPanel::default().show(root, |ui| {
            if session.details.docked {
                super::docked_ui(ui, world, session);
            } else {
                super::float_ui(ui, world, session);
            }
        });
    });
    full.textures_delta.clear();
    full.shapes.iter().filter_map(|s| {
        let egui::Shape::Text(t) = &s.shape else { return None };
        let rect = Rect::from_min_size(t.pos, t.galley.size());
        s.clip_rect.contains(rect.center()).then(|| (t.galley.job.text.clone(), rect.center()))
    }).collect()
}

fn point(shapes: &[(String, Pos2)], text: &str) -> Pos2 {
    shapes.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("missing visible {text}: {shapes:?}")).1
}

fn click(ctx: &Context, world: &mut World, session: &mut EditorSession, pos: Pos2) {
    for pressed in [true, false] {
        frame(ctx, world, session, vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        }]);
    }
}

#[test]
fn narrow_category_picker_is_clickable_in_dock_and_float() {
    for docked in [true, false] {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.selected = Some(0);
        session.details.docked = docked;
        session.capture_float_rect(WIN_DETAILS, Rect::from_min_size(egui::pos2(32., 30.), egui::vec2(180., 480.)));
        let ctx = Context::default();
        ctx.data_mut(|d| d.insert_persisted(egui::Id::new("details_panel").with("dock_good_size"), 180.0_f32));
        frame(&ctx, &mut world, &mut session, vec![]);
        let text = frame(&ctx, &mut world, &mut session, vec![]);
        let button = point(&text, "Все параметры");
        click(&ctx, &mut world, &mut session, button);
        let popup = frame(&ctx, &mut world, &mut session, vec![]);
        click(&ctx, &mut world, &mut session, point(&popup, "Звук"));
        let text = frame(&ctx, &mut world, &mut session, vec![]);
        assert_eq!(session.details.category, InspectorCategory::Audio, "docked={docked}");
        assert!(point(&text, "Звук шагов").y > point(&text, "Звук").y);
        assert!(!text.iter().any(|(t, _)| t == "Трансформ"));
    }
}

#[test]
fn mesh_filter_survives_other_contexts_without_filtering_them() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    let mut session = test_session();
    session.details.category = InspectorCategory::Audio;
    session.selected = Some(0);
    let ctx = Context::default();
    let has_picker = |world: &mut World, session: &mut EditorSession| {
        let text = frame(&ctx, world, session, vec![]);
        // Check the audio-specific inspector body too: world has its own sound settings.
        text.iter().any(|(t, _)| t == "Звук шагов")
    };
    assert!(has_picker(&mut world, &mut session));
    session.details.tab = PanelTab::Physics;
    assert!(!has_picker(&mut world, &mut session));
    session.details.tab = PanelTab::Node;
    session.extra_selected = vec![world.instances[1].id];
    assert!(!has_picker(&mut world, &mut session));
    session.extra_selected.clear();
    session.select_world();
    assert!(!has_picker(&mut world, &mut session));
    session.clear_entity_selection();
    assert!(!has_picker(&mut world, &mut session));
    session.selected = Some(0);
    assert!(has_picker(&mut world, &mut session));
    assert_eq!(session.details.category, InspectorCategory::Audio);
}

#[test]
fn category_keys_are_stable_and_old_preferences_show_all() {
    for category in InspectorCategory::ITEMS {
        assert_eq!(InspectorCategory::from_key(category.key()), category);
    }
    let mut session = test_session();
    let vp = session.viewport_snapshot();
    for key in [None, Some("removed".to_owned())] {
        let mut prefs = session.ui_snapshot();
        prefs.details_category = key;
        prefs.details_tab = "physics".into();
        session.details.category = InspectorCategory::Behavior;
        session.apply_ui_settings(&prefs, &vp, false, false);
        assert_eq!(session.details.tab, PanelTab::Physics);
        assert_eq!(session.details.category, InspectorCategory::All);
    }
}
