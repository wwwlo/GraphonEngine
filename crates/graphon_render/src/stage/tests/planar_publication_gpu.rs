use super::Harness;
use wgpu::*;

/// Keep every layer/mip a different known color. An edge lookup that bleeds
/// into the unpublished padding, uses a full-layer LOD, or aliases a missing
/// receiver will fail even if another plane happens to show the same scene.
#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p1_npot_publication_mips_edges_and_resize_gpu() {
    let mut h = Harness::new();
    let slots = [Some((27, 19)), Some((13, 9)), None, Some((19, 11))];
    let res = &mut h.r.resources;
    assert!(res.ensure_planar_slots(&h.d, slots));
    assert!(!res.ensure_planar_slots(&h.d, slots));
    let array = res.planar_output_array.as_ref().unwrap();
    assert_eq!(
        (array.width(), array.height(), array.depth_or_array_layers()),
        (27, 19, 4)
    );
    let mut enc = h.d.create_command_encoder(&Default::default());
    let mut table = [[0u32; 24]; 4];
    for (slot, size) in slots.iter().copied().enumerate() {
        let Some((w, hgt)) = size else { continue };
        let target = res.planar_target(slot);
        assert_eq!(target.size, (w, hgt));
        table[slot][17] = 1f32.to_bits(); // enabled
        table[slot][20..23].copy_from_slice(&[w, hgt, target.mips.len() as u32]);
        for (mip, view) in target.mips.iter().enumerate() {
            drop(enc.begin_render_pass(&RenderPassDescriptor {
                label: Some("planar publication mip oracle"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color {
                            r: (slot + 1) as f64 / 4.,
                            g: (mip + 1) as f64 / 8.,
                            b: 1.,
                            a: 1.,
                        }),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            }));
        }
        res.publish_planar_slot(&mut enc, slot);
    }
    h.q.write_buffer(&res.planar_params_buffer, 0, bytemuck::cast_slice(&table));
    let decls = crate::shader_graph::SG_PLANAR_DECLS.replace("@group(1)", "@group(0)");
    let wgsl = format!(
        "struct Object {{ normal_mat: mat4x4f, }}\n{decls}\n{}",
        r#"
@group(0) @binding(0) var material_sampler: sampler;
@group(0) @binding(1) var<storage, read_write> samples: array<vec4f>;
@compute @workgroup_size(1) fn sample_plane(@builtin(global_invocation_id) n: vec3u) {
    var obj: Object; obj.normal_mat[3].w = f32(n.x);
    let uv = array<vec2f,4>(vec2f(0,0),vec2f(1,1),vec2f(0,1),vec2f(0.5,0.5))[n.y];
    samples[n.x*12u+n.y*3u+n.z] = sg_planar_sample(obj,uv,f32(n.z)*0.5);
}"#
    );
    let shader = h.d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(wgsl.into()),
    });
    let pipeline = h.d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("sample_plane"),
        compilation_options: Default::default(),
        cache: None,
    });
    const BYTES: u64 = 6 * 4 * 3 * 16;
    let buffer = |usage| {
        h.d.create_buffer(&BufferDescriptor {
            label: None,
            size: BYTES,
            usage,
            mapped_at_creation: false,
        })
    };
    let results = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let read = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let group = h.d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::Sampler(&res.material_sampler),
            },
            BindGroupEntry {
                binding: 1,
                resource: results.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: res.planar_params_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::TextureView(&res.planar_sample_view),
            },
        ],
    });
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(6, 4, 3);
    }
    enc.copy_buffer_to_buffer(&results, 0, &read, 0, BYTES);
    h.q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let map = read.slice(..).get_mapped_range().unwrap();
    for (i, p) in bytemuck::cast_slice::<u8, [f32; 4]>(&map)
        .iter()
        .enumerate()
    {
        let selector = i / 12;
        let expected = match selector {
            1 | 2 | 4 => {
                let mip = (i % 3) as f32 * 0.5 * (table[selector - 1][22] - 1) as f32;
                [selector as f32 / 4., (mip + 1.) / 8., 1., 1.]
            }
            _ => [0.; 4],
        };
        assert!(
            p.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.001),
            "witness {i}: got {p:?}, expected {expected:?}"
        );
    }
    drop(map);
    read.unmap();
    assert!(res.ensure_planar_slots(&h.d, [Some((19, 13)), None, None, None]));
    assert!(
        res.planar_output_array.is_none(),
        "legacy must alias its own target"
    );
    assert_eq!(res.planar_target(0).size, (19, 13));
    assert!(res.ensure_planar_slots(&h.d, [None, Some((23, 17)), None, None]));
    assert_eq!(res.planar_debug_slot, 1);
    assert_eq!(
        res.planar_output_array
            .as_ref()
            .unwrap()
            .depth_or_array_layers(),
        2
    );
}

