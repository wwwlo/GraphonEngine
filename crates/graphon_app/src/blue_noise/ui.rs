//! Blue Noise asset authoring window. Generation and analysis run off the UI thread.
mod temporal;

use super::{analysis, codec, Algorithm, BitDepth, Parameters, Profile, Texture};
use crate::editor::EditorSession;
use crate::world::World;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum PreviewMode {
    Raw,
    Gradient,
    DarkGradient,
    Midgray,
    Alpha,
    Taa,
    Volume,
    Tiled,
    ErrorMap,
    Difference,
}
impl PreviewMode {
    const ALL: [Self; 10] = [
        Self::Raw,
        Self::Gradient,
        Self::DarkGradient,
        Self::Midgray,
        Self::Alpha,
        Self::Taa,
        Self::Volume,
        Self::Tiled,
        Self::ErrorMap,
        Self::Difference,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Raw => "Raw Noise",
            Self::Gradient => "Smooth Gradient Dithering",
            Self::DarkGradient => "Dark Gradient",
            Self::Midgray => "Mid-gray Surface",
            Self::Alpha => "Alpha Transparency",
            Self::Taa => "TAA Accumulation (synthetic)",
            Self::Volume => "Volumetric Ray Marching (synthetic)",
            Self::Tiled => "Tiled Texture (4×4)",
            Self::ErrorMap => "Error Map (relative to clean image)",
            Self::Difference => "Difference View (A vs B)",
        }
    }
}

struct Finished {
    texture: Texture,
    slices: Vec<analysis::Analysis>,
    temporal: Option<analysis::TemporalAnalysis>,
    timing: super::GenerationTiming,
    fft_ms: f64,
}
impl Finished {
    fn slice(&self, frame: usize) -> &analysis::Analysis {
        &self.slices[frame % self.slices.len()]
    }

