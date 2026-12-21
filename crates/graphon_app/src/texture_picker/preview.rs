//! Ограниченный read-only кэш миниатюр. Не запускает импорт и не пишет .meta.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use egui::{ColorImage, Context, Rect, TextureHandle, Ui};

use crate::background::{BackgroundExecutor, TaskKey};
use crate::texture_import::{self, SourcePixels};

const THUMB: u32 = 128;
const DETAIL: u32 = 768;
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
    detail_worker: Option<BackgroundExecutor>,
    detail: Option<DetailSlot>,
    detail_serial: u64,
}

struct DetailSlot {
    key: TaskKey,
    ready: Option<CachedPreview>,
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
        if let Some(worker) = &self.worker {
            for result in worker.drain_ready() {
                if result.key.generation != self.generation {
                    continue;
                }
                self.pending.remove(&result.key.id);
                let name = result.key.id.clone();
                let Ok(preview) = result.downcast::<Preview>() else {
                    continue;
                };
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
                let loaded = CachedPreview::from_data(ctx, &format!("picker:{name}"), preview);
                self.cached.insert(name, loaded);
            }
        }
        if let Some(worker) = &self.detail_worker {
            for result in worker.drain_ready() {
                if let Some(slot) = self.detail.as_mut().filter(|slot| slot.key == result.key) {
                    let preview = result.downcast::<Preview>().ok().flatten();
                    slot.ready = Some(CachedPreview::from_data(
                        ctx,
                        "picker:selected-detail",
                        preview,
                    ));
                }
            }
        }
    }

    fn cancel_detail(&mut self) {
        if let (Some(worker), Some(slot)) = (&self.detail_worker, self.detail.take()) {
            worker.cancel(&slot.key);
        }
    }

    fn selected_detail(
        &mut self,
        ctx: &Context,
        key: Option<&str>,
        physical_side: f32,
    ) -> Option<TextureHandle> {
        if self
            .detail
            .as_ref()
            .is_some_and(|slot| Some(slot.key.id.as_str()) != key)
        {
            self.cancel_detail();
        }
        let key = key.filter(|key| is_file_key(key))?;
        if physical_side <= THUMB as f32 {
            return None;
        }
        if let Some(preview) = self.detail.as_ref().and_then(|slot| slot.ready.as_ref()) {
            return preview.image.clone();
        }
        if self.detail.is_none() {
            // One lazy selected image, independent of the visible row backlog.
            let worker = self
                .detail_worker
                .get_or_insert_with(|| BackgroundExecutor::new(1, 1));
            self.detail_serial += 1;
            let job = TaskKey::new("picker-detail", key, self.detail_serial);
            let name = key.to_owned();
            if worker
                .try_submit(job.clone(), move |cancel| {
                    (!cancel.is_cancelled())
                        .then(|| read_preview(&name, DETAIL))
                        .flatten()
                })
                .is_ok()
            {
                self.detail = Some(DetailSlot {
                    key: job,
                    ready: None,
                });
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(32));
        None
    }

    pub(super) fn cancel_pending(&mut self) {
        if let Some(worker) = &self.worker {
            for id in self.pending.drain() {
                worker.cancel(&TaskKey::new("picker-preview", id, self.generation));
            }
        }
        self.generation += 1;
        self.cancel_detail();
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
                        .then(|| read_preview(&owned, THUMB))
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

    pub(super) fn show_details(
        &mut self,
        ui: &mut Ui,
        key: Option<&str>,
        side: f32,
        width: f32,
    ) -> Rect {
        let detail = self.selected_detail(ui.ctx(), key, side * ui.ctx().pixels_per_point());
        let image = detail.or_else(|| key.and_then(|key| self.thumbnail(ui.ctx(), key)));
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
        paint_preview(ui, rect, image.as_ref());
        let text_rect = Rect::from_min_max(
            egui::pos2(rect.right() + 8.0, rect.top()),
            egui::pos2(rect.left() + width, ui.clip_rect().bottom()),
        );
        let mut details = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("texture_picker_metadata")
                .max_rect(text_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        details.set_clip_rect(text_rect.intersect(ui.clip_rect()));
        details.set_width(text_rect.width());
        let Some(key) = key else {
            details.add(egui::Label::new("Выберите текстуру из списка.").wrap());
            return rect;
        };
        let asset_info = self
            .detail
            .as_ref()
            .and_then(|slot| slot.ready.as_ref())
            .or_else(|| self.cached.get(key))
            .and_then(|hit| hit.info.as_ref());
        egui::ScrollArea::vertical()
            .max_height(text_rect.height().max(0.0))
            .auto_shrink([false, false])
            .show(&mut details, |ui| {
                let name = super::texture_name(key);
                ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate())
                    .on_hover_text(key);
                if let Some(info) = asset_info {
                    let space = if info.srgb { "sRGB" } else { "Linear" };
                    let description = format!("{} · {} · {space}", info.dimensions, info.format);
                    ui.add(egui::Label::new(&description).truncate())
                        .on_hover_text(&description);
                    ui.add(egui::Label::new(format!("Размер: {} байт", info.bytes)).truncate());
                } else if self.pending.contains(key)
                    || self
                        .detail
                        .as_ref()
                        .is_some_and(|slot| slot.ready.is_none())
                {
                    ui.weak("Читаю сведения…");
                } else if is_file_key(key) {
                    ui.weak("Нет доступного предпросмотра");
                } else {
                    ui.weak("Встроенная текстура");
                }
                ui.add(egui::Label::new(egui::RichText::new(key).weak()).truncate())
                    .on_hover_text(key);
            });
        rect
    }
}

impl CachedPreview {
    fn from_data(ctx: &Context, name: &str, data: Preview) -> Self {
        let (image, info) = match data {
            Some((image, info)) => (image, Some(info)),
            None => (None, None),
        };
        Self {
            image: image.map(|pixels| ctx.load_texture(name, pixels, egui::TextureOptions::LINEAR)),
            info,
            used: ctx.cumulative_frame_nr(),
        }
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

/// List thumbnails fit the icon box, even when the bounded bitmap is smaller.
pub(super) fn paint_thumbnail(ui: &Ui, rect: Rect, image: Option<&TextureHandle>) {
    paint_image(ui, rect, image, f32::INFINITY);
}

fn paint_preview(ui: &Ui, rect: Rect, image: Option<&TextureHandle>) {
    paint_image(
        ui,
        rect,
        image,
        1.0 / ui.ctx().pixels_per_point().max(f32::EPSILON),
    );
}

fn paint_image(ui: &Ui, rect: Rect, image: Option<&TextureHandle>, max_scale: f32) {
    ui.painter()
        .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    if let Some(handle) = image {
        let bounds = preview_image_rect(rect, handle.size_vec2(), max_scale);
        ui.painter().image(
            handle.id(),
            bounds,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
}

fn preview_image_rect(rect: Rect, pixels: egui::Vec2, max_scale: f32) -> Rect {
    let scale = (rect.width() / pixels.x)
        .min(rect.height() / pixels.y)
        .min(max_scale);
    Rect::from_center_size(rect.center(), pixels * scale)
}

fn pixels(rgba: &[u8], w: u32, h: u32, max_side: u32) -> Option<ColorImage> {
    if w == 0 || h == 0 || rgba.len() as u64 != u64::from(w) * u64::from(h) * 4 {
        return None;
    }
    let (rgba, w, h) = crate::content_browser::downsample_rgba(rgba, w, h, max_side);
    Some(ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &rgba,
    ))
}

pub(super) fn read_editor_thumbnail(key: &str) -> Option<ColorImage> {
    read_preview(key, 256)?.0
}

fn read_preview(key: &str, max_side: u32) -> Preview {
    let path = crate::gltf::resolve_asset_path(key);
    let bytes = path.metadata().ok()?.len();
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();

    if ext == "ktx2" && bytes <= MAX_FILE_BYTES {
        return read_ktx2(&path, bytes, max_side);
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
                        return read_ktx2(&runtime, bytes, max_side);
                    }
                    if let Some(gtex) = crate::tex_codec::read_gtex(&runtime) {
                        let mip = gtex
                            .levels
                            .iter()
                            .rev()
                            .find(|m| m.width.max(m.height) >= max_side)
                            .or_else(|| gtex.levels.first())?;
                        let image = (u64::from(mip.width) * u64::from(mip.height)
                            <= MAX_DECODE_PIXELS)
                            .then(|| {
                                let rgba = texture_import::decode_level_rgba8(gtex.format, mip);
                                pixels(&rgba, mip.width, mip.height, max_side)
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
        srgb: texture_import::tex_settings_of(&path).effective_srgb(),
        bytes,
    };
    if bytes > MAX_FILE_BYTES {
        return Some((None, info));
    }
    if ext == "ggrass" {
        let (rgba, w, h, _) = texture_import::load_texture_at_runtime(&path).ok()?;
        info.dimensions = format!("{w} × {h}");
        info.srgb = true;
        return Some((pixels(&rgba, w, h, max_side), info));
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
    Some((pixels(&rgba, w, h, max_side), info))
}

pub(crate) fn source_dimensions(path: &Path, ext: &str) -> Option<(u32, u32)> {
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

fn read_ktx2(path: &Path, bytes: u64, max_side: u32) -> Preview {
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
        Some((pixels(&tex.preview_rgba8(), w, h, max_side), info))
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
        Some((pixels(&tex.preview_rgba8(), w, h, max_side), info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_thumbnail_scales_bounded_bitmap_and_preserves_aspect_at_high_dpi() {
        let ctx = Context::default();
        ctx.set_zoom_factor(2.0);
        let bitmap = ctx.load_texture(
            "list-thumb",
            ColorImage::filled([128, 64], egui::Color32::WHITE),
            egui::TextureOptions::LINEAR,
        );
        let target = Rect::from_min_size(egui::pos2(16.0, 16.0), egui::Vec2::splat(144.0));
        let mut out = ctx.run_ui(Default::default(), |ui| {
            paint_thumbnail(ui, target, Some(&bitmap));
        });
        out.textures_delta.clear();
        let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
        let bounds = jobs
            .iter()
            .find_map(|job| match &job.primitive {
                egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == bitmap.id() => {
                    Some(mesh.calc_bounds())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(out.pixels_per_point, 2.0);
        assert_eq!(bitmap.size(), [128, 64]);
        assert_eq!(bounds.size(), egui::vec2(144.0, 72.0));
        assert_eq!(bounds.center(), target.center());
    }

    #[test]
    fn texture_picker_preview_reads_native_ktx2_without_repacking_asset() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let p = root.join("assets/textures/free_graph_volume.ktx2");
        let before = std::fs::read(&p).unwrap();
        let (image, info) = read_preview(p.to_str().unwrap(), THUMB).unwrap();
        assert!(image.is_some());
        assert!(info.dimensions.contains("D3"));
        assert!(!info.srgb);
        assert_eq!(info.bytes, before.len() as u64);
        assert_eq!(std::fs::read(p).unwrap(), before);
    }

    #[test]
    fn texture_picker_selected_detail_is_larger_and_never_upsamples_thumbnail() {
        let path =
            std::env::temp_dir().join(format!("ge-texture-picker-hd-{}.png", std::process::id()));
        {
            let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), 1024, 384);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&vec![128; 1024 * 384 * 4])
                .unwrap();
        }
        let source = std::fs::read(&path).unwrap();
        let key = path.to_str().unwrap();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(300.0));
        let fits = preview_image_rect(rect, egui::vec2(128.0, 48.0), 0.5);
        assert_eq!(fits.size(), egui::vec2(64.0, 24.0));

        let mut picker = PreviewCache::default();
        let ctx = Context::default();
        assert!(picker.selected_detail(&ctx, Some(key), 120.0).is_none());
        assert!(
            picker.detail_worker.is_none(),
            "маленький предпросмотр не запускает HD"
        );
        let (thumb, _) = read_preview(key, THUMB).unwrap();
        assert_eq!(thumb.unwrap().size, [128, 48]);
        assert!(picker.selected_detail(&ctx, Some(key), 600.0).is_none());
        let mut hd = None;
        for _ in 0..400 {
            picker.poll(&ctx);
            hd = picker.selected_detail(&ctx, Some(key), 600.0);
            if hd.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let hd = hd.expect("выбранная текстура декодируется отдельно");
        assert_eq!(hd.size(), [768, 288]);
        assert_eq!(preview_image_rect(rect, hd.size_vec2(), 0.5).width(), 300.0);
        picker.selected_detail(&ctx, None, 600.0);
        assert!(
            picker.detail.is_none(),
            "большая текстура освобождена при снятии выбора"
        );
        assert_eq!(std::fs::read(&path).unwrap(), source);
        assert!(!std::path::PathBuf::from(format!("{key}.meta")).exists());
        std::fs::remove_file(path).unwrap();
    }
}
