//! Deferred decals: sample scene depth and blend into copies of GBuffer and mask.
//! Screen-space projector bounds avoid rasterizing the box faces themselves.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.decals.is_empty() {
        ctx.note_skip("нет декалей");
        return;
    }

    let stamp = ctx.gpu_stamp("decals");
    let rt = &ctx.resources.rt;
    // Snapshot the input attachments; a texture cannot be sampled while written.
    let copies: [(&wgpu::Texture, &wgpu::Texture); 4] = [
        (&rt.gbuffer0_tex, &rt.decal_copies[0].0),
        (&rt.gbuffer1_tex, &rt.decal_copies[1].0),
        (&rt.gbuffer2_tex, &rt.decal_copies[2].0),
        (&rt.mask_tex, &rt.decal_copies[3].0),
    ];
    for (src, dst) in copies {
        ctx.encoder.copy_texture_to_texture(
            src.as_image_copy(),
            dst.as_image_copy(),
            wgpu::Extent3d {
                width: rt.size.0.max(1),
                height: rt.size.1.max(1),
                depth_or_array_layers: 1,
            },
        );
    }

    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("decals"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.light_buffer,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer0,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer1,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer2,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.velocity,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.decal_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.decal_group(), &[]);

    // One screen-space rectangle per projector, generated in the vertex shader.
    let count = ctx.snapshot.decals.len().min(crate::snapshot::MAX_DECALS) as u32;
    pass.draw(0..6, 0..count);
}
