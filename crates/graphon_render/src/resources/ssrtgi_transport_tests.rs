//! Validate real specialized programs, not a second hand-written shader harness.
use super::{resolve_ray_source_for, resolve_ssrtgi_hybrid_source};
use naga::{Block, Module, ShaderStage, Statement};

fn parse(source: &str) -> (Module, naga::valid::ModuleInfo) {
    let m = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&m)
    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    (m, info)
}

fn specialize(source: &str, entry: &str, pages: &[u32]) {
    let (module, info) = parse(source);
    for &page in pages {
        let constants = [("PT_AUDIT_PAGE".to_owned(), f64::from(page))]
            .into_iter()
            .collect();
        naga::back::pipeline_constants::process_overrides(
            &module,
            &info,
            Some((ShaderStage::Fragment, entry)),
            &constants,
        )
        .unwrap_or_else(|e| panic!("{entry} page {page}: {e}"));
    }
}

fn calls_in(m: &Module, block: &Block, found: &mut Vec<String>) {
    for s in block.iter() {
        match s {
            Statement::Call { function, .. } => {
                found.push(m.functions[*function].name.clone().unwrap())
            }
            Statement::Block(b) => calls_in(m, b, found),
            Statement::If { accept, reject, .. } => {
                calls_in(m, accept, found);
                calls_in(m, reject, found);
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                calls_in(m, body, found);
                calls_in(m, continuing, found);
            }
            Statement::Switch { cases, .. } => {
                for c in cases {
                    calls_in(m, &c.body, found);
                }
            }
            _ => {}
        }
    }
}

fn calls(m: &Module, name: &str) -> Vec<String> {
    let f = m
        .functions
        .iter()
        .map(|(_, f)| f)
        .find(|f| f.name.as_deref() == Some(name))
        .unwrap();
    let mut found = Vec::new();
    calls_in(m, &f.body, &mut found);
    found
}

#[test]
fn ssrtgi_transport_legacy_sh_and_rgb_keep_original_route() {
    let root = include_str!("../../../../shaders/gi_trace.wgsl");
    for typed in [false, true] {
        let src = resolve_ray_source_for(root, false, typed);
        let (m, _) = parse(&src);
        let fallback = calls(&m, "ssrtgi_world_miss");
        assert!(fallback.iter().any(|f| f == "hit_proxies_bounded"));
        assert!(!m
            .functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("hybrid_closest_candidate")));
        specialize(&src, "fs_gi_trace", &[0, 4, 8, 10, 11, 12]);
        specialize(&src, "fs_gi_trace_directional", &[0]);
    }
}

#[test]
fn ssrtgi_transport_inline_hybrid_has_one_walk_no_legacy_retry_or_batch_bindings() {
    for cache in [false, true] {
        let src = resolve_ssrtgi_hybrid_source(cache, Default::default());
        let (m, _) = parse(&src);
        let transport = calls(&m, "trace_gi_ray");
        assert_eq!(transport.iter().filter(|f| *f == "march_screen").count(), 1);
        assert_eq!(
            transport
                .iter()
                .filter(|f| *f == "ssrtgi_world_miss")
                .count(),
            1
        );
        let fallback = calls(&m, "ssrtgi_world_miss");
        assert_eq!(
            fallback
                .iter()
                .filter(|f| *f == "hybrid_closest_candidate")
                .count(),
            1
        );
        assert_eq!(
            fallback.iter().filter(|f| *f == "hybrid_hit_light").count(),
            1
        );
        assert!(!fallback.iter().any(|f| matches!(
            f.as_str(),
            "hit_proxies_bounded" | "ws_trace_cell" | "proxy_hit_normal"
        )));
        let shade = calls(&m, "hybrid_hit_light");
        assert_eq!(
            shade.iter().filter(|f| *f == "proxy_direct_light").count(),
            1
        );
        assert!(!shade.iter().any(|f| matches!(
            f.as_str(),
            "hybrid_closest_candidate" | "hit_proxies_bounded"
        )));
        let core = calls(&m, "hybrid_closest_candidate");
        assert_eq!(
            core.iter().filter(|f| *f == "proxy_walk_closest").count(),
            1
        );
        let mut group = m
            .global_variables
            .iter()
            .filter_map(|(_, g)| g.binding.as_ref())
            .filter(|b| b.group == 2)
            .map(|b| b.binding)
            .collect::<Vec<_>>();
        group.sort_unstable();
        assert_eq!(group, if cache { (0..=7).collect() } else { vec![6] });
        assert!(!m.global_variables.iter().any(|(_, g)| matches!(
            g.name.as_deref(),
            Some("hybrid_hits" | "hybrid_rays" | "hybrid_diag" | "object_ids")
        )));
        let p = m
            .global_variables
            .iter()
            .find(|(_, g)| g.name.as_deref() == Some("proxies"))
            .unwrap()
            .1;
        assert_eq!(
            p.binding.as_ref().map(|b| (b.group, b.binding)),
            Some((2, 6))
        );
        specialize(&src, "fs_gi_trace", &[0, 10, 11, 12]);
    }
}

