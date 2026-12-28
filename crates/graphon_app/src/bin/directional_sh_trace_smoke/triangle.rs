//! Actual GPU queries over the production triangle scene packer.
use glam::{Mat4, Vec3};
use graphon_render::{
    mesh::{self, LoadedMesh, MeshId, MeshSurface},
    raytracing::{pack_query_scene_gpu, GpuBlasBuilder, GpuBlasRefit},
    snapshot::{MaterialSnapshot, RenderSnapshot},
};
use wgpu::{util::DeviceExt, Device, Queue};

const TEST: &str = r#"
@group(1) @binding(10) var<storage, read_write> results: array<vec4f, 215>;
// Compare with the real (unfiltered) TLAS/BLAS and material acceptance.
// The fixture contains animated/refitted mesh poses, graph alpha cutouts,
// sections and non-shadow casters. Misses must never become shadows.
fn test_segment(k:u32) {
    var cut=rt_segment_frontier();
    let up=vec3f(0,1,0);
    var ray=rt_ray(vec3f(f32((k*17u)%53u)-7.0,0,f32(i32(k%7u)-3)*0.22),
        normalize(vec3f(f32(i32(k%5u)-2)*0.016,1.0,0.0)),f32(1u+k%11u),RT_SHADOW_MASK);
    switch k {
        case 0u: {ray=rt_ray(vec3f(-1000,0,0),up,8.,RT_SHADOW_MASK);}
        case 1u: {ray=rt_ray(vec3f(0,0,0),up,4.,RT_SHADOW_MASK);}
        case 2u: {ray=rt_ray(vec3f(0,0,0),up,6.,RT_SHADOW_MASK);}
        case 3u: {ray=rt_ray(vec3f(10,0,0),up,4.,RT_SHADOW_MASK);}
        case 4u: {ray=rt_ray(vec3f(30,0,0),up,4.,RT_SHADOW_MASK);}
        case 5u: {ray=rt_ray(vec3f(35,0,0),up,10.,RT_GEOMETRY_MASK);}
        case 6u: {ray=rt_ray(vec3f(40,0,0),up,10.,RT_GEOMETRY_MASK);}
        case 7u: {ray=rt_ray(vec3f(0,5,0),up,0.1,RT_SHADOW_MASK);}
        case 8u: {ray=rt_ray(vec3f(0.5,0,0.5),up,5.,RT_SHADOW_MASK);}
        case 9u: {ray.t_max=1e30;}
        case 10u: {cut.count=5u;}
        case 11u: {cut.count=0u;}
        default: {}
    }
    let mask=rt_segment_candidates(ray,&cut);
    let exact=rt_trace_impl(ray,true,true);
    let filtered=rt_trace_seeded(ray,true,true,cut.roots,mask);
    results[23u+k]=vec4f(select(0.,1.,exact.t>0.),select(0.,1.,filtered.t>0.),
        select(f32(mask),-1.,mask==RT_END),f32(exact.traversal.x)-f32(filtered.traversal.x));
}
@compute @workgroup_size(1)
fn test_triangles(@builtin(global_invocation_id) id:vec3u) {
    if id.x>0u {test_segment(id.x-1u);return;}
    let up = vec3f(0.0,1.0,0.0);
    let ro = vec3f(0.0);
    let h = trace_surface(rt_ray(ro,up,10.0,RT_GEOMETRY_MASK));
    results[0] = vec4f(h.t,h.normal);
    results[1] = vec4f(h.albedo,f32(h.object_id.y));
    results[2] = vec4f(h.emissive,f32(h.object_id.x));
    let inside = trace_closest(rt_ray(vec3f(5.0,0.0,0.0),vec3f(1.0,0.0,0.0),10.0,RT_GEOMETRY_MASK));
    results[3] = vec4f(inside.t,inside.normal);
    let clipped = trace_closest(rt_ray(ro,up,1.99,RT_GEOMETRY_MASK));
    let miss = trace_closest(rt_ray(vec3f(2.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    let farther = trace_closest(Ray(ro,up,2.1,10.0,RT_GEOMETRY_MASK,0.0,0.0));
    results[4] = vec4f(clipped.t,miss.t,farther.t,f32(farther.object_id.x));
    results[5] = vec4f(select(0.0,1.0,trace_any(rt_ray(ro,up,4.0,RT_SHADOW_MASK))),
        select(0.0,1.0,trace_any(rt_ray(ro,up,6.0,RT_SHADOW_MASK))),
        select(0.0,1.0,trace_any(rt_ray(ro,up,4.0,RT_GEOMETRY_MASK))),
        select(0.0,1.0,rt_enabled()));
    let alpha = trace_surface(rt_ray(vec3f(10.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    results[6] = vec4f(alpha.t,f32(alpha.object_id.x),alpha.uv);
    let section0 = trace_surface(rt_ray(vec3f(15.25,0.0,-0.25),up,10.0,RT_GEOMETRY_MASK));
    let section1 = trace_surface(rt_ray(vec3f(14.75,0.0,0.25),up,10.0,RT_GEOMETRY_MASK));
    results[7] = vec4f(section0.albedo,f32(section0.primitive));
    results[8] = vec4f(section1.albedo,f32(section1.primitive));
    results[9] = vec4f(h.bary.x+h.bary.y+h.bary.z,h.uv,select(0.0,1.0,trace_any(rt_ray(vec3f(10.0,0.0,0.0),up,4.0,RT_SHADOW_MASK))));
    let near_first = rt_trace(rt_ray(vec3f(0.0,6.0,0.0),-up,10.0,RT_GEOMETRY_MASK),true);
    results[10] = vec4f(near_first.t,0.0,0.0,0.0);
    // Shared diagonal at large world coordinates with an oblique ray.
    let a = vec3f(10000.0,2.0,10000.0);
    let b = a+vec3f(2.0,0.0,0.0);
    let c = a+vec3f(2.0,0.0,2.0);
    let d = a+vec3f(0.0,0.0,2.0);
    let direction = vec3f(0.25,1.0,-0.125);
    let origin = a+vec3f(1.0,0.0,1.0)-direction*2.0;
    let e0 = rt_triangle(origin,direction,a,b,c,0.0,10.0);
    let e1 = rt_triangle(origin,direction,a,c,d,0.0,10.0);
    results[11] = vec4f(max(e0.x,e1.x),select(0.0,1.0,e0.x>0.0 || e1.x>0.0),
        rt_triangle(origin,direction,a,a,a,0.0,10.0).x,
        rt_triangle(origin,direction,a,b,c,0.0,1.99).x);
    let tiny_a = vec3f(0.0,0.0,0.0);
    let tiny_b = vec3f(0.00001,0.0,0.0);
    let tiny_c = vec3f(0.0,0.0,0.00001);
    let tiny = rt_triangle(vec3f(0.000002,-1.0,0.000003),up,tiny_a,tiny_b,tiny_c,0.0,10.0);
    results[12] = vec4f(tiny,0.0);
    let graph0=trace_surface(rt_ray(vec3f(20.25,0.0,-0.25),up,10.0,RT_GEOMETRY_MASK));
    let graph1=trace_surface(rt_ray(vec3f(25.25,0.0,-0.25),up,10.0,RT_GEOMETRY_MASK));
    results[13]=vec4f(graph0.albedo,graph0.roughness);
    results[14]=vec4f(graph1.albedo,graph1.roughness);
    results[15]=vec4f(graph0.emissive,graph0.metallic);
    let graph_alpha=trace_surface(rt_ray(vec3f(30.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    results[16]=vec4f(graph_alpha.t,f32(graph_alpha.object_id.x),
        select(0.0,1.0,trace_any(rt_ray(vec3f(30.0,0.0,0.0),up,4.0,RT_SHADOW_MASK))),0.0);
    results[17]=vec4f(dot(graph0.normal,graph0.geometric_normal),graph0.shading_model,graph0.custom_diffuse.xy);
    results[18]=vec4f(graph0.custom_diffuse.z,graph1.shading_model,0.0,0.0);
    let pose0=trace_surface(rt_ray(vec3f(35.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    let pose1=trace_surface(rt_ray(vec3f(40.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    results[19]=vec4f(pose0.t,pose1.t,f32(pose0.object_id.x),f32(pose1.object_id.x));
    results[22]=vec4f(abs(dot(pose0.normal,pose0.geometric_normal)),abs(pose0.normal.x),abs(dot(pose1.normal,pose1.geometric_normal)),abs(pose1.normal.x));
    let cone=Ray(ro,up,0.0,20.0,RT_GEOMETRY_MASK,0.125,0.0625);
    let identity=mat4x4f(vec4f(1,0,0,0),vec4f(0,1,0,0),vec4f(0,0,1,0),vec4f(0,0,0,1));
    let uv0=vec2f(0.0); let uv1=vec2f(1.0,0.0); let uv2=vec2f(0.0,1.0);
    let fp=rt_uv_footprint(cone,2.0,identity,vec3f(0.0),vec3f(1.0,0.0,0.0),vec3f(0.0,0.0,1.0),uv0,uv1,uv2);
    let lod=rt_texture_lod(fp,vec2u(256u),9u);
    results[20]=vec4f(fp,lod,rt_texture_lod(vec2f(0.0),vec2u(256u),9u));
    let stats=rt_trace_impl(rt_ray(ro,up,10.0,RT_GEOMETRY_MASK),false,true);
    results[21]=vec4f(stats.t,select(0.0,1.0,stats.traversal.x>0u),select(0.0,1.0,stats.traversal.y>0u),select(0.0,1.0,stats.traversal.z>0u));



}
"#;

fn ray_graph(params_key: u64, gain: f32, masked: bool) -> graphon_render::snapshot::SgFrameGraph {
    use graphon_render::shader_graph::{
        self, SgEdge, SgFnPin, SgMipMode, SgNode, SgNodeKind as K, SgParam, SgParamValue,
        SgTexture, ShaderGraph,
    };
    let mut graph = ShaderGraph::new_surface("Triangle ray material");
    graph.params.push(SgParam {
        name: "gain".into(),
        default: SgParamValue::Scalar(0.5),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: vec![],
    });
    graph.params.push(SgParam {
        name: "aaa_static".into(),
        default: SgParamValue::Scalar(1.0),
        is_static: true,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: vec![],
    });
    graph.params.push(SgParam {
        name: "mip_tex".into(),
        default: SgParamValue::Texture(SgTexture {
            path: "fixture".into(),
            ..Default::default()
        }),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: vec![],
    });
    let mut node = |id, kind| graph.nodes.push(SgNode::new(id, [0.0; 2], kind));
    node(2, K::Uv);
    node(3, K::SplitVec2);
    node(4, K::ConstantScalar { value: 0.25 });
    node(5, K::CombineVec3);
    node(
        6,
        K::ParamScalar {
            name: "gain".into(),
        },
    );
    node(7, K::Multiply);
    node(8, K::ConstantScalar { value: 0.75 });
    node(
        9,
        K::ConstantColor {
            value: [0.1, 0.2, 0.3],
        },
    );
    node(
        11,
        K::ConstantColor {
            value: [0.6, 0.0, 0.8],
        },
    );
    node(12, K::ConstantScalar { value: 1.0 });
    node(
        13,
        K::ConstantColor {
            value: [0.3, 0.4, 0.5],
        },
    );
    if masked {
        node(
            10,
            K::BakedTexture {
                layer: 2,
                clamp: false,
                mip: SgMipMode::Lod,
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        );
    }
    node(
        100,
        K::FunctionCall {
            name: "RT test identity".into(),
            uid: 991,
            path: "fixture/identity.gsf".into(),
            args: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: "vec3f(0.0)".into(),
            }],
            rets: vec![SgFnPin {
                name: "out".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    );
    node(
        101,
        K::ParamTexture {
            name: "mip_tex".into(),
            clamp: false,
            mip: if gain < 0.7 {
                SgMipMode::Gradient
            } else {
                SgMipMode::Bias
            },
        },
    );
    node(102, K::Multiply);
    node(
        103,
        K::ParamScalar {
            name: "aaa_static".into(),
        },
    );
    node(104, K::Multiply);
    // A long dependency chain exceeds the old 32-instruction budget but
    // needs very few live registers. Paired negations preserve exact results.
    for id in 20..100 {
        node(id, K::OneMinus);
    }
    for n in &mut graph.nodes {
        if n.id == 101 {
            n.defaults.insert("ddx".into(), "vec2f(1.0, 0.0)".into());
            n.defaults.insert("ddy".into(), "vec2f(0.0, 1.0)".into());
            n.defaults.insert("bias".into(), "1.0".into());
        }
        if n.id == 10 {
            n.defaults.insert("lod".into(), "1.0".into());
        }
    }
    let mut edge = |from_node, from_port, to_node, to_port| {
        graph.edges.push(SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        })
    };
    edge(2, 0, 3, 0);
    edge(3, 0, 5, 0);
    edge(3, 1, 5, 1);
    edge(4, 0, 5, 2);
    edge(5, 0, 7, 0);
    edge(6, 0, 7, 1);
    edge(7, 0, 20, 0);
    for id in 20..99 {
        edge(id, 0, id + 1, 0);
    }
    edge(99, 0, 100, 0);
    edge(100, 0, 102, 0);
    edge(101, 0, 102, 1);
    edge(102, 0, 104, 0);
    edge(103, 0, 104, 1);
    edge(104, 0, 1, 0);
    edge(6, 0, 1, 1);
    edge(8, 0, 1, 2);
    edge(9, 0, 1, 3);
    edge(11, 0, 1, 4);
    edge(12, 0, 1, 5);
    edge(13, 0, 1, 12);
    if masked {
        edge(10, 1, 1, 6);
    }
    let overrides = std::collections::BTreeMap::from([("gain".into(), SgParamValue::Scalar(gain))]);
    let (params_page, _, _) = shader_graph::params_page(
        &graph,
        &mut |path| (path == "fixture").then_some((0, false)),
        &overrides,
    );
    graphon_render::snapshot::SgFrameGraph {
        uid: if masked { 102 } else { 101 },
        graph,
        params_key,
        params_page,
        params_storage_rows: None,
        statics: Default::default(),
        identity_hash: if masked { 2 } else { 1 },
        code: None,
    }
}

pub(super) fn posed_fixture_mesh(snapshot: &mut RenderSnapshot) -> MeshId {
    use graphon_render::{
        anim::{LocalTransform, Skeleton},
        mesh::{MorphTargets, SkinAsset},
    };
    use std::sync::Arc;
    let cpu = mesh::plane();
    let count = cpu.vertices.len();
    let skin = SkinAsset {
        joints: vec![[0; 4]; count],
        weights: vec![[1.0, 0.0, 0.0, 0.0]; count],
        skeleton: Arc::new(Skeleton {
            name: "RT test skeleton".into(),
            parents: vec![-1],
            names: vec!["root".into()],
            rest_local: vec![LocalTransform::default()],
            inverse_binds: vec![Mat4::IDENTITY],
        }),
        clips: Arc::new(vec![]),
        modifiers: vec![],
        blend_spaces: vec![],
        sections: vec![],
        clip_tags: vec![],
    };
    let morphs = Arc::new(MorphTargets {
        names: vec!["raise".into()],
        deltas: vec![(0..count as u32).map(|i| (i, [0.0, 1.0, 0.0])).collect()],
        normal_deltas: vec![(0..count as u32).map(|i| (i, [1.0, 0.0, 0.0])).collect()],
        tangent_deltas: vec![(0..count as u32).map(|i| (i, [0.0, 0.0, 1.0])).collect()],
    });
    let mesh = Arc::make_mut(&mut snapshot.meshes).push_full(
        "RT posed plane".into(),
        LoadedMesh {
            cpu,
            skin: Some(skin),
            morphs: Some(morphs),
            bvh: None,
            surfaces: vec![],
            lods: vec![],
            cols: vec![],
        },
    );
    snapshot.skin_palette = vec![
        Mat4::IDENTITY,
        Mat4::from_translation(Vec3::Y * 2.0),
        Mat4::from_translation(Vec3::Y * 4.0),
    ];
    mesh
}

pub(super) fn fixture(
    device: &Device,
    queue: &Queue,
    mut snapshot: RenderSnapshot,
    bvh_only: bool,
) {
    let mut prototype = snapshot.instances[0].clone();
    prototype.material = MaterialSnapshot::default();
    prototype.sectioned = false;
    prototype.section = 0;
    prototype.skin_base = 0;
    prototype.lod_override = None;
    prototype.morph_weights.clear();
    let make = |mesh: MeshId, id: u64, pos: Vec3, scale: Vec3, color: Vec3, shadows: bool| {
        let mut inst = prototype.clone();
        inst.mesh = mesh;
        inst.object_id = id;
        inst.model = Mat4::from_scale_rotation_translation(scale, glam::Quat::IDENTITY, pos);
        inst.prev_model = inst.model;
        inst.material.albedo = color;
        inst.cast_shadows = shadows;
        inst
    };
    let mut near = make(
        MeshId::PLANE,
        0x1_0000_0001,
        Vec3::new(0.0, 2.0, 0.0),
        Vec3::new(-2.0, 1.0, 3.0),
        Vec3::new(0.2, 0.3, 0.4),
        false,
    );
    near.material.emissive_intensity = 2.0;
    let far = make(
        MeshId::PLANE,
        2,
        Vec3::new(0.0, 5.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    let cube = make(
        MeshId::CUBE,
        3,
        Vec3::new(5.0, 0.0, 0.0),
        Vec3::new(-2.0, 2.0, 2.0),
        Vec3::ONE,
        true,
    );
    let mut masked = make(
        MeshId::PLANE,
        4,
        Vec3::new(10.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    masked.material.texture = 1;
    masked.material.alpha_cutoff = 0.5;
    let behind_mask = make(
        MeshId::PLANE,
        5,
        Vec3::new(10.0, 5.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    let two_sections = std::sync::Arc::make_mut(&mut snapshot.meshes).push_full(
        "ray sections".into(),
        LoadedMesh {
            cpu: mesh::plane(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: vec![
                MeshSurface {
                    name: "a".into(),
                    first_index: 0,
                    index_count: 3,
                },
                MeshSurface {
                    name: "b".into(),
                    first_index: 3,
                    index_count: 3,
                },
            ],
            lods: vec![],
            cols: vec![],
        },
    );
    let mut a = make(
        two_sections,
        6,
        Vec3::new(15.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::X,
        true,
    );
    a.sectioned = true;
    let mut b = a.clone();
    b.section = 1;
    b.material.albedo = Vec3::Y;
    snapshot.instances = vec![near, far, cube, masked, behind_mask, a, b].into();
    let mut graph0 = make(
        MeshId::PLANE,
        101,
        Vec3::new(20.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    graph0.material.shader = 101;
    graph0.material.sg_params_key = 11;
    let mut graph1 = make(
        MeshId::PLANE,
        102,
        Vec3::new(25.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    graph1.material.shader = 101;
    graph1.material.sg_params_key = 12;
    let mut graph_alpha = make(
        MeshId::PLANE,
        103,
        Vec3::new(30.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    graph_alpha.material.shader = 102;
    graph_alpha.material.sg_params_key = 13;
    graph_alpha.material.alpha_cutoff = 0.5;
    let graph_behind = make(
        MeshId::PLANE,
        104,
        Vec3::new(30.0, 5.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind as K, ShaderGraph};
    let mut function = ShaderGraph::new_function("RT test identity");
    function.nodes.push(SgNode::new(
        2,
        [0.0; 2],
        K::FunctionInput {
            name: "c".into(),
            ty: "vec3f".into(),
            default: "vec3f(0.0)".into(),
        },
    ));
    function.nodes.push(SgNode::new(3, [0.0; 2], K::Abs));
    function.edges.extend([
        SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        },
    ]);
    snapshot
        .fn_graphs
        .push(graphon_render::snapshot::SgFnGraph {
            uid: 991,
            path: "fixture/identity.gsf".into(),
            graph: function,
        });
    snapshot.surface_graphs = vec![
        ray_graph(11, 0.5, false),
        ray_graph(12, 0.8, false),
        ray_graph(13, 0.5, true),
    ];
    snapshot
        .instances
        .extend([graph0, graph1, graph_alpha, graph_behind]);
    let posed_mesh = posed_fixture_mesh(&mut snapshot);
    let mut pose0 = make(
        posed_mesh,
        105,
        Vec3::new(35.0, 1.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    pose0.skin_base = 1;
    pose0.morph_weights = vec![0.5];
    let mut pose1 = make(
        posed_mesh,
        106,
        Vec3::new(40.0, 1.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    pose1.skin_base = 2;
    snapshot.instances.extend([pose0, pose1]);

    let (mut packed, refit_jobs, skin_jobs, build_jobs) = pack_query_scene_gpu(
        &snapshot,
        device.limits().max_storage_buffer_binding_size as u64,
    )
    .expect("triangle fixture fits");
    assert!(
        build_jobs.iter().any(|job| job.scene[2] == u32::MAX),
        "GPU TLAS build job missing"
    );
    // The GPU-only packer must contain no CPU topology, even for one-leaf BLAS.
    assert!(refit_jobs.is_empty());
    for job in &build_jobs {
        let first = (job.scene[0] + job.scene[1]) as usize;
        let end = first + job.nodes as usize * 3;
        assert!(packed[first..end]
            .iter()
            .flatten()
            .all(|v| v.to_bits() == 0));
    }
    let width = graphon_render::raytracing::wide_bvh_width();
    let wide_trees: Vec<_> = build_jobs
        .iter()
        .map(|job| graphon_render::raytracing::WideTree {
            root: job.scene[1],
            nodes: job.nodes,
        })
        .collect();
    let wide_plan = graphon_render::raytracing::WidePlan::new(
        width,
        packed[1][2].to_bits(),
        &wide_trees,
        (u64::from(device.limits().max_storage_buffer_binding_size) / 16)
            .saturating_sub(packed.len() as u64),
    );
    if let Some(plan) = &wide_plan {
        let size = packed.len() + plan.slots() as usize;
        packed.extend_from_slice(plan.header());
        packed.resize(size, [0.0; 4]);
    }
    let bytes: Vec<u8> = packed
        .into_iter()
        .flatten()
        .flat_map(f32::to_ne_bytes)
        .collect();
    let scene = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("triangle fixture scene"),
        contents: &bytes,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
    });
    let builder = GpuBlasBuilder::new(device);
    let (tlas, blas): (Vec<_>, Vec<_>) = build_jobs
        .into_iter()
        .partition(|job| job.scene[2] == u32::MAX);
    let mut encoder = device.create_command_encoder(&Default::default());
    let refit = GpuBlasRefit::new(device);
    refit.encode_skin(device, &mut encoder, &scene, &skin_jobs);
    refit.encode(device, &mut encoder, &scene, &refit_jobs);
    let rebuilt = builder.encode(device, &mut encoder, &scene, &blas);
    assert_eq!(rebuilt.len(), blas.len(), "every GPU BLAS must be built");
    builder.encode(device, &mut encoder, &scene, &tlas);
    queue.submit([encoder.finish()]);
    adaptive_fixture(device, queue, &scene, &builder, &blas, &tlas);
    if let Some(plan) = &wide_plan {
        let mut encoder = device.create_command_encoder(&Default::default());
        graphon_render::raytracing::WideBuilder::new(device).encode(
            device,
            &mut encoder,
            &scene,
            1,
            plan,
        );
        queue.submit([encoder.finish()]);
        verify_wide(&read_slots(device, queue, &scene), 1, plan);
    } else {
        assert_eq!(width, 2, "wide fixture must allocate its sidecar");
    }
    if bvh_only {
        return;
    }
    let source = [
        include_str!("../../../../../shaders/common.wgsl"),
        include_str!("../../../../../shaders/terrain_query_disabled.wgsl"),
        include_str!("../../../../../shaders/proxy_trace_policy.wgsl"),
        include_str!("../../../../../shaders/proxies.wgsl"),
        include_str!("../../../../../shaders/proxy_shading.wgsl"),
        include_str!("../../../../../shaders/alpha_hash.wgsl"),
        include_str!("../../../../../shaders/triangle_intersect.wgsl"),
        include_str!("../../../../../shaders/triangle_wide_query.wgsl"),
        include_str!("../../../../../shaders/triangle_query.wgsl"),
        TEST,
    ]
    .join("\n")
    .lines()
    .filter(|l| !l.trim_start().starts_with("#import"))
    .collect::<Vec<_>>()
    .join("\n");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("triangle query fixture"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    println!("Compiling triangle query fixture pipeline...");
    let start = std::time::Instant::now();
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("triangle query fixture"),
        layout: None,
        module: &module,
        entry_point: Some("test_triangles"),
        compilation_options: Default::default(),
        cache: None,
    });
    println!(
        "Triangle query fixture pipeline created in {:.2}s",
        start.elapsed().as_secs_f64()
    );
    const SEGMENTS: u32 = 192;
    const SIZE: u64 = (23 + SEGMENTS as u64) * 16;
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("triangle query results"),
        size: SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("triangle query readback"),
        size: SIZE,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let extent = wgpu::Extent3d {
        width: 2,
        height: 2,
        depth_or_array_layers: 3,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("triangle alpha mask layers"),
        size: extent,
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        &[
            [0, 0, 0, 255].repeat(4),
            [255, 255, 255, 0].repeat(4),
            [255, 255, 255, 255].repeat(4),
        ]
        .concat(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: Some(2),
        },
        extent,
    );
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 1,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &[255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 255, 0],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 3,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let frame_uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ray graph fixture frame"),
        size: graphon_render::resources::FRAME_UNIFORM_SIZE,
        usage: wgpu::BufferUsages::UNIFORM,
        mapped_at_creation: false,
    });
    let frame = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("triangle fixture material group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(&view),
            },
        ],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("triangle fixture query group"),
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 9,
                resource: scene.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: out.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &frame, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(1 + SEGMENTS, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &read, 0, SIZE);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = read.slice(..).get_mapped_range().unwrap();
    let expected = [
        [2.0, 0.0, -1.0, 0.0],
        [0.2, 0.3, 0.4, 1.0],
        [0.4, 0.6, 0.8, 1.0],
        [1.0, -1.0, 0.0, 0.0],
        [-1.0, -1.0, 5.0, 2.0],
        [0.0, 1.0, 1.0, 1.0],
        [5.0, 5.0, 0.5, 0.5],
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 1.0],
        [1.0, 0.5, 0.5, 0.0],
        [1.0, 0.0, 0.0, 0.0],
        [2.0, 1.0, -1.0, -1.0],
        [1.0, 0.2, 0.3, 0.0],
        [0.375, 0.125, 0.125, 0.5],
        [0.6, 0.2, 0.2, 0.8],
        [0.1, 0.2, 0.3, 0.75],
        [5.0, 104.0, 0.0, 0.0],
        [0.8, 1.0, 0.3, 0.4],
        [0.5, 1.0, 0.0, 0.0],
        [3.5, 5.0, 105.0, 106.0],
        [0.5, 0.5, 7.0, 0.0],
        [2.0, 1.0, 1.0, 1.0],
        [0.8944272, 0.4472136, 1.0, 0.0],
    ];
    for (i, (lane, want)) in mapped.chunks_exact(16).zip(expected).enumerate() {
        let actual: Vec<f32> = lane
            .chunks_exact(4)
            .map(|b| f32::from_ne_bytes(b.try_into().unwrap()))
            .collect();
        assert!(
            actual
                .iter()
                .zip(want)
                .all(|(a, b)| a.is_finite() && (*a - b).abs() < 1e-4),
            "triangle case {i}: {actual:?} != {want:?}"
        );
    }
    let mut classes = [0; 3]; // certified clear, subset, exact fallback
    let mut tlas_visits_saved = 0i32;
    for (i, lane) in mapped[23 * 16..].chunks_exact(16).enumerate() {
        let v = std::array::from_fn::<_, 4, _>(|j| {
            f32::from_ne_bytes(lane[4 * j..4 * j + 4].try_into().unwrap())
        });
        assert_eq!(v[0], v[1], "segment {i}: filtered/reference {v:?}");
        if i < 8 {
            assert_eq!(v[1], [0., 0., 1., 0., 0., 1., 1., 0.][i]);
        }
        if (9..=11).contains(&i) {
            assert_eq!(v[2], -1., "range/capacity fallback {i}");
        }
        let class = if v[2] < 0. {
            2
        } else if v[2] == 0. {
            0
        } else {
            1
        };
        classes[class] += 1;
        tlas_visits_saved += v[3] as i32;
    }
    assert!(
        classes.iter().all(|n| *n > 0),
        "fixture lacks class: {classes:?}"
    );
    println!("Segment queries: {SEGMENTS} GPU parity; clear/subset/fallback={classes:?}; TLAS visits saved={tlas_visits_saved}");
    drop(mapped);
    read.unmap();
    // Frame two: move the actual opaque shadow caster from x=0 to x=-1000.
    // Upload its inverse (for material/BLAS rays) and the matching affine row
    // (for TLAS refit), then query the new tree without re-creating pipelines.
    let mut top = tlas[0];
    top.force_rebuild = false;
    let packed = read_slots(device, queue, &scene);
    let base = top.scene[0] as usize;
    let records = base + top.instance_base as usize;
    let caster = (0..top.scene[3] as usize)
        .find(|i| packed[records + i * 10 + 4][3].to_bits() == 2)
        .expect("fixture shadow caster");
    let inv_pos = records + caster * 10 + 3;
    let row = base + top.scene[1] as usize + top.nodes as usize * 3 + caster * 3;
    queue.write_buffer(&scene, (inv_pos * 16) as u64, &1000f32.to_ne_bytes());
    queue.write_buffer(&scene, (row * 16 + 12) as u64, &(-1000f32).to_ne_bytes());
    let mut encoder = device.create_command_encoder(&Default::default());
    builder.encode(device, &mut encoder, &scene, &[top]);
    if let Some(plan) = &wide_plan {
        graphon_render::raytracing::WideBuilder::new(device).encode(
            device,
            &mut encoder,
            &scene,
            1,
            plan,
        );
    }
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &frame, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(1 + SEGMENTS, 1, 1);
    }
    queue.submit([encoder.finish()]);
    let shifted = read_slots(device, queue, &out);
    for (i, v) in shifted[23..].iter().enumerate() {
        assert_eq!(v[0], v[1], "after moving the opaque plane: segment {i}");
    }
    assert_eq!(shifted[23][1], 1., "formerly empty ray must now hit");
    assert_eq!(shifted[25][1], 0., "vacated ray must no longer hit");
    println!(
        "Moved opaque plane: {SEGMENTS} GPU parity after TLAS refit; clear->hit and hit->clear"
    );
    println!("Triangle BLAS/TLAS GPU: 23/23 PASS (GPU bounds refit, range, transforms, alpha, sections, shared edges, long graph/GSF/static params/explicit LOD-Grad-Bias, normals/custom lighting, skin/morph, cone LOD)");
}

// Readback is deliberately limited to this fixture, not the live RT path.
fn read_slots(device: &Device, queue: &Queue, arena: &wgpu::Buffer) -> Vec<[f32; 4]> {
    let size = arena.size();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("GPU BVH validation readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(arena, 0, &buffer, 0, size);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    let result = mapped
        .chunks_exact(16)
        .map(|row| {
            std::array::from_fn(|i| f32::from_ne_bytes(row[i * 4..i * 4 + 4].try_into().unwrap()))
        })
        .collect();
    drop(mapped);
    buffer.unmap();
    result
}

fn verify_gpu_tree(slots: &[[f32; 4]], job: graphon_render::raytracing::GpuBuildJob) {
    let base = job.scene[0] as usize;
    let root = job.scene[1] as usize;
    let tlas = job.scene[2] == u32::MAX;
    let mut seen = Vec::new();
    let mut next = root;
    let mut visited = 0;
    while next != u32::MAX as usize {
        assert!(next >= root && next < root + job.nodes as usize * 3);
        let lo = slots[base + next];
        let hi = slots[base + next + 1];
        let info = slots[base + next + 2].map(f32::to_bits);
        assert!(info[3] <= 30);
        assert!((0..3).all(|a| lo[a].is_finite() && hi[a].is_finite() && lo[a] <= hi[a]));
        visited += 1;
        assert!(visited <= job.nodes, "cycle in GPU preorder tree");
        if info[0] == 0 {
            let left = next + 3;
            let right = slots[base + left][3].to_bits() as usize;
            for child in [left, right] {
                assert!(child > next && child < root + job.nodes as usize * 3);
                assert!((0..3).all(
                    |a| lo[a] <= slots[base + child][a] && hi[a] >= slots[base + child + 1][a]
                ));
            }
            next = left;
        } else {
            let first = hi[3].to_bits() as usize;
            if tlas {
                assert_eq!(info[0], 1);
                let instance = (first - job.instance_base as usize) / 10;
                assert_eq!(first, job.instance_base as usize + instance * 10);
                seen.push(instance as u32);
                // Independently reduce actual vertices in the instance section.
                let inst = slots[base + first + 4].map(f32::to_bits);
                let mut local_lo = [f32::INFINITY; 3];
                let mut local_hi = [f32::NEG_INFINITY; 3];
                let mut node = inst[0] as usize;
                while node != u32::MAX as usize {
                    let info = slots[base + node + 2].map(f32::to_bits);
                    if info[0] == 0 {
                        node += 3;
                        continue;
                    }
                    let start = slots[base + node + 1][3].to_bits() as usize;
                    for tri in &slots[base + start..base + start + info[0] as usize] {
                        let ids = tri.map(f32::to_bits);
                        if ids[3] < inst[1] || ids[3] >= inst[2] {
                            continue;
                        }
                        for &ptr in &ids[..3] {
                            for a in 0..3 {
                                let v = slots[base + ptr as usize][a];
                                local_lo[a] = local_lo[a].min(v);
                                local_hi[a] = local_hi[a].max(v);
                            }
                        }
                    }
                    node = slots[base + node][3].to_bits() as usize;
                }
                let transform = base + root + job.nodes as usize * 3 + instance * 3;
                let mut expected_lo = [f32::INFINITY; 3];
                let mut expected_hi = [f32::NEG_INFINITY; 3];
                for corner in 0..8 {
                    let p: [f32; 3] = std::array::from_fn(|a| {
                        if corner & (1 << a) != 0 {
                            local_hi[a]
                        } else {
                            local_lo[a]
                        }
                    });
                    for a in 0..3 {
                        let row = slots[transform + a];
                        let world = row[0] * p[0] + row[1] * p[1] + row[2] * p[2] + row[3];
                        expected_lo[a] = expected_lo[a].min(world);
                        expected_hi[a] = expected_hi[a].max(world);
                    }
                }
                for a in 0..3 {
                    assert!(lo[a] <= expected_lo[a] + 1e-4 && hi[a] >= expected_hi[a] - 1e-4);
                    assert!((lo[a] - expected_lo[a]).abs() <= 1e-3 * (1.0 + expected_lo[a].abs()));
                    assert!((hi[a] - expected_hi[a]).abs() <= 1e-3 * (1.0 + expected_hi[a].abs()));
                }
            } else {
                for tri in &slots[base + first..base + first + info[0] as usize] {
                    let ids = tri.map(f32::to_bits);
                    seen.push(ids[3]);
                    for ptr in &ids[..3] {
                        let p = slots[base + *ptr as usize];
                        assert!((0..3).all(|a| p[a] >= lo[a] && p[a] <= hi[a]));
                    }
                }
            }
            next = lo[3].to_bits() as usize;
        }
    }
    assert_eq!(visited, job.nodes);
    seen.sort_unstable();
    assert_eq!(seen, (0..job.scene[3]).collect::<Vec<_>>());
}

fn adaptive_fixture(
    device: &Device,
    queue: &Queue,
    arena: &wgpu::Buffer,
    builder: &GpuBlasBuilder,
    blas: &[graphon_render::raytracing::GpuBuildJob],
    tlas: &[graphon_render::raytracing::GpuBuildJob],
) {
    let initial = read_slots(device, queue, arena);
    for &job in blas.iter().chain(tlas) {
        verify_gpu_tree(&initial, job);
    }
    let mut job = *blas
        .iter()
        .find(|job| job.nodes > 1)
        .expect("multi-node BLAS fixture");
    let quality = (job.scene[0] + job.quality_slot) as usize;
    let state = initial[quality];
    assert!(state[0] > 0.0 && state[1] == 0.0 && state[2] == 1.0);
    job.force_rebuild = false;
    let run = || {
        let mut encoder = device.create_command_encoder(&Default::default());
        builder.encode(device, &mut encoder, arena, &[job]);
        queue.submit([encoder.finish()]);
        read_slots(device, queue, arena)
    };
    let unchanged = run();
    assert_eq!(
        unchanged[quality][1], 1.0,
        "healthy refit must skip rebuild"
    );
    let first = (job.scene[0] + job.scene[1]) as usize;
    let end = first + job.nodes as usize * 3;
    assert!(initial[first..end]
        .iter()
        .zip(&unchanged[first..end])
        .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)));
    // Simulate a known degraded baseline to exercise the GPU threshold.
    // The production path writes this state only from GPU quality reduction.
    let bad = [state[0] * 0.1, 1.0, 1.0, 0.0];
    let bytes: Vec<_> = bad.into_iter().flat_map(f32::to_ne_bytes).collect();
    queue.write_buffer(arena, quality as u64 * 16, &bytes);
    let rebuilt = run();
    assert_eq!(rebuilt[quality][1], 0.0, "degraded hierarchy must rebuild");
    assert!(rebuilt[quality][0] >= state[0] * 0.99);
    verify_gpu_tree(&rebuilt, job);
    // Periodic renewal is independent of the quality threshold.
    let expired = [rebuilt[quality][0], 63.0, 1.0, 0.0];
    let bytes: Vec<_> = expired.into_iter().flat_map(f32::to_ne_bytes).collect();
    queue.write_buffer(arena, quality as u64 * 16, &bytes);
    let renewed = run();
    assert_eq!(renewed[quality][1], 0.0, "periodic renewal must rebuild");
    verify_gpu_tree(&renewed, job);
    let mut top = tlas[0];
    let top_quality = (top.scene[0] + top.quality_slot) as usize;
    let top_root = (top.scene[0] + top.scene[1]) as usize;
    assert_eq!(renewed[top_quality][2], 1.0);
    // Refit an unchanged TLAS first; the GPU must keep its topology.
    top.force_rebuild = false;
    let run_top = |job| {
        let mut encoder = device.create_command_encoder(&Default::default());
        builder.encode(device, &mut encoder, arena, &[job]);
        queue.submit([encoder.finish()]);
        read_slots(device, queue, arena)
    };
    let unchanged = run_top(top);
    assert_eq!(unchanged[top_quality][1], 1.0);
    verify_gpu_tree(&unchanged, top);
    // Update one uploaded affine row. GPU refit must use the new transform
    // and publish correct leaf/root bounds without needing CPU node writes.
    let transform = top_root + top.nodes as usize * 3;
    let original = unchanged[transform];
    let mut moved = original;
    moved[3] += 100.0;
    let bytes: Vec<_> = moved.into_iter().flat_map(f32::to_ne_bytes).collect();
    queue.write_buffer(arena, transform as u64 * 16, &bytes);
    let shifted = run_top(top);
    verify_gpu_tree(&shifted, top);
    assert_ne!(unchanged[top_root + 1][0], shifted[top_root + 1][0]);
    // Restore the original scene before the ray-query portion of the fixture.
    let bytes: Vec<_> = original.into_iter().flat_map(f32::to_ne_bytes).collect();
    queue.write_buffer(arena, transform as u64 * 16, &bytes);
    top.force_rebuild = true;
    let restored = run_top(top);
    verify_gpu_tree(&restored, top);
    assert_eq!(restored[top_quality][1], 0.0);
    println!("GPU BVH topology, exact posed bounds, adaptive indirect rebuild: PASS");
}

pub(super) fn sort_fixture(device: &Device, queue: &Queue) {
    use graphon_render::raytracing::GpuBuildJob;
    let radix = GpuBlasBuilder::with_bitonic(device, false);
    let bitonic = GpuBlasBuilder::with_bitonic(device, true);
    let mut random = 0x9e3779b9u32;
    let mut next = || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random
    };
    for (count, equal) in [
        (1, false),
        (63, false),
        (1023, false),
        (1024, true),
        (1025, false),
        (8191, false),
        (65537, false),
        (262144, false),
        (1000003, false),
    ] {
        let count = count as usize;
        let estimated_bytes = (count * 5 + (count.div_ceil(4) * 2 - 1) * 3 + 1) as u64 * 16;
        if estimated_bytes > u64::from(device.limits().max_storage_buffer_binding_size)
            || estimated_bytes > device.limits().max_buffer_size
        {
            println!("BVH sort parity {count}: SKIP (adapter buffer limit)");
            continue;
        }
        let mut slots = vec![[0.0f32; 4]; count * 5];
        let mut ids: Vec<u32> = (0..count as u32).collect();
        for i in (1..count).rev() {
            ids.swap(i, next() as usize % (i + 1));
        }
        for (i, &id) in ids.iter().enumerate() {
            let p = if equal {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                [
                    (next() % 32) as f32,
                    (next() % 32) as f32,
                    (next() % 32) as f32,
                    0.0,
                ]
            };
            slots[i * 4] = p;
            let ptr = (i * 4) as u32;
            slots[count * 4 + i] = [ptr, ptr, ptr, id.wrapping_mul(0x9e3779b9)].map(f32::from_bits);
        }
        let leaves = count.div_ceil(4);
        let nodes = leaves * 2 - 1;
        slots.resize(count * 5 + nodes * 3 + 1, [0.0; 4]);
        let job = GpuBuildJob {
            scene: [0, (count * 5) as u32, (count * 4) as u32, count as u32],
            nodes: nodes as u32,
            instance_base: 0,
            quality_slot: (count * 5 + nodes * 3) as u32,
            force_rebuild: true,
        };
        let bytes: Vec<u8> = slots
            .iter()
            .flatten()
            .flat_map(|x| x.to_ne_bytes())
            .collect();
        let arena = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("radix parity fixture"),
            contents: &bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        });
        let run = |builder: &GpuBlasBuilder| {
            queue.write_buffer(&arena, 0, &bytes);
            queue.submit([]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let start = std::time::Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            assert_eq!(
                builder.encode(device, &mut encoder, &arena, &[job]).len(),
                1
            );
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            start.elapsed().as_secs_f64() * 1000.0
        };
        run(&bitonic);
        run(&radix);
        let mut old = [0.0; 3];
        let mut new = [0.0; 3];
        for i in 0..3 {
            old[i] = run(&bitonic);
            new[i] = run(&radix);
        }
        old.sort_by(f64::total_cmp);
        new.sort_by(f64::total_cmp);
        let actual = read_slots(device, queue, &arena);
        run(&bitonic);
        let reference = read_slots(device, queue, &arena);
        let range = count * 4..count * 5 + nodes * 3;
        assert!(
            actual[range.clone()]
                .iter()
                .zip(&reference[range])
                .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)),
            "radix vs bitonic mismatch at {count}"
        );
        if equal {
            let sorted: Vec<_> = actual[count * 4..count * 5]
                .iter()
                .map(|x| x[3].to_bits())
                .collect();
            assert!(sorted.windows(2).all(|p| p[0] < p[1]));
        }
        println!("BVH sort parity {count}: PASS; bitonic {:.3} ms, auto {:.3} ms (median full GPU build + submit)",old[1],new[1]);
    }
    radix_tlas_fixture(device, queue, &radix, &bitonic, true, None);
    println!("GPU radix sort and BVH parity: PASS");
}

fn append_wide_fixture(
    slots: &mut Vec<[f32; 4]>,
    root: usize,
    nodes: usize,
    device: &Device,
) -> Option<graphon_render::raytracing::WidePlan> {
    use graphon_render::raytracing::{wide_bvh_width, WidePlan, WideTree};
    let width = wide_bvh_width();
    let plan = WidePlan::new(
        width,
        slots.len() as u32,
        &[WideTree {
            root: root as u32,
            nodes: nodes as u32,
        }],
        (u64::from(device.limits().max_storage_buffer_binding_size) / 16)
            .saturating_sub(slots.len() as u64),
    );
    if let Some(plan) = &plan {
        let size = slots.len() + plan.slots() as usize;
        slots.extend_from_slice(plan.header());
        slots.resize(size, [0.0; 4]);
    } else {
        assert_eq!(width, 2, "large wide fixture sidecar must fit");
    }
    plan
}

fn convert_wide_fixture(
    device: &Device,
    queue: &Queue,
    arena: &wgpu::Buffer,
    plan: &Option<graphon_render::raytracing::WidePlan>,
) {
    if let Some(plan) = plan {
        let mut encoder = device.create_command_encoder(&Default::default());
        graphon_render::raytracing::WideBuilder::new(device).encode(
            device,
            &mut encoder,
            arena,
            0,
            plan,
        );
        queue.submit([encoder.finish()]);
        verify_wide(&read_slots(device, queue, arena), 0, plan);
    }
}

fn radix_tlas_fixture(
    device: &Device,
    queue: &Queue,
    radix: &GpuBlasBuilder,
    bitonic: &GpuBlasBuilder,
    require_bitwise_parity: bool,
    candidate: Option<&GpuBlasBuilder>,
) {
    use graphon_render::raytracing::GpuBuildJob;
    let count = 2053usize;
    let instance_base = 10usize;
    let root = instance_base + count * 10;
    let nodes = count * 2 - 1;
    let transform = root + nodes * 3;
    let quality = transform + count * 3;
    let mut slots = vec![[0.0f32; 4]; quality + 1];
    // One shared BLAS with a single primitive and exact point bounds.
    slots[5] = [1, 1, 1, 0].map(f32::from_bits);
    slots[6] = [0.0, 0.0, 0.0, f32::from_bits(u32::MAX)];
    slots[7] = [0.0, 0.0, 0.0, f32::from_bits(5)];
    slots[8] = [1u32, 0, 0, 0].map(f32::from_bits);
    for i in 0..count {
        let inst = instance_base + i * 10;
        slots[inst + 4] = [6, 0, 1, i as u32].map(f32::from_bits);
        let x = ((i * 73) % 17) as f32;
        let y = ((i * 31) % 13) as f32;
        let z = ((i * 11) % 7) as f32;
        slots[transform + i * 3] = [1.0, 0.0, 0.0, x];
        slots[transform + i * 3 + 1] = [0.0, 1.0, 0.0, y];
        slots[transform + i * 3 + 2] = [0.0, 0.0, 1.0, z];
    }
    let wide_plan = append_wide_fixture(&mut slots, root, nodes, device);
    let bytes: Vec<_> = slots
        .iter()
        .flatten()
        .flat_map(|x| x.to_ne_bytes())
        .collect();
    let arena = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("radix TLAS parity"),
        contents: &bytes,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
    });
    let mut job = GpuBuildJob {
        scene: [0, root as u32, u32::MAX, count as u32],
        nodes: nodes as u32,
        instance_base: instance_base as u32,
        quality_slot: quality as u32,
        force_rebuild: true,
    };
    let run = |builder: &GpuBlasBuilder, job: GpuBuildJob| {
        let mut encoder = device.create_command_encoder(&Default::default());
        builder.encode(device, &mut encoder, &arena, &[job]);
        queue.submit([encoder.finish()]);
        read_slots(device, queue, &arena)
    };
    let expected = run(bitonic, job);
    let candidate = candidate.map(|builder| run(builder, job));
    let actual = run(radix, job);
    if require_bitwise_parity {
        assert!(actual[root..transform]
            .iter()
            .zip(&expected[root..transform])
            .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)));
    } else {
        verify_gpu_tree(&expected, job);
        let before = checked_sah_cost(&expected, job);
        let after = checked_sah_cost(&actual, job);
        let candidate = candidate.as_ref().expect("hybrid candidate");
        verify_gpu_tree(candidate, job);
        let hybrid_cost = checked_sah_cost(candidate, job);
        assert_adaptive_choice(&expected, candidate, &actual, job);
        println!("TLAS {count} instances: LBVH SAH {before:.6}, HLBVH SAH {hybrid_cost:.6}, selected SAH {after:.6}, hybrid={}",actual[quality][3]);
        assert_eq!(
            actual[quality][3], 0.0,
            "regression fixture must reject inferior HLBVH"
        );
    }
    verify_gpu_tree(&actual, job);
    job.force_rebuild = false;
    let unchanged = run(radix, job);
    assert_eq!(
        unchanged[quality][1], 1.0,
        "healthy large TLAS must not run radix passes"
    );
    assert!(actual[root..transform]
        .iter()
        .zip(&unchanged[root..transform])
        .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)));
    let expired = [actual[quality][0], 63.0, 1.0, 0.0];
    let bytes: Vec<_> = expired.into_iter().flat_map(f32::to_ne_bytes).collect();
    queue.write_buffer(&arena, quality as u64 * 16, &bytes);
    let renewed = run(radix, job);
    assert_eq!(renewed[quality][1], 0.0);
    assert_eq!(renewed[quality][3], actual[quality][3]);
    assert_eq!(unchanged[quality][3], actual[quality][3]);
    verify_gpu_tree(&renewed, job);
    assert!(actual[root..transform]
        .iter()
        .zip(&renewed[root..transform])
        .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)));
    convert_wide_fixture(device, queue, &arena, &wide_plan);
    println!("TLAS {count} instances: PASS (valid topology, deterministic rebuild, GPU skip)");
}

/// Independent weighted surface-area cost (unit traversal/intersection
/// costs); the GPU's saved quality baseline must agree with the readback.
fn checked_sah_cost(slots: &[[f32; 4]], job: graphon_render::raytracing::GpuBuildJob) -> f64 {
    let root = (job.scene[0] + job.scene[1]) as usize;
    let area = |node: usize| {
        let d: [f64; 3] = std::array::from_fn(|axis| {
            (f64::from(slots[node + 1][axis]) - f64::from(slots[node][axis])).max(0.0)
        });
        2.0 * (d[0] * d[1] + d[0] * d[2] + d[1] * d[2])
    };
    let root_area = area(root).max(1e-20);
    let mut cost = 0.0;
    for i in 0..job.nodes as usize {
        let node = root + i * 3;
        let weight = slots[node + 2][0].to_bits().max(1);
        cost += area(node) / root_area * f64::from(weight);
    }
    let saved = f64::from(slots[(job.scene[0] + job.quality_slot) as usize][0]);
    assert!(
        saved.is_finite() && (saved - cost).abs() <= 1e-4 * (1.0 + cost),
        "GPU quality baseline {saved} differs from independent SAH {cost}"
    );
    cost
}

fn assert_adaptive_choice(
    lbvh: &[[f32; 4]],
    hybrid: &[[f32; 4]],
    actual: &[[f32; 4]],
    job: graphon_render::raytracing::GpuBuildJob,
) {
    let a = checked_sah_cost(lbvh, job);
    let b = checked_sah_cost(hybrid, job);
    let chosen = checked_sah_cost(actual, job);
    let quality = (job.scene[0] + job.quality_slot) as usize;
    let root = (job.scene[0] + job.scene[1]) as usize;
    let selected = actual[quality][3];
    assert!(selected == 0.0 || selected == 1.0);
    assert!(
        chosen <= a.min(b) + 1e-4 * (1.0 + a.min(b)),
        "adaptive SAH {chosen} worse than both candidates: {a}, {b}"
    );
    // Verify the exact selected topology, not merely its cost.
    let reference = if selected == 1.0 { hybrid } else { lbvh };
    let end = root + job.nodes as usize * 3;
    assert!(actual[root..end]
        .iter()
        .zip(&reference[root..end])
        .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)));
    if (a - b).abs() > 1e-4 * (1.0 + a.min(b)) {
        assert_eq!(selected == 1.0, b < a);
    }
}

pub(super) fn hlbvh_fixture(device: &Device, queue: &Queue) {
    use graphon_render::raytracing::GpuBuildJob;
    let lbvh = GpuBlasBuilder::with_hybrid(device, false);
    let hybrid = GpuBlasBuilder::with_hybrid(device, true);
    let candidate = GpuBlasBuilder::with_hybrid_candidate(device);
    let mut selected_hybrid = 0;
    let mut selected_lbvh = 0;
    for (count, coincident) in [
        (63usize, true),
        (257, false),
        (1025, false),
        (8191, false),
        (16385, false),
    ] {
        let triangle_base = count * 12;
        let root = count * 13;
        let nodes = count.div_ceil(4) * 2 - 1;
        let quality = root + nodes * 3;
        let mut slots = vec![[0.0f32; 4]; quality + 1];
        // Nonuniform clusters, long overlapping triangles and a distant
        // outlier. Real nonzero-area triangles expose traversal cost.
        for i in 0..count {
            let x = if coincident {
                0.0
            } else if i + 1 == count {
                200.0
            } else {
                ((i * 73) % 103) as f32 * 0.07
            };
            let y = if coincident {
                0.0
            } else {
                ((i * 29) % 97) as f32 * 0.03
            };
            let z = if coincident {
                0.0
            } else {
                ((i * 11) % 31) as f32 * 0.05
            };
            let extent = if coincident || i % 17 != 0 { 0.04 } else { 6.0 };
            let first = i * 12;
            slots[first] = [x, y, z, 0.0];
            slots[first + 4] = [x + extent, y, z, 0.0];
            slots[first + 8] = [x, y + 0.07, z, 0.0];
            slots[triangle_base + i] = [
                first as u32,
                (first + 4) as u32,
                (first + 8) as u32,
                i as u32,
            ]
            .map(f32::from_bits);
        }
        let wide_plan = append_wide_fixture(&mut slots, root, nodes, device);
        let bytes: Vec<_> = slots
            .iter()
            .flatten()
            .flat_map(|x| x.to_ne_bytes())
            .collect();
        let arena = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("HLBVH quality fixture"),
            contents: &bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        });
        let mut job = GpuBuildJob {
            scene: [0, root as u32, triangle_base as u32, count as u32],
            nodes: nodes as u32,
            instance_base: 0,
            quality_slot: quality as u32,
            force_rebuild: true,
        };
        let run = |builder: &GpuBlasBuilder, job: GpuBuildJob| {
            let start = std::time::Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            assert_eq!(
                builder.encode(device, &mut encoder, &arena, &[job]).len(),
                1
            );
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            (read_slots(device, queue, &arena), elapsed)
        };
        // Warm both builders before measuring; restore input order for A/B.
        run(&lbvh, job);
        run(&hybrid, job);
        queue.write_buffer(&arena, 0, &bytes);
        let (reference, old_ms) = run(&lbvh, job);
        queue.write_buffer(&arena, 0, &bytes);
        let (raw_hybrid, raw_ms) = run(&candidate, job);
        queue.write_buffer(&arena, 0, &bytes);
        let (actual, new_ms) = run(&hybrid, job);
        verify_gpu_tree(&raw_hybrid, job);
        assert_adaptive_choice(&reference, &raw_hybrid, &actual, job);
        if actual[quality][3] == 1.0 {
            selected_hybrid += 1;
        } else {
            selected_lbvh += 1;
        }
        verify_gpu_tree(&reference, job);
        verify_gpu_tree(&actual, job);
        let before = checked_sah_cost(&reference, job);
        let after = checked_sah_cost(&actual, job);
        let same = |other: &[[f32; 4]]| {
            actual[triangle_base..quality]
                .iter()
                .zip(&other[triangle_base..quality])
                .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits))
        };
        let (repeated, _) = run(&hybrid, job);
        assert!(
            same(&repeated),
            "HLBVH must be deterministic after Morton reorder"
        );
        job.force_rebuild = false;
        let (retained, _) = run(&hybrid, job);
        assert_eq!(retained[quality][1], 1.0);
        assert_eq!(retained[quality][3], actual[quality][3]);
        assert!(same(&retained));
        let expired: Vec<_> = [actual[quality][0], 63.0, 1.0, 0.0]
            .into_iter()
            .flat_map(f32::to_ne_bytes)
            .collect();
        queue.write_buffer(&arena, quality as u64 * 16, &expired);
        let (renewed, _) = run(&hybrid, job);
        assert_eq!(renewed[quality][1], 0.0);
        assert_eq!(renewed[quality][3], actual[quality][3]);
        assert!(same(&renewed));
        verify_gpu_tree(&renewed, job);
        convert_wide_fixture(device, queue, &arena, &wide_plan);
        let raw_cost = checked_sah_cost(&raw_hybrid, job);
        println!("Adaptive BLAS {count}: PASS; LBVH SAH {before:.6}, HLBVH SAH {raw_cost:.6}, selected SAH {after:.6}, hybrid={}; full build LBVH {old_ms:.3}, HLBVH {raw_ms:.3}, adaptive {new_ms:.3} ms",actual[quality][3]);
    }
    assert!(
        selected_hybrid > 0 && selected_lbvh > 0,
        "both adaptive branches must execute"
    );
    radix_tlas_fixture(device, queue, &hybrid, &lbvh, false, Some(&candidate));
    println!("GPU adaptive LBVH/HLBVH selection: PASS ({selected_lbvh} LBVH, {selected_hybrid} HLBVH BLAS)");
    println!("GPU HLBVH quality, topology and adaptive rebuild: PASS");
}

/// Independently walk the emitted wide frontiers and compare each decoded
/// AABB with its full-precision binary source, including leaf coverage.
fn verify_wide(slots: &[[f32; 4]], base: usize, plan: &graphon_render::raytracing::WidePlan) {
    let header = plan.header()[0].map(f32::to_bits);
    let width = header[1] as usize;
    let word = |ptr: usize, i: usize| slots[base + ptr + i / 4][i % 4].to_bits();
    let mut records = 0usize;
    let mut bytes = 0usize;
    for directory in &plan.header()[1..] {
        let [root, nodes, map, data] = directory.map(f32::to_bits).map(|x| x as usize);
        let mut expected = Vec::new();
        let mut todo = vec![root];
        while let Some(node) = todo.pop() {
            if slots[base + node + 2][0].to_bits() != 0 {
                expected.push(node);
            } else {
                let left = node + 3;
                let right = slots[base + left][3].to_bits() as usize;
                todo.extend([left, right]);
            }
        }
        let mut leaves = Vec::new();
        let mut visited = 0usize;
        todo.push(root);
        while let Some(node) = todo.pop() {
            visited += 1;
            assert!(visited <= nodes && node >= root && node < root + nodes * 3);
            if slots[base + node + 2][0].to_bits() != 0 {
                leaves.push(node);
                continue;
            }
            let ptr = word(map, (node - root) / 3) as usize;
            if ptr == 0 {
                let left = node + 3;
                todo.extend([left, slots[base + left][3].to_bits() as usize]);
                continue;
            }
            assert!(ptr >= data && ptr < data + nodes - 1);
            let count = word(ptr, 0) as usize;
            assert!((2..=width).contains(&count));
            assert!(ptr + (1 + 3 * count).div_ceil(4) <= data + nodes - 1);
            records += 1;
            bytes += (1 + 3 * count).div_ceil(4) * 16;
            for i in 0..count {
                let child = word(ptr, 1 + 3 * i) as usize;
                assert!(child > node && child < root + nodes * 3 && (child - root) % 3 == 0);
                let a = word(ptr, 2 + 3 * i);
                let b = word(ptr, 3 + 3 * i);
                for axis in 0..3 {
                    let lo = slots[base + node][axis];
                    let hi = slots[base + node + 1][axis];
                    let span = hi - lo;
                    let pad = lo.abs().max(hi.abs()).max(span) * 1e-6 + 1e-20;
                    let qlo = ((a >> (axis * 8)) & 255) as f32 / 255.0;
                    let qhi = ((b >> (axis * 8)) & 255) as f32 / 255.0;
                    assert!(lo + span * qlo - pad <= slots[base + child][axis]);
                    assert!(lo + span * qhi + pad >= slots[base + child + 1][axis]);
                }
                todo.push(child);
            }
        }
        leaves.sort_unstable();
        expected.sort_unstable();
        assert_eq!(leaves, expected, "wide frontier lost or duplicated a leaf");
    }
    assert!(records > 0, "wide conversion did not produce any records");
    println!("BVH{width} quantized bounds and leaf coverage: PASS; {records} records, {bytes} used record bytes, {} reserved sidecar bytes", plan.slots() * 16);
}
