//! `glass_depth` rasterizes transparent geometry into TransparentDepth.
//! It never writes OpaqueDepth or CompositeDepth. After it completes,
//! `composite_depth` resolves min(opaque, transparent) once per pixel.
//! This separation prevents transparent geometry from contaminating the
//! GBuffer-matched opaque depth used by AO, GI and SSR.
//!
//! Transparent depth uses the same vertex pipelines as color glass;
//! default trans indirect and Shader Graph/section draws are included.
//! This depth-only path cannot reproduce fragment alpha discard yet. The
//! separate composite target keeps opaque consumers safe regardless.

use crate::debug_view::DebugView;
use crate::resources::{self, CullRegion};
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace {
        ctx.note_skip("PathTrace — glass-depth не нужен");
        return;
    }
    // The target must be initialized even when glass is disabled, so the
    // composite resolve can always run without a stale previous-frame layer.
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

    // Дефолтный glass по trans-спискам куллинга (indirect на меш) — зеркало
    // цветового пасса (passes/forward.rs): без shader-графа инстансы
    // прозрачного региона — его клиенты.
    pass.set_pipeline(&ctx.resources.glass_depth_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for m in 0..ctx.snapshot.meshes.len() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
        let tess = ctx.resources.tess_state(crate::mesh::MeshId(m as u32));
        let lod_count = ctx
            .snapshot
            .meshes
            .asset(crate::mesh::MeshId(m as u32))
            .lod_count();
        for l in 0..lod_count.min(crate::resources::CULL_LOD_MAX as usize) {
            match (l, tess) {
                (0, Some(st)) => {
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
                _ => {
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
            }
            pass.set_bind_group(
                1,
                ctx.resources.glass_group(),
                &[ctx.resources.trans_geometry_offset(m, l)],
            );
            pass.draw_indexed_indirect(
                ctx.resources.cull_buffer(),
                ctx.resources
                    .indirect_args_offset(m, l, CullRegion::Transparent),
            );
        }
    }

    // Стекольные шейдер-графы (SG3) и прозрачные секции (41c) по CPU-бакетам
    // — бакеты отсортированы back-to-front (renderer_encode, glass-depth).
    for gd in ctx.resources.glass_graph_draws() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let default_section = gd.variant == resources::DEFAULT_PIPELINE_VARIANT;
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let v = variant.as_ref();
        let pipeline = if default_section {
            &ctx.resources.glass_depth_pipeline
        } else {
            let v = v.expect("у не-секционного бакета есть вариант");
            match (&v.glass_depth, v.error.as_ref()) {
                (Some(p), None) => p,
                // Битый/сырой вариант — дефолтный depth-пайплайн (паритет
                // фолбэков main-путей: виден дефолтным материалом).
                _ => &ctx.resources.glass_depth_pipeline,
            }
        };
        pass.set_pipeline(pipeline);
        let tess0 = gd.lod == 0;
        let tess = tess0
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
        let live_sg = !default_section
            && v.expect("вариант есть").error.is_none()
            && v.expect("вариант есть").glass_depth.is_some();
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
        ctx.resources.draw_camera_graph(&mut pass, gd, false);
    }
}
