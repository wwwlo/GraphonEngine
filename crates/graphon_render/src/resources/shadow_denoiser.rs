//! Lazy per-channel temporal shadow statistics and geometry guides.
//! Spatial filtering never feeds its result back into the moments.

use super::frame_init::pipeline_layout;
use super::shadow_denoiser_spatial::ShadowSpatial;
use super::shadow_penumbra::ShadowPenumbra;
use super::RenderTargets;
use crate::snapshot::{RenderSnapshot, ShadowDenoiserSettings, ShadowSettings};
use wgpu::*;

pub(super) const MOMENTS_FORMAT: TextureFormat = TextureFormat::Rgba32Float;
pub(super) const GUIDE_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;
pub(super) const WORKGROUP: u32 = 8;

pub(super) fn sampled(binding: u32, sample_type: TextureSampleType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Texture {
            sample_type,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

pub(super) fn storage(binding: u32, format: TextureFormat) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::StorageTexture {
            access: StorageTextureAccess::WriteOnly,
            format,
            view_dimension: TextureViewDimension::D2,
        },
        count: None,
    }
}

pub(super) fn uniform(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(16),
        },
        count: None,
    }
}

pub(super) fn texture(
    device: &Device,
    label: &str,
    format: TextureFormat,
    size: (u32, u32),
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING
            | TextureUsages::STORAGE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

pub(super) fn params_buffer(device: &Device, words: [u32; 4]) -> Buffer {
    let mut bytes = [0u8; 16];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    let buffer = graphon_gfx::create_buffer_with_sharing(
        device,
        &BufferDescriptor {
            label: Some("shadow denoiser params"),
            size: 16,
            usage: BufferUsages::UNIFORM,
            mapped_at_creation: true,
        },
        graphon_gfx::device_has_async_compute(device),
    );
    buffer
        .slice(..)
        .get_mapped_range_mut()
        .expect("mapped VGSF params")
        .copy_from_slice(&bytes);
    buffer.unmap();
    buffer
}

pub(super) fn entries<'a>(views: &[&'a TextureView]) -> Vec<BindGroupEntry<'a>> {
    views
        .iter()
        .enumerate()
        .map(|(binding, view)| BindGroupEntry {
            binding: binding as u32,
            resource: BindingResource::TextureView(view),
        })
        .collect()
}

struct ShadowDenoiserPipelines {
    layout: BindGroupLayout,
    reset: ComputePipeline,
    accumulate: ComputePipeline,
    reactive: ComputePipeline,
}

impl ShadowDenoiserPipelines {
    fn new(device: &Device, frame: &BindGroupLayout) -> Self {
        let float = TextureSampleType::Float { filterable: false };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shadow VGSF temporal layout"),
            entries: &[
                sampled(0, float),
                sampled(1, TextureSampleType::Depth),
                sampled(2, TextureSampleType::Uint),
                sampled(3, float),
                sampled(4, TextureSampleType::Uint),
                storage(5, MOMENTS_FORMAT),
                storage(6, GUIDE_FORMAT),
                sampled(7, float),
                sampled(8, float),
                uniform(9),
            ],
        });
        let module = super::shader(
            device,
            "shadow VGSF temporal",
            include_str!("../../../../shaders/shadow_denoise_variance.wgsl"),
        );
        let pipeline_layout = pipeline_layout(device, &[Some(frame), Some(&layout)]);
        let make = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let reset = make("cs_reset");
        let accumulate = make("cs_accumulate");
        let reactive = make("cs_reactive");
        Self {
            layout,
            reset,
            accumulate,
            reactive,
        }
    }
}

/// Producer-independent visibility and receiver guides.
pub(super) struct ShadowDenoiserInput<'a> {
    pub(super) visibility: &'a TextureView,
    pub(super) depth: &'a TextureView,
    pub(super) mask: &'a TextureView,
    pub(super) normal: &'a TextureView,
    pub(super) velocity: &'a TextureView,
    pub(super) penumbra: &'a TextureView,
    pub(super) shared_scratch: Option<&'a [Texture; 2]>,
    pub(super) size: (u32, u32),
}

