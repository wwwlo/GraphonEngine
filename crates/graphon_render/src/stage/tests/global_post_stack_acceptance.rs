//! End-to-end tests for the three scene-global material insertion points.
//! These inspect the real output and both physical temporal banks, not just planned edges.
use super::*;
use crate::shader_graph::{PostStage, SgParam, SgParamValue};
use PostStage::{BeforeFinalAa, BeforeTaa, HdrStack};

const STAGES: [PostStage; 3] = [BeforeTaa, HdrStack, BeforeFinalAa];
const PREFIX: [&str; 3] = ["post before taa ", "shader post ", "post before final aa "];
const MAGENTA: [f32; 3] = [1., 0., 1.];
const MASK: [f32; 3] = [0., 1., 1.];

fn in_stage(mut fx: SgFrameGraph, stage: PostStage) -> SgFrameGraph {
    fx.graph.post_stage = stage;
    fx
}

fn input(from: u64, to: u64, port: usize) -> SgEdge {
    SgEdge {
        from_node: from,
        from_port: 0,
        to_node: to,
        to_port: port as u32,
    }
}

fn update_page(fx: &mut SgFrameGraph) {
    (fx.params_page, _, fx.params_key) =
        crate::shader_graph::params_page(&fx.graph, &mut |_| None, &Default::default());
}

fn color(uid: u64, stage: PostStage, rgb: [f32; 3]) -> SgFrameGraph {
    in_stage(graph(uid, K::ConstantColor { value: rgb }), stage)
}

fn property(fx: &mut SgFrameGraph, rgb: [f32; 3]) -> K {
    let name = "stage_color".to_string();
    fx.graph.params.push(SgParam {
        name: name.clone(),
        default: SgParamValue::Color([rgb[0], rgb[1], rgb[2], 1.]),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    });
    K::ParamColor { name }
}

fn named(uid: u64, stage: PostStage, rgb: [f32; 3]) -> SgFrameGraph {
    let mut fx = color(uid, stage, rgb);
    let node = property(&mut fx, rgb);
    fx.graph.nodes[1].kind = node;
    update_page(&mut fx);
    fx
}

fn times(uid: u64, stage: PostStage, factor: [f32; 3]) -> SgFrameGraph {
    let mut fx = in_stage(graph(uid, K::Multiply), stage);
    let node = property(&mut fx, factor);
    fx.graph.nodes.extend([
        SgNode::new(3, [0.; 2], K::SceneColor),
        SgNode::new(4, [0.; 2], node),
    ]);
    fx.graph.edges.extend([input(3, 2, 0), input(4, 2, 1)]);
    update_page(&mut fx);
    fx
}

fn invert(uid: u64, stage: PostStage) -> SgFrameGraph {
    let mut fx = in_stage(graph(uid, K::OneMinus), stage);
    fx.graph.nodes.push(SgNode::new(3, [0.; 2], K::SceneColor));
    fx.graph.edges.push(input(3, 2, 0));
    fx
}

fn invalid(uid: u64, stage: PostStage) -> SgFrameGraph {
    let mut fx = color(uid, stage, [1., 1., 1.]);
    fx.graph.nodes[0].kind = K::SkyOutput;
    fx
}

fn pass_counts(run: &mut Run) -> [usize; 3] {
    let report = run.r.take_frame_report().unwrap();
    PREFIX.map(|prefix| {
        report
            .stages
            .iter()
            .flat_map(|stage| &stage.sub_passes)
            .filter(|s| s.starts_with(prefix))
            .count()
    })
}

fn history(a: &Run, b: &Run, g: &Gpu) -> [usize; 2] {
    ["taa a", "taa b"].map(|tap| a.rt(g, tap).diff(&b.rt(g, tap)))
}

