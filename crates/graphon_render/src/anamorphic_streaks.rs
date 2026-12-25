//! HDR anamorphic streak: threshold *each* source texel, then convolve only along
//! the optical axis. The quarter-size final writes directly into the existing flare target.
use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};
use wgpu::*;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnamorphicStreaksSettings {
    pub enabled: bool,
    pub intensity: f32,
    /// Threshold in unexposed scene-linear HDR units (independent of Bloom).
    pub threshold: f32,
    /// Fraction of threshold used as the soft-knee half-width.
    pub knee: f32,
    /// Desired half-width along the optical axis, in internal render pixels.
    pub length_px: f32,
    /// Clockwise rotation on screen, from the horizontal axis.
    pub angle_deg: f32,
    pub tint: [f32; 3],
}

impl Default for AnamorphicStreaksSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 1.,
            threshold: 1.,
            knee: 0.5,
            length_px: 96.,
            angle_deg: 0.,
            tint: [0.55, 0.75, 1.],
        }
    }
}
impl AnamorphicStreaksSettings {
    pub fn active(self) -> bool {
        self.enabled
            && self.intensity.is_finite()
            && self.intensity > 0.
            && self.length_px.is_finite()
            && self.length_px > 0.
            && self.angle_deg.is_finite()
            && self.threshold.is_finite()
            && self.knee.is_finite()
            && self.tint.iter().all(|v| v.is_finite())
            && self.tint.iter().any(|v| *v > 0.)
    }
}

const WGSL: &str = include_str!("anamorphic_streaks/streak.wgsl");
const TEMP_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const MAX_LEVELS: usize = 7;
type Stamps<'a> = [Option<RenderPassTimestampWrites<'a>>; MAX_LEVELS + 2];
fn quarters(size: (u32, u32)) -> (u32, u32) {
    ((size.0 / 4).max(1), (size.1 / 4).max(1))
}

#[derive(Copy, Clone, PartialEq, Pod, Zeroable)]
#[repr(C)]
struct Uniforms {
    direction: [f32; 4], // base stride in UV, quarter extent in pixels
    extract: [f32; 4],   // HDR threshold, soft-knee width
    tint_gain: [f32; 4],
}
fn uniforms(s: AnamorphicStreaksSettings, size: (u32, u32)) -> (Uniforms, usize) {
    let radius = s.length_px.clamp(0., 512.);
    let (w, h) = quarters(size);
    // Each 5-tap pass expands support by 2*stride; strides double every pass.
    // Keep the first stride at or below one quarter texel, avoiding detached copies.
    let levels = ((1. + radius / 8.).log2().ceil() as usize).clamp(1, MAX_LEVELS);
    let stride = radius / (2. * ((1u32 << levels) - 1) as f32);
    let (y, x) = s.angle_deg.rem_euclid(360.).to_radians().sin_cos();
    let threshold = s.threshold.max(0.).min(65504.);
    let tint = s.tint.map(|v| v.clamp(0., 1.) * s.intensity.clamp(0., 4.));
    (
        Uniforms {
            direction: [
                stride * x / size.0 as f32,
                stride * y / size.1 as f32,
                w as f32,
                h as f32,
            ],
            extract: [threshold, s.knee.clamp(0., 1.) * threshold, 0., 0.],
            tint_gain: [tint[0], tint[1], tint[2], 0.],
        },
        levels,
    )
}

fn create_texture(
    device: &Device,
    label: &str,
    size: (u32, u32),
    format: TextureFormat,
    usage: TextureUsages,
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
        usage,
        view_formats: &[],
    })
}

