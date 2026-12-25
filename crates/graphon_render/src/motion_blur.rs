//! Camera and per-object motion blur on resolved linear HDR (never TAA history).
//! The only auxiliary image-sized resource is an 8-byte record per 32×32 tile.
use crate::{resources::RenderTargets, stage::FrameContext, RenderSnapshot};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec4};
use serde::{Deserialize, Serialize};
use wgpu::*;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionBlurSettings {
    pub enabled: bool,
    /// Exposure as a fraction of the current frame interval (360° = one frame).
    pub shutter_angle: f32,
    /// Maximum end-to-end shutter trail measured in internal-render pixels.
    pub max_pixels: f32,
    /// Upper bound; the centered gather uses odd sample counts.
    pub samples: u32,
}

impl Default for MotionBlurSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            shutter_angle: 180.0,
            max_pixels: 32.0,
            samples: 16,
        }
    }
}

impl MotionBlurSettings {
    pub fn active(self) -> bool {
        self.enabled
            && self.shutter_angle.is_finite()
            && self.shutter_angle > 0.0
            && self.max_pixels.is_finite()
            && self.max_pixels > 0.0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MotionParams {
    sky_reproject: [[f32; 4]; 4],
    jitter: [f32; 4],
    lens: [f32; 4],
    depth: [f32; 4],
}

impl MotionParams {
    fn sky_transform(prev_vp: Mat4, current_inv_view: Mat4, current_proj: Mat4) -> Mat4 {
        // A direction has w=0. Remove translation before projecting: unlike
        // subtracting two large world positions this remains stable far from origin.
        let orientation = Mat4::from_cols(
            current_inv_view.x_axis,
            current_inv_view.y_axis,
            current_inv_view.z_axis,
            Vec4::ZERO,
        );
        prev_vp * orientation * current_proj.inverse()
    }
    fn frame(
        snapshot: &RenderSnapshot,
        current_jitter: [f32; 2],
        prev_jitter: Option<[f32; 2]>,
        previous_vp: Option<Mat4>,
        reset: bool,
    ) -> Self {
        let c = &snapshot.camera;
        let s = snapshot.post.motion_blur;
        let previous = prev_jitter.unwrap_or(current_jitter);
        let valid = !reset
            && previous_vp.is_some()
            && prev_jitter.is_some()
            && s.active()
            && current_jitter
                .iter()
                .chain(previous.iter())
                .all(|v| v.is_finite());
        let sky = Self::sky_transform(previous_vp.unwrap_or(Mat4::IDENTITY), c.inv_view, c.proj);
        let shutter = if valid && sky.is_finite() {
            s.shutter_angle.min(360.0) / 360.0
        } else {
            0.0
        };
        Self {
            sky_reproject: sky.to_cols_array_2d(),
            jitter: [
                current_jitter[0],
                current_jitter[1],
                current_jitter[0] - previous[0],
                current_jitter[1] - previous[1],
            ],
            lens: [
                shutter,
                s.max_pixels.clamp(0.0, 128.0),
                s.samples.clamp(3, 32) as f32,
                if c.proj.w_axis.w.abs() < 0.5 {
                    1.0
                } else {
                    0.0
                },
            ],
            depth: [c.near.max(0.00001), c.far.max(c.near + 0.001), 0.0, 0.0],
        }
    }
}

const SOURCE: &str = include_str!("../../../shaders/motion_blur.wgsl");
const TILE: u32 = 32;

pub(crate) struct MotionBlurGpu {
    params: Buffer,
    classify: ComputePipeline,
    classify_group: BindGroup,
    gather: RenderPipeline,
    gather_groups: [BindGroup; 4],
    tiles: (u32, u32),
}

impl MotionBlurGpu {
    pub(crate) fn new(device: &Device, rt: &RenderTargets, format: TextureFormat) -> Self {
        Self::from_views(
            device,
            rt.size,
            format,
            [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b],
            &rt.velocity,
            &rt.depth,
            &rt.transparent_motion.view,
            &rt.depth_merged,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_views(
        device: &Device,
        size: (u32, u32),
        format: TextureFormat,
        sources: [&TextureView; 4],
        velocity: &TextureView,
        depth: &TextureView,
        moments: &TextureView,
        merged: &TextureView,
    ) -> Self {
        let tiles = (size.0.div_ceil(TILE).max(1), size.1.div_ceil(TILE).max(1));
        let make_buffer = |label, size, usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let params = make_buffer(
            "motion blur lens + reprojection",
            size_of::<MotionParams>() as u64,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let tile_buffer = make_buffer(
            "motion blur 32x32 velocity maxima",
            u64::from(tiles.0) * u64::from(tiles.1) * 8,
            BufferUsages::STORAGE,
        );
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("motion blur"),
            source: ShaderSource::Wgsl(SOURCE.into()),
        });
        let classify = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("motion blur classify"),
            layout: None,
            module: &module,
            entry_point: Some("classify"),
            compilation_options: Default::default(),
            cache: None,
        });
        let gather = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("motion blur reconstruct"),
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("reconstruct"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let binding = |binding, resource| BindGroupEntry { binding, resource };
        let group = |label, layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries,
            })
        };
        let base = [
            binding(0, params.as_entire_binding()),
            binding(1, BindingResource::TextureView(velocity)),
            binding(2, BindingResource::TextureView(depth)),
            binding(3, BindingResource::TextureView(moments)),
        ];
        let mut entries = base.to_vec();
        entries.push(binding(6, tile_buffer.as_entire_binding()));
        let classify_group = group(
            "motion blur classify",
            &classify.get_bind_group_layout(0),
            &entries,
        );
        let layout = gather.get_bind_group_layout(0);
        let gather_groups = sources.map(|src| {
            let mut entries = base.to_vec();
            entries.extend([
                binding(4, BindingResource::TextureView(merged)),
                binding(5, BindingResource::TextureView(src)),
                binding(7, tile_buffer.as_entire_binding()),
            ]);
            group("motion blur reconstruct", &layout, &entries)
        });
        Self {
            params,
            classify,
            classify_group,
            gather,
            gather_groups,
            tiles,
        }
    }

    pub(crate) fn prepare(
        &self,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        current_jitter_ndc: [f32; 2],
        prev_jitter_ndc: Option<[f32; 2]>,
        prev_view_proj: Option<Mat4>,
        reset: bool,
    ) {
        queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&MotionParams::frame(
                snapshot,
                current_jitter_ndc,
                prev_jitter_ndc,
                prev_view_proj,
                reset,
            )),
        );
    }

    pub(crate) fn encode(&self, ctx: &mut FrameContext<'_>, source: usize, dst: &TextureView) {
        let tile = ctx.gpu_stamp_compute("motion blur tiles");
        let gather = ctx.gpu_stamp("motion blur");
        self.record(ctx.encoder, source, dst, tile, gather);
    }

    fn record(
        &self,
        encoder: &mut CommandEncoder,
        source: usize,
        dst: &TextureView,
        tile_stamp: Option<ComputePassTimestampWrites<'_>>,
        gather_stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("motion blur tiles"),
                timestamp_writes: tile_stamp,
            });
            pass.set_pipeline(&self.classify);
            pass.set_bind_group(0, &self.classify_group, &[]);
            pass.dispatch_workgroups(self.tiles.0, self.tiles.1, 1);
        }
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("motion blur"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: gather_stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.gather);
        pass.set_bind_group(0, &self.gather_groups[source], &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
#[path = "motion_blur/tests.rs"]
mod tests;
