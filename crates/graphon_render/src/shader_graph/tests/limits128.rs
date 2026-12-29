use super::*;

const LIMIT: usize = 128;
const LAST: usize = LIMIT - 1;
const GENERATION: u64 = 0xffc0_2468_7fc0_1357;

fn property(index: usize) -> SgParam {
    SgParam {
        name: format!("p{index:03}"),
        default: SgParamValue::Scalar(index as f32),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    }
}

fn host(kind: SgKind) -> ShaderGraph {
    let mut g = ShaderGraph::new_material_pass("128 Properties", 1, false);
    g.kind = kind;
    g.nodes[0].kind = match kind {
        SgKind::Surface => SgNodeKind::SurfaceOutput,
        SgKind::Glass => SgNodeKind::GlassOutput,
        SgKind::Post => SgNodeKind::PostOutput,
        SgKind::Sky => SgNodeKind::SkyOutput,
        SgKind::Compute => SgNodeKind::ComputeOutput,
        SgKind::Particle => SgNodeKind::ParticleOutput,
        SgKind::Volume => SgNodeKind::VolumeOutput,
        SgKind::Decal => SgNodeKind::DecalOutput,
        SgKind::MaterialPass => g.nodes[0].kind.clone(),
        SgKind::Free | SgKind::Function => unreachable!("no own material page"),
    };
    g.params = (0..LIMIT).map(property).collect();
    g.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::ParamScalar {
            name: property(LAST).name,
        },
    ));
    g.edges.push(e(2, 0, 1, 0));
    g
}

fn source(g: &ShaderGraph) -> Result<String, SgError> {
    if g.kind == SgKind::MaterialPass {
        return material_pass_fragment_source(
            include_str!("../../../../../shaders/material_pass.wgsl"),
            g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
            &super::material_pass::layout_one_color(),
        );
    }
    fragment_source(template_for(g.kind).unwrap().0, Some(g))
}

#[test]
fn all_uniform_hosts_compile_property_128_and_reject_129() {
    assert_eq!(MAX_SG_PARAMS, LIMIT);
    for kind in [
        SgKind::Surface,
        SgKind::Glass,
        SgKind::Post,
        SgKind::Sky,
        SgKind::Compute,
        SgKind::Particle,
        SgKind::Volume,
        SgKind::Decal,
        SgKind::MaterialPass,
    ] {
        let g = host(kind);
        let mut g = ShaderGraph::from_gsg_str(&g.to_gsg_string().unwrap()).unwrap();
        let wgsl = source(&g).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        validate_wgsl(&wgsl).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert!(
            wgsl.contains(&format!("sg_params.data[{LAST}]")),
            "{kind:?}: last dynamic row not read"
        );
        g.params.push(property(LIMIT));
        assert!(
            matches!(source(&g), Err(SgError::BadParams { .. })),
            "{kind:?}: property 129 did not fail validation"
        );
    }
}

#[test]
fn vertex_and_rt_displacement_can_read_property_128() {
    for kind in [SgKind::Surface, SgKind::Glass] {
        let mut g = host(kind);
        g.nodes.push(n(3, 0., 0., SgNodeKind::VertexOutput));
        g.edges.clear(); // Only vertex deformation, never recovered via fragment path.
        g.edges.push(e(2, 0, 3, 0));
        let raster = source(&g).unwrap();
        validate_wgsl(&raster).unwrap();
        assert!(
            raster.contains(&format!("sg_params.data[{LAST}]")),
            "{kind:?}"
        );
        if kind == SgKind::Surface {
            let rt = vertex_compute_source(
                MESH_WGSL,
                include_str!("../../../../../shaders/triangle_vertex_displacement.wgsl"),
                &g,
                &g.resolve_statics(&BTreeMap::new()),
                &NoFnSource,
                &SgCustomParams::default(),
            )
            .unwrap();
            validate_wgsl(&rt).unwrap();
            let prefix = rt.find("fn cs_rt_vertex").unwrap();
            assert!(
                rt[prefix..].contains(&format!("sg_params.data[{LAST}]")),
                "RT displacement must read the highest property"
            );
        }
    }
}

