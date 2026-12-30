//! Differential hardware contract for Forward Fill reuse. Each arm has an independent
//! renderer/history but sees the same mesh, scene revisions, poses and camera.
use super::*;
use crate::{
    anim::{LocalTransform, Skeleton},
    mesh::{MorphTargets, SkinAsset},
    shader_graph::SgCull,
    tess::TessSettings,
    textures::TextureLibrary,
};
use std::sync::Arc;

const WIND: &str = include_str!("../../../../../assets/shader_graphs/grass_wind.gsg");

#[derive(Clone, Copy, PartialEq, Debug)]
enum Case {
    Stock,
    Metallic,
    MirroredBack,
    AlphaClip,
    AlphaHash,
    NativeSurface,
    FreeSurface,
    Sss,
    Decal,
    Wind,
    Tess,
    SkinMorph,
    Custom,
    Unlit,
    CustomHdr,
    CustomAlphaSolid,
    CustomAlphaClip,
    CustomAlphaHash,
    CustomWind,
    CustomSkinMorph,
    CoplanarCustomAndDeferred,
}
const CASES: [Case; 21] = [
    Case::Stock,
    Case::Metallic,
    Case::MirroredBack,
    Case::AlphaClip,
    Case::AlphaHash,
    Case::NativeSurface,
    Case::FreeSurface,
    Case::Sss,
    Case::Decal,
    Case::Wind,
    Case::Tess,
    Case::SkinMorph,
    Case::Custom,
    Case::Unlit,
    Case::CustomHdr,
    Case::CustomAlphaSolid,
    Case::CustomAlphaClip,
    Case::CustomAlphaHash,
    Case::CustomWind,
    Case::CustomSkinMorph,
    Case::CoplanarCustomAndDeferred,
];

