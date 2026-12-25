//! Thin-lens bokeh with two depth-separated HDR layers. Does not read or write temporal history.
use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use wgpu::*;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BokehDofSettings {
    pub enabled: bool,
    pub focus_distance_m: f32,
    pub focal_length_mm: f32,
    pub f_number: f32,
    pub sensor_width_mm: f32,
    pub max_radius_px: f32,
    pub blade_count: u32,
    /// Interpolate between a regular polygon (0) and a circle (1).
    pub blade_curvature: f32,
    pub blade_rotation_deg: f32,
    pub samples: u32,
}
impl Default for BokehDofSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            focus_distance_m: 8.,
            focal_length_mm: 50.,
            f_number: 2.8,
            sensor_width_mm: 36.,
            max_radius_px: 16.,
            blade_count: 6,
            blade_curvature: 0.25,
            blade_rotation_deg: 0.,
            samples: 32,
        }
    }
}
impl BokehDofSettings {
    pub fn active(self) -> bool {
        self.enabled && self.max_radius_px.is_finite() && self.max_radius_px > 0.
    }
}
const HDR: TextureFormat = TextureFormat::Rgba16Float;
const TILE: TextureFormat = TextureFormat::Rg16Float;
const WGSL: &str = include_str!("../../../shaders/bokeh_dof.wgsl");
const TAPS: usize = 64;
fn finite(x: f32, fallback: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        fallback
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct LensKey {
    settings: BokehDofSettings,
    near: f32,
    far: f32,
    ortho: bool,
}
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct LensUniform {
    optics: [f32; 4],
    clips: [f32; 4],
    taps: [[f32; 4]; TAPS],
}
impl LensUniform {
    fn new(key: LensKey, width: u32, levels: u32) -> Self {
        let s = key.settings;
        let f = finite(s.focal_length_mm, 50.).clamp(1., 500.);
        let focus = finite(s.focus_distance_m, 8.).clamp(f / 1000. + 0.0001, 1e6);
        let aperture = finite(s.f_number, 2.8).clamp(0.5, 64.);
        let sensor = finite(s.sensor_width_mm, 36.).clamp(1., 100.);
        // Signed thin-lens diameter in mm = f^2/(N*(focus-f))*(1-focus/z).
        // Convert to full resolution pixel RADIUS using sensor width, not viewport height.
        let scale = 0.5 * width as f32 / sensor * f * f / (aperture * (1000. * focus - f));
        let near = finite(key.near, 0.1).max(0.00001);
        let far = finite(key.far, 1000.).max(near + 0.001);
        let n = s.samples.clamp(8, TAPS as u32);
        let sides = s.blade_count.clamp(3, 12) as f32;
        let half_angle = std::f32::consts::PI / sides;
        let curve = finite(s.blade_curvature, 0.25).clamp(0., 1.);
        let rotate = finite(s.blade_rotation_deg, 0.)
            .rem_euclid(360.)
            .to_radians();
        let mut u = Self {
            optics: [
                scale,
                focus,
                finite(s.max_radius_px, 0.).clamp(0., 32.),
                n as f32,
            ],
            clips: [near, far, u32::from(key.ortho) as f32, (levels - 1) as f32],
            taps: [[0.; 4]; TAPS],
        };
        // Area-uniform sector-to-triangle sampling: interpolating two edge
        // endpoints uniformly avoids overweighting vertices of a polygon.
        for (i, tap) in u.taps.iter_mut().take(n as usize).enumerate() {
            let r = ((i as f32 + 0.5) / n as f32).sqrt();
            let phase = (i as f32 * 0.38196602).fract() * sides;
            let (sin, cos) = ((phase.floor() + 0.5) * (2. * half_angle) + rotate).sin_cos();
            let x = half_angle.cos();
            let y = (2. * phase.fract() - 1.) * half_angle.sin();
            let (dy, dx) = ((phase.fract() - 0.5) * (2. * half_angle)).sin_cos();
            let x = x + (dx - x) * curve;
            let y = y + (dy - y) * curve;
            *tap = [-r * (cos * x - sin * y), -r * (sin * x + cos * y), r, 0.];
        }
        u
    }
}
struct Pyramid {
    all: TextureView,
    mip: Vec<TextureView>,
}
fn texture(
    d: &Device,
    name: &str,
    size: (u32, u32),
    format: TextureFormat,
    levels: u32,
) -> Pyramid {
    let t = d.create_texture(&TextureDescriptor {
        label: Some(name),
        dimension: TextureDimension::D2,
        format,
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels,
        sample_count: 1,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    Pyramid {
        all: t.create_view(&Default::default()),
        mip: (0..levels)
            .map(|i| {
                t.create_view(&TextureViewDescriptor {
                    base_mip_level: i,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect(),
    }
}
fn pipeline(
    d: &Device,
    m: &ShaderModule,
    entry: &str,
    formats: &[TextureFormat],
) -> RenderPipeline {
    let targets: Vec<_> = formats
        .iter()
        .map(|&f| {
            Some(ColorTargetState {
                format: f,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        })
        .collect();
    d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(entry),
        layout: None,
        vertex: VertexState {
            module: m,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: m,
            entry_point: Some(entry),
            targets: &targets,
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
fn group(
    d: &Device,
    p: &RenderPipeline,
    name: &str,
    resources: &[(u32, BindingResource<'_>)],
) -> BindGroup {
    let entries: Vec<_> = resources
        .iter()
        .map(|(slot, r)| BindGroupEntry {
            binding: *slot,
            resource: r.clone(),
        })
        .collect();
    d.create_bind_group(&BindGroupDescriptor {
        label: Some(name),
        layout: &p.get_bind_group_layout(0),
        entries: &entries,
    })
}
fn view(v: &TextureView) -> BindingResource<'_> {
    BindingResource::TextureView(v)
}
fn draw<const N: usize>(
    e: &mut CommandEncoder,
    name: &str,
    p: &RenderPipeline,
    g: &BindGroup,
    targets: [&TextureView; N],
    stamp: Option<RenderPassTimestampWrites<'_>>,
) {
    let attachments = targets.map(|v| {
        Some(RenderPassColorAttachment {
            view: v,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load: LoadOp::Clear(Color::TRANSPARENT),
                store: StoreOp::Store,
            },
        })
    });
    let mut r = e.begin_render_pass(&RenderPassDescriptor {
        label: Some(name),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    r.set_pipeline(p);
    r.set_bind_group(0, g, &[]);
    r.draw(0..3, 0..1);
}
pub(crate) struct BokehDofGpu {
    width: u32,
    levels: u32,
    last: Mutex<Option<LensKey>>,
    uniform: Buffer,
    near: Pyramid,
    far: Pyramid,
    ranges: Pyramid,
    tile: TextureView,
    near_out: TextureView,
    far_out: TextureView,
    classify: RenderPipeline,
    down: RenderPipeline,
    dilate: RenderPipeline,
    gather: RenderPipeline,
    resolve: RenderPipeline,
    classify_group: [BindGroup; 4],
    down_groups: Vec<BindGroup>,
    dilate_group: BindGroup,
    gather_group: BindGroup,
    resolve_group: [BindGroup; 4],
}
impl BokehDofGpu {
    pub(crate) fn new(
        device: &Device,
        rt: &crate::resources::RenderTargets,
        format: TextureFormat,
    ) -> Self {
        Self::from_views(
            device,
            rt.size,
            format,
            [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b],
            &rt.depth_merged,
        )
    }
    fn from_views(
        d: &Device,
        size: (u32, u32),
        format: TextureFormat,
        src: [&TextureView; 4],
        depth: &TextureView,
    ) -> Self {
        let half = (size.0.div_ceil(2).max(1), size.1.div_ceil(2).max(1));
        let levels = (1 + half.0.max(half.1).ilog2()).min(3);
        let near = texture(d, "bokeh near HDR+coverage", half, HDR, levels);
        let far = texture(d, "bokeh far HDR+coverage", half, HDR, levels);
        let ranges = texture(d, "bokeh max and coverage-weighted CoCs", half, HDR, levels);
        let tile = texture(
            d,
            "bokeh near reach",
            (half.0.div_ceil(8), half.1.div_ceil(8)),
            TILE,
            1,
        )
        .all;
        let near_out = texture(d, "bokeh near premul", half, HDR, 1).all;
        let far_out = texture(d, "bokeh far premul", half, HDR, 1).all;
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("cinematic bokeh"),
            source: ShaderSource::Wgsl(WGSL.into()),
        });
        let classify = pipeline(d, &module, "fs_classify", &[HDR, HDR, HDR]);
        let down = pipeline(d, &module, "fs_down", &[HDR, HDR, HDR]);
        let dilate = pipeline(d, &module, "fs_tiles", &[TILE]);
        let gather = pipeline(d, &module, "fs_gather", &[HDR, HDR]);
        let resolve = pipeline(d, &module, "fs_resolve", &[format]);
        let sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("bokeh trilinear clamp"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        let uniform = d.create_buffer(&BufferDescriptor {
            label: Some("bokeh lens"),
            size: std::mem::size_of::<LensUniform>() as u64,
            mapped_at_creation: false,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let classify_group = src.map(|s| {
            group(
                d,
                &classify,
                "bokeh classify",
                &[
                    (0, uniform.as_entire_binding()),
                    (1, view(s)),
                    (2, view(depth)),
                ],
            )
        });
        let down_groups = (0..levels as usize - 1)
            .map(|i| {
                group(
                    d,
                    &down,
                    "bokeh pyramid",
                    &[
                        (3, view(&near.mip[i])),
                        (4, view(&far.mip[i])),
                        (5, view(&ranges.mip[i])),
                    ],
                )
            })
            .collect();
        let dilate_group = group(
            d,
            &dilate,
            "bokeh tile dilation",
            &[
                (0, uniform.as_entire_binding()),
                (4, view(far.mip.last().unwrap())),
                (5, view(ranges.mip.last().unwrap())),
            ],
        );
        let gather_group = group(
            d,
            &gather,
            "bokeh aperture",
            &[
                (0, uniform.as_entire_binding()),
                (3, view(&near.all)),
                (4, view(&far.all)),
                (5, view(&ranges.all)),
                (6, view(&tile)),
                (7, BindingResource::Sampler(&sampler)),
            ],
        );
        let resolve_group = src.map(|s| {
            group(
                d,
                &resolve,
                "bokeh resolve",
                &[
                    (0, uniform.as_entire_binding()),
                    (1, view(s)),
                    (2, view(depth)),
                    (3, view(&near_out)),
                    (4, view(&far_out)),
                    (7, BindingResource::Sampler(&sampler)),
                ],
            )
        });
        Self {
            width: size.0,
            levels,
            last: Mutex::new(None),
            uniform,
            near,
            far,
            ranges,
            tile,
            near_out,
            far_out,
            classify,
            down,
            dilate,
            gather,
            resolve,
            classify_group,
            down_groups,
            dilate_group,
            gather_group,
            resolve_group,
        }
    }
    pub(crate) fn prepare(&self, q: &Queue, snapshot: &crate::RenderSnapshot) {
        let c = &snapshot.camera;
        self.upload(
            q,
            LensKey {
                settings: snapshot.post.bokeh_dof,
                near: c.near,
                far: c.far,
                ortho: c.proj.w_axis.w != 0.,
            },
        );
    }
    fn upload(&self, q: &Queue, key: LensKey) {
        let mut saved = self.last.lock().unwrap();
        if saved.as_ref() == Some(&key) {
            return;
        }
        q.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&LensUniform::new(key, self.width, self.levels)),
        );
        *saved = Some(key);
    }
    pub(crate) fn encode(
        &self,
        ctx: &mut crate::stage::FrameContext<'_>,
        source: usize,
        dst: &TextureView,
    ) {
        let names = [
            "bokeh classify",
            "bokeh mip 1",
            "bokeh mip 2",
            "bokeh foreground dilation",
            "bokeh aperture gather",
            "bokeh composite",
        ];
        let mut stamps = std::array::from_fn(|i| {
            if (i == 1 && self.levels < 2) || (i == 2 && self.levels < 3) {
                None
            } else {
                ctx.gpu_stamp(names[i])
            }
        });
        self.encode_raw(ctx.encoder, source, dst, &mut stamps);
    }
    fn encode_raw(
        &self,
        e: &mut CommandEncoder,
        source: usize,
        dst: &TextureView,
        stamps: &mut [Option<RenderPassTimestampWrites<'_>>; 6],
    ) {
        let targets = |m: usize| [&self.near.mip[m], &self.far.mip[m], &self.ranges.mip[m]];
        draw(
            e,
            "bokeh classify",
            &self.classify,
            &self.classify_group[source],
            targets(0),
            stamps[0].take(),
        );
        for (i, g) in self.down_groups.iter().enumerate() {
            draw(
                e,
                "bokeh pyramid",
                &self.down,
                g,
                targets(i + 1),
                stamps[i + 1].take(),
            );
        }
        draw(
            e,
            "bokeh foreground dilation",
            &self.dilate,
            &self.dilate_group,
            [&self.tile],
            stamps[3].take(),
        );
        draw(
            e,
            "bokeh aperture gather",
            &self.gather,
            &self.gather_group,
            [&self.near_out, &self.far_out],
            stamps[4].take(),
        );
        draw(
            e,
            "bokeh composite",
            &self.resolve,
            &self.resolve_group[source],
            [dst],
            stamps[5].take(),
        );
    }
}
#[cfg(test)]
#[path = "bokeh_dof/tests.rs"]
mod tests;