fn validate_device(g: &Gpu, f: impl FnOnce()) {
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    f();
    assert!(
        pollster::block_on(guard.pop()).is_none(),
        "GPU validation error"
    );
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn global_post_stage_order_parity_and_named_pages_gpu() {
    let g = Gpu::new();
    let mut actual = Run::new(&g, SIZE);
    let mut oracle = Run::new(&g, SIZE);
    let mut s = snapshot();
    let colors = [MAGENTA, [0., 0., 1.], [1., 1., 0.]];
    validate_device(&g, || {
        for (stage_id, stage) in STAGES.into_iter().enumerate() {
            for count in 0..=3 {
                // Both paths start with identical input/history. The oracle replaces the
                // authored chain by its analytically folded constant; invalid entries are not draws.
                let base = 800 + 12 * stage_id as u64;
                s.reset_history = true;
                s.post_graphs = if count == 0 {
                    vec![]
                } else {
                    vec![color(base + 10, stage, colors[count - 1])]
                };
                oracle.frame(&g, &s, false);
                let mut fx = vec![
                    named(base, stage, MAGENTA),
                    times(base + 1, stage, MASK),
                    invert(base + 2, stage),
                ];
                fx.truncate(count);
                fx.insert(1.min(count), invalid(base + 3, stage));
                s.post_graphs = fx;
                actual.frame(&g, &s, true);
                let n = pass_counts(&mut actual);
                assert_eq!(
                    n,
                    std::array::from_fn(|i| if i == stage_id { count } else { 0 })
                );
                let hist = history(&actual, &oracle, &g);
                let display = g.image(&actual.display).diff(&g.image(&oracle.display));
                println!("stage={stage:?} valid={count} invalid=1 counts={n:?} history={hist:?} display_diff={display}");
                assert_eq!(hist, [0, 0]);
                assert_eq!(display, 0);
            }
        }

        // All three share the same source array, with interleaved original ordinals.
        // TAA stores magenta; HDR masks it to blue; LDR is inverted after composite.
        // A stage-local uniform page would read a different named property.
        s.post_graphs = vec![
            color(855, BeforeTaa, MAGENTA),
            color(856, HdrStack, [0., 0., 1.]),
            invert(857, BeforeFinalAa),
        ];
        oracle.frame(&g, &s, false);
        s.post_graphs = vec![
            invalid(840, HdrStack),
            invert(841, BeforeFinalAa),
            named(842, BeforeTaa, MAGENTA),
            invalid(843, BeforeFinalAa),
            times(844, HdrStack, MASK),
            invalid(845, BeforeTaa),
        ];
        actual.frame(&g, &s, true);
        assert_eq!(pass_counts(&mut actual), [1, 1, 1]);
        assert_eq!(history(&actual, &oracle, &g), [0, 0]);
        assert_eq!(g.image(&actual.display).diff(&g.image(&oracle.display)), 0);
    });
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn global_post_display_domain_and_physical_history_gpu() {
    let g = Gpu::new();
    let mut clean = Run::new(&g, SIZE);
    let mut fx = Run::new(&g, SIZE);
    let mut s = snapshot();
    validate_device(&g, || {
        for stage in [BeforeFinalAa, HdrStack, BeforeTaa] {
            for _ in 0..2 {
                s.post_graphs.clear();
                clean.frame(&g, &s, true);
                s.post_graphs = vec![in_stage(tint(), stage)];
                fx.frame(&g, &s, false);
                let h = history(&clean, &fx, &g);
                let composite = fx.rt(&g, "intermediate");
                let first = &composite.data[..4];
                println!("domain {stage:?} physical_history={h:?} display_encoded={first:?}");
                if stage == BeforeTaa {
                    assert!(h.iter().any(|&v| v > 0), "input effect did not reach TAA");
                } else {
                    assert_eq!(h, [0, 0], "downstream effect reached history");
                }
                if stage == BeforeFinalAa {
                    assert_eq!(composite.format, TextureFormat::Rgba8Unorm);
                    assert!(
                        composite.data.chunks_exact(4).all(|p| p[0] == 255
                            && p[1] == 32
                            && matches!(p[2], 127 | 128)
                            && p[3] == 255),
                        "direct encoded output was tone-mapped or gamma-converted again: {first:?}"
                    );
                } else {
                    assert!(first[0] < 255 && first[1] > 32);
                }
                assert!(g.image(&clean.display).diff(&g.image(&fx.display)) > 0);
            }
        }
        let h = history(&clean, &fx, &g);
        assert!(
            h.into_iter().all(|n| n > 0),
            "pre-TAA change must reach both parities"
        );
    });
}

fn switch_camera(s: &mut RenderSnapshot) {
    s.camera.position = Vec3::new(0.35, 0., 0.);
    s.camera.inv_view = Mat4::from_translation(s.camera.position);
    s.camera.view = s.camera.inv_view.inverse();
    s.camera.view_proj = s.camera.proj * s.camera.view;
    s.camera.inv_view_proj = s.camera.view_proj.inverse();
    s.reset_history = true;
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn global_post_strict_dither_resize_camera_scene_debug_gpu() {
    let g = Gpu::new();
    let mut reference = Run::new(&g, SIZE);
    let mut changed = Run::new(&g, SIZE);
    let mut s = snapshot();
    validate_device(&g, || {
        for i in 0..9 {
            s.reset_history = false;
            if i == 3 {
                s.scene_serial += 1;
            }
            if i == 4 {
                switch_camera(&mut s);
            }
            if i == 5 {
                for run in [&mut reference, &mut changed] {
                    run.display = Run::target(&g, (72, 48));
                }
            }
            s.debug_view = match i {
                6 => DebugView::WorldPos,
                7 => DebugView::PathTrace,
                _ => DebugView::Final,
            };
            let strict = i < 6;
            s.shadows.dithering.complementary_alpha = strict;
            s.shadows.dithering.camera_two_frame = strict;
            s.post_graphs.clear();
            reference.frame(&g, &s, i % 2 == 0);
            s.post_graphs = vec![
                named(880, BeforeTaa, MAGENTA),
                times(881, HdrStack, MASK),
                invert(882, BeforeFinalAa),
            ];
            changed.frame(&g, &s, i % 2 != 0);
            let ns = pass_counts(&mut changed);
            let diff = g.image(&reference.display).diff(&g.image(&changed.display));
            if s.debug_view == DebugView::Final {
                assert_eq!(ns, [1, 1, 1]);
                assert!(diff > 0);
            } else {
                assert_eq!([ns[0], ns[2]], [0, 0]);
                assert_eq!(diff, 0);
            }
            if strict {
                let raw = changed.rt(&g, "dither raw history");
                let neutral = reference.rt(&g, "dither raw history");
                let d = raw.diff(&neutral);
                println!(
                    "strict frame={i} size={:?} raw_diff={d} final_diff={diff}",
                    raw.size
                );
                assert!(d > 0, "raw Dither history sampled unprocessed fogged input");
                assert_eq!(raw.size, if i == 5 { (72, 48) } else { SIZE });
            }
        }
    });
}

pub(super) fn launch_case(var: &str, value: &str, args: &[(&str, &str)]) {
    // All environment-variable toggles are isolated to a fresh child process:
    // production memoizes these controls; changing them inside a test is not reliable.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    let thread = std::thread::current();
    let test = thread.name().expect("named libtest thread");
    child.args([
        "--exact",
        test,
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]);
    child.env_remove("GRAPHON_SG_SKIP").env(var, value);
    for &(k, v) in args {
        child.env(k, v);
    }
    let status = child.output().expect("start isolated hardware test");
    let stdout = String::from_utf8_lossy(&status.stdout);
    let stderr = String::from_utf8_lossy(&status.stderr);
    println!("{stdout}{stderr}");
    assert!(
        status.status.success() && stdout.contains("1 passed"),
        "child did not execute {test}"
    );
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn global_post_stage_gates_gpu() {
    const KEY: &str = "GRAPHON_GLOBAL_POST_QA_SKIP";
    let Ok(skip) = std::env::var(KEY) else {
        for pass in ["shader_post", "taa", "post_composite"] {
            launch_case(KEY, pass, &[("GRAPHON_SG_SKIP", pass)]);
        }
        return;
    };
    let g = Gpu::new();
    let mut fx = Run::new(&g, SIZE);
    let mut no_skipped_stage = Run::new(&g, SIZE);
    let mut s = snapshot();
    let steps = [
        named(910, BeforeTaa, MAGENTA),
        times(911, HdrStack, MASK),
        invert(912, BeforeFinalAa),
    ];
    let permitted = match skip.as_str() {
        "shader_post" => [0, 0, 0],
        "taa" => [0, 1, 1],
        "post_composite" => [1, 1, 0],
        _ => unreachable!(),
    };
    validate_device(&g, || {
        for i in 0..2 {
            s.post_graphs = steps.to_vec();
            fx.frame(&g, &s, i == 0);
            let actual = pass_counts(&mut fx);
            assert_eq!(actual, permitted, "skip={skip}");
            s.post_graphs = steps
                .iter()
                .zip(permitted)
                .filter(|(_, count)| *count == 1)
                .map(|(x, _)| x.clone())
                .collect();
            no_skipped_stage.frame(&g, &s, i != 0);
            let hist = history(&fx, &no_skipped_stage, &g);
            let d = g
                .image(&fx.display)
                .diff(&g.image(&no_skipped_stage.display));
            println!("skip={skip} frame={i} draws={actual:?} history={hist:?} display_diff={d}");
            assert_eq!((hist, d), ([0, 0], 0));
        }
    });
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn global_post_parallel_boundaries_gpu() {
    const KEY: &str = "GRAPHON_GLOBAL_POST_QA_THREADS";
    let Ok(n) = std::env::var(KEY) else {
        for threads in ["5", "6"] {
            launch_case(
                KEY,
                threads,
                &[
                    ("GRAPHON_ENCODE_THREADS", threads),
                    ("GRAPHON_PARALLEL_ENCODE", "1"),
                ],
            );
        }
        return;
    };
    let n: usize = n.parse().unwrap();
    let names = crate::default_stages();
    let id = |name| names.iter().position(|v| v.name == name).unwrap();
    let (begin, end) = (id("taa"), id("post_composite"));
    let ranges = crate::stage::partition_stages(names.len(), n);
    let crossed = ranges.iter().any(|r| begin < r.end && r.end <= end);
    // N=5 is known to cut the HDR stack; N=6 also stresses a different partition.
    if n == 5 {
        assert!(crossed, "fixture did not cut the post stack: {ranges:?}");
    }
    let g = Gpu::new();
    let mut serial = Run::new(&g, SIZE);
    let mut parallel = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.post_graphs = vec![
        named(920, BeforeTaa, MAGENTA),
        invert(921, BeforeFinalAa),
        times(922, HdrStack, MASK),
    ];
    s.post.dof_max_coc = 1.;
    s.post.bloom_intensity = 1.;
    validate_device(&g, || {
        for i in 0..3 {
            let strict = i > 0;
            s.shadows.dithering.complementary_alpha = strict;
            s.shadows.dithering.camera_two_frame = strict;
            serial.frame(&g, &s, false);
            let view = parallel.display.create_view(&Default::default());
            let commands = parallel
                .r
                .render_batched(&g.d, &g.q, &s, &view, SIZE, false);
            let cb = commands.len();
            g.q.submit(commands);
            g.d.poll(PollType::wait_indefinitely()).unwrap();
            let b = parallel.r.encode_breakdown();
            assert!(b.encode_parallel);
            assert_eq!(b.encode_ranges, n);
            let ds = pass_counts(&mut serial);
            let dp = pass_counts(&mut parallel);
            assert_eq!(ds, [1, 1, 1]);
            assert_eq!(ds, dp);
            let h = history(&serial, &parallel, &g);
            let d = g.image(&serial.display).diff(&g.image(&parallel.display));
            println!("threads={n} frame={i} strict={strict} stages={begin}..={end} crossing={crossed} ranges={ranges:?} cb={cb} history={h:?} display_diff={d}");
            assert_eq!((h, d), ([0, 0], 0));
            for tap in ["intermediate", "bloom d0", "post graph a"] {
                assert_eq!(
                    serial.rt(&g, tap).diff(&parallel.rt(&g, tap)),
                    0,
                    "parallel tap {tap}"
                );
            }
            if strict {
                assert_eq!(
                    serial
                        .rt(&g, "dither raw history")
                        .diff(&parallel.rt(&g, "dither raw history")),
                    0
                );
            }
        }
    });
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn global_post_failed_compile_repair_and_aborted_frame_gpu() {
    let g = Gpu::new();
    let mut run = Run::new(&g, SIZE);
    let mut s = snapshot();
    let good = named(950, BeforeTaa, MAGENTA);
    let mut bad = good.clone();
    bad.graph.nodes[0].kind = K::SkyOutput;
    bad.identity_hash = 951;
    validate_device(&g, || {
        s.post_graphs = vec![good.clone()];
        run.frame(&g, &s, false);
        assert_eq!(pass_counts(&mut run), [1, 0, 0]);
        let valid = run.r.prev_pre_taa_signature;
        assert_ne!(valid, 0);
        // Insert an unrenderable graph at an earlier ordinal: the old material
        // changes its uniform-page index, but actual TAA input does not change.
        s.post_graphs.insert(0, invalid(952, BeforeTaa));
        run.frame(&g, &s, true);
        assert_eq!(pass_counts(&mut run), [1, 0, 0]);
        assert_eq!(run.r.prev_pre_taa_signature, valid);

        // A hot edit of the same UID fails validation, then the original material is restored.
        s.post_graphs = vec![bad];
        run.frame(&g, &s, true);
        assert_eq!(pass_counts(&mut run), [0, 0, 0]);
        assert_eq!(run.r.prev_pre_taa_signature, 0);
        s.post_graphs = vec![good];
        run.frame(&g, &s, false);
        assert_eq!(pass_counts(&mut run), [1, 0, 0]);
        assert_eq!(run.r.prev_pre_taa_signature, valid);
        let before = ["taa a", "taa b"].map(|tap| run.rt(&g, tap));

        // Change only a named property. Render as usual but discard commands
        // before submission; the physical banks must still hold the previous images.
        let yellow = [1., 1., 0.];
        s.post_graphs = vec![named(950, BeforeTaa, yellow)];
        let view = run.display.create_view(&Default::default());
        let lost = run.r.render(&g.d, &g.q, &s, &view, SIZE, false);
        let pending = run.r.prev_pre_taa_signature;
        assert_ne!(pending, 0);
        assert_ne!(pending, valid);
        drop(lost);
        run.r.abort_frame();
        assert_eq!(run.r.prev_pre_taa_signature, 0);
        for (tap, old) in ["taa a", "taa b"].into_iter().zip(&before) {
            assert_eq!(old.diff(&run.rt(&g, tap)), 0, "discarded draw wrote {tap}");
        }
        run.frame(&g, &s, true);
        assert_eq!(pass_counts(&mut run), [1, 0, 0]);
        assert_eq!(run.r.prev_pre_taa_signature, pending);
        let retry = ["taa a", "taa b"].map(|tap| run.rt(&g, tap));
        // With history reset, the valid bank must now be the authored yellow.
        let yellow_count = retry
            .iter()
            .map(|img| {
                assert_eq!(img.format, TextureFormat::Rgba16Float);
                img.data
                    .chunks_exact(8)
                    .filter(|p| p[0..6] == [0, 60, 0, 60, 0, 0])
                    .count()
            })
            .max()
            .unwrap();
        println!("valid/invalid/repair/abort/retry: initial={valid:x} edited={pending:x} retry_yellow={yellow_count}");
        assert_eq!(yellow_count, (SIZE.0 * SIZE.1) as usize);
        check_pre_texture_reimport(&g, &mut run, &mut s);
    });
}

fn check_pre_texture_reimport(g: &Gpu, run: &mut Run, s: &mut RenderSnapshot) {
    use std::sync::Arc;
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    // Already-running yellow graph has no material samples. Unrelated texture
    // activity must not keep restarting its temporal filter.
    let before = run.r.prev_pre_taa_signature;
    let layer = Arc::make_mut(&mut s.textures).push("QA/reimport".into(), &red, 1, 1);
    run.frame(g, s, true);
    assert_eq!(
        run.r.prev_pre_taa_signature, before,
        "unrelated texture reset constant graph"
    );
    let mut fx = graph(
        953,
        K::ParamTexture {
            name: "map".into(),
            clamp: false,
            mip: Default::default(),
        },
    );
    fx.graph.params.push(SgParam {
        name: "map".into(),
        default: SgParamValue::Texture(crate::shader_graph::SgTexture {
            path: "QA/reimport".into(),
            ..Default::default()
        }),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    });
    (fx.params_page, _, fx.params_key) = crate::shader_graph::params_page(
        &fx.graph,
        &mut |_| Some((layer, false)),
        &Default::default(),
    );
    s.post_graphs = vec![in_stage(fx, BeforeTaa)];
    let mut previous = 0;
    for (label, expected) in [("red", [0, 60, 0, 0, 0, 0]), ("green", [0, 0, 0, 60, 0, 0])] {
        if label == "green" {
            assert!(Arc::make_mut(&mut s.textures).replace_layer(layer as usize, &green, 1, 1));
        }
        run.frame(g, s, false);
        assert_eq!(
            pass_counts(run),
            [1, 0, 0],
            "runtime texture sample must compile"
        );
        let signature = run.r.prev_pre_taa_signature;
        assert_ne!(signature, 0);
        assert_ne!(
            signature, previous,
            "same-layer reimport didn't invalidate TAA"
        );
        let pixels = ["taa a", "taa b"]
            .map(|tap| {
                run.rt(g, tap)
                    .data
                    .chunks_exact(8)
                    .filter(|p| p[..6] == expected)
                    .count()
            })
            .into_iter()
            .max()
            .unwrap();
        println!(
            "hot texture slot={layer} color={label} signature={signature:x} matching={pixels}/6144"
        );
        assert_eq!(pixels, (SIZE.0 * SIZE.1) as usize);
        previous = signature;
    }
}

#[path = "camera_post_stack_acceptance.rs"]
mod camera_post_stack_acceptance;

#[path = "local_post_profile_gpu.rs"]
mod local_post_profile_gpu;
