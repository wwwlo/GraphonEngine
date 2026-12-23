//! Actual submitted renderer frame, not an isolated cache planner. Comparing against the
//! original full packer checks bits, primitive ordering, materials and terrain payload offsets.
use super::terrain_fixture;
use crate::{snapshot::RenderSnapshot, stage::SsrtgiHybridPhase, Renderer};
use graphon_runtime_config::{Key, Overrides, Value};
use wgpu::*;

fn read(d: &Device, q: &Queue, src: &Buffer) -> Vec<u8> {
    let dst = d.create_buffer(&BufferDescriptor {
        label: Some("hybrid resident geometry readback"),
        size: src.size(),
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut e = d.create_command_encoder(&Default::default());
    e.copy_buffer_to_buffer(src, 0, &dst, 0, src.size());
    q.submit([e.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    dst.slice(..)
        .map_async(MapMode::Read, move |v| tx.send(v).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = dst.slice(..).get_mapped_range().unwrap().to_vec();
    dst.unmap();
    bytes
}

#[test]
#[ignore = "physical Vulkan with GRAPHON_* overrides unset; run separately"]
fn frame_local_hybrid_caches_static_geometry_across_dynamic_edits() {
    let mut prefs = Overrides::default();
    let runtime = graphon_runtime_config::install_editor(&prefs);
    for (key, value) in [
        (Key::TerrainSdf, false),
        (Key::SsrtgiHybrid, true),
        (Key::SdfClipmap, false),
    ] {
        assert!(key.external().is_none());
        prefs.set(key, Value::Bool(value)).unwrap();
        runtime.apply_live(key, &prefs);
    }
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = a.get_info();
    assert!(matches!(
        info.device_type,
        DeviceType::DiscreteGpu | DeviceType::IntegratedGpu
    ));
    println!("physical adapter: {}", info.name);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let size = (96, 64);
    let format = TextureFormat::Bgra8UnormSrgb;
    let tex = d.create_texture(&TextureDescriptor {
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
    let view = tex.create_view(&Default::default());
    let mut r = Renderer::new(&d, format, size, 1.);
    let mut s = terrain_fixture();
    s.gi_enabled = true;
    s.indirect_enabled = false;
    s.probe_gi = false;
    s.ssrtgi.proxy_fallback = true;
    s.ssrtgi.world_cascade = false;
    s.ssrtgi.ambient_cube = false;
    s.debug_view = crate::DebugView::Final;
    let frame = |r: &mut Renderer, s: &RenderSnapshot| {
        q.submit(r.render_batched(&d, &q, s, &view, size, false));
        d.poll(PollType::wait_indefinitely()).unwrap();
    };
    let ready = |r: &mut Renderer, s: &RenderSnapshot| {
        let now = std::time::Instant::now();
        loop {
            frame(r, s);
            let st = r.ssrtgi_hybrid_status();
            if st.phase == SsrtgiHybridPhase::Exact {
                assert!(!st.borrowed_arena);
                break;
            }
            assert_ne!(st.phase, SsrtgiHybridPhase::LegacyUnavailable, "{st:?}");
            assert!(now.elapsed().as_secs() < 120, "{st:?}");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    let backend = crate::hybrid_trace::HybridTraceBackend::new(
        &d,
        crate::bvh::ProxyBvhOptions::runtime(),
        false,
    )
    .unwrap();
    let parity = |r: &Renderer, s: &RenderSnapshot| parity_and_trace(r, s, &d, &q, &backend);
    ready(&mut r, &s);
    parity(&r, &s);
    let base = r.hybrid_geometry_cache_stats();
    assert!(base.static_field_bytes_uploaded > 0);
    let original = r.ssrtgi_provider.arena().unwrap().clone();
    let gen = r.ssrtgi_hybrid_status().source_generation;
    s.instances[2].model = glam::Mat4::from_translation(glam::vec3(19., 2., -3.));
    frame(&mut r, &s);
    parity(&r, &s);
    assert_eq!(r.ssrtgi_hybrid_status().source_generation, gen);
    assert_eq!(
        r.ssrtgi_provider.arena(),
        Some(&original),
        "a single moving sphere must not recreate or re-upload the static terrain arena"
    );
    let moved = r.hybrid_geometry_cache_stats();
    assert_eq!(moved.full_rebuilds, base.full_rebuilds);
    assert_eq!(moved.repacked_instances - base.repacked_instances, 1);
    assert_eq!(
        moved.static_field_bytes_uploaded,
        base.static_field_bytes_uploaded
    );
    assert_eq!(
        moved.geometry_bytes_uploaded - base.geometry_bytes_uploaded,
        16
    );
    assert_eq!(moved.material_bytes_uploaded, base.material_bytes_uploaded);
    assert_eq!(
        moved.provenance_bytes_uploaded,
        base.provenance_bytes_uploaded
    );
    assert_eq!(moved.bvh_rebuilds - base.bvh_rebuilds, 1);
    s.instances[1].material.albedo = glam::vec3(0.82, 0.31, 0.46);
    frame(&mut r, &s);
    parity(&r, &s);
    let painted = r.hybrid_geometry_cache_stats();
    assert_eq!(
        painted.static_field_bytes_uploaded,
        moved.static_field_bytes_uploaded
    );
    assert_eq!(painted.repacked_instances, moved.repacked_instances);
    assert_eq!(painted.bvh_rebuilds, moved.bvh_rebuilds);
    assert_eq!(
        painted.geometry_bytes_uploaded,
        moved.geometry_bytes_uploaded
    );
    assert!(painted.material_bytes_uploaded > moved.material_bytes_uploaded);
    s.instances[2].object_id = 0xfedc_ba98_7654_3210;
    frame(&mut r, &s);
    parity(&r, &s);
    let renamed = r.hybrid_geometry_cache_stats();
    assert_eq!(
        renamed.provenance_bytes_uploaded - painted.provenance_bytes_uploaded,
        8
    );
    assert_eq!(
        renamed.material_bytes_uploaded,
        painted.material_bytes_uploaded
    );
    assert_eq!(renamed.bvh_rebuilds, painted.bvh_rebuilds);
    assert_eq!(
        renamed.static_field_bytes_uploaded,
        base.static_field_bytes_uploaded
    );
    assert_eq!(
        renamed.geometry_bytes_uploaded,
        painted.geometry_bytes_uploaded
    );
    s.instances[1].model = glam::Mat4::from_rotation_translation(
        glam::Quat::from_rotation_y(0.37),
        glam::vec3(12., 1., 3.),
    );
    let stale_bytes = read(&d, &q, &original);
    // Record a dynamic edit, but don't submit it. An unrelated readback
    // must not flush the edit; only this frame's command buffer can apply it.
    let discarded = r.render_batched(&d, &q, &s, &view, size, false);
    assert_eq!(read(&d, &q, &original), stale_bytes);
    drop(discarded);
    r.abort_frame();
    ready(&mut r, &s);
    parity(&r, &s);
    assert_ne!(r.ssrtgi_provider.arena(), Some(&original));
    assert_eq!(read(&d, &q, &original), stale_bytes);
    let before_remove = r.hybrid_geometry_cache_stats();
    let prev = s.instances.clone();
    s.instances = prev[..prev.len() - 1].to_vec().into();
    frame(&mut r, &s);
    parity(&r, &s);
    assert_eq!(
        r.hybrid_geometry_cache_stats().full_rebuilds,
        before_remove.full_rebuilds + 1
    );
    s.instances = prev;
    frame(&mut r, &s);
    parity(&r, &s);
    let end = r.hybrid_geometry_cache_stats();
    s.camera.position.x += 0.1;
    frame(&mut r, &s);
    assert_eq!(
        r.hybrid_geometry_cache_stats(),
        end,
        "camera-only frames cannot touch world geometry"
    );
    println!("full={base:?} moved={moved:?} painted={painted:?} identity={renamed:?} after_abort_remove_undo={end:?}");
}

fn parity_and_trace(
    r: &Renderer,
    s: &RenderSnapshot,
    d: &Device,
    q: &Queue,
    backend: &crate::hybrid_trace::HybridTraceBackend,
) {
    use crate::hybrid_trace::{HybridHit, HybridRay, HybridScene};
    use wgpu::util::{BufferInitDescriptor, DeviceExt};
    let ar = r.ssrtgi_provider.arena().unwrap();
    let gpu_ids = r.ssrtgi_provider.objects_for_test().unwrap();
    let mut ids = Vec::new();
    let (words, _, _) = crate::stage::frame_data::pack_gi_proxies(
        s,
        crate::bvh::ProxyBvhOptions::runtime(),
        r.terrain_sdf.prepared.as_ref(),
        true,
        Some(&mut ids),
    );
    let gpu = read(d, q, ar);
    let cpu = bytemuck::cast_slice::<_, u8>(&words);
    assert_eq!(gpu.len(), cpu.len());
    assert_eq!(
        gpu.iter().zip(cpu).position(|(g, c)| g != c),
        None,
        "actual Hybrid arena differs from canonical full rebuild"
    );
    assert_eq!(read(d, q, gpu_ids), bytemuck::cast_slice::<_, u8>(&ids));
    let buf = |data: &[u8]| {
        d.create_buffer_init(&BufferInitDescriptor {
            label: None,
            usage: BufferUsages::STORAGE,
            contents: data,
        })
    };
    let exact = buf(cpu);
    let exact_ids = buf(bytemuck::cast_slice(&ids));
    let mut ray_vec = Vec::new();
    for x in (-20..96).step_by(2) {
        for z in (-17..20).step_by(3) {
            ray_vec.push(HybridRay {
                origin_min: [x as f32, 6., z as f32, 0.001],
                direction_max: [0., -1., 0., 128.],
            });
        }
    }
    for i in s.instances.iter() {
        let center = i.model.w_axis;
        ray_vec.push(HybridRay {
            origin_min: [center.x, center.y + 4., center.z, 0.001],
            direction_max: [0., -1., 0., 128.],
        });
    }
    let rays = buf(bytemuck::cast_slice(&ray_vec));
    let n = ray_vec.len();
    let trace = |proxies: &Buffer, objects: &Buffer| {
        let out = d.create_buffer(&BufferDescriptor {
            label: None,
            size: (n * std::mem::size_of::<HybridHit>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut e = d.create_command_encoder(&Default::default());
        let scene = HybridScene {
            proxies,
            objects,
            clipmap: None,
            source_key: None,
            layout: crate::bvh::ProxyBvhOptions::runtime(),
        };
        backend
            .encode(d, &mut e, scene, &rays, &out, None, n as u32)
            .unwrap();
        q.submit([e.finish()]);
        read(d, q, &out)
    };
    let cached = trace(ar, gpu_ids);
    let reference = trace(&exact, &exact_ids);
    assert_eq!(
        cached.iter().zip(&reference).position(|(a, b)| a != b),
        None,
        "GPU hits must equal complete uncached scene"
    );
    let hits: Vec<HybridHit> = cached
        .chunks_exact(std::mem::size_of::<HybridHit>())
        .map(bytemuck::pod_read_unaligned)
        .collect();
    assert!(hits.iter().any(|h| h.object_id().is_some()));
    assert!(hits.iter().any(|h| h.position_t[3] == -1.));
}
