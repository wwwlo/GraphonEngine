use super::super::{
    pt_scene_tests::snap_with,
    transparency_debug::{gpu_read, graph},
};
use super::{center_bytes, decode_half, Harness};
use crate::{
    mesh::{MeshId, MeshLibrary},
    snapshot::{
        decal_blend, DecalSnapshot, DirectionalSnapshot, LightSnapshot, RenderSnapshot,
        SpotSnapshot, TransparencyMode,
    },
};
use glam::{Mat4, Quat, Vec3};

const W: usize = 96;
const H: usize = 64;
type Image = Vec<[f32; 3]>;

// Pipeline variants are intentionally validated in error scopes. Without a
// logger an optional pipeline failure can silently fall back to a stock PSO.
struct PipelineDiagnostics;
impl log::Log for PipelineDiagnostics {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("graphon_render")
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!(
                "[forward P0 {} {}] {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }
    fn flush(&self) {}
}

fn harness() -> Harness {
    static INIT: std::sync::Once = std::sync::Once::new();
    static LOGGER: PipelineDiagnostics = PipelineDiagnostics;
    INIT.call_once(|| {
        if log::set_logger(&LOGGER).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
        }
    });
    Harness::new()
}

fn place(x: f32, z: f32, scale: Vec3) -> Mat4 {
    Mat4::from_scale_rotation_translation(scale, Quat::IDENTITY, Vec3::new(x, 0., z))
}

fn scene() -> RenderSnapshot {
    let mut s = snap_with(
        MeshLibrary::procedural().into(),
        MeshId::CUBE,
        place(0., -3., Vec3::new(1.7, 1.7, 0.12)),
    );
    let proj = Mat4::perspective_rh(50f32.to_radians(), 1.5, 0.1, 100.);
    s.camera.proj = proj;
    s.camera.view_proj = proj;
    s.camera.inv_view_proj = proj.inverse();
    s.instances[0].object_id = 1;
    s.instances[0].cast_shadows = false;
    s.taa_enabled = false;
    s.ssr_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.env_spec_enabled = false;
    s.ssao.enabled = false;
    s.sao.enabled = false;
    s.shadows_enabled = false;
    s.shadow_taa_enabled = false;
    s.post.auto_exposure = 0.;
    s.ambient_sky = Vec3::splat(0.13);
    s.ambient_ground = s.ambient_sky;
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::new(0.2, 0.45, 0.9).normalize(),
        color: Vec3::ONE,
        intensity: 2.,
        sun_size: 0.01,
    });
    s
}

fn draw(h: &mut Harness, s: &mut RenderSnapshot, forward: bool, label: &str) -> Image {
    s.instances[0].material.forward = forward;
    s.has_forward = forward;
    s.has_opaque = s
        .instances
        .iter()
        .any(|o| !o.transparent && o.material.base_pass && !o.material.forward);
    s.scene_serial += 1;
    s.scene_version += 1;
    let cmd = h.record(s);
    h.q.submit(cmd);
    read_target(h, label)
}

fn read_target(h: &Harness, label: &str) -> Image {
    let (tex, fmt, size) = h.r.readback_source(label).unwrap();
    assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
    gpu_read(&h.d, &h.q, &tex, fmt, size)
        .chunks_exact(8)
        .map(|p| {
            std::array::from_fn(|i| {
                let v = decode_half(u16::from_le_bytes([p[2 * i], p[2 * i + 1]]));
                assert!(v.is_finite());
                v
            })
        })
        .collect()
}