    fn analyze(
        texture: Texture,
        timing: super::GenerationTiming,
        progress: &AtomicU32,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let start = std::time::Instant::now();
        let mut slices = Vec::with_capacity(texture.layers());
        let mut analyzer = analysis::SliceAnalyzer::new(&texture, texture.layers() > 1);
        for frame in 0..texture.layers() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Generation cancelled".into());
            }
            slices.push(analyzer.slice(frame));
            progress.store(
                900 + (75 * (frame + 1) / texture.layers()) as u32,
                Ordering::Relaxed,
            );
        }
        drop(analyzer); // Free spatial FFT scratch before temporal diagnostics.
        let temporal = (texture.layers() > 1).then(|| super::temporal::analyze(&texture));
        progress.store(1000, Ordering::Relaxed);
        Ok(Self {
            texture,
            slices,
            temporal,
            timing,
            fft_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

struct Job {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Finished, String>>,
    comparison: bool,
}
impl Job {
    fn generate(
        params: Parameters,
        comparison: bool,
        gpu: Option<(wgpu::Device, wgpu::Queue)>,
    ) -> Self {
        Self::spawn(comparison, move |progress, cancel| {
            let (texture, timing) = super::generate_backend(
                &params,
                gpu.as_ref().map(|(d, q)| (d, q)),
                |value| progress.store((value * 900.0) as u32, Ordering::Relaxed),
                || cancel.load(Ordering::Relaxed),
            )?;
            Finished::analyze(texture, timing, progress, cancel)
        })
    }

    fn spawn(
        comparison: bool,
        run: impl FnOnce(&AtomicU32, &AtomicBool) -> Result<Finished, String> + Send + 'static,
    ) -> Self {
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let write_progress = Arc::clone(&progress);
        let read_cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let result = run(&write_progress, &read_cancel);
            let _ = sender.send(result);
        });
        Self {
            progress,
            cancel,
            receiver,
            comparison,
        }
    }
}
/// Editor settings, never pixel buffers or GPU handles. Missing field in older projects is None.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WindowPrefs {
    pub open: bool,
    folder: String,
    editing: Option<PathBuf>,
    params: Parameters,
    secondary_algorithm: Algorithm,
    display: PreviewMode,
    frame: usize,
    strength: f32,
    exposure: f32,
    gamma: f32,
    zoom: f32,
    display_scale: f32,
    accumulation: u32,
    animated: bool,
    filtered: bool,
    use_gpu: bool,
}
/// Fingerprint actual source bytes and authored metadata, not size/mtime or
/// cooked-cache fields. Import/rescan can legitimately update runtime fields.
#[derive(PartialEq)]
struct SourceRevision {
    bytes: (usize, u64),
    uid: u64,
    settings: Option<crate::texture_import::TextureSettings>,
}
impl SourceRevision {
    fn read(path: &Path) -> Result<Self, String> {
        use std::hash::{Hash, Hasher};
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut h);
        let meta = crate::asset_ids::read_meta(path).ok_or("Missing source metadata")?;
        Ok(Self {
            bytes: (bytes.len(), h.finish()),
            uid: meta.uid,
            settings: meta.tex,
        })
    }
}
pub struct WindowState {
    pub asset_folder: String,
    pub editing: Option<PathBuf>,
    authored_ktx2: bool,
    source_revision: Option<SourceRevision>,
    use_gpu: bool,
    device: Option<(wgpu::Device, wgpu::Queue)>,
    params: Parameters,
    secondary_algorithm: Algorithm,
    first: Option<Finished>,
    second: Option<Finished>,
    job: Option<Job>,
    display: PreviewMode,
    frame: usize,
    strength: f32,
    exposure: f32,
    gamma: f32,
    zoom: f32,
    display_scale: f32,
    accumulation: u32,
    animated: bool,
    filtered: bool,
    image_a: Option<egui::TextureHandle>,
    image_b: Option<egui::TextureHandle>,
    spectrum: Option<egui::TextureHandle>,
    spectrum_b: Option<egui::TextureHandle>,
    show_temporal: bool,
    error: Option<String>,
    message: String,
    last_export_ms: f64,
    export_path: String,
}
impl Drop for WindowState {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}
impl WindowState {
    pub fn new(folder: &str) -> Self {
        let default_path = Path::new(crate::content_browser::ROOT)
            .join(folder)
            .join("blue_noise.png");
        Self {
            asset_folder: folder.into(),
            editing: None,
            authored_ktx2: false,
            source_revision: None,
            use_gpu: false,
            device: None,
            params: Parameters::default(),
            secondary_algorithm: Algorithm::White,
            first: None,
            second: None,
            job: None,
            display: PreviewMode::Raw,
            frame: 0,
            strength: 0.05,
            exposure: 1.0,
            gamma: 2.2,
            zoom: 1.0,
            display_scale: 1.0,
            accumulation: 8,
            animated: false,
            filtered: false,
            image_a: None,
            image_b: None,
            spectrum: None,
            spectrum_b: None,
            show_temporal: true,
            error: None,
            message: String::new(),
            last_export_ms: 0.0,
            export_path: default_path.to_string_lossy().to_string(),
        }
    }
    pub fn snapshot(&self, open: bool) -> WindowPrefs {
        WindowPrefs {
            open,
            folder: self.asset_folder.clone(),
            editing: self.editing.clone(),
            params: self.params.clone(),
            secondary_algorithm: self.secondary_algorithm,
            display: self.display,
            frame: self.frame,
            strength: self.strength,
            exposure: self.exposure,
            gamma: self.gamma,
            zoom: self.zoom,
            display_scale: self.display_scale,
            accumulation: self.accumulation,
            animated: self.animated,
            filtered: self.filtered,
            use_gpu: self.use_gpu,
        }
    }
    pub fn open_with_prefs(folder: &str, prefs: Option<&WindowPrefs>) -> Self {
        let mut state = Self::new(folder);
        if let Some(p) = prefs {
            state.apply(p);
            state.params.generation_version = super::GENERATOR_VERSION;
        }
        state
    }
    fn apply(&mut self, p: &WindowPrefs) {
        if p.params.validate().is_err() {
            return;
        }
        self.params = p.params.clone();
        self.secondary_algorithm = p.secondary_algorithm;
        self.display = p.display;
        self.frame = p.frame;
        self.strength = p.strength;
        self.exposure = p.exposure;
        self.gamma = p.gamma;
        self.zoom = p.zoom;
        self.display_scale = p.display_scale;
        self.accumulation = p.accumulation;
        self.animated = p.animated;
        self.filtered = p.filtered;
        self.use_gpu = p.use_gpu;
        self.accumulation = self.accumulation.clamp(1, 64);
    }
    pub fn restore(p: &WindowPrefs) -> Self {
        let mut state = match p.editing.as_ref().filter(|path| {
            path.starts_with(crate::content_browser::ROOT)
                && !path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
        }) {
            Some(path) => Self::from_asset(path).unwrap_or_else(|e| {
                let mut s = Self::new(&p.folder);
                s.error = Some(e);
                s
            }),
            None => Self::new(&p.folder),
        };
        state.apply(p);
        state
    }
    pub fn from_asset(path: &Path) -> Result<Self, String> {
        let source_revision = SourceRevision::read(path)?;
        let params = crate::asset_ids::blue_noise_parameters_of(path)
            .ok_or("This texture has no Blue Noise generation metadata")?;
        let (texture, authored_ktx2) = codec::import_for_editor(path)?;
        if source_revision != SourceRevision::read(path)? {
            return Err("Source changed during open; reopen the asset".into());
        }
        params.validate()?;
        if texture.width() != params.size as usize
            || texture.layers() != params.frame_count()
            || texture.parameters.bit_depth != params.bit_depth
        {
            return Err("Saved noise metadata does not match the stored dimensions, layer count or bit depth".into());
        }
        let mut texture = texture;
        texture.parameters = params.clone();
        let folder = path
            .parent()
            .and_then(|v| v.strip_prefix(crate::content_browser::ROOT).ok())
            .map(|v| v.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut state = Self::new(&folder);
        state.params = params;
        state.job = Some(Job::spawn(false, move |progress, cancel| {
            Finished::analyze(texture, Default::default(), progress, cancel)
        }));
        state.editing = Some(path.to_owned());
        state.authored_ktx2 = authored_ktx2;
        state.source_revision = Some(source_revision);
        state.export_path = path.to_string_lossy().to_string();
        Ok(state)
    }
    fn generate(&mut self, comparison: bool) {
        let params = if comparison {
            let Some(first) = &self.first else {
                self.error = Some("Generate A before comparing".into());
                return;
            };
            Parameters {
                algorithm: self.secondary_algorithm,
                ..first.texture.parameters.clone()
            }
        } else {
            self.params.clone()
        };
        self.start_generation(params, comparison);
    }
    fn start_generation(&mut self, params: Parameters, comparison: bool) {
        if self.job.is_some() {
            return;
        }
        self.error = None;
        if let Err(e) = params.validate() {
            self.error = Some(e);
            return;
        }
        self.job = Some(Job::generate(
            params,
            comparison,
            self.device.clone().filter(|_| self.use_gpu),
        ));
        self.message.clear();
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let done = self
            .job
            .as_ref()
            .and_then(|job| match job.receiver.try_recv() {
                Ok(value) => Some((
                    job.comparison,
                    if job.cancel.load(Ordering::Relaxed) {
                        Err("Generation cancelled".into())
                    } else {
                        value
                    },
                )),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some((job.comparison, Err("Generator worker disconnected".into())))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some((comparison, result)) = done {
            self.job = None;
            match result {
                Ok(value) => {
                    if comparison {
                        self.second = Some(value);
                    } else {
                        self.first = Some(value);
                        self.second = None;
                        self.frame = 0;
                    }
                    self.invalidate_images();
                    self.message = "Analysis complete".into();
                }
                Err(error) => {
                    if error != "Generation cancelled" {
                        self.error = Some(error);
                    } else {
                        self.message = error;
                    }
                }
            }
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    fn invalidate_images(&mut self) {
        self.image_a = None;
        self.image_b = None;
        self.spectrum = None;
        self.spectrum_b = None;
    }
    fn create_preview(
        texture: &Texture,
        frame: usize,
        mode: PreviewMode,
        strength: f32,
        exposure: f32,
        gamma: f32,
        display_scale: f32,
        accumulation: u32,
        comparison: Option<&Texture>,
    ) -> egui::ColorImage {
        let n = texture.width();
        let width = n * if mode == PreviewMode::Tiled { 4 } else { 1 };
        let sample = |tex: &Texture, t: usize, x: usize, y: usize| -> f32 {
            let side = tex.width();
            // Scale the mask footprint on the simulated scene; zoom magnifies the final image.
            let (x, y) = if matches!(mode, PreviewMode::Raw | PreviewMode::Tiled) {
                (x, y)
            } else {
                (
                    (x as f32 / display_scale.max(0.25)) as usize,
                    (y as f32 / display_scale.max(0.25)) as usize,
                )
            };
            tex.pixels[(t % tex.layers()) * side * side + (y % side) * side + x % side] as f32
                / 65535.0
        };
        // One clean linear ramp, quantized to 32 levels; A and B share every scene setting.
        let dither = |base: f32, jitter: f32| {
            ((base + (jitter - 0.5) * strength).clamp(0.0, 1.0) * 31.0).round() / 31.0
        };
        let mut pixels = Vec::with_capacity(width * width);
        for y in 0..width {
            for x in 0..width {
                let t = frame % texture.layers();
                let noise = sample(texture, t, x, y);
                let u = x as f32 / (width - 1) as f32;
                let v = y as f32 / (width - 1) as f32;
                let value = match mode {
                    PreviewMode::Raw | PreviewMode::Tiled => noise,
                    PreviewMode::Gradient => dither(u, noise),
                    PreviewMode::DarkGradient => dither(0.12 * u, noise),
                    PreviewMode::Midgray => dither(0.5, noise),
                    PreviewMode::Alpha => {
                        let bg = if (x / 8 + y / 8) % 2 == 0 { 0.25 } else { 0.75 };
                        let coverage = (u + (noise - 0.5) * strength).clamp(0.0, 1.0);
                        bg + (1.0 - bg) * (coverage * 7.0).round() / 7.0
                    }
                    PreviewMode::Taa => {
                        let layers = texture.layers();
                        let count = if texture.parameters.temporal_tileable {
                            accumulation.max(1) as usize
                        } else {
                            (accumulation.max(1) as usize).min(t + 1)
                        };
                        (0..count)
                            .map(|k| {
                                let layer = (t + layers - k % layers) % layers;
                                dither(u, sample(texture, layer, x, y))
                            })
                            .sum::<f32>()
                            / count as f32
                    }
                    PreviewMode::Volume => {
                        // Homogeneous absorption law, stratified integration of two density bands.
                        let mut optical_depth = 0.0;
                        let jitter = (0.5 + (noise - 0.5) * strength * 2.0).clamp(0.0, 1.0);
                        for step in 0..8 {
                            let z = (step as f32 + jitter) / 8.0;
                            let d = z - (0.18 + 0.48 * u);
                            let e = z - (0.70 - 0.32 * v);
                            optical_depth +=
                                (2.0 * (-95.0 * d * d).exp() + 1.3 * (-145.0 * e * e).exp()) / 8.0;
                        }
                        1.0 - (-optical_depth).exp()
                    }
                    PreviewMode::ErrorMap => (dither(u, noise) - u).abs() * 8.0,
                    PreviewMode::Difference => comparison.map_or(0.0, |b| {
                        let bx = x * b.width() / n;
                        let by = y * b.width() / n;
                        (dither(u, noise) - dither(u, sample(b, frame, bx, by))).abs() * 8.0
                    }),
                };
                let mapped = if matches!(mode, PreviewMode::Raw | PreviewMode::Tiled) {
                    value // Exact mask preview. Gamma/exposure apply to the simulated scene only.
                } else {
                    (value * exposure)
                        .clamp(0.0, 1.0)
                        .powf(1.0 / gamma.max(0.1))
                };
                pixels.push((mapped * 255.0).round() as u8);
            }
        }
        egui::ColorImage::from_gray([width, width], &pixels)
    }
    fn ensure_images(&mut self, ctx: &egui::Context) {
        if let Some(a) = &self.first {
            if self.image_a.is_none() {
                let options = if self.filtered {
                    egui::TextureOptions::LINEAR
                } else {
                    egui::TextureOptions::NEAREST
                };
                let image = Self::create_preview(
                    &a.texture,
                    self.frame,
                    self.display,
                    self.strength,
                    self.exposure,
                    self.gamma,
                    self.display_scale,
                    self.accumulation,
                    self.second.as_ref().map(|value| &value.texture),
                );
                self.image_a = Some(ctx.load_texture("blue-noise-a", image, options));
            }
            if self.spectrum.is_none() {
                let n = a.texture.width();
                let raw: Vec<u8> = a
                    .slice(self.frame)
                    .fft
                    .iter()
                    .flat_map(|&v| {
                        let u = (v.clamp(0.0, 1.0) * 255.0) as u8;
                        [u, u, u, 255]
                    })
                    .collect();
                self.spectrum = Some(ctx.load_texture(
                    "blue-noise-fft",
                    egui::ColorImage::from_rgba_unmultiplied([n, n], &raw),
                    egui::TextureOptions::NEAREST,
                ));
            }
        }
        if let Some(b) = &self.second {
            if self.spectrum_b.is_none() {
                let n = b.texture.width();
                let raw: Vec<u8> = b
                    .slice(self.frame)
                    .fft
                    .iter()
                    .flat_map(|&v| {
                        let u = (v.clamp(0.0, 1.0) * 255.0) as u8;
                        [u, u, u, 255]
                    })
                    .collect();
                self.spectrum_b = Some(ctx.load_texture(
                    "blue-noise-fft-b",
                    egui::ColorImage::from_rgba_unmultiplied([n, n], &raw),
                    egui::TextureOptions::NEAREST,
                ));
            }
            if self.image_b.is_none() && self.display != PreviewMode::Difference {
                let options = if self.filtered {
                    egui::TextureOptions::LINEAR
                } else {
                    egui::TextureOptions::NEAREST
                };
                self.image_b = Some(ctx.load_texture(
                    "blue-noise-b",
                    Self::create_preview(
                        &b.texture,
                        self.frame,
                        self.display,
                        self.strength,
                        self.exposure,
                        self.gamma,
                        self.display_scale,
                        self.accumulation,
                        self.first.as_ref().map(|value| &value.texture),
                    ),
                    options,
                ));
            }
        }
    }
    fn check_source_revision(&self) -> Result<(), String> {
        if let Some(path) = self.editing.as_ref() {
            if self.source_revision.as_ref() != SourceRevision::read(path).ok().as_ref()
                || self.source_revision.is_none()
            {
                return Err("Source or its metadata changed outside this window. Reopen the asset before saving or exporting.".into());
            }
        }
        Ok(())
    }

    fn refresh_source_revision(&mut self) {
        self.source_revision = self
            .editing
            .as_ref()
            .and_then(|path| SourceRevision::read(path).ok());
        self.authored_ktx2 = self.editing.as_ref().is_some_and(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ktx2"))
                && codec::import_for_editor(path).map_or(true, |(_, protected)| protected)
        });
    }

    fn export(&mut self, extension: &str) {
        if let Err(e) = self.check_source_revision() {
            self.error = Some(e);
            return;
        }
        let Some(finished) = &self.first else {
            return;
        };
        let mut path = PathBuf::from(&self.export_path);
        path.set_extension(extension);
        self.error = None;
        let start = std::time::Instant::now();
        let same_source = self.editing.as_ref().filter(|source| {
            *source == &path
                || source
                    .canonicalize()
                    .ok()
                    .zip(path.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b)
        });
        let result = if extension == "png" {
            if let Some(source) = same_source {
                if finished.texture.layers() != 1 {
                    Err("A frame export cannot overwrite the original PNG asset. Choose a new export path.".into())
                } else {
                    let folder = source.parent().unwrap_or_else(|| Path::new("."));
                    Self::persist_asset(&finished.texture, folder, Some(source)).map(|_| ())
                }
            } else {
                codec::encode_png_frame(&finished.texture, self.frame % finished.texture.layers())
                    .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()))
            }
        } else if let Some(source) = self.editing.as_ref().filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ktx2"))
        }) {
            if same_source.is_some() {
                // In-place export is also an asset save: keep the sidecar
                // recipe synchronized with the exact generated snapshot.
                let folder = source.parent().unwrap_or_else(|| Path::new("."));
                Self::persist_asset(&finished.texture, folder, Some(source)).map(|_| ())
            } else {
                codec::export_authored_ktx2(&finished.texture, source, &path)
            }
        } else {
            codec::export(&finished.texture, &path)
        };
        self.last_export_ms = start.elapsed().as_secs_f64() * 1000.0;
        match result {
            Ok(()) => {
                if same_source.is_some() {
                    self.refresh_source_revision();
                }
                self.message = format!("Exported: {}", path.display());
            }
            Err(e) => self.error = Some(e),
        }
    }
    /// Persist the exact generated snapshot. New arrays never replace a single-frame PNG.
    fn persist_asset(
        texture: &Texture,
        folder: &Path,
        editing: Option<&PathBuf>,
    ) -> Result<PathBuf, String> {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let ext = if texture.layers() > 1 { "ktx2" } else { "png" };
        let path = if let Some(existing) = editing.filter(|p| {
            !(texture.layers() > 1 && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
        }) {
            existing.clone()
        } else {
            let suggested = format!(
                "blue_noise_{}_{}.{}",
                texture.width(),
                texture.parameters.seed,
                ext
            );
            let mut candidate = folder.join(&suggested);
            let mut number = 1;
            while candidate.exists() {
                candidate = folder.join(format!(
                    "blue_noise_{}_{}_{}.{}",
                    texture.width(),
                    texture.parameters.seed,
                    number,
                    ext
                ));
                number += 1;
            }
            candidate
        };

        if editing.is_some_and(|source| source == &path)
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ktx2"))
        {
            // A KTX2's actual authored layout is authoritative, even if it
            // changed on disk since this window was opened.
            let (_, protected) = codec::import_for_editor(&path)?;
            if protected
                && crate::asset_ids::blue_noise_parameters_of(&path).as_ref()
                    != Some(&texture.parameters)
            {
                return Err("Cannot change the generation recipe of an authored KTX2 in place. Export the edited mask to a new path.".into());
            }
            codec::export_authored_ktx2(texture, &path, &path)?;
            if protected {
                // Both bytes and recipe are identical. Avoid changing the
                // source's UID or any unrelated authored metadata.
                return Ok(path);
            }
        } else {
            codec::export(texture, &path)?;
        }
        if crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture).is_none()
            || !crate::asset_ids::set_blue_noise_parameters(&path, &texture.parameters)
        {
            return Err(format!(
                "Texture saved, but metadata failed: {}",
                path.display()
            ));
        }

        Ok(path)
    }
    fn save_asset(&mut self, world: &mut World, session: &mut EditorSession) {
        if let Err(e) = self.check_source_revision() {
            self.error = Some(e);
            return;
        }
        let Some(finished) = &self.first else {
            return;
        };
        let root = Path::new(crate::content_browser::ROOT);
        let rel = Path::new(&self.asset_folder);
        if rel.components().any(|c| {
            !matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        }) {
            self.error = Some("Invalid asset folder".into());
            return;
        }
        let start = std::time::Instant::now();
        let result = Self::persist_asset(&finished.texture, &root.join(rel), self.editing.as_ref());
        self.last_export_ms = start.elapsed().as_secs_f64() * 1000.0;
        let path = match result {
            Ok(path) => path,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        world.rescan_assets();
        session.browser.invalidate();
        self.editing = Some(path.clone());
        self.refresh_source_revision();
        self.export_path = path.to_string_lossy().to_string();
        self.message = format!("Saved asset: {}", path.display());
        self.error = None;
    }
    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Generation");
        if self.params.generation_version == 1 {
            ui.small("Legacy v1 keeps the original direction and display model.");
            if ui.button("Use v2 for next generation").clicked() {
                self.params.generation_version = super::GENERATOR_VERSION;
            }
        }
        if self
            .first
            .as_ref()
            .is_some_and(|f| f.texture.parameters != self.params)
        {
            ui.small("Draft settings differ. Generate to update preview and saved pixels.");
        }
        egui::ComboBox::from_id_salt("blue_noise_algo")
            .selected_text(self.params.algorithm.label())
            .show_ui(ui, |ui| {
                for a in Algorithm::ALL {
                    ui.selectable_value(&mut self.params.algorithm, a, a.label());
                }
            });
        egui::ComboBox::from_id_salt("blue_noise_size")
            .selected_text(format!("{} × {}", self.params.size, self.params.size))
            .show_ui(ui, |ui| {
                for n in [16, 32, 64, 128, 256, 512] {
                    ui.selectable_value(&mut self.params.size, n, format!("{n} × {n}"));
                }
            });
        ui.horizontal(|ui| {
            ui.label("Bit depth");
            ui.selectable_value(&mut self.params.bit_depth, BitDepth::R8, "R8");
            ui.selectable_value(&mut self.params.bit_depth, BitDepth::R16, "R16");
        });
        if self.params.algorithm == Algorithm::Spatiotemporal {
            egui::ComboBox::from_id_salt("noise_stbn_frames")
                .selected_text(format!("{} frames", self.params.layers))
                .show_ui(ui, |ui| {
                    for f in [8, 16, 32, 64] {
                        ui.selectable_value(&mut self.params.layers, f, format!("{f}"));
                    }
                });
            ui.checkbox(&mut self.params.temporal_tileable, "Temporal loop");
        }
        ui.horizontal(|ui| {
            ui.label("Seed");
            ui.add(egui::DragValue::new(&mut self.params.seed));
        });
        ui.checkbox(&mut self.params.tileable, "Seamless X/Y");
        ui.separator();
        let before = self.params.profile;
        egui::ComboBox::from_id_salt("noise_profile")
            .selected_text(self.params.profile.label())
            .show_ui(ui, |ui| {
                for profile in Profile::ALL {
                    ui.selectable_value(&mut self.params.profile, profile, profile.label());
                }
            });
        if self.params.profile != before && self.params.profile != Profile::Custom {
            self.params.spectrum = super::Spectrum::preset(self.params.profile);
        }
        let old_spectrum = self.params.spectrum.clone();
        ui.collapsing("Spectral optimizer", |ui| {
            let directional = self.params.algorithm == Algorithm::Anisotropic
                && self.params.generation_version >= 2;
            let mut strength = self.params.directional_strength();
            let s = &mut self.params.spectrum;
            ui.add(
                egui::Slider::new(&mut s.low_frequency_suppression, 0.0..=1.0)
                    .text("Low freq suppression"),
            );
            ui.add(egui::Slider::new(&mut s.peak_frequency, 0.05..=0.5).text("Peak frequency"));
            ui.add(
                egui::Slider::new(&mut s.spectral_bandwidth, 0.02..=0.5).text("Spectral bandwidth"),
            );
            ui.add(egui::Slider::new(&mut s.spectral_slope, -2.0..=2.0).text("Spectral slope"));
            ui.add(egui::Slider::new(&mut s.isotropy, 0.0..=1.0).text("Isotropy"));
            ui.add(
                egui::Slider::new(&mut s.anisotropy_direction, -180.0..=180.0)
                    .text("Anisotropy angle"),
            );
            let min = if directional { 0.01 } else { 0.0 };
            if ui
                .add(egui::Slider::new(&mut strength, min..=1.0).text("Anisotropy strength"))
                .changed()
            {
                s.anisotropy_strength = strength;
            }
            ui.add(egui::Slider::new(&mut s.optimization_iterations, 0..=30000).text("Iterations"));
            ui.add(egui::Slider::new(&mut s.spatial_weight, 0.01..=5.0).text("Spatial weight"));
            ui.add(egui::Slider::new(&mut s.temporal_weight, 0.01..=5.0).text("Temporal weight"));
        });
        if self.params.spectrum != old_spectrum {
            self.params.profile = Profile::Custom;
        }
        if self.params.algorithm == Algorithm::Spatiotemporal {
            if let Some(first) = self.first.as_ref().filter(|a| a.temporal.is_some()) {
                let base = &first.texture.parameters;
                let changed = self.params.spectrum != base.spectrum
                    || self.params.temporal_tileable != base.temporal_tileable;
                let compare = ui.add_enabled(
                    changed && self.job.is_none(),
                    egui::Button::new("Compare STBN settings"),
                );
                if compare
                    .on_disabled_hover_text("Finish A, then change the spectrum or Temporal loop.")
                    .on_hover_text(
                        "Use the draft spectrum and loop with A’s seed, frames, size and depth.",
                    )
                    .clicked()
                {
                    let params = Parameters {
                        spectrum: self.params.spectrum.clone(),
                        profile: self.params.profile,
                        temporal_tileable: self.params.temporal_tileable,
                        ..base.clone()
                    };
                    self.show_temporal = true;
                    self.start_generation(params, true);
                }
            }
        }
        ui.collapsing("Viewing profile (CSF approximation)", |ui| {
            let v = &mut self.params.viewing;
            ui.add(egui::Slider::new(&mut v.distance_cm, 20.0..=150.0).text("Distance, cm"));
            ui.add(egui::Slider::new(&mut v.ppi, 60.0..=400.0).text("Display PPI"));
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut v.display_width)
                        .range(1..=u32::MAX)
                        .prefix("W "),
                );
                ui.add(
                    egui::DragValue::new(&mut v.display_height)
                        .range(1..=u32::MAX)
                        .prefix("H "),
                );
            });
            ui.add(
                egui::Slider::new(&mut v.luminance_cd_m2, 20.0..=500.0).text("Luminance, cd/m²"),
            );
            ui.add(egui::Slider::new(&mut v.contrast, 0.0..=1.0).text("Contrast"));
            ui.add(egui::Slider::new(&mut v.amplitude, 0.0..=1.0).text("Amplitude"));
            ui.small("Default: 60 cm, 96 PPI, 1920×1080, 120 cd/m².");
            ui.small("Perceptual score is a CSF estimate, not guaranteed invisibility.");
        });
    }
    fn visualization(&mut self, ui: &mut egui::Ui) {
        ui.heading("Preview / A–B");
        let before = self.display;
        egui::ComboBox::from_id_salt("noise_preview_kind")
            .selected_text(self.display.label())
            .show_ui(ui, |ui| {
                for mode in PreviewMode::ALL {
                    ui.selectable_value(&mut self.display, mode, mode.label());
                }
            });
        if self.display != before {
            self.image_a = None;
            self.image_b = None;
        }
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.filtered, "Filtered").changed() {
                self.image_a = None;
                self.image_b = None;
            }
            ui.checkbox(&mut self.animated, "Animated");
        });
        let previous_frame = self.frame;
        let frame_count = self
            .first
            .iter()
            .chain(self.second.iter())
            .map(|f| f.texture.layers())
            .max()
            .unwrap_or(1);
        if self.animated && frame_count > 1 {
            let frame = (ui.input(|i| i.time * 4.0) as usize) % frame_count;
            if self.frame != frame {
                self.frame = frame;
                self.image_a = None;
                self.image_b = None;
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        let max_frame = frame_count - 1;
        if ui
            .add(egui::Slider::new(&mut self.frame, 0..=max_frame).text("Frame index"))
            .changed()
        {
            self.image_a = None;
            self.image_b = None;
        }
        if ui
            .add(egui::Slider::new(&mut self.strength, 0.0..=0.5).text("Noise strength"))
            .changed()
        {
            self.image_a = None;
            self.image_b = None;
        }
        if ui
            .add(egui::Slider::new(&mut self.exposure, 0.1..=4.0).text("Exposure"))
            .changed()
        {
            self.image_a = None;
            self.image_b = None;
        }
        if ui
            .add(egui::Slider::new(&mut self.gamma, 1.0..=3.0).text("View gamma"))
            .changed()
        {
            self.image_a = None;
            self.image_b = None;
        }
        if ui
            .add(egui::Slider::new(&mut self.display_scale, 0.25..=4.0).text("Display scale"))
            .changed()
        {
            self.image_a = None;
            self.image_b = None;
        }
        ui.add(egui::Slider::new(&mut self.zoom, 0.5..=4.0).text("Zoom"));
        if self.display == PreviewMode::Taa
            && ui
                .add(egui::Slider::new(&mut self.accumulation, 1..=64).text("Accumulation frames"))
                .changed()
        {
            self.image_a = None;
            self.image_b = None;
        }
        if previous_frame != self.frame {
            self.spectrum = None;
            self.spectrum_b = None;
        }
        self.ensure_images(ui.ctx());
        // A and B use identical texel magnification, including every tile of the 4x4 preview.
        // Scroll the image, never expand the surrounding column or silently scale a large mask.
        let preview = |ui: &mut egui::Ui, id: &str, handle: &egui::TextureHandle| {
            let [w, h] = handle.size();
            let extent = egui::vec2(w as f32, h as f32) * self.zoom;
            egui::ScrollArea::both()
                .id_salt(id)
                .auto_shrink([false, true])
                .max_height(280.0)
                .show(ui, |ui| {
                    ui.image((handle.id(), extent));
                });
        };
        if let Some(handle) = &self.image_a {
            ui.label("A");
            preview(ui, "noise_pan_a", handle);
        } else {
            ui.label("Generate a mask to see its preview.");
        }
        if let (Some(b), Some(handle)) = (&self.second, &self.image_b) {
            ui.label(format!("B: {}", b.texture.parameters.algorithm.label()));
            preview(ui, "noise_pan_b", handle);
        }
        if self.display == PreviewMode::Difference && self.second.is_none() {
            ui.label("Generate comparison texture B to view the difference.");
        }
        if matches!(self.display, PreviewMode::Taa | PreviewMode::Volume) {
            ui.small(
                "Synthetic preview, not an in-game measurement. TAA accumulates actual slices; a static 2D mask repeats the same sample.",
            );
        }
    }
    fn diagnostic(&mut self, ui: &mut egui::Ui) {
        ui.heading("Measured FFT");
        let Some(first) = &self.first else {
            ui.label("Generate a mask to measure its spectrum.");
            return;
        };
        let has_temporal =
            first.temporal.is_some() || self.second.as_ref().is_some_and(|b| b.temporal.is_some());
        if has_temporal {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.show_temporal, false, "Spatial");
                ui.selectable_value(&mut self.show_temporal, true, "Temporal");
            });
        }
        if has_temporal && self.show_temporal {
            temporal::show(ui, first, self.second.as_ref());
        } else {
            self.spatial_diagnostics(ui, first);
        }
        ui.separator();
        ui.label(format!(
            "Texture memory: {} bytes",
            first.texture.byte_len()
        ));
        if first.timing.sampling_ms > 0.0 {
            ui.label(format!("Backend: {}", first.timing.backend.label()));
        }
        ui.label(format!("Generation: {:.2} ms", first.timing.sampling_ms));
        ui.label(format!(
            "Spectral optimization: {:.2} ms",
            first.timing.optimization_ms
        ));
        ui.label(format!(
            "Fourier projection incl. transfers: {:.2} ms",
            first.timing.projection_ms
        ));
        ui.label(format!("FFT + metrics: {:.2} ms", first.fft_ms));
        ui.label(format!("Last export: {:.2} ms", self.last_export_ms));
    }
    fn spatial_diagnostics(&self, ui: &mut egui::Ui, first: &Finished) {
        if first.temporal.is_some() {
            ui.small(format!(
                "A · frame {} of {} (zero-based)",
                self.frame,
                first.slices.len()
            ));
        }
        if let Some(handle) = &self.spectrum {
            ui.image((handle.id(), egui::vec2(220.0, 220.0)));
        }
        let slice = first.slice(self.frame);
        ui.label("Radial Power Spectrum");
        draw_lines(
            ui,
            (&slice.radial, slice.side),
            (&slice.target_radial, slice.side),
        );
        ui.label("Histogram");
        draw_histogram(ui, &slice.histogram);
        let m = &slice.metrics;
        egui::Grid::new("noise_metrics")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (title, value) in [
                    ("Low-frequency energy", m.low_frequency_energy_ratio),
                    ("Spectral peak (cycles/texel)", m.spectral_peak),
                    ("Spectral flatness", m.spectral_flatness),
                    ("Radial deviation", m.radial_spectrum_deviation),
                    ("Angular anisotropy", m.angular_anisotropy),
                    ("Histogram uniformity", m.histogram_uniformity),
                    ("Spatial autocorrelation", m.spatial_autocorrelation),
                    ("Perceptual error", m.perceptual_error_score),
                ] {
                    ui.label(title);
                    ui.label(format!("{value:.5}"));
                    ui.end_row();
                }
            });
        if let Some(second) = &self.second {
            ui.separator();
            ui.label(format!(
                "FFT B · frame {}",
                self.frame % second.slices.len()
            ));
            if let Some(texture) = &self.spectrum_b {
                ui.image((texture.id(), egui::vec2(220.0, 220.0)));
            }
            ui.label("Radial Power Spectrum A/B");
            let other = second.slice(self.frame);
            draw_lines(ui, (&slice.radial, slice.side), (&other.radial, other.side));
            ui.label(format!(
                "Perceptual error A={:.6}, B={:.6}",
                m.perceptual_error_score,
                second.slice(self.frame).metrics.perceptual_error_score
            ));
        }
    }
}

