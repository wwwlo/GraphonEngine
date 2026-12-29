//! Hardware oracle: never decode compressed pixels with the software codec under test.
use crate::texture_import::{
    apply_import_settings, build_gtex, load_material_asset_at, TextureSettings,
};
use graphon_render::resources::{FrameResources, TextureRole};
use graphon_render::textures::{TextureAsset, TextureLibrary};
use std::sync::Arc;
use wgpu::*;

// One real water normal block; replicated to exercise four discrete mip sizes.
const WATER_RG: [[u8; 2]; 16] = [
    [202, 132],
    [203, 148],
    [209, 144],
    [209, 142],
    [206, 130],
    [209, 105],
    [212, 118],
    [211, 120],
    [207, 137],
    [211, 114],
    [201, 83],
    [174, 75],
    [200, 135],
    [200, 114],
    [199, 92],
    [171, 73],
];

fn gpu() -> (Device, Queue) {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    println!("hardware oracle: {:?}", adapter.get_info());
    pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TEXTURE_COMPRESSION_BC,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap()
}

// Sample exactly the native descriptor's physical array layer, never a color preview or RGBA proxy.
fn read_mips(
    device: &Device,
    queue: &Queue,
    asset: TextureAsset,
    format: TextureFormat,
) -> Vec<[u8; 4]> {
    let colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let layer = data.push_asset(asset);
    let mut resources = FrameResources::new(
        device,
        TextureFormat::Bgra8UnormSrgb,
        (16, 16),
        (16, 16),
        Default::default(),
    );
    resources.ensure_textures(device, queue, &colors, &data);
    let loc = resources
        .native_texture_location(TextureRole::Data, layer)
        .expect("native BC resident");
    assert_eq!((loc.format, loc.mip_count), (format, 4));
    let src = format!(
        r#"
@group(0) @binding(0) var tex: texture_2d_array<f32>;
@group(0) @binding(1) var<storage, read_write> pixels: array<u32>;
@compute @workgroup_size(8,8,1) fn sample_mips(@builtin(global_invocation_id) id: vec3u) {{
    let side = 8u >> id.z;
    if (id.x >= side || id.y >= side) {{ return; }}
    let start = array<u32,4>(0u,64u,80u,84u)[id.z];
    pixels[start + id.y*side + id.x] = pack4x8unorm(textureLoad(tex, vec2i(id.xy), {layer}i, i32(id.z)));
}}
"#,
        layer = loc.layer
    );
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("BC native sample"),
        source: ShaderSource::Wgsl(src.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("sample_mips"),
        compilation_options: Default::default(),
        cache: None,
    });
    const SIZE: u64 = 85 * 4;
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: SIZE,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let staging = buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(
                    resources.native_texture_pool_view(loc.pool).unwrap(),
                ),
            },
            BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut p = encoder.begin_compute_pass(&Default::default());
        p.set_pipeline(&pipeline);
        p.set_bind_group(0, &group, &[]);
        p.dispatch_workgroups(1, 1, 4);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, SIZE);
    queue.submit([encoder.finish()]);
    let slice = staging.slice(..);
    slice.map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let view = slice.get_mapped_range().unwrap();
    view.chunks_exact(4)
        .map(|p| p.try_into().unwrap())
        .collect()
}

