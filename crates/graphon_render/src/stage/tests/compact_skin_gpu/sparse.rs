//! Exhaustive source JOINTS, mixed influences, descriptor tails and failure cases.
use super::*;
use wgpu::util::{BufferInitDescriptor, DeviceExt};

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn compact_skin_sparse_gpu_joint_readback() {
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
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor::default())).unwrap();
    let mut packed = vec![Mat4::from_translation(Vec3::splat(900.))];
    let mut probes: Vec<[u32; 8]> = vec![];
    let mut expected = vec![];
    let mut add = |base: f32, joints: [u32; 4], current: f32, previous: f32| {
        probes.push([
            base.to_bits(),
            0,
            0,
            0,
            joints[0],
            joints[1],
            joints[2],
            joints[3],
        ]);
        expected.push([current, previous]);
    };
    add(0., [0; 4], 900., 42.);
    for (n, removed) in [
        (69, vec![67usize]),
        (256, vec![255]),
        (
            256,
            vec![
                3, 11, 23, 41, 57, 79, 99, 113, 139, 145, 151, 167, 197, 213, 229, 255,
            ],
        ),
    ] {
        let sk = Arc::new(Skeleton {
            name: "sparse leaves".into(),
            parents: (0..n)
                .map(|j| {
                    if j == 0 {
                        -1
                    } else if j % 2 == 1 {
                        (j - 1) as i32
                    } else {
                        0
                    }
                })
                .collect(),
            names: (0..n).map(|j| format!("b{j}")).collect(),
            rest_local: vec![LocalTransform::default(); n],
            inverse_binds: vec![Mat4::IDENTITY; n],
        });
        let mut animator = LayeredAnimator::new(sk.rest_local.clone());
        animator.set_skeleton_lod(
            removed
                .iter()
                .map(|j| (format!("b{j}"), BranchLod::Lod1))
                .collect(),
        );
        let mut pose = animator.visual_pose_lod_shared(&[], &[], &sk, Half, 0);
        for (j, m) in pose.local.iter_mut().enumerate() {
            m.t = Vec3::new(j as f32 + 1., 0., 0.);
        }
        let start = packed.len();
        let tag = pose.append_gpu_skin_matrices(&sk, &mut packed);
        assert_eq!(tag >> 31, 1);
        assert_eq!(packed[start].x_axis.y, -((n - removed.len()) as f32));
        let base = crate::anim::skin_gpu_base(tag);
        let mut dense = vec![];
        pose.append_skin_matrices(&sk, &mut dense);
        for j in 0..n {
            let joints = [j, (j + 1) % n, (j + 3) % n, (j + 17) % n];
            let tx = joints
                .iter()
                .zip([0.5, 0.25, 0.125, 0.125])
                .map(|(&id, w)| dense[id].w_axis.x * w)
                .sum();
            add(base, joints.map(|id| id as u32), tx, 0.);
        }
        add(base, [n as u32, 0, 0, 0], 0., 0.);
        let invalid_start = packed.len();
        let mut corrupted = packed[start..].to_vec();
        corrupted[0].x_axis.w = 4096.; // First removed bone would index a neighbour.
        packed.append(&mut corrupted);
        add(
            -((invalid_start + 1) as f32),
            [removed[0] as u32; 4],
            0.,
            0.,
        );
    }
    add(f32::MAX, [0; 4], 0., 0.);
    let wgsl = format!(
        "{}\n{}\n{}",
        include_str!("../../../../../../shaders/skin_palette.wgsl"),
        include_str!("../../../../../../shaders/skin_palette_history.wgsl"),
        r#"
@group(0) @binding(0) var<storage,read> skin_mats:array<mat4x4f>;
@group(0) @binding(1) var<storage,read> prev_skin_mats:array<mat4x4f>;
struct Probe { header:vec4u, joints:vec4u };
@group(0) @binding(2) var<storage,read> probes:array<Probe>;
@group(0) @binding(3) var<storage,read_write> output:array<vec2f>;
@compute @workgroup_size(64) fn run(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= arrayLength(&probes) {return;}
    let p=probes[id.x];let w=vec4f(.5,.25,.125,.125);
    let slots=skin_joint_slots(bitcast<f32>(p.header.x),p.joints,w);
    output[id.x]=vec2f(skin_matrix(slots,w)[3].x,prev_skin_matrix(slots,w)[3].x);
}"#
    );
    let sm = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(wgsl.into()),
    });
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &sm,
        entry_point: Some("run"),
        compilation_options: Default::default(),
        cache: None,
    });
    let input = |bytes: &[u8]| {
        d.create_buffer_init(&BufferInitDescriptor {
            label: None,
            usage: BufferUsages::STORAGE,
            contents: bytes,
        })
    };
    let raw = |mat: &[Mat4]| {
        mat.iter()
            .flat_map(|m| m.to_cols_array().into_iter().flat_map(f32::to_le_bytes))
            .collect::<Vec<_>>()
    };
    let current = input(&raw(&packed));
    let previous = input(&raw(&[Mat4::from_translation(Vec3::splat(42.))]));
    let params = input(
        &probes
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    let size = (probes.len() * 8) as u64;
    let buffer = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let result = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let entries = [&current, &previous, &params, &output]
        .into_iter()
        .enumerate()
        .map(|(i, b)| BindGroupEntry {
            binding: i as u32,
            resource: b.as_entire_binding(),
        })
        .collect::<Vec<_>>();
    let bg = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut e = d.create_command_encoder(&Default::default());
    {
        let mut p = e.begin_compute_pass(&Default::default());
        p.set_pipeline(&pipe);
        p.set_bind_group(0, &bg, &[]);
        p.dispatch_workgroups((probes.len() as u32).div_ceil(64), 1, 1);
    }
    e.copy_buffer_to_buffer(&output, 0, &result, 0, Some(size));
    q.submit([e.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    result
        .slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let b = result.slice(..).get_mapped_range().unwrap();
    for (i, (bytes, want)) in b.chunks_exact(8).zip(expected).enumerate() {
        let got: [f32; 2] = std::array::from_fn(|k| {
            f32::from_le_bytes(bytes[k * 4..k * 4 + 4].try_into().unwrap())
        });
        assert_eq!(got, want, "probe {i}: {:?}", probes[i]);
    }
    println!(
        "{} GPU probes passed, 69->68, 256->255 and 256->240 across every logical joint; invalid target/joint/base and short history fail closed",
        probes.len()
    );
}
