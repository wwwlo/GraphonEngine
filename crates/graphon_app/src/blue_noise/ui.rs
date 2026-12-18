//! Blue Noise asset authoring window. Generation and analysis run off the UI thread.
use super::{analysis, codec, Algorithm, BitDepth, Parameters, Profile, Texture};
use crate::editor::EditorSession;
use crate::world::World;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    analysis: analysis::Analysis,
    timing: super::GenerationTiming,
    fft_ms: f64,
}
struct Job {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Finished, String>>,
    comparison: bool,
}
impl Job {
    fn new(params: Parameters, comparison: bool, gpu: Option<(wgpu::Device, wgpu::Queue)>) -> Self {
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let write_progress = Arc::clone(&progress);
        let read_cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let result = super::generate_backend(
                &params,
                gpu.as_ref().map(|(d, q)| (d, q)),
                |value| {
                    write_progress.store((value * 1000.0) as u32, Ordering::Relaxed);
                },
                || read_cancel.load(Ordering::Relaxed),
            )
            .map(|(texture, timing)| {
                let start = std::time::Instant::now();
                let analysis = analysis::analyze(&texture);
                let fft_ms = start.elapsed().as_secs_f64() * 1000.0;
                Finished {
                    texture,
                    analysis,
                    timing,
                    fft_ms,
                }
            });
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
pub struct WindowState {
    pub asset_folder: String,
    pub editing: Option<PathBuf>,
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
    tiled: Option<egui::TextureHandle>,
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
            tiled: None,
            error: None,
            message: String::new(),
            last_export_ms: 0.0,
            export_path: default_path.to_string_lossy().to_string(),
        }
    }
    pub fn from_asset(path: &Path) -> Result<Self, String> {
        let params = crate::asset_ids::blue_noise_parameters_of(path)
            .ok_or("This texture has no Blue Noise generation metadata")?;
        let texture = codec::import(path)?;
        if texture.parameters.size != params.size {
            return Err("Saved noise metadata and texture resolution differ".into());
        }
        let mut texture = texture;
        texture.parameters = params.clone();
        let start = std::time::Instant::now();
        let analysis = analysis::analyze(&texture);
        let fft_ms = start.elapsed().as_secs_f64() * 1000.0;
        let folder = path
            .parent()
            .and_then(|v| v.strip_prefix(crate::content_browser::ROOT).ok())
            .map(|v| v.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut state = Self::new(&folder);
        state.params = params;
        state.first = Some(Finished {
            texture,
            analysis,
            timing: Default::default(),
            fft_ms,
        });
        state.editing = Some(path.to_owned());
        state.export_path = path.to_string_lossy().to_string();
        Ok(state)
    }
    fn generate(&mut self, comparison: bool) {
        if self.job.is_some() {
            return;
        }
        self.error = None;
        let mut params = self.params.clone();
        if comparison {
            params.algorithm = self.secondary_algorithm;
        }
        if let Err(e) = params.validate() {
            self.error = Some(e);
            return;
        }
        if !comparison {
            self.first = None;
            self.second = None;
        }
        self.job = Some(Job::new(
            params,
            comparison,
            self.device.clone().filter(|_| self.use_gpu),
        ));
        self.message = "Generating...".into();
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let done = self
            .job
            .as_ref()
            .and_then(|job| match job.receiver.try_recv() {
                Ok(value) => Some((job.comparison, value)),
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
                    }
                    self.invalidate_images();
                    self.message = "Generation finished".into();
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
        self.tiled = None;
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
        let tile = if mode == PreviewMode::Tiled { 4 } else { 1 };
        let width = n * tile;
        let mut raw = Vec::with_capacity(width * width * 4);
        let plane = n * n;
        for y in 0..width {
            for x in 0..width {
                let t = frame % texture.layers();
                let index = t * plane + (y % n) * n + x % n;
                let noise = texture.pixels[index] as f32 / 65535.0 - 0.5;
                let coord = x as f32 / width as f32;
                let base = match mode {
                    PreviewMode::Raw | PreviewMode::Tiled => noise + 0.5,
                    PreviewMode::Gradient => coord,
                    PreviewMode::DarkGradient => coord * 0.12,
                    PreviewMode::Midgray => 0.5,
                    PreviewMode::Alpha => {
                        if (x / 16 + y / 16) % 2 == 0 {
                            0.25
                        } else {
                            0.75
                        }
                    }
                    PreviewMode::Taa => 0.5,
                    PreviewMode::Volume => 0.22 + 0.1 * (y as f32 / width as f32),
                    PreviewMode::ErrorMap | PreviewMode::Difference => 0.0,
                };
                let amplitude = if matches!(mode, PreviewMode::Raw | PreviewMode::Tiled) {
                    1.0
                } else {
                    strength
                };
                let temporal_scale = if mode == PreviewMode::Taa {
                    1.0 / (accumulation.max(1) as f32).sqrt()
                } else {
                    1.0
                };
                if matches!(mode, PreviewMode::ErrorMap | PreviewMode::Difference) {
                    let error = if mode == PreviewMode::ErrorMap {
                        noise.abs() * strength
                    } else {
                        comparison
                            .map(|reference| {
                                let other_plane = reference.width() * reference.width();
                                let other = reference.pixels[(frame % reference.layers())
                                    * other_plane
                                    + (y % n) * n
                                    + x % n] as f32
                                    / 65535.0
                                    - 0.5;
                                (noise - other).abs() * strength
                            })
                            .unwrap_or(0.0)
                    };
                    let v = (error * 8.0 * exposure * display_scale).clamp(0.0, 1.0);
                    raw.extend_from_slice(&[
                        (v * 255.0) as u8,
                        ((1.0 - (v - 0.5).abs() * 2.0).max(0.0) * 180.0) as u8,
                        ((1.0 - v) * 255.0) as u8,
                        255,
                    ]);
                } else {
                    let visible =
                        ((base + noise * amplitude * temporal_scale) * exposure * display_scale)
                            .clamp(0.0, 1.0)
                            .powf(1.0 / gamma.max(0.1));
                    let v = (visible * 255.0).round() as u8;
                    raw.extend_from_slice(&[v, v, v, 255]);
                }
            }
        }
        egui::ColorImage::from_rgba_unmultiplied([width, width], &raw)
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
                let n = a.analysis.side;
                let raw: Vec<u8> = a
                    .analysis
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
                let n = b.analysis.side;
                let raw: Vec<u8> = b
                    .analysis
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
    fn export(&mut self, extension: &str) {
        let Some(finished) = &self.first else {
            return;
        };
        let mut path = PathBuf::from(&self.export_path);
        path.set_extension(extension);
        self.error = None;
        let start = std::time::Instant::now();
        let result = codec::export(&finished.texture, &path);
        self.last_export_ms = start.elapsed().as_secs_f64() * 1000.0;
        match result {
            Ok(()) => self.message = format!("Exported: {}", path.display()),
            Err(e) => self.error = Some(e),
        }
    }
    fn save_asset(&mut self, world: &mut World, session: &mut EditorSession) {
        let Some(finished) = &self.first else {
            return;
        };
        let root = Path::new(crate::content_browser::ROOT);
        let folder = root.join(&self.asset_folder);
        if !folder.starts_with(root) || self.asset_folder.contains("..") {
            self.error = Some("Invalid asset folder".into());
            return;
        }
        if let Err(error) = std::fs::create_dir_all(&folder) {
            self.error = Some(error.to_string());
            return;
        }
        let ext = if finished.texture.layers() > 1 {
            "ktx2"
        } else {
            "png"
        };
        let path = if let Some(existing) = self.editing.as_ref() {
            existing.clone()
        } else {
            let suggested = format!(
                "blue_noise_{}_{}.{}",
                finished.texture.width(),
                self.params.seed,
                ext
            );
            let mut candidate = folder.join(&suggested);
            let mut number = 1;
            while candidate.exists() {
                candidate = folder.join(format!(
                    "blue_noise_{}_{}_{}.{}",
                    finished.texture.width(),
                    self.params.seed,
                    number,
                    ext
                ));
                number += 1;
            }
            candidate
        };
        let export_start = std::time::Instant::now();
        let result = codec::export(&finished.texture, &path);
        self.last_export_ms = export_start.elapsed().as_secs_f64() * 1000.0;
        if let Err(e) = result {
            self.error = Some(e);
            return;
        }
        if crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Texture).is_none()
            || !crate::asset_ids::set_blue_noise_parameters(&path, &self.params)
        {
            self.error = Some(format!(
                "Texture saved, but metadata failed: {}",
                path.display()
            ));
            return;
        }
        world.rescan_assets();
        session.browser.invalidate();
        self.editing = Some(path.clone());
        self.export_path = path.to_string_lossy().to_string();
        self.message = format!("Saved asset: {}", path.display());
        self.error = None;
    }
    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Generation");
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
        ui.collapsing("Spectral optimizer", |ui| {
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
            ui.add(
                egui::Slider::new(&mut s.anisotropy_strength, 0.0..=1.0)
                    .text("Anisotropy strength"),
            );
            ui.add(egui::Slider::new(&mut s.optimization_iterations, 0..=30000).text("Iterations"));
            ui.add(egui::Slider::new(&mut s.spatial_weight, 0.01..=5.0).text("Spatial weight"));
            ui.add(egui::Slider::new(&mut s.temporal_weight, 0.01..=5.0).text("Temporal weight"));
        });
        ui.collapsing("Viewing profile (CSF approximation)", |ui| {
            let v = &mut self.params.viewing;
            ui.add(egui::Slider::new(&mut v.distance_cm, 20.0..=150.0).text("Distance, cm"));
            ui.add(egui::Slider::new(&mut v.ppi, 60.0..=400.0).text("Display PPI"));
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut v.display_width).prefix("W "));
                ui.add(egui::DragValue::new(&mut v.display_height).prefix("H "));
            });
            ui.add(egui::Slider::new(&mut v.luminance_cd_m2, 20.0..=500.0).text("Luminance"));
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
            self.invalidate_images();
        }
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.filtered, "Filtered").changed() {
                self.invalidate_images();
            }
            ui.checkbox(&mut self.animated, "Animated");
        });
        if self.animated {
            let frame_count = self.first.as_ref().map(|f| f.texture.layers()).unwrap_or(1);
            let frame = (ui.input(|i| i.time * 4.0) as usize) % frame_count;
            if self.frame != frame {
                self.frame = frame;
                self.invalidate_images();
            }
            ui.ctx().request_repaint();
        }
        let max_frame = self
            .first
            .as_ref()
            .map(|f| f.texture.layers().saturating_sub(1))
            .unwrap_or(0);
        if ui
            .add(egui::Slider::new(&mut self.frame, 0..=max_frame).text("Frame index"))
            .changed()
        {
            self.invalidate_images();
        }
        if ui
            .add(egui::Slider::new(&mut self.strength, 0.0..=0.5).text("Noise strength"))
            .changed()
        {
            self.invalidate_images();
        }
        if ui
            .add(egui::Slider::new(&mut self.exposure, 0.1..=4.0).text("Exposure"))
            .changed()
        {
            self.invalidate_images();
        }
        if ui
            .add(egui::Slider::new(&mut self.gamma, 1.0..=3.0).text("View gamma"))
            .changed()
        {
            self.invalidate_images();
        }
        if ui
            .add(egui::Slider::new(&mut self.display_scale, 0.25..=4.0).text("Display scale"))
            .changed()
        {
            self.invalidate_images();
        }
        ui.add(egui::Slider::new(&mut self.zoom, 0.5..=4.0).text("Zoom"));
        if self.display == PreviewMode::Taa
            && ui
                .add(egui::Slider::new(&mut self.accumulation, 1..=64).text("Accumulation frames"))
                .changed()
        {
            self.invalidate_images();
        }
        self.ensure_images(ui.ctx());
        if let Some(handle) = &self.image_a {
            let side = (self.first.as_ref().unwrap().texture.width() as f32 * self.zoom)
                .clamp(100.0, 600.0);
            let side = if self.display == PreviewMode::Tiled {
                (side * 1.1).min(600.0)
            } else {
                side
            };
            ui.label("A");
            ui.image((handle.id(), egui::vec2(side, side)));
        } else {
            ui.label("Generate a mask to see its preview.");
        }
        if let Some(handle) = &self.image_b {
            ui.label(format!("B: {}", self.secondary_algorithm.label()));
            let side = self
                .first
                .as_ref()
                .map(|f| f.texture.width() as f32 * self.zoom)
                .unwrap_or(256.0);
            let side = side.clamp(100.0, 600.0);
            ui.image((handle.id(), egui::vec2(side, side)));
        }
        if self.display == PreviewMode::Difference && self.second.is_none() {
            ui.label("Generate comparison texture B to view the difference.");
        }
        if matches!(self.display, PreviewMode::Taa | PreviewMode::Volume) {
            ui.small(
                "Synthetic preview: not a measurement of in-game TAA or volumetric rendering.",
            );
        }
    }
    fn diagnostic(&mut self, ui: &mut egui::Ui) {
        ui.heading("Measured FFT");
        if let Some(handle) = &self.spectrum {
            ui.image((handle.id(), egui::vec2(220.0, 220.0)));
        }
        if let Some(first) = &self.first {
            ui.label("Radial Power Spectrum");
            draw_lines(ui, &first.analysis.radial, &first.analysis.target_radial);
            ui.label("Histogram");
            draw_histogram(ui, &first.analysis.histogram);
            let m = &first.analysis.metrics;
            egui::Grid::new("noise_metrics")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    for (title, value) in [
                        ("Low-frequency energy", m.low_frequency_energy_ratio),
                        ("Spectral peak", m.spectral_peak),
                        ("Spectral flatness", m.spectral_flatness),
                        ("Radial deviation", m.radial_spectrum_deviation),
                        ("Angular anisotropy", m.angular_anisotropy),
                        ("Histogram uniformity", m.histogram_uniformity),
                        ("Spatial autocorrelation", m.spatial_autocorrelation),
                        ("Temporal correlation", m.temporal_correlation),
                        ("Perceptual error", m.perceptual_error_score),
                    ] {
                        ui.label(title);
                        ui.label(format!("{value:.5}"));
                        ui.end_row();
                    }
                });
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
            if let Some(second) = &self.second {
                ui.separator();
                ui.label("FFT B (measured)");
                if let Some(texture) = &self.spectrum_b {
                    ui.image((texture.id(), egui::vec2(220.0, 220.0)));
                }
                ui.label("Radial Power Spectrum A/B");
                draw_lines(ui, &first.analysis.radial, &second.analysis.radial);
                ui.label(format!(
                    "Perceptual error A={:.6}, B={:.6}",
                    m.perceptual_error_score, second.analysis.metrics.perceptual_error_score
                ));
            }
        } else {
            ui.label("FFT and metrics use generated texture pixels.");
        }
    }
}

