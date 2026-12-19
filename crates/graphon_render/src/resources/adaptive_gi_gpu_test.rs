//! Shader-level regression gate. Uses the real projected history, budget,
//! receiver/chord classifier and proxy BVH, not a CPU implementation.
use wgpu::util::DeviceExt;

const GATE: &str = r#"
@compute @workgroup_size(1)
fn adaptive_contract_check() {
    var cold: AgiHistory;
    var stable: AgiHistory;
    stable.count=16.0; stable.rgb=vec3f(1.0); stable.square=1.0;
    var noisy=stable; noisy.square=5.0;
    pt_sample[32]=vec4f(f32(agi_budget(stable,noisy)),f32(agi_budget(noisy,stable)),
        f32(agi_budget(cold,stable)),f32(agi_budget(stable,cold)));
    pt_sample[33]=vec4f(f32(agi_budget(stable,stable)),f32(agi_budget(noisy,noisy)),
        f32(agi_budget(noisy,cold)),f32(agi_budget(cold,cold)));
    pt_sample[38]=vec4f(f32(agi_budget(cold,noisy)),select(0.,1.,agi_needs_neighbor(cold)),
        select(0.,1.,agi_needs_neighbor(stable)),select(0.,1.,agi_needs_neighbor(noisy)));
    let dims=vec2u(3u,1u); let n=vec3f(0.0,0.0,1.0);
    let r=AgiReceiver(vec3f(0.0,0.0,0.5),n,42u);
    let saved=agi_prior(r,dims,2u,true);
    let wrong_id=AgiReceiver(r.p,n,43u);
    let wrong_normal=AgiReceiver(r.p,vec3f(0.0,1.0,0.0),42u);
    let wrong_plane=AgiReceiver(r.p+n*0.025,n,42u);
    pt_sample[34]=vec4f(saved.count,agi_prior(wrong_id,dims,2u,true).count,
        agi_prior(wrong_normal,dims,2u,true).count,agi_prior(wrong_plane,dims,2u,true).count);
    let empty=AgiReceiver(vec3f(-0.666667,0.0,0.5),n,42u);
    pt_sample[35]=vec4f(agi_prior(r,dims,0u,true).count,agi_prior(r,dims,2u,false).count,
        agi_prior(empty,dims,2u,true).count,agi_prior(AgiReceiver(vec3f(2.0,0.0,0.5),n,42u),dims,2u,true).count);
    let a=AgiReceiver(vec3f(-0.03,0.0,0.5),n,42u);
    let b=AgiReceiver(vec3f(0.03,0.0,0.5),n,42u);
    var h=stable; h.p=b.p; h.n=n;
    let crossing=agi_connected(a,b,h,dims);
    let free_a=AgiReceiver(a.p+vec3f(0.0,0.04,0.0),n,42u);
    let free_b=AgiReceiver(b.p+vec3f(0.0,0.04,0.0),n,42u); h.p=free_b.p;
    let clear=agi_connected(free_a,free_b,h,dims);
    let inside=agi_proxy_blocked(vec3f(0.0,0.0,0.51),vec3f(0.002,0.0,0.51));
    let end=agi_proxy_blocked(vec3f(0.03,0.0,0.51),vec3f(0.009,0.0,0.51));
    pt_sample[36]=vec4f(select(0.,1.,crossing),select(0.,1.,clear),select(0.,1.,inside),select(0.,1.,end));
    pt_sample[37]=vec4f(f32(agi_addr(dims,vec2u(2u,0u),0u)),f32(agi_addr(dims,vec2u(2u,0u),1u)),
        select(0.,1.,agi_box(vec3f(-1.,0.,0.),vec3f(2.,0.,0.),vec3f(-0.001),vec3f(0.001))),
        select(0.,1.,agi_box(vec3f(-1.,0.1,0.),vec3f(2.,0.,0.),vec3f(-0.001),vec3f(0.001))));
}
"#;

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn adaptive_gi_budget_reprojection_and_segment_gpu() {
    let mut init = wgpu::InstanceDescriptor::new_without_display_handle();
    init.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(init);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();

    let src = crate::resources::resolve_ray_source(
        include_str!("../../../../shaders/pathtrace.wgsl"),
        false,
    ) + GATE;
    let ir = naga::front::wgsl::parse_str(&src).unwrap();
    let frame = ir
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some("Frame"))
        .unwrap()
        .1;
    let naga::TypeInner::Struct { members, span } = &frame.inner else {
        panic!("unexpected Frame ABI")
    };
    let mut frame_bytes = vec![0u8; *span as usize];
    for key in ["view", "inv_view", "view_proj", "prev_view_proj"] {
        let start = members
            .iter()
            .find(|m| m.name.as_deref() == Some(key))
            .unwrap()
            .offset as usize;
        for i in [0, 5, 10, 15] {
            frame_bytes[start + i * 4..start + i * 4 + 4].copy_from_slice(&1f32.to_le_bytes());
        }
    }
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: &frame_bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let make = |rows: &[[f32; 4]], usage| {
        let data: Vec<_> = rows
            .iter()
            .flat_map(|r| r.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &data,
            usage,
        })
    };
    // dims 3x1, bank zero, pixel 1 (valid stamp 2), pixel 0 (unpublished).
    let mut rows = [[0f32; 4]; 39];
    rows[4] = [-2. / 3., 0., 0.5, 42.];
    rows[5] = [1., 1., 1., 16.];
    rows[6] = [0.5, 0.5, 1., 0.];
    rows[7] = [0., 0., 0.5, 42.];
    rows[8] = [1., 1., 1., 16.];
    rows[9] = [0.5, 0.5, 1., 3.];
    let arena = make(
        &rows,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    );
    // One opaque sphere in a real proxy BVH leaf on the chord between two
    // coplanar receivers; shifting both by 4 cm should certify a clear chord.
    let proxies = make(
        &[
            [1., 0., 2., 6.],
            [0., 0., 0.51, 0.01],
            [-0.01, -0.01, 0.50, -1.],
            [0.01, 0.01, 0.52, 1.],
            [0., 0., 0., 0.],
            [0.; 4],
        ],
        wgpu::BufferUsages::STORAGE,
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("adaptive_contract_check"),
        compilation_options: Default::default(),
        cache: None,
    });
    let g0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }],
    });
    let g1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 6,
                resource: arena.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: proxies.as_entire_binding(),
            },
        ],
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 112,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &g0, &[]);
        pass.set_bind_group(1, &g1, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    enc.copy_buffer_to_buffer(&arena, 32 * 16, &staging, 0, 112);
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let result: Vec<f32> = slice
        .get_mapped_range()
        .unwrap()
        .chunks_exact(4)
        .map(|w| f32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    assert_eq!(
        result,
        [
            1., 7., 4., 1., 1., 4., 4., 4., 16., 0., 0., 0., 0., 0., 0., 0., 0., 1., 1., 1., 10.,
            19., 1., 0., 4., 0., 1., 1.
        ]
    );
    staging.unmap();
}
