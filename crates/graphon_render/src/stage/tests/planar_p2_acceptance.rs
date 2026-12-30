// Cross-layer P2 acceptance: inspect pixels, actual encoded stage labels and live
// allocations. In particular, do NOT render a second implicit witness frame.
use super::*;

fn tick(h: &mut Harness, s: &RenderSnapshot) -> Vec<usize> {
    let cb = h.record(s);
    h.q.submit(cb);
    h.d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let report = h.r.take_frame_report().unwrap();
    let scheduled: Vec<_> =
        h.r.resources
            .planar_frame_sizes
            .iter()
            .enumerate()
            .filter_map(|(slot, size)| size.is_some().then_some(slot))
            .collect();
    let stages: Vec<_> = report
        .stages
        .iter()
        .flat_map(|x| &x.sub_passes)
        .map(String::as_str)
        .collect();
    let actual = stages
        .iter()
        .filter(|name| **name == "planar reflect mips")
        .count();
    assert_eq!(
        scheduled.len(),
        actual,
        "scheduled slots must really encode their mip pass"
    );
    if scheduled.is_empty() {
        assert!(
            !stages
                .iter()
                .any(|name| name.starts_with("planar shadow cascade ")
                    || name.starts_with("planar cull ")
                    || name.starts_with("planar reflection")),
            "clean frame encodes no mirror work: {stages:?}"
        );
    }
    scheduled
}

