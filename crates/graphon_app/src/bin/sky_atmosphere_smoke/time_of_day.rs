//! Camera-7 time-of-day acceptance: use an isolated copy of the real project as CWD.
//! sky_atmosphere_smoke --time-of-day OUT_DIR CASE
//! Frozen image cases: manual, curve, dawn, sunrise, noon, sunset, night,
//! horizon-before, horizon-after, midnight-before, midnight-after.
//! Timing cases: perf-manual, perf-astronomy, perf-night-off, perf-night-on, perf-weather.
//! Weather: weather-{0,25,50,75,100}, weather-play (save/load at 15 s, then Stop).
//! The fixed bookmark/prefs originate from the published camera-7 reference; the
//! scene and shaders come from the selected project, never from that old reference.
use super::read;
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::{RenderPrefs, SceneCameraPrefs},
    scene::SceneData,
    world::{
        sun_angles,
        time_of_day::{
            clock::CivilDateTime,
            events::{day_events, CalendarEvent},
            lunar::lunar_position,
            solar::solar_position,
            SunKey, TimeMode,
        },
        World,
    },
};
use graphon_render::Renderer;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
    time::Instant,
};

#[derive(Deserialize)]
struct Reference {
    bookmark: SceneCameraPrefs,
    render: RenderPrefs,
    vertical_fov_deg: f32,
    near_m: f32,
    far_m: f32,
    size_px: [u32; 2],
}

#[derive(Serialize)]
struct Metadata<'a> {
    case: &'a str,
    hardware: String,
    driver: String,
    camera_slot: u8,
    width: u32,
    height: u32,
    time_s: f32,
    frames: u32,
    utc_micros: i64,
    observer_deg: [f64; 3],
    local: CivilDateTime,
    sun_angles_deg: [f32; 2],
    sun_color_linear: [f32; 3],
    sun_intensity: f32,
    sun_size: f32,
    moon_angles_deg: [f64; 2],
    moon_fraction: f64,
    moon_layer_radiance: f32,
    star_layer_radiance: f32,
    season: Option<String>,
    mode: TimeMode,
    utc_offset_minutes: i16,
    local_day_events: Vec<CalendarEvent>,
    event_delivery: &'a str,
    sky: String,
    cloud_seed: u32,
    reflection_probes_enabled: bool,
    exposure: f32,
    model: &'a str,
}

