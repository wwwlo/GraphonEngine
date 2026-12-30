use super::super::{
    pt_scene_tests::snap_with,
    transparency_debug::{gpu_read, gpu_read_mip},
};
use super::{decode_half, Harness};
use crate::{
    mesh::{MeshId, MeshLibrary},
    snapshot::{SkyEnvSnapshot, SkySource, TransparencyMode},
};
use glam::{Mat4, Quat, Vec3};

// The main eye sees the marker ABOVE the horizon. Its mirror sees it BELOW.
// No probe, authored shader, section or water receiver participates in this test.
fn capture_witness(glass: bool) {
    capture_witness_at(&mut Harness::new(), glass, 0.5);
}

fn capture_witness_at(h: &mut Harness, glass: bool, scale: f32) {
    let model = Mat4::from_scale_rotation_translation(
        Vec3::new(0.65, 0.48, 0.2),
        Quat::IDENTITY,
        Vec3::new(0., 0.70, -3.0),
    );
    let mut s = snap_with(MeshLibrary::procedural().into(), MeshId::CUBE, model);
    let eye = Vec3::new(0., 0.15, 0.);
    let view = Mat4::from_translation(-eye);
    let proj = Mat4::perspective_rh(50f32.to_radians(), 1.5, 0.1, 100.);
    s.camera.position = eye;
    s.camera.view = view;
    s.camera.inv_view = view.inverse();
    s.camera.proj = proj;
    s.camera.view_proj = proj * view;
    s.camera.inv_view_proj = s.camera.view_proj.inverse();
    s.planar.enabled = true;
    s.planar.scale = scale;
    s.taa_enabled = false;
    s.ssr_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.env_spec_enabled = true;
    s.sky_source = SkySource::Hdri(Some(SkyEnvSnapshot {
        key: 8733,
        width: 2,
        height: 1,
        rgba_f16: std::sync::Arc::new([0x00, 0x3c].repeat(8)),
    }));
    s.sky_env_intensity = 1.;
    s.glass_depth_enabled = false;
    s.transparency_mode = TransparencyMode::Sorted;
    s.has_opaque = !glass;
    let o = &mut s.instances[0];
    o.object_id = 1;
    o.transparent = glass;
    o.material.transmission = if glass { 1. } else { 0. };
    o.material.ior = 2.4;
    o.material.emissive_intensity = 2.;
    assert!(!o.sectioned && !o.uses_sided_pbr() && o.material.shader == 0);
    for _ in 0..2 {
        let c = h.record(&s);
        h.q.submit(c);
    }
    let tex = &h.r.resources.planar_reflect_tex;
    let size = (tex.width(), tex.height());
    let expected_size = ((96. * scale) as u32, (64. * scale) as u32);
    assert_eq!(size, expected_size, "fixture tests scaled mirror");
    assert_eq!(h.r.resources.planar_scene_tex.size(), tex.size());
    assert_eq!(
        h.r.resources.planar_scene_tex.format(),
        wgpu::TextureFormat::Rgba16Float
    );
    let (_, main_format, _) = h.r.readback_source("light buffer").unwrap();
    assert_eq!(main_format, crate::passes::gbuffer::light_buffer_format());
    let fmt = tex.format();
    assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
    let pixels = gpu_read(&h.d, &h.q, tex, fmt, size);
    // Every tested size is even. The linear downsample should produce the
    // box average of each 2x2 source block, with only f16 rounding error.
    let mip = gpu_read_mip(&h.d, &h.q, tex, fmt, (size.0 / 2, size.1 / 2), 1);
    let decode = |bytes: &[u8], i: usize, c: usize| {
        let p = i * 8 + c * 2;
        decode_half(u16::from_le_bytes([bytes[p], bytes[p + 1]]))
    };
    for y in 0..size.1 as usize / 2 {
        for x in 0..size.0 as usize / 2 {
            let w = size.0 as usize;
            for c in 0..3 {
                let a = decode(&pixels, 2 * y * w + 2 * x, c);
                let b = decode(&pixels, 2 * y * w + 2 * x + 1, c);
                let d = decode(&pixels, (2 * y + 1) * w + 2 * x, c);
                let e = decode(&pixels, (2 * y + 1) * w + 2 * x + 1, c);
                let expected = (a + b + d + e) * 0.25;
                let actual = decode(&mip, y * (w / 2) + x, c);
                assert!(
                    (actual - expected).abs() <= 0.001 + 0.001 * expected.abs(),
                    "mip1 mismatch at {x},{y},{c}: actual={actual}, expected={expected}"
                );
            }
        }
    }
    let mut upper = 0;
    let mut lower = 0;
    let mut n: u32 = 0;
    let mut sum_y = 0.;
    for (i, p) in pixels.chunks_exact(8).enumerate() {
        let rgb: [f32; 3] =
            std::array::from_fn(|c| decode_half(u16::from_le_bytes([p[c * 2], p[c * 2 + 1]])));
        if rgb.into_iter().any(|v| v > 0.025) {
            let y = (i / size.0 as usize) as f32 + 0.5;
            n += 1;
            sum_y += y;
            if y < size.1 as f32 * 0.5 {
                upper += 1;
            } else {
                lower += 1;
            }
        }
    }
    let centroid = sum_y / n.max(1) as f32;
    // Independent pinhole prediction; neither the production projection nor the shader is used.
    let expected = size.1 as f32 * 0.5 * (1. + (0.7 + eye.y) / (3. * 25f32.to_radians().tan()));
    println!("planar glass={glass}: upper={upper}, lower={lower}, centroid={centroid}, expected={expected}");
    assert!(lower >= 12 && upper == 0 && (centroid-expected).abs() <= 4. * scale,
        "mirror marker wrong: glass={glass}, upper={upper}, lower={lower}, y={centroid}, expected={expected}");
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p0_default_stock_pbr_is_in_mirror_gpu() {
    capture_witness(false);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p0_glass_uses_mirrored_camera_gpu() {
    capture_witness(true);
}

// A subprocess makes this test safe even when the full ignored hardware
// suite runs other renderers concurrently in the parent test process.
#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p0_native_hdr_capture_resize_gpu() {
    const CHILD: &str = "GRAPHON_PLANAR_NATIVE_HDR_TEST_CHILD";
    if std::env::var(CHILD).as_deref() != Ok("1") {
        let name = format!(
            "{}::planar_p0_native_hdr_capture_resize_gpu",
            module_path!()
        );
        let name = name.split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--ignored", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .expect("launch isolated native HDR test");
        print!("{}", String::from_utf8_lossy(&output.stdout));
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "native HDR subprocess failed");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "native HDR subprocess did not run its test"
        );
        return;
    }

    let mut h = Harness::with_native_hdr(true);
    // Initial allocations are checked before the first capture; subsequent
    // frames force the shared mirror renderer through both resize axes.
    assert_eq!(
        h.r.resources.planar_reflect_tex.format(),
        wgpu::TextureFormat::Rgba16Float
    );
    assert_eq!(
        h.r.resources.planar_scene_tex.format(),
        wgpu::TextureFormat::Rgba16Float
    );
    for scale in [0.5, 1.0, 0.5] {
        capture_witness_at(&mut h, false, scale);
        capture_witness_at(&mut h, true, scale);
    }
}
