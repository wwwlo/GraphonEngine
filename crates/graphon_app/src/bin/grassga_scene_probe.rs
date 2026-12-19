//! Same-camera, offscreen production renderer probe. All asset overrides are in memory.
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::SceneCameraPrefs,
    grass_ga::{cook, reference_mips, GrassFormat},
    scene::SceneData,
    world::World,
};
use graphon_render::{
    resources::TextureRole,
    textures::{NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureAsset},
    Renderer,
};
use std::{path::Path, sync::Arc};
const W: u32 = 1280;
const H: u32 = 720;
const SOURCE: &str = "assets/Grass/Grass_export_Color.png";
const ALIAS: &str = "assets/textures/Grass_export/Grass_export_Color.png";
const GMAT: &str = "assets/Grass/Grass_export_Mat.gmat";
const GSG: &str = "assets/Grass/SpeedTree.gsg";
const GES: &str = "assets/scenes/test_terrain.ges";
fn env_num(key: &str, default: u32) -> u32 {
    std::env::var(key)
        .map(|v| v.parse().unwrap())
        .unwrap_or(default)
}

fn prepare(mode: &str) -> (World, u32, Option<u32>) {
    let reg = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(&std::fs::read_to_string(GES).unwrap(), &reg).unwrap();
    let mut world = World::from_scene_in(&scene, &reg);
    let gsg = std::fs::read_to_string(GSG).unwrap();
    assert_eq!(gsg.matches(&format!("path: {SOURCE}")).count(), 2);
    let original = std::fs::read_to_string(GMAT).unwrap();
    assert!(original.contains("alpha_cutoff: 0.25") && original.contains("alpha_hashed: true"));
    let mat = original
        .replace(ALIAS, SOURCE)
        .replace("3054260960783912825", "87946353986386831");
    assert_ne!(original, mat);
    // Invalidates the actual production material cache, does not save to disk.
    assert_eq!(
        world.store_material_asset(GMAT, &mat).unwrap(),
        9704703998940252947
    );
    let img = image::open(SOURCE).unwrap().to_rgba8();
    let mips = reference_mips(img.as_raw(), img.width(), img.height(), 0.25).unwrap();
    assert_eq!((img.width(), img.height(), mips.len()), (2048, 1024, 12));
    let lib = Arc::make_mut(&mut world.textures);
    let id = lib
        .id_of(SOURCE)
        .expect("graph color texture was not loaded");
    let alias = lib.id_of(ALIAS);
    // With material and both graph nodes folded into the same ID, discard only
    // the superseded Color.png alias, not any other asset or graph-only binding.
    if let Some(alias) = alias.filter(|a| *a != id) {
        let live = (0..lib.len() as u32).filter(|a| *a != alias).collect();
        let protected = lib.graph_only_names().map(str::to_string).collect();
        assert_eq!(lib.retire_unused(&live, &protected), 1);
    }
    let has_ref = matches!(mode, "ref" | "key");
    if has_ref {
        // Keep full rectangular mips; the legacy constructor alone resizes to a square.
        let payload = NativeTexturePayload {
            format: NativeTextureFormat::Rgba8,
            srgb: true,
            mips: mips
                .iter()
                .map(|m| {
                    let mut bytes = m.rgba.clone();
                    if mode == "key" {
                        for px in bytes.chunks_exact_mut(4) {
                            px[..3].copy_from_slice(&[255, 0, 255]);
                        }
                    }
                    NativeTextureMip {
                        width: m.width,
                        height: m.height,
                        bytes,
                    }
                })
                .collect(),
        };
        let base = TextureAsset::from_rgba(SOURCE.into(), img.as_raw(), img.width(), img.height());
        assert!(lib.replace_asset(id as usize, base));
        lib.set_native_texture(id, Some(payload)).unwrap();
    } else {
        let variant = match mode {
            "bc7" => GrassFormat::Bc7,
            "ga12" => GrassFormat::GrassGA12,
            "ga24" => GrassFormat::GrassGA24,
            _ => panic!("expected ref|key|bc7|ga12|ga24"),
        };
        let asset = cook(SOURCE, variant, &mips).unwrap();
        assert!(lib.replace_asset(id as usize, asset));
    }
    let second = lib.grass_binding(id as usize).map(|(_, i)| i);
    for layer in std::iter::once(id).chain(second) {
        let a = lib.asset(layer as usize);
        if let Some(n) = &a.native {
            println!(
                "PLANE id={layer} name={} format={:?} srgb={} mip_bytes={:?} bytes={}",
                a.name,
                n.format,
                n.srgb,
                n.mips.iter().map(|m| m.bytes.len()).collect::<Vec<_>>(),
                n.encoded_bytes()
            );
        } else if let Some(s) = &a.scalar {
            println!(
                "PLANE id={layer} name={} scalar={:?} mip_bytes={:?} bytes={}",
                a.name,
                s.format,
                s.levels.iter().map(Vec::len).collect::<Vec<_>>(),
                s.levels.iter().map(Vec::len).sum::<usize>()
            );
        }
    }
    println!("ASSET color_id={id} alias_old={alias:?} companion={second:?} material=9704703998940252947 cutoff=.25 alpha_hashed=true alpha_mip_bias=.75");
    world.apply_editor_camera_prefs(&SceneCameraPrefs {
        free_cam: true,
        pos: [98.57809, 1.8020581, -61.08343],
        yaw: -1.4080228,
        pitch: 0.13101357,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.; 3],
        orbit_yaw: 0.,
    });
    world.set_demo_time(1.15);
    world.update(1. / 60.);
    (world, id, second)
}