fn make_world(case: &str, reference: &Reference) -> World {
    let rain = case
        .strip_prefix("weather-")
        .map(|v| v.parse::<u32>().expect("weather percentage"));
    let perf_rain = case == "perf-weather";
    let case = if rain.is_some() {
        "manual"
    } else if perf_rain {
        "perf-manual"
    } else {
        case
    };
    let registry = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let mut scene = SceneData::load("assets/scenes/test_terrain.ges", &registry).expect("terrain");
    let (hour, minute) = match case {
        "manual" | "curve" | "noon" | "perf-manual" | "perf-astronomy" => (12, 0),
        "dawn" => (5, 50),
        "sunrise" => (7, 0),
        "horizon-before" | "horizon-after" => (0, 0),
        "sunset" => (18, 30),
        "midnight-before" => (23, 59),
        "midnight-after" => (0, 0),
        "night" | "perf-night-off" | "perf-night-on" => (0, 0),
        _ => panic!("unknown time-of-day case: {case}"),
    };
    if case != "manual" {
        let t = &mut scene.time_of_day;
        t.observer.latitude_deg = 55.75;
        t.observer.longitude_deg = 37.62;
        t.observer.north_yaw_deg = 0.;
        t.clock.utc_offset_minutes = 180;
        t.clock.initial_local = CivilDateTime {
            year: 2024,
            month: 3,
            day: if case == "midnight-before" { 19 } else { 20 },
            hour,
            minute,
            second: if case == "midnight-before" { 59 } else { 0 },
        };
        if matches!(case, "horizon-before" | "horizon-after") {
            // Straddle the geometric zero, not a local civil time assumed to be sunrise.
            let midnight = t.clock.initial_local.to_utc_micros(180).unwrap();
            let hour_us = 3_600_000_000;
            let (mut lo, mut hi) = (midnight, midnight + 12 * hour_us);
            assert!(solar_position(lo, t.observer).elevation_deg < 0.);
            assert!(solar_position(hi, t.observer).elevation_deg > 0.);
            while hi - lo > 1_000_000 {
                let mid = lo + (hi - lo) / 2;
                if solar_position(mid, t.observer).elevation_deg < 0. {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let offset = if case == "horizon-before" {
                -120_000_000
            } else {
                120_000_000
            };
            t.clock.initial_local = CivilDateTime::from_utc_micros(hi + offset, 180);
        }
        t.clock.speed = 60.;
        t.mode = TimeMode::Astronomy;
        t.night.moon_enabled = !matches!(
            case,
            "curve" | "perf-manual" | "perf-astronomy" | "perf-night-off"
        );
        t.night.stars_enabled = t.night.moon_enabled;
        // Match manual to the astronomy run's starting illumination, not to an arbitrary authored noon.
        if case == "perf-manual" {
            let utc = t
                .clock
                .initial_local
                .to_utc_micros(t.clock.utc_offset_minutes)
                .unwrap();
            let pos = solar_position(utc, t.observer);
            scene.sun.dir = graphon_app::world::sun_dir_from_angles(
                pos.azimuth_deg as f32,
                pos.elevation_deg as f32,
            )
            .to_array();
            t.mode = TimeMode::Manual;
        }
        if case == "curve" {
            let (azimuth_deg, elevation_deg) = sun_angles(glam::Vec3::from_array(scene.sun.dir));
            t.mode = TimeMode::Curve;
            t.curve = vec![SunKey {
                hour: 0.,
                azimuth_deg,
                elevation_deg,
            }];
        }
    }
    let mut w = World::from_scene_in(&scene, &registry);
    if rain.is_some() || perf_rain {
        assert!(w.transition_weather(graphon_app::world::weather::Profile::Rain, 30.));
        w.weather_runtime.advance(rain.unwrap_or(100) as f32 * 0.3);
    }
    w.apply_editor_camera_prefs(&reference.bookmark);
    w.apply_render_prefs(&reference.render);
    w.editor_cam_near = reference.near_m;
    w.editor_cam_far = reference.far_m;
    if case.starts_with("perf-") {
        assert!(w.set_time_of_day_preview_playing(true));
    }
    w
}

fn device(timing: bool) -> (wgpu::Device, wgpu::Queue, wgpu::AdapterInfo) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
    let mut features = adapter.features()
        & (wgpu::Features::RG11B10UFLOAT_RENDERABLE
            | wgpu::Features::SHADER_F16
            | wgpu::Features::SUBGROUP
            | wgpu::Features::TEXTURE_COMPRESSION_BC
            | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    features |= graphon_gfx::hybrid_refraction_features(&adapter);
    let indexing = wgpu::Features::TEXTURE_BINDING_ARRAY
        | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
    if adapter.features().contains(indexing)
        && adapter.limits().max_binding_array_elements_per_shader_stage >= 8
        && adapter.limits().max_sampled_textures_per_shader_stage >= 48
    {
        features |= indexing;
    }
    if timing {
        features |=
            wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    }
    let (d, q) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    (d, q, info)
}

fn weather_play(world: &mut World, out: &Path) {
    use graphon_app::world::{weather::Profile, SaveFile};
    let before = world.snapshot();
    let weather = world.weather_runtime;
    world.start_play();
    assert!(world.transition_weather(Profile::Rain, 30.));
    for _ in 0..150 {
        world.update(0.1);
    }
    let mid = world.weather_runtime;
    assert!((mid.remaining() - 15.).abs() < 0.001);
    let save = world
        .capture_save("Rain at 15 seconds")
        .unwrap()
        .to_yaml()
        .unwrap();
    fs::write(out.join("mid.gesave"), &save).unwrap();
    assert!(world.transition_weather(Profile::Clear, 0.));
    world
        .apply_save(&SaveFile::from_yaml(&save).unwrap())
        .unwrap();
    assert_eq!(world.weather_runtime, mid);
    for _ in 0..150 {
        world.update(0.1);
    }
    assert_eq!(world.weather_runtime.sample().rain, 0.7);
    assert!(world
        .audio_frame()
        .emitters
        .iter()
        .any(|e| e.buffer == "procedural:rain"));
    world.stop_play();
    world.restore(before);
    assert_eq!(world.weather_runtime, weather);
    println!("weather-play verified save, restore, rain, audio emitter and Stop");
}

pub(super) fn run() {
    let a: Vec<_> = std::env::args().skip(2).collect();
    assert_eq!(a.len(), 2, "OUT_DIR CASE");
    let (out, case) = (Path::new(&a[0]), &*a[1]);
    fs::create_dir_all(out).unwrap();
    assert!(
        !out.join("frame.png").exists(),
        "use an empty capture directory"
    );
    let reference: Reference = gltf::json::deserialize::from_str(include_str!(
        "../../../../../docs/visual-references/test_terrain-camera-7/camera-7.json"
    ))
    .unwrap();
    let [w, h] = reference.size_px;
    let timing = case.starts_with("perf-");
    let mut world = make_world(
        if case == "weather-play" {
            "manual"
        } else {
            case
        },
        &reference,
    );
    if case == "weather-play" {
        weather_play(&mut world, out);
    }
    let (d, q, info) = device(timing);
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let target = d.create_texture(&wgpu::TextureDescriptor {
        label: Some("Time of Day camera 7"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut renderer = Renderer::new(&d, format, (w, h), 1.);
    let n = if timing { 364 } else { 64 };
    let mut timer = timing.then(|| Timer::new(&d, out, n));
    graphon_render::gpu_timer::set_gpu_timing(timing);
    let extract = |world: &World| {
        world.extract(
            w as f32 / h as f32,
            reference.vertical_fov_deg,
            reference.near_m,
            reference.far_m,
        )
    };
    let frozen = (!timing).then(|| {
        // Match the frame-64 baseline: probe time once, then reuse one immutable snapshot.
        assert_eq!(extract(&world).time_s, 0.);
        extract(&world)
    });
    let mut last_time = world.time_state.utc_micros();
    for frame in 0..n {
        let cpu = Instant::now();
        if timing {
            world.update(1. / 60.);
        }
        let live;
        let s = if let Some(s) = &frozen {
            s
        } else {
            live = extract(&world);
            &live
        };
        assert!(s
            .camera
            .position
            .abs_diff_eq(glam::Vec3::from_array(reference.bookmark.pos), 1e-4));
        if !timing {
            assert_eq!(s.time_s, 0.);
        }
        let commands = renderer.render_batched(&d, &q, s, &view, (w, h), false);
        if let Some(t) = timer.as_mut() {
            let begin = t.stamp(&d, 2 * frame);
            let end = t.stamp(&d, 2 * frame + 1);
            q.submit(
                std::iter::once(begin)
                    .chain(commands)
                    .chain(std::iter::once(end)),
            );
            t.cpu.push(cpu.elapsed().as_secs_f64() * 1000.);
            renderer.service_gpu_timer(&d);
            d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            renderer.service_gpu_timer(&d);
            if let Some((keys, times)) = renderer.take_resolved_probe_timings() {
                assert_eq!(keys.len(), times.len());
                if frame >= 64 {
                    for (k, ms) in keys.into_iter().zip(times) {
                        writeln!(
                            t.passes,
                            "{frame},{},\"{}\",{ms:.6}",
                            k.stage,
                            k.label.replace('"', "\"\"")
                        )
                        .unwrap();
                    }
                }
            }
            assert!(
                world.time_state.utc_micros() > last_time,
                "preview clock must advance for the measured case"
            );
            last_time = world.time_state.utc_micros();
        } else {
            q.submit(commands);
            if (frame + 1) % 4 == 0 {
                d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
        }
        if frame + 1 == n {
            let sun = s.sun.unwrap();
            let (az, el) = sun_angles(sun.dir_to_light);
            let utc = world.time_state.utc_micros();
            let t = &world.time_of_day;
            let obs = t.observer;
            let moon = lunar_position(utc, obs);
            let meta = Metadata {
                case,
                hardware: info.name.clone(),
                driver: info.driver_info.clone(),
                camera_slot: 7,
                width: w,
                height: h,
                time_s: s.time_s,
                frames: n,
                utc_micros: utc,
                observer_deg: [obs.latitude_deg, obs.longitude_deg, obs.north_yaw_deg],
                local: CivilDateTime::from_utc_micros(utc, t.clock.utc_offset_minutes),
                sun_angles_deg: [az.rem_euclid(360.), el],
                sun_color_linear: sun.color.to_array(),
                sun_intensity: sun.intensity,
                sun_size: sun.sun_size,
                moon_angles_deg: [moon.horizontal.azimuth_deg, moon.horizontal.elevation_deg],
                moon_fraction: moon.illuminated_fraction,
                moon_layer_radiance: s.celestial.moon_radiance,
                star_layer_radiance: s.celestial.star_radiance,
                season: t
                    .seasons
                    .season(utc, t.clock.utc_offset_minutes, obs.latitude_deg)
                    .map(|(s, _)| format!("{s:?}")),
                mode: t.mode,
                utc_offset_minutes: t.clock.utc_offset_minutes,
                local_day_events: day_events(t, utc),
                event_delivery: "none (editor preview, not gameplay)",
                sky: format!("{:?}", world.sky_mode()),
                cloud_seed: world.atmosphere.clouds.seed,
                reflection_probes_enabled: reference.render.reflection_probes_enabled,
                exposure: s.exposure,
                model: if timing {
                    "offscreen, 64 warmup + 300 serialized frames, 60x preview; CPU update+extract+encode+submit, GPU timestamps; no Present"
                } else {
                    "64 frozen frames, time_s=0, frame #64"
                },
            };
            gltf::json::serialize::to_writer_pretty(
                BufWriter::new(fs::File::create(out.join("frame.json")).unwrap()),
                &meta,
            )
            .unwrap();
        }
    }
    if let Some(t) = timer {
        t.finish(&d, &q, out, n);
    }
    let bgra = read(&d, &q, &target);
    let rgb: Vec<u8> = bgra
        .chunks_exact(4)
        .flat_map(|p| [p[2], p[1], p[0]])
        .collect();
    let f = BufWriter::new(fs::File::create(out.join("frame.png")).unwrap());
    let mut encoder = png::Encoder::new(f, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&rgb)
        .unwrap();
}

struct Timer {
    queries: wgpu::QuerySet,
    cpu: Vec<f64>,
    passes: BufWriter<fs::File>,
}
impl Timer {
    fn new(d: &wgpu::Device, out: &Path, n: u32) -> Self {
        let mut passes = BufWriter::new(fs::File::create(out.join("passes.csv")).unwrap());
        writeln!(passes, "frame,stage,label,ms").unwrap();
        Self {
            queries: d.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("time-of-day GPU frame"),
                ty: wgpu::QueryType::Timestamp,
                count: n * 2,
            }),
            cpu: Vec::with_capacity(n as usize),
            passes,
        }
    }
    fn stamp(&self, d: &wgpu::Device, i: u32) -> wgpu::CommandBuffer {
        let mut e = d.create_command_encoder(&Default::default());
        e.write_timestamp(&self.queries, i);
        e.finish()
    }
    fn finish(mut self, d: &wgpu::Device, q: &wgpu::Queue, out: &Path, n: u32) {
        use wgpu::BufferUsages as B;
        self.passes.flush().unwrap();
        let size = u64::from(n) * 16;
        let buf = |usage| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("time-of-day timestamps"),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let resolve = buf(B::QUERY_RESOLVE | B::COPY_SRC);
        let dst = buf(B::COPY_DST | B::MAP_READ);
        let mut enc = d.create_command_encoder(&Default::default());
        enc.resolve_query_set(&self.queries, 0..n * 2, &resolve, 0);
        enc.copy_buffer_to_buffer(&resolve, 0, &dst, 0, size);
        q.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        dst.slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mut csv = BufWriter::new(fs::File::create(out.join("frames.csv")).unwrap());
        writeln!(
            csv,
            "frame,start_tick,end_tick,cpu_update_extract_encode_submit_ms,gpu_ms"
        )
        .unwrap();
        let view = dst.slice(..).get_mapped_range().unwrap();
        for (i, t) in view.chunks_exact(16).enumerate().skip(64) {
            let a = u64::from_le_bytes(t[0..8].try_into().unwrap());
            let b = u64::from_le_bytes(t[8..16].try_into().unwrap());
            assert!(b > a);
            let gpu = (b - a) as f64 * f64::from(q.get_timestamp_period()) / 1e6;
            writeln!(csv, "{i},{a},{b},{:.6},{gpu:.6}", self.cpu[i]).unwrap();
        }
        csv.flush().unwrap();
        drop(view);
        dst.unmap();
    }
}
