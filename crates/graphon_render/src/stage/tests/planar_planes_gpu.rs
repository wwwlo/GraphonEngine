//! Two different plane captures must reach two instances of the SAME shader in one frame.
//! The main camera and the wrong mirror cannot see either witness at the checked position.
use super::super::{
    pt_scene_tests::snap_with,
    transparency_debug::{gpu_read, graph},
};
use super::{decode_half, Harness};
use crate::{
    mesh::{MeshId, MeshLibrary},
    snapshot::{PlanarSnapshot, ReflectionPlaneSnapshot},
    RenderSnapshot,
};
use glam::{Mat4, Quat, Vec3};

const A: u64 = 10;
const B: u64 = 20;
const RECEIVER: &str = r#"
version: 3
kind: surface
name: bound mirror or blue fallback
nodes:
- {id: 1, pos: [0,0], kind: surface-output, defaults: {custom_lighting: '2.0', albedo: 'vec3f(0.0)'}}
- {id: 2, pos: [0,0], kind: planar-reflection}
- {id: 3, pos: [0,0], kind: constant-color, value: [0, 0, 0.8]}
- {id: 4, pos: [0,0], kind: lerp}
edges:
- {from_node: 3, from_port: 0, to_node: 4, to_port: 0}
- {from_node: 2, from_port: 0, to_node: 4, to_port: 1}
- {from_node: 2, from_port: 1, to_node: 4, to_port: 2}
- {from_node: 4, from_port: 0, to_node: 1, to_port: 3}
"#;

const MARKER: &str = r#"
version: 3
kind: surface
name: marker behind mirror ray
nodes:
- {id: 1, pos: [0,0], kind: surface-output, defaults: {custom_lighting: '2.0', emissive: 'EMISSION'}}
edges: []
"#;

fn camera() -> Mat4 {
    Mat4::perspective_rh(50f32.to_radians(), 1.5, 0.1, 100.)
}

fn center(side: f32) -> Vec3 {
    Vec3::new(side * 1.85, 0., -5.)
}

fn orientation(side: f32) -> Quat {
    Quat::from_rotation_y(side * 20f32.to_radians())
}

fn plane(side: f32) -> PlanarSnapshot {
    let normal = orientation(side) * Vec3::Z;
    PlanarSnapshot {
        bounds: None,
        enabled: true,
        offset: normal.dot(center(side)),
        normal,
        scale: 1.,
        shadows: false,
    }
}

fn reflect(point: Vec3, p: PlanarSnapshot) -> Vec3 {
    point - 2. * p.normal * (point.dot(p.normal) - p.offset)
}

fn witness_world(side: f32) -> Vec3 {
    reflect(center(side) * 2.7, plane(side))
}

fn project(p: Vec3) -> Vec3 {
    let clip = camera() * p.extend(1.);
    clip.truncate() / clip.w
}

#[test]
fn planar_p1_witnesses_visible_only_in_the_correct_mirror() {
    for side in [-1., 1.] {
        let w = witness_world(side);
        assert!(project(w).x.abs() > 5.);
        assert!(project(reflect(w, plane(-side))).x.abs() > 5.);
        let correct = project(reflect(w, plane(side)));
        assert!(correct.x.abs() < 0.8 && correct.y.abs() < 0.8);
        assert!((correct.truncate() - project(center(side)).truncate()).length() < 1e-5);
    }
}

fn fixture() -> RenderSnapshot {
    let wall = |side: f32| {
        Mat4::from_scale_rotation_translation(
            Vec3::new(1.6, 2.0, 0.01),
            orientation(side),
            center(side) - 0.02 * plane(side).normal,
        )
    };
    let mut s = snap_with(MeshLibrary::procedural().into(), MeshId::CUBE, wall(-1.));
    s.camera.proj = camera();
    s.camera.view_proj = camera();
    s.camera.inv_view_proj = camera().inverse();
    s.planar.enabled = false;
    s.reflection_planes = vec![
        ReflectionPlaneSnapshot {
            id: A,
            capture: plane(-1.),
        },
        ReflectionPlaneSnapshot {
            id: B,
            capture: plane(1.),
        },
    ];
    s.taa_enabled = false;
    s.ssr_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.env_spec_enabled = false;
    s.ssao.enabled = false;
    s.sao.enabled = false;
    s.shadows_enabled = false;
    s.occlusion.enabled = false;
    s.surface_graphs = vec![
        graph(901, RECEIVER),
        graph(902, &MARKER.replace("EMISSION", "vec3f(0.8, 0.0, 0.0)")),
        graph(903, &MARKER.replace("EMISSION", "vec3f(0.0, 0.8, 0.0)")),
    ];
    s.instances[0].object_id = 1;
    s.instances[0].material.shader = 901;
    s.instances[0].material.planar_plane_id = Some(A);
    let mut right = s.instances[0].clone();
    right.object_id = 2;
    right.model = wall(1.);
    right.prev_model = right.model;
    right.material.planar_plane_id = Some(B);
    s.instances.push(right);
    for (side, object_id, shader) in [(-1., 3, 902), (1., 4, 903)] {
        let mut m = s.instances[0].clone();
        m.object_id = object_id;
        m.material.shader = shader;
        m.material.planar_plane_id = None;
        m.model = Mat4::from_scale_rotation_translation(
            Vec3::splat(1.6),
            Quat::IDENTITY,
            witness_world(side),
        );
        m.prev_model = m.model;
        s.instances.push(m);
    }
    s
}

