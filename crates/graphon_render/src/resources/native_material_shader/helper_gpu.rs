//! Production descriptor layout, shader lowering and GPU readback through
//! nested user helpers. All three globals use the same WGSL image type.
use super::{native_material_source, NativeMaterialPass};
use crate::{
    resources::{physical_texture_pools::TextureRole, FrameResources},
    textures::TextureLibrary,
};
use wgpu::*;

#[test]
#[ignore = "requires hardware GPU with fixed native material slots"]
fn universal_material_helper_native_pixels_gpu() {
    let (device, queue) = {
        let adapter =
            pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
                power_preference: PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                ..Default::default()
            }))
            .expect("GPU adapter");
        assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
        eprintln!("hardware_gpu=true adapter={:?}", adapter.get_info().name);
        pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("hardware device")
    };
    assert!(super::supports_native_material_sampling(&device));
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (64, 64),
        (64, 64),
        crate::passes::gbuffer::NormalsMode::default(),
    );
    let mut colors = TextureLibrary::with_white_layer();
    let mut masks = TextureLibrary::with_white_layer();
    let color = colors.push("helper-red".into(), &[255, 0, 0, 255], 1, 1);
    let data = masks.push("helper-green".into(), &[0, 255, 0, 255], 1, 1);
    assert_eq!(color, data);
    res.ensure_textures(&device, &queue, &colors, &masks);
    for role in [TextureRole::Color, TextureRole::Data] {
        assert_ne!(
            res.gpu_texture_descriptor(role, color)
                .unwrap()
                .slot_plus_one,
            0,
            "test requires native residency"
        );
    }
    let extent = Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: color + 1,
    };
    let plain = device.create_texture(&TextureDescriptor {
        label: Some("ordinary image, not a material descriptor"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let pixels = [0u8, 0, 255, 255].repeat((color + 1) as usize);
    queue.write_texture(
        plain.as_image_copy(),
        &pixels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        extent,
    );
    let plain_view = plain.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&SamplerDescriptor::default());
    let output = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 48,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 48,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let shader = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(1) @binding(0) var<storage,read_write> output:array<vec4f,3>;
@group(1) @binding(1) var ordinary:texture_2d_array<f32>;
fn pixel(a:texture_2d_array<f32>, b:texture_2d_array<f32>, i:i32)->vec4f {
    return 0.25*textureLoad(a,vec2i(0),i,0) + 0.75*textureSampleLevel(b,sm,vec2f(0.5),i,0.);
}
fn relay(a:texture_2d_array<f32>, b:texture_2d_array<f32>, i:i32)->vec4f {
    return pixel(a,b,i);
}
@compute @workgroup_size(1) fn cs() {
    output[0]=relay(colors,masks,LOGICAL_ID);
    output[1]=relay(masks,ordinary,LOGICAL_ID);
    output[2]=relay(ordinary,ordinary,LOGICAL_ID);
}
"#
    .replace("LOGICAL_ID", &color.to_string());
    let source = native_material_source(&device, shader, NativeMaterialPass::Frame);
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("nested material helper roles"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("cs"),
        compilation_options: Default::default(),
        cache: None,
    });
    let table = &res.gpu_texture_descriptors;
    let mut entries = vec![
        BindGroupEntry {
            binding: 4,
            resource: BindingResource::Sampler(&sampler),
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
    let material = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let aux = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: output.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&plain_view),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: None,
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &material, &[]);
        pass.set_bind_group(1, &aux, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 48);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (send, recv) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |r| send.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    recv.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let floats: Vec<_> = mapped
        .chunks_exact(4)
        .map(|p| f32::from_le_bytes(p.try_into().unwrap()))
        .collect();
    let expected = [0.25, 0.75, 0., 1., 0., 0.25, 0.75, 1., 0., 0., 1., 1.];
    eprintln!("helper GPU readback={floats:?}");
    assert!(floats
        .iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() < 0.0001));
    drop(mapped);
    readback.unmap();
}
