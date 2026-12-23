//! Compact, signed HDR SSRTGI history. The existing irradiance texture is
//! scratch for the fresh trace, then the decoded output for every RGB consumer.
//! Neither bank stores a full-resolution RGB signal.
use super::{RenderTargets, frame_init::fullscreen_vertex_state, rt_texture, shader};
use wgpu::*;

pub(crate) struct YcocgHistory {
    pub(crate) previous_forward: Option<glam::Vec3>,
    pack: ComputePipeline,
    decode: RenderPipeline,
    pack_frame: BindGroup,
    decode_frame: BindGroup,
    pack_groups: [BindGroup; 2],
    decode_groups: [BindGroup; 2],
    chroma_size: (u32, u32),
}

struct Bank {
    luma: TextureView,   // f16 Y + f16 sample count (or edge chroma)
    guide: TextureView,  // f16 depth, oct8 normal, untruncated surface mask
    chroma: TextureView, // half-grid f16 Co/Cg, temporal count, anchor
}

fn chroma_extent((w, h): (u32, u32)) -> (u32, u32) {
    (w.div_ceil(2), h.div_ceil(2))
}

fn view_entry(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

impl Bank {
    fn new(device: &Device, size: (u32, u32)) -> Self {
        let target = |label, format, size| {
            rt_texture(device, label, format, size, TextureUsages::STORAGE_BINDING).1
        };
        Self {
            luma: target("GI Y/weight", TextureFormat::R32Uint, size),
            guide: target("GI YCoCg depth/normal/ID", TextureFormat::Rg32Uint, size),
            chroma: target(
                "GI CoCg/weight/anchor",
                TextureFormat::Rg32Uint,
                chroma_extent(size),
            ),
        }
    }
}

impl YcocgHistory {
    pub(crate) fn new(device: &Device, rt: &RenderTargets, uniform: &Buffer) -> Self {
        Self::with_inputs(
            device,
            uniform,
            (rt.gi_tex.width(), rt.gi_tex.height()),
            rt.gi_tex.format(),
            [&rt.gi, &rt.depth, &rt.gbuffer1, &rt.mask, &rt.velocity],
        )
    }

    fn with_inputs(
        device: &Device,
        uniform: &Buffer,
        size: (u32, u32),
        format: TextureFormat,
        inputs: [&TextureView; 5],
    ) -> Self {
        let banks = [Bank::new(device, size), Bank::new(device, size)];
        let m = shader(
            device,
            "SSRTGI YCoCg",
            include_str!("../../../../shaders/gi_ycocg.wgsl"),
        );
        let pack = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("SSRTGI YCoCg temporal"),
            layout: None,
            module: &m,
            entry_point: Some("cs_temporal"),
            compilation_options: Default::default(),
            cache: None,
        });
        let decode = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("SSRTGI YCoCg reconstruct"),
            layout: None,
            vertex: fullscreen_vertex_state(&m),
            fragment: Some(FragmentState {
                module: &m,
                entry_point: Some("fs_decode"),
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
        let frame_group = |layout: BindGroupLayout| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("GI YCoCg camera"),
                layout: &layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                }],
            })
        };
        let pack_frame = frame_group(pack.get_bind_group_layout(0));
        let decode_frame = frame_group(decode.get_bind_group_layout(0));
        let pack_groups = std::array::from_fn(|i| {
            let prev = &banks[1 - i];
            let out = &banks[i];
            let inputs = [
                inputs[0],
                inputs[1],
                inputs[2],
                inputs[3],
                inputs[4],
                &prev.luma,
                &prev.guide,
                &prev.chroma,
                &out.luma,
                &out.guide,
                &out.chroma,
            ];
            let entries: Vec<_> = inputs
                .iter()
                .enumerate()
                .map(|(i, v)| view_entry(i as u32, v))
                .collect();
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("GI YCoCg pack planes"),
                layout: &pack.get_bind_group_layout(1),
                entries: &entries,
            })
        });
        let decode_groups = std::array::from_fn(|i| {
            let b = &banks[i];
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("GI YCoCg decode planes"),
                layout: &decode.get_bind_group_layout(1),
                entries: &[
                    view_entry(5, &b.luma),
                    view_entry(7, &b.chroma),
                ],
            })
        });
        Self {
            previous_forward: None,
            pack,
            decode,
            pack_frame,
            decode_frame,
            pack_groups,
            decode_groups,
            chroma_size: chroma_extent(size),
        }
    }

    pub(crate) fn resolve(
        &self,
        encoder: &mut CommandEncoder,
        dst: &TextureView,
        bank: usize,
        pack_stamp: Option<ComputePassTimestampWrites<'_>>,
        decode_stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("GI YCoCg temporal"),
                timestamp_writes: pack_stamp,
            });
            pass.set_pipeline(&self.pack);
            pass.set_bind_group(0, &self.pack_frame, &[]);
            pass.set_bind_group(1, &self.pack_groups[bank], &[]);
            pass.dispatch_workgroups(
                self.chroma_size.0.div_ceil(4),
                self.chroma_size.1.div_ceil(4),
                1,
            );
        }
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("GI YCoCg reconstruct"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dst,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: decode_stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.decode);
        pass.set_bind_group(0, &self.decode_frame, &[]);
        pass.set_bind_group(1, &self.decode_groups[bank], &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
#[path = "ycocg_history_gpu.rs"]
mod gpu_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn odd_and_singleton_extents_cover_every_receiver() {
        for (size, expected) in [
            ((1, 1), (1, 1)),
            ((17, 9), (9, 5)),
            ((640, 360), (320, 180)),
        ] {
            assert_eq!(chroma_extent(size), expected);
        }
    }
}