/// Test the live resource transitions directly, independent of scheduler policy or
/// WDDM allocation heuristics. FrameResources must release all owned large handles.
#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p2_lazy_resources_gpu() {
    let mut h = Harness::new();
    let r = &mut h.r.resources;
    let cold = r.planar_memory_stats();
    assert_eq!(
        (
            cold.capture_bytes,
            cold.publication_bytes,
            cold.atlas_bytes,
            cold.dummy_bytes
        ),
        (20, 0, 4, 12)
    );
    assert!(cold.buffer_bytes < 4096);
    assert_eq!(r.planar_frame_buffer, r.frame_buffer);
    assert_eq!(r.planar_cluster_buffer, r.cluster_buffer);
    assert_eq!(r.planar_debug_texture().width(), 1);
    let initial_generation = r.planar_publication_generation;

    let requested = [None, Some((13, 9)), None, None];
    assert!(r.ensure_planar_slots(&h.d, requested));
    let active = r.planar_memory_stats();
    assert_eq!(
        (
            active.capture_bytes,
            active.publication_bytes,
            active.atlas_bytes
        ),
        (2608, 2368, 4)
    );
    assert_eq!(
        active.buffer_bytes - cold.buffer_bytes,
        crate::resources::CLUSTER_BUFFER_SIZE + crate::resources::FRAME_UNIFORM_SIZE
    );
    assert_ne!(r.planar_frame_buffer, r.frame_buffer);
    assert_ne!(r.planar_cluster_buffer, r.cluster_buffer);
    let publication = r.planar_output_array.clone().unwrap();
    let generation = r.planar_publication_generation;
    assert_ne!(initial_generation, generation);
    r.ensure_planar_shadow_residency(&h.d, true);
    assert_eq!(r.planar_memory_stats().atlas_bytes, 16 << 20);
    assert_eq!(r.planar_shadow_mesh_capacity, r.cull_capacity);
    assert_eq!(r.planar_publication_generation, generation);
    r.ensure_planar_shadow_residency(&h.d, false);
    assert_eq!(r.planar_memory_stats(), active);

    // In particular, debug validity changes must not allocate a new publication
    // texture or cast doubt on an already clean layer in the same slot layout.
    r.set_planar_debug_validity(&h.d, [false; 4]);
    assert_eq!(r.planar_debug_texture().width(), 1);
    assert!(!r.ensure_planar_slots(&h.d, requested));
    r.set_planar_debug_validity(&h.d, [false, true, false, false]);
    assert_eq!(r.planar_debug_texture().width(), 13);
    assert_eq!(r.planar_output_array.as_ref(), Some(&publication));
    assert_eq!(r.planar_publication_generation, generation);
    assert!(r.ensure_planar_slots(&h.d, [None, Some((19, 11)), None, None]));
    assert_ne!(r.planar_output_array.as_ref(), Some(&publication));
    assert_ne!(r.planar_publication_generation, generation);
    drop(publication);
    // 0.5 scale in a 2560x1440 viewport. Exercise four real textures/layers, not just a budget formula.
    assert!(r.ensure_planar_slots(&h.d, [Some((1280, 720)); 4]));
    r.ensure_planar_shadow_residency(&h.d, true);
    let hd = r.planar_memory_stats();
    assert_eq!(hd.capture_bytes, 4 * (9_830_096 + 1280 * 720 * 12));
    assert_eq!(hd.publication_bytes, 4 * 9_830_096);
    assert_eq!(hd.atlas_bytes, 16 << 20);
    println!("planar four half-size 1440p captures: {hd:?}");
    r.ensure_planar_shadow_residency(&h.d, false);
    assert!(r.ensure_planar_slots(&h.d, [None; 4]));
    assert_eq!(r.planar_memory_stats(), cold);
    assert_eq!(r.planar_frame_buffer, r.frame_buffer);
    assert_eq!(r.planar_cluster_buffer, r.cluster_buffer);
    assert!(r.planar_output_array.is_none());
    println!(
        "planar cold={cold:?}, active={active:?}, released={:?}",
        r.planar_memory_stats()
    );
}