#[test]
#[ignore = "requires a Vulkan hardware adapter"]
fn ssrtgi_transport_hybrid_nee_analytic_open_interval_gpu() {
    use wgpu::{util::DeviceExt, *};
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();

    // A unit sphere at the origin and a 1 x 1 x 4096 box centred on X=4; one BVH leaf.
    let mut arena = [[0.0f32; 4]; 16];
    arena[0] = [1., 1., 2., 10.];
    arena[1] = [0., 0., 0., 1.];
    arena[2] = [1., 0., 0., 0.];
    arena[3] = [0., 1., 0., 0.];
    arena[4] = [0., 0., 1. / 4096., 0.];
    arena[5] = [-4., 0., 0., 1.];
    arena[6] = [-1., -1., -2048., -1.];
    arena[7] = [4.5, 1., 2048., 2.];
    arena[8] = [0., 1., 0., 0.];
    let geometry = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("SSRTGI shadow analytic fixture"),
        contents: bytemuck::cast_slice(&arena),
        usage: BufferUsages::STORAGE,
    });
    let cases = [
        ([0., 0., 0.], [1., 0., 0.], 0.9, false), // exterior boundary not on segment
        ([0., 0., 0.], [1., 0., 0.], 1.0, false), // open light endpoint exactly
        ([0., 0., 0.], [1., 0., 0.], 1.00001, true),
        ([-2., 0., 0.], [1., 0., 0.], 1.0, false),
        ([-2., 0., 0.], [1., 0., 0.], 1.00001, true),
        ([4., 0., 0.], [0., 1., 0.], 0.2, false), // same rules for OBB from inside
        ([4., 0., 0.], [0., 1., 0.], 0.5, false),
        ([4., 0., 0.], [0., 1., 0.], 0.50001, true),
        ([3.5, 0., 0.], [0., 1., 0.], 0.51, true), // origin on a parallel slab
        ([4.500001, 0., -2048.], [-1.0e-9, 0., 1.], 2000., true), // crossed almost-parallel slab
        ([4.500001, 0., -2048.], [0., 0., 1.], 2000., false),
    ];
    let rays = cases.map(|(o, d, limit, _)| {
        [
            [o[0] as f32, o[1] as f32, o[2] as f32, 0.01],
            [d[0] as f32, d[1] as f32, d[2] as f32, limit as f32],
        ]
    });
    let input = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("NEE rays"),
        contents: bytemuck::cast_slice(&rays),
        usage: BufferUsages::STORAGE,
    });
    let bytes = 8 * cases.len() as u64;
    let output = device.create_buffer(&BufferDescriptor {
        label: None,
        size: bytes,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&BufferDescriptor {
        label: None,
        size: bytes,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let src = resolve_ssrtgi_hybrid_source(false, Default::default())
        + r#"
@group(0) @binding(30) var<storage,read> fixture_rays:array<HybridRay>;
@group(0) @binding(31) var<storage,read_write> fixture_results:array<vec2u>;
@compute @workgroup_size(1)
fn check_nee(@builtin(global_invocation_id) id:vec3u){
    let r=fixture_rays[id.x];
    // Primary accepts its end, shadows EXCLUDE the emitter point.
    let hi=bitcast<f32>(bitcast<u32>(r.direction_max.w)-1u);
    let closest=hybrid_closest_candidate(HybridRay(r.origin_min,vec4f(r.direction_max.xyz,hi))).t;
    let blocker=proxy_visible(r.origin_min.xyz,r.direction_max.xyz,r.direction_max.w);
    fixture_results[id.x]=vec2u(u32(blocker),u32(closest>=0.));
}
"#;
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("SSRTGI NEE boundary check"),
        source: ShaderSource::Wgsl(src.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("check_nee"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = |i: u32, entries: &[BindGroupEntry]| {
        device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(i),
            entries,
        })
    };
    let g0 = bind(
        0,
        &[
            BindGroupEntry {
                binding: 30,
                resource: input.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 31,
                resource: output.as_entire_binding(),
            },
        ],
    );
    let g1 = bind(1, &[]);
    let g2 = bind(
        2,
        &[BindGroupEntry {
            binding: 6,
            resource: geometry.as_entire_binding(),
        }],
    );
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &g0, &[]);
        pass.set_bind_group(1, &g1, &[]);
        pass.set_bind_group(2, &g2, &[]);
        pass.dispatch_workgroups(cases.len() as u32, 1, 1);
    }
    enc.copy_buffer_to_buffer(&output, 0, &read, 0, bytes);
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..).map_async(MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    let observed: &[[u32; 2]] = bytemuck::cast_slice(&data);
    let expected = cases.map(|(_, _, _, hit)| [u32::from(hit); 2]);
    assert_eq!(
        observed, &expected,
        "{info:?}: [NEE block, bounded closest]"
    );
    println!(
        "{} Vulkan: {} analytic NEE/closest cases",
        info.name,
        cases.len()
    );
}

