//! GPU A/B of SSRTGI RGB and YCoCg on the authored Cornell scene.
//! Runs headless; no editor or Present. No asset/settings writes.
//! Usage: ssrtgi_ycocg_bench MODE SETTINGS_COPY OUT DIVISOR RAYS W H WARM SAMPLES [motion]
//! The motion run is for quality only: readbacks intentionally perturb timing.
//! GRAPHON_GI_BENCH_SCENE=assets/scenes/test_terrain.ges selects terrain camera 1.
//! GRAPHON_GI_BENCH_PAN_STEP controls the motion run's world-space X delta.
//! GRAPHON_GI_BENCH_CAPTURE=0,16,48 adds raw GPU captures (quality runs only).
#[path = "ssrtgi_ycocg_bench/ambient.rs"]
mod ambient;
#[path = "ssrtgi_ycocg_bench/clipmap.rs"]
mod clipmap;
#[path = "ssrtgi_ycocg_bench/hybrid.rs"]
mod hybrid;
#[path = "ssrtgi_ycocg_bench/p1.rs"]
mod p1;
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::EditorSettings,
    scene::SceneData,
    world::{GiMode, World},
};
use graphon_render::{DebugView, Renderer};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};
use wgpu::BufferUsages as B;
use wgpu::*;
const DEFAULT_SCENE: &str = "assets/scenes/directional_gi_cornell.ges";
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

