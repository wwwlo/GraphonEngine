use super::*;

/// Две выходных ноды — ошибка конфигурации.
#[test]
fn multiple_outputs_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "двойной".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::OutputCount { found: 2 }
    );
}

// Decal host: compiled as a callable function inside the tiled pass.
#[test]
fn decal_domain_round_trip_and_codegen() {
    let mut g = ShaderGraph::new_decal("decal");
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::Uv));
    g.edges.push(e(2, 0, 1, 0));
    g.nodes.push(n(3, 0.0, 0.0, SgNodeKind::SceneDepth));
    g.edges.push(e(3, 0, 1, 7));
    let g = ShaderGraph::from_gsg_str(&g.to_gsg_string().unwrap()).unwrap();
    assert_eq!(g.kind, SgKind::Decal);
    let (base, finals) = template_for(SgKind::Decal).unwrap();
    assert_eq!(finals.len(), SgNodeKind::DecalOutput.inputs().len());
    let src = fragment_source(base, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("fn decal_graph_1"));
    assert!(src.contains("case 1u:"));
}

#[test]
fn decal_domain_rejects_surface_only_nodes() {
    let mut g = ShaderGraph::new_decal("bad decal");
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::SceneColor));
    g.edges.push(e(2, 0, 1, 0));
    let (base, _) = template_for(SgKind::Decal).unwrap();
    assert!(matches!(
        fragment_source(base, Some(&g)),
        Err(SgError::NodeKindForbidden { .. })
    ));
}

