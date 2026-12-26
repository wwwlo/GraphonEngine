//! Dense visual-pose oracle vs actual reduced upload. No fixture asset or screenshot is required.
use super::{
    pt_scene_tests::snap_with,
    transparency_debug::{gpu_read, graph},
};
use crate::{
    Renderer,
    anim::{AnimationLod, BranchLod, LayeredAnimator, LocalTransform, Skeleton},
    mesh::{MeshId, MeshLibrary, MorphTargets, SkinAsset},
    snapshot::{DirectionalSnapshot, RenderSnapshot},
};
use glam::{Mat4, Quat, Vec3};
use std::sync::Arc;
use wgpu::*;

mod sparse;

const SIZE: (u32, u32) = (144, 80);
const JOINTS: usize = 33;
const SG: &str = r#"
version: 2
kind: surface
name: compact skin conformance
nodes:
- { id: 1, pos: [0,0], kind: object-albedo }
- { id: 2, pos: [160,0], kind: surface-output }
edges:
- { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }
"#;

fn fixture() -> (RenderSnapshot, Arc<Skeleton>, LayeredAnimator) {
    let skeleton = Arc::new(Skeleton {
        name: "LOD probe".into(),
        names: (0..JOINTS).map(|j| format!("j{j}")).collect(),
        parents: (0..JOINTS as i32).map(|j| j - 1).collect(),
        rest_local: vec![LocalTransform::default(); JOINTS],
        inverse_binds: vec![Mat4::IDENTITY; JOINTS],
    });
    let mut animator = LayeredAnimator::new(skeleton.rest_local.clone());
    animator.set_skeleton_lod(
        [
            ("j18".into(), BranchLod::Lod1),
            ("j5".into(), BranchLod::Lod2),
        ]
        .into(),
    );
    let mut meshes = MeshLibrary::procedural();
    let cpu = crate::mesh::cube();
    let n = cpu.vertices.len();
    let skin = SkinAsset {
        joints: (0..n).map(|i| [1, (i % 7 + 4) as u32, 17, 32]).collect(),
        weights: vec![[0.125, 0.25, 0.25, 0.375]; n],
        skeleton: skeleton.clone(),
        clips: Default::default(),
        modifiers: vec![],
        blend_spaces: vec![],
        sections: vec![],
        clip_tags: vec![],
    };
    let morph = MorphTargets {
        names: vec!["offset".into()],
        deltas: vec![(0..n as u32).map(|i| (i, [0.0, 0.08, -0.05])).collect()],
        ..Default::default()
    };
    assert!(meshes.replace_full(
        MeshId::CUBE,
        cpu,
        Some(skin),
        Some(Arc::new(morph)),
        None,
        vec![],
        vec![],
        vec![]
    ));
    let mut s = snap_with(Arc::new(meshes), MeshId::CUBE, Mat4::IDENTITY);
    let proj = glam::camera::rh::proj::directx::perspective(
        65f32.to_radians(),
        SIZE.0 as f32 / SIZE.1 as f32,
        0.1,
        100.,
    );
    s.camera.proj = proj;
    s.camera.view_proj = proj;
    s.camera.inv_view_proj = proj.inverse();
    s.ssao.enabled = false;
    s.ssr_enabled = false;
    s.taa_enabled = false;
    s.shadow_taa_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.glass_enabled = false;
    s.has_forward = true;
    s.shadows.cascade_size = 128;
    s.shadows.cascades = 1;
    s.shadows.max_distance = 12.;
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::new(0.35, 0.7, 1.).normalize(),
        color: Vec3::ONE,
        intensity: 2.,
        sun_size: 0.,
    });
    s.surface_graphs = vec![graph(133, SG)];
    let base = s.instances[0].clone();
    s.instances = (0..3)
        .map(|i| {
            let mut actor = base.clone();
            actor.object_id = 95 + i;
            actor.model = Mat4::from_translation(Vec3::new((i as f32 - 1.) * 1.7, 0., -4.));
            actor.prev_model = actor.model;
            actor.morph_weights = vec![0.4];
            if i == 1 {
                actor.material.shader = 133;
            }
            if i == 2 {
                actor.material.forward = true;
            }
            actor
        })
        .collect::<Vec<_>>()
        .into();
    (s, skeleton, animator)
}

