use super::*;

/// Integration assets must remain valid Glass programs and retain their
/// author-selected Alpha/Additive blend mode and nontrivial alpha output.
/// Both color and depth variants must evaluate the same fragment graph so
/// a graph-generated discard rejects the pixel in both passes.
#[test]
fn forward_p0_glass_alpha_and_additive_assets_compile() {
    for (yaml, expected_blend) in [
        (
            include_str!("../../../../../assets/shader_graphs/forward_p0_alpha.gsg"),
            crate::shader_graph::SgBlend::Alpha,
        ),
        (
            include_str!("../../../../../assets/shader_graphs/forward_p0_additive.gsg"),
            crate::shader_graph::SgBlend::Additive,
        ),
    ] {
        let graph = ShaderGraph::from_gsg_str(yaml).expect("P0 Glass .gsg");
        assert_eq!(graph.kind, SgKind::Glass);
        assert_eq!(graph.render_state.blend, expected_blend);
        let source = fragment_source(GLASS_WGSL, Some(&graph)).expect("Glass source composition");
        validate_wgsl(&source).expect("Glass WGSL must validate");
        assert!(source.contains("let sg_glass_alpha = "));
        assert!(source.contains("return vec4f(sg_glass_color, sg_glass_alpha);"));
        assert!(source.contains("fn fs_glass_oit_alpha("));
        assert!(source.contains("fn fs_glass_oit_additive("));
        // Both fragment entry points call the same generated shade_glass
        // function, which is where graph-side discard executes.
        assert!(source.contains("return shade_glass(in, ff);"));
        assert!(source.contains("fn fs_glass_depth("));
        assert!(source.contains("_ = shade_glass(in, ff);"));
        // Transparent motion must use the exact same alpha/discard graph
        // as HDR color and TransparentDepth (including for OIT surfaces).
        assert!(source.contains("fn fs_glass_motion("));
        assert!(source.contains("shade_glass(in, ff).a"));
        assert!(source.contains("fn vs_glass_deform_motion("));
        assert!(source.contains("fn vs_glass_deform_motion_reset("));
        assert!(source.contains("out.clip_prev = out.clip_now;"));
    }
}

#[test]
fn glass_screen_dependencies_select_layered_sorted_rendering() {
    let fns = super::functions::fn_map(vec![]);
    let graph = ShaderGraph::from_gsg_str(include_str!(
        "../../../../../assets/shader_graphs/forward_p0_alpha.gsg"
    ))
    .unwrap();
    // Ordinary color/alpha glass remains eligible for weighted OIT.
    assert!(!graph_requires_layered_refraction(&graph, &fns));

    let mut unreachable = graph.clone();
    unreachable.nodes.push(n(
        90,
        0.0,
        0.0,
        SgNodeKind::ScreenProbe {
            mode: SgProbeMode::Refract,
        },
    ));
    assert!(
        !graph_requires_layered_refraction(&unreachable, &fns),
        "disconnected screen nodes must not disable OIT"
    );

    let mut connected = unreachable;
    connected
        .edges
        .retain(|edge| edge.to_node != 3 || edge.to_port != 0);
    connected.edges.push(e(90, 0, 3, 0));
    assert!(
        graph_requires_layered_refraction(&connected, &fns),
        "screen-dependent Alpha must be globally sorted"
    );

    let mut default_tint = graph;
    default_tint
        .edges
        .retain(|edge| edge.to_node != 3 || edge.to_port != 0);
    assert!(
        graph_requires_layered_refraction(&default_tint, &fns),
        "default GlassOutput tint samples refraction"
    );
}

