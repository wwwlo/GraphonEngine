//! End-to-end thickness map checks on the actual volume, secondary panorama and solar map.
use super::{decode_half, snap_with, Harness};
use crate::{
    atmosphere::{AtmosphereSnapshot, CloudMode, CloudProfile},
    mesh::{MeshId, MeshLibrary},
    snapshot::{DirectionalSnapshot, FogNoiseSnapshot, RenderSnapshot, SkySource},
};
use glam::{Mat4, Vec3};
use wgpu::*;

type Pixels = Vec<[f32; 4]>;

/// Evenly spaced samples; submit a single copy and readback for each texture.
pub(super) fn pixels(h: &Harness, t: &Texture) -> Pixels {
    assert_eq!(t.format(), TextureFormat::Rgba16Float);
    let extent = t.size();
    let pitch = (extent.width * 8).div_ceil(256) * 256;
    let dst = h.d.create_buffer(&BufferDescriptor {
        label: Some("cloud thickness readback"),
        size: u64::from(pitch) * u64::from(extent.height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = h.d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        t.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &dst,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(pitch),
                ..Default::default()
            },
        },
        extent,
    );
    h.q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    dst.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = dst.slice(..).get_mapped_range().unwrap();
    let mut result = Vec::new();
    for y in 0..32 {
        for x in 0..48 {
            let tx = ((2 * x + 1) * extent.width / 96).min(extent.width - 1);
            let ty = ((2 * y + 1) * extent.height / 64).min(extent.height - 1);
            let start = (ty * pitch + tx * 8) as usize;
            result.push(std::array::from_fn(|i| {
                let v = decode_half(u16::from_le_bytes([
                    bytes[start + i * 2],
                    bytes[start + i * 2 + 1],
                ]));
                assert!(v.is_finite(), "non-finite sample at {tx},{ty}");
                v
            }));
        }
    }
    result
}

fn camera(s: &mut RenderSnapshot, elevation: f32) {
    let c = &mut s.camera;
    c.position = Vec3::new(0., elevation, 0.);
    c.view = Mat4::look_to_rh(c.position, Vec3::new(0.1, 1., 0.2).normalize(), Vec3::Z);
    c.inv_view = c.view.inverse();
    c.near = 0.1;
    c.far = 60_000.;
    c.proj = Mat4::perspective_rh(65_f32.to_radians(), 1.5, c.near, c.far);
    c.view_proj = c.proj * c.view;
    c.inv_view_proj = c.view_proj.inverse();
}

fn map(key: u64, values: [u8; 4]) -> Option<FogNoiseSnapshot> {
    Some(FogNoiseSnapshot {
        key,
        width: 2,
        height: 2,
        gray8: values.to_vec().into(),
    })
}

struct Capture {
    main: Pixels,
    shadow: Pixels,
    sky: Pixels,
    aux: Pixels,
}
fn capture(
    h: &mut Harness,
    s: &mut RenderSnapshot,
    air: AtmosphereSnapshot,
    tex: Option<FogNoiseSnapshot>,
) -> Capture {
    s.sky_source = SkySource::Atmosphere(air);
    s.cloud_thickness_map = tex;
    let cmds = h.record(s);
    h.q.submit(cmds);
    let r = &h.r.resources;
    let shadow = pixels(h, r.cloud_shadow_view.texture());
    let sky = pixels(h, r.sky_bake_tex.as_ref().unwrap());
    let (main, aux) = r.clouds.as_ref().map_or_else(Default::default, |c| {
        (
            pixels(h, c.resolve.output.texture()),
            pixels(h, c.resolve.aux.texture()),
        )
    });
    Capture {
        main,
        shadow,
        sky,
        aux,
    }
}

