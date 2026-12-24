use super::*;
use crate::shader_graph::{SgMipMode, SgSmpAniso, SgSmpFilter, SgSmpWrap, SgTextureObj};

const OLD: &str = r#"version: 3
kind: surface
name: migration-test
params:
  - {name: Map, default: {path: textures/color.png, tiling: [2,3], offset: [0.125,0.25]}}
nodes:
  - {id: 1, kind: surface-output, pos: [600, 0]}
  - {id: 8, kind: constant-texture, path: textures/normal.png, ty: normal, space: world, mip: gradient,
     clamp: true, sampler: {filter: point, wrap: repeat, aniso: none}, pos: [350, 240],
     defaults: {ddx: 'vec2f(0.125,0)', ddy: 'vec2f(0,0.25)'}, collapsed: true}
  - {id: 15, kind: triplanar-texture, path: textures/color.png, mip: lod, clamp: true, pos: [350, 400], defaults: {lod: '1.0'}}
  - {id: 90, kind: param-texture, name: Map, mip: bias, clamp: true, pos: [350, 560], defaults: {bias: '0.5'}}
edges:
  - {from_node: 8, from_port: 0, to_node: 1, to_port: 4}
  - {from_node: 15, from_port: 0, to_node: 1, to_port: 0}
  - {from_node: 90, from_port: 3, to_node: 1, to_port: 1}
"#;

#[test]
fn p1_texture_migration_keeps_ids_pins_params_modes_roles_sampler_and_idempotence() {
    let old = ShaderGraph::from_gsg_str(OLD).unwrap();
    let mut new = old.clone();
    let report = migrate_legacy_textures(&mut new).unwrap();
    assert_eq!(report.converted, 3);
    assert_eq!(report.added, 4);
    assert_eq!(new.params, old.params);
    for node in &old.nodes {
        let n = new.nodes.iter().find(|x| x.id == node.id).unwrap();
        assert_eq!(n.pos, node.pos);
        assert_eq!(n.collapsed, node.collapsed);
        for (k, v) in &node.defaults {
            assert_eq!(n.defaults.get(k), Some(v));
        }
        for (a, b) in node.kind.inputs().iter().zip(n.kind.inputs()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.ty, b.ty);
        }
        assert_eq!(n.kind.outputs(), node.kind.outputs());
    }
    assert!(old.edges.iter().all(|edge| new.edges.contains(edge)));
    assert!(matches!(
        new.nodes.iter().find(|n| n.id == 8).unwrap().kind,
        SgNodeKind::SampleTexture {
            mip: SgMipMode::Gradient,
            ty: SgTexType::Normal,
            space: SgNormalSpace::World
        }
    ));
    assert!(new.nodes.iter().any(|n| matches!(&n.kind,SgNodeKind::TextureAsset2D{path,role:SgTextureObj::MaterialData} if path == "textures/normal.png")));
    let n = new.nodes.iter().find(|n| n.id == 15).unwrap();
    assert!(
        matches!(&n.kind,SgNodeKind::TriplanarTexture{path,mip:SgMipMode::Lod,clamp:true,..} if path.is_empty())
    );
    assert!(new.nodes.iter().any(|n| matches!(
        &n.kind,
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Repeat,
            aniso: SgSmpAniso::None
        }
    )));
    let yaml = new.to_gsg_string().unwrap();
    let mut reopened = ShaderGraph::from_gsg_str(&yaml).unwrap();
    assert!(!migrate_legacy_textures(&mut reopened).unwrap().changed());
    assert_eq!(reopened.to_gsg_string().unwrap(), yaml);
    let no_change = new.to_gsg_string().unwrap();
    assert!(!migrate_legacy_textures(&mut new).unwrap().changed());
    assert_eq!(new.to_gsg_string().unwrap(), no_change);
}

#[test]
fn p1_texture_migration_rejects_stale_new_texture_port_and_rolls_back() {
    let mut graph = ShaderGraph::from_gsg_str(OLD).unwrap();
    let node = graph.nodes.iter().find(|n| n.id == 8).unwrap();
    graph.edges.push(SgEdge {
        from_node: 90,
        from_port: 3,
        to_node: 8,
        to_port: node.kind.inputs().len() as u32,
    });
    let old = graph.to_gsg_string().unwrap();
    assert!(migrate_legacy_textures(&mut graph).is_err());
    assert_eq!(graph.to_gsg_string().unwrap(), old);
}

#[test]
fn p1_texture_migration_preserves_specialized_material_layer_signature_and_rejects_unknown_views() {
    let text = include_str!("../../../../../assets/shader_graphs/functions/triplanar.gsf");
    let mut g = ShaderGraph::from_gsg_str(text).unwrap();
    let before = g.to_gsg_string().unwrap();
    let r = migrate_legacy_textures(&mut g).unwrap();
    assert_eq!(r.converted, 0);
    assert!(!r.skipped.is_empty());
    assert_eq!(g.to_gsg_string().unwrap(), before);
    let mut g =
        ShaderGraph::from_gsg_str(OLD.replace("normal.png", "volume.ktx2").as_str()).unwrap();
    let r = migrate_legacy_textures(&mut g).unwrap();
    assert_eq!(r.converted, 2);
    assert!(g.nodes.iter().any(
        |n| matches!(&n.kind,SgNodeKind::ConstantTexture{path,..} if path.ends_with("volume.ktx2"))
    ));
}