/// Стекло (SG3): пустой glass-граф валиден на шаблоне glass.wgsl,
/// дефолт — чистая смесь (sg_glass_color = mix(...) без tint).
#[test]
fn glass_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "стекло".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_glass_color = sg1_0;"));
    // UV доступен и стеклу (этап SG3 добавил uv в VsIn).
    let mut g2 = g.clone();
    g2.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    g2.edges = vec![e(3, 0, 2, 0)];
    validate_wgsl(&fragment_source(GLASS_WGSL, Some(&g2)).unwrap()).unwrap();
}
/// Собиратель glass-графа для SG50/SG52-тестов: выход + список нод/рёбер,
/// настройка пробы (None — дефолты шаблона).
fn glass_graph_for(
    nodes: Vec<SgNode>,
    edges: Vec<SgEdge>,
    probe: Option<crate::shader_graph::SgProbe>,
) -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "стекло".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes,
        edges,
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        render_state: SgRenderState::default(),
        probe,
    }
}

/// SG52: альфа-пин GlassOutput — второй финал sg_glass_alpha, подключённое
/// ребро задаёт возврат fs_glass; неподключённая альфа — дефолт 1.0
/// (прежнее поведение бит-в-бит).
#[test]
fn glass_alpha_pin_emits_final() {
    let g = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 3, 0), e(2, 0, 3, 1)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_glass_color = sg1_0;"));
    assert!(src.contains("let sg_glass_alpha = sg2_0;"));
    assert!(src.contains("return vec4f(sg_glass_color, sg_glass_alpha);"));
    let g2 = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 3, 0)],
        None,
    );
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(src2.contains("let sg_glass_alpha = 1.0;"));
}

/// SG52: vertex-стадия стекла — смещения vs_pos/vs_nrm в vs_glass
/// (naga-валидация); пин tangent подключён — ошибка (атрибута у стекла нет).
#[test]
fn glass_vertex_stage_emits_offsets() {
    let g = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
            n(2, 0.0, 0.0, SgNodeKind::VertexNormal),
            n(4, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(5, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 4, 0), e(2, 0, 4, 1)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_0 = vs_pos;"));
    assert!(src.contains("vs_pos = vs_pos + sg1_0;"));
    assert!(src.contains("vs_nrm = vs_nrm + sg2_0;"));
    // Маркеры вырезаны и в vs_glass тоже.
    assert!(!src.contains("%SG_VS_BEGIN%"));
    let g2 = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
            n(2, 0.0, 0.0, SgNodeKind::VertexTangent),
            n(4, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(5, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 4, 0), e(2, 0, 4, 2)],
        None,
    );
    assert!(fragment_source(GLASS_WGSL, Some(&g2)).is_err());
}

/// SG50: настройки пробы подменяют константы SG_PROBE_* шаблона;
/// None — дефолтные значения (16/0.12/30.72).
#[test]
fn glass_probe_consts_from_settings() {
    let g = glass_graph_for(
        vec![n(3, 0.0, 0.0, SgNodeKind::GlassOutput)],
        vec![],
        Some(crate::shader_graph::SgProbe {
            steps: 9,
            step0: 0.3,
            max_t: 120.0,
        }),
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("const SG_PROBE_STEPS: u32 = 9u;"));
    assert!(src.contains("const SG_PROBE_STEP0: f32 = 0.3;"));
    assert!(src.contains("const SG_PROBE_MAX_T: f32 = 120;"));
    let g2 = glass_graph_for(vec![n(3, 0.0, 0.0, SgNodeKind::GlassOutput)], vec![], None);
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(src2.contains("const SG_PROBE_STEPS: u32 = 16u;"));
    assert!(src2.contains("const SG_PROBE_STEP0: f32 = 0.12;"));
    assert!(src2.contains("const SG_PROBE_MAX_T: f32 = 30.72;"));
}

/// SG52: ScreenProbe — uv-let до color-let (марш один на ноду); в
/// surface-графе нода запрещена (glass_only).
#[test]
fn screen_probe_node_emits_and_gated() {
    let g = glass_graph_for(
        vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Refract,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_view_ray = normalize((frame.view * vec4f(dielectric_refract(unit_rd, geom_n, 1.0 / ior), 0.0)).xyz);"));
    assert!(src.contains("let sg1_hit = screen_probe(p_view, sg1_view_ray);"));
    assert!(src.contains("let sg1_1 = select(refracted_background_uv(p_view, sg1_view_ray), sg1_hit, sg1_hit.x >= 0.0);"));
    assert!(src.contains("let sg1_0 = select(textureSampleLevel(scene_color, linear_sampler, sg1_1, 0.0).rgb, miss_radiance(dielectric_refract(unit_rd, geom_n, 1.0 / ior)), sg1_1.x < 0.0);"));
    let g2 = glass_graph_for(
        vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Reflect,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(src2.contains("reflect(unit_rd, geom_n)"));
    let mut g3 = glass_graph_for(
        vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Refract,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    g3.kind = SgKind::Surface;
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g3)).unwrap_err(),
        SgError::NodeKindForbidden { .. }
    ));
}

