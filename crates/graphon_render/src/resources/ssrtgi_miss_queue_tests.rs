use super::*;

fn calls(block: &naga::Block, module: &naga::Module, out: &mut Vec<String>) {
    for s in block {
        match s {
            naga::Statement::Call { function, .. } => {
                out.push(module.functions[*function].name.clone().unwrap())
            }
            naga::Statement::Block(b) => calls(b, module, out),
            naga::Statement::If { accept, reject, .. } => {
                calls(accept, module, out);
                calls(reject, module, out);
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                calls(body, module, out);
                calls(continuing, module, out);
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases {
                    calls(&case.body, module, out)
                }
            }
            _ => {}
        }
    }
}

#[test]
fn miss_queue_all_specializations_one_march_then_one_world_query() {
    for cached in [false, true] {
        let mut src = resolve_ssrtgi_hybrid_source(cached, Default::default());
        src.push_str(include_str!("../../../../shaders/ssrtgi_miss_queue.wgsl"));
        let m = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&m)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
        for (stage, entry, screen, world) in [
            (naga::ShaderStage::Fragment, "fs_gi_miss_classify", 1, 0),
            (naga::ShaderStage::Compute, "cs_gi_misses", 0, 1),
            (naga::ShaderStage::Fragment, "fs_gi_miss_resolve", 0, 0),
        ] {
            let ep = m.entry_points.iter().find(|f| f.name == entry).unwrap();
            let mut used = Vec::new();
            calls(&ep.function.body, &m, &mut used);
            assert_eq!(used.iter().filter(|n| *n == "march_screen").count(), screen);
            assert_eq!(
                used.iter().filter(|n| *n == "ssrtgi_world_miss").count(),
                world
            );
            assert!(!used.iter().any(|n| n == "trace_gi_ray"));
            for ac in [0., 1.] {
                let opts = [("GE_HYBRID_AMBIENT".to_owned(), ac)].into_iter().collect();
                naga::back::pipeline_constants::process_overrides(
                    &m,
                    &info,
                    Some((stage, entry)),
                    &opts,
                )
                .unwrap();
            }
        }
    }
}

#[test]
#[ignore = "requires physical Vulkan GPU"]
fn miss_queue_gpu_actual_indirect_zero_partial_full() {
    use wgpu::util::DeviceExt;
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    let fixture = "
@group(0) @binding(0) var<storage,read> jobs:array<u32>;
@group(0) @binding(1) var<storage,read_write> executed:atomic<u32>;
@compute @workgroup_size(64)
fn visit(@builtin(global_invocation_id) id:vec3u){
    if id.x>=jobs[0]{return;}
    atomicAdd(&executed,1u);
}";
    let pipe = |src: &str, name: &str| {
        let m = d.create_shader_module(ShaderModuleDescriptor {
            label: None,
            source: ShaderSource::Wgsl(src.into()),
        });
        d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &m,
            entry_point: Some(name),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let args_pipe = pipe(
        include_str!("../../../../shaders/ssrtgi_miss_args.wgsl"),
        "cs_gi_miss_args",
    );
    let visit = pipe(fixture, "visit");
    let group = |p: &ComputePipeline, x: &Buffer, y: &Buffer| {
        d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &p.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: x.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: y.as_entire_binding(),
                },
            ],
        })
    };
    for n in [0u32, 1, 63, 64, 65, 1234] {
        let mk = |words: &[u32], usage: BufferUsages| {
            d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(words),
                usage,
            })
        };
        let jobs = mk(&[n, 0, 0, 0], BufferUsages::STORAGE);
        let args = mk(
            &[99, 99, 99],
            BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_SRC,
        );
        let counter = mk(&[0], BufferUsages::STORAGE | BufferUsages::COPY_SRC);
        let read = d.create_buffer(&BufferDescriptor {
            label: None,
            size: 16,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let build_group = group(&args_pipe, &jobs, &args);
        let visit_group = group(&visit, &jobs, &counter);
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&args_pipe);
            p.set_bind_group(0, &build_group, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&visit);
            p.set_bind_group(0, &visit_group, &[]);
            p.dispatch_workgroups_indirect(&args, 0);
        }
        e.copy_buffer_to_buffer(&args, 0, &read, 0, 12);
        e.copy_buffer_to_buffer(&counter, 0, &read, 12, 4);
        q.submit([e.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        let words: &[u32] = bytemuck::cast_slice(&data);
        assert_eq!(words, &[n.div_ceil(64), 1, 1, n]);
        println!("count {n}: GPU [group xyz, actual jobs] {words:?}");
    }
}
