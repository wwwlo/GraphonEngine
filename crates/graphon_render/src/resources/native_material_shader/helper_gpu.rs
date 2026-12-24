//! Production descriptor layout, shader lowering and GPU readback through
//! nested user helpers. All three globals use the same WGSL image type.
use super::{native_material_source, NativeMaterialPass};
use crate::{
    resources::{physical_texture_pools::TextureRole, FrameResources},
    textures::TextureLibrary,
};
use wgpu::*;

#[test]
fn p0_typed_material_marker_must_not_lower_to_an_unchecked_array() {
    let shader = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
fn sg_resource_valid_2d(h: vec4u) -> bool { return false; }
@compute @workgroup_size(1) fn cs() { let v = sg_resource_valid_2d(vec4u(2,0,9,1)); }
"#;
    let (source, _, _) =
        super::lower_material(shader, NativeMaterialPass::Frame, Some(8), true, 2).unwrap();
    assert!(
        source.contains("let v = graphon_checked_valid_2d("),
        "P0: expected a checked resource call in the real lowered shader"
    );
}

#[test]
#[ignore = "requires hardware GPU and fixed material slots"]
fn p0_typed_material_generation_aba_gpu() {
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    eprintln!("hardware_gpu=true {}", adapter.get_info().name);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    assert!(super::supports_native_material_sampling(&device));
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (64, 64),
        (64, 64),
        Default::default(),
    );
    let mut colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    data.push("p0-pad".into(), &[255, 0, 0, 255], 1, 1);
    let mask = data.push("p0-mask".into(), &[0, 255, 0, 255], 1, 1);
    assert_eq!(mask, 3);
    assert!(data.set_native_rgba_enabled(mask, false));
    let id = colors.push("p0-a".into(), &[255, 0, 0, 255], 1, 1);
    let generation = colors.generation(id as usize);
    res.ensure_textures(&device, &queue, &colors, &data);
    let shader = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;
@group(1) @binding(0) var<storage,read_write> output:array<vec4f,3>;
fn sg_resource_sample_level(h:vec4u,s:sampler,uv:vec2f,lod:f32)->vec4f { return vec4f(1,0,1,1); }
fn relay(h:vec4u)->vec4f { return sg_resource_sample_level(h,sm,vec2f(.5),0.); }
@compute @workgroup_size(1) fn cs() {
   output[0]=relay(vec4u(ID,0,LO,HI));
   output[1]=relay(vec4u(ID,0,LO,HI ^ 1u));
   output[2]=relay(vec4u(0xffffffffu,0,LO,HI));
}
"#;
    let compile = |g: u64| {
        sample_pipeline(
            &device,
            shader
                .replace("ID", &format!("{id}u"))
                .replace("LO", &format!("{}u", g as u32))
                .replace("HI", &format!("{}u", g >> 32)),
        )
    };
    let sampler = device.create_sampler(&Default::default());
    let read = |r: &FrameResources, p: &ComputePipeline| {
        sample_on_pipeline(&device, &queue, r, &sampler, None, p, 3)
    };
    let red = [1., 0., 0., 1.];
    let blue = [0., 0., 1., 1.];
    let missing = [1., 0., 1., 1.];
    let a = compile(generation);
    let first = read(&res, &a);
    assert_eq!(first, [red, missing, missing].concat());
    assert_eq!(
        colors.retire_unused(&Default::default(), &Default::default()),
        1
    );
    let b = colors.push("p0-b".into(), &[0, 0, 255, 255], 1, 1);
    assert_eq!(id, b);
    res.upload_texture_layers_subset(&device, &queue, &colors, &data, &[b as usize], &[]);
    let fresh = compile(colors.generation(b as usize));
    assert_eq!(read(&res, &a), [missing; 3].concat());
    assert_eq!(read(&res, &fresh), [blue, missing, missing].concat());

    // Odd address in the Data generation table, indexed fallback, and a
    // dynamic lookup through the same helpers injected for a real .gsf.
    let dynamic = sample_pipeline(
        &device,
        format!(
            "{}\n{}",
            include_str!("../../../../../shaders/sg_texture_ref.wgsl"),
            r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;
@group(1) @binding(0) var<storage, read_write> output: array<vec4f,3>;
fn pass_ref(h: SgTexture2DRef) -> SgTexture2DRef { return h; }
@compute @workgroup_size(1) fn cs() {
    let h = pass_ref(sg_resource_ref_2d(3u,1u));
    output[0] = sg_resource_sample_grad(h,sm,vec2f(.5),vec2f(0),vec2f(0));
    output[1] = sg_resource_sample_level(vec4u(h.x,2u,h.zw),sm,vec2f(.5),0.);
    output[2] = sg_resource_sample_level(vec4u(h.xy,0u,0u),sm,vec2f(.5),0.);
}
"#
        ),
    );
    let green = [0., 1., 0., 1.];
    assert_eq!(read(&res, &dynamic), [green, missing, missing].concat());
    assert!(data.replace_layer(mask as usize, &[0, 0, 255, 255], 1, 1));
    res.upload_texture_layers_subset(&device, &queue, &colors, &data, &[], &[mask as usize]);
    assert_eq!(read(&res, &dynamic), [blue, missing, missing].concat());
}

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
    let floats = sample_outputs(
        &device,
        &queue,
        &res,
        &sampler,
        Some(&plain_view),
        shader,
        3,
    );
    let expected = [0.25, 0.75, 0., 1., 0., 0.25, 0.75, 1., 0., 0., 1., 1.];
    eprintln!("helper GPU readback={floats:?}");
    assert!(floats
        .iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() < 0.0001));
}

