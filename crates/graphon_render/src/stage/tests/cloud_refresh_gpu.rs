use super::*;

/// Run the first frame directly on the two physical queues. In particular,
/// do not allow the application's retry-on-graphics path to mask a rejection.
#[test]
#[ignore = "requires hardware Vulkan with a dedicated compute queue"]
fn cloud_first_async_submit_and_cached_shadow_after_resize_gpu() {
    use crate::atmosphere::{AtmosphereSnapshot, CloudMode};
    use crate::snapshot::{DirectionalSnapshot, SkySource};
    let inst = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let ad = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert!(ad.async_compute_supported());
    let required_features = ad.features()
        & (Features::TEXTURE_BINDING_ARRAY
            | Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING
            | Features::TEXTURE_COMPRESSION_BC);
    let (d, q) = pollster::block_on(ad.request_device_async_compute(&DeviceDescriptor {
        required_features,
        required_limits: graphon_gfx::desktop_limits(&ad),
        ..Default::default()
    }))
    .unwrap();
    let cq = d.compute_queue().expect("physical compute queue");
    assert!(crate::resources::texture_descriptor_table::supports_native_material_sampling(&d));
    let mut h = Harness::with_device(d, q);
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.debug_view = crate::DebugView::Final;
    s.sky_source = SkySource::Procedural;
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.,
    });
    let submit = |h: &mut Harness, s: &RenderSnapshot| {
        let frame = h.r.render_batched_split_async(
            &h.d,
            &h.q,
            s,
            &h.target,
            (96, 64),
            false,
            Some(&cq),
        );
        let submitted = frame
            .submit(&h.q, Some(&cq))
            .expect("native submission, no retry");
        assert!(submitted.native, "must test the physical compute queue");
        h.d.poll(PollType::wait_indefinitely()).unwrap();
    };
    let samples = |h: &Harness| {
        super::cloud_thickness_map_gpu::pixels(h, h.r.resources.cloud_shadow_view.texture())
    };
    submit(&mut h, &s);
    assert!(
        samples(&h).iter().all(|p| *p == [1.; 4]),
        "no clouds = full transmission"
    );
    let mut a = AtmosphereSnapshot::default();
    a.clouds.mode = CloudMode::Static;
    a.clouds.coverage = 0.85;
    a.clouds.density = 1.;
    s.sky_source = SkySource::Atmosphere(a);
    submit(&mut h, &s);
    let active = samples(&h);
    assert!(active.iter().any(|p| p[0] < 0.95), "real cloud attenuation");
    let generation = h.r.resources.rt_shared_generation();
    s.render_scale = 0.5;
    submit(&mut h, &s);
    assert_ne!(h.r.resources.rt_shared_generation(), generation);
    assert_eq!(
        samples(&h), active,
        "RT resize must not reset the independent solar texture"
    );
    // A brand new set of FrameResources with active clouds on frame zero
    // must publish the real attenuation, not the clear or an old allocation.
    let (d, q) = (h.d.clone(), h.q.clone());
    drop(h);
    let mut fresh = Harness::with_device(d, q);
    s.render_scale = 1.;
    submit(&mut fresh, &s);
    assert_eq!(samples(&fresh), active, "cloud-active first native frame");
    // Disabling clouds uses projection metadata, not a destructive clear.
    s.sky_source = SkySource::Procedural;
    submit(&mut fresh, &s);
    assert_eq!(read_projection(&fresh), [0.; 4]);
}

fn read_projection(h: &Harness) -> [f32; 4] {
    use crate::resources::{CLOUD_PROJECTION_BYTES, LIGHTS_UNIFORM_SIZE};
    assert_eq!((LIGHTS_UNIFORM_SIZE, CLOUD_PROJECTION_BYTES), (2048, 16));
    let buf = h.d.create_buffer(&BufferDescriptor {
        label: Some("cloud projection readback"),
        size: 16,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = h.d.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(
        &h.r.resources.lights_buffer,
        LIGHTS_UNIFORM_SIZE,
        &buf,
        0,
        16,
    );
    h.q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    std::array::from_fn(|i| f32::from_le_bytes(data[i * 4..(i + 1) * 4].try_into().unwrap()))
}

/// Read the actual GPU range, not a CPU copy or a mocked map.
/// A directional-up sun gives u = +Z and v = +X, an independent oracle.
#[test]
#[ignore = "requires hardware Vulkan"]
fn cloud_projection_metadata_gpu() {
    use crate::{
        atmosphere::{AtmosphereSnapshot, CloudMode},
        snapshot::{DirectionalSnapshot, SkySource},
    };
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let mut air = AtmosphereSnapshot::default();
    air.clouds.coverage = 0.6;
    air.clouds.scale_m = 20_000.;
    air.clouds.wind_mps = [3., -5.];
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.,
    });
    s.camera.position = Vec3::new(-123_456.75, 4., 192_873.5);
    for mode in [
        CloudMode::Static,
        CloudMode::Dynamic2D,
        CloudMode::Volumetric,
    ] {
        air.clouds.mode = mode;
        s.sky_source = SkySource::Atmosphere(air);
        for t in [0., 0.28125, 487.5] {
            s.time_s = t;
            if t > 1. {
                s.time_s = 1_000.;
                drop(h.record(&s));
                h.r.abort_frame();
                s.time_s = t;
            }
            let commands = h.record(&s);
            h.q.submit(commands);
            let tex = h.r.resources.cloud_shadow_view.texture();
            assert_eq!((tex.width(), tex.height()), (1024, 1024));
            let grid = read_projection(&h);
            assert_eq!(&grid[2..], &[0., 1.]);
            let wind = if mode == CloudMode::Static {
                [0.; 2]
            } else {
                [-5. * t, 3. * t]
            };
            for (i, p) in [s.camera.position.z, s.camera.position.x]
                .into_iter()
                .enumerate()
            {
                let phase = p - wind[i];
                let texel_m = 24_000. / 1024.;
                let expected = p + ((phase / texel_m).round() * texel_m - phase);
                assert_eq!(grid[i].to_bits(), expected.to_bits());
            }
        }
    }
    s.sky_source = SkySource::Procedural;
    let commands = h.record(&s);
    h.q.submit(commands);
    assert_eq!(read_projection(&h), [0.; 4]);
}

