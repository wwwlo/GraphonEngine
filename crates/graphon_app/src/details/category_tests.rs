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
        world.emitters.retain(|e|e.parent!=Some(world.instances[0].id));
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
        assert!(point(&text, "Звуковые компоненты не добавлены").y > point(&text, "Звук").y);
        assert!(!text.iter().any(|(t, _)| t == "Трансформ"));
    }
}

#[test]
fn mesh_filter_survives_other_contexts_without_filtering_them() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    let mut session = test_session();
    session.details.category = InspectorCategory::Audio;
    world.emitters.retain(|e|e.parent!=Some(world.instances[0].id));
    session.selected = Some(0);
    let ctx = Context::default();
    let has_picker = |world: &mut World, session: &mut EditorSession| {
        let text = frame(&ctx, world, session, vec![]);
        // Check the audio-specific inspector body too: world has its own sound settings.
        text.iter().any(|(t, _)| t == "Звуковые компоненты не добавлены")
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

#[test]
fn empty_component_view_adds_interaction_via_real_pointer_and_undo() {
    for docked in [true, false] {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.instances[0].interactable = None;
        let mut session = test_session();
        session.selected = Some(0);
        session.details.category = InspectorCategory::Behavior;
        session.details.docked = docked;
        session.capture_float_rect(WIN_DETAILS, Rect::from_min_size(egui::pos2(16., 16.), egui::vec2(330., 720.)));
        let ctx = Context::default();
        for _ in 0..3 { frame(&ctx, &mut world, &mut session, vec![]); }
        let text = frame(&ctx, &mut world, &mut session, vec![]);
        assert!(!text.iter().any(|(t, _)| t == "Компонент взаимодействия"));
        click(&ctx, &mut world, &mut session, point(&text, "Добавить компонент"));
        frame(&ctx, &mut world, &mut session, vec![]);
        let text = frame(&ctx, &mut world, &mut session, vec![Event::Text("взаимо".into())]);
        assert!(!text.iter().any(|(t, _)| t == "Behavior Graph"));
        click(&ctx, &mut world, &mut session, point(&text, "Взаимодействие"));
        assert!(world.instances[0].interactable.is_some());
        assert_eq!(session.undo.len(), 1);
        session.undo(&mut world);
        assert!(world.instances[0].interactable.is_none());
        session.redo(&mut world);
        assert!(world.instances[0].interactable.is_some());
    }
}

#[test]
fn sound_asset_drop_on_component_button_creates_exactly_one_child_and_undoes() {
    use crate::content_browser::{AssetKind, DragAsset};
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    let owner = world.instances[0].id;
    let original = world.emitters.len();
    let mut session = test_session();
    session.selected = Some(0);
    session.details.category = InspectorCategory::Audio;
    session.details.docked = true;
    let ctx=Context::default();
    for _ in 0..3 {frame(&ctx,&mut world,&mut session,vec![]);}
    let pos=point(&frame(&ctx,&mut world,&mut session,vec![]),"Добавить компонент");
    let press=|pressed|Event::PointerButton{pos,button:egui::PointerButton::Primary,pressed,modifiers:Default::default()};
    frame(&ctx,&mut world,&mut session,vec![Event::PointerMoved(pos),press(true)]);
    egui::DragAndDrop::set_payload(&ctx,DragAsset{key:"procedural:beep".into(),label:"beep".into(),kind:AssetKind::Sound,rel:"sounds/beep.wav".into()});
    frame(&ctx,&mut world,&mut session,vec![press(false)]);
    assert_eq!(world.emitters.len(),original+1);
    let source=world.emitters.last().unwrap();
    assert_eq!(source.parent,Some(owner));assert_eq!(source.buffer,"procedural:beep");
    assert!(!egui::DragAndDrop::has_payload_of_type::<DragAsset>(&ctx));
    session.undo(&mut world);assert_eq!(world.emitters.len(),original);
    session.redo(&mut world);assert_eq!(world.emitters.last().unwrap().parent,Some(owner));
}