use AnimationLod::{Full, Half, Quarter};
const SEQUENCE: [[AnimationLod; 3]; 6] = [
    [Full, Half, Quarter],
    [Full, Half, Quarter],
    [Quarter, Full, Half],
    [Quarter, Full, Half],
    [Half, Quarter, Full],
    [Half, Quarter, Full],
];
struct Capture {
    depth: Vec<u8>,
    normals: Vec<u8>,
    albedo: Vec<u8>,
    velocity: Vec<u8>,
    shadow: Vec<u8>,
}
fn timeline(d: &Device, q: &Queue, compact: bool) -> Vec<Capture> {
    let (mut s, rig, anim) = fixture();
    let mut r = Renderer::new(d, TextureFormat::Rgba8UnormSrgb, SIZE, 1.);
    let target = d.create_texture(&TextureDescriptor {
        label: Some("skeleton LOD test"),
        size: Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    SEQUENCE
        .iter()
        .enumerate()
        .map(|(f, lods)| {
            s.skin_palette.clear();
            for (i, &lod) in lods.iter().enumerate() {
                let mut pose =
                    anim.visual_pose_lod_shared(&[], &[], &rig, lod, s.instances[i].object_id);
                pose.local[1].t.x = f as f32 * 0.045;
                pose.local[4].r = Quat::from_rotation_y(0.13 + i as f32 * 0.07);
                pose.local[8].r = Quat::from_rotation_z(0.32);
                pose.local[19].t.y = 0.15;
                let base = if compact {
                    pose.append_gpu_skin_matrices(&rig, &mut s.skin_palette)
                } else {
                    let b = s.skin_palette.len() as u32;
                    pose.append_skin_matrices(&rig, &mut s.skin_palette);
                    b
                };
                assert_eq!(base >> 31, u32::from(compact && lod != Full));
                s.instances[i].skin_base = base;
            }
            let count = s.skin_palette.len();
            assert_eq!(count, if compact { 33 + 3 + 18 + 3 + 5 } else { 99 });
            s.reset_history = f == 0;
            s.time_s = f as f32 / 60.;
            q.submit([r.render(d, q, &s, &view, SIZE, false)]);
            let read = |name| {
                let (t, fmt, sz) = r.readback_source(name).unwrap();
                gpu_read(d, q, &t, fmt, sz)
            };
            // Reject a vacuous parity pass if an entire shader variant silently stops drawing.
            assert!(
                !r.resources.graph_draws().is_empty(),
                "missing Shader Graph geometry"
            );
            let mask = read("material mask");
            for i in 0..3 {
                let key = crate::stage::frame_data::object_id_hash(95 + i);
                let visible = mask
                    .chunks_exact(4)
                    .filter(|p| {
                        let bits = u32::from_le_bytes((*p).try_into().unwrap());
                        (bits >> 1) & 0x00ff_ffff == key && (bits >> 31 != 0) == (i == 2)
                    })
                    .count();
                assert!(
                    visible > 40,
                    "frame {f}: missing actor {i}, only {visible} matching pixels"
                );
            }
            let atlas = r.resources.shadow_atlas_texture();
            Capture {
                depth: read("depth"),
                normals: read("gbuffer1"),
                albedo: read("gbuffer0"),
                velocity: read("velocity"),
                shadow: gpu_read(d, q, atlas, atlas.format(), (atlas.width(), atlas.height())),
            }
        })
        .collect()
}

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn compact_skin_gpu_matches_dense_raster_normals_shadow_and_motion() {
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_features: Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let dense = timeline(&d, &q, false);
    let compact = timeline(&d, &q, true);
    for (f, (a, b)) in dense.iter().zip(&compact).enumerate() {
        let equal = |label: &str, x: &[u8], y: &[u8]| {
            assert_eq!(
                x.iter().zip(y).filter(|(l, r)| l != r).count(),
                0,
                "frame {f}: {label}"
            )
        };
        equal("depth", &a.depth, &b.depth);
        equal("normals", &a.normals, &b.normals);
        equal("albedo", &a.albedo, &b.albedo);
        equal("shadow atlas", &a.shadow, &b.shadow);
        if f == 0 || f % 2 == 1 {
            equal("velocity", &a.velocity, &b.velocity);
        }
        let covered = |map: &[u8]| {
            map.chunks_exact(4)
                .filter(|p| f32::from_le_bytes((*p).try_into().unwrap()) < 0.99999)
                .count()
        };
        let geometry = covered(&b.depth);
        let shadow = covered(&b.shadow);
        assert!(
            geometry > 90 && shadow > 10,
            "empty raster or CSM: {geometry}/{shadow}"
        );
        let moving = b
            .velocity
            .chunks_exact(4)
            .filter(|p| u16::from_le_bytes([p[0], p[1]]) & 0x7fff > 0x1400)
            .count();
        if f % 2 == 1 {
            assert!(moving > 70, "missing deformation velocity: {moving}");
        }
        if f == 2 || f == 4 {
            assert_eq!(moving, 0, "changed layout must not reuse stale deformation");
        }
        println!(
            "frame {f}: palette matrices+header 99 -> 62; geometry {geometry}, shadow {shadow}, moving {moving}"
        );
    }
    println!(
        "hardware {:?}; six frames, three actors, dense and compact",
        a.get_info().name
    );
}
