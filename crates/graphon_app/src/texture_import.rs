//! Импорт текстур по образцу Unigine (Texture Import Guide): исходник не
//! трогается, рядом в `.runtimes` живёт runtime-файл `.gtex` (аналог
//! `.texture`), собранный по настройкам импорта — пресет каналов, тип
//! мипмапов, привод к степени двойки, BC-сжатие, «Unchanged». Пресет можно
//! задать постфиксом имени (`_alb`, `_n`, `_sh`, `_a`, …) — как в Unigine,
//! он ставится один раз при первом импорте и сохраняется в `.meta`. Смена
//! настроек устаревает конверсию (отпечаток в .meta) — «Convert To» без
//! смены uid: реимпорт пересобирает `.gtex`, ссылки живут.
//!
//! shortcut: HDR-исходники (.exr) ресайзятся и мипятся box-фильтром без
//! sharpen/blur. Высокое качество включает BC7 и BC6H для подходящих карт.

mod adjustments;
mod apply;
pub(crate) use apply::apply_import_settings;
#[cfg(test)]
mod extended_tests;
mod inspection;
pub use adjustments::TextureAdjustments;
pub(crate) use inspection::{ImportInspection, inspect_texture};

use std::path::{Path, PathBuf};

use graphon_render::hash::fnv1a;
use serde::{Deserialize, Serialize};

use crate::asset_ids::{self, MetaRecord};
use crate::tex_codec::{self, GtexFormat, GtexImage, GtexLevel, MipFilter};
use graphon_render::textures::{
    NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureAsset, TexturePixels,
};

/// Версия правил tex-конверсии: правка пайплайна (контейнер/кодеки/семантика
/// пресетов) — bump, старые `.gtex` перегенерируются по .meta.
pub const CONV_TEX_VERSION: u64 = 2;

/// Расширения источников импорта (как в Unigine: tga/jpg/png/hdr/…).
pub const SOURCE_EXTS: [&str; 7] = ["png", "jpg", "jpeg", "tga", "exr", "hdr", "ktx2"];

/// Сторона квадратной текстуры в библиотеке рендера.
const LIB_SIZE: u32 = graphon_render::textures::TEXTURE_SIZE;

// ─── Настройки импорта (живут в .meta) ──────────────────────────────────────

/// Пресет каналов (Texture Preset Unigine): задаёт цветовое пространство
/// и формат сжатия. Хранится строкой — незнакомое значение старым
/// редактором не роняет .meta (фолбэк на дефолт, как MaterialMode).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TexPreset {
    /// Цветовая карта материала: sRGB, BC1/BC3.
    #[default]
    Albedo,
    /// Диффуз: sRGB, BC1/BC3 (семантика как альбедо, постфикс `_d`).
    Diffuse,
    /// Нормаль: линейная, BC5 (XY), конвенция источника OpenGL/DirectX.
    Normal,
    /// Шейдинг (rough/metal): линейный, BC3.
    Shading,
    /// Спекуляр: линейный, BC3.
    Specular,
    /// AO: линейный, BC4 (один канал).
    Ao,
    /// Emission: sRGB, BC1/BC3.
    Emission,
    /// Parallax (высота): линейный, BC4.
    Parallax,
    /// Маска: линейный, BC4.
    Mask,
    /// Лайтмапа: линейная, BC1/BC3.
    Lightmap,
    /// HDR-карта (float): линейная, RGBA16F без сжатия.
    Hdr,
}

impl TexPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            TexPreset::Albedo => "albedo",
            TexPreset::Diffuse => "diffuse",
            TexPreset::Normal => "normal",
            TexPreset::Shading => "shading",
            TexPreset::Specular => "specular",
            TexPreset::Ao => "ao",
            TexPreset::Emission => "emission",
            TexPreset::Parallax => "parallax",
            TexPreset::Mask => "mask",
            TexPreset::Lightmap => "lightmap",
            TexPreset::Hdr => "hdr",
        }
    }

    /// Незнакомая строка (будущие пресеты старым редактором) — дефолт.
    pub fn parse(s: &str) -> Self {
        match s {
            "diffuse" => TexPreset::Diffuse,
            "normal" => TexPreset::Normal,
            "shading" => TexPreset::Shading,
            "specular" => TexPreset::Specular,
            "ao" => TexPreset::Ao,
            "emission" => TexPreset::Emission,
            "parallax" => TexPreset::Parallax,
            "mask" => TexPreset::Mask,
            "lightmap" => TexPreset::Lightmap,
            "hdr" => TexPreset::Hdr,
            _ => TexPreset::Albedo,
        }
    }

    /// Цветовое пространство пресета (sRGB — для цветных карт).
    pub fn is_srgb(self) -> bool {
        matches!(
            self,
            TexPreset::Albedo | TexPreset::Diffuse | TexPreset::Emission | TexPreset::Lightmap
        )
    }
}

/// Convention of the imported source, not a runtime sampling mode.
/// Persist through the existing invert_g flag; no second metadata field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NormalSourceConvention {
    OpenGl,
    DirectX,
}

/// Настройки импорта текстуры: читаются из `.meta` (поле `tex`), пишутся
/// панелью «Настройки импорта» браузера. Все поля — serde-default: .meta
/// старого формата остаётся валидным.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct TextureSettings {
    /// Пресет каналов (`TexPreset::as_str`).
    #[serde(default)]
    pub preset: String,
    /// «Unchanged»: без конверсии, исходные пиксели как есть (RGBA8).
    #[serde(default)]
    pub unchanged: bool,
    /// Тип мипмапов: box | point | combine | sharpen | blur.
    #[serde(default = "default_mip")]
    pub mipmap: String,
    /// Разрешение: auto (ближайшая степень двойки) | original.
    #[serde(default = "default_resolution")]
    pub resolution: String,
    /// Цветовое пространство: None — по пресету.
    #[serde(default)]
    pub srgb: Option<bool>,
    /// Legacy source convention: true = DirectX (-Y) input, false = OpenGL (+Y).
    /// Converted at import only; cooked normal data is always OpenGL (+Y).
    #[serde(default)]
    pub invert_g: bool,
    /// sRGB gamma correction мипмапов: фильтровать в линейном пространстве.
    #[serde(default = "default_true")]
    pub gamma_mips: bool,
    /// Качество сжатия: none (без сжатия) | low | normal | high.
    #[serde(default = "default_quality")]
    pub quality: String,
    #[serde(default, skip_serializing_if = "crate::texture_import::is_false")]
    pub discard_alpha: bool,
    #[serde(
        default,
        skip_serializing_if = "crate::texture_import::is_clear_padding"
    )]
    pub padding_color: [u8; 4],
    #[serde(default, skip_serializing_if = "crate::texture_import::is_zero")]
    pub lod_bias: u8,
    #[serde(
        default,
        skip_serializing_if = "crate::texture_import::is_identity_adjustments"
    )]
    pub adjustments: TextureAdjustments,
    /// Editable Blue Noise provenance embedded in the existing .meta texture settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blue_noise: Option<crate::blue_noise::Parameters>,
}

fn is_false(value: &bool) -> bool {
    !value
}
fn is_zero(value: &u8) -> bool {
    *value == 0
}
fn is_clear_padding(value: &[u8; 4]) -> bool {
    *value == [0; 4]
}
fn is_identity_adjustments(value: &TextureAdjustments) -> bool {
    *value == TextureAdjustments::default()
}

fn default_mip() -> String {
    "box".into()
}

fn default_resolution() -> String {
    "auto".into()
}

fn default_true() -> bool {
    true
}

fn default_quality() -> String {
    "normal".into()
}

impl Default for TextureSettings {
    fn default() -> Self {
        Self {
            preset: TexPreset::default().as_str().into(),
            unchanged: false,
            mipmap: default_mip(),
            resolution: default_resolution(),
            srgb: None,
            invert_g: false,
            gamma_mips: true,
            quality: default_quality(),
            discard_alpha: false,
            padding_color: [0; 4],
            lod_bias: 0,
            adjustments: TextureAdjustments::default(),
            blue_noise: None,
        }
    }
}

impl TextureSettings {
    pub fn preset(&self) -> TexPreset {
        TexPreset::parse(&self.preset)
    }

    pub(crate) fn normal_source_convention(&self) -> Option<NormalSourceConvention> {
        (self.preset() == TexPreset::Normal).then_some(if self.invert_g {
            NormalSourceConvention::DirectX
        } else {
            NormalSourceConvention::OpenGl
        })
    }

    pub(crate) fn set_normal_source_convention(&mut self, source: NormalSourceConvention) {
        if self.preset() == TexPreset::Normal {
            self.invert_g = source == NormalSourceConvention::DirectX;
        }
    }

    pub fn supports_color_adjustments(&self) -> bool {
        matches!(
            self.preset(),
            TexPreset::Albedo | TexPreset::Diffuse | TexPreset::Emission | TexPreset::Lightmap
        )
    }

    pub(crate) fn normalized(mut self) -> Self {
        self.adjustments = self.adjustments.normalized();
        self.lod_bias = self.lod_bias.min(15);
        self
    }

    pub fn mip_filter(&self) -> MipFilter {
        match self.mipmap.as_str() {
            "point" => MipFilter::Point,
            "combine" | "sharpen" => MipFilter::Sharpen,
            "blur" => MipFilter::Blur,
            _ => MipFilter::Box,
        }
    }

    /// Цветовое пространство с учётом «по пресету».
    pub fn effective_srgb(&self) -> bool {
        // Normal components are linear data, even when legacy metadata
        // explicitly requested sRGB. This also controls the material texture role.
        self.preset() != TexPreset::Normal && self.srgb.unwrap_or_else(|| self.preset().is_srgb())
    }
}

/// Отпечаток настроек: входит в свежесть конверсии — смена пресета/мипов
/// делает `.gtex` устаревшим без правки source (Convert To).
pub fn tex_settings_fingerprint(s: &TextureSettings) -> u64 {
    let mut bytes = Vec::with_capacity(12);
    bytes.extend_from_slice(s.preset.as_bytes());
    bytes.push(u8::from(s.unchanged));
    bytes.extend_from_slice(s.mipmap.as_bytes());
    bytes.extend_from_slice(s.resolution.as_bytes());
    bytes.push(match s.srgb {
        None => 2,
        Some(true) => 1,
        Some(false) => 0,
    });
    bytes.push(u8::from(s.invert_g));
    bytes.push(u8::from(s.gamma_mips));
    bytes.extend_from_slice(s.quality.as_bytes());
    // Keep correct legacy +Y/linear imports byte-for-byte fresh. Old
    // normal+sRGB imports may have gamma-filtered mips; recook only those.
    // DX sources were formerly flipped AFTER resize and padding.
    if s.preset() == TexPreset::Normal
        && (s.srgb == Some(true)
            || (s.invert_g && matches!(s.resolution.as_str(), "auto" | "pad" | "pad_square")))
    {
        bytes.extend_from_slice(b"normal-linear-boundary-v1");
    }
    // Authored masks have a native scalar runtime contract; toggling provenance changes the cache type.
    if s.blue_noise.is_some() {
        bytes.extend_from_slice(b"blue-noise-scalar-v1");
    }
    // Only invalidate imports whose high-quality codec changed.
    if matches!(
        target_format(s, false),
        GtexFormat::Bc6hUfloat | GtexFormat::Bc7
    ) {
        bytes.extend_from_slice(b"bc67-v1");
    }
    if s.discard_alpha
        || s.lod_bias != 0
        || s.padding_color != [0; 4]
        || !is_identity_adjustments(&s.adjustments)
        || s.mipmap == "none"
        || matches!(s.resolution.as_str(), "pad" | "pad_square")
        || (s.preset() == TexPreset::Hdr && s.quality == "none" && !s.unchanged)
    {
        bytes.extend(b"texture-import-extended-v1");
        bytes.push(u8::from(s.discard_alpha));
        bytes.extend(s.padding_color);
        bytes.push(s.lod_bias.min(15));
        s.adjustments.append_fingerprint(&mut bytes);
    }
    fnv1a(&bytes)
}

