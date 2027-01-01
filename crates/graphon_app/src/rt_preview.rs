//! Readback-миниатюры ресурсов кадра (RG-d): общий стор «запрос → картинка»
//! между панелью «Конвейер» (UI-поток) и рендер-потоком (владелец текстур).
//!
//! Панель выставляет запрос на выбранный ресурс (троттлинг ~0.5 с), рендер-
//! поток после сабмита кадра копирует текстуру в staging-буфер, декодирует в
//! [`egui::ColorImage`] и кладёт в стор. Декодеры форматов — чистые функции,
//! покрыты тестами (f16, выравнивание строк, тонмап-диапазон).

#[path = "rt_preview/live.rs"]
mod live;
pub use live::LivePreviewTexture;
use live::{Mailbox, Ticket};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use egui::{Color32, ColorImage};

/// Интервал между readback'ами (два в секунду хватает для превью).
pub const THROTTLE: Duration = Duration::from_millis(500);

struct Inflight {
    ticket: Ticket,
    source_frame: u64,
    source_label: &'static str,
    texture: wgpu::Texture,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    bytes_per_row: u32,
    buffer: wgpu::Buffer,
    rx: mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

/// Общий стор миниатюр. Живёт в `App`, клоны — у рендер-потока и панели.
#[derive(Default)]
pub struct RtPreview {
    mailbox: Mutex<Mailbox>,
    inflight: Mutex<Option<Inflight>>,
}

impl RtPreview {
    pub fn new() -> Self {
        Self::default()
    }
}

/// f16 → f32 (стандартная таблица IEEE 754 half; denormal'ы для превью
/// не важны, но корректность базовых диапазонов фиксирует тест).
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x3ff) as u32;
    if exp == 0 {
        // Денормала → 0 (для превью достаточно; тест знает об этом).
        f32::from_bits(sign)
    } else if exp == 0x1f {
        f32::from_bits(sign | 0x7f80_0000 | (frac << 13))
    } else {
        f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13))
    }
}

/// Байт на пиксель для читаемых форматов (None — формат не декодируем).
pub fn bytes_per_pixel(format: wgpu::TextureFormat) -> Option<u32> {
    match format {
        wgpu::TextureFormat::Rgba16Float => Some(8),
        wgpu::TextureFormat::Rgba8Unorm
        | wgpu::TextureFormat::Rgba8UnormSrgb
        | wgpu::TextureFormat::Bgra8Unorm
        | wgpu::TextureFormat::Bgra8UnormSrgb
        | wgpu::TextureFormat::R32Uint
        | wgpu::TextureFormat::R32Float
        | wgpu::TextureFormat::Depth32Float
        | wgpu::TextureFormat::Rgb10a2Unorm
        | wgpu::TextureFormat::Rg11b10Ufloat => Some(4),
        wgpu::TextureFormat::Rg16Float => Some(4),
        wgpu::TextureFormat::R8Unorm => Some(1),
        _ => None,
    }
}

/// R11G11B10_UFLOAT → (r, g, b): R/G — 6-битная мантисса, B — 5-битная,
/// экспонента 5 бит у всех (младшие биты мантиссы/экспоненты — как в IEEE,
/// без знака и денормалей — для превью достаточно).
fn r11g11b10_to_f32(bits: u32) -> (f32, f32, f32) {
    fn uf(v: u32, mant_bits: u32) -> f32 {
        let mantissa = v & ((1 << mant_bits) - 1);
        let exp = (v >> mant_bits) & 0x1F;
        if exp == 0 {
            0.0
        } else {
            (mantissa as f32 / (1u32 << mant_bits) as f32 + 1.0) * 2f32.powi(exp as i32 - 15)
        }
    }
    (
        uf(bits & 0x7FF, 6),
        uf((bits >> 11) & 0x7FF, 6),
        uf((bits >> 22) & 0x3FF, 5),
    )
}

/// Шаг строки copy-to-buffer: кратен COPY_BYTES_PER_ROW_ALIGNMENT (требование
/// WebGPU).
pub fn bytes_per_row(width: u32, bytes_per_pixel: u32) -> u32 {
    (width * bytes_per_pixel).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}

