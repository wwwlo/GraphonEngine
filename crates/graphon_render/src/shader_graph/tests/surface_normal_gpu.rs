use wgpu::*;

use crate::shader_graph::SURFACE_EPILOGUE;

const CELL: u32 = 8;
const ROW_BYTES: u32 = COPY_BYTES_PER_ROW_ALIGNMENT;

#[repr(C)]
struct Vertex {
    position: [f32; 2],
    world: [f32; 3],
    uv: [f32; 2],
    normal_map: [f32; 3],
    geom_n: [f32; 3],
}

struct Case {
    name: &'static str,
    uv_scale: [f32; 2],
    normal: [f32; 3],
    geom_n: [f32; 3],
    expected: [f32; 3],
}

const CASES: [Case; 7] = [
    Case {
        name: "valid derivatives with tilted normal",
        uv_scale: [1.0, 1.0],
        normal: [0.6, 0.0, 0.8],
        geom_n: [0.0, 0.0, 1.0],
        expected: [-0.6, 0.0, 0.8],
    },
    Case {
        name: "mirrored UVs preserve bitangent sign",
        uv_scale: [-1.0, 1.0],
        normal: [0.0, 0.6, 0.8],
        geom_n: [0.0, 0.0, 1.0],
        expected: [0.0, 0.6, 0.8],
    },
    Case {
        name: "neutral map preserves geometric normal",
        uv_scale: [1.0, 1.0],
        normal: [0.0, 0.0, 1.0],
        geom_n: [0.0, 0.0, 1.0],
        expected: [0.0, 0.0, 1.0],
    },
    Case {
        name: "zero sampled normal with valid derivatives",
        uv_scale: [1.0, 1.0],
        normal: [0.0, 0.0, 0.0],
        geom_n: [0.0, 0.0, 1.0],
        expected: [0.0, 0.0, 1.0],
    },
    Case {
        name: "collapsed UVs with a mapped normal",
        uv_scale: [0.0, 0.0],
        normal: [0.6, 0.0, 0.8],
        geom_n: [0.0, 0.0, 1.0],
        expected: [0.0, 0.0, 1.0],
    },
    Case {
        name: "neutral map and invalid geometric normal",
        uv_scale: [1.0, 1.0],
        normal: [0.0, 0.0, 1.0],
        geom_n: [0.0, 0.0, 0.0],
        expected: [0.0, 1.0, 0.0],
    },
    Case {
        name: "zero map and invalid geometric normal",
        uv_scale: [1.0, 1.0],
        normal: [0.0, 0.0, 0.0],
        geom_n: [0.0, 0.0, 0.0],
        expected: [0.0, 1.0, 0.0],
    },
];

fn pipeline(device: &Device) -> RenderPipeline {
    let source = format!(
        r#"
#import "common.wgsl"
struct ProbeVarying {{
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) uv: vec2f,
    @location(2) @interpolate(flat) normal_map: vec3f,
    @location(3) @interpolate(flat) geom_n: vec3f,
}}
@vertex fn vs_main(
    @location(0) position: vec2f,
    @location(1) world: vec3f,
    @location(2) uv: vec2f,
    @location(3) normal_map: vec3f,
    @location(4) geom_n: vec3f,
) -> ProbeVarying {{
    return ProbeVarying(vec4f(position, 0.0, 1.0), world, uv, normal_map, geom_n);
}}
@fragment fn fs_main(in: ProbeVarying) -> @location(0) vec4f {{
    let geom_n = in.geom_n;
    let sg_normal = in.normal_map;
    {epilogue}
    return vec4f(sg_n, 1.0);
}}
"#,
        // The production fragment epilogue owns the normal transformation.
        // This fixture reads it directly in world space, before the view transform.
        epilogue = SURFACE_EPILOGUE
            .split_once("    let n_view =")
            .expect("surface normal resolved before view transform")
            .0,
    );
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("Shader Graph surface normal fallback"),
        source: ShaderSource::Wgsl(crate::resources::resolve_imports(&source).into()),
    });
    let vertices = VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: VertexStepMode::Vertex,
        attributes: &vertex_attr_array![0 => Float32x2, 1 => Float32x3, 2 => Float32x2, 3 => Float32x3, 4 => Float32x3],
    };
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("Shader Graph surface normal fallback"),
        layout: None,
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(vertices)],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(TextureFormat::Rgba32Float.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn render_normals(device: &Device, queue: &Queue) -> Vec<[f32; 3]> {
    let vertices: Vec<_> = CASES
        .iter()
        .flat_map(|case| {
            [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]].map(|[x, y]| Vertex {
                position: [x, y],
                world: [x, y, 0.0],
                uv: [x * case.uv_scale[0], y * case.uv_scale[1]],
                normal_map: case.normal,
                geom_n: case.geom_n,
            })
        })
        .collect();
    let vertex_bytes: Vec<_> = vertices
        .iter()
        .flat_map(|v| {
            v.position
                .into_iter()
                .chain(v.world)
                .chain(v.uv)
                .chain(v.normal_map)
                .chain(v.geom_n)
        })
        .flat_map(f32::to_le_bytes)
        .collect();
    let buffer = wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: Some("surface normal fixture input"),
            contents: &vertex_bytes,
            usage: BufferUsages::VERTEX,
        },
    );
    let size = Extent3d {
        width: CELL * CASES.len() as u32,
        height: CELL,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("surface normal fixture output"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba32Float,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let pipeline = pipeline(device);
    let row = (size.width * 16).next_multiple_of(ROW_BYTES);
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("surface normal fixture readback"),
        size: u64::from(row * size.height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_vertex_buffer(0, buffer.slice(..));
        for index in 0..CASES.len() as u32 {
            pass.set_viewport(
                (index * CELL) as f32,
                0.0,
                CELL as f32,
                CELL as f32,
                0.0,
                1.0,
            );
            pass.draw(index * 3..index * 3 + 3, 0..1);
        }
    }
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let (send, receive) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(MapMode::Read, move |status| send.send(status).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    receive.recv().unwrap().unwrap();
    let bytes = readback.slice(..).get_mapped_range().unwrap();
    (0..CASES.len())
        .map(|case| {
            let at = (CELL / 2 * row) as usize + (case * CELL as usize + CELL as usize / 2) * 16;
            let load = |offset| {
                f32::from_le_bytes(bytes[at + offset..at + offset + 4].try_into().unwrap())
            };
            assert_eq!(load(12), 1.0, "fixture did not rasterize case {case}");
            [load(0), load(4), load(8)]
        })
        .collect()
}

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn surface_normal_uses_geometry_when_mapping_is_degenerate_on_vulkan() {
    let mut descriptor = InstanceDescriptor::new_without_display_handle();
    descriptor.backends = Backends::VULKAN;
    let instance = Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("hardware Vulkan adapter");
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu, "{info:?}");
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
        .expect("hardware Vulkan device");
    let normals = render_normals(&device, &queue);
    println!("{info:?}: {normals:?}");
    for (case, actual) in CASES.iter().zip(normals) {
        assert!(
            actual
                .iter()
                .zip(case.expected)
                .all(|(value, expected)| { value.is_finite() && (value - expected).abs() < 0.001 }),
            "{}: expected {:?}, got {actual:?}",
            case.name,
            case.expected,
        );
    }
}