fn rigged_mesh() -> MeshLibrary {
    let mut lib = MeshLibrary::procedural();
    let cpu = crate::mesh::cube();
    let n = cpu.vertices.len();
    let skin = SkinAsset {
        joints: vec![[0, 0, 0, 0]; n],
        weights: vec![[1., 0., 0., 0.]; n],
        skeleton: Arc::new(Skeleton {
            name: "Forward deformation".into(),
            names: vec!["root".into()],
            parents: vec![-1],
            rest_local: vec![LocalTransform::default()],
            inverse_binds: vec![Mat4::IDENTITY],
        }),
        clips: Default::default(),
        modifiers: vec![],
        blend_spaces: vec![],
        sections: vec![],
        clip_tags: vec![],
    };
    let morph = MorphTargets {
        names: vec!["lift".into()],
        deltas: vec![(0..n as u32).map(|i| (i, [0., 0.12, 0.07])).collect()],
        ..Default::default()
    };
    assert!(lib.replace_full(
        MeshId::CUBE,
        cpu,
        Some(skin),
        Some(Arc::new(morph)),
        None,
        vec![],
        vec![],
        vec![]
    ));
    lib
}
fn fixture(case: Case) -> RenderSnapshot {
    let mut s = scene();
    s.has_forward = true;
    s.has_opaque = false;
    s.instances[0].material.forward = true;
    s.instances[0].material.albedo = Vec3::new(0.31, 0.57, 0.14);
    s.instances[0].material.roughness = 0.61;
    s.instances[0].prev_model = s.instances[0].model;
    match case {
        Case::Stock => {}
        Case::Metallic => {
            s.instances[0].mesh = MeshId::SPHERE;
            s.instances[0].model = place(0., -3., Vec3::splat(1.7));
            s.instances[0].material.metalness = 1.;
            s.instances[0].material.roughness = 0.16;
            s.sun.as_mut().unwrap().dir_to_light = Vec3::new(0.23, 0.07, 1.).normalize();
        }
        Case::MirroredBack => {
            s.instances[0].model = place(0., -3., Vec3::new(-1.7, 1.7, 0.12));
            s.instances[0].material.cull = SgCull::Back;
        }
        Case::AlphaClip | Case::AlphaHash => {
            let mut t = TextureLibrary::with_white_layer();
            let rgba: Vec<u8> = (0..256)
                .flat_map(|i| {
                    [
                        180,
                        220,
                        140,
                        if (i / 4 + (i / 16) / 4) % 2 == 0 {
                            0
                        } else {
                            215
                        },
                    ]
                })
                .collect();
            s.instances[0].material.texture = t.push("coverage".into(), &rgba, 16, 16);
            s.instances[0].material.alpha_cutoff = 0.5;
            s.instances[0].material.alpha_hashed = case == Case::AlphaHash;
            s.textures = Arc::new(t);
        }
        Case::CustomAlphaSolid | Case::CustomAlphaClip | Case::CustomAlphaHash => {
            let src = r#"
version: 3
kind: surface
name: Custom alpha gradient
nodes:
- { id: 1, pos: [0,0], kind: surface-output, defaults: {custom_lighting: '2.0', emissive: 'vec3f(0.125,0.25,0.375)', custom_diffuse: 'vec3f(0.25,0.125,0.25)'} }
- { id: 2, pos: [0,0], kind: uv }
- { id: 3, pos: [0,0], kind: split-vec2 }
edges:
- {from_node: 2, from_port: 0, to_node: 3, to_port: 0}
- {from_node: 3, from_port: 0, to_node: 1, to_port: 6}
"#;
            authored(&mut s, 8203 + case as u64, src);
            // A single face avoids the opposite side of the cube filling holes.
            // Solid/cutoff/hash render precisely the same quad and graph.
            s.instances[0].mesh = MeshId::PLANE;
            s.instances[0].model = Mat4::from_scale_rotation_translation(
                Vec3::splat(1.7),
                Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
                Vec3::new(0., 0., -3.),
            );
            s.instances[0].material.alpha_cutoff = if case == Case::CustomAlphaSolid {
                0.
            } else {
                0.5
            };
            s.instances[0].material.alpha_hashed = case == Case::CustomAlphaHash;
        }
        Case::CustomWind => {
            let graph=WIND.replace("kind: surface-output", "kind: surface-output\n  defaults: {custom_lighting: '2.0', emissive: 'vec3f(0.125,0.25,0.375)', custom_diffuse: 'vec3f(0.25,0.125,0.25)'}");
            authored(&mut s, 8200, &graph);
        }
        Case::FreeSurface => {
            use crate::shader_graph::{SgFnPin, SgKind, SgNode, SgNodeKind, ShaderGraph};
            let pin = |name: &str, ty: &str, default: &str| SgFnPin {
                name: name.into(),
                ty: ty.into(),
                default: default.into(),
            };
            let mut g = ShaderGraph::code_shell(SgKind::Free);
            g.name = "Free Surface parity".into();
            g.nodes = vec![SgNode::new(
                1,
                [0., 0.],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(0.75,0.08,0.08)"),
                        pin("sg_rough", "f32", "0.6"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0,0.0,1.0)"),
                    ],
                },
            )];
            authored(&mut s, 8201, &g.to_gsg_string().unwrap());
        }
        Case::Sss => authored(&mut s, 8202, &edge_graph(1)),
        Case::Decal => {
            let projector = Mat4::from_scale_rotation_translation(
                Vec3::splat(1.0),
                Quat::from_rotation_x(0.85),
                Vec3::new(0., 0., -2.94),
            );
            s.decals = vec![DecalSnapshot {
                id: 25,
                shader: 0,
                sg_identity_hash: 0,
                sg_params_key: 0,
                model: projector,
                inv_model: projector.inverse(),
                color: Vec3::new(0.02, 0.75, 0.14),
                alpha: 0.6,
                roughness: 0.93,
                metal: 0.85,
                albedo_layer: 0,
                normal_layer: 0,
                mr_layer: 0,
                blend: decal_blend::ALBEDO
                    | decal_blend::NORMAL
                    | decal_blend::ROUGH
                    | decal_blend::METAL,
            }];
        }
        Case::NativeSurface => authored(&mut s, 8101, &edge_graph(0)),
        Case::Wind => authored(&mut s, 8102, WIND),
        Case::Tess => {
            s.instances[0].material.tess = Some(TessSettings {
                factor: 3,
                height_scale: 0.18,
                ..Default::default()
            });
        }
        Case::SkinMorph => {
            s.meshes = Arc::new(rigged_mesh());
            s.skin_palette = vec![Mat4::IDENTITY];
            s.instances[0].morph_weights = vec![0.];
        }
        Case::Custom
        | Case::Unlit
        | Case::CustomHdr
        | Case::CustomSkinMorph
        | Case::CoplanarCustomAndDeferred => {
            let mode = if case == Case::Custom { 1 } else { 2 };
            let source=format!("version: 3\nkind: surface\nname: Custom mode\nnodes:\n- {{id: 1, pos: [0,0], kind: surface-output, defaults: {{custom_lighting: '{mode}.0', emissive: 'vec3f(0.125,0.25,0.375)', custom_diffuse: 'vec3f(0.25,0.125,0.25)'}}}}\nedges: []\n");
            let source = if case == Case::CustomHdr {
                source
                    .replace("0.25,0.125,0.25", "2.5,4.0,0.04")
                    .replace("0.125,0.25,0.375", "1.5,3.0,12.5")
            } else {
                source
            };
            authored(&mut s, 8110 + case as u64, &source);
            if case == Case::CustomSkinMorph {
                s.meshes = Arc::new(rigged_mesh());
                s.skin_palette = vec![Mat4::IDENTITY];
                s.instances[0].morph_weights = vec![0.];
            } else if case == Case::CoplanarCustomAndDeferred {
                let mut other = s.instances[0].clone();
                other.material.forward = false;
                other.material.shader = 8199;
                other.object_id += 1;
                s.has_opaque = true;
                s.surface_graphs.push(graph(8199, &edge_graph(0)));
                s.instances = vec![s.instances[0].clone(), other].into();
            }
        }
    }
    s.instances[0].prev_model = s.instances[0].model;
    s
}
const RAW: [&str; 6] = [
    "depth",
    "gbuffer0",
    "gbuffer1",
    "gbuffer2",
    "velocity",
    "light buffer",
];
struct Frame {
    raw: [Vec<u8>; 6],
    hdr: Image,
    coverage: usize,
}
fn capture(h: &mut Harness, s: &RenderSnapshot) -> Frame {
    let cmds = h.record(s);
    h.q.submit(cmds);
    let read = |key| {
        let (t, f, sz) = h.r.readback_source(key).unwrap();
        gpu_read(&h.d, &h.q, &t, f, sz)
    };
    let raw = RAW.map(read);
    let coverage = raw[0]
        .chunks_exact(4)
        .filter(|p| f32::from_le_bytes((*p).try_into().unwrap()) < 0.99999)
        .count();
    Frame {
        raw,
        hdr: read_target(h, "light buffer"),
        coverage,
    }
}
// The accepted path writes the same FP16 HDR directly, so the complete raw
// attachment must agree bit-for-bit. Report numeric differences too.
fn compare(case: Case, a: &Frame, b: &Frame) {
    for ((x, y), key) in a.raw.iter().zip(&b.raw).zip(RAW) {
        assert_eq!(x.len(), y.len());
        assert_eq!(
            x.iter().zip(y).filter(|(l, r)| l != r).count(),
            0,
            "{case:?} {key}"
        );
    }
    let mut peak: f32 = 0.;
    let mut worst: f32 = 0.;
    let mut abs_max: f32 = 0.;
    let mut errs = Vec::new();
    for (&x, &y) in a.hdr.iter().zip(&b.hdr) {
        for c in 0..3 {
            let d = (x[c] - y[c]).abs();
            peak = peak.max(x[c]);
            abs_max = abs_max.max(d);
            worst = worst.max(d / (0.006 + 0.02 * x[c].abs()));
            errs.push(d);
        }
    }
    errs.sort_unstable_by(f32::total_cmp);
    println!("Forward P1 {case:?}: covered={}, raw identical, HDR max={abs_max:.6}, p99={:.6}, reference peak={peak:.5}, worst/bound={worst:.3}",a.coverage,errs[errs.len()*99/100]);
    assert!(a.coverage > 100 && peak > 0.08, "empty/black {case:?}");
    assert!(
        worst <= 1.,
        "{case:?} HDR exceeded the predeclared absolute + relative budget ({worst:.3}x)"
    );
}
#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p1_material_deformation_matrix_gpu() {
    let mut a = harness();
    let mut b = harness();
    a.r.resources.forward_fill_reuse_enabled = false;
    b.r.resources.forward_fill_reuse_enabled = true;
    let mut solid = 0;
    let mut custom_solid = 0;
    for (i, case) in CASES.into_iter().enumerate() {
        let mut s = fixture(case);
        s.scene_serial = 1100 + i as u64 * 10;
        s.scene_version = s.scene_serial;
        s.scene_asset_shader_revision = s.scene_serial;
        s.scene_asset_material_revision = s.scene_serial;
        s.reset_history = true;
        let first = capture(&mut a, &s);
        let first_b = capture(&mut b, &s);
        compare(case, &first, &first_b);
        assert!(
            !a.r.resources.frame_forward_fill_reuse,
            "reference unexpectedly reused Fill"
        );
        let reused = b.r.resources.frame_forward_fill_reuse;
        println!("Forward P1 {case:?}: fill_reused={reused}");
        if matches!(
            case,
            Case::Unlit | Case::Custom | Case::CustomAlphaSolid | Case::CustomAlphaClip
        ) {
            assert!(reused, "positive fixture did not remove the second draw");
        }
        if matches!(
            case,
            Case::Stock
                | Case::Metallic
                | Case::CoplanarCustomAndDeferred
                | Case::FreeSurface
                | Case::Sss
                | Case::Decal
        ) {
            assert!(
                !reused,
                "uncertified fixture crossed the fast path: {case:?}"
            );
        }
        if case == Case::CustomHdr {
            let c = center(&first.hdr);
            assert!(
                c[0] > 3.9 && c[1] > 6.9 && c[2] > 12.,
                "baseline HDR control failed: {c:?}"
            );
        }
        s.reset_history = false;
        s.time_s = 0.43;
        s.scene_version += 1;
        if matches!(case, Case::SkinMorph | Case::CustomSkinMorph) {
            s.skin_palette[0] = Mat4::from_translation(Vec3::new(0.2, 0., 0.));
            s.instances[0].morph_weights[0] = 0.85;
        }
        let last = capture(&mut a, &s);
        let last_b = capture(&mut b, &s);
        compare(case, &last, &last_b);
        match case {
            Case::Stock => solid = last.coverage,
            Case::AlphaClip | Case::AlphaHash => {
                assert!(last.coverage + 40 < solid, "alpha test drew solid cube")
            }
            Case::CustomAlphaSolid => custom_solid = last.coverage,
            Case::CustomAlphaClip | Case::CustomAlphaHash => {
                assert!(custom_solid > 1000);
                assert!(
                    last.coverage * 4 > custom_solid && last.coverage * 4 < custom_solid * 3,
                    "expected actual holes on alpha gradient quad, coverage {} out of {}",
                    last.coverage,
                    custom_solid
                );
            }
            Case::Wind | Case::SkinMorph | Case::CustomWind | Case::CustomSkinMorph => {
                assert_ne!(first.raw[0], last.raw[0], "{case:?} did not deform")
            }
            Case::Tess => assert!(
                a.r.resources.tess_state(MeshId::CUBE).is_some(),
                "tessellation absent"
            ),
            Case::Custom | Case::Unlit => assert!(
                distance(center(&last.hdr), [0.375, 0.375, 0.625]) < 0.008,
                "silent stock fallback"
            ),
            _ => {}
        }
    }
}

#[path = "forward_p1_transparency.rs"]
mod transparency;