/// Пресет по постфиксу имени (как в Unigine: `texture_n.jpg` импортируется
/// нормалью). Длинные суффиксы проверяются раньше коротких (`_lm` перед
/// `_m`). Длинные формы — родные суффиксы экстрактора glTF (44b:
/// `<base>_normal`, `<base>_mr`, `<base>_emissive`), без них все вытянутые
/// из glTF карты импортировались бы как sRGB-альбедо.
pub fn postfix_preset(file_name: &str) -> Option<TexPreset> {
    let stem = Path::new(file_name)
        .file_stem()?
        .to_str()?
        .to_ascii_lowercase();
    let p = if stem.ends_with("_alb") || stem.ends_with("_albedo") {
        TexPreset::Albedo
    } else if stem.ends_with("_sh") {
        TexPreset::Shading
    } else if stem.ends_with("_sp") {
        TexPreset::Specular
    } else if stem.ends_with("_lm") {
        TexPreset::Lightmap
    } else if stem.ends_with("_d") {
        TexPreset::Diffuse
    } else if stem.ends_with("_normal") || stem.ends_with("_n") {
        TexPreset::Normal
    } else if stem.ends_with("_mr") {
        TexPreset::Shading
    } else if stem.ends_with("_a") {
        TexPreset::Ao
    } else if stem.ends_with("_emissive") || stem.ends_with("_e") {
        TexPreset::Emission
    } else if stem.ends_with("_p") {
        TexPreset::Parallax
    } else if stem.ends_with("_m") {
        TexPreset::Mask
    } else {
        return None;
    };
    Some(p)
}

/// Карта данных (не цвет): текстуру по ключу грузить в линейную
/// data-библиотеку (44b), когда её пресет не sRGB. Настройки читаются из
/// .meta, без неё — постфикс/дефолт (тот же выбор, что у `ensure_gtex`,
/// но без конверсии). Классификация решает и библиотеку загрузки, и знак
/// слоя в странице SG-параметров (минус = data-массив).
pub fn is_data_map(key: &str) -> bool {
    let resolved = crate::gltf::resolve_asset_path(key);
    let name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_string();
    let settings = asset_ids::read_meta(&resolved)
        .and_then(|m| m.tex)
        .unwrap_or_else(|| default_settings_for(&name, &ext));
    !settings.effective_srgb()
}

/// Настройки первого импорта: .exr/.hdr — HDR-пресет, постфикс имени — его
/// пресет, иначе альбедо.
pub fn default_settings_for(file_name: &str, ext: &str) -> TextureSettings {
    let preset = if matches!(ext.to_ascii_lowercase().as_str(), "exr" | "hdr") {
        TexPreset::Hdr
    } else {
        postfix_preset(file_name).unwrap_or_default()
    };
    TextureSettings {
        preset: preset.as_str().into(),
        ..Default::default()
    }
}

/// Настройки текстуры из .meta; нет записи — дефолт первого импорта
/// (постфикс/расширение). Запись не создаётся (чтение без побочек).
pub fn tex_settings_of(source: &Path) -> TextureSettings {
    if let Some(tex) = asset_ids::read_meta(source).and_then(|m| m.tex) {
        return tex;
    }
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    default_settings_for(name, ext)
}

// ─── Декод источников (png/jpg/tga → RGBA8, exr → RGBA f32) ────────────────

/// Пиксели источника: 8-бит для обычных карт, float для HDR (.exr).
pub enum SourcePixels {
    U8 { rgba: Vec<u8>, w: u32, h: u32 },
    F32 { rgba: Vec<f32>, w: u32, h: u32 },
}

/// Декод source-файла по расширению.
pub fn decode_source(path: &Path) -> Result<SourcePixels, String> {
    let spath = path.to_str().unwrap_or_default();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "ktx2" => Err("KTX2 is a typed scalar runtime asset, not an RGBA color image".into()),
        "png" => {
            crate::gltf::load_png_rgba(spath).map(|(rgba, w, h)| SourcePixels::U8 { rgba, w, h })
        }
        "jpg" | "jpeg" => {
            let bytes = std::fs::read(path).map_err(|e| format!("текстура {spath}: {e}"))?;
            let png = crate::gltf::jpeg_to_png(&bytes, None)
                .ok_or_else(|| format!("текстура {spath}: jpeg не декодирован"))?;
            crate::gltf::decode_png_rgba_bytes(&png).map(|(rgba, w, h)| SourcePixels::U8 {
                rgba,
                w,
                h,
            })
        }
        "tga" => {
            let bytes = std::fs::read(path).map_err(|e| format!("текстура {spath}: {e}"))?;
            decode_tga(&bytes).map(|(rgba, w, h)| SourcePixels::U8 { rgba, w, h })
        }
        "exr" => decode_exr_f32(path).map(|(rgba, w, h)| SourcePixels::F32 { rgba, w, h }),
        // Radiance RGBE (небо идёт своим путём в sky_env) — тот же HDR-контракт.
        "hdr" => decode_hdr_f32(path).map(|(rgba, w, h)| SourcePixels::F32 { rgba, w, h }),
        other => Err(format!(
            "текстура {spath}: расширение {other:?} не импортируется"
        )),
    }
}

/// Декод .exr в RGBA f32 (для HDR-пресета; небо идёт своим путём в sky_env).
fn decode_exr_f32(path: &Path) -> Result<(Vec<f32>, u32, u32), String> {
    use exr::prelude::*;
    let image = exr::prelude::read()
        .no_deep_data()
        .largest_resolution_level()
        .rgba_channels(
            |resolution, _: &RgbaChannels| -> Vec<Vec<[f32; 4]>> {
                vec![vec![[0.0f32; 4]; resolution.width()]; resolution.height()]
            },
            |pixels, position, (r, g, b, a): (f32, f32, f32, f32)| {
                pixels[position.y()][position.x()] = [r, g, b, a];
            },
        )
        .first_valid_layer()
        .all_attributes()
        .from_file(path)
        .map_err(|e| format!("{path:?}: {e}"))?;
    let rows = image.layer_data.channel_data.pixels;
    let h = rows.len() as u32;
    let w = rows.first().map_or(0, |r| r.len()) as u32;
    if w == 0 || h == 0 {
        return Err(format!("{path:?}: пустой слой .exr"));
    }
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for row in &rows {
        for px in row {
            rgba.extend_from_slice(px);
        }
    }
    Ok((rgba, w, h))
}

/// Декод .hdr (Radiance RGBE) в RGBA f32 (HDR-пресет; небо — sky_env).
fn decode_hdr_f32(path: &Path) -> Result<(Vec<f32>, u32, u32), String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("{path:?}: {e}"))?
        .decode()
        .map_err(|e| format!("{path:?}: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err(format!("{path:?}: пустой .hdr"));
    }
    let rgb = img.into_rgb32f().into_raw();
    let mut rgba = Vec::with_capacity(rgb.len() / 3 * 4);
    for px in rgb.chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 1.0]);
    }
    Ok((rgba, w, h))
}

/// Декод TGA (24/32-бит, несжатый и RLE; палитра и 16-бит — не поддержаны).
pub fn decode_tga(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if bytes.len() < 18 {
        return Err("TGA: файл короче заголовка".into());
    }
    let id_len = bytes[0] as usize;
    let cmap_type = bytes[1];
    let image_type = bytes[2];
    let w = u16::from_le_bytes([bytes[12], bytes[13]]) as u32;
    let h = u16::from_le_bytes([bytes[14], bytes[15]]) as u32;
    let bpp = bytes[16];
    let top_down = bytes[17] & 0x20 != 0;
    if w == 0 || h == 0 {
        return Err("TGA: нулевые размеры".into());
    }
    if cmap_type != 0 {
        return Err("TGA с палитрой не поддерживается".into());
    }
    let bpp_bytes = match (image_type, bpp) {
        (2, 24) | (10, 24) => 3usize,
        (2, 32) | (10, 32) => 4,
        (3, 8) | (11, 8) => 1,
        _ => return Err(format!("TGA: тип {image_type}/{bpp} бит не поддержан")),
    };
    let rle = matches!(image_type, 10 | 11);
    let mut pos = 18 + id_len;
    let count = (w * h) as usize;
    let mut raw = Vec::with_capacity(count * bpp_bytes);
    if !rle {
        let end = pos + count * bpp_bytes;
        if bytes.len() < end {
            return Err("TGA: данные обрезаны".into());
        }
        raw.extend_from_slice(&bytes[pos..end]);
    } else {
        while raw.len() < count * bpp_bytes {
            if pos >= bytes.len() {
                return Err("TGA: RLE-поток обрезан".into());
            }
            let header = bytes[pos];
            pos += 1;
            let run = (header & 0x7f) as usize + 1;
            if header & 0x80 != 0 {
                if pos + bpp_bytes > bytes.len() {
                    return Err("TGA: RLE-пиксель обрезан".into());
                }
                let px = &bytes[pos..pos + bpp_bytes];
                pos += bpp_bytes;
                for _ in 0..run {
                    raw.extend_from_slice(px);
                }
            } else {
                let end = pos + run * bpp_bytes;
                if bytes.len() < end {
                    return Err("TGA: RLE-ряд обрезан".into());
                }
                raw.extend_from_slice(&bytes[pos..end]);
                pos = end;
            }
        }
    }
    let mut rgba = vec![255u8; count * 4];
    for i in 0..count {
        let s = &raw[i * bpp_bytes..(i + 1) * bpp_bytes];
        let o = i * 4;
        match bpp_bytes {
            1 => {
                rgba[o..o + 3].copy_from_slice(&[s[0], s[0], s[0]]);
            }
            // TGA хранит BGR(A).
            3 => rgba[o..o + 3].copy_from_slice(&[s[2], s[1], s[0]]),
            _ => {
                rgba[o..o + 3].copy_from_slice(&[s[2], s[1], s[0]]);
                rgba[o + 3] = s[3];
            }
        }
    }
    if !top_down {
        // Origin снизу — переворачиваем ряды.
        let (rw, rh) = (w as usize, h as usize);
        for y in 0..rh / 2 {
            let (a, b) = (y * rw * 4, (rh - 1 - y) * rw * 4);
            for k in 0..rw * 4 {
                rgba.swap(a + k, b + k);
            }
        }
    }
    Ok((rgba, w, h))
}

// ─── Сборка .gtex ───────────────────────────────────────────────────────────

