use super::{FrameResources, MaterialTarget};
use crate::{
    graph_texture::{GraphImageBinding, GraphTexture},
    shader_graph_universal::wgsl_to_free_graph,
    snapshot::FreeGraphSnapshot,
    textures::{TextureAsset, TextureLibrary},
};
use wgpu::*;

fn ktx(vk: u32, w: u32, h: u32, d: u32, data: &[u8]) -> Vec<u8> {
    let bpp = if matches!(vk, 9 | 13 | 14) { 1 } else { 4 };
    let mut b = vec![0; 148];
    b[..12].copy_from_slice(crate::scalar_texture::KTX2);
    for (off, v) in [
        (12, vk),
        (16, bpp),
        (20, w),
        (24, h),
        (28, d),
        (36, 1),
        (40, 1),
        (48, 104),
        (52, 44),
        (104, 44),
    ] {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    b[80..88].copy_from_slice(&148u64.to_le_bytes());
    b[88..96].copy_from_slice(&(data.len() as u64).to_le_bytes());
    b[96..104].copy_from_slice(&(data.len() as u64).to_le_bytes());
    b[112..114].copy_from_slice(&2u16.to_le_bytes());
    b[114..116].copy_from_slice(&40u16.to_le_bytes());
    b[116] = 1;
    b[117] = 1;
    b[118] = 1;
    b[124] = bpp as u8;
    b[134] = (bpp * 8 - 1) as u8;
    b.extend_from_slice(data);
    b
}
#[test]
fn free_graph_typed_shapes_and_corrupt_assets() {
    use crate::graph_texture::parse_target_key;
    for ty in [
        "texture_1d<u32>",
        "texture_2d<i32>",
        "texture_3d<f32>",
        "texture_depth_2d",
        "texture_multisampled_2d<u32>",
        "texture_depth_multisampled_2d",
    ] {
        assert!(GraphImageBinding::parse(ty).is_some(), "{ty}");
    }
    for ty in [
        "texture_3d<bad>",
        "texture_depth_3d",
        "texture_multisampled_3d<f32>",
        "texture_cube<foo>",
    ] {
        assert!(GraphImageBinding::parse(ty).is_none(), "{ty}");
    }
    assert_eq!(parse_target_key("target:17:msaa").unwrap(), (17, "msaa"));
    for key in ["no-target", "target:x:n", "target:0:n", "target:17:"] {
        assert!(parse_target_key(key).is_err());
    }
    let src = ktx(98, 1, 1, 2, &[0x34; 8]);
    let parsed = GraphTexture::from_ktx2(&src).unwrap();
    assert_eq!(parsed.dimension, TextureViewDimension::D3);
    assert_eq!(parsed.format, TextureFormat::R32Uint);
    assert_eq!(&parsed.levels[0], &[0x34; 8]);
    assert!(GraphTexture::from_ktx2(&src[..src.len() - 1]).is_err());
    let mut overlapped = src.clone();
    overlapped[80..88].copy_from_slice(&120u64.to_le_bytes());
    assert!(GraphTexture::from_ktx2(&overlapped).is_err());
    assert!(
        GraphImageBinding::parse("texture_3d<i32>")
            .unwrap()
            .check(parsed.format, parsed.dimension, 1, Features::empty())
            .is_err()
    );
    assert!(
        GraphImageBinding::parse("texture_depth_multisampled_2d")
            .unwrap()
            .check(
                TextureFormat::Depth32Float,
                TextureViewDimension::D2,
                1,
                Features::empty()
            )
            .is_err()
    );
}

#[test]
fn p0_direct_view_checks_format_features_and_valid_sample_count() {
    let b = GraphImageBinding::parse("texture_2d<f32>").unwrap();
    assert!(
        b.check(
            TextureFormat::R8Unorm,
            TextureViewDimension::D2,
            0,
            Features::empty()
        )
        .is_err(),
        "zero samples cannot describe a resident image"
    );
    assert!(
        b.check(
            TextureFormat::R16Unorm,
            TextureViewDimension::D2,
            1,
            Features::empty()
        )
        .is_err(),
        "device must support the actual native format"
    );
}

#[test]
#[ignore = "real hardware: Free Graph descriptor binding failures and native hot reload"]
fn p0_direct_view_never_substitutes_hidden_rgba() {
    use crate::{
        sg_runtime::resolve_resources,
        shader_graph::{SgResource, SgResourceClass},
    };
    let (d, q) = gpu();
    let mut res = FrameResources::new(
        &d,
        TextureFormat::Bgra8UnormSrgb,
        (8, 8),
        (8, 8),
        crate::passes::gbuffer::NormalsMode::default(),
    );
    let mut color = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let resolve = |res: &mut FrameResources,
                   ty: &str,
                   name: &str,
                   color: &TextureLibrary,
                   data: &TextureLibrary| {
        let r = SgResource {
            name: "asset".into(),
            class: SgResourceClass::SampledTexture,
            ty: ty.into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: vec![],
            texture: name.into(),
            imported: false,
        };
        res.sg_user_views(&d, &q, &resolve_resources(&[r])?, color, data)
            .map(|mut views| views.remove("asset").unwrap())
    };
    // Unassigned is an explicit authoring default, not a way to hide bad assignments.
    assert!(resolve(&mut res, "texture_2d<f32>", "", &color, &data).is_ok());
    assert!(
        resolve(&mut res, "texture_2d<f32>", "missing.ktx2", &color, &data).is_err(),
        "a named missing asset must fail before binding"
    );
    color.push("red".into(), &[255, 0, 0, 255], 1, 1);
    data.push("mask".into(), &[128, 0, 0, 255], 1, 1);
    res.ensure_textures(&d, &q, &color, &data);
    assert!(
        resolve(&mut res, "texture_2d_array<f32>", "red;mask", &color, &data).is_err(),
        "sRGB and linear layers cannot share one view without changing values"
    );
    assert!(
        resolve(&mut res, "texture_cube<f32>", "red", &color, &data).is_err(),
        "a single 2D asset is not a six-face cubemap"
    );
    let volume = TextureAsset::from_graph_texture(
        "volume".into(),
        GraphTexture::from_ktx2(&ktx(9, 1, 1, 2, &[13, 201])).unwrap(),
    );
    color.push_asset(volume);
    assert!(
        resolve(
            &mut res,
            "texture_2d_array<f32>",
            "red;volume",
            &color,
            &data
        )
        .is_err(),
        "must not bind the 2D thumbnail of a 3D source as a slice"
    );
    assert!(!color.graph_asset("volume").unwrap().0.has_cpu_pixels());
    let v = resolve(&mut res, "texture_2d<f32>", "load:red", &color, &data)
        .expect("load-only views can bind a filterable native asset without conversion");
    assert_eq!(v.texture().format(), TextureFormat::Rgba8UnormSrgb);
    assert_eq!(res.material_texture_memory().graph_assembly_bytes, 0);
    let repeated = vec!["red"; 6].join(";");
    let cube = resolve(&mut res, "texture_cube<f32>", &repeated, &color, &data).unwrap();
    assert_eq!(cube.texture().format(), TextureFormat::Rgba8UnormSrgb);
    assert_eq!(cube.texture().depth_or_array_layers(), 6);
}
#[test]
fn free_graph_typed_named_assets_merge_retire_and_share_an_explicit_preview() {
    let source = TextureAsset::from_graph_texture(
        "volume".into(),
        GraphTexture::from_ktx2(&ktx(9, 1, 1, 2, &[13, 199])).unwrap(),
    );
    let mut origin = TextureLibrary::with_white_layer();
    origin.set_graph_asset(source.clone());
    let mut lib = TextureLibrary::with_white_layer();
    lib.merge_from(&origin);
    assert!(lib.graph_asset("volume").is_some());
    assert_eq!(lib.len(), 2);
    assert_eq!(
        lib.retire_unused(&Default::default(), &["volume".into()].into()),
        0
    );
    assert_eq!(
        lib.retire_unused(&Default::default(), &Default::default()),
        1
    );
    assert!(lib.graph_asset("volume").is_none());
    let id = origin.push_asset(source.clone());
    assert_eq!(origin.graph_only_names().count(), 0);
    assert!(std::sync::Arc::ptr_eq(
        source.graph_texture.as_ref().unwrap(),
        origin.asset(id as usize).graph_texture.as_ref().unwrap()
    ));
    assert!(
        origin.asset(id as usize).native.is_none(),
        "not a native 2D material"
    );
    assert!(
        !origin.asset(id as usize).has_cpu_pixels(),
        "preview stays lazy"
    );
}
fn gpu() -> (Device, Queue) {
    let a = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    eprintln!("typed Free Graph: hardware_gpu=true {:?}", a.get_info());
    pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap()
}
// Write different values per sample. A resolve or a replicated single-sample copy cannot pass.
fn render_msaa(d: &Device, q: &Queue, res: &mut FrameResources) {
    let color_format = TextureFormat::Rgba8Unorm;
    let depth_format = TextureFormat::Depth32Float;
    let make = |format| {
        let texture = d.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 4,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        MaterialTarget {
            view: texture.create_view(&Default::default()),
            texture,
            format,
            size: (8, 8),
            last_used: 0,
            free_readable: true,
        }
    };
    let color = make(color_format);
    let depth = make(depth_format);
    let module=d.create_shader_module(ShaderModuleDescriptor{label:None,source:ShaderSource::Wgsl(r#"
@vertex fn vs(@builtin(vertex_index)i:u32)->@builtin(position) vec4f {
    let v=array<vec2f,3>(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3)); return vec4f(v[i],0.5,1);
}
struct Out { @location(0) color:vec4f, @builtin(frag_depth) depth:f32 }
@fragment fn fs(@builtin(sample_index)i:u32)->Out { var o:Out;o.color=vec4f(f32(31u+i*32u)/255.,0,0,1);o.depth=f32(i+1u)/8.;return o; }
"#.into())});
    let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: Some(DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: MultisampleState {
            count: 4,
            ..Default::default()
        },
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: color_format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut encoder = d.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &color.view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &depth.view,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    q.submit([encoder.finish()]);
    res.material_targets.insert((42, "mscolor".into()), color);
    res.material_targets.insert((42, "msdepth".into()), depth);
}
fn graph(ty: &str, key: &str, value: &str) -> FreeGraphSnapshot {
    let src = format!(
        "@group(1) @binding(0) var source:{ty}; @group(1) @binding(1) var chain_out:texture_storage_2d<rgba8unorm,write>; @compute @workgroup_size(1,1,1) fn cs_main(@builtin(global_invocation_id) id:vec3u){{ let v={value};textureStore(chain_out,vec2i(id.xy),vec4f(v,v,v,1.0)); }}"
    );
    let (mut graph, fns) =
        wgsl_to_free_graph(&src, "typed-source-acceptance").expect("import actual Free Graph");
    graph
        .resources
        .iter_mut()
        .find(|r| r.name == "source")
        .unwrap()
        .texture = key.into();
    FreeGraphSnapshot { graph, fns }
}
#[test]
#[ignore = "real hardware Free Graph dispatch with native typed assets and rendered 4x attachments"]
fn free_graph_typed_sources_gpu() {
    let (d, q) = gpu();
    let size = 8;
    let mut frame = FrameResources::new(
        &d,
        TextureFormat::Bgra8UnormSrgb,
        (size, size),
        (size, size),
        crate::passes::gbuffer::NormalsMode::default(),
    );
    let empty = TextureLibrary::with_white_layer();
    let mut library = TextureLibrary::with_white_layer();
    for (name, bytes) in [
        ("volume.ktx2", ktx(9, 1, 1, 2, &[13, 199])),
        ("uint.ktx2", ktx(98, 1, 1, 0, &0xf1234567u32.to_le_bytes())),
        (
            "sint.ktx2",
            ktx(99, 1, 1, 0, &(-16_777_219i32).to_le_bytes()),
        ),
        (
            "float.ktx2",
            ktx(100, 1, 1, 0, &0.12345678f32.to_le_bytes()),
        ),
    ] {
        library.set_graph_asset(TextureAsset::from_graph_texture(
            name.into(),
            GraphTexture::from_ktx2(&bytes).unwrap(),
        ));
    }
    assert_eq!(
        library.len(),
        2,
        "Free-only images must not allocate any material descriptors/layers"
    );
    render_msaa(&d, &q, &mut frame);
    let cases = [
        (
            graph(
                "texture_3d<f32>",
                "volume.ktx2",
                "textureLoad(source,vec3i(0,0,i32(id.x%2u)),0).r",
            ),
            [13, 199, 13, 199],
        ),
        (
            graph(
                "texture_3d<f32>",
                "volume.ktx2",
                "textureLoad(source,vec3i(0,0,i32(id.x%2u)),0).r",
            ),
            [202, 37, 202, 37],
        ),
        (
            graph(
                "texture_2d<u32>",
                "uint.ktx2",
                "select(0.0,1.0,textureLoad(source,vec2i(0),0).r==4045620583u)",
            ),
            [255; 4],
        ),
        (
            graph(
                "texture_2d<f32>",
                "load:float.ktx2",
                "select(0.0,1.0,textureLoad(source,vec2i(0),0).r == 0.12345678)",
            ),
            [255; 4],
        ),
        (
            graph(
                "texture_2d<i32>",
                "sint.ktx2",
                "select(0.0,1.0,textureLoad(source,vec2i(0),0).r==(-16777219))",
            ),
            [255; 4],
        ),
        (
            graph(
                "texture_multisampled_2d<f32>",
                "target:42:mscolor",
                "textureLoad(source,vec2i(id.xy),i32(id.x%4u)).r",
            ),
            [31, 63, 95, 127],
        ),
        (
            graph(
                "texture_depth_multisampled_2d",
                "target:42:msdepth",
                "select(0.0,1.0,textureLoad(source,vec2i(id.xy),i32(id.x%4u)) == f32(id.x%4u+1u)/8.0)",
            ),
            [255; 4],
        ),
    ];
    for (index, (g, expected)) in cases.into_iter().enumerate() {
        if index == 1 {
            library.set_graph_asset(TextureAsset::from_graph_texture(
                "volume.ktx2".into(),
                GraphTexture::from_ktx2(&ktx(9, 1, 1, 2, &[202, 37])).unwrap(),
            ));
            assert_eq!(
                library.len(),
                2,
                "hot reload cannot allocate a material layer"
            );
        }
        assert_free_samples(&d, &q, &mut frame, &g, &library, &empty, size, expected);
    }
    let mismatch = graph(
        "texture_2d<i32>",
        "uint.ktx2",
        "f32(textureLoad(source,vec2i(0),0).r)",
    );
    frame.ensure_free_compute(&d, &q, &[mismatch], &library, &empty);
    assert!(
        frame.sg_free_compute.is_empty(),
        "wrong signedness must not bind or substitute RGBA8"
    );
}

fn assert_free_samples(
    d: &Device,
    q: &Queue,
    frame: &mut FrameResources,
    g: &FreeGraphSnapshot,
    library: &TextureLibrary,
    empty: &TextureLibrary,
    size: u32,
    expected: [u8; 4],
) {
    let pixels = read_free_pixels(d, q, frame, g, library, empty, size);
    for (i, p) in pixels.iter().enumerate() {
        assert_eq!(p[0], expected[i % size as usize % 4], "pixel {i}");
    }
}

fn read_free_pixels(
    d: &Device,
    q: &Queue,
    frame: &mut FrameResources,
    g: &FreeGraphSnapshot,
    library: &TextureLibrary,
    empty: &TextureLibrary,
    size: u32,
) -> Vec<[u8; 4]> {
    let source_key = g
        .graph
        .resources
        .iter()
        .find(|r| r.name == "source")
        .unwrap()
        .texture
        .clone();
    frame.ensure_free_compute(d, q, std::slice::from_ref(g), library, empty);
    assert_eq!(frame.sg_free_compute.len(), 1, "{source_key}");
    let mut enc = d.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        let p = &frame.sg_free_compute[0];
        pass.set_pipeline(&p.pipeline);
        pass.set_bind_group(0, frame.frame_group_compute(), &[]);
        pass.set_bind_group(1, &p.group1, &[]);
        pass.dispatch_workgroups(size, size, 1);
    }
    let (tex, _, _) = frame.rt.readback_source("ssao").unwrap();
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size * 256),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &read,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(size),
            },
        },
        tex.size(),
    );
    q.submit([enc.finish()]);
    let slice = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let pixels = {
        let bytes = slice.get_mapped_range().unwrap();
        (0..size as usize)
            .flat_map(|y| {
                bytes[y * 256..y * 256 + size as usize * 4]
                    .chunks_exact(4)
                    .map(|p| <[u8; 4]>::try_from(p).unwrap())
            })
            .collect()
    };
    read.unmap();
    eprintln!("{source_key}: {} checked pixels", size * size);
    pixels
}

