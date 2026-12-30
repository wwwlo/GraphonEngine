use super::*;

// Repeat with a stock sided draw and a generated lit Surface graph. Both are
// already eligible for planar capture; this isolates light binning from the
// independent bug where a canonical unsectioned Cull Off draw is absent.
#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p0_mirror_cluster_point_and_spot_gpu() {
    let mut h = harness();
    let mut s = scene();
    s.planar.enabled = true;
    s.planar.normal = Vec3::X;
    s.planar.offset = 1.3;
    s.planar.scale = 0.5;
    s.planar.shadows = false;
    s.sun = None;
    s.ambient_sky = Vec3::ZERO;
    s.ambient_ground = Vec3::ZERO;
    s.instances[0].material.cull = crate::shader_graph::SgCull::Back;
    let receiver = Vec3::new(0.25, 0., -5.);
    let model = Mat4::from_scale_rotation_translation(
        Vec3::new(0.75, 0.75, 0.15),
        Quat::IDENTITY,
        receiver,
    );
    s.instances[0].model = model;
    s.instances[0].prev_model = model;
    let pos = receiver + Vec3::Z * 0.48;
    let light = |spot: bool| LightSnapshot {
        id: 12,
        position: pos,
        contact: [0.; 2],
        color: Vec3::new(4., 1., 0.2),
        radius: 0.72,
        cast_shadows: false,
        spot: spot.then_some(SpotSnapshot {
            dir: Vec3::NEG_Z,
            angle_deg: 70.,
            softness: 0.15,
        }),
    };
    let capture = |h: &mut Harness, s: &mut RenderSnapshot| {
        s.scene_serial += 1;
        s.scene_version += 1;
        let cmd = h.record(s);
        h.q.submit(cmd);
        let tex = &h.r.resources.planar_reflect_tex;
        assert_eq!(tex.format(), wgpu::TextureFormat::Rgba16Float);
        let size = h.r.resources.planar_size;
        let image = gpu_read(&h.d, &h.q, tex, tex.format(), size);
        let mirror = super::super::super::super::frame_data::mirror_camera(
            &s.camera,
            s.planar.normal,
            s.planar.offset,
            true,
        );
        let clip = mirror.view_proj * receiver.extend(1.);
        let xy = clip.truncate() / clip.w;
        let x = ((0.5 + 0.5 * xy.x) * size.0 as f32) as usize;
        let y = ((0.5 - 0.5 * xy.y) * size.1 as f32) as usize;
        let i = (y * size.0 as usize + x) * 8;
        (
            decode_half(u16::from_le_bytes([image[i], image[i + 1]])),
            image,
        )
    };
    let mut results = Vec::new();
    for (uid, cull) in [(0, "back"), (45001, "off"), (45002, "back")] {
        let graph = uid != 0;
        if graph {
            let source = format!("version: 3\nkind: surface\nname: Lit planar receiver\nrender_state: {{cull: {cull}}}\nnodes:\n- id: 1\n  kind: surface-output\n  pos: [0,0]\n  defaults: {{albedo: 'vec3f(1.0)', emissive: 'vec3f(0.125, 0.0, 0.0)', metallic: '0.0', roughness: '1.0'}}\nedges: []\n");
            authored(&mut s, uid, &source);
        }
        s.lights.clear();
        let (dark, dark_image) = capture(&mut h, &mut s);
        if graph {
            assert!(
                (dark - 0.125).abs() < 0.001,
                "mirror must draw the authored emissive marker, not stock fallback (cull={cull}): {dark}"
            );
        }
        for spot in [false, true] {
            s.lights = vec![light(spot)];
            let (lit, lit_image) = capture(&mut h, &mut s);
            let changed = dark_image
                .chunks_exact(8)
                .zip(lit_image.chunks_exact(8))
                .filter(|(a, b)| {
                    decode_half(u16::from_le_bytes([b[0], b[1]]))
                        - decode_half(u16::from_le_bytes([a[0], a[1]]))
                        > 0.05
                })
                .count();
            eprintln!("planar-cluster authored={graph} cull={cull} spot={spot}: dark R {dark}, lit R {lit}, lit pixels {changed}");
            results.push((graph, spot, lit - dark, changed));
        }
        // The same lamp must remain binned for the main camera, in a different
        // screen tile. A receiver with no PlanarReflection node must render
        // identically here whether the capture ran or not.
        let clip = s.camera.view_proj * receiver.extend(1.);
        let xy = clip.truncate() / clip.w;
        let main_pixel =
            ((0.5 - 0.5 * xy.y) * H as f32) as usize * W + ((0.5 + 0.5 * xy.x) * W as f32) as usize;
        let main_with = read_target(&h, "light buffer")[main_pixel];
        s.planar.enabled = false;
        let cmd = h.record(&s);
        h.q.submit(cmd);
        let main_without = read_target(&h, "light buffer")[main_pixel];
        assert!(
            main_with == main_without && main_with[0] > 0.05,
            "main-view lamp lost or contaminated by mirror: {main_with:?} vs {main_without:?}"
        );
        eprintln!(
            "planar-cluster authored={graph}: main spot R {}, Planar Off {}",
            main_with[0], main_without[0]
        );
        s.planar.enabled = true;
        s.lights.clear();
        let (_, cleared) = capture(&mut h, &mut s);
        assert!(
            dark_image == cleared,
            "removed last mirrored light must not leave stale clusters"
        );
    }
    assert!(
        results
            .iter()
            .all(|(_, _, gain, px)| *gain > 0.05 && *px >= 3),
        "mirror receiver must receive point & spot lighting at its reflected position: {results:?}"
    );
}

