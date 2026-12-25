//! Screen-fixed optical scatter, fused into the final bloom upsample.
//! This is an additive modulation of incident bloom, not a film laid over the image.
use crate::optical_mix::{OpticalViews, SLOTS, Samples};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};
use wgpu::{util::DeviceExt, *};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LensDirtSettings {
    pub enabled: bool,
    /// Relative increase in incident bloom where the linear R8 mask is white.
    pub intensity: f32,
}
impl Default for LensDirtSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 1.0,
        }
    }
}
impl LensDirtSettings {
    pub fn active(self) -> bool {
        self.enabled && self.intensity.is_finite() && self.intensity > 0.
    }
}

/// Authored grayscale pixels in optical (linear transmittance) space. No sRGB transfer.
/// A white pixel scatters fully; black is bit-identical to clean optics.
#[derive(Clone, Debug)]
pub struct LensDirtMask {
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
    key: u64,
}
impl LensDirtMask {
    pub const MAX_EDGE: u32 = 4096;
    pub fn from_luma8(w: u32, h: u32, pixels: Vec<u8>) -> Result<Self, String> {
        if w == 0
            || h == 0
            || w > Self::MAX_EDGE
            || h > Self::MAX_EDGE
            || pixels.len() != w as usize * h as usize
        {
            return Err(format!(
                "invalid R8 lens mask {w}x{h} ({} bytes); expected 1..=4096 per side",
                pixels.len()
            ));
        }
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (w, h, &pixels).hash(&mut hash);
        Ok(Self {
            width: w,
            height: h,
            pixels: pixels.into(),
            key: hash.finish(),
        })
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    pub fn luma8(&self) -> &[u8] {
        &self.pixels
    }
    pub fn key(&self) -> u64 {
        self.key
    }
    pub fn builtin() -> Arc<Self> {
        Arc::clone(default_mask())
    }
}

fn default_mask() -> &'static Arc<LensDirtMask> {
    static DEFAULT: OnceLock<Arc<LensDirtMask>> = OnceLock::new();
    DEFAULT.get_or_init(|| {
        const SIZE: i32 = 256;
        let mut pixels = vec![0u8; (SIZE * SIZE) as usize];
        // Generate once, only when requested. Small specks and a few soft ring marks,
        // with no frame-varying noise and no screen- or scene-size allocations.
        let mut state = 0x9e37_12a7u32;
        let mut random = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / 16777216.0
        };
        for n in 0..440 {
            let x = random() * SIZE as f32;
            let y = random() * SIZE as f32;
            let ring = n < 26;
            let radius = if ring {
                5. + 10. * random()
            } else {
                1.4 + 3.5 * random() * random()
            };
            let brightness = 0.18 + 0.78 * random();
            for iy in
                ((y - radius).floor() as i32).max(0)..=((y + radius).ceil() as i32).min(SIZE - 1)
            {
                for ix in ((x - radius).floor() as i32).max(0)
                    ..=((x + radius).ceil() as i32).min(SIZE - 1)
                {
                    let dist = ((ix as f32 + 0.5 - x).hypot(iy as f32 + 0.5 - y)) / radius;
                    let density = if ring {
                        (1. - ((dist - 0.64) / 0.28).abs()).max(0.) * 0.52
                            + (1. - dist).max(0.) * 0.12
                    } else {
                        (1. - dist).max(0.)
                    };
                    let z = &mut pixels[(iy * SIZE + ix) as usize];
                    *z = z.saturating_add((255. * brightness * density * density).round() as u8);
                }
            }
        }
        Arc::new(LensDirtMask::from_luma8(SIZE as u32, SIZE as u32, pixels).unwrap())
    })
}

pub(crate) struct LensDirtGpu {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    params: Buffer,
    group: BindGroup,
    mask_keys: [Option<u64>; SLOTS],
    resident: OpticalViews,
    weights: [f32; SLOTS],
    format: TextureFormat,
    strength_bits: u32,
}
impl LensDirtGpu {
    pub(crate) fn prepare(
        slot: &mut Option<Self>,
        d: &Device,
        q: &Queue,
        stock: &RenderPipeline,
        s: LensDirtSettings,
        asset: Option<&LensDirtMask>,
        mix: Option<&[(Arc<LensDirtMask>, f32)]>,
    ) {
        if !s.active() {
            *slot = None;
            return;
        }
        let max_edge = d.limits().max_texture_dimension_2d;
        let supported = |a: &LensDirtMask| a.width.max(a.height) <= max_edge;
        let masks = if let Some(inputs) = mix {
            Samples::from_pairs(
                inputs
                    .iter()
                    .filter(|(a, _)| supported(a))
                    .map(|(a, w)| (a.as_ref(), *w)),
            )
        } else {
            let primary = asset.unwrap_or_else(|| default_mask().as_ref());
            Samples::from_pairs(supported(primary).then_some((primary, 1.0)))
        };
        if masks.first().is_none() {
            *slot = None;
            return;
        }
        let gpu = slot.get_or_insert_with(|| {
            Self::for_mix(
                d,
                q,
                stock,
                crate::passes::gbuffer::light_buffer_format(),
                &masks,
                s.intensity,
            )
        });
        gpu.update_mix(d, q, &masks, s.intensity);
    }

