//! `decals` — deferred-декали (50a): бокс проецируется в GBuffer, шейдер
//! читает копии GBuffer0/1/2 и лерпит каналы по флагам декали (blend у
//! пайплайна выключен). Глубина читается (LessEqual, без записи); пасс
//! начинается с копий GBuffer — без них выборочное «канал не трогать»
//! невозможно (в Unigine для этого тоже копируют каналы).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.decals.is_empty() {
        ctx.note_skip("нет декалей");
        return;
    }

    let stamp = ctx.gpu_stamp("decals");
    let rt = &ctx.resources.rt;
    // Копии прежних каналов GBuffer: шейдер декалей смешивает их с новыми
    // значениями по флагам. LightBuffer/velocity/mask не копируются —
    // light_buffer декаль не пишет, velocity не пишется (ограничение),
    // mask пишется битом поверх.
    let copies: [(&wgpu::Texture, &wgpu::Texture); 3] = [
        (&rt.gbuffer0_tex, &rt.decal_copies[0].0),
        (&rt.gbuffer1_tex, &rt.decal_copies[1].0),
        (&rt.gbuffer2_tex, &rt.decal_copies[2].0),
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
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            // Пайплайн тестирует, но не пишет глубину: read-only attachment
            // не создаёт ложный WAW со следующими читателями rt.depth.
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.decal_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.decal_group(), &[]);

    // Один instanced draw: instance_index выбирает запись в storage-буфере.
    let cube = ctx.resources.mesh(crate::mesh::MeshId::CUBE);
    pass.set_vertex_buffer(0, cube.vertex_buffer.slice(..));
    pass.set_index_buffer(cube.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    let count = ctx.snapshot.decals.len().min(crate::snapshot::MAX_DECALS) as u32;
    pass.draw_indexed(0..cube.index_count, 0, 0..count);
}
