//! Verify a *material* lookup, not just the camera matrix or the raw capture.
use super::super::{
    pt_scene_tests::snap_with,
    transparency_debug::{gpu_read, graph},
};
use super::{decode_half, Harness};
use crate::mesh::{MeshId, MeshLibrary};
use glam::{Mat4, Quat, Vec3};

const SURFACE: &str = r#"
version: 3
kind: surface
name: planar receiver
nodes:
- {id: 1, pos: [0,0], kind: surface-output, defaults: {custom_lighting: '2.0', albedo: 'vec3f(0.0)'}}
- {id: 2, pos: [0,0], kind: planar-reflection}
edges:
- {from_node: 2, from_port: 0, to_node: 1, to_port: 3}
"#;
const MARKER: &str = r#"
version: 3
kind: surface
name: green witness
nodes:
- {id: 1, pos: [0,0], kind: surface-output, defaults: {custom_lighting: '2.0', emissive: 'vec3f(0.0, 0.8, 0.0)'}}
edges: []
"#;

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_node_samples_asymmetric_reflected_world_position_gpu() {
    let mut h = Harness::new();
    let proj = Mat4::perspective_rh(50f32.to_radians(), 1.5, 0.1, 100.);
    let plane_z = -5.;
    let wall = Mat4::from_scale_rotation_translation(
        Vec3::new(12., 8., 0.01),
        Quat::IDENTITY,
        Vec3::new(0., 0., plane_z - 0.01),
    );
    let mut s = snap_with(MeshLibrary::procedural().into(), MeshId::CUBE, wall);
    s.planar.enabled = true;
    s.planar.normal = Vec3::Z;
    s.planar.offset = plane_z;
    s.taa_enabled = false;
    s.ssr_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.env_spec_enabled = false;
    s.ssao.enabled = false;
    s.sao.enabled = false;
    s.shadows_enabled = false;
    s.occlusion.enabled = false;
    s.instances[0].object_id = 1;
    s.instances[0].material.shader = 901;
    s.surface_graphs = vec![graph(901, SURFACE), graph(902, MARKER)];
    let pos = Vec3::new(0.75, 2., 1.);
    let mut marker = s.instances[0].clone();
    marker.object_id = 2;
    marker.material.shader = 902;
    marker.model = Mat4::from_translation(pos);
    marker.prev_model = marker.model;
    s.instances.push(marker);
    // The cube is behind the real camera. Only its virtual image can reach the wall.
    let image = Vec3::new(pos.x, pos.y, 2. * plane_z - pos.z);
    let mut shifted = proj;
    shifted.z_axis.x = 0.13;
    shifted.z_axis.y = -0.15;
    for (lens, proj, scale) in [
        ("perspective", proj, 1.0),
        ("shifted", shifted, 0.5),
        (
            "orthographic",
            Mat4::orthographic_rh(-6., 6., -4., 4., 0.1, 100.),
            0.5,
        ),
    ] {
        s.camera.proj = proj;
        s.camera.view_proj = proj;
        s.camera.inv_view_proj = proj.inverse();
        s.planar.scale = scale;
        let clip = proj * image.extend(1.);
        let u = 0.5 + 0.5 * clip.x / clip.w;
        let v = 0.5 - 0.5 * clip.y / clip.w;
        for _ in 0..3 {
            let c = h.record(&s);
            h.q.submit(c);
        }
        let witness = |t: &wgpu::Texture| {
            assert_eq!(t.format(), wgpu::TextureFormat::Rgba16Float);
            let size = (t.width(), t.height());
            let (x, y) = ((u * size.0 as f32) as usize, (v * size.1 as f32) as usize);
            let opposite = size.1 as usize - 1 - y;
            assert!(opposite.abs_diff(y) > 5);
            let p = gpu_read(&h.d, &h.q, t, t.format(), size);
            let green = |row: usize| {
                let at = (row * size.0 as usize + x) * 8;
                let channel =
                    |k: usize| decode_half(u16::from_le_bytes([p[at + k], p[at + k + 1]]));
                channel(2) - channel(0).max(channel(4))
            };
            (green(y), green(opposite))
        };
        let raw = witness(&h.r.resources.planar_reflect_tex);
        let material = witness(&h.r.readback_source("light buffer").unwrap().0);
        println!("{lens} virtual marker UV=({u},{v}), capture scale={scale}: raw={raw:?}, material={material:?}");
        assert!(
            raw.0 > 0.5 && raw.1 < 0.02,
            "invalid GPU capture witness: {lens}: {raw:?}"
        );
        assert!(
            material.0 > 0.45 && material.1 < 0.08,
            "material samples wrong reflection texel: {lens}: {material:?}"
        );
    }
}