/// Декод буфера readback в картинку; HDR — мягкий Reinhard + гамма,
/// глубина — «ближе = светлее», маска R32U — хеш в цвет.
pub fn decode(
    format: wgpu::TextureFormat,
    size: (u32, u32),
    bytes_per_row: u32,
    data: &[u8],
) -> Option<ColorImage> {
    decode_sampled(format, size, bytes_per_row, data, u32::MAX)
}

// Sample directly from the mapped rows; never decode an entire 1440p frame
// into an intermediate image just to display a 256-pixel thumbnail.
fn decode_sampled(
    format: wgpu::TextureFormat,
    size: (u32, u32),
    bytes_per_row: u32,
    data: &[u8],
    max_side: u32,
) -> Option<ColorImage> {
    let bpp = bytes_per_pixel(format)?;
    let (w, h) = (size.0 as usize, size.1 as usize);
    if w == 0 || h == 0 || max_side == 0 || (bytes_per_row as usize) < w * bpp as usize {
        return None;
    }
    let needed = (bytes_per_row as usize)
        .checked_mul(h - 1)?
        .checked_add(w * bpp as usize)?;
    if data.len() < needed {
        return None;
    }
    let step = w.max(h).div_ceil(max_side as usize);
    let sampled_size = [w.div_ceil(step), h.div_ceil(step)];
    let mut pixels = Vec::with_capacity(sampled_size[0] * sampled_size[1]);
    for y in (0..h).step_by(step) {
        let row = &data[y * bytes_per_row as usize..];
        for x in (0..w).step_by(step) {
            let px = &row[x * bpp as usize..(x + 1) * bpp as usize];
            let c = match format {
                wgpu::TextureFormat::Rgba16Float => {
                    let r = f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
                    let g = f16_to_f32(u16::from_le_bytes([px[2], px[3]]));
                    let b = f16_to_f32(u16::from_le_bytes([px[4], px[5]]));
                    let tone = |v: f32| {
                        let v = v.max(0.0) / (1.0 + v.max(0.0));
                        (v.sqrt() * 255.0) as u8
                    };
                    Color32::from_rgb(tone(r), tone(g), tone(b))
                }
                wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => {
                    Color32::from_rgb(px[0], px[1], px[2])
                }
                // BGRA-порядок (egui-оверлей; ldr-таргеты пост-стека при
                // 8-битном sRGB-фолбэке): своп B↔R.
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
                    Color32::from_rgb(px[2], px[1], px[0])
                }
                wgpu::TextureFormat::R8Unorm => Color32::from_rgb(px[0], px[0], px[0]),
                wgpu::TextureFormat::Depth32Float => {
                    let d = f32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    let v = ((1.0 - d).clamp(0.0, 1.0) * 255.0) as u8;
                    Color32::from_rgb(v, v, v)
                }
                wgpu::TextureFormat::R32Float => {
                    let v = f32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    let v = (v.clamp(0.0, 1.0) * 255.0) as u8;
                    Color32::from_rgb(v, v, v)
                }
                // HDR-цепочка сцены (light buffer/TAA/пост) в R11G11B10:
                // Reinhard + гамма, как у RGBA16F.
                wgpu::TextureFormat::Rg11b10Ufloat => {
                    let bits = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    let (r, g, b) = r11g11b10_to_f32(bits);
                    let tone = |v: f32| {
                        let v = v.max(0.0) / (1.0 + v.max(0.0));
                        (v.sqrt() * 255.0) as u8
                    };
                    Color32::from_rgb(tone(r), tone(g), tone(b))
                }
                wgpu::TextureFormat::Rg16Float => {
                    let r = f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
                    let g = f16_to_f32(u16::from_le_bytes([px[2], px[3]]));
                    let mag = (r * r + g * g).sqrt();
                    let v = (mag.clamp(0.0, 1.0) * 255.0) as u8;
                    Color32::from_rgb(0, v, v / 2)
                }
                // RGB10A2 (GBuffer1 XYZ и ldr-таргеты пост-стека с 10-битным
                // выводом): раскладка A2B10G10R10 — R в МЛАДШИХ битах
                // (0..9), G 10..19, B 20..29, A 30..31. Топ-8-из-10 каждого
                // поля: (bits>>2, >>12, >>22). Смещение на 24 бита неверно:
                // в биты 24..31 лезут B и альфа.
                wgpu::TextureFormat::Rgb10a2Unorm => {
                    let bits = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    Color32::from_rgb(
                        ((bits >> 2) & 0xFF) as u8,
                        ((bits >> 12) & 0xFF) as u8,
                        ((bits >> 22) & 0xFF) as u8,
                    )
                }
                wgpu::TextureFormat::R32Uint => {
                    let bits = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    if bits == 0 {
                        Color32::BLACK
                    } else {
                        Color32::from_rgb(
                            (bits.wrapping_mul(2654435761) >> 24) as u8,
                            (bits.wrapping_mul(40503) >> 16) as u8,
                            (bits.wrapping_mul(2246822519) >> 24) as u8,
                        )
                    }
                }
                _ => return None,
            };
            pixels.push(c);
        }
    }
    Some(ColorImage::new(sampled_size, pixels))
}

