//! GPU-смоук бейка канваса дизайнера `.gui` (graphon_render::ui_designer):
//! headless device, синтетический кадр graphon_ui (заливка white_uv +
//! глиф-дельта + scissor), бейк → readback → проверка байтов: премультиплай
//! паритет ui.wgsl, вид (scale+offset), scissor, очистка между бейками,
//! амортизированный рост текстуры. Атлас кадра СТРОГО 2048² — паритет
//! ATLAS_TEX_SIZE baker'а (у панели UiRuntime::ATLAS_SIZE тот же; UV
//! нормированы к своей стороне атласа — несовпадение сэмплит пустоту).
//! Регистрация нативной текстуры в egui — скриншотом редактора
//! (GRAPHON_PANEL=ui). Запуск: cargo run --bin ui_designer_smoke.

use graphon_render::ui_designer::UiDesignerBaker;
use graphon_ui::{Atlas, AtlasKey, RenderBatch, RenderFrame, UiRect, UiVertex};

const W: u32 = 64;
const H: u32 = 64;

/// Квад в кадр (паритет BatchBuilder::build: 4 вершины + 6 индексов +
/// batch со scissor).
fn quad(
    frame: &mut RenderFrame,
    rect: UiRect,
    uv: [f32; 4],
    color: [f32; 4],
    scissor: Option<[u32; 4]>,
) {
    let vbase = frame.verts.len() as u32;
    let ibase = frame.indices.len() as u32;
    let (x0, y0, x1, y1) = (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
    let (u0, v0, u1, v1) = (uv[0], uv[1], uv[2], uv[3]);
    let c = color;
    frame.verts.extend_from_slice(&[
        UiVertex {
            pos: [x0, y0],
            uv: [u0, v0],
            color: c,
            extra: [0.0; 2],
            effect: [0.0; 4],
        },
        UiVertex {
            pos: [x1, y0],
            uv: [u1, v0],
            color: c,
            extra: [0.0; 2],
            effect: [0.0; 4],
        },
        UiVertex {
            pos: [x1, y1],
            uv: [u1, v1],
            color: c,
            extra: [0.0; 2],
            effect: [0.0; 4],
        },
        UiVertex {
            pos: [x0, y1],
            uv: [u0, v1],
            color: c,
            extra: [0.0; 2],
            effect: [0.0; 4],
        },
    ]);
    frame
        .indices
        .extend_from_slice(&[vbase, vbase + 1, vbase + 2, vbase, vbase + 2, vbase + 3]);
    // start — смещение в ИНДЕКСНОМ буфере (паритет BatchBuilder).
    frame.batches.push(RenderBatch {
        start: ibase,
        count: 6,
        scissor,
    });
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ui designer smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let mut baker = UiDesignerBaker::new(&device);

    // Атлас СТРОГО парной стороны (2048 = ATLAS_TEX_SIZE): UV кадра
    // нормированы к размеру СВОЕГО атласа — несовпадение сдвигает сэмпл
    // в пустую область GPU-атласа (ловилась вся нулями).
    let mut atlas = Atlas::new(2048);
    let glyph_rgba: Vec<u8> = (0..2 * 2 * 4)
        .map(|i| if i % 4 == 3 { 255 } else { 200 })
        .collect();
    let _slot = atlas
        .glyph_slot(AtlasKey::Glyph(7), 2, 2, Some(glyph_rgba))
        .expect("слот глифа");
    let glyph_uv = atlas.uv(&AtlasKey::Glyph(7)).unwrap();

    // Кадр: заливка (4..20)² тинтом (0.5, 0, 0, 1) + глиф (30, 30) 4×4
    // тинтом (0, 1, 0, 0.5) + scissor-квад (40, 2) 16×16, scissor 44..48.
    let mut frame = RenderFrame::default();
    quad(
        &mut frame,
        UiRect {
            x: 4.0,
            y: 4.0,
            w: 16.0,
            h: 16.0,
        },
        atlas.white_uv(),
        [0.5, 0.0, 0.0, 1.0],
        None,
    );
    quad(
        &mut frame,
        UiRect {
            x: 30.0,
            y: 30.0,
            w: 4.0,
            h: 4.0,
        },
        glyph_uv,
        [0.0, 1.0, 0.0, 0.5],
        None,
    );
    quad(
        &mut frame,
        UiRect {
            x: 40.0,
            y: 2.0,
            w: 16.0,
            h: 16.0,
        },
        atlas.white_uv(),
        [0.0, 0.0, 1.0, 1.0],
        Some([44, 4, 4, 4]),
    );
    frame.deltas = atlas.take_deltas();
    frame.changed = true;

    let (_, recreated) = baker
        .bake(&device, &queue, &frame, [W, H], [1.0, 0.0, 0.0, 0.0])
        .expect("бейк 1");
    assert!(!recreated, "первая печать — фолбэк пересоздания неверен");
    let px = readback(&device, &queue, &baker, W, H);

    // Заливка: премультиплай (0.5, 0, 0, 1) → ≈128,0,0,255 (UNORM 0.5 —
    // 127/128 по квантованию драйвера).
    let p = &px[((8 * W + 8) * 4) as usize..];
    assert!(p[0] >= 120 && p[0] <= 136, "R заливки ≈0.5: {}", p[0]);
    assert_eq!(p[1], 0, "G заливки");
    assert_eq!(p[3], 255, "A заливки");
    // Глиф: rgb = tex.rgb·tint.rgb·a; G = 200·0.5 ≈ 100, A ≈ 0.5.
    let g = &px[((31 * W + 31) * 4) as usize..];
    assert!(g[1] >= 94 && g[1] <= 106, "G глифа 200·0.5: {}", g[1]);
    assert!(g[3] >= 120 && g[3] <= 136, "A глифа ≈0.5: {}", g[3]);
    assert!(g[0] < 8, "R глифа гашен тинтом");
    // Scissor: внутри — синий, снаружи — прозрачно.
    let inside = &px[((6 * W + 46) * 4) as usize..];
    assert_eq!(inside[2], 255, "в scissor");
    assert_eq!(inside[3], 255, "в scissor A");
    let outside = &px[((3 * W + 41) * 4) as usize..];
    assert_eq!(outside[3], 0, "вне scissor прозрачно");
    // Фон прозрачный.
    assert_eq!(px[((50 * W + 50) * 4 + 3) as usize], 0, "фон");

    // Кадр 2 (другой заливки) — очистка: старый красный квад убран.
    let mut frame2 = RenderFrame::default();
    quad(
        &mut frame2,
        UiRect {
            x: 40.0,
            y: 40.0,
            w: 8.0,
            h: 8.0,
        },
        atlas.white_uv(),
        [0.0, 1.0, 1.0, 1.0],
        None,
    );
    frame2.deltas = atlas.take_deltas();
    frame2.changed = true;
    let (_, recreated) = baker
        .bake(&device, &queue, &frame2, [W, H], [1.0, 0.0, 0.0, 0.0])
        .expect("бейк 2");
    assert!(!recreated);
    let px2 = readback(&device, &queue, &baker, W, H);
    assert_eq!(px2[((42 * W + 42) * 4 + 3) as usize], 255, "кадр 2: квад");
    assert_eq!(
        px2[((8 * W + 8) * 4 + 3) as usize],
        0,
        "кадр 2: старое стёрто"
    );

    // Вид: зум 2 + сдвиг (4, 4) — квад (4,4) 8×8 → out (12..28).
    let mut frame3 = RenderFrame::default();
    quad(
        &mut frame3,
        UiRect {
            x: 4.0,
            y: 4.0,
            w: 8.0,
            h: 8.0,
        },
        atlas.white_uv(),
        [1.0, 0.0, 1.0, 1.0],
        None,
    );
    frame3.deltas = atlas.take_deltas();
    frame3.changed = true;
    baker
        .bake(&device, &queue, &frame3, [W, H], [2.0, 4.0, 4.0, 0.0])
        .expect("бейк 3 (view)");
    let px3 = readback(&device, &queue, &baker, W, H);
    assert_eq!(
        px3[((13 * W + 13) * 4 + 3) as usize],
        255,
        "view: близкий угол"
    );
    assert_eq!(
        px3[((27 * W + 27) * 4 + 3) as usize],
        255,
        "view: дальний угол"
    );
    assert_eq!(px3[((11 * W + 11) * 4 + 3) as usize], 0, "view: до начала");

    // Рост текстуры: большой запрос → пересоздание, ёмкость выросла.
    let big_w = 1600;
    let (_, recreated) = baker
        .bake(&device, &queue, &frame3, [big_w, H], [1.0, 0.0, 0.0, 0.0])
        .expect("бейк 4 (рост)");
    assert!(recreated, "рост ёмкости");
    assert!(baker.capacity()[0] >= big_w, "ёмкость покрывает запрос");
    let px4 = readback(&device, &queue, &baker, big_w, H);
    assert_eq!(
        px4[((4 * big_w + 4) * 4 + 3) as usize],
        255,
        "после роста: квад на месте"
    );

    // GlassPanel: shader path samples neutral backdrop, masks rounded corners
    // and returns opaque center pixels to replace the underlying scene.
    let mut glass = RenderFrame::default();
    quad(
        &mut glass,
        UiRect {
            x: 10.0,
            y: 10.0,
            w: 44.0,
            h: 44.0,
        },
        [0.0, 0.0, 1.0, 1.0],
        [0.85, 0.93, 1.0, 0.22],
        None,
    );
    for v in &mut glass.verts {
        v.extra = [2.0, 12.0];
        v.effect = [12.0, 0.5, 2.0, 0.8];
    }
    glass.has_glass = true;
    baker
        .bake(&device, &queue, &glass, [W, H], [1.0, 0.0, 0.0, 0.0])
        .expect("GlassPanel GPU bake");
    let glass_pixels = readback(&device, &queue, &baker, W, H);
    let at = |x: u32, y: u32| -> &[u8] {
        let start = ((y * W + x) * 4) as usize;
        &glass_pixels[start..start + 4]
    };
    assert_eq!(at(32, 32)[3], 255, "glass center fully covers scene");
    assert_eq!(at(10, 10)[3], 0, "glass rounded corner is transparent");
    assert!(at(32, 32)[0] > 30, "glass tinted scene has visible color");

    eprintln!("ui_designer_smoke: OK");
}

/// Readback текстуры бейка → RGBA8 (паритет decal_smoke; строки выравнены
/// на COPY_BYTES_PER_ROW_ALIGNMENT).
fn readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    baker: &UiDesignerBaker,
    w: u32,
    h: u32,
) -> Vec<u8> {
    readback_tex(
        device,
        queue,
        baker.texture().expect("текстура бейка"),
        w,
        h,
    )
}

fn readback_tex(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let row = ((w * 4 + 255) / 256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ui designer smoke readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("ui designer smoke readback"),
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
    // Без poll колбэк не придёт (паттерн decal_smoke).
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("маппинг");
    let out = slice.get_mapped_range().expect("mapped").to_vec();
    buf.unmap();
    out
}
