use super::*;
use egui::epaint::{CubicBezierShape, PaintCallback, Primitive};
use egui::{pos2, vec2, Color32, Rect, Shape, Stroke, TextureId};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn assert_same(a: &[ClippedPrimitive], b: &[ClippedPrimitive]) {
    assert_eq!(a.len(), b.len(), "primitive count");
    for (i, (a, b)) in a.iter().zip(b).enumerate() {
        assert_eq!(a.clip_rect, b.clip_rect, "scissor {i}");
        match (&a.primitive, &b.primitive) {
            (Primitive::Mesh(a), Primitive::Mesh(b)) => {
                assert_eq!(a.texture_id, b.texture_id, "texture {i}");
                assert!(a.indices == b.indices, "index stream {i}");
                assert!(
                    a.vertices == b.vertices,
                    "vertices (position, UV, color) {i}"
                );
            }
            (Primitive::Callback(a), Primitive::Callback(b)) => {
                assert_eq!(a.rect, b.rect, "callback viewport {i}");
                assert!(Arc::ptr_eq(&a.callback, &b.callback), "callback {i}");
            }
            _ => panic!("primitive order/type {i}"),
        }
    }
}

pub(super) fn curve(start: egui::Pos2, end: egui::Pos2) -> Shape {
    CubicBezierShape::from_points_stroke(
        [start, start + vec2(90., 10.), end - vec2(80., 15.), end],
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.75, Color32::LIGHT_BLUE),
    )
    .into()
}

#[test]
fn nested_mixed_textures_callback_and_curves_keep_paint_order() {
    let ctx = Context::default();
    let mut out = ctx.run_ui(Default::default(), |ui| {
        let r = Rect::from_min_size(pos2(20., 25.), vec2(40., 40.));
        let quad = |id| {
            Shape::image(
                TextureId::User(id),
                r,
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                Color32::WHITE,
            )
        };
        ui.painter().add(Shape::Vec(vec![
            quad(11),
            Shape::Vec(vec![curve(r.min, r.max), quad(13)]),
            Shape::Callback(PaintCallback {
                rect: r,
                callback: Arc::new(17_u32),
            }),
            quad(11),
            curve(r.min, r.max),
        ]));
    });
    out.textures_delta.clear(); // headless: no GPU atlas upload
    let mode = |parallel| {
        set_parallel(&ctx, parallel);
        tessellate(&ctx, out.shapes.clone(), out.pixels_per_point)
    };
    let serial = mode(false);
    assert!(serial
        .iter()
        .any(|p| matches!(p.primitive, Primitive::Callback(_))));
    assert_same(&serial, &mode(true));
    assert_same(&serial, &mode(false));
}

