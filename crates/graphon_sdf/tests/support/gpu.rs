use graphon_sdf::{GiSdf, GI_SAMPLE};
use wgpu::util::DeviceExt;
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct Sample {
    pub value: [f32; 4],
    pub flags: [u32; 4],
}
const QUERY: &str = r#"
struct Result { value:vec4f, flags:vec4u };
@group(1) @binding(0) var<storage,read> points:array<vec4f>;
@group(1) @binding(1) var<storage,read_write> answers:array<Result>;
@compute @workgroup_size(64)
fn query(@builtin(global_invocation_id) id:vec3u){
    if id.x>=arrayLength(&points){return;}
    let p=points[id.x].xyz;let q=sdf_gi_query(p);
    answers[id.x]=Result(vec4f(q.normal,q.distance),vec4u(q.valid,q.normal_valid,bitcast<u32>(q.safe_step),MATERIAL_QUERY));
}
"#;
pub fn device() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    println!(
        "adapter: {} {:?} {:?} driver={}",
        info.name, info.backend, info.device_type, info.driver_info
    );
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::empty(),
        ..Default::default()
    }))
    .unwrap();
    assert!(device.features().is_empty());
    (device, queue)
}
pub fn query(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    field: &GiSdf,
    points: &[[f32; 4]],
) -> Vec<Sample> {
    let mat = field
        .materials
        .as_ref()
        .map(|v| v.create_view(&Default::default()));
    let source = format!(
        "{}\n{}",
        GI_SAMPLE,
        QUERY.replace(
            "MATERIAL_QUERY",
            if mat.is_some() {
                "sdf_gi_material(p)"
            } else {
                "0xffffffffu"
            }
        )
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("GI SDF oracle query"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("actual SDF lookup"),
        layout: None,
        module: &module,
        entry_point: Some("query"),
        compilation_options: Default::default(),
        cache: None,
    });
    let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        usage: wgpu::BufferUsages::UNIFORM,
        contents: bytemuck::bytes_of(&field.grid_params()),
    });
    let dummy = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        usage: wgpu::BufferUsages::STORAGE,
        contents: &[0u8; 4],
    });
    let view = field.distance.create_view(&Default::default());
    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: params.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(&view),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: field.page_table().unwrap_or(&dummy).as_entire_binding(),
        },
    ];
    if let Some(view) = &mat {
        entries.push(wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::TextureView(view),
        });
    }
    let field_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &entries,
    });
    let pts = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        usage: wgpu::BufferUsages::STORAGE,
        contents: bytemuck::cast_slice(points),
    });
    let size = (points.len() * std::mem::size_of::<Sample>()) as u64;
    let answer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: pts.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: answer.as_entire_binding(),
            },
        ],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &field_bg, &[]);
        pass.set_bind_group(1, &bg, &[]);
        pass.dispatch_workgroups((points.len() as u32).div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&answer, 0, &read, 0, size);
    queue.submit([enc.finish()]);
    let slice = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let result = bytemuck::cast_slice(&mapped).to_vec();
    drop(mapped);
    read.unmap();
    result
}
