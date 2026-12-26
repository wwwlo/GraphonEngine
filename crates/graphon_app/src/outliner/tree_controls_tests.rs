use super::*;
use egui::{Event, Key, Modifiers, PointerButton, RawInput, ViewportId};

fn key(key: Key, mods: Modifiers, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: mods,
    }
}

/// Physical row clicks establish ownership; keys must operate on the logical
/// row even if it is not the egui button currently under the pointer.
#[test]
fn tree_keyboard_after_row_click_selects_visible_neighbour_and_range() {
    for dock in [true, false] {
        for scale in [1.0, 2.0] {
            let scene = crate::scene::SceneData::demo();
            let mut world = World::from_scene(&scene);
            let prototype = world.instances[0].clone();
            world.instances = (0..160)
                .map(|i| {
                    let mut v = prototype.clone();
                    v.id = 84000 + i;
                    v.name = format!("nav-{i:03}");
                    v.parent = None;
                    v
                })
                .collect();
            world.instances[2].parent = Some(84001);
            let mut session = crate::editor::test_session();
            session.reset_scenes("tree-nav.ges".into(), &scene, &world);
            session.outliner.open = true;
            session.outliner.docked = dock;
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.);
            let frame = |world: &mut World,
                         session: &mut EditorSession,
                         events: Vec<Event>,
                         mods: Modifiers| {
                let mut raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.))),
                    events,
                    ..Default::default()
                };
                raw.events.insert(0, Event::ModifiersChanged(mods));
                raw.viewports
                    .entry(ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let mut out = ctx.run_ui(raw, |ui| {
                    if dock {
                        docked_ui(ui, world, session);
                    } else {
                        float_ui(ui, world, session);
                    }
                });
                out.textures_delta.clear();
                out.shapes
            };
            for _ in 0..4 {
                frame(&mut world, &mut session, vec![], Modifiers::NONE);
            }
            let shapes = frame(&mut world, &mut session, vec![], Modifiers::NONE);
            let pt = shapes
                .into_iter()
                .find_map(|s| match s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "nav-000" => {
                        let r = Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect.contains_rect(r).then_some(r.center())
                    }
                    _ => None,
                })
                .expect("first row visible and not clipped");
            for down in [true, false] {
                frame(
                    &mut world,
                    &mut session,
                    vec![
                        Event::PointerMoved(pt),
                        Event::PointerButton {
                            pos: pt,
                            button: PointerButton::Primary,
                            pressed: down,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    Modifiers::NONE,
                );
            }
            assert_eq!(
                session.anchor_id(&world),
                Some(84000),
                "real click dock={dock} scale={scale}"
            );
            let press =
                |world: &mut World, session: &mut EditorSession, k: Key, mods: Modifiers| {
                    frame(world, session, vec![key(k, mods, true)], mods);
                    frame(world, session, vec![key(k, mods, false)], mods);
                };
            press(&mut world, &mut session, Key::ArrowDown, Modifiers::NONE);
            assert_eq!(
                session.anchor_id(&world),
                Some(84001),
                "down dock={dock} scale={scale}"
            );
            press(&mut world, &mut session, Key::ArrowRight, Modifiers::NONE);
            assert!(session.outliner.expanded.contains(&84001), "right opens");
            press(&mut world, &mut session, Key::ArrowRight, Modifiers::NONE);
            assert_eq!(session.anchor_id(&world), Some(84002), "right enters");
            press(&mut world, &mut session, Key::ArrowLeft, Modifiers::NONE);
            assert_eq!(
                session.anchor_id(&world),
                Some(84001),
                "left returns to parent"
            );
            press(&mut world, &mut session, Key::ArrowDown, Modifiers::SHIFT);
            press(&mut world, &mut session, Key::ArrowDown, Modifiers::SHIFT);
            assert_eq!(session.extra_selected, vec![84002, 84003]);
            press(&mut world, &mut session, Key::ArrowUp, Modifiers::SHIFT);
            press(&mut world, &mut session, Key::ArrowUp, Modifiers::SHIFT);
            assert!(
                session.extra_selected.is_empty(),
                "range contracts to anchor"
            );
            // Ctrl moves the cursor without moving or extending the anchor.
            press(&mut world, &mut session, Key::ArrowDown, Modifiers::CTRL);
            assert_eq!(session.anchor_id(&world), Some(84001));
            assert!(session.extra_selected.is_empty());
            press(&mut world, &mut session, Key::Space, Modifiers::CTRL);
            assert_eq!(session.extra_selected, vec![84002]);
            press(&mut world, &mut session, Key::Home, Modifiers::NONE);
            assert!(session.world_selected(), "Home reaches the World row");
            press(&mut world, &mut session, Key::End, Modifiers::NONE);
            let final_id = session.anchor_id(&world).expect("End selects final entity");
            assert_ne!(final_id, 84001);

            // TextEdit and modal layers keep their arrows. A genuine text event
            // proves focus reached the filter rather than an arbitrary label.
            let shapes = frame(&mut world, &mut session, vec![], Modifiers::NONE);
            let search = shapes
                .into_iter()
                .find_map(|s| match s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "Фильтр…" => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                    }
                    _ => None,
                })
                .expect("visible search field");
            for down in [true, false] {
                frame(
                    &mut world,
                    &mut session,
                    vec![
                        Event::PointerMoved(search),
                        Event::PointerButton {
                            pos: search,
                            button: PointerButton::Primary,
                            pressed: down,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    Modifiers::NONE,
                );
            }
            frame(
                &mut world,
                &mut session,
                vec![Event::Text("nav".into())],
                Modifiers::NONE,
            );
            assert_eq!(session.outliner.search, "nav");
            press(&mut world, &mut session, Key::Home, Modifiers::NONE);
            assert_eq!(session.anchor_id(&world), Some(final_id));
        }
    }
}