/// Drive the actual ordered renderer. Cached and forced-refresh shutter
/// textures must produce identical FP16 radiance, including after an aborted
/// command buffer, a teleport or a change to the selected thickness image.
#[test]
#[ignore = "requires hardware Vulkan"]
fn cloud_refresh_lifecycle_gpu() {
    use crate::{
        atmosphere::{AtmosphereSnapshot, CloudMode},
        snapshot::{DirectionalSnapshot, SkySource},
    };
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let mut a = AtmosphereSnapshot::default();
    a.clouds.mode = CloudMode::Volumetric;
    a.clouds.wind_mps = [5., 5.];
    a.clouds.coverage = 0.65;
    s.sky_source = SkySource::Atmosphere(a);
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 4.,
        sun_size: 0.01,
    });
    s.camera.position = Vec3::new(0., 4., 0.);
    s.time_s = 0.;
    let submit = |h: &mut Harness, s: &RenderSnapshot| {
        let cmds = h.record(s);
        h.q.submit(cmds);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        h.r.take_frame_report()
            .unwrap()
            .stages
            .into_iter()
            .flat_map(|stage| stage.sub_passes)
            .collect::<Vec<_>>()
    };
    let has = |labels: &[String], name: &str| labels.iter().any(|s| s == name);
    let panorama = |h: &Harness| {
        let tex = h.r.resources.sky_bake_view.as_ref().unwrap().texture();
        super::cloud_thickness_map_gpu::pixels(h, tex)
    };
    let first = submit(&mut h, &s);
    assert!(has(&first, "cloud panorama: 2 samples") && has(&first, "cloud shadow"));
    s.time_s = 0.1;
    let stable = submit(&mut h, &s);
    assert!(!has(&stable, "cloud shadow") && !has(&stable, "sky panorama composite"));
    s.time_s = 0.25;
    let tick = submit(&mut h, &s);
    assert!(has(&tick, "cloud panorama: 1 sample") && !has(&tick, "cloud shadow"));
    let cached = panorama(&h);
    assert!(cached.iter().any(|c| c != &cached[0]));
    h.r.abort_frame();
    let fresh = submit(&mut h, &s);
    assert!(has(&fresh, "cloud panorama: 2 samples") && has(&fresh, "cloud shadow"));
    assert_eq!(cached, panorama(&h));
    // Generate GPU commands for a changed scene but never submit them.
    s.time_s = 2.;
    s.camera.position.x = 1500.;
    drop(h.record(&s));
    h.r.abort_frame();
    let retry = submit(&mut h, &s);
    assert!(has(&retry, "cloud panorama: 2 samples") && has(&retry, "cloud shadow"));
    let moved = panorama(&h);
    assert_ne!(cached, moved);
    s.sun.as_mut().unwrap().dir_to_light = Vec3::new(0.1, 0.99, 0.05).normalize();
    let sun = submit(&mut h, &s);
    assert!(has(&sun, "cloud panorama: 2 samples") && has(&sun, "cloud shadow"));
    a.clouds.seed += 1;
    s.sky_source = SkySource::Atmosphere(a);
    let seed = submit(&mut h, &s);
    assert!(has(&seed, "cloud panorama: 2 samples") && has(&seed, "cloud shadow"));
    for (key, value) in [(7, 0u8), (8, 255u8)] {
        s.cloud_thickness_map = Some(crate::snapshot::FogNoiseSnapshot {
            key,
            width: 2,
            height: 2,
            gray8: vec![value; 4].into(),
        });
        let mask = submit(&mut h, &s);
        assert!(has(&mask, "cloud panorama: 2 samples") && has(&mask, "cloud shadow"));
    }
    s.sky_source = SkySource::Procedural;
    let off = submit(&mut h, &s);
    assert!(!has(&off, "cloud shadow"));
    s.sky_source = SkySource::Atmosphere(a);
    let back = submit(&mut h, &s);
    assert!(has(&back, "cloud panorama: 2 samples") && has(&back, "cloud shadow"));
}
