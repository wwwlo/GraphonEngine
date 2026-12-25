//! End-to-end optics: compare the presented texture and both temporal history banks.
use super::*;
use crate::{
    AnamorphicStreaksSettings, LensDirtSettings, LensDistortionSettings, SharpenDeblurMode,
    SharpenDeblurSettings,
};

const DIRT: u8 = 1;
const STREAK: u8 = 2;
const DISTORT: u8 = 4;
const RESTORE: u8 = 8;
const ALL: u8 = DIRT | STREAK | DISTORT | RESTORE;

fn configure(s: &mut RenderSnapshot, flags: u8) {
    s.post.lens_dirt = LensDirtSettings {
        enabled: flags & DIRT != 0,
        intensity: 1.8,
        ..Default::default()
    };
    s.post.anamorphic_streaks = AnamorphicStreaksSettings {
        enabled: flags & STREAK != 0,
        intensity: 1.25,
        threshold: 0.1,
        ..Default::default()
    };
    s.post.lens_distortion = LensDistortionSettings {
        enabled: flags & DISTORT != 0,
        strength: 0.82,
        ..Default::default()
    };
    s.post.sharpen_deblur = SharpenDeblurSettings {
        mode: if flags & RESTORE != 0 {
            SharpenDeblurMode::Deblur
        } else {
            SharpenDeblurMode::Legacy
        },
        strength: 0.85,
        noise_floor: 0.,
        ..Default::default()
    };
}
fn witness() -> RenderSnapshot {
    let mut s = snapshot();
    s.post.bloom_intensity = 0.28;
    s.post.bloom_threshold = 0.1;
    s.post_graphs.push(checker());
    s.lens_dirt_mask = Some(std::sync::Arc::new(
        crate::LensDirtMask::from_luma8(2, 2, vec![255; 4]).unwrap(),
    ));
    s
}
fn history_diff(a: &Run, b: &Run, g: &Gpu) -> [usize; 2] {
    ["taa a", "taa b"].map(|label| a.rt(g, label).diff(&b.rt(g, label)))
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn four_lens_effects_reach_display_without_temporal_feedback_gpu() {
    let g = Gpu::new();
    let mut clean = Run::new(&g, SIZE);
    let mut actual = Run::new(&g, SIZE);
    let mut s = witness();
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    for (frame, flags) in [0, DIRT, STREAK, DISTORT, RESTORE, ALL, ALL, ALL, ALL, 0]
        .into_iter()
        .enumerate()
    {
        if frame == 6 {
            for run in [&mut clean, &mut actual] {
                run.display = Run::target(&g, (91, 71));
            }
            s.scene_serial += 1;
        }
        let strict = frame == 6 || frame == 7;
        s.shadows.dithering.camera_two_frame = strict;
        s.shadows.dithering.complementary_alpha = strict;
        s.debug_view = if frame == 8 {
            DebugView::NormalWorld
        } else {
            DebugView::Final
        };
        configure(&mut s, 0);
        clean.frame(&g, &s, frame % 2 == 0);
        configure(&mut s, flags);
        actual.frame(&g, &s, frame % 2 != 0);
        let histories = history_diff(&actual, &clean, &g);
        assert_eq!(histories, [0, 0], "frame {frame}");
        let changed = g.image(&actual.display).diff(&g.image(&clean.display));
        let on = flags != 0 && s.debug_view == DebugView::Final;
        let state = &actual.r.resources.advanced_post;
        for (resource, bit) in [
            (state.dirt.is_some(), DIRT),
            (state.streaks.is_some(), STREAK),
            (state.distortion.is_some(), DISTORT),
        ] {
            assert_eq!(resource, on && flags & bit != 0, "frame {frame} bit {bit}");
        }
        println!(
            "lens stack frame={frame} flags={flags} strict={strict} display_pixels={changed} history={histories:?}"
        );
        assert_eq!(
            changed > 0,
            on,
            "no isolated visible witness or stale working color, frame {frame}"
        );
    }
    assert!(pollster::block_on(guard.pop()).is_none());
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn lens_effects_parallel_and_global_camera_stack_gpu() {
    const KEY: &str = "GRAPHON_LENS_QA_THREADS";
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
    let mut s = witness();
    let mut post = graph(44107, K::SceneColor);
    post.graph.post_stage = crate::shader_graph::PostStage::BeforeFinalAa;
    s.post_graphs.push(post.clone());
    post.uid += 2;
    s.post_graphs.push(post);
    configure(&mut s, ALL);
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    for frame in 0..3 {
        if frame == 1 {
            s.post_graphs.pop();
        }
        if frame == 2 {
            s.post_graphs.truncate(1);
        }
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
        assert_eq!(
            g.image(&serial.display).diff(&g.image(&parallel.display)),
            0
        );
        for label in [
            "taa a",
            "taa b",
            "lens flares",
            "bloom u0",
            "intermediate",
            "sharpened",
        ] {
            assert_eq!(
                serial.rt(&g, label).diff(&parallel.rt(&g, label)),
                0,
                "{n} threads frame {frame} {label}"
            );
        }
        println!("lens stack {n}-encoder frame={frame} display/history/aux exact");
    }
    assert!(pollster::block_on(guard.pop()).is_none());
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn skipped_optical_producers_never_publish_pixels_gpu() {
    const KEY: &str = "GRAPHON_LENS_QA_SKIP";
    let Ok(skip) = std::env::var(KEY) else {
        for pass in ["lens_flares", "bloom_up", "taa", "smaa_blend"] {
            super::global_post_stack_acceptance::launch_case(
                KEY,
                pass,
                &[("GRAPHON_SG_SKIP", pass)],
            );
        }
        return;
    };
    let g = Gpu::new();
    let mut a = Run::new(&g, SIZE);
    let mut b = Run::new(&g, SIZE);
    let mut s = witness();
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    for frame in 0..2 {
        let flags = match skip.as_str() {
            "lens_flares" => STREAK,
            "bloom_up" => DIRT,
            "smaa_blend" => RESTORE,
            _ => DIRT | STREAK | DISTORT,
        };
        configure(&mut s, if skip == "smaa_blend" { RESTORE } else { 0 });
        s.post.smaa_threshold = 0.;
        a.frame(&g, &s, false);
        configure(&mut s, flags);
        s.post.smaa_threshold = if skip == "smaa_blend" { 0.1 } else { 0. };
        b.frame(&g, &s, true);
        let delta = g.image(&a.display).diff(&g.image(&b.display));
        assert_eq!(delta, 0, "skipped {skip} frame {frame}");
        assert_eq!(history_diff(&a, &b, &g), [0, 0]);
        assert!(
            b.r.resources.advanced_post.streaks.is_none()
                && b.r.resources.advanced_post.dirt.is_none()
        );
        println!("lens skip={skip} frame={frame} delta={delta}");
    }
    assert!(pollster::block_on(guard.pop()).is_none());
}

/// A diagnostic skip must select the current composite, not last frame's CAS texture,
/// including the FSR and SSAA presentation paths. Poison only one renderer's CAS output.
#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn lens_cas_skipped_routes_current_display_gpu() {
    const KEY: &str = "GRAPHON_LENS_QA_CAS_SKIP";
    if std::env::var(KEY).is_err() {
        super::global_post_stack_acceptance::launch_case(
            KEY,
            "1",
            &[("GRAPHON_SG_SKIP", "cas_sharpen")],
        );
        return;
    }
    let g = Gpu::new();
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    for scale in [0.67, 1., 1.5] {
        let run = || Run {
            r: Renderer::new(&g.d, DISPLAY, SIZE, scale),
            display: Run::target(&g, SIZE),
        };
        let mut clean = run();
        let mut poisoned = run();
        let mut s = witness();
        s.render_scale = scale;
        configure(&mut s, RESTORE);
        let mut previous: Option<Image> = None;
        for frame in 0..2 {
            if frame == 1 {
                s.post_graphs.clear();
            }
            let mut enc = g.d.create_command_encoder(&Default::default());
            {
                let _p = enc.begin_render_pass(&RenderPassDescriptor {
                    label: Some("lens QA: poisoned CAS"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &poisoned.r.resources.rt.sharpened,
                        resolve_target: None,
                        depth_slice: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::RED),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
            g.q.submit([enc.finish()]);
            clean.frame(&g, &s, false);
            poisoned.frame(&g, &s, true);
            let image = g.image(&poisoned.display);
            assert_eq!(
                image.diff(&g.image(&clean.display)),
                0,
                "scale {scale}, frame {frame}"
            );
            if let Some(old) = previous {
                assert!(image.diff(&old) > 0, "stale at scale {scale}");
            }
            previous = Some(image);
        }
    }
    assert!(pollster::block_on(guard.pop()).is_none());
}

#[path = "kuwahara_acceptance.rs"]
mod kuwahara_acceptance;
