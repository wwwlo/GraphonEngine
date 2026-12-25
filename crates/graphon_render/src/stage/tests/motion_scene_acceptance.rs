//! Matched full-render A/B. The generated G-buffer, *not* synthetic velocity,
//! drives this fixture. One object moves under a fixed camera.
use super::*;

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn moving_opaque_cube_cut_and_taa_gpu() {
    let g = Gpu::new();
    for taa in [false, true] {
        let mut baseline = Run::new(&g, SIZE);
        let mut actual = Run::new(&g, SIZE);
        let mut scene = snapshot();
        scene.taa_enabled = taa;
        let model = scene.instances[0].model;
        let guard = g.d.push_error_scope(ErrorFilter::Validation);
        for (frame, x) in [0.0, 0.0, 0.32, 0.32, -0.37, -0.37, -0.37, -0.37]
            .into_iter()
            .enumerate()
        {
            scene.reset_history = frame == 4;
            if frame == 6 {
                // Scripted teleport, no camera ID swap and no explicit history reset.
                scene.camera.position = Vec3::new(12., 0., 0.);
                scene.camera.inv_view = Mat4::from_translation(scene.camera.position);
                scene.camera.view = scene.camera.inv_view.inverse();
                scene.camera.view_proj = scene.camera.proj * scene.camera.view;
                scene.camera.inv_view_proj = scene.camera.view_proj.inverse();
            }
            scene.instances[0].prev_model = scene.instances[0].model;
            scene.instances[0].model = Mat4::from_translation(Vec3::new(x, 0., 0.)) * model;
            scene.post.motion_blur.enabled = false;
            baseline.frame(&g, &scene, false);
            scene.post.motion_blur.enabled = true;
            scene.post.motion_blur.shutter_angle = 360.;
            actual.frame(&g, &scene, false);
            let report = actual.r.take_frame_report().unwrap();
            let rendered = report
                .stages
                .iter()
                .flat_map(|stage| &stage.sub_passes)
                .any(|p| p == "motion blur");
            if frame == 6 || frame == 7 {
                assert_eq!(
                    rendered,
                    frame == 7,
                    "blur-only teleport guard must recover next frame"
                );
            }
            let display = g.image(&baseline.display).diff(&g.image(&actual.display));
            let banks = ["taa a", "taa b"].map(|v| actual.rt(&g, v).diff(&baseline.rt(&g, v)));
            println!("motion cube taa={taa} frame={frame} display_diff={display} temporal_diff={banks:?}");
            assert_eq!(banks, [0, 0], "motion blur wrote a TAA bank");
            if frame == 2 {
                assert!(display > 0, "moving opaque cube must blur at fixed camera");
            } else {
                assert_eq!(display, 0, "stationary/cut frame must be neutral");
            }
        }
        assert!(
            pollster::block_on(guard.pop()).is_none(),
            "renderer validation"
        );
    }
}
