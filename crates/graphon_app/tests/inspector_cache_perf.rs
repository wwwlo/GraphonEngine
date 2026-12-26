//! Run against both revisions from the SAME isolated project copy. CPU egui panel
//! construction only; excludes scene IO, tessellation, renderer, GPU and Present.
use graphon_app::{
    asset_ids::AssetRegistry,
    details, editor,
    scene::SceneData,
    world::{EntitySlot, World},
};
use std::{path::Path, time::Instant};

// Count requested heap allocations on the UI thread in the final, separately
// sampled frame. TLS contains POD only (no allocation or destructor).
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};
thread_local! { static COUNTS: Cell<Option<(u64,u64)>> = const { Cell::new(None) }; }
struct Counting;
#[global_allocator]
static ALLOC: Counting = Counting;
fn record(size: usize) {
    let _ = COUNTS.try_with(|v| {
        if let Some((n, b)) = v.get() {
            v.set(Some((n + 1, b + size as u64)))
        }
    });
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            record(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            record(l.size());
        }
        p
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            record(n);
        }
        q
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}
#[test]
#[ignore = "paired benchmark; set GRAPHON_INSPECTOR_PROJECT to an isolated project"]
fn selected_mesh_details_cpu() {
    let path = std::env::var("GRAPHON_INSPECTOR_PROJECT").expect("isolated project");
    std::env::set_current_dir(path).unwrap();
    let assets = AssetRegistry::scan_read_only(Path::new("assets"));
    let scene = SceneData::load("assets/scenes/test_terrain.ges", &assets).unwrap();
    let mut world = World::from_scene_in(&scene, &assets);
    let mut session = editor::test_session();
    let idx = world
        .instances
        .iter()
        .position(|o| o.name == "_Terrain.004")
        .or_else(|| {
            world
                .instances
                .iter()
                .position(|o| o.name.contains("Terrain"))
        })
        .expect("terrain mesh");
    session.select_entity_slot(&world, EntitySlot::Object(idx));
    session.details.open = true;
    session.details.docked = true;
    let ctx = egui::Context::default();
    let mut tick = 0usize;
    for case in ["terrain-node", "terrain-physics", "largest-live-graph"] {
        session.details.tab = if case == "terrain-physics" {
            details::PanelTab::Physics
        } else {
            details::PanelTab::Node
        };
        let mut params = 0;
        if case == "largest-live-graph" {
            // Use an asset actually referenced by this scene, not synthetic multiplied rows.
            let (uid, graph) = world
                .shader_graphs
                .iter()
                .filter(|(_, graph)| !graph.params.is_empty())
                .max_by_key(|(uid, graph)| (graph.params.len(), **uid))
                .expect("scene needs a parameterized shader graph");
            let uid = *uid;
            session.shader_panel.loaded = Some(world.shader_graph_paths[&uid].clone());
            session.shader_panel.params = graph.params.clone();
            params = graph.params.len();
            let inst = &mut world.instances[idx].instance;
            inst.surface_mats.clear();
            inst.material_asset = 0;
            inst.material.shader = uid;
            println!(
                "live fixture uid={uid} asset={:?}",
                session.shader_panel.loaded
            );
        }
        let mut samples = Vec::new();
        let mut shapes = 0;
        let mut allocation = (0, 0);
        let mut text_layout = 0u64;
        for i in 0..341 {
            tick += 1;
            let input = egui::RawInput {
                time: Some(tick as f64 / 60.0),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(2560., 1440.),
                )),
                ..Default::default()
            };
            if i == 340 {
                COUNTS.with(|v| v.set(Some((0, 0))));
            }
            let start = Instant::now();
            let mut out = ctx.run_ui(input, |ui| {
                details::docked_ui(ui, &mut world, &mut session);
            });
            let us = start.elapsed().as_secs_f64() * 1e6;
            if i == 340 {
                allocation = COUNTS.with(|v| v.take().unwrap());
                // Cross-check visible content/placement, outside the timed and counted region.
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut h = DefaultHasher::new();
                for s in &out.shapes {
                    if let egui::epaint::Shape::Text(t) = &s.shape {
                        t.galley.job.text.hash(&mut h);
                        for x in [
                            t.pos.x,
                            t.pos.y,
                            t.galley.size().x,
                            t.galley.size().y,
                            s.clip_rect.min.x,
                            s.clip_rect.min.y,
                            s.clip_rect.max.x,
                            s.clip_rect.max.y,
                        ] {
                            x.to_bits().hash(&mut h);
                        }
                    }
                }
                text_layout = h.finish();
            } else if i >= 40 {
                samples.push(us);
            }
            shapes = out.shapes.len();
            out.textures_delta.clear();
            std::hint::black_box(out);
        }
        if std::env::var_os("GRAPHON_INSPECTOR_RAW").is_some() {
            let frame_order: Vec<_> = samples.iter().map(|t| format!("{t:.3}")).collect();
            println!("raw_us {case} {}", frame_order.join(","));
        }
        samples.sort_unstable_by(f64::total_cmp);
        let q = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1];
        println!("case={case} mesh={} entities={} live_params={params} shapes={shapes} n={} alloc_calls={} requested_bytes={} p50_us={:.3} p95_us={:.3} p99_us={:.3} text_layout={text_layout:016x}",
            world.instances[idx].name, world.instances.len(), samples.len(), allocation.0, allocation.1, q(50),q(95),q(99));
    }
}
