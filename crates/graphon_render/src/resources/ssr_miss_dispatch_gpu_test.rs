use super::{IMAGE_WORKGROUP, SsrMissDispatch, TRACE_WORKGROUP, dispatch_limits};
use std::sync::mpsc;
use wgpu::*;

fn buffer(device: &Device, label: &str, size: u64, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

fn adapter() -> (Device, Queue) {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("Vulkan adapter");
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu, "{info:?}");
    println!("Actual SSR indirect validation: {info:?}");
    pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).expect("Vulkan device")
}

fn read(device: &Device, buffer: &Buffer) -> Vec<u32> {
    let (tx, rx) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let words = data
        .chunks_exact(4)
        .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
        .collect();
    drop(data);
    buffer.unmap();
    words
}

struct Consumer {
    pipeline: ComputePipeline,
    direct: ComputePipeline,
    layout: BindGroupLayout,
}

impl Consumer {
    fn new(device: &Device) -> Self {
        // Test the production entry, including slot flattening, actual list
        // access and decoded coord guard. Replace only ray shading with an
        // atomic per-pixel tally so duplicate/lost pixels cannot pass.
        let ssr = include_str!("../../../../shaders/ssr_fallback.wgsl");
        let (_, after) = ssr.split_once("@compute @workgroup_size(64)").unwrap();
        let (entry, _) = after.split_once("    let uv = ").unwrap();
        let src = format!(
            "
@group(0) @binding(0) var<storage, read_write> miss_list: array<atomic<u32>>;
@group(0) @binding(1) var g_depth: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> visits: array<atomic<u32>>;
@compute @workgroup_size(64){entry}
    atomicAdd(&visits[pix.y * dims.x + pix.x], 1u);
}}"
        );
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("SSR indirect consumer entry regression"),
            source: ShaderSource::Wgsl(src.into()),
        });
        let storage = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                storage(0),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage(2),
            ],
        });
        let layout_desc = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let create = |entry_point| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout_desc),
                module: &shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let pipeline = create("cs_fallback");
        let direct = create("cs_fallback_direct");
        Self {
            pipeline,
            direct,
            layout,
        }
    }
}

struct Fixture {
    mask: Texture,
    view: TextureView,
    list: Buffer,
    visits: Buffer,
    out: Buffer,
    consumer_group: BindGroup,
}

impl Fixture {
    fn new(device: &Device, consumer: &Consumer, [width, height]: [u32; 2], capacity: u32) -> Self {
        let mask = device.create_texture(&TextureDescriptor {
            label: Some("SSR mask fixture"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = mask.create_view(&Default::default());
        let list = buffer(
            device,
            "SSR test compacted list",
            4 * (1 + u64::from(capacity)),
            BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        );
        let visit_bytes = 4 * u64::from(width) * u64::from(height);
        let visits = buffer(
            device,
            "SSR test per-pixel visits",
            visit_bytes,
            BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        );
        let out = buffer(
            device,
            "SSR test readback",
            16 + visit_bytes,
            BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        );
        let consumer_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("SSR consumer with no args storage binding"),
            layout: &consumer.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: list.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: visits.as_entire_binding(),
                },
            ],
        });
        Self {
            mask,
            view,
            list,
            visits,
            out,
            consumer_group,
        }
    }

    fn trace(
        &self,
        device: &Device,
        queue: &Queue,
        producers: &SsrMissDispatch,
        consumer: &Consumer,
        mask: &[u8],
        poison_first_slot: bool,
    ) -> Vec<u32> {
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.mask,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            mask,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.mask.width()),
                rows_per_image: Some(self.mask.height()),
            },
            self.mask.size(),
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&self.visits, 0, None);
        let (w, h) = (self.mask.width(), self.mask.height());
        for (pipeline, x, y) in [
            (&producers.zero, 1, 1),
            (
                &producers.compact,
                w.div_ceil(IMAGE_WORKGROUP),
                h.div_ceil(IMAGE_WORKGROUP),
            ),
        ] {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &producers.group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        if poison_first_slot {
            let poison = buffer(
                device,
                "out-of-bounds test pixel",
                4,
                BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            );
            queue.write_buffer(&poison, 0, &0xffff_ffffu32.to_le_bytes());
            encoder.copy_buffer_to_buffer(&poison, 0, &self.list, 4, 4);
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            if let Some(args) = &producers.args {
                pass.set_pipeline(&consumer.pipeline);
                pass.set_bind_group(0, &self.consumer_group, &[]);
                pass.dispatch_workgroups_indirect(args, 0);
            } else {
                pass.set_pipeline(&consumer.direct);
                pass.set_bind_group(0, &self.consumer_group, &[]);
                pass.dispatch_workgroups(
                    w.div_ceil(IMAGE_WORKGROUP),
                    h.div_ceil(IMAGE_WORKGROUP),
                    1,
                );
            }
        }
        encoder.copy_buffer_to_buffer(&self.list, 0, &self.out, 0, 4);
        if let Some(args) = &producers.args {
            encoder.copy_buffer_to_buffer(args, 0, &self.out, 4, 12);
        }
        encoder.copy_buffer_to_buffer(&self.visits, 0, &self.out, 16, self.visits.size());
        queue.submit([encoder.finish()]);
        read(device, &self.out)
    }
}