fn draw_lines(ui: &mut egui::Ui, a: &[f32], b: &[f32]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(245.0, 100.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
        egui::StrokeKind::Inside,
    );
    let ymax = a.iter().chain(b).copied().fold(0.0, f32::max).max(0.001);
    for (data, color) in [(a, egui::Color32::LIGHT_BLUE), (b, egui::Color32::YELLOW)] {
        for i in 1..data.len() {
            let at = |idx: usize| {
                egui::pos2(
                    rect.left() + idx as f32 / (data.len() - 1) as f32 * rect.width(),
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
                    if ui.button("Compare").clicked() {
                        state.generate(true);
                    }
                } else {
                    let job = state.job.as_ref().unwrap();
                    let progress = job.progress.load(Ordering::Relaxed);
                    ui.label(format!("Generating: {:.1}%", progress as f32 / 10.0));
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
                if ui.button("Save Asset").clicked() {
                    state.save_asset(world, session);
                }
                if ui.button("Export PNG").clicked() {
                    state.export("png");
                }
                if ui.button("Export KTX2").clicked() {
                    state.export("ktx2");
                }
                if ui.button("Reset Settings").clicked() {
                    state.params = Parameters::default();
                    state.invalidate_images();
                }
            });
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let opened = WindowState::from_asset(&path).unwrap();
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
        let (device, queue) = super::super::acceptance::hardware();
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        let ctx = egui::Context::default();
        let device_slot: super::super::gpu::EditorGpu = Default::default();
        device_slot.set((device.clone(), queue.clone())).unwrap();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("noise.compute"), device_slot));
        let mut state = WindowState::new("textures");
        state.params.algorithm = Algorithm::Optimized;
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
        let mut buttons: [Option<egui::Pos2>; 2] = [None, None];
        for frame in 0..9 {
            let mut raw = egui::RawInput::default();
            raw.time = Some(frame as f64 * 0.1);
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size[0] as f32, size[1] as f32),
            ));
            // Production defaults to CPU. Reach GPU generation through the actual checkbox and button.
            if (2..=5).contains(&frame) {
                let target = if frame < 4 { 0 } else { 1 };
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
                    for (i, label) in ["Use GPU compute", "Generate / Regenerate"]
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
            }
            if frame == 8 {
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
