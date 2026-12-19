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
    assert!(GraphImageBinding::parse("texture_3d<i32>")
        .unwrap()
        .check(parsed.format, parsed.dimension, 1, Features::empty())
        .is_err());
    assert!(GraphImageBinding::parse("texture_depth_multisampled_2d")
        .unwrap()
        .check(
            TextureFormat::Depth32Float,
            TextureViewDimension::D2,
            1,
            Features::empty()
        )
        .is_err());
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
    let src=format!("@group(1) @binding(0) var source:{ty}; @group(1) @binding(1) var chain_out:texture_storage_2d<rgba8unorm,write>; @compute @workgroup_size(1,1,1) fn cs_main(@builtin(global_invocation_id) id:vec3u){{ let v={value};textureStore(chain_out,vec2i(id.xy),vec4f(v,v,v,1.0)); }}");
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
    let cases=[
      (graph("texture_3d<f32>","volume.ktx2","textureLoad(source,vec3i(0,0,i32(id.x%2u)),0).r"),[13,199,13,199]),
      (graph("texture_3d<f32>","volume.ktx2","textureLoad(source,vec3i(0,0,i32(id.x%2u)),0).r"),[202,37,202,37]),
      (graph("texture_2d<u32>","uint.ktx2","select(0.0,1.0,textureLoad(source,vec2i(0),0).r==4045620583u)"),[255;4]),
      (graph("texture_2d<f32>","load:float.ktx2","select(0.0,1.0,textureLoad(source,vec2i(0),0).r == 0.12345678)"),[255;4]),
      (graph("texture_2d<i32>","sint.ktx2","select(0.0,1.0,textureLoad(source,vec2i(0),0).r==(-16777219))"),[255;4]),
      (graph("texture_multisampled_2d<f32>","target:42:mscolor","textureLoad(source,vec2i(id.xy),i32(id.x%4u)).r"),[31,63,95,127]),
      (graph("texture_depth_multisampled_2d","target:42:msdepth","select(0.0,1.0,textureLoad(source,vec2i(id.xy),i32(id.x%4u)) == f32(id.x%4u+1u)/8.0)"),[255;4]),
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
        let source_key = g
            .graph
            .resources
            .iter()
            .find(|r| r.name == "source")
            .unwrap()
            .texture
            .clone();
        frame.ensure_free_compute(&d, &q, std::slice::from_ref(&g), &library, &empty);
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
        {
            let bytes = slice.get_mapped_range().unwrap();
            for y in 0..size as usize {
                for x in 0..size as usize {
                    assert_eq!(
                        bytes[y * 256 + x * 4],
                        expected[x % 4],
                        "{source_key} ({x},{y})"
                    );
                }
            }
        }
        read.unmap();
        eprintln!("{source_key}: {} checked pixels", size * size);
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