/// DepthFade: эмиссия — smoothstep по разнице линейных глубин (сцена в
/// пикселе vs фрагмент), безусловный textureLoad мипа 0 по in.pos;
/// дистанция ребром подменяет дефолт; в surface-графе нода запрещена
/// (glass_only).
#[test]
fn depth_fade_node_emits_and_gated() {
    let g = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::DepthFade),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        // fade → альфа стекла (порт 1).
        vec![e(1, 0, 2, 1)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "let sg1_0 = smoothstep(0.0, max(0.5, 1e-5), linear_depth(textureLoad(g_depth, vec2i(in.pos.xy), 0)) - linear_depth(in.pos.z));"
    ));
    assert!(src.contains("let sg_glass_alpha = sg1_0;"));
    // Дистанция ребром — константа инлайнится в max вместо дефолта.
    let g2 = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(2, 0.0, 0.0, SgNodeKind::DepthFade),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 2, 0), e(2, 0, 3, 1)],
        None,
    );
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    // Константа едет страницей sg_params (не литералом и не дефолтом 0.5).
    assert!(src2.contains("smoothstep(0.0, max(sg_params.data["));
    assert!(!src2.contains("max(0.5, 1e-5)"));
    // Surface-граф: glass_only-гейт.
    let mut g3 = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::DepthFade),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    g3.kind = SgKind::Surface;
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g3)).unwrap_err(),
        SgError::NodeKindForbidden { .. }
    ));
}

/// Хвост «размытие проб по roughness»: подключённый roughness-вход (порт 2)
/// меняет LOD сэмпла на clamp(rough,0,1)·(mips−1) — scene_color/gi_applied
/// несут мип-цепочку (пасс mip_blit перед стеклом), textureNumLevels вместо
/// константы (уровней log2 от разрешения, меняется на ресайзе). Неподключённый
/// вход — прежняя строка бит-в-бит (матчер/голдены не ломаем).
#[test]
fn screen_probe_roughness_emits_mip_lod() {
    let g = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectRoughness),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Refract,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        // normal/ior на дефолтах, roughness ← «Шероховатость материала».
        vec![e(2, 0, 3, 0), e(1, 0, 2, 2)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = select(textureSampleLevel(scene_color, linear_sampler, sg2_1, clamp(sg1_0, 0.0, 1.0) * f32(textureNumLevels(scene_color) - 1u)).rgb, miss_radiance(dielectric_refract(unit_rd, geom_n, 1.0 / ior)), sg2_1.x < 0.0);"));
    // Обратный импортёр возвращает ребро roughness на порт 2 и регенерация
    // сходится множеством строк (LOD-форма круглым путём не теряется).
    let export_src = fragment_source_export(GLASS_WGSL, &g, &super::super::NoFnSource).unwrap();
    let back = crate::shader_graph_import::wgsl_to_graph(&export_src).unwrap();
    assert!(back.edges.iter().any(|x| x.to_node == 2 && x.to_port == 2));
    let regenerated = fragment_source_export(GLASS_WGSL, &back, &super::super::NoFnSource).unwrap();
    let mut a: Vec<String> = fragment_source_export(GLASS_WGSL, &g, &super::super::NoFnSource)
        .unwrap()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let mut b: Vec<String> = regenerated
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    a.sort();
    b.sort();
    assert_eq!(a, b, "регенерация импортированного разошлась");
}

