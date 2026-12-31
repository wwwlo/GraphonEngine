//! Hardware test using the real extract, camera culler, G-buffer and indirect arguments.
use super::building_fixture;
use crate::world::GiMode;
use graphon_render::{draw_witness::CameraDrawArgs, Renderer};
use wgpu::{Buffer, BufferUsages as BU, Device, Queue};

fn read_buffer(d: &Device, b: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    b.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let result = b.slice(..).get_mapped_range().unwrap().to_vec();
    b.unmap();
    result
}
fn staging(d: &Device, size: u64) -> Buffer {
    d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("packed prefab acceptance"),
        size,
        usage: BU::COPY_DST | BU::MAP_READ,
        mapped_at_creation: false,
    })
}

fn pixels(renderer: &Renderer, d: &Device, q: &Queue, label: &str) -> Vec<u8> {
    let (t, format, (w, h)) = renderer.readback_source(label).unwrap();
    let aspect = if format == wgpu::TextureFormat::Depth32Float {
        wgpu::TextureAspect::DepthOnly
    } else {
        wgpu::TextureAspect::All
    };
    let pixel = format
        .block_copy_size(Some(aspect))
        .expect("readable format");
    let stride = (w * pixel).div_ceil(256) * 256;
    let b = staging(d, u64::from(stride) * u64::from(h));
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            aspect,
            ..t.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &b,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    q.submit([enc.finish()]);
    read_buffer(d, &b)
        .chunks_exact(stride as usize)
        .flat_map(|r| r[..(w * pixel) as usize].iter().copied())
        .collect()
}

fn draw_args(
    d: &Device,
    q: &Queue,
    gpu: &Buffer,
    args: &[CameraDrawArgs],
) -> Vec<(bool, u32, u32)> {
    args.iter()
        .map(|arg| match *arg {
            CameraDrawArgs::Direct {
                index_count,
                instance_count,
            } => (false, index_count, instance_count),
            CameraDrawArgs::Indirect { byte_offset } => {
                let b = staging(d, 8);
                let mut enc = d.create_command_encoder(&Default::default());
                enc.copy_buffer_to_buffer(gpu, byte_offset, &b, 0, 8);
                q.submit([enc.finish()]);
                let bytes = read_buffer(d, &b);
                (
                    true,
                    u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    u32::from_le_bytes(bytes[4..].try_into().unwrap()),
                )
            }
        })
        .collect()
}

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn packed_prefab_gpu_draws_and_raster_parity() {
    const SIZE: (u32, u32) = (192, 128);
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    assert_eq!(info.backend, wgpu::Backend::Vulkan);
    let (d, q) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&d, format, SIZE, 1.);
    let target = d.create_texture(&wgpu::TextureDescriptor {
        label: Some("packed fixture out"),
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let (mut w, id) = building_fixture();
    let template = w.prefab_instances[0].template.clone();
    w.spawn_prefab_from_template(
        101,
        "right hall",
        1,
        "building.gesp".into(),
        &template,
        &[],
        glam::Mat4::IDENTITY,
    );
    let second = crate::scene::derived_id(101, 41);
    let left = w.index_of_id(id).unwrap();
    let right = w.index_of_id(second).unwrap();
    let mesh = w.instances[left].instance.mesh;
    let n = w.meshes.asset(mesh).lod_index_count(1);
    let lods = w.meshes.asset(mesh).lod_count();
    w.instances[right].instance = w.instances[left].instance.clone();
    for (index, x) in [(left, -1.2), (right, 1.2)] {
        let i = &mut w.instances[index].instance;
        i.transform = glam::Mat4::from_translation(glam::vec3(x, 0., 0.)) * i.transform;
        i.prev_transform = i.transform;
        // The global two-sided stock bucket takes the normal hardware indirect path.
        i.material.cull = graphon_render::shader_graph::SgCull::Off;
        for sm in i.surface_mats.values_mut() {
            sm.material.cull = graphon_render::shader_graph::SgCull::Off;
            sm.material.albedo = if index == left {
                glam::vec3(0.9, 0.2, 0.05)
            } else {
                glam::vec3(0.05, 0.7, 0.15)
            };
        }
    }
    w.set_free_camera(glam::vec3(0., 2., 6.), glam::Vec3::ZERO);
    w.taa_enabled = false;
    w.shadows_enabled = false;
    w.gi_mode = GiMode::Off;
    w.ssao.enabled = false;
    w.bloom_enabled = false;
    w.dof_enabled = false;
    w.auto_exposure_enabled = false;
    w.fog_enabled = false;
    let mut draw = |packed: bool, empty: bool, lod: u8| {
        for p in &mut w.prefab_instances {
            p.template.prefab_packed = packed;
        }
        for index in [left, right] {
            w.instances[index].enabled = !empty;
            w.instances[index].instance.lod_override = Some(lod);
        }
        let snap = w.extract(SIZE.0 as f32 / SIZE.1 as f32, 50., 0.1, 80.);
        let ids: Vec<_> = snap.instances.iter().map(|r| r.object_id).collect();
        if !empty {
            for object in [id, second] {
                assert_eq!(
                    ids.iter().filter(|&&e| e == object).count(),
                    if packed { 1 } else { 2 }
                );
            }
        }
        for _ in 0..3 {
            q.submit([renderer.render(&d, &q, &snap, &view, SIZE, false)]);
            d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let (buffer, commands) = renderer.opaque_draw_witness(mesh, lods);
        let args = draw_args(&d, &q, buffer, &commands);
        let pixels = ["gbuffer0", "gbuffer1", "depth"].map(|s| pixels(&renderer, &d, &q, s));
        (args, pixels)
    };
    let (_, blank) = draw(false, true, 1);
    let (_, lod0) = draw(false, false, 0);
    let (a, img) = draw(false, false, 1);
    let (b, packed) = draw(true, false, 1);
    let (restored, again) = draw(false, false, 1);
    eprintln!(
        "{} Vulkan: linked {:?}, packed {:?}, restored {:?}; row counts 4 -> 2",
        info.name, a, b, restored
    );
    let nonempty = |args: &[(bool, u32, u32)]| {
        args.iter()
            .copied()
            .filter(|&(_, i, k)| i > 0 && k > 0)
            .collect::<Vec<_>>()
    };
    let (a_live, b_live) = (nonempty(&a), nonempty(&b));
    assert_eq!(
        a_live,
        [(false, n / 2, 1); 4],
        "two section commands per ordinary linked placement"
    );
    assert_eq!(
        b_live,
        [(true, n, 2)],
        "one real indirect draw with two visible instances"
    );
    assert_eq!(a_live.iter().map(|&(_, i, k)| i * k).sum::<u32>(), n * 2);
    assert_eq!(a, restored, "unpacking restores original draw commands");
    assert!(
        img[2] != lod0[2],
        "control: geometrically distinct LOD0 must not have LOD1 depth"
    );
    for channel in 0..3 {
        let visible = img[channel]
            .chunks_exact(4)
            .zip(blank[channel].chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!(
            "attachment {channel}: changed vs empty {visible}, packed changed bytes {}",
            img[channel]
                .iter()
                .zip(&packed[channel])
                .filter(|(a, b)| a != b)
                .count()
        );
        assert!(visible > 100, "empty/degenerate fixture channel {channel}");
        assert!(
            img[channel] == packed[channel] && img[channel] == again[channel],
            "raw attachment {channel} changed"
        );
    }
}
