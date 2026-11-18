//! Генератор иконки по умолчанию (Б5): процедурный 256×256 →
//! `assets/player_icon.ico` (PNG-кадр внутри ICO-контейнера). Запуск:
//! `cargo run -p graphon_app --bin icon_gen`. Результат коммитится;
//! winres (build.rs) линкует его в ресурсы exe, include_bytes в app.rs
//! ставит иконкой окна. Автор может подложить свой .ico тем же путём.

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::ExtendedColorType;

const S: u32 = 256;
const INK: (f32, f32, f32) = (232.0, 122.0, 26.0); // оранж выделения редактора

fn main() {
    let rgba = draw();
    let out = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/player_icon.ico");
    let file = std::fs::File::create(out).expect("создать ico");
    let frame = IcoFrame::as_png(&rgba, S, S, ExtendedColorType::Rgba8).expect("png-кадр иконки");
    IcoEncoder::new(file)
        .encode_images(&[frame])
        .expect("запись ico");
    // Превью рядом с exe (target/, в репозиторий не попадает) —
    // визуальная проверка генератора.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = image::save_buffer(
                dir.join("icon_preview.png"),
                &rgba,
                S,
                S,
                ExtendedColorType::Rgba8,
            );
        }
    }
    println!("иконка: {out}");
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Расстояние со знаком до скруглённого квадрата (SDF): <0 внутри.
fn rounded_rect_sdf(p: (f32, f32), half: f32, r: f32) -> f32 {
    let q = (p.0.abs() - (half - r), p.1.abs() - (half - r));
    let outside = q.0.max(0.0).hypot(q.1.max(0.0));
    outside + q.0.max(q.1).min(0.0) - r
}

fn draw() -> Vec<u8> {
    let mut buf = vec![0u8; (S * S * 4) as usize];
    let half = 120.0; // скруглённая плашка 240×240 с полями 8 px
    let c = (S as f32 / 2.0, S as f32 / 2.0);
    for y in 0..S {
        for x in 0..S {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let rel = (p.0 - c.0, p.1 - c.1);

            // Фон: вертикальный градиент тёмно-синего, мягкие края плашки.
            let bg_mask = 1.0 - smoothstep(-1.5, 1.5, rounded_rect_sdf(rel, half, 56.0));
            let t = (p.1 - (c.1 - half)) / (2.0 * half);
            let mut bg = [
                38.0 + (20.0 - 38.0) * t,
                42.0 + (23.0 - 42.0) * t,
                52.0 + (30.0 - 52.0) * t,
            ];
            // Вне плашки — прозрачно.
            bg[0] *= bg_mask;
            bg[1] *= bg_mask;
            bg[2] *= bg_mask;

            // «G»: кольцо с разрывом справа + засечка к центру.
            let r = rel.0.hypot(rel.1);
            let ang = rel.1.atan2(rel.0);
            let gap = ang.abs() < 0.38 && rel.0 > 0.0;
            let ring = smoothstep(68.0, 71.0, r) * (1.0 - smoothstep(91.0, 94.0, r));
            let ring = if gap { 0.0 } else { ring };
            let bar = ((rel.1.abs() < 6.0) && rel.0 >= 0.0 && rel.0 <= 68.0) as u8 as f32;
            let ink = ring.max(bar).min(1.0) * bg_mask;

            let col = [
                bg[0] * (1.0 - ink) + INK.0 * ink,
                bg[1] * (1.0 - ink) + INK.1 * ink,
                bg[2] * (1.0 - ink) + INK.2 * ink,
            ];

            let i = ((y * S + x) * 4) as usize;
            buf[i..i + 4].copy_from_slice(&[
                col[0].round() as u8,
                col[1].round() as u8,
                col[2].round() as u8,
                (bg_mask * 255.0).round() as u8,
            ]);
        }
    }
    buf
}
