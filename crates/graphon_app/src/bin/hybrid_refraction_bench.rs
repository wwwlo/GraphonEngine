//! Fixed-camera acceptance for the production renderer (no swapchain, UI or Present).
//! Run from an isolated project copy containing assets/. It never saves project preferences.
//! Usage: hybrid_refraction_bench MODE SETTINGS_COPY OUT [BOOKMARK=3] [W=2560] [H=1440]
//!        [WARMUP=24] [FRAMES=60] [BUDGET_MIB=256] [WDDM_HOLD_MS=0] [COMPACT_IDS=1].
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::EditorSettings,
    scene::SceneData,
    world::World,
};
use graphon_render::{snapshot::TransparencyMode, DebugView, Renderer};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};
use wgpu::*;

const SCENE: &str = "assets/scenes/test_terrain.ges";

fn mapped(device: &Device, buffer: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    data
}

fn marker(device: &Device, set: &QuerySet, slot: u32, input: bool) -> CommandBuffer {
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let _pass = enc.begin_compute_pass(&ComputePassDescriptor {
            label: Some("benchmark outside full frame"),
            timestamp_writes: Some(ComputePassTimestampWrites {
                query_set: set,
                beginning_of_pass_write_index: (!input).then_some(slot),
                end_of_pass_write_index: input.then_some(slot),
            }),
        });
    }
    enc.finish()
}

