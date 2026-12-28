//! Physical Vulkan lifecycle regression: inspect the two *actual* frame-uniform words
//! from a compute pass after submission, not a CPU copy or a future frame's key.
use super::terrain_fixture;
use crate::stage::{HybridGeometry, HybridSceneState, SsrtgiHybridPhase as Phase};
use graphon_runtime_config::{Key, Overrides, Value};
use wgpu::*;

struct UniformWitness {
    pipe: ComputePipeline,
    group: BindGroup,
    result: Buffer,
    read: Buffer,
}

impl UniformWitness {
    fn new(d: &Device, frame: &Buffer) -> Self {
        let u = crate::resources::FRAME_UNIFORM_SIZE / 16;
        let a = crate::resources::FRAME_GI_RESET_OFFSET / 4;
        let b = crate::resources::FRAME_SSRTGI_WORLD_FLAGS_OFFSET / 4;
        let source=format!("@group(0) @binding(0) var<uniform> u:array<vec4f,{u}>; @group(0) @binding(1) var<storage,read_write> v:vec2f; @compute @workgroup_size(1) fn cs() {{v=vec2f(u[{}][{}],u[{}][{}]);}}",a/4,a%4,b/4,b%4);
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: None,
            source: ShaderSource::Wgsl(source.into()),
        });
        let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("cs"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buf = |usage| {
            d.create_buffer(&BufferDescriptor {
                label: None,
                size: 8,
                usage,
                mapped_at_creation: false,
            })
        };
        let result = buf(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
        let read = buf(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
        let group = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pipe.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: result.as_entire_binding(),
                },
            ],
        });
        Self {
            pipe,
            group,
            result,
            read,
        }
    }
    fn words(&self, d: &Device, q: &Queue) -> [f32; 2] {
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&self.pipe);
            p.set_bind_group(0, &self.group, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        e.copy_buffer_to_buffer(&self.result, 0, &self.read, 0, 8);
        q.submit([e.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        self.read
            .slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = self.read.slice(..).get_mapped_range().unwrap();
        let out = [
            f32::from_le_bytes(data[..4].try_into().unwrap()),
            f32::from_le_bytes(data[4..8].try_into().unwrap()),
        ];
        drop(data);
        self.read.unmap();
        out
    }
}

#[test]
#[ignore = "physical Vulkan, separate process with runtime overrides unset"]
fn ssrtgi_hybrid_gpu_publication_history_and_abort() {
    let mut prefs = Overrides::default();
    let runtime = graphon_runtime_config::install_editor(&prefs);
    let mut set = |k: Key, on| {
        assert!(k.external().is_none());
        prefs.set(k, Value::Bool(on)).unwrap();
        runtime.apply_live(k, &prefs);
    };
    for k in [Key::TerrainSdf, Key::SdfClipmap, Key::SsrtgiHybrid] {
        set(k, false);
    }
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert!(matches!(
        a.get_info().device_type,
        DeviceType::DiscreteGpu | DeviceType::IntegratedGpu
    ));
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let size = (96, 64);
    let format = TextureFormat::Bgra8UnormSrgb;
    let dst = d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = dst.create_view(&Default::default());
    let mut r = crate::Renderer::new(&d, format, size, 1.);
    let probe = UniformWitness::new(&d, &r.resources.frame_buffer);
    let mut s = terrain_fixture();
    s.gi_enabled = true;
    s.indirect_enabled = false;
    s.probe_gi = false;
    s.ssrtgi.proxy_fallback = true;
    s.ssrtgi.world_cascade = true;
    s.ssrtgi.ambient_cube = true;
    s.reset_history = false;
    s.debug_view = crate::DebugView::Final;
    let frame = |r: &mut crate::Renderer, s: &crate::snapshot::RenderSnapshot| {
        q.submit(r.render_batched(&d, &q, s, &view, size, false));
        d.poll(PollType::wait_indefinitely()).unwrap();
    };
    let wait = |r: &mut crate::Renderer, s: &crate::snapshot::RenderSnapshot, p: Phase| {
        let start = std::time::Instant::now();
        loop {
            frame(r, s);
            let status = r.ssrtgi_hybrid_status();
            if status.phase == p {
                return;
            }
            assert_ne!(status.phase, Phase::LegacyUnavailable, "{status:?}");
            assert!(start.elapsed().as_secs() < 120, "{status:?}");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q)[1], 3.);
    set(Key::SsrtgiHybrid, true);
    wait(&mut r, &s, Phase::Exact);
    assert!(r.ssrtgi_hybrid_status().ambient_cube);
    assert_eq!(probe.words(&d, &q), [1., 2.]);
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q), [0., 2.]);
    assert!(matches!(
        r.hybrid_trace_status(),
        HybridSceneState::Disabled
    ));
    set(Key::SdfClipmap, true);
    wait(&mut r, &s, Phase::Clipmap);
    assert_eq!(probe.words(&d, &q), [0., 2.]);
    set(Key::TerrainSdf, true);
    wait(&mut r, &s, Phase::Clipmap);
    assert!(r.ssrtgi_hybrid_status().borrowed_arena);
    assert_eq!(
        probe.words(&d, &q),
        [0., 2.],
        "changing owners must not invalidate equal geometry"
    );
    set(Key::TerrainSdf, false);
    r.set_hybrid_trace_geometry(HybridGeometry::ProxyReference);
    frame(&mut r, &s);
    assert!(matches!(
        r.hybrid_trace_status(),
        HybridSceneState::Ready { .. }
    ));
    assert!(
        !r.hybrid_trace_scene().unwrap().has_clipmap(),
        "explicit ProxyReference must not silently change geometry"
    );
    assert!(!r.ssrtgi_hybrid_status().borrowed_arena);
    assert_eq!(probe.words(&d, &q), [0., 2.]);
    r.set_hybrid_trace_requested(false);
    let previous = r.ssrtgi_hybrid_status().source_generation;
    s.instances[0].model = glam::Mat4::from_translation(glam::vec3(0., 2., 0.));
    let discarded = r.render_batched(&d, &q, &s, &view, size, false);
    drop(discarded);
    r.abort_frame();
    wait(&mut r, &s, Phase::Clipmap);
    assert_ne!(r.ssrtgi_hybrid_status().source_generation, previous);
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q), [0., 2.]);
    // Disabling only Ambient Cube must not remove Hybrid rays. Deactivation is
    // real immediately even when the clean fragment specialization is compiling.
    s.ssrtgi.ambient_cube = false;
    frame(&mut r, &s);
    assert!(!r.ssrtgi_hybrid_status().ambient_cube);
    assert_eq!(probe.words(&d, &q), [1., 0.]);
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q), [0., 0.]);
    s.ssrtgi.ambient_cube = true;
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q), [1., 2.]);
    set(Key::SsrtgiHybrid, false);
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q), [1., 3.]);
    frame(&mut r, &s);
    assert_eq!(probe.words(&d, &q), [0., 3.]);
    set(Key::SdfClipmap, false);
}