/// SG52: водный пример assets/shader_graphs/water.gsg — читается, кодоген
/// на glass-шаблоне валиден naga; пробы преломления/отражения со волновой
/// нормалью, one-tap экранное смещение (Godot screen-space refraction),
/// planar-отражение с волновым искажением (Этап 9 доработки отражений),
/// Френель-смешение и волнистая вершина дошли до кода.
#[test]
fn water_gsg_asset_codegen_validates() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/water.gsg"
    ))
    .expect("ассет на месте");
    let g = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(g.kind, SgKind::Glass);
    assert_eq!(g.render_state.blend, SgBlend::Alpha);
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Две экранные пробы со волновой нормалью (refract с ior 1.33, reflect)
    // и фолбэк промаха; Френель Шлика смешивает преломление (затонированное
    // WATER_DEEP) с отражением; альфа из константы графа.
    assert!(src.contains("let sg66_hit = screen_probe"));
    assert!(src.contains("let sg67_hit = screen_probe"));
    assert!(src.contains("dielectric_refract(unit_rd, sg111_0, 1.0 / "));
    assert!(src.contains("reflect(unit_rd, sg111_0)"));
    assert!(src.contains("miss_radiance(dielectric_refract"));
    // Хвост «размытие проб по roughness»: «Шероховатость материала»
    // (нода 85, roughness 0.5 из water.gmat) проведена в обе пробы —
    // сэмпл с LOD по мип-цепочке scene_color (пасс mip_blit).
    assert!(src.contains("let sg85_0 = object.params.x;"));
    assert!(src.contains(
        "textureSampleLevel(scene_color, linear_sampler, sg66_1, clamp(sg85_0, 0.0, 1.0) * f32(textureNumLevels(scene_color) - 1u))"
    ));
    assert!(src.contains(
        "textureSampleLevel(scene_color, linear_sampler, sg67_1, clamp(sg85_0, 0.0, 1.0) * f32(textureNumLevels(scene_color) - 1u))"
    ));
    // Отражение — микс planar-ноды с SSR-пробой по её весу (Этап 9):
    // planar включён — цвет зеркала, выключен/uv вне кадра — проба.
    assert!(src.contains("let sg70_0 = mix(sg133_0, sg84_0, sg142_0);"));
    assert!(src.contains("let sg_glass_color = sg118_0;"));
    assert!(src.contains("let sg74_0 = sg_params.data["));
    assert!(src.contains("let sg_glass_alpha = sg122_0;"));
    // Water extension: independently animated linear normal maps, shoreline
    // foam/fade, Beer-Lambert absorption and a TIR mask for underwater views.
    assert!(src.contains("let sg102_0 = normalize("));
    assert!(src.contains("let sg103_0 = normalize("));
    assert!(src.contains("let sg113_0 = smoothstep("));
    assert!(src.contains("let sg120_0 = smoothstep("));
    assert!(src.contains("let sg123_0 = linear_depth(textureLoad(g_depth,"));
    assert!(src.contains("let sg132_0 = exp("));
    assert!(src.contains("let sg140_0 = step("));
    assert!(src.contains("let sg142_0 = max("));
    assert!(src.contains("let sg118_0 = mix("));
    assert!(src.contains("let sg122_0 = mix("));
    assert!(src.contains("if (parallel_sq < 0.0)"));
    // One-tap экранное смещение (рефракция без марша): экранные UV +
    // нормаль волны xy·sila → один сэмпл scene_color; подмешивается к
    // преломлённой пробе по ручке distort_mix (0 = чистый марш).
    assert!(src.contains("let sg75_0 = (in.pos.xy * frame.viewport.zw);"));
    assert!(src.contains("let sg76_0 = sg60_0.xy;"));
    assert!(src.contains("let sg77_0 = (sg76_0 * vec2f(sg80_0));"));
    assert!(src.contains("let sg78_0 = (sg75_0 + sg77_0);"));
    assert!(src.contains(
        "let sg79_0 = textureSampleLevel(scene_color, linear_sampler, sg78_0, 0.0).rgb;"
    ));
    assert!(src.contains("let sg82_0 = mix(sg69_0, sg79_0, vec3f(sg81_0));"));
    // Planar-отражение (нода 83) в glass-скоупе: декларации на b7/b8
    // (b4 — сэмплер, b5 — страница параметров, b6 — gi_applied), смещение
    // uv — тем же сигналом волн, что one-tap рефракция (sg77_0); вес
    // валидности (0/1) миксует зеркало с SSR-фолбэком (нода 84).
    assert!(src.contains("@group(1) @binding(7) var<uniform> planar_params: PlanarParams;"));
    assert!(src.contains("@group(1) @binding(8) var planar_reflect_tex: texture_2d<f32>;"));
    assert!(src.contains("let sg83_p = planar_params.view_proj * vec4f(in.world, 1.0);"));
    assert!(src.contains("let sg83_uv = sg83_p.xy / sg83_p.w * vec2f(0.5) + vec2f(0.5) + sg77_0;"));
    assert!(src.contains("let sg83_1 = select(0.0, 1.0, sg83_ok);"));
    assert!(src.contains("let sg84_0 = mix(sg67_0, sg83_0, vec3f(sg83_1));"));
    // Проба не настроена — дефолтные константы шаблона.
    assert!(src.contains("const SG_PROBE_STEPS: u32 = 16u;"));
    // Граф со своими пробами не читает прелюдию (refr/refl/Шлик) — спан
    // вырезан целиком, а не отдан на откуп DCE драйвера; скоуп ноды
    // «Проба экрана» (unit_rd/p_view) на месте, маркеров в выводе нет.
    assert!(!src.contains("refr_color"));
    assert!(!src.contains("refl_color"));
    assert!(!src.contains("let f = schlick_reflectance"));
    assert!(!src.contains("//%SG_FIXED_PROBE_BEGIN%"));
    assert!(src.contains("let sg66_hit = screen_probe(p_view,"));
    assert!(src.contains("let p_view = (frame.view * vec4f(in.world, 1.0)).xyz;"));
    // Волнистая вершина: смещение позиции/нормали прибавляются к vs_*.
    assert!(src.contains("vs_pos = vs_pos + sg30_0;"));
    assert!(src.contains("vs_nrm = vs_nrm + sg31_0;"));
}