fn opacity(pixels: &[[f32; 4]], c: usize) -> f32 {
    assert!(!pixels.is_empty());
    pixels.iter().map(|p| 1. - p[c]).sum::<f32>() / pixels.len() as f32
}
fn delta(a: &Pixels, b: &Pixels, c: usize) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| (x[c] - y[c]).abs())
        .sum::<f32>()
        / a.len() as f32
}
/// Analytic solar oracle for a flat cloud viewed from directly beneath the sun.
/// With zenith light and zero wind the dynamic planes share an XZ coordinate:
/// Beer-Lambert gives T_mask = T_white ^ mask even when both layers contribute.
fn solar_mask_error(white: &Pixels, masked: &Pixels, gray: [u8; 4], period_m: f32) -> f32 {
    fn tap(g: [u8; 4], x: i32, z: i32) -> f32 {
        f32::from(g[(z.rem_euclid(2) * 2 + x.rem_euclid(2)) as usize]) / 255.
    }
    let texel_world = |j: u32, n: u32| {
        let t = (2 * j + 1) * 1024 / (2 * n);
        ((t as f32 + 0.5) / 1024. * 2. - 1.) * 12000.
    };
    let mut max_err = 0f32;
    for (i, (a, b)) in white.iter().zip(masked).enumerate() {
        let x = texel_world((i / 48) as u32, 32) / period_m * 2. - 0.5;
        let z = texel_world((i % 48) as u32, 48) / period_m * 2. - 0.5;
        let (ix, iz) = (x.floor() as i32, z.floor() as i32);
        let (fx, fz) = (x - x.floor(), z - z.floor());
        let near = tap(gray, ix, iz) * (1. - fx) + tap(gray, ix + 1, iz) * fx;
        let far = tap(gray, ix, iz + 1) * (1. - fx) + tap(gray, ix + 1, iz + 1) * fx;
        let expected = a[0].powf(near * (1. - fz) + far * fz);
        max_err = max_err.max((b[0] - expected).abs());
    }
    max_err
}