// One material has a scalar in row 127, another the last element of an array,
// and two others have different typed resource shapes. All occupy adjacent pages.
fn page_case(case: usize) -> [f32; SG_PARAMS_PAGE_FLOATS] {
    let mut g = host(SgKind::Surface);
    g.nodes.truncate(1);
    g.edges.clear();
    g.params[0].default = SgParamValue::Scalar(case as f32);
    let mut overrides = BTreeMap::new();
    if case == 0 {
        overrides.insert(property(LAST).name, SgParamValue::Scalar(217.5));
    } else if case == 1 {
        g.params.truncate(LIMIT - 8 + 1);
        let a = g.params.last_mut().unwrap();
        a.count = Some(8);
        a.array_defaults = vec![2.; 8];
        overrides.insert(format!("{}[7]", a.name), SgParamValue::Scalar(-85.25));
    } else {
        let p = &mut g.params[LAST];
        p.default = SgParamValue::Texture(SgTexture::default());
        let name = p.name.clone();
        let kind = if case == 2 {
            SgNodeKind::TextureAssetParameter {
                name: name.clone(),
                legacy_clamp: None,
            }
        } else {
            SgNodeKind::TextureArrayParameter { name: name.clone() }
        };
        g.nodes.push(n(2, 0., 0., kind));
        overrides.insert(
            name,
            SgParamValue::Texture(SgTexture {
                path: "typed/selected.ktx2".into(),
                tiling: [3., 7.],
                offset: [-0.5, 0.25],
            }),
        );
    }
    g.nodes.push(n(
        3,
        0.,
        0.,
        SgNodeKind::ConstantScalar {
            value: 30.5 + case as f32,
        },
    ));
    let (page, missing, _) = params_page_with_texture_identities(
        &g,
        &mut |p| (p == "typed/selected.ktx2").then_some((79, true)),
        &overrides,
        &mut |id, data, array| (id == 79 && data && array == (case == 3)).then_some(GENERATION),
    );
    assert!(missing.is_empty(), "{missing:?}");
    page
}

fn expected(case: usize) -> [[u32; 4]; 4] {
    let typed = case >= 2;
    let descriptor = if typed {
        [79, 1, GENERATION as u32, (GENERATION >> 32) as u32]
    } else {
        [0; 4]
    };
    let value = match case {
        0 => 217.5f32,
        1 => -85.25,
        _ => 79.0,
    };
    [
        [value.to_bits(), (30.5 + case as f32).to_bits(), 0, 0],
        descriptor,
        if typed {
            [3.0f32, 7.0, -0.5, 0.25].map(f32::to_bits)
        } else {
            [0; 4]
        },
        [0; 4],
    ]
}

#[test]
fn last_property_array_override_generation_and_uv_do_not_alias_constant_bank() {
    assert_eq!(SG_TEX_TRANSFORM_BASE, LIMIT);
    assert_eq!(SG_CONST_BASE, 2 * LIMIT);
    assert_eq!(SG_PAGE_ROWS, 2 * LIMIT + MAX_SG_CONSTS);
    for case in 0..4 {
        let page = page_case(case);
        let want = expected(case);
        assert_eq!(page[LAST * 4].to_bits(), want[0][0]);
        assert_eq!(page[SG_CONST_BASE * 4].to_bits(), want[0][1]);
        if case >= 2 {
            assert_eq!(page[LAST * 4 + 1], if case == 2 { 1.25 } else { 1.125 });
            assert_eq!(page[LAST * 4 + 2].to_bits(), want[1][2]);
            assert_eq!(page[LAST * 4 + 3].to_bits(), want[1][3]);
        }
        let uv = (SG_TEX_TRANSFORM_BASE + LAST) * 4;
        assert_eq!(
            page[uv..uv + 4]
                .iter()
                .map(|f| f.to_bits())
                .collect::<Vec<_>>(),
            want[2]
        );
    }
}

