use super::*;

const MATERIAL_PASS_WGSL: &str = include_str!("../../../../../shaders/material_pass.wgsl");

pub(super) fn layout_one_color() -> crate::material_pass::MaterialPassLayout {
    crate::material_pass::MaterialPassLayout {
        samples: Default::default(),
        phase: crate::material_pass::PassPhase::PostLighting,
        execution: crate::material_pass::PassExecution::Geometry,
        colors: vec![crate::material_pass::PassColorLayout {
            target: crate::material_pass::PassTarget::Frame(
                crate::material_pass::FrameTarget::GiApplied,
            ),
            format: wgpu::TextureFormat::Rgba16Float,
            blend: wgpu::BlendState::REPLACE,
            write: wgpu::ColorWrites::ALL,
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        }],
        depth: None,
        reads: Vec::new(),
        cull: crate::shader_graph::SgCull::Off,
    }
}

#[test]
fn material_pass_uses_the_same_fragment_frame_as_the_lit_surface() {
    let mut g = ShaderGraph::new_material_pass("tbn", 1, false);
    g.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::TangentNormalToWorld));
    g.edges.push(e(2, 0, 1, 0));
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout_one_color(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = surface_normal_to_world(sg_frame,"));
}

#[test]
fn empty_material_pass_generates_valid_mrt_wgsl() {
    let g = ShaderGraph::new_material_pass("pass", 1, false);
    let layout = layout_one_color();
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout,
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("struct MaterialPassOut"));
    assert!(src.contains("@location(0) color0: vec4f"));
    assert!(src.contains("mp_out.color0"));
    assert!(!src.contains(SG_PASS_OUT_FIELDS));
    assert!(!src.contains(SG_PASS_READ_DECLS));
}

#[test]
fn fullscreen_material_pass_generates_valid_vertex_entry() {
    let g = ShaderGraph::new_material_pass("fullscreen", 1, false);
    let mut layout = layout_one_color();
    layout.execution = crate::material_pass::PassExecution::Fullscreen;
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout,
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("fn vs_material_pass_fullscreen"));
    assert!(src.contains("out.pos = vec4f(xy, 0.0, 1.0)"));
}

#[test]
fn material_pass_reading_target_declares_group2() {
    let mut g = ShaderGraph::new_material_pass("pass", 1, false);
    g.nodes.push(n(
        2,
        120.0,
        80.0,
        SgNodeKind::PassTargetRead {
            name: "scene".into(),
            access: SgPassReadAccess::Sample,
        },
    ));
    g.edges.push(e(2, 0, 1, 0));
    let mut layout = layout_one_color();
    layout.reads.push(crate::material_pass::PassReadLayout {
        name: "scene".into(),
        target: crate::material_pass::PassTarget::Frame(
            crate::material_pass::FrameTarget::GiApplied,
        ),
        ty: crate::material_pass::PassReadType::FloatFilterable,
        access: crate::material_pass::PassReadAccess::Sample,
    });
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout,
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var sg_mp_read_0: texture_2d<f32>"));
    assert!(src.contains("textureSample(sg_mp_read_0, material_sampler"));
}

#[test]
fn material_pass_reads_uint_target_with_load() {
    let mut g = ShaderGraph::new_material_pass("uint", 1, false);
    g.nodes.push(n(
        2,
        120.0,
        80.0,
        SgNodeKind::PassTargetRead {
            name: "mask".into(),
            access: SgPassReadAccess::Load,
        },
    ));
    g.edges.push(e(2, 0, 1, 0));
    let mut layout = layout_one_color();
    layout.reads.push(crate::material_pass::PassReadLayout {
        name: "mask".into(),
        target: crate::material_pass::PassTarget::Frame(crate::material_pass::FrameTarget::Mask),
        ty: crate::material_pass::PassReadType::Uint,
        access: crate::material_pass::PassReadAccess::Load,
    });
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout,
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("texture_2d<u32>"));
    assert!(src.contains("vec4f(textureLoad(sg_mp_read_0"));
}

#[test]
fn material_pass_output_count_is_checked() {
    let g = ShaderGraph::new_material_pass("pass", 2, false);
    let layout = layout_one_color();
    let err = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout,
    )
    .unwrap_err();
    assert!(format!("{err:?}").contains("color-пинов"), "{err:?}");
}

#[test]
fn material_pass_rejects_implicit_screen_stack_nodes() {
    for kind in [
        SgNodeKind::SceneColor,
        SgNodeKind::SceneDepth,
        SgNodeKind::SampleTextureLevel,
        SgNodeKind::TextureLoad,
        SgNodeKind::TextureDimensions,
    ] {
        let mut g = ShaderGraph::new_material_pass("pass", 1, false);
        g.nodes.push(n(2, 120.0, 80.0, kind.clone()));
        g.edges.push(e(2, 0, 1, 0));
        let err = material_pass_fragment_source(
            MATERIAL_PASS_WGSL,
            &g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
            &layout_one_color(),
        )
        .unwrap_err();
        assert!(
            format!("{err:?}").contains("PassTargetRead"),
            "{kind:?}: {err:?}"
        );
    }
}

#[test]
fn material_pass_point_lights_use_frame_binding() {
    let mut g = ShaderGraph::new_material_pass("lights", 1, false);
    g.nodes
        .push(n(2, 120.0, 80.0, SgNodeKind::PointLightByIndex));
    g.edges.push(e(2, 0, 1, 0));
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout_one_color(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("@group(0) @binding(1) var<uniform> point_lights"));
}

#[test]
fn material_pass_scalar_to_uint_target_uses_coerced_component() {
    let mut g = ShaderGraph::new_material_pass("uint", 1, false);
    g.nodes.push(n(2, 120.0, 80.0, SgNodeKind::NumPointLights));
    g.edges.push(e(2, 0, 1, 0));
    let mut layout = layout_one_color();
    layout.colors[0].format = wgpu::TextureFormat::R32Uint;
    let src = material_pass_fragment_source(
        MATERIAL_PASS_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        &layout,
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("mp_out.color0 = u32(max("));
}

#[test]
fn sample_texture_asset_is_supported_in_material_pass_mip_modes() {
    for (mip, builtin) in [
        (SgMipMode::Standard, "sg_resource_sample_grad"),
        (SgMipMode::Lod, "sg_resource_sample_level"),
        (SgMipMode::Bias, "sg_resource_sample_grad"),
        (SgMipMode::Gradient, "sg_resource_sample_grad"),
    ] {
        let mut g = ShaderGraph::new_material_pass("2D asset", 1, false);
        let sample = SgNodeKind::SampleTexture {
            mip,
            ty: SgTexType::Default,
            space: SgNormalSpace::Tangent,
        };
        let asset_port = (sample.inputs().len() - 1) as u32;
        g.nodes.push(n(2, 0.0, 0.0, sample));
        g.nodes.push(n(
            3,
            0.0,
            0.0,
            SgNodeKind::BakedTextureAsset2D {
                generation: None,
                layer: 41,
                role: SgTextureObj::MaterialData,
            },
        ));
        g.edges.extend([e(3, 0, 2, asset_port), e(2, 2, 1, 0)]);
        let src = material_pass_fragment_source(
            MATERIAL_PASS_WGSL,
            &g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
            &layout_one_color(),
        )
        .unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains(&format!(
            "{builtin}(sg_resource_ref_2d(41u, 1u), material_sampler,"
        )));
    }
}
