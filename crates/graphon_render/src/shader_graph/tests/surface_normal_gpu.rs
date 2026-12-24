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
    tangent: [f32; 4],
    // xyz: model diagonal; w: face orientation.
    transform: [f32; 4],
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    uv_scale: [f32; 2],
    rotate_uv: bool,
    reverse_screen: bool,
    normal: [f32; 3],
    geom_n: [f32; 3],
    local_tangent: [f32; 4],
    transform: [f32; 4],
    expected: [f32; 3],
}

const X: [f32; 3] = [0.6, 0.0, 0.8];
const Y: [f32; 3] = [0.0, 0.6, 0.8];
const Z: [f32; 3] = [0.0, 0.0, 1.0];
const NX: [f32; 3] = [-0.6, 0.0, 0.8];
const NY: [f32; 3] = [0.0, -0.6, 0.8];
const BASE: Case = Case {
    name: "derivative U",
    uv_scale: [1.0, 1.0],
    rotate_uv: false,
    reverse_screen: false,
    normal: X,
    geom_n: Z,
    local_tangent: [0.0; 4],
    transform: [1.0; 4],
    expected: X,
};
const MIKK: Case = Case {
    local_tangent: [1.0, 0.0, 0.0, 1.0],
    ..BASE
};
const CASES: &[Case] = &[
    BASE,
    Case {
        name: "derivative V",
        normal: Y,
        expected: Y,
        ..BASE
    },
    Case {
        name: "mirror U / X",
        uv_scale: [-1.0, 1.0],
        expected: NX,
        ..BASE
    },
    Case {
        name: "mirror U / Y",
        uv_scale: [-1.0, 1.0],
        normal: Y,
        expected: Y,
        ..BASE
    },
    Case {
        name: "mirror V / X",
        uv_scale: [1.0, -1.0],
        ..BASE
    },
    Case {
        name: "mirror V / Y",
        uv_scale: [1.0, -1.0],
        normal: Y,
        expected: NY,
        ..BASE
    },
    Case {
        name: "rotate UV / X",
        rotate_uv: true,
        expected: Y,
        ..BASE
    },
    Case {
        name: "rotate UV / Y",
        rotate_uv: true,
        normal: Y,
        expected: NX,
        ..BASE
    },
    Case {
        name: "screen projection invariance",
        reverse_screen: true,
        ..BASE
    },
    Case {
        name: "small UV footprint",
        uv_scale: [1e-10, 1e-10],
        ..BASE
    },
    Case {
        name: "neutral map",
        normal: Z,
        expected: Z,
        ..BASE
    },
    Case {
        name: "zero map",
        normal: [0.0; 3],
        expected: Z,
        ..BASE
    },
    Case {
        name: "singular UV",
        uv_scale: [0.0, 1.0],
        expected: Z,
        ..BASE
    },
    Case {
        name: "no UV",
        uv_scale: [0.0; 2],
        expected: Z,
        ..BASE
    },
    Case {
        name: "undefined geometric normal",
        geom_n: [0.0; 3],
        expected: [0.0, 1.0, 0.0],
        ..BASE
    },
    Case {
        name: "backface derivative / V",
        transform: [1.0, 1.0, 1.0, -1.0],
        normal: Y,
        expected: [0.0, -0.6, -0.8],
        ..BASE
    },
    Case {
        name: "Mikk with rotated sampled UV",
        rotate_uv: true,
        ..MIKK
    },
    Case {
        name: "Mikk mirror U",
        uv_scale: [-1.0, 1.0],
        local_tangent: [-1.0, 0.0, 0.0, -1.0],
        expected: NX,
        ..MIKK
    },
    Case {
        name: "Mikk mirror V",
        uv_scale: [1.0, -1.0],
        local_tangent: [1.0, 0.0, 0.0, -1.0],
        normal: Y,
        expected: NY,
        ..MIKK
    },
    Case {
        name: "negative object scale / U",
        transform: [-2.0, 1.0, 1.0, 1.0],
        expected: NX,
        ..MIKK
    },
    Case {
        name: "negative object scale / V",
        transform: [-2.0, 1.0, 1.0, 1.0],
        normal: Y,
        expected: Y,
        ..MIKK
    },
    Case {
        name: "negative object scale + mirror V",
        uv_scale: [1.0, -1.0],
        transform: [-2.0, 1.0, 1.0, 1.0],
        local_tangent: [1.0, 0.0, 0.0, -1.0],
        normal: Y,
        expected: NY,
        ..MIKK
    },
    Case {
        name: "welded mirror / stale Mikk sign",
        uv_scale: [-1.0, 1.0],
        expected: NX,
        ..MIKK
    },
    Case {
        name: "welded mirror / interpolated sign",
        uv_scale: [1.0, -1.0],
        local_tangent: [1.0, 0.0, 0.0, 0.5],
        normal: Y,
        expected: NY,
        ..MIKK
    },
    Case {
        name: "no UV but generated perpendicular",
        uv_scale: [0.0, 0.0],
        expected: Z,
        ..MIKK
    },
    // Model * (1,1,0) = (2,1,0), whereas the inverse transpose gives (0.5,1,0).
    Case {
        name: "nonuniform / oblique tangent",
        local_tangent: [1.0, 1.0, 0.0, 1.0],
        transform: [2.0, 1.0, 1.0, 1.0],
        normal: [1.0, 0.0, 0.0],
        expected: [0.8944272, 0.4472136, 0.0],
        ..MIKK
    },
    Case {
        name: "Gram-Schmidt projects tangent",
        local_tangent: [0.4, 0.0, 1.0, 1.0],
        ..MIKK
    },
    Case {
        name: "invalid parallel tangent falls back",
        local_tangent: [0.0, 0.0, 1.0, 1.0],
        rotate_uv: true,
        expected: Y,
        ..MIKK
    },
    Case {
        name: "Mikk backface / V",
        transform: [1.0, 1.0, 1.0, -1.0],
        normal: Y,
        expected: [0.0, -0.6, -0.8],
        ..MIKK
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
    @location(4) @interpolate(flat) tangent: vec4f,
    @location(5) @interpolate(flat) face_sign: f32,
}}
@vertex fn vs_main(
    @location(0) position: vec2f,
    @location(1) world: vec3f,
    @location(2) uv: vec2f,
    @location(3) normal_map: vec3f,
    @location(4) geom_n: vec3f,
    @location(5) local_tangent: vec4f,
    @location(6) transform: vec4f,
) -> ProbeVarying {{
    let m = mat4x4f(vec4f(transform.x,0,0,0),vec4f(0,transform.y,0,0),vec4f(0,0,transform.z,0),vec4f(0,0,0,1));
    let t = surface_world_tangent(m, local_tangent.xyz, local_tangent.w);
    return ProbeVarying(vec4f(position, 0.0, 1.0), (m * vec4f(world,1)).xyz, uv, normal_map, geom_n,t,transform.w);
}}
@fragment fn fs_main(in: ProbeVarying) -> @location(0) vec4f {{
    let geom_n = in.geom_n * in.face_sign;
    let sg_frame = surface_tangent_frame(geom_n, in.geom_n, in.tangent, in.world, in.uv);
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
        attributes: &vertex_attr_array![0 => Float32x2, 1 => Float32x3, 2 => Float32x2, 3 => Float32x3, 4 => Float32x3, 5 => Float32x4, 6 => Float32x4],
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
                world: [if case.reverse_screen { -x } else { x }, y, 0.0],
                uv: {
                    let x = if case.reverse_screen { -x } else { x };
                    let [u, v] = if case.rotate_uv { [y, -x] } else { [x, y] };
                    [u * case.uv_scale[0], v * case.uv_scale[1]]
                },
                normal_map: case.normal,
                geom_n: case.geom_n,
                tangent: case.local_tangent,
                transform: case.transform,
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
                .chain(v.tangent)
                .chain(v.transform)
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