struct ShadowDenoiserResources {
    moments: [Texture; 2],
    guides: [Texture; 2],
    groups: [BindGroup; 2],
    spatial: ShadowSpatial,
    size: (u32, u32),
}

impl ShadowDenoiserResources {
    fn new(
        device: &Device,
        input: ShadowDenoiserInput<'_>,
        pipelines: &ShadowDenoiserPipelines,
        settings: ShadowDenoiserSettings,
        frame: &BindGroupLayout,
    ) -> Self {
        let moments = ["shadow moments a", "shadow moments b"]
            .map(|label| texture(device, label, MOMENTS_FORMAT, input.size));
        let guides = ["shadow guide a", "shadow guide b"]
            .map(|label| texture(device, label, GUIDE_FORMAT, input.size));
        let moment_views = moments
            .each_ref()
            .map(|t| t.create_view(&Default::default()));
        let guide_views = guides
            .each_ref()
            .map(|t| t.create_view(&Default::default()));
        let params = params_buffer(device, [settings.max_history, 0, 0, 0]);
        let groups = std::array::from_fn(|i| {
            let views = [
                input.visibility,
                input.depth,
                input.mask,
                &moment_views[1 - i],
                &guide_views[1 - i],
                &moment_views[i],
                &guide_views[i],
                input.normal,
                input.velocity,
            ];
            let mut entries = entries(&views);
            entries.push(BindGroupEntry {
                binding: 9,
                resource: params.as_entire_binding(),
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("shadow denoiser ping-pong"),
                layout: &pipelines.layout,
                entries: &entries,
            })
        });
        let spatial = ShadowSpatial::new(
            device,
            frame,
            input.size,
            settings,
            &moment_views,
            &moments.each_ref().map(super::shadow_tiles::array_view),
            &guide_views,
            input.penumbra,
            input.shared_scratch,
        );
        Self {
            moments,
            guides,
            groups,
            spatial,
            size: input.size,
        }
    }
}

#[derive(PartialEq)]
enum HistoryLight {
    Sun(glam::Vec3, f32),
    Local {
        id: u64,
        position: glam::Vec3,
        range: f32,
        cone: Option<(glam::Vec3, f32, f32)>,
    },
}

#[derive(PartialEq)]
struct HistoryKey {
    projection: glam::Mat4,
    near_far: [f32; 2],
    scene_serial: u64,
    scene_version: u64,
    light: HistoryLight,
    backend: crate::raytracing::RayTracingBackend,
    settings: ShadowSettings,
}

impl HistoryKey {
    fn from_snapshot(snapshot: &RenderSnapshot, local: Option<usize>) -> Option<Self> {
        let light = if let Some(index) = local {
            let pl = snapshot.lights.get(index)?;
            HistoryLight::Local {
                id: pl.id,
                position: pl.position,
                range: pl.radius,
                cone: pl.spot.map(|s| (s.dir, s.angle_deg, s.softness)),
            }
        } else {
            let sun = snapshot.sun?;
            HistoryLight::Sun(sun.dir_to_light, sun.sun_size)
        };
        Some(Self {
            projection: snapshot.camera.proj,
            near_far: [snapshot.camera.near, snapshot.camera.far],
            scene_serial: snapshot.scene_serial,
            scene_version: snapshot.scene_version,
            light,
            backend: snapshot.ray_backend,
            settings: snapshot.shadows.validated(),
        })
    }
}

/// Receiver motion is handled per pixel; moving casters elsewhere on screen
/// still affect a static receiver, so their presence shortens history globally.
pub(super) fn reactive_casters(snapshot: &RenderSnapshot) -> bool {
    snapshot.instances.iter().any(|instance| {
        instance.cast_shadows
            && (instance.model != instance.prev_model
                // Base zero may be the first dense rig. Conversely, an explicitly
                // unbound scatter prototype is static even on a mesh with JOINTS.
                || (instance.skin_base != crate::anim::SKIN_UNBOUND
                    && (instance.skin_base != 0
                        || (!snapshot.skin_palette.is_empty()
                            && snapshot.meshes.try_asset(instance.mesh).is_some_and(|mesh| mesh.skin.is_some()))))
                || !instance.morph_weights.is_empty())
    }) || !snapshot.surface_graphs.is_empty()
        || (snapshot.particles_enabled
            && snapshot
                .particles
                .draws
                .iter()
                .any(|draw| draw.cast_shadows))
}

