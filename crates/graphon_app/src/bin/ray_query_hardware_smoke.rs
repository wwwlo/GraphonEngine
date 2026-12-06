//! Real hardware BLAS/TLAS and inline ray query smoke. Unsupported adapters
//! report SKIP; the live renderer is not switched to this experimental API.
use glam::{Mat4, Vec3};
use std::sync::atomic::{AtomicU32, Ordering};
use wgpu::util::DeviceExt;

static BLAS_UPDATES: AtomicU32 = AtomicU32::new(0);
static TLAS_UPDATES: AtomicU32 = AtomicU32::new(0);
static SCRATCH_REUSES: AtomicU32 = AtomicU32::new(0);

struct RefitLog;
impl log::Log for RefitLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target() == "wgpu_core::rt_refit" || metadata.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        if record.target() == "wgpu_core::rt_refit" {
            if message == "BLAS update submitted" {
                BLAS_UPDATES.fetch_add(1, Ordering::Relaxed);
            } else if message == "TLAS update submitted" {
                TLAS_UPDATES.fetch_add(1, Ordering::Relaxed);
            } else if message.starts_with("scratch reused:") {
                SCRATCH_REUSES.fetch_add(1, Ordering::Relaxed);
            }
        }
        eprintln!("{} {}: {}", record.level(), record.target(), message);
    }
    fn flush(&self) {}
}
static REFIT_LOG: RefitLog = RefitLog;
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
    println!("Hardware BLAS/TLAS query: 8/8 PASS (instance masks, affine transform, barycentrics, miss/range, TLAS refit)");
    run_refit(device, queue, &pipeline, &output, &read);
}

