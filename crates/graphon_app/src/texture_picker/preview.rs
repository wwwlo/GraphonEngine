//! Ограниченный read-only кэш миниатюр. Не запускает импорт и не пишет .meta.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use egui::{ColorImage, Context, Rect, TextureHandle, Ui};

use crate::background::{BackgroundExecutor, TaskKey};
use crate::texture_import::{self, SourcePixels};

const THUMB: u32 = 128;
const MAX_PENDING: usize = 12;
const MAX_CACHE: usize = 96;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DECODE_PIXELS: u64 = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct PreviewCache {
    worker: Option<BackgroundExecutor>,
    generation: u64,
    pending: HashSet<String>,
    cached: HashMap<String, CachedPreview>,
}

struct CachedPreview {
    image: Option<TextureHandle>,
    info: Option<Info>,
    used: u64,
}

struct Info {
    dimensions: String,
    format: String,
    srgb: bool,
    bytes: u64,
}

type Preview = Option<(Option<ColorImage>, Info)>;

impl PreviewCache {
    pub(super) fn poll(&mut self, ctx: &Context) {
        let Some(worker) = &self.worker else { return };
        for result in worker.drain_ready() {
            if result.key.generation != self.generation {
                continue;
            }
            self.pending.remove(&result.key.id);
            let name = result.key.id.clone();
            let Ok(preview) = result.downcast::<Preview>() else {
                continue;
            };
            let (image, info) = match preview {
                Some((image, info)) => (image, Some(info)),
                None => (None, None),
            };
            let image = image.map(|pixels| {
                ctx.load_texture(
                    format!("picker:{name}"),
                    pixels,
                    egui::TextureOptions::LINEAR,
                )
            });
            if self.cached.len() >= MAX_CACHE {
                if let Some(old) = self
                    .cached
                    .iter()
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(key, _)| key.clone())
                {
                    self.cached.remove(&old);
                }
            }
            self.cached.insert(
                name,
                CachedPreview {
                    image,
                    info,
                    used: ctx.cumulative_frame_nr(),
                },
            );
        }
    }

    pub(super) fn cancel_pending(&mut self) {
        if let Some(worker) = &self.worker {
            for id in self.pending.drain() {
                worker.cancel(&TaskKey::new("picker-preview", id, self.generation));
            }
        }
        self.generation += 1;
    }

    pub(super) fn invalidate(&mut self) {
        self.cancel_pending();
        self.cached.clear();
    }

    pub(super) fn thumbnail(&mut self, ctx: &Context, key: &str) -> Option<TextureHandle> {
        if let Some(hit) = self.cached.get_mut(key) {
            hit.used = ctx.cumulative_frame_nr();
            return hit.image.clone();
        }
        if !is_file_key(key) {
            return None;
        }
        if self.pending.len() < MAX_PENDING && !self.pending.contains(key) {
            let worker = self
                .worker
                .get_or_insert_with(|| BackgroundExecutor::new(1, MAX_PENDING));
            let owned = key.to_owned();
            let job = TaskKey::new("picker-preview", key, self.generation);
            if worker
                .try_submit(job, move |cancel| {
                    (!cancel.is_cancelled())
                        .then(|| read_preview(&owned))
                        .flatten()
                })
                .is_ok()
            {
                self.pending.insert(key.to_owned());
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(32));
        None
    }

    pub(super) fn show_details(&mut self, ui: &mut Ui, key: Option<&str>, side: f32, width: f32) {
        let image = key.and_then(|key| self.thumbnail(ui.ctx(), key));
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            paint_preview(ui, rect, image.as_ref());
            let details_width = (width - side - 12.0).max(44.0);
            ui.vertical(|ui| {
                ui.set_width(details_width);
                let Some(key) = key else {
                    ui.weak("Выберите текстуру из списка.");
                    return;
                };
                let name = key.rsplit(['/', '\\']).next().unwrap_or(key);
                ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate())
                    .on_hover_text(key);
                if let Some(info) = self.cached.get(key).and_then(|hit| hit.info.as_ref()) {
                    let space = if info.srgb { "sRGB" } else { "Linear" };
                    ui.add(
                        egui::Label::new(format!(
                            "{} · {} · {space}",
                            info.dimensions, info.format
                        ))
                        .truncate(),
                    );
                    ui.add(egui::Label::new(format!("Размер: {} байт", info.bytes)).truncate());
                } else if self.pending.contains(key) {
                    ui.weak("Читаю сведения…");
                } else if is_file_key(key) {
                    ui.weak("Нет доступного предпросмотра");
                } else {
                    ui.weak("Встроенная текстура");
                }
                ui.add(egui::Label::new(egui::RichText::new(key).weak()).truncate())
                    .on_hover_text(key);
            });
        });
    }
}