/// Формат кодирования по пресету/качеству. `has_alpha` — в уровне 0 есть
/// полупрозрачные пиксели (альбедо с альфой уходит в BC3).
fn target_format(settings: &TextureSettings, has_alpha: bool) -> GtexFormat {
    if settings.unchanged || settings.quality == "none" {
        return if !settings.unchanged && settings.preset() == TexPreset::Hdr {
            GtexFormat::Rgba16f
        } else {
            GtexFormat::Rgba8
        };
    }
    if settings.preset() == TexPreset::Hdr {
        return if settings.quality == "high" && !has_alpha {
            GtexFormat::Bc6hUfloat
        } else {
            GtexFormat::Rgba16f
        };
    }
    match settings.preset() {
        TexPreset::Normal => GtexFormat::Bc5,
        TexPreset::Ao | TexPreset::Parallax | TexPreset::Mask => GtexFormat::Bc4,
        _ if settings.quality == "high" => GtexFormat::Bc7,
        TexPreset::Shading | TexPreset::Specular => GtexFormat::Bc3,
        _ => {
            if has_alpha {
                GtexFormat::Bc3
            } else {
                GtexFormat::Bc1
            }
        }
    }
}

/// Собрать `.gtex` из source по настройкам: POT-привод, инверсия G,
/// мип-цепочка, кодирование пресетным форматом.
pub fn build_gtex(source: &Path, settings: &TextureSettings) -> Result<GtexImage, String> {
    let preset = settings.preset();
    let srgb = settings.effective_srgb();
    if settings.mipmap == "none" && settings.lod_bias != 0 {
        return Err("Для сдвига при импорте включите генерацию мипов".into());
    }
    let (mut raw_levels, _, _) = source_levels(source, settings)?;
    let bias = usize::from(settings.lod_bias.min(15)).min(raw_levels.len().saturating_sub(1));
    raw_levels.drain(..bias);
    let (w, h) = (raw_levels[0].0, raw_levels[0].1);
    let has_alpha = raw_levels.first().is_some_and(|(_, _, d)| match d {
        TexData::U8(data) => data.chunks_exact(4).any(|p| {
            if preset == TexPreset::Hdr {
                p[3] != 255
            } else {
                p[3] < 250
            }
        }),
        TexData::F32(data) => data.iter().skip(3).step_by(4).any(|a| {
            if preset == TexPreset::Hdr {
                *a != 1.0
            } else {
                *a < 0.98
            }
        }),
    });
    let mut format = target_format(settings, has_alpha);
    if format == GtexFormat::Bc6hUfloat
        && raw_levels
            .iter()
            .any(|(_, _, d)| matches!(d,TexData::F32(f) if f.iter().any(|v|*v<0.)))
    {
        format = GtexFormat::Bc6hFloat;
    }
    if (w % 4 != 0 || h % 4 != 0)
        && matches!(format, GtexFormat::Bc6hFloat | GtexFormat::Bc6hUfloat)
    {
        format = GtexFormat::Rgba16f;
    }
    if bias != 0 && (w % 4 != 0 || h % 4 != 0) && format.bytes_per_block_px().1 == 16 {
        format = if preset == TexPreset::Hdr {
            GtexFormat::Rgba16f
        } else {
            GtexFormat::Rgba8
        };
    }
    let srgb = srgb
        && !matches!(format, GtexFormat::Bc6hFloat | GtexFormat::Bc6hUfloat)
        && !(preset == TexPreset::Hdr && settings.quality == "none");
    let levels = raw_levels
        .into_iter()
        .map(|(lw, lh, data)| {
            let data = match (format, data) {
                (GtexFormat::Rgba8, TexData::U8(bytes)) => bytes,
                (GtexFormat::Rgba8, TexData::F32(f)) => f32_to_u8(&f),
                (GtexFormat::Rgba16f, TexData::F32(f)) => f32_to_f16(&f),
                (GtexFormat::Rgba16f, TexData::U8(bytes)) => u8_to_f16(&bytes),
                (GtexFormat::Bc6hUfloat | GtexFormat::Bc6hFloat, data) => {
                    let f = match data {
                        TexData::F32(f) => f,
                        TexData::U8(b) => b.into_iter().map(|v| v as f32 / 255.).collect(),
                    };
                    tex_codec::encode_bc6h(&f, lw, lh, format == GtexFormat::Bc6hFloat)
                }
                (_, data) => {
                    let bytes = match data {
                        TexData::U8(bytes) => bytes,
                        TexData::F32(f) => f32_to_u8(&f),
                    };
                    match format {
                        GtexFormat::Bc1 => tex_codec::encode_bc1(&bytes, lw, lh),
                        GtexFormat::Bc3 => tex_codec::encode_bc3(&bytes, lw, lh),
                        GtexFormat::Bc4 if settings.quality == "high" => {
                            tex_codec::encode_bc4_high(&bytes, lw, lh)
                        }
                        GtexFormat::Bc5 if settings.quality == "high" => {
                            tex_codec::encode_bc5_high(&bytes, lw, lh)
                        }
                        GtexFormat::Bc4 => tex_codec::encode_bc4(&bytes, lw, lh),
                        GtexFormat::Bc7 => tex_codec::encode_bc7(&bytes, lw, lh),
                        _ => tex_codec::encode_bc5(&bytes, lw, lh),
                    }
                }
            };
            GtexLevel {
                width: lw,
                height: lh,
                data,
            }
        })
        .collect();
    Ok(GtexImage {
        format,
        srgb,
        invert_g: preset == TexPreset::Normal && settings.invert_g,
        width: w,
        height: h,
        levels,
    })
}

/// Уровень в рабочем представлении сборки.
enum TexData {
    U8(Vec<u8>),
    F32(Vec<f32>),
}

/// Декод source в уровни (обёртка над match выше — U8/F32 источники).
fn source_levels(
    source: &Path,
    settings: &TextureSettings,
) -> Result<(Vec<(u32, u32, TexData)>, u32, u32), String> {
    let preset = settings.preset();
    let srgb = settings.effective_srgb();
    match decode_source(source)? {
        SourcePixels::U8 { rgba, w, h } => {
            let (levels, w, h) = prepare_u8(rgba, w, h, settings, preset, srgb)?;
            Ok((
                levels
                    .into_iter()
                    .map(|(w, h, d)| (w, h, TexData::U8(d)))
                    .collect(),
                w,
                h,
            ))
        }
        SourcePixels::F32 { rgba, w, h } => {
            if preset == TexPreset::Hdr {
                let (levels, w, h) = prepare_f32(rgba, w, h, settings)?;
                Ok((
                    levels
                        .into_iter()
                        .map(|(w, h, d)| (w, h, TexData::F32(d)))
                        .collect(),
                    w,
                    h,
                ))
            } else {
                let (levels, w, h) = prepare_u8(f32_to_u8(&rgba), w, h, settings, preset, srgb)?;
                Ok((
                    levels
                        .into_iter()
                        .map(|(w, h, d)| (w, h, TexData::U8(d)))
                        .collect(),
                    w,
                    h,
                ))
            }
        }
    }
}

fn prepare_u8(
    mut rgba: Vec<u8>,
    mut w: u32,
    mut h: u32,
    settings: &TextureSettings,
    preset: TexPreset,
    srgb: bool,
) -> Result<(Vec<(u32, u32, Vec<u8>)>, u32, u32), String> {
    // Source-only conversion, before filtering or generating runtime texels.
    // Padding colors are already expressed in the cooked (+Y) convention.
    if preset == TexPreset::Normal && settings.invert_g {
        for px in rgba.chunks_exact_mut(4) {
            px[1] = 255 - px[1];
        }
    }
    settings
        .adjustments
        .apply_rgba8(&mut rgba, settings.supports_color_adjustments(), srgb);
    if settings.resolution == "auto" && (!w.is_power_of_two() || !h.is_power_of_two()) {
        let (tw, th) = (tex_codec::closest_pot(w), tex_codec::closest_pot(h));
        rgba = tex_codec::resize_rgba(&rgba, w, h, tw, th, srgb);
        w = tw;
        h = th;
    }
    if let Some((tw, th)) = padding_extent(w, h, &settings.resolution)? {
        rgba = pad_pixels(&rgba, w, h, tw, th, settings.padding_color);
        (w, h) = (tw, th);
    }
    if settings.discard_alpha {
        rgba.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }
    let mips = if settings.mipmap == "none" {
        Vec::new()
    } else {
        tex_codec::generate_mips(
            &rgba,
            w,
            h,
            settings.mip_filter(),
            srgb && settings.gamma_mips,
        )
    };
    Ok((std::iter::once((w, h, rgba)).chain(mips).collect(), w, h))
}

fn prepare_f32(
    mut rgba: Vec<f32>,
    mut w: u32,
    mut h: u32,
    settings: &TextureSettings,
) -> Result<(Vec<(u32, u32, Vec<f32>)>, u32, u32), String> {
    let a = settings.adjustments.normalized();
    if a.adjusts_alpha() {
        rgba.iter_mut()
            .skip(3)
            .step_by(4)
            .for_each(|v| *v = a.remap_alpha(*v));
    }
    if settings.resolution == "auto" && (!w.is_power_of_two() || !h.is_power_of_two()) {
        let (tw, th) = (tex_codec::closest_pot(w), tex_codec::closest_pot(h));
        rgba = resize_f32(&rgba, w, h, tw, th);
        w = tw;
        h = th;
    }
    if let Some((tw, th)) = padding_extent(w, h, &settings.resolution)? {
        rgba = pad_pixels(
            &rgba,
            w,
            h,
            tw,
            th,
            settings.padding_color.map(|x| f32::from(x) / 255.0),
        );
        (w, h) = (tw, th);
    }
    if settings.discard_alpha {
        rgba.iter_mut().skip(3).step_by(4).for_each(|a| *a = 1.0);
    }
    if settings.mipmap == "none" {
        return Ok((vec![(w, h, rgba)], w, h));
    }
    let mut levels = vec![(w, h, rgba.clone())];
    let mut cur = (w, h, rgba);
    while cur.0 > 1 || cur.1 > 1 {
        let (nw, nh) = ((cur.0 / 2).max(1), (cur.1 / 2).max(1));
        let down = box_f32(&cur.2, cur.0, cur.1, nw, nh);
        levels.push((nw, nh, down.clone()));
        cur = (nw, nh, down);
    }
    Ok((levels, w, h))
}

fn padding_extent(w: u32, h: u32, mode: &str) -> Result<Option<(u32, u32)>, String> {
    if !matches!(mode, "pad" | "pad_square") {
        return Ok(None);
    }
    let dims = (w.checked_next_power_of_two(), h.checked_next_power_of_two());
    let (Some(mut tw), Some(mut th)) = dims else {
        return Err("Размер холста слишком велик".into());
    };
    if mode == "pad_square" {
        (tw, th) = (tw.max(th), tw.max(th));
    }
    if (tw, th) == (w, h) {
        return Ok(None);
    }
    if u64::from(tw) * u64::from(th) > 8192u64 * 8192 {
        return Err("Размер холста превышает бюджет в 64 мегапикселя".into());
    }
    Ok(Some((tw, th)))
}

fn pad_pixels<T: Copy>(src: &[T], w: u32, h: u32, tw: u32, th: u32, padding: [T; 4]) -> Vec<T> {
    let mut dst = padding.repeat(tw as usize * th as usize);
    let (stride, pitch) = (w as usize * 4, tw as usize * 4);
    for (row, padded) in src
        .chunks_exact(stride)
        .zip(dst.chunks_exact_mut(pitch))
        .take(h as usize)
    {
        padded[..stride].copy_from_slice(row);
    }
    dst
}

fn box_f32(src: &[f32], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<f32> {
    let mut out = vec![0f32; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            for k in 0..4 {
                let mut acc = 0f32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let sx = (x * 2 + dx).min(sw - 1);
                        let sy = (y * 2 + dy).min(sh - 1);
                        acc += src[((sy * sw + sx) * 4 + k) as usize];
                    }
                }
                out[((y * dw + x) * 4 + k) as usize] = acc * 0.25;
            }
        }
    }
    out
}