#[test]
#[ignore = "hardware GPU: validates dynamic uniform offsets, typed IDs and last property row"]
fn gpu_last_property_across_adjacent_uniform_pages() {
    use wgpu::util::DeviceExt;
    let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(
        &wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        },
    ))
    .expect("hardware GPU");
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let pages: Vec<_> = (0..4).flat_map(page_case).collect();
    let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Four adjacent SG128 pages"),
        contents: bytemuck::cast_slice(&pages),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let size = 4 * 4 * 16;
    let make_buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = make_buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let readback = make_buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
    let program = format!(
        r#"{decl}
{resource}
@group(0) @binding(0) var<storage, read_write> results: array<vec4u>;
@compute @workgroup_size(1) fn main() {{
 let k=u32(sg_params.data[0].x);
 let row=sg_params.data[{LAST}];
 let is_array=k==3u;
 results[k*4u]=vec4u(bitcast<u32>(row.x),bitcast<u32>(sg_params.data[{SG_CONST_BASE}].x),0u,0u);
 results[k*4u+1u]=sg_resource_parameter(row,is_array);
 results[k*4u+2u]=bitcast<vec4u>(sg_params.data[{uv}]);
 results[k*4u+3u]=sg_resource_parameter(row,!is_array);
}}"#,
        decl = sg_params_decls(SgKind::Compute, 0),
        resource = include_str!("../../../../../shaders/sg_texture_ref.wgsl"),
        uv = SG_TEX_TRANSFORM_BASE + LAST
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(program.into()),
    });
    let binding = |binding, ty, dynamic| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            binding(
                0,
                wgpu::BufferBindingType::Storage { read_only: false },
                false,
            ),
            binding(5, wgpu::BufferBindingType::Uniform, true),
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&pl),
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: output.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &input,
                    offset: 0,
                    size: wgpu::BufferSize::new((SG_PARAMS_PAGE_FLOATS * 4) as u64),
                }),
            },
        ],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for case in 0..4 {
            pass.set_bind_group(0, &bg, &[crate::resources::sg_params_page_offset(case)]);
            pass.dispatch_workgroups(1, 1, 1);
        }
    }
    enc.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit([enc.finish()]);
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let words: &[u32] = bytemuck::cast_slice(&mapped);
    let want: Vec<u32> = (0..4)
        .flat_map(|case| expected(case).into_iter().flatten())
        .collect();
    assert_eq!(words, want);
}

#[test]
fn untagged_wgsl_import_round_trips_slot_127_without_moving_old_names() {
    let g = host(SgKind::Surface);
    let src = fragment_source_export(MESH_WGSL, &g, &NoFnSource).unwrap();
    assert!(
        !src.starts_with(SG_EXPORT_HEADER),
        "must exercise the untagged reverse importer"
    );
    let g = crate::shader_graph_import::wgsl_to_graph(&src).unwrap();
    let mut names: Vec<_> = g.params.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names.len(), LIMIT);
    assert_eq!((names[0], names[15], names[99]), ("p00", "p15", "p99"));
    let accessed = g
        .nodes
        .iter()
        .find_map(|n| match &n.kind {
            SgNodeKind::ParamScalar { name } => Some(name.as_str()),
            _ => None,
        })
        .unwrap();
    assert_eq!(names[LAST], accessed);
    let back = fragment_source_export(MESH_WGSL, &g, &NoFnSource).unwrap();
    assert!(back.contains(&format!("sg_params.data[{LAST}].x")));
    validate_wgsl(&back).unwrap();
}

#[test]
fn old_tagged_texture_export_upgrades_uv_and_rejects_bad_row() {
    let mut g = host(SgKind::Surface);
    g.params.truncate(16);
    g.params[15].default = SgParamValue::Texture(SgTexture::default());
    g.nodes.truncate(1);
    g.edges.clear();
    g.nodes.push(n(
        2,
        0.,
        0.,
        SgNodeKind::TextureAssetParameter {
            name: g.params[15].name.clone(),
            legacy_clamp: None,
        },
    ));
    let sample = SgNodeKind::SampleTexture {
        mip: SgMipMode::Standard,
        ty: Default::default(),
        space: Default::default(),
    };
    let tex_port = sample.texture_asset_input().unwrap() as u32;
    g.nodes.push(n(3, 0., 0., sample));
    g.edges.extend([e(2, 0, 3, tex_port), e(3, 0, 1, 0)]);
    let current = fragment_source_export(MESH_WGSL, &g, &NoFnSource)
        .unwrap()
        .replace("\r\n", "\n");
    assert!(current.starts_with(SG_EXPORT_HEADER));
    let current_hdr = sg_params_decls(SgKind::Surface, 1);
    let old_hdr = sg_params_decls_with_banks(SgKind::Surface, 1, 16, 32, 48);
    assert!(current.contains(&current_hdr));
    let uv = format!("sg_params.data[{}]", SG_TEX_TRANSFORM_BASE + 15);
    assert!(current.contains(&uv));
    let old = current
        .replacen(&current_hdr, &old_hdr, 1)
        .replace(&uv, "sg_params.data[31]");
    let back = crate::shader_graph_import::wgsl_to_graph(&old).unwrap();
    assert_eq!(back.params.len(), 16);
    assert_eq!(
        fragment_source_export(MESH_WGSL, &back, &NoFnSource)
            .unwrap()
            .replace("\r\n", "\n"),
        current
    );
    let corrupt = old.replacen("sg_params.data[31]", "sg_params.data[48]", 1);
    assert!(crate::shader_graph_import::wgsl_to_graph(&corrupt).is_err());
}