/// Прореживание до `max_side` по большей стороне (шаг целых пикселей —
/// превью, не фильтрация).
pub fn decimate(image: ColorImage, max_side: u32) -> ColorImage {
    let [w, h] = image.size;
    let [w, h] = [w as usize, h as usize];
    let step = ((w.max(h) as f32) / max_side as f32).ceil().max(1.0) as usize;
    if step <= 1 {
        return image;
    }
    let mut pixels = Vec::with_capacity((w / step + 1) * (h / step + 1));
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            pixels.push(image.pixels[y * w + x]);
        }
    }
    ColorImage::new([(w + step - 1) / step, (h + step - 1) / step], pixels)
}

/// Обслуживание запроса миниатюры на рендер-потоке (RG-d). Copy отправляется
/// сразу, пока источник относится к нужному кадру; map и декод подбираются на
/// следующих кадрах через неблокирующий `poll(Poll)`.
pub fn service(
    gfx: &graphon_gfx::Gfx,
    renderer: &graphon_render::Renderer,
    rt: &RtPreview,
    rendered_scene: u64,
) {
    service_source(
        &gfx.device,
        &gfx.queue,
        rt,
        rendered_scene,
        renderer.frame_index().wrapping_sub(1),
        |label| renderer.readback_source(label),
    );
}

type ReadbackSource = (wgpu::Texture, wgpu::TextureFormat, (u32, u32));

