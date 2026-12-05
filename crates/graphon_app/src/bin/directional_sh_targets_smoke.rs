//! Stage 2 GPU smoke: actual renderer resource lifecycle, four signed MRT
//! outputs, exact copies, metadata, history reset and odd-sized readback.
//! Run: cargo run -p graphon_app --bin directional_sh_targets_smoke

use graphon_render::passes::gbuffer::NormalsMode;
use graphon_render::resources::directional_sh::{
    create_directional_sh_pipeline, DirectionalShResources, DirectionalShSet as Set,
    GI_SH_COEFFICIENTS, GI_SH_FORMAT,
};
use graphon_render::resources::FrameResources;
use wgpu::{Color, LoadOp};

const FILL: &str = r#"
@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let positions = array<vec2f, 3>(vec2f(-1.0,-3.0), vec2f(3.0,1.0), vec2f(-1.0,1.0));
    return vec4f(positions[vi], 0.0, 1.0);
}
@fragment
fn fs_fill(@builtin(position) pos: vec4f) -> GiShMrt {
    let sign = select(1.0, -1.0, (u32(pos.x) + 2u * u32(pos.y)) % 3u == 1u);
    let sh = ShL1Irradiance(array<vec3f,4>(
        vec3f(1,-2,4) * sign,
        vec3f(-0.5,2,-4) * sign,
        vec3f(8,-16,0.25) * sign,
        vec3f(-32,0.125,64) * sign,
    ));
    let packed = gi_sh_pack(sh, 8.0, 0.5);
    return gi_sh_pack(gi_sh_unpack(packed), packed.l00.a, packed.l1_y.a);
}
"#;

// Exactly representable IEEE binary16 values, including negative coefficients.
const EXPECTED: [[u16; 4]; 4] = [
    [0x3c00, 0xc000, 0x4400, 0x4800],
    [0xb800, 0x4000, 0xc400, 0x3800],
    [0x4800, 0xcc00, 0x3400, 0],
    [0xd000, 0x3000, 0x5400, 0],
];

fn assert_set(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    sh: &DirectionalShResources,
    set: Set,
    zero: bool,
) {
    let (width, height) = sh.size();
    let row = (width * 8).div_ceil(256) * 256;
    let plane = u64::from(row) * u64::from(height);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("directional SH readback"),
        size: plane * GI_SH_COEFFICIENTS as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    for (i, tex) in sh.set(set).textures().iter().enumerate() {
        assert_eq!(tex.format(), GI_SH_FORMAT);
        assert_eq!((tex.width(), tex.height()), sh.size());
        assert_eq!(tex.mip_level_count(), 1);
        assert_eq!(tex.sample_count(), 1);
        assert!(tex.usage().contains(
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
        ));
        encoder.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: plane * i as u64,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("GPU poll");
    rx.recv().expect("map callback").expect("map readback");
    let bytes = buf.slice(..).get_mapped_range().expect("mapped range");
    for (i, expected) in EXPECTED.iter().enumerate() {
        for y in 0..height {
            for x in 0..width {
                for (channel, bits) in expected.iter().copied().enumerate() {
                    let offset =
                        (plane * i as u64 + u64::from(y * row + x * 8)) as usize + channel * 2;
                    let actual = u16::from_ne_bytes(bytes[offset..offset + 2].try_into().unwrap());
                    let sign = if channel < 3 && (x + 2 * y) % 3 == 1 {
                        0x8000
                    } else {
                        0
                    };
                    let want = if zero { 0 } else { bits ^ sign };
                    assert_eq!(
                        actual, want,
                        "{set:?} coeff {i} ({x},{y}) channel {channel}"
                    );
                }
            }
        }
    }
    drop(bytes);
    buf.unmap();
}

fn fill_and_copy(device: &wgpu::Device, queue: &wgpu::Queue, sh: &DirectionalShResources) {
    let source = include_str!("../../../../shaders/gi_sh_mrt.wgsl").replace(
        "#import \"spherical_harmonics.wgsl\"",
        include_str!("../../../../shaders/spherical_harmonics.wgsl"),
    ) + FILL;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("directional SH fill test"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = create_directional_sh_pipeline(device, "SH fill", &module, "fs_fill", &[]);
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let attachments = sh
            .set(Set::Current)
            .attachments(LoadOp::Clear(Color::TRANSPARENT));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("directional SH fill"),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    assert!(sh.copy(&mut encoder, Set::Current, Set::Current).is_err());
    sh.copy(&mut encoder, Set::Current, Set::History).unwrap();
    sh.copy(&mut encoder, Set::History, Set::Filtered).unwrap();
    queue.submit([encoder.finish()]);
    for set in Set::ALL {
        assert_set(device, queue, sh, set, false);
    }
}

fn main() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("directional SH targets smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    let internal = (64, 64);
    let full = (131, 69);
    let mut frame = FrameResources::new(
        &device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        internal,
        full,
        NormalsMode::default(),
    );
    assert!(
        frame.rt.directional_sh().is_none(),
        "RGB must not allocate SH"
    );
    let sh = frame
        .rt
        .ensure_directional_sh(&device)
        .expect("allocate SH");
    assert_eq!(sh.size(), (32, 17));
    assert_eq!(sh.texture_bytes(), 32 * 17 * 96);
    for set in Set::ALL {
        assert_set(&device, &queue, sh, set, true);
    }
    fill_and_copy(&device, &queue, sh);
    println!("signed MRT, coefficient order, metadata, full coverage and copies: PASS");
    let sh = frame.rt.ensure_directional_sh(&device).unwrap();
    // A second ensure must retain the existing textures and their contents.
    assert_set(&device, &queue, sh, Set::History, false);
    let mut encoder = device.create_command_encoder(&Default::default());
    sh.clear(&mut encoder, Set::History);
    queue.submit([encoder.finish()]);
    assert_set(&device, &queue, sh, Set::History, true);
    assert_set(&device, &queue, sh, Set::Current, false);
    assert_set(&device, &queue, sh, Set::Filtered, false);
    println!("allocation reuse and isolated zero-history clear: PASS");

    // Rebuild must track full dimensions (not internal), and reset old data.
    assert!(frame.ensure_size(&device, (80, 72), (143, 83)));
    let sh = frame
        .rt
        .directional_sh()
        .expect("SH survives resize opt-in");
    assert_eq!(sh.size(), (35, 20));
    assert_eq!(sh.texture_bytes(), 35 * 20 * 96);
    for set in Set::ALL {
        assert_set(&device, &queue, sh, set, true);
    }
    fill_and_copy(&device, &queue, sh);
    println!("resize, invalidation and padded rows: PASS");

    frame.rt.release_directional_sh();
    assert!(frame.rt.directional_sh().is_none());
    assert!(frame.ensure_size(&device, internal, full));
    assert!(frame.rt.directional_sh().is_none());
    let sh = frame.rt.ensure_directional_sh(&device).unwrap();
    for set in Set::ALL {
        assert_set(&device, &queue, sh, set, true);
    }
    println!("disable/re-enable without stale history: PASS");
    println!("Directional SH GPU targets smoke: PASS");
}
