//! Exercise the public frame boundary; only the stylization setting differs between witnesses.
use super::*;

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn kuwahara_lifecycle_and_camera_stack_gpu() {
    const KEY: &str = "GRAPHON_KUWAHARA_QA_MODE";
    let Ok(mode) = std::env::var(KEY) else {
        for n in ["2", "4"] {
            super::super::global_post_stack_acceptance::launch_case(
                KEY,
                n,
                &[
                    ("GRAPHON_ENCODE_THREADS", n),
                    ("GRAPHON_PARALLEL_ENCODE", "1"),
                ],
            );
        }
        for skip in ["taa", "post_composite"] {
            super::super::global_post_stack_acceptance::launch_case(
                KEY,
                skip,
                &[("GRAPHON_SG_SKIP", skip)],
            );
        }
        return;
    };
    let threads = mode.parse::<usize>().ok();
    let g = Gpu::new();
    let mut baseline = Run::new(&g, SIZE);
    let mut actual = Run::new(&g, SIZE);
    let mut serial = Run::new(&g, SIZE);
    let mut s = witness();
    // Fine detail guarantees that a correct edge-preserving filter is not the identity.
    let mut pattern = checker();
    pattern.uid = 88831;
    pattern.identity_hash = 88831;
    pattern.graph.nodes[2].kind = K::ConstantVec2 { value: [36., 21.] };
    pattern.graph.post_stage = crate::shader_graph::PostStage::BeforeFinalAa;
    s.post_graphs.push(pattern);
    let scope = g.d.push_error_scope(ErrorFilter::Validation);
    for frame in 0..if threads.is_some() { 7 } else { 2 } {
        if frame == 2 {
            for r in [&mut baseline, &mut actual, &mut serial] {
                r.display = Run::target(&g, (91, 71));
            }
            s.scene_serial += 1;
        }
        if frame == 3 {
            let mut identity = graph(88833, K::SceneColor);
            identity.graph.post_stage = crate::shader_graph::PostStage::BeforeFinalAa;
            s.post_graphs.push(identity);
        }
        s.shadows.dithering.camera_two_frame = (2..4).contains(&frame);
        s.shadows.dithering.complementary_alpha = (2..4).contains(&frame);
        s.debug_view = if frame == 4 {
            DebugView::NormalWorld
        } else {
            DebugView::Final
        };
        configure(&mut s, if frame >= 2 { ALL } else { 0 });
        s.post.kuwahara = Default::default();
        baseline.frame(&g, &s, false);
        s.post.kuwahara.enabled = frame != 0 && frame != 6;
        s.post.kuwahara.strength = if frame == 5 { 0. } else { 1. };
        s.post.kuwahara.radius = 6;
        serial.frame(&g, &s, false);
        if threads.is_some() {
            let size = (actual.display.width(), actual.display.height());
            let view = actual.display.create_view(&Default::default());
            g.q.submit(actual.r.render_batched(&g.d, &g.q, &s, &view, size, false));
            g.d.poll(PollType::wait_indefinitely()).unwrap();
        } else {
            actual.frame(&g, &s, false);
        }
        if let Some(n) = threads {
            let breakdown = actual.r.encode_breakdown();
            assert!(breakdown.encode_parallel);
            assert_eq!(breakdown.encode_ranges, n);
        }
        let active =
            threads.is_some() && s.post.kuwahara.active() && s.debug_view == DebugView::Final;
        assert_eq!(actual.r.resources.advanced_post.kuwahara.is_some(), active);
        let report = actual.r.take_frame_report().unwrap();
        let subs: Vec<_> = report
            .stages
            .iter()
            .flat_map(|stage| stage.sub_passes.iter().map(String::as_str))
            .collect();
        let idx = |name| subs.iter().position(|&s| s == name);
        assert_eq!(idx("kuwahara filter").is_some(), active);
        assert_eq!(idx("kuwahara resolve").is_some(), active);
        if active {
            assert!(idx("post before final aa 0").unwrap() < idx("kuwahara filter").unwrap());
            assert!(idx("kuwahara filter").unwrap() < idx("kuwahara resolve").unwrap());
            if let Some(d) = idx("lens distortion") {
                assert!(idx("kuwahara resolve").unwrap() < d);
            }
        }
        assert_eq!(
            history_diff(&baseline, &actual, &g),
            [0, 0],
            "history {frame}"
        );
        assert_eq!(
            history_diff(&serial, &actual, &g),
            [0, 0],
            "serial history {frame}"
        );
        let display = g.image(&actual.display);
        assert_eq!(
            display.diff(&g.image(&serial.display)),
            0,
            "serial display {frame}"
        );
        let delta = display.diff(&g.image(&baseline.display));
        println!("Kuwahara {mode} frame={frame} active={active} changed={delta}, histories=[0,0]");
        assert_eq!(delta > 0, active, "display activity frame {frame}");
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}
