//! GPU-смоук виджетов волны 11-19 (Tooltip/ScrollBar/RichText): реальный
//! UiDocument через UiRuntime (шрифт из assets/fonts), bake → RenderFrame →
//! UiDesignerBaker (headless device) → readback: ручка ScrollBar на месте,
//! красный сегмент RichText покрашен, тултип поверх после задержки.
//! Паритет ui_designer_smoke: строки readback кратны 256, poll до recv.
//! Запуск из корня репо: cargo run --bin ui_wave1_smoke.

use graphon_render::ui_designer::UiDesignerBaker;
use graphon_ui::{CosmicFonts, UiDocument, UiRuntime};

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
        label: Some("ui wave1 smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let gui = r#"
version: 1
elements:
  - name: sb
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 20, 150] }
    components:
      - scroll_bar: { value: 0.5, thickness: 10, handle: [0.9, 0.2, 0.2, 1.0] }
  - name: rich
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [40, 40, 0, 0] }
    components:
      - rich_text:
          size: 24.0
          segments:
            - { text: "A", color: [1, 0, 0, 1] }
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [40, 80, 140, 110] }
    components:
      - button: { text: "B" }
      - tooltip: { text: "Tip", delay_ms: 100, bg: [0.0, 0.0, 1.0, 1.0] }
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
    let mut rt = UiRuntime::new(doc, fonts);
    rt.set_viewport([W as f32, H as f32]);

    // Тултип: hover дольше задержки (кадровый ритм: bake якорит, потом время).
    // Первый кадр НЕ уходит на GPU — его дельты атласа (white pixel + глифы)
    /// докидываем ко второму (в приложении каждый bake едет в пасс).
    rt.on_mouse_move(60.0, 95.0);
    let f1 = rt.bake();
    rt.advance_time(0.2);
    let mut frame = rt.bake();
    assert!(frame.changed, "кадр с мутациями помечен changed");
    frame.deltas.extend(f1.deltas);
    if std::env::var("WAVE1_DUMP").is_ok() {
        eprintln!("verts: {}", frame.verts.len());
        for (bi, b) in frame.batches.iter().enumerate() {
            eprintln!(
                "batch{bi}: start={} count={} scissor={:?}",
                b.start, b.count, b.scissor
            );
        }
        for (vi, v) in frame.verts.iter().enumerate() {
            eprintln!("v{vi}: pos={:?} uv={:?} color={:?}", v.pos, v.uv, v.color);
        }
    }

    let mut baker = UiDesignerBaker::new(&device);
    baker
        .bake(&device, &queue, &frame, [W, H], [1.0, 0.0, 0.0, 0.0])
        .expect("бейк волны 1");
    let px = readback_tex(
        baker.texture().expect("текстура бейка"),
        &device,
        &queue,
        W,
        H,
    );
    // Строки буфера выровнены на 256 байт (W·4=800 → stride 1024) — иначе
    // сэмплы ниже первой строки читают мусор (у ui_designer_smoke W=64
    // совпадало со сходу).
    let stride = ((W * 4 + 255) / 256) * 256;
    let at = |x: u32, y: u32| -> [u8; 4] {
        let o = (y * stride + x * 4) as usize;
        [px[o], px[o + 1], px[o + 2], px[o + 3]]
    };
    let region_has = |x0: u32, y0: u32, x1: u32, y1: u32, f: &dyn Fn([u8; 4]) -> bool| -> bool {
        (y0..y1).any(|y| (x0..x1).any(|x| f(at(x, y))))
    };

    // Предикаты относительные: батчер рисует opaque-first (непрозрачная
    // ручка ниже полупрозрачного трека — трек блендится ПОВЕРХ: 0.07 +
    // 0.9·0.3 ≈ 0.34 в R), абсолютные уровни плавают — тон и позиция
    // устойчивы. Глиф «A» метриками уходит выше baseline (квад y −7..10
    // от элемента [40,40] → видимые строки 23..40).
    assert!(
        region_has(10, 74, 20, 92, &|p| {
            p[3] > 200 && p[0] > p[1] + 25 && p[0] > p[2] + 25
        }),
        "ручка ScrollBar по центру трека"
    );
    assert!(
        region_has(38, 22, 58, 41, &|p| {
            p[3] > 200 && p[0] > p[1] + 25 && p[0] > p[2] + 25
        }),
        "красный сегмент RichText"
    );
    // Тултип: синий бокс над кнопкой (btn y=80; бокс выше, ≈40..74).
    assert!(
        region_has(60, 36, 115, 76, &|p| {
            p[3] > 200 && p[2] > p[0] + 25 && p[2] > p[1] + 25
        }),
        "тултип поверх кадра после задержки"
    );

    eprintln!("ui_wave1_smoke: OK");
}

/// Readback текстуры → RGBA8 (паритет ui_designer_smoke; строки выравнены
/// на COPY_BYTES_PER_ROW_ALIGNMENT).
fn readback_tex(
    texture: &wgpu::Texture,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let row = ((w * 4 + 255) / 256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ui wave1 smoke readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("ui wave1 smoke readback"),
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
