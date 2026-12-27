//! Vulkan-only, serialized hardware acceptance for the fog pass. No presentation or UI.
//! Usage: fog_sources_perf OUTDIR WIDTH HEIGHT FIELD_COUNT [WARMUP SAMPLES]
//! Run with an isolated project, GRAPHON_SETTINGS and assets/scenes/test_terrain.ges.
//! The saved first bookmark and native settings are retained. Fields are injected
//! in memory only. Compare 0,1,4 at identical resolution, seed, camera and warmup.
use glam::{Mat4, Quat, Vec3};
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::EditorSettings,
    scene::SceneData,
    world::World,
};
use graphon_render::{
    snapshot::{FogFieldFormat, FogFieldSnapshot, FogMediumSnapshot},
    Renderer,
};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use wgpu::{BufferUsages as B, TextureUsages as T};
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
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(
        matches!(args.len(), 4 | 6),
        "OUTDIR WIDTH HEIGHT FIELD_COUNT [WARMUP SAMPLES]"
    );
    let out = PathBuf::from(&args[0]);
    let parse = |i: usize, d: u32| args.get(i).map_or(d, |a| a.parse::<u32>().unwrap());
    let (w, h, count, warm, samples) = (
        parse(1, 0),
        parse(2, 0),
        parse(3, 0),
        parse(4, 48),
        parse(5, 120),
    );
    assert!(
        matches!((w, h), (1920, 1080) | (2560, 1440))
            && count <= 4
            && warm >= 4
            && samples >= 4
            && warm + samples <= 4096
    );
    let n = warm + samples;
    assert!(!out.exists(), "new output directory required");
    let prefs = EditorSettings::load();
    graphon_runtime_config::install_editor(&prefs.runtime);
    let scene = "assets/scenes/test_terrain.ges";
    let camera = prefs
        .scene_bookmarks
        .get(scene)
        .and_then(|b| b[0])
        .expect("bookmark 1 required");
    let registry = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let mut world = World::from_scene_in(&SceneData::load(scene, &registry).unwrap(), &registry);
    world.apply_render_prefs(&prefs.render);
    world.editor_cam_near = prefs.editor_cam.near;
    world.editor_cam_far = prefs.editor_cam.far;
    world.apply_editor_camera_prefs(&camera);
    world.atmosphere.clouds.profile = graphon_render::atmosphere::CloudProfile::Reference;
    let terrain = true;
    let native = true;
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

    println!("physical={info:?} dims={w}x{h} camera={camera:?} warm={warm} samples={samples} fields={count} gi={:?}",world.gi_mode);
    let (fov, near, far) = world.view_params();
    let zero = world.extract(w as f32 / h as f32, fov, near, far);
    println!(
        "fog global={} mode={:?} strength={} scale={} g={} asset2d={} distance_m={}",
        zero.fog_enabled,
        zero.fog.noise_mode,
        zero.fog.noise_strength,
        zero.fog.noise_scale,
        zero.fog.anisotropy,
        zero.fog_noise.is_some(),
        zero.fog.max_distance
    );
    let forward = zero
        .camera
        .inv_view
        .transform_vector3(Vec3::NEG_Z)
        .normalize();
    let mut fields = Vec::new();
    for id in 0..count {
        let size = [128, 32, 128];
        let center = Vec3::from(camera.pos) + forward * (5. + 2. * id as f32);
        let format = if id % 2 == 0 {
            FogFieldFormat::R8Unorm
        } else {
            FogFieldFormat::R16Float
        };
        let payload = match format {
            FogFieldFormat::R8Unorm => vec![160; 128 * 32 * 128],
            FogFieldFormat::R16Float => [0x00, 0x39].repeat(128 * 32 * 128),
        };
        let local = Mat4::from_scale_rotation_translation(
            Vec3::new(20., 6., 14.),
            Quat::from_rotation_y(0.33 * (id as f32)),
            center,
        );
        fields.push(FogMediumSnapshot {
            id: 9000 + u64::from(id),
            world_to_uvw: Mat4::from_translation(Vec3::splat(0.5)) * local.inverse(),
            tint: Vec3::new(0.4, 0.6, 0.7),
            density: 0.11,
            edge: 0.08,
            noise_strength: 0.,
            field: Some(FogFieldSnapshot {
                uid: 32000 + u64::from(id),
                revision: 1,
                format,
                size,
                scale: 1.,
                data: payload.into(),
            }),
        });
    }
    let payload: usize = fields
        .iter()
        .map(|m| m.field.as_ref().unwrap().data.len())
        .sum();
    let mut passes = BufWriter::new(fs::File::create(out.join("passes.csv")).unwrap());
    writeln!(passes, "frame,stage,pass,ms").unwrap();
    for i in 0..n {
        world.set_demo_time(1.15 + i as f32 / 60.);
        world.apply_editor_camera_prefs(&camera);
        let (fov, near, far) = world.view_params();
        let mut s = world.extract(w as f32 / h as f32, fov, near, far);
        s.local_fog_enabled = true;
        s.fog_media.clone_from(&fields);
        let commands = r.render_batched(&device, &queue, &s, &view, (w, h), false);
        if i == 0 {
            assert_eq!(r.readback_source("gbuffer0").unwrap().2, (w, h));
        }
        queue.submit(
            std::iter::once(stamp(2 * i))
                .chain(commands)
                .chain(std::iter::once(stamp(2 * i + 1))),
        );
        r.service_gpu_timer(&device);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        r.service_gpu_timer(&device);
        let timing = r.take_resolved_probe_timings();
        if i >= warm {
            let (k, t) = timing.expect("missing GPU timestamps");
            assert_eq!(k.len(), t.len());
            for (k, t) in k.into_iter().zip(t) {
                writeln!(
                    passes,
                    "{i},{},\"{}\",{t:.6}",
                    k.stage,
                    k.label.replace('"', "\"\"")
                )
                .unwrap();
            }
        }
        if i == n - 1 {
            let stats = r.fog_field_stats();
            println!("field_payload={payload} renderer={stats:?}");
            assert_eq!(stats.resident_fields, count);
            assert_eq!(stats.resident_bytes, payload as u64);
            assert_eq!(
                stats.uploads, count as u64,
                "steady snapshot must not re-upload"
            );
            assert_eq!(stats.accepted_media, count);
            dump_texture(&device, &queue, &target, &out.join("last-frame"));
            if let Some(report) = device.generate_allocator_report() {
                println!(
                    "wgpu allocator all live/reserved={},{} (not OS VRAM)",
                    report.total_allocated_bytes, report.total_reserved_bytes
                );
                let mut alloc =
                    BufWriter::new(fs::File::create(out.join("allocations.csv")).unwrap());
                writeln!(alloc, "name,offset,bytes").unwrap();
                for a in report.allocations {
                    writeln!(
                        alloc,
                        "\"{}\",{},{}",
                        a.name.replace('"', "\"\""),
                        a.offset,
                        a.size
                    )
                    .unwrap();
                }
            } else {
                println!("backend allocator report unavailable");
            }
        }
    }
    let size = 16 * n as u64;
    let resolve = buffer(&device, size, B::QUERY_RESOLVE | B::COPY_SRC);
    let buf = buffer(&device, size, B::COPY_DST | B::MAP_READ);
    let mut enc = device.create_command_encoder(&Default::default());
    enc.resolve_query_set(&ts, 0..n * 2, &resolve, 0);
    enc.copy_buffer_to_buffer(&resolve, 0, &buf, 0, size);
    queue.submit([enc.finish()]);
    let ticks = read(&device, &buf);
    let mut f = BufWriter::new(fs::File::create(out.join("frame.csv")).unwrap());
    writeln!(f, "frame,start_tick,end_tick,gpu_ms").unwrap();
    for (i, p) in ticks.chunks_exact(16).enumerate().skip(warm as usize) {
        let first = u64::from_le_bytes(p[..8].try_into().unwrap());
        let last = u64::from_le_bytes(p[8..].try_into().unwrap());
        assert!(last > first);
        writeln!(
            f,
            "{i},{first},{last},{:.6}",
            (last - first) as f64 * queue.get_timestamp_period() as f64 / 1e6
        )
        .unwrap();
    }
}