fn sample_outputs(
    device: &Device,
    queue: &Queue,
    res: &FrameResources,
    sampler: &Sampler,
    plain_view: Option<&TextureView>,
    shader: String,
    count: u64,
) -> Vec<f32> {
    sample_on_pipeline(
        device,
        queue,
        res,
        sampler,
        plain_view,
        &sample_pipeline(device, shader),
        count,
    )
}

fn sample_pipeline(device: &Device, shader: String) -> ComputePipeline {
    let source = native_material_source(device, shader, NativeMaterialPass::Frame);
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("nested material helper roles"),
        source: ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("cs"),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn sample_on_pipeline(
    device: &Device,
    queue: &Queue,
    res: &FrameResources,
    sampler: &Sampler,
    plain_view: Option<&TextureView>,
    pipeline: &ComputePipeline,
    count: u64,
) -> Vec<f32> {
    sample_on_pipeline_with_params(
        device, queue, res, sampler, plain_view, None, pipeline, count,
    )
}

fn sample_on_pipeline_with_params(
    device: &Device,
    queue: &Queue,
    res: &FrameResources,
    sampler: &Sampler,
    plain_view: Option<&TextureView>,
    params: Option<&Buffer>,
    pipeline: &ComputePipeline,
    count: u64,
) -> Vec<f32> {
    let size = count * 16;
    let output = device.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let table = &res.gpu_texture_descriptors;
    let mut entries = vec![
        BindGroupEntry {
            binding: 4,
            resource: BindingResource::Sampler(sampler),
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
    let mut outputs = vec![BindGroupEntry {
        binding: 0,
        resource: output.as_entire_binding(),
    }];
    if let Some(view) = plain_view {
        outputs.push(BindGroupEntry {
            binding: 1,
            resource: BindingResource::TextureView(view),
        });
    }
    if let Some(params) = params {
        outputs.push(BindGroupEntry {
            binding: 2,
            resource: params.as_entire_binding(),
        });
    }
    let aux = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &outputs,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: None,
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &material, &[]);
        pass.set_bind_group(1, &aux, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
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
    drop(mapped);
    readback.unmap();
    floats
}

#[test]
#[ignore = "requires a hardware GPU with BC, R16_UNORM and fixed material slots"]
fn grass_pair_native_pixels_gpu() {
    use crate::{
        scalar_texture::ScalarTexture,
        textures::{
            GrassMode, NativeTextureFormat as F, NativeTextureMip, NativeTexturePayload,
            TextureAsset,
        },
    };
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        required_features: Features::TEXTURE_COMPRESSION_BC | Features::TEXTURE_FORMAT_16BIT_NORM,
        ..Default::default()
    }))
    .unwrap();
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (64, 64),
        (64, 64),
        crate::passes::gbuffer::NormalsMode::default(),
    );
    let mut colors = TextureLibrary::with_white_layer();
    let masks = TextureLibrary::with_white_layer();
    let encoded = |name: &str, format: F, srgb: bool, blocks: [Vec<u8>; 2]| {
        TextureAsset::encoded(
            name.into(),
            NativeTexturePayload {
                format,
                srgb,
                mips: blocks
                    .into_iter()
                    .zip([4, 2])
                    .map(|(bytes, n)| NativeTextureMip {
                        width: n,
                        height: n,
                        bytes,
                    })
                    .collect(),
            },
            |_| panic!("raw GrassGA plane was decoded to RGBA"),
        )
        .unwrap()
    };
    let bc1 = vec![0x1f, 0xf8, 0, 0, 0, 0, 0, 0];
    let bc5 = |g, a| vec![g, g, 0, 0, 0, 0, 0, 0, a, a, 0, 0, 0, 0, 0, 0];
    // Legal BC7 mode 6 with identical 7-bit endpoints, both p-bits zero.
    let bc7 = |alpha: u8| {
        let mut bits = 1u128 << 6;
        let mut shift = 7;
        for v in [254u8, 0, 254, alpha] {
            for _ in 0..2 {
                bits |= u128::from(v / 2) << shift;
                shift += 7;
            }
        }
        bits.to_le_bytes().to_vec()
    };
    let a = colors.push_asset(
        encoded("GA12", F::Bc1, true, [bc1.clone(), bc1])
            .with_grass_pair(
                GrassMode::Ga12,
                encoded("xy", F::Bc5, false, [bc5(32, 192), bc5(128, 64)]),
            )
            .unwrap(),
    );
    let b = colors.push_asset(
        encoded("GA24", F::Bc7, true, [bc7(128), bc7(64)])
            .with_grass_pair(
                GrassMode::Ga24,
                TextureAsset::from_scalar(
                    "g".into(),
                    ScalarTexture::from_r16_levels(
                        4,
                        4,
                        vec![
                            0x1234u16.to_le_bytes().repeat(16),
                            0xabcdu16.to_le_bytes().repeat(4),
                        ],
                    )
                    .unwrap(),
                ),
            )
            .unwrap(),
    );
    // sRGB hardware decoders may approximate the transfer curve:
    // compare unchanged channels to the same compressed bytes in the same pool.
    let control = colors.push_asset(encoded("BC7 control", F::Bc7, true, [bc7(128), bc7(64)]));
    res.ensure_textures(&device, &queue, &colors, &masks);
    let sm = device.create_sampler(&SamplerDescriptor {
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        ..Default::default()
    });
    let role = TextureRole::Color;
    for (id, m, fmt, auxfmt) in [(a, GrassMode::Ga12, 5, 9), (b, GrassMode::Ga24, 13, 15)] {
        let p = res
            .checked_texture_descriptor(role, id, colors.generation(id as usize))
            .unwrap();
        let (mode, aux) = p.grass_binding().unwrap();
        let d = res
            .checked_texture_descriptor(role, aux, colors.generation(aux as usize))
            .unwrap();
        assert_eq!(
            (mode, p.format_code(), d.format_code(), p.mips, d.mips),
            (m, fmt, auxfmt, 2, 2)
        );
        assert!(p.slot_plus_one != 0 && d.slot_plus_one != 0 && p.slot_plus_one != d.slot_plus_one);
    }
    let shader = format!(
        r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(1) @binding(0) var<storage,read_write> output:array<vec4f,13>;
@compute @workgroup_size(1) fn cs() {{
    output[0]=textureLoad(colors,vec2i(0),{a},0);
    output[1]=textureSampleLevel(colors,sm,vec2f(0.5),{a},1.0,vec2i(0));
    output[2]=textureSampleLevel(colors,sm,vec2f(0.5),{a},0.5);
    output[3]=textureSampleGrad(colors,sm,vec2f(0.5),{a},vec2f(0.5,0),vec2f(0,0.5));
    output[4]=textureLoad(colors,vec2i(0),{b},0);
    output[5]=textureSampleLevel(colors,sm,vec2f(0.5),{b},1.0,vec2i(0));
    output[6]=textureSampleLevel(colors,sm,vec2f(0.5),{b},0.5);
    output[7]=textureSampleGrad(colors,sm,vec2f(0.5),{b},vec2f(0.5,0),vec2f(0,0.5));
    output[8]=textureLoad(masks,vec2i(0),0,0);
    output[9]=textureLoad(colors,vec2i(0),{control},0);
    output[10]=textureSampleLevel(colors,sm,vec2f(0.5),{control},1.0,vec2i(0));
    output[11]=textureSampleLevel(colors,sm,vec2f(0.5),{control},0.5);
    output[12]=textureSampleGrad(colors,sm,vec2f(0.5),{control},vec2f(0.5,0),vec2f(0,0.5));
}}"#
    );
    let pixels = sample_outputs(&device, &queue, &res, &sm, None, shader.clone(), 13);
    assert_eq!(&pixels[32..36], &[1.0; 4], "regular Data texture unchanged");
    let ga12 = [
        [32. / 255., 192. / 255.],
        [128. / 255., 64. / 255.],
        [80. / 255., 128. / 255.],
        [128. / 255., 64. / 255.],
    ];
    let ga24 = [
        [4660. / 65535., 128. / 255.],
        [43981. / 65535., 64. / 255.],
        [24320.5 / 65535., 96. / 255.],
        [43981. / 65535., 64. / 255.],
    ];
    for (i, (p, ga)) in pixels
        .chunks_exact(4)
        .zip(ga12.into_iter().chain(ga24))
        .enumerate()
    {
        if i < 4 {
            assert_eq!([p[0], p[2]], [1., 1.], "BC1 R/B {i}");
        } else {
            let k = (9 + i - 4) * 4;
            for c in [0, 2, 3] {
                assert_eq!(
                    p[c],
                    pixels[k + c],
                    "R/B/A channel {c} must match raw native BC7 at sample {i}"
                );
            }
        }
        // Integral levels preserve the normalized source code. At fractional
        // LOD, averaging two R16 values can fall halfway between two codes.
        let green_tolerance = if i == 6 { 0.5 / 65535. + 2e-6 } else { 2e-6 };
        assert!(
            (p[1] - ga[0]).abs() < green_tolerance && (p[3] - ga[1]).abs() < 0.000002,
            "G/A {i}: {p:?} vs {ga:?}"
        );
    }
    eprintln!(
        "{}/{:?}: GrassGA load mip0 / offset sample mip1 / trilinear 0.5 / grad mip1 = {pixels:?}",
        adapter.get_info().name,
        adapter.get_info().backend
    );
    let saved_generation = colors.generation(b as usize);
    let unchanged_bytes = colors.asset(b as usize).clone();
    assert!(colors.replace_asset(b as usize, unchanged_bytes));
    let (_, second) = colors.grass_binding(b as usize).unwrap();
    res.upload_texture_layers_subset(
        &device,
        &queue,
        &colors,
        &masks,
        &[b as usize, second as usize],
        &[],
    );
    assert!(res
        .checked_texture_descriptor(role, b, saved_generation)
        .is_none());
    assert_eq!(
        res.checked_texture_descriptor(role, b, colors.generation(b as usize))
            .unwrap()
            .grass_binding(),
        Some((GrassMode::Ga24, second))
    );
    // Keep only the primary view alive and re-publish table: neither raw
    // primary pixels nor a neighbour are acceptable when the companion is gone.
    let primary_pool = res.native_texture_location(role, a).unwrap().pool;
    res.physical_texture_pools
        .retire_unselected(&[primary_pool], &[]);
    res.gpu_texture_descriptors.sync(
        &device,
        &queue,
        &res.physical_texture_pools,
        colors.len(),
        masks.len(),
        &sm,
    );
    assert!(res
        .checked_texture_descriptor(role, a, colors.generation(a as usize))
        .is_none());
    let missing = sample_outputs(&device, &queue, &res, &sm, None, shader, 13);
    for p in missing[..32].chunks_exact(4) {
        assert_eq!(p, [1., 0., 1., 1.]);
    }

    // Exercise the indexed-only tier without permitting decoder materialization.
    let low_adapter =
        pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .unwrap();
    assert_ne!(low_adapter.get_info().device_type, DeviceType::Cpu);
    let (low, q) =
        pollster::block_on(low_adapter.request_device(&DeviceDescriptor::default())).unwrap();
    assert!(!super::supports_native_material_sampling(&low));
    let mut pools = crate::resources::physical_texture_pools::PhysicalTexturePools::default();
    pools.note_indexed_grass(role, &colors, None);
    let mut table =
        crate::resources::texture_descriptor_table::GpuTextureDescriptorTable::new(&low);
    table.sync(
        &low,
        &q,
        &pools,
        colors.len(),
        masks.len(),
        &low.create_sampler(&Default::default()),
    );
    let ids: Vec<_> = [a, b]
        .into_iter()
        .flat_map(|id| {
            [
                id as usize,
                colors.grass_binding(id as usize).unwrap().1 as usize,
            ]
        })
        .collect();
    let (uploads, _) = table.upload_indexed(&q, role, &colors, Some(&ids));
    assert_eq!(uploads, ids.len());
    for id in [a, b] {
        let d = table.descriptor(role, id).unwrap();
        assert_eq!((d.slot_plus_one, d.mips, d.format), (0, 0, 255));
        assert!(!colors.asset(id as usize).has_cpu_pixels());
        let (_, second) = colors.grass_binding(id as usize).unwrap();
        assert!(!colors.asset(second as usize).has_cpu_pixels());
    }
}

