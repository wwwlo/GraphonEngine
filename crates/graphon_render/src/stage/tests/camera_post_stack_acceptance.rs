//! Camera ownership is resolved by World before rendering. These tests read back the
//! resulting flattened per-view chain, including repeated UIDs with independent pages.
use super::*;

const BLACK: [f32; 3] = [0.; 3];
const WHITE: [f32; 3] = [1.; 3];
const GREEN: [f32; 3] = [0., 1., 0.];
const PROBE: [u8; 3] = [32, 64, 96];

/// Reuse the authored graph, identity and statics exactly. Only the Blackboard
/// override and its *real* packed page/key change, as in World extraction.
pub(super) fn override_color(mut graph: SgFrameGraph, rgb: [f32; 3]) -> SgFrameGraph {
    let overrides = [(
        "stage_color".into(),
        SgParamValue::Color([rgb[0], rgb[1], rgb[2], 1.]),
    )]
    .into_iter()
    .collect();
    (graph.params_page, _, graph.params_key) =
        crate::shader_graph::params_page(&graph.graph, &mut |_| None, &overrides);
    graph
}

/// P - SceneColor is deliberately noncommutative. Add/Multiply are also used for
/// the page scanner/hot-reload witnesses; no graph contains custom shader text.
fn binary(uid: u64, stage: PostStage, op: K) -> SgFrameGraph {
    let mut fx = in_stage(graph(uid, op), stage);
    let p = property(&mut fx, BLACK);
    fx.graph.nodes.extend([
        SgNode::new(3, [0.; 2], p),
        SgNode::new(4, [0.; 2], K::SceneColor),
    ]);
    fx.graph.edges.extend([input(3, 2, 0), input(4, 2, 1)]);
    update_page(&mut fx);
    fx
}

fn host(uid: u64, kind: SgKind, output: K, rgb: [f32; 3]) -> SgFrameGraph {
    let mut fx = named(uid, HdrStack, BLACK);
    fx.graph.kind = kind;
    fx.graph.nodes[0].kind = output;
    override_color(fx, rgb)
}