#[test]
fn planar_p0_mirror_light_clusters_use_shifted_xy_and_reflected_view_depth() {
    use crate::resources::{CLUSTER_SLICES, CLUSTER_STRIDE, CLUSTER_TILES};
    use crate::stage::frame_data::{build_light_clusters_for_camera, mirror_camera};

    let mut scene = scene();
    let near = 0.1;
    let far = 12.;
    scene.camera.near = near;
    scene.camera.far = far;
    let mut shifted = Mat4::perspective_rh(50f32.to_radians(), 1.5, near, far);
    shifted.z_axis.x = 0.65;
    shifted.z_axis.y = -0.5;
    let receiver = Vec3::new(0., 0., -2.);
    let lamp = LightSnapshot {
        id: 1,
        position: receiver - 0.48 * Vec3::Z,
        radius: 0.72,
        color: Vec3::ONE,
        contact: [0.; 2],
        cast_shadows: false,
        spot: None,
    };
    for proj in [
        shifted,
        Mat4::orthographic_rh(-1.5, 6.5, -4.5, 1.5, near, far),
    ] {
        scene.camera.proj = proj;
        scene.camera.view_proj = proj;
        scene.camera.inv_view_proj = proj.inverse();
        let mirror = mirror_camera(&scene.camera, Vec3::Z, -4., true);
        let main = build_light_clusters_for_camera(&scene.camera, &[lamp]);
        let reflected = build_light_clusters_for_camera(&mirror, &[lamp]);
        let clip = mirror.view_proj * receiver.extend(1.);
        let xy = clip.truncate() / clip.w;
        let view_z = -mirror.view.transform_point3(receiver).z;
        let x = ((0.5 + 0.5 * xy.x) * CLUSTER_TILES as f32).floor() as u32;
        let y = ((0.5 - 0.5 * xy.y) * CLUSTER_TILES as f32).floor() as u32;
        let z = ((view_z - near) / (far - near) * CLUSTER_SLICES as f32).floor() as u32;
        let base = |x, y| (((z * CLUSTER_TILES + y) * CLUSTER_TILES + x) * CLUSTER_STRIDE) as usize;
        assert_eq!(view_z, 6.);
        assert_ne!((x, y), (8, 8));
        assert_eq!(
            main[base(x, y)],
            0,
            "main-view depth must not select this light"
        );
        assert_eq!(
            reflected[base(8, 8)],
            0,
            "lens shift is material for this fixture"
        );
        assert_eq!(
            reflected[base(x, y)],
            1,
            "light missing from expected ({x},{y},{z})"
        );
    }
}