pub(crate) struct AnamorphicStreaksGpu {
    size: (u32, u32),
    levels: usize,
    last: Option<Uniforms>,
    uniforms: Buffer,
    extract: RenderPipeline,
    directional: RenderPipeline,
    write: RenderPipeline,
    add: RenderPipeline,
    save_sun: RenderPipeline,
    output_limit: [f32; 2],
    sun_input: BindGroup,
    combined_inputs: [BindGroup; 2],
    inputs: [BindGroup; 4],
    scratch: [TextureView; 2],
    scratch_inputs: [BindGroup; 2],
    output: TextureView,
}
impl AnamorphicStreaksGpu {
    pub(crate) fn new(device: &Device, rt: &crate::resources::RenderTargets) -> Self {
        Self::from_views(
            device,
            rt.size,
            [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b],
            crate::passes::gbuffer::light_buffer_format(),
            &rt.flares,
        )
    }
    fn from_views(
        device: &Device,
        size: (u32, u32),
        sources: [&TextureView; 4],
        format: TextureFormat,
        output: &TextureView,
    ) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("directional anamorphic streaks"),
            source: ShaderSource::Wgsl(WGSL.into()),
        });
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("streak inputs"),
            entries: &[
                entry(
                    0,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(2, BindingType::Sampler(SamplerBindingType::Filtering)),
                entry(
                    3,
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
            ],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("streak pipeline layout"),
            bind_group_layouts: &[Some(&group_layout)],
            immediate_size: 0,
        });
        let pipeline = |name, fs, format, blend| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let extract = pipeline("streak prefilter", "fs_extract", TEMP_FORMAT, None);
        let directional = pipeline("streak directional filter", "fs_blur", TEMP_FORMAT, None);
        let write = pipeline("streak optical output", "fs_blur", format, None);
        let add = pipeline("finite sum of sun and streak", "fs_combine", format, None);
        let save_sun = pipeline(
            "preserve sun in idle streak buffer",
            "fs_save_sun",
            TEMP_FORMAT,
            None,
        );
        let scratch = std::array::from_fn(|_| {
            create_texture(
                device,
                "quarter-res streaks",
                quarters(size),
                TEMP_FORMAT,
                TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            )
            .create_view(&Default::default())
        });
        let uniforms = device.create_buffer(&BufferDescriptor {
            label: Some("anamorphic streak controls"),
            size: size_of::<Uniforms>() as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("streak bilinear"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let group = |src: &TextureView, sun: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("streak texture input"),
                layout: &group_layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: uniforms.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(src),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(sun),
                    },
                ],
            })
        };
        let inputs = sources.map(|s| group(s, s));
        let scratch_inputs = std::array::from_fn(|i| group(&scratch[i], &scratch[i]));
        let combined_inputs = std::array::from_fn(|i| group(&scratch[i], &scratch[1 - i]));
        let sun_input = group(output, output);
        let output_limit = if format == TextureFormat::Rg11b10Ufloat {
            [65024., 64512.]
        } else {
            [65504., 65504.]
        };
        Self {
            size,
            levels: 1,
            last: None,
            uniforms,
            extract,
            directional,
            write,
            add,
            save_sun,
            output_limit,
            sun_input,
            combined_inputs,
            inputs,
            scratch,
            scratch_inputs,
            output: output.clone(),
        }
    }

    pub(crate) fn prepare(&mut self, queue: &Queue, s: AnamorphicStreaksSettings) {
        let (mut u, levels) = uniforms(s, self.size);
        u.extract[2..].copy_from_slice(&self.output_limit);
        if self.last != Some(u) {
            queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
            self.last = Some(u);
        }
        self.levels = levels;
    }

    pub(crate) fn encode(
        &self,
        ctx: &mut crate::stage::FrameContext<'_>,
        src: usize,
        load_existing: bool,
    ) {
        let mut stamps: Stamps = Default::default();
        stamps[0] = ctx.gpu_stamp("anamorphic streaks: HDR prefilter");
        for s in &mut stamps[1..=self.levels] {
            *s = ctx.gpu_stamp("anamorphic streaks: directional");
        }
        if load_existing {
            stamps[MAX_LEVELS + 1] = ctx.gpu_stamp("anamorphic streaks: preserve sun");
        }
        self.record(ctx.encoder, src, load_existing, &mut stamps);
    }

    fn record(&self, e: &mut CommandEncoder, src: usize, load_existing: bool, stamps: &mut Stamps) {
        let clear = LoadOp::Clear(Color::TRANSPARENT);
        draw(
            e,
            "streak prefilter",
            &self.extract,
            &self.inputs[src],
            &self.scratch[0],
            0,
            clear,
            stamps[0].take(),
        );
        for i in 0..self.levels {
            let last = i + 1 == self.levels;
            let a = i % 2;
            let b = 1 - a;
            let (pipeline, input, target) = if last && load_existing {
                // Both formats are floating point. A fixed-function additive blend is not a
                // portable saturating add: overflowing a finite destination can produce Inf.
                // The other ping-pong surface is dead, so save the sun there and add in f32.
                draw(
                    e,
                    "preserve sun flares",
                    &self.save_sun,
                    &self.sun_input,
                    &self.scratch[b],
                    0,
                    clear,
                    stamps[MAX_LEVELS + 1].take(),
                );
                (&self.add, &self.combined_inputs[a], &self.output)
            } else if last {
                (&self.write, &self.scratch_inputs[a], &self.output)
            } else {
                (&self.directional, &self.scratch_inputs[a], &self.scratch[b])
            };
            draw(
                e,
                "streak directional",
                pipeline,
                input,
                target,
                i as u32,
                clear,
                stamps[i + 1].take(),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(
    e: &mut CommandEncoder,
    label: &str,
    p: &RenderPipeline,
    g: &BindGroup,
    dst: &TextureView,
    level: u32,
    load: LoadOp<Color>,
    stamp: Option<RenderPassTimestampWrites<'_>>,
) {
    let mut rp = e.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: dst,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    rp.set_pipeline(p);
    rp.set_bind_group(0, g, &[]);
    rp.draw(0..3, level..level + 1);
}

#[cfg(test)]
#[path = "anamorphic_streaks/tests.rs"]
mod tests;