fn mean_opacities(c: &Capture) -> [f32; 3] {
    [
        opacity(&c.main, 3),
        opacity(&c.shadow, 0),
        opacity(&c.sky, 3),
    ]
}
fn assert_clear(c: &Capture) {
    assert!(
        c.main.iter().all(|p| *p == [0., 0., 0., 1.]),
        "non-neutral primary samples={}, min transmission={}, max radiance={}, max history weight={}",
        c.main.iter().filter(|p| **p!=[0.,0.,0.,1.]).count(),
        c.main.iter().map(|p| p[3]).fold(1.,f32::min),
        c.main.iter().flat_map(|p| p[..3].iter().copied()).fold(0.,f32::max),
        c.aux.iter().map(|p| p[0]).fold(0.,f32::max)
    );
    assert!(c.sky.iter().all(|p| p[3] == 1.), "residual panorama cloud");
    assert!(c.shadow.iter().all(|p| p[0] == 1.), "residual cloud shadow");
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn cloud_thickness_map_gpu() {
    let mut h = Harness::new();
    let mut s = snap_with(
        MeshLibrary::procedural().into(),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.instances = Vec::new().into();
    camera(&mut s, 0.);
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 8.,
        sun_size: 0.01,
    });
    let mut a = AtmosphereSnapshot::default();
    a.clouds.mode = CloudMode::Volumetric;
    a.clouds.profile = CloudProfile::Reference;
    a.clouds.coverage = 1.;
    a.clouds.density = 0.65;
    a.clouds.base_m = 600.;
    a.clouds.thickness_m = 1600.;
    a.clouds.scale_m = 2400.;
    a.clouds.wind_mps = [0.; 2];
    let white = map(1, [255; 4]);
    let gray = map(2, [64; 4]);
    let black = map(3, [0; 4]);
    let checker = map(4, [0, 255, 255, 0]);

    let clear_air = AtmosphereSnapshot {
        clouds: crate::atmosphere::CloudSettings {
            mode: CloudMode::Off,
            ..a.clouds
        },
        ..a
    };
    let clear = capture(&mut h, &mut s, clear_air, None);
    let original = capture(&mut h, &mut s, a, None);
    let full = capture(&mut h, &mut s, a, white.clone());
    assert!(
        original.main == full.main,
        "white changed the primary volume"
    );
    assert!(
        original.shadow == full.shadow,
        "white changed direct shadows"
    );
    assert!(original.sky == full.sky, "white changed the panorama");
    let thin = capture(&mut h, &mut s, a, gray.clone());
    let empty = capture(&mut h, &mut s, a, black.clone());
    assert_clear(&empty);
    assert!(clear.sky == empty.sky, "black changed clear sky radiance");
    println!(
        "mean opacity [volume, solar shadow, panorama]: white={:?} gray={:?} black={:?}",
        mean_opacities(&full),
        mean_opacities(&thin),
        mean_opacities(&empty)
    );
    for (white, gray) in mean_opacities(&full).into_iter().zip(mean_opacities(&thin)) {
        assert!(
            gray > 0.001 && white > gray + 0.001,
            "grayscale not intermediate: white={white} gray={gray}"
        );
    }
    a.clouds.thickness_map_scale_m = 1200.;
    let small = capture(&mut h, &mut s, a, checker.clone());
    a.clouds.thickness_map_scale_m = 6400.;
    let large = capture(&mut h, &mut s, a, checker);
    let diffs = [
        delta(&small.main, &large.main, 3),
        delta(&small.shadow, &large.shadow, 0),
        delta(&small.sky, &large.sky, 3),
    ];
    println!("checker scale 1200m vs 6400m mean |delta T|: {diffs:?}");
    assert!(
        diffs.into_iter().all(|v| v > 0.001),
        "independent tiling failed: {diffs:?}"
    );
    // A selected but unusable map must not keep drawing the last valid texture.
    let malformed = Some(FogNoiseSnapshot {
        key: 5,
        width: 3,
        height: 2,
        gray8: vec![0; 4].into(),
    });
    let fallback = capture(&mut h, &mut s, a, malformed);
    assert!(
        fallback.main == original.main
            && fallback.shadow == original.shadow
            && fallback.sky == original.sky,
        "invalid map retained the previous image"
    );
    let removed = capture(&mut h, &mut s, a, None);
    assert!(removed.main == original.main);
    assert!(removed.shadow == original.shadow);
    assert!(removed.sky == original.sky);

    // From above the gray layer, all upward rays miss it. Scaling opacity alone fails here.
    // A linear R8 level of 64 puts the top at 1001.6 m; sRGB decoding would put it near 682 m.
    camera(&mut s, 800.);
    let within_gray = capture(&mut h, &mut s, a, gray.clone());
    println!(
        "looking up from y=800m: gray opacity={}",
        opacity(&within_gray.main, 3)
    );
    assert!(
        opacity(&within_gray.main, 3) > 0.001,
        "64/255 did not survive as linear layer thickness"
    );
    camera(&mut s, 1300.);
    let above = capture(&mut h, &mut s, a, gray.clone());
    let inside = capture(&mut h, &mut s, a, white.clone());
    println!(
        "looking up from y=1300m: gray opacity={} white opacity={}",
        opacity(&above.main, 3),
        opacity(&inside.main, 3)
    );
    assert!(above.main.iter().all(|p| *p == [0., 0., 0., 1.]));
    assert!(
        opacity(&inside.main, 3) > 0.01,
        "no positive control inside full layer"
    );

    camera(&mut s, 0.);
    for profile in [CloudProfile::High, CloudProfile::Medium] {
        a.clouds.profile = profile;
        let _ = capture(&mut h, &mut s, a, white.clone());
        let steady = capture(&mut h, &mut s, a, white.clone());
        assert!(
            steady.aux.iter().any(|p| p[0] > 0.),
            "no history before map switch: {profile:?}"
        );
        let changed = capture(&mut h, &mut s, a, gray.clone());
        assert!(
            changed.aux.iter().all(|p| p[0] == 0.),
            "stale history on map switch: {profile:?}"
        );
        println!(
            "{profile:?} history samples (>0) before/after map change: {}/{}",
            steady.aux.iter().filter(|p| p[0] > 0.).count(),
            changed.aux.iter().filter(|p| p[0] > 0.).count()
        );
        assert!(opacity(&changed.main, 3) > 0.001);
        assert_clear(&capture(&mut h, &mut s, a, black.clone()));
    }
    for mode in [CloudMode::Static, CloudMode::Dynamic2D] {
        a.clouds.mode = mode;
        let normal = capture(&mut h, &mut s, a, None);
        let full = capture(&mut h, &mut s, a, white.clone());
        let quadrants = [0, 64, 128, 255];
        let pattern = capture(&mut h, &mut s, a, map(6, quadrants));
        let error = solar_mask_error(
            &full.shadow,
            &pattern.shadow,
            quadrants,
            a.clouds.thickness_map_scale_m,
        );
        println!("{mode:?}: world-XZ, bilinear repeat oracle max |T - T_white^mask|={error}");
        assert!(
            error < 0.012,
            "wrong world mapping or filter: {mode:?}, error {error}"
        );
        let empty = capture(&mut h, &mut s, a, black.clone());
        assert!(normal.sky == full.sky);
        assert!(normal.shadow == full.shadow);
        assert!(opacity(&full.sky, 3) > 0.01 && opacity(&full.shadow, 0) > 0.01);
        println!(
            "{mode:?}: white opacity [shadow, panorama]={:?}, black={:?}",
            [opacity(&full.shadow, 0), opacity(&full.sky, 3)],
            [opacity(&empty.shadow, 0), opacity(&empty.sky, 3)]
        );
        assert_clear(&empty);
        assert!(empty.sky == clear.sky, "clear sky disagrees: {mode:?}");
    }
}