#[test]
#[ignore = "hardware: native resource nodes and .gsf are executed by Free Compute"]
fn p0_sample_image_native_views_gpu() {
    use crate::shader_graph::{SgNodeKind, SgSampleView as V};
    let (d, q) = gpu();
    let size = 8;
    let mut res = FrameResources::new(
        &d,
        TextureFormat::Bgra8UnormSrgb,
        (size, size),
        (size, size),
        crate::passes::gbuffer::NormalsMode::default(),
    );
    let mut library = TextureLibrary::with_white_layer();
    let empty = TextureLibrary::with_white_layer();
    let pixels = [13, 61, 89, 113, 141, 153, 165, 181, 193, 205, 223, 239];
    for (view, key, w, depth, layers, faces, data) in [
        (V::D2, "flat", 2, 0, 0u32, 1u32, &pixels[..2]),
        (V::D2Array, "slices", 1, 0, 2, 1, &pixels[..2]),
        (V::D3, "volume", 1, 2, 0, 1, &pixels[..2]),
        (V::Cube, "cube", 1, 0, 0, 6, &pixels[..6]),
        (V::CubeArray, "cubes", 1, 0, 2, 6, &pixels[..12]),
    ] {
        let mut bytes = ktx(9, w, 1, depth, data);
        bytes[32..36].copy_from_slice(&layers.to_le_bytes());
        bytes[36..40].copy_from_slice(&faces.to_le_bytes());
        library.set_graph_asset(TextureAsset::from_graph_texture(
            key.into(),
            GraphTexture::from_ktx2(&bytes).unwrap(),
        ));
        let (coord_type, coord, index, expected) = match view {
            V::D2 => (
                "vec2f",
                "vec2f(f32(id.x%2u)*0.5+0.25,0.5)",
                false,
                [13, 61, 13, 61],
            ),
            V::D2Array => ("vec2f", "vec2f(0.5)", true, [13, 61, 13, 61]),
            V::D3 => (
                "vec3f",
                "vec3f(0.5,0.5,f32(id.x%2u)*0.5+0.25)",
                false,
                [13, 61, 13, 61],
            ),
            V::Cube => (
                "vec3f",
                "select(vec3f(0,0,1), vec3f(0,0,-1), id.x%2u!=0u)",
                false,
                [141, 153, 141, 153],
            ),
            V::CubeArray => (
                "vec3f",
                "select(vec3f(1,0,0),vec3f(-1,0,0),id.x%4u>=2u)",
                true,
                [13, 165, 61, 181],
            ),
        };
        let ty = view.resource_type().wgsl_name();
        let param = if index { ", ix:i32" } else { "" };
        let call = if index { ", i32(id.x%2u)" } else { "" };
        let arg = if index { ", ix" } else { "" };
        let src = format!(
            "@group(1) @binding(0) var source:{ty};
            @group(1) @binding(1) var sg_smp_point_clamp:sampler;
            @group(1) @binding(2) var chain_out:texture_storage_2d<rgba8unorm,write>;
            fn sample_native(t:{ty}, s:sampler, coord:{coord_type}{param})->vec4f {{
                return textureSampleLevel(t,s,coord{arg},0.0);
            }}
            @compute @workgroup_size(1,1,1) fn cs_main(@builtin(global_invocation_id) id:vec3u) {{
                let color = sample_native(source,sg_smp_point_clamp,{coord}{call});
                textureStore(chain_out,vec2i(id.xy),color);
            }}"
        );
        let (mut graph, fns) = wgsl_to_free_graph(&src, key).expect("native .gsf import");
        assert!(
            fns.iter().flat_map(|f| &f.nodes).any(|n| matches!(n.kind,
            SgNodeKind::SampleImage {view:v,..} if v==view)),
            "{view:?}: must execute typed native node"
        );
        graph
            .resources
            .iter_mut()
            .find(|r| r.name == "source")
            .unwrap()
            .texture = key.into();
        let snap = FreeGraphSnapshot { graph, fns };
        assert_free_samples(&d, &q, &mut res, &snap, &library, &empty, size, expected);
    }

    for (view, key, coordinate) in [
        (V::D2Array, "slices", "vec2f(0.5)"),
        (V::CubeArray, "cubes", "vec3f(1,0,0)"),
    ] {
        let ty = view.resource_type().wgsl_name();
        let src=format!("@group(1) @binding(0) var source:{ty}; @group(1) @binding(1) var smp:sampler;
            @group(1) @binding(2) var chain_out:texture_storage_2d<rgba8unorm,write>;
            fn checked(t:{ty}, s:sampler, ix:f32)->vec4f {{ return textureSampleLevel(t,s,{coordinate},i32(ix),0.); }}
            @compute @workgroup_size(1,1,1) fn cs(@builtin(global_invocation_id) id:vec3u) {{
                let i=id.x%4u;
                let ix=select(select(-0.5,2.0,i==1u),select(1.75,bitcast<f32>(0x7fc00000u|id.x),i==3u),i>=2u);
                let c=checked(source,smp,ix);
                let witness=c.r*(1.0-c.g)*c.b;
                textureStore(chain_out,vec2i(id.xy),vec4f(witness,0.,0.,1.));
            }}");
        let (mut graph, mut fns) = wgsl_to_free_graph(&src, key).unwrap();
        graph
            .resources
            .iter_mut()
            .find(|r| r.name == "source")
            .unwrap()
            .texture = key.into();
        let f = &mut fns[0];
        let index = f
            .nodes
            .iter()
            .find(|n| matches!(&n.kind,SgNodeKind::FunctionInput{name,..} if name=="ix"))
            .unwrap()
            .id;
        let sample = f
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::SampleImage { .. }))
            .unwrap()
            .id;
        // Actual authoring entry point: wire f32 index directly (the importer adds a
        // clamp only for legacy WGSL, whose integer index is natively clamped).
        let index_edge = f
            .edges
            .iter_mut()
            .find(|e| e.to_node == sample && e.to_port == 3)
            .unwrap();
        index_edge.from_node = index;
        index_edge.from_port = 0;
        assert_free_samples(
            &d,
            &q,
            &mut res,
            &FreeGraphSnapshot { graph, fns },
            &library,
            &empty,
            size,
            [255, 255, 0, 255],
        );
    }

    for (name, expected) in [("sg_smp_point_repeat", 13), ("sg_smp_point_clamp", 61)] {
        let src=format!("@group(1) @binding(0) var source:texture_3d<f32>; @group(1) @binding(1) var {name}:sampler;
            @group(1) @binding(2) var chain_out:texture_storage_2d<rgba8unorm,write>;
            @compute @workgroup_size(1,1,1) fn cs(@builtin(global_invocation_id) id:vec3u) {{
                let c=textureSampleLevel(source,{name},vec3f(0.5,0.5,1.25),0.); textureStore(chain_out,vec2i(id.xy),c);
            }}");
        let (mut graph, fns) = wgsl_to_free_graph(&src, "volume-w").unwrap();
        graph
            .resources
            .iter_mut()
            .find(|r| r.name == "source")
            .unwrap()
            .texture = "volume".into();
        assert_free_samples(
            &d,
            &q,
            &mut res,
            &FreeGraphSnapshot { graph, fns },
            &library,
            &empty,
            size,
            [expected; 4],
        );
    }
    // KTX2 level index describes level 0 then level 1; bytes are in mip-tail-first
    // order and 4-byte aligned. Both layers carry distinct constants at both mips.
    let one = ktx(9, 2, 2, 0, &[0; 8]);
    let mut mips = one[..80].to_vec();
    mips.resize(128, 0);
    mips.extend_from_slice(&one[104..148]);
    mips[32..36].copy_from_slice(&2u32.to_le_bytes());
    mips[40..44].copy_from_slice(&2u32.to_le_bytes());
    mips[48..52].copy_from_slice(&128u32.to_le_bytes());
    for (offset, start, size) in [(80, 176u64, 8u64), (104, 172, 2)] {
        mips[offset..offset + 8].copy_from_slice(&start.to_le_bytes());
        mips[offset + 8..offset + 16].copy_from_slice(&size.to_le_bytes());
        mips[offset + 16..offset + 24].copy_from_slice(&size.to_le_bytes());
    }
    mips.extend_from_slice(&[199, 223, 0, 0, 13, 13, 13, 13, 61, 61, 61, 61]);
    library.set_graph_asset(TextureAsset::from_graph_texture(
        "mipped".into(),
        GraphTexture::from_ktx2(&mips).unwrap(),
    ));
    for (op, extra, expected) in [
        ("textureSampleLevel", "0.", [13, 61, 13, 61]),
        ("textureSampleLevel", "1.", [199, 223, 199, 223]),
        (
            "textureSampleGrad",
            "vec2f(1,0),vec2f(0,1)",
            [199, 223, 199, 223],
        ),
    ] {
        let src=format!("@group(1) @binding(0) var source:texture_2d_array<f32>; @group(1) @binding(1) var sg_smp_point_clamp:sampler;
            @group(1) @binding(2) var chain_out:texture_storage_2d<rgba8unorm,write>;
            @compute @workgroup_size(1,1,1) fn cs(@builtin(global_invocation_id) id:vec3u) {{
                let c={op}(source,sg_smp_point_clamp,vec2f(0.5),i32(id.x%2u),{extra}); textureStore(chain_out,vec2i(id.xy),c);
            }}");
        let (mut graph, fns) = wgsl_to_free_graph(&src, "mip-selection").unwrap();
        graph
            .resources
            .iter_mut()
            .find(|r| r.name == "source")
            .unwrap()
            .texture = "mipped".into();
        assert_free_samples(
            &d,
            &q,
            &mut res,
            &FreeGraphSnapshot { graph, fns },
            &library,
            &empty,
            size,
            expected,
        );
    }
    // Same physical texture; position halfway between pixels. Linear interpolation is
    // distinguishable from either endpoint, wrap is observable outside the [0,1] range.
    for (name, expected) in [
        ("sg_smp_point_repeat", 13),
        ("sg_smp_point_clamp", 61),
        ("sg_smp_linear_repeat", 37),
    ] {
        let u = if name == "sg_smp_linear_repeat" {
            "0.5"
        } else {
            "1.25"
        };
        let src=format!("@group(1) @binding(0) var source:texture_2d<f32>; @group(1) @binding(1) var {name}:sampler;
            @group(1) @binding(2) var chain_out:texture_storage_2d<rgba8unorm,write>;
            @compute @workgroup_size(1,1,1) fn main(@builtin(global_invocation_id) id:vec3u) {{
              let c=textureSampleLevel(source,{name},vec2f({u},0.5),0.);
              textureStore(chain_out,vec2i(id.xy),c);
            }}");
        let (mut graph, fns) = wgsl_to_free_graph(&src, name).unwrap();
        graph
            .resources
            .iter_mut()
            .find(|r| r.name == "source")
            .unwrap()
            .texture = "flat".into();
        assert_free_samples(
            &d,
            &q,
            &mut res,
            &FreeGraphSnapshot { graph, fns },
            &library,
            &empty,
            size,
            [expected; 4],
        );
    }
}

// Complete KTX2 header and channel descriptors for the native uncompressed formats.
// Values are defined independently of the parser and the GPU readback.
fn ktx_native(
    vk: u32,
    component: u32,
    channels: u32,
    w: u32,
    h: u32,
    depth: u32,
    layers: u32,
    faces: u32,
    bytes: &[u8],
) -> Vec<u8> {
    let descriptor = 28 + 16 * channels;
    let start = 104 + descriptor;
    let mut b = vec![0; start as usize];
    b[..12].copy_from_slice(crate::scalar_texture::KTX2);
    for (off, v) in [
        (12, vk),
        (16, component),
        (20, w),
        (24, h),
        (28, depth),
        (32, layers),
        (36, faces),
        (40, 1),
        (48, 104),
        (52, descriptor),
        (104, descriptor),
    ] {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    b[80..88].copy_from_slice(&(start as u64).to_le_bytes());
    b[88..96].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
    b[96..104].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
    b[112..114].copy_from_slice(&2u16.to_le_bytes());
    b[114..116].copy_from_slice(&((descriptor - 4) as u16).to_le_bytes());
    b[116..119].copy_from_slice(&[1, 1, if vk == 43 { 2 } else { 1 }]);
    b[124] = (component * channels) as u8;
    for c in 0..channels {
        let i = 132 + c as usize * 16;
        b[i..i + 2].copy_from_slice(&((8 * component * c) as u16).to_le_bytes());
        b[i + 2] = (8 * component - 1) as u8;
        b[i + 3] = if c == 3 { 15 } else { c as u8 };
    }
    b.extend_from_slice(bytes);
    b
}

fn gpu_p1() -> (Device, Queue) {
    let a = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let features =
        a.features() & (Features::TEXTURE_COMPRESSION_BC | Features::TEXTURE_FORMAT_16BIT_NORM);
    eprintln!(
        "P1 direct native hardware_gpu=true {:?} features={features:?}",
        a.get_info()
    );
    pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        required_features: features,
        ..Default::default()
    }))
    .unwrap()
}