#[test]
fn ambient_hybrid_exact_and_clip_share_the_primary_query_and_six_face_abi() {
    for cache in [false, true] {
        let options = crate::bvh::ProxyBvhOptions::default();
        let update = super::resolve_ambient_hybrid_update_source(cache, options);
        let (m, info) = parse(&update);
        let incident = calls(&m, "ac_incident");
        assert_eq!(
            incident
                .iter()
                .filter(|f| *f == "hybrid_closest_candidate")
                .count(),
            1
        );
        assert_eq!(
            incident.iter().filter(|f| *f == "hybrid_hit_light").count(),
            1
        );
        assert!(!incident.iter().any(|f| f == "hit_proxies_bounded"));
        let source = calls(&m, "ac_classify_at");
        assert!(source.iter().any(|f| f == "terrain_reuse_blocked"));
        assert!(source.iter().any(|f| f == "ac_placement_witness"));
        let p = m
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("AcProbe"))
            .unwrap()
            .1;
        assert!(matches!(p.inner, naga::TypeInner::Struct { span: 160, .. }));
        for (name, group, binding) in [
            ("ambient_out", 1, 14),
            ("ac_jobs", 1, 15),
            ("proxies", 2, 6),
        ] {
            let g = m
                .global_variables
                .iter()
                .find(|(_, v)| v.name.as_deref() == Some(name))
                .unwrap()
                .1;
            assert_eq!(
                g.binding.as_ref().map(|b| (b.group, b.binding)),
                Some((group, binding))
            );
        }
        let entry = m
            .entry_points
            .iter()
            .find(|e| e.name == "update_ambient_cube")
            .unwrap();
        assert_eq!(entry.workgroup_size, [64, 1, 1]);
        naga::back::pipeline_constants::process_overrides(
            &m,
            &info,
            Some((ShaderStage::Compute, "update_ambient_cube")),
            &Default::default(),
        )
        .unwrap();
        let (m, info) = parse(&resolve_ssrtgi_hybrid_source(cache, options));
        let lookup = calls(&m, "ac_lookup");
        assert_eq!(
            lookup
                .iter()
                .filter(|f| *f == "ac_receiver_in_sphere")
                .count(),
            1
        );
        assert!(!calls(&m, "ac_visible")
            .iter()
            .any(|f| f == "ac_receiver_in_sphere"));
        assert!(!calls(&m, "ac_receiver_in_sphere")
            .iter()
            .any(|f| f == "hybrid_closest_candidate"));
        for page in [0., 9., 13.] {
            let opts = [
                ("PT_AUDIT_PAGE".to_owned(), page),
                ("GE_HYBRID_AMBIENT".to_owned(), 1.),
            ]
            .into_iter()
            .collect();
            naga::back::pipeline_constants::process_overrides(
                &m,
                &info,
                Some((ShaderStage::Fragment, "fs_gi_trace")),
                &opts,
            )
            .unwrap();
        }
    }
}

/// Inspect Naga's actual entry-point global-use sets, not just declarations:
/// the selected sky view and sampler must be reachable through each miss path.
#[test]
fn runtime_miss_programs_reach_selected_sky_but_authored_sky_is_independent() {
    fn check(source: &str, entries: &[&str], selected: bool) {
        let (module, info) = parse(source);
        for &name in entries {
            let i = module
                .entry_points
                .iter()
                .position(|ep| ep.name == name)
                .expect(name);
            let uses = info.get_entry_point(i);
            for slot in [82, 83] {
                let found = module.global_variables.iter().any(|(g, v)| {
                    v.binding.is_some_and(|b| b.group == 1 && b.binding == slot)
                        && !uses[g].is_empty()
                });
                assert_eq!(found, selected, "{name} uses selected sky binding {slot}");
            }
        }
    }
    let gi = include_str!("../../../../shaders/gi_trace.wgsl");
    let pt = include_str!("../../../../shaders/pathtrace.wgsl");
    for triangles in [false, true] {
        check(
            &super::resolve_ray_source(gi, triangles),
            &["fs_gi_trace", "fs_gi_trace_directional"],
            true,
        );
        check(
            &super::resolve_ray_source(pt, triangles),
            &["cs_trace"],
            true,
        );
    }
    let wf = format!(
        "{}\n{}",
        super::resolve_ray_source(pt, true),
        include_str!("../../../../shaders/pathtrace_wavefront.wgsl")
    );
    check(&wf, &["wf_shade"], true);
    for cache in [false, true] {
        let src = resolve_ssrtgi_hybrid_source(cache, Default::default());
        let queued = format!(
            "{}\n{}",
            src,
            include_str!("../../../../shaders/ssrtgi_miss_queue.wgsl")
        );
        check(&src, &["fs_gi_trace"], true);
        check(&queued, &["cs_gi_misses"], true);
        let ambient = super::resolve_ambient_hybrid_update_source(cache, Default::default());
        check(&ambient, &["update_ambient_cube"], true);
    }
    check(
        &super::resolve_imports(include_str!("../../../../shaders/glass.wgsl")),
        &["fs_glass", "fs_glass_oit_alpha"],
        true,
    );
    check(
        &super::resolve_imports(include_str!("../../../../shaders/sky_graph.wgsl")),
        &["fs_sky_graph"],
        false,
    );
}
