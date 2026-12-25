//! Real Renderer::render / render_batched_split with a second renderer as history oracle.
use super::*;
use crate::shader_graph::PostStage;
use std::sync::Arc;

fn magenta() -> Arc<crate::lut3d::CubeLut> {
    Arc::new(
        crate::lut3d::CubeLut::parse(&format!("LUT_3D_SIZE 2\n{}", "1 0 1\n".repeat(8))).unwrap(),
    )
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn advanced_post_history_order_and_lifecycle_gpu() {
    let g = Gpu::new();
    let mut baseline = Run::new(&g, SIZE);
    let mut actual = Run::new(&g, SIZE);
    let mut s = snapshot();
    let default = s.post;
    let lut = magenta();
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    for frame in 0..10 {
        if frame == 4 {
            s.scene_serial += 1;
            for r in [&mut baseline, &mut actual] {
                r.display = Run::target(&g, (79, 57));
            }
        }
        let strict = (5..7).contains(&frame);
        s.debug_view = if frame == 7 {
            DebugView::NormalWorld
        } else {
            DebugView::Final
        };
        s.shadows.dithering.complementary_alpha = strict;
        s.shadows.dithering.camera_two_frame = strict;
        s.post = default;
        s.post_graphs.clear();
        // A post-LUT constant distinguishes the two grading orders; ordinary neutral tests cannot.
        if frame == 2 {
            let mut r = graph(
                3303,
                K::ConstantColor {
                    value: [0., 1., 0.],
                },
            );
            r.graph.post_stage = PostStage::BeforeFinalAa;
            s.post_graphs.push(r);
        }
        s.lut3d_asset = None;
        baseline.frame(&g, &s, frame % 2 == 0);
        let on = frame < 8;
        s.post.motion_blur.enabled = on;
        s.post.bokeh_dof.enabled = on;
        s.post.local_exposure.strength = if on { 0.8 } else { 0. };
        // Frame 8: enabled with missing/failed LUT payload after positive frames.
        s.post.lut3d.enabled = frame <= 8;
        s.lut3d_asset = on.then(|| lut.clone());
        actual.frame(&g, &s, frame % 2 != 0);

        let rep = actual.r.take_frame_report().unwrap();
        let passes: Vec<_> = rep
            .stages
            .iter()
            .flat_map(|x| &x.sub_passes)
            .map(String::as_str)
            .collect();
        let active = on && s.debug_view == DebugView::Final;
        for label in [
            "local exposure: reference",
            "bokeh composite",
            "3D color LUT",
        ] {
            assert_eq!(
                passes.iter().filter(|&&s| s == label).count(),
                usize::from(active),
                "frame {frame}: {label}: {passes:?}"
            );
        }
        if frame == 1 || frame == 2 || frame == 3 || frame == 6 {
            assert!(passes.contains(&"motion blur"), "frame {frame}: {passes:?}");
        }
        if frame == 0 || frame == 4 || !active {
            assert!(!passes.contains(&"motion blur"), "frame {frame}");
        }
        let a = g.image(&baseline.display);
        let b = g.image(&actual.display);
        let diff = a.diff(&b);
        let banks = ["taa a", "taa b"].map(|v| actual.rt(&g, v).diff(&baseline.rt(&g, v)));
        println!(
            "advanced post frame={frame} active={active} gpu_subpasses={} display_different={diff} history_different={banks:?}",
            passes.len()
        );
        assert_eq!(banks, [0, 0], "temporal history corrupted at frame {frame}");
        if active && frame != 2 {
            let p = &b.data[b.data.len() / b.pixel / 2 * b.pixel..][..3];
            assert!(
                p[0] >= 250 && p[1] <= 4 && p[2] >= 250,
                "LUT readback frame {frame}: {p:?}"
            );
            assert!(diff > 0);
        } else {
            assert_eq!(diff, 0, "neutral/after LUT: {frame}");
        }
        if !active {
            let state = &actual.r.resources.advanced_post;
            assert!(
                state.motion.is_none()
                    && state.local.is_none()
                    && state.lut.is_none()
                    && state.bokeh.is_none()
            );
        }
    }
    assert!(
        pollster::block_on(guard.pop()).is_none(),
        "advanced post wgpu validation"
    );
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn advanced_post_parallel_encoder_gpu() {
    const KEY: &str = "GRAPHON_ADVANCED_POST_QA_THREADS";
    let Ok(value) = std::env::var(KEY) else {
        for n in ["2", "4"] {
            super::global_post_stack_acceptance::launch_case(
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
    let n: usize = value.parse().unwrap();
    let g = Gpu::new();
    let mut serial = Run::new(&g, SIZE);
    let mut parallel = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.post.motion_blur.enabled = true;
    s.post.local_exposure.strength = 0.8;
    s.post.bokeh_dof.enabled = true;
    s.post.lut3d.enabled = true;
    s.lut3d_asset = Some(magenta());
    s.post_graphs.push(checker());
    use crate::snapshot::{PostEffect::*, PostEffectOrder};
    s.post.order =
        PostEffectOrder::from_effects([DepthOfField, Bloom, Exposure, ShaderGraphs, LensFlares]);
    for i in 0..3 {
        serial.frame(&g, &s, false);
        let view = parallel.display.create_view(&Default::default());
        let commands = parallel
            .r
            .render_batched(&g.d, &g.q, &s, &view, SIZE, false);
        g.q.submit(commands);
        g.d.poll(PollType::wait_indefinitely()).unwrap();
        let eb = parallel.r.encode_breakdown();
        assert!(eb.encode_parallel);
        assert_eq!(eb.encode_ranges, n);
        let p = parallel.r.take_frame_report().unwrap();
        let a = serial.r.take_frame_report().unwrap();
        for (one, many) in a.stages.iter().zip(&p.stages) {
            assert_eq!(one.sub_passes, many.sub_passes);
        }
        assert_eq!(
            g.image(&serial.display).diff(&g.image(&parallel.display)),
            0
        );
        for k in ["taa a", "taa b", "post graph a", "post graph b"] {
            assert_eq!(
                serial.rt(&g, k).diff(&parallel.rt(&g, k)),
                0,
                "{n} threads frame {i} {k}"
            );
        }
        println!(
            "advanced post parallel encoder threads={n} frame={i} split=true all displayed/history/HDR scratch pixels exact"
        );
    }
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn advanced_post_unpublished_motion_is_neutral_gpu() {
    const KEY: &str = "GRAPHON_POST_QA_UNPUBLISHED_MOTION";
    if std::env::var(KEY).as_deref() != Ok("1") {
        super::global_post_stack_acceptance::launch_case(
            KEY,
            "1",
            &[("GRAPHON_SG_SKIP", "forward_transparency_resolve")],
        );
        return;
    }
    let g = Gpu::new();
    let mut actual = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.post.motion_blur.enabled = true;
    for _ in 0..2 {
        actual.frame(&g, &s, false);
        let report = actual.r.take_frame_report().unwrap();
        assert!(
            !report
                .stages
                .iter()
                .flat_map(|x| &x.sub_passes)
                .any(|x| x == "motion blur")
        );
        assert!(actual.r.resources.advanced_post.motion.is_none());
    }
}