fn is_file_key(key: &str) -> bool {
    Path::new(key)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            texture_import::SOURCE_EXTS
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
                || ext.eq_ignore_ascii_case("ggrass")
        })
}

pub(super) fn paint_preview(ui: &Ui, rect: Rect, image: Option<&TextureHandle>) {
    ui.painter()
        .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    if let Some(handle) = image {
        let size = handle.size_vec2();
        let scale = (rect.width() / size.x).min(rect.height() / size.y);
        ui.painter().image(
            handle.id(),
            Rect::from_center_size(rect.center(), size * scale),
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
}

fn pixels(rgba: &[u8], w: u32, h: u32) -> Option<ColorImage> {
    if w == 0 || h == 0 || rgba.len() as u64 != u64::from(w) * u64::from(h) * 4 {
        return None;
    }
    let (rgba, w, h) = crate::content_browser::downsample_rgba(rgba, w, h, THUMB);
    Some(ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &rgba,
    ))
}

fn read_preview(key: &str) -> Preview {
    let path = crate::gltf::resolve_asset_path(key);
    let bytes = path.metadata().ok()?.len();
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();

    if ext == "ktx2" && bytes <= MAX_FILE_BYTES {
        return read_ktx2(&path, bytes);
    }
    // A ready runtime has the accurate GPU format/colour metadata. Decode just
    // the smallest mip large enough for an icon instead of the full chain.
    if texture_import::texture_runtime_ready(&path) {
        if let Some(record) = crate::asset_ids::read_meta(&path) {
            let runtime = texture_import::runtime_gtex_path(&path, record.uid);
            if let Some(len) = runtime.metadata().ok().map(|m| m.len()) {
                if len <= MAX_FILE_BYTES {
                    use std::io::Read;
                    let mut magic = [0; 12];
                    if std::fs::File::open(&runtime)
                        .ok()
                        .is_some_and(|mut f| f.read_exact(&mut magic).is_ok())
                        && &magic == graphon_render::scalar_texture::KTX2
                    {
                        return read_ktx2(&runtime, bytes);
                    }
                    if let Some(gtex) = crate::tex_codec::read_gtex(&runtime) {
                        let mip = gtex
                            .levels
                            .iter()
                            .rev()
                            .find(|m| m.width.max(m.height) >= THUMB)
                            .or_else(|| gtex.levels.first())?;
                        let image = (u64::from(mip.width) * u64::from(mip.height)
                            <= MAX_DECODE_PIXELS)
                            .then(|| {
                                let rgba = texture_import::decode_level_rgba8(gtex.format, mip);
                                pixels(&rgba, mip.width, mip.height)
                            })
                            .flatten();
                        return Some((
                            image,
                            Info {
                                dimensions: format!("{} × {}", gtex.width, gtex.height),
                                format: format!("{:?}", gtex.format),
                                srgb: gtex.srgb,
                                bytes,
                            },
                        ));
                    }
                }
            }
        }
    }
    let mut info = Info {
        dimensions: "—".into(),
        format: ext.to_uppercase(),
        srgb: texture_import::tex_settings_of(&path).preset().is_srgb(),
        bytes,
    };
    if bytes > MAX_FILE_BYTES {
        return Some((None, info));
    }
    if ext == "ggrass" {
        let (rgba, w, h, _) = texture_import::load_texture_at_runtime(&path).ok()?;
        info.dimensions = format!("{w} × {h}");
        info.srgb = true;
        return Some((pixels(&rgba, w, h), info));
    }
    let (w, h) = source_dimensions(&path, &ext)?;
    info.dimensions = format!("{w} × {h}");
    if u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS {
        return Some((None, info));
    }
    let (rgba, w, h) = match texture_import::decode_source(&path).ok()? {
        SourcePixels::U8 { rgba, w, h } => (rgba, w, h),
        SourcePixels::F32 { rgba, w, h } => {
            info.srgb = false;
            let rgba = rgba
                .chunks_exact(4)
                .flat_map(|p| {
                    let rgb =
                        |v: f32| ((v.max(0.0) / (1.0 + v.max(0.0))).powf(1.0 / 2.2) * 255.0) as u8;
                    [
                        rgb(p[0]),
                        rgb(p[1]),
                        rgb(p[2]),
                        (p[3].clamp(0.0, 1.0) * 255.0) as u8,
                    ]
                })
                .collect();
            (rgba, w, h)
        }
    };
    info.dimensions = format!("{w} × {h}");
    Some((pixels(&rgba, w, h), info))
}

fn source_dimensions(path: &Path, ext: &str) -> Option<(u32, u32)> {
    match ext {
        "png" | "hdr" => image::ImageReader::open(path).ok()?.into_dimensions().ok(),
        "jpg" | "jpeg" => {
            let bytes = std::fs::read(path).ok()?;
            let mut decoder =
                zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(&bytes));
            decoder.decode_headers().ok()?;
            let info = decoder.info()?;
            Some((u32::from(info.width), u32::from(info.height)))
        }
        "exr" => {
            let meta = exr::meta::MetaData::read_from_file(path, false).ok()?;
            let w = meta.headers.iter().map(|h| h.layer_size.width()).max()?;
            let h = meta.headers.iter().map(|h| h.layer_size.height()).max()?;
            Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
        }
        "tga" => {
            use std::io::Read;
            let mut header = [0u8; 18];
            std::fs::File::open(path)
                .ok()?
                .read_exact(&mut header)
                .ok()?;
            Some((
                u16::from_le_bytes([header[12], header[13]]).into(),
                u16::from_le_bytes([header[14], header[15]]).into(),
            ))
        }
        _ => None,
    }
}

