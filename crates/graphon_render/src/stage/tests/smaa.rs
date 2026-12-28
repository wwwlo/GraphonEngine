//! Hardware check of the actual SMAA render pipeline, independent of geometry.
use super::pt_scene_tests::snap_with;
use crate::{
    mesh::{MeshId, MeshLibrary},
    Renderer,
};
use glam::Mat4;
use wgpu::*;

fn map_rgba8(d: &Device, q: &Queue, t: &Texture, size: (u32, u32)) -> Vec<u8> {
    let row = size.0 * 4;
    let pitch = row.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let b = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(pitch * size.1),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        t.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &b,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        t.size(),
    );
    q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    b.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    b.slice(..)
        .get_mapped_range()
        .unwrap()
        .chunks_exact(pitch as usize)
        .flat_map(|r| r[..row as usize].iter().copied())
        .collect()
}
fn decode(x: u8) -> f64 {
    let c = f64::from(x) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
fn encode(c: f64) -> u8 {
    ((if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1. / 2.4) - 0.055
    }) * 255.)
        .round() as u8
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn smaa_linear_neighborhood_direction_and_color_gpu() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    println!("adapter {}", adapter.get_info().name);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let sz = (16, 16);
    let ext = Extent3d {
        width: sz.0,
        height: sz.1,
        depth_or_array_layers: 1,
    };
    let make = |format, usage| {
        d.create_texture(&TextureDescriptor {
            label: None,
            size: ext,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let present = make(
        TextureFormat::Rgba8UnormSrgb,
        TextureUsages::RENDER_ATTACHMENT,
    );
    let mut r = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb, sz, 1.0);
    let mut snap = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    snap.instances.clear();
    snap.post.smaa_threshold = 0.05;
    snap.post.smaa_strength = 1.0;
    q.submit([r.render(
        &d,
        &q,
        &snap,
        &present.create_view(&Default::default()),
        sz,
        true,
    )]);
    d.poll(PollType::wait_indefinitely()).unwrap();
    let src = make(
        TextureFormat::Rgba8Unorm,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let weights = make(
        TextureFormat::Rgba8Unorm,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let out = make(
        TextureFormat::Rgba8Unorm,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let src_view = src.create_view(&Default::default());
    let weight_view = weights.create_view(&Default::default());
    let sampler = d.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    });
    let grp = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &r.resources.smaa_blend_pipeline.get_bind_group_layout(1),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&src_view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&weight_view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(&sampler),
            },
        ],
    });
    let put = |t: &Texture, bytes: &[u8]| {
        q.write_texture(
            t.as_image_copy(),
            bytes,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sz.0 * 4),
                rows_per_image: Some(sz.1),
            },
            ext,
        )
    };
    let idx = |x: usize, y: usize| (y * sz.0 as usize + x) * 4;
    let mut failures = 0;
    // Own R points north; own B west; neighbor G south; neighbor A east.
    for (name, wx, wy, ch, nx, ny) in [
        ("north", 8, 8, 0, 8, 7),
        ("west", 8, 8, 2, 7, 8),
        ("south", 8, 9, 1, 8, 9),
        ("east", 9, 8, 3, 9, 8),
        ("constant", 8, 8, 0, 8, 7),
    ] {
        let mut pixels = [64, 80, 96, 255].repeat((sz.0 * sz.1) as usize);
        if name != "constant" {
            pixels[idx(nx, ny)..idx(nx, ny) + 4].copy_from_slice(&[192, 160, 144, 255]);
        }
        let mut w = vec![0u8; pixels.len()];
        w[idx(wx, wy) + ch] = 128;
        put(&src, &pixels);
        put(&weights, &w);
        let mut enc = d.create_command_encoder(&Default::default());
        crate::stage::fullscreen_draw(
            &mut enc,
            &r.resources,
            "smaa regression",
            &r.resources.smaa_blend_pipeline,
            &grp,
            &out.create_view(&Default::default()),
            LoadOp::Clear(Color::BLACK),
            None,
        );
        q.submit([enc.finish()]);
        let o = map_rgba8(&d, &q, &out, sz);
        let center = idx(8, 8);
        let next = idx(nx, ny);
        let t = 128. / 255.;
        let expected: [u8; 3] = std::array::from_fn(|c| {
            encode(decode(pixels[center + c]) * (1. - t) + decode(pixels[next + c]) * t)
        });
        let actual = &o[center..center + 3];
        println!("{name}: {actual:?} expected {expected:?}");
        failures += usize::from(!actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1));
        // A far-off pixel has no blending weights and stays bit-identical.
        assert_eq!(&o[..4], &pixels[..4]);
    }
    assert_eq!(
        failures, 0,
        "SMAA must blend the specified neighbor in linear light and preserve constant colors"
    );

    // Exercise all three real passes on a display-space dark step and on a
    // staircase. The latter must change pixels, but never invent a value
    // outside the source range (the original double encode did exactly that).
    let edge_grp = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &r.resources.smaa_edge_pipeline.get_bind_group_layout(1),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&src_view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(&sampler),
            },
        ],
    });
    let real_grp = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &r.resources.smaa_blend_pipeline.get_bind_group_layout(1),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&src_view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&r.resources.rt.smaa_weights),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(&sampler),
            },
        ],
    });
    for (name, low, high) in [
        ("sub-threshold dark edge", 0u8, 10u8),
        ("staircase", 48, 152),
    ] {
        let mut pixels = vec![0u8; (sz.0 * sz.1 * 4) as usize];
        for y in 0..sz.1 as usize {
            for x in 0..sz.0 as usize {
                let c = if x >= y / 2 + 4 { high } else { low };
                pixels[idx(x, y)..idx(x, y) + 4].copy_from_slice(&[c, c, c, 255]);
            }
        }
        put(&src, &pixels);
        let mut enc = d.create_command_encoder(&Default::default());
        crate::stage::fullscreen_draw(
            &mut enc,
            &r.resources,
            name,
            &r.resources.smaa_edge_pipeline,
            &edge_grp,
            &r.resources.rt.smaa_edges,
            LoadOp::Clear(Color::BLACK),
            None,
        );
        crate::stage::fullscreen_draw(
            &mut enc,
            &r.resources,
            name,
            &r.resources.smaa_weights_pipeline,
            r.resources.smaa_weights_group().unwrap(),
            &r.resources.rt.smaa_weights,
            LoadOp::Clear(Color::BLACK),
            None,
        );
        crate::stage::fullscreen_draw(
            &mut enc,
            &r.resources,
            name,
            &r.resources.smaa_blend_pipeline,
            &real_grp,
            &out.create_view(&Default::default()),
            LoadOp::Clear(Color::BLACK),
            None,
        );
        q.submit([enc.finish()]);
        let o = map_rgba8(&d, &q, &out, sz);
        let (et, _, _) = r.readback_source("smaa edges").expect("edge readback");
        let e = map_rgba8(&d, &q, &et, sz);
        let edge_count = e.chunks_exact(4).filter(|v| v[0] != 0 || v[1] != 0).count();
        let changed = o
            .chunks_exact(4)
            .zip(pixels.chunks_exact(4))
            .filter(|(a, b)| a[0] != b[0])
            .count();
        println!("{name}: edge pixels {edge_count}, changed {changed}");
        if high == 10 {
            assert_eq!(edge_count, 0);
            assert_eq!(changed, 0);
        } else {
            assert!(
                edge_count > 0 && changed > 0,
                "SMAA must actually smooth a staircase"
            );
            assert!(o.chunks_exact(4).all(|v| v[0] >= low && v[0] <= high));
        }
    }
}