fn solid_rgba8(img: &Image, rgba: [u8; 4]) {
    assert_eq!(img.format, TextureFormat::Rgba8Unorm);
    let n = img.data.chunks_exact(4).filter(|p| *p == rgba).count();
    assert_eq!(
        n,
        (img.size.0 * img.size.1) as usize,
        "first pixel {:?}",
        &img.data[..4]
    );
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn camera_post_48_pages_and_neighbouring_hosts_gpu() {
    let g = Gpu::new();
    let mut run = Run::new(&g, SIZE);
    let mut s = snapshot();
    let add = binary(1201, BeforeFinalAa, K::Add);
    let seed = named(1200, BeforeFinalAa, BLACK);
    s.post_graphs = vec![add; 48]; // scene, camera and local-volume budgets
    s.post_graphs[0] = seed;
    s.sky_source =
        crate::snapshot::SkySource::Graph(Some(host(1202, SgKind::Sky, K::SkyOutput, MAGENTA)));
    s.ssao.enabled = true;
    // Compute[0] seeds green. Following pages pass it through; only Compute[7]
    // contributes blue. The final texture therefore proves *both* boundary pages.
    let mut accumulate = binary(1204, HdrStack, K::Add);
    accumulate.graph.kind = SgKind::Compute;
    accumulate.graph.nodes[0].kind = K::ComputeOutput;
    accumulate.graph.nodes[3].kind = K::ChainLoad;
    s.compute_graphs = vec![accumulate.clone(); crate::resources::MAX_SG_COMPUTE_STACK];
    s.compute_graphs[0] = host(1203, SgKind::Compute, K::ComputeOutput, GREEN);
    *s.compute_graphs.last_mut().unwrap() = override_color(accumulate, [0., 0., 1.]);
    // Exactly one live page at a time: reading a neighbour twice gives twice
    // the sentinel (still < 1). Reading a missing page produces black.
    validate_device(&g, || {
        for active in 0..48 {
            for (page, fx) in s.post_graphs.iter_mut().enumerate() {
                let rgb = if page == active {
                    PROBE.map(|b| f32::from(b) / 255.)
                } else {
                    BLACK
                };
                *fx = override_color(fx.clone(), rgb);
            }
            run.frame(&g, &s, active % 2 == 1);
            assert_eq!(pass_counts(&mut run), [0, 0, 48], "page {active}");
            solid_rgba8(&run.rt(&g, "intermediate"), [32, 64, 96, 255]);
            if matches!(active, 0 | 15 | 16 | 31 | 32 | 47) {
                // AO only consumes the red channel; vec3 color widened to vec4 pads A with 0.
                solid_rgba8(&run.rt(&g, "ssao"), [0, 255, 255, 0]);
                let sky = g.image(run.r.resources.sky_bake_tex.as_ref().unwrap());
                assert_eq!(sky.format, TextureFormat::Rgba16Float);
                assert!(sky
                    .data
                    .chunks_exact(8)
                    .all(|p| p[..6] == [0, 60, 0, 0, 0, 60]));
                println!(
                    "page={active} post_draws=48 display={} compute={} sky={} all_match",
                    SIZE.0 * SIZE.1,
                    SIZE.0 * SIZE.1,
                    sky.size.0 * sky.size.1
                );
            }
        }
        // The entire output must go dark with all pages zero, not just match the
        // positive sentinel at every step because a previous frame was reused.
        s.post_graphs[47] = override_color(s.post_graphs[47].clone(), BLACK);
        run.frame(&g, &s, false);
        solid_rgba8(&run.rt(&g, "intermediate"), [0, 0, 0, 255]);
        println!("scanned 48 unique physical ordinals, 48 draws/frame, {} positive pixels plus black control", 48 * SIZE.0 * SIZE.1);
    });
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn camera_post_shared_uid_composition_history_and_reload_gpu() {
    let g = Gpu::new();
    let mut run = Run::new(&g, SIZE);
    let mut oracle = Run::new(&g, SIZE);
    let mut s = snapshot();
    validate_device(&g, || {
        for (i, stage) in STAGES.into_iter().enumerate() {
            let uid = 1300 + i as u64 * 10;
            let source = binary(uid, stage, K::Subtract);
            let global = override_color(source.clone(), MAGENTA);
            let cam_a = override_color(source.clone(), WHITE);
            let cam_b = override_color(source.clone(), MAGENTA); // same UID AND same params as global
                                                                 // Constant-black seed, then global subtract, then the active camera list.
                                                                 // Two identical camera entries must execute twice even with identical params_key.
            let mut last_sig = 0;
            for (step, (locals, expected)) in [
                (vec![], MAGENTA),                             // free view
                (vec![cam_a.clone()], GREEN),                  // A
                (vec![cam_b], BLACK),                          // B
                (vec![cam_a.clone(), cam_a.clone()], MAGENTA), // A with a duplicate
                (vec![cam_a.clone()], GREEN),                  // A with an invalid middle entry
                (vec![cam_a.clone()], BLACK),                  // hot edit of this same asset
                (vec![], BLACK),                               // no graphs at all
            ]
            .into_iter()
            .enumerate()
            {
                let reload = step == 5;
                let empty = step == 6;
                let mut authored = vec![color(uid + 1, stage, BLACK), global.clone()];
                if step == 4 {
                    authored.push(invalid(uid + 3, stage));
                }
                let count = if empty { 0 } else { 2 + locals.len() };
                authored.extend(locals);
                if reload {
                    for fx in &mut authored[1..] {
                        fx.graph.nodes[1].kind = K::Multiply;
                        fx.identity_hash += 10_000;
                    }
                }
                if empty {
                    authored.clear();
                }
                s.reset_history = step == 0;
                s.post_graphs = if empty {
                    vec![]
                } else {
                    vec![override_color(named(uid + 2, stage, BLACK), expected)]
                };
                oracle.frame(&g, &s, false);
                s.post_graphs = authored;
                run.frame(&g, &s, true);
                let draws = pass_counts(&mut run);
                assert_eq!(
                    draws,
                    std::array::from_fn(|j| if i == j { count } else { 0 })
                );
                let hist = history(&run, &oracle, &g);
                let d = g.image(&run.display).diff(&g.image(&oracle.display));
                assert_eq!((hist, d), ([0, 0], 0), "{stage:?} step {step}");
                let sig = run.r.prev_pre_taa_signature;
                if stage == BeforeTaa && !empty {
                    assert_ne!(sig, 0);
                    // Each case changes the effective pre-TAA chain, including adding
                    // a duplicate; an invalid graph does not become a history donor.
                    if step > 0 {
                        assert_ne!(sig, last_sig);
                    }
                } else {
                    assert_eq!(sig, 0);
                }
                println!("stage={stage:?} view_step={step} draws={draws:?} physical_history={hist:?} display_diff={d} pre_signature={sig:x}");
                last_sig = sig;
            }
        }
    });
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn camera_post_parallel_strict_dither_and_resize_gpu() {
    const KEY: &str = "GRAPHON_CAMERA_POST_QA_THREADS";
    let Ok(n) = std::env::var(KEY) else {
        for n in ["5", "6"] {
            launch_case(
                KEY,
                n,
                &[
                    ("GRAPHON_ENCODE_THREADS", n),
                    ("GRAPHON_PARALLEL_ENCODE", "1"),
                ],
            );
        }
        return;
    };
    let n: usize = n.parse().unwrap();
    let g = Gpu::new();
    let mut serial = Run::new(&g, SIZE);
    let mut parallel = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.post.dof_max_coc = 1.;
    s.post.bloom_intensity = 1.;
    validate_device(&g, || {
        for step in 0..4 {
            s.post_graphs = (0..if step == 3 { 16 } else { 32 })
                .map(|i| {
                    let stage = STAGES[i % STAGES.len()];
                    // Keep the source image visible. Each of the last three camera
                    // entries colors a different stage; white is a true pass-through.
                    let rgb = if i < 29 {
                        WHITE
                    } else if step == 0 {
                        MAGENTA
                    } else {
                        GREEN
                    };
                    override_color(binary(1390 + (i % 3) as u64, stage, K::Multiply), rgb)
                })
                .collect();
            let size = if step >= 2 { (72, 48) } else { SIZE };
            if step == 2 {
                for run in [&mut serial, &mut parallel] {
                    run.display = Run::target(&g, size);
                }
            }
            let strict = step >= 1;
            s.shadows.dithering.complementary_alpha = strict;
            s.shadows.dithering.camera_two_frame = strict;
            serial.frame(&g, &s, false);
            let v = parallel.display.create_view(&Default::default());
            let commands = parallel.r.render_batched(&g.d, &g.q, &s, &v, size, false);
            let buffers = commands.len();
            g.q.submit(commands);
            g.d.poll(PollType::wait_indefinitely()).unwrap();
            let b = parallel.r.encode_breakdown();
            assert!(b.encode_parallel);
            assert_eq!(b.encode_ranges, n);
            let draws = pass_counts(&mut parallel);
            assert_eq!(draws, if step == 3 { [6, 5, 5] } else { [11, 11, 10] });
            assert_eq!(draws, pass_counts(&mut serial));
            assert_eq!(history(&serial, &parallel, &g), [0, 0]);
            assert_eq!(
                g.image(&serial.display).diff(&g.image(&parallel.display)),
                0
            );
            for tap in ["intermediate", "bloom d0"] {
                assert_eq!(serial.rt(&g, tap).diff(&parallel.rt(&g, tap)), 0);
            }
            if strict {
                let raw = parallel.rt(&g, "dither raw history");
                assert_eq!(raw.size, size);
                assert_eq!(serial.rt(&g, "dither raw history").diff(&raw), 0);
            }
            println!("parallel threads={n} frame={step} strict={strict} size={size:?} draws={draws:?} command_buffers={buffers} history/display/raw_diff=0");
        }
    });
}