#[test]
fn decal_domain_texture_mip_replay_validates() {
    for mip in [SgMipMode::Standard, SgMipMode::Lod, SgMipMode::Gradient] {
        let mut g = ShaderGraph::new_decal("mip");
        g.params.push(SgParam {
            name: "tex".into(),
            default: SgParamValue::Texture(SgTexture::default()),
            is_static: false,
            exposed: true,
            options: None,
            range: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        g.nodes.push(n(
            2,
            0.0,
            0.0,
            SgNodeKind::ParamTexture {
                name: "tex".into(),
                clamp: false,
                mip,
            },
        ));
        g.edges.push(e(2, 0, 1, 0));
        let src = fragment_source(template_for(SgKind::Decal).unwrap().0, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        if mip == SgMipMode::Standard {
            assert!(src.contains("decal_sample(1u,"));
            assert!(src.contains("decal_graph_1_body(in_x,"));
            assert!(src.contains("decal_graph_1_body(in_y,"));
        } else {
            assert!(!src.contains("let replay_x ="));
        }
    }
}

#[test]
fn decal_domain_storage_layout_matches_wgsl() {
    let base = template_for(SgKind::Decal).unwrap().0;
    let src = crate::resources::resolve_imports(base);
    let module = naga::front::wgsl::parse_str(&src).unwrap();
    let mut layout = naga::proc::Layouter::default();
    layout.update(module.to_ctx()).unwrap();
    for (handle, ty) in module.types.iter() {
        match ty.name.as_deref() {
            Some("Decal") => assert_eq!(
                u64::from(layout[handle].size),
                crate::resources::DECAL_RECORD_SIZE
            ),
            Some("SgParams") => assert_eq!(layout[handle].size as usize, SG_PARAMS_PAGE_FLOATS * 4),
            Some("DecalFrame") => {
                if let naga::TypeInner::Struct { members, .. } = &ty.inner {
                    assert_eq!(
                        u64::from(members[1].offset),
                        crate::resources::DECAL_PAGES_OFFSET
                    );
                    assert_eq!(
                        u64::from(members[2].offset),
                        crate::resources::DECAL_TILES_OFFSET
                    );
                }
            }
            _ => {}
        }
    }
}

// ── Volume host ────────────────────────────────────────────────────────────

#[test]
fn volume_graph_codegen_validates() {
    let g = ShaderGraph::new_volume("volume");
    let (template, _) = template_for(SgKind::Volume).unwrap();
    let src = fragment_source(template, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("volume_ray_sphere_local"));
    assert!(src.contains("volume_ray_box_local"));
    assert!(src.contains("volume_params.world_to_local"));
    assert!(src.contains("frustum_origin_view(in.uv)"));
    assert!(src.contains("linear_depth(depth)*ray_scale"));
    assert!(src.contains("trans*(scattering+v.emission)*weight"));
    assert!(src.contains("volume_sun_shadow(world)"));
    assert_eq!(src.matches("hg_phase(dot(rd, l), g)").count(), 2);
    assert!(src.contains("volume_light_transmittance("));
    assert!(src.contains("i32(volume_params.settings.z + 0.5)"));
    assert!(src.contains("point_shadow_factor("));
    assert!(src.contains("@group(0) @binding(1) var<uniform> point_lights"));
    assert!(src.contains("@group(1) @binding(5) var sun_shadow_atlas"));
    assert!(src.contains("@group(1) @binding(7) var point_shadow_atlas"));
}

#[test]
fn volume_uvw_drives_texture3d_density() {
    let mut g = ShaderGraph::new_volume("smoke");
    g.nodes.push(n(3, 0.0, 0.0, SgNodeKind::VolumeUVW));
    g.edges.push(e(3, 0, 1, 0));
    let (template, _) = template_for(SgKind::Volume).unwrap();
    let src = fragment_source(template, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg3_0 = (in.local * 0.5 + vec3f(0.5));"));
    assert!(src.contains("textureSampleLevel(volume_tex, volume_sampler"));
}

#[test]
fn volume_texture_rgba_outputs_are_append_only() {
    let mut g = ShaderGraph::new_volume("rgba volume");
    // new_volume already has port 0 (R) -> density. Append RGB -> albedo.
    g.edges.push(e(1, 1, 2, 1));
    let (template, _) = template_for(SgKind::Volume).unwrap();
    let src = fragment_source(template, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert_eq!(SgNodeKind::VolumeTexture.outputs()[0], SgType::Scalar);
    assert_eq!(SgNodeKind::VolumeTexture.outputs()[1], SgType::Vec3);
    assert!(src.contains(".r;"));
    assert!(src.contains(".rgb;"));
}

#[test]
fn volume_position_is_world_raymarch_position() {
    let mut g = ShaderGraph::new_volume("world position");
    g.nodes.push(n(3, 0.0, 0.0, SgNodeKind::VolumePosition));
    g.nodes.push(n(4, 100.0, 0.0, SgNodeKind::Length));
    g.edges.push(e(3, 0, 4, 0));
    g.edges.push(e(4, 0, 2, 0));
    let (template, _) = template_for(SgKind::Volume).unwrap();
    let src = fragment_source(template, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg3_0 = in.world;"));
}

// ── Vertex-стадия (SG18b) ──

/// SG15a: пустой compute-граф валиден на шаблоне compute_graph.wgsl,
/// дефолт — vec4f(1.0); textureStore читает sg_color после блока.
#[test]
fn compute_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
        edges: vec![],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_color = vec4f(1.0);"));
    assert!(src.contains("textureStore(chain_out, vec2i(gid.xy), sg_color);"));
}

/// SG15a: фрагментные ноды в compute-графе — NodeKindForbidden
/// (не невнятная ошибка naga про отсутствующий in.uv).
#[test]
fn fragment_node_in_compute_is_forbidden() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "перепутал".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: Default::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::ComputeOutput),
        ],
        edges: vec![e(1, 0, 2, 0)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        fragment_source(COMPUTE_WGSL, Some(&g)).unwrap_err(),
        SgError::NodeKindForbidden {
            node: 1,
            reason: "нода недоступна в compute-графе".into(),
        }
    );
}

/// SG15b: compute-ноды эмитят textureLoad по фиксированным биндингам;
/// полный модуль валиден (naga). Одна общая нода PixelCoord кормит все
/// загрузки — pix-входы совпадают байт-в-байт.
#[test]
fn compute_nodes_codegen_and_validate() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute-ноды".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::PixelCoord),
            n(2, 0.0, 0.0, SgNodeKind::DepthLoad),
            n(3, 0.0, 0.0, SgNodeKind::Gbuffer1Load),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::PyramidLoad),
            n(6, 0.0, 0.0, SgNodeKind::TextureLevels),
            n(7, 0.0, 0.0, SgNodeKind::ChainLoad),
            n(8, 0.0, 0.0, SgNodeKind::SplitVec3),
            n(9, 0.0, 0.0, SgNodeKind::SplitVec4),
            n(10, 0.0, 0.0, SgNodeKind::CombineVec4),
            n(12, 0.0, 0.0, SgNodeKind::Multiply),
            n(13, 0.0, 0.0, SgNodeKind::Multiply),
            n(11, 0.0, 0.0, SgNodeKind::ComputeOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(1, 0, 3, 0),
            e(1, 0, 5, 0),
            e(4, 0, 5, 1), // level
            e(1, 0, 7, 0),
            e(3, 0, 8, 0),
            e(8, 0, 10, 0), // normal.x
            e(8, 1, 10, 1), // normal.y
            e(2, 0, 12, 0), // depth × пирамида × уровни — все в достижимые
            e(5, 0, 12, 1),
            e(12, 0, 13, 0),
            e(6, 0, 13, 1),
            e(13, 0, 10, 2),
            e(9, 3, 10, 3), // chain.w
            e(7, 0, 9, 0),
            e(10, 0, 11, 0),
        ],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_0 = vec2f(gid.xy);"));
    assert!(src.contains("let sg2_0 = textureLoad(g_depth, vec2i(sg1_0), 0);"));
    assert!(src.contains("let sg3_0 = textureLoad(g_normal_rough, vec2i(sg1_0), 0).xyz;"));
    assert!(src.contains("let sg3_1 = textureLoad(g_normal_rough, vec2i(sg1_0), 0).w;"));
    assert!(src.contains(&format!("let sg5_0 = textureLoad(g_depth_pyramid, vec2i(sg1_0), u32(max(sg_params.data[{c0}].x, 0.0))).x;", c0 = SG_CONST_BASE)
        ));
    assert!(src.contains("let sg6_0 = f32(textureNumLevels(g_depth_pyramid));"));
    assert!(src.contains("let sg7_0 = textureLoad(chain_in, vec2i(sg1_0), 0);"));
    // ScreenSize в compute читает глубину, а не scene_color (SG15b).
    let mut g2 = g.clone();
    g2.nodes
        .push(n(14, 0.0, 0.0, SgNodeKind::TextureDimensions));
    g2.nodes.push(n(15, 0.0, 0.0, SgNodeKind::Multiply));
    g2.nodes.push(n(16, 0.0, 0.0, SgNodeKind::SplitVec2));
    g2.edges.push(e(14, 0, 15, 0));
    g2.edges.push(e(2, 0, 15, 1));
    g2.edges.push(e(15, 0, 16, 0));
    g2.edges.push(e(16, 0, 10, 0));
    g2.edges.remove(e_idx(&g2, 8, 0, 10, 0));
    let src2 = fragment_source(COMPUTE_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(
        src2.contains("let sg14_0 = vec2f(textureDimensions(g_depth));"),
        "ScreenSize в compute должен читать g_depth"
    );
}

/// Индекс ребра в тестовом графе (для правки набора рёбер на месте).
fn e_idx(g: &ShaderGraph, from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> usize {
    g.edges
        .iter()
        .position(|ed| {
            ed.from_node == from_node
                && ed.from_port == from_port
                && ed.to_node == to_node
                && ed.to_port == to_port
        })
        .unwrap()
}

/// SG15a: выход compute-графа во фрагментном классе не находится —
/// та же конфигурационная ошибка, что Surface-выход в post.
#[test]
fn compute_output_in_surface_is_output_count_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "перепутал".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
        edges: vec![],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::OutputCount { found: 0 }
    );
}

