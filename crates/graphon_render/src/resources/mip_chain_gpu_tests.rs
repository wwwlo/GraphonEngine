use wgpu::*;

use super::{MipLabels, MipPassLayout};
use crate::resources::{
    depth_bounds::{BoundsPipelines, DepthBounds},
    occlusion_hiz::OcclusionHiZ,
};

const LABELS: MipLabels = MipLabels {
    chain: "min max depth bounds",
    seed: "depth bounds mip",
    down: "depth bounds mip",
};

fn patterned_depth(device: &Device, queue: &Queue, (width, height): (u32, u32)) -> Texture {
    let source = device.create_texture(&TextureDescriptor {
        label: Some("odd mip acceptance input"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Depth32Float,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = source.create_view(&Default::default());
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("odd mip acceptance pattern"),
        source: ShaderSource::Wgsl(
            r#"
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(p[i], 0.0, 1.0);
}
@fragment fn fs(@builtin(position) p: vec4f) -> @builtin(frag_depth) f32 {
    let x = u32(p.x);
    let y = u32(p.y);
    return f32((x * 113u + y * 251u + x * y * 7u) & 2047u) / 2048.0;
}
"#
            .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("odd mip acceptance pattern"),
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: Some(DepthStencilState {
            format: TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &view,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.0),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    source
}

fn read_mips(device: &Device, queue: &Queue, texture: &Texture, stride: u32) -> Vec<Vec<u8>> {
    let mut encoder = device.create_command_encoder(&Default::default());
    let staging: Vec<_> = (0..texture.mip_level_count())
        .map(|level| {
            let width = (texture.width() >> level).max(1);
            let height = (texture.height() >> level).max(1);
            let row = width * stride;
            let padded = row.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = device.create_buffer(&BufferDescriptor {
                label: Some("mip parity readback"),
                size: u64::from(padded) * u64::from(height),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture,
                    mip_level: level,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(height),
                    },
                },
                Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            (buffer, row as usize, padded as usize)
        })
        .collect();
    queue.submit([encoder.finish()]);
    staging
        .into_iter()
        .map(|(buffer, row, padded)| {
            let (send, receive) = std::sync::mpsc::channel();
            buffer
                .slice(..)
                .map_async(MapMode::Read, move |status| send.send(status).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            receive.recv().unwrap().unwrap();
            let mapped = buffer.slice(..).get_mapped_range().unwrap();
            mapped
                .chunks_exact(padded)
                .flat_map(|bytes| bytes[..row].iter().copied())
                .collect()
        })
        .collect()
}

fn compare_mips(device: &Device, queue: &Queue, a: &Texture, b: &Texture, stride: u32, name: &str) {
    let a = read_mips(device, queue, a, stride);
    let b = read_mips(device, queue, b, stride);
    assert_eq!(a.len(), b.len());
    let total: usize = a.iter().map(Vec::len).sum();
    assert!(a[0]
        .windows(4)
        .any(|p| p == (113.0_f32 / 2048.0).to_le_bytes()));
    for (i, (a, b)) in a.iter().zip(&b).enumerate() {
        assert!(a == b, "{name} mip {i} differs");
    }
    println!("{name}: {} mips / {total} bytes bit exact", a.len());
}

#[test]
#[ignore = "requires a Vulkan device with inside-pass timestamps"]
fn batched_depth_pyramids_match_every_mip_on_vulkan() {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("Vulkan adapter");
    let features = Features::TIMESTAMP_QUERY | Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .expect("Vulkan inside-pass timestamps");
    println!("{:?}", adapter.get_info());
    let size = (1553, 843);
    let depth = patterned_depth(&device, &queue, size);
    let view = depth.create_view(&Default::default());
    let max = OcclusionHiZ::new(&device, size, &view);
    let max_batched = OcclusionHiZ::new(&device, size, &view);
    let bounds = DepthBounds::new(&device, size);
    let bounds_batched = DepthBounds::new(&device, size);
    let pipes = BoundsPipelines::new(&device);
    let bounds_groups = pipes.groups(&device, &bounds, &view);
    let batched_groups = pipes.groups(&device, &bounds_batched, &view);
    let query_count = max.levels() as u32 * 2;
    let query = device.create_query_set(&QuerySetDescriptor {
        label: Some("batched max pyramid timestamps"),
        ty: QueryType::Timestamp,
        count: query_count,
    });
    let query_bytes = u64::from(query_count) * 8;
    let resolve = device.create_buffer(&BufferDescriptor {
        label: Some("batched max pyramid timestamp resolve"),
        size: query_bytes,
        usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let result = device.create_buffer(&BufferDescriptor {
        label: Some("batched max pyramid timestamp map"),
        size: query_bytes,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&Default::default());
    max.run(&mut encoder, std::iter::empty(), MipPassLayout::Separate);
    max_batched.run(
        &mut encoder,
        (0..max.levels() as u32).map(|i| {
            Some(ComputePassTimestampWrites {
                query_set: &query,
                beginning_of_pass_write_index: Some(i * 2),
                end_of_pass_write_index: Some(i * 2 + 1),
            })
        }),
        MipPassLayout::Batched,
    );
    pipes.mip_chain(&bounds_groups, bounds.size).encode(
        &mut encoder,
        LABELS,
        std::iter::empty(),
        MipPassLayout::Separate,
    );
    pipes
        .mip_chain(&batched_groups, bounds_batched.size)
        .encode(
            &mut encoder,
            LABELS,
            std::iter::empty(),
            MipPassLayout::Batched,
        );
    encoder.resolve_query_set(&query, 0..query_count, &resolve, 0);
    encoder.copy_buffer_to_buffer(&resolve, 0, &result, 0, query_bytes);
    queue.submit([encoder.finish()]);

    let (send, receive) = std::sync::mpsc::channel();
    result
        .slice(..)
        .map_async(MapMode::Read, move |status| send.send(status).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    receive.recv().unwrap().unwrap();
    let mapped = result.slice(..).get_mapped_range().unwrap();
    for pair in mapped.chunks_exact(16) {
        let begin = u64::from_le_bytes(pair[..8].try_into().unwrap());
        let end = u64::from_le_bytes(pair[8..].try_into().unwrap());
        assert!(
            end >= begin && begin != 0,
            "missing or reversed mip timestamp pair"
        );
    }
    compare_mips(
        &device,
        &queue,
        max.texture(),
        max_batched.texture(),
        4,
        "odd R32Float MAX",
    );
    compare_mips(
        &device,
        &queue,
        bounds.texture(),
        bounds_batched.texture(),
        8,
        "padded RG32Float min/max",
    );
}

#[test]
#[ignore = "requires a Vulkan device with base timestamps"]
fn timed_mip_chain_falls_back_without_inside_pass_capability() {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("Vulkan adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))
    .expect("Vulkan base timestamps");
    let size = (13, 9);
    let depth = patterned_depth(&device, &queue, size);
    let view = depth.create_view(&Default::default());
    let timed = OcclusionHiZ::new(&device, size, &view);
    let untimed = OcclusionHiZ::new(&device, size, &view);
    let timer = crate::gpu_timer::GpuTimer::new(&device);
    let query = timer.frame_view();
    assert!(!query.supports_inside_passes);
    let layout = MipPassLayout::for_timer(Some(query));
    assert_eq!(layout, MipPassLayout::Separate);
    let mut encoder = device.create_command_encoder(&Default::default());
    timed.run(
        &mut encoder,
        (0..timed.levels() as u32).map(|i| {
            Some(ComputePassTimestampWrites {
                query_set: query.query_set,
                beginning_of_pass_write_index: Some(i * 2),
                end_of_pass_write_index: Some(i * 2 + 1),
            })
        }),
        layout,
    );
    untimed.run(&mut encoder, std::iter::empty(), MipPassLayout::Batched);
    queue.submit([encoder.finish()]);
    compare_mips(
        &device,
        &queue,
        timed.texture(),
        untimed.texture(),
        4,
        "base timestamp fallback",
    );
}
