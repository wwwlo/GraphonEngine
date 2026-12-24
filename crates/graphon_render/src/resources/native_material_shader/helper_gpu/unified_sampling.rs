//! Sampling contracts on the native GPU. The reads below are expressions emitted
//! by the Surface graph compiler, not handwritten substitutes for its samplers.
use super::{sample_on_pipeline, sample_pipeline, FrameResources, TextureLibrary, TextureRole};
use crate::{
    scalar_texture::{ScalarTexture, KTX2},
    shader_graph::{
        fragment_source, SgEdge, SgMipMode, SgNode, SgNodeKind, SgTextureObj, ShaderGraph,
        MESH_WGSL,
    },
    textures::TextureAsset,
};
use wgpu::*;

fn generated_read(resource: SgNodeKind, consumer: SgNodeKind, defaults: &[(&str, &str)]) -> String {
    let mut graph = ShaderGraph::new_surface("logical sampling acceptance");
    let output = graph.nodes[0].id;
    let input = consumer
        .inputs()
        .iter()
        .position(|p| p.name == "texture")
        .unwrap() as u32;
    let mut node = SgNode::new(102, [0.; 2], consumer);
    node.defaults
        .extend(defaults.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    graph
        .nodes
        .extend([SgNode::new(101, [0.; 2], resource), node]);
    graph.edges.extend([
        SgEdge {
            from_node: 101,
            from_port: 0,
            to_node: 102,
            to_port: input,
        },
        SgEdge {
            from_node: 102,
            from_port: 0,
            to_node: output,
            to_port: 0,
        },
    ]);
    let source = fragment_source(MESH_WGSL, Some(&graph)).expect("compile connected texture input");
    source
        .lines()
        .find_map(|line| line.trim().strip_prefix("let sg102_0 = "))
        .and_then(|line| line.strip_suffix(';'))
        .expect("compiled consumer expression")
        .to_owned()
}

// Only two tiny mip levels, laid out smallest first as required by KTX2. A
// single-slice array has layerCount=1, not 0 (the latter denotes a 2D image).
fn scalar_asset(
    name: &str,
    bpp: u32,
    layers: u32,
    value: impl Fn(u32, u32, u32, u32) -> u16,
) -> TextureAsset {
    let dfd = 80 + 24 * 2;
    let mut b = vec![0; dfd + 44];
    b[..12].copy_from_slice(KTX2);
    for (offset, v) in [
        (12, if bpp == 1 { 9u32 } else { 70 }),
        (16, bpp),
        (20, 4),
        (24, 4),
        (32, layers),
        (36, 1),
        (40, 2),
        (48, dfd as u32),
        (52, 44),
        (dfd, 44),
        (dfd + 40, if bpp == 1 { 255 } else { 65535 }),
    ] {
        b[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
    }
    b[dfd + 8..dfd + 10].copy_from_slice(&2u16.to_le_bytes());
    b[dfd + 10..dfd + 12].copy_from_slice(&40u16.to_le_bytes());
    b[dfd + 12..dfd + 15].copy_from_slice(&[1, 1, 1]);
    b[dfd + 20] = bpp as u8;
    b[dfd + 30] = (bpp * 8 - 1) as u8;
    for m in (0..2u32).rev() {
        let start = b.len();
        for k in 0..layers.max(1) {
            for y in 0..(4 >> m) {
                for x in 0..(4 >> m) {
                    b.extend_from_slice(&value(k, m, x, y).to_le_bytes()[..bpp as usize]);
                }
            }
        }
        let entry = 80 + m as usize * 24;
        let len = (b.len() - start) as u64;
        b[entry..entry + 8].copy_from_slice(&(start as u64).to_le_bytes());
        b[entry + 8..entry + 16].copy_from_slice(&len.to_le_bytes());
        b[entry + 16..entry + 24].copy_from_slice(&len.to_le_bytes());
    }
    TextureAsset::from_scalar(
        name.into(),
        ScalarTexture::from_ktx2(&b).expect("fixture KTX2"),
    )
}

#[test]
#[ignore = "hardware GPU with R16_UNORM and material slots"]
fn unified_sampler_logical_pixels_gpu() {
    use SgMipMode::{Gradient, Lod};
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        required_features: Features::TEXTURE_FORMAT_16BIT_NORM,
        ..Default::default()
    }))
    .unwrap();
    let mut resources = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (32, 32),
        (32, 32),
        Default::default(),
    );
    let colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    // A neighbouring allocation uses the same pool but contains different data.
    data.push_asset(scalar_asset("other-array", 2, 2, |_, _, _, _| 0xeeee));
    let arr = data.push_asset(scalar_asset("three-slices", 2, 3, |k, m, x, y| {
        (0x1234 + 0x2345 * k + 0x100 * m + x + 4 * y) as u16
    }));
    let single = data.push_asset(scalar_asset("one-slice-array", 1, 1, |_, m, x, y| {
        (51 + 40 * m + 8 * x + 4 * y) as u16
    }));
    let map = data.push_asset(scalar_asset("linear-height", 2, 0, |_, m, x, y| {
        if m == 0 {
            ((x + 4 * y) * 4096) as u16
        } else {
            32768
        }
    }));
    assert!(arr >= 3, "material ID must not be a valid index 0..3");
    resources.ensure_textures(&device, &queue, &colors, &data);
    for (id, fmt, slices) in [(arr, 15, 3), (single, 14, 1), (map, 15, 1)] {
        let d = resources
            .checked_texture_descriptor(TextureRole::Data, id, data.generation(id as usize))
            .unwrap();
        assert_eq!((d.format_code(), d.slice_count()), (fmt, slices));
        assert!(
            d.slot_plus_one != 0 && !data.asset(id as usize).has_cpu_pixels(),
            "native view, no RGBA preview"
        );
    }
    let generation = |id: u32| data.generation(id as usize);
    let array = |id, gen| SgNodeKind::BakedTextureArrayAsset {
        layer: id,
        generation: Some(gen),
        role: SgTextureObj::MaterialData,
    };
    let plane = |id, gen| SgNodeKind::BakedTextureAsset2D {
        layer: id,
        generation: Some(gen),
        role: SgTextureObj::MaterialData,
    };
    let layer_read = |id, gen, idx: &str, uv: &str, lod: &str| {
        generated_read(
            array(id, gen),
            SgNodeKind::SampleTextureArray { mip: Lod },
            &[("uv", uv), ("index", idx), ("lod", lod)],
        )
    };
    let height = |gen| {
        generated_read(
            plane(map, gen),
            SgNodeKind::NormalFromHeight { mip: Lod },
            &[
                ("uv", "vec2f(0.375)"),
                ("lod", "0.0"),
                ("offset", "0.25"),
                ("strength", "1.0"),
            ],
        )
    };
    let tri = |gen| {
        generated_read(
            plane(map, gen),
            SgNodeKind::TriplanarTexture {
                mip: Lod,
                path: String::new(),
                sampler: None,
                clamp: false,
            },
            &[
                ("world", "vec3f(0.125,0.375,0.625)"),
                ("normal", "vec3f(1,2,1)"),
                ("tiling", "1.0"),
                ("sharpness", "1.0"),
                ("lod", "0.0"),
            ],
        )
    };
    let grad = generated_read(
        array(arr, generation(arr)),
        SgNodeKind::SampleTextureArray { mip: Gradient },
        &[
            ("index", "2.0"),
            ("uv", "vec2f(0.25)"),
            ("ddx", "vec2f(0.5,0.0)"),
            ("ddy", "vec2f(0.0,0.5)"),
        ],
    );
    let reads = [
        layer_read(arr, generation(arr), "0.0", "vec2f(0.125)", "0.0"),
        layer_read(arr, generation(arr), "1.0", "vec2f(0.375)", "0.0"),
        grad,
        layer_read(single, generation(single), "0.0", "vec2f(0.125)", "0.0"),
        layer_read(single, generation(single), "1.0", "vec2f(0.125)", "0.0"),
        layer_read(arr, generation(arr), "-1.0", "vec2f(0.125)", "0.0"),
        layer_read(arr, generation(arr), "3.0", "vec2f(0.125)", "0.0"),
        layer_read(arr, generation(arr) ^ 1, "1.0", "vec2f(0.125)", "0.0"),
        layer_read(map, generation(map), "0.0", "vec2f(0.125)", "0.0"), // plain 2D is not a one-slice array
        height(generation(map)),
        tri(generation(map)),
        height(generation(map) ^ 1),
        tri(generation(map) ^ 1),
        layer_read(single, generation(single), "0.0", "vec2f(1.0,0.25)", "0.0"),
        layer_read(single, generation(single), "0.0", "vec2f(0.25)", "1.0"),
    ];
    let mut shader = format!(
        "{}\n@group(0) @binding(3) var material_tex:texture_2d_array<f32>;\n\
        @group(0) @binding(6) var material_data_tex:texture_2d_array<f32>;\n\
        @group(0) @binding(4) var material_sampler:sampler;\n\
        @group(1) @binding(0) var<storage,read_write> output:array<vec4f,{}>;\n\
        @compute @workgroup_size(1) fn cs() {{\n",
        include_str!("../../../../../../shaders/sg_texture_ref.wgsl"),
        reads.len()
    );
    for (i, expr) in reads.iter().enumerate() {
        shader.push_str(&format!("output[{i}] = vec4f({expr},1.0);\n"));
    }
    shader.push('}');
    let pipeline = sample_pipeline(&device, shader);
    let s16 = |v: u32| [v as f32 / 65535., 0., 0., 1.];
    let s8 = |v: u32| [v as f32 / 255., 0., 0., 1.];
    let bad = [1., 0., 1., 1.];
    let slope = glam::vec3(-16384. / 65535., -65536. / 65535., 1.)
        .normalize()
        .extend(1.)
        .to_array();
    for (label, sampler, filtered) in [
        ("point clamp", SamplerDescriptor::default(), s8(51 + 24 + 4)),
        (
            "linear repeat",
            SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                ..Default::default()
            },
            s8(51 + 12 + 2),
        ),
    ] {
        let actual = sample_on_pipeline(
            &device,
            &queue,
            &resources,
            &device.create_sampler(&sampler),
            None,
            &pipeline,
            reads.len() as u64,
        );
        let expected = [
            s16(0x1234),
            s16(0x1234 + 0x2345 + 5),
            s16(0x1234 + 0x2345 * 2 + 0x100),
            s8(51),
            bad,
            bad,
            bad,
            bad,
            bad,
            slope,
            s16(26624),
            bad,
            bad,
            filtered,
            s8(91),
        ];
        for (i, (a, e)) in actual.chunks_exact(4).zip(expected).enumerate() {
            assert!(
                a.iter().zip(e).all(|(v, t)| (*v - t).abs() <= 2e-5),
                "{label} case {i}: {a:?} != {e:?}"
            );
        }
        eprintln!(
            "{} / {label}: {} verified pixels, slices={:?}/{:?}/{:?}, normal={:?}, triplanar={:?}",
            adapter.get_info().name,
            reads.len(),
            &actual[0..4],
            &actual[4..8],
            &actual[8..12],
            &actual[36..40],
            &actual[40..44]
        );
    }
}