fn center(p: &Image) -> [f32; 3] {
    p[(H / 2) * W + W / 2]
}
fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).abs()).fold(0., f32::max)
}
fn authored(s: &mut RenderSnapshot, id: u64, src: &str) {
    s.surface_graphs = vec![graph(id, src)];
    s.instances[0].material.shader = id;
    s.scene_asset_shader_revision += 1;
    s.scene_asset_material_revision += 1;
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_custom_and_unlit_exclude_standard_light_gpu() {
    let mut h = harness();
    let mut s = scene();
    let local = |spot: bool| LightSnapshot {
        id: 12,
        position: Vec3::new(0.1, 0.1, -1.5),
        contact: [0.; 2],
        color: Vec3::new(3., 1., 0.5),
        radius: 5.,
        cast_shadows: false,
        spot: spot.then_some(SpotSnapshot {
            dir: Vec3::NEG_Z,
            angle_deg: 70.,
            softness: 0.15,
        }),
    };
    let sun = s.sun;
    s.sun = None;
    s.ambient_sky = Vec3::ZERO;
    s.ambient_ground = Vec3::ZERO;
    let stock_dark = center(&draw(&mut h, &mut s, true, "light buffer"));
    for spot in [false, true] {
        s.lights = vec![local(spot)];
        let stock_lit = center(&draw(&mut h, &mut s, true, "light buffer"));
        assert!(distance(stock_dark, stock_lit) > 0.02, "stock PBR local light fixture did not illuminate receiver: spot={spot} {stock_dark:?} {stock_lit:?}");
    }
    s.lights.clear();
    s.sun = sun;
    s.ambient_sky = Vec3::splat(0.13);
    s.ambient_ground = s.ambient_sky;
    for mode in [1, 2] {
        let src=format!("version: 3\nkind: surface\nname: P0 custom\nnodes:\n- id: 1\n  kind: surface-output\n  pos: [0,0]\n  defaults: {{custom_lighting: '{mode}.0', emissive: 'vec3f(0.125, 0.25, 0.375)', custom_diffuse: 'vec3f(0.25, 0.125, 0.25)'}}\nedges: []\n");
        authored(&mut s, 100 + mode, &src);
        let sun = s.sun;
        let reference = center(&draw(&mut h, &mut s, false, "light buffer"));
        let lit = center(&draw(&mut h, &mut s, true, "light buffer"));
        s.sun = None;
        s.ambient_sky = Vec3::ZERO;
        s.ambient_ground = Vec3::ZERO;
        let dark = center(&draw(&mut h, &mut s, true, "light buffer"));
        for spot in [false, true] {
            s.lights = vec![local(spot)];
            let f = center(&draw(&mut h, &mut s, true, "light buffer"));
            let d = center(&draw(&mut h, &mut s, false, "light buffer"));
            assert!(distance(f, dark) < 0.002 && distance(f,d) < 0.008, "mode={mode} spot={spot}: local light counted twice; forward {f:?} vs deferred {d:?}, dark {dark:?}");
        }
        s.lights.clear();
        s.sun = sun;
        s.ambient_sky = Vec3::splat(0.13);
        s.ambient_ground = s.ambient_sky;
        println!("custom mode={mode} deferred={reference:?} forward-lit={lit:?} dark={dark:?}");
        // G-buffer packing of custom diffuse is allowed a small rounding difference.
        assert!(
            reference.iter().all(|v| *v > 0.1)
                && distance(reference, lit) < 0.008
                && distance(lit, dark) < 0.002,
            "mode {mode} must own direct and ambient lighting"
        );
    }
}

fn edge_graph(weight: u32) -> String {
    format!(
        r#"
version: 3
kind: surface
name: diffusion edge
nodes:
- {{id: 1, pos: [0,0], kind: surface-output, defaults: {{subsurface_weight: '{weight}.0', subsurface_radius: '0.5', subsurface_color: 'vec3f(1.0)', metallic: '0.0', roughness: '1.0'}}}}
- {{id: 2, pos: [0,0], kind: uv}}
- {{id: 3, pos: [0,0], kind: split-vec2}}
- {{id: 4, pos: [0,0], kind: step, defaults: {{edge: '0.5'}}}}
edges:
- {{from_node: 2, from_port: 0, to_node: 3, to_port: 0}}
- {{from_node: 3, from_port: 0, to_node: 4, to_port: 1}}
- {{from_node: 4, from_port: 0, to_node: 1, to_port: 0}}
"#
    )
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_sss_spreads_light_across_an_interior_edge_gpu() {
    let mut h = harness();
    let mut s = scene();
    authored(&mut s, 201, &edge_graph(0));
    let sharp = draw(&mut h, &mut s, false, "light buffer");
    let sharp_forward = draw(&mut h, &mut s, true, "light buffer");
    authored(&mut s, 202, &edge_graph(1));
    let diffused = draw(&mut h, &mut s, false, "light buffer");
    let diffused_forward = draw(&mut h, &mut s, true, "light buffer");
    // Keep the same device, targets and camera; changing the SSS material must
    // remove the last blur immediately and restore it on the next transition.
    authored(&mut s, 203, &edge_graph(0));
    let clear = draw(&mut h, &mut s, true, "light buffer");
    authored(&mut s, 204, &edge_graph(1));
    let restored = draw(&mut h, &mut s, true, "light buffer");
    let mut transition_error = 0f32;
    let mut spread = 0;
    let mut max_error = 0f32;
    let mut max_sharp_error = 0f32;
    for y in H / 2 - 9..H / 2 + 9 {
        for x in W / 2 - 9..W / 2 + 9 {
            let i = y * W + x;
            if diffused[i][0] - sharp[i][0] > 0.025 {
                spread += 1;
            }
            transition_error = transition_error
                .max(distance(clear[i], sharp_forward[i]))
                .max(distance(restored[i], diffused_forward[i]));
            max_error = max_error.max(distance(diffused[i], diffused_forward[i]));
            max_sharp_error = max_sharp_error.max(distance(sharp[i], sharp_forward[i]));
        }
    }
    println!("sss interior brightened pixels={spread} max HDR error sharp={max_sharp_error:.6} diffused={max_error:.6} toggle={transition_error:.6}");
    assert!(
        spread >= 12,
        "fixture did not diffuse across the material edge"
    );
    assert!(
        max_sharp_error < 0.03 && max_error < 0.025 && transition_error < 0.002,
        "Forward must preserve spatial diffusion, not only local backlight"
    );
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_decal_material_channels_and_neutral_control_gpu() {
    let mut h = harness();
    let mut s = scene();
    s.instances[0].material.albedo = Vec3::new(0.8, 0.24, 0.08);
    s.instances[0].material.roughness = 0.28;
    let base = center(&draw(&mut h, &mut s, false, "light buffer"));
    let neutral = draw(&mut h, &mut s, true, "light buffer");
    let base_fw = center(&neutral);
    assert!(
        distance(base, base_fw) < 0.025,
        "neutral controls {base:?} {base_fw:?}"
    );
    let projector = Mat4::from_scale_rotation_translation(
        Vec3::splat(2.0),
        Quat::from_rotation_x(0.85),
        Vec3::new(0., 0., -2.94),
    );
    let decal = DecalSnapshot {
        id: 25,
        shader: 0,
        sg_identity_hash: 0,
        sg_params_key: 0,
        model: projector,
        inv_model: projector.inverse(),
        color: Vec3::new(0.02, 0.75, 0.14),
        alpha: 1.,
        roughness: 0.93,
        metal: 0.85,
        albedo_layer: 0,
        normal_layer: 0,
        mr_layer: 0,
        blend: 0,
    };
    // The feature is active but no receiver pixel intersects this projector.
    let outside = Mat4::from_translation(Vec3::X * 8.) * projector;
    s.decals = vec![DecalSnapshot {
        model: outside,
        inv_model: outside.inverse(),
        blend: decal_blend::ALBEDO | decal_blend::NORMAL | decal_blend::ROUGH | decal_blend::METAL,
        ..decal
    }];
    let off = draw(&mut h, &mut s, true, "light buffer");
    let error = off
        .iter()
        .zip(&neutral)
        .map(|(a, b)| distance(*a, *b))
        .fold(0., f32::max);
    println!("uncovered decal max HDR error={error:.6}");
    // An enabled decal path may quantize stock attributes into the G-buffer.
    assert!(
        error < 0.012,
        "uncovered decal changed the receiver: {error}"
    );
    for channels in [
        decal_blend::ALBEDO,
        decal_blend::NORMAL,
        decal_blend::ROUGH,
        decal_blend::METAL,
    ] {
        // A grazing/off-specular light can hide the roughness term; give the
        // rough/metal test a directed highlight at normal incidence instead.
        if channels == decal_blend::ROUGH || channels == decal_blend::METAL {
            s.sun.as_mut().unwrap().dir_to_light = Vec3::Z;
            s.instances[0].material.roughness = 0.45;
        }
        s.decals.clear();
        let base = center(&draw(&mut h, &mut s, false, "light buffer"));
        let material = |h: &Harness| {
            [
                center_bytes(h, "gbuffer0"),
                center_bytes(h, "gbuffer1"),
                center_bytes(h, "gbuffer2"),
            ]
        };
        let before = material(&h);
        let base_fw = center(&draw(&mut h, &mut s, true, "light buffer"));
        s.decals = vec![DecalSnapshot {
            blend: channels,
            ..decal
        }];
        let reference = center(&draw(&mut h, &mut s, false, "light buffer"));
        let after = material(&h);
        let fwd = center(&draw(&mut h, &mut s, true, "light buffer"));
        let fw_material = material(&h);
        println!("decal mask {channels} base={base:?} d={reference:?} f={fwd:?}; raw before={before:?} after={after:?} fw={fw_material:?}");
        match channels {
            decal_blend::ALBEDO => assert_ne!(&before[0][..3], &after[0][..3]),
            decal_blend::NORMAL => assert_ne!(before[1], after[1]),
            decal_blend::ROUGH => {
                let (_, format, _) = h.r.readback_source("gbuffer1").unwrap();
                let (a, b) = if format == wgpu::TextureFormat::Rgba8Unorm {
                    (before[1][2], after[1][2])
                } else {
                    (before[0][3], after[0][3])
                };
                assert!(
                    b > a + 30,
                    "roughness projection not present in G-buffer: {a} -> {b}"
                );
            }
            decal_blend::METAL => assert!(
                after[2][0] > before[2][0] + 30,
                "metal projection not present in G-buffer"
            ),
            _ => unreachable!(),
        }
        assert_eq!(
            after, fw_material,
            "Forward receiver did not publish the same projected material"
        );
        assert!(
            distance(base, reference) > 0.008,
            "projected channel must change the reference"
        );
        assert!(
            distance(reference, fwd) < 0.014 && distance(base_fw, fwd) > 0.006,
            "Forward must shade the projected channel {channels}"
        );
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_transparent_overflow_preserves_tail_marker_gpu() {
    let mut h = harness();
    let mut s = scene();
    s.transparency_mode = TransparencyMode::Sorted;
    s.glass_depth_enabled = false;
    s.instances[0].material.albedo = Vec3::ZERO;
    s.instances[0].model = place(0., -5., Vec3::new(2., 2., 0.1));
    s.instances[0].prev_model = s.instances[0].model;
    let src = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg");
    s.surface_graphs = vec![graph(91, src)];
    let mut marker = s.instances[0].clone();
    marker.transparent = true;
    marker.object_id = 5000;
    marker.material.shader = 91;
    marker.model = place(0., -2., Vec3::splat(0.53));
    marker.prev_model = marker.model;
    let bare = center(&draw(&mut h, &mut s, false, "fogged"));
    s.instances.push(marker.clone());
    let control = center(&draw(&mut h, &mut s, false, "fogged"));
    assert!(
        distance(bare, control) > 0.1,
        "witness must be a visible transparent draw"
    );
    let opaque = s.instances[0].clone();
    let blue = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_blue.gsg");
    s.surface_graphs.push(graph(92, blue));
    s.scene_asset_shader_revision += 1;
    // At, just after, and beyond the original cap; shrink and reuse the arena.
    for total in [2048, 2049, 2050, 1, 2050] {
        let mut objects = Vec::with_capacity(total + 1);
        objects.push(opaque.clone());
        for j in 0..total - 1 {
            let mut o = marker.clone();
            o.object_id = j as u64 + 2;
            if j % 3 == 0 {
                o.material.shader = 92;
            }
            o.model = place(-0.75, -3.1, Vec3::splat(0.015));
            o.prev_model = o.model;
            objects.push(o);
        }
        objects.push(marker.clone());
        s.instances = objects.into();
        let c = center(&draw(&mut h, &mut s, false, "fogged"));
        println!("transparent {total}: isolated {control:?}, mixed {c:?}, bare {bare:?}");
        assert!(
            distance(control, c) < 0.002,
            "visible tail draw lost at {total}"
        );
    }
    s.occlusion.enabled = true;
    s.occlusion.early_prepass = true;
    s.occlusion.two_phase = true;
    s.occlusion.min_instances = 0;
    let c = center(&draw(&mut h, &mut s, false, "fogged"));
    assert!(
        h.r.resources.frame_two_phase,
        "fixture did not activate two-phase visibility"
    );
    assert!(
        distance(c, control) < 0.002,
        "two-phase visibility dropped the transparent tail draw: {c:?}"
    );
    println!("transparent 2050 two-phase={c:?}");
}

// Produce calibrated, direction-independent HDR irradiance in the actual
// gi_trace texture using the probe-volume path; no fake texture bindings.
fn colored_probe(rgb: [f32; 3]) -> std::sync::Arc<crate::probe::ProbeVolumeData> {
    let mut p = crate::probe::ProbeVolumeData {
        dims: [2; 3],
        origin: [-6.; 3],
        spacing: [12.; 3],
        sh: vec![0.; 8 * 27],
        valid: vec![true; 8],
        pos: Vec::new(),
    };
    for z in 0..2 {
        for y in 0..2 {
            for x in 0..2 {
                let i = p.index(x, y, z) * 27;
                p.sh[i..i + 3].copy_from_slice(&rgb);
                p.pos.push(p.probe_pos(x, y, z));
            }
        }
    }
    assert!(p.is_consistent());
    std::sync::Arc::new(p)
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_late_screen_gi_reads_current_irradiance_gpu() {
    let mut h = harness();
    let mut s = scene();
    s.probe_gi = true;
    s.gi_enabled = true;
    s.gi_accum_enabled = false;
    s.sun = None;
    s.ambient_sky = Vec3::ZERO;
    s.ambient_ground = Vec3::ZERO;
    s.reset_history = true;
    let src = r#"
version: 3
kind: surface
name: Current frame GI
nodes:
- {id: 1, pos: [0,0], kind: surface-output, defaults: {custom_lighting: '2.0'}}
- {id: 2, pos: [0,0], kind: sample-screen-gi}
edges:
- {from_node: 2, from_port: 0, to_node: 1, to_port: 3}
"#;
    authored(&mut s, 419, src);
    for channel in [0, 1, 0] {
        let mut coeff = [0.; 3];
        coeff[channel] = 0.15;
        s.probe_volumes = vec![colored_probe(coeff)];
        let reference = center(&draw(&mut h, &mut s, false, "gi applied"));
        let source = |h: &Harness| {
            let (_, _, (w, hg)) = h.r.readback_source("gi irradiance").unwrap();
            let p = read_target(h, "gi irradiance");
            let expected = 0.15 * 0.282095 * 4.0 * std::f32::consts::PI;
            // Keep the entire footprint used by the bilateral sample strictly
            // inside a flat, uniform-irradiance, depth-continuous receiver.
            for y in hg / 2 - 2..hg / 2 + 3 {
                for x in w / 2 - 2..w / 2 + 3 {
                    let c = p[(y * w + x) as usize];
                    assert!(
                        (c[channel] - expected).abs() < 0.008
                            && c[1 - channel] < 0.008
                            && c[2] < 0.008,
                        "invalid APV oracle tap: {c:?} expected {expected}"
                    );
                }
            }
            p[((hg / 2) * w + w / 2) as usize]
        };
        let src_d = source(&h);
        let actual = center(&draw(&mut h, &mut s, true, "gi applied"));
        let src_f = source(&h);
        let late_pipeline = h.r.resources.forward_graph_draws().iter().any(|d| {
            h.r.resources
                .surface_variant(d.variant)
                .forward
                .as_ref()
                .is_some_and(|p| p.late.is_some())
        });
        let g2 = center_bytes(&h, "gbuffer2");
        assert!(late_pipeline, "Forward lacked a late Pipeline");
        println!(
            "GI source Deferred={src_d:?} Forward={src_f:?} model_byte={}",
            g2[2]
        );
        let early = center(&read_target(&h, "light buffer"));
        println!("late sampled GI channel={channel} deferred={reference:?} early={early:?} resolved={actual:?}");
        assert!(
            reference[channel] > 0.05 && reference[1 - channel] < 0.008,
            "missing or stale actual test irradiance"
        );
        assert!(
            early.iter().all(|v| v.abs() < 0.008),
            "early source unexpectedly reads late GI"
        );
        assert!(
            distance(src_d, src_f) < 0.002
                && distance(reference, src_d) < 0.005
                && distance(actual, src_f) < 0.005,
            "Late shader did not reproduce its current-frame constant GI source"
        );
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_sss_spatially_diffuses_late_sampled_custom_diffuse_gpu() {
    let mut h = harness();
    let mut s = scene();
    s.probe_gi = true;
    s.gi_enabled = true;
    s.gi_accum_enabled = false;
    s.probe_volumes = vec![colored_probe([2., 0., 0.])];
    s.sun = None;
    s.ambient_sky = Vec3::ZERO;
    s.ambient_ground = Vec3::ZERO;
    s.reset_history = true;
    let mut images = Vec::new();
    for weight in [0u64, 1] {
        let src = format!(
            r#"
version: 3
kind: surface
name: Scatter only graph GI
nodes:
- {{id: 1, pos: [0,0], kind: surface-output, defaults: {{custom_lighting: '2.0', subsurface_weight: '{weight}.0', subsurface_color: 'vec3f(1.0)', subsurface_radius: '0.5'}}}}
- {{id: 2, pos: [0,0], kind: sample-screen-gi}}
- {{id: 3, pos: [0,0], kind: uv}}
- {{id: 4, pos: [0,0], kind: split-vec2}}
- {{id: 5, pos: [0,0], kind: step, defaults: {{edge: '0.5'}}}}
- {{id: 6, pos: [0,0], kind: multiply}}
edges:
- {{from_node: 3, from_port: 0, to_node: 4, to_port: 0}}
- {{from_node: 4, from_port: 0, to_node: 5, to_port: 1}}
- {{from_node: 5, from_port: 0, to_node: 6, to_port: 0}}
- {{from_node: 2, from_port: 0, to_node: 6, to_port: 1}}
- {{from_node: 6, from_port: 0, to_node: 1, to_port: 12}}
"#
        );
        authored(&mut s, 450 + weight, &src);
        images.push(draw(&mut h, &mut s, true, "gi applied"));
    }
    let dark = &images[0];
    let lit = &images[1];
    let mut dark_brightened = 0;
    let mut bright_dimmed = 0;
    let mut energy = [0.; 2];
    for y in H / 2 - 9..H / 2 + 9 {
        for x in W / 2 - 9..W / 2 + 9 {
            let i = y * W + x;
            let (a, b) = (dark[i][0], lit[i][0]);
            dark_brightened += usize::from(a < 0.004 && b > a + 0.02);
            bright_dimmed += usize::from(a > 0.1 && a > b + 0.02);
            energy[0] += a;
            energy[1] += b;
            assert!(
                lit[i][1] < 0.008 && lit[i][2] < 0.008,
                "color leak in GI-only SSS"
            );
        }
    }
    println!("late SSS dark-side gains={dark_brightened} bright-side losses={bright_dimmed} integrated interior red={energy:?}");
    assert!(
        dark_brightened > 12 && bright_dimmed > 12,
        "late GI must scatter across the interior edge in both directions"
    );
    assert!(
        (energy[0] - energy[1]).abs() < 0.1 * energy[0],
        "late SSS created or lost a substantial amount of interior light"
    );
}

#[path = "forward_late_decal.rs"]
mod late_decal;

#[path = "forward_p1_parity.rs"]
mod p1_parity;

#[path = "planar_cluster_gpu.rs"]
mod planar_cluster_gpu;
