//! Numeric, headless acceptance of the production SPOM kernel on a physical GPU.
//! Pixel data comes through the real native resource lowering, not a mock sampler.
use super::{native_material_source, NativeMaterialPass};
use crate::{
    resources::{physical_texture_pools::TextureRole, FrameResources},
    textures::{
        NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureAsset, TextureLibrary,
    },
};
use wgpu::*;

const CASES: u32 = 20;
const CELL: u32 = 16;
const COMPONENTS: u32 = 4;
const RGBA_BYTES: u32 = 4 * COMPONENTS;
const ROW: u32 = CELL * CASES * RGBA_BYTES; // multiple of COPY_BYTES_PER_ROW_ALIGNMENT

fn atlas(srgb: bool) -> TextureAsset {
    let mut bytes = Vec::new();
    for y in 0..64 {
        for x in 0..64 {
            let r = match y / 16 {
                0 => 192,
                1 => ((0.25 + 0.5 * (x as f32 + 0.5) / 64.) * 255.).round() as u8,
                2 if (24..39).contains(&x) => 232,
                2 => 24,
                _ => 5,
            };
            bytes.extend_from_slice(&[r, 0, 0, 51]);
        }
    }
    TextureAsset::encoded(
        "spom-oracle".into(),
        NativeTexturePayload {
            format: NativeTextureFormat::Rgba8,
            srgb,
            mips: vec![NativeTextureMip {
                width: 64,
                height: 64,
                bytes,
            }],
        },
        |_| panic!("SPOM fixture unexpectedly decompressed/converted on CPU"),
    )
    .unwrap()
}

fn read_cases(device: &Device, queue: &Queue) -> Vec<[f32; 6]> {
    let mut res = FrameResources::new(
        device,
        TextureFormat::Bgra8UnormSrgb,
        (64, 64),
        (64, 64),
        Default::default(),
    );
    let mut data = TextureLibrary::with_white_layer();
    let mut colors = TextureLibrary::with_white_layer();
    let data_id = data.push_asset(atlas(false));
    let color_id = colors.push_asset(atlas(true));
    res.ensure_textures(device, queue, &colors, &data);
    for (role, id) in [(TextureRole::Color, color_id), (TextureRole::Data, data_id)] {
        assert_ne!(
            res.gpu_texture_descriptor(role, id).unwrap().slot_plus_one,
            0,
            "physical pool not resident"
        );
    }
    let harness = include_str!("../../../tests/spom_oracle.wgsl")
        .replace("DATA_ID", &format!("{data_id}u"))
        .replace("COLOR_ID", &format!("{color_id}u"));
    let source = format!(
        "{}\n{}\n{harness}",
        include_str!("../../../../../shaders/sg_texture_ref.wgsl"),
        include_str!("../../../../../shaders/sg_spom.wgsl")
    );
    let lowered = native_material_source(device, source, NativeMaterialPass::Frame);
    assert!(
        lowered.contains("graphon_checked_sample_grad("),
        "missing runtime lowering"
    );
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("SPOM hardware oracle"),
        source: ShaderSource::Wgsl(lowered.into()),
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("SPOM native fragment readback"),
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[
                Some(TextureFormat::Rgba32Float.into()),
                Some(TextureFormat::Rgba32Float.into()),
            ],
        }),
        multiview_mask: None,
        cache: None,
    });
    let sm = device.create_sampler(&SamplerDescriptor {
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        ..Default::default()
    });
    let table = &res.gpu_texture_descriptors;
    let mut entries = vec![
        BindGroupEntry {
            binding: 4,
            resource: BindingResource::Sampler(&sm),
        },
        BindGroupEntry {
            binding: 8,
            resource: BindingResource::TextureView(table.pool_view(TextureRole::Color)),
        },
        BindGroupEntry {
            binding: 9,
            resource: BindingResource::TextureView(table.pool_view(TextureRole::Data)),
        },
    ];
    entries.extend(table.material_bindings(8));
    let bg = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let size = Extent3d {
        width: CELL * CASES,
        height: CELL,
        depth_or_array_layers: 1,
    };
    let images = [0, 1].map(|_| {
        device.create_texture(&TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba32Float,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    });
    let views = images
        .each_ref()
        .map(|t| t.create_view(&Default::default()));
    let plane = u64::from(ROW * CELL);
    let readback = device.create_buffer(&BufferDescriptor {
        label: None,
        size: plane * 2,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let attachments = views.each_ref().map(|view| {
            Some(RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })
        });
        let mut pass = enc.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }
    for (i, tex) in images.iter().enumerate() {
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: i as u64 * plane,
                    bytes_per_row: Some(ROW),
                    rows_per_image: None,
                },
            },
            size,
        );
    }
    queue.submit([enc.finish()]);
    let (send, recv) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(MapMode::Read, move |r| send.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    recv.recv().unwrap().unwrap();
    let bytes = readback.slice(..).get_mapped_range().unwrap();
    (0..CASES)
        .map(|i| {
            let at = (ROW * (CELL / 2) + RGBA_BYTES * (i * CELL + CELL / 2)) as usize;
            let load = |o: usize| f32::from_le_bytes(bytes[at + o..at + o + 4].try_into().unwrap());
            assert_eq!(load(plane as usize + 12), 1., "case {i} not rasterized");
            [
                load(0),
                load(4),
                load(8),
                load(12),
                load(plane as usize),
                load(plane as usize + 4),
            ]
        })
        .collect()
}