/// Run with an isolated project copy as cwd (see docs/EGUI_RAYON.md). Uses
/// production docked panels with a real selection, then adds a deterministic
/// dense wire overlay as a *synthetic* stress case. It does not render a GPU frame.
#[test]
#[ignore = "CPU A/B; requires assets/scenes/test_terrain.ges in an isolated project"]
fn terrain_editor_tessellation_ab() {
    use crate::{
        asset_ids::AssetRegistry,
        content_browser, details, outliner,
        scene::SceneData,
        world::{EntitySlot, World},
    };
    use std::{
        path::Path,
        sync::atomic::{AtomicBool, Ordering},
    };
    let pressure: usize = std::env::var("GRAPHON_BENCH_BUSY_THREADS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert!(pressure <= 32);
    let reg = AssetRegistry::scan_read_only(Path::new("assets"));
    let scene =
        SceneData::load("assets/scenes/test_terrain.ges", &reg).expect("terrain fixture required");
    let mut world = World::from_scene_in(&scene, &reg);
    let mut session = crate::editor::test_session();
    session.select_entity_slot(&world, EntitySlot::Object(0));
    session.outliner.open = true;
    session.outliner.docked = true;
    session.details.open = true;
    session.details.docked = true;
    session.browser.open = true;
    session.browser.docked = true;
    let ctx = Context::default();
    crate::editor::fonts::install(&ctx);
    let previews = Default::default();
    let mut panel_shapes = Vec::new();
    let mut ppp = 1.;
    for i in 0..8 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(2560., 1440.))),
            time: Some(i as f64 / 60.),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            outliner::docked_ui(ui, &mut world, &mut session);
            details::docked_ui(ui, &mut world, &mut session);
            content_browser::browser_docked_ui(ui, &mut world, &mut session, &previews);
        });
        out.textures_delta.clear(); // headless capture
        panel_shapes = out.shapes;
        ppp = out.pixels_per_point;
    }
    assert!(panel_shapes.len() >= 20, "docked panels must be visible");
    let mut dense = panel_shapes.clone();
    let clip = Rect::from_min_max(pos2(360., 120.), pos2(1950., 900.));
    for n in 0..384 {
        let x = clip.left() + 8. + ((n * 47) % 1150) as f32;
        let y = clip.top() + 40. + ((n * 71) % 630) as f32;
        dense.push(ClippedShape {
            clip_rect: clip,
            shape: curve(
                pos2(x, y),
                pos2(x + 250., y + ((n * 19) % 110) as f32 - 50.),
            ),
        });
    }
    // A real production canvas, not extra synthetic wires. Load only into the
    // isolated session; the benchmark does not save graphs or asset settings.
    let rel = "shader_graphs/gtao_graph.gsg";
    session.shader_editor_open = true;
    session.shader_editor_docked = true;
    session.shader_editing = Some(rel.to_owned());
    let mut graph_shapes = Vec::new();
    for i in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(2560., 1440.))),
            time: Some((i + 8) as f64 / 60.),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let area =
                crate::shader_graph_panel::docked_ui(ui, &mut world, &mut session, &previews);
            assert!(area.is_some_and(|r| r.is_positive()));
        });
        out.textures_delta.clear();
        graph_shapes = out.shapes;
    }
    let nodes = session
        .shader_panel
        .base
        .as_ref()
        .expect("real graph must be loaded")
        .nodes
        .len();
    assert!(nodes > 100, "expected a large real graph: {nodes}");
    println!("GTAO_CANVAS,nodes={nodes},shapes={}", graph_shapes.len());
    // Both arms use the same local contention; no global Rayon pool reconfiguration.
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let stop = &stop;
        let barrier = Arc::new(std::sync::Barrier::new(pressure + 1));
        for n in 0..pressure {
            let b = barrier.clone();
            scope.spawn(move || {
                let mut x = n as u64 + 1;
                b.wait();
                while !stop.load(Ordering::Relaxed) {
                    for _ in 0..4096 {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                    }
                    std::hint::black_box(x);
                }
            });
        }
        barrier.wait();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            measure("terrain_panels", &ctx, &panel_shapes, ppp, pressure);
            measure("terrain_panels_plus_384_wires", &ctx, &dense, ppp, pressure);
            measure("gtao_shader_graph", &ctx, &graph_shapes, ppp, pressure);
        }));
        stop.store(true, Ordering::Relaxed);
        if let Err(payload) = res {
            std::panic::resume_unwind(payload);
        }
    });
}

fn measure(name: &str, ctx: &Context, shapes: &[ClippedShape], ppp: f32, pressure: usize) {
    let mut samples = [Vec::new(), Vec::new()];
    let threads = std::env::var("RAYON_NUM_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(4)
        .min(4)
        .min(std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).max(1)));
    let mut scheduled = (0, 0);
    let mut vertices = 0;
    for pair in 0..212 {
        let mut output = [Vec::new(), Vec::new()];
        for arm in [pair % 2, 1 - pair % 2] {
            set_parallel(ctx, arm == 1);
            // The input snapshot is identical for both arms. Exclude cloning,
            // option switching, result destruction, parity checks and logging.
            let input = shapes.to_vec();
            let start = Instant::now();
            let meshes = tessellate(ctx, input, ppp);
            let ns = start.elapsed().as_nanos();
            if arm == 1 {
                let (jobs, active) = last_geometry_work();
                scheduled = (scheduled.0.max(jobs), scheduled.1.max(active));
            }
            if pair >= 12 {
                samples[arm].push(ns);
            }
            output[arm] = meshes;
        }
        assert_same(&output[0], &output[1]);
        if pair == 0 {
            vertices = output[0]
                .iter()
                .map(|p| match &p.primitive {
                    Primitive::Mesh(m) => m.vertices.len(),
                    _ => 0,
                })
                .sum::<usize>();
            assert!(vertices > 100);
        }
    }
    println!(
        "GEOMETRY_WORK,{name},{threads},{pressure},{},{}",
        scheduled.0, scheduled.1
    );
    for (i, (a, b)) in samples[0].iter().zip(&samples[1]).enumerate() {
        println!("SAMPLE,{name},{threads},{pressure},{i},{a},{b}");
    }
    for (arm, mut v) in samples.into_iter().enumerate() {
        v.sort_unstable();
        let q = |p: usize| v[(v.len() * p).div_ceil(100) - 1] as f64 / 1e6;
        println!(
            "AB,{name},{threads},{pressure},{arm},{},{vertices},{},{:.6},{:.6},{:.6}",
            shapes.len(),
            v.len(),
            q(50),
            q(95),
            q(99)
        );
    }
}