fn draw_lines(ui: &mut egui::Ui, (a, na): (&[f32], usize), (b, nb): (&[f32], usize)) {
    // Radial bins are centered on i / N. A/B textures can have different N.
    let xmax = ((a.len() - 1) as f32 / na as f32).max((b.len() - 1) as f32 / nb as f32);
    ui.small(format!("0 .. {xmax:.3} cycles/texel"));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(245.0, 100.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
        egui::StrokeKind::Inside,
    );
    let ymax = a.iter().chain(b).copied().fold(0.0, f32::max).max(0.001);
    for (data, n, color) in [
        (a, na, egui::Color32::LIGHT_BLUE),
        (b, nb, egui::Color32::YELLOW),
    ] {
        for i in 1..data.len() {
            let at = |idx: usize| {
                egui::pos2(
                    rect.left() + idx as f32 / n as f32 / xmax * rect.width(),
                    rect.bottom() - (data[idx] / ymax).clamp(0.0, 1.0) * rect.height(),
                )
            };
            painter.line_segment([at(i - 1), at(i)], egui::Stroke::new(1.5, color));
        }
    }
}
fn draw_histogram(ui: &mut egui::Ui, counts: &[u32]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(245.0, 65.0), egui::Sense::hover());
    let max = counts.iter().copied().max().unwrap_or(1).max(1) as f32;
    for (i, &count) in counts.iter().enumerate() {
        let x = rect.left() + i as f32 / 256.0 * rect.width();
        let bottom = rect.bottom();
        let top = bottom - count as f32 / max * rect.height();
        ui.painter().line_segment(
            [egui::pos2(x, top), egui::pos2(x, bottom)],
            egui::Stroke::new(1.0, egui::Color32::LIGHT_BLUE),
        );
    }
}