/// A weighted SSS backlight must receive the same solar visibility as a regular surface.
/// Sample the actual projected cloud map and the deferred light buffer before post effects.
#[test]
#[ignore = "requires hardware Vulkan"]
fn weighted_sss_backlight_receives_cloud_shadows_gpu() {
    let mut h = Harness::new();
    let mut s = snap_with(
        MeshLibrary::procedural().into(),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let c = &mut s.camera;
    c.position = Vec3::new(0., 0., 3.);
    c.view = Mat4::look_at_rh(c.position, Vec3::ZERO, Vec3::Y);
    c.inv_view = c.view.inverse();
    c.proj = Mat4::perspective_rh(50_f32.to_radians(), 1.5, c.near, c.far);
    c.view_proj = c.proj * c.view;
    c.inv_view_proj = c.view_proj.inverse();
    s.instances[0].object_id = 1;
    s.instances[0].material.transmission = 1.;
    s.instances[0].material.sss_gain = 1.;
    s.shadows_enabled = false; // Isolate cloud attenuation from CSM and contact shadows.
    s.env_spec_enabled = false;
    s.ssr_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.taa_enabled = false;
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::new(0., 0.65, -0.75).normalize(),
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.01,
    });
    let mut air = AtmosphereSnapshot::default();
    air.clouds.mode = CloudMode::Volumetric;
    air.clouds.profile = CloudProfile::Reference;
    air.clouds.coverage = 1.;
    air.clouds.density = 1.;
    air.clouds.wind_mps = [0.; 2];
    s.sky_source = SkySource::Atmosphere(air);
    let mut capture = |mask: u8| {
        s.cloud_thickness_map = map(u64::from(mask) + 1, [mask; 4]);
        let cmds = h.record(&s);
        h.q.submit(cmds);
        let hdr = super::center_hdr(&h, "light buffer");
        let report = h.r.take_frame_report().unwrap();
        assert!(report
            .stages
            .iter()
            .flat_map(|stage| &stage.sub_passes)
            .any(|p| p == "sss light split"));
        let t = h.r.resources.cloud_shadow_view.texture();
        // Receiver and camera are within 3 m of the snapped map centre: the four centre
        // samples bound its bilinear transmittance (map texel width is > 20 m).
        let mut bounds = [1_f32, 0_f32];
        for y in [t.height() / 2 - 1, t.height() / 2] {
            for x in [t.width() / 2 - 1, t.width() / 2] {
                let b = super::texel(&h, t, 0, Origin3d { x, y, z: 0 });
                let value = decode_half(u16::from_le_bytes([b[0], b[1]]));
                bounds = [bounds[0].min(value), bounds[1].max(value)];
            }
        }
        (hdr, bounds)
    };
    let (clear, clear_t) = capture(0);
    let (cloud, cloud_t) = capture(255);
    println!("weighted SSS backlight (red HDR) clear={clear} cloud={cloud} clear T={clear_t:?} cloud T={cloud_t:?}");
    assert!(clear > 0.1 && clear_t == [1., 1.] && cloud_t[1] < 0.85);
    let ratio = cloud / clear;
    assert!(
        (cloud_t[0] - 0.01..=cloud_t[1] + 0.01).contains(&ratio),
        "weighted SSS did not follow cloud attenuation: ratio={ratio}, T={cloud_t:?}"
    );
}
