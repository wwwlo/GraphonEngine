use super::*;
use wgpu::{util::DeviceExt, *};

/// Dispatch the shipping entry points, not a copy of the cone predicate. Check
/// both indirect argument records and list contents, including fail-open paths.
#[test]
#[ignore = "hardware Vulkan GPU readback"]
fn draw_cone_compact_graph_gpu() {
    use crate::mesh::plane;
    use glam::{Mat4, Vec3};
    const N: usize = 6;
    const PH: usize = 8;
    const EARLY: usize = 80;
    const LATE: usize = 88;
    const SRC: usize = 100;
    const DEST: usize = 110;
    const LDEST: usize = 120;
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("actual two-phase camera compaction"),
        source: ShaderSource::Wgsl(
            crate::resources::resolve_imports(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../shaders/cull.wgsl"
            )))
            .into(),
        ),
    });
    let buffer = |words: &[u32], usage| {
        device.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(words),
            usage,
        })
    };
    let mut objects = vec![0.0f32; crate::resources::INSTANCE_RECORD_SIZE as usize / 4 * N];
    for (i, obj) in objects
        .chunks_exact_mut(crate::resources::INSTANCE_RECORD_SIZE as usize / 4)
        .enumerate()
    {
        let scale = match i {
            3 => Vec3::new(-1., 1., 1.),
            4 => Vec3::new(1., 2., 1.),
            _ => Vec3::ONE,
        };
        let model = Mat4::from_translation(Vec3::Y * if i == 1 { -2. } else { 2. })
            * Mat4::from_scale(scale);
        obj[..16].copy_from_slice(&model.to_cols_array());
        obj[16..32].copy_from_slice(&model.inverse().transpose().to_cols_array());
    }
    let obj = buffer(bytemuck::cast_slice(&objects), BufferUsages::STORAGE);
    let mut counters = vec![0; 5 * N];
    counters[5 * 5 + 4] = 1; // Slot requires LOD0. Instance 5 must not survive.
    let ctr = buffer(&counters, BufferUsages::STORAGE);
    let proof = build(&plane(), 0, 6).unwrap();
    for final_pass in [false, true] {
        let pipe = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some(if final_pass {
                "cs_graph_final"
            } else {
                "cs_graph_early"
            }),
            compilation_options: Default::default(),
            cache: None,
        });
        for (meta, ortho) in [(proof, false), ([0; 2], false), (proof, true)] {
            let mut initial = vec![0u32; 132];
            initial[..4].copy_from_slice(&[1, N as u32, N as u32, PH as u32]);
            initial[PH + 10..PH + 13].copy_from_slice(&[EARLY as u32, LATE as u32, 1]);
            initial[PH + 16 + 2 * N..PH + 16 + 3 * N].copy_from_slice(&[1, 1, 4, 4, 4, 1]);
            initial[EARLY..EARLY + 8].copy_from_slice(&[
                6,
                0,
                123,
                0,
                0,
                SRC as u32,
                N as u32,
                DEST as u32,
            ]);
            initial[LATE..LATE + 8].copy_from_slice(&[
                6,
                0,
                123,
                0,
                0,
                meta[0],
                meta[1],
                LDEST as u32,
            ]);
            initial[SRC..SRC + N].copy_from_slice(&[0, 1, 2, 3, 4, 5]);
            let state = buffer(&initial, BufferUsages::STORAGE | BufferUsages::COPY_SRC);
            let mut frame = vec![0f32; 4096];
            let (vp, inv_view) = if ortho {
                let v = Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2);
                (
                    Mat4::orthographic_rh(-1., 1., -1., 1., 0.1, 100.) * v.inverse(),
                    v,
                )
            } else {
                (Mat4::perspective_rh(1.0, 1.0, 0.1, 100.), Mat4::IDENTITY)
            };
            frame[..16].copy_from_slice(&vp.to_cols_array());
            frame[48..64].copy_from_slice(&inv_view.to_cols_array());
            let frame = buffer(bytemuck::cast_slice(&frame), BufferUsages::UNIFORM);
            let bind = |slot: u32, pairs: &[(u32, &Buffer)]| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: None,
                    layout: &pipe.get_bind_group_layout(slot),
                    entries: &pairs
                        .iter()
                        .map(|(binding, buf)| BindGroupEntry {
                            binding: *binding,
                            resource: buf.as_entire_binding(),
                        })
                        .collect::<Vec<_>>(),
                })
            };
            let g0 = bind(0, &[(0, &frame)]);
            let g1 = bind(1, &[(0, &obj), (1, &state), (4, &ctr)]);
            let readback = device.create_buffer(&BufferDescriptor {
                label: None,
                size: state.size(),
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipe);
                pass.set_bind_group(0, &g0, &[]);
                pass.set_bind_group(1, &g1, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&state, 0, &readback, 0, state.size());
            queue.submit([encoder.finish()]);
            let slice = readback.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let out: &[u32] = bytemuck::cast_slice(&mapped);
            let mut expected = if ortho {
                vec![]
            } else if meta == NO_PROOF {
                vec![0, 1]
            } else {
                vec![1]
            };
            let expected_late: &[u32] = if !final_pass {
                &[]
            } else if meta == NO_PROOF {
                &[2, 3, 4]
            } else {
                &[3, 4]
            };
            expected.extend(expected_late);
            assert_eq!(out[EARLY + 1] as usize, expected.len());
            assert_eq!(&out[DEST..DEST + expected.len()], &expected);
            assert_eq!(out[LATE + 1] as usize, expected_late.len());
            assert_eq!(&out[LDEST..LDEST + expected_late.len()], expected_late);
            for offset in [0, 2, 3, 4, 5, 6, 7] {
                assert_eq!(out[EARLY + offset], initial[EARLY + offset]);
                assert_eq!(out[LATE + offset], initial[LATE + offset]);
            }
        }
    }
}