fn service_source(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rt: &RtPreview,
    rendered_scene: u64,
    rendered_frame: u64,
    source: impl Fn(&str) -> Option<ReadbackSource>,
) {
    // At most one map is in flight. Paused/hidden viewers with no pending map
    // do not poll the device and never submit a preview command.
    let mut slot = rt.inflight.lock().unwrap();
    if let Some(flight) = slot.as_ref() {
        let _ = device.poll(wgpu::PollType::Poll);
        let result = flight.rx.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return;
        }
        let flight = slot.take().expect("map completed");
        drop(slot);
        let outcome = match result {
            Ok(Ok(())) => {
                // A resize can replace an allocation without changing its logical
                // label, scene, width or format. Do not publish the retired copy.
                let current = rendered_scene == flight.ticket.scene
                    && rt.mailbox.lock().unwrap().accepts(flight.ticket)
                    && source(flight.source_label)
                        .is_some_and(|(texture, ..)| texture == flight.texture);
                let image = if current {
                    flight
                        .buffer
                        .slice(..)
                        .get_mapped_range()
                        .ok()
                        .and_then(|bytes| {
                            decode_sampled(
                                flight.format,
                                flight.size,
                                flight.bytes_per_row,
                                &bytes,
                                256,
                            )
                        })
                        .ok_or("Не удалось декодировать миниатюру")
                } else {
                    Err("Ресурс изменился; ожидается новый снимок")
                };
                flight.buffer.unmap();
                image
            }
            _ => Err("Не удалось прочитать ресурс с GPU"),
        };
        rt.mailbox
            .lock()
            .unwrap()
            .publish(flight.ticket, flight.source_frame, outcome);
        return;
    }
    drop(slot);

    let Some(ticket) = rt
        .mailbox
        .lock()
        .unwrap()
        .take_due(Instant::now(), rendered_scene)
    else {
        return;
    };
    let source_label = match ticket.label {
        "taa_out" if rendered_frame.is_multiple_of(2) => "taa b",
        "taa_out" => "taa a",
        label => label,
    };
    let Some((texture, format, size)) = source(source_label) else {
        rt.mailbox.lock().unwrap().publish(
            ticket,
            rendered_frame,
            Err("Ресурс не выделен в этом кадре"),
        );
        return;
    };
    let Some(bpp) = bytes_per_pixel(format) else {
        rt.mailbox.lock().unwrap().publish(
            ticket,
            rendered_frame,
            Err("Формат ресурса не поддерживает предпросмотр"),
        );
        return;
    };
    if texture.sample_count() != 1 || !texture.usage().contains(wgpu::TextureUsages::COPY_SRC) {
        rt.mailbox.lock().unwrap().publish(
            ticket,
            rendered_frame,
            Err("Прямое чтение этого ресурса недоступно"),
        );
        return;
    }
    let bpr = bytes_per_row(size.0, bpp);
    let readback_size = u64::from(bpr) * u64::from(size.1);
    if size.0 == 0 || size.1 == 0 || readback_size > device.limits().max_buffer_size {
        rt.mailbox.lock().unwrap().publish(
            ticket,
            rendered_frame,
            Err("Размер ресурса не поддерживает предпросмотр"),
        );
        return;
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rt preview readback"),
        size: readback_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: if format == wgpu::TextureFormat::Depth32Float {
                wgpu::TextureAspect::DepthOnly
            } else {
                wgpu::TextureAspect::All
            },
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::sync_channel(1);
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.try_send(r);
    });
    *rt.inflight.lock().unwrap() = Some(Inflight {
        ticket,
        source_frame: rendered_frame,
        source_label,
        texture,
        format,
        size,
        bytes_per_row: bpr,
        buffer,
        rx,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// f16: единица, половина, отрицательное, бесконечность.
    #[test]
    fn f16_basics() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0x3800), 0.5);
        assert_eq!(f16_to_f32(0xbc00), -1.0);
        assert!(f16_to_f32(0x7c00).is_infinite());
        assert_eq!(f16_to_f32(0), 0.0);
        // Диапазон: 10.0 (0x4870 → экспонента корректна).
        let v = f16_to_f32(0x4870);
        assert!((v - 9.17).abs() < 0.5, "f16(10) ≈ {v}");
    }

    /// R11G11B10: экспонента 15 и нулевая мантисса даёт ровно 1.0;
    /// нулевой экспонента — 0.0 (денормали не нужны превью).
    #[test]
    fn r11g11b10_basics() {
        // Раскладка B10G11R11: R — младшие 11 бит, G — следующие, B — старшие.
        let one = (15u32 << 6) | (15 << 17) | (15 << 27);
        let (r, g, b) = r11g11b10_to_f32(one);
        assert!((r - 1.0).abs() < 1e-6 && (g - 1.0).abs() < 1e-6 && (b - 1.0).abs() < 1e-6);
        assert_eq!(r11g11b10_to_f32(0), (0.0, 0.0, 0.0));
        // Половина мантиссы R (32 из 64, экспонента 15): ≈ 1.5.
        let half = 32u32 | (15 << 6) | (15 << 17) | (15 << 27);
        let (r, _, _) = r11g11b10_to_f32(half);
        assert!((r - 1.5).abs() < 1e-6, "r = {r}");
    }

    /// Строки readback кратны 256: узкая текстура не разваливает декод.
    #[test]
    fn row_alignment_respected() {
        let bpr = bytes_per_row(60, 8); // 480 → 512
        assert_eq!(bpr, 512);
        // Кадр 60×2 RGBA16F: r=1,0,0 / g=0,1,0 по строкам с паддингом.
        let mut data = vec![0u8; bpr as usize * 2];
        for (y, pixel) in [(1.0f32, 0.0, 0.0), (0.0, 1.0, 0.0)].iter().enumerate() {
            let off = y * bpr as usize;
            for (x, (r, g, b)) in [(pixel.0, pixel.1, pixel.2); 60].iter().enumerate() {
                let base = off + x * 8;
                for (i, v) in [*r, *g, *b, 1.0].iter().enumerate() {
                    // f16(1.0)=0x3c00, f16(0)=0.
                    let bits = if *v == 1.0 { 0x3c00u16 } else { 0u16 };
                    data[base + i * 2..base + i * 2 + 2].copy_from_slice(&bits.to_le_bytes());
                }
            }
        }
        let img = decode(wgpu::TextureFormat::Rgba16Float, (60, 2), bpr, &data).expect("декод");
        assert_eq!(img.size, [60, 2]);
        // 1.0 → Reinhard 0.5 → гамма ≈ 0.707 → 180.
        assert_eq!(img.pixels[0], Color32::from_rgb(180, 0, 0));
        assert_eq!(img.pixels[60], Color32::from_rgb(0, 180, 0));
    }

    /// Глубина: ближе (меньше z) — светлее.
    #[test]
    fn depth_near_is_bright() {
        let mut data = Vec::new();
        for d in [0.25f32, 0.75] {
            data.extend_from_slice(&d.to_le_bytes());
        }
        let img = decode(wgpu::TextureFormat::Depth32Float, (2, 1), 8, &data).unwrap();
        let p0 = img.pixels[0];
        let p1 = img.pixels[1];
        assert!(
            p0.r() > p1.r(),
            "ближний пиксель светлее: {} vs {}",
            p0.r(),
            p1.r()
        );
        assert_eq!(p0.g(), p0.r());
        assert_eq!(p1.b(), p1.r());
    }

    /// GBuffer1 в режиме RGB10A2 XYZ декодируется (миниатюра «Конвейера»
    /// не пропадает молча при смене режима). Раскладка A2B10G10R10: R в
    /// младших битах. RG16Float живёт общей веткой velocity-формата.
    #[test]
    fn gbuffer1_rgb10a2_decodes() {
        // R=1023 (биты 0..9), G=512 (биты 10..19), B=0.
        let bits = 1023u32 | (512u32 << 10);
        let img = decode(
            wgpu::TextureFormat::Rgb10a2Unorm,
            (1, 1),
            4,
            &bits.to_le_bytes(),
        )
        .unwrap();
        assert_eq!(img.pixels[0].r(), 255);
        assert_eq!(img.pixels[0].g(), 128);
        assert_eq!(img.pixels[0].b(), 0);
        assert_eq!(bytes_per_pixel(wgpu::TextureFormat::Rgb10a2Unorm), Some(4));
    }

    /// Прореживание: 1024×2 → 256×1 (шаг 4), пиксели не переставлены.
    #[test]
    fn decimate_keeps_scale() {
        let img = ColorImage::new(
            [1024, 2],
            (0..1024 * 2)
                .map(|i| Color32::from_rgb((i % 256) as u8, 0, 0))
                .collect(),
        );
        let small = decimate(img, 256);
        assert_eq!(small.size, [256, 1]);
        assert_eq!(small.pixels[1].r(), 4);
    }

    #[test]
    fn large_material_mask_does_not_overflow_debug() {
        let img = decode(
            wgpu::TextureFormat::R32Uint,
            (1, 1),
            4,
            &u32::MAX.to_le_bytes(),
        )
        .unwrap();
        assert_eq!(img.pixels[0], Color32::from_rgb(97, 255, 122));
    }

    #[test]
    fn sparse_decode_matches_full_decimation_with_padded_rows() {
        let (w, h) = (571, 23);
        let bpr = bytes_per_row(w, 4);
        let bytes: Vec<_> = (0..bpr * h).map(|p| (p % 193) as u8).collect();
        let full = decode(wgpu::TextureFormat::Rgba8Unorm, (w, h), bpr, &bytes).unwrap();
        let expected = decimate(full, 256);
        let actual =
            decode_sampled(wgpu::TextureFormat::Rgba8Unorm, (w, h), bpr, &bytes, 256).unwrap();
        assert_eq!(actual.size, expected.size);
        assert_eq!(actual.pixels, expected.pixels);
    }
}

#[cfg(test)]
#[path = "rt_preview/gpu_tests.rs"]
mod gpu_tests;