fn f32_to_u8(src: &[f32]) -> Vec<u8> {
    src.iter()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect()
}

fn u8_to_f16(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 2);
    for v in src {
        out.extend_from_slice(&tex_codec::f16_bits_from_f32(*v as f32 / 255.0).to_le_bytes());
    }
    out
}

fn f32_to_f16(src: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 2);
    for v in src {
        out.extend_from_slice(&tex_codec::f16_bits_from_f32(*v).to_le_bytes());
    }
    out
}

/// Ресемплинг f32 (HDR): вниз area-average, вверх билинейный, без гаммы.
fn resize_f32(src: &[f32], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<f32> {
    let mut out = vec![0f32; (dw * dh * 4) as usize];
    if sw == dw && sh == dh {
        out.copy_from_slice(src);
        return out;
    }
    for dy in 0..dh {
        for dx in 0..dw {
            if dw < sw || dh < sh {
                let x0 = (dx as u64 * sw as u64) / dw as u64;
                let x1 = ((dx as u64 + 1) * sw as u64) / dw as u64;
                let y0 = (dy as u64 * sh as u64) / dh as u64;
                let y1 = ((dy as u64 + 1) * sh as u64) / dh as u64;
                let mut acc = [0f32; 4];
                let mut n = 0u32;
                for y in y0..y1.max(y0 + 1) {
                    for x in x0..x1.max(x0 + 1) {
                        let i = ((y * sw as u64 + x) * 4) as usize;
                        for k in 0..4 {
                            acc[k] += src[i + k];
                        }
                        n += 1;
                    }
                }
                let o = ((dy * dw + dx) * 4) as usize;
                for k in 0..4 {
                    out[o + k] = acc[k] / n as f32;
                }
            } else {
                let gx = dx as f32 * (sw as f32 - 1.0) / (dw as f32 - 1.0).max(1.0);
                let gy = dy as f32 * (sh as f32 - 1.0) / (dh as f32 - 1.0).max(1.0);
                let (x0, y0) = (gx.floor() as u32, gy.floor() as u32);
                let (fx, fy) = (gx - x0 as f32, gy - y0 as f32);
                let get = |x: u32, y: u32, k: usize| -> f32 {
                    let i = ((y.min(sh - 1) * sw + x.min(sw - 1)) * 4) as usize + k;
                    src[i]
                };
                let o = ((dy * dw + dx) * 4) as usize;
                for k in 0..4 {
                    out[o + k] = get(x0, y0, k) * (1.0 - fx) * (1.0 - fy)
                        + get(x0 + 1, y0, k) * fx * (1.0 - fy)
                        + get(x0, y0 + 1, k) * (1.0 - fx) * fy
                        + get(x0 + 1, y0 + 1, k) * fx * fy;
                }
            }
        }
    }
    out
}

// ─── Пайплайн: .meta + .gtex ────────────────────────────────────────────────

/// Путь runtime-текстуры: `<папка source>/.runtimes/<2 hex uid>/<uid>.gtex`
/// (та же схема, что у .gem/.glb).
pub fn runtime_gtex_path(source: &Path, uid: u64) -> PathBuf {
    let dir = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(asset_ids::RUNTIMES_DIR)
        .join(format!("{:02x}", (uid >> 56) as u8));
    dir.join(format!("{uid:016x}.gtex"))
}

/// Свежа ли конверсия: хэш source совпадает, отпечаток настроек и версия
/// конвертера те же, файл на диске есть.
pub fn tex_runtime_fresh(meta: &MetaRecord, settings: &TextureSettings, gtex: &Path) -> bool {
    meta.hash.is_some()
        && meta.runtime_hash == meta.hash
        && meta.runtime_settings == Some(tex_settings_fingerprint(settings))
        && cooked_header(gtex).is_some_and(|header| {
            header.current()
                && (meta.runtime_tex == Some(CONV_TEX_VERSION)
                    || (meta.runtime_tex == Some(1) && header.legacy_compatible()))
        })
}

pub(crate) fn imported_texture_overridden(root: &Path, rel: &str) -> bool {
    texture_is_shadowed(root, rel, crate::asset_mounts::active().as_deref())
}

fn texture_is_shadowed(
    root: &Path,
    rel: &str,
    mounts: Option<&crate::asset_mounts::AssetMounts>,
) -> bool {
    mounts.is_some_and(|table| {
        table.is_mod_file(rel)
            || table.resolve_rel(rel).is_some_and(|winner| {
                winner.canonicalize().is_ok_and(|winner| {
                    root.join(rel).canonicalize().ok().as_ref() != Some(&winner)
                })
            })
    })
}

pub(crate) fn texture_import_target(root: &Path, rel: &str) -> Result<PathBuf, String> {
    texture_import_target_in(root, rel, crate::asset_mounts::active().as_deref())
}

fn texture_import_target_in(
    root: &Path,
    rel: &str,
    mounts: Option<&crate::asset_mounts::AssetMounts>,
) -> Result<PathBuf, String> {
    if texture_is_shadowed(root, rel, mounts) {
        return Err("Активное монтирование перекрывает источник: реимпорт недоступен".into());
    }
    let path = root.join(rel);
    let valid_rel = crate::asset_mounts::normalize_rel(rel).is_some();
    let in_root = path
        .canonicalize()
        .ok()
        .zip(root.canonicalize().ok())
        .is_some_and(|(source, root)| source.starts_with(root));
    if !valid_rel || !in_root || !path.is_file() {
        return Err("Источник должен находиться в базовом каталоге ассетов".into());
    }
    Ok(path)
}

pub(crate) fn texture_import_editable(source: &Path, settings: &TextureSettings) -> bool {
    source
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| SOURCE_EXTS.iter().any(|e| e.eq_ignore_ascii_case(ext)))
        && !scalar_source(source, settings)
}

fn scalar_source(source: &Path, settings: &TextureSettings) -> bool {
    if source
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ktx2"))
    {
        return true;
    }
    source
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("png"))
        && {
            // Keep authored R8 masks linear and native; unrelated gray PNG8 retains its existing import policy. Legacy grayscale PNG16 needs no sidecar.
            use std::io::Read;
            let mut header = [0u8; 26];
            std::fs::File::open(source)
                .and_then(|mut f| f.read_exact(&mut header))
                .is_ok()
                && &header[..8] == b"\x89PNG\r\n\x1a\n"
                && (header[24] == 16 || (header[24] == 8 && settings.blue_noise.is_some()))
                && header[25] == 0
        }
}
fn cook_scalar_png(source: &Path) -> Result<Vec<u8>, String> {
    let file = std::io::BufReader::new(std::fs::File::open(source).map_err(|e| e.to_string())?);
    let mut dec = png::Decoder::new(file);
    dec.set_transformations(png::Transformations::IDENTITY);
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let mut raw = vec![0; reader.output_buffer_size().ok_or("PNG is too large")?];
    let info = reader.next_frame(&mut raw).map_err(|e| e.to_string())?;
    if info.color_type != png::ColorType::Grayscale {
        return Err("Expected grayscale PNG".into());
    }
    let bpp = match info.bit_depth {
        png::BitDepth::Eight => 1,
        png::BitDepth::Sixteen => 2,
        _ => return Err("Expected R8 or R16 PNG".into()),
    };
    raw.truncate(info.buffer_size());
    if bpp == 2 {
        for x in raw.chunks_exact_mut(2) {
            x.swap(0, 1);
        }
    }
    crate::blue_noise::codec::encode_scalar_ktx2(info.width, info.height, 0, bpp, &raw)
}
#[derive(Clone, Copy)]
enum CookedHeader {
    NativeKtx2,
    Graphon { version: u32, format: GtexFormat },
}

impl CookedHeader {
    fn current(self) -> bool {
        match self {
            Self::NativeKtx2 => true,
            Self::Graphon { version, format } => version == format.container_version(),
        }
    }

    fn legacy_compatible(self) -> bool {
        matches!(self, Self::NativeKtx2 | Self::Graphon { version: 1, .. })
    }
}

/// A shipping build may have only UID + runtime, not the original import settings.
/// Classify the actual payload; KTX2 is authored separately from our BC encoder.
fn cooked_header(path: &Path) -> Option<CookedHeader> {
    use std::io::Read;
    let mut h = [0; 12];
    std::fs::File::open(path).ok()?.read_exact(&mut h).ok()?;
    if &h == graphon_render::scalar_texture::KTX2 {
        return Some(CookedHeader::NativeKtx2);
    }
    if &h[..4] != b"GTEX" {
        return None;
    }
    Some(CookedHeader::Graphon {
        version: u32::from_le_bytes(h[4..8].try_into().ok()?),
        format: GtexFormat::from_u32(u32::from_le_bytes(h[8..12].try_into().ok()?))?,
    })
}

fn scalar_runtime(path: &Path) -> bool {
    matches!(cooked_header(path), Some(CookedHeader::NativeKtx2))
}

pub(crate) fn current_cooked_header(path: &Path) -> bool {
    cooked_header(path).is_some_and(CookedHeader::current)
}

fn cooked_path(resolved: &Path) -> Result<PathBuf, String> {
    if resolved.is_file() {
        return ensure_gtex(resolved);
    }
    let uid = asset_ids::global_uid_of(resolved)
        .or_else(|| asset_ids::read_meta(resolved).map(|m| m.uid))
        .ok_or_else(|| format!("{resolved:?}: missing texture UID"))?;
    let path = runtime_gtex_path(resolved, uid);
    if !current_cooked_header(&path) {
        return Err(format!(
            "{path:?}: missing, obsolete or invalid texture cache; reimport the original {resolved:?} and rebuild the package"
        ));
    }
    Ok(path)
}
enum GraphImage {
    Scalar(graphon_render::scalar_texture::ScalarTexture),
    Typed(graphon_render::graph_texture::GraphTexture),
}
impl GraphImage {
    fn decode(b: &[u8]) -> Result<Self, String> {
        use graphon_render::{graph_texture::GraphTexture, scalar_texture::ScalarTexture};
        if GraphTexture::uses_typed_provider(b) {
            GraphTexture::from_ktx2(b).map(Self::Typed)
        } else {
            ScalarTexture::from_ktx2(b).map(Self::Scalar)
        }
    }
    fn read(path: &Path) -> Result<Self, String> {
        Self::decode(&std::fs::read(path).map_err(|e| e.to_string())?)
    }
    fn preview(self) -> (Vec<u8>, u32, u32, Vec<(u32, u32, Vec<u8>)>) {
        match self {
            Self::Scalar(a) => (a.preview_rgba8(), a.width, a.height, Vec::new()),
            Self::Typed(a) => (a.preview_rgba8(), a.size.width, a.size.height, Vec::new()),
        }
    }
    fn into_asset(self, key: String) -> TextureAsset {
        match self {
            Self::Scalar(data) => TextureAsset::from_scalar(key, data),
            Self::Typed(data) => TextureAsset::from_graph_texture(key, data),
        }
    }
}
/// Гарантировать свежий `.gtex` для source: .meta (uid/настройки/отпечаток
/// конверсии) + конверсия при устаревании. Возвращает путь runtime-файла.
pub fn ensure_gtex(source: &Path) -> Result<PathBuf, String> {
    let refresh = asset_ids::refresh_meta(source, asset_ids::MetaKind::Texture)
        .ok_or_else(|| format!("{source:?}: .meta не записан"))?;
    let record = refresh.record;
    let file_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_string();
    let settings = record
        .tex
        .clone()
        .unwrap_or_else(|| default_settings_for(&file_name, &ext));
    if record.tex.is_none() {
        // Первый импорт: пресет постфикса фиксируется в .meta (как Unigine).
        asset_ids::set_tex_settings(source, &settings);
    }
    let gtex = runtime_gtex_path(source, record.uid);
    let scalar = scalar_source(source, &settings);
    if scalar && settings.preset() == TexPreset::Normal && settings.invert_g {
        // Direct KTX2/R8/R16 assets keep their typed, authored texels. The
        // image importer cannot apply a normal-source conversion to them.
        return Err("Direct native texture: provide OpenGL (+Y) texels before import; invert_g is unavailable".into());
    }
    if record.hash.is_some()
        && tex_runtime_fresh(&record, &settings, &gtex)
        && (!scalar || scalar_runtime(&gtex))
    {
        return Ok(gtex);
    }
    if let Some(parent) = gtex.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{parent:?}: {e}"))?;
    }
    // Publish complete payloads only: concurrent readers never see a partially
    // written v2 file. Runtime metadata is updated only after the rename.
    static NEXT_COOK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stage = gtex.with_extension(format!(
        "cook-{}-{}.tmp",
        std::process::id(),
        NEXT_COOK.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let write = || -> Result<(), String> {
        if scalar {
            let bytes = if ext.eq_ignore_ascii_case("ktx2") {
                std::fs::read(source).map_err(|e| e.to_string())?
            } else {
                cook_scalar_png(source)?
            };
            GraphImage::decode(&bytes)?;
            std::fs::write(&stage, bytes).map_err(|e| e.to_string())?;
        } else {
            tex_codec::write_gtex(&stage, &build_gtex(source, &settings)?)?;
        }
        std::fs::rename(&stage, &gtex).map_err(|e| format!("{gtex:?}: {e}"))
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&stage);
        return Err(e);
    }
    if !asset_ids::set_tex_runtime(
        source,
        record.hash.unwrap_or(0),
        tex_settings_fingerprint(&settings),
        CONV_TEX_VERSION,
    ) {
        return Err(format!(
            "{source:?}: could not persist runtime texture provenance"
        ));
    }
    Ok(gtex)
}

