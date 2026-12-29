use super::*;
use std::io::{BufReader, Read, Seek, SeekFrom};

#[derive(Default)]
pub(crate) struct ImportInspection {
    pub source: Option<(u32, u32)>,
    pub cooked: Option<RuntimeInspection>,
    pub editable: bool,
    pub normal_source: Option<NormalSourceConvention>,
}

pub(crate) struct RuntimeInspection {
    pub format: String,
    pub method: &'static str,
    pub width: u32,
    pub height: u32,
    pub mip_count: u32,
    pub payload_bytes: u64,
    pub alpha_channels: Option<bool>,
    pub srgb: Option<bool>,
}

/// Header/level-directory reads only: no pixel decode, cooking, registration or writes.
pub(crate) fn inspect_texture(path: &Path) -> ImportInspection {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let settings = tex_settings_of(path);
    let editable = texture_import_editable(path, &settings);
    let source_native = match ext.as_str() {
        "ktx2" => native_container(path),
        "ggrass" => grass_container(path),
        _ => None,
    };
    let source = source_native
        .as_ref()
        .map(|m| (m.width, m.height))
        .or_else(|| {
            (path.metadata().ok()?.len() <= 64 * 1024 * 1024)
                .then(|| crate::texture_picker::source_texture_dimensions(path, &ext))?
        });
    let cooked = source_native.or_else(|| {
        let rec = asset_ids::read_meta(path)?;
        let runtime = runtime_gtex_path(path, rec.uid);
        if !tex_runtime_fresh(&rec, &settings, &runtime) {
            return None;
        }
        native_container(&runtime).or_else(|| gtex_container(&runtime))
    });
    ImportInspection {
        editable,
        normal_source: settings.normal_source_convention(),
        source,
        cooked,
    }
}

fn gtex_container(path: &Path) -> Option<RuntimeInspection> {
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut r = BufReader::new(file);
    let mut header = [0; 28];
    r.read_exact(&mut header).ok()?;
    if &header[..4] != b"GTEX" {
        return None;
    }
    let format = GtexFormat::from_u32(u32_at(&header, 8))?;
    if u32_at(&header, 4) != format.container_version() {
        return None;
    }
    let flags = u32_at(&header, 12);
    let (width, height, mip_count) = (
        u32_at(&header, 16),
        u32_at(&header, 20),
        u32_at(&header, 24),
    );
    if width == 0 || height == 0 || !(1..=width.max(height).ilog2() + 1).contains(&mip_count) {
        return None;
    }
    let (block_bytes, area) = format.bytes_per_block_px();
    let side = if area == 1 { 1 } else { 4 };
    let mut payload_bytes = 0u64;
    let mut pos = 28u64;
    for mip in 0..mip_count {
        let mut b = [0; 16];
        r.read_exact(&mut b).ok()?;
        let (w, h, size) = (u32_at(&b, 0), u32_at(&b, 4), u64_at(&b, 8));
        if (w, h) != ((width >> mip).max(1), (height >> mip).max(1)) {
            return None;
        }
        let expected = u64::from(w.div_ceil(side))
            .checked_mul(u64::from(h.div_ceil(side)))?
            .checked_mul(block_bytes as u64)?;
        pos = pos.checked_add(16)?.checked_add(size)?;
        if size != expected || pos > len {
            return None;
        }
        r.seek(SeekFrom::Start(pos)).ok()?;
        payload_bytes = payload_bytes.checked_add(size)?;
    }
    let alpha_channels = matches!(
        format,
        GtexFormat::Rgba8 | GtexFormat::Rgba16f | GtexFormat::Bc3 | GtexFormat::Bc7
    );
    Some(RuntimeInspection {
        format: format!("{format:?}"),
        method: "GTEX",
        width,
        height,
        mip_count,
        payload_bytes,
        alpha_channels: Some(alpha_channels),
        srgb: Some(flags & 1 != 0),
    })
}

fn native_container(path: &Path) -> Option<RuntimeInspection> {
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut r = BufReader::new(file);
    let mut b = [0; 80];
    r.read_exact(&mut b).ok()?;
    if &b[..12] != graphon_render::scalar_texture::KTX2 {
        return None;
    }
    let (vk, width, height, mip_count) = (
        u32_at(&b, 12),
        u32_at(&b, 20),
        u32_at(&b, 24).max(1),
        u32_at(&b, 40).max(1),
    );
    if width == 0 || mip_count > 32 {
        return None;
    }
    let mut payload_bytes = 0u64;
    for _ in 0..mip_count {
        let mut x = [0; 24];
        r.read_exact(&mut x).ok()?;
        let (bytes_at, bytes) = (u64_at(&x, 0), u64_at(&x, 8));
        if bytes_at.checked_add(bytes)? > len {
            return None;
        }
        payload_bytes = payload_bytes.checked_add(bytes)?;
    }
    let (name, alpha_channels, srgb) = match vk {
        9 => ("R8Unorm", Some(false), Some(false)),
        70 => ("R16Unorm", Some(false), Some(false)),
        37 => ("RGBA8Unorm", Some(true), Some(false)),
        43 => ("RGBA8 sRGB", Some(true), Some(true)),
        97 => ("RGBA16Float", Some(true), Some(false)),
        145 => ("BC7", Some(true), Some(false)),
        146 => ("BC7 sRGB", Some(true), Some(true)),
        _ => ("", None, None),
    };
    let format = if name.is_empty() {
        format!("VkFormat {vk}")
    } else {
        name.into()
    };
    Some(RuntimeInspection {
        format,
        method: "KTX2 (native)",
        width,
        height,
        mip_count,
        payload_bytes,
        alpha_channels,
        srgb,
    })
}

fn grass_container(path: &Path) -> Option<RuntimeInspection> {
    let mut r = std::fs::File::open(path).ok()?;
    let len = r.metadata().ok()?.len();
    let mut b = [0; 24];
    r.read_exact(&mut b).ok()?;
    if &b[..8] != b"GGRASS01" {
        return None;
    }
    let (kind, width, height, mip_count) = (
        u32_at(&b, 8),
        u32_at(&b, 12),
        u32_at(&b, 16),
        u32_at(&b, 20),
    );
    if !matches!(kind, 12 | 24)
        || width == 0
        || height == 0
        || mip_count != width.max(height).ilog2() + 1
    {
        return None;
    }
    Some(RuntimeInspection {
        format: format!("GrassGA{kind}"),
        method: "GrassGA (native)",
        width,
        height,
        mip_count,
        payload_bytes: len - 24,
        alpha_channels: Some(true),
        srgb: Some(true),
    })
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