fn free_sample_value_graph(ty: &str, key: &str, value: &str, tail: &str) -> FreeGraphSnapshot {
    let src = format!(
        "@group(1) @binding(0) var source:{ty};
      @group(1) @binding(1) var sg_smp_point_clamp:sampler;
      @group(1) @binding(2) var chain_out:texture_storage_2d<rgba8unorm,write>;
      @compute @workgroup_size(1,1,1) fn cs(@builtin(global_invocation_id) id:vec3u) {{
        let color={value}; {tail}
      }}"
    );
    let (mut graph, fns) =
        wgsl_to_free_graph(&src, "P1 native format acceptance").expect("import actual Free graph");
    graph
        .resources
        .iter_mut()
        .find(|r| r.name == "source")
        .unwrap()
        .texture = key.into();
    FreeGraphSnapshot { graph, fns }
}

fn graph_view_for_p1(
    frame: &mut FrameResources,
    d: &Device,
    q: &Queue,
    g: &FreeGraphSnapshot,
    c: &TextureLibrary,
    data: &TextureLibrary,
) -> Result<TextureView, String> {
    let bindings = crate::sg_runtime::resolve_resources(&g.graph.resources)?;
    frame
        .sg_user_views(d, q, &bindings, c, data)
        .map(|mut v| v.remove("source").unwrap())
}