#[test]
fn p1_texture_migration_sample_normal_preserves_implicit_data_slot_for_every_mip() {
    use crate::shader_graph::{fragment_source, validate_wgsl, MESH_WGSL};
    for mode in ["standard", "lod", "bias", "gradient"] {
        let yaml = format!(
            r#"version: 3
kind: surface
name: normal-projection
nodes:
 - {{id: 1, kind: surface-output, pos: [400, 0]}}
 - {{id: 4, kind: sample-normal, mip: {mode}, pos: [0, 0]}}
edges:
 - {{from_node: 4, from_port: 0, to_node: 1, to_port: 4}}
"#
        );
        let mut g = ShaderGraph::from_gsg_str(&yaml).unwrap();
        let before = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&before).unwrap();
        assert_eq!(migrate_legacy_textures(&mut g).unwrap().converted, 1);
        let after = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&after).unwrap();
        let line = |s: &str| {
            s.lines()
                .find(|line| line.contains("let sg4_0 = "))
                .unwrap()
                .trim()
                .to_owned()
        };
        assert_eq!(
            line(&before),
            line(&after),
            "{mode} changes normal expression"
        );
    }
}

#[test]
fn p1_texture_migration_allocation_and_property_errors_are_atomic() {
    for case in 0..2 {
        let mut g = ShaderGraph::from_gsg_str(OLD).unwrap();
        if case == 0 {
            g.nodes.push(SgNode::new(
                u64::MAX,
                [0., 0.],
                SgNodeKind::ConstantScalar { value: 0.0 },
            ));
        } else {
            g.params.push(g.params[0].clone());
        }
        let before = g.to_gsg_string().unwrap();
        assert!(migrate_legacy_textures(&mut g).is_err());
        assert_eq!(g.to_gsg_string().unwrap(), before);
    }
}

#[test]
fn p1_texture_migration_parameter_overrides_keep_the_same_runtime_page_and_hash() {
    use crate::shader_graph::{params_page_with_texture_identities, SgTexture};
    use std::collections::BTreeMap;
    let mut g = ShaderGraph::from_gsg_str(OLD).unwrap();
    let overrides = BTreeMap::from([(
        "Map".into(),
        SgParamValue::Texture(SgTexture {
            path: "textures/override.png".into(),
            tiling: [7., 3.],
            offset: [0.125, -0.25],
        }),
    )]);
    let page = |g: &ShaderGraph| {
        params_page_with_texture_identities(
            g,
            &mut |path| {
                assert_eq!(path, "textures/override.png");
                Some((11, true))
            },
            &overrides,
            &mut |id, data, array| {
                assert_eq!((id, data, array), (11, true, false));
                Some(0x99aabbcc11223344)
            },
        )
    };
    let old = page(&g);
    migrate_legacy_textures(&mut g).unwrap();
    let new = page(&g);
    assert_eq!(old.0.map(f32::to_bits), new.0.map(f32::to_bits));
    assert_eq!(old.1, new.1);
    assert_eq!(old.2, new.2);
}

#[test]
fn p1_texture_migration_free_post_and_typed_function_native_calls_keep_wgsl() {
    use crate::shader_graph::SgSampleView;
    use crate::shader_graph_universal::{free_source, wgsl_to_free_graph};
    // Actual old Free graph kept as a fixture when the project copy is upgraded.
    let mut free = ShaderGraph::from_gsg_str(include_str!(
        "../tests/fixtures/p1/example_scanlines_post.gsg"
    ))
    .unwrap();
    let before = free_source(&free, &[]).unwrap();
    let old_edges = free.edges.clone();
    assert_eq!(migrate_legacy_textures(&mut free).unwrap().converted, 3);
    assert_eq!(free.edges, old_edges);
    assert_eq!(free_source(&free, &[]).unwrap(), before);
    assert!(
        free.nodes
            .iter()
            .filter(|n| matches!(
                n.kind,
                SgNodeKind::SampleImage {
                    view: SgSampleView::D2,
                    mip: SgMipMode::Lod
                }
            ))
            .count()
            == 3
    );

    for ty in ["texture_2d<f32>", "texture_3d<f32>", "texture_cube<f32>"] {
        let coords = if ty == "texture_2d<f32>" {
            "vec2f(0.25)"
        } else {
            "vec3f(0.25)"
        };
        let source = format!(
            r##"#import "common.wgsl"
@group(1) @binding(0) var source:{ty};
@group(1) @binding(1) var sampling:sampler;
fn fn_sample(tex:{ty},smp:sampler)->vec4f {{ return textureSampleLevel(tex,smp,{coords},1.0); }}
@fragment fn fs_free(in: VsOut)->@location(0) vec4f {{return fn_sample(source,sampling);}}"##
        );
        let (g, mut functions) = wgsl_to_free_graph(&source, "legacy-gsf").unwrap();
        // Recreate the historical editor form (generic FreeCall, a0…aN).
        let mut old_calls = 0;
        for f in &mut functions {
            for n in &mut f.nodes {
                if matches!(n.kind, SgNodeKind::SampleImage { .. }) {
                    let defaults = std::mem::take(&mut n.defaults);
                    let ports = n.kind.inputs();
                    for (i, p) in ports.iter().enumerate() {
                        if let Some(value) = defaults.get(&p.name) {
                            n.defaults.insert(format!("a{i}"), value.clone());
                        }
                    }
                    n.kind = SgNodeKind::FreeCall {
                        name: "textureSampleLevel".into(),
                        args: ports.len() as u32,
                    };
                    old_calls += 1;
                }
            }
        }
        assert_eq!(old_calls, 1);
        let before = free_source(&g, &functions).unwrap();
        let mut count = 0;
        for f in &mut functions {
            count += migrate_legacy_textures(f).unwrap().converted;
        }
        assert_eq!(count, 1);
        assert_eq!(free_source(&g, &functions).unwrap(), before);
    }
}