#[test]
#[ignore = "requires hardware Vulkan with BC texture support"]
fn production_bc_scalar_blocks_match_hardware_vulkan() {
    let (device, queue) = gpu();
    // The existing fixture owns (and deletes) a unique temporary root and its importer metadata.
    let panel = super::NormalImportPanel::new(true, 1.0, "none");
    let source = panel.root.join("water_gradient.png");
    let mut rgba = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            let [r, g] = WATER_RG[(y % 4) * 4 + x % 4];
            rgba.extend_from_slice(&[r, g, 225, g]);
        }
    }
    let mut png = png::Encoder::new(std::fs::File::create(&source).unwrap(), 8, 8);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    {
        let mut writer = png.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
    }
    for (preset, format, channels) in [
        ("ao", TextureFormat::Bc4RUnorm, &[0usize][..]),
        ("shading", TextureFormat::Bc3RgbaUnorm, &[3][..]),
        ("normal", TextureFormat::Bc5RgUnorm, &[0, 1][..]),
    ] {
        let mut settings = TextureSettings {
            preset: preset.into(),
            resolution: "original".into(),
            srgb: Some(false),
            quality: "none".into(),
            ..Default::default()
        };
        let raw = build_gtex(&source, &settings).unwrap();
        assert_eq!(raw.format, crate::tex_codec::GtexFormat::Rgba8);
        assert_eq!(&raw.levels[0].data, &rgba);
        // High retains native BC4/BC5; Shading High intentionally switches to BC7.
        let qualities: &[&str] = if preset == "shading" {
            &["normal"]
        } else {
            &["normal", "high"]
        };
        for &quality in qualities {
            settings.quality = quality.into();
            apply_import_settings(&source, "water_gradient.png", &settings).unwrap();
            let asset = load_material_asset_at("water_gradient.png", &source).unwrap();
            let gpu = read_mips(&device, &queue, asset.clone(), format);
            let mut index = 0;
            let mut worst = 0;
            for (mip, level) in raw.levels.iter().enumerate() {
                for (p, reference) in level.data.chunks_exact(4).enumerate() {
                    let sampled = gpu[index];
                    index += 1;
                    for &ch in channels {
                        let err = sampled[ch].abs_diff(reference[ch]);
                        worst = worst.max(err);
                        assert!(err<=8,"{preset} mip {mip} texel {p} channel {ch}: GPU {sampled:?}, reference {reference:?}");
                    }
                }
            }
            assert_eq!(index, 85);
            println!("{quality}/{format:?}: {index} hardware texels, max absolute channel error {worst}/255");
            if preset == "normal" && quality == "normal" {
                check_authored_endpoint_modes(&device, &queue, asset);
            }
        }
    }
}

// BC4/5 also allow external assets in the endpoint0 <= endpoint1 mode. Neither mode
// needs to be selected by our encoder in order for this oracle to exercise it.
fn check_authored_endpoint_modes(device: &Device, queue: &Queue, mut asset: TextureAsset) {
    // A 35-code span is divisible by 5 and 7 and does not amplify finite hardware interpolation-weight precision.
    const LO: [u8; 8] = [80, 115, 87, 94, 101, 108, 0, 255];
    const HI: [u8; 8] = [115, 80, 110, 105, 100, 95, 90, 85];
    // Encoded indices 0..7, 0..7 (3 bits per index, little endian).
    let mut block = [0u8; 16];
    block[..8].copy_from_slice(&[80, 115, 0x88, 0xc6, 0xfa, 0x88, 0xc6, 0xfa]);
    block[8..].copy_from_slice(&[115, 80, 0x88, 0xc6, 0xfa, 0x88, 0xc6, 0xfa]);
    for mip in &mut Arc::make_mut(asset.native.as_mut().unwrap()).mips {
        for bytes in mip.bytes.chunks_exact_mut(16) {
            bytes.copy_from_slice(&block);
        }
    }
    let pixels = read_mips(device, queue, asset, TextureFormat::Bc5RgUnorm);
    let mut i = 0;
    for side in [8, 4, 2, 1] {
        for y in 0..side {
            for x in 0..side {
                let idx = (y % 4 * 4 + x % 4) % 8;
                let [r, g, _, _] = pixels[i];
                i += 1;
                assert!(
                    r.abs_diff(LO[idx]) <= u8::from((2..=5).contains(&idx))
                        && g.abs_diff(HI[idx]) <= u8::from(idx >= 2),
                    "side={side} ({x},{y}) index={idx} got {r},{g}"
                );
            }
        }
    }
}