/// A normal is a *use*, not a data-texture format. Exercise the generated
/// Shader Graph SampleNormal expression, the physical pool, and a hot format
/// change at the very same logical ID. Raw samples are negative controls.
#[test]
#[ignore = "requires a hardware GPU with BC texture support"]
fn bc5_normal_semantic_decode_gpu() {
    use crate::shader_graph::{SgMipMode, SgNodeKind, SgType};
    use crate::textures::{
        NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureAsset,
    };
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        required_features: Features::TEXTURE_COMPRESSION_BC,
        ..Default::default()
    }))
    .unwrap();
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (32, 32),
        (32, 32),
        crate::passes::gbuffer::NormalsMode::default(),
    );
    let colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let packed = |x, y| {
        TextureAsset::encoded(
            "normal".into(),
            NativeTexturePayload {
                format: NativeTextureFormat::Bc5,
                srgb: false,
                mips: vec![NativeTextureMip {
                    width: 4,
                    height: 4,
                    bytes: vec![x, x, 0, 0, 0, 0, 0, 0, y, y, 0, 0, 0, 0, 0, 0],
                }],
            },
            |_| panic!("BC5 should remain GPU-native"),
        )
        .unwrap()
    };
    let id = data.push_asset(packed(191, 64));
    let rgb = data.push("RGB negative Z".into(), &[191, 64, 32, 255], 1, 1);
    let rim = data.push_asset(packed(255, 255));
    let expr = SgNodeKind::SampleNormal {
        mip: SgMipMode::Lod,
    }
    .expr(
        &["vec2f(0.5)".into(), "sm".into(), "0.0".into()],
        0,
        SgType::Vec3,
    );
    let shader = format!(
        r#"
{}
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;
@group(1) @binding(0) var<storage,read_write> output:array<vec4f,5>;
struct Object {{params3:vec4f}}
fn mapped(index:i32)->vec4f {{
    let object=Object(vec4f(f32(index),0.,0.,0.));
    return vec4f({expr},1.);
}}
@compute @workgroup_size(1) fn cs() {{
    output[0]=mapped({id});
    output[1]=textureSampleLevel(material_data_tex,sm,vec2f(.5),{id},0.);
    output[2]=mapped({rgb});
    output[3]=mapped({rim});
    output[4]=textureSampleLevel(colors,sm,vec2f(.5),0,0.);
}}"#,
        include_str!("../../../../../shaders/alpha_hash.wgsl")
    );
    let sampler = device.create_sampler(&Default::default());
    let oracle_rgb = glam::vec3(191., 64., 32.) * (2. / 255.) - glam::Vec3::ONE;
    let (x, y) = (191. * 2. / 255. - 1., 64. * 2. / 255. - 1.);
    let oracle_bc5 = glam::vec3(x, y, (1.0_f32 - x * x - y * y).max(0.).sqrt());
    let check = |v: &[f32], want: glam::Vec3, label: &str| {
        let n = glam::Vec3::from_slice(v);
        assert!(
            n.is_finite() && n.distance(want) < 2e-5,
            "{label}: {n:?} != {want:?}"
        );
    };
    res.ensure_textures(&device, &queue, &colors, &data);
    assert_eq!(
        res.checked_texture_descriptor(TextureRole::Data, id, data.generation(id as usize))
            .unwrap()
            .format_code(),
        9
    );
    let pipeline = sample_pipeline(&device, shader);
    let read = sample_on_pipeline(&device, &queue, &res, &sampler, None, &pipeline, 5);
    eprintln!(
        "{}: mapped={:?}, raw={:?}, RGB={:?}, rim={:?}",
        adapter.get_info().name,
        &read[0..4],
        &read[4..8],
        &read[8..12],
        &read[12..16]
    );
    check(
        &read[4..7],
        glam::vec3(191. / 255., 64. / 255., 0.),
        "raw RG is not a normal",
    );
    check(&read[..3], oracle_bc5, "BC5 normal must face outward");
    check(
        &read[8..11],
        oracle_rgb.normalize(),
        "RGB normal must retain B",
    );
    check(
        &read[12..15],
        glam::vec3(1., 1., 0.).normalize(),
        "outside unit disk",
    );
    let old = data.generation(id as usize);
    assert!(data.replace_asset(id as usize, data.asset(rgb as usize).clone()));
    res.upload_texture_layers_subset(&device, &queue, &colors, &data, &[], &[id as usize]);
    assert!(res
        .checked_texture_descriptor(TextureRole::Data, id, old)
        .is_none());
    let reloaded = sample_on_pipeline(&device, &queue, &res, &sampler, None, &pipeline, 5);
    check(
        &reloaded[..3],
        oracle_rgb.normalize(),
        "hot BC5 to RGB changed interpretation",
    );
}

mod unified_sampling;

mod migration_acceptance;

mod format_acceptance;