/// No shared buffer or explicit wait links these submissions: only the AS
/// dependency tracker can order graphics build -> compute query -> next build.
fn run_cross_queue(device: &wgpu::Device, queue: &wgpu::Queue, compute: &wgpu::ComputeQueue) {
    const FRAMES: usize = 12;
    let plane = mesh::plane();
    let mut instance = HardwareInstance {
        mesh: 0,
        model: Mat4::from_translation(Vec3::Y * 2.0),
        custom_index: 7,
        mask: 3,
    };
    let mut scene = HardwareRayScene::new(device, &[&plane], &[instance]).expect("async AS scene");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("async hardware query smoke"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("async hardware query smoke"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let mut readbacks = Vec::new();
    for frame in 0..FRAMES {
        let distance = 2.0 + frame as f32 * 0.25;
        instance.model = Mat4::from_translation(Vec3::Y * distance);
        scene.set_instances(&[instance]).expect("async instances");
        let mut build = device.create_command_encoder(&Default::default());
        // Rebuild the same BLAS while the previous compute query can still
        // be in flight, interleaved with cheaper TLAS-only updates.
        if frame % 3 == 0 {
            scene.encode_build(&mut build);
        } else {
            scene.encode_tlas(&mut build);
        }
        queue.submit([build.finish()]);
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compute-private AS result"),
            size: 64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compute-private AS readback"),
            size: 64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("async AS bindings"),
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
        let mut encoder = compute.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &read, 0, 64);
        compute
            .submit(wgpu::ComputeSubmit {
                command_buffers: &[&encoder.finish()],
                wait_for: &[],
            })
            .expect("physical AS compute submit");
        readbacks.push((distance, read));
    }
    compute.wait_for_idle().expect("compute idle");
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    for (distance, read) in readbacks {
        let (tx, rx) = std::sync::mpsc::channel();
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        for ray in 0..2 {
            let offset = ray * 16;
            let hit = f32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
            let id = f32::from_ne_bytes(data[offset + 4..offset + 8].try_into().unwrap());
            assert!(
                (hit - distance).abs() < 1e-4 && id == 7.0,
                "cross-queue ray {ray}: expected {distance}, got {hit}, id={id}"
            );
        }
        drop(data);
        read.unmap();
    }
    println!("HARDWARE AS ASYNC OK: {FRAMES} builds/queries in flight, no explicit waits");
}

fn positions(y: f32) -> Vec<u8> {
    [-1.0, y, -1.0, 2.0, y, -1.0, -1.0, y, 2.0]
        .into_iter()
        .flat_map(f32::to_ne_bytes)
        .collect()
}

fn run_refit(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipeline: &wgpu::ComputePipeline,
    output: &wgpu::Buffer,
    read: &wgpu::Buffer,
) {
    let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("refit test positions"),
        contents: &positions(2.0),
        usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::COPY_DST,
    });
    let make_indices = |indices: [u32; 3]| {
        let bytes: Vec<_> = indices.into_iter().flat_map(u32::to_ne_bytes).collect();
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("refit test immutable indices"),
            contents: &bytes,
            usage: wgpu::BufferUsages::BLAS_INPUT,
        })
    };
    let indices = make_indices([0, 1, 2]);
    let changed_indices = make_indices([0, 2, 1]);
    let size = wgpu::BlasTriangleGeometrySizeDescriptor {
        vertex_format: wgpu::VertexFormat::Float32x3,
        vertex_count: 3,
        index_format: Some(wgpu::IndexFormat::Uint32),
        index_count: Some(3),
        flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
    };
    let flags = wgpu::AccelerationStructureFlags::ALLOW_UPDATE
        | wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE;
    let mode = wgpu::AccelerationStructureUpdateMode::PreferUpdate;
    let blas = device.create_blas(
        &wgpu::CreateBlasDescriptor {
            label: Some("refit test BLAS"),
            flags,
            update_mode: mode,
        },
        wgpu::BlasGeometrySizeDescriptors::Triangles {
            descriptors: vec![size.clone()],
        },
    );
    let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("refit test TLAS"),
        max_instances: 2,
        flags,
        update_mode: mode,
    });
    let instance = |y: f32, id: u32| {
        let transform = Mat4::from_translation(Vec3::Y * y)
            .transpose()
            .to_cols_array();
        wgpu::TlasInstance::new(&blas, transform[..12].try_into().unwrap(), id, 3)
    };
    let entry = |index_buffer| wgpu::BlasBuildEntry {
        blas: &blas,
        geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
            size: &size,
            vertex_buffer: &vertices,
            first_vertex: 0,
            vertex_stride: 12,
            index_buffer: Some(index_buffer),
            first_index: Some(0),
            transform_buffer: None,
            transform_buffer_offset: None,
        }]),
    };

    // An encoded but abandoned first build must not turn a later build into UPDATE.
    {
        tlas.get_mut_slice(0..1).unwrap()[0] = Some(instance(0.0, 7));
        let mut abandoned = device.create_command_encoder(&Default::default());
        abandoned.build_acceleration_structures([&entry(&indices)], [&tlas]);
        drop(abandoned.finish());
    }

    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("refit test bindings"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: tlas.as_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let initial_reuses = SCRATCH_REUSES.load(Ordering::Relaxed);
    // Initial build; vertex refit; transform refit; count change (rebuild);
    // transform refit again; immutable index buffer change (BLAS rebuild).
    for (frame, (expected_distance, expected_blas_updates, expected_tlas_updates)) in [
        (2.0, 0, 0),
        (3.0, 1, 1),
        (4.0, 0, 1),
        (4.0, 0, 0),
        (5.0, 0, 1),
        (5.0, 0, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let blas_before = BLAS_UPDATES.load(Ordering::Relaxed);
        let tlas_before = TLAS_UPDATES.load(Ordering::Relaxed);
        if frame == 1 {
            queue.write_buffer(&vertices, 0, &positions(3.0));
        }
        if frame == 2 || frame == 4 {
            tlas.get_mut_slice(0..1).unwrap()[0] =
                Some(instance(if frame == 2 { 1.0 } else { 2.0 }, 7));
        }
        if frame == 3 {
            tlas.get_mut_slice(1..2).unwrap()[0] = Some(instance(10.0, 11));
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        if frame == 0 || frame == 1 || frame == 5 {
            encoder.build_acceleration_structures(
                [&entry(if frame == 5 {
                    &changed_indices
                } else {
                    &indices
                })],
                [&tlas],
            );
        } else {
            encoder.build_acceleration_structures(
                std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(),
                [&tlas],
            );
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(output, 0, read, 0, 64);
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        for ray in 0..2 {
            let offset = ray * 16;
            let distance = f32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
            let id = f32::from_ne_bytes(data[offset + 4..offset + 8].try_into().unwrap());
            assert!(
                (distance - expected_distance).abs() < 1e-4 && id == 7.0,
                "refit frame {frame}, ray {ray}: distance={distance}, id={id}"
            );
        }
        drop(data);
        read.unmap();
        assert_eq!(
            BLAS_UPDATES.load(Ordering::Relaxed) - blas_before,
            expected_blas_updates,
            "BLAS hardware update mode, frame {frame}"
        );
        assert_eq!(
            TLAS_UPDATES.load(Ordering::Relaxed) - tlas_before,
            expected_tlas_updates,
            "TLAS hardware update mode, frame {frame}"
        );
    }
    assert!(
        SCRATCH_REUSES.load(Ordering::Relaxed) > initial_reuses,
        "scratch pool must reuse a retired buffer"
    );
    println!("Hardware refit: 6/6 PASS (BLAS deformation, TLAS transform, topology/count fallback, abandoned encoder, scratch reuse)");
}

fn main() {
    log::set_logger(&REFIT_LOG).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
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
    let async_requested = std::env::var("GRAPHON_ASYNC_COMPUTE").as_deref() == Ok("1");
    assert!(
        !async_requested || adapter.async_compute_supported(),
        "dedicated Vulkan compute family required"
    );
    let result = if async_requested {
        pollster::block_on(adapter.request_device_async_compute(&descriptor))
    } else {
        pollster::block_on(adapter.request_device(&descriptor))
    };
    let (device, queue) = match result {
        Ok(pair) => pair,
        Err(error) => {
            assert!(
                !async_requested,
                "async hardware device request failed: {error}"
            );
            println!("SKIP: hardware feature device request failed: {error}");
            return;
        }
    };
    run(&device, &queue);
    if async_requested {
        run_cross_queue(
            &device,
            &queue,
            &device.compute_queue().expect("physical compute queue"),
        );
    }
}