pub fn show(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(mut state) = session.blue_noise_generator.take() else {
        return;
    };
    state.device = ctx
        .data(|d| d.get_temp::<super::gpu::EditorGpu>(egui::Id::new("noise.compute")))
        .and_then(|gpu| gpu.get().cloned());
    state.poll(ctx);
    let mut opened = true;
    egui::Window::new("Blue Noise Texture Generator")
        .id(egui::Id::new("blue_noise_generator_window"))
        .open(&mut opened)
        .resizable(true)
        .default_size([1240.0, 760.0])
        .show(ctx, |ui| {
            let height = ui.available_height().max(250.0) - 85.0;
            ui.columns(3, |columns| {
                egui::ScrollArea::vertical()
                    .id_salt("noise_column_0")
                    .max_height(height)
                    .show(&mut columns[0], |ui| state.settings(ui));
                egui::ScrollArea::vertical()
                    .id_salt("noise_column_1")
                    .max_height(height)
                    .show(&mut columns[1], |ui| state.visualization(ui));
                egui::ScrollArea::vertical()
                    .id_salt("noise_column_2")
                    .max_height(height)
                    .show(&mut columns[2], |ui| state.diagnostic(ui));
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if state.job.is_none() {
                    ui.add_enabled_ui(state.device.is_some(), |ui| {
                        ui.checkbox(&mut state.use_gpu, "Use GPU compute");
                    });
                    if state.device.is_none() {
                        ui.label("CPU (no GPU device)");
                    } else if state.use_gpu
                        && matches!(
                            state.params.algorithm,
                            Algorithm::Classic | Algorithm::VoidAndCluster
                        )
                    {
                        ui.label("CPU rank solver");
                    }
                    if ui.button("Generate / Regenerate").clicked() {
                        state.generate(false);
                    }
                    if ui
                        .add_enabled(state.first.is_some(), egui::Button::new("Compare"))
                        .on_disabled_hover_text("Generate A before comparing.")
                        .clicked()
                    {
                        state.generate(true);
                    }
                } else {
                    let job = state.job.as_ref().unwrap();
                    let progress = job.progress.load(Ordering::Relaxed);
                    if progress >= 900 {
                        ui.label(format!("Analyzing {}%", progress - 900));
                    } else {
                        ui.label(format!("Generating {:.1}%", progress as f32 / 9.0));
                    }
                    if ui.button("Cancel").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                }
                egui::ComboBox::from_id_salt("noise_compare_algo")
                    .selected_text(state.secondary_algorithm.label())
                    .show_ui(ui, |ui| {
                        for algorithm in Algorithm::ALL {
                            ui.selectable_value(
                                &mut state.secondary_algorithm,
                                algorithm,
                                algorithm.label(),
                            );
                        }
                    });
                if ui
                    .add_enabled(state.first.is_some(), egui::Button::new("Save Asset"))
                    .on_disabled_hover_text("Wait for a completed mask A.")
                    .clicked()
                {
                    state.save_asset(world, session);
                }
                if ui
                    .add_enabled(
                        state.first.is_some(),
                        egui::Button::new(
                            if state.first.as_ref().is_some_and(|f| f.texture.layers() > 1) {
                                "Export frame PNG"
                            } else {
                                "Export PNG"
                            },
                        ),
                    )
                    .on_disabled_hover_text("Wait for a completed mask A.")
                    .clicked()
                {
                    state.export("png");
                }
                if ui
                    .add_enabled(state.first.is_some(), egui::Button::new("Export KTX2"))
                    .on_disabled_hover_text("Wait for a completed mask A.")
                    .clicked()
                {
                    state.export("ktx2");
                }
                if ui.button("Reset Settings").clicked() {
                    let defaults = WindowState::new(&state.asset_folder).snapshot(false);
                    state.apply(&defaults);
                    state.invalidate_images();
                }
            });
            if state.authored_ktx2 {
                ui.label("Preview: mip 0, all frames. Unchanged KTX2 exports keep the entire container. After regeneration, export to a NEW path; authored mip and metadata cannot be overwritten.");
            }
            ui.horizontal(|ui| {
                ui.label("Export path");
                ui.add(egui::TextEdit::singleline(&mut state.export_path).desired_width(500.0));
            });
            if let Some(e) = &state.error {
                ui.colored_label(egui::Color32::LIGHT_RED, e);
            }
            if !state.message.is_empty() {
                ui.label(&state.message);
            }
        });
    if opened {
        session.blue_noise_generator = Some(state);
    } else {
        session.browser.settings.ui.blue_noise = Some(state.snapshot(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_slice_tile_history_and_difference() {
        let p = Parameters {
            size: 16,
            layers: 8,
            algorithm: Algorithm::Spatiotemporal,
            ..Parameters::default()
        };
        let mut tex = Texture {
            parameters: p,
            pixels: vec![0; 16 * 16 * 8],
        };
        for layer in 0..8 {
            for k in 0..256 {
                tex.pixels[layer * 256 + k] = ((k + layer * 31) % 256) as u16 * 257;
            }
        }
        let show = |mode, frame, n, comparison| {
            WindowState::create_preview(&tex, frame, mode, 0.5, 1.0, 1.0, 1.0, n, comparison)
        };
        let raw = show(PreviewMode::Raw, 3, 1, None);
        let tile = show(PreviewMode::Tiled, 3, 1, None);
        for y in 0..64 {
            for x in 0..64 {
                assert_eq!(tile[(x, y)], raw[(x % 16, y % 16)]);
                assert_eq!(
                    raw[(x % 16, y % 16)].r(),
                    (tex.pixels[3 * 256 + (y % 16) * 16 + x % 16] / 257) as u8
                );
            }
        }
        let history = show(PreviewMode::Taa, 2, 2, None);
        let now = show(PreviewMode::Taa, 2, 1, None);
        let prev = show(PreviewMode::Taa, 1, 1, None);
        assert!(now.pixels != prev.pixels);
        for (i, c) in history.pixels.iter().enumerate() {
            assert!(
                (2 * i32::from(c.r())
                    - i32::from(now.pixels[i].r())
                    - i32::from(prev.pixels[i].r()))
                .abs()
                    <= 2
            );
        }
        assert!(show(PreviewMode::Difference, 3, 1, Some(&tex))
            .pixels
            .iter()
            .all(|c| c.r() == 0));
        assert!(
            show(PreviewMode::Volume, 0, 1, None).pixels
                != show(PreviewMode::Volume, 4, 1, None).pixels
        );
    }
    #[test]
    fn generator_preferences_restore_without_starting_a_job() {
        let mut w = WindowState::new("textures");
        w.params.seed = 456;
        w.strength = 0.25;
        w.filtered = true;
        w.display = PreviewMode::Taa;
        let mut editor = crate::editor::test_session();
        editor.blue_noise_generator = Some(w);
        let saved = serde_yaml_ng::to_string(&editor.ui_snapshot()).unwrap();
        let recovered = serde_yaml_ng::from_str(&saved).unwrap();
        let mut editor = crate::editor::test_session();
        editor.apply_ui_settings(&recovered, &Default::default(), false, false);
        let restored = editor.blue_noise_generator.unwrap();
        assert_eq!(
            (
                restored.params.seed,
                restored.strength,
                restored.filtered,
                restored.display
            ),
            (456, 0.25, true, PreviewMode::Taa)
        );
        assert!(restored.job.is_none());
    }
    fn wait(w: &mut WindowState) {
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while w.job.is_some() && std::time::Instant::now() < deadline {
            w.poll(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(w.job.is_none());
        assert!(w.error.is_none(), "{:?}", w.error);
    }

    #[test]
    fn compare_uses_published_snapshot_and_cancel_preserves_a() {
        let mut w = WindowState::new("textures");
        w.params.size = 16;
        w.params.algorithm = Algorithm::White;
        w.generate(false);
        wait(&mut w);
        let p = w.params.clone();
        w.params.size = 32;
        w.params.seed += 1;
        w.secondary_algorithm = Algorithm::InterleavedGradient;
        w.generate(true);
        wait(&mut w);
        assert_eq!(
            w.second.as_ref().unwrap().texture.parameters,
            Parameters {
                algorithm: Algorithm::InterleavedGradient,
                ..p.clone()
            }
        );
        w.generate(false);
        w.job
            .as_ref()
            .unwrap()
            .cancel
            .store(true, Ordering::Relaxed);
        wait(&mut w);
        assert_eq!(w.first.as_ref().unwrap().texture.parameters, p);
        assert!(w.second.is_some());
    }
    #[test]
    fn array_save_preserves_the_original_png_and_reuses_array_uid() {
        let dir = std::env::temp_dir().join(format!(
            "blue-persist-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut p = Parameters {
            algorithm: Algorithm::White,
            size: 16,
            layers: 8,
            ..Default::default()
        };
        let first = super::super::generate(&p, |_| {}, || false).unwrap();
        let orig = WindowState::persist_asset(&first, &dir, None).unwrap();
        let uid = |path: &Path| {
            crate::asset_ids::ensure_uid(path, crate::asset_ids::MetaKind::Texture).unwrap()
        };
        let original_uid = uid(&orig);
        let material =
            crate::texture_import::load_material_asset_at("authored.png", &orig).unwrap();
        let native = material
            .scalar
            .expect("authored R8 PNG must remain a native scalar source");
        assert_eq!(native.format, wgpu::TextureFormat::R8Unorm);
        assert_eq!(native.levels[0], first.quantized());
        p.algorithm = Algorithm::Spatiotemporal;
        p.seed += 1;
        p.bit_depth = BitDepth::R16;
        let next = super::super::generate(&p, |_| {}, || false).unwrap();
        let array = WindowState::persist_asset(&next, &dir, Some(&orig)).unwrap();
        let id = uid(&array);
        assert!(array.extension().unwrap().eq_ignore_ascii_case("ktx2"));
        assert_ne!(original_uid, id);
        assert_eq!(uid(&orig), original_uid);
        assert!(codec::import(&orig).unwrap().pixels == first.pixels);
        assert_eq!(
            WindowState::persist_asset(&next, &dir, Some(&array)).unwrap(),
            array
        );
        assert_eq!(uid(&array), id);
        let mut reopened = WindowState::from_asset(&array).unwrap();
        wait(&mut reopened);
        assert!(reopened.first.as_ref().unwrap().temporal.is_some());
        assert_eq!(reopened.params, p);
        assert_eq!(reopened.first.as_ref().unwrap().texture.pixels, next.pixels);
        p.layers = 64;
        assert!(crate::asset_ids::set_blue_noise_parameters(&array, &p));
        assert!(WindowState::from_asset(&array).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn authored_ktx2_save_keeps_uid_and_recipe_even_for_equal_samples() {
        let dir = std::env::temp_dir().join(format!(
            "blue-ktx2-meta-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let params = Parameters {
            algorithm: Algorithm::Spatiotemporal,
            size: 16,
            layers: 8,
            bit_depth: BitDepth::R16,
            ..Default::default()
        };
        let mut texture = Texture {
            parameters: params.clone(),
            pixels: vec![12345; 16 * 16 * 8],
        };
        let path = WindowState::persist_asset(&texture, &dir, None).unwrap();
        let uid = crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        let writer = b"GraphonEngine Blue Noise";
        let offset = bytes
            .windows(writer.len())
            .position(|v| v == writer)
            .unwrap();
        bytes[offset] = b'X'; // noncanonical authored container, identical texels
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            WindowState::persist_asset(&texture, &dir, Some(&path)).unwrap(),
            path
        );
        texture.parameters.seed += 1;
        assert!(WindowState::persist_asset(&texture, &dir, Some(&path)).is_err());
        assert_eq!(
            crate::asset_ids::blue_noise_parameters_of(&path),
            Some(params)
        );
        assert_eq!(
            crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture),
            Some(uid)
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn opened_source_revision_rejects_external_pixel_and_metadata_changes() {
        let dir = std::env::temp_dir().join(format!(
            "blue-source-revision-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let params = Parameters {
            algorithm: Algorithm::Spatiotemporal,
            size: 16,
            layers: 8,
            bit_depth: BitDepth::R16,
            ..Default::default()
        };
        let texture = Texture {
            parameters: params.clone(),
            pixels: vec![11111; 16 * 16 * 8],
        };
        let path = WindowState::persist_asset(&texture, &dir, None).unwrap();
        let mut state = WindowState::new("textures");
        state.editing = Some(path.clone());
        state.refresh_source_revision();
        assert!(state.check_source_revision().is_ok());
        let mut edited = texture.clone();
        edited.pixels[2] += 1;
        codec::export(&edited, &path).unwrap();
        assert!(state.check_source_revision().is_err());
        state.refresh_source_revision();
        assert!(state.check_source_revision().is_ok());
        edited.parameters.seed += 1;
        assert!(crate::asset_ids::set_blue_noise_parameters(
            &path,
            &edited.parameters
        ));
        assert!(state.check_source_revision().is_err());
        // A fresh revision, as after a successful save, can be edited again.
        state.refresh_source_revision();
        assert!(state.check_source_revision().is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn png_in_place_export_updates_recipe_and_refuses_array_frame() {
        let dir = std::env::temp_dir().join(format!(
            "blue-png-recipe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut params = Parameters {
            algorithm: Algorithm::White,
            size: 16,
            layers: 8,
            bit_depth: BitDepth::R8,
            ..Default::default()
        };
        let original = super::super::generate(&params, |_| {}, || false).unwrap();
        let path = WindowState::persist_asset(&original, &dir, None).unwrap();
        let uid = crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture);
        let mut state = WindowState::new("textures");
        state.editing = Some(path.clone());
        state.export_path = path.to_string_lossy().to_string();
        state.refresh_source_revision();
        params.size = 32;
        params.bit_depth = BitDepth::R16;
        state.params = params.clone();
        state.generate(false);
        wait(&mut state);
        state.export("png");
        assert!(state.error.is_none(), "{:?}", state.error);
        assert_eq!(
            crate::asset_ids::blue_noise_parameters_of(&path),
            Some(params.clone())
        );
        assert_eq!(
            crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture),
            uid
        );
        assert_eq!(
            codec::import(&path).unwrap().parameters.bit_depth,
            BitDepth::R16
        );
        let saved = std::fs::read(&path).unwrap();
        params.algorithm = Algorithm::Spatiotemporal;
        params.size = 16;
        state.params = params;
        state.generate(false);
        wait(&mut state);
        state.export("png");
        assert!(state.error.is_some());
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn new_generator_has_known_defaults() {
        let s = WindowState::new("textures");
        assert_eq!(s.params.size, 64);
        assert!(!s.use_gpu, "GPU compute is an explicit opt-in");
        assert!(s.export_path.contains("textures"));
    }
    #[test]
    fn generated_asset_retains_uid_and_parameters_when_reopened() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "graphon_noise_asset_{}_{}.ktx2",
            std::process::id(),
            stamp
        ));
        let params = Parameters {
            algorithm: Algorithm::Spatiotemporal,
            size: 16,
            layers: 8,
            bit_depth: BitDepth::R16,
            seed: 76251,
            spectrum: super::super::Spectrum {
                optimization_iterations: 8,
                ..Default::default()
            },
            ..Parameters::default()
        };
        let texture = super::super::generate(&params, |_| {}, || false).unwrap();
        codec::export(&texture, &path).unwrap();
        let uid = crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture).unwrap();
        assert!(crate::asset_ids::set_blue_noise_parameters(&path, &params));
        let mut opened = WindowState::from_asset(&path).unwrap();
        wait(&mut opened);
        assert!(opened.first.as_ref().unwrap().temporal.is_some());
        assert_eq!(opened.params, params);
        assert_eq!(
            &opened.first.as_ref().unwrap().texture.pixels,
            &texture.pixels
        );
        assert_eq!(
            crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture),
            Some(uid)
        );
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&path));
        let _ = std::fs::remove_file(&path);
    }
    #[test]
    fn temporal_diagnostics_visible_in_dock_and_window() {
        for size in [egui::vec2(1280., 720.), egui::vec2(3840., 2160.)] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            let mut state = WindowState::new("textures");
            state.params.algorithm = Algorithm::Spatiotemporal;
            state.params.size = 16;
            state.params.layers = 8;
            state.generate(false);
            wait(&mut state);
            state.frame = 5;
            let first = state.first.as_ref().unwrap();
            assert_ne!(first.slice(0).fft, first.slice(5).fft);
            let mut reference = first.texture.clone();
            reference.parameters.algorithm = Algorithm::Classic;
            reference.pixels = reference.pixels[5 * 256..6 * 256].to_vec();
            assert_eq!(first.slice(5).fft, analysis::analyze(&reference).fft);
            state.params.temporal_tileable = false;
            state.start_generation(state.params.clone(), true);
            wait(&mut state);
            session.blue_noise_generator = Some(state);
            for dock in [true, false] {
                let ctx = egui::Context::default();
                let mut visible = Vec::new();
                for _ in 0..4 {
                    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                    let raw = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(raw, |ui| {
                        if dock {
                            egui::Panel::right("diagnostics")
                                .exact_size(360.)
                                .show(ui, |ui| {
                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        session
                                            .blue_noise_generator
                                            .as_mut()
                                            .unwrap()
                                            .diagnostic(ui);
                                    });
                                });
                        } else {
                            show(ui, &mut world, &mut session);
                        }
                    });
                    out.textures_delta.clear();
                    visible.clear();
                    for shape in out.shapes {
                        if let egui::epaint::Shape::Text(t) = shape.shape {
                            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                            if shape.clip_rect.intersect(screen).contains(rect.center()) {
                                visible.push(t.galley.job.text.clone());
                            }
                        }
                    }
                }
                for text in [
                    "A · 8 frames · loop",
                    "B · 8 frames · open",
                    "Temporal power",
                    "Autocorrelation",
                    "RMS frame change",
                    "Loop seam ratio",
                ] {
                    assert!(
                        visible.iter().any(|label| label.contains(text)),
                        "missing {text}, dock={dock}, {size:?}, {visible:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn window_is_visible_in_small_and_large_viewports() {
        for size in [[1280.0, 720.0], [3840.0, 2160.0]] {
            let ctx = egui::Context::default();
            let mut world = World::new();
            let mut session = crate::editor::test_session();
            session.blue_noise_generator = Some(WindowState::new("textures"));
            let mut labels = Vec::new();
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0], size[1]),
                ));
                let mut out = ctx.run_ui(raw, |ctx| show(ctx, &mut world, &mut session));
                out.textures_delta.clear();
                labels = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            for label in [
                "Blue Noise Texture Generator",
                "Generation",
                "Export PNG",
                "Save Asset",
            ] {
                assert!(
                    labels.iter().any(|text| text.contains(label)),
                    "missing {label}"
                );
            }
        }
    }

    // Render the actual production egui window, not a reconstruction of its controls.
    // This targets an offscreen swapchain equivalent; desktop input routing is separate.
    #[test]
    #[ignore = "hardware/offscreen editor visual acceptance"]
    fn blue_noise_editor_visual_gpu() {
        capture_window(Algorithm::Optimized);
    }

    #[test]
    #[ignore = "hardware/offscreen temporal diagnostics"]
    fn blue_noise_temporal_visual_gpu() {
        capture_window(Algorithm::Spatiotemporal);
    }

    fn capture_window(algorithm: Algorithm) {
        let (device, queue) = super::super::acceptance::hardware();
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        let ctx = egui::Context::default();
        let device_slot: super::super::gpu::EditorGpu = Default::default();
        device_slot.set((device.clone(), queue.clone())).unwrap();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("noise.compute"), device_slot));
        let mut state = WindowState::new("textures");
        state.params.algorithm = algorithm;
        if algorithm == Algorithm::Spatiotemporal {
            state.params.layers = 16;
            state.params.spectrum.optimization_iterations = 256;
            state.secondary_algorithm = Algorithm::Spatiotemporal;
        }
        state.params.size = 64;
        state.params.seed = 11;
        state.params.bit_depth = BitDepth::R16;
        session.blue_noise_generator = Some(state);
        let size = [1440, 900];
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("editor visual capture"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let mut renderer =
            egui_wgpu::Renderer::new(&device, wgpu::TextureFormat::Rgba8Unorm, Default::default());
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: size,
            pixels_per_point: 1.0,
        };
        let mut buttons: [Option<egui::Pos2>; 3] = [None, None, None];
        for frame in 0..12 {
            let mut raw = egui::RawInput::default();
            raw.time = Some(frame as f64 * 0.1);
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size[0] as f32, size[1] as f32),
            ));
            // Production defaults to CPU. Reach GPU generation through the actual checkbox and button.
            if (2..=5).contains(&frame) || (8..=9).contains(&frame) {
                let target = if frame < 4 {
                    0
                } else if frame < 8 {
                    1
                } else {
                    2
                };
                let pos = buttons[target].expect("editor action visible after sizing");
                raw.events.push(egui::Event::PointerMoved(pos));
                raw.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: frame % 2 == 0,
                    modifiers: Default::default(),
                });
            } else if frame >= 6 {
                raw.events.push(egui::Event::PointerGone);
            }
            let mut out = ctx.run_ui(raw, |ui| show(ui, &mut world, &mut session));
            for clipped in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &clipped.shape {
                    let compare = if algorithm == Algorithm::Spatiotemporal {
                        "Compare STBN settings"
                    } else {
                        "Compare"
                    };
                    for (i, label) in ["Use GPU compute", "Generate / Regenerate", compare]
                        .iter()
                        .enumerate()
                    {
                        if t.galley.job.text == *label {
                            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                            if clipped.clip_rect.contains(rect.center()) {
                                buttons[i] = Some(rect.center());
                            }
                        }
                    }
                }
            }
            if frame == 1 {
                let state = session.blue_noise_generator.as_ref().unwrap();
                assert!(state.device.is_some() && !state.use_gpu);
            }
            if frame == 3 {
                assert!(
                    session.blue_noise_generator.as_ref().unwrap().use_gpu,
                    "GPU checkbox did not toggle"
                );
            }
            if frame == 5 {
                let state = session.blue_noise_generator.as_mut().unwrap();
                assert!(
                    state.job.is_some(),
                    "Generate button did not schedule the worker"
                );
                for _ in 0..2000 {
                    state.poll(&ctx);
                    if state.job.is_none() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(state.first.is_some(), "{:?}", state.error);
                assert_eq!(
                    state.first.as_ref().unwrap().timing.backend,
                    super::super::GenerationBackend::GpuFourier
                );
                if algorithm == Algorithm::Spatiotemporal {
                    state.params.spectrum.temporal_weight = 0.1;
                    state.params.profile = Profile::Custom;
                }
            }
            if frame == 9 {
                let state = session.blue_noise_generator.as_mut().unwrap();
                assert!(
                    state.job.as_ref().is_some_and(|j| j.comparison),
                    "Compare did not schedule B"
                );
                for _ in 0..2000 {
                    state.poll(&ctx);
                    if state.job.is_none() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let a = state.first.as_ref().unwrap();
                let b = state.second.as_ref().unwrap();
                assert_eq!(a.texture.parameters.seed, b.texture.parameters.seed);
                assert_ne!(a.texture.pixels, b.texture.pixels);
                if algorithm == Algorithm::Spatiotemporal {
                    assert_ne!(
                        a.temporal.as_ref().unwrap().power,
                        b.temporal.as_ref().unwrap().power
                    );
                    assert_eq!(b.texture.parameters.spectrum.temporal_weight, 0.1);
                }
            }
            if frame == 11 {
                fn clash(s: &egui::epaint::Shape) -> bool {
                    match s {
                        egui::epaint::Shape::Text(t) => {
                            let text = &t.galley.job.text;
                            text.contains("First use of") || text.contains("Second use of")
                        }
                        egui::epaint::Shape::Vec(children) => children.iter().any(clash),
                        _ => false,
                    }
                }
                assert!(
                    !out.shapes.iter().any(|s| clash(&s.shape)),
                    "duplicate widget or scroll-area IDs in actual editor"
                );
            }
            let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
            for (id, deltas) in &out.textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&device, &queue, *id, delta);
                }
            }
            let mut enc = device.create_command_encoder(&Default::default());
            let pre = renderer.update_buffers(&device, &queue, &mut enc, &jobs, &screen);
            {
                let mut pass = enc
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.035,
                                    g: 0.04,
                                    b: 0.05,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                renderer.render(&mut pass, &jobs, &screen);
            }
            queue.submit(pre.into_iter().chain([enc.finish()]));
            for id in &out.textures_delta.free {
                renderer.free_texture(id);
            }
            out.textures_delta.clear();
        }
        let stride = (size[0] * 4).div_ceil(256) * 256;
        let bytes = u64::from(stride) * u64::from(size[1]);
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        queue.submit([enc.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mut pixels = Vec::new();
        {
            let mapped = slice.get_mapped_range().unwrap();
            for row in mapped.chunks_exact(stride as usize) {
                pixels.extend_from_slice(&row[..size[0] as usize * 4]);
            }
        }
        read.unmap();
        let path = std::env::var_os("GRAPHON_BLUE_NOISE_CAPTURE")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("graphon-blue-noise-editor.png"));
        let file = std::fs::File::create(&path).unwrap();
        let mut png = png::Encoder::new(file, size[0], size[1]);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        println!("Actual generator window / GPU: {}", path.display());
    }
}