/// Read each 16-bit code of the shipped STBN asset, through the actual native
/// filtered SampleImage and the same pool allocated for material descriptors.
/// Hot replacement, array-cardinality changes, deletion and recovery cannot
/// reuse the previous bind group or silently substitute an 8-bit view.
#[test]
#[ignore = "hardware: exact R16 STBN sampling, pooled residency, hot reload"]
fn p1_direct_stbn_r16_shared_pool_and_hot_reload_gpu() {
    use crate::{resources::TextureRole, scalar_texture::ScalarTexture, shader_graph::SgNodeKind};
    let (d, q) = gpu_p1();
    assert!(d.features().contains(Features::TEXTURE_FORMAT_16BIT_NORM));
    let bytes = include_bytes!("../../../../assets/textures/blue_noise_stbn.ktx2");
    let original = ScalarTexture::from_ktx2(bytes).unwrap();
    assert_eq!(
        (
            original.width,
            original.height,
            original.layers,
            original.format
        ),
        (16, 16, 8, TextureFormat::R16Unorm)
    );
    let size = 64;
    let mut frame = FrameResources::new(
        &d,
        TextureFormat::Bgra8UnormSrgb,
        (size, size),
        (size, size),
        Default::default(),
    );
    let c = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let key = "stbn-p1.ktx2";
    // A neighbouring array is not allowed to leak into this material's view.
    let mut neighbour = bytes.to_vec();
    let off = u64::from_le_bytes(neighbour[80..88].try_into().unwrap()) as usize;
    neighbour[off..].fill(0xff);
    data.push_asset(TextureAsset::from_scalar(
        "neighbour".into(),
        ScalarTexture::from_ktx2(&neighbour).unwrap(),
    ));
    let id = data.push_asset(TextureAsset::from_scalar(
        key.into(),
        ScalarTexture::from_ktx2(bytes).unwrap(),
    ));
    frame.ensure_textures(&d, &q, &c, &data);
    let g = free_sample_value_graph(
        "texture_2d_array<f32>",
        key,
        "textureSampleLevel(source,sg_smp_point_clamp,(vec2f(id.xy%vec2u(16))+0.5)/16.0,i32((id.x/16u+4u*(id.y/16u))%8u),0.)",
        "let code=u32(round(color.r*65535.0)); textureStore(chain_out,vec2i(id.xy),vec4f(f32(code&255u)/255.,f32(code>>8u)/255.,0.,1.));",
    );
    assert!(
        g.graph
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::SampleImage { .. }))
    );
    let verify = |frame: &mut FrameResources, data: &TextureLibrary, expected: &ScalarTexture| {
        let view = graph_view_for_p1(frame, &d, &q, &g, &c, data).unwrap();
        let id = data.id_of(key).unwrap();
        let generation = data.generation(id as usize);
        let desc = frame
            .checked_texture_descriptor(TextureRole::Data, id, generation)
            .expect("material native descriptor");
        let pool = frame
            .physical_texture_pools
            .sampled_scalar_view(
                TextureRole::Data,
                id,
                generation,
                TextureViewDimension::D2Array,
                expected.layers,
            )
            .unwrap();
        assert_eq!(
            view.texture(),
            pool.texture(),
            "must share actual native pool allocation"
        );
        assert_eq!(view.texture().format(), TextureFormat::R16Unorm);
        assert_eq!(
            (desc.format_code(), desc.slice_count()),
            (15, expected.layers)
        );
        assert_eq!(frame.material_texture_memory().graph_assembly_bytes, 0);
        assert!(!data.asset(id as usize).has_cpu_pixels());
        let pixels = read_free_pixels(&d, &q, frame, &g, &c, data, size);
        for (i, p) in pixels.iter().enumerate() {
            let (x, y) = (i % 64, i / 64);
            let k = ((x / 16 + 4 * (y / 16)) % 8).min(expected.layers as usize - 1);
            let offset = 2 * (k * 256 + y % 16 * 16 + x % 16);
            assert_eq!(
                p,
                [
                    expected.levels[0][offset],
                    expected.levels[0][offset + 1],
                    0,
                    255
                ]
                .as_slice(),
                "16-bit oracle {x},{y},frame {k}"
            );
        }
        eprintln!(
            "STBN R16 generation={generation}, layers={}, logical={id}, exact {} samples, graph assembly=0",
            expected.layers,
            pixels.len()
        );
    };
    verify(&mut frame, &data, &original);
    let old_gen = data.generation(id as usize);
    let old_pipeline = frame.sg_free_compute[0].pipeline.clone();
    let old_group = frame.sg_free_compute[0].group1.clone();
    let mut reload = bytes.to_vec();
    for x in &mut reload[off..] {
        *x = !*x;
    }
    let changed = ScalarTexture::from_ktx2(&reload).unwrap();
    assert!(data.replace_asset(
        id as usize,
        TextureAsset::from_scalar(key.into(), ScalarTexture::from_ktx2(&reload).unwrap())
    ));
    frame.ensure_textures(&d, &q, &c, &data);
    assert_ne!(data.generation(id as usize), old_gen);
    assert!(
        frame
            .checked_texture_descriptor(TextureRole::Data, id, old_gen)
            .is_none()
    );
    verify(&mut frame, &data, &changed);
    assert_eq!(old_pipeline, frame.sg_free_compute[0].pipeline);
    assert_ne!(old_group, frame.sg_free_compute[0].group1);
    // Fewer STBN frames: importer has explicit clamp to preserve original WGSL.
    let short = ktx_native(70, 2, 1, 16, 16, 0, 2, 1, &changed.levels[0][..1024]);
    let short_expected = ScalarTexture::from_ktx2(&short).unwrap();
    assert!(data.replace_asset(
        id as usize,
        TextureAsset::from_scalar(key.into(), ScalarTexture::from_ktx2(&short).unwrap())
    ));
    frame.ensure_textures(&d, &q, &c, &data);
    verify(&mut frame, &data, &short_expected);
    let invalid = free_sample_value_graph(
        "texture_2d<f32>",
        key,
        "textureSampleLevel(source,sg_smp_point_clamp,vec2f(0.5),0.)",
        "textureStore(chain_out,vec2i(id.xy),color);",
    );
    assert!(graph_view_for_p1(&mut frame, &d, &q, &invalid, &c, &data).is_err());
    let generation = data.generation(id as usize);
    let live = [id - 1].into_iter().collect();
    assert_eq!(data.retire_unused(&live, &Default::default()), 1);
    frame.ensure_textures(&d, &q, &c, &data);
    assert!(
        frame
            .checked_texture_descriptor(TextureRole::Data, id, generation)
            .is_none()
    );
    frame.ensure_free_compute(&d, &q, std::slice::from_ref(&g), &c, &data);
    assert!(
        frame.sg_free_compute.is_empty(),
        "missing named STBN must not bind stale resident data"
    );
    let reused = data.push_asset(TextureAsset::from_scalar(
        key.into(),
        ScalarTexture::from_ktx2(bytes).unwrap(),
    ));
    assert_eq!(reused, id);
    frame.ensure_textures(&d, &q, &c, &data);
    verify(&mut frame, &data, &original);
}

