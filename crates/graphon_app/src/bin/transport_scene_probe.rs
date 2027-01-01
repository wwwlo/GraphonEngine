//! Opt-in hardware acceptance, not part of the editor. See scripts/transport_ab.ps1.
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::SceneCameraPrefs,
    scene::SceneData,
    world::World,
};
use graphon_render::Renderer;
use std::{
    fs,
    path::{Path, PathBuf},
};
use wgpu::{BufferUsages as B, TextureUsages as T};

fn flag(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}
fn number(name: &str, v: u32) -> u32 {
    std::env::var(name)
        .map(|s| s.parse().expect(name))
        .unwrap_or(v)
}
fn buffer(d: &wgpu::Device, size: u64, usage: B) -> wgpu::Buffer {
    d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("transport probe"),
        size,
        usage,
        mapped_at_creation: false,
    })
}
fn read(d: &wgpu::Device, b: &wgpu::Buffer) -> Vec<u8> {
    let s = b.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    s.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let v = s.get_mapped_range().unwrap().to_vec();
    b.unmap();
    v
}
fn dump_texture(d: &wgpu::Device, q: &wgpu::Queue, t: &wgpu::Texture, p: &Path) {
    let (w, h) = (t.width(), t.height());
    let stride = w * t.format().block_copy_size(None).unwrap();
    let pitch = stride.div_ceil(256) * 256;
    let dst = buffer(
        d,
        u64::from(pitch) * u64::from(h),
        B::MAP_READ | B::COPY_DST,
    );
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
    let bytes: Vec<_> = read(d, &dst)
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
fn capture(
    d: &wgpu::Device,
    q: &wgpu::Queue,
    r: &Renderer,
    output: &Path,
    i: u32,
    screen: &wgpu::Texture,
) {
    let ((w, h), tail_bytes) = r.transport_sample_layout();
    let dst = buffer(
        d,
        u64::from(w) * u64::from(h) * 16,
        B::MAP_READ | B::COPY_DST,
    );
    let mut enc = d.create_command_encoder(&Default::default());
    r.copy_transport_sample(&mut enc, &dst).unwrap();
    q.submit([enc.finish()]);
    let p = output.join(format!("{i:04}-raw"));
    fs::write(p.with_extension("bin"), read(d, &dst)).unwrap();
    fs::write(p.with_extension("meta"), format!("{w} {h} Rgba32Float\n")).unwrap();
    for label in ["pt display", "fogged", "light buffer", "gbuffer0"] {
        let (tex, _, _) = r
            .readback_source(label)
            .unwrap_or_else(|| panic!("no {label}"));
        dump_texture(
            d,
            q,
            &tex,
            &output.join(format!("{i:04}-{}", label.replace(' ', "_"))),
        );
    }
    for label in [
        "depth",
        "fog reactive mask",
        "volume segment",
        "volume witness",
    ] {
        if let Some((tex, _, _)) = r.readback_source(label) {
            dump_texture(
                d,
                q,
                &tex,
                &output.join(format!("{i:04}-{}", label.replace(' ', "_"))),
            );
        }
    }
    dump_texture(d, q, screen, &output.join(format!("{i:04}-screen")));
    println!("CAPTURE frame={i} size={w}x{h} tail_bytes={tail_bytes}");
}
#[path = "transport_scene_probe/audit.rs"]
mod audit;
#[path = "transport_scene_probe/ssrtgi.rs"]
mod ssrtgi;
#[path = "transport_scene_probe/volume.rs"]
mod volume;
fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(
        args.len() == 3,
        "transport_scene_probe cornell|terrain|terrain-ssrtgi-first|terrain-raster-first static|light|occluder|sky|cut OUTDIR"
    );
    let (fixture, change, out) = (args[0].as_str(), args[1].as_str(), PathBuf::from(&args[2]));
    assert!(matches!(
        change,
        "static"
            | "light"
            | "occluder"
            | "sky"
            | "cut"
            | "medium"
            | "thick"
            | "zero"
            | "dynamic"
            | "shadow"
            | "overlap"
            | "ws-wall"
            | "ws-sun"
            | "ws-pan"
    ));
    let raster_first = fixture == "terrain-raster-first";
    let terrain_first = raster_first || fixture == "terrain-ssrtgi-first";
    let terrain = match fixture {
        "terrain" | "terrain-ssrtgi-first" | "terrain-raster-first" => true,
        "cornell" | "cornell-tri" | "cornell-volume" => false,
        _ => panic!("invalid fixture"),
    };
    assert!(
        !terrain
            || change == "static"
            || (terrain_first && matches!(change, "cut" | "ws-wall" | "ws-sun" | "ws-pan")),
        "unsupported change for the selected terrain fixture"
    );
    let path = if terrain {
        "assets/scenes/test_terrain.ges"
    } else {
        "assets/scenes/directional_gi_cornell.ges"
    };
    let registry = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let s = SceneData::load(path, &registry).unwrap();
    let mut world = World::from_scene_in(&s, &registry);
    let ssrtgi_fixture =
        terrain_first.then(|| ssrtgi::Fixture::configure(&mut world, path, change, raster_first));
    if fixture == "terrain" {
        world.apply_editor_camera_prefs(&SceneCameraPrefs {
            free_cam: true,
            pos: [98.57809, 1.8020581, -61.08343],
            yaw: -1.4080228,
            pitch: 0.13101357,
            orbit_radius: 281.6,
            orbit_height: 153.6,
            orbit_target: [0.; 3],
            orbit_yaw: 0.,
            navigation: None,
        });
    }
    if !terrain {
        // The default orbit can face the outside of an opaque side wall.
        world.set_free_camera(glam::vec3(0., 2.05, 7.1), glam::vec3(0., 1.65, -0.5));
    }
    world.set_demo_time(1.15);
    world.update(1. / 60.);
    let (w, h) = (
        number(
            "TRANSPORT_W",
            if terrain_first {
                2560
            } else if terrain {
                1280
            } else {
                320
            },
        ),
        number(
            "TRANSPORT_H",
            if terrain_first {
                1440
            } else if terrain {
                720
            } else {
                180
            },
        ),
    );
    if terrain_first {
        assert_eq!((w, h), (2560, 1440), "acceptance requires native 1440p");
    }
    let warmup = number("TRANSPORT_WARM", 8);
    let samples = number("TRANSPORT_FRAMES", 16);
    let n = warmup.checked_add(samples).unwrap();
    assert!(warmup >= 3 && samples >= 4 && n <= 4096 && w > 0 && h > 0);
    let diagnostics = flag("GRAPHON_TRANSPORT_DIAGNOSTICS");
    let motion_captures: Vec<u32> = std::env::var("TRANSPORT_MOTION_FRAMES")
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();
    let audit = std::env::var("GRAPHON_PATH_AUDIT").ok();
    let ssrtgi_audit = std::env::var("GRAPHON_SSRTGI_AUDIT").ok();
    if let Some(page) = ssrtgi_audit.as_deref() {
        assert!(
            terrain_first
                && !raster_first
                && diagnostics
                && audit.is_none()
                && matches!(
                    page,
                    "paths"
                        | "closest"
                        | "shadow"
                        | "cascade"
                        | "cascade-coverage"
                        | "cascade-verify"
                )
        );
    }
    assert!(!terrain_first || audit.is_none());
    assert!(!terrain_first || change == "static" || diagnostics);
    let camera_path = flag("TRANSPORT_CAMERA_PATH");
    let reference = flag("TRANSPORT_PATH_REFERENCE");
    let fresh_pivot = flag("TRANSPORT_FRESH_PIVOT");
    assert!(
        !fresh_pivot
            || (diagnostics && !terrain && change != "static" && !reference && audit.is_none())
    );
    if reference {
        assert!(
            diagnostics
                && !terrain
                && change == "static"
                && audit.is_none()
                && !flag("GRAPHON_WEBRAY_PROFILE")
                && !flag("GRAPHON_GI_ADAPTIVE")
                && !flag("GRAPHON_TRANSPORT_REUSE"),
            "reference needs the independent unmodified static fixture"
        );
    }
    let mut reference_sum = Vec::<[f64; 3]>::new();
    let native = flag("GRAPHON_HARDWARE_RT");
    if let Some(page) = audit.as_deref() {
        assert!(diagnostics && matches!(page, "work" | "rays" | "proxy"));
        for opt in [
            "GRAPHON_RT_WAVEFRONT",
            "GRAPHON_WEBRAY_PROFILE",
            "GRAPHON_GI_ADAPTIVE",
            "GRAPHON_TRANSPORT_REUSE",
        ] {
            assert!(!flag(opt), "isolated fused-path diagnostics: unset {opt}");
        }
    }
    assert!(
        !native || fixture == "cornell-tri",
        "native validation requires the triangle fixture"
    );
    assert!(
        !camera_path || !terrain,
        "never override the authored terrain workload"
    );
    let reused = flag("GRAPHON_TRANSPORT_REUSE");
    assert!(!out.exists(), "output already exists: use a new directory");
    fs::create_dir_all(&out).unwrap();
    let mut init = wgpu::InstanceDescriptor::new_without_display_handle();
    init.backends = wgpu::Backends::VULKAN;
    let inst = wgpu::Instance::new(init);
    let a = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = a.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
    let mut features = wgpu::Features::TEXTURE_COMPRESSION_BC
        | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        | wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if terrain {
        // Match the desktop application's default, nonexperimental Vulkan tier
        // (graphon_gfx::Gfx device policy). Encoder timestamps are probe-only.
        features |= a.features()
            & (wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
                | wgpu::Features::RG11B10UFLOAT_RENDERABLE
                | wgpu::Features::PIPELINE_CACHE
                | wgpu::Features::SHADER_F16
                | wgpu::Features::SUBGROUP);
        let indexing = wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        if a.features().contains(indexing)
            && a.limits().max_binding_array_elements_per_shader_stage >= 8
            && a.limits().max_sampled_textures_per_shader_stage >= 48
        {
            features |= indexing;
        }
        graphon_render::passes::gbuffer::init_light_buffer_format(
            graphon_gfx::pick_light_buffer_format(&a),
        );
    }
    let experimental_features = if native {
        assert!(
            a.features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
            "adapter has no native ray-query support"
        );
        features |= wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        // Opt-in physical fixture, following the same policy as graphon_gfx.
        unsafe { wgpu::ExperimentalFeatures::enabled() }
    } else {
        Default::default()
    };
    let (device, queue) = pollster::block_on(a.request_device(&wgpu::DeviceDescriptor {
        experimental_features,
        required_limits: graphon_gfx::desktop_limits(&a),
        required_features: features,
        ..Default::default()
    }))
    .unwrap();
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut r = Renderer::new(&device, format, (w, h), 1.);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("transport output"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: T::RENDER_ATTACHMENT | T::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let ts = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: n * 2,
    });
    let stamp = |idx| {
        let mut enc = device.create_command_encoder(&Default::default());
        enc.write_timestamp(&ts, idx);
        enc.finish()
    };
    graphon_render::gpu_timer::set_gpu_timing(true);
    // Do not drain paired queries through the probe's raw API in editor-export
    // mode: the next FrameReport must receive the asynchronous result itself.
    let csv_mode = std::env::var("TRANSPORT_PROFILER_CSV").unwrap_or_default();
    assert!(matches!(csv_mode.as_str(), "" | "0" | "1" | "timing-gap"));
    let mut panel = matches!(csv_mode.as_str(), "1" | "timing-gap")
        .then(graphon_app::profiler_panel::PanelState::default);
    if let Some(panel) = &mut panel {
        panel.window = n as usize;
    }
    let mut passes = String::from("frame,stage,pass,ms\n");
    let mut host = String::from(
        "frame,serial_ms,extract_ms,encode_ms,submit_ms,cull_data_ms,graph_bucket_ms,proxy_rebuilt,graph_membership_checked,graph_membership_changed_groups,graph_membership_full,graph_cpu_visibility_checked,graph_source_upload_bytes,graph_source_upload_ranges,graph_source_compared_words,cull_eligibility_checked,cull_eligibility_upload_bytes\n",
    );
    let live_ssrtgi = ssrtgi_fixture
        .as_ref()
        .is_some_and(ssrtgi::Fixture::has_live_controls);
    assert!(
        !live_ssrtgi || diagnostics,
        "live SSRTGI fixture requires diagnostics"
    );
    let mut previous_gi = None;
    let mut previous_gbuffer = None;
    let mut gi_targets = String::from(
        "frame,gbuffer_width,gbuffer_height,gi_width,gi_height,gbuffer_changed,gi_changed,directional\n",
    );
    let mut manifest = format!(
        "scene={path}\nfixture={fixture}\nchange={change}\nviewport={w}x{h}\nwarmup={warmup}\nsamples={samples}\nmode={}\ndiagnostics={}\nvolume_mode={}\nadapter={info:?}\nstage_limit={}\n",
        reused as u8,
        diagnostics as u8,
        flag("GRAPHON_VOLUME_TRANSPORT_REUSE") as u8,
        device.limits().max_sampled_textures_per_shader_stage
    );
    manifest.push_str(&format!(
        "visibility_mode={}\n",
        flag("GRAPHON_RT_SEGMENT_MASKS") as u8
    ));
    manifest.push_str(&format!(
        "device_features={:?}\nhdr={:?}\n",
        device.features(),
        graphon_render::passes::gbuffer::light_buffer_format()
    ));
    manifest.push_str(&format!("path_audit={audit:?}\ncamera_path={camera_path}\nnative_requested={native}\nwebray_profile={}\nadaptive={}\n", flag("GRAPHON_WEBRAY_PROFILE"),flag("GRAPHON_GI_ADAPTIVE")));
    manifest.push_str(&format!(
        "proxy_near_first={}\nproxy_sah={}\nproxy_breakdown={}\n",
        flag("GRAPHON_PROXY_BVH_NEAR_FIRST"),
        flag("GRAPHON_PROXY_BVH_SAH"),
        flag("GRAPHON_WEBRAY_PROXY_BREAKDOWN")
    ));
    if let Some(fixture) = &ssrtgi_fixture {
        fixture.record(&mut manifest, &world);
        manifest.push_str(&format!(
            "ssrtgi_audit={ssrtgi_audit:?}\ndemo_time=1.15\nproxy_threaded={}\nproxy_vector_box={}\n",
            flag("GRAPHON_PROXY_BVH_THREADED"),
            flag("GRAPHON_PROXY_BVH_VECTOR_BOX"),
        ));
    }
    let pivot = warmup + samples / 2;
    manifest.push_str(&format!("fresh_reference_at_pivot={fresh_pivot}\n"));
    for i in 0..n {
        let start = std::time::Instant::now();
        if csv_mode == "timing-gap" {
            graphon_render::gpu_timer::set_gpu_timing(!(warmup..warmup + 2).contains(&i));
        }
        if i == pivot && fresh_pivot {
            let frame = r.frame_index();
            assert_eq!(frame, u64::from(i));
            r = Renderer::new_transport_reference_at(&device, format, (w, h), frame);
        }
        if i == pivot && change == "occluder" {
            let idx = world
                .instances
                .iter()
                .position(|o| o.name == "Thin divider")
                .expect("missing divider");
            let obj = &world.instances[idx];
            let m = world.world_transform_of(obj.id).unwrap();
            world.set_world_transform(
                idx,
                glam::Mat4::from_translation(glam::vec3(1.2, 0., 0.)) * m,
            );
            world.update(0.);
        }
        if i == pivot && change == "cut" {
            if let Some(fixture) = &ssrtgi_fixture {
                fixture.cut(&mut world);
            } else {
                world.apply_editor_camera_prefs(&SceneCameraPrefs {
                    free_cam: true,
                    pos: [1.7, 1.65, 1.6],
                    yaw: -1.9,
                    pitch: -0.1,
                    orbit_radius: 8.,
                    orbit_height: 2.8,
                    orbit_target: [0., 1.8, 0.],
                    orbit_yaw: 0.,
                    navigation: None,
                });
            }
        }
        if change == "ws-pan" && i >= pivot {
            ssrtgi_fixture.as_ref().unwrap().pan(&mut world, i - pivot);
        }
        let directional_pivot = ssrtgi_fixture
            .as_ref()
            .is_some_and(|fixture| fixture.apply_controls(&mut world, i, pivot));
        let (fov, near, far) = if terrain_first {
            world.view_params()
        } else {
            (50., 0.1, 80.)
        };
        let extract_start = std::time::Instant::now();
        let mut s = world.extract(w as f32 / h as f32, fov, near, far);
        let extract_ms = extract_start.elapsed().as_secs_f32() * 1e3;
        if terrain_first {
            ssrtgi::validate(&s, directional_pivot, raster_first);
            ssrtgi::world_cascade_fixture(&mut s, change, i >= pivot);
            if diagnostics && !motion_captures.is_empty() {
                manifest.push_str(&format!(
                    "motion_vp_{i}={:?}\n",
                    s.camera.view_proj.to_cols_array()
                ));
            }
        }
        // Only the synthetic workload ensures the transport consumer is enabled.
        // Authored terrain never overrides render stages or asset bindings.
        if !terrain {
            s.indirect_enabled = true;
            s.gi_enabled = false;
        }
        if camera_path {
            s.debug_view = graphon_render::DebugView::PathTrace;
        }
        if fixture == "cornell-tri" {
            s.ray_backend = graphon_render::raytracing::RayTracingBackend::SoftwareTriangles;
            let mut l = s.lights.first().expect("Cornell primary light").clone();
            l.id = 0x54524e53;
            l.position += glam::vec3(1.7, -0.5, 1.3);
            l.color = glam::vec3(1.0, 3.0, 4.0);
            s.lights.push(l);
        }
        if i >= pivot && change == "light" {
            let l = s.lights.first_mut().expect("Cornell light");
            l.color *= 0.08;
            l.position.x += 1.5;
        }
        if i >= pivot && change == "sky" {
            s.ambient_sky = glam::vec3(2., 0.1, 0.2);
            s.ambient_ground = glam::vec3(0.1, 0.3, 1.5);
        }
        if fixture == "cornell-volume" {
            volume::configure(&mut s, change, i, pivot);
        }
        if i == 0 || i == pivot {
            manifest.push_str(&format!("frame_{i}=camera:{:?}; VP:{:?}; instances:{}; lights:{:?}; ambient:{:?}/{:?}; fog:{}; indirect:{}; backend:{:?}; render_scale:{}\n",s.camera.position,s.camera.view_proj.to_cols_array(),s.instances.len(),s.lights,s.ambient_sky,s.ambient_ground,s.fog_enabled,s.indirect_enabled,s.ray_backend,s.render_scale));
        }
        if terrain_first && (i == 0 || i == pivot) {
            manifest.push_str(&format!(
                "ssrtgi_{i}=enabled:{}; gi_accum:{}; directional:{}; probe:{}; backend:{:?}\n",
                s.gi_enabled,
                s.gi_accum_enabled,
                s.directional_gi_enabled,
                s.probe_gi,
                s.ray_backend
            ));
        }
        if i == 0 || i == pivot {
            manifest.push_str(&format!("settings_{i}=debug:{:?}; temporal:{}; accum:{}; denoise:{}; effective_triangles:{}\n",s.debug_view,s.pt_temporal_enabled,s.pt_accum_enabled,s.pt_denoise_enabled,s.ray_backend.uses_triangles()));
            // Ordered geometry witness independent of host pointers or process IDs.
            let mut k = 0xcbf29ce484222325u64;
            for x in s.instances.iter() {
                for v in std::iter::once(x.object_id)
                    .chain(std::iter::once(x.mesh.0 as u64))
                    .chain(x.model.to_cols_array().map(|f| u64::from(f.to_bits())))
                {
                    k = (k ^ v).wrapping_mul(0x100000001b3);
                }
            }
            manifest.push_str(&format!(
                "geometry_{i}={k:016x}; surface_graphs:{}; sky_graph:{}; skin:{}\n",
                s.surface_graphs.len(),
                s.sky_source.graph().is_some(),
                s.skin_palette.len()
            ));
        }
        if audit.as_deref() == Some("proxy") {
            assert!(
                !s.ray_backend.uses_triangles(),
                "proxy counters require Proxy BVH"
            );
        }
        let encode_start = std::time::Instant::now();
        let cmds = r.render_batched(&device, &queue, &s, &view, (w, h), false);
        let encode_ms = encode_start.elapsed().as_secs_f32() * 1e3;
        if live_ssrtgi {
            let (gi, _, (gw, gh)) = r.readback_source("gi irradiance").unwrap();
            let (gbuffer, _, (iw, ih)) = r.readback_source("gbuffer0").unwrap();
            let gi_changed = previous_gi.as_ref() != Some(&gi);
            let gb_changed = previous_gbuffer.as_ref() != Some(&gbuffer);
            gi_targets.push_str(&format!(
                "{i},{iw},{ih},{gw},{gh},{},{},{}\n",
                u8::from(gb_changed),
                u8::from(gi_changed),
                u8::from(directional_pivot)
            ));
            previous_gi = Some(gi);
            previous_gbuffer = Some(gbuffer);
        }
        if i == 0 || i == pivot {
            let prep = r.prep_breakdown();
            manifest.push_str(&format!(
                "acceleration_{i}={:?}; native_instances:{}\n",
                prep.ray_scene,
                r.native_ray_scene_instances()
            ));
            manifest.push_str(&format!(
                "proxy_{i}=count:{}; arena_bytes:{}; rebuilt:{}; bvh_nodes:{}; bvh_leaves:{}; bvh_max_depth:{}; bvh_build_ms:{:.6}; full_prepare_ms:{:.6}\n",
                prep.gi_proxy_count, prep.gi_proxy_bytes, prep.gi_proxy_rebuilt,
                prep.gi_proxy_bvh_nodes, prep.gi_proxy_bvh_leaves, prep.gi_proxy_bvh_depth,
                prep.gi_proxy_bvh_ms, prep.gi_build_ms,
            ));
        }
        // Match the desktop render thread: take the report BEFORE starting its submit/readback.
        let pending_report = panel
            .as_ref()
            .map(|_| r.take_frame_report().expect("missing frame report"));
        let submit_start = std::time::Instant::now();
        queue.submit(
            std::iter::once(stamp(i * 2))
                .chain(cmds)
                .chain(std::iter::once(stamp(i * 2 + 1))),
        );
        let submit_ms = submit_start.elapsed().as_secs_f32() * 1e3;
        r.service_gpu_timer(&device);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        r.service_gpu_timer(&device);
        if let (Some(panel), Some(mut report)) = (&mut panel, pending_report) {
            report.set_frame_timing(encode_ms, 0.0, submit_ms);
            panel.push_frame(&report, start.elapsed().as_secs_f32() * 1e3, 0.0);
        } else if let Some((keys, times)) = r.take_resolved_probe_timings() {
            assert_eq!(
                keys.len(),
                times.len(),
                "GPU timestamp keys and pairs not aligned"
            );
            if i >= warmup {
                for (key, ms) in keys.into_iter().zip(times) {
                    if ms > 0. && ms.is_finite() {
                        passes.push_str(&format!(
                            "{i},{},\"{}\",{ms:.6}\n",
                            key.stage,
                            key.label.replace('"', "\"\"")
                        ));
                    }
                }
            }
        } else if i >= warmup {
            panic!("missing resolved GPU timing for submitted frame {i}");
        }
        if terrain_first && i >= warmup {
            let prep = r.prep_breakdown();
            let serial_ms = start.elapsed().as_secs_f32() * 1e3;
            host.push_str(&format!(
                "{i},{serial_ms:.6},{extract_ms:.6},{encode_ms:.6},{submit_ms:.6},{:.6},{:.6},{},{},{},{},{},{},{},{},{},{}\n",
                prep.cull_data_ms,
                prep.graph_bucket_ms,
                u8::from(prep.gi_proxy_rebuilt),
                prep.graph_membership_checked,
                prep.graph_membership_changed_groups,
                u8::from(prep.graph_membership_full),
                prep.graph_cpu_visibility_checked,
                prep.graph_source_upload_bytes,
                prep.graph_source_upload_ranges,
                prep.graph_source_compared_words,
                prep.cull_eligibility_checked,
                prep.cull_eligibility_upload_bytes,
            ));
        }
        if reference && i >= warmup {
            audit::reference_add(&device, &queue, &r, &mut reference_sum);
        } else if !reference
            && diagnostics
            && (i == pivot - 1
                || i == pivot
                || i + 1 == n
                || motion_captures.contains(&i)
                || (live_ssrtgi && i == pivot + 1)
                || (terrain_first && i == 0))
        {
            if let Some(page) = audit.as_deref() {
                if native {
                    assert!(
                        r.native_ray_scene_instances() > 0,
                        "native fallback invalidates this diagnostic"
                    );
                }
                audit::capture(&device, &queue, &r, &out, i, page);
            } else if terrain_first {
                ssrtgi::capture(
                    &device,
                    &queue,
                    &r,
                    &out,
                    i,
                    &target,
                    ssrtgi_audit.is_some(),
                );
            } else {
                capture(&device, &queue, &r, &out, i, &target);
            }
        }
        if i == warmup - 1 {
            println!("MEASURE_START {}", std::process::id());
        }
    }
    // Only the opt-in performance runner holds the unchanged allocation set for WDDM.
    let hold = number("TRANSPORT_RESIDENCY_HOLD", 0);
    if hold > 0 {
        fs::write(out.join("resident.pid"), std::process::id().to_string()).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(u64::from(hold.min(15))));
        fs::remove_file(out.join("resident.pid")).unwrap();
    }
    let bytes = u64::from(n) * 16;
    let resolve = buffer(&device, bytes, B::COPY_SRC | B::QUERY_RESOLVE);
    let mapped = buffer(&device, bytes, B::COPY_DST | B::MAP_READ);
    let mut enc = device.create_command_encoder(&Default::default());
    enc.resolve_query_set(&ts, 0..n * 2, &resolve, 0);
    enc.copy_buffer_to_buffer(&resolve, 0, &mapped, 0, bytes);
    queue.submit([enc.finish()]);
    let mut csv = String::from("frame,start_tick,end_tick,ms\n");
    for (i, p) in read(&device, &mapped)
        .chunks_exact(16)
        .enumerate()
        .skip(warmup as usize)
    {
        let tick = |s: &[u8]| u64::from_le_bytes(s.try_into().unwrap());
        let (a, b) = (tick(&p[..8]), tick(&p[8..]));
        assert!(b > a);
        csv.push_str(&format!(
            "{i},{a},{b},{:.6}\n",
            (b - a) as f64 * f64::from(queue.get_timestamp_period()) * 1e-6
        ));
    }
    let ((iw, ih), tail) = r.transport_sample_layout();
    if reference {
        audit::reference_finish(&out, (iw, ih), samples, &reference_sum);
        manifest.push_str(&format!("reference_frames={samples}\n"));
    }
    if terrain_first {
        let ((iw, ih), (gw, gh)) = ssrtgi::extents(&r);
        manifest.push_str(&format!("internal={iw}x{ih}\ngi_extent={gw}x{gh}\n"));
        fs::write(out.join("host.csv"), host).unwrap();
        if live_ssrtgi {
            fs::write(out.join("gi-targets.csv"), gi_targets).unwrap();
        }
    } else {
        manifest.push_str(&format!("internal={iw}x{ih}\ncache_tail_bytes={tail}\n"));
    }
    fs::write(out.join("manifest.txt"), &manifest).unwrap();
    fs::write(out.join("frames.csv"), csv).unwrap();
    if let Some(panel) = &panel {
        assert_eq!(panel.history.len(), n as usize);
        fs::write(
            out.join("profiler_history.csv"),
            graphon_app::profiler_panel::csv_of(&panel.history),
        )
        .unwrap();
    } else {
        fs::write(out.join("passes.csv"), passes).unwrap();
    }
    println!("{manifest}");
}
