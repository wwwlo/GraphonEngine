//! Hardware acceptance: capture the real submitted Sky Graph/HDRI and
//! integrate the frozen radiance with the actual APV BVH/SH compute kernel.
use super::*;
use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind, ShaderGraph};
use graphon_render::snapshot::{SgFrameGraph, SkyEnvSnapshot, SkySource};
use graphon_render::Renderer;
use std::sync::Arc;

fn color_graph(color: [f32; 3], revision: u64) -> SkySource {
    let mut graph = ShaderGraph::new_sky("APV capture oracle");
    graph.nodes.push(SgNode::new(
        2,
        [0.0; 2],
        SgNodeKind::ConstantColor { value: color },
    ));
    graph.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let (params_page, _, params_key) =
        graphon_render::shader_graph::params_page(&graph, &mut |_| None, &Default::default());
    SkySource::Graph(Some(SgFrameGraph {
        uid: 421,
        graph,
        params_page,
        params_storage_rows: None,
        params_key,
        statics: Default::default(),
        identity_hash: revision,
        code: None,
    }))
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn apv_captures_submitted_sky_and_integrates_frozen_radiance_gpu() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    println!("APV sky adapter: {:?}", adapter.get_info());
    let (d, q) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut renderer = Renderer::new(&d, wgpu::TextureFormat::Rgba8UnormSrgb, (64, 48), 1.0);
    let target = d
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("APV source test"),
            size: wgpu::Extent3d {
                width: 64,
                height: 48,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let world =
        crate::world::World::from_scene_in(&crate::scene::SceneData::empty(), &Default::default());
    let mut snap = world.extract(4.0 / 3.0, 50.0, 0.1, 100.0);
    let frame = |r: &mut Renderer, s: &graphon_render::RenderSnapshot| {
        let commands = r.render_batched(&d, &q, s, &target, (64, 48), false);
        q.submit(commands);
    };
    snap.sky_source = SkySource::Atmosphere(Default::default());
    frame(&mut renderer, &snap);
    let air = renderer.freeze_probe_sky(&d, &q, &snap).unwrap().unwrap();
    assert_eq!((air.width(), air.height()), (2048, 1024));
    let mut changed = snap.sky_source.atmosphere().unwrap();
    changed.clouds.mode = graphon_render::atmosphere::CloudMode::Volumetric;
    changed.clouds.coverage = 0.6;
    changed.clouds.wind_mps = [5., 0.];
    snap.time_s = 1.;
    snap.sky_source = SkySource::Atmosphere(changed);
    frame(&mut renderer, &snap);
    let frozen = renderer.freeze_probe_sky(&d, &q, &snap).unwrap().unwrap();
    snap.time_s += 1.;
    assert!(renderer.freeze_probe_sky(&d, &q, &snap).is_err());
    frame(&mut renderer, &snap);
    assert_eq!(frozen.width(), 2048);
    changed.ozone = 2.;
    snap.sky_source = SkySource::Atmosphere(changed);
    assert!(renderer.freeze_probe_sky(&d, &q, &snap).is_err());
    snap.sky_source = SkySource::Hdri(Some(SkyEnvSnapshot {
        key: 43,
        width: 2,
        height: 1,
        rgba_f16: Arc::new([0x00, 0x3c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3c].repeat(2)),
    }));
    snap.sky_env_intensity = 2.0;
    frame(&mut renderer, &snap);
    let red = renderer.freeze_probe_sky(&d, &q, &snap).unwrap().unwrap();
    snap.sky_source = color_graph([0., 1., 0.], 1);
    snap.sky_env_intensity = 0.5;
    frame(&mut renderer, &snap);
    let green = renderer.freeze_probe_sky(&d, &q, &snap).unwrap().unwrap();
    snap.sky_env_intensity = 0.9;
    assert!(
        renderer.freeze_probe_sky(&d, &q, &snap).is_err(),
        "cannot label the previous submitted radiance with a new gain"
    );
    snap.sky_env_intensity = 0.5;
    // The original graph target is overwritten under the same UID. A plain
    // texture clone instead of a real frozen copy now incorrectly bakes blue.
    snap.sky_source = color_graph([0., 0., 1.], 2);
    frame(&mut renderer, &snap);
    let dropped = renderer.render_batched(&d, &q, &snap, &target, (64, 48), false);
    drop(dropped);
    renderer.abort_frame();
    assert!(renderer.freeze_probe_sky(&d, &q, &snap).is_err());
    let cfg = ProbeBakeConfig {
        rays_per_probe: 64,
        bounce: true,
        adaptive: false,
    };
    let volume = SceneProbeVolume {
        center: [0.; 3],
        size: [1.; 3],
        resolution: [2; 3],
    };
    let far = Vec3::splat(1000.);
    let triangles = [[far, far + Vec3::X, far + Vec3::Y]];
    for (name, tex, gain, expected) in [
        ("HDRI red", red, 2., [2., 0., 0.]),
        ("old green graph", green, 0.5, [0., 0.5, 0.]),
    ] {
        let env = BakeEnv {
            sampled_sky: Some((tex, gain)),
            ..Default::default()
        };
        let (bricks, stats) = bake(
            &d,
            &q,
            &triangles,
            &[[0.; 3]],
            &[[0.; 3]],
            &env,
            &volume,
            &cfg,
            1.,
            &[],
            None,
        )
        .unwrap();
        assert_eq!(stats.valid, 8);
        let y00_pi = 0.282095 * std::f32::consts::PI;
        for probe in bricks[0].sh.chunks_exact(27) {
            for c in 0..3 {
                assert!(
                    (probe[c] - expected[c] * y00_pi).abs() < 0.003,
                    "{name} wrong SH00 on channel {c}: {:?}",
                    &probe[..3]
                );
            }
        }
        println!("{name}: 8 valid probes, SH00 = {:?}", &bricks[0].sh[..3]);
    }
    snap.sky_source = SkySource::Graph(None);
    frame(&mut renderer, &snap);
    assert!(renderer.freeze_probe_sky(&d, &q, &snap).is_err());
    snap.sky_source = SkySource::Procedural;
    frame(&mut renderer, &snap);
    assert!(renderer.freeze_probe_sky(&d, &q, &snap).unwrap().is_none());

    // The diffuse APV integrates the frozen night base, not an instantaneous
    // analytic solar/lunar disk. A doubled lunar disk must not alter diffuse SH.
    let night = graphon_render::snapshot::CelestialSnapshot {
        automatic: true,
        moon_direction: [0., 1., 0.],
        moon_right: [1., 0., 0.],
        moon_up: [0., 0., 1.],
        sun_direction_disk: [0., 0., 1.],
        moon_radius_rad: 0.24,
        moon_radiance: 2.,
        ..Default::default()
    };
    let procedural = |optics| {
        let env = BakeEnv {
            sky_optics: optics,
            ..Default::default()
        };
        let (bricks, stats) = bake(
            &d,
            &q,
            &triangles,
            &[[0.; 3]],
            &[[0.; 3]],
            &env,
            &volume,
            &cfg,
            1.,
            &[],
            None,
        )
        .unwrap();
        assert_eq!(stats.valid, 8);
        bricks[0].sh[..3].to_vec()
    };
    let manual = procedural(Default::default());
    snap.celestial = night;
    frame(&mut renderer, &snap);
    assert!(renderer.freeze_probe_sky(&d, &q, &snap).unwrap().is_none());
    let saved = snap.celestial.gpu(None, 0., -1.);
    let dim = procedural(saved);
    snap.celestial.moon_radiance *= 2.;
    assert!(
        renderer.freeze_probe_sky(&d, &q, &snap).is_err(),
        "an unsent clock state cannot be frozen"
    );
    assert_eq!(procedural(snap.celestial.gpu(None, 0., -1.)), dim);
    for (old, new) in manual.iter().zip(&dim) {
        assert!((new - old * 0.008).abs() < 0.0001);
    }
    println!("APV manual/day: {manual:?}, automatic/night (no duplicate moon): {dim:?}");
}