fn read_ktx2(path: &Path, bytes: u64) -> Preview {
    use graphon_render::{graph_texture::GraphTexture, scalar_texture::ScalarTexture};
    let data = std::fs::read(path).ok()?;
    if GraphTexture::uses_typed_provider(&data) {
        let tex = GraphTexture::from_ktx2(&data).ok()?;
        let (w, h) = (tex.size.width, tex.size.height);
        let info = Info {
            dimensions: format!(
                "{w} × {h} · {:?} · {}",
                tex.dimension, tex.size.depth_or_array_layers
            ),
            format: format!("{:?}", tex.format),
            srgb: tex.format.is_srgb(),
            bytes,
        };
        Some((pixels(&tex.preview_rgba8(), w, h), info))
    } else {
        let tex = ScalarTexture::from_ktx2(&data).ok()?;
        let (w, h) = (tex.width, tex.height);
        let dimensions = if tex.array {
            format!("{w} × {h} · {} сл.", tex.layers)
        } else {
            format!("{w} × {h}")
        };
        let info = Info {
            dimensions,
            format: format!("{:?}", tex.format),
            srgb: tex.format.is_srgb(),
            bytes,
        };
        Some((pixels(&tex.preview_rgba8(), w, h), info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_picker_preview_reads_native_ktx2_without_repacking_asset() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let p = root.join("assets/textures/free_graph_volume.ktx2");
        let before = std::fs::read(&p).unwrap();
        let (image, info) = read_preview(p.to_str().unwrap()).unwrap();
        assert!(image.is_some());
        assert!(info.dimensions.contains("D3"));
        assert!(!info.srgb);
        assert_eq!(info.bytes, before.len() as u64);
        assert_eq!(std::fs::read(p).unwrap(), before);
    }
}
