//! CPU-растеризатор кадра UI: дизайнерский канвас панели `.gui` рисует
//! документ без GPU (ядро renderer-agnostic; атлас и так живёт на CPU).
//! Заменяет плановый «offscreen + readback» для редактирования: 60 fps,
//! ноль GPU-пайплайна. В игре кадр по-прежнему рисует render-пасс.
//!
//! Блендинг — «over» с прямой альфой, как в шейдере пасса (premultiply
//! там же делается из той же straight-альфы тинта). MSDF-паритет с
//! `ui.wgsl`: билинейный сэмпл полей, затем median-триселект —
//! `a = clamp(0.5 + (median − 0.5)·range)`; rgb берётся из тинта (поля —
//! данные, не цвет).

use crate::batch::RenderFrame;

/// Вид на документ: out_px = design_px * scale + offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiView {
    pub scale: f32,
    pub offset: [f32; 2],
}

impl UiView {
    pub fn identity() -> Self {
        Self {
            scale: 1.0,
            offset: [0.0, 0.0],
        }
    }
}

/// Растеризовать кадр в RGBA8-буфер `out` (w×h, прямая альфа).
/// `atlas` — CPU-образ атласа ([`crate::Atlas::image`]).
pub fn rasterize(
    frame: &RenderFrame,
    atlas: &[u8],
    atlas_size: u32,
    out: &mut [u8],
    out_size: [u32; 2],
    view: UiView,
) {
    let [w, h] = out_size;
    if w == 0 || h == 0 || view.scale <= 0.0 {
        return;
    }
    debug_assert_eq!(out.len(), (w * h * 4) as usize);
    for batch in &frame.batches {
        // Scissor кадра — в пикселях viewport (design); переводим в out.
        let clip: [i32; 4] = match batch.scissor {
            Some([sx, sy, sw, sh]) => {
                let x0 = (sx as f32 * view.scale + view.offset[0]).round() as i32;
                let y0 = (sy as f32 * view.scale + view.offset[1]).round() as i32;
                let x1 = ((sx + sw) as f32 * view.scale + view.offset[0]).round() as i32;
                let y1 = ((sy + sh) as f32 * view.scale + view.offset[1]).round() as i32;
                [x0.max(0), y0.max(0), x1.min(w as i32), y1.min(h as i32)]
            }
            None => [0, 0, w as i32, h as i32],
        };
        if clip[0] >= clip[2] || clip[1] >= clip[3] {
            continue;
        }
        let idx = &frame.indices[batch.start as usize..(batch.start + batch.count) as usize];
        for tri in idx.chunks_exact(6) {
            // Два треугольника = один квад батчера (push всегда кладёт 6).
            raster_quad(
                &frame.verts[tri[0] as usize],
                &frame.verts[tri[1] as usize],
                &frame.verts[tri[5] as usize],
                atlas,
                atlas_size,
                out,
                [w, h],
                view,
                clip,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_quad(
    v00: &crate::UiVertex,
    v10: &crate::UiVertex,
    v01: &crate::UiVertex,
    atlas: &[u8],
    atlas_size: u32,
    out: &mut [u8],
    out_size: [u32; 2],
    view: UiView,
    clip: [i32; 4],
) {
    let x0f = v00.pos[0] * view.scale + view.offset[0];
    let y0f = v00.pos[1] * view.scale + view.offset[1];
    let x1f = v10.pos[0] * view.scale + view.offset[0];
    let y1f = v01.pos[1] * view.scale + view.offset[1];
    let (x0, y0) = (x0f.ceil() as i32, y0f.ceil() as i32);
    let (x1, y1) = (x1f.ceil() as i32, y1f.ceil() as i32);
    let x0 = x0.max(clip[0]);
    let y0 = y0.max(clip[1]);
    let x1 = x1.min(clip[2]);
    let y1 = y1.min(clip[3]);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let qw = x1f - x0f;
    let qh = y1f - y0f;
    if qw <= 0.0 || qh <= 0.0 {
        return;
    }
    let w = out_size[0];
    for py in y0..y1 {
        for px in x0..x1 {
            // Позиция внутри квада 0..1 (по центрам пикселей).
            let cx = px as f32 + 0.5;
            let cy = py as f32 + 0.5;
            let u = ((cx - x0f) / qw).clamp(0.0, 1.0);
            let v = ((cy - y0f) / qh).clamp(0.0, 1.0);
            let (uu, vv) = (
                v00.uv[0] + (v10.uv[0] - v00.uv[0]) * u,
                v00.uv[1] + (v01.uv[1] - v00.uv[1]) * v,
            );
            let s = sample_bilinear(atlas, atlas_size, uu, vv);
            let tint = v00.color;
            // MSDF-плашка: поля → median, rgb из тинта (паритет fs_ui).
            let (src_rgb, a) = if v00.extra[0] > 1.5 {
                // CPU raster fallback: no 3D framebuffer to blur. Show a
                // neutral tinted preview with the exact analytic round mask.
                let w = qw.max(1.0);
                let h = qh.max(1.0);
                let radius = v00.effect[0].clamp(0.0, w.min(h) * 0.5);
                let qx = (px as f32 + 0.5 - x0f - w * 0.5).abs() - (w * 0.5 - radius);
                let qy = (py as f32 + 0.5 - y0f - h * 0.5).abs() - (h * 0.5 - radius);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
                let coverage = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (0.5 - dist - v00.effect[2].clamp(0.0, 8.0)).clamp(0.0, 1.0);
                let border = (coverage - inner) * v00.effect[3].clamp(0.0, 1.0);
                let mix = tint[3].clamp(0.0, 1.0);
                let background = [0.35_f32, 0.43, 0.52];
                let rgb = std::array::from_fn(|i| {
                    let c = background[i] * (1.0 - mix) + tint[i].clamp(0.0, 1.0) * mix;
                    c * (1.0 - border) + border
                });
                (rgb, coverage)
            } else if v00.extra[0] > 0.5 {
                let m = median3(s[0] as f32, s[1] as f32, s[2] as f32) / 255.0;
                let a = ((m - 0.5) * v00.extra[1] + 0.5).clamp(0.0, 1.0) * tint[3];
                ([tint[0], tint[1], tint[2]], a)
            } else {
                let a = (s[3] as f32 / 255.0) * tint[3];
                (
                    [
                        s[0] as f32 / 255.0 * tint[0],
                        s[1] as f32 / 255.0 * tint[1],
                        s[2] as f32 / 255.0 * tint[2],
                    ],
                    a,
                )
            };
            if a <= 0.0 {
                continue;
            }
            let off = ((py as u32 * w + px as u32) * 4) as usize;
            let dst_a = out[off + 3] as f32 / 255.0;
            let out_a = a + dst_a * (1.0 - a);
            if out_a <= 0.0 {
                continue;
            }
            for ch in 0..3 {
                let src_c = src_rgb[ch];
                let dst_c = out[off + ch] as f32 / 255.0;
                let c = (src_c * a + dst_c * dst_a * (1.0 - a)) / out_a;
                out[off + ch] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            out[off + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

/// Среднее по трём каналам без сортировки (паритет median в ui.wgsl).
fn median3(a: f32, b: f32, c: f32) -> f32 {
    a.max(b.min(c)).min(b.max(c))
}

/// Билинейная выборка из атласа (UV 0..1, clamp к краю).
fn sample_bilinear(atlas: &[u8], size: u32, u: f32, v: f32) -> [u8; 4] {
    let x = (u * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0);
    let y = (v * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0);
    let x0 = x as u32;
    let y0 = y as u32;
    let x1 = (x0 + 1).min(size - 1);
    let y1 = (y0 + 1).min(size - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let px = |xx: u32, yy: u32| -> [u8; 4] {
        let o = ((yy * size + xx) * 4) as usize;
        [atlas[o], atlas[o + 1], atlas[o + 2], atlas[o + 3]]
    };
    let p00 = px(x0, y0);
    let p10 = px(x1, y0);
    let p01 = px(x0, y1);
    let p11 = px(x1, y1);
    let mut r = [0u8; 4];
    for ch in 0..4 {
        let top = p00[ch] as f32 + (p10[ch] as f32 - p00[ch] as f32) * fx;
        let bot = p01[ch] as f32 + (p11[ch] as f32 - p01[ch] as f32) * fx;
        r[ch] = (top + (bot - top) * fy).round() as u8;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::{Atlas, AtlasKey};
    use crate::batch::{BatchBuilder, RenderFrame};
    use crate::layout::UiRect;

    fn frame_of(rect: UiRect, uv: [f32; 4], color: [f32; 4]) -> RenderFrame {
        let mut b = BatchBuilder::new();
        b.push(rect, uv, color, None);
        b.build(Vec::new())
    }

    /// Квад с заливки белым пикселем тинтом (0.5, 0, 0, 1) даёт ровно его.
    #[test]
    fn flat_quad_tints_white() {
        let atlas = Atlas::new(64);
        let f = frame_of(
            UiRect {
                x: 4.0,
                y: 4.0,
                w: 8.0,
                h: 6.0,
            },
            atlas.white_uv(),
            [0.5, 0.0, 0.0, 1.0],
        );
        let mut out = vec![0u8; 16 * 16 * 4];
        rasterize(
            &f,
            atlas.image(),
            64,
            &mut out,
            [16, 16],
            UiView::identity(),
        );
        let p = &out[(5 * 16 + 6) * 4..(5 * 16 + 6) * 4 + 4];
        assert_eq!(p[0], 128, "R тинта 0.5");
        assert_eq!(p[3], 255, "альфа 1");
        // Вне квада — прозрачно.
        let p0 = &out[0..4];
        assert_eq!(p0[3], 0);
    }

    /// Полупрозрачные квады накапливаются «over».
    #[test]
    fn alpha_over_blends() {
        let atlas = Atlas::new(64);
        let mut b = BatchBuilder::new();
        let r = UiRect {
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
        };
        b.push(r, atlas.white_uv(), [1.0, 0.0, 0.0, 0.5], None);
        b.push(r, atlas.white_uv(), [0.0, 0.0, 1.0, 0.5], None);
        let f = b.build(Vec::new());
        let mut out = vec![0u8; 4 * 4 * 4];
        rasterize(&f, atlas.image(), 64, &mut out, [4, 4], UiView::identity());
        let p = &out[0..4];
        // Промежуточный проход квантуется в u8 (0.5 → 128/255), поэтому
        // итог 0.5 + 0.50196·0.5 = 0.75098 → 192, а не «чистые» 191.
        assert_eq!(p[3], 192, "0.5 + quantized(0.5)·0.5 ≈ 0.751");
        assert!(p[0] > 0 && p[2] > 0, "оба тинта смешались: {p:?}");
    }

    /// Scissor батча обрезает растр (ClipRect-цепь).
    #[test]
    fn scissor_clips_output() {
        let atlas = Atlas::new(64);
        let mut b = BatchBuilder::new();
        b.push(
            UiRect {
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
            },
            atlas.white_uv(),
            [1.0; 4],
            Some(UiRect {
                x: 2.0,
                y: 2.0,
                w: 2.0,
                h: 2.0,
            }),
        );
        let f = b.build(Vec::new());
        let mut out = vec![0u8; 8 * 8 * 4];
        rasterize(&f, atlas.image(), 64, &mut out, [8, 8], UiView::identity());
        assert_eq!(out[(3 * 8 + 3) * 4 + 3], 255, "внутри scissor");
        assert_eq!(out[(0 * 8 + 0) * 4 + 3], 0, "снаружи scissor");
        assert_eq!(out[(6 * 8 + 6) * 4 + 3], 0, "снаружи scissor");
    }

    /// Глиф-слот атласа растеризуется в положенное место (UV-маппинг).
    #[test]
    fn glyph_uv_maps_into_rect() {
        let mut atlas = Atlas::new(64);
        let rgba: Vec<u8> = (0..2 * 2 * 4)
            .map(|i| if i % 4 == 3 { 255 } else { 200 })
            .collect();
        let slot = atlas
            .glyph_slot(AtlasKey::Glyph(7), 2, 2, Some(rgba))
            .expect("слот");
        let uv = atlas.uv(&AtlasKey::Glyph(7)).unwrap();
        let f = frame_of(
            UiRect {
                x: 0.0,
                y: 0.0,
                w: 2.0,
                h: 2.0,
            },
            uv,
            [1.0; 4],
        );
        let _ = slot;
        let mut out = vec![0u8; 2 * 2 * 4];
        rasterize(&f, atlas.image(), 64, &mut out, [2, 2], UiView::identity());
        // Пиксель (0,0) и (1,0): квад пиксель-в-пиксель к текселям глифа —
        // фрагмент-центры семплят центры текселей (200, alpha 255).
        assert_eq!(out[0], 200, "цвет глифа доехал");
        assert_eq!(out[3], 255);
        assert_eq!(out[4], 200, "второй тексель глифа");
    }

    /// Вид с масштабом 2: квад 4×4 занимает 8×8 пикселей вывода.
    #[test]
    fn view_scale_doubles_output() {
        let atlas = Atlas::new(64);
        let f = frame_of(
            UiRect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
            },
            atlas.white_uv(),
            [1.0; 4],
        );
        let mut out = vec![0u8; 16 * 16 * 4];
        let view = UiView {
            scale: 2.0,
            offset: [4.0, 4.0],
        };
        rasterize(&f, atlas.image(), 64, &mut out, [16, 16], view);
        assert_eq!(out[(4 * 16 + 4) * 4 + 3], 255, "угол квада");
        assert_eq!(out[(11 * 16 + 11) * 4 + 3], 255, "дальний угол (4+4*2=12)");
        assert_eq!(out[(12 * 16 + 12) * 4 + 3], 0, "за пределами");
        assert_eq!(out[(3 * 16 + 3) * 4 + 3], 0, "до начала (offset 4)");
    }

    /// median3 — варианты перестановок и равенств.
    #[test]
    fn median3_picks_middle() {
        assert_eq!(median3(1.0, 2.0, 3.0), 2.0);
        assert_eq!(median3(3.0, 1.0, 2.0), 2.0);
        assert_eq!(median3(2.0, 3.0, 1.0), 2.0);
        assert_eq!(median3(2.0, 2.0, 5.0), 2.0);
        assert_eq!(median3(5.0, 2.0, 2.0), 2.0);
        assert_eq!(median3(0.25, 0.75, 0.5), 0.5);
    }

    /// MSDF-квад (extra.x > 0): альфа из median полей, цвет — тинт.
    /// Плашка-заглушка: поля 255 (внутрь) → a = 1; 0 (наружу) → a = 0.
    #[test]
    fn msdf_quad_uses_median_and_tint() {
        let mut atlas = Atlas::new(64);
        // Плашка 4×4: RGB=255 (median 1 → внутрь), A=255.
        let inside: Vec<u8> = (0..4 * 4 * 4).map(|i| 255).collect();
        let slot = atlas
            .glyph_slot(AtlasKey::Glyph(42), 4, 4, Some(inside))
            .expect("слот");
        let uv = atlas.uv(&AtlasKey::Glyph(42)).unwrap();
        let _ = slot;
        let mut b = BatchBuilder::new();
        b.push_extra(
            UiRect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
            },
            uv,
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 4.0],
            None,
        );
        let f = b.build(Vec::new());
        let mut out = vec![0u8; 4 * 4 * 4];
        rasterize(&f, atlas.image(), 64, &mut out, [4, 4], UiView::identity());
        // median 1: a = clamp(0.5 + 0.5·4) = 1 — ровно тинт.
        assert_eq!(out[0], 255, "R тинта");
        assert_eq!(out[1], 0, "G тинта");
        assert_eq!(out[3], 255, "альфа 1");
        // Поле 0 (наружу глифа): a = clamp(0.5 − 0.5·4) = 0.
        let outside: Vec<u8> = (0..4 * 4 * 4)
            .map(|i| if i % 4 == 3 { 255 } else { 0 })
            .collect();
        let mut atlas = Atlas::new(64);
        atlas.glyph_slot(AtlasKey::Glyph(43), 4, 4, Some(outside));
        let uv = atlas.uv(&AtlasKey::Glyph(43)).unwrap();
        let mut b = BatchBuilder::new();
        b.push_extra(
            UiRect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
            },
            uv,
            [1.0; 4],
            [1.0, 4.0],
            None,
        );
        let f = b.build(Vec::new());
        let mut out = vec![0u8; 4 * 4 * 4];
        rasterize(&f, atlas.image(), 64, &mut out, [4, 4], UiView::identity());
        assert_eq!(out[3], 0, "median 0 → прозрачно");
    }

    /// Пограничное поле median = 0.5 даёт a = 0.5 независимо от range.
    #[test]
    fn msdf_edge_gives_half_alpha() {
        let mut atlas = Atlas::new(64);
        let half: Vec<u8> = (0..4 * 4 * 4)
            .map(|i| if i % 4 == 3 { 255 } else { 128 })
            .collect();
        atlas.glyph_slot(AtlasKey::Glyph(44), 4, 4, Some(half));
        let uv = atlas.uv(&AtlasKey::Glyph(44)).unwrap();
        let mut b = BatchBuilder::new();
        b.push_extra(
            UiRect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 4.0,
            },
            uv,
            [1.0; 4],
            [1.0, 6.0],
            None,
        );
        let f = b.build(Vec::new());
        let mut out = vec![0u8; 4 * 4 * 4];
        rasterize(&f, atlas.image(), 64, &mut out, [4, 4], UiView::identity());
        // (128/255 − 0.5)·6 ≈ +0.0118 → a ≈ 0.512 → 131.
        let a = out[3];
        assert!(a >= 129 && a <= 133, "a ≈ 0.51: {a}");
    }
}