// Inspect the HDR material output, NEVER just the raw capture or a selected global image.
// Four pixels around each projected center lie inside the reflected marker at both scales.
fn witnesses(h: &mut Harness, s: &RenderSnapshot, target: &str) -> [[f32; 3]; 2] {
    for _ in 0..2 {
        let cb = h.record(s);
        h.q.submit(cb);
    }
    read_witnesses(h, target)
}

// P2 needs to observe a single specified frame without encoding another.
fn read_witnesses(h: &Harness, target: &str) -> [[f32; 3]; 2] {
    let (t, fmt, size) = h.r.readback_source(target).unwrap();
    assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
    let bytes = gpu_read(&h.d, &h.q, &t, fmt, size);
    [-1., 1.].map(|side| {
        let pt = project(center(side));
        let x = ((0.5 + 0.5 * pt.x) * size.0 as f32) as usize;
        let y = ((0.5 - 0.5 * pt.y) * size.1 as f32) as usize;
        let mut rgb = [0.; 3];
        for (px, py) in [(x, y), (x, y - 1), (x - 1, y), (x - 1, y - 1)] {
            for (k, out) in rgb.iter_mut().enumerate() {
                let i = (py * size.0 as usize + px) * 8 + 2 * k;
                *out += 0.25 * decode_half(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
            }
        }
        rgb
    })
}

fn check(h: &mut Harness, s: &RenderSnapshot, label: &str, expected: [usize; 2]) {
    check_at(h, s, "light buffer", label, expected);
}

fn check_at(h: &mut Harness, s: &RenderSnapshot, target: &str, label: &str, expected: [usize; 2]) {
    let pair = witnesses(h, s, target);
    println!("{label}: HDR material [L,R]={pair:?}");
    for (rgb, dominant) in pair.into_iter().zip(expected) {
        assert!(
            rgb[dominant] > 0.45
                && rgb
                    .iter()
                    .enumerate()
                    .all(|(k, c)| c.is_finite() && (k == dominant || c.abs() < 0.08)),
            "{label}: expected channel {dominant}, got {rgb:?}"
        );
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p1_two_planes_one_shader_binding_and_lifetime_gpu() {
    let mut h = Harness::new();
    let mut s = fixture();
    check(&mut h, &s, "two different mirrors in one frame", [0, 1]);
    // Change ONLY the material links. Anonymous nearest-plane selection would
    // still give the original red/green pair and must not pass as binding support.
    s.instances[0].material.planar_plane_id = Some(B);
    s.instances[1].material.planar_plane_id = Some(A);
    s.scene_asset_material_revision += 1;
    let swapped = witnesses(&mut h, &s, "light buffer");
    println!("explicit bindings exchanged: HDR material [L,R]={swapped:?}");
    assert!(
        swapped[0][0] < 0.08 && swapped[1][1] < 0.08,
        "the old mirror must not survive an explicit material rebind"
    );
    s.instances[0].material.planar_plane_id = Some(A);
    s.instances[1].material.planar_plane_id = Some(B);
    s.scene_asset_material_revision += 1;
    check(&mut h, &s, "material links restored", [0, 1]);
    s.reflection_planes.reverse();
    check(&mut h, &s, "scene reorder, stable ids", [0, 1]);
    s.reflection_planes[0].capture.scale = 0.5;
    check(&mut h, &s, "resize B only", [0, 1]);
    let active = h.r.resources.planar_resident_sizes;
    assert_eq!(active[1], Some((96, 64)), "A retained full resolution");
    assert_eq!(
        active[2],
        Some((48, 32)),
        "B changed resolution independently"
    );
    s.reflection_planes[1].capture.enabled = false;
    check(&mut h, &s, "disable A, B still live", [2, 1]);
    s.reflection_planes.pop();
    s.reflection_planes.push(ReflectionPlaneSnapshot {
        id: A + 1,
        capture: plane(-1.),
    });
    check(
        &mut h,
        &s,
        "delete A, another id uses A's old layer",
        [2, 1],
    );
    // The global is now a valid, bright match for the left receiver. A stale explicit
    // reference must NOT fall back to it. Only a genuinely unbound material may use it.
    s.planar = plane(-1.);
    check(
        &mut h,
        &s,
        "missing explicit id does not sample matching global",
        [2, 1],
    );
    s.instances[0].material.planar_plane_id = None;
    s.scene_asset_material_revision += 1;
    check(
        &mut h,
        &s,
        "unbound uses global while B uses its own capture",
        [0, 1],
    );
    s.planar.enabled = false;
    check(
        &mut h,
        &s,
        "unbound with global disabled cannot sample another node",
        [2, 1],
    );
    s.instances[0].material.planar_plane_id = Some(A + 1);
    s.scene_asset_material_revision += 1;
    check(&mut h, &s, "rebind left material to replacement", [0, 1]);
    // Admission of lower stable IDs must not alias an evicted material or leave its
    // previous color valid. Keep every competing plane enabled and geometrically valid.
    for id in (A + 2)..(B - 1) {
        s.reflection_planes.push(ReflectionPlaneSnapshot {
            id,
            capture: plane(1.),
        });
    }
    check(&mut h, &s, "capture budget exhausted, B is evicted", [0, 2]);
    s.reflection_planes.retain(|p| p.id == A + 1 || p.id == B);
    check(&mut h, &s, "capture budget available again", [0, 1]);
    // Make the red marker itself a reflector bound to the other live plane. A
    // second bounce is not supported: capture shaders must see Weight=0, producing
    // the authored blue fallback rather than reading a current or previous capture.
    s.instances[2].material.shader = 901;
    s.instances[2].material.planar_plane_id = Some(B);
    s.scene_asset_material_revision += 1;
    check(
        &mut h,
        &s,
        "no recursive mirror sampling inside a capture",
        [2, 1],
    );
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p1_glass_receivers_select_their_own_captures_gpu() {
    let mut h = Harness::new();
    let mut s = fixture();
    // The node graph simply presents its selected planar image at opacity 1;
    // test the real authored Glass path with no artistic Fresnel to confound it.
    let receiver = RECEIVER
        .replace("kind: surface\n", "kind: glass\n")
        .replace(
            "kind: surface-output, defaults: {custom_lighting: '2.0', albedo: 'vec3f(0.0)'}",
            "kind: glass-output",
        )
        .replace("to_node: 1, to_port: 3", "to_node: 1, to_port: 0")
        + "\nrender_state: { blend: replace, cull: back }\n";
    s.surface_graphs[0] = graph(901, &receiver);
    s.glass_enabled = true;
    s.glass_depth_enabled = false;
    s.transparency_mode = crate::snapshot::TransparencyMode::Sorted;
    for i in [0, 1] {
        s.instances[i].transparent = true;
        s.instances[i].material.transmission = 1.;
    }
    check_at(
        &mut h,
        &s,
        "fogged",
        "Glass: one graph, two mirrors",
        [0, 1],
    );
    s.reflection_planes[0].capture.bounds = Some(Mat4::IDENTITY);
    check_at(&mut h, &s, "fogged", "Glass: A outside local XZ, B unbounded", [2, 1]);
    // Do not rely solely on weight: a graph may connect color directly.
    // Outside must supply zero even to that graph, not the fetched color.
    let color_only = receiver.replace("from_node: 4, from_port: 0, to_node: 1", "from_node: 2, from_port: 0, to_node: 1");
    s.surface_graphs.push(graph(904, &color_only));
    for i in [0, 1] { s.instances[i].material.shader = 904; }
    s.scene_asset_material_revision += 1;
    let [outside, inside] = witnesses(&mut h, &s, "fogged");
    assert!(outside.iter().all(|v| v.is_finite() && v.abs() < 0.02), "{outside:?}");
    assert!(inside[1] > 0.45, "{inside:?}");
    for i in [0, 1] { s.instances[i].material.shader = 901; }
    s.scene_asset_material_revision += 1;
    s.reflection_planes[0].capture.bounds = None;
    s.reflection_planes.remove(1);
    check_at(&mut h, &s, "fogged", "Glass: missing B", [0, 2]);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p1_each_mirror_controls_its_own_mini_csm_gpu() {
    let mut h = Harness::new();
    let mut s = fixture();
    s.shadows_enabled = true;
    s.shadows.cascades = 2;
    s.sun = Some(crate::snapshot::DirectionalSnapshot {
        dir_to_light: Vec3::new(0.3, 0.9, 0.3).normalize(),
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.,
    });
    for (a, b) in [(true, false), (false, true), (true, true), (false, false)] {
        // Compare identical cold captures; a clean cached plane intentionally has no shadow pass.
        s.scene_serial += 1;
        s.reflection_planes[0].capture.shadows = a;
        s.reflection_planes[1].capture.shadows = b;
        let cb = h.record(&s);
        h.q.submit(cb);
        h.d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let report = h.r.take_frame_report().unwrap();
        let cascades: usize = report
            .stages
            .iter()
            .flat_map(|x| &x.sub_passes)
            .filter(|name| name.starts_with("planar shadow cascade "))
            .count();
        let counts = &h.r.resources.planar_slot_shadows;
        assert_eq!(counts[1], 2 * usize::from(a));
        assert_eq!(counts[2], 2 * usize::from(b));
        assert_eq!(cascades, 2 * (usize::from(a) + usize::from(b)));
        println!("mini-CSM A={a} B={b}: per-plane counts {counts:?}; actual cascades={cascades}");
    }
}

mod p2_acceptance {
    include!("planar_p2_acceptance.rs");
}

mod bounds_acceptance {
    include!("planar_bounds_acceptance.rs");
}