// Explicit QA capture only; never use alongside timing measurements.
fn read_prefix(d: &Device, q: &Queue, src: &Buffer, size: u64) -> Vec<u8> {
    let dst = d.create_buffer(&BufferDescriptor {
        label: Some("GI telemetry staging"),
        size,
        usage: B::MAP_READ | B::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(src, 0, &dst, 0, size);
    q.submit([enc.finish()]);
    mapped(d, &dst)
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
    graphon_render::passes::gbuffer::init_light_buffer_format(
        graphon_gfx::pick_light_buffer_format(&a),
    );
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        label: Some("SSRTGI Cornell A/B"),
        required_features: required,
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    (d, q, a.get_info())
}

fn dump_texture(d: &wgpu::Device, q: &wgpu::Queue, t: &wgpu::Texture, p: &Path) {
    let (w, h) = (t.width(), t.height());
    let stride = w * t.format().block_copy_size(None).unwrap();
    let pitch = stride.div_ceil(256) * 256;
    let dst = d.create_buffer(&BufferDescriptor {
        label: Some("raw GI readback"),
        size: u64::from(pitch) * u64::from(h),
        usage: B::MAP_READ | B::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            aspect: if t.format() == wgpu::TextureFormat::Depth32Float {
                wgpu::TextureAspect::DepthOnly
            } else {
                wgpu::TextureAspect::All
            },
            ..t.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &dst,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    q.submit([enc.finish()]);
    let bytes: Vec<_> = mapped(d, &dst)
        .chunks_exact(pitch as usize)
        .flat_map(|row| row[..stride as usize].iter().copied())
        .collect();
    fs::write(p.with_extension("bin"), bytes).unwrap();
    fs::write(
        p.with_extension("meta"),
        format!("{w} {h} {:?}\n", t.format()),
    )
    .unwrap();
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let a: Vec<_> = std::env::args().skip(1).collect();
    assert!(
        (9..=10).contains(&a.len()),
        "MODE SETTINGS_COPY OUT DIVISOR RAYS W H WARM SAMPLES [motion]"
    );
    let mode = GiMode::parse(&a[0]).expect("GI mode");
    assert_ne!(mode, GiMode::Off);
    let num = |i: usize| a[i].parse::<u32>().unwrap();
    let (divisor, rays, size, warm, samples) = (num(3), num(4), (num(5), num(6)), num(7), num(8));
    let motion = a.get(9).is_some_and(|x| x == "motion");
    let scene_path =
        std::env::var("GRAPHON_GI_BENCH_SCENE").unwrap_or_else(|_| DEFAULT_SCENE.into());
    assert!(matches!(
        scene_path.as_str(),
        DEFAULT_SCENE | "assets/scenes/test_terrain.ges"
    ));
    let pan_step = std::env::var("GRAPHON_GI_BENCH_PAN_STEP")
        .ok()
        .map_or(0.025, |s| s.parse::<f32>().unwrap());
    assert!(pan_step.is_finite() && pan_step.abs() <= 1.);
    let capture_probes = std::env::var("GRAPHON_GI_BENCH_CUBE_READBACK").as_deref() == Ok("1");
    let capture_frames: Vec<u32> = std::env::var("GRAPHON_GI_BENCH_CAPTURE")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect();

    assert!(
        matches!(divisor, 1 | 2 | 4 | 8)
            && matches!(rays, 1 | 2 | 4 | 8)
            && size.0 > 0
            && size.1 > 0
            && warm > 0
            && (4..=1024).contains(&samples)
    );
    let out = PathBuf::from(&a[2]);
    assert!(!out.exists(), "new output directory required");
    fs::create_dir_all(&out).unwrap();
    let prefs = EditorSettings::load_from(Path::new(&a[1])).unwrap();
    graphon_runtime_config::install_editor(&prefs.runtime);
    let reg = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let scene = SceneData::load(&scene_path, &reg).unwrap();
    let mut world = World::from_scene_in(&scene, &reg);
    world.apply_render_prefs(&prefs.render);
    world.gi_mode = mode;
    world.ssrtgi.resolution_divisor = divisor;
    world.ssrtgi.rays_per_texel = rays;
    // Only the tested GI history should filter motion. Keep the saved rest of the profile.
    world.taa_enabled = false;
    world.gi_accum_enabled = true;
    world.render_scale = 1.;
    world.set_demo_time(1.15);
    world.update(1. / 60.);
    world.view_camera = None;
    let camera = prefs
        .scene_bookmarks
        .get(&scene_path)
        .and_then(|b| b[0])
        .expect("saved camera 1");
    world.apply_editor_camera_prefs(&camera);
    p1::sky_camera(&mut world);
    let mut p1_case = p1::Capture::new(&world);
    let (mut eye, yaw, pitch) = world.free_cam_debug();
    let dir = glam::vec3(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    );
    if let Ok(value) = std::env::var("GRAPHON_AMBIENT_BENCH_ADVANCE") {
        let advance: f32 = value.parse().expect("camera displacement in metres");
        assert!(advance.is_finite() && advance.abs() <= 16.);
        eye += advance * dir;
        world.set_free_camera(eye, eye + dir);
    }
    let (fov, near, far) = world.view_params();
    let aspect = size.0 as f32 / size.1 as f32;
    let (d, q, info) = gpu();
    let fmt = TextureFormat::Bgra8UnormSrgb;
    graphon_render::gpu_timer::set_gpu_timing(true);
    let mut renderer = Renderer::new(&d, fmt, size, 1.);
    let mut clip_case = clipmap::Case::new(&d, &mut renderer, &prefs.runtime, samples);
    let mut hybrid_case = hybrid::HybridCase::new(&mut renderer, &prefs.runtime);
    let mut ambient_case = ambient::Capture::new();
    let compact = hybrid::flag("GRAPHON_HYBRID_BENCH_COMPACT");
    let target = d.create_texture(&TextureDescriptor {
        label: Some("SSRTGI A/B output"),
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: fmt,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    // The same number of world-space updates in every A/B arm keeps the GI
    // random sequence phase identical; only these unmeasured frames are small.
    // No special page budget, edit, camera motion or async scheduler shortcut.
    if hybrid_case.prefill() != 0 {
        let small = (128, 72);
        assert!(
            aspect == 16. / 9.,
            "clipmap prefill preserves the camera aspect"
        );
        let tiny = d.create_texture(&TextureDescriptor {
            label: Some("SSRTGI prefill output"),
            size: Extent3d {
                width: small.0,
                height: small.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: fmt,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let preview = tiny.create_view(&Default::default());
        let mut s = world.extract(aspect, fov, near, far);
        let cube_requested = s.ssrtgi.ambient_cube;
        let prewarm_regular = hybrid::flag("GRAPHON_AMBIENT_BENCH_PREWARM_REGULAR");
        for f in 0..hybrid_case.prefill() {
            // Dedicated hot-lifecycle fixture only. Compile the regular and cube
            // programs on the same device before toggling them in measured frames.
            s.ssrtgi.ambient_cube =
                cube_requested && (!prewarm_regular || f >= hybrid_case.prefill() / 2);
            q.submit(renderer.render_batched(&d, &q, &s, &preview, small, false));
            d.poll(PollType::wait_indefinitely()).unwrap();
            renderer.service_gpu_timer(&d);
            let _ = renderer.take_frame_report();
            hybrid_case.status(&renderer, "prefill", f);
            ambient_case.status(&renderer, "prefill", f);
        }
    }
    // Cold Terrain SDF is built asynchronously and published atomically. Do
    // not contaminate the warm/timed interval with pending legacy frames.
    let wait_terrain = std::env::var("GRAPHON_TERRAIN_BENCH_WAIT").as_deref() == Ok("1");
    let mut terrain_pre_frames = 0u32;
    let terrain_pre_start = std::time::Instant::now();
    if wait_terrain {
        loop {
            let s = world.extract(aspect, fov, near, far);
            let cmds = renderer.render_batched(&d, &q, &s, &view, size, false);
            q.submit(cmds);
            d.poll(PollType::wait_indefinitely()).unwrap();
            renderer.service_gpu_timer(&d);
            let _ = renderer.take_frame_report();
            terrain_pre_frames += 1;
            let status = renderer.terrain_sdf_status();
            if status.ready {
                println!("terrain_ready_after_frames={terrain_pre_frames} wall_ms={:.3} status={status:?}", terrain_pre_start.elapsed().as_secs_f64()*1000.0);
                break;
            }
            assert!(
                status.pending && terrain_pre_start.elapsed().as_secs() < 180,
                "Terrain SDF not published: {status:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    if clip_case.waiting() {
        let start = std::time::Instant::now();
        for pre in 0u32.. {
            let s = world.extract(aspect, fov, near, far);
            q.submit(renderer.render_batched(&d, &q, &s, &view, size, false));
            d.poll(PollType::wait_indefinitely()).unwrap();
            renderer.service_gpu_timer(&d);
            let _ = renderer.take_frame_report();
            clip_case.status(&renderer, "pre", pre);
            if clip_case.waited(&renderer) {
                println!(
                    "clipmap_pre_frames={} wall_ms={:.3} status={:?}",
                    pre + 1,
                    start.elapsed().as_secs_f64() * 1000.,
                    renderer.sdf_clipmap_status()
                );
                break;
            }
            assert!(
                start.elapsed().as_secs() < 240,
                "clipmap warmup timeout: {:?}",
                renderer.sdf_clipmap_status()
            );
        }
    }
    let set = d.create_query_set(&QuerySetDescriptor {
        label: Some("whole graph"),
        ty: QueryType::Timestamp,
        count: samples * 2,
    });
    let mut passes = String::from("source_frame,stage,pass,occurrence,ms\n");
    let mut frames =
        String::from("source_frame,graph_gpu_ms,encode_cpu_ms,submit_cpu_ms,serial_ms\n");
    let mut cpu = Vec::new();
    let mut first = None;
    let mut meta = format!(
        "scene={scene_path}\nmode={mode:?}\nsize={size:?}\ndivisor={divisor}\nrays={rays}\nsettings={:?}\neye={eye:?} yaw={yaw} pitch={pitch}\ntaa=false\naccum=true\nfixed_time=1.15\nadapter={info:?}\nfeatures={:?}\nwarm={warm}\nsamples={samples}\nmotion={motion}\npan_step={pan_step}\ncapture_frames={capture_frames:?}\n",
        world.ssrtgi,
        d.features()
    );
    writeln!(
        meta,
        "terrain_pre_frames={terrain_pre_frames} terrain_pre_wall_ms={:.3}",
        terrain_pre_start.elapsed().as_secs_f64() * 1000.0
    )
    .unwrap();
    meta.push_str(&clip_case.manifest());
    for i in 0..=warm + samples {
        if i == 0 {
            fs::write(out.join("vram-phase.txt"), "warmup").unwrap();
        }
        if i == warm {
            fs::write(out.join("vram-phase.txt"), "timed").unwrap();
        }
        if i == warm + samples {
            fs::write(out.join("vram-phase.txt"), "drain").unwrap();
        }
        let sample = i >= warm && i < warm + samples;
        if motion && i >= warm {
            let shift = pan_step * (i - warm) as f32;
            let pos = eye + glam::Vec3::new(shift, 0., 0.);
            world.set_free_camera(pos, pos + dir);
        }
        if let Some(dx) = i.checked_sub(warm).and_then(|sample| clip_case.pan(sample)) {
            let pos = eye + glam::vec3(dx, 0., 0.);
            world.set_free_camera(pos, pos + dir);
        }
        if sample {
            p1_case.before(&mut world, i - warm);
        }
        let mut s = world.extract(aspect, fov, near, far);
        if sample {
            hybrid_case.before(i - warm);
            clip_case.sample(&mut renderer, &mut s, i - warm);
        }
        if sample {
            ambient_case.configure(&mut s, i - warm);
        }
        s.debug_view = DebugView::Final;
        let capture_frame =
            (motion && sample) || capture_frames.contains(&i) || i == warm + samples - 1;
        if capture_frame {
            writeln!(meta, "vp_{i}={:?}", s.camera.view_proj.to_cols_array()).unwrap();
            writeln!(meta, "inv_view_{i}={:?}", s.camera.inv_view.to_cols_array()).unwrap();
            writeln!(
                meta,
                "inv_vp_{i}={:?}",
                s.camera.inv_view_proj.to_cols_array()
            )
            .unwrap();
        }
        let start = std::time::Instant::now();
        let cmds = renderer.render_batched(&d, &q, &s, &view, size, false);
        let encode = start.elapsed().as_secs_f64() * 1000.;
        ambient_case.status(
            &renderer,
            if sample { "sample" } else { "warm_or_drain" },
            if sample { i - warm } else { i },
        );
        hybrid_case.status(
            &renderer,
            if sample { "sample" } else { "warm_or_drain" },
            if sample { i - warm } else { i },
        );
        if wait_terrain {
            assert!(
                renderer.terrain_sdf_status().ready,
                "Terrain SDF unpublished during warm/sample"
            );
        }
        clip_case.status(
            &renderer,
            if sample { "sample" } else { "warm_or_drain" },
            if sample { i - warm } else { i },
        );
        let cmds = if sample {
            let j = (i - warm) * 2;
            std::iter::once(marker(&d, &set, j, true))
                .chain(cmds)
                .chain(std::iter::once(marker(&d, &set, j + 1, false)))
                .collect()
        } else {
            cmds
        };
        let submit = std::time::Instant::now();
        q.submit(cmds);
        let submit_ms = submit.elapsed().as_secs_f64() * 1000.;
        renderer.service_gpu_timer(&d);
        d.poll(PollType::wait_indefinitely()).unwrap();
        renderer.service_gpu_timer(&d);
        if i < warm {
            hybrid_case.settle(&renderer, i + 1 == warm);
            p1_case.settle(&renderer, i + 1 == warm);
        }

        if sample {
            cpu.push((encode, submit_ms, start.elapsed().as_secs_f64() * 1000.));
        }
        if let Some(report) = renderer.take_frame_report() {
            if sample {
                first.get_or_insert(report.frame_index);
            }
            if let Some(g) = report.resolved_profiler_gpu {
                if first
                    .is_some_and(|f| g.frame_index >= f && g.frame_index < f + u64::from(samples))
                {
                    for (k, t) in g.passes.iter() {
                        if let Some(ms) = t {
                            writeln!(
                                passes,
                                "{},{},\"{}\",{},{:.6}",
                                g.frame_index,
                                k.stage,
                                k.label.replace('"', "\"\""),
                                k.occurrence,
                                ms
                            )
                            .unwrap();
                        }
                    }
                }
            }
        }
        if sample {
            clip_case.capture(&d, &q, &renderer, i - warm, &out);
            p1_case.record(&renderer, i);
            hybrid_case.capture(&d, &q, &renderer, &out, i - warm, capture_frame);
        }
        // Capture at actual source frame, never between measured A/B frames unless quality run.
        if capture_frame && !compact {
            let name = format!("{i:04}");
            p1_case.read(&d, &q, &renderer, &out, i);
            ambient_case.raw(&d, &q, &renderer, &name, &out);
            if capture_probes {
                if let Some((table, arena)) = renderer.ambient_cube_diagnostic_buffers() {
                    let header = read_prefix(&d, &q, arena, 16);
                    let count = |i: usize| {
                        f32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap()) as u64
                    };
                    let geometry = (1 + count(0) + 4 * count(1)) * 16;
                    assert!(geometry <= arena.size());
                    fs::write(
                        out.join(format!("{name}-ac-probes.bin")),
                        read_prefix(&d, &q, table, table.size()),
                    )
                    .unwrap();
                    fs::write(
                        out.join(format!("{name}-ac-geometry.bin")),
                        read_prefix(&d, &q, arena, geometry),
                    )
                    .unwrap();
                }
            }
            for label in ["gi irradiance", "gi applied", "depth"] {
                let (t, fmt, sz) = renderer
                    .readback_source(label)
                    .unwrap_or_else(|| panic!("missing {label}"));
                writeln!(meta, "{name} {label}: {fmt:?} {sz:?}").unwrap();
                dump_texture(
                    &d,
                    &q,
                    &t,
                    &out.join(format!("{name}-{}", label.replace(' ', "_"))),
                );
            }
            if i == warm + samples - 1 {
                bgra_png(&d, &q, &target, size, &out.join("final.png"));
            }
        }
    }
    let bytes = u64::from(samples) * 16;
    let resolve = d.create_buffer(&BufferDescriptor {
        label: None,
        size: bytes,
        usage: B::QUERY_RESOLVE | B::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: bytes,
        usage: B::COPY_DST | B::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.resolve_query_set(&set, 0..samples * 2, &resolve, 0);
    enc.copy_buffer_to_buffer(&resolve, 0, &read, 0, bytes);
    q.submit([enc.finish()]);
    let ticks = mapped(&d, &read);
    let ns = f64::from(q.get_timestamp_period());
    for (i, pair) in ticks.chunks_exact(16).enumerate() {
        let start = u64::from_le_bytes(pair[..8].try_into().unwrap());
        let end = u64::from_le_bytes(pair[8..].try_into().unwrap());
        assert!(end > start);
        let ms = (end - start) as f64 * ns * 1e-6;
        let (enc, sub, serial) = cpu[i];
        writeln!(
            frames,
            "{},{ms:.6},{enc:.6},{sub:.6},{serial:.6}",
            first.unwrap() + i as u64
        )
        .unwrap();
    }
    meta.push_str(&hybrid_case.save(&out));
    ambient_case.save(&out);
    p1_case.save(&out);
    clip_case.save(&d, &q, &out);
    writeln!(
        meta,
        "clipmap_final_status={:?}",
        renderer.sdf_clipmap_status()
    )
    .unwrap();
    fs::write(out.join("frames.csv"), frames).unwrap();
    writeln!(
        meta,
        "terrain_final_status={:?}",
        renderer.terrain_sdf_status()
    )
    .unwrap();
    fs::write(out.join("passes.csv"), passes).unwrap();
    fs::write(out.join("manifest.txt"), &meta).unwrap();
    fs::write(out.join("vram-phase.txt"), "done").unwrap();
    println!("{meta}COMPLETE");
}
