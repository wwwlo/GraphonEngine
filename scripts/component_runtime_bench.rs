//! Same-source CPU harness: link this file against each graphon_app Debug revision.
//! Usage: EXE <isolated_project_dir> <warmup> <samples> > frames.csv.
//! Scene creation, asset IO, graph compilation and Play entry are not timed.
use graphon_app::{
    asset_ids::AssetRegistry,
    details, editor,
    scene::SceneData,
    world::{EntitySlot, World},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    path::Path,
    time::Instant,
};

thread_local! { static ALLOCS: Cell<Option<(u64,u64)>> = const { Cell::new(None) }; }
fn account(size: usize) {
    let _ = ALLOCS.try_with(|v| {
        if let Some((n, b)) = v.get() {
            v.set(Some((n + 1, b + size as u64)))
        }
    });
}
struct CountAlloc;
unsafe impl GlobalAlloc for CountAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            account(l.size())
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            account(l.size())
        }
        p
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            account(n)
        }
        q
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOCATOR: CountAlloc = CountAlloc;
fn sample(mut f: impl FnMut(), warm: usize, n: usize, case: &str, total: usize, active: usize) {
    for _ in 0..warm {
        f()
    }
    let mut times = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        f();
        times.push(t.elapsed().as_nanos())
    }
    ALLOCS.set(Some((0, 0)));
    f();
    let (calls, bytes) = ALLOCS.take().unwrap();
    for (i, t) in times.iter().enumerate() {
        println!("{case},{total},{active},{i},{t},{calls},{bytes}")
    }
}
fn main() {
    let a: Vec<_> = std::env::args().collect();
    std::env::set_current_dir(&a[1]).unwrap();
    let warm: usize = a[2].parse().unwrap();
    let n: usize = a[3].parse().unwrap();
    let assets = AssetRegistry::scan_read_only(Path::new("assets"));
    let mut base = SceneData::demo().objects.remove(0);
    base.mesh = "cube".into();
    base.parent = None;
    base.physics = None;
    base.behavior_graph.clear();
    println!(
        "section,objects,active_graphs,frame,ns,additional_frame_allocs,additional_frame_bytes"
    );
    for (count, active) in [
        (1usize, 0usize),
        (1000, 0),
        (10000, 0),
        (10000, 1),
        (1000, 100),
        (1000, 1000),
    ] {
        let mut scene = SceneData::empty();
        scene.objects = (0..count)
            .map(|i| {
                let mut o = base.clone();
                o.id = i as u64 + 1;
                o.name = format!("bench{i}");
                if i < active {
                    o.behavior_graph = vec!["behaviors/target.geb".into()]
                }
                o
            })
            .collect();
        let mut world = World::from_scene_in(&scene, &assets);
        world.start_play();
        world.update(1. / 60.);
        assert_eq!(world.instances.len(), count);
        if active > 0 {
            assert_eq!(world.bg_var_f32(active as u64, "hp"), Some(100.));
        }
        let mut ses = editor::test_session();
        ses.select_entity_slot(&world, EntitySlot::Object(0));
        ses.details.open = true;
        ses.details.docked = true;
        ses.details.category = details::InspectorCategory::Behavior;
        let ctx = egui::Context::default();
        let mut tick = 0usize;
        sample(
            || {
                tick += 1;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(336., 720.),
                        )),
                        time: Some(tick as f64 / 60.),
                        ..Default::default()
                    },
                    |ui| {
                        details::docked_ui(ui, &mut world, &mut ses);
                    },
                );
                assert!(!output.shapes.is_empty());
                output.textures_delta.clear();
            },
            warm,
            n,
            "selected_behavior_ui",
            count,
            active,
        );
        sample(
            || world.update(1. / 60.),
            warm,
            n,
            "world_play_update",
            count,
            active,
        );
        sample(
            || {
                std::hint::black_box(world.audio_frame());
            },
            warm,
            n,
            "audio_gather",
            count,
            active,
        );
        if active > 0 {
            assert_eq!(world.bg_var_f32(active as u64, "hp"), Some(100.));
        }
        world.stop_play();
    }
}
