//! GPU-смоук MSDF-текста (волна 3, docs/ui.md): реальный `.gtex`-шрифт
//! (assets/fonts/default.gtex, выпекается тулом font_bake) под ключом
//! "default" → UiRuntime → bake → UiDesignerBaker → readback: текст
//! нарисован, плашка одна на два кегля (инвариант атласа), GPU-пиксель
//! внутри штриха совпадает с CPU-растром (паритет median-триселекта).
//! Запуск из корня репо: cargo run --bin ui_msdf_smoke.

use graphon_render::ui_designer::UiDesignerBaker;
use graphon_ui::{rasterize, CosmicFonts, UiDocument, UiRuntime, UiView};

const W: u32 = 200;
const H: u32 = 200;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ui msdf smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let gui = r#"
version: 1
elements:
  - name: bg
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 200] }
    components:
      - panel: { color: [1, 1, 1, 1] }
  - name: t1
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [20, 20, 0, 0] }
    components:
      - text: { value: "H", size: 24, color: [0, 0, 0, 1] }
  - name: t2
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [20, 80, 0, 0] }
    components:
      - text: { value: "H", size: 48, color: [0, 0, 0, 1] }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(gui).expect("разбор .gui");
    let mut fonts = CosmicFonts::new();
    let font_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/roboto-regular.ttf"
    );
    fonts
        .add_font(
            "default",
            std::fs::read(font_path).expect("roboto-regular.ttf"),
        )
        .unwrap();
    // Тот же путь, что collect_fonts: `.gtex` рядом с TTF → плашки.
    let gtex = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/default.gtex"
    );
    let (img, fnt) = graphon_app::tex_codec::read_gtex_font(std::path::Path::new(gtex))
        .expect("default.gtex (тул font_bake)");
    let msdf =
        graphon_app::world::msdf_font_from_gtex(&img, &fnt).expect("default.gtex → MsdfFont");
    fonts.add_msdf_font("default", msdf);
    let mut rt = UiRuntime::new(doc, fonts);
    rt.set_viewport([W as f32, H as f32]);

    // Первый же кадр: дельты (white pixel + плашка) идут в бейк вместе с
    // кадром (в приложении каждый bake едет в пасс — артефакта слияния
    // ui_wave1_smoke тут нет).
    let frame = rt.bake();
    assert!(frame.changed, "первый кадр changed");

    // Инвариант: white pixel + ОДНА плашка на оба кегля (24 и 48).
    assert_eq!(
        frame.deltas.len(),
        2,
        "white + одна плашка на все кегли: {}",
        frame.deltas.len()
    );
    assert!(
        frame.verts.iter().any(|v| v.extra[0] > 0.5),
        "MSDF-квады в кадре"
    );

    // CPU-паритет той же рамки (прямая альфа; атлас — CPU-образ рантайма).
    let mut cpu = vec![0u8; (W * H * 4) as usize];
    let atlas_side = rt.atlas().size();
    rasterize(
        &frame,
        rt.atlas().image(),
        atlas_side,
        &mut cpu,
        [W, H],
        UiView::identity(),
    );

    let mut baker = UiDesignerBaker::new(&device);
    baker
        .bake(&device, &queue, &frame, [W, H], [1.0, 0.0, 0.0, 0.0])
        .expect("бейк MSDF");
    let px = readback_tex(
        baker.texture().expect("текстура бейка"),
        &device,
        &queue,
        W,
        H,
    );
    let stride = ((W * 4 + 255) / 256) * 256;
    let at = |x: u32, y: u32| -> [u8; 4] {
        let o = (y * stride + x * 4) as usize;
        [px[o], px[o + 1], px[o + 2], px[o + 3]]
    };

    // Текст нарисован: в строках обоих кеглей есть непрозрачный тёмный
    // пиксель на белом фоне.
    let region_has = |x0: u32, y0: u32, x1: u32, y1: u32, f: &dyn Fn([u8; 4]) -> bool| -> bool {
        (y0..y1).any(|y| (x0..x1).any(|x| f(at(x, y))))
    };
    assert!(
        region_has(20, 12, 70, 46, &|p| p[3] > 200 && p[0] < 100),
        "штрих кегля 24 (GPU)"
    );
    assert!(
        region_has(20, 44, 120, 100, &|p| p[3] > 200 && p[0] < 100),
        "штрих кегля 48 (GPU)"
    );

    // Паритет: пикель внутри штриха (CPU-альфа 255) совпадает с GPU
    // (premultiplied == straight при альфе 255) с точностью до квантования.
    if std::env::var("MSDF_DUMP").is_ok() {
        for y in 0..50 {
            let mut row = String::new();
            for x in 15..80 {
                let o = ((y * W + x) * 4) as usize;
                let g = at(x, y);
                let c_dark = cpu[o + 3] == 255 && cpu[o] < 100;
                let g_dark = g[3] > 200 && g[0] < 100;
                row.push(match (c_dark, g_dark) {
                    (true, true) => '#',
                    (true, false) => 'C',
                    (false, true) => 'G',
                    (false, false) => '.',
                });
            }
            eprintln!("{y:3} {row}");
        }
    }
    let mut checked = 0usize;
    for y in 0..H {
        for x in 0..W {
            let o = ((y * W + x) * 4) as usize;
            if cpu[o + 3] == 255 && cpu[o] < 100 {
                let g = at(x, y);
                assert_eq!(g[3], 255, "GPU-альфа при CPU 255 ({x},{y})");
                for ch in 0..3 {
                    let d = (g[ch] as i32 - cpu[o + ch] as i32).abs();
                    assert!(
                        d <= 2,
                        "канал {ch} при ({x},{y}): gpu={} cpu={}",
                        g[ch],
                        cpu[o + ch]
                    );
                }
                checked += 1;
                if checked >= 8 {
                    break;
                }
            }
        }
        if checked >= 8 {
            break;
        }
    }
    assert!(checked >= 8, "паритетных пикселей найдено: {checked}");

    eprintln!("ui_msdf_smoke: OK ({checked} паритетных пикселей)");
}

/// Readback текстуры → RGBA8 (паритет ui_wave1_smoke; строки выравнены на
/// COPY_BYTES_PER_ROW_ALIGNMENT).
fn readback_tex(
    texture: &wgpu::Texture,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let row = ((w * 4 + 255) / 256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ui msdf smoke readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("ui msdf smoke readback"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("маппинг");
    let out = slice.get_mapped_range().expect("mapped").to_vec();
    buf.unmap();
    out
}