#[derive(Default)]
struct ShadowDenoiserHistory {
    previous: Option<(u64, HistoryKey)>,
    current: usize,
    accumulate: bool,
    reactive: bool,
}

impl ShadowDenoiserHistory {
    fn prepare(
        &mut self,
        snapshot: &RenderSnapshot,
        frame: u64,
        temporal: bool,
        reset: bool,
        local: Option<usize>,
    ) {
        let key = temporal
            .then(|| HistoryKey::from_snapshot(snapshot, local))
            .flatten();
        self.accumulate = !reset
            && !snapshot.reset_history
            && self.previous.as_ref().zip(key.as_ref()).is_some_and(
                |((last, previous), current)| {
                    last.checked_add(1) == Some(frame) && previous == current
                },
            );
        self.reactive = self.accumulate && reactive_casters(snapshot);
        self.current = (frame % 2) as usize;
        self.previous = key.map(|key| (frame, key));
    }
}

pub(crate) struct ShadowDenoiser {
    settings: ShadowDenoiserSettings,
    pipelines: ShadowDenoiserPipelines,
    resources: ShadowDenoiserResources,
    history: ShadowDenoiserHistory,
    pub(crate) penumbra: Option<ShadowPenumbra>,
    debug: Option<super::shadow_denoiser_debug::ShadowDebug>,
}

impl ShadowDenoiser {
    pub(crate) fn new(
        device: &Device,
        rt: &RenderTargets,
        settings: ShadowDenoiserSettings,
        frame: &BindGroupLayout,
        graphics_frame: &BindGroupLayout,
        march_layout: &BindGroupLayout,
    ) -> Self {
        let penumbra = ShadowPenumbra::new(device, rt.size, graphics_frame, march_layout);
        let mut denoiser = Self::new_channel(
            device,
            ShadowDenoiserInput {
                visibility: &rt.shadow_vis,
                depth: &rt.depth,
                mask: &rt.mask,
                normal: &rt.gbuffer1,
                velocity: &rt.velocity,
                penumbra: penumbra.view(),
                shared_scratch: None,
                size: rt.size,
            },
            settings,
            frame,
        );
        denoiser.debug = Some(super::shadow_denoiser_debug::ShadowDebug::new(
            device,
            rt,
            graphics_frame,
            settings,
            &denoiser.resources.moments,
            &denoiser.resources.guides,
            penumbra.view(),
            denoiser
                .resources
                .spatial
                .tile_source()
                .map(|(texture, _, _)| texture),
        ));
        denoiser.penumbra = Some(penumbra);
        denoiser
    }

    pub(super) fn new_channel(
        device: &Device,
        input: ShadowDenoiserInput<'_>,
        settings: ShadowDenoiserSettings,
        frame: &BindGroupLayout,
    ) -> Self {
        let pipelines = ShadowDenoiserPipelines::new(device, frame);
        let resources = ShadowDenoiserResources::new(device, input, &pipelines, settings, frame);
        Self {
            settings,
            pipelines,
            resources,
            history: ShadowDenoiserHistory::default(),
            penumbra: None,
            debug: None,
        }
    }

    pub(crate) fn settings(&self) -> ShadowDenoiserSettings {
        self.settings
    }

    pub(crate) fn prepare(&mut self, snapshot: &RenderSnapshot, frame: u64, reset: bool) {
        self.history
            .prepare(snapshot, frame, self.settings.temporal, reset, None);
    }

    pub(super) fn prepare_local(
        &mut self,
        snapshot: &RenderSnapshot,
        frame: u64,
        reset: bool,
        light_index: usize,
    ) {
        self.history.prepare(
            snapshot,
            frame,
            self.settings.temporal,
            reset,
            Some(light_index),
        );
    }

