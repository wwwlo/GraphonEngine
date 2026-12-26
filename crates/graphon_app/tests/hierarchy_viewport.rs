//! Black-box CPU/layout guard for the real hierarchy, independent of the renderer.
//! Run in isolation: the per-thread counter only measures allocations from this UI.
use graphon_app::{editor, outliner, scene::SceneData, world::World};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;

struct Count;
thread_local! { static ALLOCS: Cell<usize> = const { Cell::new(0) }; }
#[global_allocator]
static COUNT: Count = Count;
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|v| v.set(v.get() + 1));
        System.realloc(p, l, n)
    }
}
fn setup(n: usize, docked: bool, zoom: f32) -> (World, editor::EditorSession, egui::Context) {
    let source = SceneData::demo();
    let mut world = World::from_scene(&source);
    let prototype = world.instances[0].clone();
    world.instances = (0..n)
        .map(|i| {
            let mut o = prototype.clone();
            o.id = 100_000 + i as u64;
            o.name = format!("Entity-{i:05}");
            o.parent = None;
            o
        })
        .collect();
    let mut session = editor::test_session();
    session.reset_scenes("measurement.ges".into(), &source, &world);
    session.outliner.open = true;
    session.outliner.docked = docked;
    let ctx = egui::Context::default();
    ctx.set_zoom_factor(zoom);
    (world, session, ctx)
}
fn measure(n: usize, docked: bool, zoom: f32) -> (usize, u64) {
    let (mut world, mut session, ctx) = setup(n, docked, zoom);
    let mut us = Vec::new();
    let mut alloc = Vec::new();
    for frame in 0..40 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0 / zoom, 900.0 / zoom),
            )),
            time: Some(frame as f64 / 60.0),
            ..Default::default()
        };
        ALLOCS.with(|v| v.set(0));
        let t = Instant::now();
        let mut full = ctx.run_ui(raw, |ui| {
            if docked {
                outliner::docked_ui(ui, &mut world, &mut session);
            } else {
                outliner::float_ui(ui, &mut world, &mut session);
            }
        });
        let elapsed = t.elapsed().as_micros() as u64;
        let allocations = ALLOCS.with(Cell::get);
        full.textures_delta.clear();
        if frame >= 8 {
            us.push(elapsed);
            alloc.push(allocations);
        }
        if frame == 39 {
            assert!(
                full.shapes.iter().any(
                    |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text=="Entity-00000")
                        && s.clip_rect.is_positive()
                ),
                "no first row dock={docked} zoom={zoom}"
            );
        }
    }
    if std::env::var_os("GRAPHON_HIERARCHY_BENCH_RAW").is_some() {
        println!(
            "hierarchy samples n={n} dock={docked} zoom={zoom} cpu_us={us:?} allocations={alloc:?}"
        );
    }
    us.sort();
    alloc.sort();
    println!(
        "hierarchy n={n} dock={docked} zoom={zoom} N={} cpu_us p50={} p95={} p99={} alloc_p50={}",
        us.len(),
        us[15],
        us[30],
        us[31],
        alloc[15]
    );
    (alloc[15], us[15])
}
#[test]
fn offscreen_entities_do_not_create_widgets_or_per_entity_allocations() {
    for zoom in [1.0, 2.0] {
        for docked in [true, false] {
            let small = measure(128, docked, zoom).0;
            let big = measure(2048, docked, zoom).0;
            assert!(
                big < small + 128,
                "offscreen hierarchy widgets: {small} vs {big} allocations/frame"
            );
        }
    }
}

