//! Native witness for the Vulkan stage-cache/parallel error-scope contract.
use wgpu::*;

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn startup_stage_cache_gpu_preserves_entry_constants_and_reload() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!("hardware_gpu=true {}", info.name);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    assert!(device.allows_parallel_pipeline_compilation());
    let scope = device.push_error_scope(ErrorFilter::Validation);
    assert!(!device.allows_parallel_pipeline_compilation());
    let module = |revision| {
        device.create_shader_module(ShaderModuleDescriptor {
            label: Some("same uid / label"),
            source: ShaderSource::Wgsl(
                format!(
                    r#"
            override VALUE:u32 = 1u;
            @group(0) @binding(0) var<storage,read_write> outp: array<u32>;
            @compute @workgroup_size(1) fn cs_a() {{ outp[0] = VALUE + {revision}u; }}
            @compute @workgroup_size(1) fn cs_b() {{ outp[0] = VALUE + {revision}u + 100u; }}
        "#
                )
                .into(),
            ),
        })
    };
    let a = module(10);
    let b = module(1000);
    let out = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let cases = [
        (&a, "cs_a", 3, 13u32),
        (&a, "cs_a", 91, 101),
        (&a, "cs_b", 3, 113),
        (&a, "cs_a", 3, 13),
        (&b, "cs_a", 3, 1003),
    ];
    let read = device.create_buffer(&BufferDescriptor {
        label: None,
        size: (4 * cases.len()) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    for (i, (module, entry, value, _)) in cases.iter().enumerate() {
        let pipe = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("startup witness"),
            layout: None,
            module,
            entry_point: Some(entry),
            compilation_options: PipelineCompilationOptions {
                constants: &[("VALUE", f64::from(*value))],
                ..Default::default()
            },
            cache: None,
        });
        let bg = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pipe.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: out.as_entire_binding(),
            }],
        });
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        enc.copy_buffer_to_buffer(&out, 0, &read, (i * 4) as u64, 4);
    }
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = read.slice(..).get_mapped_range().unwrap();
    let words: Vec<_> = mapped
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    assert_eq!(words, cases.map(|(_, _, _, n)| n));
    drop(mapped);
    read.unmap();
    assert!(pollster::block_on(scope.pop()).is_none());
    assert!(device.allows_parallel_pipeline_compilation());
}
