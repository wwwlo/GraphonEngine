use super::*;
use wgpu::*;

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    struct ThreadWake(std::thread::Thread);
    impl std::task::Wake for ThreadWake {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(std::sync::Arc::new(ThreadWake(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(result) => return result,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

fn section<'a>(source: &'a str, begin: &str, end: &str) -> &'a str {
    let source = &source[source.find(begin).expect("begin shader section")..];
    &source[..source.find(end).expect("end shader section")]
}

/// Executes the production WGSL helpers, not a CPU reimplementation. A depth
/// texture with foreground, background and sky is generated on the same GPU.
/// The production water graph is also compiled as a graphics pipeline.
#[test]
#[ignore = "requires GPU"]
fn water_p0_gpu() {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        block_on(instance.request_adapter(&RequestAdapterOptions::default())).expect("GPU adapter");
    eprintln!("Water P0 GPU: {:?}", adapter.get_info());
    // Match the editor's bounded native pool budget, not the adapter's
    // theoretical maximum: each fixed slot emits separate sampling cases.
    let limits = graphon_gfx::desktop_limits(&adapter);
    eprintln!(
        "Water P0 sampled textures: adapter={} requested={}",
        adapter.limits().max_sampled_textures_per_shader_stage,
        limits.max_sampled_textures_per_shader_stage
    );
    let (device, queue) = block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::empty(),
        required_limits: limits,
        ..Default::default()
    }))
    .expect("GPU device");
    eprintln!(
        "Water P0 native pool slots={}",
        crate::resources::texture_descriptor_table::native_pool_slots(&device)
    );
    let scope = device.push_error_scope(ErrorFilter::Validation);

    for (label, text) in [
        (
            "water.gsg",
            include_str!("../../../../../assets/shader_graphs/water.gsg"),
        ),
        (
            "water_detail.gsg",
            include_str!("../../../../../assets/shader_graphs/water_detail.gsg"),
        ),
    ] {
        eprintln!("{label}: graph lowering start");
        let started = std::time::Instant::now();
        let mut graph = ShaderGraph::from_gsg_str(text).unwrap();
        // Bake both typed Data handles before compiling the real variation;
        // unresolved authoring paths would only exercise the neutral fallback.
        let missing = super::super::params::bake_texture_refs(&mut graph, &mut |path, role| {
            assert_eq!(role, SgTextureObj::MaterialData);
            match path {
                "textures/water_Normal.png" => Some((21, Some(11))),
                "textures/water_02_Normal.png" => Some((22, Some(12))),
                _ => None,
            }
        });
        assert!(missing.is_empty(), "{label}: {missing:?}");
        let generated = fragment_source(GLASS_WGSL, Some(&graph)).unwrap();
        eprintln!("{label}: graph lowering {:?}", started.elapsed());
        let started = std::time::Instant::now();
        let native_source = crate::resources::ray_material_source(
            &device,
            crate::resources::resolve_imports(&generated),
        );
        let checked_calls: usize = [
            "graphon_checked_sample_grad(",
            "graphon_checked_sample_level(",
        ]
        .iter()
        .map(|name| {
            native_source
                .matches(*name)
                .count()
                .saturating_sub(native_source.matches(&format!("fn {name}")).count())
        })
        .sum();
        eprintln!(
            "{label}: material lowering {:?}, source {} bytes, {} checked sample calls",
            started.elapsed(),
            native_source.len(),
            checked_calls
        );
        if label == "water_detail.gsg" {
            assert!(checked_calls >= 2, "native lowering omitted detail samples");
        }
        eprintln!("{label}: create_shader_module start");
        let started = std::time::Instant::now();
        let water = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(label),
            source: ShaderSource::Wgsl(native_source.into()),
        });
        eprintln!("{label}: create_shader_module {:?}", started.elapsed());
        eprintln!("{label}: create_render_pipeline start");
        let started = std::time::Instant::now();
        let attributes = vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let _water_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(label),
            layout: None,
            vertex: VertexState {
                module: &water,
                entry_point: Some("vs_glass"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 32,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            fragment: Some(FragmentState {
                module: &water,
                entry_point: Some("fs_glass"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba16Float,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        eprintln!("{label}: create_render_pipeline {:?}", started.elapsed());
    }

    let depth = device.create_texture(&TextureDescriptor {
        label: Some("water optical depth fixture"),
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Depth32Float,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&TextureViewDescriptor::default());
    let fixture = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("water depth pattern"),
        source: ShaderSource::Wgsl(
            r#"
@vertex fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_main(@builtin(position) p: vec4f) -> @builtin(frag_depth) f32 {
    if (p.y > 3.0) { return 1.0; }
    return select(0.8, 0.4, p.x < 1.0);
}
"#
            .into(),
        ),
    });
    let fixture_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("water depth fixture pipeline"),
        layout: None,
        vertex: VertexState {
            module: &fixture,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(FragmentState {
            module: &fixture,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: Some(DepthStencilState {
            format: TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let helpers = section(GLASS_WGSL, "fn dielectric_refract(", "// Фолбэк промаха");
    let probe_helpers = section(
        GLASS_WGSL,
        "fn glass_probe_hit(",
        "// Capture the first executed probe",
    );
    let reconstruction = section(
        COMMON_WGSL,
        "fn linear_depth(",
        "// Мировая позиция пикселя",
    );
    let compute_source = format!(
        r#"
struct TestFrame {{
    misc: vec4f,
    gi_accum: vec4f,
    fog: vec4f,
    viewport: vec4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
}}
const ident = mat4x4f(vec4f(1,0,0,0), vec4f(0,1,0,0), vec4f(0,0,1,0), vec4f(0,0,0,1));
// Oblique near-plane example: depth varies with both projected X and Y.
const proj = mat4x4f(vec4f(1,0,0.4,0), vec4f(0,1,0.15,0), vec4f(0,0,-1,-1), vec4f(0,0,-0.1,0));
const iproj = mat4x4f(vec4f(1,0,0,4), vec4f(0,1,0,1.5), vec4f(0,0,0,-10), vec4f(0,0,-1,10));
const frame = TestFrame(vec4f(0.1, 10.1, 1.0, 0.0), vec4f(0.0, 0.0, 0.0, 1.0),
    vec4f(0.0, 0.0, 1.0, 0.0), vec4f(4.0, 4.0, 0.25, 0.25), ident, ident, proj, iproj);
@group(0) @binding(0) var g_depth: texture_depth_2d;
@group(0) @binding(1) var<storage, read_write> result: array<f32>;
const SG_PROBE_DEPTH_BIAS: f32 = 0.001;
{reconstruction}
fn project_to_uv(p: vec3f) -> vec2f {{ return vec2f(0.5) + p.xy / -p.z * vec2f(0.5, -0.5); }}
{helpers}
{probe_helpers}
@compute @workgroup_size(1) fn cs_main() {{
    let n = vec3f(0.0, 1.0, 0.0);
    let above = vec3f(0.0, -1.0, 0.0);
    let below = -above;
    // Keep this analytic input constant through Naga override specialization.
    const tir = vec3f(sqrt(0.75), 0.5, 0.0);
    let subcritical = vec3f(0.5, sqrt(0.75), 0.0);
    result[0] = glass_dielectric_fresnel(above, n, 1.33, false);
    result[1] = glass_dielectric_fresnel(below, n, 1.33, true);
    result[2] = glass_dielectric_fresnel(vec3f(1.0, 0.0, 0.0), n, 1.33, false);
    result[3] = glass_dielectric_fresnel(tir, n, 1.33, true);
    let reflected = glass_refract(tir, n, 1.33, true);
    result[4] = reflected.x;
    result[5] = reflected.y;
    result[6] = reflected.z;
    let transmitted = glass_refract(vec3f(tir.x, -tir.y, 0.0), n, 1.33, false);
    result[7] = transmitted.x;
    result[8] = transmitted.y;
    result[9] = transmitted.z;
    result[10] = glass_dielectric_fresnel(subcritical, n, 1.33, true);
    result[11] = glass_refract(subcritical, n, 1.33, true).y;
    let frag = vec4f(2.5, 1.5, 0.5, 1.0);
    let original = frag.xy * frame.viewport.zw;
    let ok = glass_safe_scene_uv(vec2f(0.75, 0.375), frag);
    let blocked = glass_safe_scene_uv(vec2f(0.125, 0.375), frag);
    let footprint = glass_safe_scene_uv(vec2f(0.25, 0.375), frag);
    let offscreen = glass_safe_scene_uv(vec2f(-0.2, 0.375), frag);
    result[12] = ok.x; result[13] = ok.y;
    result[14] = blocked.x; result[15] = blocked.y;
    result[16] = footprint.x; result[17] = footprint.y;
    result[18] = offscreen.x; result[19] = offscreen.y;
    let p = view_pos(original, frag.z);
    let sigma = vec3f(0.35, 0.12, 0.06);
    let trans = glass_transmittance(original, sigma, 12.0, 0.0, p, false);
    result[20] = trans.x; result[21] = trans.y; result[22] = trans.z;
    let miss = glass_transmittance(vec2f(-1.0), sigma, 12.0, 0.0, p, false);
    result[23] = miss.x; result[24] = miss.y; result[25] = miss.z;
    let camera = glass_transmittance(original, sigma, 12.0, 1.0, p, true);
    result[26] = camera.x; result[27] = camera.y; result[28] = camera.z;
    result[29] = glass_transmittance(original, sigma, 12.0, 0.0, p, true).x;
    result[30] = glass_entering(false);
    result[31] = glass_entering(true);
    result[32] = glass_transmittance(original, vec3f(-1.0), 12.0, 0.0, p, false).x;
    result[33] = glass_transmittance(original, sigma, 1.0, 0.0, p, false).x;
    result[34] = glass_transmittance(vec2f(0.625, 0.875), sigma, 12.0, 0.0, p, false).x;
    result[35] = glass_dielectric_fresnel(tir, n, 1.0, true);
    result[36] = glass_transmittance(original, sigma, 12.0, 2.0, p, true).x;
    result[37] = glass_transmittance(original, sigma, 12.0, 2.0, p, false).x;
    result[38] = glass_probe_hit(original);
    result[39] = glass_probe_hit(vec2f(-1.0));
    result[40] = glass_probe_distance(original, p);
    result[41] = glass_probe_distance(vec2f(-1.0), p);
}}
@compute @workgroup_size(1) fn cs_mirror() {{
    let a = vec2f(0.25, 0.5);
    let b = vec2f(0.75, 0.5);
    result[42] = glass_view_depth(a, 0.75);
    result[43] = glass_view_depth(b, 0.75);
    let uv_b = glass_project_to_uv(glass_view_position(b, 0.75));
    result[44] = uv_b.x; result[45] = uv_b.y;
    // At right taps raw 0.8 is actually IN FRONT of raw 0.75 at the left.
    let frag = vec4f(1.5, 1.5, 0.75, 1.0);
    let blocked = glass_safe_scene_uv(vec2f(0.82, 0.375), frag);
    result[46] = blocked.x; result[47] = blocked.y;
    let clear = glass_safe_scene_uv(vec2f(0.875, 0.875), frag);
    result[48] = clear.x; result[49] = clear.y;
}}
"#
    );
    let compute_shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("production water optical helper numeric tests"),
        source: ShaderSource::Wgsl(compute_source.into()),
    });
    let compute_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("water numeric test"),
        layout: None,
        module: &compute_shader,
        entry_point: Some("cs_main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let mirror_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("planar optical depth and refraction guard"),
        layout: None,
        module: &compute_shader,
        entry_point: Some("cs_mirror"),
        compilation_options: PipelineCompilationOptions {
            constants: &[("GLASS_MIRROR_PROJECTION", 1.0)],
            ..Default::default()
        },
        cache: None,
    });
    let output = device.create_buffer(&BufferDescriptor {
        label: Some("water P0 outputs"),
        size: 50 * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("water P0 readback"),
        size: 50 * 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let make_group = |pipeline: &ComputePipeline| {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("water numeric test resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&depth_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
            ],
        })
    };
    let group = make_group(&compute_pipeline);
    let mirror_group = make_group(&mirror_pipeline);
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("depth pattern"),
            color_attachments: &[],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.0),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&fixture_pipeline);
        pass.draw(0..3, 0..1);
    }
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor::default());
        pass.set_pipeline(&compute_pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(&mirror_pipeline);
        pass.set_bind_group(0, &mirror_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 50 * 4);
    queue.submit([encoder.finish()]);
    if let Some(error) = block_on(scope.pop()) {
        panic!("water pipeline validation: {error}");
    }
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let values: Vec<f32> = mapped
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    drop(mapped);
    readback.unmap();
    let close = |i: usize, expected: f32| {
        assert!(
            (values[i] - expected).abs() < 2e-4,
            "value {i}: expected {expected}, got {}",
            values[i]
        );
    };
    let f0 = ((1.33f32 - 1.0) / (1.33 + 1.0)).powi(2);
    close(0, f0);
    close(1, f0);
    close(2, 1.0);
    close(3, 1.0);
    close(4, 0.75f32.sqrt());
    close(5, -0.5);
    close(6, 0.0);
    let t = 0.75f32.sqrt() / 1.33;
    close(7, t);
    close(8, -(1.0 - t * t).sqrt());
    close(9, 0.0);
    assert!(values[10] > f0 && values[10] < 1.0);
    close(11, (1.0 - (0.5f32 * 1.33).powi(2)).sqrt());
    close(12, 0.75);
    close(13, 0.375);
    for i in [14, 16, 18] {
        close(i, 0.625);
        close(i + 1, 0.375);
    }
    for (i, sigma) in [0.35f32, 0.12, 0.06].into_iter().enumerate() {
        close(20 + i, (-sigma * 3.0).exp());
        close(23 + i, (-sigma * 12.0).exp());
        close(26 + i, (-sigma * 5.1).exp());
    }
    close(29, 1.0);
    close(30, 1.0);
    close(31, 0.0);
    close(32, 1.0);
    close(33, (-0.35f32).exp());
    close(34, (-0.35f32 * 12.0).exp());
    close(35, 0.0);
    // z = .1 / (1 + .4*x_ndc + .15*y_ndc - storedDepth).
    close(42, 2.);
    close(43, 2. / 9.);
    close(44, 0.75);
    close(45, 0.5);
    close(46, 0.375);
    close(47, 0.375);
    close(48, 0.875);
    close(49, 0.875);
    close(36, (-0.35f32 * 3.0).exp());
    close(37, 1.0);
    close(38, 1.0);
    close(39, 0.0);
    close(40, 3.0);
    close(41, -1.0);
}