/// Декод уровня `.gtex` в RGBA8 (BC-блоки/16f → байты библиотеки).
pub fn decode_level_rgba8(format: GtexFormat, level: &GtexLevel) -> Vec<u8> {
    decode_pixels(format, level.width, level.height, &level.data)
}

fn decode_pixels(format: GtexFormat, w: u32, h: u32, bytes: &[u8]) -> Vec<u8> {
    match format {
        GtexFormat::Rgba8 => {
            let mut data = bytes.to_vec();
            data.resize((w * h * 4) as usize, 255);
            data
        }
        GtexFormat::Rgba16f => tex_codec::decode_rgba16f_to_rgba8(bytes, w, h),
        GtexFormat::Bc1 => tex_codec::decode_bc1(bytes, w, h),
        GtexFormat::Bc3 => tex_codec::decode_bc3(bytes, w, h),
        GtexFormat::Bc4 => tex_codec::decode_bc4(bytes, w, h),
        GtexFormat::Bc5 => tex_codec::decode_bc5(bytes, w, h),
        GtexFormat::Bc6hFloat | GtexFormat::Bc6hUfloat | GtexFormat::Bc7 => {
            tex_codec::decode_bc67(format, bytes, w, h)
        }
    }
}

/// Загрузка текстуры для библиотеки рендера: `.gtex` декодируется в базовый
/// уровень ≤ 512² (апскейл до LIB_SIZE², как прежде) + мип-цепочка.
/// Цепочка берётся из `.gtex` (фильтры настроек импорта), когда уровни
/// точно половинятся от 512²; иначе библиотека догенерирует box'ом.
/// Возвращает (rgba, w, h, мипы ниже base).
pub fn load_texture_for_library(
    key: &str,
) -> Result<(Vec<u8>, u32, u32, Vec<(u32, u32, Vec<u8>)>), String> {
    load_texture_at(&crate::gltf::resolve_asset_path(key))
}

/// То же по уже разрешённому пути (реимпорт вотчером: файл может лежать
/// вне assets/ — песочницы тестов).
pub fn load_texture_at(
    resolved: &Path,
) -> Result<(Vec<u8>, u32, u32, Vec<(u32, u32, Vec<u8>)>), String> {
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "ggrass" {
        let asset = crate::grass_ga::read("", resolved)?;
        let mut mips = crate::grass_ga::decoded_mips(&asset)?.into_iter();
        let base = mips.next().ok_or("empty GrassGA texture")?;
        return Ok((
            base.rgba,
            base.width,
            base.height,
            mips.map(|m| (m.width, m.height, m.rgba)).collect(),
        ));
    }
    if !SOURCE_EXTS.contains(&ext.as_str()) {
        // Нестандартный путь (процедурные и пр.) — как прежде, PNG-only.
        return crate::gltf::load_png_rgba(&resolved.to_string_lossy())
            .map(|(rgba, w, h)| (rgba, w, h, Vec::new()));
    }
    let p = cooked_path(resolved)?;
    if scalar_runtime(&p) {
        return Ok(GraphImage::read(&p)?.preview());
    }
    Ok(decode_for_library(
        &tex_codec::read_gtex(&p).ok_or("invalid .gtex")?,
    ))
}

/// Готов ли существующий runtime `.gtex` к чтению без пересборки и записи
/// `.meta`. Нужен фоновым декодерам: единственный писатель конверсии остаётся
/// на главном потоке.
pub fn texture_runtime_ready(resolved: &Path) -> bool {
    if resolved
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ggrass"))
    {
        return true;
    }
    if !resolved.is_file() {
        return cooked_path(resolved).is_ok();
    }
    runtime_settings(resolved).is_some_and(|(record, settings, gtex)| {
        record.hash.is_some()
            && tex_runtime_fresh(&record, &settings, &gtex)
            && (!scalar_source(resolved, &settings) || scalar_runtime(&gtex))
    })
}

/// Read-only вариант загрузки для фоновых миниатюр. В отличие от
/// [`load_texture_at`], никогда не вызывает `ensure_gtex`: устаревший runtime
/// возвращает ошибку, а главный поток выполняет обычный импорт.
pub fn load_texture_at_runtime(
    resolved: &Path,
) -> Result<(Vec<u8>, u32, u32, Vec<(u32, u32, Vec<u8>)>), String> {
    if resolved
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ggrass"))
        || !resolved.is_file()
    {
        return load_texture_at(resolved);
    }
    let (record, settings, gtex_path) =
        runtime_settings(resolved).ok_or_else(|| format!("{resolved:?}: .meta отсутствует"))?;
    if record.hash.is_none()
        || !tex_runtime_fresh(&record, &settings, &gtex_path)
        || (scalar_source(resolved, &settings) && !scalar_runtime(&gtex_path))
    {
        return Err(format!("{resolved:?}: runtime .gtex требует пересборки"));
    }
    if scalar_runtime(&gtex_path) {
        return Ok(GraphImage::read(&gtex_path)?.preview());
    }
    let image = tex_codec::read_gtex(&gtex_path).ok_or("invalid .gtex")?;
    Ok(decode_for_library(&image))
}

fn runtime_settings(resolved: &Path) -> Option<(asset_ids::MetaRecord, TextureSettings, PathBuf)> {
    let record = asset_ids::read_meta(resolved)?;
    let file_name = resolved.file_name()?.to_str()?.to_string();
    let ext = resolved.extension()?.to_str()?.to_string();
    let settings = record
        .tex
        .clone()
        .unwrap_or_else(|| default_settings_for(&file_name, &ext));
    let gtex = runtime_gtex_path(resolved, record.uid);
    Some((record, settings, gtex))
}

/// Read-only proof that a source-less material 2D texture can reload on a new
/// process. Never call ensure_gtex: migration preflight must not write metadata
/// or regenerate a cache even if a source appears during the check.
pub(crate) fn has_persistent_material_runtime_2d(key: &str, resolved: &Path) -> bool {
    let extension = resolved
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !SOURCE_EXTS.contains(&extension.as_str()) {
        return false;
    }
    let Some(uid) = asset_ids::global_uid_of(resolved)
        .or_else(|| asset_ids::read_meta(resolved).map(|meta| meta.uid))
    else {
        return false;
    };
    let path = runtime_gtex_path(resolved, uid);
    let asset = if scalar_runtime(&path) {
        GraphImage::read(&path).map(|image| image.into_asset(key.into()))
    } else {
        tex_codec::read_gtex(&path)
            .ok_or_else(|| "invalid .gtex".to_string())
            .and_then(|image| asset_from_image(key, image))
    };
    asset.is_ok_and(|asset| asset.is_material_texture_2d())
}

pub fn load_material_asset(key: &str) -> Result<TextureAsset, String> {
    load_material_asset_at(key, &crate::gltf::resolve_asset_path(key))
}

pub fn load_material_asset_at(key: &str, resolved: &Path) -> Result<TextureAsset, String> {
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "ggrass" {
        return crate::grass_ga::read(key, resolved);
    }
    if !SOURCE_EXTS.contains(&ext.as_str()) {
        let (rgba, w, h, _) = load_texture_at(resolved)?;
        return Ok(TextureAsset::from_rgba(key.into(), &rgba, w, h));
    }
    let p = cooked_path(resolved)?;
    if scalar_runtime(&p) {
        return Ok(GraphImage::read(&p)?.into_asset(key.into()));
    }
    asset_from_image(key, tex_codec::read_gtex(&p).ok_or("invalid .gtex")?)
}

fn asset_from_image(key: &str, image: GtexImage) -> Result<TextureAsset, String> {
    // Unaligned BC bases cannot be allocated by wgpu. Keep the CPU route
    // for legacy imports using original (non-block-aligned) resolution.
    if image.format.bytes_per_block_px().1 == 16 && (image.width % 4 != 0 || image.height % 4 != 0)
    {
        let (rgba, w, h, _) = decode_for_library(&image);
        return Ok(TextureAsset::from_rgba(key.into(), &rgba, w, h));
    }
    let format = match image.format {
        GtexFormat::Rgba8 => NativeTextureFormat::Rgba8,
        GtexFormat::Rgba16f => NativeTextureFormat::Rgba16Float,
        GtexFormat::Bc1 => NativeTextureFormat::Bc1,
        GtexFormat::Bc3 => NativeTextureFormat::Bc3,
        GtexFormat::Bc4 => NativeTextureFormat::Bc4,
        GtexFormat::Bc5 => NativeTextureFormat::Bc5,
        GtexFormat::Bc6hFloat => NativeTextureFormat::Bc6hFloat,
        GtexFormat::Bc6hUfloat => NativeTextureFormat::Bc6hUfloat,
        GtexFormat::Bc7 => NativeTextureFormat::Bc7,
    };
    let native = NativeTexturePayload {
        format,
        srgb: image.srgb,
        mips: image
            .levels
            .into_iter()
            .map(|mip| NativeTextureMip {
                width: mip.width,
                height: mip.height,
                bytes: mip.data,
            })
            .collect(),
    };
    TextureAsset::encoded(key.into(), native, decode_native)
        .map(|asset| asset.with_hdr_fallback(decode_hdr_payload))
        .map_err(|e| format!("{key}: {e}"))
}