/// Гейт элизии прелюдии стекла: спан вырезается, только если блок графа
/// не читает её скоуп. Слово-границы: «f» ≠ «vec4f»/«f32»/«f0», «refr» ≠
/// «refr_uv» — ложные срабатывания режали бы прелюдию на любом графе.
/// Обращение к скоупу сегодня возможно только из кастомных фрагментов
/// (function-only) и импортов — ветка сохранения страхует их.
#[test]
fn fixed_probe_prelude_elision_gate() {
    use super::codegen::{contains_ident, elide_fixed_probe_prelude};
    let tpl = "head\n    //%SG_FIXED_PROBE_BEGIN%\n    let refr = 1.0;\n    let f = 2.0;\n    //%SG_FIXED_PROBE_END%\n    tail\n";
    // Блок без обращений (vec4f/f32 не считаются) — спан вырезан целиком.
    let out = elide_fixed_probe_prelude(tpl.to_string(), "let a = vec4f(1.0) + f32(2);");
    assert_eq!(out, "head\n    tail\n");
    // Блок читает f — спан сохранён, маркеров нет.
    let out = elide_fixed_probe_prelude(tpl.to_string(), "let a = mix(refr_color, refl_color, f);");
    assert_eq!(
        out,
        "head\n    let refr = 1.0;\n    let f = 2.0;\n    tail\n"
    );
    // Маркеров нет в шаблоне — текст проходит как есть.
    assert_eq!(elide_fixed_probe_prelude("plain".into(), ""), "plain");
    // Границы идентификаторов.
    assert!(contains_ident("vec3f(x)", "f") == false);
    assert!(contains_ident("let f0 = 1.0;", "f") == false);
    assert!(contains_ident("mix(f, b, t)", "f"));
    assert!(contains_ident("refr_uv.x", "refr") == false);
    assert!(contains_ident("(refr)", "refr"));
}