#[test]
#[ignore = "requires a hardware Vulkan adapter with material descriptor tables"]
fn spom_native_geometry_shadow_clip_and_generation_gpu() {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let adapter = pollster::block_on(Instance::new(desc).request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!("SPOM hardware_gpu=true adapter={info:?}");
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    assert!(super::supports_native_material_sampling(&device));
    let rows = read_cases(&device, &queue);
    let hi = 192. / 255.;
    let lo = 24. / 255.;
    let bottom = 5. / 255.;
    // Closed-form ray/plane and ray/linear-ramp intersections; independent of
    // layer count, refinement, UV dual-basis implementation and GPU shader code.
    let solve = |u: f32, factor: f32, slope: f32| (u - factor * 0.25) / (1. - factor * slope);
    let ramp = solve(0.25, 0.15, 0.5);
    let tiled = solve(0.35, 0.15, 1.);
    let flat = [0.25, 0.5, 0.5, 0., 1., 1.];
    let mk = |u: f32, h: f32, ray: f32, coverage: f32, vis: f32| {
        [u, 0.5, 1. - h, (0.5 - h) * ray, coverage, vis]
    };
    let u = 0.25 + (hi - 0.5) * 0.15;
    let expected = [
        mk(u, hi, 0.25, 1., 1.),
        mk(ramp, 0.25 + 0.5 * ramp, 0.25, 1., 1.),
        mk(0.25 - (hi - 0.5) * 0.15, hi, 0.25, 1., 1.),
        mk(0.25 + (hi - 0.5) * 2., hi, 2., 1., 1.),
        flat,
        flat,
        flat,
        mk(u + 0.74, hi, 0.25, 0., 1.),
        mk(u + 0.74, hi, 0.25, 1., 1.),
        mk(u, hi, 0.25, 1., 1.),
        mk(0.30, lo, 0.24, 1., 0.25),
        mk(0.30, lo, 0.24, 1., 1.),
        mk(0.25 + (bottom - 0.5) * 2. / 1.0012492, bottom, 2., 1., 1.),
        mk(0.25 + (bottom - 0.5) * 2. / 1.0012492, bottom, 2., 0., 1.),
        mk(0.25 + (0.2 - 0.5) * 0.15, 0.2, 0.25, 1., 1.),
        mk(0.25 + (hi - 0.5) * 0.075, hi, 0.25, 1., 1.),
        flat,
        flat,
        mk(tiled, 0.25 + tiled, 0.25, 1., 1.),
        mk(0.30, lo, 0.24, 1., 1.),
    ];
    for (i, (actual, want)) in rows.into_iter().zip(expected).enumerate() {
        eprintln!(
            "SPOM case {i}: uv/depth/offset/coverage/visibility={actual:?} expected={want:?}"
        );
        for (c, (&a, &b)) in actual.iter().zip(&want).enumerate() {
            let tolerance = if c < 4 { 0.003 } else { 1e-6 };
            assert!(
                (a - b).abs() < tolerance,
                "SPOM case {i}, component {c}: {a} not within {tolerance} of {b}"
            );
        }
    }
}
