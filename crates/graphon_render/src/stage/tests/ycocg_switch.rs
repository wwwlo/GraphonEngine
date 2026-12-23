//! Hot switches through the actual frame graph; assert ownership of the physical images.
use super::pt_scene_tests::snap_with;
use crate::{
    DebugView, Renderer,
    mesh::{MeshId, MeshLibrary},
};
use glam::{Mat4, Vec3};
use wgpu::*;

#[test]
#[ignore = "requires hardware GPU"]
fn ycocg_live_mode_resize_and_diagnostics_gpu() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let mut scene = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::new(0., 0., -3.)),
    );
    scene.gi_enabled = true;
    scene.probe_gi = false;
    scene.indirect_enabled = false;
    scene.gi_accum_enabled = true;
    scene.taa_enabled = false;
    scene.ssrtgi.resolution_divisor = 2;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut r = Renderer::new(&d, format, (98, 74), 1.0);
    for (mode, view, size) in [
        (0, DebugView::Final, (98, 74)),
        (1, DebugView::Final, (98, 74)),
        (1, DebugView::Final, (98, 74)),
        (1, DebugView::Final, (78, 62)),
        (1, DebugView::GiHits, (78, 62)),
        (1, DebugView::Final, (78, 62)),
        (2, DebugView::Final, (78, 62)),
        (1, DebugView::Final, (98, 74)),
        (0, DebugView::Final, (98, 74)),
    ] {
        scene.ssrtgi_ycocg_enabled = mode == 1;
        scene.directional_gi_enabled = mode == 2;
        scene.debug_view = view;
        let dst = d.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        q.submit([r.render(
            &d,
            &q,
            &scene,
            &dst.create_view(&Default::default()),
            size,
            true,
        )]);
        d.poll(PollType::wait_indefinitely()).unwrap();
        let rt = &r.resources.rt;
        let compact = mode == 1 && view == DebugView::Final;
        assert_eq!(rt.ycocg.is_some(), compact);
        assert_eq!(rt.compact_gi_history, compact);
        if compact {
            assert!(rt.rgb_motion.is_none());
            assert_eq!((rt.gi_hist_tex.width(), rt.gi_hist_tex.height()), (1, 1));
            assert_eq!(
                (rt.gi_tex.width(), rt.gi_tex.height()),
                (size.0 / 2, size.1 / 2)
            );
        } else {
            assert_eq!(
                (rt.gi_hist_tex.width(), rt.gi_hist_tex.height()),
                (rt.gi_tex.width(), rt.gi_tex.height())
            );
        }
    }
}