fn decode_hdr_payload(payload: &NativeTexturePayload) -> NativeTexturePayload {
    let signed = payload.format == NativeTextureFormat::Bc6hFloat;
    let mips = payload
        .mips
        .iter()
        .map(|m| {
            let mut bytes = vec![0; m.width as usize * m.height as usize * 8];
            let cols = m.width.div_ceil(4);
            for (index, block) in m.bytes.chunks_exact(16).enumerate() {
                let rgb = rustbcx::bc6h::unpack_bc6h_half(block.try_into().unwrap(), signed);
                for (i, [r, g, b]) in rgb.into_iter().enumerate() {
                    let x = index as u32 % cols * 4 + i as u32 % 4;
                    let y = index as u32 / cols * 4 + i as u32 / 4;
                    if x < m.width && y < m.height {
                        let offset = ((y * m.width + x) * 8) as usize;
                        for (dst, channel) in bytes[offset..offset + 8]
                            .chunks_exact_mut(2)
                            .zip([r, g, b, 0x3c00])
                        {
                            dst.copy_from_slice(&channel.to_le_bytes());
                        }
                    }
                }
            }
            NativeTextureMip {
                width: m.width,
                height: m.height,
                bytes,
            }
        })
        .collect();
    NativeTexturePayload {
        format: NativeTextureFormat::Rgba16Float,
        srgb: false,
        mips,
    }
}

pub(crate) fn decode_native(payload: &NativeTexturePayload) -> TexturePixels {
    let format = match payload.format {
        NativeTextureFormat::Rgba8 => GtexFormat::Rgba8,
        NativeTextureFormat::Rgba16Float => GtexFormat::Rgba16f,
        NativeTextureFormat::Bc1 => GtexFormat::Bc1,
        NativeTextureFormat::Bc3 => GtexFormat::Bc3,
        NativeTextureFormat::Bc4 => GtexFormat::Bc4,
        NativeTextureFormat::Bc5 => GtexFormat::Bc5,
        NativeTextureFormat::Bc6hUfloat => GtexFormat::Bc6hUfloat,
        NativeTextureFormat::Bc6hFloat => GtexFormat::Bc6hFloat,
        NativeTextureFormat::Bc7 => GtexFormat::Bc7,
    };
    let (rgba, _, _, mips) = decode_chain(
        format,
        payload
            .mips
            .iter()
            .map(|m| (m.width, m.height, m.bytes.as_slice())),
    );
    TexturePixels::from_mips(rgba, &mips)
}

fn decode_for_library(image: &GtexImage) -> (Vec<u8>, u32, u32, Vec<(u32, u32, Vec<u8>)>) {
    decode_chain(
        image.format,
        image
            .levels
            .iter()
            .map(|m| (m.width, m.height, m.data.as_slice())),
    )
}

