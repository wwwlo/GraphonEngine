//! Regression fixture for runtime RT scene lifetime and backend switches.
use super::{read_half, DebugView, Device, Queue, Renderer, SIZE};
use glam::{Mat4, Vec3};
use graphon_render::snapshot::RenderSnapshot;

pub(super) fn fixture(
    device: &Device,
    queue: &Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    mut snapshot: RenderSnapshot,
    native: bool,
) {
    println!("RT scene lifecycle: starting");
    let previous = std::env::var_os("GRAPHON_TRIANGLE_GI");
    std::env::set_var("GRAPHON_TRIANGLE_GI", "1");
    snapshot.debug_view = DebugView::GiProxy;
    snapshot.directional_gi_enabled = false;
    snapshot.gi_accum_enabled = false;
    snapshot.taa_enabled = false;
    snapshot.ssr_enabled = false;
    snapshot.indirect_enabled = false;
    snapshot.occlusion.enabled = false;
    let original = snapshot.instances.clone();
    assert!(
        original.len() >= 2,
        "lifecycle needs two independent meshes"
    );
    let render = |renderer: &mut Renderer, snap: &RenderSnapshot| {
        // The live editor submits all preparation and scene buffers together.
        queue.submit(renderer.render_batched(device, queue, snap, view, SIZE, false));
        let (tex, _, _) = renderer
            .readback_source("gi irradiance")
            .expect("RT debug target");
        let pixels = read_half(device, queue, &tex);
        assert!(pixels.iter().flatten().all(|v| v.is_finite()));
        let count = renderer.prep_breakdown().ray_scene.instances;
        let expected = if native { count as usize } else { 0 };
        assert_eq!(renderer.native_ray_scene_instances(), expected);
        pixels
    };
    // This fixture also runs after the full render smoke, where native
    // resources may already be populated. Start from a known empty cache.
    if native {
        snapshot.instances.clear();
        render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().native_rt.cached_blas, 0);
        snapshot.instances = original.clone();
    }
    let initial = render(renderer, &snapshot);
    let baseline = renderer.prep_breakdown().ray_scene;
    assert!(baseline.instances >= 2 && baseline.blas_count >= 2);
    let native_baseline = renderer.prep_breakdown().native_rt;
    if native {
        assert_eq!(native_baseline.blas_created, native_baseline.cached_blas);
        assert_eq!(native_baseline.tlas_builds, 1);
        assert!(native_baseline.vertex_transfers >= 2);
    }

    // Repeated unchanged frames must not upload/rebuild the same geometry.
    render(renderer, &snapshot);
    let cached = renderer.prep_breakdown();
    assert_eq!(cached.rt_geometry_upload_bytes, 0);
    assert_eq!(cached.rt_build_jobs, 0);
    assert_eq!(cached.rt_refit_jobs, 0);
    assert_eq!(
        cached.native_rt.blas_created
            + cached.native_rt.blas_rebuilt
            + cached.native_rt.vertex_transfers
            + cached.native_rt.tlas_builds,
        0
    );

    // Transform change must update actual ray hits without changing BLAS count.
    snapshot.instances[1].model =
        Mat4::from_translation(Vec3::X * 2.0) * snapshot.instances[1].model;
    let moved = render(renderer, &snapshot);
    assert_ne!(
        initial, moved,
        "ray hits did not change after object motion"
    );
    assert_eq!(
        renderer.prep_breakdown().ray_scene.blas_count,
        baseline.blas_count
    );

    if native {
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(
            stats.blas_created + stats.blas_rebuilt + stats.vertex_transfers,
            0,
            "transform must not touch native BLAS"
        );
        assert_eq!(stats.tlas_builds, 1);
        assert_eq!(stats.map_upload_bytes, 0);
        assert_eq!(stats.plans_rebuilt, 0);
        assert_eq!(stats.blas_reused, native_baseline.cached_blas);

        snapshot.instances[1].material.albedo = Vec3::new(0.1, 0.9, 0.2);
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(
            stats.blas_created + stats.blas_rebuilt + stats.vertex_transfers + stats.tlas_builds,
            0,
            "material must not touch acceleration structures"
        );
        assert_eq!(stats.map_upload_bytes, 0);
        assert_eq!(stats.plans_rebuilt, 0);

        snapshot.instances[1].cast_shadows = !snapshot.instances[1].cast_shadows;
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(
            stats.blas_created + stats.blas_rebuilt + stats.vertex_transfers,
            0
        );
        assert_eq!(stats.tlas_builds, 1, "mask change is TLAS-only");

        let mut extra = snapshot.instances[1].clone();
        extra.object_id = u64::MAX - 100;
        extra.model = Mat4::from_translation(Vec3::X * 3.0) * extra.model;
        snapshot.instances.push(extra);
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(
            stats.blas_created + stats.blas_rebuilt + stats.vertex_transfers,
            0,
            "instance shares existing BLAS"
        );
        assert_eq!(stats.tlas_builds, 1);
        assert_eq!(stats.cached_blas, native_baseline.cached_blas);
        assert!(stats.map_upload_bytes > 0);
        snapshot.instances.pop();
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_retired, 0, "shared BLAS still referenced");
        assert_eq!(stats.tlas_builds, 1);

        let original_meshes = snapshot.meshes.clone();
        let mesh = snapshot.instances[1].mesh;
        let mut cpu = snapshot.meshes.asset(mesh).cpu.clone();
        for v in &mut cpu.vertices {
            v[1] += 0.25;
        }
        assert!(std::sync::Arc::make_mut(&mut snapshot.meshes).replace(mesh, cpu.clone(), None));
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(
            stats.blas_created, 0,
            "same topology retains BLAS allocation"
        );
        assert_eq!(stats.blas_rebuilt, 1);
        assert_eq!(stats.vertex_transfers, 1);
        assert_eq!(stats.tlas_builds, 1);
        assert_eq!(stats.blas_reused, native_baseline.cached_blas - 1);

        cpu.indices.swap(0, 1); // same counts, different index topology
        assert!(std::sync::Arc::make_mut(&mut snapshot.meshes).replace(mesh, cpu, None));
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_created, 1);
        assert_eq!(stats.blas_retired, 1);
        assert_eq!(stats.blas_rebuilt, 0);
        assert_eq!(stats.vertex_transfers, 1);
        assert_eq!(stats.tlas_builds, 1);
        snapshot.meshes = original_meshes;
        snapshot.instances = original.clone();
        assert_eq!(render(renderer, &snapshot), initial);
        println!("Native RT incremental transforms, materials, masks, sharing, vertices and topology: PASS");

        // A shared vertex buffer serves multiple material sections, and
        // per-object animated sources must not rebuild another instance's BLAS.
        let original_meshes = snapshot.meshes.clone();
        let original_skin = snapshot.skin_palette.clone();
        let mesh = super::triangle::posed_fixture_mesh(&mut snapshot);
        let mut pose = snapshot.instances[1].clone();
        pose.mesh = mesh;
        pose.object_id = 9001;
        pose.sectioned = false;
        pose.section = 0;
        pose.skin_base = 1;
        pose.morph_weights = vec![0.25];
        pose.model = Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0));
        pose.prev_model = pose.model;
        pose.material = Default::default();
        snapshot.instances.push(pose.clone());
        pose.object_id = 9002;
        pose.skin_base = 2;
        pose.model = Mat4::from_translation(Vec3::new(-1.0, 0.0, 0.0));
        pose.prev_model = pose.model;
        snapshot.instances.push(pose);
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_created, 2);
        assert_eq!(stats.vertex_transfers, 2);
        snapshot.instances[2].morph_weights[0] = 0.75;
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_created, 0);
        assert_eq!(stats.blas_rebuilt, 1);
        assert_eq!(stats.vertex_transfers, 1);
        assert_eq!(stats.tlas_builds, 1);
        snapshot.skin_palette[2] = Mat4::from_translation(Vec3::Y * 3.0);
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_created, 0);
        assert_eq!(stats.blas_rebuilt, 1);
        assert_eq!(stats.vertex_transfers, 1);
        assert_eq!(stats.tlas_builds, 1);
        snapshot.meshes = original_meshes.clone();
        snapshot.skin_palette = original_skin;
        snapshot.instances = original.clone();
        render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().native_rt.blas_retired, 2);
        println!("Native RT independent skin/morph updates: PASS");

        use graphon_render::mesh::{self, LoadedMesh, MeshSurface};
        let mesh = std::sync::Arc::make_mut(&mut snapshot.meshes).push_full(
            "RT shared sections".into(),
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
        let mut instance = snapshot.instances[1].clone();
        instance.mesh = mesh;
        instance.object_id = 9003;
        instance.sectioned = true;
        instance.section = 0;
        instance.model = Mat4::from_translation(Vec3::Y * 1.5);
        instance.prev_model = instance.model;
        snapshot.instances.push(instance.clone());
        instance.section = 1;
        snapshot.instances.push(instance);
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_created, 2);
        assert_eq!(stats.vertex_transfers, 1);
        assert_eq!(
            stats.cached_vertex_buffers,
            native_baseline.cached_vertex_buffers + 1
        );
        snapshot.instances.pop();
        render(renderer, &snapshot);
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.blas_retired, 1);
        assert_eq!(stats.vertex_transfers, 0);
        assert_eq!(
            stats.cached_vertex_buffers,
            native_baseline.cached_vertex_buffers + 1
        );
        snapshot.meshes = original_meshes;
        snapshot.instances = original.clone();
        assert_eq!(render(renderer, &snapshot), initial);
        assert_eq!(renderer.prep_breakdown().native_rt.blas_retired, 1);
        println!("Native RT shared section vertices and retirement: PASS");
    }

    // Clear and restore the scene twice, including native fallback teardown.
    for _ in 0..2 {
        snapshot.instances.clear();
        render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().ray_scene.instances, 0);
        assert_eq!(renderer.native_ray_scene_instances(), 0);
        assert_eq!(renderer.prep_breakdown().native_rt.cached_blas, 0);
        assert_eq!(renderer.prep_breakdown().native_rt.cached_vertex_buffers, 0);
        snapshot.instances = original.clone();
        let restored = render(renderer, &snapshot);
        assert_eq!(
            renderer.prep_breakdown().ray_scene.instances,
            baseline.instances
        );
        assert_eq!(
            renderer.prep_breakdown().ray_scene.arena_bytes,
            baseline.arena_bytes
        );
        assert_eq!(restored, initial, "restored ray debug image differs");
    }

    std::env::set_var("GRAPHON_TRIANGLE_GI", "0");
    render(renderer, &snapshot);
    assert_eq!(renderer.prep_breakdown().ray_scene.instances, 0);
    assert_eq!(renderer.native_ray_scene_instances(), 0);
    std::env::set_var("GRAPHON_TRIANGLE_GI", "1");
    let restored = render(renderer, &snapshot);
    assert_eq!(restored, initial, "backend switch left stale geometry");
    assert_eq!(
        renderer.prep_breakdown().ray_scene.instances,
        baseline.instances
    );

    // Real Shader Graph vertex code, driven by the frame uniform. Compare
    // a local vertex translation against the equivalent rigid transform.
    use graphon_render::shader_graph::{
        SgEdge, SgNode, SgNodeKind as K, ShaderGraph, SG_PARAMS_PAGE_FLOATS,
    };
    let old_graphs = std::mem::take(&mut snapshot.surface_graphs);
    let old_time = snapshot.time_s;
    let mut graph = ShaderGraph::new_surface("RT animated vertex displacement");
    graph.nodes.push(SgNode::new(2, [0.0; 2], K::Time));
    graph.nodes.push(SgNode::new(3, [0.0; 2], K::CombineVec3));
    graph.nodes.push(SgNode::new(4, [0.0; 2], K::VertexOutput));
    graph.edges.extend([
        SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        },
    ]);
    let uid = 77123;
    let params_key = 77124;
    let statics = Default::default();
    snapshot.instances[1].material.shader = uid;
    snapshot.instances[1].material.sg_params_key = params_key;
    snapshot.instances[1].material.sg_statics_key = ShaderGraph::static_hash_of(&statics);
    snapshot.instances[1].lod_override = Some(0);
    snapshot.instances[1].material.tess = None;
    snapshot.surface_graphs = vec![graphon_render::snapshot::SgFrameGraph {
        uid,
        graph,
        params_key,
        params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
        params_storage_rows: None,
        statics,
        identity_hash: 77125,
        code: None,
    }];
    snapshot.time_s = 0.0;
    let flat = render(renderer, &snapshot);
    let shared = std::env::var_os("GRAPHON_SHARED_DEFORM").is_some_and(|v| v == "1");
    assert_eq!(renderer.prep_breakdown().ray_scene.displaced_instances, 1);
    assert_eq!(
        renderer.prep_breakdown().ray_scene.shared_vertex_instances,
        u32::from(shared)
    );
    assert_eq!(
        renderer.prep_breakdown().ray_scene.instances,
        baseline.instances
    );
    snapshot.time_s = 0.8;
    let displaced = render(renderer, &snapshot);
    if shared {
        assert_eq!(
            renderer.prep_breakdown().ray_scene.shared_history_instances,
            1
        );
    }
    assert_ne!(
        flat, displaced,
        "VertexOutput did not change actual RT hits"
    );
    assert_eq!(
        renderer.prep_breakdown().ray_scene.instances,
        baseline.instances
    );
    assert!(renderer.prep_breakdown().rt_geometry_upload_bytes > 0);
    if native {
        let stats = renderer.prep_breakdown().native_rt;
        assert_eq!(stats.vertex_transfers, 1);
        assert_eq!(stats.blas_rebuilt, 1);
        assert_eq!(stats.blas_created, 0);
    }
    let model = snapshot.instances[1].model;
    snapshot.time_s = 0.0;
    snapshot.instances[1].model = model * Mat4::from_translation(Vec3::X * 0.8);
    let rigid = render(renderer, &snapshot);
    let error = displaced
        .iter()
        .zip(&rigid)
        .map(|(a, b)| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs())
        .sum::<f32>();
    let signal = displaced
        .iter()
        .zip(&flat)
        .map(|(a, b)| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs())
        .sum::<f32>();
    assert!(
        signal > 1.0 && error < signal * 0.1 + 1.0,
        "RT vertex versus rigid translation error={error}, signal={signal}"
    );
    // Switch to a constant program and verify the cache survives unchanged
    // frames, then update only the parameter page and check actual ray hits.
    snapshot.instances[1].model = model;
    snapshot.surface_graphs[0].identity_hash = 77126;
    let update_constant = |snapshot: &mut RenderSnapshot, value: f32| {
        let graph = &mut snapshot.surface_graphs[0];
        graph
            .graph
            .nodes
            .iter_mut()
            .find(|n| n.id == 2)
            .unwrap()
            .kind = K::ConstantScalar { value };
        let (page, _, key) = graphon_render::shader_graph::params_page(
            &graph.graph,
            &mut |_| None,
            &Default::default(),
        );
        graph.params_page = page;
        graph.params_key = key;
        snapshot.instances[1].material.sg_params_key = key;
    };
    update_constant(&mut snapshot, 0.8);
    let constant = render(renderer, &snapshot);
    render(renderer, &snapshot);
    assert_eq!(render(renderer, &snapshot), constant);
    let cached = renderer.prep_breakdown();
    assert_eq!(cached.rt_geometry_upload_bytes, 0);
    assert_eq!(cached.rt_build_jobs, 0);
    assert_eq!(cached.native_rt.vertex_transfers, 0);
    assert_eq!(cached.ray_scene.shared_history_instances, 0);
    update_constant(&mut snapshot, 0.0);
    let changed = render(renderer, &snapshot);
    assert_ne!(
        changed, constant,
        "constant-only displacement edit left stale geometry"
    );
    assert!(renderer.prep_breakdown().rt_geometry_upload_bytes > 0);
    println!("RT static displacement cache and parameter edit: PASS");

    // A vertex program that cannot be compiled must not disable unrelated RT.
    // The failed program remains represented by its original source triangles.
    snapshot.surface_graphs[0].identity_hash = 77127;
    snapshot.surface_graphs[0].code = Some("@vertex fn unsupported() {}".into());
    render(renderer, &snapshot);
    assert_eq!(
        renderer.prep_breakdown().ray_scene.instances,
        baseline.instances
    );
    assert_eq!(
        renderer
            .prep_breakdown()
            .ray_scene
            .unsupported_vertex_instances,
        1
    );
    assert_eq!(renderer.prep_breakdown().ray_scene.displaced_instances, 0);
    assert_eq!(
        renderer.prep_breakdown().ray_scene.shared_vertex_instances,
        0
    );
    println!("RT unsupported vertex program isolation: PASS");

    snapshot.surface_graphs = old_graphs;
    snapshot.instances = original.clone();
    snapshot.time_s = old_time;
    assert_eq!(render(renderer, &snapshot), initial);
    println!("RT Shader Graph VertexOutput animated displacement parity: PASS (error={error}, signal={signal})");

    // Exercise RT tessellation with a constant displacement (height bias).
    // Both positive and negative bias must refresh GPU vertex transfer even
    // when the effective tessellation topology/absolute bounds are unchanged.
    if std::env::var_os("GRAPHON_RT_TESS").is_some_and(|v| v == "1") {
        snapshot.instances.truncate(1);
        // Raster tessellation supports built-in PBR, not custom Shader Graphs.
        snapshot.instances[0].material.shader = 0;
        snapshot.instances[0].lod_override = Some(0);
        snapshot.instances[0].material.tess = None;
        render(renderer, &snapshot);
        let flat = renderer.prep_breakdown().ray_scene.triangles;
        assert!(flat > 0);
        snapshot.instances[0].material.tess = Some(graphon_render::tess::TessSettings {
            factor: 3,
            height_scale: 0.0,
            height_bias: 0.5,
            ..Default::default()
        });
        let lifted = render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().ray_scene.triangles, flat * 9);
        snapshot.instances[0]
            .material
            .tess
            .as_mut()
            .unwrap()
            .height_bias = -0.5;
        let lowered = render(renderer, &snapshot);
        if native {
            let stats = renderer.prep_breakdown().native_rt;
            assert_eq!(stats.blas_created, 0);
            assert_eq!(stats.blas_rebuilt, 1);
            assert_eq!(stats.vertex_transfers, 1);
            assert_eq!(stats.tlas_builds, 1);
        }
        assert_eq!(renderer.prep_breakdown().ray_scene.triangles, flat * 9);
        assert_ne!(
            lifted, lowered,
            "RT displacement did not refresh posed vertices"
        );
        println!("RT tessellation topology and signed displacement refresh: PASS");
    }
    match previous {
        Some(value) => std::env::set_var("GRAPHON_TRIANGLE_GI", value),
        None => std::env::remove_var("GRAPHON_TRIANGLE_GI"),
    }
    println!("RT scene lifecycle: PASS (static cache, transform, removal/re-add, backend switch)");
}