/// Exercise the production Blackboard page through a live uniform. A cached
/// pipeline keeps the old identity when the logical ID is recycled.
#[test]
#[ignore = "hardware GPU and native material slots"]
fn unified_sampler_blackboard_aba_gpu() {
    use crate::shader_graph::params_page_with_texture_identities;
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (32, 32),
        (32, 32),
        Default::default(),
    );
    let mut colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let id = colors.push("blackboard red".into(), &[255, 0, 0, 255], 1, 1);
    let arr = data.push_asset(scalar_asset("blackboard array", 1, 1, |_, _, _, _| 255));
    res.ensure_textures(&device, &queue, &colors, &data);
    let row = |logical: u32, generation: u64, array: bool| -> [f32; 4] {
        let kind = if array {
            "texture-array-parameter"
        } else {
            "texture-asset-parameter"
        };
        let graph = ShaderGraph::from_gsg_str(&format!(
            r#"
version: 3
kind: surface
name: Blackboard capture
params:
  - {{name: Map, default: {{path: textures/map.ktx2}}}}
nodes:
  - {{id: 1, kind: surface-output, pos: [0,0]}}
  - {{id: 2, kind: {kind}, name: Map, pos: [0,0]}}
edges: []
"#
        ))
        .unwrap();
        let (page, errors, _) = params_page_with_texture_identities(
            &graph,
            &mut |_| Some((logical, array)),
            &Default::default(),
            &mut |id, role, shape| {
                (id == logical && role == array && shape == array).then_some(generation)
            },
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(page[1], if array { 1.125 } else { 0.25 });
        assert_eq!(
            (page[2].to_bits(), page[3].to_bits()),
            (generation as u32, (generation >> 32) as u32)
        );
        page[..4].try_into().unwrap()
    };
    let shader = format!(
        "{}\n{}",
        include_str!("../../../../../../shaders/sg_texture_ref.wgsl"),
        r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;
@group(1) @binding(0) var<storage,read_write> output: array<vec4f,9>;
@group(1) @binding(2) var<uniform> page: array<vec4f,9>;
@compute @workgroup_size(1) fn cs() {
    for(var i=0u; i<5u; i++) {
        output[i] = sg_resource_sample_level(sg_resource_parameter(page[i], false),sm,vec2f(.5),0.);
    }
    for(var i=5u; i<8u; i++) {
        output[i] = sg_resource_array_level(sg_resource_parameter(page[i], true),sm,vec2f(.5),0,0.);
    }
    output[8] = sg_resource_sample_level(sg_resource_parameter(page[8],false),sm,vec2f(.5),0.);
}
"#
    );
    let pipeline = sample_pipeline(&device, shader);
    let sampler = device.create_sampler(&Default::default());
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("Blackboard captured rows"),
        size: 9 * 16,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let make_rows = |plane: [f32; 4], array: [f32; 4]| {
        let mut rows = [
            plane, plane, plane, plane, plane, array, array, plane, array,
        ];
        rows[1][2] = f32::from_bits(plane[2].to_bits() ^ 1);
        rows[2][3] = f32::from_bits(plane[3].to_bits() ^ 1);
        rows[3][1] = 0.125;
        rows[4][1] = 0.375;
        rows[6][1] = 1.25;
        rows
    };
    let old = colors.generation(id as usize);
    let array_row = row(arr, data.generation(arr as usize), true);
    let old_rows = make_rows(row(id, old, false), array_row);
    let upload = |rows: &[[f32; 4]; 9]| queue.write_buffer(&uniform, 0, bytemuck::cast_slice(rows));
    let read = |r: &FrameResources| {
        super::sample_on_pipeline_with_params(
            &device,
            &queue,
            r,
            &sampler,
            None,
            Some(&uniform),
            &pipeline,
            9,
        )
    };
    let bad = [1., 0., 1., 1.];
    let expected = |plane| {
        [
            plane,
            bad,
            bad,
            bad,
            bad,
            [1., 0., 0., 1.],
            bad,
            bad,
            bad,
        ]
        .concat()
    };
    upload(&old_rows);
    assert_eq!(
        read(&res),
        expected([1., 0., 0., 1.]),
        "fresh red and array"
    );
    assert_eq!(
        colors.retire_unused(&Default::default(), &Default::default()),
        1
    );
    let reused = colors.push("blackboard reused blue".into(), &[0, 0, 255, 255], 1, 1);
    assert_eq!(reused, id);
    res.upload_texture_layers_subset(&device, &queue, &colors, &data, &[id as usize], &[]);
    assert_eq!(
        read(&res),
        expected(bad),
        "old page after ABA, no fresh lookup"
    );
    let new = colors.generation(id as usize);
    assert_ne!(old, new);
    upload(&make_rows(row(id, new, false), array_row));
    let last = read(&res);
    assert_eq!(
        last,
        expected([0., 0., 1., 1.]),
        "fresh blue and unchanged array"
    );
    eprintln!("{}: 27 uniform page readbacks, ABA slot {id} generation {old} -> {new}; fresh {:?}, array {:?}",
        adapter.get_info().name,&last[..4],&last[20..24]);
}