/// Surface-выход в glass-графе — не найден: ошибка конфигурации.
#[test]
fn wrong_output_kind_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "перепутал".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
        edges: vec![],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        fragment_source(GLASS_WGSL, Some(&g)).unwrap_err(),
        SgError::OutputCount { found: 0 }
    );
}

/// Пост-граф (SG4): пустой — identity-копия входа; с цепочкой узлов —
/// валидный модуль поверх шаблона post_graph.wgsl.
#[test]
fn post_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пост".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::PostOutput)],
        edges: vec![],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(POST_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "let sg_color = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;"
    ));
    // Пульс яркости: color × (|sin(t)| × 0.3 + 0.7).
    let g2 = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пульс".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SceneColor),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::Sin),
            n(4, 0.0, 0.0, SgNodeKind::Abs),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.3 }),
            n(7, 0.0, 0.0, SgNodeKind::Add),
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.7 }),
            n(9, 0.0, 0.0, SgNodeKind::Multiply),
            n(10, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 9, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 0),
            e(4, 0, 5, 0),
            e(6, 0, 5, 1),
            e(5, 0, 7, 0),
            e(8, 0, 7, 1),
            e(7, 0, 9, 1),
            e(9, 0, 10, 0),
        ],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    validate_wgsl(&fragment_source(POST_WGSL, Some(&g2)).unwrap()).unwrap();
}

