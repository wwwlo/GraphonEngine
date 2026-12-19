//! Two-plane foliage albedo cooked from a single straight-alpha sRGB source.
//! The serialized asset is parsed once; rendering only samples hardware formats.
use crate::tex_codec;
use graphon_render::{
    scalar_texture::ScalarTexture,
    textures::{
        GrassMode, NativeTextureFormat as F, NativeTextureMip as Mip,
        NativeTexturePayload as Payload, TextureAsset,
    },
};
use std::{collections::VecDeque, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrassFormat {
    Bc7,
    GrassGA12,
    GrassGA24,
}

#[derive(Clone)]
pub struct ReferenceMip {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub green_linear: Vec<f32>,
}

fn linear(v: u8) -> f32 {
    let x = v as f32 / 255.;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
fn srgb(x: f32) -> u8 {
    let s = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    };
    byte(s)
}
fn byte(x: f32) -> u8 {
    (255. * x.clamp(0., 1.)).round() as u8
}

// Fill alpha-zero texels from the nearest nonzero texel for colour filtering only.
// Multi-source BFS, deterministic ties, no unbounded per-texel neighbourhood searches.
fn bleed(pixels: &mut [[f32; 4]], w: usize, h: usize) {
    let mut seen: Vec<_> = pixels.iter().map(|p| p[3] > 0.).collect();
    let mut queue = VecDeque::new();
    for i in 0..pixels.len() {
        if seen[i]
            && ((i % w > 0 && !seen[i - 1])
                || (i % w + 1 < w && !seen[i + 1])
                || (i >= w && !seen[i - w])
                || (i / w + 1 < h && !seen[i + w]))
        {
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let c = pixels[i];
        let mut visit = |j: usize| {
            if !seen[j] {
                seen[j] = true;
                pixels[j][..3].copy_from_slice(&c[..3]);
                queue.push_back(j);
            }
        };
        if i % w > 0 {
            visit(i - 1)
        }
        if i % w + 1 < w {
            visit(i + 1)
        }
        if i >= w {
            visit(i - w)
        }
        if i / w + 1 < h {
            visit(i + w)
        }
    }
}

fn coverage_scale(p: &[[f32; 4]], target: f64, cut: u8) -> f32 {
    if cut == 0 {
        return 1.;
    }
    let mut hist = [0usize; 256];
    for v in p {
        hist[byte(v[3]) as usize] += 1;
    }
    let goal = target * p.len() as f64;
    let at_identity: usize = hist[cut as usize..].iter().sum();
    let mut best = ((at_identity as f64 - goal).abs(), 0f32, 1f32);
    let mut passed = 0usize;
    // At scale chosen here the lowest passing input is bin t, even after UNORM8 rounding.
    for t in (1..=256).rev() {
        if t < 256 {
            passed += hist[t]
        }
        let scale = (cut as f32 - 0.5) / (t as f32 - 0.5);
        let dist = (passed as f64 - goal).abs();
        if (dist, scale.ln().abs()) < (best.0, best.1) {
            best = (dist, scale.ln().abs(), scale);
        }
    }
    best.2
}

/// Filter straight sRGB in premultiplied *linear* light. Raw alpha is carried to
/// subsequent levels so coverage correction does not compound. NPOT edge texels
/// contribute their actual area; tiny mips can only approximate base coverage.
pub fn reference_mips(
    rgba: &[u8],
    w: u32,
    h: u32,
    cutoff: f32,
) -> Result<Vec<ReferenceMip>, String> {
    let n = (w as usize)
        .checked_mul(h as usize)
        .and_then(|x| x.checked_mul(4));
    if w == 0 || h == 0 || n != Some(rgba.len()) || !(0.0..=1.0).contains(&cutoff) {
        return Err("invalid foliage source dimensions, pixels or cutoff".into());
    }
    let lut: [f32; 256] = std::array::from_fn(|i| linear(i as u8));
    let mut p: Vec<[f32; 4]> = rgba
        .chunks_exact(4)
        .map(|v| {
            [
                lut[v[0] as usize],
                lut[v[1] as usize],
                lut[v[2] as usize],
                v[3] as f32 / 255.,
            ]
        })
        .collect();
    bleed(&mut p, w as usize, h as usize);
    let cut = (cutoff * 255.).ceil() as u8;
    let target = rgba.chunks_exact(4).filter(|v| v[3] >= cut).count() as f64 / p.len() as f64;
    let (mut w, mut h) = (w as usize, h as usize);
    let mut out = Vec::new();
    loop {
        let scale = if out.is_empty() {
            1.
        } else {
            coverage_scale(&p, target, cut)
        };
        let bytes = p
            .iter()
            .flat_map(|v| {
                [
                    srgb(v[0]),
                    srgb(v[1]),
                    srgb(v[2]),
                    byte(byte(v[3]) as f32 / 255. * scale),
                ]
            })
            .collect();
        out.push(ReferenceMip {
            width: w as u32,
            height: h as u32,
            rgba: bytes,
            green_linear: p.iter().map(|v| v[1].clamp(0., 1.)).collect(),
        });
        if w == 1 && h == 1 {
            break;
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            for x in 0..nw {
                let (x0, x1, y0, y1) = (x * w, (x + 1) * w, y * h, (y + 1) * h);
                let mut premul = [0.; 3];
                let mut straight = [0.; 3];
                let mut alpha = 0.;
                let mut total = 0.;
                for sy in y0 / nh..y1.div_ceil(nh) {
                    for sx in x0 / nw..x1.div_ceil(nw) {
                        let v = p[sy * w + sx];
                        let weight = (((sx + 1) * nw).min(x1) - (sx * nw).max(x0)) as f32
                            * (((sy + 1) * nh).min(y1) - (sy * nh).max(y0)) as f32;
                        alpha += weight * v[3];
                        total += weight;
                        for c in 0..3 {
                            premul[c] += weight * v[3] * v[c];
                            straight[c] += weight * v[c];
                        }
                    }
                }
                let rgb: [f32; 3] = std::array::from_fn(|c| {
                    if alpha > 0. {
                        premul[c] / alpha
                    } else {
                        straight[c] / total
                    }
                });
                next.push([rgb[0], rgb[1], rgb[2], alpha / total]);
            }
        }
        (w, h) = (nw, nh);
        p = next;
    }
    Ok(out)
}

fn encode_ga(m: &ReferenceMip) -> Vec<u8> {
    let mut out = Vec::new();
    for by in 0..m.height.div_ceil(4) {
        for bx in 0..m.width.div_ceil(4) {
            let mut p = [0u8; 32];
            for i in 0..16 {
                let x = (4 * bx + i % 4).min(m.width - 1);
                let y = (4 * by + i / 4).min(m.height - 1);
                let at = (y * m.width + x) as usize;
                p[i as usize * 2] = byte(m.green_linear[at]);
                p[i as usize * 2 + 1] = m.rgba[4 * at + 3];
            }
            let mut block = [0; 16];
            rustbcx::rgbcx::encode_bc5_hq(
                &mut block,
                &p,
                0,
                1,
                2,
                1,
                rustbcx::rgbcx::BC4_USE_ALL_MODES,
            );
            out.extend_from_slice(&block);
        }
    }
    out
}

// Candidate must move each stored R/B/A byte toward its reference without
// passing it. In particular every alpha cutoff has no additional false positives
// or negatives, and both linear-light and sRGB channel errors never increase.
fn between(value: u8, base: u8, target: u8) -> bool {
    (base.min(target)..=base.max(target)).contains(&value)
}

fn select_bc7_rba(m: &ReferenceMip, blocks: &mut [u8]) {
    let enc = rustbcx::bc7enc::Bc7Enc::new();
    let params = rustbcx::bc7enc::CompressBlockParams::default();
    let cols = m.width.div_ceil(4);
    for (i, dst) in blocks.chunks_exact_mut(16).enumerate() {
        let (bx, by) = (i as u32 % cols, i as u32 / cols);
        let reference: [[u8; 4]; 16] = std::array::from_fn(|j| {
            let x = (bx * 4 + j as u32 % 4).min(m.width - 1);
            let y = (by * 4 + j as u32 / 4).min(m.height - 1);
            let k = (y * m.width + x) as usize * 4;
            m.rgba[k..k + 4].try_into().unwrap()
        });
        let mut original = [[0; 4]; 16];
        rustbcx::bc7decomp::unpack_bc7((&*dst).try_into().unwrap(), &mut original);
        let meaningful = |j: usize, c: usize| c == 3 || reference[j][3] > 0;
        if !(0..16).any(|j| {
            [0, 2, 3]
                .iter()
                .any(|&c| meaningful(j, c) && reference[j][c] != original[j][c])
        }) {
            continue;
        }
        let alternate = reference.map(|[r, _, b, a]| [r, 0, b, a]);
        let mut encoded = [0; 16];
        enc.compress_block(&mut encoded, &alternate, &params);
        let mut proposal = [[0; 4]; 16];
        rustbcx::bc7decomp::unpack_bc7(&encoded, &mut proposal);
        let mut improves = false;
        if (0..16).all(|j| {
            [0, 2, 3].iter().all(|&c| {
                improves |= meaningful(j, c) && proposal[j][c] != original[j][c];
                between(proposal[j][c], original[j][c], reference[j][c])
            })
        }) && improves
        {
            dst.copy_from_slice(&encoded);
        }
    }
}

fn native(name: &str, fmt: F, srgb: bool, mips: Vec<Mip>) -> Result<TextureAsset, String> {
    TextureAsset::encoded(
        name.into(),
        Payload {
            format: fmt,
            srgb,
            mips,
        },
        crate::texture_import::decode_native,
    )
    .map_err(str::to_owned)
}

pub fn cook(
    name: &str,
    format: GrassFormat,
    mips: &[ReferenceMip],
) -> Result<TextureAsset, String> {
    let base = mips.first().ok_or("no reference mip")?;
    let (w, h) = (base.width, base.height);
    if w == 0
        || h == 0
        || w > 16384
        || h > 16384
        || w % 4 != 0
        || h % 4 != 0
        || mips.len() != (u32::BITS - w.max(h).leading_zeros()) as usize
    {
        return Err("GrassGA requires block-aligned base and full mip chain".into());
    }
    let mut primary = Vec::new();
    let mut second = Vec::new();
    for (i, m) in mips.iter().enumerate() {
        let n = (m.width as usize)
            .checked_mul(m.height as usize)
            .ok_or("pixel count overflow")?;
        if (m.width, m.height) != ((w >> i).max(1), (h >> i).max(1))
            || Some(m.rgba.len()) != n.checked_mul(4)
            || m.green_linear.len() != n
            || m.green_linear.iter().any(|g| !(0.0..=1.0).contains(g))
        {
            return Err("invalid reference mip".into());
        }
        let level = |bytes| Mip {
            width: m.width,
            height: m.height,
            bytes,
        };
        match format {
            GrassFormat::GrassGA12 => {
                let mut rb = m.rgba.clone();
                for p in rb.chunks_exact_mut(4) {
                    p[1] = 0;
                    p[3] = 255;
                }
                primary.push(level(tex_codec::encode_bc1(&rb, m.width, m.height)));
                second.push(level(encode_ga(m)));
            }
            GrassFormat::Bc7 | GrassFormat::GrassGA24 => {
                let mut blocks = tex_codec::encode_bc7(&m.rgba, m.width, m.height);
                if format == GrassFormat::GrassGA24 {
                    select_bc7_rba(m, &mut blocks);
                }
                primary.push(level(blocks));
                if format == GrassFormat::GrassGA24 {
                    second.push(level(
                        m.green_linear
                            .iter()
                            .flat_map(|g| ((g.clamp(0., 1.) * 65535.).round() as u16).to_le_bytes())
                            .collect(),
                    ));
                }
            }
        }
    }
    assemble(name, format, primary, second)
}

/// Decode for diagnostics and asset previews only. No shader-side block decoder.
pub fn decoded_mips(a: &TextureAsset) -> Result<Vec<ReferenceMip>, String> {
    let p = a.native.as_ref().ok_or("missing encoded primary")?;
    let secondary = a.grass_companion();
    let mut out = Vec::with_capacity(p.mips.len());
    for (i, m) in p.mips.iter().enumerate() {
        let (w, h) = (m.width, m.height);
        let mut rgba = match p.format {
            F::Bc1 => tex_codec::decode_bc1(&m.bytes, w, h),
            F::Bc7 => tex_codec::decode_bc67(tex_codec::GtexFormat::Bc7, &m.bytes, w, h),
            _ => return Err("unexpected foliage primary".into()),
        };
        let mut green: Vec<_> = rgba.chunks_exact(4).map(|px| linear(px[1])).collect();
        match a.grass_mode() {
            Some(GrassMode::Ga12) => {
                let s = &secondary
                    .and_then(|s| s.native.as_ref())
                    .ok_or("missing BC5")?
                    .mips[i]
                    .bytes;
                let cols = w.div_ceil(4);
                for (idx, block) in s.chunks_exact(16).enumerate() {
                    let mut pixels = [0u8; 32];
                    rustbcx::rgbcx::unpack_bc5(block.try_into().unwrap(), &mut pixels, 0, 1, 2);
                    for j in 0..16 {
                        let x = idx as u32 % cols * 4 + j % 4;
                        let y = idx as u32 / cols * 4 + j / 4;
                        if x < w && y < h {
                            let n = (y * w + x) as usize;
                            let g = pixels[j as usize * 2] as f32 / 255.;
                            green[n] = g;
                            rgba[4 * n + 1] = srgb(g);
                            rgba[4 * n + 3] = pixels[j as usize * 2 + 1];
                        }
                    }
                }
            }
            Some(GrassMode::Ga24) => {
                let s = &secondary
                    .and_then(|s| s.scalar.as_ref())
                    .ok_or("missing R16")?
                    .levels[i];
                for (idx, b) in s.chunks_exact(2).enumerate() {
                    let g = u16::from_le_bytes(b.try_into().unwrap()) as f32 / 65535.;
                    green[idx] = g;
                    rgba[4 * idx + 1] = srgb(g);
                }
            }
            None => {}
        }
        out.push(ReferenceMip {
            width: w,
            height: h,
            rgba,
            green_linear: green,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::textures::TextureLibrary;
    fn fixture() -> Vec<ReferenceMip> {
        let rgba: Vec<_> = (0..128)
            .flat_map(|i| {
                [
                    i as u8 * 2,
                    ((i * 167) % 256) as u8,
                    19,
                    if i % 3 == 0 { 0 } else { (32 + i) as u8 },
                ]
            })
            .collect();
        reference_mips(&rgba, 16, 8, 0.25).unwrap()
    }
    #[test]
    fn padding_preserves_opaque_blade_colour_without_inventing_alpha() {
        let mut pixels = [0u8; 4 * 4 * 4];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&[255, 0, 255, 0]);
        }
        pixels[..4].copy_from_slice(&[11, 170, 28, 255]);
        let m = reference_mips(&pixels, 4, 4, 0.25).unwrap();
        for l in &m {
            assert!(l.rgba.chunks_exact(4).all(|p| p[..3] == [11, 170, 28]));
        }
        assert_eq!(m[0].rgba.chunks_exact(4).filter(|p| p[3] != 0).count(), 1);
        assert!(reference_mips(&pixels, 4, 4, f32::NAN).is_err());
    }
    #[test]
    fn area_filter_keeps_npot_border_and_linear_light() {
        let pixels: Vec<_> = (0..5)
            .flat_map(|x| [0, if x == 4 { 255 } else { 0 }, 0, 255])
            .collect();
        let m = reference_mips(&pixels, 5, 1, 0.5).unwrap();
        assert!((m.last().unwrap().green_linear[0] - 0.2).abs() < 1e-6);
    }
    #[test]
    fn serialized_pair_reconstructs_real_planes_and_rejects_bad_files() {
        let src = fixture();
        let bc = cook("bc", GrassFormat::Bc7, &src).unwrap();
        for fmt in [GrassFormat::GrassGA12, GrassFormat::GrassGA24] {
            let a = cook("one", fmt, &src).unwrap();
            let bytes = to_bytes(&a).unwrap();
            let b = from_bytes("two", &bytes).unwrap();
            assert_eq!(bytes, to_bytes(&b).unwrap());
            assert!(!b.has_cpu_pixels());
            let dec = decoded_mips(&b).unwrap();
            assert_eq!(dec.len(), src.len());
            if fmt == GrassFormat::GrassGA24 {
                for ((l, d), c) in src.iter().zip(&dec).zip(decoded_mips(&bc).unwrap()) {
                    for ((refpx, px), bcpx) in l
                        .rgba
                        .chunks_exact(4)
                        .zip(d.rgba.chunks_exact(4))
                        .zip(c.rgba.chunks_exact(4))
                    {
                        for k in [0, 2, 3] {
                            assert!(between(px[k], bcpx[k], refpx[k]));
                        }
                    }
                    for (g, r) in d.green_linear.iter().zip(&l.green_linear) {
                        assert!((g - r).abs() <= 0.5 / 65535. + 1e-7);
                    }
                }
            } else {
                let p = b.native.as_ref().unwrap();
                for m in &p.mips {
                    assert!(m.bytes.chunks_exact(8).all(
                        |v| u16::from_le_bytes([v[0], v[1]]) > u16::from_le_bytes([v[2], v[3]])
                    ));
                }
                assert!(dec[0]
                    .rgba
                    .chunks_exact(4)
                    .zip(src[0].rgba.chunks_exact(4))
                    .all(|(x, y)| x[3].abs_diff(y[3]) <= 20));
            }
            assert!(from_bytes("bad", &bytes[..bytes.len() - 1]).is_err());
            let mut bad = bytes.clone();
            bad[20..24].copy_from_slice(&0u32.to_le_bytes());
            assert!(from_bytes("bad", &bad).is_err());
            let mut invalid_mode = bytes.clone();
            invalid_mode[24..28].fill(0);
            assert!(from_bytes("bad", &invalid_mode).is_err());
            let mut tail = bytes.clone();
            tail.push(1);
            assert!(from_bytes("bad", &tail).is_err());
        }
    }
    #[test]
    fn pair_reimport_retirement_and_merge_keep_the_correct_companion() {
        let m = fixture();
        let a = cook("grass", GrassFormat::GrassGA12, &m).unwrap();
        let mut lib = TextureLibrary::with_white_layer();
        let primary = lib.push_asset(a);
        let (mode, s) = lib.grass_binding(primary as usize).unwrap();
        assert_eq!(mode, GrassMode::Ga12);
        let gens = (lib.generation(primary as usize), lib.generation(s as usize));
        assert_eq!(
            lib.retire_unused(&[primary].into_iter().collect(), &Default::default()),
            0
        );
        let a = cook("grass", GrassFormat::GrassGA24, &m).unwrap();
        assert!(lib.replace_asset(primary as usize, a));
        assert_eq!(
            lib.grass_binding(primary as usize),
            Some((GrassMode::Ga24, s))
        );
        assert_ne!(gens.0, lib.generation(primary as usize));
        assert_ne!(gens.1, lib.generation(s as usize));
        assert!(!lib.replace_asset(s as usize, cook("bad", GrassFormat::Bc7, &m).unwrap()));
        let mut other = TextureLibrary::with_white_layer();
        other.push_asset(cook("extra", GrassFormat::Bc7, &m).unwrap());
        let map = other.merge_from(&lib);
        assert_eq!(
            other.grass_binding(map[primary as usize] as usize),
            Some((GrassMode::Ga24, map[s as usize]))
        );
        assert!(lib.replace_asset(
            primary as usize,
            cook("grass", GrassFormat::Bc7, &m).unwrap()
        ));
        assert!(lib.grass_binding(primary as usize).is_none());
        assert_eq!(lib.id_of("@grass-companion/grass"), None);
        assert_eq!(
            other.retire_unused(&Default::default(), &Default::default()),
            3
        );
        assert_eq!(other.len(), 2);
    }
}

const MAGIC: &[u8; 8] = b"GGRASS01";

/// Versioned, fixed-layout container. Both planes are in the same file; sizes
/// derive from dimensions/format, never from untrusted offsets/lengths.
pub fn to_bytes(asset: &TextureAsset) -> Result<Vec<u8>, String> {
    let p = asset.native.as_ref().ok_or("missing primary")?;
    let mode = asset.grass_mode().ok_or("not a GrassGA asset")?;
    let s = asset.grass_companion().ok_or("missing companion")?;
    let (w, h) = p.base_extent();
    let mut bytes = Vec::new();
    bytes.extend(MAGIC);
    for v in [
        if mode == GrassMode::Ga12 { 12u32 } else { 24 },
        w,
        h,
        p.mips.len() as u32,
    ] {
        bytes.extend(v.to_le_bytes());
    }
    for (i, m) in p.mips.iter().enumerate() {
        bytes.extend(&m.bytes);
        match mode {
            GrassMode::Ga12 => bytes.extend(&s.native.as_ref().ok_or("missing BC5")?.mips[i].bytes),
            GrassMode::Ga24 => bytes.extend(&s.scalar.as_ref().ok_or("missing R16")?.levels[i]),
        }
    }
    Ok(bytes)
}

pub fn from_bytes(name: &str, bytes: &[u8]) -> Result<TextureAsset, String> {
    if bytes.len() < 24 || &bytes[..8] != MAGIC {
        return Err("invalid GrassGA signature".into());
    }
    let u = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let format = match u(8) {
        12 => GrassFormat::GrassGA12,
        24 => GrassFormat::GrassGA24,
        _ => return Err("unknown GrassGA packing".into()),
    };
    let (w, h, n) = (u(12), u(16), u(20));
    if w == 0
        || h == 0
        || w > 16384
        || h > 16384
        || w % 4 != 0
        || h % 4 != 0
        || n != u32::BITS - w.max(h).leading_zeros()
    {
        return Err("invalid GrassGA dimensions/mip count".into());
    }
    let mut data = &bytes[24..];
    let mut primary = Vec::new();
    let mut secondary = Vec::new();
    for i in 0..n {
        let (w, h) = ((w >> i).max(1), (h >> i).max(1));
        let blocks = (w.div_ceil(4) * h.div_ceil(4)) as usize;
        let (a, b) = if format == GrassFormat::GrassGA12 {
            (blocks * 8, blocks * 16)
        } else {
            (blocks * 16, w as usize * h as usize * 2)
        };
        if data.len() < a + b {
            return Err("truncated GrassGA pair".into());
        }
        let invalid = match format {
            GrassFormat::GrassGA12 => data[..a]
                .chunks_exact(8)
                .any(|b| u16::from_le_bytes([b[0], b[1]]) <= u16::from_le_bytes([b[2], b[3]])),
            GrassFormat::GrassGA24 => data[..a].chunks_exact(16).any(|b| b[0] == 0),
            GrassFormat::Bc7 => unreachable!(),
        };
        if invalid {
            return Err("invalid GrassGA primary block mode".into());
        }
        let level = |bytes: &[u8]| Mip {
            width: w,
            height: h,
            bytes: bytes.to_vec(),
        };
        primary.push(level(&data[..a]));
        secondary.push(level(&data[a..a + b]));
        data = &data[a + b..];
    }
    if !data.is_empty() {
        return Err("unexpected bytes after GrassGA pair".into());
    }
    assemble(name, format, primary, secondary)
}

pub fn read(name: &str, path: &Path) -> Result<TextureAsset, String> {
    from_bytes(
        name,
        &std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?,
    )
}

fn assemble(
    name: &str,
    format: GrassFormat,
    primary: Vec<Mip>,
    second: Vec<Mip>,
) -> Result<TextureAsset, String> {
    let p = native(
        name,
        if format == GrassFormat::GrassGA12 {
            F::Bc1
        } else {
            F::Bc7
        },
        true,
        primary,
    )?;
    let (w, h) = p.native.as_ref().unwrap().base_extent();
    let (mode, s) = match format {
        GrassFormat::Bc7 => return Ok(p),
        GrassFormat::GrassGA12 => (GrassMode::Ga12, native("", F::Bc5, false, second)?),
        GrassFormat::GrassGA24 => (
            GrassMode::Ga24,
            TextureAsset::from_scalar(
                String::new(),
                ScalarTexture::from_r16_levels(
                    w,
                    h,
                    second.into_iter().map(|m| m.bytes).collect(),
                )?,
            ),
        ),
    };
    p.with_grass_pair(mode, s)
        .map(|p| {
            p.with_grass_preview(|asset| {
                let mut mips = decoded_mips(asset).expect("validated pair");
                let index = mips
                    .iter()
                    .position(|m| m.width.max(m.height) <= graphon_render::textures::TEXTURE_SIZE)
                    .unwrap_or(mips.len() - 1);
                let m = mips.swap_remove(index);
                let size = graphon_render::textures::TEXTURE_SIZE;
                let base = tex_codec::resize_rgba(&m.rgba, m.width, m.height, size, size, false);
                graphon_render::textures::TexturePixels::from_mips(base, &[])
            })
        })
        .map_err(str::to_owned)
}