fn read(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Vec<u8> {
    let s = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    s.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let v = s.get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    v
}
fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mode = std::env::args().nth(1).expect("mode");
    let output = std::path::PathBuf::from(std::env::args().nth(2).expect("output directory"));
    std::fs::create_dir_all(&output).unwrap();
    let warm = env_num("GRASS_GA_WARMUP", 8);
    let samples = env_num("GRASS_GA_FRAMES", 16);
    let frames = warm + samples;
    assert!(warm >= 2 && samples > 0 && frames <= 4096);
    let (world, id, secondary) = prepare(&mode);
    let mut opts = wgpu::InstanceDescriptor::new_without_display_handle();
    opts.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(opts);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let features = wgpu::Features::TEXTURE_COMPRESSION_BC
        | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        | wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    let info = adapter.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("GrassGA scene acceptance"),
        required_features: features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    println!("DEVICE {info:?} gpu_slots={} stage_limit={} viewport=1280x720 full_graph=true warmup={warm} samples={samples} pid={}",graphon_render::resources::texture_descriptor_table::native_pool_slots(&device),device.limits().max_sampled_textures_per_shader_stage,std::process::id());
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (W, H), 1.);
    let extent = wgpu::Extent3d {
        width: W,
        height: H,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("GrassGA capture"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let set = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("whole frame GPU timestamps"),
        ty: wgpu::QueryType::Timestamp,
        count: frames * 2,
    });
    let make_buffer = |size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    graphon_render::gpu_timer::set_gpu_timing(true);
    let mut pcsv = String::from("gpu_frame,stage,pass,ms\n");
    for i in 0..=frames {
        let snapshot = world.extract(W as f32 / H as f32, 50., 0.1, 80.);
        let cmds = renderer.render_batched(&device, &queue, &snapshot, &view, (W, H), false);
        if i < frames {
            let stamp = |n| {
                let mut enc = device.create_command_encoder(&Default::default());
                enc.write_timestamp(&set, n);
                enc.finish()
            };
            queue.submit(
                std::iter::once(stamp(i * 2))
                    .chain(cmds)
                    .chain(std::iter::once(stamp(i * 2 + 1))),
            );
        } else {
            drop(cmds);
        } // report only: last measured frame's timer was drained below
        if let Some(report) = renderer.take_frame_report() {
            // The report is assembled while encoding. We drain+service after every
            // submit, hence it contains the preceding submitted frame's pass samples.
            if i > warm {
                for (stage_id, stage) in report.stages.iter().enumerate() {
                    for (name, &ms) in stage.sub_passes.iter().zip(&stage.pass_gpu_ms) {
                        if ms > 0. && ms.is_finite() {
                            pcsv.push_str(&format!(
                                "{},{},\"{}\",{ms:.6}\n",
                                i - 1,
                                stage_id,
                                name.replace('"', "\"\"")
                            ));
                        }
                    }
                }
            }
        }
        if i == frames {
            break;
        }
        renderer.service_gpu_timer(&device);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        renderer.service_gpu_timer(&device);
        if i + 1 == warm / 2 {
            // Reserve a pre-run residency sample, then rewarm after the idle hold
            // so GPU clocks are active before the first timed frame.
            std::fs::write(output.join("vram-phase.txt"), "pre").unwrap();
            std::fs::write(output.join("measuring.pid"), std::process::id().to_string()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(u64::from(env_num(
                "GRASS_GA_VRAM_HOLD",
                3,
            ))));
            std::fs::write(output.join("vram-phase.txt"), "rewarm").unwrap();
        }
        if i + 1 == warm {
            println!("MEASURE_START {}", std::process::id());
            std::fs::write(output.join("vram-phase.txt"), "render").unwrap();
        }
    }
    let lib = &world.textures;
    let desc = |id: u32| {
        renderer
            .material_texture_descriptor(TextureRole::Color, id, lib.generation(id as usize))
            .expect("no generation-validated descriptor")
    };
    let d = desc(id);
    assert!(
        d.slot_plus_one > 0 && d.mips == 12,
        "primary is fallback/non-native: {d:?}"
    );
    let expected = match mode.as_str() {
        "bc7" | "ga24" => 13,
        "ga12" => 5,
        _ => 2,
    };
    assert_eq!(d.format_code(), expected);
    assert_eq!(d.grass_binding().map(|(_, s)| s), secondary);
    println!("PRIMARY id={id} {d:?}");
    if let Some(s) = secondary {
        let d = desc(s);
        println!("COMPANION id={s} {d:?}");
        assert!(d.slot_plus_one > 0 && d.mips == 12);
        assert_eq!(d.format_code(), if mode == "ga12" { 9 } else { 15 });
    }
    // Pool numbering can legitimately move between runs; comparable variants
    // must keep every non-grass asset on the same route, format and mip count.
    let mut dcsv = String::from("role,name,route,format,mips\n");
    for (role, lib) in [
        (TextureRole::Color, &world.textures),
        (TextureRole::Data, &world.textures_data),
    ] {
        for idx in 0..lib.len() as u32 {
            if role == TextureRole::Color && (idx == id || Some(idx) == secondary) {
                continue;
            }
            let key = lib.name_of(idx);
            if lib.id_of(key) != Some(idx) {
                continue;
            }
            let d = renderer.material_texture_descriptor(role, idx, lib.generation(idx as usize));
            let (route, code, mips) = d.map_or(("unbound", 0, 0), |d| {
                (
                    if d.slot_plus_one > 0 {
                        "native"
                    } else {
                        "indexed"
                    },
                    d.format_code(),
                    d.mips,
                )
            });
            dcsv.push_str(&format!(
                "{role:?},\"{}\",{route},{code},{mips}\n",
                key.replace('"', "\"\"")
            ));
        }
    }
    std::fs::write(output.join("other-descriptors.csv"), dcsv).unwrap();
    let mem = renderer.material_texture_memory();
    println!("MEMORY total={} {mem:?}", mem.total_reserved_bytes());
    assert_eq!(mem.compatibility_duplicate_bytes, 0);
    assert_eq!(mem.unaddressable_native_pool_bytes, 0);
    // Sample steady process residency before allocating timestamp and screenshot readbacks.
    std::fs::write(output.join("vram-phase.txt"), "post").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(u64::from(env_num(
        "GRASS_GA_VRAM_HOLD",
        2,
    ))));
    std::fs::remove_file(output.join("measuring.pid")).unwrap();
    let sz = u64::from(frames) * 16;
    let resolve = make_buffer(
        sz,
        wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
    );
    let timing = make_buffer(
        sz,
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    let screen = make_buffer(
        u64::from(W * H * 4),
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    let mut enc = device.create_command_encoder(&Default::default());
    enc.resolve_query_set(&set, 0..frames * 2, &resolve, 0);
    enc.copy_buffer_to_buffer(&resolve, 0, &timing, 0, sz);
    enc.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &screen,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 4),
                rows_per_image: None,
            },
        },
        extent,
    );
    queue.submit([enc.finish()]);
    let ticks = read(&device, &timing);
    let mut csv = String::from("gpu_frame,start_tick,end_tick,ms\n");
    for (i, p) in ticks.chunks_exact(16).enumerate().skip(warm as usize) {
        let t = |s: &[u8]| u64::from_le_bytes(s.try_into().unwrap());
        let (a, b) = (t(&p[..8]), t(&p[8..]));
        assert!(b > a);
        csv.push_str(&format!(
            "{i},{a},{b},{:.6}\n",
            (b - a) as f64 * f64::from(queue.get_timestamp_period()) * 1e-6
        ));
    }
    std::fs::write(output.join("frames.csv"), csv).unwrap();
    std::fs::write(output.join("passes.csv"), pcsv).unwrap();
    let mut rgba = read(&device, &screen);
    for p in rgba.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    image::save_buffer(
        output.join("frame.png"),
        &rgba,
        W,
        H,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("COMPLETE mode={mode} path={}", output.display());
}