fn decode_chain<'a>(
    format: GtexFormat,
    mut levels: impl Iterator<Item = (u32, u32, &'a [u8])>,
) -> (Vec<u8>, u32, u32, Vec<(u32, u32, Vec<u8>)>) {
    let mut level = levels.next().expect("validated GTEX has a base level");
    while level.0.max(level.1) > LIB_SIZE {
        let Some(next) = levels.next() else { break };
        level = next;
    }
    let (w, h, bytes) = level;
    let base = decode_pixels(format, w, h, bytes);
    if w != LIB_SIZE || h != LIB_SIZE {
        return (
            tex_codec::resize_rgba(&base, w, h, LIB_SIZE, LIB_SIZE, false),
            LIB_SIZE,
            LIB_SIZE,
            Vec::new(),
        );
    }
    let mips = levels
        .map(|(w, h, bytes)| (w, h, decode_pixels(format, w, h, bytes)))
        .collect();
    (base, LIB_SIZE, LIB_SIZE, mips)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_png(tmp: &Path, name: &str, rgba: &[u8], w: u32, h: u32) -> PathBuf {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        {
            let mut writer = enc.write_header().expect("заголовок");
            writer.write_image_data(rgba).expect("пиксели");
        }
        let path = tmp.join(name);
        std::fs::write(&path, out).unwrap();
        path
    }

    #[test]
    fn legacy_bc_cache_reimport_rejects_source_less_and_replaces_resident_generation() {
        let tmp = std::env::temp_dir().join(format!("legacy-bc-reimport-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let name = "fixture_normal.png";
        let source = write_png(&tmp, name, &[149, 107, 249, 255].repeat(64), 8, 8);
        let settings = TextureSettings {
            preset: "normal".into(),
            quality: "normal".into(),
            resolution: "original".into(),
            ..Default::default()
        };
        let asset = apply_import_settings(&source, name, &settings).unwrap();
        let original = asset_ids::read_meta(&source).unwrap();
        let applied = original.tex.clone().unwrap();
        let path = runtime_gtex_path(&source, original.uid);
        let fresh = std::fs::read(&path).unwrap();
        assert_eq!(&fresh[4..8], &2u32.to_le_bytes());
        let mut world = crate::world::World::new();
        std::sync::Arc::make_mut(&mut world.textures_data).set_graph_asset(asset);
        let layer = world.textures_data.id_of(name).unwrap() as usize;
        let old_gen = world.textures_data.generation(layer);

        let mut old = fresh.clone();
        old[4..8].copy_from_slice(&1u32.to_le_bytes());
        old[44..52].fill(0xff);
        std::fs::write(&path, old).unwrap();
        // Metadata alone must not bless an obsolete or replaced file.
        assert!(!tex_runtime_fresh(&original, &applied, &path));
        assert!(asset_ids::set_tex_runtime(
            &source,
            original.hash.unwrap(),
            tex_settings_fingerprint(&applied),
            1
        ));
        assert!(!texture_runtime_ready(&source));
        assert!(load_texture_at_runtime(&source).is_err());
        let saved = source.with_extension("hidden");
        std::fs::rename(&source, &saved).unwrap();
        assert!(!texture_runtime_ready(&source));
        assert!(load_material_asset_at(name, &source).is_err());
        assert!(load_texture_at_runtime(&source).is_err());
        assert!(!has_persistent_material_runtime_2d(name, &source));
        std::fs::rename(saved, &source).unwrap();

        world.reimport_texture(&tmp, name, &source).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), fresh);
        let rec = asset_ids::read_meta(&source).unwrap();
        assert_eq!(rec.uid, original.uid);
        assert_eq!(rec.runtime_tex, Some(CONV_TEX_VERSION));
        assert_eq!(rec.runtime_settings, original.runtime_settings);
        assert!(tex_runtime_fresh(&rec, &applied, &path));
        let generation = world.textures_data.generation(layer);
        assert_ne!(generation, old_gen);
        world.reimport_texture(&tmp, name, &source).unwrap();
        assert_eq!(generation, world.textures_data.generation(layer));
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn bc_quality_setting_selects_native_encoder_for_every_mip() {
        let tmp = std::env::temp_dir().join(format!("bc-quality-mips-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let pixels: Vec<_> = (0..256)
            .flat_map(|i| {
                [
                    ((i * 11 + i / 7 * 3) % 173 + 32) as u8,
                    if i % 19 == 0 {
                        0
                    } else {
                        (100 + i * 7 % 21) as u8
                    },
                    249,
                    255,
                ]
            })
            .collect();
        let path = write_png(&tmp, "fixture.png", &pixels, 16, 16);
        for (preset, format) in [("mask", GtexFormat::Bc4), ("normal", GtexFormat::Bc5)] {
            let settings = TextureSettings {
                preset: preset.into(),
                resolution: "original".into(),
                quality: "none".into(),
                ..Default::default()
            };
            let raw = build_gtex(&path, &settings).unwrap();
            let fast = TextureSettings {
                quality: "normal".into(),
                ..settings.clone()
            };
            let high = TextureSettings {
                quality: "high".into(),
                ..settings
            };
            assert_ne!(
                tex_settings_fingerprint(&fast),
                tex_settings_fingerprint(&high)
            );
            let (fast, high) = (
                build_gtex(&path, &fast).unwrap(),
                build_gtex(&path, &high).unwrap(),
            );
            assert_eq!(fast.format, format);
            assert_eq!(high.format, format);
            assert_eq!(high.levels.len(), raw.levels.len());
            assert_ne!(fast.levels[0].data, high.levels[0].data);
            for ((f, h), r) in fast.levels.iter().zip(&high.levels).zip(&raw.levels) {
                let (normal, quality) = if format == GtexFormat::Bc4 {
                    (
                        tex_codec::encode_bc4(&r.data, r.width, r.height),
                        tex_codec::encode_bc4_high(&r.data, r.width, r.height),
                    )
                } else {
                    (
                        tex_codec::encode_bc5(&r.data, r.width, r.height),
                        tex_codec::encode_bc5_high(&r.data, r.width, r.height),
                    )
                };
                assert_eq!(f.data, normal);
                assert_eq!(h.data, quality);
            }
        }
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn normal_import_linear_gl_dx_equivalence() {
        let tmp = std::env::temp_dir().join(format!("normal_gl_dx_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // Unequal signed X and Y, opposing Y signs and nontrivial alpha.
        let gl = [153u8, 217, 214, 200];
        let gl2 = [166u8, 64, 230, 120];
        let mut pixels = Vec::new();
        for y in 0..8 {
            for x in 0..8 {
                pixels.extend_from_slice(if (x + y) % 2 == 0 { &gl } else { &gl2 });
            }
        }
        let mut dx = pixels.clone();
        dx.iter_mut().skip(1).step_by(4).for_each(|g| *g = 255 - *g);
        let gl = write_png(&tmp, "gl_normal.png", &pixels, 8, 8);
        let dx = write_png(&tmp, "dx_normal.png", &dx, 8, 8);
        for (quality, unchanged) in [("none", false), ("normal", false), ("normal", true)] {
            let settings = TextureSettings {
                preset: "normal".into(),
                resolution: "original".into(),
                quality: quality.into(),
                unchanged,
                srgb: Some(true),
                gamma_mips: true,
                ..Default::default()
            };
            assert!(
                !settings.effective_srgb(),
                "normal semantics must override invalid sRGB metadata"
            );
            let a = build_gtex(&gl, &settings).unwrap();
            let b = build_gtex(
                &dx,
                &TextureSettings {
                    invert_g: true,
                    ..settings.clone()
                },
            )
            .unwrap();
            assert!(!a.srgb && !b.srgb);
            assert!(!a.invert_g && b.invert_g);
            assert_eq!(a.levels.len(), 4);
            for (i, (a, b)) in a.levels.iter().zip(b.levels.iter()).enumerate() {
                assert_eq!(
                    a.data, b.data,
                    "mip {i}: source convention converts exactly once"
                );
            }
        }
        for mipmap in ["point", "blur", "sharpen", "combine", "none"] {
            let settings = TextureSettings {
                preset: "normal".into(),
                resolution: "original".into(),
                mipmap: mipmap.into(),
                quality: "none".into(),
                srgb: Some(true),
                ..Default::default()
            };
            let a = build_gtex(&gl, &settings).unwrap();
            let b = build_gtex(
                &dx,
                &TextureSettings {
                    invert_g: true,
                    ..settings.clone()
                },
            )
            .unwrap();
            let c = build_gtex(
                &gl,
                &TextureSettings {
                    srgb: Some(false),
                    ..settings
                },
            )
            .unwrap();
            assert_eq!(a.levels.len(), b.levels.len());
            assert!(
                a.levels.iter().zip(b.levels).all(|(a, b)| a.data == b.data),
                "{mipmap}"
            );
            assert!(
                a.levels.iter().zip(c.levels).all(|(a, c)| a.data == c.data),
                "{mipmap} gamma disabled"
            );
        }
        // Correct linear signed average G: (217+64)/2 = 140.5, not a gamma mean.
        let linear = build_gtex(
            &gl,
            &TextureSettings {
                preset: "normal".into(),
                srgb: Some(true),
                quality: "none".into(),
                resolution: "original".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(&linear.levels[1].data[..4], &[160, 141, 222, 160]);
        // A non-normal color retains the explicit color-space flag and never
        // changes its pixels because of the legacy invert_g flag.
        let color = TextureSettings {
            preset: "albedo".into(),
            quality: "none".into(),
            mipmap: "none".into(),
            ..Default::default()
        };
        let raw = build_gtex(
            &gl,
            &TextureSettings {
                invert_g: true,
                ..color.clone()
            },
        )
        .unwrap();
        assert!(raw.srgb && !raw.invert_g);
        assert_eq!(raw.levels[0].data, pixels);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn normal_reimport_preserves_uid_and_invalidates_only_bad_legacy_keys() {
        use graphon_render::textures::TextureLibrary;
        let old_key = |s: &TextureSettings| {
            let mut b = Vec::new();
            b.extend_from_slice(s.preset.as_bytes());
            b.push(u8::from(s.unchanged));
            b.extend_from_slice(s.mipmap.as_bytes());
            b.extend_from_slice(s.resolution.as_bytes());
            b.push(match s.srgb {
                None => 2,
                Some(true) => 1,
                Some(false) => 0,
            });
            b.push(u8::from(s.invert_g));
            b.push(u8::from(s.gamma_mips));
            b.extend_from_slice(s.quality.as_bytes());
            fnv1a(&b)
        };
        let settings = TextureSettings {
            preset: "normal".into(),
            resolution: "original".into(),
            quality: "none".into(),
            ..Default::default()
        };
        assert_eq!(tex_settings_fingerprint(&settings), old_key(&settings));
        let bad = TextureSettings {
            srgb: Some(true),
            ..settings.clone()
        };
        assert_ne!(tex_settings_fingerprint(&bad), old_key(&bad));
        let tmp = std::env::temp_dir().join(format!("normal_reload_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let source = write_png(
            &tmp,
            "fixture_normal.png",
            &[153, 217, 214, 255].repeat(64),
            8,
            8,
        );
        let runtime = ensure_gtex(&source).unwrap();
        assert!(asset_ids::set_tex_settings(&source, &bad));
        // Simulate a cooked legacy file with the old fingerprint and bad metadata.
        let mut cooked = build_gtex(&source, &settings).unwrap();
        cooked.srgb = true;
        tex_codec::write_gtex(&runtime, &cooked).unwrap();
        let rec = asset_ids::read_meta(&source).unwrap();
        asset_ids::set_tex_runtime(&source, rec.hash.unwrap(), old_key(&bad), CONV_TEX_VERSION);
        assert!(!tex_runtime_fresh(
            &asset_ids::read_meta(&source).unwrap(),
            &bad,
            &runtime
        ));
        let same = ensure_gtex(&source).unwrap();
        assert_eq!(same, runtime);
        assert!(!tex_codec::read_gtex(&same).unwrap().srgb);
        let mut lib = TextureLibrary::with_white_layer();
        let id = lib.push_asset(load_material_asset_at("fixture", &source).unwrap());
        let generation = lib.generation(id as usize);
        // Same source, changed source convention: rebuild once from source,
        // never apply a flip to already cooked GTEX.
        let dx = TextureSettings {
            invert_g: true,
            ..bad
        };
        assert!(asset_ids::set_tex_settings(&source, &dx));
        assert_eq!(ensure_gtex(&source).unwrap(), same);
        assert!(lib.replace_asset(
            id as usize,
            load_material_asset_at("fixture", &source).unwrap()
        ));
        assert_ne!(lib.generation(id as usize), generation);
        assert_eq!(asset_ids::read_meta(&source).unwrap().uid, rec.uid);
        let new = tex_codec::read_gtex(&runtime).unwrap();
        assert_eq!(&new.levels[0].data[..4], &[153, 38, 214, 255]);
        let raw = std::fs::read(&runtime).unwrap();
        ensure_gtex(&source).unwrap();
        assert_eq!(std::fs::read(&runtime).unwrap(), raw);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn normal_dx_converts_before_resize_and_padding() {
        let tmp = std::env::temp_dir().join(format!("normal_resize_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let gl = [133, 214, 220, 200, 163, 71, 225, 230, 174, 197, 195, 255].repeat(3);
        let mut dx = gl.clone();
        dx.iter_mut().skip(1).step_by(4).for_each(|g| *g = 255 - *g);
        let gl = write_png(&tmp, "gl.png", &gl, 3, 3);
        let dx = write_png(&tmp, "dx.png", &dx, 3, 3);
        for resolution in ["auto", "pad", "pad_square"] {
            let settings = TextureSettings {
                preset: "normal".into(),
                quality: "none".into(),
                resolution: resolution.into(),
                padding_color: [128, 128, 255, 0],
                ..Default::default()
            };
            let a = build_gtex(&gl, &settings).unwrap();
            let b = build_gtex(
                &dx,
                &TextureSettings {
                    invert_g: true,
                    ..settings
                },
            )
            .unwrap();
            assert_eq!(a.levels.len(), b.levels.len());
            assert!(
                a.levels.iter().zip(b.levels).all(|(a, b)| a.data == b.data),
                "{resolution}"
            );
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn direct_typed_image_normal_naming_keeps_raw_texels() {
        let tmp =
            std::env::temp_dir().join(format!("normal_typed_identity_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // Scalar KTX2 is a raw typed image, not an ordinary RGB normal map.
        // Its filename or preset alone must not block passthrough.
        let source = tmp.join("height_normal.ktx2");
        let raw =
            crate::blue_noise::codec::encode_scalar_ktx2(4, 4, 0, 1, &(0..16).collect::<Vec<u8>>())
                .unwrap();
        std::fs::write(&source, &raw).unwrap();
        let runtime = ensure_gtex(&source).unwrap();
        assert_eq!(std::fs::read(&runtime).unwrap(), raw);
        let mut settings = tex_settings_of(&source);
        assert_eq!(settings.preset(), TexPreset::Normal);
        settings.invert_g = true;
        assert!(asset_ids::set_tex_settings(&source, &settings));
        assert!(
            ensure_gtex(&source)
                .unwrap_err()
                .contains("invert_g is unavailable")
        );
        assert_eq!(std::fs::read(&runtime).unwrap(), raw);
        assert_eq!(std::fs::read(&source).unwrap(), raw);
        std::fs::remove_dir_all(&tmp).ok();
    }

    fn high_quality_images(tmp: &Path) -> [GtexImage; 2] {
        let png = write_png(tmp, "test.png", &[255, 0, 0, 128].repeat(64), 8, 8);
        let hdr = tmp.join("test.hdr");
        image::codecs::hdr::HdrEncoder::new(std::fs::File::create(&hdr).unwrap())
            .encode(&[image::Rgb([4.0, 2.0, 0.5]); 64], 8, 8)
            .unwrap();
        let settings = TextureSettings {
            quality: "high".into(),
            ..Default::default()
        };
        let color = build_gtex(&png, &settings).unwrap();
        let hdr = build_gtex(
            &hdr,
            &TextureSettings {
                preset: "hdr".into(),
                ..settings
            },
        )
        .unwrap();
        assert_eq!(color.format, GtexFormat::Bc7);
        assert_eq!(hdr.format, GtexFormat::Bc6hUfloat);
        [color, hdr]
    }

    #[test]
    fn native_high_quality_roundtrip_merge_and_reload() {
        use graphon_render::textures::TextureLibrary;
        let tmp = std::env::temp_dir().join(format!("gtex67_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let [color, hdr] = high_quality_images(&tmp);
        let path = tmp.join("color.gtex");
        tex_codec::write_gtex(&path, &color).unwrap();
        let mut library = TextureLibrary::with_white_layer();
        let asset = asset_from_image("color", tex_codec::read_gtex(&path).unwrap()).unwrap();
        assert!(!asset.has_cpu_pixels());
        assert_eq!(
            asset.native.as_ref().unwrap().mips[0].bytes,
            color.levels[0].data
        );
        let id = library.push_asset(asset) as usize;
        let mut merged = TextureLibrary::with_white_layer();
        let other = merged.merge_from(&library)[id] as usize;
        assert!(!library.asset(id).has_cpu_pixels());
        assert!(merged.asset(other).rgba[3].abs_diff(128) <= 2);
        assert!(library.asset(id).has_cpu_pixels());
        let generation = library.generation(id);
        tex_codec::write_gtex(&path, &hdr).unwrap();
        assert!(library.replace_asset(
            id,
            asset_from_image("color", tex_codec::read_gtex(&path).unwrap()).unwrap()
        ));
        assert_ne!(generation, library.generation(id));
        assert!(!library.asset(id).has_cpu_pixels());
        let decoded = decode_hdr_payload(library.asset(id).native.as_ref().unwrap());
        decoded.validate().unwrap();
        let red = tex_codec::f16_from_bits(u16::from_le_bytes(
            decoded.mips[0].bytes[..2].try_into().unwrap(),
        ));
        assert!((red - 4.).abs() < 0.2);
        assert_eq!(library.asset(id).rgba[3], 255);
        assert!(merged.asset(other).rgba[3].abs_diff(128) <= 2);
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn native_signed_hdr_preserves_negative_values() {
        let bytes = tex_codec::encode_bc6h(&[-2., 4., 0.5, 1.].repeat(16), 4, 4, true);
        let pixel = rustbcx::bc6h::unpack_bc6h_float(bytes.as_slice().try_into().unwrap(), true)[0];
        assert!((pixel[0] + 2.).abs() < 0.2 && (pixel[1] - 4.).abs() < 0.2);
        assert_eq!(
            GtexFormat::from_u32(GtexFormat::Bc6hFloat.as_u32()),
            Some(GtexFormat::Bc6hFloat)
        );
    }

    #[test]
    #[ignore = "requires hardware GPU with BC"]
    fn native_bc67_gpu() {
        use graphon_render::resources::{
            TextureRole, physical_texture_pools::PhysicalTexturePools,
        };
        use graphon_render::textures::TextureLibrary;
        let tmp = std::env::temp_dir().join(format!("gtex_gpu_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let mut library = TextureLibrary::with_white_layer();
        for (i, image) in high_quality_images(&tmp).into_iter().enumerate() {
            library.push_asset(asset_from_image(&i.to_string(), image).unwrap());
        }
        let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            },
        ))
        .unwrap();
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        for bc in [true, false] {
            let (device, queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    required_features: if bc {
                        wgpu::Features::TEXTURE_COMPRESSION_BC
                    } else {
                        wgpu::Features::empty()
                    },
                    required_limits: graphon_gfx::desktop_limits(&adapter),
                    ..Default::default()
                }))
                .unwrap();
            let mut pools = PhysicalTexturePools::default();
            let data = TextureLibrary::with_white_layer();
            assert_eq!(
                pools
                    .sync(&device, &queue, &library, &data)
                    .uploaded_textures,
                2
            );
            assert_eq!(
                pools.sync(&device, &queue, &library, &data).uploaded_bytes,
                0
            );
            let color = pools.location(TextureRole::Color, 2).unwrap();
            let hdr = pools.location(TextureRole::Color, 3).unwrap();
            assert_eq!(
                color.format,
                if bc {
                    wgpu::TextureFormat::Bc7RgbaUnormSrgb
                } else {
                    wgpu::TextureFormat::Rgba8UnormSrgb
                }
            );
            assert_eq!(
                hdr.format,
                if bc {
                    wgpu::TextureFormat::Bc6hRgbUfloat
                } else {
                    wgpu::TextureFormat::Rgba16Float
                }
            );
            assert_eq!(library.asset(2).has_cpu_pixels(), !bc);
            assert!(!library.asset(3).has_cpu_pixels());
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    r#"
                @group(0) @binding(0) var color: texture_2d_array<f32>;
                @group(0) @binding(1) var hdr: texture_2d_array<f32>;
                @group(0) @binding(2) var<storage, read_write> result: array<vec4f,2>;
                @compute @workgroup_size(8,8)
                fn sample_blocks(@builtin(global_invocation_id) id:vec3u) {
                    if (id.x==0u && id.y==0u) {
                        result[0]=textureLoad(color,vec2i(0),0,0);
                        result[1]=textureLoad(hdr,vec2i(0),0,3);
                    }
                }
            "#
                    .into(),
                ),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("sample_blocks"),
                compilation_options: Default::default(),
                cache: None,
            });
            let buffer = |usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: 32,
                    usage,
                    mapped_at_creation: false,
                })
            };
            let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
            let readback = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            pools.view(color.pool).unwrap(),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(pools.view(hdr.pool).unwrap()),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: output.as_entire_binding(),
                    },
                ],
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 32);
            queue.submit([encoder.finish()]);
            let slice = readback.slice(..);
            slice.map_async(wgpu::MapMode::Read, |result| result.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let values: Vec<_> = slice
                .get_mapped_range()
                .unwrap()
                .chunks_exact(4)
                .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
                .collect();
            eprintln!("BC enabled={bc}, samples={values:?}");
            assert!(values[0] > 0.95 && (values[3] - 0.5).abs() < 0.03);
            assert!((values[4] - 4.).abs() < 0.2);
        }
        std::fs::remove_dir_all(tmp).unwrap();
    }

    fn red_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0u8; (w * h * 4) as usize];
        for px in v.chunks_exact_mut(4) {
            px.copy_from_slice(&[255, 0, 0, 255]);
        }
        v
    }

    /// Постфикс-пресеты Unigine: _alb/_n/_sh/_a/_lm (длинные раньше коротких).
    #[test]
    fn postfix_presets() {
        assert_eq!(postfix_preset("wall_alb.png"), Some(TexPreset::Albedo));
        assert_eq!(postfix_preset("wall_n.jpg"), Some(TexPreset::Normal));
        assert_eq!(postfix_preset("wall_sh.tga"), Some(TexPreset::Shading));
        assert_eq!(postfix_preset("wall_a.png"), Some(TexPreset::Ao));
        assert_eq!(postfix_preset("bake_lm.png"), Some(TexPreset::Lightmap));
        assert_eq!(postfix_preset("brick.png"), None, "без постфикса — дефолт");
        // Длинные формы — суффиксы экстрактора glTF (44b); регистр не важен.
        assert_eq!(
            postfix_preset("texture_0_normal.png"),
            Some(TexPreset::Normal)
        );
        assert_eq!(postfix_preset("Bark_Albedo.png"), Some(TexPreset::Albedo));
        assert_eq!(postfix_preset("tile_MR.png"), Some(TexPreset::Shading));
        assert_eq!(
            postfix_preset("lamp_emissive.png"),
            Some(TexPreset::Emission)
        );
    }

    /// Дефолт первого импорта: exr → HDR, постфикс — его пресет, иначе альбедо.
    #[test]
    fn default_settings_by_name() {
        assert_eq!(
            default_settings_for("x_n.png", "png").preset(),
            TexPreset::Normal
        );
        assert_eq!(
            default_settings_for("sky.exr", "exr").preset(),
            TexPreset::Hdr
        );
        assert_eq!(
            default_settings_for("brick.png", "png").preset(),
            TexPreset::Albedo
        );
    }

    /// Формат кодирования: пресеты задают BC-формат, альфа уводит в BC3,
    /// unchanged/«none» — несжатые пиксели.
    #[test]
    fn target_formats() {
        let albedo = TextureSettings::default();
        assert_eq!(target_format(&albedo, false), GtexFormat::Bc1);
        assert_eq!(target_format(&albedo, true), GtexFormat::Bc3);
        let normal = TextureSettings {
            preset: "normal".into(),
            ..Default::default()
        };
        assert_eq!(target_format(&normal, false), GtexFormat::Bc5);
        let ao = TextureSettings {
            preset: "ao".into(),
            ..Default::default()
        };
        assert_eq!(target_format(&ao, false), GtexFormat::Bc4);
        let unchanged = TextureSettings {
            unchanged: true,
            ..Default::default()
        };
        assert_eq!(target_format(&unchanged, true), GtexFormat::Rgba8);
    }

    /// ensure_gtex: конверсия создаётся, свежий повтор не пересобирает,
    /// смена настроек делает .gtex устаревшим (Convert To).
    #[test]
    fn ensure_gtex_fresh_and_stale() {
        let tmp = std::env::temp_dir().join(format!("teximp_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = write_png(&tmp, "brick_alb.png", &red_rgba(16, 16), 16, 16);

        let gtex = ensure_gtex(&path).expect("конверсия");
        assert!(gtex.exists());
        // Постфикс _alb зафиксирован в .meta при первом импорте.
        assert_eq!(tex_settings_of(&path).preset(), TexPreset::Albedo);

        let meta1 = asset_ids::read_meta(&path).unwrap();
        let st = tex_settings_of(&path);
        assert!(tex_runtime_fresh(&meta1, &st, &gtex), "свежая конверсия");
        let mtime1 = std::fs::metadata(&gtex).unwrap().modified().unwrap();

        let again = ensure_gtex(&path).expect("повтор");
        assert_eq!(again, gtex);
        assert_eq!(
            std::fs::metadata(&gtex).unwrap().modified().unwrap(),
            mtime1,
            "свежий .gtex не пересобирается"
        );

        // Convert To: смена пресета устаревает конверсию, uid прежний.
        let mut other = st.clone();
        other.preset = "normal".into();
        assert!(asset_ids::set_tex_settings(&path, &other));
        let meta2 = asset_ids::read_meta(&path).unwrap();
        assert!(
            !tex_runtime_fresh(&meta2, &other, &gtex),
            "смена настроек устаревает .gtex"
        );
        ensure_gtex(&path).expect("переконверсия");
        let image = tex_codec::read_gtex(&gtex).unwrap();
        assert_eq!(image.format, GtexFormat::Bc5, "нормаль ушла в BC5");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Сборка: POT-привод (Auto), мип-цепочка, формат контейнера.
    #[test]
    fn build_gtex_pot_and_mips() {
        let tmp = std::env::temp_dir().join(format!("texbuild_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = write_png(&tmp, "t.png", &red_rgba(20, 20), 20, 20);
        let settings = TextureSettings::default();
        let image = build_gtex(&path, &settings).expect("сборка");
        assert_eq!(
            (image.width, image.height),
            (16, 16),
            "20 → ближайшая POT 16"
        );
        assert_eq!(image.format, GtexFormat::Bc1);
        assert_eq!(image.levels.len(), 5, "16→8→4→2→1 + base");
        assert_eq!(image.levels[1].width, 8);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn extended_import_settings_affect_the_cooked_pixels_and_mip_count() {
        let tmp = std::env::temp_dir().join(format!("tex-expanded-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let pixels = [64, 32, 16, 23].repeat(5 * 3);
        let path = write_png(&tmp, "extended.png", &pixels, 5, 3);
        let settings: TextureSettings = serde_yaml_ng::from_str(
            "preset: albedo\nquality: none\nsrgb: false\nresolution: pad\npadding_color: [1, 2, 3, 5]\nmipmap: none\ndiscard_alpha: true\nadjustments: {brightness: 2.0}\n",
        ).unwrap();
        let cooked = build_gtex(&path, &settings).unwrap();
        assert_eq!(
            (cooked.width, cooked.height, cooked.levels.len()),
            (8, 4, 1)
        );
        assert_eq!(&cooked.levels[0].data[..4], &[128, 64, 32, 255]);
        assert_eq!(&cooked.levels[0].data[20..24], &[1, 2, 3, 255]);
        assert!(!cooked.srgb);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// Декод для библиотеки: base 512² (апскейл с 16), цепочка регенерируется,
    /// ровно POT 512-источник отдаёт цепочку .gtex.
    #[test]
    fn decode_for_library_shapes() {
        let tmp = std::env::temp_dir().join(format!("texlib_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // Маленький источник: base 512² без цепочки .gtex.
        let small = write_png(&tmp, "s.png", &red_rgba(16, 16), 16, 16);
        let image = build_gtex(&small, &TextureSettings::default()).unwrap();
        let (rgba, w, h, mips) = decode_for_library(&image);
        assert_eq!((w, h), (512, 512));
        assert_eq!(rgba.len(), (512 * 512 * 4) as usize);
        assert!(mips.is_empty(), "апскейл — цепочку догенерирует библиотека");

        // 512-источник: цепочка уровней из .gtex (фильтры настроек).
        let big = write_png(&tmp, "b.png", &red_rgba(512, 512), 512, 512);
        let image = build_gtex(&big, &TextureSettings::default()).unwrap();
        let (_, _, _, mips) = decode_for_library(&image);
        assert_eq!(mips.len(), 9, "512 → 1: 9 уровней ниже base");
        assert_eq!(mips[0].0, 256);
        assert_eq!(*mips[8].2.last().unwrap_or(&0), 255, "красный сохранён");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// TGA: несжатый 24/32-бит с нижним origin (BGR, переворот).
    #[test]
    fn tga_decode_basic() {
        // 2×1, 24 бит, origin снизу: пиксель 0 красный (BG), пиксель 1 зелёный.
        let mut tga = vec![0u8; 18];
        tga[2] = 2;
        tga[12] = 2;
        tga[14] = 1;
        tga[16] = 24;
        // desc bit5 = 0 → origin снизу.
        tga.extend_from_slice(&[0, 0, 255]); // BGR красный
        tga.extend_from_slice(&[0, 255, 0]); // BGR зелёный
        let (rgba, w, h) = decode_tga(&tga).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);
    }

    /// Б1 (билд): source .png в data/ отсутствует — текстура читается из
    /// готового .gtex по .meta-сайдкару (сборщик кладёт оба файла).
    #[test]
    fn runtime_only_texture_loads_without_source() {
        let tmp = std::env::temp_dir().join(format!("texrt_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let png = write_png(&tmp, "grid.png", &red_rgba(16, 16), 16, 16);
        let gtex = ensure_gtex(&png).expect("конверсия");
        assert!(gtex.exists());
        // Билд: источник не копируется — остаются .meta и .gtex.
        std::fs::remove_file(&png).unwrap();
        let native = load_material_asset_at("grid", &png).unwrap();
        assert!(!native.has_cpu_pixels());
        assert_eq!(
            native.native.as_ref().unwrap().format,
            NativeTextureFormat::Bc1
        );
        let (rgba, w, h, _mips) = load_texture_at(&png).expect("runtime-only загрузка");
        assert_eq!((w, h), (LIB_SIZE, LIB_SIZE), "апскейл до 512² как обычно");
        assert_eq!(rgba.len(), (LIB_SIZE * LIB_SIZE * 4) as usize);
        assert_eq!(rgba[0], 255, "красный доехал из .gtex");
        std::fs::remove_dir_all(&tmp).ok();
    }
}