    fn controls(format: TextureFormat, strength: f32) -> [f32; 4] {
        let v = if strength.is_finite() {
            strength.clamp(0., 4.)
        } else {
            0.
        };
        if format == TextureFormat::Rg11b10Ufloat {
            [v, 65024., 65024., 64512.]
        } else {
            [v, 65504., 65504., 65504.]
        }
    }

    #[cfg(test)]
    fn for_pipeline(
        d: &Device,
        q: &Queue,
        stock: &RenderPipeline,
        format: TextureFormat,
        mask: &LensDirtMask,
        strength: f32,
    ) -> Self {
        Self::for_mix(
            d,
            q,
            stock,
            format,
            &Samples::from_pairs([(mask, 1.0)]),
            strength,
        )
    }
    fn for_mix(
        d: &Device,
        q: &Queue,
        stock: &RenderPipeline,
        format: TextureFormat,
        masks: &Samples<'_, LensDirtMask>,
        strength: f32,
    ) -> Self {
        let mask_entry = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("optical mask mix"),
            entries: &[
                mask_entry(0),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                mask_entry(2),
                mask_entry(3),
                mask_entry(4),
            ],
        });
        let pl = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("bloom with optical mask"),
            bind_group_layouts: &[
                Some(&stock.get_bind_group_layout(0)),
                Some(&stock.get_bind_group_layout(1)),
                Some(&layout),
            ],
            immediate_size: 0,
        });
        // Compile the actual bloom source, so both variants use the exact same tent,
        // screen orientation, sampler and addition at the finest level.
        let source = crate::resources::resolve_imports(concat!(
            include_str!("../../../shaders/bloom.wgsl"),
            "\n",
            include_str!("lens_dirt/up.wgsl")
        ));
        let m = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("bloom up lens dirt"),
            source: ShaderSource::Wgsl(source.into()),
        });
        let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom up lens dirt"),
            layout: Some(&pl),
            vertex: VertexState {
                module: &m,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &m,
                entry_point: Some("fs_bloom_up_dirt"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let controls = Self::controls(format, strength);
        let params = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("lens dirt intensity and HDR range"),
            contents: bytemuck::cast_slice(&[controls, masks.weights()]),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let mut resident = OpticalViews::default();
        let group = Self::group(
            d,
            &layout,
            &params,
            resident.bind(masks, LensDirtMask::key, |m| Self::upload(d, q, m)),
        );
        Self {
            pipeline,
            layout,
            params,
            group,
            mask_keys: masks.keys(LensDirtMask::key),
            resident,
            weights: masks.weights(),
            format,
            strength_bits: controls[0].to_bits(),
        }
    }

    fn upload(d: &Device, q: &Queue, mask: &LensDirtMask) -> TextureView {
        let texture = d.create_texture(&TextureDescriptor {
            label: Some("linear lens dirt mask"),
            size: Extent3d {
                width: mask.width,
                height: mask.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        q.write_texture(
            texture.as_image_copy(),
            &mask.pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mask.width),
                rows_per_image: None,
            },
            texture.size(),
        );
        texture.create_view(&Default::default())
    }
    fn group(
        d: &Device,
        layout: &BindGroupLayout,
        params: &Buffer,
        views: [&TextureView; SLOTS],
    ) -> BindGroup {
        let mask = |binding, i| BindGroupEntry {
            binding,
            resource: BindingResource::TextureView(views[i]),
        };
        d.create_bind_group(&BindGroupDescriptor {
            label: Some("weighted lens masks"),
            layout,
            entries: &[
                mask(0, 0),
                BindGroupEntry {
                    binding: 1,
                    resource: params.as_entire_binding(),
                },
                mask(2, 1),
                mask(3, 2),
                mask(4, 3),
            ],
        })
    }
    #[cfg(test)]
    fn update(&mut self, d: &Device, q: &Queue, mask: &LensDirtMask, strength: f32) {
        self.update_mix(d, q, &Samples::from_pairs([(mask, 1.)]), strength);
    }
    fn update_mix(
        &mut self,
        d: &Device,
        q: &Queue,
        masks: &Samples<'_, LensDirtMask>,
        strength: f32,
    ) {
        let keys = masks.keys(LensDirtMask::key);
        if self.mask_keys != keys {
            self.group = Self::group(
                d,
                &self.layout,
                &self.params,
                self.resident
                    .bind(masks, LensDirtMask::key, |m| Self::upload(d, q, m)),
            );
            self.mask_keys = keys;
        }
        let weights = masks.weights();
        if self.weights != weights {
            q.write_buffer(&self.params, 16, bytemuck::cast_slice(&weights));
            self.weights = weights;
        }
        let controls = Self::controls(self.format, strength);
        if self.strength_bits != controls[0].to_bits() {
            q.write_buffer(&self.params, 0, bytemuck::cast_slice(&controls));
            self.strength_bits = controls[0].to_bits();
        }
    }

    pub(crate) fn draw(
        &self,
        e: &mut CommandEncoder,
        frame: &BindGroup,
        bloom: &BindGroup,
        dst: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut p = e.begin_render_pass(&RenderPassDescriptor {
            label: Some("bloom up lens dirt"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        p.set_pipeline(&self.pipeline);
        p.set_bind_group(0, frame, &[]);
        p.set_bind_group(1, bloom, &[]);
        p.set_bind_group(2, &self.group, &[]);
        p.draw(0..3, 0..1);
    }
}
#[cfg(test)]
#[path = "lens_dirt/tests.rs"]
mod tests;
