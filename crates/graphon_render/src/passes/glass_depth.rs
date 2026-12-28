//! Rasterize transparent geometry into independent TransparentDepth.
//! The CPU transparent stream now contains every transparent base-pass
//! instance, including ordinary PBR glass, so this pass shares exactly the
//! same instance membership as sorted/OIT color rendering.
//!
//! The depth-only fragment reuses glass color evaluation and its Shader Graph
//! discard decisions. CompositeDepth keeps opaque AO/SSR/GI consumers isolated.

use crate::debug_view::DebugView;
use crate::resources;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace {
        ctx.note_skip("PathTrace — glass-depth не нужен");
        return;
    }
    let enabled = ctx.snapshot.glass_depth_enabled && super::forward::transparent_enabled(ctx);
    let stamp = enabled
        .then(|| ctx.gpu_stamp("transparent depth"))
        .flatten();
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("transparent depth"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth_transparent,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if !enabled {
        drop(pass);
        ctx.note_skip("стекло выключено или нет прозрачной геометрии");
        return;
    }

    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for gd in ctx.resources.glass_graph_draws().iter().copied() {
        if !gd.glass_depth {
            continue;
        }
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let default_material = gd.variant == resources::DEFAULT_PIPELINE_VARIANT;
        let variant = (!default_material).then(|| ctx.resources.surface_variant(gd.variant));
        let pipeline = match variant {
            Some(v) => v
                .glass_depth
                .as_ref()
                .filter(|_| v.error.is_none())
                .unwrap_or(&ctx.resources.glass_depth_pipeline),
            None => &ctx.resources.glass_depth_pipeline,
        };
        pass.set_pipeline(pipeline);

        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match tess {
            Some(st) => {
                let (vb, ib) = if st.stage2_active {
                    (
                        st.vertex_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                        st.index_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                    )
                } else {
                    (&st.vertex_buffer, &st.index_buffer)
                };
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            }
            None => {
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }

        let live_sg = variant.is_some_and(|v| v.error.is_none() && v.glass_depth.is_some());
        if live_sg {
            pass.set_bind_group(
                1,
                ctx.resources.glass_sg(),
                &[
                    ctx.resources.camera_graph_offset(gd.byte_offset, false),
                    gd.params_offset,
                ],
            );
        } else {
            pass.set_bind_group(
                1,
                ctx.resources.glass_group(),
                &[ctx.resources.camera_graph_offset(gd.byte_offset, false)],
            );
        }
        ctx.resources.draw_camera_graph(&mut pass, &gd, false);
    }
    drop(pass);
    if ctx.snapshot.debug_view == DebugView::TransparentDepthOrder {
        if let Some(debug) = &rt.transparency_debug {
            debug.capture(ctx.encoder, rt, DebugView::TransparentDepthOrder, false);
        }
    }
}
