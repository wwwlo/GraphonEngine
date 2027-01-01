//! Validate the same asynchronous copy/map/publish path as the Ctrl+R panel.
use super::*;
use wgpu::{Extent3d, TextureFormat, TextureUsages};

#[test]
#[ignore = "hardware GPU: live same-size preview, TAA alias and retired allocation"]
fn real_gpu_same_size_refresh_and_retired_target() {
    let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(
        &wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        },
    ))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
    eprintln!("GPU preview: {} ({:?})", info.name, info.backend);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let create = |label, color: [u8; 4]| {
        let size = Extent3d {
            width: 7,
            height: 3,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            dimension: wgpu::TextureDimension::D2,
            mip_level_count: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &color.repeat(21),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(28),
                rows_per_image: None,
            },
            size,
        );
        texture
    };
    let a = create("odd", [0, 0, 255, 255]);
    let b = create("even", [255, 0, 0, 255]);
    let real_source = |label: &str| match label {
        "taa a" => Some((a.clone(), a.format(), (7, 3))),
        "taa b" => Some((b.clone(), b.format(), (7, 3))),
        _ => None,
    };
    let rt = RtPreview::new();
    let ctx = egui::Context::default();
    let mut live = LivePreviewTexture::default();
    let mut texture_id = None;
    for (frame, color) in [(0, Color32::RED), (1, Color32::BLUE)] {
        rt.select(Some("taa_out"), 17);
        if frame != 0 {
            std::thread::sleep(THROTTLE);
        }
        service_source(&device, &queue, &rt, 17, frame, real_source); // copy submitted
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap(); // test only
        service_source(&device, &queue, &rt, 17, frame + 1, real_source); // deliver pending map
        let texture = live.texture(&ctx, &rt, "taa_out").expect("real readback");
        let id = texture.id();
        assert_eq!(*texture_id.get_or_insert(id), id);
        assert_eq!(live.source_frame(), Some(frame));
        let mut delta = ctx.tex_manager().write().take_delta();
        let correct = delta.set.iter().any(|(key, changes)| {
            *key == id
                && changes.iter().any(|d| match &d.image {
                    egui::ImageData::Color(c) => {
                        c.size == [7, 3] && c.pixels.iter().all(|p| *p == color)
                    }
                })
        });
        delta.clear();
        assert!(correct, "all 21 texels of frame {frame}");
    }

    rt.select(Some("taa_out"), 17);
    std::thread::sleep(THROTTLE);
    service_source(&device, &queue, &rt, 17, 2, real_source);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    // Same physical label, size and format — a *different* allocation after resize.
    service_source(&device, &queue, &rt, 17, 3, |_| {
        Some((a.clone(), a.format(), (7, 3)))
    });
    assert!(
        live.texture(&ctx, &rt, "taa_out").is_none(),
        "retired target must not survive"
    );
    assert_eq!(
        rt.status_text("taa_out"),
        "Ресурс изменился; ожидается новый снимок"
    );
    rt.select(Some("taa_out"), 17);
    std::thread::sleep(THROTTLE);
    service_source(&device, &queue, &rt, 17, 3, |_| None);
    assert_eq!(rt.status_text("taa_out"), "Ресурс не выделен в этом кадре");
}