#[test]
#[ignore = "hardware: native KTX2 sampled and load-only format matrix"]
fn p1_direct_typed_ktx2_format_matrix_gpu() {
    use TextureFormat as F;
    let (d, q) = gpu_p1();
    let size = 8;
    let mut frame = FrameResources::new(
        &d,
        F::Bgra8UnormSrgb,
        (size, size),
        (size, size),
        Default::default(),
    );
    let mut library = TextureLibrary::with_white_layer();
    let empty = TextureLibrary::with_white_layer();
    let formats = [
        (9, F::R8Unorm, 1, 1),
        (13, F::R8Uint, 1, 1),
        (14, F::R8Sint, 1, 1),
        (16, F::Rg8Unorm, 1, 2),
        (20, F::Rg8Uint, 1, 2),
        (21, F::Rg8Sint, 1, 2),
        (37, F::Rgba8Unorm, 1, 4),
        (41, F::Rgba8Uint, 1, 4),
        (42, F::Rgba8Sint, 1, 4),
        (43, F::Rgba8UnormSrgb, 1, 4),
        (70, F::R16Unorm, 2, 1),
        (74, F::R16Uint, 2, 1),
        (75, F::R16Sint, 2, 1),
        (76, F::R16Float, 2, 1),
        (77, F::Rg16Unorm, 2, 2),
        (81, F::Rg16Uint, 2, 2),
        (82, F::Rg16Sint, 2, 2),
        (83, F::Rg16Float, 2, 2),
        (91, F::Rgba16Unorm, 2, 4),
        (95, F::Rgba16Uint, 2, 4),
        (96, F::Rgba16Sint, 2, 4),
        (97, F::Rgba16Float, 2, 4),
        (98, F::R32Uint, 4, 1),
        (99, F::R32Sint, 4, 1),
        (100, F::R32Float, 4, 1),
        (101, F::Rg32Uint, 4, 2),
        (102, F::Rg32Sint, 4, 2),
        (103, F::Rg32Float, 4, 2),
        (107, F::Rgba32Uint, 4, 4),
        (108, F::Rgba32Sint, 4, 4),
        (109, F::Rgba32Float, 4, 4),
    ];
    let mut count = 0;
    for (vk, format, component, channels) in formats {
        if !d.features().contains(format.required_features()) {
            eprintln!("{format:?}: unsupported physical feature, test skipped");
            continue;
        }
        let sample = format.sample_type(None, Some(d.features())).unwrap();
        let kind = match sample {
            TextureSampleType::Float { .. } => "f32",
            TextureSampleType::Sint => "i32",
            TextureSampleType::Uint => "u32",
            _ => unreachable!(),
        };
        let mut bytes = Vec::new();
        let mut expected = Vec::new();
        for c in 0..4 {
            if c >= channels {
                expected.push(
                    format!("{}", if c == 3 { 1 } else { 0 })
                        + match kind {
                            "i32" => "i",
                            "u32" => "u",
                            _ => ".0",
                        },
                );
                continue;
            }
            if kind == "u32" {
                let v = match component {
                    1 => [17u32, 131, 197, 241][c as usize],
                    2 => [0x12ab, 0x4567, 0x9cef, 0xfedc][c as usize],
                    _ => [0x81234567, 0xabc98765, 0xfed12345, 0x987fedca][c as usize],
                };
                bytes.extend_from_slice(&v.to_le_bytes()[..component as usize]);
                expected.push(format!("{v}u"));
            } else if kind == "i32" {
                let v = match component {
                    1 => [-113i32, 113, -79, 79][c as usize],
                    2 => [-30001, 30001, -19013, 19013][c as usize],
                    _ => [-16777219, 16777219, -190013471, 190013471][c as usize],
                };
                bytes.extend_from_slice(&v.to_le_bytes()[..component as usize]);
                expected.push(format!("{v}i"));
            } else {
                let f = if matches!(vk, 76 | 83 | 97) {
                    let values = [
                        (0x3400u16, 0.25f32),
                        (0x3800, 0.5),
                        (0xbc00, -1.0),
                        (0x4000, 2.0),
                    ];
                    let (code, v) = values[c as usize];
                    bytes.extend_from_slice(&code.to_le_bytes());
                    v
                } else if component == 4 {
                    let v = [0.12345678f32, 1.2345678, -4.987654, -0.00012345678][c as usize];
                    bytes.extend_from_slice(&v.to_le_bytes());
                    v
                } else {
                    let v = if component == 1 {
                        let code = [55u8, 131, 197, 233][c as usize];
                        bytes.push(code);
                        f32::from(code) / 255.0
                    } else {
                        let code = [0x12abu16, 0x4567, 0x9cef, 0xfedc][c as usize];
                        bytes.extend_from_slice(&code.to_le_bytes());
                        f32::from(code) / 65535.0
                    };
                    if vk == 43 && c < 3 {
                        if v <= 0.04045 {
                            v / 12.92
                        } else {
                            ((v + 0.055) / 1.055).powf(2.4)
                        }
                    } else {
                        v
                    }
                };
                expected.push(format!("{f:?}"));
            }
        }
        let ty = format!("texture_2d<{kind}>");
        let filtered = matches!(sample, TextureSampleType::Float { filterable: true });
        let key = format!("format-{vk}.ktx2");
        let assignment = if kind == "f32" && !filtered {
            format!("load:{key}")
        } else {
            key.clone()
        };
        let asset =
            GraphTexture::from_ktx2(&ktx_native(vk, component, channels, 1, 1, 0, 0, 1, &bytes))
                .unwrap();
        assert_eq!(asset.format, format);
        library.set_graph_asset(TextureAsset::from_graph_texture(key.clone(), asset));
        let expr = if filtered {
            "textureSampleLevel(source,sg_smp_point_clamp,vec2f(0.5),0.)"
        } else {
            "textureLoad(source,vec2i(0),0)"
        };
        let check = if kind == "f32" {
            // float32 load must preserve bits. Native sRGB uses the device's
            // specified approximate conversion tolerance; UNORM16 tolerance
            // is far smaller than a single 8-bit quantization step.
            if component == 4 {
                format!("all(color==vec4f({}))", expected.join(","))
            } else {
                format!(
                    "all(abs(color-vec4f({}))<vec4f({}))",
                    expected.join(","),
                    if vk == 43 { "0.0015" } else { "0.000003" }
                )
            }
        } else {
            format!("all(color==vec4<{kind}>({}))", expected.join(","))
        };
        let tail = format!(
            "let witness=select(0.0,1.0,{check}); textureStore(chain_out,vec2i(id.xy),vec4f(witness));"
        );
        let g = free_sample_value_graph(&ty, &assignment, expr, &tail);
        let view = graph_view_for_p1(&mut frame, &d, &q, &g, &library, &empty).unwrap();
        assert_eq!(view.texture().format(), format);
        let pixel = read_free_pixels(&d, &q, &mut frame, &g, &library, &empty, size);
        assert!(
            pixel.iter().all(|p| *p == [255; 4]),
            "{format:?}: expected {expected:?}; GPU witness {:?}",
            pixel[0]
        );
        assert!(!library.graph_asset(&key).unwrap().0.has_cpu_pixels());
        if kind == "f32" && !filtered {
            // No FLOAT32_FILTERABLE on the normal engine device. A filter
            // shader can compile, but native binding must refuse this source.
            let bad = free_sample_value_graph(
                &ty,
                &key,
                "textureSampleLevel(source,sg_smp_point_clamp,vec2f(0.5),0.)",
                "textureStore(chain_out,vec2i(id.xy),color);",
            );
            assert!(graph_view_for_p1(&mut frame, &d, &q, &bad, &library, &empty).is_err());
            frame.ensure_free_compute(&d, &q, &[bad], &library, &empty);
            assert!(frame.sg_free_compute.is_empty());
        }
        // Every format is rejected for an incompatible sampled scalar type.
        let wrong = if kind == "u32" { "i32" } else { "u32" };
        let mismatch = free_sample_value_graph(
            &format!("texture_2d<{wrong}>"),
            &key,
            "textureLoad(source,vec2i(0),0)",
            &format!("textureStore(chain_out,vec2i(id.xy),vec4f(color));"),
        );
        assert!(graph_view_for_p1(&mut frame, &d, &q, &mismatch, &library, &empty).is_err());
        eprintln!(
            "{format:?}: native {kind} {}, {} pixels, wrong-kind rejected",
            if filtered { "sample" } else { "load" },
            pixel.len()
        );
        count += 1;
    }
    assert_eq!(
        library.len(),
        2,
        "graph-only formats cannot allocate material descriptors"
    );
    assert_eq!(frame.material_texture_memory().graph_assembly_bytes, 0);
    eprintln!("native KTX2 formats passed {count}/{}", formats.len());
}