fn expected_args(device: &Device, valid: u32) -> [u32; 3] {
    let groups = valid.div_ceil(TRACE_WORKGROUP as u32);
    let (row, cap) = dispatch_limits(&device.limits());
    assert!(valid <= cap);
    [groups.min(row), groups.div_ceil(row).max(1), 1]
}

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn actual_vulkan_indirect_handles_zero_tails_odd_extent_overflow_and_resize() {
    let (device, queue) = adapter();
    let consumer = Consumer::new(&device);
    let odd = Fixture::new(&device, &consumer, [13, 7], 91);
    let mut p = SsrMissDispatch::new(&device, &odd.view, &odd.list, true);

    let direct = SsrMissDispatch::new(&device, &odd.view, &odd.list, false);
    assert!(
        direct.args.is_none(),
        "direct path must not allocate an argument buffer"
    );
    let checked = odd.trace(&device, &queue, &direct, &consumer, &[255; 91], false);
    assert_eq!(checked[0], 91, "direct must fix the old padded-lane alias");
    assert!(checked[4..].iter().all(|&seen| seen == 1));

    // Dense then empty with the same storage catches stale argument resets.
    for count in [0, 1, 63, 64, 65, 91, 0] {
        let mask: Vec<u8> = (0..91)
            .map(|i| if (i * 17) % 91 < count { 255 } else { 0 })
            .collect();
        let result = odd.trace(&device, &queue, &p, &consumer, &mask, false);
        assert_eq!(result[0], count);
        assert_eq!(result[1..4], expected_args(&device, count));
        assert!(
            result[4..]
                .iter()
                .zip(mask)
                .all(|(&seen, m)| seen == u32::from(m != 0))
        );
        println!("13x7 count {count}: {:?}", &result[1..4]);
    }

    let odd = Fixture::new(&device, &consumer, [9, 7], 15);
    p.rebind(&device, &odd.view, &odd.list);
    let result = odd.trace(&device, &queue, &p, &consumer, &[255; 63], false);
    assert_eq!(result[0], 63);
    assert_eq!(result[1..4], expected_args(&device, 15));
    assert_eq!(result[4..].iter().copied().sum::<u32>(), 15);
    assert!(result[4..].iter().all(|&seen| seen <= 1));
    let mut mask = [0; 63];
    mask[0] = 255;
    let poisoned = odd.trace(&device, &queue, &p, &consumer, &mask, true);
    assert_eq!(poisoned[0], 1);
    assert_eq!(poisoned[1..4], expected_args(&device, 1));
    assert!(poisoned[4..].iter().all(|&seen| seen == 0));

    let side = 2049u32;
    let count = side * side;
    assert!(count.div_ceil(TRACE_WORKGROUP as u32) > 65_535);
    let large = Fixture::new(&device, &consumer, [side, side], count);
    p.rebind(&device, &large.view, &large.list);
    let result = large.trace(
        &device,
        &queue,
        &p,
        &consumer,
        &vec![255; count as usize],
        false,
    );
    assert_eq!(result[0], count);
    assert_eq!(result[1..4], expected_args(&device, count));
    assert!(result[4..].iter().all(|&seen| seen == 1));
    println!("{side}x{side} count {count}: {:?}", &result[1..4]);
}