#[test]
fn invalid_reorder_into_own_subtree_must_not_even_write_child_order() {
    let scene = crate::scene::SceneData::demo();
    let mut world = World::from_scene(&scene);
    let mut session = crate::editor::test_session();
    let a = world.instances[0].id;
    let b = world.instances[1].id;
    let c = world.instances[2].id;
    world.instances[0].parent = None;
    world.instances[1].parent = Some(a);
    world.instances[2].parent = Some(b);
    session.reset_scenes("tree-nav.ges".into(), &scene, &world);
    let before = world.child_order.clone();
    let hist = session.undo.len();
    drop_at(&mut world, &mut session, &[a], c, DropMode::Below);
    assert_eq!(world.parent_of_id(a), None);
    assert_eq!(world.child_order, before);
    assert_eq!(session.undo.len(), hist);
    assert!(!drop_allowed(
        &world,
        &session,
        &[a],
        Some((b, DropMode::Into))
    ));
    session.locked.insert(b);
    assert!(!drop_allowed(&world, &session, &[b], None));
}

#[test]
fn tree_drag_to_folder_batches_once_and_outside_release_does_nothing() {
    let scene = crate::scene::SceneData::demo();
    let mut world = World::from_scene(&scene);
    let prototype = world.instances[0].clone();
    world.instances = (0..4)
        .map(|i| {
            let mut obj = prototype.clone();
            obj.id = 84000 + i;
            obj.parent = None;
            obj.name = format!("drag-{i}");
            obj
        })
        .collect();
    world.instances[2].parent = Some(84001);
    let mut session = crate::editor::test_session();
    session.reset_scenes("tree-drag.ges".into(), &scene, &world);
    session.outliner.open = true;
    session.outliner.docked = true;
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let frame = |w: &mut World, s: &mut EditorSession, events| {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            docked_ui(ui, w, s);
        });
        out.textures_delta.clear();
        out.shapes
    };
    for _ in 0..4 {
        frame(&mut world, &mut session, vec![]);
    }
    let positions = |world: &mut World, session: &mut EditorSession| {
        frame(world, session, vec![])
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) if t.galley.job.text.starts_with("drag-") => {
                    let rect = Rect::from_min_size(t.pos, t.galley.size());
                    s.clip_rect
                        .contains_rect(rect)
                        .then(|| (t.galley.job.text.clone(), rect.center()))
                }
                _ => None,
            })
            .collect::<HashMap<_, _>>()
    };
    let drag = |world: &mut World, session: &mut EditorSession, from: Pos2, to: Pos2| {
        let button = |p, state| Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: state,
            modifiers: Modifiers::NONE,
        };
        frame(
            world,
            session,
            vec![Event::PointerMoved(from), button(from, true)],
        );
        frame(
            world,
            session,
            vec![Event::PointerMoved(from + vec2(9., 0.))],
        );
        frame(world, session, vec![Event::PointerMoved(to)]);
        frame(world, session, vec![button(to, false)]);
        frame(world, session, vec![]);
    };
    let p = positions(&mut world, &mut session);
    let history = session.undo.len();
    drag(&mut world, &mut session, p["drag-0"], p["drag-1"]);
    assert_eq!(
        world.parent_of_id(84000),
        Some(84001),
        "center drop reparents"
    );
    assert_eq!(session.undo.len(), history + 1);
    session.undo(&mut world);
    assert_eq!(world.parent_of_id(84000), None);
    session.redo(&mut world);
    assert_eq!(world.parent_of_id(84000), Some(84001));
    session.outliner.expanded.insert(84001);
    let p = positions(&mut world, &mut session);
    let history = session.undo.len();
    drag(
        &mut world,
        &mut session,
        p["drag-0"],
        egui::pos2(-10., -10.),
    );
    assert_eq!(
        world.parent_of_id(84000),
        Some(84001),
        "outside is not root"
    );
    assert_eq!(session.undo.len(), history);
}