#[test]
#[ignore = "hardware: direct native shape/cardinality reimport and retirement"]
fn p1_direct_graph_only_shape_reload_gpu() {
    use crate::shader_graph::SgSampleView as V;
    let (d, q) = gpu_p1();
    let size = 8;
    let mut res = FrameResources::new(
        &d,
        TextureFormat::Bgra8UnormSrgb,
        (size, size),
        (size, size),
        Default::default(),
    );
    let mut library = TextureLibrary::with_white_layer();
    let empty = TextureLibrary::with_white_layer();
    let key = "reload.ktx2";
    for (view, depth, layers, faces, count, coords, expected) in [
        (
            V::D3,
            2,
            0,
            1,
            2,
            "vec3f(0.5,0.5,0.25+f32(id.x%2u)*0.5)",
            [13, 37, 13, 37],
        ),
        (
            V::D2Array,
            0,
            2,
            1,
            2,
            "vec2f(0.5),i32(id.x%2u)",
            [13, 37, 13, 37],
        ),
        (
            V::Cube,
            0,
            0,
            6,
            6,
            "select(vec3f(1,0,0),vec3f(-1,0,0),id.x%2u!=0u)",
            [13, 37, 13, 37],
        ),
        (
            V::CubeArray,
            0,
            2,
            6,
            12,
            "vec3f(1,0,0),i32(id.x%2u)",
            [13, 157, 13, 157],
        ),
    ] {
        let bytes = (0..count)
            .map(|k| ((13 + 24 * k) % 256) as u8)
            .collect::<Vec<_>>();
        let install = |l: &mut TextureLibrary, payload: &[u8], depth, layers, faces| {
            let b = ktx_native(9, 1, 1, 1, 1, depth, layers, faces, payload);
            l.set_graph_asset(TextureAsset::from_graph_texture(
                key.into(),
                GraphTexture::from_ktx2(&b).unwrap(),
            ));
        };
        install(&mut library, &bytes, depth, layers, faces);
        let expr = format!("textureSampleLevel(source,sg_smp_point_clamp,{coords},0.)");
        let g = free_sample_value_graph(
            view.resource_type().wgsl_name(),
            key,
            &expr,
            "textureStore(chain_out,vec2i(id.xy),color);",
        );
        let original_view = graph_view_for_p1(&mut res, &d, &q, &g, &library, &empty).unwrap();
        assert_eq!(original_view.texture().format(), TextureFormat::R8Unorm);
        assert_free_samples(&d, &q, &mut res, &g, &library, &empty, size, expected);
        let generation = library.graph_asset(key).unwrap().1;
        let pipeline = res.sg_free_compute[0].pipeline.clone();
        let group = res.sg_free_compute[0].group1.clone();
        let changed = bytes.iter().map(|b| 255 - b).collect::<Vec<_>>();
        install(&mut library, &changed, depth, layers, faces);
        assert_ne!(generation, library.graph_asset(key).unwrap().1);
        assert_ne!(
            original_view.texture(),
            graph_view_for_p1(&mut res, &d, &q, &g, &library, &empty)
                .unwrap()
                .texture()
        );
        assert_free_samples(
            &d,
            &q,
            &mut res,
            &g,
            &library,
            &empty,
            size,
            expected.map(|b| 255 - b),
        );
        assert_eq!(pipeline, res.sg_free_compute[0].pipeline);
        assert_ne!(group, res.sg_free_compute[0].group1);
        // Same named key, incompatible physical view: cannot silently bind the old one.
        install(&mut library, &[7], 0, 0, 1);
        res.ensure_free_compute(&d, &q, std::slice::from_ref(&g), &library, &empty);
        assert!(
            res.sg_free_compute.is_empty(),
            "{view:?} must reject 2D after replacement"
        );
        assert_eq!(
            library.retire_unused(&Default::default(), &Default::default()),
            1
        );
        assert!(library.graph_asset(key).is_none());
        res.ensure_free_compute(&d, &q, std::slice::from_ref(&g), &library, &empty);
        assert!(res.sg_free_compute.is_empty());
        install(&mut library, &bytes, depth, layers, faces);
        assert_free_samples(&d, &q, &mut res, &g, &library, &empty, size, expected);
        if matches!(view, V::D2Array | V::CubeArray) {
            let new_count = if view == V::D2Array { 1 } else { 6 };
            install(&mut library, &bytes[..new_count], 0, 1, faces);
            assert_free_samples(&d, &q, &mut res, &g, &library, &empty, size, [13; 4]);
        }
        assert_eq!(library.len(), 2);
        eprintln!(
            "{view:?}: generation, bindgroup rebuild, shape mismatch, removal/recovery, compatible cardinality checked"
        );
    }
}
