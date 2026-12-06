//! Real hardware BLAS/TLAS and inline ray query smoke. Unsupported adapters
//! report SKIP; the live renderer is not switched to this experimental API.
use glam::{Mat4, Vec3};
use graphon_render::{
    mesh,
    raytracing::hardware::{HardwareInstance, HardwareRayScene, FEATURE},
};

const SHADER: &str = r#"
enable wgpu_ray_query;
@group(0) @binding(0) var scene: acceleration_structure;
@group(0) @binding(1) var<storage,read_write> results: array<vec4f,4>;
fn query(origin:vec3f,direction:vec3f,mask:u32,limit:f32)->vec4f {
    var rq:ray_query;
    rayQueryInitialize(&rq,scene,RayDesc(0u,mask,0.001,limit,origin,direction));
    rayQueryProceed(&rq);
    let hit=rayQueryGetCommittedIntersection(&rq);
    if hit.kind==RAY_QUERY_INTERSECTION_NONE {return vec4f(-1.0,0.0,0.0,0.0);}
    return vec4f(hit.t,f32(hit.instance_custom_data),hit.barycentrics);
}
@compute @workgroup_size(1)
fn main() {
    results[0]=query(vec3f(0.1,0.0,0.2),vec3f(0.0,1.0,0.0),1u,20.0);
    results[1]=query(vec3f(0.1,0.0,0.2),vec3f(0.0,1.0,0.0),2u,20.0);
    results[2]=query(vec3f(10.0,0.0,0.0),vec3f(0.0,1.0,0.0),1u,20.0);
    results[3]=query(vec3f(0.1,0.0,0.2),vec3f(0.0,1.0,0.0),1u,1.0);
}
"#;

fn run(device: &wgpu::Device, queue: &wgpu::Queue) {
    let plane = mesh::plane();
    let mut instances = [
        HardwareInstance {
            mesh: 0,
            model: Mat4::from_scale_rotation_translation(
                Vec3::new(-2.0, 1.0, 3.0),
                glam::Quat::IDENTITY,
                Vec3::Y * 2.0,
            ),
            custom_index: 7,
            mask: 1,
        },
        HardwareInstance {
            mesh: 0,
            model: Mat4::from_translation(Vec3::Y * 5.0),
            custom_index: 11,
            mask: 3,
        },
    ];
    let mut scene = HardwareRayScene::new(device, &[&plane], &instances).expect("hardware scene");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("hardware query smoke"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("hardware query smoke"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hardware query output"),
        size: 64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hardware query readback"),
        size: 64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for frame in 0..2 {
        let mut encoder = device.create_command_encoder(&Default::default());
        if frame == 0 {
            scene.encode_build(&mut encoder);
        } else {
            instances[0].model = Mat4::from_translation(Vec3::Y * 3.0);
            scene.set_instances(&instances).unwrap();
            scene.encode_tlas(&mut encoder);
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hardware query bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene.tlas().as_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &read, 0, 64);
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        let values = data
            .chunks_exact(4)
            .map(|v| f32::from_ne_bytes(v.try_into().unwrap()))
            .collect::<Vec<_>>();
        let expected = [
            (2.0 + frame as f32, 7.0),
            (5.0, 11.0),
            (-1.0, 0.0),
            (-1.0, 0.0),
        ];
        for (i, (t, id)) in expected.into_iter().enumerate() {
            assert!(
                (values[i * 4] - t).abs() < 1e-4 && values[i * 4 + 1] == id,
                "frame {frame}, ray {i}: {:?}",
                &values[i * 4..i * 4 + 4]
            );
            if t > 0.0 {
                assert!(
                    values[i * 4 + 2] >= 0.0
                        && values[i * 4 + 3] >= 0.0
                        && values[i * 4 + 2] + values[i * 4 + 3] <= 1.0001
                );
            }
        }
        drop(data);
        read.unmap();
    }
    println!("Hardware BLAS/TLAS query: 8/8 PASS (instance masks, affine transform, barycentrics, miss/range, TLAS rebuild)");
}

fn main() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("adapter");
    println!("Adapter: {:?}", adapter.get_info());
    if !adapter.features().contains(FEATURE) {
        println!("SKIP: adapter has no experimental hardware ray query");
        return;
    }
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("experimental hardware ray query smoke"),
        required_features: FEATURE,
        required_limits: adapter.limits(),
        // Explicit standalone experimental test; never requested by normal renderer.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    };
    let (device, queue) = match pollster::block_on(adapter.request_device(&descriptor)) {
        Ok(pair) => pair,
        Err(error) => {
            println!("SKIP: hardware feature device request failed: {error}");
            return;
        }
    };
    run(&device, &queue);
}