fn bgra_png(d: &Device, q: &Queue, target: &Texture, size: (u32, u32), path: &Path) {
    let (w, h) = size;
    let pitch = (w * 4).div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let read = d.create_buffer(&BufferDescriptor {
        label: Some("benchmark PNG readback"),
        size: u64::from(pitch) * u64::from(h),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        target.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &read,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        target.size(),
    );
    q.submit([enc.finish()]);
    let rows = mapped(d, &read);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for row in rows.chunks_exact(pitch as usize) {
        for p in row[..(w * 4) as usize].chunks_exact(4) {
            rgba.extend([p[2], p[1], p[0], p[3]]);
        }
    }
    image::save_buffer(path, &rgba, w, h, image::ColorType::Rgba8).unwrap();
}

fn gpu() -> (Device, Queue, AdapterInfo) {
    // Match the desktop window's validation policy, including user diagnostics.
    let mut desc = InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = Backends::VULKAN;
    desc.flags.set(
        InstanceFlags::VALIDATION_INDIRECT_CALL,
        graphon_runtime_config::Key::ValidateIndirect.enabled(),
    );
    println!("instance_flags={:?}", desc.flags);
    let instance = Instance::new(desc);
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(
        a.get_info().device_type,
        DeviceType::Cpu,
        "hardware adapter required"
    );
    let f = a.features();
    assert!(f.contains(Features::TIMESTAMP_QUERY));
    let mut required = Features::TIMESTAMP_QUERY
        | graphon_gfx::hybrid_refraction_features(&a)
        | (f & (Features::TIMESTAMP_QUERY_INSIDE_PASSES
            | Features::SHADER_F16
            | Features::SUBGROUP
            | Features::RG11B10UFLOAT_RENDERABLE
            | Features::TEXTURE_COMPRESSION_BC
            | Features::TEXTURE_FORMAT_16BIT_NORM));
    let native = Features::TEXTURE_BINDING_ARRAY
        | Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
    if f.contains(native)
        && a.limits().max_binding_array_elements_per_shader_stage >= 8
        && a.limits().max_sampled_textures_per_shader_stage >= 48
    {
        required |= native;
    }
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        label: Some("production terrain hybrid acceptance"),
        required_features: required,
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    (d, q, a.get_info())
}

fn world(settings: &EditorSettings, bookmark: usize) -> World {
    let registry = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let ges = SceneData::load(SCENE, &registry).expect("scratch terrain scene with external instances");
    let mut w = World::from_scene_in(&ges, &registry);
    w.apply_render_prefs(&settings.render);
    let camera = settings
        .scene_bookmarks
        .get(SCENE)
        .and_then(|b| b.get(bookmark - 1))
        .copied()
        .flatten()
        .expect("requested camera bookmark missing");
    w.set_demo_time(1.15);
    w.update(1. / 60.);
    w.view_camera = None;
    w.apply_editor_camera_prefs(&camera);
    w
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let a: Vec<_> = std::env::args().skip(1).collect();
    assert!(
        a.len() >= 3,
        "MODE SETTINGS_COPY OUT [BOOKMARK] [WIDTH] [HEIGHT] [WARMUP] [FRAMES] [BUDGET_MIB] [WDDM_HOLD_MS] [COMPACT_IDS]"
    );
    let mode = match a[0].as_str() {
        "hybrid" => TransparencyMode::Hybrid,
        "auto" => TransparencyMode::Auto,
        "sorted" => TransparencyMode::Sorted,
        "weighted_oit" => TransparencyMode::WeightedOit,
        _ => panic!("unknown transparency mode"),
    };
    let number = |i: usize, default: u32| a.get(i).map_or(default, |x| x.parse::<u32>().unwrap());
    let bookmark = number(3, 3) as usize;
    let size = (number(4, 2560), number(5, 1440));
    let warmup = number(6, 24);
    let measured = number(7, 60);
    let budget = u64::from(number(8, 256)) << 20;
    let hold = number(9, 0);
    assert!(
        (1..=9).contains(&bookmark)
            && size.0 > 0
            && size.1 > 0
            && size.0 <= 8192
            && size.1 <= 8192
            && warmup <= 1024
            && (1..=2048).contains(&measured)
            && hold <= 20_000
    );
    let out = PathBuf::from(&a[2]);
    fs::create_dir_all(&out).unwrap();
    assert!(
        !out.join("frames.csv").exists(),
        "refusing to overwrite an existing capture"
    );
    let settings =
        EditorSettings::load_from(Path::new(&a[1])).expect("copied editor_settings.yaml");
    graphon_runtime_config::install_editor(&settings.runtime);
    let mut world = world(&settings, bookmark);
    assert!(world.glass_enabled, "saved editor disables glass");
    world.transparency_mode = mode;
    let (fov, near, far) = world.view_params();
    let aspect = size.0 as f32 / size.1 as f32;
    println!(
        "scene={SCENE} bookmark={bookmark} eye={:?} aspect={aspect} fov={fov} near={near} far={far} size={size:?} fixed_time=1.15 mode={mode:?}",
        world.camera_position()
    );
    let (device, queue, info) = gpu();
    println!(
        "adapter={} backend={:?} driver={} {} limits storage={} features={:?}",
        info.name,
        info.backend,
        info.driver,
        info.driver_info,
        device.limits().max_storage_buffer_binding_size,
        device.features()
    );
    graphon_render::gpu_timer::set_gpu_timing(true);
    let format = TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, size, 1.);
    renderer.set_hybrid_refraction_budget(budget);
    renderer.set_hybrid_refraction_compact_ids(number(10, 1) != 0);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("benchmark output"),
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let set = device.create_query_set(&QuerySetDescriptor {
        label: Some("source-aligned whole render graph"),
        ty: QueryType::Timestamp,
        count: measured * 2,
    });
    let mut passes = String::from("source_frame,stage,pass,occurrence,ms\n");
    let mut first: Option<u64> = None;
    let mut status = String::new();
    let mut cpu_times = Vec::with_capacity(measured as usize);
    let mut cpu_parts = String::from("source_frame,measured,metric,value\n");
    let mut cpu_stages = String::from("source_frame,measured,stage,first_label,ms\n");
    for i in 0..=warmup + measured {
        // Only at phase boundaries, outside measured CPU/GPU intervals. Lets external
        // process-memory/other-engine counters tag the true measurement window.
        if i == 0 {
            fs::write(out.join("vram-phase.txt"), "warmup").unwrap();
        }
        if i == warmup {
            fs::write(out.join("vram-phase.txt"), "timed").unwrap();
        }
        if i == warmup + measured {
            fs::write(out.join("vram-phase.txt"), "drain").unwrap();
        }
        let mut s = world.extract(aspect, fov, near, far);
        s.debug_view = DebugView::Final;
        s.render_scale = 1.;
        let encode_begin = std::time::Instant::now();
        let cmds = renderer.render_batched(&device, &queue, &s, &view, size, false);
        let encode_ms = encode_begin.elapsed().as_secs_f64() * 1e3;
        let actual_commands = cmds.len();
        let sample = i >= warmup && i < warmup + measured;
        let cmds = if sample {
            let at = (i - warmup) * 2;
            std::iter::once(marker(&device, &set, at, true))
                .chain(cmds)
                .chain(std::iter::once(marker(&device, &set, at + 1, false)))
                .collect()
        } else {
            cmds
        };
        let submit_begin = std::time::Instant::now();
        queue.submit(cmds);
        if sample {
            cpu_times.push((encode_ms, submit_begin.elapsed().as_secs_f64() * 1e3));
        }
        renderer.service_gpu_timer(&device);
        device.poll(PollType::wait_indefinitely()).unwrap();
        renderer.service_gpu_timer(&device);
        if let Some(report) = renderer.take_frame_report() {
            let frame = report.frame_index;
            let en = report.encode_parts;
            let pr = &report.prep_parts;
            let phase = u32::from(sample);
            for (name, value) in [
                ("wall_render_batched", encode_ms as f32),
                ("actual_cb", actual_commands as f32),
                ("setup", en.setup_ms),
                ("csm", en.csm_ms),
                ("prepare_uniforms", en.prepare_uniforms_ms),
                ("upload_finish", en.upload_finish_ms),
                ("stages_wall", en.stages_wall_ms),
                ("range_setup", en.range_setup_ms),
                ("encoder_create", en.encoder_create_ms),
                ("stage_loop", en.stage_loop_ms),
                ("timer_finish", en.timer_finish_ms),
                ("encoder_finish", en.encoder_finish_ms),
                ("encoder_finish_max", en.encoder_finish_max_ms),
                ("encoder_timer_tail_finish", en.encoder_timer_tail_finish_ms),
                ("encoder_spawn", en.encoder_spawn_ms),
                ("encoder_join", en.encoder_join_ms),
                ("ranges", en.encode_ranges as f32),
                ("parallel", u32::from(en.encode_parallel) as f32),
                ("scene_cbs", en.scene_encoder_count as f32),
                ("report_merge", en.report_merge_ms),
                ("gpu_assign", en.gpu_assign_ms),
                ("tail", en.tail_ms),
                ("graph_bucket", pr.graph_bucket_ms),
                ("cull_data", pr.cull_data_ms),
                ("scene_assets", pr.scene_assets_ms),
                ("scene_dynamic", pr.scene_dynamic_ms),
                ("instance_pack", pr.instance_pack_ms),
                ("custom_params", pr.custom_params_ms),
            ] {
                writeln!(cpu_parts, "{frame},{phase},{name},{value:.6}").unwrap();
            }
            for (index, ms) in en
                .encoder_range_finish_ms
                .iter()
                .enumerate()
                .take(en.encode_ranges)
            {
                writeln!(
                    cpu_parts,
                    "{frame},{phase},encoder_range_{index}_finish,{ms:.6}"
                )
                .unwrap();
            }
            for (index, st) in report.stages.iter().enumerate().filter(|(_, s)| s.ran) {
                let label = st.sub_passes.first().map_or("", String::as_str);
                writeln!(
                    cpu_stages,
                    "{frame},{phase},{index},\"{}\",{:.6}",
                    label.replace('"', "\"\""),
                    st.cpu_ms
                )
                .unwrap();
            }
            if i == warmup + measured - 1 {
                println!(
                    "CPU_ATTR frame={frame} render={encode_ms:.3} prep={:.3} stagewall={:.3} stageloop={:.3} finish={:.3} maxfinish={:.3} ranges={} parallel={} actual_cb={actual_commands} cull={:.3}",
                    en.prepare_uniforms_ms,
                    en.stages_wall_ms,
                    en.stage_loop_ms,
                    en.encoder_finish_ms,
                    en.encoder_finish_max_ms,
                    en.encode_ranges,
                    en.encode_parallel,
                    pr.cull_data_ms
                );
            }
            if sample {
                first.get_or_insert(report.frame_index);
            }
            if let Some(g) = report.resolved_profiler_gpu {
                if first
                    .is_some_and(|f| g.frame_index >= f && g.frame_index < f + u64::from(measured))
                {
                    for (key, t) in g.passes.iter() {
                        if let Some(ms) = t {
                            writeln!(
                                passes,
                                "{},{},\"{}\",{},{:.6}",
                                g.frame_index,
                                key.stage,
                                key.label.replace('"', "\"\""),
                                key.occurrence,
                                ms
                            )
                            .unwrap();
                        }
                    }
                }
            }
        }
        if i == warmup + measured - 1 {
            status = renderer.transparency_status(mode);
            println!("MEASURED {status}");
        }
    }
    let bytes = u64::from(measured) * 2 * 8;
    let make_buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: bytes,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolved = make_buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let read = make_buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let mut enc = device.create_command_encoder(&Default::default());
    enc.resolve_query_set(&set, 0..measured * 2, &resolved, 0);
    enc.copy_buffer_to_buffer(&resolved, 0, &read, 0, bytes);
    queue.submit([enc.finish()]);
    let ticks = mapped(&device, &read);
    let mut timings = Vec::new();
    let mut frames =
        String::from("source_frame,full_graph_ms,render_batched_cpu_ms,queue_submit_cpu_ms\n");
    let ns = f64::from(queue.get_timestamp_period());
    for (i, pair) in ticks.chunks_exact(16).enumerate() {
        let start = u64::from_le_bytes(pair[..8].try_into().unwrap());
        let end = u64::from_le_bytes(pair[8..].try_into().unwrap());
        assert!(end > start, "invalid timestamp at {i}");
        let ms = (end - start) as f64 * ns * 1e-6;
        timings.push(ms);
        let (cpu_encode, cpu_submit) = cpu_times[i];
        writeln!(
            frames,
            "{},{ms:.6},{cpu_encode:.6},{cpu_submit:.6}",
            first.unwrap() + i as u64
        )
        .unwrap();
    }
    timings.sort_by(f64::total_cmp);
    let p = |pct: usize| timings[(timings.len() * pct).div_ceil(100).saturating_sub(1)];
    let summary = format!(
        "scene={SCENE}\nbookmark={bookmark}\neye={:?}\nsize={}x{}\nmode={}\nbackend={:?}\nadapter={}\ndriver={}\nGI={:?}\nTAA={}\nrender_scale=1.0\nfull_graph_samples={measured}\nwarmup={warmup}\np50_ms={:.6}\np95_ms={:.6}\np99_ms={:.6}\n{}\n",
        world.camera_position(),
        size.0,
        size.1,
        a[0],
        info.backend,
        info.name,
        info.driver_info,
        world.gi_mode,
        world.taa_enabled,
        p(50),
        p(95),
        p(99),
        status
    );
    fs::write(out.join("frames.csv"), frames).unwrap();
    fs::write(out.join("passes.csv"), passes).unwrap();
    fs::write(out.join("cpu-parts.csv"), cpu_parts).unwrap();
    fs::write(out.join("cpu-stages.csv"), cpu_stages).unwrap();
    fs::write(out.join("summary.txt"), &summary).unwrap();
    // Optional external WDDM sample while only the measured runtime is resident.
    fs::write(out.join("vram-phase.txt"), "steady").unwrap();
    if hold > 0 {
        std::thread::sleep(std::time::Duration::from_millis(u64::from(hold)));
    }
    fs::write(out.join("vram-phase.txt"), "capture").unwrap();
    bgra_png(&device, &queue, &target, size, &out.join("final.png"));
    let mut s = world.extract(aspect, fov, near, far);
    s.debug_view = DebugView::TransparencyPath;
    s.render_scale = 1.;
    let cmd = renderer.render_batched(&device, &queue, &s, &view, size, false);
    queue.submit(cmd);
    bgra_png(
        &device,
        &queue,
        &target,
        size,
        &out.join("effective-path.png"),
    );
    println!("{summary}COMPLETE");
}