/// Пустой sky-граф: дефолт выхода — процедурное небо по направлению прелюда;
/// полный модуль (прелюд с sg_sky_dir + блок) валиден.
#[test]
fn sky_empty_graph_generates_procedural_default() {
    let g = ShaderGraph::new_sky("небо");
    let src = fragment_source(SKY_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_sky_dir ="));
    assert!(src.contains("let sg_color = sky_radiance(sg_sky_dir, 1.0);"));
    assert!(!src.contains(SG_BEGIN) && !src.contains(SG_END));
}

/// Демо-ассет assets/shader_graphs/sky_demo.gsg: класс Sky, кодоген в
/// шаблоне бейка валиден, направление и солнце присутствуют.
#[test]
fn sky_demo_asset_codegen_validates() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/shader_graphs/sky_demo.gsg");
    let text = std::fs::read_to_string(&path).expect("демо-граф неба на месте");
    let g = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(g.kind, SgKind::Sky);
    let src = fragment_source(SKY_WGSL, Some(&g))
        .unwrap_or_else(|e| panic!("кодоген отверг демо-небо: {e}"));
    validate_wgsl(&src).unwrap();
    // Солнце считается в графе: dot с направлением и цветом.
    assert!(src.contains("dot("));
    assert!(src.contains("let sg_color = sg13_0;"));
}

/// Нода «Направление неба» чужому классу запрещена кодогеном (прелюд
/// sg_sky_dir живёт только в шаблоне бейка).
#[test]
fn sky_dir_node_is_sky_only() {
    let mut g = ShaderGraph::new_sky("пост");
    g.kind = SgKind::Post;
    g.nodes[0].kind = SgNodeKind::PostOutput;
    g.nodes.push(n(2, 40.0, 40.0, SgNodeKind::SkyDir));
    g.edges.push(e(2, 0, 1, 0));
    let err = fragment_source(POST_WGSL, Some(&g)).unwrap_err();
    assert!(matches!(
        err,
        SgError::NodeKindForbidden { reason, .. } if reason.contains("sky-графам")
    ));
}

#[test]
fn dither_coverage_post_host_and_serialization() {
    let mut g = ShaderGraph::new_surface("coverage");
    g.kind = SgKind::Post;
    g.nodes[0].kind = SgNodeKind::PostOutput;
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::DitherCoverage));
    g.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::Swizzle { mask: "xyz".into() }));
    g.edges.extend([e(2, 0, 3, 0), e(3, 0, 1, 0)]);
    let g = ShaderGraph::from_gsg_str(&g.to_gsg_string().unwrap()).unwrap();
    let src = fragment_source(POST_WGSL, Some(&g)).unwrap();
    assert!(src.contains("sg_dither_coverage("));
    validate_wgsl(&src).unwrap();

    let mut surface = ShaderGraph::new_surface("invalid feedback");
    surface
        .nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::DitherCoverage));
    surface.edges.push(e(2, 0, 1, 0));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&surface)),
        Err(SgError::NodeKindForbidden { .. })
    ));
}

#[test]
fn blue_noise_nodes_surface_and_volume() {
    for kind in [SgNodeKind::BlueNoiseScreen, SgNodeKind::BlueNoisePosition] {
        let mut g = ShaderGraph::new_surface("noise");
        g.nodes.push(n(2, 0.0, 0.0, kind.clone()));
        g.edges.push(e(2, 0, 1, 0));
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        let mut volume = ShaderGraph::new_volume("noise");
        volume.nodes.push(n(3, 0.0, 0.0, kind));
        volume
            .edges
            .retain(|edge| edge.to_node != 2 || edge.to_port != 0);
        volume.edges.push(e(3, 0, 2, 0));
        validate_wgsl(
            &fragment_source(template_for(SgKind::Volume).unwrap().0, Some(&volume)).unwrap(),
        )
        .unwrap();
        let mut post = ShaderGraph::new_surface("post noise");
        post.kind = SgKind::Post;
        post.nodes[0].kind = SgNodeKind::PostOutput;
        post.nodes.push(n(2, 0.0, 0.0, g.nodes[1].kind.clone()));
        post.edges.push(e(2, 0, 1, 0));
        let src = fragment_source(POST_WGSL, Some(&post)).unwrap();
        assert!(src.contains("let sg2_0 = sg_post_blue_noise_"));
        validate_wgsl(&src).unwrap();
    }
}
