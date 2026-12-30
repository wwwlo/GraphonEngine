//! Offscreen SSR geometry-distance conformance. Exercises the production miss pass,
//! compaction/dispatch, runtime traversal, hit lighting and prefiltered sky on Vulkan.
use super::{center_bytes, decode_half, snap_with, Harness};
use crate::{
    mesh::{MeshId, MeshLibrary},
    raytracing::RayTracingBackend,
    snapshot::{RenderSnapshot, SkyEnvSnapshot, SkySource},
};
use glam::{Mat4, Quat, Vec3};
use std::sync::Arc;
use wgpu::PollType;

fn fixture(backend: RayTracingBackend) -> RenderSnapshot {
    let mut scene = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)),
    );
    scene.camera.proj =
        glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.0);
    scene.camera.view_proj = scene.camera.proj;
    scene.camera.inv_view_proj = scene.camera.proj.inverse();
    scene.ssao.enabled = false;
    scene.sao.enabled = false;
    scene.taa_enabled = false;
    scene.ssr_temporal_enabled = false;
    scene.shadows_enabled = false;
    scene.shadow_taa_enabled = false;
    scene.gi_enabled = false;
    scene.gi_accum_enabled = false;
    scene.indirect_enabled = false;
    scene.ssr_roughness_threshold = 1.0;
    scene.ray_backend = backend;
    scene.sky_source = SkySource::Hdri(Some(SkyEnvSnapshot {
        key: 74027,
        width: 2,
        height: 1,
        rgba_f16: Arc::new([0x00, 0x34].repeat(8)), // constant 0.25 HDR sky
    }));
    scene.sky_env_intensity = 1.0;
    scene.instances[0].object_id = 1;
    scene.instances[0].material.albedo = Vec3::ONE;
    scene.instances[0].material.metalness = 1.0;
    scene.instances[0].material.roughness = 0.05;
    scene
}

fn read(h: &mut Harness, s: &mut RenderSnapshot, cap: f32) -> Vec3 {
    s.ssr_ray_distance = cap;
    s.reset_history = true;
    s.scene_serial += 1;
    let buffers = h.record(s);
    h.q.submit(buffers);
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    // Reject a vacuous pass caused by a screen hit or unbuilt triangle scene.
    assert_eq!(center_bytes(h, "ssr miss")[0], 255, "not a screen miss");
    assert_eq!(
        s.ray_backend.resolved(),
        s.ray_backend,
        "unset GRAPHON_TRIANGLE_GI"
    );
    if s.ray_backend == RayTracingBackend::SoftwareTriangles {
        assert!(
            h.r.ray_scene.header[2].to_bits() != 0,
            "software triangle arena is empty"
        );
        assert!(
            h.r.resources.native_rt.is_none(),
            "test requires software traversal"
        );
    }
    let bytes = center_bytes(h, "reflect");
    let channels = [0, 2, 4].map(|i| decode_half(u16::from_le_bytes([bytes[i], bytes[i + 1]])));
    let color = Vec3::from_array(channels);
    assert!(color.is_finite(), "non-finite SSR for cap {cap}");
    color
}

fn check_distance(backend: RayTracingBackend) {
    let mut h = Harness::new();
    let mut s = fixture(backend);
    let environment = read(&mut h, &mut s, 0.0);
    assert!(
        environment.min_element() > 0.1,
        "sky baseline {environment:?}"
    );
    let mut target = s.instances[0].clone();
    target.object_id = 2;
    target.material.albedo = Vec3::new(1.0, 0.3, 0.05);
    target.material.emissive_intensity = 4.0;
    s.instances.push(target);
    for range in [6.0_f32, 16.0] {
        // Mirror front face z=-2.5. Emissive slab is one metre thick,
        // wholly behind the camera; its nearest face lies exactly range
        // metres from the mirror along +Z. The centre sample is slightly
        // off axis, so use a +/- 5 cm bracket, not equality at normal incidence.
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(6.0, 6.0, 1.0),
            Quat::IDENTITY,
            Vec3::new(0.0, 0.0, range - 2.0),
        );
        s.instances[1].model = model;
        s.instances[1].prev_model = model;
        s.scene_version += 1;
        let hit = read(&mut h, &mut s, 0.0);
        assert!(
            hit.x > environment.x + 0.4 && hit.x > hit.z + 0.4,
            "{backend:?}: target missing at {range} m: {hit:?}, env={environment:?}"
        );
        for (cap, expected) in [
            (0.01, environment),
            (range - 0.05, environment),
            (range + 0.05, hit),
            (100.0, hit),
            (0.0, hit),
        ] {
            let actual = read(&mut h, &mut s, cap);
            println!("SSR {backend:?} target={range} m cap={cap} m rgb={actual:?} sky={environment:?} legacy={hit:?}");
            assert!(
                actual.abs_diff_eq(expected, 0.006),
                "{backend:?} target={range} cap={cap}: expected={expected:?} actual={actual:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn ssr_ray_distance_proxy_geometry_gpu() {
    check_distance(RayTracingBackend::Proxy);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn ssr_ray_distance_software_triangle_geometry_gpu() {
    check_distance(RayTracingBackend::SoftwareTriangles);
}