fn assert_witness(h: &Harness, expected: [usize; 2]) {
    let pair = read_witnesses(h, "light buffer");
    for (rgb, dominant) in pair.into_iter().zip(expected) {
        assert!(
            rgb[dominant] > 0.45
                && rgb
                    .iter()
                    .enumerate()
                    .all(|(c, x)| x.is_finite() && (c == dominant || x.abs() < 0.08)),
            "expected channel {dominant}, got {rgb:?}"
        );
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p2_static_dirty_budget_and_identity_gpu() {
    let mut h = Harness::new();
    h.r.set_planar_capture_budget(1);
    let mut s = fixture();
    let first = tick(&mut h, &s);
    assert_eq!(first.len(), 1);
    assert!(matches!(first[0], 1 | 2));
    assert_witness(&h, if first[0] == 1 { [0, 2] } else { [2, 1] });
    let second = tick(&mut h, &s);
    assert_eq!(second.len(), 1);
    assert_ne!(
        first, second,
        "budget 1 may not starve the other initially invalid capture"
    );
    assert_witness(&h, [0, 1]);
    // Advancing time alone is not a dirty input for certified time-independent materials.
    for i in 1..=4 {
        s.time_s = i as f32 * 0.1;
        assert!(tick(&mut h, &s).is_empty());
    }
    assert_witness(&h, [0, 1]);
    // Edit only the world position of the off-main-frustum red marker: revision and
    // plane transforms remain untouched. Reusing the old red image indefinitely is incorrect.
    s.instances[2].model = Mat4::from_translation(Vec3::new(-2000., 0., -5.));
    let a = tick(&mut h, &s);
    let b = tick(&mut h, &s);
    assert!(a.len() <= 1 && b.len() <= 1);
    let pair = read_witnesses(&h, "light buffer");
    assert!(
        pair[0].iter().all(|x| x.is_finite() && x.abs() < 0.08) && pair[1][1] > 0.45,
        "changed geometry must update within budget rotation, got {pair:?}"
    );
    // Two new IDs reuse the exact same slots and allocation dimensions. Previous
    // images are not valid for either new ID; budget-deferred target must be blue.
    for plane in &mut s.reflection_planes {
        plane.id += 100;
    }
    s.instances[0].material.planar_plane_id = Some(A + 100);
    s.instances[1].material.planar_plane_id = Some(B + 100);
    let selected = tick(&mut h, &s);
    assert_eq!(selected.len(), 1);
    let pair = read_witnesses(&h, "light buffer");
    let waiting = if selected[0] == 1 { 1 } else { 0 };
    assert!(
        pair[waiting][2] > 0.45,
        "uninitialized remapped material must take blue fallback, got {pair:?}"
    );
    assert_eq!(tick(&mut h, &s).len(), 1);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p2_live_vram_lifecycle_gpu() {
    let mut h = Harness::new();
    let mut s = fixture();
    for plane in &mut s.reflection_planes {
        plane.capture.enabled = false;
    }
    assert!(tick(&mut h, &s).is_empty());
    let off = h.r.resources.planar_memory_stats();
    println!(
        "all off: capture={} publication={} atlas={} buffers={} total={}",
        off.capture_bytes,
        off.publication_bytes,
        off.atlas_bytes,
        off.buffer_bytes,
        off.total_bytes()
    );
    assert_eq!(
        (off.capture_bytes, off.publication_bytes, off.atlas_bytes),
        (20, 0, 4)
    );
    assert!(off.buffer_bytes < 4096);
    assert_witness(&h, [2, 2]);
    s.shadows_enabled = true;
    s.shadows.cascades = 2;
    s.sun = Some(crate::snapshot::DirectionalSnapshot {
        dir_to_light: Vec3::new(0.3, 0.9, 0.3).normalize(),
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.,
    });
    for plane in &mut s.reflection_planes {
        plane.capture.enabled = true;
        plane.capture.shadows = true;
    }
    assert_eq!(tick(&mut h, &s).len(), 2);
    let on = h.r.resources.planar_memory_stats();
    assert!(
        on.capture_bytes > off.capture_bytes
            && on.publication_bytes > 0
            && on.atlas_bytes >= 16 * 1024 * 1024
    );
    println!(
        "both active: capture={} publication={} atlas={} buffers={} total={}",
        on.capture_bytes,
        on.publication_bytes,
        on.atlas_bytes,
        on.buffer_bytes,
        on.total_bytes()
    );
    let color = h.r.resources.planar_output_array.as_ref().unwrap().clone();
    assert!(tick(&mut h, &s).is_empty());
    assert_witness(&h, [0, 1]);
    assert_eq!(
        &color,
        h.r.resources.planar_output_array.as_ref().unwrap(),
        "cache hit must preserve the allocation"
    );
    assert_eq!(
        on.atlas_bytes,
        h.r.resources.planar_memory_stats().atlas_bytes
    );
    drop(color);
    s.reflection_planes.clear();
    assert!(tick(&mut h, &s).is_empty());
    assert_witness(&h, [2, 2]);
    assert_eq!(
        h.r.resources.planar_memory_stats().total_bytes(),
        off.total_bytes(),
        "retired capture, atlas, publication and scratch must return to the disabled steady state"
    );
    s.reflection_planes.push(ReflectionPlaneSnapshot {
        id: A,
        capture: plane(-1.),
    });
    assert_eq!(tick(&mut h, &s).len(), 1);
    assert_witness(&h, [0, 2]);
    assert_eq!(
        h.r.resources.planar_memory_stats().atlas_bytes,
        off.atlas_bytes,
        "shadowless plane must not allocate a full atlas"
    );
}

// Standalone timed arm. Launch in a fresh test process per configuration, using
// GRAPHON_PLANAR_{DIRTY_REUSE,GPU_CULL} and GRAPHON_PLANAR_BENCH_CSV=<output>.
// This measures a headless GPU queue interval, not present latency or editor FPS.
#[test]
#[ignore = "manual hardware timestamp benchmark; requires GRAPHON_PLANAR_BENCH_CSV"]
fn measure_mirror_queue_gpu() {
    use std::{io::Write, sync::mpsc};
    use wgpu::*;
    let path = std::env::var_os("GRAPHON_PLANAR_BENCH_CSV")
        .expect("set a fresh output CSV for this matched arm");
    let mut csv = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let inst = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    println!("adapter={:?}", adapter.get_info());
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let size = (768, 512);
    let fmt = TextureFormat::Rgba8UnormSrgb;
    crate::gpu_timer::set_gpu_timing(true);
    let mut r = crate::Renderer::new(&d, fmt, size, 1.);
    let target = d
        .create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: fmt,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let mut s = fixture();
    // Two tilted mirrors, four labeled witnesses. Add one immutable stock-draw
    // batch outside *both* mirror frusta. Identical membership in every arm.
    let mut stock = s.instances[2].clone();
    stock.material = Default::default();
    for i in 0..8192u32 {
        let mut obj = stock.clone();
        obj.object_id = u64::from(i) + 100;
        obj.model = Mat4::from_translation(Vec3::new(
            2000. + (i % 32) as f32,
            200. + ((i / 32) % 16) as f32,
            -10. - (i / 512) as f32,
        ));
        obj.prev_model = obj.model;
        s.instances.push(obj);
    }
    let set = d.create_query_set(&QuerySetDescriptor {
        label: Some("full GPU queue interval"),
        ty: QueryType::Timestamp,
        count: 2,
    });
    let buf = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size: 16,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve = buf(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let stage = buf(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
    let period = q.get_timestamp_period() as f64;
    let marker = |start: bool| {
        let mut e = d.create_command_encoder(&Default::default());
        {
            let _p = e.begin_compute_pass(&ComputePassDescriptor {
                label: Some("queue boundary"),
                timestamp_writes: Some(ComputePassTimestampWrites {
                    query_set: &set,
                    beginning_of_pass_write_index: (!start).then_some(1),
                    end_of_pass_write_index: start.then_some(0),
                }),
            });
        }
        if !start {
            e.resolve_query_set(&set, 0..2, &resolve, 0);
            e.copy_buffer_to_buffer(&resolve, 0, &stage, 0, Some(16));
        }
        e.finish()
    };
    writeln!(csv,"sample,queue_gpu_ms,encode_cpu_ms,planar_color_gpu_ms,planar_cull_gpu_ms,captures,resident_bytes").unwrap();
    let mut timings = Vec::new();
    let mut total_captures = 0;
    let mut total_cull = 0.;
    for i in 0..(24 + 160) {
        s.time_s = i as f32 / 60.;
        let t = std::time::Instant::now();
        let cmds = r.render_batched(&d, &q, &s, &target, size, false);
        let cpu = t.elapsed().as_secs_f64() * 1000.;
        let cmds = std::iter::once(marker(true))
            .chain(cmds)
            .chain(std::iter::once(marker(false)));
        q.submit(cmds);
        r.service_gpu_timer(&d);
        let (tx, rx) = mpsc::channel();
        stage
            .slice(..)
            .map_async(MapMode::Read, move |res| tx.send(res).unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = stage.slice(..).get_mapped_range().unwrap();
        let a = u64::from_le_bytes(data[0..8].try_into().unwrap());
        let b = u64::from_le_bytes(data[8..16].try_into().unwrap());
        drop(data);
        stage.unmap();
        assert!(b > a);
        let ms = (b - a) as f64 * period * 1e-6;
        r.service_gpu_timer(&d);
        let report = r.take_frame_report().unwrap();
        if i >= 24 {
            let sample = report
                .resolved_profiler_gpu
                .as_ref()
                .expect("resolved GPU pass readback");
            assert_eq!(
                report.frame_index, sample.frame_index,
                "late pass timestamps misassigned"
            );
            let sum = |prefix: &str| {
                sample
                    .passes
                    .iter()
                    .filter(|(k, _)| k.label.starts_with(prefix))
                    .filter_map(|(_, v)| *v)
                    .map(f64::from)
                    .sum::<f64>()
            };
            let color = sum("planar reflection");
            let cull = sum("planar cull ");
            let n = r.resources.planar_frame_sizes.iter().flatten().count();
            assert!(
                n == 0 || color > 0.,
                "timestamp missing for encoded capture"
            );
            writeln!(
                csv,
                "{},{ms:.6},{cpu:.6},{color:.6},{cull:.6},{n},{}",
                i - 24,
                r.resources.planar_memory_stats().total_bytes()
            )
            .unwrap();
            timings.push(ms);
            total_captures += n;
            total_cull += cull;
        }
    }
    csv.flush().unwrap();
    timings.sort_by(f64::total_cmp);
    let pct = |p: f64| timings[(p * timings.len() as f64).ceil() as usize - 1];
    println!("160 steady frames, 8196 instances: GPU queue p50={:.5} p95={:.5} p99={:.5} ms; captures={}, total cull GPU ms={:.3}",pct(0.5),pct(0.95),pct(0.99),total_captures,total_cull);
    let reuse = graphon_runtime_config::Key::PlanarDirtyReuse.enabled();
    let culling = graphon_runtime_config::Key::PlanarGpuCull.enabled();
    assert_eq!(total_captures, if reuse { 0 } else { 320 });
    assert_eq!(total_cull > 0., culling && !reuse);
    crate::gpu_timer::set_gpu_timing(false);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_p2_mirror_indirect_counts_gpu() {
    use std::sync::mpsc;
    use wgpu::*;
    let mut h = Harness::new();
    let mut s = fixture();
    let mut stock = s.instances[2].clone();
    stock.material = Default::default();
    for i in 0..220u64 {
        let mut obj = stock.clone();
        obj.object_id = i + 100;
        let position = if i < 7 {
            witness_world(-1.)
        } else if i < 81 {
            witness_world(1.)
        } else {
            Vec3::new(2000., 200., -10.)
        };
        obj.model =
            Mat4::from_scale_rotation_translation(Vec3::splat(0.01), Quat::IDENTITY, position);
        obj.prev_model = obj.model;
        s.instances.push(obj);
    }
    assert_eq!(tick(&mut h, &s), [1, 2]);
    assert_witness(&h, [0, 1]);
    let gpu =
        h.r.resources
            .planar_cull
            .as_ref()
            .expect("GPU visibility enabled");
    for (slot, expected) in [(1usize, 7u32), (2, 74)] {
        let culled = gpu.slots[slot].as_ref().unwrap();
        let job = culled
            .jobs
            .iter()
            .position(|row| row[1] == 220)
            .expect("fixed 220-member stock draw");
        let dst = h.d.create_buffer(&BufferDescriptor {
            label: None,
            size: 20,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut e = h.d.create_command_encoder(&Default::default());
        e.copy_buffer_to_buffer(&culled.indirect, 20 * job as u64, &dst, 0, Some(20));
        h.q.submit([e.finish()]);
        let (tx, rx) = mpsc::channel();
        dst.slice(..)
            .map_async(MapMode::Read, move |res| tx.send(res).unwrap());
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let row = dst.slice(..).get_mapped_range().unwrap();
        let words: Vec<_> = row
            .chunks_exact(4)
            .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
            .collect();
        drop(row);
        dst.unmap();
        println!(
            "mirror slot {slot}: 220 input -> {} visible, indexed args {words:?}",
            words[1]
        );
        assert_eq!(
            words[1], expected,
            "off-main-camera members must be independently classified in each reflected VP"
        );
        assert_eq!(words[0], culled.jobs[job][4]);
        assert_eq!(words[4], 0);
    }
}