#[test]
fn offscreen_reveal_click_and_shift_range_across_viewports() {
    for zoom in [1.0, 2.0] {
        for docked in [true, false] {
            let (mut world, mut session, ctx) = setup(160, docked, zoom);
            let mut time = 0.0;
            let mut frame = |session: &mut editor::EditorSession,
                             world: &mut World,
                             events: Vec<egui::Event>,
                             mods: egui::Modifiers| {
                time += 0.1;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0 / zoom, 900.0 / zoom),
                    )),
                    time: Some(time),
                    events: std::iter::once(egui::Event::ModifiersChanged(mods))
                        .chain(events)
                        .collect(),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    if docked {
                        outliner::docked_ui(ui, world, session);
                    } else {
                        outliner::float_ui(ui, world, session);
                    }
                });
                out.textures_delta.clear();
                out
            };
            fn center(out: &egui::FullOutput, name: &str) -> Option<egui::Pos2> {
                out.shapes.iter().find_map(|s| {
                    let egui::Shape::Text(t) = &s.shape else {
                        return None;
                    };
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    (name == t.galley.job.text && s.clip_rect.contains_rect(r))
                        .then_some(r.center())
                })
            }
            let none = egui::Modifiers::NONE;
            for _ in 0..4 {
                frame(&mut session, &mut world, vec![], none);
            }
            let out = frame(&mut session, &mut world, vec![], none);
            assert!(center(&out, "Entity-00002").is_some());
            assert!(center(&out, "Entity-00145").is_none());
            // Start an actual pointer drag, reveal the far row without releasing,
            // then drop after the source has been culled from the viewport.
            let src = center(&out, "Entity-00002").unwrap();
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: none,
            };
            frame(
                &mut session,
                &mut world,
                vec![egui::Event::PointerMoved(src)],
                none,
            );
            frame(&mut session, &mut world, vec![button(src, true)], none);
            let held = src + egui::vec2(12., 0.);
            frame(
                &mut session,
                &mut world,
                vec![egui::Event::PointerMoved(held)],
                none,
            );
            assert!(
                egui::DragAndDrop::has_any_payload(&ctx),
                "drag never started dock={docked} zoom={zoom}"
            );
            session.reveal_entity = Some(world.instances[145].id);
            for _ in 0..16 {
                frame(&mut session, &mut world, vec![], none);
            }
            let out = frame(&mut session, &mut world, vec![], none);
            assert!(center(&out, "Entity-00002").is_none());
            let dst = center(&out, "Entity-00145").expect("visible drop target");
            frame(
                &mut session,
                &mut world,
                vec![egui::Event::PointerMoved(dst)],
                none,
            );
            frame(&mut session, &mut world, vec![button(dst, false)], none);
            assert_eq!(
                world.instances[2].parent,
                Some(world.instances[145].id),
                "released over distant row"
            );
            session.undo(&mut world);
            assert_eq!(world.instances[2].parent, None);
            session.select_entity_slot(&world, graphon_app::world::EntitySlot::Object(2));
            session.reveal_entity = Some(world.instances[145].id);
            for _ in 0..16 {
                frame(&mut session, &mut world, vec![], none);
            }
            let out = frame(&mut session, &mut world, vec![], none);
            let pos = center(&out, "Entity-00145")
                .unwrap_or_else(|| panic!("offscreen reveal dock={docked} zoom={zoom}"));
            let shift = egui::Modifiers::SHIFT;
            frame(
                &mut session,
                &mut world,
                vec![egui::Event::PointerMoved(pos)],
                shift,
            );
            for pressed in [true, false] {
                frame(
                    &mut session,
                    &mut world,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: shift,
                    }],
                    shift,
                );
            }
            assert!(
                session.extra_selected.contains(&world.instances[100].id),
                "shift range lost offscreen IDs"
            );
            assert!(!session.extra_selected.contains(&world.instances[1].id));
            world.instances[145].name = "Edited while warm".into();
            let out = frame(&mut session, &mut world, vec![], none);
            assert!(
                center(&out, "Edited while warm").is_some(),
                "live rename stale"
            );
            session.outliner.set_search_str("Edited while warm".into());
            for _ in 0..8 {
                frame(&mut session, &mut world, vec![], none);
            }
            let out = frame(&mut session, &mut world, vec![], none);
            assert!(
                center(&out, "Edited while warm").is_some(),
                "search omitted renamed item"
            );
            assert!(center(&out, "Entity-00144").is_none());
        }
    }
}

#[test]
#[ignore = "CPU microbenchmark; run serially against the old and new builds"]
fn record_hierarchy_cpu_samples() {
    for zoom in [1.0, 2.0] {
        for dock in [true, false] {
            for n in [128, 2048] {
                measure(n, dock, zoom);
            }
        }
    }
}