    pub(crate) fn encode(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let pipeline = if !self.history.accumulate {
            &self.pipelines.reset
        } else if self.history.reactive {
            &self.pipelines.reactive
        } else {
            &self.pipelines.accumulate
        };
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("shadow VGSF temporal / variance"),
            timestamp_writes: stamp,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, &self.resources.groups[self.history.current], &[]);
        let (width, height) = self.resources.size;
        pass.dispatch_workgroups(width.div_ceil(WORKGROUP), height.div_ceil(WORKGROUP), 1);
    }

    pub(crate) fn classify(
        &self,
        encoder: &mut CommandEncoder,
        stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        self.resources
            .spatial
            .classify(encoder, self.history.current, stamp);
    }

    pub(crate) fn iterations(&self) -> usize {
        self.resources.spatial.iterations()
    }

    pub(crate) fn filter(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        iteration: usize,
        stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        self.resources
            .spatial
            .filter(encoder, frame, self.history.current, iteration, stamp);
    }

    pub(crate) fn resolve(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        self.resources
            .spatial
            .resolve(encoder, target, self.history.current, stamp);
    }

    pub(super) fn screen_views(&self, parity: usize) -> [TextureView; 3] {
        [
            self.resources.moments[parity].create_view(&Default::default()),
            self.resources.guides[parity].create_view(&Default::default()),
            self.penumbra
                .as_ref()
                .expect("directional channel")
                .view()
                .clone(),
        ]
    }

    pub(crate) fn draw_debug(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        target: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        if let Some(debug) = &self.debug {
            debug.draw(encoder, frame, target, self.history.current, stamp);
        }
    }

    pub(crate) fn readback_source(
        &self,
        label: &str,
    ) -> Option<(Texture, TextureFormat, (u32, u32))> {
        let (texture, format) = match label {
            "shadow_moments" => (
                &self.resources.moments[self.history.current],
                MOMENTS_FORMAT,
            ),
            "shadow_guide" => (&self.resources.guides[self.history.current], GUIDE_FORMAT),
            "shadow_filtered" => return self.resources.spatial.readback_source(),
            "shadow_tiles" => return self.resources.spatial.tile_source(),
            "shadow_penumbra" => return Some(self.penumbra.as_ref()?.readback_source()),
            _ => return None,
        };
        Some((texture.clone(), format, self.resources.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_defaults_and_round_trip() {
        let legacy = serde_yaml_ng::to_string(&ShadowSettings::default()).unwrap();
        assert!(!legacy.contains("denoiser:"));
        let mut settings: ShadowSettings = serde_yaml_ng::from_str(&legacy).unwrap();
        assert!(!settings.denoiser.enabled);
        settings.denoiser.enabled = true;
        settings.denoiser.max_history = 48;
        let yaml = serde_yaml_ng::to_string(&settings).unwrap();
        assert_eq!(
            serde_yaml_ng::from_str::<ShadowSettings>(&yaml).unwrap(),
            settings
        );
        settings.denoiser.max_history = u32::MAX;
        settings.denoiser.atrous_iterations = u32::MAX;
        settings.denoiser.variance_sensitivity = f32::NAN;
        assert_eq!(settings.sanitized().denoiser.max_history, 64);
        assert_eq!(settings.sanitized().denoiser.atrous_iterations, 5);
        assert_eq!(settings.sanitized().denoiser.variance_sensitivity, 2.0);
        settings.denoiser.max_history = 0;
        assert_eq!(settings.sanitized().denoiser.max_history, 1);
    }

    #[test]
    fn variance_reference_for_binary_and_fractional_visibility() {
        let estimate = |samples: &[f32]| {
            let n = samples.len() as f32;
            let m1 = samples.iter().sum::<f32>() / n;
            let m2 = samples.iter().map(|v| v * v).sum::<f32>() / n;
            (m1, m2, (m2 - m1 * m1).max(0.0))
        };
        assert_eq!(estimate(&[0.0, 1.0, 0.0, 1.0]), (0.5, 0.5, 0.25));
        assert_eq!(estimate(&[0.25; 4]), (0.25, 0.0625, 0.0));
        assert_eq!(estimate(&[1.0; 4]), (1.0, 1.0, 0.0));
    }
}
